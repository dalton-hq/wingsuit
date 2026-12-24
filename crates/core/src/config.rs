//! The user's settings: `config.toml`, owned by the core.
//!
//! The shell edits settings through `settings.set { key, value }` with the dotted keys in
//! [`KEYS`], and shows them from [`Config::to_json`] (`settings.snapshot`). Every field has
//! a default, and the defaults for the decision model and speech-to-text follow the Mac's RAM.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::sysinfo::total_ram_bytes;

/// The downloadable app bundles its own model server and manages downloads in Settings.
pub(crate) const PACKAGED: bool =
    matches!(option_env!("WINGSUIT_PACKAGED"), Some(flag) if matches!(flag.as_bytes(), b"1"));

/// Macs with at least this much RAM get Kev-4B and the 9B writer by default. Speech-to-text is
/// Apple's on every Mac: Voxtral is never a default, only the user's choice.
pub const BIG_MAC_RAM: u64 = 32 << 30;
pub const KEV_SMALL: &str = "jaredpalmer/kev-0.8b";
pub const KEV_LARGE: &str = "jaredpalmer/kev-4b";
const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
/// The smaller download offered in setup, only by explicit choice.
const LOCAL_WRITER_COMPACT: &str = wingsuit_llm::ollama::COMPACT_MODEL;
/// The local writer and planner below [`BIG_MAC_RAM`]: a 9B model (about 6.5 GB) does not fit
/// beside macOS, the picker and the user's apps on a small Mac.
pub const LOCAL_WRITER_SMALL: &str = wingsuit_llm::ollama::SMALL_MODEL;
/// The local writer and planner from [`BIG_MAC_RAM`] up.
pub const LOCAL_WRITER_LARGE: &str = "qwen3.5:9b";
/// Kev's `/v1/systemone` server. Quick questions go here too unless the user opts into
/// Laya on 8081 (`docs/reference/systemone.md` §8).
pub const KEV_ENDPOINT: &str = "http://127.0.0.1:8080/v1/systemone";
/// Accepted legacy durations so existing settings files round-trip unchanged.
pub const COUNTDOWNS_MS: [u32; 3] = [2000, 3000, 5000];

/// Every settable key, in the order of the settings table.
pub const KEYS: &[&str] = &[
    "general.listen_mode",
    "general.microphone_uid",
    "general.speak_confirms",
    "general.training_log",
    "models.stt",
    "models.end_of_turn",
    "models.picker_endpoint",
    "models.picker_model",
    "models.quick_endpoint",
    "models.quick_model",
    "models.decide_timeout_ms",
    "models.ollama_url",
    "models.claude_enabled",
    "models.llm_plan",
    "models.llm_deep",
    "models.llm_reason",
    "models.llm_reason_sees",
    "models.llm_backup",
    "models.retry_selected_only",
    "models.local_plan",
    "models.local_reason",
    "models.local_deep",
    "safety.countdown_ms",
    "safety.confirm_send",
    "safety.confirm_delete",
    "safety.confirm_pay",
    "safety.confirm_post",
    "safety.capture_only_leased",
    "safety.always_allow_mouse_keyboard",
    "safety.blackout",
    "safety.sensitive_apps",
    "privacy.local_only",
    "privacy.cloud_consent",
    "privacy.cloud_consent_asked",
    "privacy.connected_provider_consent",
    "bar.corner",
    "bar.orientation",
    "bar.cursor_speed_ms",
    "bar.mark_ttl_ms",
    "agents.max_agents",
    "agents.loop_limit",
    "evals.mail_test_address",
    "instructions.custom",
];

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("unknown setting `{0}`")]
    UnknownKey(String),
    #[error("setting `{key}` takes a {expected}")]
    WrongType { key: String, expected: &'static str },
    #[error("setting `{key}`: {reason}")]
    Invalid { key: String, reason: String },
    /// The text never includes the file's contents: only its path, the position and a
    /// generic reason (the file can hold the user's test address).
    #[error("config file is not valid TOML: {0}")]
    Parse(String),
    /// A model endpoint that is not loopback while local-only mode is on. The URL is left
    /// out of the message: it may carry credentials.
    #[error(
        "setting `{key}` must point at 127.0.0.1, ::1 or localhost while local-only mode is on"
    )]
    NotLoopback { key: String },
    #[error("config file: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub general: General,
    pub models: Models,
    pub safety: Safety,
    pub privacy: Privacy,
    pub bar: Bar,
    pub agents: Agents,
    pub evals: Evals,
    pub instructions: Instructions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenMode {
    /// Hold ⌥Space to talk.
    Hold,
    /// Tap ⌥Space to start and stop.
    Tap,
    /// Always listening.
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttEngine {
    /// Apple's transcriber in the shell.
    Apple,
    /// Voxtral Realtime through `voxtral.c`.
    Voxtral,
}

/// Where the bar sits: bottom center or one of the four corners.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    BottomCenter,
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
}

/// Which way the pill lies: its buttons side by side, or stacked to sit along a side of the
/// screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    pub listen_mode: ListenMode,
    /// Core Audio device UID. Empty follows the Mac's default input.
    pub microphone_uid: String,
    pub speak_confirms: bool,
    pub training_log: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            listen_mode: ListenMode::Hold,
            microphone_uid: String::new(),
            speak_confirms: false,
            training_log: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Models {
    pub stt: SttEngine,
    pub end_of_turn: String,
    pub picker_endpoint: String,
    pub picker_model: String,
    pub quick_endpoint: String,
    pub quick_model: String,
    pub decide_timeout_ms: u32,
    pub ollama_url: String,
    /// Whether Wingsuit may use the external Claude sign-in.
    pub claude_enabled: bool,
    pub llm_plan: String,
    pub llm_deep: String,
    /// The model a task loop turn escalates to when it needs harder thinking: after a
    /// failure, when it is stuck, or before it would ask the user.
    pub llm_reason: String,
    /// Whether `llm_reason` sees images. Settings sets it from the model's listing; a text-only
    /// thinking model hands pictures of the window to `llm_deep`.
    pub llm_reason_sees: bool,
    /// Preferred fallback within a provider. Empty leaves the choice to the router.
    pub llm_backup: String,
    /// Limit cloud retries to the four chosen slots.
    pub retry_selected_only: bool,
    /// Ollama tag for Fast and the default for Think.
    pub local_plan: String,
    /// Empty follows Fast, including after the user changes it.
    pub local_reason: String,
    /// Ollama tag for requests that include screenshots.
    pub local_deep: String,
}

/// The small-Mac models; [`Config::defaults_for_ram`] upgrades them on big Macs.
impl Default for Models {
    fn default() -> Self {
        Self {
            stt: SttEngine::Apple,
            end_of_turn: "smart_turn_v3".into(),
            picker_endpoint: KEV_ENDPOINT.into(),
            picker_model: KEV_SMALL.into(),
            quick_endpoint: KEV_ENDPOINT.into(),
            quick_model: KEV_SMALL.into(),
            decide_timeout_ms: 1500,
            ollama_url: DEFAULT_OLLAMA_URL.into(),
            // Preserve sign-in for configurations that predate the provider switch.
            claude_enabled: true,
            llm_plan: wingsuit_llm::router::DEFAULT_CLOUD_MODEL.into(),
            llm_deep: wingsuit_llm::router::DEFAULT_CLOUD_MODEL.into(),
            llm_reason: wingsuit_llm::router::DEFAULT_REASON_MODEL.into(),
            llm_reason_sees: true,
            llm_backup: wingsuit_llm::router::DEFAULT_CLOUD_MODEL.into(),
            retry_selected_only: false,
            local_plan: LOCAL_WRITER_SMALL.into(),
            local_reason: String::new(),
            local_deep: "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Safety {
    /// Retained for compatibility. Timed approvals never wait in this build.
    pub countdown_ms: u32,
    pub confirm_send: bool,
    pub confirm_delete: bool,
    pub confirm_pay: bool,
    pub confirm_post: bool,
    pub capture_only_leased: bool,
    /// Skip the mouse and keyboard loan prompt while the interactive app is attached.
    pub always_allow_mouse_keyboard: bool,
    /// Bundle ids that are never captured or sent anywhere.
    pub blackout: Vec<String>,
    /// Opening or first acting in one of these apps requires an attached shell.
    pub sensitive_apps: Vec<String>,
}

impl Default for Safety {
    fn default() -> Self {
        Self {
            countdown_ms: 3000,
            confirm_send: true,
            confirm_delete: true,
            confirm_pay: true,
            confirm_post: true,
            capture_only_leased: true,
            always_allow_mouse_keyboard: false,
            blackout: wingsuit_eyes::blackout::Blackout::default_ids(),
            sensitive_apps: wingsuit_pilot::config::default_sensitive(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Privacy {
    /// Nothing leaves loopback. Stays on until the user consents to the cloud.
    pub local_only: bool,
    pub cloud_consent: bool,
    /// The user answered the consent question, either way. The core asks on connect
    /// only while this is false, so "Stay local" is remembered across relaunches.
    pub cloud_consent_asked: bool,
    /// Older consent covers only providers selected for a model slot.
    pub connected_provider_consent: bool,
}

impl Default for Privacy {
    fn default() -> Self {
        Self {
            local_only: true,
            cloud_consent: false,
            cloud_consent_asked: false,
            connected_provider_consent: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bar {
    pub corner: Corner,
    pub orientation: Orientation,
    pub cursor_speed_ms: u32,
    pub mark_ttl_ms: u32,
}

impl Default for Bar {
    fn default() -> Self {
        Self {
            corner: Corner::BottomCenter,
            orientation: Orientation::Horizontal,
            cursor_speed_ms: 180,
            mark_ttl_ms: 4000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Agents {
    pub max_agents: u32,
    pub loop_limit: u32,
}

impl Default for Agents {
    fn default() -> Self {
        Self {
            max_agents: 4,
            loop_limit: 3,
        }
    }
}

/// Settings for the live eval suites. The test address only ever lives in the user's own
/// config file, so `Debug` does not print it.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Evals {
    pub mail_test_address: String,
}

impl fmt::Debug for Evals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown = if self.mail_test_address.is_empty() {
            ""
        } else {
            "<redacted>"
        };
        f.debug_struct("Evals")
            .field("mail_test_address", &shown)
            .finish()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Instructions {
    /// The user's own instructions for the LLM.
    pub custom: String,
}

/// The small-Mac defaults: safe on any machine.
impl Default for Config {
    fn default() -> Self {
        Self {
            general: General::default(),
            models: Models::default(),
            safety: Safety::default(),
            privacy: Privacy::default(),
            bar: Bar::default(),
            agents: Agents::default(),
            evals: Evals::default(),
            instructions: Instructions::default(),
        }
    }
}

impl Config {
    /// The defaults for a Mac with `bytes` of RAM: Kev-4B and the 9B writer from 32 GiB up,
    /// Kev-0.8B and the 4B writer below. Speech-to-text is Apple's whatever the RAM: Voxtral is
    /// a 9 GB model that holds 1.5–2.5 GB of memory while it is selected, so only the user
    /// picks it.
    pub fn defaults_for_ram(bytes: u64) -> Config {
        let mut c = Config::default();
        if bytes >= BIG_MAC_RAM {
            c.models.picker_model = KEV_LARGE.into();
            c.models.quick_model = KEV_LARGE.into();
            c.models.local_plan = LOCAL_WRITER_LARGE.into();
        }
        // The app downloads one multimodal Qwen model. A saved choice for
        // either role still wins when load_or merges the user's settings.
        if PACKAGED {
            c.models.local_deep.clone_from(&c.models.local_plan);
        }
        c
    }

    /// Loads `path`. A missing file gives the defaults for this Mac's RAM; keys the file leaves
    /// out take those defaults too. A `models.stt` the file sets is kept as written.
    pub fn load_or_default(path: &Path) -> Result<Config, ConfigError> {
        let mut defaults = Self::defaults_for_ram(total_ram_bytes());
        // A fresh installation has no cloud account until the user adds one.
        if !path.exists() {
            defaults.models.claude_enabled = false;
            defaults.clear_unavailable();
        }
        Self::load_or(path, defaults)
    }

    /// Loads `path` over `defaults`: a missing file gives `defaults`, and keys the file
    /// leaves out keep their value from `defaults`. Unknown keys in the file are ignored.
    pub fn load_or(path: &Path, defaults: Config) -> Result<Config, ConfigError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(defaults),
            Err(e) => return Err(e.into()),
        };
        let file: toml::Table = toml::from_str(&text)
            .map_err(|e| ConfigError::Parse(redacted_parse_error(path, &text, &e)))?;
        let file = serde_json::to_value(file)
            .map_err(|_| ConfigError::Parse(format!("{}: unsupported value", path.display())))?;
        let base = defaults.to_json();
        let mut merged = base.clone();
        merge(&mut merged, file.clone());
        // serde's message quotes the offending value, so it is not passed on.
        let mut config: Config =
            serde_json::from_value(merged).map_err(|_| ConfigError::Invalid {
                key: wrong_key(&base, &file).unwrap_or_else(|| "config.toml".into()),
                reason: "the value has the wrong type or is not one of the allowed choices".into(),
            })?;
        config.clear_unavailable();
        config.validate()?;
        Ok(config)
    }

    /// The cloud slots and their keys: `models.llm_plan`, `models.llm_deep`,
    /// `models.llm_reason`.
    fn cloud_models(&self) -> [(&'static str, &str); 3] {
        let m = &self.models;
        [
            ("models.llm_plan", m.llm_plan.as_str()),
            ("models.llm_deep", m.llm_deep.as_str()),
            ("models.llm_reason", m.llm_reason.as_str()),
        ]
    }

    /// Clear unusable selections without silently sending their jobs to another provider.
    fn clear_unavailable(&mut self) {
        let disabled = !self.models.claude_enabled;
        self.clear_cloud_slots(|id| {
            // Ignore a saved Claude model when its login is disconnected.
            !is_cloud_model(id) || (disabled && id.starts_with("claude-"))
        });
    }

    /// Clear every role owned by the removed account, including an unused backup.
    pub(crate) fn clear_account(&mut self, account: &str) {
        let prefix = format!("{account}:");
        self.clear_cloud_slots(|id| id.starts_with(&prefix));
    }

    /// Empty roles run locally and an empty backup stays off.
    fn clear_cloud_slots(&mut self, clear: impl Fn(&str) -> bool) {
        let m = &mut self.models;
        // The backup must honor removal even when all primary roles use other providers.
        for slot in [
            &mut m.llm_plan,
            &mut m.llm_deep,
            &mut m.llm_reason,
            &mut m.llm_backup,
        ] {
            // An empty slot uses the local model or leaves the backup off.
            if clear(slot) {
                slot.clear();
            }
        }
    }

    /// Writes `path` atomically (a temp file in the same directory, then a rename), mode
    /// 0600, creating the directory if needed.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let text = toml::to_string_pretty(self).map_err(|e| ConfigError::Parse(e.to_string()))?;
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        fs::create_dir_all(dir)?;

        static SEQ: AtomicU64 = AtomicU64::new(0);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "config.toml".into());
        let tmp = dir.join(format!(
            ".{name}.{}.{}.tmp",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let written = (|| {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
            fs::rename(&tmp, path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        Ok(written?)
    }

    /// The value of a dotted key, or `None` when `key` is not in [`KEYS`].
    pub fn get_key(&self, key: &str) -> Option<Value> {
        let (section, leaf) = split_key(key)?;
        self.to_json().get(section)?.get(leaf).cloned()
    }

    /// Sets a dotted key. Rejects unknown keys, wrong JSON types and out-of-range values,
    /// and leaves the config unchanged when it does. Withdrawing cloud consent also turns
    /// local-only mode back on.
    ///
    /// While local-only mode is on, the three endpoints must be loopback. Turning local-only
    /// on directly while one is remote is **rejected** with [`ConfigError::NotLoopback`].
    /// Withdrawing cloud consent is a privacy action and is never refused: it turns
    /// local-only on and resets every remote endpoint to its loopback default.
    pub fn set_key(&mut self, key: &str, value: Value) -> Result<(), ConfigError> {
        let (section, leaf) = split_key(key).ok_or_else(|| ConfigError::UnknownKey(key.into()))?;
        let mut json = self.to_json();
        let slot = &mut json[section][leaf];
        let expected = json_kind(slot);
        if json_kind(&value) != expected {
            return Err(ConfigError::WrongType {
                key: key.into(),
                expected,
            });
        }
        if key == "models.llm_backup"
            && value
                .as_str()
                .is_some_and(wingsuit_llm::compat::manual_only)
        {
            return Err(ConfigError::Invalid {
                key: key.into(),
                reason: "This model can only be selected for a primary job.".into(),
            });
        }
        let withdraws_consent = key == "privacy.cloud_consent" && value == Value::Bool(false);
        *slot = value;
        if withdraws_consent {
            json["privacy"]["local_only"] = Value::Bool(true);
            json["privacy"]["connected_provider_consent"] = Value::Bool(false);
            let defaults = Config::default().to_json();
            for leaf in ["picker_endpoint", "quick_endpoint", "ollama_url"] {
                let local = json["models"][leaf].as_str().is_some_and(is_loopback_url);
                if !local {
                    json["models"][leaf] = defaults["models"][leaf].clone();
                }
            }
        }
        let mut next: Config = serde_json::from_value(json).map_err(|e| ConfigError::Invalid {
            key: key.into(),
            reason: e.to_string(),
        })?;
        // Forget Claude selections in the same save that disconnects it.
        if key == "models.claude_enabled" {
            next.clear_unavailable();
        }
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Setup can change a shared local model only while both roles still match
    /// the choice it displayed. Manual settings can name other servers and models.
    pub(crate) fn use_local_model(
        &mut self,
        current: &str,
        model: String,
    ) -> Result<(), ConfigError> {
        let choices = [LOCAL_WRITER_COMPACT, LOCAL_WRITER_SMALL, LOCAL_WRITER_LARGE];
        let m = &mut self.models;
        if !self.privacy.local_only
            || m.ollama_url != DEFAULT_OLLAMA_URL
            || m.local_plan != current
            || m.local_deep != current
            || !choices.contains(&current)
            || !choices.contains(&model.as_str())
        {
            return Err(invalid(
                "models.local_plan",
                "this choice is unavailable. Check Settings › Models.".into(),
            ));
        }
        m.local_plan.clone_from(&model);
        m.local_deep = model;
        Ok(())
    }

    /// Whether anything can ask the picker. Only Always listening does ("is this for me?"):
    /// Hold, Tap and typed requests never do, so its memory is not worth holding for them.
    pub fn asks_picker(&self) -> bool {
        self.general.listen_mode == ListenMode::Always
    }

    /// Every setting as nested JSON (`{"general": {"listen_mode": "hold", …}, …}`), for
    /// `settings.snapshot`. Its leaves are exactly [`KEYS`].
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).expect("config is plain data and always serializes")
    }

    /// Checks the ranges the type system can't: the countdown, the agent
    /// limits, and that local-only mode is on unless the user consented to the cloud.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let s = &self.safety;
        if !COUNTDOWNS_MS.contains(&s.countdown_ms) {
            return Err(invalid(
                "safety.countdown_ms",
                format!("{} is not one of 2000, 3000, 5000", s.countdown_ms),
            ));
        }
        if self.agents.max_agents == 0 {
            return Err(invalid("agents.max_agents", "must be at least 1".into()));
        }
        if self.agents.loop_limit == 0 {
            return Err(invalid("agents.loop_limit", "must be at least 1".into()));
        }
        if !self.privacy.local_only && !self.privacy.cloud_consent {
            return Err(invalid(
                "privacy.local_only",
                "stays on until the user consents to the cloud".into(),
            ));
        }
        let backup = &self.models.llm_backup;
        if !backup.is_empty() && !is_cloud_model(backup) {
            return Err(invalid(
                "models.llm_backup",
                "must be empty or a cloud model id (claude-…, openrouter:…)".into(),
            ));
        }
        for (key, model) in self.cloud_models() {
            if !model.is_empty() && !is_cloud_model(model) {
                return Err(invalid(key, "must be a Claude model id (claude-…) or another provider's (openrouter:…, xai:…, gemini:…, openai:…, groq:…, cerebras:…)".into()));
            }
        }
        if self.privacy.local_only {
            let m = &self.models;
            for (key, url) in [
                ("models.picker_endpoint", &m.picker_endpoint),
                ("models.quick_endpoint", &m.quick_endpoint),
                ("models.ollama_url", &m.ollama_url),
            ] {
                if !is_loopback_url(url) {
                    return Err(ConfigError::NotLoopback { key: key.into() });
                }
            }
        }
        Ok(())
    }
}

/// Claude sign-in models are bare ids. Saved accounts use a prefix.
fn is_cloud_model(model: &str) -> bool {
    model.starts_with("claude-")
        || wingsuit_llm::compat::console_model(model).is_some()
        || wingsuit_llm::compat::compat_model(model).is_some()
}

/// True when `url` is an `http` or `https` URL whose host is loopback (`localhost`, an
/// IPv4 loopback address or `::1`), as parsed by the `url` crate: the same parser the
/// HTTP clients use, so a string they would send elsewhere can never pass here.
/// Anything that doesn't parse, or has another scheme, is not loopback.
///
/// Stricter than the parser on purpose: no backslash, whitespace or control characters
/// (which parsers drop or reinterpret), and no user info in the URL.
pub fn is_loopback_url(raw: &str) -> bool {
    if raw
        .chars()
        .any(|c| c == '\\' || c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return false;
    }
    match parsed.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// `path:line:column: invalid TOML syntax`: where the error is, never what is there.
fn redacted_parse_error(path: &Path, text: &str, err: &toml::de::Error) -> String {
    let at = err.span().map_or(0, |s| s.start).min(text.len());
    let before = &text.as_bytes()[..at];
    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
    let column = at
        - before
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1)
        + 1;
    format!("{}:{line}:{column}: invalid TOML syntax", path.display())
}

/// The first known key in `file` whose value alone makes `base` fail to load. Only key names
/// come out, never values.
fn wrong_key(base: &serde_json::Value, file: &serde_json::Value) -> Option<String> {
    KEYS.iter().find_map(|key| {
        let (section, leaf) = split_key(key)?;
        let value = file.get(section)?.get(leaf)?;
        let mut one = base.clone();
        merge(&mut one, serde_json::json!({ section: { leaf: value } }));
        serde_json::from_value::<Config>(one)
            .is_err()
            .then(|| key.to_string())
    })
}

fn invalid(key: &str, reason: String) -> ConfigError {
    ConfigError::Invalid {
        key: key.into(),
        reason,
    }
}

/// `("section", "leaf")` for a key in [`KEYS`].
fn split_key(key: &str) -> Option<(&str, &str)> {
    if !KEYS.contains(&key) {
        return None;
    }
    key.split_once('.')
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "list",
        Value::Object(_) => "table",
    }
}

/// Overlays `over` onto `base`, recursing into objects present in both.
fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) => {
            for (k, v) in over {
                match base.get_mut(&k) {
                    Some(slot) => merge(slot, v),
                    None => {
                        base.insert(k, v);
                    }
                }
            }
        }
        (slot, v) => *slot = v,
    }
}
