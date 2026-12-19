//! The rows of `evals/commands/commands.jsonl`: one utterance each, in one built-in app, with
//! the setup that puts the app in its starting state and the restore that puts it back
//! (`evals/README.md`). The live overlay check (`tests/e2e_overlay_order.rs`) sends rows to the
//! running app.

use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::load_jsonl;

/// Why a send-mode row (or a task that mails) was skipped.
pub const NO_MAIL_ADDRESS: &str = "no evals.mail_test_address";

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
