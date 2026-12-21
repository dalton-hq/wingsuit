//! The pilot's settings: commit thresholds, confirm categories, timings and privacy.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use wingsuit_eyes::blackout::Blackout;

use crate::risk::RiskCategory;

/// How the mic is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenMode {
    /// Hold ⌥Space to talk.
    #[default]
    Hold,
    /// Tap ⌥Space to start and stop.
    Tap,
    /// Always listening; the quick bundle's `for_me` decides what is meant for the pilot.
    Always,
}

/// The task loop's limits (`drive.rs`): it stops at whichever it reaches first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DriveLimits {
    /// Model turns (observe, decide, act) per goal.
    pub max_turns: usize,
    /// Actions per goal, across turns.
    pub max_actions: usize,
    /// How long one model call may take on the local model (Ollama).
    pub local_ms: u32,
    /// How long a goal's first model call may take on the local model: Ollama may have to load
    /// the model first (a 9B model takes about 15 s cold on a 16 GB Mac). Never less than
    /// `local_ms`.
    pub local_first_ms: u32,
    /// How long one ordinary model call may take in the cloud.
    pub cloud_ms: u32,
    /// How many past actions (with their outcomes) each turn shows the model.
    pub history: usize,
    /// How long one goal may take in all on the local model, turns and actions together.
    pub local_total_ms: u32,
    /// How long one goal may take in all in the cloud.
    pub cloud_total_ms: u32,
    /// How long one escalated turn may take on the cloud reasoning model, which thinks before
    /// it answers. Never less than `cloud_ms`.
    pub reason_ms: u32,
}

impl Default for DriveLimits {
    fn default() -> Self {
        Self {
            max_turns: 40,
            max_actions: 150,
            local_ms: 20_000,
            local_first_ms: 45_000,
            cloud_ms: 10_000,
            // Two full batches.
            history: 120,
            local_total_ms: 900_000,
            cloud_total_ms: 600_000,
            reason_ms: 60_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PilotConfig {
    /// Saved duration for compatibility. Automatic approvals never wait on it.
    pub countdown_ms: u32,
    /// Formerly timed categories, used only to identify automatic approvals in traces.
    pub confirm: BTreeSet<RiskCategory>,
    /// How long the ghost cursor glides before an action lands. 0 is the fastest setting: a
    /// 50 ms flash.
    pub cursor_speed_ms: u32,
    /// How long transient overlay marks stay up.
    pub mark_ttl_ms: u32,
    pub decide_timeout_ms: u32,
    /// Repeats of the same action on the same screen before an agent counts as stuck.
    pub loop_limit: usize,
    /// The most agents one request runs at once; the rest queue on the last one.
    pub max_agents: usize,
    /// Only capture windows an agent holds the lease on.
    pub capture_only_leased: bool,
    /// Skip the mouse and keyboard loan prompt while the interactive app is attached.
    pub always_allow_mouse_keyboard: bool,
    /// Bundle ids that are never captured or sent anywhere.
    pub blackout: Vec<String>,
    /// Bundle ids whose opening or first use in a run is risky.
    pub sensitive: Vec<String>,
    pub listen_mode: ListenMode,
    /// Decide, but never show or act: the step returns `WouldDo` before the ghost cursor.
    pub dry_run: bool,
    /// Read answers aloud. The config key predates automatic approval.
    pub speak_confirms: bool,
    /// Opt-in training log: one JSON line per step. Nothing is written when `None`.
    pub training_log: Option<PathBuf>,
    /// No shell will ever show the overlay or take a Stop (`wingsuit mcp` or `wingsuit do`
    /// without the app running). Every risky commit is then refused: nothing risky lands
    /// unseen. A tagged task is also refused its risky steps whenever no shell is attached at
    /// the moment it starts (`PilotEvent::Shell`).
    pub headless: bool,
    /// The user's own instructions for the LLM (`instructions.custom`). They follow each role's
    /// stable prompt.
    pub instructions: String,
    /// The task loop's limits.
    pub drive: DriveLimits,
}

/// The apps that can change the whole Mac or hold its secrets: the setting's default
/// (`safety.sensitive_apps`).
pub fn default_sensitive() -> Vec<String> {
    [
        "com.apple.systempreferences",
        "com.apple.keychainaccess",
        "com.apple.Passwords",
        "com.apple.Terminal",
        "com.apple.ActivityMonitor",
    ]
    .map(String::from)
    .to_vec()
}

impl Default for PilotConfig {
    fn default() -> Self {
        Self {
            countdown_ms: 3000,
            confirm: RiskCategory::ALL.into_iter().collect(),
            cursor_speed_ms: 180,
            mark_ttl_ms: 4000,
            decide_timeout_ms: 1500,
            loop_limit: 3,
            max_agents: 4,
            capture_only_leased: true,
            always_allow_mouse_keyboard: false,
            blackout: Blackout::default_ids(),
            sensitive: default_sensitive(),
            listen_mode: ListenMode::Hold,
            dry_run: false,
            speak_confirms: false,
            training_log: None,
            headless: false,
            instructions: String::new(),
            drive: DriveLimits::default(),
        }
    }
}

impl PilotConfig {
    /// Whether this category would have had a timed approval in the saved configuration.
    /// This affects tracing only. All risky actions still need an attached shell.
    pub fn needs_confirm(&self, cat: RiskCategory) -> bool {
        cat == RiskCategory::Other || self.confirm.contains(&cat)
    }

    /// Whether this app is sensitive ([`Self::sensitive`], in any case).
    pub fn asks_first(&self, bundle_id: &str) -> bool {
        self.sensitive
            .iter()
            .any(|id| id.eq_ignore_ascii_case(bundle_id))
    }

    /// The blackout list as a matcher.
    pub fn blackout_list(&self) -> Blackout {
        Blackout::new(self.blackout.iter().cloned())
    }
}
