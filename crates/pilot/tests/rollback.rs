//! Best-effort rollback: typed text and field edits are put back with a background
//! `set_value` of the value recorded before the action, newest first, visibly and stoppably.
//! Anything that cannot be undone is reported, never hidden.

mod common;

use common::*;
use wingsuit_hands::ElementRef;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::rollback::{RollbackReport, Scope, UndoEntry, UndoKind, UndoLog, undo_scope};
use wingsuit_pilot::skills::Selector;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_proto::messages::{Mark, StepLine, StepStatus};
use wingsuit_proto::screen::ActionKind;

fn type_intent(text: &str, words: &str) -> Intent {
    Intent {
        utterance: 1,
        text: text.into(),
        hint: Some(ActionKind::Type),
        dictation: Some(words.into()),
        keys: None,
        phase: Phase::EndOfTurn,
    }
}

/// The agent changed `label` from `before` to the value the fixture holds now.
fn value_change(label: &str, before: &str) -> UndoEntry {
    let e = element(label);
    UndoEntry {
        win: MAIL,
        bundle_id: "com.apple.mail".into(),
        kind: UndoKind::ValueChange {
            target: ElementRef::from_element(MAIL, &e),
            sel: Selector::of(&e),
            before: before.into(),
            after: e.value.clone().unwrap_or_default(),
        },
    }
}

fn rules() -> Vec<Rule> {
    vec![
        rule("body", "Body", "type"),
        rule("subject", "Subject", "type"),
        rule("reply", "Reply", "click"),
    ]
}

/// Two typed steps: "see you" into Body, then "soon" into Subject.
async fn two_typed_steps(s: &S) {
    for (text, words) in [
        ("write in the body that see you", "see you"),
        ("write in the subject that soon", "soon"),
    ] {
        let out = run_step(&s.ctx, &mail_win(), &type_intent(text, words)).await;
        assert!(
            matches!(
                out,
                StepOutcome::Done {
                    action: ActionKind::Type,
                    ..
                }
            ),
            "{out:?}"
        );
    }
    assert_eq!(
        value_of(&s.fake, "Body").as_deref(),
        Some("Hi Dana, see you")
    );
    assert_eq!(value_of(&s.fake, "Subject").as_deref(), Some("Lunchsoon"));
}

#[tokio::test(start_paused = true)]
async fn typed_steps_restored_newest_first_with_set_value() {
    let s = step_harness(
        mail_driver(),
        false,
        picker(&rules()),
        PilotConfig::default(),
    );
    two_typed_steps(&s).await;
    let report = s.ctx.undo.lock().await.rollback(&s.ctx, Scope::Task).await;
    assert_eq!(
        report,
        RollbackReport {
            undone: 2,
            restored: vec!["Subject".into(), "Body".into()],
            ..RollbackReport::default()
        }
    );
    assert_eq!(
        set_values(&s.fake),
        vec![
            (token_of("Subject"), "Lunch".to_string()),
            (token_of("Body"), "Hi Dana, ".to_string()),
        ]
    );
    assert_eq!(value_of(&s.fake, "Body").as_deref(), Some("Hi Dana, "));
    assert_eq!(value_of(&s.fake, "Subject").as_deref(), Some("Lunch"));
    // Never ⌘Z: typing through Accessibility leaves nothing on the app's undo stack.
    assert!(pressed(&s.fake).is_empty());
    // Each restore shows the cursor at the field first.
    let undo_cursors: Vec<Mark> = cursors(&s.ui).into_iter().skip(2).collect();
    let (sx, sy) = frame_of("Subject").center();
    assert!(matches!(
        &undo_cursors[0],
        Mark::GhostCursor { x, y, label, .. } if *x == sx && *y == sy && label == "A · Undoing Subject"
    ));
    assert_eq!(
        *s.ui.actions_at_cursor.lock().unwrap(),
        vec![0, 0, 0, 1],
        "two typing cursors, then one cursor before each set_value"
    );
    assert!(s.ctx.undo.lock().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn last_step_scope_restores_only_the_last_step() {
    let s = step_harness(
        mail_driver(),
        false,
        picker(&rules()),
        PilotConfig::default(),
    );
    two_typed_steps(&s).await;
    let report = s
        .ctx
        .undo
        .lock()
        .await
        .rollback(&s.ctx, Scope::LastStep)
        .await;
    assert_eq!(report.undone, 1);
    assert_eq!(
        set_values(&s.fake),
        vec![(token_of("Subject"), "Lunch".to_string())]
    );
    assert_eq!(
        value_of(&s.fake, "Body").as_deref(),
        Some("Hi Dana, see you")
    );
    assert_eq!(s.ctx.undo.lock().await.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn irreversible_reported_not_hidden() {
    let s = step_harness(
        mail_driver(),
        false,
        picker(&rules()),
        PilotConfig::default(),
    );
    let mut log = UndoLog::default();
    log.push(value_change("Body", "Hi Dana, "));
    log.push(UndoEntry {
        win: MAIL,
        bundle_id: "com.apple.mail".into(),
        kind: UndoKind::Irreversible("Send".into()),
    });
    let report = log.rollback(&s.ctx, Scope::Task).await;
    assert_eq!(
        report,
        RollbackReport {
            undone: 1,
            restored: vec!["Body".into()],
            not_undone: vec!["Send".into()],
            ..RollbackReport::default()
        }
    );
    assert_eq!(
        set_values(&s.fake),
        vec![(token_of("Body"), "Hi Dana, ".to_string())]
    );
}

#[tokio::test(start_paused = true)]
async fn a_landed_click_is_recorded_as_irreversible() {
    let fake = mail_driver();
    fake.on_click(&token_of("Reply"), |s| {
        s.info.title = "Re: Re: Thursday".into()
    });
    let s = step_harness(fake, false, picker(&rules()), PilotConfig::default());
    let mut i = type_intent("click reply", "");
    i.hint = None;
    i.dictation = None;
    run_step(&s.ctx, &mail_win(), &i).await;
    let report = s
        .ctx
        .undo
        .lock()
        .await
        .rollback(&s.ctx, Scope::LastStep)
        .await;
    assert_eq!(report.not_undone, vec!["Reply".to_string()]);
    assert!(set_values(&s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn stale_target_is_refound_by_role_label_and_path() {
    let fake = mail_driver();
    let s = step_harness(
        fake.clone(),
        false,
        picker(&rules()),
        PilotConfig::default(),
    );
    // The app re-rendered: same fields, new tokens.
    let mut now = mail();
    for e in &mut now.elements {
        e.token = format!("n:{}", e.idx);
    }
    fake.add_window(now);
    let mut log = UndoLog::default();
    log.push(value_change("Body", "Hi"));
    let report = log.rollback(&s.ctx, Scope::Task).await;
    assert_eq!(report.undone, 1);
    // The field is read before the restore: the stale element is found again first, and only
    // the fresh one is written.
    assert_eq!(
        set_values(&s.fake),
        vec![("n:5".to_string(), "Hi".to_string())]
    );
    assert_eq!(value_of(&s.fake, "Body").as_deref(), Some("Hi"));
}

#[tokio::test(start_paused = true)]
async fn ambiguous_refind_never_guesses() {
    let fake = mail_driver();
    let s = step_harness(
        fake.clone(),
        false,
        picker(&rules()),
        PilotConfig::default(),
    );
    // Two Body areas with the same path after a re-render: no silent retarget.
    let mut now = mail();
    for e in &mut now.elements {
        e.token = format!("n:{}", e.idx);
    }
    let mut twin = now.elements[5].clone();
    twin.idx = 6;
    twin.token = "n:6".into();
    now.elements.push(twin);
    fake.add_window(now);
    let mut log = UndoLog::default();
    log.push(value_change("Body", "Hi"));
    let report = log.rollback(&s.ctx, Scope::Task).await;
    assert_eq!(
        report,
        RollbackReport {
            not_undone: vec!["Body".into()],
            ..RollbackReport::default()
        }
    );
    assert!(set_values(&s.fake).is_empty(), "nothing written");
}

#[tokio::test(start_paused = true)]
async fn stop_during_a_two_entry_rollback_restores_at_most_the_entry_under_way() {
    let s = step_harness(
        mail_driver(),
        false,
        picker(&rules()),
        PilotConfig::default(),
    );
    {
        let mut log = s.ctx.undo.lock().await;
        log.push(value_change("Body", "Hi"));
        log.push(value_change("Subject", "Lu"));
    }
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move {
        let mut log = ctx.undo.lock().await;
        log.rollback(&ctx, Scope::Task).await
    });
    until(|| set_values(&s.fake).len() == 1).await;
    s.ctx.cancel.cancel();
    let report = task.await.unwrap();
    assert_eq!(report.undone, 1);
    assert_eq!(
        set_values(&s.fake),
        vec![(token_of("Subject"), "Lu".to_string())]
    );
    // What was not restored stays in the log.
    assert_eq!(s.ctx.undo.lock().await.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn stop_during_the_first_glide_restores_nothing() {
    let s = step_harness(
        mail_driver(),
        false,
        picker(&rules()),
        PilotConfig::default(),
    );
    {
        let mut log = s.ctx.undo.lock().await;
        log.push(value_change("Body", "Hi"));
        log.push(value_change("Subject", "Lu"));
    }
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move {
        let mut log = ctx.undo.lock().await;
        log.rollback(&ctx, Scope::Task).await
    });
    until(|| !cursors(&s.ui).is_empty()).await;
    s.ctx.cancel.cancel();
    let report = task.await.unwrap();
    assert_eq!(report.undone, 0);
    assert!(set_values(&s.fake).is_empty());
    assert_eq!(s.ctx.undo.lock().await.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn pause_holds_between_restores() {
    let s = step_harness(
        mail_driver(),
        false,
        picker(&rules()),
        PilotConfig::default(),
    );
    {
        let mut log = s.ctx.undo.lock().await;
        log.push(value_change("Body", "Hi"));
        log.push(value_change("Subject", "Lu"));
    }
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move {
        let mut log = ctx.undo.lock().await;
        log.rollback(&ctx, Scope::Task).await
    });
    until(|| set_values(&s.fake).len() == 1).await;
    s.ctx.gate.pause();
    tokio::time::sleep(ms(5_000)).await;
    assert_eq!(set_values(&s.fake).len(), 1, "held while paused");
    s.ctx.gate.resume();
    let report = task.await.unwrap();
    assert_eq!(report.undone, 2);
}

/// T35 re-review Minor 1: the user pauses during "undo everything", edits the field, and
/// resumes. The field is read again before the restore lands: their edit is kept, and the
/// field is reported like any field changed since.
#[tokio::test(start_paused = true)]
async fn a_field_edited_during_a_pause_is_not_restored() {
    let s = step_harness(
        mail_driver(),
        false,
        picker(&rules()),
        PilotConfig::default(),
    );
    s.ctx.undo.lock().await.push(value_change("Body", "Hi"));
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move {
        let mut log = ctx.undo.lock().await;
        log.rollback(&ctx, Scope::Task).await
    });
    // The field was read and the cursor is gliding to it: pause now.
    until(|| !cursors(&s.ui).is_empty()).await;
    s.ctx.gate.pause();
    tokio::time::sleep(ms(5_000)).await;
    let mut now = s.fake.snapshot_of(MAIL).unwrap();
    now.elements[5].value = Some("Hi Dana, see you tomorrow".into());
    s.fake.add_window(now);
    s.ctx.gate.resume();
    let report = task.await.unwrap();
    assert!(set_values(&s.fake).is_empty(), "{:?}", set_values(&s.fake));
    assert_eq!(report.undone, 0);
    assert_eq!(report.not_undone, vec!["Body".to_string()]);
    assert_eq!(
        value_of(&s.fake, "Body").as_deref(),
        Some("Hi Dana, see you tomorrow")
    );
}

#[test]
fn undo_phrases() {
    assert_eq!(undo_scope("undo that"), Some(Scope::LastStep));
    assert_eq!(undo_scope("Undo that."), Some(Scope::LastStep));
    assert_eq!(undo_scope("undo everything"), Some(Scope::Task));
    assert_eq!(undo_scope("roll back"), Some(Scope::Task));
    assert_eq!(undo_scope("undo"), None, "plain undo is the app's own ⌘Z");
    assert_eq!(undo_scope("undo that change in the doc"), None);
}

// ---------------------------------------------------------------- through the controller

#[tokio::test(start_paused = true)]
async fn undo_that_never_reaches_the_decider_or_presses_cmd_z() {
    let p = pilot_harness(
        mail_driver(),
        false,
        picker(&[rule("write", "Body", "type")]),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "write that see you").await;
    idle(&p).await;
    assert_eq!(
        value_of(&p.fake, "Body").as_deref(),
        Some("Hi Dana, see you")
    );
    let asked = p.decider.requests().len();

    type_in(&p, "undo that").await;
    idle(&p).await;
    assert_eq!(p.decider.requests().len(), asked, "no decider request");
    assert!(
        !pressed(&p.fake).iter().any(|k| k.contains('z')),
        "{:?}",
        pressed(&p.fake)
    );
    assert_eq!(
        set_values(&p.fake),
        vec![(token_of("Body"), "Hi Dana, ".to_string())]
    );
    assert_eq!(value_of(&p.fake, "Body").as_deref(), Some("Hi Dana, "));
}

#[tokio::test(start_paused = true)]
async fn undo_everything_lists_what_it_could_not_undo() {
    let fake = mail_driver();
    fake.on_click(&token_of("Reply"), |s| {
        s.info.title = "Re: Re: Thursday".into()
    });
    let p = pilot_harness(
        fake,
        false,
        picker(&[
            rule("reply", "Reply", "click"),
            rule("write", "Body", "type"),
        ]),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "click reply then write that see you").await;
    idle(&p).await;
    assert_eq!(
        value_of(&p.fake, "Body").as_deref(),
        Some("Hi Dana, see you")
    );

    type_in(&p, "undo everything").await;
    idle(&p).await;
    assert_eq!(value_of(&p.fake, "Body").as_deref(), Some("Hi Dana, "));
    let steps = status(&p).agents[0].steps.clone();
    assert!(
        steps.contains(&StepLine {
            text: "Couldn't undo: Reply".into(),
            status: StepStatus::Failed,
        }),
        "{steps:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn roll_back_covers_the_whole_last_request_only() {
    let p = pilot_harness(
        mail_driver(),
        false,
        picker(&[
            rule("body", "Body", "type"),
            rule("subject", "Subject", "type"),
        ]),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "write in the body that see you").await;
    idle(&p).await;
    type_in(&p, "write in the subject that soon").await;
    idle(&p).await;
    type_in(&p, "roll back").await;
    idle(&p).await;
    assert_eq!(value_of(&p.fake, "Subject").as_deref(), Some("Lunch"));
    assert_eq!(
        value_of(&p.fake, "Body").as_deref(),
        Some("Hi Dana, see you"),
        "an earlier request is not part of this task"
    );
}

// ---------------------------------------------------------------- fix round 1

/// Important 3a: a field whose value could not be read before the agent typed is never
/// "restored" to a guess (the empty string): it is reported instead.
#[tokio::test(start_paused = true)]
async fn an_unread_before_value_is_never_guessed() {
    let fake = std::sync::Arc::new(wingsuit_hands::fake::FakeDriver::default());
    let mut m = mail();
    m.elements[5].value = None;
    fake.add_window(m);
    let s = step_harness(fake, false, picker(&rules()), PilotConfig::default());
    let out = run_step(
        &s.ctx,
        &mail_win(),
        &type_intent("write in the body that see you", "see you"),
    )
    .await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    let report = s.ctx.undo.lock().await.rollback(&s.ctx, Scope::Task).await;
    assert_eq!(report.not_undone, vec!["Body".to_string()]);
    assert!(set_values(&s.fake).is_empty());
    assert_eq!(value_of(&s.fake, "Body").as_deref(), Some("see you"));
}

/// Important 3c: the user changed the field after the agent's step. Undo never overwrites
/// their edit: it reports the field instead.
#[tokio::test(start_paused = true)]
async fn a_field_the_user_changed_since_is_not_restored() {
    let s = step_harness(
        mail_driver(),
        false,
        picker(&rules()),
        PilotConfig::default(),
    );
    run_step(
        &s.ctx,
        &mail_win(),
        &type_intent("write in the body that see you", "see you"),
    )
    .await;
    let mut now = s.fake.snapshot_of(MAIL).unwrap();
    now.elements[5].value = Some("Hi Dana, see you tomorrow".into());
    s.fake.add_window(now);
    let report = s.ctx.undo.lock().await.rollback(&s.ctx, Scope::Task).await;
    assert_eq!(report.not_undone, vec!["Body".to_string()]);
    assert!(set_values(&s.fake).is_empty());
    assert_eq!(
        value_of(&s.fake, "Body").as_deref(),
        Some("Hi Dana, see you tomorrow")
    );
}

/// Important 3b: a voice edit records the field's value read before its deletes, never one
/// rebuilt from the buffer (which assumes the caret is at the end).
#[tokio::test(start_paused = true)]
async fn a_voice_edit_restores_the_value_read_before_its_deletes() {
    let p = pilot_harness(
        mail_driver(),
        false,
        picker(&[rule("write", "Body", "type")]),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "write that see you").await;
    idle(&p).await;
    // The fake's deletes change nothing, so the value before the typing is still the value
    // before the deletes; a rebuilt one would have "you" twice.
    type_in(&p, "change you to soon").await;
    idle(&p).await;
    assert_eq!(pressed(&p.fake).len(), 3, "three deletes");
    type_in(&p, "undo that").await;
    idle(&p).await;
    assert_eq!(
        set_values(&p.fake),
        vec![(token_of("Body"), "Hi Dana, see you".to_string())]
    );
}

/// Important 4: undo in a dry run (here a task's own `dry_run`) writes nothing and says what
/// it would restore.
#[tokio::test(start_paused = true)]
async fn undo_in_a_dry_run_task_restores_nothing() {
    let p = pilot_harness(
        mail_driver(),
        false,
        picker(&[rule("write", "Body", "type")]),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "write that see you").await;
    idle(&p).await;
    let before = p.fake.calls().len();
    type_task(&p, "t1", "undo that", Some(true)).await;
    idle(&p).await;
    assert!(set_values(&p.fake).is_empty());
    assert_eq!(p.fake.calls().len(), before, "no driver call at all");
    assert_eq!(
        value_of(&p.fake, "Body").as_deref(),
        Some("Hi Dana, see you")
    );
    assert!(
        task_outcomes(&p, "t1").iter().any(|(_, o)| matches!(
            o,
            StepOutcome::WouldDo { label, .. } if label == "Body"
        )),
        "{:?}",
        task_outcomes(&p, "t1")
    );
    // Nothing was undone, so it is all still there to undo for real.
    type_in(&p, "undo that").await;
    idle(&p).await;
    assert_eq!(value_of(&p.fake, "Body").as_deref(), Some("Hi Dana, "));
}

/// Important 5: in Always mode an overheard "undo that" asks "for me?" first; ignored, it
/// restores nothing.
#[tokio::test(start_paused = true)]
async fn an_ignored_undo_in_always_mode_restores_nothing() {
    let p = pilot_harness(
        mail_driver(),
        false,
        picker_tuned(
            &[rule("write", "Body", "type")],
            Tune {
                for_me: 0.1,
                ..Tune::default()
            },
        ),
        PilotConfig {
            listen_mode: wingsuit_pilot::config::ListenMode::Always,
            ..PilotConfig::default()
        },
        None,
    );
    // Typed input skips the gate.
    type_in(&p, "write that see you").await;
    idle(&p).await;
    let asked = p.decider.requests().len();
    say(&p, 7, "undo that").await;
    idle(&p).await;
    assert!(set_values(&p.fake).is_empty());
    assert_eq!(
        value_of(&p.fake, "Body").as_deref(),
        Some("Hi Dana, see you")
    );
    assert!(
        p.decider.requests()[asked..]
            .iter()
            .any(|r| r.questions.contains_key("for_me")),
        "asked whether it was for us"
    );
}

/// Minor 1: undo reports to its task, so `wingsuit do` and MCP see what it did.
#[tokio::test(start_paused = true)]
async fn undo_reports_to_its_task() {
    let fake = mail_driver();
    fake.on_click(&token_of("Reply"), |s| {
        s.info.title = "Re: Re: Thursday".into()
    });
    let p = pilot_harness(
        fake,
        false,
        picker(&[
            rule("reply", "Reply", "click"),
            rule("write", "Body", "type"),
        ]),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "click reply then write that see you").await;
    idle(&p).await;
    type_task(&p, "t2", "undo everything", None).await;
    idle(&p).await;
    let outs = task_outcomes(&p, "t2");
    assert!(
        outs.iter().any(|(_, o)| matches!(
            o,
            StepOutcome::Done { label, .. } if label == "Body"
        )),
        "{outs:?}"
    );
    assert!(
        outs.iter()
            .any(|(_, o)| *o == StepOutcome::Failed("Couldn't undo: Reply".into())),
        "{outs:?}"
    );
}

/// Minor 3: an entry in an app now on the blackout list gets no driver call of any kind.
#[tokio::test(start_paused = true)]
async fn a_blacked_out_entry_gets_no_driver_call() {
    let s = step_harness(
        mail_driver(),
        false,
        picker(&rules()),
        PilotConfig {
            blackout: vec!["com.apple.mail".into()],
            ..PilotConfig::default()
        },
    );
    let mut log = UndoLog::default();
    log.push(value_change("Body", "Hi"));
    let report = log.rollback(&s.ctx, Scope::Task).await;
    assert_eq!(report.not_undone, vec!["Body".to_string()]);
    assert!(s.fake.calls().is_empty(), "{:?}", s.fake.calls());
    assert!(cursors(&s.ui).is_empty());
}

/// Minor 4: a restore on a re-found element shows the cursor there and glides before it lands.
#[tokio::test(start_paused = true)]
async fn a_refound_restore_glides_first() {
    let fake = mail_driver();
    let s = step_harness(
        fake.clone(),
        false,
        picker(&rules()),
        PilotConfig::default(),
    );
    // Re-rendered and moved: new tokens, Body 40 points lower.
    let mut now = mail();
    for e in &mut now.elements {
        e.token = format!("n:{}", e.idx);
    }
    now.elements[5].frame.y += 40.0;
    let fresh = now.elements[5].frame.center();
    fake.add_window(now);
    let mut log = UndoLog::default();
    log.push(value_change("Body", "Hi"));
    let report = log.rollback(&s.ctx, Scope::Task).await;
    assert_eq!(report.undone, 1);
    let at: Vec<(f64, f64)> = cursors(&s.ui)
        .into_iter()
        .map(|m| match m {
            Mark::GhostCursor { x, y, .. } => (x, y),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(at, vec![fresh], "one cursor, at the re-found field");
    let calls = s.fake.calls();
    let times = s.fake.call_times();
    let set = calls
        .iter()
        .position(|c| c.method() == "set_value")
        .unwrap();
    let read = calls.iter().position(|c| c.method() == "snapshot").unwrap();
    assert!(read < set);
    assert!(
        times[set] - times[read] >= ms(180),
        "glided {:?}",
        times[set] - times[read]
    );
}
