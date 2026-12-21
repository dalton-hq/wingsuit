//! Errors every [`crate::driver::Driver`] reports.

use thiserror::Error;

/// A driver failure. Payloads are short machine-readable codes or ids, never
/// driver prose: cua-driver's messages and hints can name other apps' windows
/// or push towards the foreground, so they are not carried here.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DriverError {
    /// The window, app, menu item or element target does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// The element token or tree revision is out of date; re-snapshot and re-pick.
    #[error("stale element: {0}")]
    StaleElement(String),
    /// There is no background route for this action; only a foreground
    /// "borrow the screen" could do it, and that is never automatic.
    #[error("background delivery unsupported: {0}")]
    BackgroundUnsupported(String),
    /// A macOS permission (Accessibility, Screen Recording, Automation) is missing.
    #[error("permission missing: {0}")]
    Permission(String),
    /// Spawning, reading or writing the driver process failed.
    #[error("driver io: {0}")]
    Io(String),
    /// The driver answered with something we do not understand, or refused
    /// for a reason that is a bug on our side.
    #[error("driver protocol: {0}")]
    Protocol(String),
    /// The cua-driver binary is not the version Wingsuit is built and tested
    /// against. Its schemas and coordinate rules can differ, so it is refused.
    /// `found` is empty when the server reported no version.
    #[error("cua-driver version {found:?} is not supported; Wingsuit needs exactly {expected}")]
    UnsupportedVersion { found: String, expected: String },
    /// The driver did not answer in time.
    #[error("driver timed out")]
    Timeout,
    /// The Mac's screen is locked: nothing reaches any app until the person unlocks it.
    #[error("the screen is locked")]
    ScreenLocked,
    /// There is no working driver at all. The payload is Wingsuit's own sentence for the user
    /// (why, and what to run), so it is shown as it is.
    #[error("{0}")]
    Unavailable(String),
}

impl DriverError {
    /// For a token-targeted text insertion this refusal precedes the first key.
    /// Other protocol errors say nothing about how much text reached the app.
    pub fn is_focus_refusal(&self) -> bool {
        matches!(self, Self::Protocol(code) if code == "target_focus_unconfirmed")
    }
}
