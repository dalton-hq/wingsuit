//! `wingsuit doctor`: is everything Wingsuit needs installed, running and allowed?
//!
//! Read-only. It starts a private cua-driver daemon on its own socket (never the running
//! core's), asks it `health_report {}` and `check_permissions {}` exactly as written (no
//! `prompt`, no `probe_direct_capture`), then stops it. Nothing here can raise a macOS
//! permission or keychain dialog. Model servers are only asked for health, and a non-loopback
//! endpoint is never contacted while local-only mode is on.
//!
//! A check with `ok` true and a `fix` is a **warning**: worth knowing, not a failure.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use url::Url;
use wingsuit_decide::{DecideError, HttpDecider};
use wingsuit_ears::models::{
    model_dir, ort_dylib_path, silero_path, smart_turn_path, voxtral_binary_in, voxtral_model_in,
    voxtral_model_missing,
};
use wingsuit_hands::cua::{CuaMcpDriver, PINNED_VERSION, find_binary};
use wingsuit_llm::credentials::Credential;
use wingsuit_proto::messages::DoctorCheckMsg;

use crate::config::{Config, KEV_ENDPOINT, SttEngine, is_loopback_url};
use crate::paths;
use crate::runtime::CredentialChoice;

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
pub const CHECKS: [(&str, &str, bool); 11] = [
    ("cua_driver", "cua-driver", true),
    ("cua_permissions", "permissions", true),
    ("picker", "picker", true),
    ("picker_model", "picker model", false),
    ("quick", "quick", false),
    ("ollama", "ollama", true),
    ("onnxruntime", "onnx runtime", true),
    ("ears_models", "speech models", true),
    ("voxtral", "voxtral", false),
    ("anthropic", "anthropic", false),
    ("app_location", "Wingsuit.app", true),
];

pub const FIX_INSTALL_CUA: &str = "Run ./install.sh to install cua-driver 0.76.3.";
pub const FIX_MODELS_UP: &str = "Run wingsuit models up to start Kev.";
pub const FIX_FETCH: &str = "Run wingsuit models fetch.";
pub const FIX_VOXTRAL: &str =
    "Run scripts/fetch-voxtral.sh to build voxtral.c and download the model (about 9 GB).";
pub const FIX_GRANTS: &str = "Open Wingsuit.app and grant Accessibility and Screen Recording when it asks (docs/onboarding.md).";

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
        let c = Self::fail(
            id,
            "did not answer in time",
            "Run wingsuit doctor in Terminal to see why.",
        );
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
}

/// Every check, with this Mac's credentials. Before cloud consent the doctor only looks for
/// them offline; the full lookup (`ANTHROPIC_API_KEY`, else `ant`) runs only once the cloud
/// is allowed.
pub async fn run(cfg: &Config) -> DoctorReport {
    run_with(cfg, &CredentialChoice::Resolve).await
}

/// [`run`] with the credentials from `creds`. The checks run in [`CHECKS`] order, each with
/// its own time limit, so one that hangs is reported and the rest still run.
pub async fn run_with(cfg: &Config, creds: &CredentialChoice) -> DoctorReport {
    let mut checks = Vec::new();
    let (driver, perms) = tokio::time::timeout(CUA_TIMEOUT + Duration::from_secs(5), cua_checks())
        .await
        .unwrap_or_else(|_| {
            (
                Check::timed_out("cua_driver"),
                Check::timed_out("cua_permissions"),
            )
        });
    checks.push(driver);
    checks.push(perms);
    let picker = bounded("picker", picker_check(cfg)).await;
    let picker_ok = picker.ok;
    checks.push(picker);
    checks.push(picker_model_check(cfg));
    checks.push(bounded("quick", quick_check(cfg, picker_ok)).await);
    checks.push(bounded("ollama", ollama_check(cfg)).await);
    checks.push(onnx_check());
    checks.push(speech_models_check());
    if cfg.models.stt == SttEngine::Voxtral {
        checks.push(voxtral_check_in(&model_dir()));
    }
    checks.push(bounded("anthropic", anthropic(cfg, creds)).await);
    checks.push(app_check());
    DoctorReport { checks }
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
        "Accessibility {}, Screen Recording {} (grants of {whose}, attribution {attribution})",
        word(ax),
        word(sr)
    );
    if attribution != "host" {
        return Check::fail(
            "cua_permissions",
            detail,
            "cua-driver is not running embedded, so these are not Wingsuit.app's grants. Reinstall with ./install.sh.",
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
    Check::pass("cua_permissions", detail)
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
        Err(why) => Check::fail("picker", format!("{at} {why}"), FIX_MODELS_UP),
    }
}

/// Ruling: the picker should be Kev on its default port. Anything else warns.
fn picker_model_check(cfg: &Config) -> Check {
    let m = &cfg.models;
    let kev_default = KEV_ENDPOINT.trim_end_matches("/v1/systemone");
    if m.picker_endpoint.starts_with(kev_default) {
        Check::pass(
            "picker_model",
            format!("Kev ({}) on {}", m.picker_model, where_(KEV_ENDPOINT)),
        )
    } else {
        Check::warn(
            "picker_model",
            format!(
                "the picker is at {}, not Kev's default {}; Wingsuit's thresholds are tuned for Kev",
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
                FIX_MODELS_UP,
            )
        };
    }
    let at = where_(&m.quick_endpoint);
    match systemone_health(cfg, &m.quick_endpoint, &m.quick_model).await {
        Ok(()) => Check::pass("quick", format!("{} answers at {at}", m.quick_model)),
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
    for model in [&m.local_compose, &m.local_plan, &m.local_deep] {
        if !out.contains(model) {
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
    // Ollama is always local, whatever the privacy mode.
    if !is_loopback_url(raw) {
        return Check::fail(
            "ollama",
            format!("{at} is not loopback; not contacted"),
            "Set models.ollama_url to http://127.0.0.1:11434.",
        );
    }
    let Ok(base) = Url::parse(raw) else {
        return Check::fail(
            "ollama",
            "models.ollama_url is not a URL",
            "Set models.ollama_url to http://127.0.0.1:11434.",
        );
    };
    let Ok(url) = base.join("api/tags") else {
        return Check::fail(
            "ollama",
            "models.ollama_url is not a URL",
            "Set models.ollama_url to http://127.0.0.1:11434.",
        );
    };
    let start = "Start Ollama (ollama serve), or install it from ollama.com.";
    let http = match reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_TIMEOUT)
        .build()
    {
        Ok(h) => h,
        Err(e) => return Check::fail("ollama", e.to_string(), start),
    };
    let tags: Value = match http.get(url).send().await {
        Ok(resp) if resp.status().is_success() => match resp.json().await {
            Ok(v) => v,
            Err(_) => {
                return Check::fail(
                    "ollama",
                    format!("{at} sent something that is not Ollama's /api/tags"),
                    start,
                );
            }
        },
        Ok(resp) => {
            return Check::fail(
                "ollama",
                format!("{at} answered status {}", resp.status().as_u16()),
                start,
            );
        }
        Err(_) => return Check::fail("ollama", format!("nothing answers at {at}"), start),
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
        let pulls: Vec<String> = missing.iter().map(|m| format!("ollama pull {m}")).collect();
        Check::fail(
            "ollama",
            format!("{at} is missing {}", missing.join(", ")),
            format!("Run: {}", pulls.join("; ")),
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
            "Run brew install onnxruntime (or make setup), or set ORT_DYLIB_PATH.",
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
    let dir = paths::models_cache();
    if missing.is_empty() {
        Check::pass(
            "ears_models",
            format!("Silero VAD and Smart Turn in {}", dir.display()),
        )
    } else {
        Check::fail(
            "ears_models",
            format!("missing {} in {}", missing.join(", "), dir.display()),
            FIX_FETCH,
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
    anthropic_check(cfg, creds.resolve_if_allowed(cfg).await, creds.present())
}

/// Optional: without credentials every LLM step runs locally.
///
/// `cred` is the full lookup, done only when the cloud is allowed; `present` is the offline look
/// (never `ant`, never the network), which is all the doctor does before consent.
fn anthropic_check(cfg: &Config, cred: Option<Credential>, present: bool) -> Check {
    let consent = if cfg.privacy.cloud_consent && !cfg.privacy.local_only {
        "cloud consent given"
    } else {
        "not used until you consent"
    };
    match cred {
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
            "Run ./install.sh to build and install Wingsuit.app.",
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

    /// A typo in a check id would otherwise make a silently "required" check.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "not in CHECKS")]
    fn an_unknown_check_id_panics_in_debug() {
        let _ = Check::pass("no_such_check", "x");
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
            ["qwen3.5:9b", "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M"]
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
        let c = Check::timed_out("picker");
        assert!(!c.ok && c.fix.is_some(), "{c:?}");
        let q = Check::timed_out("quick");
        assert!(q.ok && q.is_warning(), "{q:?}");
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
