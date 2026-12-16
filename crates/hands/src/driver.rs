//! The `Driver` trait: everything Wingsuit's agents do to other apps goes through it.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use wingsuit_proto::screen::{Element, MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot};

use crate::error::DriverError;

/// An actionable element: the window it lives in, the driver's token for it
/// (valid until the next snapshot of that window in the same session) and its
/// frame in global screen points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElementRef {
    pub win: WindowRef,
    pub token: String,
    pub frame: Rect,
}

impl ElementRef {
    pub fn from_element(win: WindowRef, element: &Element) -> Self {
        Self {
            win,
            token: element.token.clone(),
            frame: element.frame,
        }
    }
}

/// What the driver could prove about an action. Mirrors cua-driver's `effect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// A read-back proved the action landed.
    Confirmed,
    /// The action was sent but nothing could check it (AXPress, scroll, menu
    /// chords). Neither a failure nor a success: verify with the next diff.
    Unverifiable,
    /// The driver suspects it did nothing, or only part of it landed.
    Unconfirmed,
    /// The driver reported no effect we recognise.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionOutcome {
    /// The driver accepted and delivered the action.
    pub ok: bool,
    /// It was delivered without raising or activating the target.
    pub background: bool,
    pub effect: Effect,
    /// Short human-readable note, already stripped of other apps' window names.
    pub detail: String,
}

/// Background GUI automation. Every action is delivered without activating or
/// raising the target app and without moving the user's cursor.
///
/// `session` names one agent session; implementations keep per-session state
/// (element tokens, connections) apart.
#[async_trait]
pub trait Driver: Send + Sync {
    /// Every window, front to back (z-order).
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError>;

    /// Running and installed app names.
    async fn list_apps(&self) -> Result<Vec<String>, DriverError>;

    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError>;

    async fn click(&self, session: &str, target: &ElementRef)
    -> Result<ActionOutcome, DriverError>;

    /// Click at `(x, y)` in global screen points inside `win`.
    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError>;

    /// Insert `text` into the element (appends; it does not replace).
    async fn type_text(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError>;

    /// One key (`return`) or a chord (`cmd+z`), sent to `win`.
    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError>;

    /// Scroll by `dy` lines: negative scrolls down (content moves up), positive scrolls up.
    async fn scroll(
        &self,
        session: &str,
        target: &ElementRef,
        dy: i32,
    ) -> Result<ActionOutcome, DriverError>;

    /// Replace the element's value. Used for rollback, because ⌘Z cannot undo
    /// text typed through Accessibility.
    async fn set_value(
        &self,
        session: &str,
        target: &ElementRef,
        value: &str,
    ) -> Result<ActionOutcome, DriverError>;

    /// Launch (or resolve, if running) an app without activating it, and
    /// return its main window.
    async fn open_app(&self, session: &str, app: &str) -> Result<WindowInfo, DriverError>;

    /// PNG of one window (works on covered windows).
    async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError>;

    async fn end_session(&self, session: &str) -> Result<(), DriverError>;

    /// Lets `session`'s later actions be delivered in the foreground (`allowed`), or puts it
    /// back to background only. Only ever after the user said yes to "borrow the screen", and
    /// always switched off again after the one retry. A driver without a foreground route
    /// keeps everything in the background.
    async fn set_foreground_allowed(
        &self,
        session: &str,
        allowed: bool,
    ) -> Result<(), DriverError> {
        let _ = (session, allowed);
        Ok(())
    }

    /// The menu-bar commands of `win`'s app, read without opening a menu or activating the app.
    async fn menu_commands(&self, win: WindowRef) -> Result<Vec<MenuCommand>, DriverError> {
        let _ = win;
        Ok(Vec::new())
    }

    /// Presses the menu item at `path` in `win`'s app, in the background, never activating it.
    async fn press_menu(
        &self,
        session: &str,
        win: WindowRef,
        path: &[String],
    ) -> Result<ActionOutcome, DriverError> {
        let _ = (session, win, path);
        Err(DriverError::BackgroundUnsupported("menus".into()))
    }

    /// Where the menu bar shows the top-level menu `title` of `win`'s app, in global screen
    /// points, when it is known (the ghost cursor points there before a menu press).
    async fn menu_title_frame(&self, win: WindowRef, title: &str) -> Option<Rect> {
        let _ = (win, title);
        None
    }
}
