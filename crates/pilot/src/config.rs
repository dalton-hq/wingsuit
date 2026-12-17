//! The pilot's settings: commit thresholds, confirm categories, timings and privacy.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use wingsuit_eyes::blackout::Blackout;

use crate::commit::Thresholds;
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
    /// A single read-only extraction, calculation plan or independent arithmetic check.
    /// Interactive predictions still use `cloud_ms`.
    pub cloud_calculation_ms: u32,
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
            cloud_calculation_ms: 18_000,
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
    pub thresholds: Thresholds,
    /// The soft-confirm countdown (2000, 3000 or 5000 selectable).
    pub countdown_ms: u32,
    /// Risky categories that get the countdown. `Other` always does: see [`Self::needs_confirm`].
    pub confirm: BTreeSet<RiskCategory>,
    /// How long the ghost cursor glides before an action lands. 0 is the fastest setting: a
    /// 50 ms flash.
    pub cursor_speed_ms: u32,
    /// How long transient overlay marks stay up.
    pub mark_ttl_ms: u32,
    /// The most on-screen elements offered to the picker. Kev-0.8B takes 130–300 ms for 20–40
    /// options and 0.5–1.0 s for 100 (`systemone.md` §8 item 6).
    pub max_pick: usize,
    pub max_quick: usize,
    pub decide_timeout_ms: u32,
    /// How long the Plan role's pick may take before the step moves on to the next rung (vision,
    /// the guesses). A cold 9B model on a 16 GB Mac can take minutes.
    pub llm_pick_timeout_ms: u32,
    /// How long one vision call (the Deep role's point) may take before the step moves on.
    pub vision_timeout_ms: u32,
    /// Repeats of the same action on the same screen before an agent counts as stuck.
    pub loop_limit: usize,
    /// The most agents one request runs at once; the rest queue on the last one.
    pub max_agents: usize,
    /// Only capture windows an agent holds the lease on.
    pub capture_only_leased: bool,
    /// Bundle ids that are never captured or sent anywhere.
    pub blackout: Vec<String>,
    pub listen_mode: ListenMode,
    /// Decide, but never show or act: the step returns `WouldDo` before the ghost cursor.
    pub dry_run: bool,
    /// The picker's name, as the user sees it ("Kev isn't running").
    pub picker_name: String,
    /// Also say the confirm aloud.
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

impl Default for PilotConfig {
    fn default() -> Self {
        Self {
            thresholds: Thresholds::default(),
            countdown_ms: 3000,
            confirm: RiskCategory::ALL.into_iter().collect(),
            cursor_speed_ms: 180,
            mark_ttl_ms: 4000,
            max_pick: 40,
            max_quick: 20,
            decide_timeout_ms: 1500,
            llm_pick_timeout_ms: 10_000,
            vision_timeout_ms: 20_000,
            loop_limit: 3,
            max_agents: 4,
            capture_only_leased: true,
            blackout: Blackout::default_ids(),
            listen_mode: ListenMode::Hold,
            dry_run: false,
            picker_name: "Kev".to_string(),
            speak_confirms: false,
            training_log: None,
            headless: false,
            instructions: String::new(),
            drive: DriveLimits::default(),
        }
    }
}

impl PilotConfig {
    /// Whether a risky action of category `cat` gets the countdown. `Other` always does, even
    /// when it was removed from `confirm`.
    pub fn needs_confirm(&self, cat: RiskCategory) -> bool {
        cat == RiskCategory::Other || self.confirm.contains(&cat)
    }

    /// The blackout list as a matcher.
    pub fn blackout_list(&self) -> Blackout {
        Blackout::new(self.blackout.iter().cloned())
    }
}
