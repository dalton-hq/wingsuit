//! A capture can't hang a step, and macOS not having confirmed screen capture is said once, in
//! plain words, after which the run stops asking for pixels.
//!
//! Hermetic: `FakeDriver`, `FakeOcr` and `FakeDecider`, on paused time.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use wingsuit_hands::DriverError;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::copy;
use wingsuit_pilot::notice::{NOTICE_HOLD, NoticeUi};
use wingsuit_pilot::ui::{RecordingUi, UiOut, bar_acting, bar_thinking, bar_waiting};
use wingsuit_pilot::verify::{self, CAPTURE_DEADLINE, CaptureGate};
use wingsuit_pilot::vision::{FakeOcr, Ocr};
use wingsuit_proto::messages::{BarState, CoreMsg};
use wingsuit_proto::screen::{WindowRef, WindowSnapshot};

const WEB: WindowRef = WindowRef {
    pid: 3,
    window_id: 30,
};

/// A web view with one element the accessibility tree knows: the step looks at the pixels.
fn web() -> WindowSnapshot {
    WindowSnapshot {
        info: info(WEB, "Webmail", "com.example.webmail", "Inbox", true),
        elements: vec![el(0, "AXButton", "Menu", r(10.0, 10.0))],
        t_ns: 1,
    }
}

fn web_driver() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    d.add_window(web());
    d
}

fn unleased_ok() -> PilotConfig {
    PilotConfig {
        capture_only_leased: false,
        ..PilotConfig::default()
    }
}

fn harness(d: Arc<FakeDriver>, ocr: Arc<FakeOcr>) -> S {
    llm_step_harness(
        d,
        picker(&[rule("menu", "Menu", "click")]),
        unleased_ok(),
        None,
        Some(ocr as Arc<dyn Ocr>),
    )
}

fn consent_refused() -> DriverError {
    DriverError::Permission("direct_capture_consent_required".into())
}

fn consent_bars(bars: &[BarState]) -> Vec<BarState> {
    bars.iter()
        .filter(|b| b.text == copy::SCREEN_CONSENT)
        .cloned()
        .collect()
}

#[test]
fn the_sentence_is_pinned() {
    assert_eq!(
        copy::SCREEN_CONSENT,
        "macOS is asking whether Wingsuit may see your screen. Choose Allow in its alert."
    );
    assert!(CAPTURE_DEADLINE <= Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn the_next_run_tries_again_and_a_capture_that_works_clears_it() {
    let d = web_driver();
    d.fail_on("capture_png", consent_refused());
    let s = harness(d, Arc::new(FakeOcr::default()));
    let win = web().info;
    assert_eq!(verify::capture(&s.ctx, &win).await, None);
    assert_eq!(verify::capture(&s.ctx, &win).await, None);
    assert_eq!(captures(&s.fake), 1);

    // A capture that succeeds, from whoever had it in flight, lifts the block.
    s.ctx.capture.succeeded();
    assert!(verify::capture(&s.ctx, &win).await.is_some());
    assert_eq!(captures(&s.fake), 2);

    // A new run starts with nothing held against it.
    assert!(!CaptureGate::default().is_blocked());
}

#[tokio::test(start_paused = true)]
async fn another_failure_is_just_no_capture() {
    let d = web_driver();
    d.fail_on("capture_png", DriverError::NotFound("window 3:30".into()));
    let s = harness(d, Arc::new(FakeOcr::default()));
    let win = web().info;
    assert_eq!(verify::capture(&s.ctx, &win).await, None);
    assert!(verify::capture(&s.ctx, &win).await.is_some());
    assert!(consent_bars(&s.ui.rec.bars()).is_empty());
}

#[tokio::test(start_paused = true)]
async fn while_it_is_up_step_lines_wait_and_the_user_comes_first() {
    let out = Arc::new(RecordingUi::default());
    let ui = NoticeUi::new(out.clone());
    let show = |bar: BarState| ui.send(CoreMsg::Bar(bar));
    let texts = || {
        out.bars()
            .iter()
            .map(|b| b.text.clone())
            .collect::<Vec<_>>()
    };

    show(bar_waiting("A", copy::SCREEN_CONSENT));
    show(bar_acting("A", "click menu", 1, 1));
    show(bar_thinking("Finding menu"));
    assert_eq!(texts(), [copy::SCREEN_CONSENT]);

    // A question takes the bar at once, and the hold is over.
    show(bar_waiting("A", "Which one?"));
    show(bar_acting("A", "click menu", 1, 1));
    assert_eq!(texts(), [copy::SCREEN_CONSENT, "Which one?", "click menu"]);

    // Left alone, it gives the bar back after a while.
    out.clear();
    show(bar_waiting("A", copy::SCREEN_CONSENT));
    tokio::time::sleep(NOTICE_HOLD).await;
    show(bar_acting("A", "click menu", 1, 1));
    assert_eq!(texts(), [copy::SCREEN_CONSENT, "click menu"]);
}
