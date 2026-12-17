//! A scroll can reach the application even when its response is lost.
//! Exercise the controller, including partial speech, the glide and Stop.
mod common;

use common::*;
use std::time::Duration;
use tokio::time::{Instant, timeout};
use wingsuit_hands::{DriverError, fake::DriverCall};
use wingsuit_pilot::{config::PilotConfig, events::PilotEvent, step::StepOutcome};
use wingsuit_proto::{clock::now_ns, messages::ActivityKind, screen::ActionKind};

fn pilot() -> P {
    pilot_harness(
        mail_driver(),
        false,
        picker(&[
            rule("scroll", "Body", "scroll"),
            rule("click Reply", "Reply", "click"),
        ]),
        PilotConfig::default(),
        None,
    )
}

fn scrolls(p: &P) -> usize {
    p.fake
        .calls()
        .iter()
        .filter(|c| matches!(c, DriverCall::Scroll { .. }))
        .count()
}

const HUNG: Duration = Duration::from_secs(3600);

async fn bounded_idle(p: &P) {
    timeout(Duration::from_secs(2), idle(p))
        .await
        .expect("a scroll held the turn open");
}

#[tokio::test(start_paused = true)]
async fn a_slow_receipt_or_missing_readback_never_wedges_the_next_command() {
    for failure in ["driver", "verification", "lost-window", "empty-tree"] {
        let p = pilot();
        type_in(&p, "scroll down").await;
        until(|| !cursors(&p.ui).is_empty()).await;
        match failure {
            "driver" => p.fake.set_latency_for("scroll", HUNG),
            "verification" => p.fake.set_latency_for("snapshot", HUNG),
            "lost-window" => p
                .fake
                .fail_on("snapshot", DriverError::NotFound("window".into())),
            _ => {
                let mut empty = mail();
                empty.elements.clear();
                p.fake
                    .set_latency_for("snapshot", Duration::from_millis(30));
                until(|| scrolls(&p) > 0).await;
                p.fake.add_window(empty);
            }
        }
        bounded_idle(&p).await;
        let state = status(&p);
        assert!(
            matches!(&state.outcomes[..], [(_, StepOutcome::Blocked(note))] if note.contains("scroll")),
            "{failure} {:?}",
            state.outcomes
        );
        assert_eq!(scrolls(&p), 1);
        assert!(stucks(&p.ui).is_empty());
        assert_eq!(captures(&p.fake), 0);
        p.fake.set_latency_for("scroll", Duration::ZERO);
        p.fake.set_latency_for("snapshot", Duration::ZERO);
        p.fake.add_window(mail());
        type_in(&p, "scroll up").await;
        bounded_idle(&p).await;
        assert_eq!(scrolls(&p), 2, "{failure}");
    }
}

#[tokio::test(start_paused = true)]
async fn stop_during_delivery_or_verification_releases_the_agent_before_100_ms() {
    for stage in ["scroll", "snapshot"] {
        let p = pilot();
        type_in(&p, "scroll down").await;
        until(|| !cursors(&p.ui).is_empty()).await;
        p.fake.set_latency_for(stage, HUNG);
        p.fake.set_latency_for("end_session", HUNG);
        until(|| scrolls(&p) == 1 && (stage == "scroll" || snapshots_of(&p.fake, MAIL) == 2)).await;
        let start = Instant::now();
        send(
            &p,
            PilotEvent::Stop {
                agent: None,
                t_ns: now_ns(),
            },
        )
        .await;
        bounded_idle(&p).await;
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "{stage} {:?}",
            start.elapsed()
        );
        assert_eq!(scrolls(&p), 1);
        assert!(stucks(&p.ui).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn speech_final_runs_a_cancelled_preview_but_never_repeats_a_dispatched_scroll() {
    for stage in ["preview", "scroll", "snapshot", "timed-out", "no-answer"] {
        let p = pilot();
        for _ in 0..2 {
            send(
                &p,
                PilotEvent::Partial {
                    utterance: 1,
                    text: "scroll down".into(),
                    t_ns: now_ns(),
                },
            )
            .await;
        }
        until(|| !cursors(&p.ui).is_empty()).await;
        if stage != "preview" {
            if stage == "timed-out" {
                p.fake.fail_on("scroll", DriverError::Timeout);
            } else if stage == "no-answer" {
                p.fake.set_latency_for("scroll", HUNG);
            } else {
                p.fake.set_latency_for(stage, HUNG);
            }
            until(|| scrolls(&p) == 1 && (stage != "snapshot" || snapshots_of(&p.fake, MAIL) == 2))
                .await;
            p.fake.set_latency_for("scroll", Duration::ZERO);
            p.fake.set_latency_for("snapshot", Duration::ZERO);
        }
        // A conflicting partial cancels the current probe before the final arrives.
        if matches!(stage, "preview" | "scroll" | "snapshot") {
            send(
                &p,
                PilotEvent::Partial {
                    utterance: 1,
                    text: "scroll up".into(),
                    t_ns: now_ns(),
                },
            )
            .await;
        }
        send(
            &p,
            PilotEvent::Final {
                utterance: 1,
                text: "Scroll down!".into(),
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
        bounded_idle(&p).await;
        assert_eq!(scrolls(&p), 1, "{stage} {:?}", status(&p).outcomes);
        let state = status(&p);
        if stage == "preview" {
            assert!(
                matches!(
                    state.outcomes.as_slice(),
                    [(
                        _,
                        StepOutcome::Done {
                            action: ActionKind::Scroll,
                            ..
                        }
                    )]
                ),
                "{:?}",
                state.outcomes
            );
        } else {
            assert!(
                matches!(state.outcomes.as_slice(), [(_, StepOutcome::Blocked(note))] if note.contains("scroll")),
                "{stage} {:?}",
                state.outcomes
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_follow_up_click_waits_for_a_reliable_scroll_result() {
    for lost in [true, false] {
        let p = pilot();
        if lost {
            p.fake.fail_on("scroll", DriverError::Timeout);
        }
        for _ in 0..2 {
            send(
                &p,
                PilotEvent::Partial {
                    utterance: 1,
                    text: "scroll down".into(),
                    t_ns: now_ns(),
                },
            )
            .await;
        }
        until(|| scrolls(&p) > 0).await;
        send(
            &p,
            PilotEvent::Final {
                utterance: 1,
                text: "Scroll down and click Reply".into(),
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
        bounded_idle(&p).await;
        assert_eq!(scrolls(&p), 1, "{:?}", status(&p).outcomes);
        assert_eq!(
            clicks(&p.fake).len(),
            usize::from(!lost),
            "{:?}",
            status(&p).outcomes
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_document_edge_is_one_completed_attempt_and_does_not_ask_or_retry() {
    let p = pilot();
    for count in 1..=3 {
        type_in(&p, "scroll down").await;
        bounded_idle(&p).await;
        assert_eq!(scrolls(&p), count);
        assert!(matches!(
            status(&p).outcomes.last(),
            Some((
                _,
                StepOutcome::Done {
                    action: ActionKind::Scroll,
                    changed: false,
                    ..
                }
            ))
        ));
    }
    assert!(stucks(&p.ui).is_empty());
    assert_eq!(captures(&p.fake), 0);
}

fn visible(start: usize) -> Option<wingsuit_hands::ScrollPosition> {
    Some(wingsuit_hands::ScrollPosition {
        start: Some(start),
        bar: None,
    })
}

fn verified_movement(p: &P) -> bool {
    status(p).outcomes.iter().any(|(_, out)| {
        matches!(
            out,
            StepOutcome::Done {
                action: ActionKind::Scroll,
                changed: true,
                ..
            }
        )
    })
}

#[tokio::test(start_paused = true)]
async fn a_lost_wheel_receipt_can_be_verified_but_never_reissued() {
    for (direction, after, hanging) in [("up", 23, true), ("down", 97, false)] {
        let p = pilot();
        p.fake
            .set_scroll_positions(MAIL, vec![visible(67), visible(after)]);
        if hanging {
            p.fake.set_latency_for("scroll", HUNG);
        } else {
            p.fake.fail_on("scroll", DriverError::Timeout);
        }
        type_in(&p, &format!("scroll {direction}")).await;
        bounded_idle(&p).await;
        assert!(verified_movement(&p), "{:?}", status(&p).outcomes);
        assert_eq!(scrolls(&p), 1);
        assert_eq!(snapshots_of(&p.fake, MAIL), 2);
        assert_eq!(captures(&p.fake), 0);
        assert!(stucks(&p.ui).is_empty());
        let checks = marks_named(&p.sink, wingsuit_trace::names::VERIFY);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].attrs["receipt_lost"], true);
        assert_eq!(checks[0].attrs["passed"], true);
        assert_eq!(checks[0].attrs["changed"], true);
    }
}

#[tokio::test(start_paused = true)]
async fn a_concurrent_launch_does_not_supply_scroll_evidence() {
    use wingsuit_proto::screen::WindowRef;

    for offset in [42, 77] {
        let p = pilot();
        // The two agents must have separate leases for the calls to overlap.
        let mut background = mail();
        background.info.focused = false;
        p.fake.add_window(background);
        let mut foreground = mail();
        foreground.info = info(
            WindowRef {
                pid: 63,
                window_id: 81,
            },
            "Journal",
            "com.example.Journal",
            "Ideas",
            true,
        );
        p.fake.add_window(foreground);
        p.fake.set_apps(vec!["Calendar".into()]);
        p.fake.set_latency_for("open_app", ms(1200));
        p.fake.set_latency_for("scroll", HUNG);
        p.fake
            .set_scroll_positions(MAIL, vec![visible(77), visible(offset), visible(offset)]);
        type_in(&p, "scroll up in Mail and open Calendar").await;
        bounded_idle(&p).await;
        let calls = p.fake.calls();
        let launch = calls
            .iter()
            .position(|c| matches!(c, DriverCall::OpenApp { .. }))
            .unwrap();
        let timeout = calls
            .iter()
            .position(|c| matches!(c, DriverCall::EndSession { .. }))
            .unwrap();
        assert!(launch < timeout);
        let outcomes = status(&p).outcomes;
        assert!(
            outcomes.iter().any(|(_, out)| matches!(
                out,
                StepOutcome::Done {
                    action: ActionKind::Open,
                    ..
                }
            )),
            "{outcomes:?}"
        );
        assert_eq!(verified_movement(&p), offset < 77, "{outcomes:?}");
        assert_eq!(scrolls(&p), 1);
        if offset == 77 {
            assert!(
                outcomes
                    .iter()
                    .any(|(_, out)| matches!(out, StepOutcome::Blocked(_)))
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_timeout_needs_directional_proof_and_a_current_matching_document() {
    for failure in [
        "unchanged",
        "wrong",
        "lost",
        "conflict",
        "text",
        "shape",
        "new-window",
        "secure",
        "prompt",
        "hung",
    ] {
        let p = pilot();
        let both = |start, bar| {
            Some(wingsuit_hands::ScrollPosition {
                start: Some(start),
                bar: Some(bar),
            })
        };
        let before = both(80, 0.4);
        let after = match failure {
            "unchanged" => before,
            "wrong" => both(60, 0.3),
            "lost" => None,
            "conflict" => both(120, 0.2),
            _ => both(120, 0.7),
        };
        p.fake
            .set_scroll_positions(MAIL, vec![before, after, after]);
        p.fake.set_latency_for("scroll", ms(40));
        p.fake.fail_on("scroll", DriverError::Timeout);
        type_in(&p, "scroll down").await;
        until(|| scrolls(&p) == 1).await;
        let mut changed = mail();
        let body = changed
            .elements
            .iter_mut()
            .find(|e| e.role == "AXTextArea")
            .unwrap();
        match failure {
            "text" => body.value = Some("Different document".into()),
            "shape" => body.frame.w += 10.0,
            "new-window" => changed.info.title = "Another record".into(),
            "secure" => body.secure = true,
            "prompt" => {
                changed.elements[0].label = "Allow".into();
                changed.elements[1].label = "Requesting access".into();
            }
            "hung" => p.fake.set_latency_for("snapshot", HUNG),
            _ => {}
        }
        p.fake.add_window(changed);
        bounded_idle(&p).await;
        assert!(
            matches!(&status(&p).outcomes[..], [(_, StepOutcome::Blocked(_))]),
            "{failure}: {:?}",
            status(&p).outcomes
        );
        assert_eq!(scrolls(&p), 1);
        assert_eq!(captures(&p.fake), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn a_refusal_or_stale_token_is_not_a_missing_receipt() {
    for error in [
        None,
        Some(DriverError::StaleElement("old".into())),
        Some(DriverError::Permission("denied".into())),
        Some(DriverError::NotFound("gone".into())),
        Some(DriverError::Protocol("refused".into())),
    ] {
        let p = pilot();
        p.fake
            .set_scroll_positions(MAIL, vec![visible(50), visible(95)]);
        if let Some(error) = error {
            p.fake.fail_on("scroll", error);
        } else {
            p.fake.refuse_nth("scroll", 1);
        }
        type_in(&p, "scroll down").await;
        bounded_idle(&p).await;
        assert!(matches!(
            &status(&p).outcomes[..],
            [(_, StepOutcome::Blocked(_))]
        ));
        assert_eq!(scrolls(&p), 1);
        assert_eq!(snapshots_of(&p.fake, MAIL), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn movement_during_takeover_or_a_replacement_lease_cannot_verify_a_timeout() {
    for intervention in ["wheel", "pause", "lease", "stop"] {
        let p = pilot();
        p.fake
            .set_scroll_positions(MAIL, vec![visible(60), visible(113)]);
        p.fake.set_latency_for("scroll", ms(60));
        p.fake.fail_on("scroll", DriverError::Timeout);
        type_in(&p, "scroll down").await;
        until(|| scrolls(&p) == 1).await;
        p.fake.set_latency_for("snapshot", ms(250));
        until(|| snapshots_of(&p.fake, MAIL) == 2).await;
        let start = Instant::now();
        match intervention {
            "lease" => {
                let book = p.pilot.agents().leases();
                let mut leases = book.lock().unwrap();
                leases.release("A", MAIL);
                leases.acquire("A", MAIL).unwrap();
            }
            "stop" => {
                send(
                    &p,
                    PilotEvent::Stop {
                        agent: None,
                        t_ns: now_ns(),
                    },
                )
                .await
            }
            _ => {
                send(
                    &p,
                    PilotEvent::Activity {
                        win: MAIL,
                        kind: if intervention == "wheel" {
                            ActivityKind::Scroll
                        } else {
                            ActivityKind::KeyDown
                        },
                        x: 20.0,
                        y: 100.0,
                        t_ns: now_ns(),
                    },
                )
                .await;
                if intervention == "pause" {
                    send(&p, PilotEvent::Resume { agent: "A".into() }).await;
                }
            }
        }
        bounded_idle(&p).await;
        if intervention == "stop" {
            assert!(start.elapsed() < ms(100));
        } else {
            assert!(
                matches!(&status(&p).outcomes[..], [(_, StepOutcome::Blocked(_))]),
                "{intervention}: {:?}",
                status(&p).outcomes
            );
        }
        assert!(!verified_movement(&p), "{intervention}");
        assert_eq!(scrolls(&p), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn the_viewport_can_move_without_changing_a_single_document_character() {
    for (direction, offset) in [("up", 60), ("down", 140)] {
        let p = pilot();
        p.fake
            .set_scroll_positions(MAIL, vec![visible(100), visible(offset)]);
        type_in(&p, &format!("scroll {direction}")).await;
        bounded_idle(&p).await;
        let s = status(&p);
        assert!(
            matches!(&s.outcomes[..], [(_, StepOutcome::Done {
            action: ActionKind::Scroll, changed: true, label, ..
        })] if label == direction),
            "{:?}",
            s.outcomes
        );
        assert_eq!(scrolls(&p), 1);
        assert_eq!(captures(&p.fake), 0);
        for kind in [
            wingsuit_trace::names::OVERLAY_SHOWN,
            wingsuit_trace::names::DRIVER_ACTION,
        ] {
            let events = marks_named(&p.sink, kind);
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].attrs["label"], direction);
        }
        assert!(format!("{:?}", cursors(&p.ui)).contains(&format!("Scrolling {direction}")));
        assert_eq!(
            marks_named(&p.sink, wingsuit_trace::names::VERIFY)[0].attrs["passed"],
            true
        );
    }
}

#[tokio::test(start_paused = true)]
async fn conflicting_or_lost_viewport_proof_never_causes_a_second_scroll() {
    for after in [visible(42), None] {
        let p = pilot();
        p.fake.set_scroll_positions(MAIL, vec![visible(100), after]);
        type_in(&p, "scroll down").await;
        bounded_idle(&p).await;
        assert_eq!(scrolls(&p), 1);
        assert!(matches!(
            &status(&p).outcomes[..],
            [(_, StepOutcome::Blocked(_))]
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn a_hung_viewport_read_cannot_delay_stop() {
    for stage in ["before", "after"] {
        let p = pilot();
        p.fake
            .set_scroll_positions(MAIL, vec![visible(10), visible(40)]);
        if stage == "before" {
            p.fake.set_latency_for("scroll_position", HUNG);
        } else {
            p.fake.set_latency_for("scroll", Duration::from_millis(20));
        }
        type_in(&p, "scroll down").await;
        until(|| !cursors(&p.ui).is_empty()).await;
        if stage == "after" {
            p.fake.set_latency_for("scroll_position", HUNG);
            until(|| scrolls(&p) > 0).await;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        let start = Instant::now();
        send(
            &p,
            PilotEvent::Stop {
                agent: None,
                t_ns: now_ns(),
            },
        )
        .await;
        bounded_idle(&p).await;
        assert!(start.elapsed() < Duration::from_millis(100));
        assert_eq!(scrolls(&p), usize::from(stage == "after"));
    }
}

#[tokio::test(start_paused = true)]
async fn a_long_scrolling_view_keeps_the_cursor_inside_the_window() {
    for top in [200.0, -8400.0] {
        let p = pilot();
        let mut doc = mail();
        let area = doc
            .elements
            .iter_mut()
            .find(|el| el.role == "AXTextArea")
            .unwrap();
        area.frame.y = top;
        area.frame.h = 10000.0;
        p.fake.add_window(doc.clone());
        type_in(&p, "scroll down").await;
        bounded_idle(&p).await;
        assert_eq!(scrolls(&p), 1);
        let marks = cursors(&p.ui);
        let [wingsuit_proto::messages::Mark::GhostCursor { x, y, .. }] = &marks[..] else {
            panic!("missing or extra cursor: {marks:?}");
        };
        assert!(doc.info.frame.contains(*x, *y), "{marks:?}");
        assert!(*y >= top && *y <= top + 10000.0);
    }
}
