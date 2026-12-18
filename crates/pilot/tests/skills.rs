//! Skills: a fully checked request is stored with its app, normalized intent, step selectors
//! and a fingerprint of the starting screen. The same request on the same screen replays it
//! with no model call, through every safety rule; any mismatch falls back to the normal loop.

mod common;

use common::*;
use wingsuit_pilot::commit::ActionClass;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::skills::{SKILLS_ERROR, SkillStep, SkillStore, fingerprint, intent_key};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_proto::screen::{ActionKind, Rect, WindowSnapshot};

/// A step as an older row stored it: no commit class, no confirm.
fn step(action: ActionKind, label: &str, text: bool) -> SkillStep {
    let e = element(label);
    SkillStep {
        action,
        role: e.role,
        label: e.label,
        path: e.path,
        text,
        class: None,
        confirmed: false,
    }
}

/// A step as a run records it now: with its commit class.
fn recorded(action: ActionKind, label: &str, text: bool, class: ActionClass) -> SkillStep {
    SkillStep {
        class: Some(class),
        ..step(action, label, text)
    }
}

const APP: &str = "com.apple.mail";

// ---------------------------------------------------------------- the store

#[test]
fn record_and_find_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let fp = fingerprint(&mail());
    let steps = vec![
        step(ActionKind::Type, "Body", true),
        step(ActionKind::Click, "Send", false),
    ];
    {
        let store = SkillStore::open(&path).unwrap();
        store
            .record(APP, "Write that see you, then send it", fp, &steps)
            .unwrap();
        let found = store
            .find(APP, "write that see you then send it", fp)
            .unwrap()
            .unwrap();
        assert_eq!(found.steps, steps);
        assert_eq!(found.app, APP);
        assert_eq!(found.intent, intent_key("write that see you then send it"));
        assert_eq!(found.fingerprint, fp);
        assert!(
            store
                .find(APP, "write that see you then send it", fp ^ 1)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .find("com.apple.Notes", "write that see you then send it", fp)
                .unwrap()
                .is_none()
        );
        assert!(store.find(APP, "send it", fp).unwrap().is_none());
    }
    // It is on disk.
    let store = SkillStore::open(&path).unwrap();
    assert!(
        store
            .find(APP, "write that see you then send it", fp)
            .unwrap()
            .is_some()
    );
    // Recording the same intent again replaces it: one skill per app, intent and screen.
    let again = vec![step(ActionKind::Click, "Send", false)];
    store
        .record(APP, "write that see you then send it", fp, &again)
        .unwrap();
    assert_eq!(
        store
            .find(APP, "write that see you then send it", fp)
            .unwrap()
            .unwrap()
            .steps,
        again
    );
}

#[test]
fn intent_key_is_the_spoken_words_without_filler() {
    assert_eq!(
        intent_key("Click the Save button, please!"),
        "click save button"
    );
    assert_eq!(intent_key("click save button"), "click save button");
}

#[test]
fn fingerprint_reads_title_and_actionable_role_and_label_only() {
    let base = fingerprint(&mail());
    // Values, frames and static text do not change it.
    let mut v = mail();
    v.elements[5].value = Some("something else".into());
    v.elements[0].frame = Rect {
        x: 1.0,
        y: 1.0,
        w: 10.0,
        h: 10.0,
    };
    v.elements.push(el(9, "AXStaticText", "Dana", r(0.0, 0.0)));
    assert_eq!(fingerprint(&v), base);
    // A title or a new button does.
    let mut t = mail();
    t.info.title = "Other".into();
    assert_ne!(fingerprint(&t), base);
    let mut b = mail();
    b.elements
        .insert(0, el(9, "AXButton", "Archive", r(0.0, 0.0)));
    assert_ne!(fingerprint(&b), base);
    // Only the first 30 actionable elements count.
    let mut many = mail();
    for i in 0..40 {
        many.elements
            .push(el(100 + i, "AXButton", &format!("b{i}"), r(0.0, 0.0)));
    }
    let mut more = many.clone();
    more.elements.push(el(200, "AXButton", "late", r(0.0, 0.0)));
    assert_eq!(fingerprint(&many), fingerprint(&more));
}

// ---------------------------------------------------------------- replay

fn reply_driver() -> std::sync::Arc<wingsuit_hands::fake::FakeDriver> {
    let fake = mail_driver();
    fake.on_click(&token_of("Reply"), |s| {
        s.info.title = "Re: Re: Thursday".into()
    });
    fake
}

#[tokio::test(start_paused = true)]
async fn replay_calls_no_decider() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    skills
        .record(
            APP,
            "click reply",
            fingerprint(&mail()),
            &[step(ActionKind::Click, "Reply", false)],
        )
        .unwrap();
    let p = pilot_harness(
        reply_driver(),
        false,
        picker(&[rule("reply", "Reply", "click")]),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "click reply").await;
    idle(&p).await;
    assert_eq!(p.decider.requests().len(), 0, "the decider is never called");
    assert_eq!(clicks(&p.fake), vec![token_of("Reply")]);
    assert_eq!(
        *p.ui.actions_at_cursor.lock().unwrap(),
        vec![0],
        "the cursor shows first"
    );
    assert!(matches!(
        &status(&p).outcomes[..],
        [(
            _,
            StepOutcome::Done {
                action: ActionKind::Click,
                changed: true,
                ..
            }
        )]
    ));
    let used = skills
        .find(APP, "click reply", fingerprint(&mail()))
        .unwrap()
        .unwrap();
    assert_eq!(used.uses, 1);
}

#[tokio::test(start_paused = true)]
async fn fingerprint_mismatch_uses_normal_loop() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    skills
        .record(
            APP,
            "click reply",
            fingerprint(&mail()) ^ 1,
            &[step(ActionKind::Click, "Flag", false)],
        )
        .unwrap();
    let p = pilot_harness(
        reply_driver(),
        false,
        picker(&[rule("reply", "Reply", "click")]),
        PilotConfig::default(),
        Some(skills),
    );
    type_in(&p, "click reply").await;
    idle(&p).await;
    assert_eq!(picks(&p.decider), 1, "decided normally");
    assert_eq!(clicks(&p.fake), vec![token_of("Reply")]);
}

#[tokio::test(start_paused = true)]
async fn missing_element_falls_back_from_that_step() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let mut gone = step(ActionKind::Click, "Reply", false);
    gone.label = "Reply all".into();
    skills
        .record(
            APP,
            "click flag then click reply",
            fingerprint(&mail()),
            &[step(ActionKind::Click, "Flag", false), gone],
        )
        .unwrap();
    let fake = reply_driver();
    fake.on_click(&token_of("Flag"), |s| s.info.title = "Flagged".into());
    let p = pilot_harness(
        fake,
        false,
        picker(&[
            rule("flag", "Flag", "click"),
            rule("reply", "Reply", "click"),
        ]),
        PilotConfig::default(),
        Some(skills),
    );
    type_in(&p, "click flag then click reply").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake), vec![token_of("Flag"), token_of("Reply")]);
    assert_eq!(picks(&p.decider), 1, "only the second step decided");
}

#[tokio::test(start_paused = true)]
async fn replay_of_a_recorded_send_still_counts_down() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    skills
        .record(
            APP,
            "send it",
            fingerprint(&mail()),
            &[step(ActionKind::Click, "Send", false)],
        )
        .unwrap();
    let p = pilot_harness(
        mail_driver(),
        false,
        picker(&[rule("send", "Send", "click")]),
        PilotConfig::default(),
        Some(skills),
    );
    type_in(&p, "send it").await;
    until(|| confirms(&p.ui) == 1).await;
    assert!(clicks(&p.fake).is_empty(), "nothing before the countdown");
    tokio::time::sleep(ms(2_500)).await;
    assert!(clicks(&p.fake).is_empty(), "still counting down");
    idle(&p).await;
    assert_eq!(clicks(&p.fake), vec![token_of("Send")]);
    assert_eq!(p.decider.requests().len(), 0);
}

#[tokio::test(start_paused = true)]
async fn stop_during_a_replayed_countdown_sends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    skills
        .record(
            APP,
            "send it",
            fingerprint(&mail()),
            &[step(ActionKind::Click, "Send", false)],
        )
        .unwrap();
    let p = pilot_harness(
        mail_driver(),
        false,
        picker(&[rule("send", "Send", "click")]),
        PilotConfig::default(),
        Some(skills),
    );
    type_in(&p, "send it").await;
    until(|| confirms(&p.ui) == 1).await;
    type_in(&p, "stop").await;
    idle(&p).await;
    assert!(clicks(&p.fake).is_empty());
}

// ---------------------------------------------------------------- what gets recorded

#[tokio::test(start_paused = true)]
async fn a_fully_checked_request_is_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let p = pilot_harness(
        reply_driver(),
        false,
        picker(&[rule("reply", "Reply", "click")]),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "click reply").await;
    idle(&p).await;
    let skill = skills
        .find(APP, "click reply", fingerprint(&mail()))
        .unwrap()
        .expect("recorded");
    assert_eq!(
        skill.steps,
        vec![recorded(
            ActionKind::Click,
            "Reply",
            false,
            ActionClass::StateChange
        )]
    );
}

/// Minor 5: a typed step stores that it typed, never the dictated words.
#[tokio::test(start_paused = true)]
async fn a_typed_step_records_that_it_typed_never_the_words() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let p = pilot_harness(
        mail_driver(),
        false,
        picker(&[rule("write", "Body", "type")]),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "write that see you").await;
    idle(&p).await;
    let skill = skills
        .find(APP, "write that see you", fingerprint(&mail()))
        .unwrap()
        .expect("recorded");
    assert_eq!(
        skill.steps,
        vec![recorded(
            ActionKind::Type,
            "Body",
            true,
            ActionClass::Dictation
        )]
    );
    let raw: String = rusqlite::Connection::open(dir.path().join("skills.db"))
        .unwrap()
        .query_row("SELECT steps FROM skills", [], |r| r.get(0))
        .unwrap();
    assert!(!raw.contains("see you"), "{raw}");
}

/// Older rows stored the words (or null) in `text`, and no class: they still load.
#[test]
fn older_rows_still_load() {
    let action = serde_json::to_value(ActionKind::Type).unwrap();
    let words = serde_json::json!({
        "action": action, "role": "AXTextArea", "label": "Body", "path": "0/5", "text": "see you"
    });
    let none = serde_json::json!({
        "action": action, "role": "AXTextArea", "label": "Body", "path": "0/5", "text": null
    });
    let a: SkillStep = serde_json::from_value(words).unwrap();
    let b: SkillStep = serde_json::from_value(none).unwrap();
    assert_eq!(a, step(ActionKind::Type, "Body", true));
    assert_eq!(b, step(ActionKind::Type, "Body", false));
}

#[tokio::test(start_paused = true)]
async fn a_step_that_needed_its_retry_is_not_recorded() {
    // The first click shows nothing (and the driver could not prove it); only the retry
    // lands. The request got done, but not with every step passing its check.
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let fake = mail_driver();
    let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = n.clone();
    fake.on_click(&token_of("Flag"), move |s| {
        if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            s.info.title = "Flagged".into();
        }
    });
    let p = pilot_harness(
        fake,
        true,
        picker(&[rule("flag", "Flag", "click")]),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "click flag").await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake).len(), 2);
    assert!(matches!(
        &status(&p).outcomes[..],
        [(_, StepOutcome::Done { changed: true, .. })]
    ));
    assert!(
        skills
            .find(APP, "click flag", fingerprint(&mail()))
            .unwrap()
            .is_none()
    );
}

#[tokio::test(start_paused = true)]
async fn a_dry_run_is_not_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let p = pilot_harness(
        reply_driver(),
        false,
        picker(&[rule("reply", "Reply", "click")]),
        PilotConfig {
            dry_run: true,
            ..PilotConfig::default()
        },
        Some(skills.clone()),
    );
    type_in(&p, "click reply").await;
    idle(&p).await;
    assert!(
        skills
            .find(APP, "click reply", fingerprint(&mail()))
            .unwrap()
            .is_none()
    );
}

#[tokio::test(start_paused = true)]
async fn a_stuck_or_skipped_task_is_not_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let p = pilot_harness(
        reply_driver(),
        true,
        picker(&[
            rule("click save", "Save", "click"),
            rule("click reply", "Reply", "click"),
        ]),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "click save then click reply").await;
    until(|| !stucks(&p.ui).is_empty()).await;
    send(
        &p,
        wingsuit_pilot::events::PilotEvent::Stuck {
            agent: "A".into(),
            reply: wingsuit_proto::messages::StuckReply::Skip,
        },
    )
    .await;
    idle(&p).await;
    assert!(
        skills
            .find(APP, "click save then click reply", fingerprint(&mail()))
            .unwrap()
            .is_none()
    );
}

#[tokio::test(start_paused = true)]
async fn a_stopped_task_is_not_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let fake = reply_driver();
    fake.set_latency(ms(100));
    let p = pilot_harness(
        fake,
        false,
        picker(&[rule("reply", "Reply", "click")]),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "click reply").await;
    // Stopped after the click went out, while it is being checked.
    until(|| !clicks(&p.fake).is_empty()).await;
    type_in(&p, "stop").await;
    idle(&p).await;
    assert!(
        skills
            .find(APP, "click reply", fingerprint(&mail()))
            .unwrap()
            .is_none()
    );
}

#[tokio::test(start_paused = true)]
async fn a_rolled_back_task_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let p = pilot_harness(
        mail_driver(),
        false,
        picker(&[rule("write", "Body", "type")]),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "write that see you").await;
    idle(&p).await;
    assert!(
        skills
            .find(APP, "write that see you", fingerprint(&mail()))
            .unwrap()
            .is_some()
    );
    type_in(&p, "undo that").await;
    idle(&p).await;
    assert!(
        skills
            .find(APP, "write that see you", fingerprint(&mail()))
            .unwrap()
            .is_none()
    );
}

// ---------------------------------------------------------------- blackout

fn vault_focused() -> wingsuit_proto::screen::WindowSnapshot {
    let mut v = vault();
    v.info.focused = true;
    v
}

#[tokio::test(start_paused = true)]
async fn blackout_apps_are_never_looked_up_or_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let v = vault_focused();
    skills
        .record(
            &v.info.bundle_id,
            "copy password",
            fingerprint(&v),
            &[SkillStep {
                action: ActionKind::Click,
                role: "AXButton".into(),
                label: "Copy password".into(),
                path: "0/0".into(),
                text: false,
                class: None,
                confirmed: false,
            }],
        )
        .unwrap();
    let fake = std::sync::Arc::new(wingsuit_hands::fake::FakeDriver::default());
    let mut m = mail();
    m.info.focused = false;
    fake.add_window(m);
    fake.add_window(v);
    let p = pilot_harness(
        fake,
        false,
        picker(&[rule("copy", "Copy password", "click")]),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "copy password in 1Password").await;
    idle(&p).await;
    assert_eq!(snapshots_of(&p.fake, VAULT), 0, "never looked at");
    assert!(clicks(&p.fake).is_empty());
    assert!(matches!(
        &status(&p).outcomes[..],
        [(_, StepOutcome::Blocked(_))]
    ));
    assert!(
        skills
            .find(
                "com.1password.1password",
                "copy password in 1Password",
                fingerprint(&vault_focused())
            )
            .unwrap()
            .is_none(),
        "nothing new recorded"
    );
}

// ---------------------------------------------------------------- fix round 1

/// Critical 1: a step that was Risky only through the model's risk score (no rule-floor word
/// on "Flag") is recorded with its class, and its replay counts down again, though the replay
/// asks no model.
#[tokio::test(start_paused = true)]
async fn a_step_risky_only_by_the_models_score_replays_with_its_countdown() {
    let dir = tempfile::tempdir().unwrap();
    let skills = store(&dir);
    let fake = mail_driver();
    fake.on_click(&token_of("Flag"), |s| s.info.title = "Flagged".into());
    let p = pilot_harness(
        fake.clone(),
        false,
        picker_tuned(
            &[rule("flag", "Flag", "click")],
            Tune {
                risk_level: 4,
                ..Tune::default()
            },
        ),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "flag it").await;
    idle(&p).await;
    assert_eq!(confirms(&p.ui), 1, "the model's score counted down");
    assert_eq!(clicks(&p.fake), vec![token_of("Flag")]);
    let skill = skills
        .find(APP, "flag it", fingerprint(&mail()))
        .unwrap()
        .expect("recorded");
    assert_eq!(skill.steps[0].class, Some(ActionClass::Risky));
    assert!(skill.steps[0].confirmed);

    // The same words on the same screen: the replay.
    fake.add_window(mail());
    let asked = p.decider.requests().len();
    type_in(&p, "flag it").await;
    until(|| confirms(&p.ui) == 2).await;
    assert_eq!(clicks(&p.fake).len(), 1, "nothing before the countdown");
    tokio::time::sleep(ms(2_500)).await;
    assert_eq!(clicks(&p.fake).len(), 1, "still counting down");
    idle(&p).await;
    assert_eq!(clicks(&p.fake).len(), 2);
    assert_eq!(p.decider.requests().len(), asked, "replayed, no model");
}

/// Important 6: a forget that fails (another core holds the write lock) is traced, and the
/// rolled-back skill is never replayed.
#[tokio::test(start_paused = true)]
async fn after_a_failed_forget_the_skill_is_never_replayed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let skills = std::sync::Arc::new(SkillStore::open(&path).unwrap());
    skills.set_busy_timeout(ms(10)).unwrap();
    let p = pilot_harness(
        mail_driver(),
        false,
        picker(&[rule("write", "Body", "type")]),
        PilotConfig::default(),
        Some(skills.clone()),
    );
    type_in(&p, "write that see you").await;
    idle(&p).await;
    assert!(
        skills
            .find(APP, "write that see you", fingerprint(&mail()))
            .unwrap()
            .is_some()
    );

    // Another process holds the write lock: the forget fails.
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    type_in(&p, "undo that").await;
    idle(&p).await;
    assert_eq!(value_of(&p.fake, "Body").as_deref(), Some("Hi Dana, "));
    assert!(
        marks_named(&p.sink, SKILLS_ERROR)
            .iter()
            .any(|m| m.attrs.get("op") == Some(&serde_json::json!("forget"))),
        "the failed forget is traced"
    );

    // The same request again: decided, never replayed.
    let asked = picks(&p.decider);
    type_in(&p, "write that see you").await;
    idle(&p).await;
    assert_eq!(picks(&p.decider), asked + 1, "decided, not replayed");
    drop(other);
}

/// Important 6, in the store: a forget that fails keeps the skill out of `find` and `has`, and
/// is tried again on the next call until it goes through.
#[test]
fn a_failed_forget_is_never_found_and_is_retried() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let store = SkillStore::open(&path).unwrap();
    store.set_busy_timeout(ms(10)).unwrap();
    let fp = fingerprint(&mail());
    let id = store
        .record(
            APP,
            "click reply",
            fp,
            &[step(ActionKind::Click, "Reply", false)],
        )
        .unwrap();
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(store.forget(id).is_err());
    assert!(store.is_unforgotten(id));
    assert!(store.find(APP, "click reply", fp).unwrap().is_none());
    assert!(!store.has(APP, "click reply").unwrap());
    // The lock goes away: the next call deletes it for good.
    other.execute_batch("ROLLBACK").unwrap();
    assert!(store.find(APP, "click reply", fp).unwrap().is_none());
    assert!(!store.is_unforgotten(id));
    let rows: i64 = other
        .query_row("SELECT COUNT(*) FROM skills", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

/// T35 re-review Minor 2: with deletes still pending and the database still locked, the start
/// of a request tries each one once, without waiting on the lock, and leaves it for the next
/// call. The store's own busy timeout (2 s) is untouched.
#[test]
fn pending_forgets_are_retried_without_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("skills.db");
    let store = SkillStore::open(&path).unwrap();
    let fp = fingerprint(&mail());
    let ids: Vec<i64> = ["click reply", "click save", "click flag"]
        .iter()
        .map(|said| {
            store
                .record(APP, said, fp, &[step(ActionKind::Click, "Reply", false)])
                .unwrap()
        })
        .collect();
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    store.set_busy_timeout(ms(10)).unwrap();
    for id in &ids {
        assert!(store.forget(*id).is_err());
    }
    store
        .set_busy_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    let start = std::time::Instant::now();
    assert!(!store.has(APP, "click reply").unwrap());
    assert!(store.find(APP, "click save", fp).unwrap().is_none());
    let took = start.elapsed();
    assert!(
        took < std::time::Duration::from_millis(500),
        "waited {took:?}"
    );
    assert!(
        ids.iter().all(|id| store.is_unforgotten(*id)),
        "left for later"
    );
    // The lock goes away: the next call deletes them all.
    other.execute_batch("ROLLBACK").unwrap();
    assert!(!store.has(APP, "click flag").unwrap());
    assert!(ids.iter().all(|id| !store.is_unforgotten(*id)));
    let rows: i64 = other
        .query_row("SELECT COUNT(*) FROM skills", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

// ---------------------------------------------------------------- finding an element again

/// A text area with no name of its own is labelled with what it holds, so typing into it
/// renames it (TextEdit's "First Text View" reads "Shopping" once typed into). It is still the
/// same text area: the next action of a batch finds it again where it was.
#[test]
fn a_text_area_named_by_what_it_holds_is_found_again_after_typing() {
    use wingsuit_pilot::skills::Selector;
    let empty = el(1, "AXTextArea", "First Text View", r(10., 60.));
    let sel = Selector::of(&empty);
    let mut typed = el(1, "AXTextArea", "Shopping", r(10., 60.));
    typed.value = Some("Shopping".into());
    assert!(sel.matches(&typed));
    let page = WindowSnapshot {
        elements: vec![typed.clone()],
        ..mail()
    };
    assert_eq!(sel.find_unique(&page).map(|e| e.idx), Some(1));
    // Named by what it holds again after more typing.
    let sel = Selector::of(&typed);
    let mut more = typed.clone();
    more.label = "Shopping\neggs".into();
    more.value = Some("Shopping\neggs".into());
    assert!(sel.matches(&more));
}

/// Emptied, a text area named by its text takes back its own name: it is still the one there.
#[test]
fn a_text_area_named_by_its_text_is_found_again_once_emptied() {
    use wingsuit_pilot::skills::Selector;
    let mut full = el(1, "AXTextArea", "Shopping", r(10., 60.));
    full.value = Some("Shopping".into());
    let page = WindowSnapshot {
        elements: vec![full.clone()],
        ..mail()
    };
    let sel = Selector::within(&page, &full);
    let mut empty = el(1, "AXTextArea", "First Text View", r(10., 60.));
    empty.value = Some(String::new());
    assert!(sel.matches(&empty));
    // A titled field is never taken for it.
    let mut titled = el(1, "AXTextArea", "Notes", r(10., 60.));
    titled.value = Some("Shopping".into());
    assert!(!Selector::of(&el(1, "AXTextArea", "Body", r(10., 60.))).matches(&titled));
}

/// Only a field named by its own text is found again under a new name: a field with a name of
/// its own, another kind of element, a password field or one somewhere else never is.
#[test]
fn a_renamed_element_is_otherwise_never_taken_for_the_one_before() {
    use wingsuit_pilot::skills::Selector;
    let sel = Selector::of(&el(1, "AXTextField", "Email", r(10., 60.)));
    let mut titled = el(1, "AXTextField", "Name", r(10., 60.));
    titled.value = Some("Ada".into());
    assert!(!sel.matches(&titled));
    let mut button = el(1, "AXButton", "Send", r(10., 60.));
    button.value = Some("Send".into());
    assert!(!Selector::of(&el(1, "AXButton", "Cancel", r(10., 60.))).matches(&button));
    let mut secure = el(1, "AXTextField", "•••", r(10., 60.));
    secure.value = Some("•••".into());
    secure.secure = true;
    assert!(!Selector::of(&el(1, "AXTextField", "Password", r(10., 60.))).matches(&secure));
    let mut elsewhere = el(2, "AXTextArea", "Shopping", r(10., 60.));
    elsewhere.value = Some("Shopping".into());
    assert!(
        !Selector::of(&el(1, "AXTextArea", "First Text View", r(10., 60.))).matches(&elsewhere)
    );
}
