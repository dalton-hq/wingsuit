//! Task 44: the runtime runs Voxtral Realtime when `models.stt = "voxtral"`, tells the shell
//! which engine transcribes, and falls back to Apple's when Voxtral can't run.
//!
//! Hermetic: `voxtral.c` is a shell script written into a temp models dir
//! (`WINGSUIT_MODELS_DIR`), the driver and decider are fakes, the ears are scripted and the
//! LLM clients refuse. No model, no mic, no network. The environment is process-wide, so every
//! test holds [`ENV`].

#[path = "support/clicker.rs"]
mod clicker;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use wingsuit_core::config::{Config, SttEngine as SttSetting};
use wingsuit_core::runtime::{
    CredentialChoice, DriverChoice, EarsChoice, LlmClients, RunOpts, Runtime, TraceChoice,
};
use wingsuit_core::testing::FakeShell;
use wingsuit_decide::{
    Answer, DecideError, Decider, FakeDecider, Question, SystemOneRequest, SystemOneResponse,
};
use wingsuit_ears::voxtral::VoxtralOpts;
use wingsuit_ears::{ScriptedTurn, ScriptedVad};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::{CoreMsg, HotkeyAction, ShellMsg, SttEngine};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::MemorySink;

/// The most a step may take. Generous: the fakes are processes, and a loaded machine (the whole
/// workspace's tests at once) can take seconds to schedule them. A passing step returns at once.
const T: Duration = Duration::from_secs(20);

static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ---------------------------------------------------------------- fixture

const MAIL: WindowRef = WindowRef {
    pid: 1,
    window_id: 2,
};

fn el(idx: u32, label: &str, x: f64) -> Element {
    Element {
        selected: false,
        idx,
        token: format!("s1:{idx}"),
        role: "AXButton".into(),
        label: label.into(),
        value: None,
        frame: Rect {
            x,
            y: 20.0,
            w: 80.0,
            h: 24.0,
        },
        enabled: true,
        focused: false,
        path: format!("0/{idx}"),
        secure: false,
    }
}

fn mail() -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: MAIL,
            app_name: "Mail".into(),
            bundle_id: "com.apple.mail".into(),
            title: "Re: Thursday".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            other_desktop: false,
            focused: true,
        },
        elements: vec![el(0, "Send", 200.0), el(1, "Reply", 300.0)],
        t_ns: 1,
    }
}

fn label_of(token: &str) -> String {
    mail()
        .elements
        .into_iter()
        .find(|e| e.token == token)
        .map(|e| e.label)
        .unwrap_or_else(|| token.to_string())
}

fn choice(criteria: &wingsuit_decide::wire::Criteria, best: &str, p: f32) -> Answer {
    let rest = if criteria.len() > 1 {
        (1.0 - p) / (criteria.len() - 1) as f32
    } else {
        0.0
    };
    Answer::Choice {
        best: best.to_string(),
        probs: criteria
            .keys()
            .map(|k| (k.clone(), if k == best { p } else { rest.min(p - 0.01) }))
            .collect(),
    }
}

/// A picker that clicks whichever button the transcript names ("reply" or "send").
fn respond(req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
    let said = serde_json::to_string(&req.state)
        .unwrap_or_default()
        .to_lowercase();
    let wanted = if said.contains("send") {
        "\"Send\""
    } else {
        "\"Reply\""
    };
    let mut answers = BTreeMap::new();
    for (id, q) in &req.questions {
        let a = match (id.as_str(), q) {
            ("element", Question::Choice { criteria, .. }) => {
                let best = criteria
                    .iter()
                    .find(|(_, line)| line.contains(wanted))
                    .map(|(k, _)| k.clone())
                    .unwrap_or_else(|| criteria.keys().next().unwrap().clone());
                choice(criteria, &best, 0.95)
            }
            ("action", Question::Choice { criteria, .. }) => choice(criteria, "click", 0.95),
            ("kind", Question::Choice { criteria, .. }) => choice(criteria, "command", 0.9),
            (_, Question::Choice { criteria, .. }) => {
                choice(criteria, &criteria.keys().next().unwrap().clone(), 0.9)
            }
            ("for_me", Question::Noul { .. }) => Answer::Noul { yes: 0.9 },
            (_, Question::Noul { .. }) => Answer::Noul { yes: 0.1 },
            (_, Question::Score { criteria, .. }) => Answer::Score {
                best: 1,
                probs: (0..criteria.len())
                    .map(|i| if i == 1 { 0.8 } else { 0.05 })
                    .collect(),
            },
        };
        answers.insert(id.clone(), a);
    }
    Ok(SystemOneResponse {
        answers,
        server_ms: None,
    })
}

/// The process-wide environment for one test: `WINGSUIT_HOME` and `WINGSUIT_MODELS_DIR` point
/// at fresh temp dirs, and are cleared again however the test ends.
struct Env {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    home: tempfile::TempDir,
    models: tempfile::TempDir,
}

impl Env {
    fn socket(&self) -> PathBuf {
        self.home.path().join("core.sock")
    }

    fn voxtral_dir(&self) -> PathBuf {
        self.models.path().join("voxtral")
    }

    /// Installs a fake `voxtral.c` and a model dir. The script appends a line to `starts`
    /// each time it starts and writes its pid to `pid`, then runs `body`, then reads stdin to
    /// the end.
    fn install_voxtral(&self, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let dir = self.voxtral_dir();
        std::fs::create_dir_all(dir.join("model")).unwrap();
        for f in ["consolidated.safetensors", "params.json", "tekken.json"] {
            std::fs::write(dir.join("model").join(f), "x").unwrap();
        }
        let bin = dir.join("voxtral");
        let script = format!(
            "#!/bin/sh\necho start >> '{starts}'\necho $$ > '{pid}'\n{body}\ncat > /dev/null\n",
            starts = dir.join("starts").display(),
            pid = dir.join("pid").display(),
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn starts(&self) -> usize {
        std::fs::read_to_string(self.voxtral_dir().join("starts"))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }

    fn pid(&self) -> Option<String> {
        std::fs::read_to_string(self.voxtral_dir().join("pid"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|pid| !pid.is_empty())
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // SAFETY: the test still holds `ENV`.
        unsafe {
            std::env::remove_var("WINGSUIT_MODELS_DIR");
            std::env::remove_var("WINGSUIT_HOME");
        }
    }
}

async fn env() -> Env {
    let guard = ENV.lock().await;
    let home = tempfile::Builder::new()
        .prefix("wsstt-")
        .tempdir_in("/tmp")
        .unwrap();
    let models = tempfile::tempdir().unwrap();
    // SAFETY: every test here holds `ENV`.
    unsafe {
        std::env::set_var("WINGSUIT_HOME", home.path());
        std::env::set_var("WINGSUIT_MODELS_DIR", models.path());
    }
    Env {
        _guard: guard,
        home,
        models,
    }
}

struct Rig {
    driver: Arc<FakeDriver>,
    sink: Arc<MemorySink>,
    opts: RunOpts,
}

/// Scripted ears: `voiced` frames of speech, then silence, and a turn model that says "done"
/// at the first pause. `voiced = 0` never hears speech.
fn rig(socket: &Path, voiced: usize) -> Rig {
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(mail());
    driver.set_apps(vec!["Mail".into()]);
    let decider = Arc::new(FakeDecider::new(respond)) as Arc<dyn Decider>;
    let sink = Arc::new(MemorySink::new());
    let mut script = vec![0.9; voiced];
    script.push(0.0);
    let refuse = || Arc::new(wingsuit_llm::fake::FakeLlm::new(Vec::new()));
    let opts = RunOpts {
        socket: Some(socket.to_path_buf()),
        driver: DriverChoice::Fake(driver.clone()),
        deciders: Some((decider.clone(), decider)),
        llm: None,
        llm_clients: Some(LlmClients {
            anthropic: refuse(),
            ollama: clicker::Clicker::new("Reply"),
        }),
        trace: TraceChoice::Memory(sink.clone()),
        ears: EarsChoice::Scripted(
            Box::new(ScriptedVad::new(script)),
            Box::new(ScriptedTurn::new(vec![1.0])),
        ),
        credentials: CredentialChoice::Env(HashMap::new()),
        headless: false,
        voxtral: wide(),
    };
    Rig { driver, sink, opts }
}

/// Voxtral's real timings, but a final deadline far past anything a loaded machine takes to
/// run the fake: whether its words come in time is never a race here.
fn wide() -> VoxtralOpts {
    VoxtralOpts {
        deadline: Duration::from_secs(30),
        ..VoxtralOpts::default()
    }
}

fn voxtral_config() -> Config {
    let mut cfg = Config::default();
    cfg.models.stt = SttSetting::Voxtral;
    cfg
}

fn clicks(driver: &FakeDriver) -> Vec<String> {
    driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { target, .. } => Some(label_of(&target.token)),
            _ => None,
        })
        .collect()
}

async fn until(cond: impl Fn() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + T;
    while tokio::time::Instant::now() < deadline {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    cond()
}

async fn connect(env: &Env) -> FakeShell {
    let mut shell = FakeShell::connect(env.socket()).await.unwrap();
    shell.hello().await.unwrap();
    shell
}

fn engine_of(m: &CoreMsg) -> Option<SttEngine> {
    match m {
        CoreMsg::SttEngine { engine } => Some(*engine),
        _ => None,
    }
}

/// Every `stt.engine` the shell has received, in order.
fn engines(shell: &FakeShell) -> Vec<SttEngine> {
    shell.received().iter().filter_map(engine_of).collect()
}

async fn send_audio(shell: &mut FakeShell, t0: u64, chunks: u64) {
    for k in 0..chunks {
        shell
            .send_audio(AudioChunk {
                t_ns: t0 + k * 32_000_000,
                samples: vec![0; 512],
            })
            .await
            .unwrap();
    }
}

fn spans_named(sink: &MemorySink, name: &str) -> Vec<wingsuit_trace::Span> {
    sink.spans()
        .into_iter()
        .filter(|s| s.name == name)
        .collect()
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

// ---------------------------------------------------------------- tests

#[tokio::test]
async fn the_shell_hears_apple_after_the_handshake_by_default() {
    let env = env().await;
    let r = rig(&env.socket(), 0);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    let msg = shell.recv_until(|m| engine_of(m).is_some(), T).await;
    assert_eq!(msg.as_ref().and_then(engine_of), Some(SttEngine::Apple));
    rt.shutdown().await;
}

#[tokio::test]
async fn voxtral_transcribes_and_the_shell_transcript_is_ignored() {
    let env = env().await;
    // Its words come once the end-of-utterance padding is in (see the next test), so they
    // always follow the turn end and never race the final's window.
    env.install_voxtral("head -c 40000 > /dev/null\nprintf ' Click reply.'");
    let r = rig(&env.socket(), 12);
    let rt = Runtime::start(voxtral_config(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    let msg = shell
        .recv_until(|m| engine_of(m) == Some(SttEngine::Voxtral), T)
        .await;
    assert!(
        msg.is_some(),
        "the shell is told voxtral: {:?}",
        shell.received()
    );

    // The shell's transcriber should be off; whatever it still sends is not what was said.
    shell
        .send(ShellMsg::TranscriptFinal {
            utterance: 1,
            text: "click send".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    send_audio(&mut shell, now_ns(), 30).await;

    // The turn end waited for Voxtral's final, so the pilot acts on the whole utterance.
    assert!(
        until(|| clicks(&r.driver) == ["Reply"]).await,
        "Voxtral's words drive the pilot, not the shell's: {:?} {:?}",
        r.driver.calls(),
        r.sink.spans()
    );
    let sink = r.sink.clone();
    assert!(
        until(move || !spans_named(&sink, "stt.final").is_empty()).await,
        "Voxtral's final reaches the runtime"
    );
    let status = rt.pilot().status.borrow().you_said.clone();
    assert_eq!(status, "Click reply.");
    assert!(!spans_named(&r.sink, "stt.first_partial").is_empty());
    assert!(!spans_named(&r.sink, "turn.end").is_empty());
    assert!(
        !shell
            .received()
            .iter()
            .any(|m| matches!(m, CoreMsg::SttFinalize { .. })),
        "no stt.finalize while Voxtral transcribes: {:?}",
        shell.received()
    );
    assert!(spans_named(&r.sink, "stt.fallback").is_empty());
    rt.shutdown().await;
}

#[tokio::test]
async fn the_turn_end_waits_for_words_that_come_after_it() {
    let env = env().await;
    // Its words come only once the end-of-utterance padding arrives: more than the 320-byte
    // lead and the 30 chunks (30 KB) of audio. That is a short command whose every word is
    // decoded after the turn end. The pilot waits only 300 ms for a final on its own.
    // The tail is one write: a wall-clock gap between its tokens would race the final's
    // window under load (`a_slow_tail_still_joins_its_utterance` covers gaps, with set times).
    env.install_voxtral("head -c 40000 > /dev/null\nprintf ' Click reply.'");
    let r = rig(&env.socket(), 12);
    let rt = Runtime::start(voxtral_config(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell
        .recv_until(|m| engine_of(m) == Some(SttEngine::Voxtral), T)
        .await
        .expect("voxtral");
    send_audio(&mut shell, now_ns(), 30).await;
    assert!(
        until(|| clicks(&r.driver) == ["Reply"]).await,
        "the turn end waited for Voxtral's final: {:?} {:?}",
        r.driver.calls(),
        r.sink.spans()
    );
    // The final reached the pilot before the turn end did.
    let spans = r.sink.spans();
    let at = |name: &str| spans.iter().position(|s| s.name == name);
    assert!(
        at("stt.final").is_some() && at("ack.shown").is_some(),
        "{spans:?}"
    );
    assert!(at("stt.final") < at("ack.shown"), "{spans:?}");
    // And it acted on the whole utterance, not on its first word ("Click" alone would also
    // click Reply here, so the words are checked too).
    assert_eq!(rt.pilot().status.borrow().you_said, "Click reply.");
    rt.shutdown().await;
}

#[tokio::test]
async fn words_after_the_final_and_before_new_speech_are_dropped_and_marked() {
    let env = env().await;
    // The command's words come after the turn end, as in the test above. Then, only once the
    // test sends more audio (after the final is out), a slow tail: no speech has started since,
    // so it belongs to the closed utterance and must not lead the next command.
    env.install_voxtral(
        "head -c 40000 > /dev/null\nprintf ' Click reply.'\nhead -c 90000 > /dev/null\nprintf ' Stale words.'",
    );
    let r = rig(&env.socket(), 12);
    let rt = Runtime::start(voxtral_config(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell
        .recv_until(|m| engine_of(m) == Some(SttEngine::Voxtral), T)
        .await
        .expect("voxtral");
    send_audio(&mut shell, now_ns(), 30).await;
    let sink = r.sink.clone();
    assert!(
        until(move || !spans_named(&sink, "stt.final").is_empty()).await,
        "{:?}",
        r.sink.spans()
    );
    // Silence: the ears hear no new speech, and the fake prints its tail.
    send_audio(&mut shell, now_ns(), 150).await;
    let sink = r.sink.clone();
    assert!(
        until(move || !spans_named(&sink, "stt.late_words").is_empty()).await,
        "{:?}",
        r.sink.spans()
    );
    let mark = spans_named(&r.sink, "stt.late_words").remove(0);
    assert_eq!(mark.attrs["count"], 2, "{mark:?}");
    assert_eq!(mark.utterance, Some(1));
    // Only the count: the words are nowhere in the trace or the pilot.
    assert!(!format!("{:?}", r.sink.spans()).contains("Stale"));
    rt.ears_settled().await;
    assert_eq!(rt.pilot().status.borrow().you_said, "Click reply.");
    assert_eq!(
        spans_named(&r.sink, "stt.partial")
            .iter()
            .filter(|s| s.utterance != Some(1))
            .count(),
        0,
        "no next utterance was started by the tail"
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn push_to_talk_release_ends_the_voxtral_utterance() {
    let env = env().await;
    env.install_voxtral("head -c 2000 > /dev/null\nprintf ' Open mail.'");
    // No speech for the VAD: only the release can end this utterance.
    let mut r = rig(&env.socket(), 0);
    // Every word comes before the release, so the final comes at the deadline: no race.
    r.opts.voxtral = VoxtralOpts::default();
    let rt = Runtime::start(voxtral_config(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell
        .recv_until(|m| engine_of(m) == Some(SttEngine::Voxtral), T)
        .await
        .expect("voxtral");
    send_audio(&mut shell, now_ns(), 10).await;
    let sink = r.sink.clone();
    assert!(
        until(move || !spans_named(&sink, "stt.partial").is_empty()).await,
        "a partial while the key is held"
    );
    shell
        .send(ShellMsg::Hotkey {
            action: HotkeyAction::PttUp,
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    let sink = r.sink.clone();
    assert!(
        until(move || !spans_named(&sink, "stt.final").is_empty()).await,
        "the release closes the utterance"
    );
    assert_eq!(rt.pilot().status.borrow().you_said, "Open mail.");
    rt.shutdown().await;
}

#[tokio::test]
async fn missing_voxtral_falls_back_to_apple_with_a_trace_mark() {
    let env = env().await;
    // Nothing installed in the models dir.
    let r = rig(&env.socket(), 0);
    let rt = Runtime::start(voxtral_config(), r.opts).await.unwrap();
    let sink = r.sink.clone();
    assert!(until(move || !spans_named(&sink, "stt.fallback").is_empty()).await);
    let mark = spans_named(&r.sink, "stt.fallback").remove(0);
    let reason = mark.attrs["reason"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(reason.contains("model"), "{reason}");

    let mut shell = connect(&env).await;
    let msg = shell.recv_until(|m| engine_of(m).is_some(), T).await;
    assert_eq!(msg.as_ref().and_then(engine_of), Some(SttEngine::Apple));
    // Apple's transcripts count again.
    shell
        .send(ShellMsg::TranscriptPartial {
            utterance: 3,
            text: "flag".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    let sink = r.sink.clone();
    assert!(until(move || !spans_named(&sink, "stt.partial").is_empty()).await);
    assert_eq!(engines(&shell), [SttEngine::Apple]);
    rt.shutdown().await;
}

#[tokio::test]
async fn a_model_dir_missing_a_file_is_not_installed() {
    let env = env().await;
    // The build worked, one download did not.
    env.install_voxtral("");
    std::fs::remove_file(env.voxtral_dir().join("model/tekken.json")).unwrap();
    let r = rig(&env.socket(), 0);
    let rt = Runtime::start(voxtral_config(), r.opts).await.unwrap();
    let sink = r.sink.clone();
    assert!(until(move || !spans_named(&sink, "stt.fallback").is_empty()).await);
    let mark = spans_named(&r.sink, "stt.fallback").remove(0);
    let reason = mark.attrs["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("tekken.json"), "{reason}");
    assert_eq!(env.starts(), 0, "never spawned");
    rt.shutdown().await;
}

#[tokio::test]
async fn a_voxtral_that_dies_falls_back_once_and_is_not_restarted() {
    let env = env().await;
    // It hears a little, then dies.
    env.install_voxtral("head -c 2000 > /dev/null\nprintf ' Half'\nexit 3");
    let r = rig(&env.socket(), 0);
    let rt = Runtime::start(voxtral_config(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell
        .recv_until(|m| engine_of(m) == Some(SttEngine::Voxtral), T)
        .await
        .expect("voxtral first");
    send_audio(&mut shell, now_ns(), 10).await;
    let back = shell
        .recv_until(|m| engine_of(m) == Some(SttEngine::Apple), T)
        .await;
    assert!(back.is_some(), "back to apple: {:?}", shell.received());
    // More audio, and time: nothing restarts it.
    send_audio(&mut shell, now_ns(), 30).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    rt.ears_settled().await;
    assert_eq!(env.starts(), 1, "started once, never again");
    let marks = spans_named(&r.sink, "stt.fallback");
    assert_eq!(marks.len(), 1, "{marks:?}");
    let reason = marks[0].attrs["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("voxtral"), "{reason}");
    // The shell may have connected before Voxtral was up (then it heard apple first), and
    // the handshake's announcement can repeat the engine just started: what counts is each
    // change, and the shell ignores a repeat.
    let mut heard = engines(&shell);
    heard.dedup();
    assert!(
        heard.ends_with(&[SttEngine::Voxtral, SttEngine::Apple]),
        "{heard:?}"
    );
    assert_eq!(
        heard.iter().filter(|e| **e == SttEngine::Voxtral).count(),
        1,
        "{heard:?}"
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn a_voxtral_that_hangs_falls_back_to_apple_as_stalled() {
    let env = env().await;
    // Alive, but it never reads its audio and never prints (a hung GPU).
    env.install_voxtral("exec sleep 60");
    let mut r = rig(&env.socket(), 0);
    // Its start allowance covers the burst below (sent in milliseconds) with room to spare,
    // so the queue is full and dropping before any stall clock can trip.
    r.opts.voxtral = VoxtralOpts {
        stall: Duration::from_millis(200),
        start: Duration::from_secs(3),
        ..wide()
    };
    let rt = Runtime::start(voxtral_config(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell
        .recv_until(|m| engine_of(m) == Some(SttEngine::Voxtral), T)
        .await
        .expect("voxtral first");
    // More than its stdin pipe (64 KB) and its queue (256 chunks) hold, in one burst.
    send_audio(&mut shell, now_ns(), 400).await;
    let back = shell
        .recv_until(|m| engine_of(m) == Some(SttEngine::Apple), T)
        .await;
    assert!(back.is_some(), "back to apple: {:?}", shell.received());
    let marks = spans_named(&r.sink, "stt.fallback");
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert_eq!(marks[0].attrs["reason"], "stalled", "{marks:?}");
    assert!(
        marks[0].attrs["dropped"].as_u64().is_some_and(|d| d > 0),
        "the dropped audio is counted in the mark: {marks:?}"
    );
    // On a loaded machine the process may be given up on before its first line ran.
    assert!(env.starts() <= 1, "no retry");
    rt.shutdown().await;
}

#[tokio::test]
async fn switching_stt_in_settings_takes_effect_live() {
    let env = env().await;
    env.install_voxtral("");
    let r = rig(&env.socket(), 0);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell
        .recv_until(|m| engine_of(m) == Some(SttEngine::Apple), T)
        .await
        .expect("apple first");
    assert_eq!(env.starts(), 0, "apple: voxtral is never started");

    shell
        .send(ShellMsg::SettingsSet {
            key: "models.stt".into(),
            value: "voxtral".into(),
        })
        .await
        .unwrap();
    shell
        .recv_until(|m| engine_of(m) == Some(SttEngine::Voxtral), T)
        .await
        .expect("switched to voxtral");
    assert!(until(|| env.pid().is_some()).await);
    let pid = env.pid().unwrap();
    assert!(alive(&pid));

    shell
        .send(ShellMsg::SettingsSet {
            key: "models.stt".into(),
            value: "apple".into(),
        })
        .await
        .unwrap();
    shell
        .recv_until(|m| engine_of(m) == Some(SttEngine::Apple), T)
        .await
        .expect("switched back to apple");
    assert!(until(|| !alive(&pid)).await, "voxtral stops with it");
    assert_eq!(
        engines(&shell),
        [SttEngine::Apple, SttEngine::Voxtral, SttEngine::Apple]
    );
    assert!(spans_named(&r.sink, "stt.fallback").is_empty());
    rt.shutdown().await;
}

#[tokio::test]
async fn voxtral_without_ears_falls_back_to_apple() {
    let env = env().await;
    env.install_voxtral("");
    let mut r = rig(&env.socket(), 0);
    r.opts.ears = EarsChoice::Off;
    let rt = Runtime::start(voxtral_config(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    let msg = shell.recv_until(|m| engine_of(m).is_some(), T).await;
    assert_eq!(msg.as_ref().and_then(engine_of), Some(SttEngine::Apple));
    let marks = spans_named(&r.sink, "stt.fallback");
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert_eq!(env.starts(), 0);
    rt.shutdown().await;
}
