//! While the user speaks the pilot reads the window in front, and nothing else: no click, key,
//! app or model before the final words. The first turn takes what was read, unless it is out of
//! date.
//!
//! Paused tokio time and fakes only: no real app, mic or network.
mod common;

use std::sync::Arc;

use common::*;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::{
    config::{ListenMode, PilotConfig},
    events::PilotEvent,
};
use wingsuit_proto::{clock::now_ns, messages::ActivityKind};
use wingsuit_trace::names;

const DONE: &str = r#"{"note":"Done","actions":[],"done":true}"#;
const ACHIEVED: &str = r#"{"verdict":"achieved","reason":"it shows"}"#;

fn harness(cfg: PilotConfig) -> (P, Arc<FakeLlm>) {
    let fake = Arc::new(FakeDriver::default());
    fake.add_window(mail());
    fake.set_secure_focus(Some(false));
    let brain = Arc::new(FakeLlm::new(vec![end_turn(DONE), end_turn(ACHIEVED)]));
    let router = llm_router(brain.clone(), brain.clone(), true);
    let p = llm_pilot_harness(
        fake,
        picker(&[]),
        cfg,
        tokio::sync::watch::channel(router).1,
    );
    (p, brain)
}

/// Speech starts, and its words come in over `for_ms`.
async fn speak(p: &P, for_ms: u64) {
    send(p, PilotEvent::SpeechStart { t_ns: now_ns() }).await;
    for _ in 0..for_ms / 200 {
        tokio::time::sleep(ms(200)).await;
        send(
            p,
            PilotEvent::Partial {
                utterance: 1,
                text: "save the draft".into(),
                t_ns: now_ns(),
            },
        )
        .await;
    }
    tokio::time::sleep(ms(50)).await;
}

/// The final words, and the end of the turn.
async fn finish(p: &P) {
    send(
        p,
        PilotEvent::Final {
            utterance: 1,
            text: "save the draft".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    send(
        p,
        PilotEvent::TurnEnd {
            t_ns: now_ns(),
            forced: false,
        },
    )
    .await;
    idle(p).await;
}

/// Whether the first turn took what was read while the user spoke.
fn first_look_was_ahead(p: &P) -> bool {
    let looks = marks_named(&p.sink, names::DRIVER_SNAPSHOT);
    looks.first().expect("the first turn looks").attrs["ahead"] == true
}

fn reads(p: &P) -> usize {
    p.fake
        .calls()
        .iter()
        .filter(|c| matches!(c, DriverCall::Snapshot { .. }))
        .count()
}

#[tokio::test(start_paused = true)]
async fn speech_only_reads_and_the_first_turn_takes_what_was_read() {
    let (p, brain) = harness(PilotConfig::default());
    speak(&p, 800).await;
    let calls = p.fake.calls();
    assert!(
        calls.iter().all(|c| matches!(
            c,
            DriverCall::ListWindows
                | DriverCall::ListApps
                | DriverCall::Snapshot { .. }
                | DriverCall::MenuCommands { .. }
        )),
        "{calls:?}"
    );
    assert!(brain.requests().is_empty(), "{:?}", brain.requests());
    // Many partials, one read a second.
    assert_eq!(reads(&p), 1);
    finish(&p).await;
    assert!(!brain.requests().is_empty());
    assert!(first_look_was_ahead(&p));
}

#[tokio::test(start_paused = true)]
async fn long_speech_reads_again_so_the_first_turn_has_a_recent_one() {
    let (p, _) = harness(PilotConfig::default());
    speak(&p, 5_000).await;
    let seen = reads(&p);
    assert!((3..=6).contains(&seen), "{seen} reads in five seconds");
    finish(&p).await;
    assert!(first_look_was_ahead(&p));
}

#[tokio::test(start_paused = true)]
async fn a_web_page_is_read_ahead_as_a_page() {
    let (p, _) = harness(PilotConfig::default());
    let mut page = mail();
    page.info.app_name = "Workbench".into();
    page.info.bundle_id = "test.workbench".into();
    let mut area = el(9, "AXWebArea", "Project", page.info.frame);
    area.path = "AXWindow/AXWebArea".into();
    area.value = Some("workbench://app/project".into());
    page.elements.insert(0, area);
    p.fake.add_window(page);
    p.fake.set_web_apps(&[("Workbench", "test.workbench")]);
    speak(&p, 400).await;
    finish(&p).await;
    assert!(first_look_was_ahead(&p));
}

#[tokio::test(start_paused = true)]
async fn what_was_read_is_dropped_once_the_user_acts() {
    for kind in [
        ActivityKind::MouseDown,
        ActivityKind::KeyDown,
        ActivityKind::Scroll,
    ] {
        let (p, _) = harness(PilotConfig::default());
        speak(&p, 400).await;
        send(
            &p,
            PilotEvent::Activity {
                win: MAIL,
                kind,
                x: 1.,
                y: 1.,
                t_ns: now_ns(),
            },
        )
        .await;
        finish(&p).await;
        assert!(!first_look_was_ahead(&p), "{kind:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn what_was_read_is_dropped_when_the_window_shows_another_document() {
    let (p, _) = harness(PilotConfig::default());
    speak(&p, 400).await;
    let mut other = mail();
    other.info.title = "Re: Friday".into();
    p.fake.add_window(other);
    finish(&p).await;
    assert!(!first_look_was_ahead(&p));
}

#[tokio::test(start_paused = true)]
async fn what_was_read_is_dropped_when_it_is_old() {
    let (p, _) = harness(PilotConfig::default());
    speak(&p, 400).await;
    tokio::time::sleep(ms(2_000)).await;
    finish(&p).await;
    assert!(!first_look_was_ahead(&p));
}

/// In Always mode the words may be for someone else in the room.
#[tokio::test(start_paused = true)]
async fn always_listening_reads_nothing_while_someone_speaks() {
    let (p, _) = harness(PilotConfig {
        listen_mode: ListenMode::Always,
        ..PilotConfig::default()
    });
    speak(&p, 3_000).await;
    let calls = p.fake.calls();
    assert!(calls.is_empty(), "{calls:?}");
}

#[tokio::test(start_paused = true)]
async fn with_a_blacked_out_app_in_front_no_window_is_read() {
    let (p, _) = harness(PilotConfig::default());
    let (mut back, mut front) = (mail(), vault());
    back.info.focused = false;
    front.info.focused = true;
    p.fake.add_window(back);
    p.fake.add_window(front);
    speak(&p, 3_000).await;
    assert_eq!(reads(&p), 0, "{:?}", p.fake.calls());
}
