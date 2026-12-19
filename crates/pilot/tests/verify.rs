//! The check after every action: an Accessibility diff first, pixels only for a window this
//! agent leases, never for a blacked-out app; typed text must be in the field.

mod common;

use common::*;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::verify::{self, Verified};

/// What the fake driver captures: a 1×1 transparent PNG.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];
/// A real window capture: a different size, so every grid cell counts as changed.
const WINDOW_PNG: &[u8] =
    include_bytes!("../../../docs/reference/cua-driver-fixtures/window_capture.png");

// ---------------------------------------------------------------- verify::check

#[test]
fn value_change_is_ok() {
    let before = mail();
    let mut after = mail();
    after.elements[5].value = Some("Hi Dana, see you".into());
    assert_eq!(
        verify::check(&before, &after, None),
        Verified {
            ax_changed: true,
            pixel_changed: None,
            ok: true,
        }
    );
}

#[test]
fn no_change_without_pixels_is_not_ok() {
    assert_eq!(
        verify::check(&mail(), &mail(), None),
        Verified {
            ax_changed: false,
            pixel_changed: None,
            ok: false,
        }
    );
}

#[test]
fn pixels_decide_only_when_accessibility_shows_nothing() {
    // Same pixels: not ok.
    assert_eq!(
        verify::check(&mail(), &mail(), Some((TINY_PNG, TINY_PNG))),
        Verified {
            ax_changed: false,
            pixel_changed: Some(false),
            ok: false,
        }
    );
    // Changed pixels (well above 1 %): ok.
    assert_eq!(
        verify::check(&mail(), &mail(), Some((TINY_PNG, WINDOW_PNG))),
        Verified {
            ax_changed: false,
            pixel_changed: Some(true),
            ok: true,
        }
    );
    // An Accessibility change wins without looking at pixels.
    let mut after = mail();
    after.info.title = "Sent".into();
    assert_eq!(
        verify::check(&mail(), &after, Some((TINY_PNG, TINY_PNG))),
        Verified {
            ax_changed: true,
            pixel_changed: None,
            ok: true,
        }
    );
    // Pixels that cannot be read prove nothing.
    assert_eq!(
        verify::check(&mail(), &mail(), Some((b"not a png", TINY_PNG))),
        Verified {
            ax_changed: false,
            pixel_changed: None,
            ok: false,
        }
    );
}

#[test]
fn typed_text_must_be_in_the_value() {
    assert_eq!(
        verify::typed(Some("Hi "), Some("Hi there"), "there", false),
        Some(true)
    );
    assert_eq!(
        verify::typed(Some("Hi "), Some("Hi "), "there", false),
        Some(false)
    );
    // A value that cannot be read, before or after: the check cannot tell.
    assert_eq!(verify::typed(None, Some("there"), "there", false), None);
    assert_eq!(verify::typed(Some("Hi "), None, "there", false), None);
}

/// A text view reads its value back without the line breaks and spaces at its ends (TextEdit's
/// "Shopping\n\n" reads "Shopping"). Text that ends in them is checked without them, and a
/// line break or space alone is something the value cannot show: the check cannot tell.
#[test]
fn whitespace_at_the_ends_of_typed_text_is_not_looked_for() {
    assert_eq!(
        verify::typed(Some(""), Some("Shopping"), "Shopping\n", false),
        Some(true)
    );
    assert_eq!(
        verify::typed(Some("Shopping"), Some("Shopping\neggs"), "\neggs\n", false),
        Some(true)
    );
    assert_eq!(
        verify::typed(Some("Shopping"), Some("Shopping"), "\n", false),
        None
    );
    assert_eq!(
        verify::typed(Some("Shopping"), Some("Shopping"), " \n\t", false),
        None
    );
    // Words still have to arrive.
    assert_eq!(
        verify::typed(Some("Shopping"), Some("Shopping"), "eggs\n", false),
        Some(false)
    );
}

/// Minor 7: the text must have arrived, not merely be there already.
#[test]
fn typed_text_compares_against_the_value_before() {
    assert_eq!(
        verify::typed(Some("ok"), Some("ok"), "ok", false),
        Some(false)
    );
    assert_eq!(
        verify::typed(Some("ok"), Some("ok ok"), "ok", false),
        Some(true)
    );
    assert_eq!(
        verify::typed(Some("see you"), Some("see you"), "you", false),
        Some(false)
    );
}

#[test]
fn secure_field_passes_when_the_length_grew_by_the_typed_length() {
    assert!(verify::is_secure_role("AXSecureTextField"));
    assert!(verify::is_secure_role("secure text field"));
    assert!(!verify::is_secure_role("AXTextField"));
    // A secure field reads back bullets, never the text.
    assert_eq!(
        verify::typed(Some("••"), Some("•••••"), "abc", true),
        Some(true)
    );
    assert_eq!(
        verify::typed(Some("••"), Some("••"), "abc", true),
        Some(false)
    );
    assert_eq!(
        verify::typed(Some("••"), Some("••••"), "abc", true),
        Some(false)
    );
    // No value to read: the check cannot tell, in a secure field too.
    assert_eq!(verify::typed(None, Some("•••"), "abc", true), None);
}

// ---------------------------------------------------------------- capture rules

#[tokio::test(start_paused = true)]
async fn pixels_only_for_leased_window() {
    let s = step_harness(mail_driver(), false, picker(&[]), PilotConfig::default());
    // Not leased: no capture, and no driver call at all.
    assert!(!verify::may_capture(&s.ctx, &mail_win()));
    assert_eq!(verify::capture(&s.ctx, &mail_win()).await, None);
    assert_eq!(captures(&s.fake), 0);

    // Leased by another agent: still none.
    s.ctx.leases.lock().unwrap().acquire("B", MAIL).unwrap();
    assert!(!verify::may_capture(&s.ctx, &mail_win()));
    assert_eq!(verify::capture(&s.ctx, &mail_win()).await, None);
    assert_eq!(captures(&s.fake), 0);

    // Leased by this agent: captured.
    s.ctx.leases.lock().unwrap().release("B", MAIL);
    s.ctx.leases.lock().unwrap().acquire("A", MAIL).unwrap();
    assert!(verify::may_capture(&s.ctx, &mail_win()));
    assert_eq!(
        verify::capture(&s.ctx, &mail_win()).await.as_deref(),
        Some(TINY_PNG)
    );
    assert_eq!(captures(&s.fake), 1);
}

#[tokio::test(start_paused = true)]
async fn capture_only_leased_off_captures_any_allowed_window() {
    let cfg = PilotConfig {
        capture_only_leased: false,
        ..PilotConfig::default()
    };
    let s = step_harness(mail_driver(), false, picker(&[]), cfg);
    assert!(verify::may_capture(&s.ctx, &mail_win()));
    // Still never a blacked-out app.
    assert!(!verify::may_capture(&s.ctx, &vault().info));
}

#[tokio::test(start_paused = true)]
async fn blackout_app_never_captured_even_when_leased() {
    let s = step_harness(mail_driver(), false, picker(&[]), PilotConfig::default());
    s.ctx.leases.lock().unwrap().acquire("A", VAULT).unwrap();
    assert!(!verify::may_capture(&s.ctx, &vault().info));
    assert_eq!(verify::capture(&s.ctx, &vault().info).await, None);
    assert_eq!(captures(&s.fake), 0);
}

// ---------------------------------------------------------------- in the step

// ---------------------------------------------------------------- fix round 1
