//! Turns the loop saves: a box filled in one batch, a menu's item chosen in the batch that opens it, a thin window seen on every turn, and a wait that also reads what a thin window draws.

use wingsuit_pilot::drive::{DRAWN_WAIT, DRIVE_PROMPT, WAIT};
use wingsuit_pilot::vision::{FakeOcr, Ocr};
use wingsuit_proto::messages::TextBox;

use super::*;

const DRAWN: WindowRef = WindowRef {
    pid: 41,
    window_id: 410,
};

/// A window that draws its own content: its tree tells one button, and its search box shows only in the pixels.
fn drawn() -> WindowSnapshot {
    WindowSnapshot {
        info: info(DRAWN, "Canvas", "test.canvas", "Library", true),
        elements: vec![el(0, "AXButton", "Close", r(10., 10.))],
        t_ns: 1,
    }
}

/// The loop in `win`, leased, with a 2× screenshot, OCR that reads "Row 1: C A T", and a host that lends the person's mouse.
fn seeing(llm: &Arc<ScriptLlm>, win: WindowSnapshot, cloud: bool) -> (Harness, Arc<RecordingOcr>) {
    let mut h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let ocr = Arc::new(RecordingOcr::default());
    {
        let ctx = Arc::get_mut(&mut h.s.ctx).unwrap();
        ctx.ocr = Some(ocr.clone());
        ctx.llm = Some(llm_router(llm.clone(), llm.clone(), cloud));
    }
    *h.menus.screen.lock().unwrap() = Some(grey_png(1600, 1200));
    *h.host.mouse.lock().unwrap() = Some(h.s.fake.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, win.info.win)
        .unwrap();
    h.s.fake.add_window(win);
    (h, ocr)
}

/// A box with no number is clicked, typed into and waited on in one planner turn, and the next turn sees the window as it is after the wait.
#[tokio::test(start_paused = true)]
async fn a_box_seen_only_in_the_picture_is_filled_in_one_turn() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Searching",
            vec![
                act(json!({"do": "mouse_click", "at": [800, 100]})),
                act(json!({"do": "type", "text": "night train"})),
                act(json!({"do": "wait"})),
            ],
            false,
        )),
        says(turn("Found", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"it shows"}"#]);
    let (h, _) = seeing(&llm, drawn(), true);
    let start = tokio::time::Instant::now();
    drive(
        &h.s.ctx,
        &drawn().info,
        &goal("find night train"),
        h.host.as_ref(),
    )
    .await;
    let steps = marks_named(&h.s.sink, "drive.action");
    let verbs: Vec<_> = steps.iter().map(|s| s.attrs["do"].as_str()).collect();
    assert_eq!(verbs, [Some("click"), Some("type"), Some("wait")]);
    assert!(
        steps
            .iter()
            .all(|s| !s.attrs["outcome"].as_str().unwrap().starts_with("failed")),
        "{steps:?}"
    );
    // The click lands on the spot in screen points, and the text goes to it in front.
    assert_eq!(mouse_clicks(&h.s.fake), [(400., 50., true)]);
    assert_eq!(mouse_asks(&h), 1);
    let typed = [("night train".to_string(), true)];
    assert_eq!(keys_pressed(&h.s.fake), typed);
    assert!(start.elapsed() >= WAIT);
    let reqs = llm.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(images(&reqs[1].1), [(1600, 1200)]);
}

/// A plain wait in a window that only draws what it shows ends once it looks different, and never goes on for long when it does not.
#[tokio::test(start_paused = true)]
async fn a_plain_wait_in_a_drawn_window_ends_when_its_results_show() {
    let took = async |shows: Option<Duration>| {
        let llm = ScriptLlm::new(vec![
            says(turn("Waiting", vec![act(json!({"do": "wait"}))], false)),
            says(answer_turn("The first row reads CAT.")),
        ]);
        let (h, _) = seeing(&llm, drawn(), true);
        let (target, asked) = (drawn().info, goal("read the first row"));
        let results = async {
            if let Some(after) = shows {
                tokio::time::sleep(after).await;
                *h.menus.screen.lock().unwrap() = Some(shade_png(1600, 1200, 40));
            }
        };
        let start = tokio::time::Instant::now();
        tokio::join!(drive(&h.s.ctx, &target, &asked, h.host.as_ref()), results);
        start.elapsed()
    };
    let results = Duration::from_millis(1_300);
    let shown = took(Some(results)).await;
    assert!(shown >= results && shown < DRAWN_WAIT, "{shown:?}");
    let still = took(None).await;
    assert!(still >= DRAWN_WAIT, "{still:?}");
    assert!(still < DRAWN_WAIT + WAIT, "{still:?}");
}

/// A Return the window's text says nothing of is told by the next picture: the run goes on, the key is pressed once, and the wait planned after it still runs.
#[tokio::test(start_paused = true)]
async fn a_return_in_a_drawn_window_is_checked_in_the_next_picture() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Searching",
            vec![
                act(json!({"do": "key", "keys": "return"})),
                act(json!({"do": "wait"})),
            ],
            false,
        )),
        says(answer_turn("The first row reads CAT.")),
    ]);
    let (h, _) = seeing(&llm, drawn(), true);
    let out = drive(
        &h.s.ctx,
        &drawn().info,
        &goal("search and read the first row"),
        h.host.as_ref(),
    )
    .await;
    assert!(out.cant_tell.is_none(), "{out:?}");
    assert_eq!(pressed(&h.s.fake), ["return"]);
    let steps = marks_named(&h.s.sink, "drive.action");
    let verbs: Vec<_> = steps.iter().map(|s| s.attrs["do"].as_str()).collect();
    assert_eq!(verbs, [Some("key"), Some("wait")]);
    let reqs = llm.requests();
    assert_eq!(reqs.len(), 2, "{out:?}");
    assert_eq!(images(&reqs[1].1).len(), 1);
    let seen = llm.seen(1);
    assert!(seen.contains("only the next picture shows"), "{seen}");
}

/// The prompt teaches that batch for any app.
#[test]
fn the_prompt_fills_a_box_with_no_number_in_one_batch() {
    assert!(
        DRIVE_PROMPT.contains("mouse_click its spot, type with no n, then the plain wait"),
        "{DRIVE_PROMPT}"
    );
    assert!(
        DRIVE_PROMPT.contains("put key cmd+a between the click and the typing"),
        "{DRIVE_PROMPT}"
    );
}

/// A window whose tree says little is seen on the first turn, so no turn goes to a look.
/// Its words are read beside the turn, from the same capture.
#[tokio::test(start_paused = true)]
async fn a_thin_window_is_seen_on_the_first_turn_from_one_capture() {
    let llm = ScriptLlm::new(vec![says(answer_turn("The first row reads CAT."))]);
    let (h, ocr) = seeing(&llm, drawn(), true);
    drive(
        &h.s.ctx,
        &drawn().info,
        &goal("what does the first row say"),
        h.host.as_ref(),
    )
    .await;
    let reqs = llm.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].0, SEE_MODEL);
    assert_eq!(images(&reqs[0].1), [(1600, 1200)]);
    assert!(!llm.seen(0).contains("<screen_text>"), "{}", llm.seen(0));
    assert_eq!(captures(&h.s.fake), 1);
    until(|| ocr.seen.lock().unwrap().len() == 1).await;
}

/// A thin window's picture is taken while its other reads run, never after them, and its time is traced.
#[tokio::test(start_paused = true)]
async fn a_thin_windows_picture_does_not_wait_for_the_other_reads() {
    let llm = ScriptLlm::new(vec![says(answer_turn("The first row reads CAT."))]);
    let (h, _) = seeing(&llm, drawn(), true);
    // Without a delay every read would share one instant.
    h.s.fake
        .set_latency_for("list_windows", Duration::from_millis(100));
    drive(
        &h.s.ctx,
        &drawn().info,
        &goal("what does the first row say"),
        h.host.as_ref(),
    )
    .await;
    let calls: Vec<_> =
        h.s.fake
            .calls()
            .into_iter()
            .zip(h.s.fake.call_times())
            .collect();
    let at = |wanted: fn(&DriverCall) -> bool| -> Vec<_> {
        calls
            .iter()
            .filter(|(call, _)| wanted(call))
            .map(|(_, at)| *at)
            .collect()
    };
    let shots = at(|call| matches!(call, DriverCall::CapturePng { .. }));
    assert_eq!(shots.len(), 1);
    let lists = at(|call| matches!(call, DriverCall::ListWindows));
    assert!(lists.contains(&shots[0]), "{calls:?}");
    let spans = marks_named(&h.s.sink, wingsuit_trace::names::DRIVER_CAPTURE);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].attrs["ok"], json!(true));
}

/// Every turn in a thin window the run moves to sees it, however quiet the step before.
#[tokio::test(start_paused = true)]
async fn a_thin_window_is_seen_on_every_turn_after_the_run_moves_to_it() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening Canvas",
            vec![act(json!({"do": "open", "app": "Canvas"}))],
            false,
        )),
        says(turn("Waiting", vec![act(json!({"do": "wait"}))], false)),
        says(answer_turn("The first row reads CAT.")),
    ]);
    let (h, _) = seeing(&llm, drawn(), true);
    h.s.fake.add_window(ledger());
    drive(
        &h.s.ctx,
        &ledger().info,
        &goal("what does the first row in Canvas say"),
        h.host.as_ref(),
    )
    .await;
    let pictures: Vec<usize> = llm
        .requests()
        .iter()
        .map(|(_, r)| images(r).len())
        .collect();
    assert_eq!(pictures, [0, 1, 1]);
}

/// What a thin window drew goes with the run to the next window, though no turn waited for it.
#[tokio::test(start_paused = true)]
async fn the_words_of_a_thin_window_are_kept_when_the_run_leaves_it() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening Mail",
            vec![act(json!({"do": "open", "app": "Mail"}))],
            false,
        )),
        says(answer_turn("The first row reads CAT.")),
    ]);
    let (h, _) = seeing(&llm, drawn(), true);
    h.s.fake.add_window(ledger());
    // The words are read beside the turn, and a real read leaves them time.
    h.s.fake
        .set_latency_for("list_windows", Duration::from_millis(1));
    drive(
        &h.s.ctx,
        &drawn().info,
        &goal("find the first row's word in my email"),
        h.host.as_ref(),
    )
    .await;
    let seen = llm.seen(1);
    let (_, before) = seen.split_once("<read_before>").expect("words read before");
    assert!(before.contains("Row 1: C A T"), "{seen}");
}

// ---------------------------------------------------------------- a menu's item by its words

/// OCR of a window whose menu opened: `menu`'s lines once the picture is not `closed`.
struct MenuOcr {
    closed: Vec<u8>,
    menu: Vec<TextBox>,
}

#[async_trait]
impl Ocr for MenuOcr {
    async fn recognize(&self, png: &[u8], _origin: Rect) -> Result<Vec<TextBox>, String> {
        Ok(if png == self.closed {
            vec![]
        } else {
            self.menu.clone()
        })
    }
}

fn line_at(text: &str, y: f64) -> TextBox {
    TextBox {
        frame: r(300., y),
        ..line(text)
    }
}

/// A right-click at a spot and a click on "Add to jobs" by its words, in one batch.
fn menu_batch() -> Turn {
    let mut plan = turn(
        "Queueing the report",
        vec![
            act(json!({"do": "right_click", "at": [800, 100]})),
            act(json!({"do": "click", "text": "Add to jobs"})),
        ],
        true,
    );
    plan["placement"] = json!("ordered");
    plan["places"] = json!(true);
    says(plan)
}

/// Runs `llm` in the drawn window, where a right-click opens a menu with `menu`'s lines, and returns where it clicked.
async fn with_menu(
    llm: &Arc<ScriptLlm>,
    menu: Vec<TextBox>,
) -> (Vec<(f64, f64, bool)>, wingsuit_pilot::drive::Driven) {
    let (mut h, _) = seeing(llm, drawn(), true);
    Arc::get_mut(&mut h.s.ctx).unwrap().ocr = Some(Arc::new(MenuOcr {
        closed: grey_png(1600, 1200),
        menu,
    }));
    let (target, asked) = (drawn().info, goal("Queue the report first"));
    let opens = async {
        while mouse_clicks(&h.s.fake).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        *h.menus.screen.lock().unwrap() = Some(shade_png(1600, 1200, 40));
    };
    let (out, ()) = tokio::join!(drive(&h.s.ctx, &target, &asked, h.host.as_ref()), opens);
    (mouse_clicks(&h.s.fake), out)
}

/// One turn opens the menu and chooses the item, and the review sees both before the item is clicked.
#[tokio::test(start_paused = true)]
async fn a_menu_s_item_is_chosen_by_its_words_in_the_turn_that_opens_the_menu() {
    let llm = ScriptLlm::new(vec![menu_batch()]);
    llm.reviews.lock().unwrap().push_back(ADD_REPORT);
    llm.script_verdicts(&[REPORT_FIRST]);
    let menu = vec![line_at("Rename", 200.), line_at("+ Add to jobs", 300.)];
    let (clicks, out) = with_menu(&llm, menu).await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    let (x, y) = r(300., 300.).center();
    assert_eq!(clicks, [(400., 50., false), (x, y, false)]);
    assert_eq!(llm.requests().len(), 1);
    let reviewed = llm.reviewed.lock().unwrap();
    assert!(
        reviewed[0].contains(r#""gesture":"right""#)
            && reviewed[0].contains(r#""menu_item":"Add to jobs""#),
        "{}",
        reviewed[0]
    );
}

/// The menu may open while the review reads; its item is never clicked against a veto.
#[tokio::test(start_paused = true)]
async fn a_vetoed_menu_item_is_never_clicked() {
    let llm = ScriptLlm::new(vec![menu_batch(), says(answer_turn("I stopped."))]);
    llm.reviews
        .lock()
        .unwrap()
        .push_back(r#"{"decision":"replan","reason":"That row is another report."}"#);
    let (clicks, _) = with_menu(&llm, vec![line_at("Add to jobs", 300.)]).await;
    assert_eq!(clicks, [(400., 50., false)]);
    let seen = llm.seen(1);
    assert!(seen.contains("Only the menu opened"), "{seen}");
    assert!(seen.contains("That row is another report"), "{seen}");
}

/// No item, two of them, or one that was there before the menu opened: nothing is chosen, and the next turn sees the menu.
#[tokio::test(start_paused = true)]
async fn only_one_item_that_just_came_up_is_clicked_by_its_words() {
    let item = |y| line_at("Add to jobs", y);
    for menu in [vec![line_at("Rename", 300.)], vec![item(300.), item(400.)]] {
        let llm = ScriptLlm::new(vec![menu_batch(), says(answer_turn("I stopped."))]);
        llm.reviews.lock().unwrap().push_back(ADD_REPORT);
        let (clicks, _) = with_menu(&llm, menu).await;
        assert_eq!(clicks, [(400., 50., false)]);
        assert!(
            llm.seen(1).contains("nothing was clicked"),
            "{}",
            llm.seen(1)
        );
        assert_eq!(images(&llm.requests()[1].1).len(), 1);
    }
    // The menu never opens: the words were on screen all along.
    let llm = ScriptLlm::new(vec![menu_batch(), says(answer_turn("I stopped."))]);
    llm.reviews.lock().unwrap().push_back(ADD_REPORT);
    let (mut h, _) = seeing(&llm, drawn(), true);
    Arc::get_mut(&mut h.s.ctx).unwrap().ocr = Some(Arc::new(FakeOcr::new(vec![item(300.)])));
    drive(
        &h.s.ctx,
        &drawn().info,
        &goal("Queue the report first"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(mouse_clicks(&h.s.fake), [(400., 50., false)]);
}

/// The window changed while the planner thought: a menu opened there would be another item's, so nothing is clicked and the next turn sees the window as it is.
#[tokio::test(start_paused = true)]
async fn a_menu_is_not_opened_on_a_spot_that_changed_since_the_picture() {
    let llm = ScriptLlm::slow(vec![
        (Duration::from_secs(2), menu_batch()),
        (Duration::ZERO, says(answer_turn("I stopped."))),
    ]);
    llm.reviews.lock().unwrap().push_back(ADD_REPORT);
    let (h, _) = seeing(&llm, drawn(), true);
    let (target, asked) = (drawn().info, goal("Queue the report first"));
    let changes = async {
        while llm.requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        *h.menus.screen.lock().unwrap() = Some(shade_png(1600, 1200, 40));
    };
    tokio::join!(drive(&h.s.ctx, &target, &asked, h.host.as_ref()), changes);
    assert!(mouse_clicks(&h.s.fake).is_empty());
    let seen = llm.seen(1);
    assert!(seen.contains("changed since the picture"), "{seen}");
}

/// A window with nothing to press, not even its own buttons, is a view that hides its controls.
#[tokio::test(start_paused = true)]
async fn a_view_that_hides_its_controls_is_named_beside_its_picture() {
    let hidden = WindowSnapshot {
        elements: vec![],
        ..drawn()
    };
    for (win, named) in [(hidden, true), (drawn(), false)] {
        let llm = ScriptLlm::new(vec![says(answer_turn("I stopped."))]);
        let (h, _) = seeing(&llm, win.clone(), true);
        let asked = goal("Queue the report first");
        drive(&h.s.ctx, &win.info, &asked, h.host.as_ref()).await;
        let seen = llm.seen(0);
        assert!(seen.contains("Current image"), "{seen}");
        assert_eq!(seen.contains("lists nothing to press"), named, "{seen}");
    }
}

/// The prompt teaches the batch for any app, and a turn's picture repeats it.
#[test]
fn the_prompt_opens_a_menu_and_chooses_its_item_in_one_batch() {
    assert!(
        DRIVE_PROMPT.contains(r#"{"do": "click", "text": "Rename"}"#),
        "{DRIVE_PROMPT}"
    );
    let kinds = wingsuit_pilot::drive::drive_schema();
    let kinds = kinds["properties"]["actions"]["items"]["anyOf"]
        .as_array()
        .unwrap()
        .clone();
    assert!(kinds.iter().any(|k| {
        k["required"] == json!(["do", "text"])
            && k["properties"]["do"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("click"))
    }));
}

/// An app draws a step's result a moment after it: the audit's picture shows the result.
#[tokio::test(start_paused = true)]
async fn the_audit_sees_what_the_last_step_drew() {
    let add = json!({"do": "mouse_click", "at": [800, 100]});
    let llm = ScriptLlm::new(vec![queueing(add, json!(true), true)]);
    llm.reviews.lock().unwrap().push_back(ADD_REPORT);
    llm.script_verdicts(&[REPORT_FIRST]);
    let (h, _) = seeing(&llm, drawn(), true);
    let (target, asked) = (drawn().info, goal("Queue the report first"));
    let draws = async {
        while mouse_clicks(&h.s.fake).is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        *h.menus.screen.lock().unwrap() = Some(grey_png(1200, 900));
    };
    tokio::join!(drive(&h.s.ctx, &target, &asked, h.host.as_ref()), draws);
    let audits = llm.audits();
    assert_eq!(audits.len(), 1);
    assert_eq!(images(&audits[0]), [(1200, 900)]);
}

/// The pictures a goal gets after setbacks are counted. A thin window's own are not.
#[tokio::test(start_paused = true)]
async fn setbacks_never_take_a_thin_windows_picture_away() {
    let mut turns: Vec<Turn> = (0..5)
        .map(|i| {
            says(turn(
                "Trying",
                vec![act(json!({"do": "click", "n": 900 + i}))],
                false,
            ))
        })
        .collect();
    turns.push(says(turn("Done", vec![], true)));
    let llm = ScriptLlm::new(turns);
    let (h, _) = seeing(&llm, drawn(), true);
    drive(
        &h.s.ctx,
        &drawn().info,
        &goal("settle the account"),
        h.host.as_ref(),
    )
    .await;
    let pictured: Vec<bool> = llm
        .requests()
        .iter()
        .map(|(_, r)| !images(r).is_empty())
        .collect();
    assert_eq!(pictured[..5], [true; 5]);
}

/// A window with enough controls starts from its text alone, on the quick planner.
#[tokio::test(start_paused = true)]
async fn a_window_with_enough_controls_starts_without_a_picture() {
    let llm = ScriptLlm::new(vec![says(answer_turn("There are 150 items."))]);
    let (h, _) = seeing(&llm, ledger(), true);
    drive(
        &h.s.ctx,
        &ledger().info,
        &goal("how many items are there"),
        h.host.as_ref(),
    )
    .await;
    let reqs = llm.requests();
    assert_eq!(reqs[0].0, PLAN_MODEL);
    assert!(images(&reqs[0].1).is_empty());
    assert_eq!(captures(&h.s.fake), 0);
}

/// On this Mac a thin window's words are read from the screen, and no picture is sent.
#[tokio::test(start_paused = true)]
async fn on_this_mac_a_thin_window_starts_without_a_picture() {
    let llm = ScriptLlm::new(vec![says(answer_turn("The first row reads CAT."))]);
    let (h, _) = seeing(&llm, drawn(), false);
    drive(
        &h.s.ctx,
        &drawn().info,
        &goal("what does the first row say"),
        h.host.as_ref(),
    )
    .await;
    let reqs = llm.requests();
    assert!(!reqs.is_empty());
    assert!(reqs.iter().all(|(_, r)| images(r).is_empty()));
    assert!(
        llm.seen(0).contains("<screen_text>\nRow 1: C A T"),
        "{}",
        llm.seen(0)
    );
}

/// No lease, or no macOS permission: the first turn goes on from the text, and a capture that failed is not tried again for the picture.
#[tokio::test(start_paused = true)]
async fn a_window_that_may_not_be_captured_starts_without_a_picture() {
    for leased in [true, false] {
        let llm = ScriptLlm::new(vec![says(answer_turn("I can't read the row."))]);
        let (h, ocr) = seeing(&llm, drawn(), true);
        if leased {
            h.s.fake.fail_on(
                "capture_png",
                DriverError::Permission("direct_capture_consent_required".into()),
            );
        } else {
            h.s.ctx.leases.lock().unwrap().release_all(&h.s.ctx.name);
        }
        drive(
            &h.s.ctx,
            &drawn().info,
            &goal("what does the first row say"),
            h.host.as_ref(),
        )
        .await;
        let reqs = llm.requests();
        assert_eq!(reqs[0].0, PLAN_MODEL, "leased {leased}");
        assert!(images(&reqs[0].1).is_empty(), "leased {leased}");
        assert_eq!(captures(&h.s.fake), usize::from(leased));
        assert!(ocr.seen.lock().unwrap().is_empty(), "leased {leased}");
    }
}

/// A blacked-out app and a private window are never captured, thin or not.
#[tokio::test(start_paused = true)]
async fn a_blacked_out_or_private_window_is_never_captured_on_the_first_turn() {
    for win in [vault(), private_safari()] {
        let llm = ScriptLlm::new(vec![]);
        let target = win.info.clone();
        let (h, _) = seeing(&llm, win, true);
        let out = drive(
            &h.s.ctx,
            &target,
            &goal("what does this say"),
            h.host.as_ref(),
        )
        .await;
        assert!(
            matches!(out.end, DriveEnd::Ended(StepOutcome::Blocked(_))),
            "{out:?}"
        );
        assert!(llm.requests().is_empty());
        assert_eq!(captures(&h.s.fake), 0);
    }
}

// ---------------------------------------------------------------- waiting for drawn words

/// One line of text in a window's pixels.
fn line(text: &str) -> TextBox {
    TextBox {
        text: text.into(),
        frame: r(300., 300.),
        confidence: 0.9,
    }
}

/// What one OCR read does.
enum Read {
    Shows(&'static str),
    Fails,
    Hangs,
}

/// OCR whose reads are scripted, then find no text.
struct Reads(Mutex<VecDeque<Read>>);

#[async_trait]
impl Ocr for Reads {
    async fn recognize(&self, _png: &[u8], _origin: Rect) -> Result<Vec<TextBox>, String> {
        let read = self.0.lock().unwrap().pop_front();
        match read {
            Some(Read::Shows(text)) => Ok(vec![line(text)]),
            Some(Read::Fails) => Err("no answer".into()),
            Some(Read::Hangs) => std::future::pending().await,
            None => Ok(Vec::new()),
        }
    }
}

/// Runs one `wait` in the drawn window, whose pixels `ocr` reads, stopped after `stop` when there is one: how the run ended, what the wait said, and how long it all took.
async fn waited(
    wait: serde_json::Value,
    ocr: Arc<dyn Ocr>,
    stop: Option<Duration>,
) -> (DriveEnd, String, Duration) {
    let llm = ScriptLlm::new(vec![
        says(turn("Waiting", vec![act(wait)], false)),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let (mut h, _) = seeing(&llm, drawn(), true);
    Arc::get_mut(&mut h.s.ctx).unwrap().ocr = Some(ocr);
    let (target, asked) = (drawn().info, goal("wait for it"));
    let stopping = async {
        if let Some(after) = stop {
            tokio::time::sleep(after).await;
            h.s.ctx.cancel.cancel();
        }
    };
    let start = tokio::time::Instant::now();
    let (out, ()) = tokio::join!(drive(&h.s.ctx, &target, &asked, h.host.as_ref()), stopping);
    let took = start.elapsed();
    let said = marks_named(&h.s.sink, "drive.action")[0].attrs["outcome"].to_string();
    (out.end, said, took)
}

/// Words that show only in the pixels end the wait as soon as they are read there, and nothing else that was read is told.
#[tokio::test(start_paused = true)]
async fn a_wait_ends_on_words_a_thin_window_only_draws() {
    let ocr = Arc::new(FakeOcr::new(vec![line("Night Train"), line("3:41")]));
    let wait = json!({"do": "wait", "text": "night train"});
    let (_, said, took) = waited(wait, ocr, None).await;
    assert!(said.contains("showed after 0.0 s"), "{said}");
    assert!(!said.contains("3:41"), "{said}");
    assert!(took < Duration::from_secs(3), "{took:?}");
}

/// Words the tree never had are not gone while the pixels still show them.
#[tokio::test(start_paused = true)]
async fn words_a_thin_window_still_draws_have_not_gone() {
    let ocr = Arc::new(FakeOcr::new(vec![line("Loading…")]));
    let wait = json!({"do": "wait_gone", "text": "loading"});
    let (_, said, took) = waited(wait, ocr, None).await;
    assert!(said.contains("is still there"), "{said}");
    assert!(took >= Duration::from_secs(8), "{took:?}");
}

/// Drawn words went once a read works and shows none of them: a read that fails is no sign.
#[tokio::test(start_paused = true)]
async fn drawn_words_are_gone_once_a_read_shows_none() {
    // The first read is the turn's own.
    let reads = [Read::Shows("Loading"), Read::Shows("Loading"), Read::Fails];
    let ocr = Arc::new(Reads(Mutex::new(reads.into())));
    let wait = json!({"do": "wait_gone", "text": "loading"});
    let (_, said, _) = waited(wait, ocr, None).await;
    assert!(said.contains("went after 1.0 s"), "{said}");
}

/// A read that never answers holds up neither the wait's limit nor a stop.
#[tokio::test(start_paused = true)]
async fn a_wait_ends_on_time_while_a_read_still_runs() {
    let hangs = || {
        let reads = [Read::Shows("Loading…"), Read::Hangs];
        Arc::new(Reads(Mutex::new(reads.into())))
    };
    let wait = json!({"do": "wait", "text": "night train"});
    let (_, said, took) = waited(wait.clone(), hangs(), None).await;
    assert!(said.contains("didn't show"), "{said}");
    assert!(
        took >= Duration::from_secs(30) && took < Duration::from_secs(45),
        "{took:?}"
    );
    let (end, _, took) = waited(wait, hangs(), Some(Duration::from_secs(3))).await;
    assert_eq!(end, DriveEnd::Cancelled);
    assert!(took < Duration::from_secs(4), "{took:?}");
}

/// A wait reads no pixels in a window whose tree is full, nor for words a thin tree has.
#[tokio::test(start_paused = true)]
async fn a_wait_reads_no_pixels_where_the_tree_answers() {
    for (win, wait, reads) in [
        (ledger(), json!({"do": "wait", "text": "item 150"}), 0),
        (ledger(), json!({"do": "wait_gone", "text": "loading"}), 0),
        // The first turn's own read, beside it.
        (drawn(), json!({"do": "wait", "text": "close"}), 1),
    ] {
        let ocr = Arc::new(FakeOcr::new(vec![line("Loading…")]));
        let engine = ocr.clone();
        let llm = ScriptLlm::new(vec![
            says(turn("Waiting", vec![act(wait)], false)),
            Box::new(move |_: &str| {
                assert!(engine.calls() <= reads);
                answer_turn("It is there.").to_string()
            }),
        ]);
        llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
        let target = win.info.clone();
        let (mut h, _) = seeing(&llm, win, true);
        Arc::get_mut(&mut h.s.ctx).unwrap().ocr = Some(ocr);
        drive(&h.s.ctx, &target, &goal("wait for it"), h.host.as_ref()).await;
        assert_eq!(llm.requests().len(), 2);
        let steps = marks_named(&h.s.sink, "drive.action");
        assert!(steps[0].attrs["outcome"].to_string().contains("done"));
    }
}

/// On a page, a wait reads only the document's own area, as a turn does.
#[tokio::test(start_paused = true)]
async fn a_wait_on_a_thin_page_reads_only_its_document() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Waiting",
            vec![act(json!({"do": "wait", "text": "row 1"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let (mut h, ocr, page) = thin_page(llm.clone(), DOCUMENT);
    Arc::get_mut(&mut h.s.ctx).unwrap().llm = Some(llm_router(llm.clone(), llm, true));
    drive(
        &h.s.ctx,
        &page.info,
        &goal("wait for the first row"),
        h.host.as_ref(),
    )
    .await;
    let steps = marks_named(&h.s.sink, "drive.action");
    let said = steps[0].attrs["outcome"].to_string();
    assert!(said.contains("showed after 0.0 s"), "{said}");
    let seen = ocr.seen.lock().unwrap();
    assert!(!seen.is_empty());
    assert!(seen.iter().all(|s| *s == ((1600, 1000), DOCUMENT)));
}

/// An app draws a change a moment after it. With more left to do, the next turn sees it drawn.
#[tokio::test(start_paused = true)]
async fn the_turn_after_a_change_sees_what_it_did() {
    let (add, up) = (["Jobs", "Add to queue"], ["Jobs", "Move up"]);
    let llm = ScriptLlm::new(vec![
        queueing(json!({"do": "menu", "path": add}), json!(true), false),
        queueing(json!({"do": "menu", "path": up}), json!(true), true),
    ]);
    const MOVE_REPORT: &str = r#"{"requested":"","evidence":"Report is last","reason":"Moves the report","expects_reply":false,"decision":"proceed","item":"Report","destination":"Jobs","moves":true}"#;
    llm.reviews
        .lock()
        .unwrap()
        .extend([ADD_REPORT, MOVE_REPORT]);
    llm.script_verdicts(&[REPORT_FIRST]);
    let h = placing_harness(&llm, vec![menu(&add, None), menu(&up, None)]);
    let (target, asked) = (notes_win(), goal("Queue the report first"));
    let draws = async {
        while h.menus.pressed.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        let mut listed = notes();
        listed
            .elements
            .push(el(2, "AXButton", "Report, queued last", r(2., 30.)));
        h.s.fake.add_window(listed);
    };
    let (out, ()) = tokio::join!(drive(&h.s.ctx, &target, &asked, h.host.as_ref()), draws);
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    assert!(
        llm.seen(1).contains("Report, queued last"),
        "{}",
        llm.seen(1)
    );
}

/// A drag said to finish the goal takes no turn to say so again: the audit judges where it landed.
#[tokio::test(start_paused = true)]
async fn a_drag_that_finishes_the_goal_goes_straight_to_the_audit() {
    let drag = json!({"do": "drag", "at": [60, 92], "to_at": [60, 32]});
    let llm = ScriptLlm::new(vec![look(), says(turn("Moving it", vec![act(drag)], true))]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = mouse_harness(llm.clone());
    h.host
        .lent_before
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let asked = goal("put it first");
    let out = drive(&h.s.ctx, &mail_win(), &asked, h.host.as_ref()).await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    assert_eq!(drags(&h.s.fake), vec![((60.0, 92.0), (60.0, 32.0))]);
    assert_eq!(llm.requests().len(), 2);
    assert_eq!(llm.audits().len(), 1);
}

/// A window that changed its size during the run is clicked where its picture shows the spot now.
#[tokio::test(start_paused = true)]
async fn a_spot_is_clicked_by_the_window_s_size_as_it_is_now() {
    let press = || {
        says(turn(
            "Opening",
            vec![
                act(json!({"do": "mouse_click", "at": [800, 100]})),
                act(json!({"do": "wait"})),
            ],
            false,
        ))
    };
    let llm = ScriptLlm::new(vec![press(), press(), says(turn("Opened", vec![], true))]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let (h, _) = seeing(&llm, drawn(), true);
    let (target, asked) = (drawn().info, goal("open the large view"));
    let grows = async {
        while mouse_clicks(&h.s.fake).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut large = drawn();
        large.info.frame.w *= 2.;
        large.info.frame.h *= 2.;
        h.s.fake.add_window(large);
    };
    let (_, ()) = tokio::join!(drive(&h.s.ctx, &target, &asked, h.host.as_ref()), grows);
    let at: Vec<_> = mouse_clicks(&h.s.fake)
        .iter()
        .map(|(x, y, _)| (*x, *y))
        .collect();
    assert_eq!(at, [(400., 50.), (800., 100.)]);
}
