//! The tasks runner: each `evals/tasks/*.toml` task is set up, sent through the runtime as
//! typed text, checked and cleaned up, under the runner contract in `evals/README.md`:
//! - a task that `requires = ["mail_test_address"]` is skipped while the address is empty;
//! - a failing `setup` command skips the task, and nothing runs after it;
//! - `check` runs after a successful setup, and `cleanup` always runs after a successful setup,
//!   whether the check passed, failed or the task timed out.
//!
//! A task's time runs from the typed instruction until the pilot is idle again; its steps are
//! the `driver.action` spans in that window. The target is 120 s per task.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{HotkeyAction, ShellMsg};
use wingsuit_trace::names;
use wingsuit_trace::span::{MemorySink, SpanSink};
use wingsuit_trace::sqlite::SqliteSink;

use super::commands::NO_MAIL_ADDRESS;
use super::quick::percentile;
use super::score::Accuracy;
use super::{EvalEnv, sh};
use crate::config::Config;
use crate::link::Inbound;
use crate::paths;
use crate::runtime::{EarsChoice, RunOpts, Runtime, TraceChoice};

/// The per-task time target, in seconds.
pub const TARGET_S: f64 = 120.0;
/// How long the pilot gets to take the instruction in.
const TAKEN: Duration = Duration::from_secs(2);
/// How long the pilot gets to stop after Esc Esc at a timeout.
const STOP_WAIT: Duration = Duration::from_secs(5);
const NS_PER_S: f64 = 1e9;
/// Why a task was skipped: the pilot never got back to idle after an earlier task.
pub const PILOT_BUSY: &str =
    "the pilot is still busy with an earlier task after Esc Esc; this and the rest did not run";

/// One `evals/tasks/NN-name.toml` file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskDef {
    pub id: String,
    pub title: String,
    pub category: String,
    /// Typed into the runtime; `$MAIL_TEST_ADDRESS` is substituted.
    pub instruction: String,
    pub human_min_steps: u32,
    pub timeout_s: u64,
    pub setup: Vec<String>,
    pub check: String,
    #[serde(default)]
    pub cleanup: Option<String>,
    #[serde(default)]
    pub requires: Vec<String>,
}

/// Every `*.toml` in `dir`, sorted by id.
pub fn load_dir(dir: &Path) -> Result<Vec<TaskDef>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "toml") {
            let text = std::fs::read_to_string(&path)?;
            let def: TaskDef =
                toml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
            out.push(def);
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct TasksOpts {
    pub env: EvalEnv,
    /// Only the task with this id.
    pub only: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TaskResult {
    pub id: String,
    pub category: String,
    pub success: bool,
    /// Why the task did not run.
    pub skipped: Option<String>,
    pub timed_out: bool,
    pub time_s: f64,
    /// `driver.action` spans while the task ran.
    pub steps: usize,
    pub human_min_steps: u32,
    /// `steps - human_min_steps`.
    pub over_human: i64,
    /// The check's output when it failed.
    pub check: Option<String>,
    /// The cleanup's output when it failed.
    pub cleanup: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TasksReport {
    pub results: Vec<TaskResult>,
    /// Over the tasks that ran.
    pub success: Accuracy,
    /// Succeeded within [`TARGET_S`].
    pub within_target: Accuracy,
    pub p50_s: f64,
    pub p95_s: f64,
    /// Spans the live run could not write to `traces.db`.
    pub trace_error: Option<String>,
}

/// Runs `tasks` one after another through `rt`, counting steps from the spans in `sink` (the
/// runtime's trace sink).
pub async fn run(
    rt: &Runtime,
    sink: &MemorySink,
    opts: &TasksOpts,
    tasks: &[TaskDef],
) -> TasksReport {
    let env = &opts.env;
    let mut results = Vec::new();
    // Once the pilot cannot be stopped, no task may start: its steps window would count the
    // earlier task's actions, and it would act on top of them.
    let mut stuck = false;
    for t in tasks {
        if opts.only.as_ref().is_some_and(|only| *only != t.id) {
            continue;
        }
        let mut result = TaskResult {
            id: t.id.clone(),
            category: t.category.clone(),
            success: false,
            skipped: None,
            timed_out: false,
            time_s: 0.0,
            steps: 0,
            human_min_steps: t.human_min_steps,
            over_human: 0,
            check: None,
            cleanup: None,
        };
        if t.requires.iter().any(|r| r == "mail_test_address")
            && env.mail_test_address.trim().is_empty()
        {
            result.skipped = Some(NO_MAIL_ADDRESS.into());
            results.push(result);
            continue;
        }
        if stuck || !rt.pilot().idle(STOP_WAIT).await {
            stuck = true;
            result.skipped = Some(PILOT_BUSY.into());
            results.push(result);
            continue;
        }
        let mut failed_setup = None;
        for cmd in &t.setup {
            let out = sh(cmd, env).await;
            if !out.ok {
                failed_setup = Some(format!("setup: {}", out.output));
                break;
            }
        }
        if let Some(why) = failed_setup {
            result.skipped = Some(why);
            results.push(result);
            continue;
        }

        let instruction = env.substitute(&t.instruction);
        let start = now_ns();
        rt.tracer()
            .mark_at(names::TASK_START, start, None, None, json!({"task": t.id}));
        rt.push_shell(Inbound::Msg(ShellMsg::UserTyped {
            text: instruction.clone(),
            t_ns: start,
        }))
        .await;
        let mut status = rt.pilot().status.clone();
        let _ = tokio::time::timeout(
            TAKEN,
            status.wait_for(|s| s.busy || s.you_said == instruction),
        )
        .await;
        let finished = rt.pilot().idle(Duration::from_secs(t.timeout_s)).await;
        let end = now_ns();
        if !finished {
            rt.push_shell(Inbound::Msg(ShellMsg::Hotkey {
                action: HotkeyAction::EscEsc,
                t_ns: end,
            }))
            .await;
            stuck = !rt.pilot().idle(STOP_WAIT).await;
        }
        rt.tracer().mark_at(
            names::TASK_DONE,
            end,
            None,
            None,
            json!({"task": t.id, "timed_out": !finished}),
        );
        result.timed_out = !finished;
        result.time_s = (end - start) as f64 / NS_PER_S;
        result.steps = sink
            .spans()
            .iter()
            .filter(|s| s.name == names::DRIVER_ACTION && start <= s.start_ns && s.start_ns <= end)
            .count();
        result.over_human = result.steps as i64 - i64::from(t.human_min_steps);

        let check = sh(&t.check, env).await;
        result.success = finished && check.ok;
        if !check.ok {
            result.check = Some(check.output);
        }
        if let Some(cleanup) = &t.cleanup {
            let out = sh(cleanup, env).await;
            if !out.ok {
                result.cleanup = Some(out.output);
            }
        }
        results.push(result);
    }

    let mut success = Accuracy::default();
    let mut within_target = Accuracy::default();
    let mut times = Vec::new();
    for r in results.iter().filter(|r| r.skipped.is_none()) {
        success.record(r.success);
        within_target.record(r.success && r.time_s <= TARGET_S);
        times.push(r.time_s);
    }
    TasksReport {
        p50_s: percentile(&times, 50.0),
        p95_s: percentile(&times, 95.0),
        results,
        success,
        within_target,
        trace_error: None,
    }
}

/// Copies the fixtures to `~/WingsuitTests/`, starts the real runtime (cua-driver, the
/// configured deciders and LLMs, no shell socket, no ears) and runs the tasks. The spans are
/// saved to `traces.db` under the runtime's run id. Drives real apps: only
/// `wingsuit eval tasks` calls it.
pub async fn run_live(cfg: Config, opts: &TasksOpts, tasks: &[TaskDef]) -> Result<TasksReport> {
    let directory = paths::tests_dir();
    super::copy_fixtures(&opts.env.fixtures_dir(), &directory)?;
    let sink = Arc::new(MemorySink::new());
    let rt = Runtime::start_with_search_folder(
        cfg,
        RunOpts {
            socket: None,
            trace: TraceChoice::Memory(sink.clone()),
            ears: EarsChoice::Off,
            ..RunOpts::default()
        },
        directory,
    )
    .await?;
    let mut report = run(&rt, &sink, opts, tasks).await;
    let run_id = rt.tracer().run_id().to_string();
    rt.shutdown().await;
    let db = paths::traces_db();
    let store = SqliteSink::open(&db)?;
    for mut s in sink.spans() {
        s.run = run_id.clone();
        store.record(s);
    }
    store.flush();
    report.trace_error = super::trace_error(store.dropped(), store.last_error(), &db);
    Ok(report)
}

/// One line per task, then the success rate and the time target.
pub fn render_table(r: &TasksReport) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<28}  {:>7}  {:>8}  {:>5}  {:>5}",
        "task", "result", "time_s", "steps", "over"
    );
    for t in &r.results {
        let verdict = match (&t.skipped, t.success, t.timed_out) {
            (Some(_), ..) => "skipped",
            (None, true, _) => "ok",
            (None, false, true) => "timeout",
            (None, false, false) => "failed",
        };
        let _ = writeln!(
            out,
            "{:<28}  {verdict:>7}  {:>8.1}  {:>5}  {:>+5}",
            t.id, t.time_s, t.steps, t.over_human
        );
    }
    let _ = writeln!(
        out,
        "success {}/{} ({:.1}%), within {TARGET_S:.0} s {}/{}; time p50 {:.1} s, p95 {:.1} s",
        r.success.correct,
        r.success.n,
        r.success.pct(),
        r.within_target.correct,
        r.within_target.n,
        r.p50_s,
        r.p95_s
    );
    if let Some(e) = &r.trace_error {
        let _ = writeln!(out, "warning: {e}");
    }
    out
}
