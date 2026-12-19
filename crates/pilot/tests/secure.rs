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
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_proto::screen::{Element, WindowSnapshot};

const SECRET: &str = "hunter2";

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

// ---------------------------------------------------------------- words before the field is known

/// Every request a recording client got, as text.
fn sent(llm: &FakeLlm) -> String {
    format!("{:?}", llm.requests())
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

// ---------------------------------------------------------------- a password inside a command

// ---------------------------------------------------------------- the quick gate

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

// ---------------------------------------------------------------- the Stuck card's label
