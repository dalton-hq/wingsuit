//! `wingsuit models up|down|status|fetch|install`: the model servers beside the core.
//!
//! - **Kev** (the picker, `/v1/systemone` on 127.0.0.1:8080) starts through `models/kev.sh`,
//!   detached, logging to `<home>/logs/kev.log`. The app runs it only while Always
//!   listening is on, because no other mode asks it.
//! - **Laya** (quick questions on 127.0.0.1:8081, through Verdict in Docker) is opt-in: it
//!   starts only when `models.quick_endpoint` is on port 8081, with
//!   `docker compose -f models/compose.yaml up -d`.
//! - **Ollama** is checked, not started: it runs as the user's own app or service.
//!
//! After the servers answer, one warm-up bundle goes to the picker, because Kev's first
//! request otherwise takes 1–3 s. A failed warm-up is a warning.

use std::fs::OpenOptions;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use url::Url;
use wingsuit_decide::bundles::{quick_questions, state_text};
use wingsuit_decide::{Decider, HttpDecider, SystemOneRequest};

use crate::config::{Config, is_loopback_url};
use crate::doctor::{self, Check};
use crate::paths;

/// How long `up` waits for the servers to answer.
pub const HEALTH_WAIT: Duration = Duration::from_secs(120);
/// How often `up` looks.
const HEALTH_POLL: Duration = Duration::from_secs(1);
/// Laya's host port in `models/compose.yaml`.
pub const LAYA_PORT: u16 = 8081;
/// How long the warm-up bundle may take (a cold Kev takes 1–3 s).
const WARM_UP_TIMEOUT: Duration = Duration::from_secs(15);
pub const KEV_SCRIPT: &str = "models/kev.sh";
pub const COMPOSE_FILE: &str = "models/compose.yaml";
pub const FETCH_SCRIPT: &str = "scripts/fetch-models.sh";
pub const INSTALL_LOCAL_SCRIPT: &str = "scripts/install-local.sh";
/// Kev's log in [`paths::logs_dir`].
pub const KEV_LOG: &str = "kev.log";

/// Download builds carry these helpers in the signed app. Resolve the executable,
/// not argv[0], because the CLI normally runs via a symlink in ~/.local/bin.
pub fn repo_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("WINGSUIT_REPO").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if option_env!("WINGSUIT_PACKAGED").is_some() {
        // macOS can report the path used to launch the process, including the link.
        return std::env::current_exe()
            .and_then(std::fs::canonicalize)
            .ok()
            .as_deref()
            .and_then(bundle_resources)
            .unwrap_or_else(|| PathBuf::from("/Applications/Wingsuit.app/Contents/Resources"));
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn bundle_resources(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    if !macos.ends_with("Contents/MacOS") {
        return None;
    }
    Some(macos.parent()?.join("Resources"))
}

fn script(root: &Path, rel: &str) -> Result<PathBuf> {
    let p = root.join(rel);
    if !p.is_file() {
        bail!(
            "{} is missing; set WINGSUIT_REPO to your Wingsuit checkout",
            p.display()
        );
    }
    Ok(p)
}

/// The picker's port when it is a loopback endpoint (only a local Kev can be started).
pub fn kev_port(cfg: &Config) -> Option<u16> {
    local_port(&cfg.models.picker_endpoint)
}

/// True when the quick questions go to Laya on 127.0.0.1:8081.
pub fn laya_wanted(cfg: &Config) -> bool {
    local_port(&cfg.models.quick_endpoint) == Some(LAYA_PORT)
}

fn local_port(raw: &str) -> Option<u16> {
    if !is_loopback_url(raw) {
        return None;
    }
    Url::parse(raw).ok()?.port_or_known_default()
}

/// `bash models/kev.sh PORT` with `KEV_MODEL` from the config, in its own process group so it
/// outlives this command, its output appended to `log`.
pub fn kev_up_command(root: &Path, cfg: &Config, port: u16, log: &Path) -> Result<Command> {
    let out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .with_context(|| format!("opening {}", log.display()))?;
    let err = out.try_clone()?;
    let mut cmd = Command::new("bash");
    cmd.arg(script(root, KEV_SCRIPT)?)
        .arg(port.to_string())
        .env("KEV_MODEL", &cfg.models.picker_model)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .process_group(0);
    Ok(cmd)
}

/// `bash models/kev.sh stop PORT`.
pub fn kev_down_command(root: &Path, port: u16) -> Result<Command> {
    let mut cmd = Command::new("bash");
    cmd.arg(script(root, KEV_SCRIPT)?)
        .arg("stop")
        .arg(port.to_string())
        .current_dir(root);
    Ok(cmd)
}

/// `docker compose -f models/compose.yaml <args>`. Never `docker-compose`.
pub fn compose_command(root: &Path, args: &[&str]) -> Result<Command> {
    let mut cmd = Command::new("docker");
    cmd.arg("compose")
        .arg("-f")
        .arg(script(root, COMPOSE_FILE)?)
        .args(args)
        .current_dir(root);
    Ok(cmd)
}

/// `bash scripts/fetch-models.sh`.
pub fn fetch_command(root: &Path) -> Result<Command> {
    let mut cmd = Command::new("bash");
    cmd.arg(script(root, FETCH_SCRIPT)?).current_dir(root);
    Ok(cmd)
}

/// `bash scripts/install-local.sh [args]`: Ollama, its models, Kev and the speech models.
/// The script reads the settings from this very binary (`WINGSUIT_CLI`), not from whichever
/// `wingsuit` happens to come first on `PATH`.
pub fn install_local_command(root: &Path, args: &[&str]) -> Result<Command> {
    let mut cmd = Command::new("bash");
    cmd.arg(script(root, INSTALL_LOCAL_SCRIPT)?)
        .args(args)
        .current_dir(root);
    if let Ok(me) = std::env::current_exe() {
        cmd.env("WINGSUIT_CLI", me);
    }
    Ok(cmd)
}

/// The warm-up bundle: the quick questions about a harmless utterance and an empty screen.
pub fn warm_up_request() -> SystemOneRequest {
    SystemOneRequest {
        state: state_text("hello", "(nothing)"),
        model: String::new(),
        questions: quick_questions(&[]),
    }
}

async fn run_status(mut cmd: Command, what: &str) -> Result<()> {
    let status = tokio::task::spawn_blocking(move || cmd.status())
        .await?
        .with_context(|| format!("running {what}"))?;
    if !status.success() {
        bail!("{what} failed ({status})");
    }
    Ok(())
}

/// Starts Kev (and Laya when configured), waits up to [`HEALTH_WAIT`] for them to answer,
/// then warms the picker up. Returns what happened, one line each.
pub async fn up(cfg: &Config) -> Result<Vec<String>> {
    up_with(cfg, &repo_root(), HEALTH_WAIT).await
}

/// [`up`] with the checkout and the wait passed in.
pub async fn up_with(cfg: &Config, root: &Path, wait: Duration) -> Result<Vec<String>> {
    let m = &cfg.models;
    let mut lines = Vec::new();
    let picker_up = doctor::systemone_health(cfg, &m.picker_endpoint, &m.picker_model)
        .await
        .is_ok();
    let log = paths::logs_dir().join(KEV_LOG);
    if picker_up {
        lines.push(format!("Kev already answers ({})", m.picker_model));
    } else {
        let Some(port) = kev_port(cfg) else {
            bail!("models.picker_endpoint is not on this Mac, so there is no Kev to start");
        };
        paths::ensure_dirs().context("creating the logs directory")?;
        let mut cmd = kev_up_command(root, cfg, port, &log)?;
        cmd.spawn().context("starting models/kev.sh")?;
        lines.push(format!(
            "Starting Kev ({}) on port {port}; log: {}",
            m.picker_model,
            log.display()
        ));
    }
    let laya = laya_wanted(cfg);
    if laya {
        if doctor::systemone_health(cfg, &m.quick_endpoint, &m.quick_model)
            .await
            .is_ok()
        {
            lines.push("Laya already answers".into());
        } else {
            run_status(compose_command(root, &["up", "-d"])?, "docker compose up").await?;
            lines.push(format!("Started Laya on port {LAYA_PORT} (docker compose)"));
        }
    }

    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let picker = doctor::systemone_health(cfg, &m.picker_endpoint, &m.picker_model)
            .await
            .is_ok();
        let quick = !laya
            || doctor::systemone_health(cfg, &m.quick_endpoint, &m.quick_model)
                .await
                .is_ok();
        if picker && quick {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            let who = if picker { "Laya" } else { "Kev" };
            bail!(
                "{who} did not answer within {} s. The first run downloads the model (about 2 GB for Kev), so it may still be starting; see {} and run wingsuit models status.",
                wait.as_secs(),
                log.display()
            );
        }
        tokio::time::sleep(HEALTH_POLL).await;
    }
    lines.push("Kev answers".into());
    if laya {
        lines.push("Laya answers".into());
    }
    lines.push(match warm_up(cfg).await {
        Ok(()) => "Warmed up the picker".into(),
        Err(e) => format!("warning: the warm-up request failed: {e}"),
    });
    Ok(lines)
}

/// One quick bundle to the picker, so the user's first request is not the cold one.
pub async fn warm_up(cfg: &Config) -> Result<()> {
    let m = &cfg.models;
    if cfg.privacy.local_only && !is_loopback_url(&m.picker_endpoint) {
        bail!("the picker is not loopback while local-only mode is on");
    }
    let url = Url::parse(&m.picker_endpoint).context("models.picker_endpoint is not a URL")?;
    let key = std::env::var("KEV_API_KEY").ok().filter(|k| !k.is_empty());
    let picker = HttpDecider::new(url, m.picker_model.clone(), WARM_UP_TIMEOUT, key);
    picker.ask(&warm_up_request()).await?;
    Ok(())
}

/// Stops the Kev that `models/kev.sh` started, and Laya when configured.
pub async fn down(cfg: &Config) -> Result<Vec<String>> {
    let root = repo_root();
    let mut lines = Vec::new();
    if let Some(port) = kev_port(cfg) {
        run_status(kev_down_command(&root, port)?, "models/kev.sh stop").await?;
        lines.push(format!("Stopped Kev on port {port}"));
    }
    if laya_wanted(cfg) {
        run_status(compose_command(&root, &["down"])?, "docker compose down").await?;
        lines.push("Stopped Laya".into());
    }
    Ok(lines)
}

/// Health of the picker, the quick server and Ollama.
pub async fn status(cfg: &Config) -> Vec<Check> {
    let picker = doctor::picker_check(cfg).await;
    let picker_ok = picker.ok && !picker.is_warning();
    vec![
        picker,
        doctor::quick_check(cfg, picker_ok).await,
        doctor::ollama_check(cfg).await,
    ]
}

/// Downloads the speech models (`scripts/fetch-models.sh`).
pub async fn fetch() -> Result<()> {
    run_status(fetch_command(&repo_root())?, "scripts/fetch-models.sh").await
}

/// Sets up everything a local-only Wingsuit needs (`scripts/install-local.sh`).
pub async fn install_local(args: &[&str]) -> Result<()> {
    run_status(
        install_local_command(&repo_root(), args)?,
        "scripts/install-local.sh",
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn args(cmd: &Command) -> Vec<String> {
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn root() -> PathBuf {
        repo_root()
    }

    #[test]
    fn downloaded_app_uses_helpers_inside_its_own_bundle() {
        let app = Path::new("/Users/Guest/My Apps/Wingsuit.app");
        assert_eq!(
            bundle_resources(&app.join("Contents/MacOS/wingsuit-core")),
            Some(app.join("Contents/Resources"))
        );
        assert_eq!(bundle_resources(Path::new("/tmp/wingsuit")), None);
    }

    #[test]
    fn kev_runs_on_the_picker_port_with_the_configured_model() {
        let mut cfg = Config::default();
        cfg.models.picker_model = "jaredpalmer/kev-4b".into();
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("kev.log");
        let cmd = kev_up_command(&root(), &cfg, 8080, &log).unwrap();
        assert_eq!(cmd.get_program(), OsStr::new("bash"));
        let a = args(&cmd);
        assert!(a[0].ends_with("models/kev.sh"), "{a:?}");
        assert_eq!(a[1], "8080");
        let env: Vec<_> = cmd.get_envs().collect();
        assert!(env.contains(&(
            OsStr::new("KEV_MODEL"),
            Some(OsStr::new("jaredpalmer/kev-4b"))
        )));
        assert!(log.exists(), "the log is opened for appending");

        let down = kev_down_command(&root(), 8080).unwrap();
        assert_eq!(&args(&down)[1..], ["stop", "8080"]);
    }

    #[test]
    fn compose_is_docker_compose_never_docker_dash_compose() {
        let cmd = compose_command(&root(), &["up", "-d"]).unwrap();
        assert_eq!(cmd.get_program(), OsStr::new("docker"));
        let a = args(&cmd);
        assert_eq!(a[0], "compose");
        assert_eq!(a[1], "-f");
        assert!(a[2].ends_with("models/compose.yaml"));
        assert_eq!(&a[3..], ["up", "-d"]);
    }

    #[test]
    fn laya_only_when_quick_is_on_8081() {
        let mut cfg = Config::default();
        assert!(!laya_wanted(&cfg), "the default quick endpoint is Kev");
        assert_eq!(kev_port(&cfg), Some(8080));
        cfg.models.quick_endpoint = "http://127.0.0.1:8081/v1/systemone".into();
        assert!(laya_wanted(&cfg));
        cfg.models.quick_endpoint = "http://10.0.0.2:8081/v1/systemone".into();
        assert!(!laya_wanted(&cfg), "a remote 8081 is not ours to start");
        cfg.models.picker_endpoint = "https://example.com/v1/systemone".into();
        assert_eq!(kev_port(&cfg), None);
    }

    #[test]
    fn missing_scripts_say_how_to_fix() {
        let dir = tempfile::tempdir().unwrap();
        let err = fetch_command(dir.path()).unwrap_err().to_string();
        assert!(err.contains("WINGSUIT_REPO"), "{err}");
        assert!(fetch_command(&root()).is_ok());
        let err = install_local_command(dir.path(), &[])
            .unwrap_err()
            .to_string();
        assert!(err.contains("WINGSUIT_REPO"), "{err}");
    }

    #[test]
    fn install_runs_the_local_install_script_from_the_checkout() {
        let cmd = install_local_command(&root(), &["--dry-run"]).unwrap();
        assert_eq!(cmd.get_program(), OsStr::new("bash"));
        let a = args(&cmd);
        assert!(a[0].ends_with("scripts/install-local.sh"), "{a:?}");
        assert_eq!(&a[1..], ["--dry-run"]);
    }

    #[test]
    fn install_tells_the_script_which_wingsuit_called_it() {
        let cmd = install_local_command(&root(), &[]).unwrap();
        let cli = cmd
            .get_envs()
            .find(|(k, _)| *k == OsStr::new("WINGSUIT_CLI"))
            .and_then(|(_, v)| v)
            .expect("WINGSUIT_CLI is set");
        assert_eq!(Path::new(cli), std::env::current_exe().unwrap());
    }

    #[test]
    fn warm_up_asks_the_quick_questions() {
        let req = warm_up_request();
        assert!(req.questions.contains_key("for_me"));
        assert!(req.questions.contains_key("kind"));
        assert!(req.state.starts_with("User said: \"hello\""));
    }

    #[tokio::test]
    async fn up_with_a_healthy_kev_only_warms_it_up() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": []})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/systemone"))
            .respond_with(ResponseTemplate::new(500))
            .expect(1)
            .mount(&server)
            .await;
        let mut cfg = Config::default();
        cfg.models.picker_endpoint = format!("{}/v1/systemone", server.uri());
        cfg.models.quick_endpoint = cfg.models.picker_endpoint.clone();
        // A checkout with no scripts: nothing may be started.
        let empty = tempfile::tempdir().unwrap();
        let lines = up_with(&cfg, empty.path(), Duration::from_secs(5))
            .await
            .unwrap();
        assert!(lines[0].starts_with("Kev already answers"), "{lines:?}");
        assert!(
            lines.last().unwrap().starts_with("warning: the warm-up"),
            "a failed warm-up only warns: {lines:?}"
        );
    }
}
