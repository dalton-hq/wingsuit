//! Skills: a fully checked request is stored with its app, normalized intent, step selectors
//! and a fingerprint of the starting screen. The same request on the same screen replays it
//! with no model call, through every safety rule; any mismatch falls back to the normal loop.

mod common;

use common::*;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::skills::{SkillStep, SkillStore, fingerprint, intent_key};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_proto::screen::{ActionKind, Rect};

fn step(action: ActionKind, label: &str, text: Option<&str>) -> SkillStep {
    let e = element(label);
    SkillStep {
        action,
        role: e.role,
        label: e.label,
        path: e.path,
        text: text.map(str::to_string),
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
        step(ActionKind::Type, "Body", Some("see you")),
        step(ActionKind::Click, "Send", None),
    ];
    {
        let store = SkillStore::open(&path).unwrap();
        store
            .record(APP, "Write that see you, then send it", fp, &steps)
            .unwrap();
        let found = store
            .find(APP, "write that see you then send it", fp)
            .unwrap();
        assert_eq!(found.steps, steps);
        assert_eq!(found.app, APP);
        assert_eq!(found.intent, intent_key("write that see you then send it"));
        assert_eq!(found.fingerprint, fp);
        assert!(
            store
                .find(APP, "write that see you then send it", fp ^ 1)
                .is_none()
        );
        assert!(
            store
                .find("com.apple.Notes", "write that see you then send it", fp)
                .is_none()
        );
        assert!(store.find(APP, "send it", fp).is_none());
    }
    // It is on disk.
    let store = SkillStore::open(&path).unwrap();
    assert!(
        store
            .find(APP, "write that see you then send it", fp)
            .is_some()
    );
    // Recording the same intent again replaces it: one skill per app, intent and screen.
    let again = vec![step(ActionKind::Click, "Send", None)];
    store
        .record(APP, "write that see you then send it", fp, &again)
        .unwrap();
    assert_eq!(
        store
            .find(APP, "write that see you then send it", fp)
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
            &[step(ActionKind::Click, "Reply", None)],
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
            &[step(ActionKind::Click, "Flag", None)],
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
    let mut gone = step(ActionKind::Click, "Reply", None);
    gone.label = "Reply all".into();
    skills
        .record(
            APP,
            "click flag then click reply",
            fingerprint(&mail()),
            &[step(ActionKind::Click, "Flag", None), gone],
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
            &[step(ActionKind::Click, "Send", None)],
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
            &[step(ActionKind::Click, "Send", None)],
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
        .expect("recorded");
    assert_eq!(skill.steps, vec![step(ActionKind::Click, "Reply", None)]);
}

#[tokio::test(start_paused = true)]
async fn a_typed_step_records_its_words() {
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
        .expect("recorded");
    assert_eq!(
        skill.steps,
        vec![step(ActionKind::Type, "Body", Some("see you"))]
    );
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
            .is_some()
    );
    type_in(&p, "undo that").await;
    idle(&p).await;
    assert!(
        skills
            .find(APP, "write that see you", fingerprint(&mail()))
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
                text: None,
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
            .is_none(),
        "nothing new recorded"
    );
}
