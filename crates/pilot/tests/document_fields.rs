//! Local answers require a single, unambiguous field in a verified document.
mod common;

use common::*;
use std::sync::Arc;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::drive::{DriveEnd, Goal, NoHost, drive};
use wingsuit_proto::screen::WindowSnapshot;

fn doc(body: &str) -> WindowSnapshot {
    let mut field = el(1, "AXTextArea", "Document", r(10., 40.));
    field.value = Some(body.into());
    WindowSnapshot {
        info: info(
            MAIL,
            "TextEdit",
            "com.apple.TextEdit",
            "order-summary.txt",
            false,
        ),
        elements: vec![field],
        t_ns: 1,
    }
}

async fn ask(snap: WindowSnapshot, question: &str) -> (DriveEnd, usize) {
    ask_with(snap, question, None).await
}

async fn ask_with(
    snap: WindowSnapshot,
    question: &str,
    other: Option<WindowSnapshot>,
) -> (DriveEnd, usize) {
    let fake = Arc::new(FakeDriver::default());
    let win = snap.info.clone();
    fake.add_window(snap);
    if let Some(other) = other {
        fake.add_window(other);
    }
    let llm = Arc::new(FakeLlm::new(vec![]));
    let router = llm_router(llm.clone(), llm.clone(), false);
    let s = llm_step_harness(
        fake,
        picker(&[]),
        PilotConfig::default(),
        Some(router),
        None,
    );
    s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&s.ctx.name, win.win)
        .unwrap();
    s.ctx.typed_secret("do-not-repeat");
    let goal = Goal {
        utterance: 1,
        text: question.into(),
        whole: None,
        others: Vec::new(),
    };
    let out = drive(&s.ctx, &win, &goal, &NoHost).await;
    assert_eq!(out.actions, 0);
    assert_eq!(out.turns, llm.requests().len());
    (out.end, llm.requests().len())
}

#[tokio::test(start_paused = true)]
async fn a_title_prefix_matching_two_documents_falls_through() {
    let mut other = doc("Shipping: $99");
    other.info.win.window_id += 1;
    other.info.title = "order-2024.txt".into();
    let (end, calls) = ask_with(
        doc("Shipping: $50"),
        "how much was shipping in the order doc",
        Some(other),
    )
    .await;
    assert_eq!(calls, 1);
    assert!(!matches!(end, DriveEnd::Done { .. }));
}

#[tokio::test(start_paused = true)]
async fn no_guess_or_partial_answer_when_the_request_or_document_is_ambiguous() {
    let q = "how much was shipping in the order doc";
    let text = "Shipping: $50";
    for (body, request) in [
        ("Shipping: $50\nShipping: $10", q),
        ("Shipping company: $30", q),
        ("Shipping: by sea", q),
        (text, "how much was shipping in the other doc"),
        (
            text,
            "how much was shipping in the order doc and add it to the bill",
        ),
        (text, "what's the total including shipping in the order doc"),
        (text, "how much was shipping and tax in the order doc"),
    ] {
        let (end, calls) = ask(doc(body), request).await;
        assert_eq!(calls, 1, "{body} {request}");
        assert!(!matches!(end, DriveEnd::Done { .. }));
    }
}
