//! The commands runner: one utterance per row of `evals/commands/commands.jsonl`, one pilot
//! step each, scored on the element and action the step chose.
//!
//! For each row, under the runner contract in `evals/README.md`:
//! 1. Skip it when its app is filtered out, or when it sends mail and
//!    `evals.mail_test_address` is empty ([`NO_MAIL_ADDRESS`]).
//! 2. Set it up: `setup.open` and `setup.url` open in the row's app in the background
//!    (`open -g -b`, never activating it), then `setup.shell` runs. A failure skips the row
//!    with the setup's message, and nothing runs after it.
//! 3. Snapshot the app's window, then run one [`run_step`] with `dry_run = !act`.
//! 4. Score it: the action matches `expect.action`, the chosen label is `expect.label` or one
//!    of `expect.label_any` (case-insensitive), and an element with that label in the snapshot
//!    has `expect.role`. A `shortcut` row is scored on the action and the step's keys.
//! 5. Run `restore.shell`, whether the row was right or wrong. With `act`, settings rows read
//!    their `restore.keys` with `defaults read -g` before and after and report a difference;
//!    the runner never writes settings.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use wingsuit_decide::Router;
use wingsuit_hands::Driver;
use wingsuit_pilot::agent::AgentCtx;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::plan::{self, shortcut_for};
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_pilot::ui::NullUi;
use wingsuit_proto::screen::{ActionKind, WindowInfo, WindowSnapshot};
use wingsuit_trace::Tracer;

use super::quick::percentile;
use super::score::{Accuracy, Confusion};
use super::{EvalEnv, ShOutcome, load_jsonl, sh};

/// Why a send-mode row (or a task that mails) was skipped.
pub const NO_MAIL_ADDRESS: &str = "no evals.mail_test_address";
/// The command-accuracy target, in percent.
pub const TARGET_PCT: f64 = 90.0;
/// One step's limit. An unsure pick asks, and nobody answers here, so it ends at once.
const ROW_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a row waits for its app's window after `open`.
const WINDOW_WAIT: Duration = Duration::from_secs(5);
const WINDOW_POLL: Duration = Duration::from_millis(250);

// ---------------------------------------------------------------- data

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowMode {
    Read,
    Change,
    Send,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RowSetup {
    #[serde(default)]
    pub open: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub shell: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Expect {
    /// An `ActionKind` in snake case.
    pub action: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub label_any: Option<Vec<String>>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub keys: Option<String>,
}

impl Expect {
    /// Every accepted label; empty when the row matches on role alone.
    pub fn labels(&self) -> Vec<&str> {
        let mut out: Vec<&str> = self.label.iter().map(String::as_str).collect();
        out.extend(self.label_any.iter().flatten().map(String::as_str));
        out
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Restore {
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub shell: Option<String>,
    /// Settings rows: comma-separated global defaults keys.
    #[serde(default)]
    pub keys: Option<String>,
}

/// One row of `commands.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandRow {
    pub id: String,
    /// The app's bundle id.
    pub app: String,
    pub setup: RowSetup,
    pub utterance: String,
    pub expect: Expect,
    pub mode: RowMode,
    #[serde(default)]
    pub creates: Option<serde_json::Value>,
    #[serde(default)]
    pub restore: Option<Restore>,
}

impl CommandRow {
    /// The app part of the id: `mail` for `mail-013`.
    pub fn app_key(&self) -> &str {
        self.id.split('-').next().unwrap_or(&self.id)
    }
}

pub fn load(path: &Path) -> Result<Vec<CommandRow>> {
    load_jsonl(path)
}

// ---------------------------------------------------------------- options and report

/// Where the utterance comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    /// The row's text, as typed.
    Text,
    /// The row's text spoken with `say -o` and heard by the app's file transcriber.
    Voice,
}

pub struct CommandsOpts {
    pub mode: InputMode,
    /// Only rows whose app key (`mail`) or bundle id is this.
    pub app: Option<String>,
    /// Perform the action (`dry_run = false`); otherwise decide and stop before it.
    pub act: bool,
    pub driver: Arc<dyn Driver>,
    pub router: Arc<Router>,
    /// The pilot settings; the runner sets `dry_run`.
    pub pilot: PilotConfig,
    pub env: EvalEnv,
    pub tracer: Tracer,
}

/// One scored row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CommandResult {
    pub id: String,
    pub app: String,
    pub utterance: String,
    /// What the pilot was given: the utterance, or its transcript in voice mode.
    pub heard: String,
    /// The step's outcome kind (`would_do`, `done`, `asked`, …), or `error`.
    pub outcome: String,
    pub action: Option<String>,
    pub label: Option<String>,
    pub role: Option<String>,
    pub correct: bool,
    /// Why it was wrong.
    pub reason: Option<String>,
    pub latency_ms: f64,
    /// A failed restore, or settings that differ afterwards.
    pub restore: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CommandsReport {
    pub results: Vec<CommandResult>,
    pub skipped: Vec<Skipped>,
    pub overall: Accuracy,
    /// By app key (`mail`, `notes`, …).
    pub per_app: BTreeMap<String, Accuracy>,
    pub p50_ms: f64,
    pub p95_ms: f64,
    /// Expected action -> what the step did (its action, or its outcome kind).
    pub action_confusion: BTreeMap<String, BTreeMap<String, usize>>,
}

// ---------------------------------------------------------------- the runner

/// Runs `rows` in order (see the module docs) and scores them.
pub async fn run(opts: &CommandsOpts, rows: &[CommandRow]) -> CommandsReport {
    let mut results = Vec::new();
    let mut skipped = Vec::new();
    let mut confusion = Confusion::<String>::new();
    for (i, row) in rows.iter().enumerate() {
        if let Some(app) = &opts.app
            && !app.eq_ignore_ascii_case(row.app_key())
            && !app.eq_ignore_ascii_case(&row.app)
        {
            continue;
        }
        if row.mode == RowMode::Send && opts.env.mail_test_address.trim().is_empty() {
            skipped.push(Skipped {
                id: row.id.clone(),
                reason: NO_MAIL_ADDRESS.into(),
            });
            continue;
        }
        let opened = match set_up(row, &opts.env).await {
            Ok(opened) => opened,
            Err(why) => {
                skipped.push(Skipped {
                    id: row.id.clone(),
                    reason: format!("setup: {why}"),
                });
                continue;
            }
        };
        let keys = settings_keys(row, opts.act);
        let before = read_defaults(&keys).await;

        let mut result = score_row(opts, row, i as u64 + 1, opened).await;

        let mut notes = Vec::new();
        if let Some(shell) = row.restore.as_ref().and_then(|r| r.shell.as_deref()) {
            let r = sh(shell, &opts.env).await;
            if !r.ok {
                notes.push(format!("restore failed: {}", r.output));
            }
        }
        if !keys.is_empty() {
            let after = read_defaults(&keys).await;
            for ((key, a), (_, b)) in before.iter().zip(&after) {
                if a != b {
                    notes.push(format!(
                        "setting {key} changed ({a:?} -> {b:?}); put it back: {}",
                        row.restore.as_ref().map_or("", |r| r.how.as_str())
                    ));
                }
            }
        }
        if !notes.is_empty() {
            result.restore = Some(notes.join("; "));
        }
        confusion.record(
            row.expect.action.clone(),
            result
                .action
                .clone()
                .unwrap_or_else(|| result.outcome.clone()),
        );
        results.push(result);
    }

    let mut overall = Accuracy::default();
    let mut per_app: BTreeMap<String, Accuracy> = BTreeMap::new();
    for r in &results {
        overall.record(r.correct);
        per_app.entry(r.app.clone()).or_default().record(r.correct);
    }
    let latencies: Vec<f64> = results.iter().map(|r| r.latency_ms).collect();
    CommandsReport {
        overall,
        per_app,
        p50_ms: percentile(&latencies, 50.0),
        p95_ms: percentile(&latencies, 95.0),
        action_confusion: confusion.to_nested(String::clone),
        results,
        skipped,
    }
}

/// `open`, `url`, then `shell`. Returns whether an app was asked to open something.
async fn set_up(row: &CommandRow, env: &EvalEnv) -> Result<bool, String> {
    let mut opened = false;
    let targets = [
        row.setup.open.as_deref().map(expand_home),
        row.setup.url.as_deref().map(|u| env.substitute(u)),
    ];
    for target in targets.into_iter().flatten() {
        // `-g`: in the background, never activating the app.
        let out = tokio::process::Command::new("open")
            .args(["-g", "-b", &row.app])
            .arg(&target)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .map_err(|e| format!("open: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "open {target}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        opened = true;
    }
    if let Some(shell) = &row.setup.shell {
        let ShOutcome { ok, output } = sh(shell, env).await;
        if !ok {
            return Err(if output.is_empty() {
                "the setup script failed".into()
            } else {
                output
            });
        }
    }
    Ok(opened)
}

fn expand_home(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(rest) => format!(
            "{}/{rest}",
            std::env::var("HOME")
                .unwrap_or_default()
                .trim_end_matches('/')
        ),
        None => path.to_string(),
    }
}

async fn score_row(
    opts: &CommandsOpts,
    row: &CommandRow,
    utterance: u64,
    opened: bool,
) -> CommandResult {
    let mut result = CommandResult {
        id: row.id.clone(),
        app: row.app_key().to_string(),
        utterance: row.utterance.clone(),
        heard: row.utterance.clone(),
        outcome: "error".into(),
        action: None,
        label: None,
        role: None,
        correct: false,
        reason: None,
        latency_ms: 0.0,
        restore: None,
    };
    let heard = match opts.mode {
        InputMode::Text => Ok(row.utterance.clone()),
        InputMode::Voice => voice_utterance(&row.utterance).await,
    };
    let heard = match heard {
        Ok(h) => h,
        Err(e) => {
            result.reason = Some(format!("voice: {e:#}"));
            return result;
        }
    };
    result.heard = heard.clone();

    let Some(win) = find_window(opts.driver.as_ref(), &row.app, opened).await else {
        result.reason = Some(format!("no {} window", row.app));
        return result;
    };
    let cfg = PilotConfig {
        dry_run: !opts.act,
        ..opts.pilot.clone()
    };
    let (ctx, inbox) = AgentCtx::new(
        "A",
        opts.driver.clone(),
        opts.router.clone(),
        Arc::new(NullUi),
        opts.tracer.clone(),
        Arc::new(cfg),
    );
    // Nobody answers a question here: an unsure pick ends as "asked" at once.
    drop(inbox);
    let snap = match opts.driver.snapshot(&ctx.session, win.win).await {
        Ok(s) => s,
        Err(e) => {
            result.reason = Some(format!("snapshot: {e}"));
            let _ = opts.driver.end_session(&ctx.session).await;
            return result;
        }
    };
    let intent = intent_for(&heard, utterance);
    let keys = intent.keys.clone();
    let started = Instant::now();
    let out = tokio::time::timeout(ROW_TIMEOUT, run_step(&ctx, &win, &intent)).await;
    result.latency_ms = started.elapsed().as_secs_f64() * 1e3;
    let _ = opts.driver.end_session(&ctx.session).await;
    let out = match out {
        Ok(out) => out,
        Err(_) => {
            ctx.cancel.cancel();
            result.reason = Some(format!("timed out after {} s", ROW_TIMEOUT.as_secs()));
            return result;
        }
    };
    judge(&mut result, &out, &row.expect, &snap, keys.as_deref());
    result
}

/// The intent the pilot would build for the first task in `text`.
fn intent_for(text: &str, utterance: u64) -> Intent {
    let spec = plan::split(&wingsuit_pilot::spans::segment(text))
        .into_iter()
        .next();
    let (text, dictation) = match spec {
        Some(s) => (s.text, s.dictation),
        None => (text.to_string(), None),
    };
    Intent {
        utterance,
        hint: plan::hint_for(&text, dictation.is_some()),
        keys: shortcut_for(&text).map(str::to_string),
        dictation,
        text,
        phase: Phase::EndOfTurn,
    }
}

/// The row's window: focused and on screen first, then on screen, then any. After an `open`
/// it waits up to [`WINDOW_WAIT`] for one to appear.
async fn find_window(driver: &dyn Driver, bundle_id: &str, wait: bool) -> Option<WindowInfo> {
    let deadline = tokio::time::Instant::now() + if wait { WINDOW_WAIT } else { Duration::ZERO };
    loop {
        if let Ok(windows) = driver.list_windows().await {
            let mut mine: Vec<WindowInfo> = windows
                .into_iter()
                .filter(|w| w.bundle_id == bundle_id)
                .collect();
            mine.sort_by_key(|w| (!(w.focused && w.on_screen), !w.on_screen));
            if let Some(w) = mine.into_iter().next() {
                return Some(w);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(WINDOW_POLL).await;
    }
}

fn action_name(a: ActionKind) -> String {
    serde_json::to_value(a)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{a:?}").to_lowercase())
}

/// `cmd+shift+n` and `Cmd + Shift + N` are the same chord.
fn chord(keys: &str) -> String {
    keys.to_lowercase().replace(' ', "")
}

fn judge(
    result: &mut CommandResult,
    out: &StepOutcome,
    expect: &Expect,
    snap: &WindowSnapshot,
    keys: Option<&str>,
) {
    result.outcome = out.kind().to_string();
    let (action, label) = match out {
        StepOutcome::Done { action, label, .. } | StepOutcome::WouldDo { action, label, .. } => {
            (action_name(*action), label.clone())
        }
        other => {
            result.reason = Some(format!("{other:?}"));
            return;
        }
    };
    result.action = Some(action.clone());
    result.label = Some(label.clone());
    // The chosen label's role in the snapshot: the expected one if any element with that
    // label has it, else the first.
    let roles: Vec<&str> = snap
        .elements
        .iter()
        .filter(|e| e.label.eq_ignore_ascii_case(&label))
        .map(|e| e.role.as_str())
        .collect();
    let role = expect
        .role
        .as_deref()
        .and_then(|want| roles.iter().find(|r| **r == want))
        .or(roles.first())
        .map(|r| r.to_string());
    result.role = role.clone();

    // An `open` aimed inside a window is a click (the pilot's own rule).
    let action_ok = action == expect.action || (expect.action == "open" && action == "click");
    let wrong = if !action_ok {
        Some(format!("action: got {action}, want {}", expect.action))
    } else if expect.action == "shortcut" {
        let want = expect.keys.as_deref().map(chord);
        (keys.map(chord) != want).then(|| {
            format!(
                "keys: got {}, want {}",
                keys.unwrap_or("none"),
                expect.keys.as_deref().unwrap_or("none")
            )
        })
    } else {
        let labels = expect.labels();
        if !labels.is_empty() && !labels.iter().any(|l| l.eq_ignore_ascii_case(&label)) {
            Some(format!("label: got {label}, want {}", labels.join(" | ")))
        } else if let Some(want) = &expect.role
            && role.as_deref() != Some(want.as_str())
        {
            Some(format!(
                "role: got {}, want {want}",
                role.as_deref().unwrap_or("none")
            ))
        } else {
            None
        }
    };
    result.correct = wrong.is_none();
    result.reason = wrong;
}

/// Copies the fixtures to `~/WingsuitTests/`, starts the embedded cua-driver and runs `rows`
/// with the configured picker, tracing to `traces.db`. Drives real apps: only
/// `wingsuit eval commands` calls it.
pub async fn run_live(
    cfg: &crate::config::Config,
    mode: InputMode,
    app: Option<String>,
    act: bool,
    env: EvalEnv,
    rows: &[CommandRow],
) -> Result<CommandsReport> {
    use wingsuit_hands::cua::{CuaMcpDriver, find_binary};
    super::copy_fixtures(&env.fixtures_dir(), &crate::paths::tests_dir())?;
    let sink = wingsuit_trace::SqliteSink::open(&crate::paths::traces_db())?;
    let tracer = Tracer::new(
        format!("eval-commands-{}", wingsuit_proto::clock::now_ns()),
        Arc::new(sink),
    );
    let router = super::live_router(cfg, tracer.clone())?;
    let binary =
        find_binary().context("cua-driver is not installed. Run ./install.sh to install 0.76.3")?;
    let socket = crate::paths::home().join(format!("cua-eval-{}.sock", std::process::id()));
    let driver = Arc::new(
        CuaMcpDriver::start(binary, socket)
            .await
            .context("starting the embedded cua-driver daemon")?,
    );
    let opts = CommandsOpts {
        mode,
        app,
        act,
        driver: driver.clone(),
        router,
        pilot: crate::convert::pilot_config(cfg),
        env,
        tracer: tracer.clone(),
    };
    let report = run(&opts, rows).await;
    drop(opts);
    if let Ok(d) = Arc::try_unwrap(driver) {
        d.shutdown().await;
    }
    tracer.flush();
    Ok(report)
}

// ---------------------------------------------------------------- settings rows

/// The defaults keys to compare: settings rows, and only when the runner acts.
fn settings_keys(row: &CommandRow, act: bool) -> Vec<String> {
    if !act {
        return Vec::new();
    }
    row.restore
        .as_ref()
        .and_then(|r| r.keys.as_deref())
        .map(|k| {
            k.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// `defaults read -g KEY` for each key (read-only). A key that is not set reads as `None`.
async fn read_defaults(keys: &[String]) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    for key in keys {
        let value = tokio::process::Command::new("defaults")
            .args(["read", "-g", key])
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        out.push((key.clone(), value));
    }
    out
}

// ---------------------------------------------------------------- voice

/// Speaks `text` into a file with `say -o` (nothing plays), converts it to 16 kHz mono and
/// returns what the app's file transcriber heard (its last final, else its last line).
pub async fn voice_utterance(text: &str) -> Result<String> {
    let app = crate::sidecars::repo_root().join(crate::bench::run::APP_BINARY);
    if !app.is_file() {
        bail!("{} is missing; build it with make app", app.display());
    }
    let dir = std::env::temp_dir().join(format!("wingsuit-eval-voice-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let aiff = dir.join("utt.aiff");
    let wav = dir.join("utt.wav");
    let lines = async {
        run_tool(
            tokio::process::Command::new("say")
                .arg("-o")
                .arg(&aiff)
                .arg("--")
                .arg(text),
            "say",
        )
        .await?;
        run_tool(
            tokio::process::Command::new("afconvert")
                .args(["-f", "WAVE", "-d", "LEI16@16000", "-c", "1"])
                .arg(&aiff)
                .arg(&wav),
            "afconvert",
        )
        .await?;
        crate::bench::run::transcribe_file(&app, &wav, false).await
    }
    .await;
    let _ = std::fs::remove_dir_all(&dir);
    let lines = lines?;
    lines
        .iter()
        .rev()
        .find(|l| l.r#final)
        .or(lines.last())
        .map(|l| l.text.clone())
        .context("the transcriber heard nothing")
}

async fn run_tool(cmd: &mut tokio::process::Command, what: &str) -> Result<()> {
    let out = cmd
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .with_context(|| format!("start {what}"))?;
    if !out.status.success() {
        bail!(
            "{what} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

// ---------------------------------------------------------------- table

/// Per app, then overall, with the 90% target and the step latency.
pub fn render_table(r: &CommandsReport) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<10}  {:>5}  {:>7}  {:>9}",
        "app", "n", "correct", "pct"
    );
    for (app, acc) in &r.per_app {
        let _ = writeln!(
            out,
            "{app:<10}  {:>5}  {:>7}  {:>8.1}%",
            acc.n,
            acc.correct,
            acc.pct()
        );
    }
    let _ = writeln!(
        out,
        "{:<10}  {:>5}  {:>7}  {:>8.1}%  (target {TARGET_PCT:.0}%)",
        "overall",
        r.overall.n,
        r.overall.correct,
        r.overall.pct()
    );
    let _ = writeln!(
        out,
        "step latency p50 {:.1} ms, p95 {:.1} ms; skipped {}",
        r.p50_ms,
        r.p95_ms,
        r.skipped.len()
    );
    out
}
