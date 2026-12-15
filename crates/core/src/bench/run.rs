//! The latency bench runner: plays every generated WAV through the ears, marks the ground
//! truth, optionally transcribes the WAVs with the app's file transcriber, then types each
//! spec's text into the runtime so a zero-latency fake driver measures Wingsuit's own
//! overhead from request to action. Everything lands in `traces.db` under one `bench-…` run.
//!
//! **Timeline.** The WAVs are played in id order, one after another on one audio clock that
//! starts at `now_ns()`. Each WAV gets its own `base_ns` (its first sample) and is followed by
//! [`PAD_MS`] of silence, longer than the ears' longest wait (`max_silence_ms`), so a turn
//! always ends inside its own WAV's window and never bleeds into the next one.
//!
//! **Hermetic parts.** The driver is always a [`FakeDriver`] with no latency and the LLM
//! router always refuses (the bench measures turn taking and decisions, not LLM calls). The
//! decider is an instant fake unless `decide` asks for the live picker from the config.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use tokio::sync::mpsc;
use wingsuit_decide::{
    Answer, Criteria, DecideError, Decider, FakeDecider, Question, SystemOneRequest,
    SystemOneResponse,
};
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::router::LlmRouter;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::{HotkeyAction, ShellMsg};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::metrics::{self, MetricRow, percentile};
use wingsuit_trace::names;
use wingsuit_trace::span::{MemorySink, Span, SpanSink};
use wingsuit_trace::sqlite::SqliteSink;

use super::cutin::early_cut_in_rate;
use super::truth::{Truth, truth_marks};
use crate::config::Config;
use crate::convert::llm_config;
use crate::link::Inbound;
use crate::runtime::{CredentialChoice, DriverChoice, EarsChoice, RunOpts, Runtime, TraceChoice};
use crate::sources::{self, CHUNK_NS, CHUNK_SAMPLES, TranscriptLine};
use crate::{paths, sidecars};

/// Every bench run id starts with this.
pub const RUN_PREFIX: &str = "bench-";
/// Marked when a spec's text is typed into the runtime (`attrs.text`, `attrs.id`).
pub const TYPED_MARK: &str = "bench.typed";
/// One per run: how it was made (`attrs.stt`, `decide`, `realtime`, `files`).
pub const RUN_MARK: &str = "bench.run";
/// Silence played after each WAV: more than the ears' `max_silence_ms` (1500).
pub const PAD_MS: u64 = 2_000;
/// The app's file transcriber, relative to the checkout.
pub const APP_BINARY: &str = "shell/build/Wingsuit.app/Contents/MacOS/Wingsuit";
/// The early cut-in target, in percent.
pub const EARLY_CUT_IN_TARGET_PCT: f64 = 5.0;

/// How long one typed request may take before the bench stops it (a confirm countdown is
/// 2–5 s, a live decide well under 1 s).
const TYPED_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the pilot gets to take a typed request in.
const TYPED_TAKEN: Duration = Duration::from_secs(2);
/// How long the pilot gets to stop after Esc Esc.
const STOP_WAIT: Duration = Duration::from_secs(5);
const NS_PER_MS: u64 = 1_000_000;

/// Where transcripts come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SttChoice {
    /// No transcription: no `stt.*` spans.
    None,
    /// `Wingsuit --transcribe-file {wav} --realtime` from `shell/build`, one run per WAV.
    AppleFile,
}

impl SttChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            SttChoice::None => "none",
            SttChoice::AppleFile => "apple",
        }
    }
}

pub struct BenchOpts {
    /// A directory of `{id}.wav` and `{id}.truth.json` pairs (`wingsuit bench gen-audio`).
    pub dir: PathBuf,
    pub stt: SttChoice,
    /// Play the audio at recording speed instead of as fast as the ears take it.
    pub realtime: bool,
    /// Decide with the config's live picker instead of an instant fake.
    pub decide: bool,
    pub ears: EarsChoice,
}

/// Silero VAD and Smart Turn are in the models cache (`wingsuit models fetch`).
pub fn speech_models_present() -> bool {
    wingsuit_ears::models::silero_path().is_file()
        && wingsuit_ears::models::smart_turn_path().is_file()
}

/// One WAV with its truth.
#[derive(Debug, Clone)]
pub struct Fixture {
    pub wav: PathBuf,
    pub truth: Truth,
    /// The spec's full text: its segments joined with spaces.
    pub text: String,
}

/// Every `{id}.truth.json` in `dir` that has its `{id}.wav`, sorted by id.
pub fn load_fixtures(dir: &Path) -> Result<Vec<Fixture>> {
    let entries = std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))?;
    let mut out = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(id) = name.strip_suffix(".truth.json") else {
            continue;
        };
        let wav = dir.join(format!("{id}.wav"));
        if !wav.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path)?;
        let truth: Truth =
            serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        let text = truth
            .segments
            .iter()
            .map(|s| s.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        out.push(Fixture { wav, truth, text });
    }
    out.sort_by(|a, b| a.truth.id.cmp(&b.truth.id));
    Ok(out)
}

/// Runs the bench and returns its run id. The spans are in `traces.db`.
pub async fn bench_run(opts: BenchOpts) -> Result<String> {
    let fixtures = load_fixtures(&opts.dir)?;
    ensure!(
        !fixtures.is_empty(),
        "no WAVs with truth in {}; run wingsuit bench gen-audio first",
        opts.dir.display()
    );
    let transcripts = match opts.stt {
        SttChoice::None => Vec::new(),
        SttChoice::AppleFile => {
            let app = sidecars::repo_root().join(APP_BINARY);
            ensure!(
                app.is_file(),
                "{} is missing; build it with make app, or use --stt none",
                app.display()
            );
            let mut all = Vec::new();
            for f in &fixtures {
                all.push(transcribe_file(&app, &f.wav, true).await?);
            }
            all
        }
    };

    let cfg = Config::load_or_default(&paths::config_path()).context("config")?;
    let sink = Arc::new(MemorySink::new());
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(bench_window());
    driver.set_apps(vec![BENCH_APP.into()]);
    let deciders = if opts.decide {
        None
    } else {
        let d = Arc::new(FakeDecider::new(instant_answer).with_name("instant")) as Arc<dyn Decider>;
        Some((d.clone(), d))
    };
    let llm = Arc::new(LlmRouter::new(
        llm_config(&cfg),
        None,
        Arc::new(FakeLlm::new(Vec::new())),
        false,
    ));
    let rt = Runtime::start(
        cfg,
        RunOpts {
            socket: None,
            driver: DriverChoice::Fake(driver),
            deciders,
            llm: Some(llm),
            llm_clients: None,
            trace: TraceChoice::Memory(sink.clone()),
            ears: opts.ears,
            credentials: CredentialChoice::Env(Default::default()),
            // A fake driver: nothing lands on the real desktop.
            headless: false,
        },
    )
    .await?;

    // The audio: every WAV on one clock, each followed by silence.
    let mut chunks = Vec::new();
    let mut windows = Vec::new(); // (base_ns, end_ns) per WAV
    let mut t = now_ns();
    for f in &fixtures {
        let wav = sources::read_wav_chunks(&f.wav, t)?;
        let end = t + wav.len() as u64 * CHUNK_NS + PAD_MS * NS_PER_MS;
        chunks.extend(wav);
        let mut at = chunks.last().map_or(t, |c| c.t_ns + CHUNK_NS);
        while at < end {
            chunks.push(AudioChunk {
                t_ns: at,
                samples: vec![0; CHUNK_SAMPLES],
            });
            at += CHUNK_NS;
        }
        windows.push((t, at));
        t = at;
    }
    let (tx, mut rx) = mpsc::channel(64);
    tokio::spawn(sources::play_audio(chunks, opts.realtime, tx));
    while let Some(chunk) = rx.recv().await {
        rt.push_shell(Inbound::Audio(chunk)).await;
    }

    // The typed requests, one at a time.
    let mut marks = Vec::new();
    for f in &fixtures {
        let t_ns = now_ns();
        marks.push(instant(
            TYPED_MARK,
            t_ns,
            json!({"text": f.text, "id": f.truth.id}),
        ));
        type_one(&rt, &f.text, t_ns).await;
    }
    rt.pilot().idle(TYPED_TIMEOUT).await;
    rt.shutdown().await;

    // Truth and transcripts, tied to the ears' utterances.
    let run = format!("{RUN_PREFIX}{}", now_ns());
    let mut spans = sink.spans();
    for (i, (f, &(base, end))) in fixtures.iter().zip(&windows).enumerate() {
        let starts: Vec<(u64, u64)> = spans
            .iter()
            .filter(|s| s.name == names::VAD_SPEECH_START && base <= s.start_ns && s.start_ns < end)
            .filter_map(|s| Some((s.start_ns, s.utterance?)))
            .collect();
        let utterance_at = |t: u64| {
            starts
                .iter()
                .rev()
                .find(|(s, _)| *s <= t)
                .or(starts.first())
                .map(|&(_, u)| u)
        };
        for mut m in truth_marks(&f.truth, &run, base) {
            m.utterance = utterance_at(m.start_ns);
            marks.push(m);
        }
        if let Some(lines) = transcripts.get(i) {
            let first = lines.first().map_or(base, |l| base + l.t_ms * NS_PER_MS);
            marks.extend(transcript_marks(lines, &run, base, utterance_at(first)));
        }
    }
    marks.push(instant(
        RUN_MARK,
        windows.first().map_or(0, |w| w.0),
        json!({
            "stt": opts.stt.as_str(),
            "decide": opts.decide,
            "realtime": opts.realtime,
            "files": fixtures.len(),
        }),
    ));
    spans.extend(marks);

    let db = paths::traces_db();
    let store = SqliteSink::open(&db).with_context(|| format!("open {}", db.display()))?;
    for mut s in spans {
        s.run = run.clone();
        store.record(s);
    }
    store.flush();
    if store.dropped() > 0 {
        bail!(
            "{} spans could not be written to {}: {}",
            store.dropped(),
            db.display(),
            store.last_error().unwrap_or_default()
        );
    }
    Ok(run)
}

/// Types `text` and waits for the pilot to finish with it. A request still running after
/// [`TYPED_TIMEOUT`] (a confirm nobody answers) is stopped with Esc Esc.
async fn type_one(rt: &Runtime, text: &str, t_ns: u64) {
    rt.push_shell(Inbound::Msg(ShellMsg::UserTyped {
        text: text.to_string(),
        t_ns,
    }))
    .await;
    let mut status = rt.pilot().status.clone();
    let _ = tokio::time::timeout(
        TYPED_TAKEN,
        status.wait_for(|s| s.busy || s.you_said == text),
    )
    .await;
    if !rt.pilot().idle(TYPED_TIMEOUT).await {
        rt.push_shell(Inbound::Msg(ShellMsg::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        }))
        .await;
        rt.pilot().idle(STOP_WAIT).await;
    }
}

/// Runs the app's file transcriber (`Wingsuit --transcribe-file`) on `wav` and reads its
/// JSONL. `realtime` paces it at recording speed.
pub async fn transcribe_file(
    app: &Path,
    wav: &Path,
    realtime: bool,
) -> Result<Vec<TranscriptLine>> {
    let mut cmd = tokio::process::Command::new(app);
    cmd.arg("--transcribe-file").arg(wav);
    if realtime {
        cmd.arg("--realtime");
    }
    let out = cmd
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .with_context(|| format!("start {}", app.display()))?;
    if !out.status.success() {
        bail!(
            "transcribing {} failed ({}): {}",
            wav.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            serde_json::from_str(l).with_context(|| format!("transcript of {}", wav.display()))
        })
        .collect()
}

/// The `stt.*` spans for one WAV's transcript: `stt.first_partial` at the first partial (or
/// the final, if there are no partials), `stt.partial` at each partial and `stt.final` at
/// each final, at `base_ns + t_ms`.
pub fn transcript_marks(
    lines: &[TranscriptLine],
    run: &str,
    base_ns: u64,
    utterance: Option<u64>,
) -> Vec<Span> {
    let mut out = Vec::new();
    let mut first = true;
    for line in lines {
        let t = base_ns + line.t_ms * NS_PER_MS;
        if first {
            out.push(mark(run, names::STT_FIRST_PARTIAL, t, utterance));
            first = false;
        }
        let name = if line.r#final {
            names::STT_FINAL
        } else {
            names::STT_PARTIAL
        };
        out.push(mark(run, name, t, utterance));
    }
    out
}

fn mark(run: &str, name: &str, t_ns: u64, utterance: Option<u64>) -> Span {
    Span {
        run: run.to_string(),
        name: name.to_string(),
        start_ns: t_ns,
        end_ns: t_ns,
        utterance,
        agent: None,
        attrs: serde_json::Value::Null,
    }
}

fn instant(name: &str, t_ns: u64, attrs: serde_json::Value) -> Span {
    Span {
        attrs,
        ..mark("", name, t_ns, None)
    }
}

// ---------------------------------------------------------------- report

/// The latency rows ([`metrics::compute`]), then `typed_click`, then `early_cut_in`: the
/// percentage of utterances with truth that the turn model ended too early, in the p50 and
/// p95 columns (target 5).
pub fn report_rows(spans: &[Span]) -> Vec<MetricRow> {
    let mut rows = metrics::compute(spans);
    let click = typed_click(spans);
    if !click.is_empty() {
        rows.push(MetricRow {
            metric: "typed_click".into(),
            n: click.len(),
            p50_ms: percentile(&click, 50.0),
            p95_ms: percentile(&click, 95.0),
            target_ms: None,
        });
    }
    let (early, total) = early_cut_in_rate(spans);
    if total > 0 {
        let pct = early as f64 * 100.0 / total as f64;
        rows.push(MetricRow {
            metric: "early_cut_in".into(),
            n: total,
            p50_ms: pct,
            p95_ms: pct,
            target_ms: Some(EARLY_CUT_IN_TARGET_PCT),
        });
    }
    rows
}

/// Milliseconds from each [`TYPED_MARK`] to the first `driver.action` that starts after it
/// and before the next typed mark. A request that never acted has no sample.
pub fn typed_click(spans: &[Span]) -> Vec<f64> {
    let mut typed: Vec<u64> = spans
        .iter()
        .filter(|s| s.name == TYPED_MARK)
        .map(|s| s.start_ns)
        .collect();
    typed.sort_unstable();
    let mut actions: Vec<u64> = spans
        .iter()
        .filter(|s| s.name == names::DRIVER_ACTION)
        .map(|s| s.start_ns)
        .collect();
    actions.sort_unstable();
    typed
        .iter()
        .enumerate()
        .filter_map(|(i, &t)| {
            let next = typed.get(i + 1).copied().unwrap_or(u64::MAX);
            actions
                .iter()
                .find(|&&a| a >= t && a < next)
                .map(|&a| (a - t) as f64 / NS_PER_MS as f64)
        })
        .collect()
}

/// The newest bench run among `runs` (as `sqlite::runs` lists them): the largest
/// `bench-<ns>` stamp.
pub fn latest_bench_run(runs: &[(String, i64)]) -> Option<String> {
    runs.iter()
        .filter_map(|(r, _)| Some((r.strip_prefix(RUN_PREFIX)?.parse::<u64>().ok()?, r)))
        .max_by_key(|(t, _)| *t)
        .map(|(_, r)| r.clone())
}

// ---------------------------------------------------------------- the fake desktop

const BENCH_APP: &str = "Bench";

/// One window with a row of ordinary buttons for the fake driver.
fn bench_window() -> WindowSnapshot {
    let labels = ["Reply", "New Tab", "Back", "Open", "Bold", "Done"];
    WindowSnapshot {
        info: WindowInfo {
            win: WindowRef {
                pid: 1,
                window_id: 1,
            },
            app_name: BENCH_APP.into(),
            bundle_id: "dev.wingsuit.bench".into(),
            title: "Bench".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            focused: true,
        },
        elements: labels
            .iter()
            .enumerate()
            .map(|(i, label)| Element {
                idx: i as u32,
                token: format!("b1:{i}"),
                role: "AXButton".into(),
                label: (*label).into(),
                value: None,
                frame: Rect {
                    x: 20.0 + 100.0 * i as f64,
                    y: 20.0,
                    w: 80.0,
                    h: 24.0,
                },
                enabled: true,
                focused: false,
                path: format!("0/{i}"),
            })
            .collect(),
        t_ns: 1,
    }
}

/// An instant, confident decider: a command, for me, not still talking, low risk, click the
/// first candidate.
fn instant_answer(req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
    let answers = req
        .questions
        .iter()
        .map(|(id, q)| {
            let a = match (id.as_str(), q) {
                ("kind", Question::Choice { criteria, .. }) => choose(criteria, "command"),
                ("action", Question::Choice { criteria, .. }) => choose(criteria, "click"),
                (_, Question::Choice { criteria, .. }) => choose(criteria, ""),
                ("for_me", Question::Noul { .. }) => Answer::Noul { yes: 0.95 },
                (_, Question::Noul { .. }) => Answer::Noul { yes: 0.05 },
                (_, Question::Score { criteria, .. }) => Answer::Score {
                    best: 0,
                    probs: (0..criteria.len())
                        .map(|i| if i == 0 { 0.9 } else { 0.02 })
                        .collect(),
                },
            };
            (id.clone(), a)
        })
        .collect();
    Ok(SystemOneResponse {
        answers,
        server_ms: None,
    })
}

/// `want` when it is a criterion, else the first one, at 0.95.
fn choose(criteria: &Criteria, want: &str) -> Answer {
    let best = if criteria.get(want).is_some() {
        want.to_string()
    } else {
        criteria.keys().next().cloned().unwrap_or_default()
    };
    let rest = 0.05 / criteria.len().saturating_sub(1).max(1) as f32;
    Answer::Choice {
        probs: criteria
            .keys()
            .map(|k| (k.clone(), if *k == best { 0.95 } else { rest }))
            .collect(),
        best,
    }
}
