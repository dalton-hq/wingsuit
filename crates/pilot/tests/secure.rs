//! Password fields. macOS reports one as `AXTextField` (subrole `AXSecureTextField`), and the
//! driver marks it `secure`. A secure field reads back bullets, so the check never mistakes them
//! for a failure and the password is typed exactly once; "undo that" never writes into it; and
//! what is typed into it never leaves the field: not the training log, the skills store, a
//! trace, the undo log, the picker or a language model.
//!
//! Hermetic: `FakeDriver` (behind a driver that reads secure values back as bullets),
//! `FakeDecider`, `DeltaLlm`, on paused time.

mod common;

use std::sync::Arc;

use common::*;
use wingsuit_hands::ElementRef;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_pilot::agent::AgentInput;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::compose::compose_into;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::rollback::Scope;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::Mark;
use wingsuit_proto::screen::{ActionKind, Element, WindowSnapshot};

const SECRET: &str = "hunter2";
const ASKED: &str = "write in the password that hunter2";

/// A web login's password field: role `AXTextField`, marked secure, already holding "ab".
fn password() -> Element {
    let mut pw = el(6, "AXTextField", "Password", r(20.0, 120.0));
    pw.secure = true;
    pw.value = Some("ab".into());
    pw
}

fn login() -> WindowSnapshot {
    let mut m = mail();
    m.elements.push(password());
    m
}

fn login_driver() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    d.add_window(login());
    d
}

fn type_into(text: &str, words: &str) -> Intent {
    Intent {
        utterance: 1,
        text: text.into(),
        hint: Some(ActionKind::Type),
        dictation: Some(words.into()),
        keys: None,
        phase: Phase::EndOfTurn,
    }
}

/// The step, which must never wait on a card.
async fn within<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(30), f)
        .await
        .expect("never waits on a card")
}

fn step(fake: &Arc<FakeDriver>) -> S {
    step_harness_with(
        fake.clone(),
        Arc::new(Bullets(fake.clone())),
        picker(&[rule("password", "Password", "type")]),
        PilotConfig::default(),
    )
}

/// T35 re-review Important 1: an `AXTextField` password field that reads back bullets is typed
/// into exactly once. The bullets are no failed check, so there is no retry and no Stuck card.
#[tokio::test(start_paused = true)]
async fn a_password_field_that_reads_back_bullets_is_typed_once() {
    let fake = login_driver();
    let s = step(&fake);
    let out = within(run_step(&s.ctx, &login().info, &type_into(ASKED, SECRET))).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(
        typed(&s.fake),
        vec![("m:6".to_string(), SECRET.to_string())]
    );
    assert!(stucks(&s.ui).is_empty());
}

/// "undo that" after typing into a password field writes nothing into it (never bullets): the
/// step was logged as something that cannot be put back.
#[tokio::test(start_paused = true)]
async fn undo_writes_nothing_into_a_secure_field() {
    let fake = login_driver();
    let s = step(&fake);
    within(run_step(&s.ctx, &login().info, &type_into(ASKED, SECRET))).await;
    let report = s
        .ctx
        .undo
        .lock()
        .await
        .rollback(&s.ctx, Scope::LastStep)
        .await;
    assert!(set_values(&s.fake).is_empty(), "{:?}", set_values(&s.fake));
    assert_eq!(report.undone, 0);
    assert_eq!(report.not_undone, vec!["Password".to_string()]);
}

fn pilot(fake: &Arc<FakeDriver>, cfg: PilotConfig, dir: &tempfile::TempDir) -> P {
    pilot_harness_with(
        fake.clone(),
        Arc::new(Bullets(fake.clone())),
        picker(&[rule("password", "Password", "type")]),
        cfg,
        Some(store(dir)),
    )
}

/// The opt-in training log never holds the password. Words said with no command before them
/// are their own task, so the step's text is the password itself: that step logs no row.
#[tokio::test(start_paused = true)]
async fn a_password_never_reaches_the_training_log() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("training.jsonl");
    let cfg = PilotConfig {
        training_log: Some(log.clone()),
        ..PilotConfig::default()
    };
    let fake = login_driver();
    let s = step_harness_with(
        fake.clone(),
        Arc::new(Bullets(fake.clone())),
        picker(&[rule(SECRET, "Password", "type")]),
        cfg,
    );
    let out = within(run_step(&s.ctx, &login().info, &type_into(SECRET, SECRET))).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(typed(&s.fake).len(), 1);
    let rows = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!rows.contains(SECRET), "{rows}");
}

/// A request that typed a password is never stored as a skill: its words hold the password,
/// and a replay would type it again.
#[tokio::test(start_paused = true)]
async fn a_request_that_typed_a_password_is_never_learned() {
    let dir = tempfile::tempdir().unwrap();
    let fake = login_driver();
    let p = pilot(&fake, PilotConfig::default(), &dir);
    type_in(&p, ASKED).await;
    idle(&p).await;
    assert_eq!(typed(&p.fake).len(), 1);
    let skills = p.skills.as_ref().unwrap();
    assert!(!skills.has("com.apple.mail", ASKED).unwrap(), "learned");
    let raw = std::fs::read(dir.path().join("skills.db")).unwrap();
    assert!(
        !raw.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()),
        "the password is in the skills database"
    );
}

/// No trace span or mark of the request carries the password.
#[tokio::test(start_paused = true)]
async fn a_password_never_reaches_a_trace() {
    let dir = tempfile::tempdir().unwrap();
    let fake = login_driver();
    let p = pilot(&fake, PilotConfig::default(), &dir);
    type_in(&p, ASKED).await;
    idle(&p).await;
    assert_eq!(typed(&p.fake).len(), 1);
    for span in p.sink.spans() {
        let attrs = span.attrs.to_string();
        assert!(!attrs.contains(SECRET), "{}: {attrs}", span.name);
    }
}

/// The words after a mid-sentence click into a password field go in through the pilot's own
/// typing path: "undo that" writes nothing into the field there either.
#[tokio::test(start_paused = true)]
async fn words_after_a_fire_into_a_password_field_are_never_undone_into_it() {
    let dir = tempfile::tempdir().unwrap();
    let fake = login_driver();
    let p = pilot_harness_with(
        fake.clone(),
        Arc::new(Bullets(fake.clone())),
        picker(&[rule("password", "Password", "click")]),
        PilotConfig::default(),
        Some(store(&dir)),
    );
    for _ in 0..2 {
        send(
            &p,
            PilotEvent::Partial {
                utterance: 1,
                text: "write in the password".into(),
                t_ns: now_ns(),
            },
        )
        .await;
        tokio::task::yield_now().await;
    }
    until(|| clicks(&p.fake) == vec!["m:6".to_string()]).await;
    send(
        &p,
        PilotEvent::Final {
            utterance: 1,
            text: ASKED.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    send(
        &p,
        PilotEvent::TurnEnd {
            t_ns: now_ns(),
            forced: false,
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(
        typed(&p.fake),
        vec![("m:6".to_string(), SECRET.to_string())]
    );
    type_in(&p, "undo that").await;
    idle(&p).await;
    assert!(set_values(&p.fake).is_empty(), "{:?}", set_values(&p.fake));
}

/// The picker gets the password field as a candidate ("click the password field" still
/// works), but never its value, even when the app exposes one.
#[tokio::test(start_paused = true)]
async fn a_secure_fields_value_never_reaches_the_picker() {
    let fake = login_driver();
    // An app that exposes the plain value: it still goes nowhere.
    let s = step_harness(
        fake.clone(),
        false,
        picker(&[rule("password", "Password", "click")]),
        PilotConfig::default(),
    );
    let intent = Intent {
        dictation: None,
        hint: Some(ActionKind::Click),
        ..type_into("click the password field", "")
    };
    let out = run_step(&s.ctx, &login().info, &intent).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(clicks(&s.fake), vec!["m:6".to_string()]);
    let sent = format!("{:?}", s.decider.requests());
    assert!(sent.contains("Password"), "still a candidate");
    assert!(!sent.contains("= \\\"ab\\\""), "{sent}");
}

/// Composed text never goes into a password field: compose asks instead, and no model sees
/// the field or its value.
#[tokio::test(start_paused = true)]
async fn compose_never_writes_into_a_secure_field() {
    let cloud = Arc::new(DeltaLlm::new(vec![script(&["Hello", " there"])]));
    let local = Arc::new(DeltaLlm::default());
    let fake = login_driver();
    let s = llm_step_harness(
        fake.clone(),
        picker(&[rule("password", "Password", "type")]),
        PilotConfig::default(),
        Some(llm_router(cloud.clone(), local.clone(), true)),
        None,
    );
    let intent = Intent {
        dictation: None,
        ..type_into("write a note in the password field", "")
    };
    let skip = async {
        until(|| {
            s.ui.rec
                .marks()
                .iter()
                .any(|m| matches!(m, Mark::Badges { .. }))
        })
        .await;
        s.tx.send(AgentInput::Skip).await.unwrap();
    };
    let win = login().info;
    let (out, ()) = tokio::join!(run_step(&s.ctx, &win, &intent), skip);
    assert_eq!(out, StepOutcome::Asked { answered: false });
    assert!(typed(&s.fake).is_empty());
    assert!(cloud.requests().is_empty() && local.requests().is_empty());

    // Called directly, compose refuses it too.
    let pw = ElementRef::from_element(MAIL, &password());
    let res = compose_into(&s.ctx, &pw, "write a note", "App: Mail").await;
    assert!(res.is_err(), "{res:?}");
    assert!(typed(&s.fake).is_empty());
    assert!(cloud.requests().is_empty() && local.requests().is_empty());
}
