//! Eval runners: score the decision models and the segmenter against the data in `evals/`.
//!
//! The runners are library functions. The `wingsuit eval` subcommand and `make eval` call them.
//! The quick runner sends text to whatever [`Decider`](wingsuit_decide::Decider) it is given.
//! The commands and tasks runners act through whatever driver they are given and run the data's
//! own setup, check and teardown scripts; only their `live` entry points start the real driver,
//! and only `wingsuit eval commands|tasks` calls those.

pub mod commands;
pub mod quick;
pub mod score;
pub mod spans;
pub mod tasks;

use anyhow::{Context, anyhow};
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// What the eval scripts see: `WS_EVALS`, `WS_FIXTURES` and `MAIL_TEST_ADDRESS`
/// (`evals/README.md`, runner contract).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EvalEnv {
    /// The `evals/` directory.
    pub evals_dir: PathBuf,
    /// `evals.mail_test_address`; empty when unset.
    pub mail_test_address: String,
}

/// The address is the user's: never print it.
impl std::fmt::Debug for EvalEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EvalEnv")
            .field("evals_dir", &self.evals_dir)
            .field(
                "mail_test_address",
                &if self.mail_test_address.is_empty() {
                    ""
                } else {
                    "<redacted>"
                },
            )
            .finish()
    }
}

impl EvalEnv {
    /// `evals/tasks/fixtures`.
    pub fn fixtures_dir(&self) -> PathBuf {
        self.evals_dir.join("tasks/fixtures")
    }

    /// The three variables, as exported to every script.
    pub fn vars(&self) -> [(&'static str, String); 3] {
        [
            ("WS_EVALS", self.evals_dir.display().to_string()),
            ("WS_FIXTURES", self.fixtures_dir().display().to_string()),
            ("MAIL_TEST_ADDRESS", self.mail_test_address.clone()),
        ]
    }

    /// `text` with `$MAIL_TEST_ADDRESS` replaced by the address (instructions and URLs).
    pub fn substitute(&self, text: &str) -> String {
        text.replace("$MAIL_TEST_ADDRESS", &self.mail_test_address)
    }
}

/// How a script ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShOutcome {
    pub ok: bool,
    /// stdout then stderr, trimmed.
    pub output: String,
}

/// The longest any one setup, check or teardown script may run.
pub const SCRIPT_TIMEOUT: Duration = Duration::from_secs(120);

/// Runs `script` with `sh -c`, the eval variables exported and stdin closed. A script that
/// cannot start or runs past [`SCRIPT_TIMEOUT`] is a failure, never an error. It stays in the
/// terminal's process group, so a Ctrl-C stops it with the runner.
pub async fn sh(script: &str, env: &EvalEnv) -> ShOutcome {
    run_sh(script, env, false).await
}

/// [`sh`] for a restore: in its own process group, so a Ctrl-C at the terminal never kills a
/// restore that is already running. The runner that calls it handles Ctrl-C itself.
pub async fn sh_restore(script: &str, env: &EvalEnv) -> ShOutcome {
    run_sh(script, env, true).await
}

async fn run_sh(script: &str, env: &EvalEnv, own_group: bool) -> ShOutcome {
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(script)
        .envs(env.vars())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if own_group {
        cmd.process_group(0);
    }
    match tokio::time::timeout(SCRIPT_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => {
            let mut text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let err = String::from_utf8_lossy(&out.stderr);
            if !err.trim().is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(err.trim());
            }
            ShOutcome {
                ok: out.status.success(),
                output: text,
            }
        }
        Ok(Err(e)) => ShOutcome {
            ok: false,
            output: format!("could not start sh: {e}"),
        },
        Err(_) => ShOutcome {
            ok: false,
            output: format!("timed out after {} s", SCRIPT_TIMEOUT.as_secs()),
        },
    }
}

/// Copies every file in `fixtures` (not its subdirectories) into `dest`, creating it, as the
/// runner does before a live run (`evals/README.md`: the fixtures go to `~/WingsuitTests/`).
/// Returns how many files were copied.
pub fn copy_fixtures(fixtures: &Path, dest: &Path) -> anyhow::Result<usize> {
    std::fs::create_dir_all(dest).with_context(|| format!("create {}", dest.display()))?;
    let mut n = 0;
    for entry in
        std::fs::read_dir(fixtures).with_context(|| format!("read {}", fixtures.display()))?
    {
        let path = entry?.path();
        if path.is_file()
            && let Some(name) = path.file_name()
        {
            std::fs::copy(&path, dest.join(name))
                .with_context(|| format!("copy {}", path.display()))?;
            n += 1;
        }
    }
    Ok(n)
}

/// Writes `value` as `dir/{kind}-{run}.json`, creating `dir`. Refuses a run id that could
/// leave `dir`.
pub fn write_results(
    dir: &Path,
    kind: &str,
    run: &str,
    value: &impl serde::Serialize,
) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        !run.is_empty() && !run.contains(['/', '\\']) && !run.contains(".."),
        "bad run id {run:?}"
    );
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let path = dir.join(format!("{kind}-{run}.json"));
    std::fs::write(&path, serde_json::to_string_pretty(value)?)
        .with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

/// What to tell the user when a live run's trace store dropped spans: the eval's numbers are
/// in its results file, but `traces.db` is missing some of the run. `None` when nothing was
/// dropped.
pub fn trace_error(dropped: u64, last_error: Option<String>, db: &Path) -> Option<String> {
    (dropped > 0).then(|| {
        format!(
            "{dropped} spans could not be written to {}: {}",
            db.display(),
            last_error.unwrap_or_else(|| "unknown error".into())
        )
    })
}

/// An HTTP decider for `raw` (the setting `models.{what}_endpoint`, or an endpoint given on
/// the command line) asking `model`, with the config's timeout and `KEV_API_KEY`. In
/// local-only mode a non-loopback endpoint is refused before anything is built.
pub fn http_decider(
    cfg: &crate::config::Config,
    what: &str,
    raw: &str,
    model: &str,
) -> anyhow::Result<std::sync::Arc<dyn wingsuit_decide::Decider>> {
    let url =
        url::Url::parse(raw).with_context(|| format!("{what} endpoint {raw} is not a URL"))?;
    if cfg.privacy.local_only {
        anyhow::ensure!(
            crate::config::is_loopback_url(raw)
                && wingsuit_llm::policy::check_url(&url, true).is_ok(),
            "the {what} endpoint {raw} is not loopback while local-only mode is on"
        );
    }
    let timeout = Duration::from_millis(u64::from(cfg.models.decide_timeout_ms) * 2);
    let key = std::env::var("KEV_API_KEY").ok().filter(|k| !k.is_empty());
    Ok(std::sync::Arc::new(wingsuit_decide::HttpDecider::new(
        url,
        model.to_string(),
        timeout,
        key,
    )))
}

/// The picker and quick deciders from the config, behind a [`Router`](wingsuit_decide::Router)
/// that traces to `tracer`. In local-only mode both endpoints must be loopback.
pub fn live_router(
    cfg: &crate::config::Config,
    tracer: wingsuit_trace::Tracer,
) -> anyhow::Result<std::sync::Arc<wingsuit_decide::Router>> {
    let m = &cfg.models;
    let pick = http_decider(cfg, "picker", &m.picker_endpoint, &m.picker_model)?;
    let quick = if m.quick_endpoint == m.picker_endpoint && m.quick_model == m.picker_model {
        pick.clone()
    } else {
        http_decider(cfg, "quick", &m.quick_endpoint, &m.quick_model)?
    };
    Ok(std::sync::Arc::new(wingsuit_decide::Router::new(
        quick, pick, tracer,
    )))
}

/// Parses JSON Lines. Blank lines are skipped; an error names the 1-based line.
pub(crate) fn parse_jsonl<T: DeserializeOwned>(text: &str) -> anyhow::Result<Vec<T>> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(i, line)| serde_json::from_str(line).map_err(|e| anyhow!("line {}: {e}", i + 1)))
        .collect()
}

/// Reads and parses a JSON Lines file.
pub(crate) fn load_jsonl<T: DeserializeOwned>(path: &Path) -> anyhow::Result<Vec<T>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    parse_jsonl(&text).with_context(|| format!("parse {}", path.display()))
}
