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

fn value_change(label: &str, before: &str) -> UndoEntry {
    let e = element(label);
    UndoEntry {
        win: MAIL,
        kind: UndoKind::ValueChange {
            target: ElementRef::from_element(MAIL, &e),
            sel: Selector::of(&e),
            before: before.into(),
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
            not_undone: vec![],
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
        kind: UndoKind::Irreversible("Send".into()),
    });
    let report = log.rollback(&s.ctx, Scope::Task).await;
    assert_eq!(
        report,
        RollbackReport {
            undone: 1,
            not_undone: vec!["Send".into()],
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
    assert_eq!(
        set_values(&s.fake),
        vec![
            (token_of("Body"), "Hi".to_string()),
            ("n:5".to_string(), "Hi".to_string()),
        ]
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
            undone: 0,
            not_undone: vec!["Body".into()],
        }
    );
    assert_eq!(set_values(&s.fake).len(), 1, "only the stale try");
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
