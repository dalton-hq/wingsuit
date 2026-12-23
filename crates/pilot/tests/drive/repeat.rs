//! `click_all`: one planned press lands on every control like the one the model chose, and on no
//! other, in one model turn: past the end of the view, in a list that moves under each press,
//! and with boxes whose state only their pixels show.

use super::*;

const LIST: WindowRef = WindowRef {
    pid: 61,
    window_id: 610,
};
const SIDE: f64 = 200.;
const ROWS: usize = 12;
/// How far a light turn of the wheel goes: no multiple of a row, as on a real page.
const NOTCH: f64 = 100.;
/// The rows that are not like the others, where a list has some.
const ODD: [usize; 2] = [3, 8];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Boxes that read the same on or off, in rows that fold once ticked.
    Drawn,
    /// Boxes that tell their state.
    Told,
    /// Boxes that tell their state, in a window that lists only the rows near its view.
    Near,
    /// Boxes that tell their state, two of them in rows of a strong colour.
    Tinted,
    /// Boxes that tell their state, one of them wider than the others.
    Wider,
    /// Boxes that get another name once ticked, in rows that fold, listed only near the view.
    Renamed,
    /// Buttons that read the same on or off: only their look tells.
    Lit,
    /// Buttons that take their row off the list.
    Leaves,
    /// Buttons that add to a total and stay as they are.
    Adds,
    /// The same, and the one under the pointer lights up.
    Hovers,
    /// Boxes that tell their state and open a question over the dimmed list.
    Asks,
}

/// A scrolling list with one control a row, as a window that shows five rows at a time.
struct List {
    kind: Kind,
    /// Each row still there: which one, and whether it is on.
    rows: Vec<(usize, bool)>,
    scrolled: f64,
    /// The rows pressed, in order.
    pressed: Vec<usize>,
}

impl List {
    fn height(&self, on: bool) -> f64 {
        if on && matches!(self.kind, Kind::Drawn | Kind::Renamed) {
            24.
        } else {
            40.
        }
    }

    fn longest_scroll(&self) -> f64 {
        let all: f64 = self.rows.iter().map(|(_, on)| self.height(*on)).sum();
        (all - SIDE).max(0.)
    }

    /// The window as it reads, and as it looks.
    fn view(&self) -> (WindowSnapshot, Vec<u8>) {
        let side = SIDE as usize;
        let mut pixels = vec![255u8; side * side * 4];
        let mut fill = |x: f64, y: f64, w: f64, h: f64, shade: u8| {
            for py in y.max(0.) as usize..(y + h).clamp(0., SIDE) as usize {
                for px in x as usize..(x + w) as usize {
                    pixels[(py * side + px) * 4..][..3].fill(shade);
                }
            }
        };
        let mut total = el(0, "AXStaticText", "", r(110., 0.));
        total.label = format!("Total {}", self.pressed.len());
        let mut elements = vec![total];
        let mut y = -self.scrolled;
        for &(row, on) in &self.rows {
            let (role, label) = match self.kind {
                Kind::Drawn | Kind::Told | Kind::Near | Kind::Tinted | Kind::Wider | Kind::Asks => {
                    ("AXCheckBox", "Viewed")
                }
                Kind::Renamed if !on => ("AXCheckBox", "Not Viewed"),
                Kind::Renamed => ("AXCheckBox", "Viewed"),
                Kind::Lit => ("AXButton", "Like"),
                Kind::Leaves => ("AXButton", "Archive"),
                Kind::Adds | Kind::Hovers => ("AXButton", "Add one"),
            };
            let frame = Rect {
                x: 20.,
                y: y + 5.,
                w: if self.kind == Kind::Wider && row == ODD[0] {
                    30.
                } else {
                    14.
                },
                h: 14.,
            };
            let mut control = el(row as u32 + 1, role, label, frame);
            if matches!(
                self.kind,
                Kind::Told | Kind::Near | Kind::Tinted | Kind::Wider | Kind::Asks
            ) {
                control.value = Some(if on { "1" } else { "0" }.into());
            }
            // One row past each edge is listed too.
            if !matches!(self.kind, Kind::Near | Kind::Renamed) || (-40. ..SIDE + 40.).contains(&y)
            {
                elements.push(control);
            }
            if self.kind == Kind::Tinted && ODD.contains(&row) {
                fill(0., y, SIDE, 40., 150);
            }
            fill(20., y + 5., 14., 2., 20);
            if on || (self.kind == Kind::Hovers && self.pressed.last() == Some(&row)) {
                fill(20., y + 5., 14., 14., 20);
            }
            // Every row looks its own.
            fill(40., y + 5., 5. + 3. * row as f64, 10., 20);
            y += self.height(on);
        }
        if self.kind == Kind::Asks && !self.pressed.is_empty() {
            elements.push(el(99, "AXButton", "Yes, for good", r(60., 90.)));
            pixels.iter_mut().for_each(|p| *p /= 2);
        }
        let mut info = info(LIST, "Files", "test.files", "Changed files", true);
        (info.frame.w, info.frame.h) = (SIDE, SIDE);
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, side as u32, side as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
        writer.finish().unwrap();
        let snap = WindowSnapshot {
            info,
            elements,
            t_ns: 1,
        };
        (snap, png)
    }
}

/// The loop in a [`List`] of `kind`, scrolled down by `scrolled`, with the rows in `on` on.
fn list(
    llm: &Arc<ScriptLlm>,
    kind: Kind,
    on: &[usize],
    scrolled: f64,
) -> (Harness, Arc<Mutex<List>>) {
    let list = Arc::new(Mutex::new(List {
        kind,
        rows: (0..ROWS).map(|row| (row, on.contains(&row))).collect(),
        scrolled,
        pressed: Vec::new(),
    }));
    let h = cloud_harness(llm.clone());
    let fake = &h.s.fake;
    let (snap, png) = list.lock().unwrap().view();
    fake.add_window(snap);
    fake.set_capture(LIST, png);
    for row in 0..ROWS {
        let (list, driver) = (list.clone(), fake.clone());
        fake.on_click(&format!("m:{}", row + 1), move |snap| {
            let mut list = list.lock().unwrap();
            list.pressed.push(row);
            match list.kind {
                Kind::Leaves => list.rows.retain(|(id, _)| *id != row),
                Kind::Adds | Kind::Hovers | Kind::Asks => {}
                // A second press takes the first one back.
                Kind::Drawn
                | Kind::Told
                | Kind::Near
                | Kind::Tinted
                | Kind::Wider
                | Kind::Renamed
                | Kind::Lit => {
                    for (id, on) in &mut list.rows {
                        *on ^= *id == row;
                    }
                }
            }
            // A page that got shorter shows its end, never what is past it.
            list.scrolled = list.scrolled.min(list.longest_scroll());
            let (now, png) = list.view();
            *snap = now;
            driver.set_capture(LIST, png);
        });
    }
    let (turned, driver) = (list.clone(), fake.clone());
    fake.on_scroll_point(LIST, move |lines| {
        let up = matches!(
            driver.calls().last(),
            Some(DriverCall::ScrollPoint { direction, .. }) if direction == "up"
        );
        let far = if lines >= 100 { 10. * NOTCH } else { NOTCH };
        let mut list = turned.lock().unwrap();
        let to = if up {
            list.scrolled - far
        } else {
            list.scrolled + far
        };
        list.scrolled = to.clamp(0., list.longest_scroll());
        let (now, png) = list.view();
        driver.add_window(now);
        driver.set_capture(LIST, png);
    });
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, LIST)
        .unwrap();
    (h, list)
}

/// Looks first, so the next turn has a picture, then presses all like the control at `at`.
fn looks_then_presses_all(at: [f64; 2]) -> Arc<ScriptLlm> {
    let llm = ScriptLlm::new(vec![
        says(turn("Looking", vec![act(json!({"do": "look"}))], false)),
        says(turn(
            "Pressing them all",
            vec![act(json!({"do": "click_all", "at": at}))],
            true,
        )),
        says(turn("All done", vec![], true)),
        says(turn("All done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"all of them are on"}"#]);
    llm
}

async fn press_them(h: &Harness, list: &Arc<Mutex<List>>) -> String {
    let target = list.lock().unwrap().view().0.info;
    drive(
        &h.s.ctx,
        &target,
        &goal("do it for all of them"),
        h.host.as_ref(),
    )
    .await;
    let steps = marks_named(&h.s.sink, "drive.action");
    let step = steps.iter().find(|s| s.attrs["how"] == "all");
    step.expect("the click_all ran").attrs["outcome"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn pressed(list: &Arc<Mutex<List>>) -> Vec<usize> {
    let mut pressed = list.lock().unwrap().pressed.clone();
    pressed.sort_unstable();
    pressed
}

/// Live 2026-12-23: 38 boxes of a code review took 41 model calls, one a click, and the job
/// stopped halfway. The boxes read the same on or off, their rows fold once ticked, and the page
/// takes a click only at its point.
#[tokio::test(start_paused = true)]
async fn boxes_whose_state_only_shows_are_all_ticked_in_one_turn_and_none_is_unticked() {
    // From the top, and from the middle of the list: row 4 is at the top there.
    for (scrolled, on) in [(0., vec![1, 6, 7]), (160., vec![9])] {
        let llm = looks_then_presses_all([27., 12.]);
        let (h, list) = list(&llm, Kind::Drawn, &on, scrolled);
        let off: Vec<usize> = (0..ROWS).filter(|row| !on.contains(row)).collect();
        h.s.fake.pointer_only(LIST);
        h.s.fake.points_land(LIST);
        let said = press_them(&h, &list).await;
        assert_eq!(pressed(&list), off, "from {scrolled}: {said}");
        assert!(list.lock().unwrap().rows.iter().all(|(_, on)| *on));
        assert!(said.contains(&format!("pressed {}", off.len())), "{said}");
        assert!(said.contains("none like it is left"), "{said}");
        // The look, the one plan, and nothing for the clicks or the scrolls between them.
        assert_eq!(llm.requests().len(), 2, "{said}");
        assert_eq!(mouse_asks(&h), 0, "the background was enough");
        assert_eq!(mouse_clicks(&h.s.fake).len(), off.len());
        assert_background_cursors(&h);
    }
}

/// Boxes that tell their state, buttons whose state only shows, and buttons whose press takes
/// their row away: by the element, each once, with the agent's pointer on it.
#[tokio::test(start_paused = true)]
async fn controls_that_change_or_leave_are_each_pressed_once() {
    for (kind, on) in [
        (Kind::Told, vec![2, 8]),
        (Kind::Lit, vec![1, 6]),
        (Kind::Leaves, vec![]),
    ] {
        let llm = looks_then_presses_all([27., 12.]);
        let (h, list) = list(&llm, kind, &on, 0.);
        let said = press_them(&h, &list).await;
        let wanted: Vec<usize> = (0..ROWS).filter(|row| !on.contains(row)).collect();
        assert_eq!(pressed(&list), wanted, "{said}");
        let area = h.s.fake.snapshot_of(LIST).unwrap().info.frame;
        let path = pointer_path(&h);
        assert_eq!(path.first(), Some(&(27., 12.)));
        assert!(path.iter().all(|&(x, y)| area.contains(x, y)), "{path:?}");
        assert!(path.len() >= wanted.len(), "each press shows: {path:?}");
        assert_eq!(llm.requests().len(), 2, "{said}");
    }
}

/// A long list that lists only the rows near its view, with screens of done ones between those
/// left: from its top, and from its middle with one left on both sides.
#[tokio::test(start_paused = true)]
async fn done_rows_and_rows_not_listed_yet_do_not_end_it() {
    let (from_top, from_middle) = ((2..=9).collect(), vec![1, 2, 3, 5, 6, 7, 8, 9, 10]);
    for (scrolled, on) in [(0., from_top), (160., from_middle)] {
        let llm = looks_then_presses_all([27., 12.]);
        let (h, list) = list(&llm, Kind::Near, &on, scrolled);
        let said = press_them(&h, &list).await;
        let wanted: Vec<usize> = (0..ROWS).filter(|row| !on.contains(row)).collect();
        assert_eq!(pressed(&list), wanted, "from {scrolled}: {said}");
    }
}

/// Live 2026-12-23: each file that folded brought another one into the browser's list, so the next
/// box was taken for the pressed one, and the model was asked again after nearly every press.
#[tokio::test(start_paused = true)]
async fn a_row_listed_as_another_folds_does_not_stop_it() {
    // From the top, and from row 5 with only done rows listed above it.
    for (scrolled, on) in [(0., vec![]), (136., vec![1, 2, 3, 4, 6])] {
        let llm = looks_then_presses_all([27., 12.]);
        let (h, list) = list(&llm, Kind::Renamed, &on, scrolled);
        h.s.fake.pointer_only(LIST);
        h.s.fake.points_land(LIST);
        let said = press_them(&h, &list).await;
        let wanted: Vec<usize> = (0..ROWS).filter(|row| !on.contains(row)).collect();
        assert_eq!(pressed(&list), wanted, "from {scrolled}: {said}");
        assert!(said.contains("none like it is left"), "{said}");
        assert_eq!(llm.requests().len(), 2, "{said}");
    }
}

/// One that reads as the others did, in a row of another colour or of another size, is left alone:
/// the model hears it and looks, where it heard before that none was left.
#[tokio::test(start_paused = true)]
async fn one_that_only_looks_different_is_not_said_to_be_done() {
    for (kind, left) in [(Kind::Tinted, &ODD[..]), (Kind::Wider, &ODD[..1])] {
        let llm = looks_then_presses_all([27., 12.]);
        let (h, list) = list(&llm, kind, &[], 0.);
        h.s.fake.pointer_only(LIST);
        h.s.fake.points_land(LIST);
        let said = press_them(&h, &list).await;
        let wanted: Vec<usize> = (0..ROWS).filter(|row| !left.contains(row)).collect();
        assert_eq!(pressed(&list), wanted, "{said}");
        assert!(!said.contains("none like it is left"), "{said}");
        assert!(said.contains("look different"), "{said}");
        assert!(llm.requests().len() > 2, "the model looks: {said}");
    }
}

/// Screens of done ones after the last one left, more than are worth going through: the model
/// hears that the page goes on, not that none is left.
#[tokio::test(start_paused = true)]
async fn a_page_that_goes_on_is_not_said_to_be_through() {
    let llm = looks_then_presses_all([27., 12.]);
    let (h, list) = list(&llm, Kind::Renamed, &[], 0.);
    let done = (ROWS..52).map(|row| (row, true));
    list.lock().unwrap().rows.extend(done);
    let said = press_them(&h, &list).await;
    assert_eq!(pressed(&list), (0..ROWS).collect::<Vec<_>>(), "{said}");
    assert!(said.contains("the view goes on"), "{said}");
}

/// A button that stays as it was after its press is never pressed twice, also when it looks
/// different while the pointer is on it, and when it is the only one in view.
#[tokio::test(start_paused = true)]
async fn a_control_that_stays_the_same_is_pressed_once_and_the_model_hears_it() {
    // By the element, and at its point as on a page that takes no other press.
    for (kind, on, wanted, points) in [
        (Kind::Adds, vec![], vec![0, 1, 2, 3, 4], false),
        (Kind::Hovers, vec![], vec![0, 1, 2, 3, 4], false),
        (Kind::Hovers, vec![], vec![0, 1, 2, 3, 4], true),
        (Kind::Hovers, vec![1, 2, 3, 4], vec![0], true),
    ] {
        let llm = looks_then_presses_all([27., 12.]);
        let (h, list) = list(&llm, kind, &on, 0.);
        if points {
            h.s.fake.pointer_only(LIST);
            h.s.fake.points_land(LIST);
        }
        let said = press_them(&h, &list).await;
        assert_eq!(pressed(&list), wanted, "{said}");
        assert!(said.contains("only those in view were pressed"), "{said}");
    }
}

/// A press that opens a question over the list ends it there: nothing behind it is pressed or
/// said to be done.
#[tokio::test(start_paused = true)]
async fn a_press_that_opens_something_over_the_list_ends_it() {
    // By the element, and at its point.
    for points in [false, true] {
        let llm = looks_then_presses_all([27., 12.]);
        let (h, list) = list(&llm, Kind::Asks, &[], 0.);
        if points {
            h.s.fake.pointer_only(LIST);
            h.s.fake.points_land(LIST);
        }
        let said = press_them(&h, &list).await;
        assert_eq!(pressed(&list), vec![0], "{said}");
        assert!(!said.contains("none like it is left"), "{said}");
    }
}

/// A window that takes no press in the background: the mouse is asked for once, and a no ends
/// it there. With a yes, every one is clicked in front.
#[tokio::test(start_paused = true)]
async fn the_mouse_is_asked_for_once_and_only_when_the_background_does_nothing() {
    for lent in [false, true] {
        let llm = looks_then_presses_all([27., 12.]);
        let (h, list) = list(&llm, Kind::Told, &[], 0.);
        h.s.fake.pointer_only(LIST);
        if lent {
            *h.host.mouse.lock().unwrap() = Some(h.s.fake.clone());
        }
        let said = press_them(&h, &list).await;
        assert_eq!(mouse_asks(&h), 1, "{said}");
        let all: Vec<usize> = if lent { (0..ROWS).collect() } else { vec![] };
        assert_eq!(pressed(&list), all, "{said}");
        assert_eq!(said.starts_with("failed"), !lent, "{said}");
    }
}
