//! The person's folders under Home, for the agent's `file` action.
//!
//! [`home`] lists a folder and reads a plain text file. New files go through a separate
//! two-stage review that verifies only the bytes of its own new file. Nothing here reads
//! the words of a request: the agent names folders and files exactly as a listing shows them.

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;

pub mod home;
mod new_text;
mod subset;
#[cfg(target_os = "macos")]
pub use new_text::image_export;
pub use new_text::{PreparedText, TextFailure};
pub use subset::PreparedSubset;

/// Words that name a password or a key file.
const SECRET_WORDS: [&str; 17] = [
    "password",
    "passwords",
    "passcode",
    "key",
    "keys",
    "keychain",
    "credential",
    "credentials",
    "secret",
    "secrets",
    "token",
    "tokens",
    "env",
    "pem",
    "rsa",
    "ssh",
    "recovery",
];

/// The person's folders under Home, for the agent's file tool: listings, plain text reads and
/// separately reviewed new files.
#[async_trait]
pub trait Files: Send + Sync {
    /// The user's home folder.
    fn home(&self) -> PathBuf;

    /// What is in one folder under Home, bound without following a link ([`home::list`]).
    /// Listing access alone does not vouch for that, so only a provider with file binding
    /// opts in.
    async fn list_home(&self, _path: &home::HomePath) -> Result<home::Listing, &'static str> {
        Err(home::NO_ACCESS)
    }

    /// The words of one plain text file under Home ([`home::read_text`]).
    async fn read_text(&self, _path: &home::HomePath) -> Result<String, &'static str> {
        Err(home::NO_ACCESS)
    }

    /// Bind a proposed destination without creating anything. Existing file providers
    /// are read-only by default.
    async fn prepare_text(&self, _folder: &str, _name: &str) -> Result<PreparedText, TextFailure> {
        Err(TextFailure::Invalid)
    }

    /// Pin a named source and a new sibling without granting a listing-only
    /// provider authority to create or copy files.
    async fn prepare_subset(
        &self,
        _parent: &str,
        _source: &str,
        _destination: &str,
    ) -> Result<PreparedSubset, TextFailure> {
        Err(TextFailure::Invalid)
    }

    /// Bind the original saved image and an unused, same-folder destination.
    #[cfg(target_os = "macos")]
    async fn prepare_image(
        &self,
        _path: &Path,
        _name: &str,
        _folder: Option<&str>,
    ) -> Result<image_export::PreparedImage, &'static str> {
        Err(image_export::CHANGED)
    }
}

/// File types the file tool never names: opening runs them, or they hold secrets, or are half
/// there.
const NEVER: [&str; 31] = [
    "command",
    "tool",
    "terminal",
    "sh",
    "app",
    "pkg",
    "mpkg",
    "dmg",
    "jar",
    "workflow",
    "scpt",
    "scptd",
    "applescript",
    "webloc",
    "inetloc",
    "fileloc",
    "url",
    "mobileconfig",
    "pem",
    "p12",
    "pfx",
    "env",
    "keystore",
    "keychain",
    "kdbx",
    "1pux",
    "agilekeychain",
    "opvault",
    "crdownload",
    "download",
    "part",
];

/// How long one folder gets to be listed.
const LIST_TIMEOUT: Duration = Duration::from_secs(2);
/// The folders under home that macOS guards: the first read of one makes it ask the user's
/// leave. They are never listed, nor anything in them, so the file tool never makes it ask.
const GUARDED: [&str; 3] = ["Desktop", "Documents", "Downloads"];

/// The real thing: the user's own folders.
pub struct MacFiles {
    home: PathBuf,
}

impl std::fmt::Debug for MacFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacFiles").finish_non_exhaustive()
    }
}

impl MacFiles {
    pub fn at(home: PathBuf) -> Self {
        Self { home }
    }

    /// `$HOME`'s folders; `None` without one.
    pub fn new() -> Option<Self> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        home.is_absolute().then(|| Self::at(home))
    }
}

#[async_trait]
impl Files for MacFiles {
    fn home(&self) -> PathBuf {
        self.home.clone()
    }

    async fn list_home(&self, path: &home::HomePath) -> Result<home::Listing, &'static str> {
        home::list(self.home(), path.clone()).await
    }

    async fn read_text(&self, path: &home::HomePath) -> Result<String, &'static str> {
        home::read_text(self.home(), path.clone()).await
    }

    async fn prepare_text(&self, folder: &str, name: &str) -> Result<PreparedText, TextFailure> {
        new_text::prepare(self.home(), folder, name).await
    }

    async fn prepare_subset(
        &self,
        parent: &str,
        source: &str,
        destination: &str,
    ) -> Result<PreparedSubset, TextFailure> {
        subset::prepare(self.home(), parent, source, destination).await
    }

    #[cfg(target_os = "macos")]
    async fn prepare_image(
        &self,
        path: &Path,
        name: &str,
        folder: Option<&str>,
    ) -> Result<image_export::PreparedImage, &'static str> {
        image_export::PreparedImage::prepare(
            self.home(),
            path.to_owned(),
            name.to_owned(),
            folder.map(str::to_owned),
        )
        .await
    }
}

/// Apps that open documents, as said, their `open -a` names and bundle ids.
const FILE_APPS: [(&str, &str, &str); 9] = [
    ("preview", "Preview", "com.apple.Preview"),
    ("textedit", "TextEdit", "com.apple.TextEdit"),
    ("text edit", "TextEdit", "com.apple.TextEdit"),
    ("pages", "Pages", "com.apple.iWork.Pages"),
    ("numbers", "Numbers", "com.apple.iWork.Numbers"),
    ("keynote", "Keynote", "com.apple.iWork.Keynote"),
    (
        "quicktime player",
        "QuickTime Player",
        "com.apple.QuickTimePlayerX",
    ),
    (
        "quicktime",
        "QuickTime Player",
        "com.apple.QuickTimePlayerX",
    ),
    ("photos", "Photos", "com.apple.Photos"),
];
/// The default blackout list's apps by name, so one that is not running is still refused.
const PRIVATE_APPS: [(&str, &str); 6] = [
    ("1password", "com.1password.1password"),
    ("1password 7", "com.agilebits.onepassword7"),
    (
        "1password 7 - password manager",
        "com.agilebits.onepassword7",
    ),
    ("bitwarden", "com.bitwarden.desktop"),
    ("keychain access", "com.apple.keychainaccess"),
    ("passwords", "com.apple.Passwords"),
];

/// The app on the fixed list these words name.
pub fn known_app(said: &str) -> Option<&'static str> {
    FILE_APPS
        .iter()
        .find(|(words, ..)| *words == said)
        .map(|(_, app, _)| *app)
}

/// The bundle id of `app`, when it is known by name.
pub fn bundle_id(app: &str) -> Option<&'static str> {
    let app = app.to_lowercase();
    FILE_APPS
        .iter()
        .map(|(_, name, id)| (*name, *id))
        .chain(PRIVATE_APPS)
        .find(|(name, _)| name.eq_ignore_ascii_case(&app))
        .map(|(_, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_on_the_list_are_known_by_name() {
        for (said, app) in [
            ("preview", "Preview"),
            ("textedit", "TextEdit"),
            ("text edit", "TextEdit"),
            ("pages", "Pages"),
            ("numbers", "Numbers"),
            ("keynote", "Keynote"),
            ("quicktime", "QuickTime Player"),
            ("quicktime player", "QuickTime Player"),
            ("photos", "Photos"),
        ] {
            assert_eq!(known_app(said), Some(app), "{said:?}");
            assert!(bundle_id(app).is_some(), "{app:?}");
        }
        assert_eq!(known_app("--args"), None);
        assert_eq!(known_app("kitchen"), None);
        assert_eq!(bundle_id("1Password"), Some("com.1password.1password"));
        assert_eq!(
            bundle_id("Keychain Access"),
            Some("com.apple.keychainaccess")
        );
    }
}
