//! Ordinary wheel commands must stay local, even when a planner is available.
mod common;

use common::*;
use std::sync::Arc;
use wingsuit_hands::fake::DriverCall;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::{config::PilotConfig, events::PilotEvent, step::StepOutcome};
use wingsuit_proto::{
    clock::now_ns,
    screen::{ActionKind, WindowRef, WindowSnapshot},
};

const EDIT: WindowRef = WindowRef {
    pid: 8,
    window_id: 81,
};

fn document() -> WindowSnapshot {
    let mut doc = mail();
    doc.info = info(EDIT, "TextEdit", "com.apple.TextEdit", "Draft", false);
    let mut text = element("Body");
    text.label = "private line of a document\n".repeat(400);
    text.value = Some(text.label.clone());
    doc.elements = vec![text];
    doc
}

fn harness(windows: Vec<WindowSnapshot>) -> (P, Arc<FakeLlm>) {
    let fake = mail_driver();
    fake.set_apps(vec!["Mail".into(), "TextEdit".into(), "1Password".into()]);
    for w in windows {
        fake.add_window(w);
    }
    let model = Arc::new(FakeLlm::new(vec![]));
    let llm = llm_router(model.clone(), model.clone(), true);
    let p = llm_pilot_harness(
        fake,
        picker(&[]),
        PilotConfig::default(),
        tokio::sync::watch::channel(llm).1,
    );
    (p, model)
}

fn assert_local(p: &P, model: &FakeLlm) {
    assert!(model.requests().is_empty(), "asked the language model");
    assert!(p.decider.requests().is_empty(), "asked the picker");
    assert_eq!(captures(&p.fake), 0);
    assert!(
        !p.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::OpenApp { .. }))
    );
}

fn one_scroll(p: &P, up: bool) {
    let calls = p.fake.calls();
    let scrolls: Vec<_> = calls
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match c {
            DriverCall::Scroll { dy, .. } => Some((i, *dy)),
            _ => None,
        })
        .collect();
    assert_eq!(scrolls.len(), 1, "{:?}", status(p).outcomes);
    assert_eq!(scrolls[0].1.signum(), if up { 1 } else { -1 });
    assert!(matches!(&p.ui.calls_at_cursor.lock().unwrap()[..], [n] if *n <= scrolls[0].0));
    assert!(matches!(
        status(p).outcomes.as_slice(),
        [(
            _,
            StepOutcome::Done {
                action: ActionKind::Scroll,
                ..
            }
        )]
    ));
}

#[tokio::test(start_paused = true)]
async fn the_pointer_stops_saying_scrolling_when_the_wheel_request_finishes() {
    use wingsuit_proto::messages::{CoreMsg, Mark};
    for tagged in [false, true] {
        let (p, _) = harness(vec![document()]);
        if tagged {
            type_task(&p, "wheel", "scroll down in TextEdit", None).await;
        } else {
            type_in(&p, "scroll down in TextEdit").await;
        }
        idle(&p).await;
        one_scroll(&p, false);
        let messages = p.ui.rec.msgs();
        let (index, id) = messages
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, m)| match m {
                CoreMsg::OverlayDraw {
                    id,
                    mark: Mark::GhostCursor { .. },
                    ..
                } => Some((i, *id)),
                _ => None,
            })
            .unwrap();
        assert!(
            messages[index + 1..]
                .iter()
                .any(|m| matches!(m,CoreMsg::OverlayClear{id:Some(i)} if *i==id))
        );
        assert!(
            messages
                .iter()
                .all(|m| !matches!(m, CoreMsg::OverlayClear { id: None }))
        );
    }
}

#[tokio::test(start_paused = true)]
async fn direct_scroll_binds_the_exact_app_or_current_window_without_models() {
    for (text, up, named) in [
        ("scroll down in TextEdit", false, true),
        (
            "Hey Wingsuit, could you scroll up a bit in Text Edit for me?",
            true,
            true,
        ),
        ("In TextEdit, scroll down please.", false, true),
        ("Scroll TextEdit back up", true, true),
        (
            "Please scroll downwards in the TextEdit window",
            false,
            true,
        ),
        ("scroll up", true, false),
        ("Please scroll this page down a little", false, false),
        ("scroll up in the current window", true, false),
        ("scroll back up a little bit", true, false),
        ("could you scroll down a bit more?", false, false),
    ] {
        let (p, model) = harness(vec![document()]);
        if named {
            type_task(&p, "local-scroll", text, None).await;
        } else {
            type_in(&p, text).await;
        }
        idle(&p).await;
        assert!(
            p.decider.requests().is_empty() && model.requests().is_empty(),
            "{text}"
        );
        assert_local(&p, &model);
        assert_eq!(
            snapshots_of(&p.fake, if named { MAIL } else { EDIT }),
            0,
            "{text}"
        );
        one_scroll(&p, up);
    }
}

#[tokio::test(start_paused = true)]
async fn a_visible_browser_document_wins_over_the_sidebar_and_nested_frames() {
    for scroll_view in [false, true] {
        let mut browser = document();
        browser.info = info(EDIT, "Safari", "com.apple.Safari", "Example", false);
        let mut page = el(1, "AXWebArea", "Example", r(40., 50.));
        page.path = "AXWindow/AXWebArea".into();
        let mut sidebar = el(2, "AXScrollArea", "Tabs", r(10., 5.));
        sidebar.path = "AXWindow/AXGroup/AXScrollArea".into();
        let mut ad = el(3, "AXScrollArea", "Advert", r(45., 15.));
        ad.path = "AXWindow/AXWebArea/AXWebArea/AXScrollArea".into();
        ad.focused = true;
        browser.elements = vec![sidebar, ad, page];
        if scroll_view {
            let mut view = el(4, "AXScrollArea", "View", r(40., 50.));
            view.path = "AXWindow/AXWebArea/AXScrollArea".into();
            browser.elements.push(view);
        }
        let (p, model) = harness(vec![browser]);
        type_in(&p, "scroll down in Safari").await;
        idle(&p).await;
        assert_local(&p, &model);
        let token = if scroll_view { "m:4" } else { "m:1" };
        assert!(
            p.fake
                .calls()
                .iter()
                .any(|c| matches!(c,DriverCall::Scroll{target,..} if target.token == token))
        );
        one_scroll(&p, false);
    }
}

#[tokio::test(start_paused = true)]
async fn a_partial_with_an_unfinished_app_name_waits_for_its_target() {
    let (p, model) = harness(vec![document()]);
    for text in ["scroll down in", "scroll down in Text"] {
        for _ in 0..2 {
            send(
                &p,
                PilotEvent::Partial {
                    utterance: 1,
                    text: text.into(),
                    t_ns: now_ns(),
                },
            )
            .await;
        }
        // Let any early attempt reach the driver before the next partial.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    send(
        &p,
        PilotEvent::Final {
            utterance: 1,
            text: "Scroll down in TextEdit.".into(),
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
    assert_local(&p, &model);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    one_scroll(&p, false);
}

#[tokio::test(start_paused = true)]
async fn a_dry_run_scroll_cannot_move_a_wheel() {
    let (p, model) = harness(vec![document()]);
    type_task(&p, "check", "scroll down in TextEdit", Some(true)).await;
    idle(&p).await;
    assert_local(&p, &model);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert!(
        !p.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::Scroll { .. }))
    );
    assert!(matches!(
        status(&p).outcomes.as_slice(),
        [(
            _,
            StepOutcome::WouldDo {
                action: ActionKind::Scroll,
                ..
            }
        )]
    ));
}

#[tokio::test(start_paused = true)]
async fn a_missing_hidden_blocked_or_ambiguous_app_never_reads_the_front_window() {
    let mut hidden = document();
    hidden.info.on_screen = false;
    let mut second = document();
    second.info.win.window_id += 1;
    let mut unrelated = document();
    unrelated.info.bundle_id = "org.example.OtherApp".into();
    for (text, windows) in [
        ("scroll down in TextEdit", vec![]),
        ("scroll up in TextEdit", vec![hidden]),
        ("scroll down in TextEdit", vec![unrelated]),
        ("scroll down in TextEdit", vec![document(), second]),
        ("scroll down in 1Password", vec![vault()]),
    ] {
        let (p, model) = harness(windows);
        type_in(&p, text).await;
        idle(&p).await;
        assert_local(&p, &model);
        assert!(
            !p.fake
                .calls()
                .iter()
                .any(|c| matches!(c, DriverCall::Scroll { .. } | DriverCall::Snapshot { .. }))
        );
        assert!(matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Waiting(_) | StepOutcome::Blocked(_))]
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn ambiguous_or_non_document_controls_are_never_arbitrary_scroll_targets() {
    let mut one = el(17, "AXScrollArea", "Messages", r(40., 30.));
    let two = el(18, "AXScrollArea", "Files", r(200., 30.));
    let mut toolbar = one.clone();
    toolbar.path = "AXWindow/AXToolbar/AXScrollArea".into();
    let mut ad = two.clone();
    ad.path = "AXWindow/AXWebArea/AXWebArea/AXScrollArea".into();
    let ambiguous = vec![one.clone(), two];
    one.secure = true;
    for elements in [
        ambiguous,
        vec![toolbar, ad],
        vec![one],
        vec![element("Send")],
    ] {
        let mut doc = document();
        doc.elements = elements;
        let (p, model) = harness(vec![doc]);
        type_in(&p, "scroll down in TextEdit").await;
        idle(&p).await;
        assert_local(&p, &model);
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert!(
            !p.fake
                .calls()
                .iter()
                .any(|c| matches!(c, DriverCall::Scroll { .. }))
        );
        assert!(matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Waiting(_) | StepOutcome::Blocked(_))]
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn a_named_spoken_scroll_commits_once_across_polite_final_words() {
    for (partial, final_words, other) in [
        (
            "scroll down in TextEdit",
            "Scroll down in TextEdit, please.",
            MAIL,
        ),
        ("scroll down", "Scroll down in Mail.", EDIT),
    ] {
        let (p, model) = harness(vec![document()]);
        for _ in 0..2 {
            send(
                &p,
                PilotEvent::Partial {
                    utterance: 1,
                    text: partial.into(),
                    t_ns: now_ns(),
                },
            )
            .await;
        }
        until(|| {
            p.fake
                .calls()
                .iter()
                .any(|c| matches!(c, DriverCall::Scroll { .. }))
        })
        .await;
        send(
            &p,
            PilotEvent::Final {
                utterance: 1,
                text: final_words.into(),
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
        assert_local(&p, &model);
        assert_eq!(snapshots_of(&p.fake, other), 0);
        one_scroll(&p, false);
    }
}

#[tokio::test(start_paused = true)]
async fn scrolling_over_risky_words_does_not_try_to_act_on_them() {
    let mut doc = document();
    doc.elements[0].label = "Send or delete the attached file".into();
    let (p, model) = harness(vec![doc]);
    type_in(&p, "scroll down in TextEdit").await;
    idle(&p).await;
    assert_local(&p, &model);
    assert_eq!(confirms(&p.ui), 0);
    one_scroll(&p, false);
}
