//! Apps that are never captured or sent anywhere.

use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct Blackout {
    ids: HashSet<String>,
}

impl Blackout {
    pub fn new(ids: impl IntoIterator<Item = String>) -> Self {
        Self {
            ids: ids.into_iter().map(|s| s.to_lowercase()).collect(),
        }
    }

    /// False when the bundle id is on the list (case-insensitive).
    pub fn allows(&self, bundle_id: &str) -> bool {
        !self.ids.contains(&bundle_id.to_lowercase())
    }

    pub fn default_ids() -> Vec<String> {
        [
            "com.1password.1password",
            "com.agilebits.onepassword7",
            "com.bitwarden.desktop",
            "com.apple.keychainaccess",
            "com.apple.Passwords",
        ]
        .map(String::from)
        .to_vec()
    }
}

/// The default is the built-in list, never an empty one: an empty blackout
/// would silently allow password managers.
impl Default for Blackout {
    fn default() -> Self {
        Self::new(Self::default_ids())
    }
}
