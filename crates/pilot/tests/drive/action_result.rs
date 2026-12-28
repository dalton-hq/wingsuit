//! The turn after a step that changed the window sees the result, with a ring where the click landed.

use super::*;

/// The words that name the ring to the planner.
const RING: &str = "pink ring";

/// The PNGs of one request.
fn pngs(req: &LlmRequest) -> Vec<Vec<u8>> {
    req.messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|part| match part {
            Part::ImagePng(png) => Some(png.clone()),
            Part::Text(_) => None,
        })
        .collect()
}

/// A click on `item` that shows, in a window whose tree says all.
fn settle(item: &'static str) -> Turn {
    Box::new(move |seen: &str| {
        let n = n_of(seen, item);
        turn("Settling", vec![act(json!({"do": "click", "n": n}))], false).to_string()
    })
}

/// The turn after the change sees it, and a wait after that needs no other picture.
#[tokio::test(start_paused = true)]
async fn a_change_is_seen_once_with_a_ring_where_the_click_landed() {
    let llm = ScriptLlm::new(vec![
        settle("Item 1"),
        says(turn("Waiting", vec![act(json!({"do": "wait"}))], false)),
        says(turn("Done", vec![], true)),
    ]);
    let (h, _, win) = ledger_harness(llm.clone(), true);
    drive(&h.s.ctx, &win, &goal("settle the account"), h.host.as_ref()).await;
    let pictures: Vec<_> = llm.requests().iter().map(|(_, r)| pngs(r)).collect();
    let taken: Vec<usize> = pictures.iter().map(Vec::len).collect();
    assert_eq!(taken[..3], [0, 1, 0]);
    assert_ne!(pictures[1][0], grey_png(1600, 1200), "the ring is drawn");
    let told: Vec<bool> = (0..3).map(|i| llm.seen(i).contains(RING)).collect();
    assert_eq!(told, [false, true, false]);
}

/// The audit judges the window as it is, without the ring.
#[tokio::test(start_paused = true)]
async fn the_audit_never_sees_the_ring() {
    let llm = ScriptLlm::new(vec![settle("Item 1"), says(turn("Done", vec![], true))]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"it shows"}"#]);
    let (h, _, win) = ledger_harness(llm.clone(), true);
    drive(&h.s.ctx, &win, &goal("settle the account"), h.host.as_ref()).await;
    let audits = llm.audits();
    assert_eq!(pngs(&audits[0]), [grey_png(1600, 1200)]);
}

/// A planner on this Mac reads text, so it gets no picture.
#[tokio::test(start_paused = true)]
async fn on_this_mac_a_change_sends_no_picture() {
    let llm = ScriptLlm::new(vec![settle("Item 1"), says(turn("Done", vec![], true))]);
    let (h, _, win) = ledger_harness(llm.clone(), false);
    drive(&h.s.ctx, &win, &goal("settle the account"), h.host.as_ref()).await;
    assert!(llm.requests().iter().all(|(_, r)| pngs(r).is_empty()));
}
