//! The check after every action: an Accessibility diff first, pixels only for a window this
//! agent leases, never for a blacked-out app; typed text must be in the field.

mod common;

use common::*;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_pilot::verify::{self, Verified};
use wingsuit_proto::messages::BarKind;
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
async fn the_preview_and_capture_share_time_but_both_finish_before_the_click() {
    for (speed, capture_ms) in [(180, 120), (180, 300), (0, 20)] {
        let fake = mail_driver();
        fake.set_latency_for("capture_png", ms(capture_ms));
        fake.on_click(&token_of("Reply"), |s| s.info.title = "Reply".into());
        let s = step_harness(
            fake,
            true,
            picker(&[rule("reply", "Reply", "click")]),
            PilotConfig {
                cursor_speed_ms: speed,
                ..PilotConfig::default()
            },
        );
        s.ctx.leases.lock().unwrap().acquire("A", MAIL).unwrap();
        let start = tokio::time::Instant::now();
        let out = run_step(&s.ctx, &mail_win(), &intent("click reply")).await;
        assert!(matches!(out, StepOutcome::Done { changed: true, .. }));
        let preview_ms = if speed == 0 { 50 } else { u64::from(speed) };
        let expected = ms(capture_ms.max(preview_ms));
        let elapsed = start.elapsed();
        assert!(
            elapsed >= expected && elapsed <= expected + ms(5),
            "preview {preview_ms} ms, capture {capture_ms} ms, took {elapsed:?}"
        );
        assert_eq!(captures(&s.fake), 1);
        assert_eq!(*s.ui.actions_at_cursor.lock().unwrap(), [0]);
    }
}

#[tokio::test(start_paused = true)]
async fn stop_during_a_slow_capture_clears_the_visible_preview_and_never_clicks() {
    use wingsuit_proto::messages::CoreMsg;
    let fake = mail_driver();
    fake.set_latency_for("capture_png", ms(1_500));
    let s = step_harness(
        fake,
        true,
        picker(&[rule("reply", "Reply", "click")]),
        PilotConfig::default(),
    );
    s.ctx.leases.lock().unwrap().acquire("A", MAIL).unwrap();
    let stop = async {
        until(|| captures(&s.fake) == 1).await;
        assert_eq!(cursors(&s.ui).len(), 1);
        s.ctx.cancel.cancel();
    };
    let win = mail_win();
    let ask = intent("click reply");
    let (out, ()) = tokio::join!(run_step(&s.ctx, &win, &ask), stop);
    assert_eq!(out, StepOutcome::Cancelled);
    assert!(clicks(&s.fake).is_empty());
    assert!(
        s.ui.rec
            .msgs()
            .iter()
            .any(|m| matches!(m, CoreMsg::OverlayClear { id: Some(_) }))
    );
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

// ---------------------------------------------------------------- fix round 1

/// Important 1: a risky step whose check fails is not retried and gets no Stuck card. The bar
/// says the check could not tell, and the step is done, unverified.
#[tokio::test(start_paused = true)]
async fn a_risky_step_that_cannot_be_checked_says_so() {
    let s = step_harness(
        mail_driver(),
        true,
        picker(&[rule("send", "Send", "click")]),
        PilotConfig::default(),
    );
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("send it")).await });
    let out = tokio::time::timeout(std::time::Duration::from_secs(30), task)
        .await
        .expect("never waits on a card")
        .unwrap();
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Send"),
        "{out:?}"
    );
    assert_eq!(clicks(&s.fake), vec![token_of("Send")], "exactly one click");
    assert!(stucks(&s.ui).is_empty());
    let text = wingsuit_pilot::copy::cant_tell("Send");
    assert_eq!(
        text,
        "I can't tell if Send went through. Check it before trying again."
    );
    let bar = bars(&s.ui).last().cloned().unwrap();
    assert_eq!(
        (bar.kind, bar.text.as_str()),
        (BarKind::Waiting, text.as_str())
    );
}

/// The controller keeps that text on the bar when the request ends, and learns no skill.
#[tokio::test(start_paused = true)]
async fn a_request_whose_risky_step_cannot_be_checked_ends_on_that_text() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let p = pilot_harness(
        mail_driver(),
        true,
        picker(&[rule("send", "Send", "click")]),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "send it").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake), vec![token_of("Send")]);
    let bar = bars(&p.ui).last().cloned().unwrap();
    assert_eq!(bar.text, wingsuit_pilot::copy::cant_tell("Send"));
    assert!(
        skills
            .find(
                "com.apple.mail",
                "send it",
                wingsuit_pilot::skills::fingerprint(&mail())
            )
            .unwrap()
            .is_none(),
        "not recorded"
    );
}

fn blind(fake: &std::sync::Arc<wingsuit_hands::fake::FakeDriver>, label: &str) -> Blind {
    Blind {
        fake: fake.clone(),
        hidden: vec![label.to_string()],
        confirms: false,
    }
}

fn type_into(text: &str, words: &str) -> Intent {
    Intent {
        hint: Some(ActionKind::Type),
        dictation: Some(words.into()),
        ..intent(text)
    }
}

#[tokio::test(start_paused = true)]
async fn losing_the_window_does_not_verify_or_repeat_unconfirmed_typing() {
    use wingsuit_hands::DriverError;
    for error in [DriverError::NotFound("window".into()), DriverError::Timeout] {
        let fake = mail_driver();
        fake.set_latency_for("type_text", ms(60));
        let s = step_harness_with(
            fake.clone(),
            std::sync::Arc::new(blind(&fake, "Body")),
            picker(&[rule("write", "Body", "type")]),
            PilotConfig::default(),
        );
        let lose_window = async {
            until(|| !typed(&fake).is_empty()).await;
            fake.fail_on("snapshot", error);
        };
        let win = mail_win();
        let ask = type_into("write that see you", "see you");
        let (out, ()) = tokio::join!(run_step(&s.ctx, &win, &ask), lose_window);
        assert!(matches!(out, StepOutcome::Blocked(_)), "{out:?}");
        let verification = marks_named(&s.sink, wingsuit_trace::names::VERIFY);
        assert!(verification[0].attrs["passed"].is_null());
        assert_eq!(typed(&fake).len(), 1);
        assert!(stucks(&s.ui).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_partial_write_gets_a_read_back_instead_of_a_second_write() {
    for settles in [true, false] {
        let fake = mail_driver();
        fake.set_latency_for("snapshot", ms(30));
        let s = step_harness_with(
            fake.clone(),
            std::sync::Arc::new(Blind {
                fake: fake.clone(),
                hidden: vec![],
                confirms: false,
            }),
            picker(&[rule("write", "Body", "type")]),
            PilotConfig::default(),
        );
        let partial = async {
            until(|| !typed(&fake).is_empty()).await;
            let finished = fake.snapshot_of(MAIL).unwrap();
            let mut partial = finished.clone();
            partial.elements[5].value = Some("Hi Dana, see".into());
            fake.add_window(partial);
            if settles {
                tokio::time::sleep(ms(55)).await;
                fake.add_window(finished);
            }
        };
        let win = mail_win();
        let ask = type_into("write that see you", "see you");
        let (out, ()) = tokio::join!(run_step(&s.ctx, &win, &ask), partial);
        assert_eq!(typed(&fake).len(), 1, "{out:?}");
        if settles {
            assert!(
                matches!(out, StepOutcome::Done { changed: true, .. }),
                "{out:?}"
            );
            assert_eq!(value_of(&fake, "Body").as_deref(), Some("Hi Dana, see you"));
        } else {
            assert!(matches!(out, StepOutcome::Blocked(_)), "{out:?}");
            assert_eq!(value_of(&fake, "Body").as_deref(), Some("Hi Dana, see"));
        }
        assert!(stucks(&s.ui).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_timed_out_check_after_send_never_claims_success_or_retries() {
    let fake = mail_driver();
    fake.set_latency_for("click", ms(60));
    let s = step_harness(
        fake.clone(),
        true,
        picker(&[rule("send", "Send", "click")]),
        PilotConfig::default(),
    );
    let fail_check = async {
        until(|| !clicks(&fake).is_empty()).await;
        fake.fail_on("snapshot", wingsuit_hands::DriverError::Timeout);
    };
    let win = mail_win();
    let ask = intent("send it");
    let (_, ()) = tokio::join!(run_step(&s.ctx, &win, &ask), fail_check);
    assert_eq!(clicks(&fake), [token_of("Send")]);
    assert!(
        bars(&s.ui)
            .iter()
            .any(|b| b.text == wingsuit_pilot::copy::cant_tell("Send"))
    );
}

/// Important 2: a field whose value cannot be read is typed into exactly once: the check
/// cannot tell, and "cannot tell" is never retried.
#[tokio::test(start_paused = true)]
async fn an_unreadable_field_is_typed_once() {
    let fake = mail_driver();
    let s = step_harness_with(
        fake.clone(),
        std::sync::Arc::new(blind(&fake, "Body")),
        picker(&[rule("write", "Body", "type")]),
        PilotConfig::default(),
    );
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_step(
            &s.ctx,
            &mail_win(),
            &type_into("write that see you", "see you"),
        ),
    )
    .await
    .expect("never waits on a card");
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(typed(&s.fake), vec![(token_of("Body"), "see you".into())]);
    assert!(stucks(&s.ui).is_empty());
}

/// The same for a secure field: the password is never typed twice. The driver reports it as
/// a text field marked secure, and the picker offers it like any field. (Words that hold a
/// password are never a skill, so no replay reaches it.)
#[tokio::test(start_paused = true)]
async fn an_unreadable_secure_field_is_typed_once() {
    let fake = std::sync::Arc::new(wingsuit_hands::fake::FakeDriver::default());
    let mut m = mail();
    let mut pw = el(6, "AXTextField", "Password", r(20.0, 120.0));
    pw.secure = true;
    pw.value = Some("••".into());
    m.elements.push(pw);
    fake.add_window(m.clone());
    let dir = tempfile::tempdir().unwrap();
    let p = pilot_harness_with(
        fake.clone(),
        std::sync::Arc::new(blind(&fake, "Password")),
        picker(&[rule("password", "Password", "type")]),
        PilotConfig::default(),
        Some(store(&dir)),
    );
    type_in(&p, "write in the password that hunter2").await;
    idle(&p).await;
    assert_eq!(typed(&p.fake), vec![("m:6".to_string(), "hunter2".into())]);
    assert_eq!(picks(&p.decider), 1, "never decided again");
    assert!(stucks(&p.ui).is_empty());
}

/// An unreadable field the driver itself confirmed (its own read-back) passes the check: the
/// request is learned.
#[tokio::test(start_paused = true)]
async fn an_unreadable_field_the_driver_confirmed_passes() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let fake = mail_driver();
    let driver = Blind {
        confirms: true,
        ..blind(&fake, "Body")
    };
    let p = pilot_harness_with(
        fake,
        std::sync::Arc::new(driver),
        picker(&[rule("write", "Body", "type")]),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "write that see you").await;
    idle(&p).await;
    assert_eq!(typed(&p.fake).len(), 1);
    assert!(
        skills
            .find(
                "com.apple.mail",
                "write that see you",
                wingsuit_pilot::skills::fingerprint(&mail())
            )
            .unwrap()
            .is_some()
    );
}
