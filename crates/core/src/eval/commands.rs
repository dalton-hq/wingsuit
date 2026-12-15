//! The commands runner: one utterance per row of `evals/commands/commands.jsonl`, one pilot
//! step each, scored on the element and action the step chose.
//!
//! For each row, under the runner contract in `evals/README.md`:
//! 1. Skip it, before anything runs, when its app is filtered out, when its app is on the
//!    blackout list (the pilot's own check, so no window of it is listed or captured), when it
//!    uses `$MAIL_TEST_ADDRESS` (or sends) and `evals.mail_test_address` is empty
//!    ([`NO_MAIL_ADDRESS`]), or when its `setup.open` is not under `~/WingsuitTests/`.
//! 2. With `act`, record every setting in its `restore.keys` ([`Settings`]). One that cannot be
//!    read could not be put back, so the row is skipped.
//! 3. Set it up: `setup.before` runs, then `setup.open` and `setup.url` open in the row's app in
//!    the background ([`Opener`]: `open -g -b`, never activating it), then `setup.shell` runs. A
//!    failure skips the row with the setup's message, and nothing runs after it.
//! 4. Find the app's window, check its bundle against the blackout list again, snapshot it, and
//!    run one [`run_step`] with `dry_run = !act`.
//! 5. Score it: the action matches `expect.action`, the chosen label is `expect.label` or one
//!    of `expect.label_any` (case-insensitive), an element with that label in the snapshot has
//!    `expect.role` (an ambiguous lookup is noted on the row), and a `type` row types
//!    `expect.text`. A `shortcut` row is scored on the action and the step's keys.
//! 6. Restore, whether the row was right, wrong, timed out or interrupted: write back every
//!    recorded setting that changed, then run `restore.shell`.
//!
//! Ctrl-C ([`CommandsOpts::interrupt`]) stops the row in progress, restores it and ends the run.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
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
use super::{EvalEnv, ShOutcome, load_jsonl, sh, sh_restore};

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
    /// One shell command that runs before `open` and `url`: it records what is open first, so
    /// `restore` can tell the windows the row opened from the user's by id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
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
    /// Opens `setup.open` and `setup.url`: [`SystemOpener`] live.
    pub opener: Arc<dyn Opener>,
    /// Reads and puts back settings rows' `restore.keys` under `act`: [`Defaults`] live.
    pub settings: Arc<dyn Settings>,
    /// Cancelled on Ctrl-C: the row in progress is stopped and restored, and no row runs after.
    pub interrupt: CancellationToken,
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
    /// What restore did: settings put back, or a restore that failed.
    pub restore: Option<String>,
    /// A caveat on the score, such as a role lookup that was ambiguous.
    pub note: Option<String>,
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
    /// Ctrl-C stopped the run: the rows after the interrupted one did not run.
    pub interrupted: bool,
    /// Spans the live run could not write to `traces.db`.
    pub trace_error: Option<String>,
}

// ---------------------------------------------------------------- the runner

/// Why a row was skipped before anything ran, or `None` to run it. Every check here comes before
/// setup, so a skipped row opens, captures and changes nothing.
fn refuse(opts: &CommandsOpts, row: &CommandRow) -> Option<String> {
    // The pilot's own gate (`step.rs`), checked before any window is listed or captured.
    if !opts.pilot.blackout_list().allows(&row.app) {
        return Some(format!(
            "blackout: {} is on the blackout list; nothing was opened or captured",
            row.app
        ));
    }
    if opts.env.mail_test_address.trim().is_empty() && needs_mail_address(row) {
        return Some(NO_MAIL_ADDRESS.into());
    }
    if let Some(open) = &row.setup.open
        && !under_tests_dir(open)
    {
        return Some(format!(
            "setup.open {open} is not under ~/WingsuitTests/; opened nothing"
        ));
    }
    None
}

/// A send row, or a row whose setup or utterance uses `$MAIL_TEST_ADDRESS`.
pub fn needs_mail_address(row: &CommandRow) -> bool {
    const VAR: &str = "$MAIL_TEST_ADDRESS";
    let s = &row.setup;
    row.mode == RowMode::Send
        || row.utterance.contains(VAR)
        || [&s.before, &s.open, &s.url, &s.shell]
            .into_iter()
            .flatten()
            .any(|t| t.contains(VAR))
}

/// `~/WingsuitTests/…` (or `$HOME/WingsuitTests/…`) with no `..` in it.
fn under_tests_dir(path: &str) -> bool {
    let home = std::env::var("HOME").unwrap_or_default();
    let home = home.trim_end_matches('/');
    let rest = path
        .strip_prefix("~/WingsuitTests/")
        .or_else(|| {
            (!home.is_empty())
                .then(|| path.strip_prefix(&format!("{home}/WingsuitTests/")))
                .flatten()
        })
        .or_else(|| path.strip_prefix("$HOME/WingsuitTests/"));
    rest.is_some_and(|r| !r.split('/').any(|part| part == ".."))
}

/// Runs `rows` in order (see the module docs) and scores them.
pub async fn run(opts: &CommandsOpts, rows: &[CommandRow]) -> CommandsReport {
    let mut results = Vec::new();
    let mut skipped = Vec::new();
    let mut confusion = Confusion::<String>::new();
    let mut interrupted = false;
    for (i, row) in rows.iter().enumerate() {
        if opts.interrupt.is_cancelled() {
            interrupted = true;
            break;
        }
        if let Some(app) = &opts.app
            && !app.eq_ignore_ascii_case(row.app_key())
            && !app.eq_ignore_ascii_case(&row.app)
        {
            continue;
        }
        if let Some(reason) = refuse(opts, row) {
            skipped.push(Skipped {
                id: row.id.clone(),
                reason,
            });
            continue;
        }
        // Under --act, every setting the row may change is recorded first. One that cannot be
        // read could not be put back, so the row does not run.
        let before = match record_settings(opts, row).await {
            Ok(before) => before,
            Err(why) => {
                skipped.push(Skipped {
                    id: row.id.clone(),
                    reason: why,
                });
                continue;
            }
        };
        let opened = match set_up(row, &opts.env, opts.opener.as_ref()).await {
            Ok(opened) => opened,
            Err(why) => {
                skipped.push(Skipped {
                    id: row.id.clone(),
                    reason: format!("setup: {why}"),
                });
                continue;
            }
        };

        let mut result = tokio::select! {
            r = score_row(opts, row, i as u64 + 1, opened) => r,
            () = opts.interrupt.cancelled() => {
                interrupted = true;
                interrupted_result(row)
            }
        };

        // Restore runs after every row whose setup succeeded: right, wrong, timed out or
        // interrupted.
        let how = row.restore.as_ref().map(|r| r.how.as_str());
        let mut notes = restore_settings(opts, &before, how).await;
        if let Some(shell) = row.restore.as_ref().and_then(|r| r.shell.as_deref()) {
            let r = sh_restore(shell, &opts.env).await;
            if !r.ok {
                notes.push(format!("restore failed: {}", r.output));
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
        if interrupted {
            break;
        }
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
        interrupted,
        trace_error: None,
    }
}

fn interrupted_result(row: &CommandRow) -> CommandResult {
    CommandResult {
        id: row.id.clone(),
        app: row.app_key().to_string(),
        utterance: row.utterance.clone(),
        heard: row.utterance.clone(),
        outcome: "interrupted".into(),
        action: None,
        label: None,
        role: None,
        correct: false,
        reason: Some("interrupted (Ctrl-C)".into()),
        latency_ms: 0.0,
        restore: None,
        note: None,
    }
}

/// The settings a row may change and their values before it ran. Empty unless the runner acts
/// on a row with `restore.keys`.
async fn record_settings(
    opts: &CommandsOpts,
    row: &CommandRow,
) -> Result<Vec<(SettingKey, SettingValue)>, String> {
    let mut out = Vec::new();
    for spec in settings_keys(row, opts.act) {
        let key = SettingKey::parse(&spec)
            .ok_or_else(|| format!("cannot record setting {spec:?}: not KEY or DOMAIN KEY"))?;
        let value = opts.settings.read(&key).await.map_err(|e| {
            format!("cannot record {key} before changing it, so it could not be put back: {e}")
        })?;
        out.push((key, value));
    }
    Ok(out)
}

/// Puts back every recorded setting that differs now, and checks that the stored value took.
/// Some settings (the Dock, the appearance) show a stored value only later, so a write-back
/// note always says what to check on screen: the row's `how`.
async fn restore_settings(
    opts: &CommandsOpts,
    before: &[(SettingKey, SettingValue)],
    how: Option<&str>,
) -> Vec<String> {
    let mut notes = Vec::new();
    // Whether a setting may be off on screen: written back, or unreadable now.
    let mut check = false;
    for (key, was) in before {
        let now = match opts.settings.read(key).await {
            Ok(now) => now,
            Err(e) => {
                check = true;
                notes.push(format!("could not read {key} to restore it to {was}: {e}"));
                continue;
            }
        };
        if &now == was {
            continue;
        }
        check = true;
        let back = match opts.settings.write(key, was).await {
            Ok(()) => opts.settings.read(key).await,
            Err(e) => Err(e),
        };
        notes.push(match back {
            Ok(v) if &v == was => format!("stored {key} written back to {was} (it was {now})"),
            Ok(v) => format!("restore failed: {key} is {v}, was {was}"),
            Err(e) => format!("restore failed: {key} back to {was}: {e}"),
        });
    }
    if check {
        match how.map(str::trim).filter(|h| !h.is_empty()) {
            Some(how) => notes.push(format!("check the screen: {how}")),
            None => notes.push("check the screen: the setting may show its old value".into()),
        }
    }
    notes
}

/// `before`, `open`, `url`, then `shell`. Returns whether an app was asked to open something.
async fn set_up(row: &CommandRow, env: &EvalEnv, opener: &dyn Opener) -> Result<bool, String> {
    if let Some(before) = &row.setup.before {
        let ShOutcome { ok, output } = sh(before, env).await;
        if !ok {
            return Err(if output.is_empty() {
                "the before script failed".into()
            } else {
                output
            });
        }
    }
    let mut opened = false;
    let targets = [
        row.setup.open.as_deref().map(expand_home),
        row.setup.url.as_deref().map(|u| env.substitute(u)),
    ];
    for target in targets.into_iter().flatten() {
        opener.open(&row.app, &target).await?;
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
        note: None,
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
    // The window's own bundle, checked again before anything captures it.
    if !opts.pilot.blackout_list().allows(&win.bundle_id) {
        result.outcome = "blocked".into();
        result.reason = Some(format!(
            "blackout: {} is on the blackout list; not captured",
            win.bundle_id
        ));
        return result;
    }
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
    let typed = intent.dictation.clone();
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
    judge(
        &mut result,
        &out,
        &row.expect,
        &snap,
        keys.as_deref(),
        typed.as_deref(),
    );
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

/// Scores one step. `keys` is the chord the step would press and `typed` the text it would
/// type (the intent's dictation, which `run_step` types for a `type` action).
fn judge(
    result: &mut CommandResult,
    out: &StepOutcome,
    expect: &Expect,
    snap: &WindowSnapshot,
    keys: Option<&str>,
    typed: Option<&str>,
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
    // label has it, else the first. The step does not report which element it chose, so when
    // the label's elements have different roles the lookup is a guess, and the row says so.
    let roles: Vec<&str> = snap
        .elements
        .iter()
        .filter(|e| e.label.eq_ignore_ascii_case(&label))
        .map(|e| e.role.as_str())
        .collect();
    let mut distinct: Vec<&str> = roles.clone();
    distinct.sort_unstable();
    distinct.dedup();
    if distinct.len() > 1 {
        result.note = Some(format!(
            "role lookup ambiguous: {} elements labelled {label:?} have roles {}",
            roles.len(),
            distinct.join(", ")
        ));
    }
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
        } else if let Some(want) = expect.text.as_deref().filter(|_| expect.action == "type")
            && !typed.is_some_and(|t| t.trim().eq_ignore_ascii_case(want.trim()))
        {
            Some(format!(
                "text: got {}, want {want:?}",
                typed.map_or_else(|| "none".to_string(), |t| format!("{t:?}"))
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
    let db = crate::paths::traces_db();
    let sink = Arc::new(wingsuit_trace::SqliteSink::open(&db)?);
    let tracer = Tracer::new(
        format!("eval-commands-{}", wingsuit_proto::clock::now_ns()),
        sink.clone(),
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
        opener: Arc::new(SystemOpener),
        settings: Arc::new(Defaults),
        interrupt: CancellationToken::new(),
    };
    // Ctrl-C stops the row in progress, restores what it changed and ends the run.
    let on_ctrl_c = {
        let token = opts.interrupt.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                eprintln!("Ctrl-C: restoring the current row, then stopping");
                token.cancel();
            }
        })
    };
    let mut report = run(&opts, rows).await;
    on_ctrl_c.abort();
    drop(opts);
    if let Ok(d) = Arc::try_unwrap(driver) {
        d.shutdown().await;
    }
    tracer.flush();
    report.trace_error = super::trace_error(sink.dropped(), sink.last_error(), &db);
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
    for res in &r.results {
        if let Some(note) = &res.restore {
            let _ = writeln!(out, "restore  {}  {note}", res.id);
        }
    }
    if r.interrupted {
        let _ = writeln!(
            out,
            "interrupted: the rows after the last one shown did not run"
        );
    }
    if let Some(e) = &r.trace_error {
        let _ = writeln!(out, "warning: {e}");
    }
    out
}

// ---------------------------------------------------------------- the host: opening and settings

/// Opens a file or URL in an app without activating it.
#[async_trait]
pub trait Opener: Send + Sync {
    async fn open(&self, bundle_id: &str, target: &str) -> Result<(), String>;
}

/// `open -g -b <bundle> <target>`: an argv, never a shell string; `-g` keeps the app in the
/// background.
pub struct SystemOpener;

#[async_trait]
impl Opener for SystemOpener {
    async fn open(&self, bundle_id: &str, target: &str) -> Result<(), String> {
        let out = tokio::process::Command::new("open")
            .args(["-g", "-b", bundle_id])
            .arg(target)
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .map_err(|e| format!("open: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "open {target}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }
}

/// Records every open and opens nothing (tests).
#[derive(Default)]
pub struct RecordingOpener {
    calls: Mutex<Vec<(String, String)>>,
}

impl RecordingOpener {
    /// `(bundle id, target)` for each open, in order.
    pub fn calls(&self) -> Vec<(String, String)> {
        lock(&self.calls).clone()
    }
}

#[async_trait]
impl Opener for RecordingOpener {
    async fn open(&self, bundle_id: &str, target: &str) -> Result<(), String> {
        lock(&self.calls).push((bundle_id.to_string(), target.to_string()));
        Ok(())
    }
}

/// One `restore.keys` entry: `KEY` in the global domain, or `DOMAIN KEY`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct SettingKey {
    /// `None` is the global domain (`defaults … -g`).
    pub domain: Option<String>,
    pub key: String,
}

impl SettingKey {
    /// `"AppleInterfaceStyle"` or `"com.apple.dock autohide"`; anything else is `None`.
    pub fn parse(spec: &str) -> Option<SettingKey> {
        let words: Vec<&str> = spec.split_whitespace().collect();
        match words.as_slice() {
            [key] => Some(SettingKey {
                domain: None,
                key: (*key).to_string(),
            }),
            [domain, key] => Some(SettingKey {
                domain: Some((*domain).to_string()),
                key: (*key).to_string(),
            }),
            _ => None,
        }
    }

    /// The `defaults` domain argument: the domain, or `-g`.
    fn domain_arg(&self) -> &str {
        self.domain.as_deref().unwrap_or("-g")
    }
}

impl std::fmt::Display for SettingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.domain {
            Some(d) => write!(f, "{d} {}", self.key),
            None => f.write_str(&self.key),
        }
    }
}

/// A setting's value, typed so it can be written back exactly.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum SettingValue {
    /// The key does not exist (`AppleInterfaceStyle` in light mode).
    Unset,
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl std::fmt::Display for SettingValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SettingValue::Unset => f.write_str("unset"),
            SettingValue::String(v) => write!(f, "{v:?}"),
            SettingValue::Int(v) => write!(f, "{v}"),
            SettingValue::Float(v) => write!(f, "{v}"),
            SettingValue::Bool(v) => write!(f, "{v}"),
        }
    }
}

/// Reads and writes the settings a settings row may change.
#[async_trait]
pub trait Settings: Send + Sync {
    /// The current value. An error means it could not be read, so it could not be put back.
    async fn read(&self, key: &SettingKey) -> Result<SettingValue, String>;
    /// Puts `value` back (`Unset` deletes the key).
    async fn write(&self, key: &SettingKey, value: &SettingValue) -> Result<(), String>;
}

/// The user defaults through `defaults read-type|read|write|delete`.
pub struct Defaults;

impl Defaults {
    async fn run(args: &[&str]) -> Result<(bool, String, String), String> {
        // Its own process group, like a restore script: Ctrl-C never cuts a write-back short.
        let out = tokio::process::Command::new("defaults")
            .args(args)
            .stdin(std::process::Stdio::null())
            .process_group(0)
            .output()
            .await
            .map_err(|e| format!("defaults: {e}"))?;
        Ok((
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

#[async_trait]
impl Settings for Defaults {
    async fn read(&self, key: &SettingKey) -> Result<SettingValue, String> {
        let dom = key.domain_arg();
        let (ok, out, err) = Defaults::run(&["read-type", dom, &key.key]).await?;
        if !ok {
            return if err.contains("does not exist") {
                Ok(SettingValue::Unset)
            } else {
                Err(format!("defaults read-type {key}: {err}"))
            };
        }
        let kind = out
            .trim()
            .strip_prefix("Type is ")
            .unwrap_or("")
            .to_string();
        let (ok, out, err) = Defaults::run(&["read", dom, &key.key]).await?;
        if !ok {
            return Err(format!("defaults read {key}: {err}"));
        }
        let text = out.strip_suffix('\n').unwrap_or(&out).to_string();
        let parse_err = |e: &dyn std::fmt::Display| format!("{key}: {kind} {text:?}: {e}");
        match kind.as_str() {
            "string" => Ok(SettingValue::String(text)),
            "integer" => text
                .trim()
                .parse()
                .map(SettingValue::Int)
                .map_err(|e| parse_err(&e)),
            "float" => text
                .trim()
                .parse()
                .map(SettingValue::Float)
                .map_err(|e| parse_err(&e)),
            "boolean" => match text.trim() {
                "1" => Ok(SettingValue::Bool(true)),
                "0" => Ok(SettingValue::Bool(false)),
                other => Err(parse_err(&other)),
            },
            other => Err(format!(
                "{key} is a {other:?} value, which the runner cannot put back"
            )),
        }
    }

    async fn write(&self, key: &SettingKey, value: &SettingValue) -> Result<(), String> {
        let dom = key.domain_arg();
        let k = key.key.as_str();
        let (flag, text) = match value {
            SettingValue::Unset => {
                let (ok, _, err) = Defaults::run(&["delete", dom, k]).await?;
                return if ok || err.contains("does not exist") {
                    Ok(())
                } else {
                    Err(format!("defaults delete {key}: {err}"))
                };
            }
            SettingValue::String(v) => ("-string", v.clone()),
            SettingValue::Int(v) => ("-int", v.to_string()),
            SettingValue::Float(v) => ("-float", v.to_string()),
            SettingValue::Bool(v) => ("-bool", v.to_string()),
        };
        let (ok, _, err) = Defaults::run(&["write", dom, k, flag, &text]).await?;
        if ok {
            Ok(())
        } else {
            Err(format!("defaults write {key}: {err}"))
        }
    }
}

/// Settings in memory (tests): a key never set reads as `Unset`.
#[derive(Default)]
pub struct FakeSettings {
    values: Mutex<BTreeMap<SettingKey, SettingValue>>,
    unreadable: Mutex<Vec<SettingKey>>,
    reads: Mutex<usize>,
    writes: Mutex<Vec<(SettingKey, SettingValue)>>,
}

impl FakeSettings {
    /// Sets a value, as the system would (not counted as a write).
    pub fn set(&self, key: &SettingKey, value: SettingValue) {
        lock(&self.values).insert(key.clone(), value);
    }

    pub fn get(&self, key: &SettingKey) -> SettingValue {
        lock(&self.values)
            .get(key)
            .cloned()
            .unwrap_or(SettingValue::Unset)
    }

    /// Every read of `key` fails from now on.
    pub fn fail_read(&self, key: &SettingKey) {
        lock(&self.unreadable).push(key.clone());
    }

    pub fn reads(&self) -> usize {
        *lock(&self.reads)
    }

    /// Every write the runner made, in order.
    pub fn writes(&self) -> Vec<(SettingKey, SettingValue)> {
        lock(&self.writes).clone()
    }
}

#[async_trait]
impl Settings for FakeSettings {
    async fn read(&self, key: &SettingKey) -> Result<SettingValue, String> {
        *lock(&self.reads) += 1;
        if lock(&self.unreadable).contains(key) {
            return Err(format!("{key} could not be read"));
        }
        Ok(self.get(key))
    }

    async fn write(&self, key: &SettingKey, value: &SettingValue) -> Result<(), String> {
        lock(&self.writes).push((key.clone(), value.clone()));
        self.set(key, value.clone());
        Ok(())
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
