//! Agents read just the requested windows. Verified findings become an answer, never commands.
mod common;
#[path = "team_read/comparisons.rs"]
mod comparisons;
#[path = "team_read/replacement.rs"]
mod replacement;
use common::*;
use std::{sync::Arc, time::Duration};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::{config::PilotConfig, events::PilotEvent, step::StepOutcome};
use wingsuit_proto::{
    clock::now_ns,
    messages::{BarFeedback, BarKind},
    screen::{WindowRef, WindowSnapshot},
};

const EAST: WindowRef = WindowRef {
    pid: 88,
    window_id: 200,
};
const WEST: WindowRef = WindowRef {
    pid: 88,
    window_id: 201,
};
const SUM: &str = "add up the totals in the east document and the west document";
fn doc(win: WindowRef, title: &str, body: &str) -> WindowSnapshot {
    let mut el = el(1, "AXTextArea", "Document", r(10., 40.));
    el.value = Some(body.to_string());
    WindowSnapshot {
        info: info(win, "TextEdit", "com.apple.TextEdit", title, false),
        elements: vec![el],
        t_ns: 5,
    }
}
fn fixtures() -> Arc<FakeDriver> {
    let f = mail_driver();
    f.add_window(doc(
        EAST,
        "east-invoice.txt",
        "Total: $1,249.99\nShipping: $20",
    ));
    f.add_window(doc(
        WEST,
        "west-invoice.txt",
        "Total: $300.02\nShipping: $30",
    ));
    f
}
fn run(fake: Arc<FakeDriver>, max_agents: usize) -> P {
    pilot_harness(
        fake,
        false,
        picker(&[]),
        PilotConfig {
            max_agents,
            ..Default::default()
        },
        None,
    )
}
fn untouched(p: &P) {
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert!(
        p.fake
            .calls()
            .iter()
            .all(|c| matches!(c, DriverCall::ListWindows | DriverCall::Snapshot { .. })),
        "{:?}",
        p.fake.calls()
    );
    assert!(p.pilot.agents().holder(EAST).is_none() && p.pilot.agents().holder(WEST).is_none());
}

#[tokio::test(start_paused = true)]
async fn missing_ambiguous_overlapping_and_private_documents_cannot_give_a_partial_total() {
    for case in [
        "missing",
        "duplicate",
        "unsafe",
        "currency",
        "overlap",
        "changed",
        "ambiguity",
        "private field",
    ] {
        let f = fixtures();
        let mut goal = SUM;
        match case {
            "missing" => goal = "add up the totals in the north doc and the east doc",
            "duplicate" => f.add_window(doc(WEST, "west-invoice.txt", "Total: $21\nTotal: $100")),
            "unsafe" => f.add_window(doc(WEST, "west-invoice.txt", "Password: 987\nTotal: $8")),
            "currency" => f.add_window(doc(WEST, "west-invoice.txt", "Total: €10")),
            "overlap" => goal = "add up the totals in the east doc and the east invoice doc",
            "changed" => f.add_window(doc(WEST, "west-invoice.txt", "Total: $10 plus tax")),
            "ambiguity" => f.add_window(doc(
                WindowRef {
                    pid: 88,
                    window_id: 209,
                },
                "west-final.txt",
                "Total: $1",
            )),
            "private field" => goal = "compare the passwords in the east doc and the west doc",
            _ => unreachable!(),
        }
        let p = run(f, 4);
        type_in(&p, goal).await;
        idle(&p).await;
        assert!(
            !status(&p)
                .outcomes
                .iter()
                .any(|(_, s)| matches!(s, StepOutcome::Answered { .. } | StepOutcome::Done { .. })),
            "{case}"
        );
        if matches!(case, "missing" | "overlap" | "ambiguity" | "private field") {
            assert_eq!(
                snapshots_of(&p.fake, EAST) + snapshots_of(&p.fake, WEST),
                0,
                "{case}"
            );
        }
        untouched(&p);
    }
}

#[tokio::test(start_paused = true)]
async fn stopping_a_reader_cancels_the_dependent_result() {
    let f = fixtures();
    f.set_latency_for("snapshot", Duration::from_millis(500));
    let p = run(f, 4);
    type_in(&p, SUM).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    send(
        &p,
        PilotEvent::Stop {
            agent: Some("B".into()),
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    assert!(
        !status(&p)
            .outcomes
            .iter()
            .any(|(_, s)| matches!(s, StepOutcome::Answered { .. } | StepOutcome::Done { .. }))
    );
    untouched(&p);
}

#[tokio::test(start_paused = true)]
async fn compound_conditions_and_mixed_operations_do_not_get_an_unconditional_sum() {
    for request in [
        "add up the totals in the east doc and the west doc excluding shipping",
        "add up the totals in the east doc and the west doc and double it",
        "add up the totals in the east doc and the west doc if they are paid",
        "add up the totals in the east doc or the west doc",
        "add up the totals in the east doc and the west doc and save it",
    ] {
        let p = run(fixtures(), 4);
        type_in(&p, request).await;
        idle(&p).await;
        assert!(
            !matches!(
                status(&p).outcomes.last(),
                Some((_, StepOutcome::Answered { .. } | StepOutcome::Done { .. }))
            ),
            "{request}"
        );
        untouched(&p);
    }
}

const REPORT: WindowRef = WindowRef {
    pid: 88,
    window_id: 202,
};

#[tokio::test(start_paused = true)]
async fn voice_gate_does_not_receive_the_titles_of_unrelated_windows_for_named_documents() {
    use wingsuit_pilot::config::ListenMode;
    for text in [
        "give me the venue cost from offsite-plan.txt",
        "how much did we budget for the venue in the offsite file that is open",
        "add up the totals in east.txt and west.txt",
        "open budget.txt",
    ] {
        let p = pilot_harness(
            mail_driver(),
            false,
            picker(&[]),
            PilotConfig {
                listen_mode: ListenMode::Always,
                ..Default::default()
            },
            None,
        );
        say(&p, 63, text).await;
        idle(&p).await;
        let requests = format!("{:?}", p.decider.requests());
        assert!(
            !requests.contains("Re: Thursday") && !requests.contains("Hi Dana"),
            "{text}"
        );
        untouched(&p);
    }
}

#[tokio::test(start_paused = true)]
async fn off_screen_hints_respect_blackouts_and_visible_ambiguity() {
    for blocked in [false, true] {
        let f = fixtures();
        let mut hidden = doc(REPORT, "west-unspoken.txt", "Total: $99");
        hidden.info.on_screen = false;
        f.add_window(hidden);
        let mut cfg = PilotConfig::default();
        if blocked {
            cfg.blackout.push("com.apple.TextEdit".into());
            f.set_on_screen("TextEdit", false);
        } else {
            f.add_window(doc(
                WindowRef {
                    pid: 88,
                    window_id: 203,
                },
                "west-final.txt",
                "Total: $35",
            ));
        }
        let p = pilot_harness(f, false, picker(&[]), cfg, None);
        type_in(&p, SUM).await;
        idle(&p).await;
        assert!(
            bars(&p.ui)
                .iter()
                .all(|bar| !bar.text.contains("this desktop") && !bar.text.contains("unspoken"))
        );
        assert!(
            p.fake
                .calls()
                .iter()
                .all(|c| matches!(c, DriverCall::ListWindows))
        );
        untouched(&p);
    }
}
