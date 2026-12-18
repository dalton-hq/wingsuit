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
use serde_json::json;
use wingsuit_decide::fake::FakeDecider;
use wingsuit_hands::ElementRef;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::agent::AgentInput;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::compose::compose_into;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::plan;
use wingsuit_pilot::rollback::Scope;
use wingsuit_pilot::spans::segment;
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

/// Fix round 4, Important 2 (b): words typed into a password field are a secret of the run. A
/// plain element that echoes them later (a "show password" twin, a hint) never shows them to
/// the next step's picker.
#[tokio::test(start_paused = true)]
async fn words_typed_into_a_password_field_are_never_read_back_from_another_field() {
    let fake = login_driver();
    let s = step_harness_with(
        fake.clone(),
        Arc::new(Bullets(fake.clone())),
        picker(&[
            rule("focused text field", "Password", "type"),
            rule("continue", "Continue", "click"),
        ]),
        PilotConfig::default(),
    );
    // A lone dictation: its words name no field, so only the secure target makes it secret.
    within(run_step(&s.ctx, &login().info, &type_into(SECRET, SECRET))).await;
    assert_eq!(
        typed(&s.fake),
        vec![("m:6".to_string(), SECRET.to_string())]
    );
    let mut shown = login();
    let mut twin = el(7, "AXTextField", "Shown", r(20.0, 160.0));
    twin.value = Some(SECRET.into());
    // A focused text area whose label is its value: the screen text names the focused element.
    let mut echo = el(9, "AXTextArea", SECRET, r(20.0, 240.0));
    echo.focused = true;
    for e in &mut shown.elements {
        e.focused = false;
    }
    shown
        .elements
        .extend([twin, el(8, "AXButton", "Continue", r(20.0, 200.0)), echo]);
    fake.add_window(shown.clone());
    let click = Intent {
        dictation: None,
        hint: Some(ActionKind::Click),
        ..type_into("click continue", "")
    };
    let out = within(run_step(&s.ctx, &shown.info, &click)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    let sent = format!("{:?}", s.decider.requests());
    assert!(sent.contains("Shown") && !sent.contains(SECRET), "{sent}");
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

/// Fix round 2, Minor 4: the same guard for words said with no command before them, where the
/// step's own text is the password. No trace span or mark, and no training-log row, holds it.
#[tokio::test(start_paused = true)]
async fn a_lone_dictated_password_never_reaches_a_trace() {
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
        picker(&[rule("password", "Password", "type")]),
        cfg,
    );
    let out = within(run_step(&s.ctx, &login().info, &type_into(SECRET, SECRET))).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(
        typed(&s.fake),
        vec![("m:6".to_string(), SECRET.to_string())]
    );
    let spans = s.sink.spans();
    assert!(!spans.is_empty(), "the step was traced");
    for span in spans {
        let all = format!("{span:?}");
        assert!(!all.contains(SECRET), "{}: {all}", span.name);
    }
    let rows = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!rows.contains(SECRET), "{rows}");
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

/// Fix round 4, Important 2: Compose is told what a field already holds, but never the value
/// of a field whose name names a secret (a), nor one that holds a secret typed earlier in the
/// run (b).
#[tokio::test(start_paused = true)]
async fn compose_is_never_told_a_hidden_value() {
    for (label, value, typed_before) in [
        ("Security code", "123", None),
        ("Enter code", "5566", Some("5566")),
    ] {
        let cloud = Arc::new(DeltaLlm::new(vec![script(&["Hello"])]));
        let local = Arc::new(DeltaLlm::default());
        let mut snap = login();
        let mut field = el(9, "AXTextField", label, r(20.0, 240.0));
        field.value = Some(value.into());
        snap.elements.push(field);
        let fake = Arc::new(FakeDriver::default());
        fake.add_window(snap.clone());
        let s = llm_step_harness(
            fake.clone(),
            picker(&[rule("code field", label, "type")]),
            PilotConfig::default(),
            Some(llm_router(cloud.clone(), local.clone(), true)),
            None,
        );
        if let Some(t) = typed_before {
            s.ctx.typed_secret(t);
        }
        let intent = Intent {
            dictation: None,
            ..type_into("write a note in the code field", "")
        };
        let _ = within(run_step(&s.ctx, &snap.info, &intent)).await;
        let sent = format!("{:?}", cloud.requests());
        assert!(sent.contains(label), "{label}: compose was asked: {sent}");
        assert!(!sent.contains(value), "{label}: {sent}");
    }
}

// ---------------------------------------------------------------- words before the field is known

/// Every request a recording client got, as text.
fn sent(llm: &FakeLlm) -> String {
    format!("{:?}", llm.requests())
}

/// Fix round 2, Important 2, part a: a request the rules leave as one task, with two command
/// verbs, would go whole to the Plan role for a split. One that names a secret field never
/// does, as whole words in any case: the rule split stands.
#[test]
fn a_request_naming_a_secret_field_is_never_split_by_the_llm() {
    let one = |t: &str| plan::split(&segment(t));
    for text in [
        "set the password to hunter2 before you click continue",
        "set the Passcode to 1234 before you save",
        "set the passphrase to horse battery before you save",
        "set my PIN to 4321 before you save",
        "fill in the security code 123 before you send it",
        "set the CVV to 123 before you save",
        "set the cvc to 123 before you save",
    ] {
        assert!(!plan::needs_llm_split(&one(text), text), "{text}");
    }
    // Whole words only: a pinned note or a passwordless sign-in is no secret field.
    for text in [
        "save the pinned note before you send it",
        "save the passwords list before you send it",
        "set security to high before you save",
    ] {
        assert!(plan::needs_llm_split(&one(text), text), "{text}");
    }
}

/// Part a through the pilot, with cloud consent: the password in a two-verb request never
/// reaches a model. The brief's own sentence ("sign in by typing … and click continue") is
/// split by the rules into words said with no command before them, which is part b.
#[tokio::test(start_paused = true)]
async fn a_password_said_before_its_field_never_reaches_a_model() {
    for text in [
        "set the password to hunter2 before you click continue",
        "sign in by typing hunter2 in the password and click continue",
    ] {
        let split = json!({"steps": [
            {"app": null, "instruction": "set the password to hunter2"},
            {"app": null, "instruction": "click continue"}
        ]});
        let cloud = Arc::new(FakeLlm::new(vec![end_turn(&split.to_string())]));
        let local = Arc::new(FakeLlm::new(vec![]));
        let (_tx, rx) = tokio::sync::watch::channel(llm_router(cloud.clone(), local.clone(), true));
        let cfg = PilotConfig {
            headless: true,
            ..PilotConfig::default()
        };
        let p = llm_pilot_harness(
            login_driver(),
            picker(&[rule("password", "Password", "type")]),
            cfg,
            rx,
        );
        type_in(&p, text).await;
        idle(&p).await;
        assert!(!sent(&cloud).contains(SECRET), "{text}: {}", sent(&cloud));
        assert!(!sent(&local).contains(SECRET), "{text}: {}", sent(&local));
    }
}

/// Part b: words said with no command before them are the step's own text, and they may be a
/// password for a field not yet known. An unsure pick still asks the Plan role, by role and
/// position only: neither that request nor the picker's holds the words.
#[tokio::test(start_paused = true)]
async fn a_lone_dictation_is_picked_without_its_words() {
    let cloud = Arc::new(FakeLlm::new(vec![end_turn(r#"{"n": 1}"#)]));
    let local = Arc::new(FakeLlm::new(vec![]));
    let cfg = PilotConfig {
        headless: true,
        ..PilotConfig::default()
    };
    let s = llm_step_harness(
        login_driver(),
        unsure_picker(&[rule("password", "Password", "type")], 0.3),
        cfg,
        Some(llm_router(cloud.clone(), local.clone(), true)),
        None,
    );
    within(run_step(&s.ctx, &login().info, &type_into(SECRET, SECRET))).await;
    assert_eq!(
        cloud.requests().len(),
        1,
        "the unsure pick asked the Plan role"
    );
    assert!(!sent(&cloud).contains(SECRET), "{}", sent(&cloud));
    assert!(!sent(&local).contains(SECRET), "{}", sent(&local));
    let picker = format!("{:?}", s.decider.requests());
    assert!(!picker.contains(SECRET), "{picker}");
}

/// Part b, deep think: the lone dictation's words do not land, the step is stuck, and the Deep
/// role is asked what to try. That request never holds the words either.
#[tokio::test(start_paused = true)]
async fn a_lone_dictation_never_reaches_deep_think() {
    let cloud = Arc::new(FakeLlm::new(vec![]));
    let local = Arc::new(FakeLlm::new(vec![]));
    let cfg = PilotConfig {
        headless: true,
        capture_only_leased: false,
        ..PilotConfig::default()
    };
    let fake = mail_driver();
    let mut s = step_harness_with(
        fake.clone(),
        Arc::new(Deaf(fake.clone())),
        picker(&[rule("Body", "Body", "type")]),
        cfg,
    );
    Arc::get_mut(&mut s.ctx).unwrap().llm = Some(llm_router(cloud.clone(), local.clone(), true));
    within(run_step(&s.ctx, &mail_win(), &type_into(SECRET, SECRET))).await;
    assert!(!cloud.requests().is_empty(), "deep think was asked");
    assert!(!sent(&cloud).contains(SECRET), "{}", sent(&cloud));
    assert!(!sent(&local).contains(SECRET), "{}", sent(&local));
}

/// Fix round 4, Important 2 (b), deep think: a field that holds a secret typed earlier in the
/// run never shows it in the lines or the "did not do it" text the Deep role gets.
#[tokio::test(start_paused = true)]
async fn deep_think_never_reads_back_a_secret_typed_earlier() {
    const CODE_TYPED: &str = "5566";
    let cloud = Arc::new(FakeLlm::new(vec![]));
    let local = Arc::new(FakeLlm::new(vec![]));
    let cfg = PilotConfig {
        headless: true,
        capture_only_leased: false,
        ..PilotConfig::default()
    };
    let mut snap = mail();
    let mut code = el(9, "AXTextField", "Enter code", r(20.0, 240.0));
    code.value = Some(CODE_TYPED.into());
    snap.elements.push(code);
    let fake = Arc::new(FakeDriver::default());
    fake.add_window(snap.clone());
    let mut s = step_harness_with(
        fake.clone(),
        Arc::new(Deaf(fake.clone())),
        picker(&[rule("Body", "Body", "type")]),
        cfg,
    );
    Arc::get_mut(&mut s.ctx).unwrap().llm = Some(llm_router(cloud.clone(), local.clone(), true));
    s.ctx.typed_secret(CODE_TYPED);
    within(run_step(
        &s.ctx,
        &snap.info,
        &type_into("type hello in the Body", "hello"),
    ))
    .await;
    assert!(!cloud.requests().is_empty(), "deep think was asked");
    assert!(sent(&cloud).contains("Enter code"), "{}", sent(&cloud));
    assert!(!sent(&cloud).contains(CODE_TYPED), "{}", sent(&cloud));
    assert!(!sent(&local).contains(CODE_TYPED), "{}", sent(&local));
}

// ---------------------------------------------------------------- a password inside a command

const PIN: &str = "4321";
const CODE: &str = "123";

/// A sign-in form: the secure password field; plain PIN, security code and passcode fields (a
/// web form's PIN or CVC box is often no secure field); a plain "Enter code" field whose name
/// names no secret; and Continue and Pay buttons.
fn form() -> WindowSnapshot {
    let mut m = login();
    // Empty and readable: what is typed into them reads back, so the step verifies, and the
    // next step's snapshot holds it.
    let plain = |idx: u32, label: &str, y: f64| {
        let mut e = el(idx, "AXTextField", label, r(20.0, y));
        e.value = Some(String::new());
        e
    };
    m.elements.extend([
        el(7, "AXButton", "Continue", r(20.0, 160.0)),
        el(8, "AXButton", "Pay", r(120.0, 160.0)),
        plain(9, "PIN", 240.0),
        plain(10, "Security code", 280.0),
        plain(11, "Passcode", 320.0),
        plain(12, "Enter code", 360.0),
    ]);
    m
}

fn form_rules() -> Vec<Rule> {
    vec![
        rule("PIN field", "PIN", "type"),
        rule("security code field", "Security code", "type"),
        rule("passcode field", "Passcode", "type"),
        rule("verification code field", "Enter code", "type"),
        rule("password field", "Password", "type"),
        rule("continue", "Continue", "click"),
        rule("pay", "Pay", "click"),
    ]
}

/// Everything a request leaves behind: what the picker, the Plan and Deep roles (cloud and
/// local), the trace, the training log and the skills database got.
struct Seen {
    p: P,
    cloud: Arc<FakeLlm>,
    local: Arc<FakeLlm>,
    log: std::path::PathBuf,
    dir: tempfile::TempDir,
}

impl Seen {
    fn all(&self) -> Vec<(&'static str, String)> {
        let raw = std::fs::read(self.dir.path().join("skills.db")).unwrap_or_default();
        vec![
            ("picker", format!("{:?}", self.p.decider.requests())),
            ("cloud", sent(&self.cloud)),
            ("local", sent(&self.local)),
            ("trace", format!("{:?}", self.p.sink.spans())),
            (
                "training log",
                std::fs::read_to_string(&self.log).unwrap_or_default(),
            ),
            ("skills", String::from_utf8_lossy(&raw).into_owned()),
        ]
    }

    /// `secret` is in none of them, as a whole token ("123" is not in a timestamp).
    fn never(&self, said: &str, secret: &str) {
        for (path, got) in self.all() {
            let found = got
                .split(|c: char| !c.is_alphanumeric())
                .any(|t| t == secret);
            assert!(!found, "{said}: {secret} reached the {path}: {got}");
        }
    }
}

/// A pilot over [`form`] with cloud consent (an unsure pick asks the Plan role), the training
/// log, the skills store and a trace.
fn form_pilot(decider: FakeDecider, cfg: PilotConfig) -> Seen {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("training.jsonl");
    let cfg = PilotConfig {
        training_log: Some(log.clone()),
        ..cfg
    };
    let fake = Arc::new(FakeDriver::default());
    fake.add_window(form());
    let cloud = Arc::new(FakeLlm::new(vec![]));
    let local = Arc::new(FakeLlm::new(vec![]));
    let (tx, rx) = tokio::sync::watch::channel(llm_router(cloud.clone(), local.clone(), true));
    std::mem::forget(tx);
    let p = llm_pilot_harness_with(
        fake.clone(),
        Arc::new(Bullets(fake.clone())),
        decider,
        cfg,
        rx,
        Some(store(&dir)),
    );
    Seen {
        p,
        cloud,
        local,
        log,
        dir,
    }
}

/// Fix round 3, Important 1: a value said for a secret field inside a command is taken out of
/// its words. It is typed once into the field and reaches no picker or model request (cloud or
/// local), trace, training-log row or skill. The secret task logs no row and the request is
/// never learned, even when the field is no secure one.
#[tokio::test(start_paused = true)]
async fn a_secret_inside_a_command_reaches_nothing_but_its_field() {
    for (said, secret, field) in [
        (
            "set the password to hunter2 before you click continue",
            SECRET,
            "m:6",
        ),
        ("set my PIN to 4321", PIN, "m:9"),
        ("fill in the security code 123 then click pay", CODE, "m:10"),
        ("type hunter2 into the password field", SECRET, "m:6"),
        ("my passcode is 4321", PIN, "m:11"),
        // Fix round 4, Important 1: a value said right after the noun, by any entering verb.
        ("set password hunter2", SECRET, "m:6"),
        ("set the password hunter2", SECRET, "m:6"),
        ("fill the password hunter2", SECRET, "m:6"),
        ("update my PIN 4321", PIN, "m:9"),
        ("type into the PIN field 4321", PIN, "m:9"),
        // Minor 1: trailing politeness is no part of the value.
        ("set the password to hunter2, please", SECRET, "m:6"),
    ] {
        for unsure in [false, true] {
            let decider = if unsure {
                unsure_picker(&form_rules(), 0.3)
            } else {
                picker(&form_rules())
            };
            let cfg = PilotConfig {
                headless: true,
                ..PilotConfig::default()
            };
            let s = form_pilot(decider, cfg);
            type_in(&s.p, said).await;
            idle(&s.p).await;
            s.never(said, secret);
            if !unsure {
                assert_eq!(
                    typed(&s.p.fake),
                    vec![(field.to_string(), secret.to_string())],
                    "{said}"
                );
                let skills = s.p.skills.as_ref().unwrap();
                assert!(
                    !skills.has("com.apple.mail", said).unwrap(),
                    "{said}: learned"
                );
                let rows = std::fs::read_to_string(&s.log).unwrap_or_default();
                assert!(!rows.contains("type into the"), "{said}: {rows}");
            }
        }
    }
}

/// Fix round 4, Important 2: a secret typed into a plain field is never read back on the next
/// step, to the picker, a model, the trace or the training log: (a) when the field's name
/// names a secret ("Security code"), and (b) when it does not ("Enter code") but its value is
/// the secret typed earlier in the run.
#[tokio::test(start_paused = true)]
async fn a_secret_typed_into_a_plain_field_is_never_read_back_on_the_next_step() {
    for (said, secret, field, next) in [
        (
            "fill in the security code 123 then click continue",
            CODE,
            "m:10",
            "m:7",
        ),
        (
            "fill in the verification code 5566 then click continue",
            "5566",
            "m:12",
            "m:7",
        ),
    ] {
        for unsure in [false, true] {
            let decider = if unsure {
                unsure_picker(&form_rules(), 0.3)
            } else {
                picker(&form_rules())
            };
            let cfg = PilotConfig {
                headless: true,
                ..PilotConfig::default()
            };
            let s = form_pilot(decider, cfg);
            type_in(&s.p, said).await;
            idle(&s.p).await;
            s.never(said, secret);
            if !unsure {
                assert_eq!(
                    typed(&s.p.fake),
                    vec![(field.to_string(), secret.to_string())],
                    "{said}"
                );
                assert_eq!(clicks(&s.p.fake), vec![next.to_string()], "{said}");
                // The next step did log its row: with the value hidden, not left out.
                let rows = std::fs::read_to_string(&s.log).unwrap_or_default();
                assert!(rows.contains("(hidden)"), "{said}: {rows}");
            }
        }
    }
}

/// The same in Always mode, said aloud: the "for me?" gate gets the request without the value,
/// and nothing of it fires mid-sentence.
#[tokio::test(start_paused = true)]
async fn a_secret_inside_a_command_never_reaches_the_quick_gate() {
    let cfg = PilotConfig {
        listen_mode: wingsuit_pilot::config::ListenMode::Always,
        ..PilotConfig::default()
    };
    let s = form_pilot(picker(&form_rules()), cfg);
    let said = "set my PIN to 4321";
    for words in ["set my PIN", "set my PIN to", "set my PIN to 43", said] {
        send(
            &s.p,
            PilotEvent::Partial {
                utterance: 1,
                text: words.into(),
                t_ns: now_ns(),
            },
        )
        .await;
        tokio::task::yield_now().await;
    }
    send(
        &s.p,
        PilotEvent::Final {
            utterance: 1,
            text: said.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    send(
        &s.p,
        PilotEvent::TurnEnd {
            t_ns: now_ns(),
            forced: false,
        },
    )
    .await;
    idle(&s.p).await;
    s.never(said, PIN);
    assert_eq!(typed(&s.p.fake), vec![("m:9".to_string(), PIN.to_string())]);
}

/// A value for a secret field that no rule can take out, written (`wingsuit do`): the request
/// never runs, no model sees it, and it ends `Blocked` as a private request, as in the Ask
/// panel. Spoken, the bar says to say the password alone (below).
#[tokio::test(start_paused = true)]
async fn a_secret_no_rule_takes_out_fails_closed() {
    let said = "use hunter2 as the password, hmm, the other one";
    let s = form_pilot(picker(&form_rules()), PilotConfig::default());
    type_task(&s.p, "t1", said, None).await;
    idle(&s.p).await;
    s.never(said, SECRET);
    assert!(s.p.decider.requests().is_empty(), "the picker was asked");
    assert!(typed(&s.p.fake).is_empty() && clicks(&s.p.fake).is_empty());
    let outcomes = task_outcomes(&s.p, "t1");
    const PRIVATE: &str = "Please ask without including private values.";
    assert_eq!(
        outcomes.last().map(|(_, o)| o.clone()),
        Some(StepOutcome::Blocked(PRIVATE.to_string())),
        "{outcomes:?}"
    );
    assert!(!format!("{outcomes:?}").contains(SECRET), "{outcomes:?}");
    let bars = format!("{:?}", bars(&s.p.ui));
    assert!(bars.contains(PRIVATE), "{bars}");
    assert_eq!(
        wingsuit_pilot::copy::SAY_SECRET_ALONE,
        "Click the password field first, then say just the password."
    );
}

/// A plain reference to a secret field, with no value, still runs and clicks it.
#[tokio::test(start_paused = true)]
async fn clicking_the_password_field_still_works() {
    let s = form_pilot(
        picker(&[rule("password", "Password", "click")]),
        PilotConfig::default(),
    );
    type_in(&s.p, "click the password field").await;
    idle(&s.p).await;
    assert_eq!(clicks(&s.p.fake), vec!["m:6".to_string()]);
}

// ---------------------------------------------------------------- the quick gate

/// Fix round 3, Minor 1: in Always mode, words said with no command before them while a
/// password field has the focus go to the "for me?" gate blank. They are still typed into it.
#[tokio::test(start_paused = true)]
async fn a_lone_dictation_into_a_focused_password_field_never_reaches_the_gate() {
    let mut snap = form();
    for e in &mut snap.elements {
        e.focused = e.label == "Password";
    }
    let fake = Arc::new(FakeDriver::default());
    fake.add_window(snap);
    let cfg = PilotConfig {
        listen_mode: wingsuit_pilot::config::ListenMode::Always,
        ..PilotConfig::default()
    };
    let p = pilot_harness_with(
        fake.clone(),
        Arc::new(Bullets(fake.clone())),
        picker(&[rule("password", "Password", "type")]),
        cfg,
        None,
    );
    say(&p, 1, SECRET).await;
    idle(&p).await;
    let sent = format!("{:?}", p.decider.requests());
    assert!(
        p.decider
            .requests()
            .iter()
            .any(|r| r.questions.contains_key("for_me")),
        "the gate was asked"
    );
    assert!(!sent.contains(SECRET), "{sent}");
    assert_eq!(
        typed(&p.fake),
        vec![("m:6".to_string(), SECRET.to_string())]
    );
}

/// Fix round 3, Minor 3: a how-to question whose quick failed is a command, not words to type:
/// nothing is typed into the focused field.
#[tokio::test(start_paused = true)]
async fn a_how_to_question_whose_quick_failed_types_nothing() {
    let p = pilot_harness(
        mail_driver(),
        false,
        // Told only "type into the focused text field", the picker would type into the body.
        quick_down(
            "how do I reply?",
            &[
                rule("reply", "Reply", "click"),
                rule("focused text field", "Body", "type"),
            ],
        ),
        PilotConfig::default(),
        None,
    );
    type_in(&p, "how do I reply?").await;
    idle(&p).await;
    assert!(typed(&p.fake).is_empty(), "{:?}", typed(&p.fake));
    let sent = format!("{:?}", p.decider.requests());
    assert!(!sent.contains("type into the focused text field"), "{sent}");
}

/// Said aloud, a held command never fires mid-sentence: nothing is clicked, even the field it
/// names, and no request holds the words.
#[tokio::test(start_paused = true)]
async fn a_held_secret_never_fires_mid_sentence() {
    // No verb of entering: held. (Round 3 used "set my new password to hunter2", which round 4
    // takes out by the verb "set".)
    let said = "log in with my password hunter2";
    let s = form_pilot(
        picker(&[rule("password", "Password", "click")]),
        PilotConfig::default(),
    );
    for _ in 0..3 {
        send(
            &s.p,
            PilotEvent::Partial {
                utterance: 1,
                text: said.into(),
                t_ns: now_ns(),
            },
        )
        .await;
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    send(
        &s.p,
        PilotEvent::Final {
            utterance: 1,
            text: said.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    send(
        &s.p,
        PilotEvent::TurnEnd {
            t_ns: now_ns(),
            forced: false,
        },
    )
    .await;
    idle(&s.p).await;
    s.never(said, SECRET);
    assert!(clicks(&s.p.fake).is_empty(), "{:?}", clicks(&s.p.fake));
    assert!(typed(&s.p.fake).is_empty());
    let bars = format!("{:?}", bars(&s.p.ui));
    assert!(
        bars.contains(wingsuit_pilot::copy::SAY_SECRET_ALONE),
        "{bars}"
    );
}

// ---------------------------------------------------------------- the Stuck card's label

/// Fix round 3, Minor 2: deep think's answer for a lone dictation (or a secret task) is gone
/// on the next attempt (`Halt::Lost`), so the Stuck card has no element to name. It names
/// "that field", never the step's words, which may be a password: not on the card's
/// `stuck.shown` mark, the bar or the outcome.
#[tokio::test(start_paused = true)]
async fn a_lost_secret_step_never_labels_the_stuck_card_with_its_words() {
    for text in [SECRET, "type into the password field"] {
        let cloud = Arc::new(FakeLlm::new(vec![end_turn(r#"{"n": 2}"#)]));
        let local = Arc::new(FakeLlm::new(vec![]));
        let cfg = PilotConfig {
            headless: true,
            capture_only_leased: false,
            ..PilotConfig::default()
        };
        let fake = mail_driver();
        let mut s = step_harness_with(
            fake.clone(),
            Arc::new(Vanishing {
                deaf: Deaf(fake.clone()),
                keep: "Body",
                captured: std::sync::Mutex::new(false),
            }),
            picker(&[rule("Body", "Body", "type")]),
            cfg,
        );
        Arc::get_mut(&mut s.ctx).unwrap().llm =
            Some(llm_router(cloud.clone(), local.clone(), true));
        let out = within(run_step(&s.ctx, &mail_win(), &type_into(text, SECRET))).await;
        assert!(
            !marks_named(&s.sink, "stuck.deep_think").is_empty(),
            "{text}: deep think answered"
        );
        let shown = marks_named(&s.sink, "stuck.shown");
        assert!(
            format!("{shown:?}").contains(wingsuit_pilot::copy::THAT_FIELD),
            "{text}: {shown:?}"
        );
        for span in s.sink.spans() {
            let all = format!("{span:?}");
            assert!(!all.contains(SECRET), "{text}: {}: {all}", span.name);
        }
        assert!(!format!("{out:?}").contains(SECRET), "{text}: {out:?}");
        let bars = format!("{:?}", bars(&s.ui));
        assert!(!bars.contains(SECRET), "{text}: {bars}");
    }
}
