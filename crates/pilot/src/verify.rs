//! The check after an action: did the window change the way an action should change it?
//!
//! Accessibility first (focus moved, a value, the title, elements added or removed). Only when
//! it shows nothing do pixels count, and pixels are taken only of a window this agent leases
//! (`capture_only_leased`), never of an app on the blackout list. Neither check calls a model.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::json;
use wingsuit_eyes::diff::diff;
use wingsuit_eyes::pixels::change_fraction;
use wingsuit_hands::DriverError;
use wingsuit_proto::messages::{BarButton, BarState, CoreMsg};
use wingsuit_proto::screen::{Element, WindowInfo, WindowSnapshot};
use wingsuit_trace::names;

use crate::agent::AgentCtx;
use crate::copy;
use crate::ui::bar_waiting;

/// The longest a window capture may hold up a step.
pub const CAPTURE_DEADLINE: Duration = Duration::from_secs(2);
/// How the driver's codes for an unconfirmed direct capture start.
const CONSENT_CODE: &str = "direct_capture_consent";

/// More than this fraction of the downscaled window must change to count (pinned).
pub const PIXEL_MIN: f32 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verified {
    /// The Accessibility diff is meaningful.
    pub ax_changed: bool,
    /// What the pixels say. `None` when they were not compared (Accessibility already showed
    /// a change, none were taken, or they could not be read).
    pub pixel_changed: Option<bool>,
    pub ok: bool,
}

/// Compares two snapshots of a window, and the pixels before and after when given.
pub fn check(
    before: &WindowSnapshot,
    after: &WindowSnapshot,
    pngs: Option<(&[u8], &[u8])>,
) -> Verified {
    let ax_changed = diff(before, after).is_meaningful();
    let pixel_changed = match pngs {
        Some((a, b)) if !ax_changed => change_fraction(a, b).ok().map(|f| f > PIXEL_MIN),
        _ => None,
    };
    Verified {
        ax_changed,
        pixel_changed,
        ok: ax_changed || pixel_changed == Some(true),
    }
}

/// Whether typing `text` landed, compared with the value before: the text now appears in the
/// value more often than it did (so a field that already held it proves nothing). A secure
/// field reads back bullets, never the text, so there the value must have grown by the typed
/// length. A value reads back without the line breaks and spaces at its ends (a text view's
/// "Shopping\n\n" reads "Shopping"), so the text is looked for without its own. `None` when the
/// value cannot be read before or after, or the text is only line breaks and spaces: the check
/// cannot tell.
pub fn typed(before: Option<&str>, after: Option<&str>, text: &str, secure: bool) -> Option<bool> {
    let (before, after) = (before?, after?);
    let shown = text.trim();
    Some(if secure {
        let len = |s: &str| s.chars().count();
        len(after) == len(before) + len(text)
    } else if text.is_empty() {
        after != before
    } else if shown.is_empty() {
        return None;
    } else {
        after.matches(shown).count() > before.matches(shown).count()
    })
}

/// A password field: the driver marked it secure (macOS reports most of them as `AXTextField`
/// with the subrole `AXSecureTextField`), or its role says so. The one test the pilot uses: such
/// a field reads back bullets, is never typed into twice, is never undone by writing into it,
/// and what goes into it is never logged, learned or sent anywhere.
pub fn is_secure(el: &Element) -> bool {
    el.secure || is_secure_role(&el.role)
}

/// A password field's role (`AXSecureTextField`, or the `secure text field` spelling).
pub fn is_secure_role(role: &str) -> bool {
    let norm: String = role
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    norm.strip_prefix("ax").unwrap_or(&norm) == "securetextfield"
}

/// Whether this agent may take pixels of `win`: never an app on the blackout list, and, with
/// `capture_only_leased` (the default), only a window this agent holds the lease on. Never a
/// browser's on a desktop that isn't showing: it stops drawing there, and the picture is old.
pub fn may_capture(ctx: &AgentCtx, win: &WindowInfo) -> bool {
    if !ctx.cfg.blackout_list().allows(&win.bundle_id)
        || (win.other_desktop && ctx.driver.opens_web(&win.bundle_id))
    {
        return false;
    }
    !ctx.cfg.capture_only_leased
        || ctx
            .leases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .holder(win.win)
            .is_some_and(|h| h == ctx.name)
}

/// What one run knows about screen capture. Once macOS has not confirmed it, the run stops
/// asking for pixels (every try would fail, or put the alert up again) until a capture works.
#[derive(Debug, Default)]
pub struct CaptureGate {
    blocked: AtomicBool,
    told: AtomicBool,
}

impl CaptureGate {
    pub fn is_blocked(&self) -> bool {
        self.blocked.load(Ordering::SeqCst)
    }

    /// A capture worked: ask again from now on.
    pub fn succeeded(&self) {
        self.blocked.store(false, Ordering::SeqCst);
    }

    /// macOS has not confirmed. True the first time in this run, when the user is to be told.
    fn refused(&self) -> bool {
        self.blocked.store(true, Ordering::SeqCst);
        !self.told.swap(true, Ordering::SeqCst)
    }
}

/// A PNG of `win`, when [`may_capture`] allows it. No driver call otherwise; a capture that
/// fails, or has not answered by [`CAPTURE_DEADLINE`], is no capture and the step goes on
/// without pixels. One macOS has not confirmed is said on the bar, once a run.
pub async fn capture(ctx: &AgentCtx, win: &WindowInfo) -> Option<Vec<u8>> {
    if !may_capture(ctx, win) || ctx.capture.is_blocked() {
        return None;
    }
    let span = ctx.tracer.start(names::DRIVER_CAPTURE).agent(&ctx.name);
    let shot = ctx.driver.capture_png(&ctx.session, win.win);
    let shot = tokio::time::timeout(CAPTURE_DEADLINE, shot).await;
    span.attr("ok", json!(matches!(shot, Ok(Ok(_))))).end();
    match shot {
        Ok(Ok(png)) => {
            ctx.capture.succeeded();
            Some(png)
        }
        Ok(Err(DriverError::Permission(code))) if code.starts_with(CONSENT_CODE) => {
            if ctx.capture.refused() {
                ctx.ui.send(CoreMsg::Bar(BarState {
                    button: Some(BarButton::Stop),
                    ..bar_waiting(&ctx.name, copy::SCREEN_CONSENT)
                }));
            }
            None
        }
        _ => None,
    }
}
