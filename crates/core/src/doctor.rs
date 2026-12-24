//! `wingsuit doctor`: is everything Wingsuit needs installed, running and allowed?
//!
//! Read-only. It starts a private cua-driver daemon on its own socket (never the running
//! core's), asks it `health_report {}` and `check_permissions {}` exactly as written (no
//! `prompt`, no `probe_direct_capture`), then stops it. Nothing here can raise a macOS
//! permission or keychain dialog. Model servers are only asked for health, and a non-loopback
//! endpoint is never contacted while local-only mode is on.
//!
//! A check with `ok` true and a `fix` is a **warning**: worth knowing, not a failure.
//!
//! Run from a terminal ([`run_cli`]), macOS would check the terminal's grants, not
//! Wingsuit.app's. So the CLI asks the running app's core for its own cua-driver and
//! permissions checks (an agent's `doctor.request`), and prints those in place of its own.
//! With the app not running, the permissions line says they can't be read.

use std::ffi::OsStr;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use url::Url;
use wingsuit_decide::{DecideError, HttpDecider};
use wingsuit_ears::models::{
    model_dir, ort_dylib_path, silero_path, smart_turn_path, speech_model_dir, voxtral_binary_in,
    voxtral_model_in, voxtral_model_missing,
};
use wingsuit_hands::cua::{CuaMcpDriver, PINNED_VERSION, find_binary};
use wingsuit_llm::credentials::{Credential, locate_ant};
use wingsuit_proto::messages::DoctorCheckMsg;

use crate::config::{Config, KEV_ENDPOINT, PACKAGED, SttEngine, is_loopback_url};
use crate::ollama_tags::{self, TagsError};
use crate::relay::Relay;
use crate::runtime::CredentialChoice;
use crate::{paths, server};

/// The doctor's own cua-driver socket, so it never touches a running core's daemon.
pub const DOCTOR_SOCKET: &str = "cua-doctor.sock";
/// Wingsuit.app's bundle id: the identity whose grants count.
pub const APP_BUNDLE_ID: &str = "dev.wingsuit.app";
/// How long one model server has to answer.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the whole cua-driver check may take.
const CUA_TIMEOUT: Duration = Duration::from_secs(25);
/// How long any other check may take (the `ant` lookup alone may take 10 s).
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// Every check, in the order it runs: `(id, name, required)`. The ids are stable (the setup
/// window reads them); the names are for people. A check that is not required never blocks
/// setup: it is optional, or it only ever warns. `voxtral` runs only when `models.stt` is
/// `voxtral`.
pub const CHECKS: [(&str, &str, bool); 12] = [
    ("cua_driver", "cua-driver", true),
    ("cua_permissions", "permissions", true),
    ("picker", "picker", !PACKAGED),
    ("picker_model", "picker model", false),
    ("quick", "quick", false),
    ("ollama", "ollama", true),
    ("onnxruntime", "onnx runtime", true),
    ("ears_models", "speech models", true),
    ("voxtral", "voxtral", false),
    ("anthropic", "anthropic", false),
    ("cloud_keys", "provider keys", false),
    ("app_location", "Wingsuit.app", true),
];

/// For a direct capture macOS has not confirmed.
const FIX_CAPTURE_CONSENT: &str = "Allow Wingsuit in the macOS alert, or in System Settings \u{203a} Privacy & Security \u{203a} Screen & System Audio Recording";
pub const FIX_INSTALL_CUA: &str = if PACKAGED {
    "Download a fresh copy of Wingsuit.app and replace the one in Applications."
} else {
    "Run ./install.sh to install cua-driver 0.76.3."
};
pub const FIX_MODELS_UP: &str = "Run wingsuit models up to start Kev.";
const OPTIONAL_KEV: &str = "Kev is optional. You can type a request or hold ⌥ Space to talk.";
const FIX_QUICK: &str =
    "For Always listening, check Quick questions in Wingsuit Settings > Models > Advanced.";
const FIX_LOCAL_MODELS: &str =
    "Open Wingsuit Settings > Models to download and set up local models.";
pub const FIX_FETCH: &str = "Run wingsuit models fetch.";
pub const FIX_VOXTRAL: &str =
    "Run scripts/fetch-voxtral.sh to build voxtral.c and download the model (about 9 GB).";
pub const FIX_GRANTS: &str = "Open Wingsuit.app and grant Accessibility and Screen Recording when it asks (docs/onboarding.md).";
/// Where else the user can grant them, for `wingsuit doctor` reading the app's own grants.
pub const FIX_GRANTS_SETUP: &str = "Or grant them in its Setup window (menu bar icon, then Setup…), or in System Settings › Privacy & Security.";
/// The permissions line when Wingsuit.app isn't running.
pub const APP_NOT_RUNNING: &str = "Wingsuit.app isn't running, so its permissions can't be read.";
pub const FIX_APP_NOT_RUNNING: &str = "Open it, then run wingsuit doctor again.";
/// How long `wingsuit doctor` waits for the running app's checks (cua-driver alone may take
/// 25 s).
pub const APP_DOCTOR_TIMEOUT: Duration = Duration::from_secs(30);
/// Marks the checks the running app ran.
const BY_THE_APP: &str = "checked by the running app";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Check {
    /// Stable, from [`CHECKS`].
    pub id: String,
    pub name: String,
    pub ok: bool,
    /// False when a failure never blocks setup.
    pub required: bool,
    pub detail: String,
    pub fix: Option<String>,
}

impl Check {
    /// A check `id` from [`CHECKS`], with its name and whether it is required.
    fn new(id: &str, ok: bool, detail: String, fix: Option<String>) -> Self {
        debug_assert!(
            CHECKS.iter().any(|(i, _, _)| *i == id),
            "check id `{id}` is not in CHECKS"
        );
        let (name, required) = CHECKS
            .iter()
            .find(|(i, _, _)| *i == id)
            .map(|(_, name, required)| (*name, *required))
            .unwrap_or((id, true));
        Self {
            id: id.into(),
            name: name.into(),
            ok,
            required,
            detail,
            fix,
        }
    }

    pub fn pass(id: &str, detail: impl Into<String>) -> Self {
        Self::new(id, true, detail.into(), None)
    }

    pub fn fail(id: &str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::new(id, false, detail.into(), Some(fix.into()))
    }

    pub fn warn(id: &str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::new(id, true, detail.into(), Some(fix.into()))
    }

    /// A check that did not finish within its time: a failure when it is required, else a
    /// warning.
    fn timed_out(id: &str) -> Self {
        let c = Self::fail(id, "did not answer in time", "Try again in a moment.");
        Self {
            ok: !c.required,
            ..c
        }
    }

    /// Passed, but with something worth doing.
    pub fn is_warning(&self) -> bool {
        self.ok && self.fix.is_some()
    }
}

impl From<&Check> for DoctorCheckMsg {
    fn from(c: &Check) -> Self {
        DoctorCheckMsg {
            id: c.id.clone(),
            name: c.name.clone(),
            ok: c.ok,
            required: c.required,
            detail: c.detail.clone(),
            fix: c.fix.clone(),
        }
    }
}

impl From<DoctorCheckMsg> for Check {
    fn from(c: DoctorCheckMsg) -> Self {
        Check {
            id: c.id,
            name: c.name,
            ok: c.ok,
            required: c.required,
            detail: c.detail,
            fix: c.fix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DoctorReport {
    pub checks: Vec<Check>,
}

impl DoctorReport {
    /// True when no check failed (warnings are fine).
    pub fn ok(&self) -> bool {
        self.checks.iter().all(|c| c.ok)
    }

    /// One line per check (`ok`, `warn` or `FAIL`, the name, the detail), each fix under its
    /// check, and a summary.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for c in &self.checks {
            let tag = match (c.ok, c.is_warning()) {
                (false, _) => "FAIL",
                (true, true) => "warn",
                (true, false) => "ok",
            };
            out.push_str(&format!("{tag:<6}{:<15}{}\n", c.name, c.detail));
            if let Some(fix) = &c.fix {
                out.push_str(&format!("{:<21}fix: {fix}\n", ""));
            }
        }
        let failed = self.checks.iter().filter(|c| !c.ok).count();
        let warned = self.checks.iter().filter(|c| c.is_warning()).count();
        out.push('\n');
        out.push_str(&match (failed, warned) {
            (0, 0) => "All checks passed.".to_string(),
            (0, w) => format!("All checks passed, {w} warning(s)."),
            (f, w) => format!("{f} check(s) failed, {w} warning(s)."),
        });
        out.push('\n');
        out
    }

    /// `{"ok": bool, "checks": [{id, name, ok, required, detail, fix}]}`.
    pub fn to_json(&self) -> Value {
        json!({"ok": self.ok(), "checks": self.checks})
    }

    /// Makes the fix lines' `wingsuit …` commands ones the user can paste: unchanged while
    /// `wingsuit` is on this process's PATH, else in full (see [`cli_command`]).
    pub fn name_the_cli(&mut self) {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let path = std::env::var_os("PATH");
        let Some(command) = cli_command(&exe, path.as_deref(), home.as_deref()) else {
            return;
        };
        for fix in self.checks.iter_mut().filter_map(|c| c.fix.as_mut()) {
            for sub in ["doctor", "models"] {
                *fix = fix.replace(&format!("wingsuit {sub}"), &format!("{command} {sub}"));
            }
        }
    }
}

/// How to type this CLI when `path` has no `wingsuit` on it (`None` when it has one):
/// `~/.local/bin/wingsuit` when that is `exe` (install.sh links it there), else `exe` itself,
/// quoted if a shell would split it.
pub fn cli_command(exe: &Path, path: Option<&OsStr>, home: Option<&Path>) -> Option<String> {
    let runs = |p: PathBuf| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if path.is_some_and(|path| std::env::split_paths(path).any(|d| runs(d.join("wingsuit")))) {
        return None;
    }
    let same = |a: &Path, b: &Path| {
        std::fs::canonicalize(a)
            .ok()
            .is_some_and(|a| std::fs::canonicalize(b).is_ok_and(|b| a == b))
    };
    let link = home
        .map(|h| h.join(".local/bin/wingsuit"))
        .filter(|link| same(link, exe));
    let command = link.as_deref().unwrap_or(exe).display().to_string();
    Some(
        if command.contains(|c: char| c.is_whitespace() || "'\"$`\\".contains(c)) {
            format!("'{}'", command.replace('\'', "'\\''"))
        } else {
            command
        },
    )
}

/// Every check, with this Mac's credentials. Before cloud consent the doctor only looks for
/// them offline; the full lookup (`ANTHROPIC_API_KEY`, else `ant`) runs only once the cloud
/// is allowed.
pub async fn run(cfg: &Config) -> DoctorReport {
    run_with(cfg, &CredentialChoice::Resolve, &paths::home()).await
}

/// [`run`] with the credentials from `creds`, and the provider keys in `home` (Wingsuit's
/// folder, where `keys.toml` is). The checks run in [`CHECKS`] order, each with its own time
/// limit, so one that hangs is reported and the rest still run.
pub async fn run_with(cfg: &Config, creds: &CredentialChoice, home: &Path) -> DoctorReport {
    let (driver, perms) = own_cua_checks().await;
    let mut checks = vec![driver, perms];
    checks.extend(other_checks(cfg, creds, home).await);
    DoctorReport { checks }
}

/// `wingsuit doctor`, run from a terminal. The permissions that count are Wingsuit.app's, and
/// a cua-driver this process started would check the terminal's instead. So while a core
/// answers on `core_socket`, its cua-driver and permissions checks (the app's own) stand in
/// for this process's; otherwise the permissions line says the app isn't running. Every other
/// check is this process's own. Nothing here prompts, or opens the app.
pub async fn run_cli(cfg: &Config, core_socket: &Path) -> DoctorReport {
    let creds = CredentialChoice::Resolve;
    let home = paths::home();
    let (app, rest) = tokio::join!(
        ask_app(core_socket, APP_DOCTOR_TIMEOUT),
        other_checks(cfg, &creds, &home)
    );
    let mut checks = Vec::new();
    if !matches!(app, AppDoctor::Answered(_)) {
        let (driver, perms) = own_cua_checks().await;
        checks.extend([driver, perms]);
    }
    checks.extend(rest);
    let mut report = merge_app(DoctorReport { checks }, &app);
    report.name_the_cli();
    report
}

/// What the running app said when `wingsuit doctor` asked for its checks.
#[derive(Debug, Clone, PartialEq)]
pub enum AppDoctor {
    /// Its checks. The app's core started their cua-driver, so the grants are the app's.
    Answered(Vec<DoctorCheckMsg>),
    /// No core answers on the socket.
    NotRunning,
    /// A core answers but did not report its checks (why).
    NoAnswer(String),
}

/// Asks the core on `socket`, if one answers, for its doctor checks, waiting up to `limit`.
/// Never starts the app.
pub async fn ask_app(socket: &Path, limit: Duration) -> AppDoctor {
    if !server::core_running(socket).await {
        return AppDoctor::NotRunning;
    }
    let relay = match Relay::connect(socket).await {
        Ok(relay) => relay,
        Err(e) => return AppDoctor::NoAnswer(e.to_string()),
    };
    match relay.doctor(limit).await {
        Ok(checks) => AppDoctor::Answered(checks),
        Err(e) => AppDoctor::NoAnswer(e.to_string()),
    }
}

/// `own` (this process's checks) with the running app's cua-driver and permissions checks in
/// place of its own, labelled as the app's. A grant the app lacks fails, with where to grant
/// it. When the app is not running, or did not answer, `own`'s cua-driver check stays and the
/// permissions line says the app's grants can't be read: the grants this process would see
/// are some other app's, so they are never shown. The checks come back in [`CHECKS`] order.
pub fn merge_app(own: DoctorReport, app: &AppDoctor) -> DoctorReport {
    let mut checks = own.checks;
    let replace = |checks: &mut Vec<Check>, check: Check| {
        checks.retain(|c| c.id != check.id);
        checks.push(check);
    };
    match app {
        AppDoctor::Answered(theirs) => {
            for id in ["cua_driver", "cua_permissions"] {
                let check = match theirs.iter().find(|c| c.id == id) {
                    Some(c) => from_the_app(c.clone().into()),
                    None => Check::warn(
                        id,
                        "Wingsuit.app did not report this check",
                        "Its own show in its Setup window (menu bar icon, then Setup…).",
                    ),
                };
                replace(&mut checks, check);
            }
        }
        AppDoctor::NotRunning => replace(
            &mut checks,
            Check::warn("cua_permissions", APP_NOT_RUNNING, FIX_APP_NOT_RUNNING),
        ),
        AppDoctor::NoAnswer(why) => replace(
            &mut checks,
            Check::warn(
                "cua_permissions",
                format!("Wingsuit.app is running but did not report its permissions: {why}"),
                "Its own show in its Setup window (menu bar icon, then Setup…).",
            ),
        ),
    }
    let order = |c: &Check| {
        CHECKS
            .iter()
            .position(|(id, _, _)| *id == c.id)
            .unwrap_or(CHECKS.len())
    };
    checks.sort_by_key(order);
    DoctorReport { checks }
}

/// One of the app's checks, labelled as the app's. Its own grants read as Wingsuit.app's,
/// and a missing one says where to grant it.
fn from_the_app(mut c: Check) -> Check {
    let app_grants = format!(" {}", grants_of(APP_BUNDLE_ID));
    c.detail = match c.detail.strip_suffix(&app_grants) {
        Some(grants) => format!("{grants} (Wingsuit.app, {BY_THE_APP})"),
        None => format!("{} ({BY_THE_APP})", c.detail),
    };
    if c.fix.as_deref() == Some(FIX_GRANTS) {
        c.fix = Some(format!("{FIX_GRANTS} {FIX_GRANTS_SETUP}"));
    }
    c
}

/// Every check but cua-driver's two, in [`CHECKS`] order.
async fn other_checks(cfg: &Config, creds: &CredentialChoice, home: &Path) -> Vec<Check> {
    let mut checks = Vec::new();
    let picker = bounded("picker", picker_check(cfg)).await;
    let picker_ok = picker.ok && !picker.is_warning();
    checks.push(picker);
    checks.push(picker_model_check(cfg));
    checks.push(bounded("quick", quick_check(cfg, picker_ok)).await);
    checks.push(bounded("ollama", ollama_check(cfg)).await);
    checks.push(onnx_check());
    checks.push(speech_models_check());
    if cfg.models.stt == SttEngine::Voxtral {
        checks.push(voxtral_check_in(&model_dir()));
    }
    // A removed sign-in must not run ant or count toward cloud readiness.
    if cfg.models.claude_enabled {
        checks.push(bounded("anthropic", anthropic(cfg, creds)).await);
    }
    checks.push(cloud_keys_check(home, |k| creds.var(k)));
    checks.push(app_check());
    checks
}

/// This process's cua-driver and permissions checks, within their time.
async fn own_cua_checks() -> (Check, Check) {
    tokio::time::timeout(CUA_TIMEOUT + Duration::from_secs(5), cua_checks())
        .await
        .unwrap_or_else(|_| {
            (
                Check::timed_out("cua_driver"),
                Check::timed_out("cua_permissions"),
            )
        })
}

/// `check`, or [`Check::timed_out`] after [`CHECK_TIMEOUT`].
async fn bounded(id: &str, check: impl Future<Output = Check>) -> Check {
    tokio::time::timeout(CHECK_TIMEOUT, check)
        .await
        .unwrap_or_else(|_| Check::timed_out(id))
}

// ---------------------------------------------------------------- cua-driver

/// `$CUA_DRIVER_BINARY` when set, and then only that path (so a test pointing it at nothing
/// never falls back to an installed driver); otherwise the usual search.
pub fn cua_binary() -> Option<PathBuf> {
    match std::env::var_os("CUA_DRIVER_BINARY").filter(|v| !v.is_empty()) {
        Some(p) => Some(PathBuf::from(p)).filter(|p| p.is_file()),
        None => find_binary(),
    }
}

async fn cua_checks() -> (Check, Check) {
    let not_checked = |why: &str| {
        Check::fail(
            "cua_permissions",
            format!("not checked: {why}"),
            format!("{FIX_INSTALL_CUA} Then: {FIX_GRANTS}"),
        )
    };
    let Some(binary) = cua_binary() else {
        return (
            Check::fail("cua_driver", "not found", FIX_INSTALL_CUA),
            not_checked("cua-driver is not installed"),
        );
    };
    let socket = paths::home().join(DOCTOR_SOCKET);
    let run = async {
        let driver = match CuaMcpDriver::start(binary.clone(), socket).await {
            Ok(d) => d,
            Err(e) => {
                return (
                    Check::fail(
                        "cua_driver",
                        format!("{} did not start: {e}", binary.display()),
                        FIX_INSTALL_CUA,
                    ),
                    not_checked("cua-driver did not start"),
                );
            }
        };
        let checks = match driver.health().await {
            Ok(report) => {
                let overall = report
                    .get("overall")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let driver_check = Check::pass(
                    "cua_driver",
                    format!(
                        "{PINNED_VERSION} at {}; embedded daemon answers health_report ({overall})",
                        binary.display()
                    ),
                );
                let perms = match driver.permissions().await {
                    Ok(v) => permissions_check(&v),
                    Err(e) => {
                        Check::fail("cua_permissions", format!("check failed: {e}"), FIX_GRANTS)
                    }
                };
                (driver_check, perms)
            }
            // A wrong version is refused before anything is sent; its text says which.
            Err(e) => (
                Check::fail("cua_driver", e.to_string(), FIX_INSTALL_CUA),
                not_checked("cua-driver did not answer"),
            ),
        };
        driver.shutdown().await;
        checks
    };
    match tokio::time::timeout(CUA_TIMEOUT, run).await {
        Ok(checks) => checks,
        Err(_) => (
            Check::fail("cua_driver", "did not answer in time", FIX_INSTALL_CUA),
            not_checked("cua-driver did not answer"),
        ),
    }
}

/// Reads `check_permissions {}`'s structured result. Passes when the grants are the host's
/// (`source.attribution == "host"`, i.e. embedded) and both are granted. Grants that belong
/// to some other app than Wingsuit.app (a terminal running the doctor) pass with a warning,
/// granted or not: they are not the app's.
pub fn permissions_check(v: &Value) -> Check {
    let attribution = v
        .pointer("/source/attribution")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let responsible = v
        .pointer("/source/responsible_bundle_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let granted = |key: &str| v.get(key).and_then(Value::as_bool) == Some(true);
    let word = |b: bool| if b { "granted" } else { "missing" };
    let (ax, sr) = (granted("accessibility"), granted("screen_recording"));
    let whose = if responsible.is_empty() {
        "the host app".to_string()
    } else {
        responsible.to_string()
    };
    let detail = format!(
        "Accessibility {}, Screen Recording {} {}",
        word(ax),
        word(sr),
        grants_whose(&whose, attribution)
    );
    if attribution != "host" {
        return Check::fail(
            "cua_permissions",
            detail,
            format!("cua-driver is not running embedded. {FIX_INSTALL_CUA}"),
        );
    }
    // Run from a terminal, the grants checked are the terminal's: they say nothing about
    // Wingsuit.app's, granted or not, so they never fail the doctor.
    if !responsible.is_empty() && responsible != APP_BUNDLE_ID {
        return Check::warn(
            "cua_permissions",
            detail,
            "These are not Wingsuit.app's grants. Its own show in its Setup window (menu bar icon, then Setup…).",
        );
    }
    if !(ax && sr) {
        return Check::fail("cua_permissions", detail, FIX_GRANTS);
    }
    if captures_unconfirmed(v) {
        return Check::warn(
            "cua_permissions",
            format!("{detail}; window captures not confirmed by macOS"),
            FIX_CAPTURE_CONSENT,
        );
    }
    Check::pass("cua_permissions", detail)
}

/// Whether `check_permissions`' answer already says macOS has not confirmed direct capture.
/// Only what was read without a probe: an embedded driver answers `null` / `not_checked`,
/// which says nothing either way, and finding out would raise the alert.
fn captures_unconfirmed(v: &Value) -> bool {
    v.get("screen_recording_capturable")
        .and_then(Value::as_bool)
        == Some(false)
        || matches!(
            v.get("direct_capture_status").and_then(Value::as_str),
            Some("unavailable" | "timed_out" | "probe_failed")
        )
}

/// How the permissions line names whose grants they are: `(grants of <whose>, attribution
/// <attribution>)`.
fn grants_whose(whose: &str, attribution: &str) -> String {
    format!("(grants of {whose}, attribution {attribution})")
}

/// [`grants_whose`] for grants that are `bundle`'s own (cua-driver embedded in it).
fn grants_of(bundle: &str) -> String {
    grants_whose(bundle, "host")
}

// ---------------------------------------------------------------- model servers

/// `host:port` of a URL, never its path, query or user info.
fn where_(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(u) => match (u.host_str(), u.port_or_known_default()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => "(no host)".into(),
        },
        Err(_) => "(not a URL)".into(),
    }
}

fn decide_error(e: &DecideError) -> String {
    match e {
        DecideError::Unavailable(_) | DecideError::Http(_) => "nothing answers".into(),
        DecideError::Timeout => "timed out".into(),
        DecideError::Status(code, _) => format!("answered status {code}"),
        other => other.to_string(),
    }
}

/// `Ok` when the `/v1/systemone` server at `raw` is healthy. Refuses, without sending
/// anything, a non-loopback URL in local-only mode.
pub async fn systemone_health(cfg: &Config, raw: &str, model: &str) -> Result<(), String> {
    if cfg.privacy.local_only && !is_loopback_url(raw) {
        return Err("is not loopback while local-only mode is on; not contacted".into());
    }
    let url = Url::parse(raw).map_err(|_| "is not a URL".to_string())?;
    let key = std::env::var("KEV_API_KEY").ok().filter(|k| !k.is_empty());
    HttpDecider::new(url, model.to_string(), HTTP_TIMEOUT, key)
        .health()
        .await
        .map_err(|e| decide_error(&e))
}

pub async fn picker_check(cfg: &Config) -> Check {
    let m = &cfg.models;
    let at = where_(&m.picker_endpoint);
    match systemone_health(cfg, &m.picker_endpoint, &m.picker_model).await {
        Ok(()) => Check::pass("picker", format!("{} answers at {at}", m.picker_model)),
        // It leaves memory when nothing asks it, and Wingsuit starts it for Always listening.
        Err(why) if !cfg.asks_picker() && is_loopback_url(&m.picker_endpoint) => Check::pass(
            "picker",
            format!("{at} {why}; only Always listening needs it"),
        ),
        Err(why) if PACKAGED => Check::warn("picker", format!("{at} {why}"), OPTIONAL_KEV),
        Err(why) => Check::fail("picker", format!("{at} {why}"), FIX_MODELS_UP),
    }
}

/// Source installs manage Kev on its default port. The app allows an optional custom picker.
fn picker_model_check(cfg: &Config) -> Check {
    let m = &cfg.models;
    let kev_default = KEV_ENDPOINT.trim_end_matches("/v1/systemone");
    if m.picker_endpoint.starts_with(kev_default) {
        Check::pass(
            "picker_model",
            format!("Kev ({}) on {}", m.picker_model, where_(KEV_ENDPOINT)),
        )
    } else if PACKAGED {
        Check::pass(
            "picker_model",
            format!("{} on {}", m.picker_model, where_(&m.picker_endpoint)),
        )
    } else {
        Check::warn(
            "picker_model",
            format!(
                "the picker is at {}, not Kev's default {}",
                where_(&m.picker_endpoint),
                where_(KEV_ENDPOINT)
            ),
            format!("Set models.picker_endpoint to {KEV_ENDPOINT}, then run wingsuit models up."),
        )
    }
}

/// Optional: a failure here only warns, because the picker answers quick questions too.
pub async fn quick_check(cfg: &Config, picker_ok: bool) -> Check {
    let m = &cfg.models;
    if m.quick_endpoint == m.picker_endpoint {
        return if picker_ok {
            Check::pass("quick", "same server as the picker")
        } else {
            Check::warn(
                "quick",
                "same server as the picker, which is not answering",
                if PACKAGED { FIX_QUICK } else { FIX_MODELS_UP },
            )
        };
    }
    let at = where_(&m.quick_endpoint);
    match systemone_health(cfg, &m.quick_endpoint, &m.quick_model).await {
        Ok(()) => Check::pass("quick", format!("{} answers at {at}", m.quick_model)),
        Err(why) if PACKAGED => Check::warn("quick", format!("{at} {why}"), FIX_QUICK),
        Err(why) => Check::warn(
            "quick",
            format!("{at} {why}; the picker will answer quick questions"),
            "Optional: run wingsuit models up (Laya on port 8081 needs Docker).",
        ),
    }
}

/// The local LLM models the config names, without duplicates, in role order.
fn local_models(cfg: &Config) -> Vec<String> {
    let m = &cfg.models;
    let mut out: Vec<String> = Vec::new();
    // Follow the order of the three local menus in Settings.
    for model in [&m.local_plan, &m.local_reason, &m.local_deep] {
        // Think can follow Fast, and any two jobs can share a download.
        if !model.is_empty() && !out.contains(model) {
            out.push(model.clone());
        }
    }
    out
}

/// True when Ollama's `/api/tags` lists `model` (a bare name means `:latest`).
pub fn ollama_has(tags: &Value, model: &str) -> bool {
    let want_latest = (!model.contains(':')).then(|| format!("{model}:latest"));
    tags.get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|m| [m.get("name"), m.get("model")])
        .flatten()
        .filter_map(Value::as_str)
        .any(|n| n == model || want_latest.as_deref() == Some(n))
}

pub async fn ollama_check(cfg: &Config) -> Check {
    let raw = &cfg.models.ollama_url;
    let at = where_(raw);
    let (local, start) = if PACKAGED {
        (
            "Set Ollama address to http://127.0.0.1:11434 in Wingsuit Settings > Models > Advanced.",
            FIX_LOCAL_MODELS,
        )
    } else {
        (
            "Set models.ollama_url to http://127.0.0.1:11434.",
            "Start Ollama (ollama serve), or install it from ollama.com.",
        )
    };
    // Ollama is always local, whatever the privacy mode.
    let tags = match ollama_tags::fetch(raw).await {
        Ok(tags) => tags,
        Err(TagsError::NotLoopback) => {
            return Check::fail(
                "ollama",
                format!("{at} is not loopback; not contacted"),
                local,
            );
        }
        Err(TagsError::NotUrl) => {
            return Check::fail("ollama", "models.ollama_url is not a URL", local);
        }
        Err(TagsError::Client(e)) => return Check::fail("ollama", e, start),
        Err(TagsError::Status(code)) => {
            return Check::fail("ollama", format!("{at} answered status {code}"), start);
        }
        Err(TagsError::NotTags) => {
            return Check::fail(
                "ollama",
                format!("{at} sent something that is not Ollama's /api/tags"),
                start,
            );
        }
        Err(TagsError::NoAnswer) => {
            return Check::fail("ollama", format!("nothing answers at {at}"), start);
        }
    };
    let missing: Vec<String> = local_models(cfg)
        .into_iter()
        .filter(|m| !ollama_has(&tags, m))
        .collect();
    if missing.is_empty() {
        Check::pass(
            "ollama",
            format!("{at} has {}", local_models(cfg).join(", ")),
        )
    } else {
        let fix = if PACKAGED {
            FIX_LOCAL_MODELS.to_string()
        } else {
            let pulls: Vec<String> = missing.iter().map(|m| format!("ollama pull {m}")).collect();
            format!("Run: {}", pulls.join("; "))
        };
        Check::fail(
            "ollama",
            format!("{at} is missing {}", missing.join(", ")),
            fix,
        )
    }
}

// ---------------------------------------------------------------- files

fn onnx_check() -> Check {
    let dylib = ort_dylib_path();
    if dylib.is_file() {
        Check::pass("onnxruntime", dylib.display().to_string())
    } else {
        Check::fail(
            "onnxruntime",
            format!("not found at {}", dylib.display()),
            if option_env!("WINGSUIT_PACKAGED").is_some() {
                "Reinstall Wingsuit or check ORT_DYLIB_PATH."
            } else {
                "Run brew install onnxruntime (or make setup), or set ORT_DYLIB_PATH."
            },
        )
    }
}

fn speech_models_check() -> Check {
    let files = [silero_path(), smart_turn_path()];
    let missing: Vec<String> = files
        .iter()
        .filter(|p| !p.is_file())
        .map(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
        .collect();
    let dir = speech_model_dir();
    if missing.is_empty() {
        Check::pass(
            "ears_models",
            format!("Silero VAD and Smart Turn in {}", dir.display()),
        )
    } else {
        Check::fail(
            "ears_models",
            format!("missing {} in {}", missing.join(", "), dir.display()),
            if option_env!("WINGSUIT_PACKAGED").is_some() {
                "Reinstall Wingsuit or check WINGSUIT_MODELS_DIR."
            } else {
                FIX_FETCH
            },
        )
    }
}

/// Voxtral Realtime, when it is the engine: `voxtral.c` and every model file in the models
/// cache `models` (the same check the runtime and the RAM defaults make). Missing, it warns:
/// speech falls back to Apple's transcriber, so it never blocks setup.
pub fn voxtral_check_in(models: &Path) -> Check {
    let model = voxtral_model_in(models);
    let binary = voxtral_binary_in(models);
    let files = voxtral_model_missing(&model);
    let mut missing = Vec::new();
    if binary.is_none() {
        missing.push("voxtral.c".to_string());
    }
    if !files.is_empty() {
        missing.push(format!(
            "the model files {} in {}",
            files.join(", "),
            model.display()
        ));
    }
    match binary {
        Some(bin) if missing.is_empty() => Check::pass(
            "voxtral",
            format!("{} with the model in {}", bin.display(), model.display()),
        ),
        _ => Check::warn(
            "voxtral",
            format!(
                "missing {}; speech falls back to Apple's transcriber",
                missing.join(" and ")
            ),
            FIX_VOXTRAL,
        ),
    }
}

/// The Anthropic check. Before consent it only looks offline (no `ant`, no network); once the
/// cloud is allowed it looks the credentials up once.
async fn anthropic(cfg: &Config, creds: &CredentialChoice) -> Check {
    anthropic_check(
        cfg,
        creds.resolve_if_allowed(cfg).await,
        creds.present(),
        creds.needs_ant(),
        locate_ant().as_deref(),
    )
}

/// Optional: without credentials every LLM step runs locally.
///
/// `cred` is the full lookup, done only when the cloud is allowed; `present` is the offline look
/// (never `ant`, never the network), which is all the doctor does before consent. `needs_ant`
/// says an `ant` profile is the only credential in sight, and `ant` is the program found, if any.
fn anthropic_check(
    cfg: &Config,
    cred: Option<Credential>,
    present: bool,
    needs_ant: bool,
    ant: Option<&Path>,
) -> Check {
    let consent = if cfg.privacy.cloud_consent && !cfg.privacy.local_only {
        "cloud consent given"
    } else {
        "not used until you consent"
    };
    if needs_ant && ant.is_none() {
        return Check::warn(
            "anthropic",
            "an ant profile, but no ant program on PATH, in /opt/homebrew/bin, /usr/local/bin \
             or ~/.local/bin; every LLM step runs locally",
            "Optional: install ant in one of those places, or set ANTHROPIC_API_KEY.",
        );
    }
    let mut check = match cred {
        Some(Credential::ApiKey(_)) => Check::pass(
            "anthropic",
            format!("API key from ANTHROPIC_API_KEY; {consent}"),
        ),
        Some(Credential::Bearer(_)) => {
            Check::pass("anthropic", format!("signed in with ant; {consent}"))
        }
        None if present && !(cfg.privacy.cloud_consent && !cfg.privacy.local_only) => Check::pass(
            "anthropic",
            format!("credentials found (not checked, so nothing leaves this Mac); {consent}"),
        ),
        None => Check::warn(
            "anthropic",
            "no credentials; every LLM step runs locally",
            "Optional: run ant auth login, or set ANTHROPIC_API_KEY.",
        ),
    };
    if let Some(ant) = ant {
        check.detail = format!("{}; ant at {}", check.detail, ant.display());
    }
    check
}

/// Optional: which providers have a key, from `env` and `<home>/keys.toml`. Read offline, and
/// only names: a key is never shown. With one, cloud models work without a Claude sign-in.
fn cloud_keys_check(home: &Path, env: impl Fn(&str) -> Option<String>) -> Check {
    let file = std::fs::read_to_string(crate::keys::keys_path(home)).ok();
    let keys = crate::keys::provider_keys(env, file.as_deref());
    let labels: Vec<&str> = wingsuit_llm::compat::key_providers()
        // An extra account is usable even after the primary key is removed.
        .filter(|p| keys.keys().any(|id| id.split('#').next() == Some(p.name)))
        .map(|p| p.label)
        .collect();
    if labels.is_empty() {
        Check::warn(
            "cloud_keys",
            "no provider keys",
            "Optional: add one in Settings \u{203a} Models to use that provider's models.",
        )
    } else {
        Check::pass("cloud_keys", format!("keys for {}", labels.join(", ")))
    }
}

/// Where `install.sh` puts the app.
pub fn app_locations() -> Vec<PathBuf> {
    let mut v = vec![PathBuf::from("/Applications/Wingsuit.app")];
    if let Some(home) = std::env::var_os("HOME") {
        v.push(PathBuf::from(home).join("Applications/Wingsuit.app"));
    }
    v
}

fn app_check() -> Check {
    match app_locations().into_iter().find(|p| p.is_dir()) {
        Some(p) => Check::pass("app_location", p.display().to_string()),
        None => Check::fail(
            "app_location",
            "not in /Applications or ~/Applications",
            if PACKAGED {
                "Drag Wingsuit.app to Applications and open it from there."
            } else {
                "Run ./install.sh to build and install Wingsuit.app."
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn counting_key() -> (CredentialChoice, Arc<AtomicUsize>) {
        let n = Arc::new(AtomicUsize::new(0));
        let vars = HashMap::from([(
            "ANTHROPIC_API_KEY".to_string(),
            "sk-test-not-real".to_string(),
        )]);
        (CredentialChoice::Counting(vars, n.clone()), n)
    }

    /// Before consent a key in the environment is only seen, never looked up or checked.
    #[tokio::test]
    async fn anthropic_before_consent_only_sees_credentials() {
        let (creds, lookups) = counting_key();
        let check = anthropic(&Config::default(), &creds).await;
        assert_eq!(lookups.load(Ordering::SeqCst), 0);
        assert!(check.ok, "{check:?}");
        assert!(
            check.detail.starts_with("credentials found (not checked"),
            "{check:?}"
        );
    }

    /// Once the cloud is allowed the doctor looks the credentials up, exactly once.
    #[tokio::test]
    async fn anthropic_with_the_cloud_allowed_looks_up_once() {
        let (creds, lookups) = counting_key();
        let mut cfg = Config::default();
        cfg.privacy.cloud_consent = true;
        cfg.privacy.local_only = false;
        let check = anthropic(&cfg, &creds).await;
        assert_eq!(lookups.load(Ordering::SeqCst), 1);
        assert!(check.ok, "{check:?}");
        assert!(check.detail.starts_with("API key"), "{check:?}");
    }

    fn allowed() -> Config {
        let mut cfg = Config::default();
        cfg.privacy.cloud_consent = true;
        cfg.privacy.local_only = false;
        cfg
    }

    /// Breaks if Setup can't tell that a provider key is enough for cloud models, or if a key's
    /// value ever reaches the report: the check names providers, from the environment it is
    /// given and `<home>/keys.toml`, offline.
    #[test]
    fn provider_keys_are_named_never_shown() {
        let home = tempfile::tempdir().unwrap();
        let none = cloud_keys_check(home.path(), |_| None);
        assert!(none.is_warning(), "{none:?}");
        assert!(
            none.fix.as_deref().is_some_and(|f| f.contains("Settings")),
            "{none:?}"
        );

        std::fs::write(
            crate::keys::keys_path(home.path()),
            "xai = \"xai-secret-1\"\n\"anthropic-api#work\" = \"secret-3\"\n",
        )
        .unwrap();
        let env = |k: &str| (k == "OPENROUTER_API_KEY").then(|| "sk-or-secret-2".to_string());
        let some = cloud_keys_check(home.path(), env);
        assert!(some.ok && some.fix.is_none(), "{some:?}");
        assert_eq!(some.detail, "keys for Claude API, OpenRouter, xAI Grok");
        let shown = format!("{some:?}");
        assert!(!shown.contains("secret"), "{shown}");
    }

    /// A profile folder is no use without the program that reads it.
    #[test]
    fn a_profile_with_no_ant_program_warns() {
        for cfg in [Config::default(), allowed()] {
            let present = true;
            let check = anthropic_check(&cfg, None, present, true, None);
            assert!(check.is_warning(), "{check:?}");
            assert!(
                check
                    .detail
                    .starts_with("an ant profile, but no ant program"),
                "{check:?}"
            );
            assert!(
                check
                    .fix
                    .as_deref()
                    .is_some_and(|f| f.contains("install ant"))
            );
        }
    }

    #[test]
    fn the_anthropic_line_says_where_ant_is() {
        let ant = Path::new("/opt/homebrew/bin/ant");
        let found = "; ant at /opt/homebrew/bin/ant";
        let before = anthropic_check(&Config::default(), None, true, true, Some(ant));
        assert!(before.fix.is_none(), "{before:?}");
        assert!(before.detail.ends_with(found), "{before:?}");
        let token = Some(Credential::Bearer("t".into()));
        let signed_in = anthropic_check(&allowed(), token, true, true, Some(ant));
        assert!(signed_in.detail.starts_with("signed in with ant"));
        assert!(signed_in.detail.ends_with(found), "{signed_in:?}");
        let none = anthropic_check(&Config::default(), None, false, false, Some(ant));
        assert!(none.detail.starts_with("no credentials"), "{none:?}");
        assert!(none.detail.ends_with(found), "{none:?}");
    }

    /// An API key needs no `ant`, so its absence is not worth a word.
    #[test]
    fn a_key_without_ant_is_fine() {
        let check = anthropic_check(&Config::default(), None, true, false, None);
        assert!(check.fix.is_none(), "{check:?}");
        assert!(!check.detail.contains("ant program"), "{check:?}");
    }

    /// A typo in a check id would otherwise make a silently "required" check.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "not in CHECKS")]
    fn an_unknown_check_id_panics_in_debug() {
        let _ = Check::pass("no_such_check", "x");
    }

    #[test]
    fn the_cli_is_named_only_when_path_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("wingsuit-core");
        std::fs::write(&exe, "").unwrap();
        let bin = dir.path().join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let bare = OsStr::new("/usr/bin:/bin");
        let full = exe.display().to_string();
        // Not linked yet: the binary itself.
        assert_eq!(
            cli_command(&exe, Some(bare), Some(dir.path())),
            Some(full.clone())
        );
        assert_eq!(cli_command(&exe, None, None), Some(full));
        // Linked, as install.sh does it: the shorter link.
        std::os::unix::fs::symlink(&exe, bin.join("wingsuit")).unwrap();
        assert_eq!(
            cli_command(&exe, Some(bare), Some(dir.path())),
            Some(bin.join("wingsuit").display().to_string())
        );
        // A link to something else is not this CLI.
        let other = dir.path().join("other");
        std::fs::write(&other, "").unwrap();
        std::fs::remove_file(bin.join("wingsuit")).unwrap();
        std::os::unix::fs::symlink(&other, bin.join("wingsuit")).unwrap();
        assert_eq!(
            cli_command(&exe, Some(bare), Some(dir.path())),
            Some(exe.display().to_string())
        );
        // On PATH (an executable named wingsuit): the fix lines stay as they are.
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(cli_command(&exe, Some(bin.as_os_str()), None), None);
    }

    #[test]
    fn a_cli_path_with_a_space_is_quoted() {
        let exe = Path::new("/Users/a b/it's/wingsuit");
        assert_eq!(
            cli_command(exe, None, None).as_deref(),
            Some(r"'/Users/a b/it'\''s/wingsuit'")
        );
    }

    #[test]
    fn where_shows_only_host_and_port() {
        assert_eq!(
            where_("http://user:pw@10.0.0.1:8080/v1/x?k=1"),
            "10.0.0.1:8080"
        );
        assert_eq!(where_("https://example.com/v1"), "example.com:443");
        assert_eq!(where_("nope"), "(not a URL)");
    }

    #[test]
    fn ollama_tags_match_bare_names_as_latest() {
        let tags = json!({"models": [{"name": "qwen3.5:9b"}, {"name": "llama4:latest"}]});
        assert!(ollama_has(&tags, "qwen3.5:9b"));
        assert!(ollama_has(&tags, "llama4"));
        assert!(!ollama_has(&tags, "qwen3.5:4b"));
        assert!(!ollama_has(&json!({}), "x"));
    }

    #[test]
    fn local_models_dedupe_in_role_order() {
        let cfg = Config::default();
        assert_eq!(
            local_models(&cfg),
            ["qwen3.5:4b", "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M"]
        );
    }

    #[test]
    fn checks_carry_their_stable_id_name_and_required() {
        let c = Check::fail("cua_driver", "not found", FIX_INSTALL_CUA);
        assert_eq!(
            (c.id.as_str(), c.name.as_str(), c.required),
            ("cua_driver", "cua-driver", true)
        );
        let a = Check::warn("anthropic", "none", "optional");
        assert_eq!((a.name.as_str(), a.required), ("anthropic", false));
        let msg = DoctorCheckMsg::from(&c);
        assert_eq!(msg.id, "cua_driver");
        assert_eq!(msg.fix.as_deref(), Some(FIX_INSTALL_CUA));
    }

    #[test]
    fn a_timed_out_check_fails_only_when_required() {
        let c = Check::timed_out("ollama");
        assert!(!c.ok && c.fix.is_some(), "{c:?}");
        let q = Check::timed_out("quick");
        assert!(q.ok && q.is_warning(), "{q:?}");
        // Setup shows the fix too: no Terminal command for a person there.
        assert_eq!(c.fix.as_deref(), Some("Try again in a moment."));
    }

    // ------------------------------------------------------------ the app's own grants

    /// `check_permissions {}` as a cua-driver started by `bundle` reports it.
    fn grants(bundle: &str, ax: bool, sr: bool) -> Value {
        json!({
            "accessibility": ax,
            "screen_recording": sr,
            "source": {"attribution": "host", "responsible_bundle_id": bundle},
        })
    }

    /// What the running app's core reports: its cua-driver and its grants.
    fn app_answer(ax: bool, sr: bool) -> AppDoctor {
        let driver = Check::pass(
            "cua_driver",
            "0.76.3 at /Users/you/.local/bin/cua-driver; embedded daemon answers health_report (ok)",
        );
        let perms = permissions_check(&grants(APP_BUNDLE_ID, ax, sr));
        AppDoctor::Answered(vec![(&driver).into(), (&perms).into()])
    }

    /// The CLI's own checks: with the terminal's cua checks when it ran them.
    fn own(with_cua: bool) -> DoctorReport {
        let mut checks = Vec::new();
        if with_cua {
            checks.push(Check::pass(
                "cua_driver",
                "0.76.3 at /usr/local/bin/cua-driver",
            ));
            checks.push(permissions_check(&grants("com.apple.Terminal", true, true)));
        }
        checks.push(Check::pass("picker", "kev answers at 127.0.0.1:8080"));
        checks.push(Check::pass("app_location", "/Applications/Wingsuit.app"));
        DoctorReport { checks }
    }

    fn by<'a>(report: &'a DoctorReport, id: &str) -> &'a Check {
        report
            .checks
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("no `{id}` in {report:?}"))
    }

    fn ids(report: &DoctorReport) -> Vec<&str> {
        report.checks.iter().map(|c| c.id.as_str()).collect()
    }

    /// The running app granted both: its permissions line passes, labelled as the app's.
    #[test]
    fn the_running_apps_grants_replace_the_clis_own() {
        let report = merge_app(own(false), &app_answer(true, true));
        assert_eq!(
            ids(&report),
            ["cua_driver", "cua_permissions", "picker", "app_location"]
        );
        let perms = by(&report, "cua_permissions");
        assert!(perms.ok && perms.fix.is_none(), "{perms:?}");
        assert_eq!(
            perms.detail,
            "Accessibility granted, Screen Recording granted (Wingsuit.app, checked by the running app)"
        );
        assert!(
            by(&report, "cua_driver")
                .detail
                .ends_with("(checked by the running app)"),
            "{report:?}"
        );
        assert!(report.ok());
        let text = report.render();
        assert!(
            text.contains(
                "ok    permissions    Accessibility granted, Screen Recording granted (Wingsuit.app, checked by the running app)"
            ),
            "{text}"
        );
    }

    /// A grant the app lacks fails the doctor, and the fix says where to grant it.
    #[test]
    fn a_grant_the_running_app_lacks_fails() {
        let report = merge_app(own(false), &app_answer(true, false));
        let perms = by(&report, "cua_permissions");
        assert!(!perms.ok, "{perms:?}");
        assert_eq!(
            perms.detail,
            "Accessibility granted, Screen Recording missing (Wingsuit.app, checked by the running app)"
        );
        let fix = perms.fix.as_deref().unwrap();
        assert!(fix.contains(FIX_GRANTS), "{fix}");
        assert!(fix.contains("Setup…"), "{fix}");
        assert!(fix.contains("Privacy & Security"), "{fix}");
        assert!(!report.ok());
        assert!(report.render().contains("FAIL  permissions"));
    }

    /// The app's checks stand in for any the CLI ran itself: the terminal's grants never show.
    #[test]
    fn the_terminals_grants_never_show_beside_the_apps() {
        let report = merge_app(own(true), &app_answer(true, true));
        assert_eq!(
            ids(&report),
            ["cua_driver", "cua_permissions", "picker", "app_location"]
        );
        let text = report.render();
        assert!(!text.contains("com.apple.Terminal"), "{text}");
        assert!(!text.contains("/usr/local/bin"), "{text}");
    }

    /// With the app not running, the permissions line says so (a warning) and the terminal's
    /// grants are never printed. The CLI's own cua-driver check stays.
    #[test]
    fn with_the_app_not_running_its_permissions_are_unknown() {
        let report = merge_app(own(true), &AppDoctor::NotRunning);
        let perms = by(&report, "cua_permissions");
        assert!(perms.is_warning(), "{perms:?}");
        assert_eq!(
            perms.detail,
            "Wingsuit.app isn't running, so its permissions can't be read."
        );
        assert_eq!(
            perms.fix.as_deref(),
            Some("Open it, then run wingsuit doctor again.")
        );
        assert_eq!(
            by(&report, "cua_driver").detail,
            "0.76.3 at /usr/local/bin/cua-driver"
        );
        assert!(report.ok());
        let text = report.render();
        assert!(!text.contains("com.apple.Terminal"), "{text}");
        assert!(!text.contains("grants of"), "{text}");
    }

    /// A running app that did not answer (an older one, or a run past the limit) warns with
    /// the reason, and never shows the terminal's grants.
    #[test]
    fn a_running_app_that_does_not_answer_warns() {
        let report = merge_app(
            own(true),
            &AppDoctor::NoAnswer("Wingsuit did not answer in time".into()),
        );
        let perms = by(&report, "cua_permissions");
        assert!(perms.is_warning(), "{perms:?}");
        assert!(
            perms.detail.contains("Wingsuit did not answer in time"),
            "{perms:?}"
        );
        assert!(!report.render().contains("com.apple.Terminal"));
    }

    /// An answer without one of the two checks warns for it rather than leave it out.
    #[test]
    fn an_answer_missing_a_check_warns_for_it() {
        let AppDoctor::Answered(mut checks) = app_answer(true, true) else {
            unreachable!()
        };
        checks.retain(|c| c.id != "cua_permissions");
        let report = merge_app(own(false), &AppDoctor::Answered(checks));
        assert_eq!(
            ids(&report),
            ["cua_driver", "cua_permissions", "picker", "app_location"]
        );
        assert!(by(&report, "cua_permissions").is_warning(), "{report:?}");
    }

    /// A loopback port that nothing listens on.
    fn closed_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    fn ollama_at(url: &str) -> Config {
        let mut cfg = Config::default();
        cfg.models.ollama_url = url.into();
        cfg
    }

    /// The Ollama check keeps its words for each way the lookup can fail, and for a pass.
    #[tokio::test]
    async fn ollama_check_says_what_went_wrong() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let start = Some(if PACKAGED {
            FIX_LOCAL_MODELS.to_string()
        } else {
            "Start Ollama (ollama serve), or install it from ollama.com.".to_string()
        });

        let check = ollama_check(&ollama_at("http://192.0.2.1:11434")).await;
        assert_eq!(
            check.detail,
            "192.0.2.1:11434 is not loopback; not contacted"
        );
        assert_eq!(
            check.fix.as_deref(),
            Some(if PACKAGED {
                "Set Ollama address to http://127.0.0.1:11434 in Wingsuit Settings > Models > Advanced."
            } else {
                "Set models.ollama_url to http://127.0.0.1:11434."
            })
        );

        let port = closed_port();
        let check = ollama_check(&ollama_at(&format!("http://127.0.0.1:{port}"))).await;
        assert!(!check.ok);
        assert_eq!(check.detail, format!("nothing answers at 127.0.0.1:{port}"));
        assert_eq!(check.fix, start);

        let server = MockServer::start().await;
        let at = server.address().to_string();
        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(ResponseTemplate::new(500))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let check = ollama_check(&ollama_at(&server.uri())).await;
        assert_eq!(check.detail, format!("{at} answered status 500"));
        assert_eq!(check.fix, start);

        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(ResponseTemplate::new(200).set_body_string("Ollama is running"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let check = ollama_check(&ollama_at(&server.uri())).await;
        assert_eq!(
            check.detail,
            format!("{at} sent something that is not Ollama's /api/tags")
        );
        assert_eq!(check.fix, start);

        Mock::given(method("GET"))
            .and(path("/api/tags"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"models": [{"name": "qwen3.5:9b"}]})),
            )
            .mount(&server)
            .await;
        let mut cfg = ollama_at(&server.uri());
        cfg.models.local_plan = "qwen3.5:9b".into();
        cfg.models.local_deep = "qwen3.5:9b".into();
        let check = ollama_check(&cfg).await;
        assert!(check.ok && check.fix.is_none(), "{check:?}");
        assert_eq!(check.detail, format!("{at} has qwen3.5:9b"));
        // A separate Think model can be missing even when Fast is ready.
        cfg.models.local_reason = "think:4b".into();
        let check = ollama_check(&cfg).await;
        assert_eq!(check.detail, format!("{at} is missing think:4b"));
        cfg.models.local_reason.clone_from(&cfg.models.local_plan);
        cfg.models.local_deep = "holo".into();
        let check = ollama_check(&cfg).await;
        assert!(!check.ok);
        assert_eq!(check.detail, format!("{at} is missing holo"));
        if PACKAGED {
            assert_eq!(check.fix, start);
        } else {
            assert_eq!(check.fix.as_deref(), Some("Run: ollama pull holo"));
        }
    }

    #[tokio::test]
    async fn local_only_never_contacts_a_remote_endpoint() {
        let cfg = Config::default();
        let err = systemone_health(&cfg, "http://192.0.2.1:8080/v1/systemone", "m")
            .await
            .unwrap_err();
        assert!(err.contains("not contacted"), "{err}");
    }
}
