//! Best-effort rollback: typed text and field edits are put back with a background
//! `set_value` of the value recorded before the action, newest first, visibly and stoppably.
//! Anything that cannot be undone is reported, never hidden.

mod common;

use common::*;
use wingsuit_hands::ElementRef;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::rollback::{RollbackReport, Scope, UndoEntry, UndoKind, UndoLog};
use wingsuit_pilot::skills::Selector;
use wingsuit_proto::messages::Mark;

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

// ---------------------------------------------------------------- through the controller

// ---------------------------------------------------------------- fix round 1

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
