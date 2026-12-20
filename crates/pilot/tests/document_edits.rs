//! Local changes to short plain text documents. No desktop, filesystem fixture or model.
mod common;

use common::*;
use std::sync::Arc;
use wingsuit_hands::Effect;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::{LlmError, LlmResponse};
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::drive::{DriveEnd, Goal, NoHost, drive};
use wingsuit_proto::screen::{WindowInfo, WindowSnapshot};

fn doc(title: &str, body: &str) -> WindowSnapshot {
    let mut text = el(1, "AXTextArea", "First Text View", r(50., 100.));
    text.value = Some(body.into());
    WindowSnapshot {
        info: info(MAIL, "TextEdit", "com.apple.TextEdit", title, false),
        elements: vec![text],
        t_ns: 1,
    }
}

fn harness(snap: WindowSnapshot, cfg: PilotConfig) -> (S, WindowInfo, Arc<FakeLlm>) {
    replying(snap, cfg, vec![])
}

/// The harness, with a model that gives `replies` in turn.
fn replying(
    snap: WindowSnapshot,
    cfg: PilotConfig,
    replies: Vec<Result<LlmResponse, LlmError>>,
) -> (S, WindowInfo, Arc<FakeLlm>) {
    let fake = Arc::new(FakeDriver::default());
    let llm = Arc::new(FakeLlm::new(replies));
    let win = snap.info.clone();
    fake.add_window(snap);
    fake.set_key_effect(win.win, "cmd+s", Effect::Confirmed);
    let router = llm_router(llm.clone(), llm.clone(), false);
    let h = llm_step_harness(fake, picker(&[]), cfg, Some(router), None);
    h.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.ctx.name, win.win)
        .unwrap();
    (h, win, llm)
}

fn goal(text: &str) -> Goal {
    Goal {
        utterance: 1,
        text: text.into(),
        whole: None,
        others: Vec::new(),
    }
}

#[tokio::test(start_paused = true)]
async fn never_replace_rich_text_secrets_ambiguous_targets_or_mismatched_documents() {
    let mut secure = doc("colors.txt", "red");
    secure.elements[0].secure = true;
    let mut two = doc("colors.txt", "red");
    two.elements
        .push(el(2, "AXTextArea", "Another", r(90., 90.)));
    for snap in [
        secure,
        two,
        doc("colors.rtf", "red"),
        doc("other.txt", "red"),
        doc("colors.txt", "red…"),
    ] {
        let (s, win, _) = harness(snap, PilotConfig::default());
        let task = goal("in the colors doc replace red with blue and save");
        let out = drive(&s.ctx, &win, &task, &NoHost).await;
        assert!(!matches!(out.end, DriveEnd::Done { .. }));
        assert!(set_values(&s.fake).is_empty());
        assert!(pressed(&s.fake).is_empty());
    }
}
