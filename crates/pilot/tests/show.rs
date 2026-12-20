//! The loop's marks (`drive/show.rs`): where a `show` is drawn, and whether the user can see it.
//!
//! Hermetic: pure geometry over window lists, and drawing through a `FakeDriver` and a
//! recording UI.

mod common;

use std::sync::Arc;

use common::{MAIL, mail, marks_named, picker, step_harness};
use wingsuit_hands::DriverError;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::drive::show::{draw, unchanged, union, visible};
use wingsuit_proto::messages::{CoreMsg, Mark};
use wingsuit_proto::screen::{Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::names;

fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect { x, y, w, h }
}

#[allow(clippy::too_many_arguments)]
fn win(
    pid: i32,
    id: u32,
    app: &str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    on_screen: bool,
) -> WindowInfo {
    WindowInfo {
        win: WindowRef { pid, window_id: id },
        app_name: app.into(),
        bundle_id: format!("com.example.{}", app.to_lowercase()),
        title: format!("{app} window"),
        frame: r(x, y, w, h),
        on_screen,
        other_desktop: false,
        focused: false,
    }
}

/// The marked window: Safari at (0,0) 800x600; the mark sits at (100,100) 100x100.
fn target() -> WindowInfo {
    win(10, 1, "Safari", 0.0, 0.0, 800.0, 600.0, true)
}

fn mark() -> Rect {
    r(100.0, 100.0, 100.0, 100.0)
}

// ---------------------------------------------------------------- union

#[test]
fn union_is_the_bounding_box() {
    let got = union(&[r(10.0, 10.0, 20.0, 20.0), r(40.0, 30.0, 10.0, 10.0)]);
    assert_eq!(got, Some(r(10.0, 10.0, 40.0, 30.0)));
}

#[test]
fn union_ignores_zero_area_frames() {
    assert_eq!(
        union(&[r(5.0, 5.0, 0.0, 10.0), r(10.0, 10.0, 20.0, 20.0)]),
        Some(r(10.0, 10.0, 20.0, 20.0))
    );
    assert_eq!(union(&[r(5.0, 5.0, 0.0, 10.0)]), None);
    assert_eq!(union(&[r(5.0, 5.0, 10.0, 0.0)]), None);
    assert_eq!(union(&[]), None);
}

// ---------------------------------------------------------------- visible

#[test]
fn visible_when_the_window_is_in_front() {
    let other = win(20, 2, "Mail", 0.0, 0.0, 800.0, 600.0, true);
    let t = target();
    assert!(visible(&[t.clone(), other], t.win, &mark()));
}

#[test]
fn covered_by_another_app_in_front() {
    let t = target();
    let over = win(20, 2, "Mail", 50.0, 50.0, 300.0, 300.0, true);
    assert!(!visible(&[over, t.clone()], t.win, &mark()));
    // A window over 10% of the mark (a 10-wide strip of a 100x100 mark) leaves it visible.
    let sliver = win(20, 2, "Mail", 190.0, 0.0, 400.0, 400.0, true);
    assert!(visible(&[sliver, t.clone()], t.win, &mark()));
    // A quarter of it is enough to count as covered.
    let quarter = win(20, 2, "Mail", 150.0, 150.0, 400.0, 400.0, true);
    assert!(!visible(&[quarter, t.clone()], t.win, &mark()));
}

#[test]
fn a_window_in_front_that_misses_the_mark_does_not_cover() {
    let t = target();
    let aside = win(20, 2, "Mail", 400.0, 300.0, 300.0, 200.0, true);
    assert!(visible(&[aside, t.clone()], t.win, &mark()));
}

#[test]
fn an_off_screen_window_in_front_does_not_cover() {
    let t = target();
    let hidden = win(20, 2, "Mail", 0.0, 0.0, 800.0, 600.0, false);
    assert!(visible(&[hidden, t.clone()], t.win, &mark()));
}

#[test]
fn not_visible_when_the_window_is_off_screen_or_missing() {
    let mut t = target();
    t.on_screen = false;
    assert!(!visible(std::slice::from_ref(&t), t.win, &mark()));
    let other = win(20, 2, "Mail", 0.0, 0.0, 800.0, 600.0, true);
    assert!(!visible(&[other], target().win, &mark()));
    assert!(!visible(&[], target().win, &mark()));
}

#[test]
fn wingsuits_own_windows_and_system_chrome_never_cover() {
    let t = target();
    for app in [
        "Wingsuit",
        "Window Server",
        "Dock",
        "SystemUIServer",
        "Control Center",
        "Notification Center",
    ] {
        let overlay = win(30, 3, app, 0.0, 0.0, 2560.0, 1440.0, true);
        assert!(
            visible(&[overlay, t.clone()], t.win, &mark()),
            "{app} covered the mark"
        );
    }
    let real = win(30, 3, "Notes", 0.0, 0.0, 2560.0, 1440.0, true);
    assert!(!visible(&[real, t.clone()], t.win, &mark()));
}

#[test]
fn chrome_never_covers_whatever_its_case_or_name() {
    let t = target();
    let cases = [
        win(30, 3, "wingsuit", 0.0, 0.0, 2560.0, 1440.0, true),
        win(30, 3, "WindowManager", 0.0, 0.0, 2560.0, 1440.0, true),
        win(30, 3, "Spotlight", 0.0, 0.0, 2560.0, 1440.0, true),
        WindowInfo {
            bundle_id: "dev.wingsuit.app".into(),
            ..win(30, 3, "Wingsuit Overlay", 0.0, 0.0, 2560.0, 1440.0, true)
        },
    ];
    for over in cases {
        let name = over.app_name.clone();
        assert!(
            visible(&[over, t.clone()], t.win, &mark()),
            "{name} covered the mark"
        );
    }
}

#[test]
fn same_app_windows_do_cover() {
    let t = target();
    let sibling = win(10, 9, "Safari", 0.0, 0.0, 800.0, 600.0, true);
    assert!(!visible(&[sibling, t.clone()], t.win, &mark()));
}

// ---------------------------------------------------------------- draw

/// Another app's window, over the whole Mail window when it is in front.
const NOTES: WindowRef = WindowRef {
    pid: 9,
    window_id: 90,
};

fn notes() -> WindowSnapshot {
    WindowSnapshot {
        info: win(9, 90, "Notes", 0.0, 0.0, 800.0, 600.0, true),
        elements: vec![],
        t_ns: 1,
    }
}

/// A step harness over Mail (in front) and Notes (behind it).
fn drawing() -> common::S {
    let fake = Arc::new(FakeDriver::default());
    fake.add_window(mail());
    fake.add_window(notes());
    step_harness(fake, false, picker(&[]), PilotConfig::default())
}

fn frames() -> Vec<Rect> {
    vec![r(10.0, 10.0, 20.0, 20.0), r(40.0, 30.0, 10.0, 10.0)]
}

fn drawn(s: &common::S) -> Vec<(Mark, Option<u32>)> {
    s.ui.rec
        .msgs()
        .into_iter()
        .filter_map(|m| match m {
            CoreMsg::OverlayDraw { mark, ttl_ms, .. } => Some((mark, ttl_ms)),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn draw_sends_a_circle_and_a_note_over_the_union() {
    let s = drawing();
    let ttl = Some(s.ctx.cfg.mark_ttl_ms);
    let shown = draw(&s.ctx, &mail().info, &frames(), Some("Got it"), 7).await;
    assert!(shown);
    let rect = r(10.0, 10.0, 40.0, 30.0);
    assert_eq!(
        drawn(&s),
        [
            (Mark::Circle { rect }, ttl),
            (
                Mark::ArrowNote {
                    target: rect,
                    text: "Got it".into()
                },
                ttl
            ),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn draw_without_text_sends_only_the_circle() {
    let s = drawing();
    for text in [None, Some("   ")] {
        s.ui.rec.clear();
        assert!(draw(&s.ctx, &mail().info, &frames(), text, 7).await);
        assert_eq!(
            s.ui.rec.marks(),
            [Mark::Circle {
                rect: r(10.0, 10.0, 40.0, 30.0)
            }],
            "{text:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn draw_clips_the_caption() {
    let s = drawing();
    let long = "word ".repeat(12);
    assert!(draw(&s.ctx, &mail().info, &frames(), Some(&long), 7).await);
    let text =
        s.ui.rec
            .marks()
            .into_iter()
            .find_map(|m| match m {
                Mark::ArrowNote { text, .. } => Some(text),
                _ => None,
            })
            .unwrap();
    assert!(text.chars().count() <= 40, "{text}");
    assert!(text.ends_with('…'), "{text}");
}

#[tokio::test(start_paused = true)]
async fn draw_traces_each_mark() {
    let s = drawing();
    assert!(draw(&s.ctx, &mail().info, &frames(), Some("Got it"), 7).await);
    let spans = marks_named(&s.sink, names::OVERLAY_SHOWN);
    let kinds: Vec<_> = spans.iter().map(|s| s.attrs["mark"].clone()).collect();
    assert_eq!(kinds, ["circle", "arrow_note"]);
    assert!(spans.iter().all(|s| s.utterance == Some(7)));
}

#[tokio::test(start_paused = true)]
async fn draw_does_nothing_when_the_window_is_covered() {
    let s = drawing();
    s.fake.set_front(NOTES);
    assert!(!draw(&s.ctx, &mail().info, &frames(), Some("Got it"), 7).await);
    assert!(s.ui.rec.marks().is_empty());
    assert!(marks_named(&s.sink, names::OVERLAY_SHOWN).is_empty());
}

#[tokio::test(start_paused = true)]
async fn set_front_puts_one_window_first() {
    let s = drawing();
    use wingsuit_hands::Driver;
    let order = |ws: Vec<WindowInfo>| ws.into_iter().map(|w| w.win).collect::<Vec<_>>();
    assert_eq!(order(s.fake.list_windows().await.unwrap()), [MAIL, NOTES]);
    s.fake.set_front(NOTES);
    assert_eq!(order(s.fake.list_windows().await.unwrap()), [NOTES, MAIL]);
}

#[tokio::test(start_paused = true)]
async fn draw_does_nothing_off_screen() {
    let s = drawing();
    s.fake.set_on_screen("Mail", false);
    assert!(!draw(&s.ctx, &mail().info, &frames(), Some("Got it"), 7).await);
    assert!(s.ui.rec.marks().is_empty());
}

#[tokio::test(start_paused = true)]
async fn draw_does_nothing_after_a_stop() {
    let s = drawing();
    s.ctx.cancel.cancel();
    assert!(!draw(&s.ctx, &mail().info, &frames(), Some("Got it"), 7).await);
    assert!(s.ui.rec.marks().is_empty());
}

#[tokio::test(start_paused = true)]
async fn draw_does_nothing_when_list_windows_fails() {
    let s = drawing();
    s.fake
        .fail_on("list_windows", DriverError::Unavailable("gone".into()));
    assert!(!draw(&s.ctx, &mail().info, &frames(), Some("Got it"), 7).await);
    assert!(s.ui.rec.marks().is_empty());
}

#[tokio::test(start_paused = true)]
async fn draw_does_nothing_without_a_usable_frame() {
    let s = drawing();
    for frames in [vec![], vec![r(5.0, 5.0, 0.0, 10.0)]] {
        assert!(!draw(&s.ctx, &mail().info, &frames, Some("Got it"), 7).await);
    }
    assert!(s.ui.rec.marks().is_empty());
}

#[tokio::test(start_paused = true)]
async fn draw_clips_the_mark_to_the_window() {
    let s = drawing();
    // A text view's frame runs past the bottom of the 800x600 window.
    let tall = [r(100.0, 500.0, 200.0, 400.0)];
    assert!(draw(&s.ctx, &mail().info, &tall, None, 7).await);
    assert_eq!(
        s.ui.rec.marks(),
        [Mark::Circle {
            rect: r(100.0, 500.0, 200.0, 100.0)
        }]
    );
}

#[tokio::test(start_paused = true)]
async fn draw_does_nothing_outside_the_window() {
    let s = drawing();
    let outside = [r(900.0, 700.0, 50.0, 50.0)];
    assert!(!draw(&s.ctx, &mail().info, &outside, Some("x"), 7).await);
    assert!(s.ui.rec.marks().is_empty());
}

// ---------------------------------------------------------------- unchanged: the screen at the mark

/// The Subject field's frame in the Mail fixture: the mark these tests check.
fn subject() -> Rect {
    common::frame_of("Subject")
}

/// Mail, changed by `edit`.
fn mail_with(edit: impl FnOnce(&mut WindowSnapshot)) -> WindowSnapshot {
    let mut snap = mail();
    edit(&mut snap);
    snap
}

fn subject_of(snap: &mut WindowSnapshot) -> &mut wingsuit_proto::screen::Element {
    snap.elements
        .iter_mut()
        .find(|e| e.label == "Subject")
        .unwrap()
}

#[test]
fn the_same_screen_is_unchanged() {
    assert!(unchanged(&mail(), &mail(), &subject()));
}

#[test]
fn a_dialog_over_the_mark_is_a_change() {
    let after = mail_with(|s| {
        s.elements.push(common::el(
            30,
            "AXGroup",
            "Congratulations",
            r(0.0, 40.0, 400.0, 200.0),
        ))
    });
    assert!(!unchanged(&mail(), &after, &subject()));
}

#[test]
fn a_change_away_from_the_mark_is_not() {
    let after = mail_with(|s| {
        s.elements.push(common::el(
            30,
            "AXGroup",
            "Congratulations",
            r(500.0, 500.0, 100.0, 50.0),
        ))
    });
    assert!(unchanged(&mail(), &after, &subject()));
}

#[test]
fn a_marked_element_that_moved_or_went_is_a_change() {
    let scrolled = mail_with(|s| subject_of(s).frame.y -= 60.0);
    assert!(!unchanged(&mail(), &scrolled, &subject()));
    let gone = mail_with(|s| s.elements.retain(|e| e.label != "Subject"));
    assert!(!unchanged(&mail(), &gone, &subject()));
}

#[test]
fn new_words_at_the_mark_are_a_change() {
    let edited = mail_with(|s| subject_of(s).value = Some("Dinner".into()));
    assert!(!unchanged(&mail(), &edited, &subject()));
}

#[test]
fn a_point_or_two_of_drift_is_not_a_change() {
    let drift = mail_with(|s| {
        let f = &mut subject_of(s).frame;
        f.x += 2.0;
        f.h -= 1.5;
    });
    assert!(unchanged(&mail(), &drift, &subject()));
}
