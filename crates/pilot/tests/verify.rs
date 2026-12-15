//! The check after every action: an Accessibility diff first, pixels only for a window this
//! agent leases, never for a blacked-out app; typed text must be in the field.

mod common;

use common::*;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_pilot::verify::{self, Verified};
use wingsuit_proto::screen::ActionKind;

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

fn intent(text: &str) -> Intent {
    Intent {
        utterance: 1,
        text: text.into(),
        hint: None,
        dictation: None,
        keys: None,
        phase: Phase::EndOfTurn,
    }
}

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
    assert!(verify::typed(Some("Hi "), Some("Hi there"), "there", false));
    assert!(verify::typed(None, Some("there"), "there", false));
    assert!(!verify::typed(Some("Hi "), Some("Hi "), "there", false));
    assert!(!verify::typed(Some("Hi "), None, "there", false));
}

#[test]
fn secure_field_passes_when_the_length_grew_by_the_typed_length() {
    assert!(verify::is_secure_role("AXSecureTextField"));
    assert!(verify::is_secure_role("secure text field"));
    assert!(!verify::is_secure_role("AXTextField"));
    // A secure field reads back bullets, never the text.
    assert!(verify::typed(Some("••"), Some("•••••"), "abc", true));
    assert!(!verify::typed(Some("••"), Some("••"), "abc", true));
    assert!(!verify::typed(Some("••"), Some("••••"), "abc", true));
    assert!(verify::typed(None, Some("•••"), "abc", true));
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

#[tokio::test(start_paused = true)]
async fn unleased_window_check_never_captures() {
    // An unverifiable click that changes nothing, twice: the step ends at the stuck card, and
    // no pixels were taken on the way.
    let s = step_harness(
        mail_driver(),
        true,
        picker(&[rule("save", "Save", "click")]),
        PilotConfig::default(),
    );
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("save")).await });
    until(|| !stucks(&s.ui).is_empty()).await;
    s.tx.send(wingsuit_pilot::agent::AgentInput::Skip)
        .await
        .unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Stuck { skipped: true });
    assert_eq!(captures(&s.fake), 0);
}

#[tokio::test(start_paused = true)]
async fn leased_window_pixels_decide_an_unverifiable_click() {
    // Leased: the window is captured before the click and, as Accessibility shows nothing,
    // after it. The fake's pixels never change, so the step retries once and gets stuck.
    let s = step_harness(
        mail_driver(),
        true,
        picker(&[rule("save", "Save", "click")]),
        PilotConfig::default(),
    );
    s.ctx.leases.lock().unwrap().acquire("A", MAIL).unwrap();
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("save")).await });
    until(|| !stucks(&s.ui).is_empty()).await;
    s.tx.send(wingsuit_pilot::agent::AgentInput::Skip)
        .await
        .unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Stuck { skipped: true });
    assert_eq!(
        captures(&s.fake),
        4,
        "before and after, for each of two tries"
    );
}

#[tokio::test(start_paused = true)]
async fn accessibility_change_needs_no_pixels() {
    let fake = mail_driver();
    fake.on_click(&token_of("Reply"), |s| {
        s.info.title = "Re: Re: Thursday".into()
    });
    let s = step_harness(
        fake,
        true,
        picker(&[rule("reply", "Reply", "click")]),
        PilotConfig::default(),
    );
    s.ctx.leases.lock().unwrap().acquire("A", MAIL).unwrap();
    let out = run_step(&s.ctx, &mail_win(), &intent("click reply")).await;
    assert!(
        matches!(out, StepOutcome::Done { changed: true, .. }),
        "{out:?}"
    );
    assert_eq!(captures(&s.fake), 1, "only the capture before the click");
    assert_eq!(clicks(&s.fake), vec![token_of("Reply")]);
}

#[tokio::test(start_paused = true)]
async fn failed_check_retries_once_as_a_fresh_background_step() {
    // The first click does nothing; the retry lands. Each try decides afresh, shows the
    // cursor before it acts, and nothing is ever brought to the front.
    let fake = mail_driver();
    let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = n.clone();
    fake.on_click(&token_of("Save"), move |s| {
        if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            s.info.title = "Saved".into();
        }
    });
    let s = step_harness(
        fake,
        true,
        picker(&[rule("save", "Save", "click")]),
        PilotConfig::default(),
    );
    let out = run_step(&s.ctx, &mail_win(), &intent("save")).await;
    assert_eq!(
        out,
        StepOutcome::Done {
            action: ActionKind::Click,
            label: "Save".into(),
            n: out_n(&out),
            changed: true,
        }
    );
    assert_eq!(clicks(&s.fake), vec![token_of("Save"), token_of("Save")]);
    assert_eq!(picks(&s.decider), 2, "the retry decides again");
    assert_eq!(
        *s.ui.actions_at_cursor.lock().unwrap(),
        vec![0, 1],
        "the cursor shows before each click"
    );
    assert!(stucks(&s.ui).is_empty());
}

/// A risky action is never repeated on its own: a Send that shows no change is clicked once,
/// never a second time behind a second countdown (it may have gone out already).
#[tokio::test(start_paused = true)]
async fn risky_action_is_never_retried() {
    let s = step_harness(
        mail_driver(),
        true,
        picker(&[rule("send", "Send", "click")]),
        PilotConfig::default(),
    );
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("send it")).await });
    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    assert_eq!(clicks(&s.fake), vec![token_of("Send")], "clicked once");
    assert!(stucks(&s.ui).is_empty(), "no Stuck card for a risky step");
    let out = task.await.unwrap();
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Send"),
        "{out:?}"
    );
}

fn out_n(out: &StepOutcome) -> u32 {
    match out {
        StepOutcome::Done { n, .. } => *n,
        _ => 0,
    }
}

#[tokio::test(start_paused = true)]
async fn type_check_reads_the_value_back() {
    let s = step_harness(
        mail_driver(),
        false,
        picker(&[rule("write", "Body", "type")]),
        PilotConfig::default(),
    );
    let mut i = intent("write that see you");
    i.hint = Some(ActionKind::Type);
    i.dictation = Some("see you".into());
    let out = run_step(&s.ctx, &mail_win(), &i).await;
    assert!(
        matches!(
            out,
            StepOutcome::Done {
                action: ActionKind::Type,
                changed: true,
                ..
            }
        ),
        "{out:?}"
    );
    assert_eq!(typed(&s.fake), vec![(token_of("Body"), "see you".into())]);
    assert_eq!(
        value_of(&s.fake, "Body").as_deref(),
        Some("Hi Dana, see you")
    );
}
