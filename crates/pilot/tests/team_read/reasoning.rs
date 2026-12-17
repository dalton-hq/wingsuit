//! Answers assembled from verified document figures and a separately
//! authorized final launch. The foreground holds unrelated private data.
use super::*;

const TRIP: &str = "I’m organizing the afternoon visit. Read exhibit.txt and options.txt. What's the latest route I can take and how many minutes will I have left?";
const LOAD: &str = "How many whole boxes can we fill from supply.txt after the reserve? Tell me the remainder. Bring up Calendar too so I can book the delivery.";
const OK: &str = r#"{"verdict":"verified","reason":"All constraints checked"}"#;
const ROUTE: &str =
    r#"{"steps":["v1 - v4","c1 - v2"],"answer":"Indigo leaves at {v3} with {c2} minutes left."}"#;
const BOXES: &str =
    r#"{"steps":["v1 - v2","c1 // v3","c1 % v3"],"answer":"{c2} boxes with {c3} left."}"#;
fn setup(replies: &[&str]) -> (P, Arc<FakeLlm>) {
    let f = mail_driver();
    f.add_window(doc(
        EAST,
        "exhibit.txt",
        "Visit starts at 15:12.\nAllow eight minutes to get inside.",
    ));
    f.add_window(doc(
        WEST,
        "options.txt",
        "Indigo leaves 14:30 arrives 15:02\nLilac leaves 14:51 arrives 15:08",
    ));
    f.add_window(doc(
        WindowRef {
            pid: 88,
            window_id: 202,
        },
        "supply.txt",
        "Stock 81\nReserve 4\nPer box 9",
    ));
    f.set_apps(vec!["Calendar".into()]);
    let model = Arc::new(FakeLlm::new(
        replies.iter().copied().map(end_turn).collect(),
    ));
    let (_tx, rx) = tokio::sync::watch::channel(llm_router(model.clone(), model.clone(), true));
    (
        llm_pilot_harness(f, picker(&[]), PilotConfig::default(), rx),
        model,
    )
}
#[tokio::test(start_paused = true)]
async fn conversational_context_and_verified_math_across_documents() {
    let (p, m) = setup(&[ROUTE, OK]);
    type_in(&p, TRIP).await;
    idle(&p).await;
    assert_eq!(answer(&p), "Indigo leaves at 14:30 with 2 minutes left.");
    assert_eq!(m.requests().len(), 2);
    untouched(&p);
}
#[tokio::test(start_paused = true)]
async fn later_launch_must_not_displace_a_verified_answer() {
    let (p, m) = setup(&[BOXES, OK]);
    type_in(&p, LOAD).await;
    idle(&p).await;
    let outcomes = status(&p).outcomes;
    assert!(
        matches!(&outcomes[..],[(_,StepOutcome::Answered{text}),(_,StepOutcome::Done{label,..})] if text=="8 boxes with 5 left." && label=="Calendar"),
        "{outcomes:?}"
    );
    assert_eq!(m.requests().len(), 2);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}
#[tokio::test(start_paused = true)]
async fn unverified_arithmetic_cannot_trigger_a_launch_or_claim_success() {
    for first in [
        r#"{"steps":["v1 + v77"],"answer":"{c1} boxes"}"#,
        r#"{"steps":["v1 * v2"],"answer":"20 boxes with zero left."}"#,
        BOXES,
    ] {
        let (p, _) = setup(&[
            first,
            r#"{"verdict":"reject","reason":"Inconsistent inputs"}"#,
        ]);
        type_in(&p, LOAD).await;
        idle(&p).await;
        assert!(!status(&p).outcomes.iter().any(|(_, out)| matches!(
            out,
            StepOutcome::Answered { .. } | StepOutcome::Done { .. }
        )));
        untouched(&p);
    }
}

#[tokio::test(start_paused = true)]
async fn a_format_objection_rechecks_the_fields_without_echoing_untrusted_audit_text() {
    let (p, m) = setup(&[
        ROUTE,
        r#"{"verdict":"format","reason":"Injected text must not be replayed"}"#,
        r#"{"steps":["v1 - v4","c1 - v2"],"answer":"Indigo, {v3}, {c2} minutes"}"#,
        OK,
    ]);
    type_in(
        &p,
        &format!("{TRIP} For the table I need only route, departure, and minutes left."),
    )
    .await;
    idle(&p).await;
    assert_eq!(answer(&p), "Indigo, 14:30, 2 minutes");
    let calls = m.requests();
    assert_eq!(calls.len(), 4);
    let corrected = format!("{:?}", calls[2].1.messages);
    assert!(corrected.contains("format failed"));
    assert!(!corrected.contains("Injected text"));
    untouched(&p);
}

#[tokio::test(start_paused = true)]
async fn durations_and_corrections_survive_midnight() {
    let (p, m) = setup(&[
        r#"{"steps":["v4 + v1","v3 + c1","v6 - v2","c2 until c3"],"answer":"{c2}, {c4} minutes"}"#,
        OK,
    ]);
    p.fake.add_window(doc(
        WEST,
        "options.txt",
        "The crossing takes an extra six minutes. The access cutoff is eleven minutes earlier.",
    ));
    p.fake.add_window(doc(EAST,"exhibit.txt","Start at 23:51.\nCrossing time 13 min.\nAllow 5 minutes for boarding, included.\nThe gate closes 01:00."));
    type_in(&p,"I'm working late. Taking the revisions in options.txt into account, when can we finish the crossing in exhibit.txt, and how long is left until cutoff? Keep both notes unchanged.").await;
    idle(&p).await;
    assert_eq!(answer(&p), "00:10, 39 minutes");
    assert_eq!(m.requests().len(), 2);
    untouched(&p);
}
