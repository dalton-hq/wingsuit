//! Task 36: the vision fallback. A window with fewer than three actionable elements is
//! captured (only when it may be: never a blackout app, only a leased window by default), read
//! with OCR and clicked at the text's centre; with no text match the Deep role points instead.
//! Every vision click goes through the same commit rules, ghost cursor and countdown.
//!
//! Hermetic: `FakeOcr`, `FakeLlm`, `FakeDriver` and `FakeDecider`, on paused time.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use serde_json::json;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_llm::Part;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_pilot::vision::{FakeOcr, Ocr};
use wingsuit_proto::messages::{Mark, TextBox};
use wingsuit_proto::screen::{Rect, WindowInfo, WindowRef, WindowSnapshot};

const WEB: WindowRef = WindowRef {
    pid: 3,
    window_id: 30,
};

/// A web view: one button the accessibility tree knows, and text it does not.
fn web(bundle: &str) -> WindowSnapshot {
    WindowSnapshot {
        info: info(WEB, "Webmail", bundle, "Inbox", true),
        elements: vec![el(0, "AXButton", "Menu", r(10.0, 10.0))],
        t_ns: 1,
    }
}

fn web_driver(bundle: &str) -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    d.add_window(web(bundle));
    d
}

fn text_box(text: &str, x: f64, y: f64) -> TextBox {
    TextBox {
        text: text.into(),
        frame: Rect {
            x,
            y,
            w: 70.0,
            h: 20.0,
        },
        confidence: 0.95,
    }
}

fn boxes() -> Vec<TextBox> {
    vec![
        text_box("Inbox", 20.0, 100.0),
        text_box("Archive", 20.0, 140.0),
        text_box("Send", 20.0, 180.0),
    ]
}

fn intent(text: &str) -> Intent {
    Intent {
        utterance: 1,
        text: text.into(),
        hint: None,
        dictation: None,
        keys: None,
        phase: Phase::EndOfTurn,
    }
}

fn unleased_ok() -> PilotConfig {
    PilotConfig {
        capture_only_leased: false,
        ..PilotConfig::default()
    }
}

fn win(bundle: &str) -> WindowInfo {
    web(bundle).info
}

fn points(d: &FakeDriver) -> Vec<(f64, f64)> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::ClickPoint { x, y, .. } => Some((x, y)),
            _ => None,
        })
        .collect()
}

fn first_point_call(d: &FakeDriver) -> usize {
    d.calls()
        .iter()
        .position(|c| matches!(c, DriverCall::ClickPoint { .. }))
        .expect("a click_point")
}

#[tokio::test(start_paused = true)]
async fn ocr_fallback_clicks_text_point() {
    let ocr = Arc::new(FakeOcr::new(boxes()));
    let s = llm_step_harness(
        web_driver("com.example.webmail"),
        picker(&[rule("archive", "Archive", "click")]),
        unleased_ok(),
        None,
        Some(ocr.clone() as Arc<dyn Ocr>),
    );
    let out = run_step(
        &s.ctx,
        &win("com.example.webmail"),
        &intent("click archive"),
    )
    .await;
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Archive"),
        "{out:?}"
    );
    assert_eq!(ocr.calls(), 1);
    assert!(captures(&s.fake) >= 1);
    // The centre of the "Archive" box, through click_point (an OCR box has no element token).
    assert_eq!(points(&s.fake), vec![(55.0, 150.0)]);
    assert!(clicks(&s.fake).is_empty());
    // The ghost cursor showed the point before the click.
    let at = s.ui.calls_at_cursor.lock().unwrap().clone();
    assert!(at[0] <= first_point_call(&s.fake), "{at:?}");
    let Mark::GhostCursor { x, y, .. } = cursors(&s.ui)[0].clone() else {
        unreachable!()
    };
    assert_eq!((x, y), (55.0, 150.0));
    // The picker was asked about the OCR text.
    let asked = s.decider.requests();
    let element = asked
        .iter()
        .find_map(|r| r.questions.get("element"))
        .expect("an element question");
    let wingsuit_decide::Question::Choice { criteria, .. } = element else {
        panic!()
    };
    assert!(criteria.iter().any(|(_, l)| l.contains("\"Archive\"")));
}

#[tokio::test(start_paused = true)]
async fn no_capture_for_blackout_or_unleased() {
    // A blackout app: nothing captured, read, or sent; the step is blocked.
    let ocr = Arc::new(FakeOcr::new(boxes()));
    let llm = Arc::new(FakeLlm::new(vec![]));
    let s = llm_step_harness(
        web_driver("com.1password.1password"),
        picker(&[rule("archive", "Archive", "click")]),
        unleased_ok(),
        Some(llm_router(llm.clone(), llm.clone(), true)),
        Some(ocr.clone() as Arc<dyn Ocr>),
    );
    let out = run_step(
        &s.ctx,
        &win("com.1password.1password"),
        &intent("click archive"),
    )
    .await;
    assert!(matches!(out, StepOutcome::Blocked(_)), "{out:?}");
    assert_eq!(captures(&s.fake), 0);
    assert_eq!(ocr.calls(), 0);
    assert!(llm.requests().is_empty());

    // Not leased, with `capture_only_leased` on (the default): no pixels, no OCR, no Deep call.
    let ocr = Arc::new(FakeOcr::new(boxes()));
    let llm = Arc::new(FakeLlm::new(vec![]));
    let s = llm_step_harness(
        web_driver("com.example.webmail"),
        picker(&[rule("archive", "Menu", "click")]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), true)),
        Some(ocr.clone() as Arc<dyn Ocr>),
    );
    let _ = run_step(
        &s.ctx,
        &win("com.example.webmail"),
        &intent("click archive"),
    )
    .await;
    assert_eq!(captures(&s.fake), 0);
    assert_eq!(ocr.calls(), 0);
    assert!(llm.requests().is_empty());
    assert!(points(&s.fake).is_empty());

    // Leased by this agent: the fallback runs.
    let ocr = Arc::new(FakeOcr::new(boxes()));
    let s = llm_step_harness(
        web_driver("com.example.webmail"),
        picker(&[rule("archive", "Archive", "click")]),
        PilotConfig::default(),
        None,
        Some(ocr.clone() as Arc<dyn Ocr>),
    );
    s.ctx.leases.lock().unwrap().acquire("A", WEB).unwrap();
    let _ = run_step(
        &s.ctx,
        &win("com.example.webmail"),
        &intent("click archive"),
    )
    .await;
    assert_eq!(ocr.calls(), 1);
    assert_eq!(points(&s.fake), vec![(55.0, 150.0)]);
}

#[tokio::test(start_paused = true)]
async fn vision_click_on_send_counts_down() {
    let ocr = Arc::new(FakeOcr::new(boxes()));
    let s = llm_step_harness(
        web_driver("com.example.webmail"),
        picker(&[rule("send", "Send", "click")]),
        unleased_ok(),
        None,
        Some(ocr as Arc<dyn Ocr>),
    );
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move {
        run_step(&ctx, &win("com.example.webmail"), &intent("click send")).await
    });
    until(|| confirms(&s.ui) > 0).await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(
        points(&s.fake).is_empty(),
        "nothing lands during the countdown"
    );
    let out = task.await.unwrap();
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(points(&s.fake), vec![(55.0, 190.0)]);
}

#[tokio::test(start_paused = true)]
async fn holo_points_when_ocr_has_no_match() {
    let ocr = Arc::new(FakeOcr::new(vec![text_box("Inbox", 20.0, 100.0)]));
    let local = Arc::new(FakeLlm::new(vec![end_turn(r#"{"point_2d": [500, 250]}"#)]));
    let cloud = Arc::new(FakeLlm::new(vec![]));
    let s = llm_step_harness(
        web_driver("com.example.webmail"),
        picker(&[rule("archive", "Menu", "click")]),
        unleased_ok(),
        Some(llm_router(cloud.clone(), local.clone(), false)),
        Some(ocr.clone() as Arc<dyn Ocr>),
    );
    let out = run_step(
        &s.ctx,
        &win("com.example.webmail"),
        &intent("click archive"),
    )
    .await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    // 0–1000 over the 800x600 window at (0, 0).
    assert_eq!(points(&s.fake), vec![(400.0, 150.0)]);
    let at = s.ui.calls_at_cursor.lock().unwrap().clone();
    assert!(at[0] <= first_point_call(&s.fake), "{at:?}");

    let (model, req) = &local.requests()[0];
    assert_eq!(model, "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M");
    assert_eq!(req.messages.len(), 1);
    assert!(
        req.messages[0]
            .parts
            .iter()
            .any(|p| matches!(p, Part::ImagePng(_)))
    );
    assert_eq!(
        req.json_schema,
        Some(json!({
            "type": "object",
            "properties": {"point_2d": {
                "type": "array",
                "items": {"type": "integer"},
                "minItems": 2,
                "maxItems": 2
            }},
            "required": ["point_2d"]
        }))
    );
    assert!(
        cloud.requests().is_empty(),
        "local mode never reaches the cloud"
    );
}

#[tokio::test(start_paused = true)]
async fn claude_points_in_image_pixels_when_cloud_is_on() {
    let ocr = Arc::new(FakeOcr::new(vec![]));
    let cloud = Arc::new(FakeLlm::new(vec![end_turn(r#"{"x": 0, "y": 0}"#)]));
    let local = Arc::new(FakeLlm::new(vec![]));
    let s = llm_step_harness(
        web_driver("com.example.webmail"),
        picker(&[rule("archive", "Menu", "click")]),
        unleased_ok(),
        Some(llm_router(cloud.clone(), local.clone(), true)),
        Some(ocr as Arc<dyn Ocr>),
    );
    let out = run_step(
        &s.ctx,
        &win("com.example.webmail"),
        &intent("click archive"),
    )
    .await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    // The fake's capture is 1x1 px: pixel (0, 0) is the window's top-left corner.
    assert_eq!(points(&s.fake), vec![(0.0, 0.0)]);
    let (model, req) = &cloud.requests()[0];
    assert_eq!(model, "claude-fable-5-2");
    assert_eq!(req.messages.len(), 1, "single turn");
    let text = req.messages[0]
        .parts
        .iter()
        .find_map(|p| match p {
            Part::Text(t) => Some(t.clone()),
            _ => None,
        })
        .unwrap();
    assert!(text.contains("1x1 px"), "{text}");
    assert!(local.requests().is_empty());
}

/// Mail with 30 more buttons: a rich window. (Ruling 2: a window with fewer than 25 actionable
/// elements is sparse now, and its OCR text joins the candidates; the 6-element Mail is.)
fn rich_mail() -> WindowSnapshot {
    let mut m = mail();
    for i in 0..30u32 {
        m.elements.push(el(
            10 + i,
            "AXButton",
            &format!("Tool {i}"),
            r(10.0 + 20.0 * f64::from(i), 500.0),
        ));
    }
    m
}

#[tokio::test(start_paused = true)]
async fn rich_windows_skip_the_vision_fallback() {
    let ocr = Arc::new(FakeOcr::new(boxes()));
    let fake = Arc::new(FakeDriver::default());
    fake.add_window(rich_mail());
    let s = llm_step_harness(
        fake,
        picker(&[rule("save", "Save", "click")]),
        unleased_ok(),
        None,
        Some(ocr.clone() as Arc<dyn Ocr>),
    );
    let _ = run_step(&s.ctx, &mail_win(), &intent("save")).await;
    assert_eq!(ocr.calls(), 0);
    assert_eq!(clicks(&s.fake), vec![token_of("Save")]);
}

// ---------------------------------------------------------------- what a point lands on

/// Clicks a Holo point in the web window and returns once the click has landed, checking that
/// a countdown came first and held the click for its length.
async fn counts_down_before_the_point(s: &S, said: &str) -> StepOutcome {
    let ctx = s.ctx.clone();
    let said = said.to_string();
    let task =
        tokio::spawn(
            async move { run_step(&ctx, &win("com.example.webmail"), &intent(&said)).await },
        );
    until(|| confirms(&s.ui) > 0 || !points(&s.fake).is_empty()).await;
    assert!(points(&s.fake).is_empty(), "clicked with no countdown");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(
        points(&s.fake).is_empty(),
        "nothing lands during the countdown"
    );
    task.await.unwrap()
}

/// T36 Important 2, ruling F1: a Holo point over the text "Delete conversation" is classified
/// by that text: the rule floor makes it Risky, so it counts down, and the text is its label.
#[tokio::test(start_paused = true)]
async fn a_holo_point_over_delete_text_counts_down() {
    let ocr = Arc::new(FakeOcr::new(vec![
        text_box("Inbox", 20.0, 100.0),
        text_box("Delete conversation", 380.0, 140.0),
    ]));
    let local = Arc::new(FakeLlm::new(vec![end_turn(r#"{"point_2d": [500, 250]}"#)]));
    let s = llm_step_harness(
        web_driver("com.example.webmail"),
        picker(&[rule("red", "Menu", "click")]),
        unleased_ok(),
        Some(llm_router(Arc::new(FakeLlm::new(vec![])), local, false)),
        Some(ocr as Arc<dyn Ocr>),
    );
    let out = counts_down_before_the_point(&s, "click the red one").await;
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Delete conversation"),
        "{out:?}"
    );
    assert_eq!(points(&s.fake), vec![(400.0, 150.0)]);
}

/// Ruling F2: a point with no text under it is Risky: it always counts down.
#[tokio::test(start_paused = true)]
async fn a_point_with_no_text_under_it_counts_down() {
    let ocr = Arc::new(FakeOcr::new(vec![text_box("Inbox", 20.0, 100.0)]));
    let local = Arc::new(FakeLlm::new(vec![end_turn(r#"{"point_2d": [500, 250]}"#)]));
    let s = llm_step_harness(
        web_driver("com.example.webmail"),
        picker(&[rule("red", "Menu", "click")]),
        unleased_ok(),
        Some(llm_router(Arc::new(FakeLlm::new(vec![])), local, false)),
        Some(ocr as Arc<dyn Ocr>),
    );
    let out = counts_down_before_the_point(&s, "click the red one").await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(points(&s.fake), vec![(400.0, 150.0)]);
}

/// Deep think's point is classified the same way: over "Delete conversation" it counts down.
#[tokio::test(start_paused = true)]
async fn deep_thinks_point_over_delete_text_counts_down() {
    let fake = mail_driver();
    let ocr = Arc::new(FakeOcr::new(vec![text_box(
        "Delete conversation",
        380.0,
        140.0,
    )]));
    let local = Arc::new(FakeLlm::new(vec![end_turn(r#"{"point_2d": [500, 250]}"#)]));
    let s = llm_step_harness_with(
        fake.clone(),
        true,
        picker(&[rule("save", "Save", "click")]),
        unleased_ok(),
        Some(llm_router(Arc::new(FakeLlm::new(vec![])), local, false)),
        Some(ocr as Arc<dyn Ocr>),
    );
    let ctx = s.ctx.clone();
    let task = tokio::spawn(async move { run_step(&ctx, &mail_win(), &intent("save")).await });
    // Save fails twice, then deep think points elsewhere.
    until(|| clicks(&fake).len() == 2 && (confirms(&s.ui) > 0 || !points(&fake).is_empty())).await;
    assert!(points(&fake).is_empty(), "clicked with no countdown");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(
        points(&fake).is_empty(),
        "nothing lands during the countdown"
    );
    let out = task.await.unwrap();
    assert!(
        matches!(&out, StepOutcome::Done { label, .. } if label == "Delete conversation"),
        "{out:?}"
    );
    assert_eq!(points(&fake), vec![(400.0, 150.0)]);
}

/// A `w` × `h` screenshot: the top `top` rows red (the browser's own bars), the rest blue.
fn banded(w: u32, h: u32, top: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let px = if y < top {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        };
        for _ in 0..w {
            rgba.extend_from_slice(&px);
        }
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&rgba).unwrap();
    }
    out
}

/// Every pixel of a PNG, as RGBA.
fn pixels(png: &[u8]) -> Vec<[u8; 4]> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba);
    buf[..info.buffer_size()].as_chunks::<4>().0.to_vec()
}

const WINDOW: Rect = Rect {
    x: 100.0,
    y: 50.0,
    w: 800.0,
    h: 600.0,
};

/// A crop keeps exactly the area's pixels, at the screenshot's own scale.
#[test]
fn a_crop_keeps_only_the_areas_pixels() {
    // A 2× screenshot whose top 100 points (200 pixels) are the browser's bars.
    let shot = banded(1600, 1200, 200);
    let page = Rect {
        x: 100.0,
        y: 150.0,
        w: 800.0,
        h: 500.0,
    };
    let cut = wingsuit_pilot::vision::crop(&shot, WINDOW, page).unwrap();
    assert_eq!(wingsuit_pilot::vision::png_size(&cut), Some((1600, 1000)));
    assert!(pixels(&cut).iter().all(|p| *p == [0, 0, 255, 255]));
}

/// An area that reaches past the window is cut to the window.
#[test]
fn a_crop_never_reaches_past_the_window() {
    let shot = banded(800, 600, 0);
    let wide = Rect {
        x: 0.0,
        y: 300.0,
        w: 2000.0,
        h: 2000.0,
    };
    let cut = wingsuit_pilot::vision::crop(&shot, WINDOW, wide).unwrap();
    assert_eq!(wingsuit_pilot::vision::png_size(&cut), Some((800, 350)));
}

/// No crop for an area outside the window, a screenshot whose shape no longer
/// matches the window (it was resized in between), or bytes that are not a PNG.
#[test]
fn a_crop_refuses_what_it_cannot_place_exactly() {
    let shot = banded(1600, 1200, 200);
    let outside = Rect {
        x: 1000.0,
        y: 50.0,
        w: 100.0,
        h: 100.0,
    };
    assert_eq!(wingsuit_pilot::vision::crop(&shot, WINDOW, outside), None);
    let resized = banded(1600, 900, 200);
    assert_eq!(wingsuit_pilot::vision::crop(&resized, WINDOW, WINDOW), None);
    assert_eq!(
        wingsuit_pilot::vision::crop(b"not a png", WINDOW, WINDOW),
        None
    );
    let empty = Rect { w: 0.0, ..WINDOW };
    assert_eq!(wingsuit_pilot::vision::crop(&shot, empty, WINDOW), None);
}
