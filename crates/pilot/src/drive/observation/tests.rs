//! Synthetic windows and a delayed reply let the user intervene at each
//! boundary, including while a driver receipt is still outstanding.
use super::super::*;
use std::sync::Arc;
use wingsuit_decide::{FakeDecider, Router};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmResponse, fake::FakeLlm};
use wingsuit_proto::screen::{Rect, WindowRef};
use wingsuit_trace::{MemorySink, Tracer};

const WIN: WindowRef = WindowRef {
    pid: 21,
    window_id: 13,
};
const CLICK: &str = r#"{"actions":[{"do":"click","n":1}]}"#;
const ASK: &str = r#"{"ask":"What should I check?"}"#;
const DONE: &str = r#"{"done":true}"#;
const CLAIM: &str = r#"{"done":true,"answer":"Everything is complete"}"#;
const ANSWER: &str = r#"{"done":true,"answer":"Preview ready"}"#;
const TASK: &str = "Adjust this illustration using Contours";

struct Host;
#[async_trait]
impl DriveHost for Host {
    fn manages_leases(&self) -> bool {
        true
    }
    async fn enter(&self, _: &WindowInfo) -> bool {
        true
    }
    fn line(&self, _: &str) -> usize {
        0
    }
    fn line_end(&self, _: usize, _: bool) {}
}

struct Model(FakeLlm);

#[async_trait]
impl LlmClient for Model {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let result = self.0.complete(model, req).await;
        sleep(Duration::from_millis(10)).await;
        result
    }
    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        _: tokio::sync::mpsc::Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.complete(model, req).await
    }
    fn provider(&self) -> &'static str {
        "fake"
    }
}

fn element(idx: u32, role: &str, label: &str) -> Element {
    Element {
        selected: false,
        idx,
        role: role.into(),
        label: label.into(),
        token: format!("z{idx}"),
        frame: Rect {
            x: 12.,
            y: 30. + 35. * f64::from(idx),
            w: 180.,
            h: 27.,
        },
        path: format!("AXWindow/{role}/{idx}"),
        value: None,
        focused: false,
        enabled: true,
        secure: false,
    }
}

struct Window {
    ctx: AgentCtx,
    win: WindowInfo,
    driver: Arc<FakeDriver>,
    model: Arc<Model>,
}

impl Window {
    fn new(replies: &[&str]) -> Self {
        let driver = Arc::new(FakeDriver::default());
        let win = WindowInfo {
            win: WIN,
            app_name: "Easel".into(),
            bundle_id: "org.example.canvas".into(),
            title: "Unpublished work".into(),
            frame: Rect {
                x: 0.,
                y: 0.,
                w: 710.,
                h: 480.,
            },
            focused: true,
            on_screen: true,
            other_desktop: false,
        };
        let mut input = element(3, "AXTextField", "Caption");
        input.value = Some("Private draft".into());
        driver.add_window(WindowSnapshot {
            info: win.clone(),
            elements: vec![
                element(0, "AXButton", "Contours"),
                element(1, "AXButton", "Texture"),
                element(2, "AXStaticText", "Preview ready"),
                input,
            ],
            t_ns: 1,
        });
        let tracer = Tracer::new("guard", Arc::new(MemorySink::new()));
        let fake = Arc::new(FakeDecider::new(|_| panic!("no picker")));
        let (mut ctx, _) = AgentCtx::new(
            "A",
            driver.clone(),
            Arc::new(Router::new(fake.clone(), fake, tracer.clone())),
            Arc::new(crate::ui::RecordingUi::default()),
            tracer,
            Arc::new(Default::default()),
        );
        // A click takes a capture between its preview and its dispatch: time to change something.
        driver.set_latency_for("capture_png", Duration::from_millis(100));
        ctx.leases.lock().unwrap().acquire("A", WIN).unwrap();
        let model = Arc::new(Model(FakeLlm::new(
            replies
                .iter()
                .map(|s| {
                    Ok(LlmResponse {
                        text: (*s).into(),
                        stop: StopReason::EndTurn,
                        input_tokens: 1,
                        cached_tokens: 0,
                        output_tokens: 1,
                        answered_by: None,
                    })
                })
                .collect(),
        )));
        ctx.llm = Some(Arc::new(LlmRouter::new(
            Default::default(),
            None,
            model.clone(),
            false,
        )));
        Self {
            ctx,
            win,
            driver,
            model,
        }
    }

    async fn run(&self, text: &str) -> DriveEnd {
        drive(
            &self.ctx,
            &self.win,
            &Goal {
                utterance: 42,
                text: text.into(),
                whole: None,
                others: Vec::new(),
            },
            &Host,
        )
        .await
        .end
    }

    fn update(&self, f: impl FnOnce(&mut WindowSnapshot)) {
        let mut snap = self.driver.snapshot_of(WIN).unwrap();
        f(&mut snap);
        self.driver.add_window(snap);
    }

    fn calls(&self) -> usize {
        self.model.0.requests().len()
    }
    fn snapshots(&self) -> usize {
        self.driver
            .calls()
            .iter()
            .filter(|c| matches!(c, DriverCall::Snapshot { .. }))
            .count()
    }
    fn clicks(&self) -> Vec<String> {
        self.driver
            .calls()
            .iter()
            .filter_map(|c| match c {
                DriverCall::Click { target, .. } => Some(target.token.clone()),
                _ => None,
            })
            .collect()
    }
    fn pause(&self) {
        self.ctx.gate.pause();
        self.ctx.gate.resume();
    }
    fn wheel(&self) {
        self.ctx.leases.lock().unwrap().touched(WIN);
    }
    /// A wheel that moves what the window shows, as a real scroll does.
    fn scroll(&self) {
        self.update(|s| s.elements.iter_mut().for_each(|e| e.frame.y -= 35.));
        self.wheel();
    }
}

async fn until(condition: impl Fn() -> bool) {
    until_for(Duration::from_secs(2), condition).await;
}

async fn until_for(limit: Duration, condition: impl Fn() -> bool) {
    timeout(limit, async {
        while !condition() {
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("test never reached the expected boundary");
}

#[tokio::test(start_paused = true)]
async fn stale_answers_asks_actions_and_parse_retries_require_a_new_read() {
    for pause in [true, false] {
        for reply in [CLICK, CLAIM, ASK, "invalid JSON"] {
            let w = Window::new(&[reply, ANSWER]);
            let (end, ()) = tokio::join!(w.run("What is visible?"), async {
                until(|| w.calls() == 1).await;
                // A real scroll moves the target even if the same control stays visible.
                if pause { w.pause() } else { w.scroll() }
            });
            assert_eq!(
                end,
                DriveEnd::Done {
                    answer: Some("Preview ready".into())
                }
            );
            assert_eq!(w.calls(), 2);
            // Two turns' reads, the read that checks the answer's view, and a moved plan's recheck.
            let recheck = usize::from(reply != "invalid JSON" && !pause);
            assert_eq!(w.snapshots(), 3 + recheck);
            assert!(w.clicks().is_empty());
            assert_eq!(w.model.0.requests()[1].1.messages.len(), 1);
        }
    }
}

/// A file, an address or a step that only reads the window stands when the window scrolled.
/// The person reads on, and the agent does not start over.
#[tokio::test(start_paused = true)]
async fn a_plan_that_needs_no_window_stands_when_the_view_moved() {
    let file = r#"{"note":"Reading","actions":[{"do":"file","op":"read","name":"Work/plan.txt"}],"done":false}"#;
    let find =
        r#"{"note":"Finding","actions":[{"do":"find","text":"Preview ready"}],"done":false}"#;
    // Each case: the plan, and what the next turn is told the step did.
    for (plan, told) in [(file, "file read Work/plan.txt"), (find, "find")] {
        let w = Window::new(&[plan, ANSWER, ANSWER]);
        tokio::join!(w.run("What is in my plan?"), async {
            until(|| w.calls() == 1).await;
            w.wheel();
        });
        let second = format!("{:?}", w.model.0.requests()[1].1.messages);
        let history = second.split("<history>").nth(1).unwrap_or_default();
        assert!(history.contains(told), "{told}: {second}");
    }
}

/// Live 2026-12-20: opening TextEdit "failed: that control changed or moved", because the person
/// scrolled the window in front a moment after the plan. Opening an app uses nothing of it.
#[tokio::test(start_paused = true)]
async fn an_app_opens_while_the_person_scrolls_the_window_in_front() {
    let open = r#"{"note":"Opening","actions":[{"do":"open","app":"Ledger"}],"done":false}"#;
    for after in [0, 20, 60, 110] {
        let w = Window::new(&[open, ANSWER, ANSWER]);
        let mut other = w.driver.snapshot_of(WIN).unwrap();
        other.info.win.pid += 1;
        other.info.win.window_id += 1;
        other.info.app_name = "Ledger".into();
        other.info.bundle_id = "org.example.ledger".into();
        other.info.title = "Accounts".into();
        other.info.focused = false;
        // This host takes no leases of its own.
        {
            let mut leases = w.ctx.leases.lock().unwrap();
            leases.acquire("A", other.info.win).unwrap();
        }
        w.driver.add_window(other);
        let (end, ()) = tokio::join!(w.run("What is in my accounts?"), async {
            until(|| w.calls() == 1).await;
            sleep(Duration::from_millis(after)).await;
            for _ in 0..8 {
                w.wheel();
                sleep(Duration::from_millis(30)).await;
            }
        });
        assert!(w.calls() > 1, "{after}: {end:?}");
        let second = format!("{:?}", w.model.0.requests()[1].1.messages);
        assert!(second.contains("done: now in Ledger"), "{after}: {second}");
    }
}

/// Looks the person's own scrolling spoiled are not turns the agent used up, and after one it
/// waits until the window is left alone, so it never plans over and over for a moving view.
#[tokio::test(start_paused = true)]
async fn a_view_that_keeps_moving_uses_up_no_turns_and_is_waited_for() {
    let mut w = Window::new(&[CLICK, CLICK, CLICK, ANSWER]);
    Arc::make_mut(&mut w.ctx.cfg).drive.max_turns = 1;
    let (end, ()) = tokio::join!(w.run("What is visible?"), async {
        until(|| w.calls() == 1).await;
        for _ in 0..40 {
            w.wheel();
            sleep(Duration::from_millis(250)).await;
        }
    });
    assert!(w.calls() <= 3, "{} plans", w.calls());
    assert!(
        !matches!(&end, DriveEnd::Stopped(why) if why == crate::copy::DRIVE_BUDGET && w.clicks().is_empty()),
        "{end:?}"
    );
}

/// A scroll outside the target can refresh element tokens without changing the planned click.
#[tokio::test(start_paused = true)]
async fn a_click_stands_when_a_fresh_read_shows_its_target_unchanged() {
    let w = Window::new(&[CLICK, DONE]);
    w.driver
        .on_click("fresh", |s| s.elements[0].value = Some("1".into()));
    let (end, ()) = tokio::join!(w.run(TASK), async {
        until(|| w.calls() == 1).await;
        w.update(|s| {
            s.elements[3].frame.y += 20.;
            s.elements[0].token = "fresh".into();
        });
        w.wheel();
    });
    assert_eq!(end, DriveEnd::Done { answer: None });
    assert_eq!(w.clicks(), ["fresh"]);
    assert_eq!(w.calls(), 2);
}

/// A title change means the same-looking button may act on another document.
#[tokio::test(start_paused = true)]
async fn the_same_button_in_another_document_is_never_clicked() {
    let w = Window::new(&[CLICK, ANSWER]);
    let (end, ()) = tokio::join!(w.run("What is visible?"), async {
        until(|| w.calls() == 1).await;
        w.update(|s| s.info.title = "Different document".into());
        w.wheel();
    });
    assert!(matches!(end, DriveEnd::Done { .. }));
    assert!(w.clicks().is_empty());
    assert_eq!(w.calls(), 2);
}

/// A changed target, or a click by a spot with no pixels to find it by, is never sent from a moved view.
#[tokio::test(start_paused = true)]
async fn a_moved_target_or_a_spot_click_is_planned_again() {
    const SPOT: &str = r#"{"actions":[{"do":"click","at":[40,80]}]}"#;
    // A changed control and stale pixel coordinates both require another plan.
    for (reply, change) in [(CLICK, true), (SPOT, false)] {
        let w = Window::new(&[reply, ANSWER]);
        let (end, ()) = tokio::join!(w.run("What is visible?"), async {
            until(|| w.calls() == 1).await;
            // Keep the screen identical for the coordinate case.
            if change {
                w.update(|s| s.elements[0].label = "Outline".into());
            }
            w.wheel();
        });
        assert!(matches!(end, DriveEnd::Done { .. }), "{end:?}");
        assert!(w.clicks().is_empty());
        assert_eq!(w.calls(), 2);
        assert_eq!(w.model.0.requests()[1].1.messages.len(), 1);
    }
}

/// A click at a drawn spot follows it when the person scrolls, and only when it is still there.
#[tokio::test(start_paused = true)]
async fn a_spot_click_follows_what_a_scroll_moved() {
    const SPOT: &str = r#"{"actions":[{"do":"click","at":[300,240]}]}"#;
    // Each case: how far the content went up, and where the click then lands.
    for (up, lands) in [(40, Some((300., 200.))), (400, None)] {
        let mut w = Window::new(&[SPOT, ANSWER, ANSWER, ANSWER]);
        // Pictures go only to a model that sees.
        w.ctx.llm = Some(Arc::new(LlmRouter::new(
            Default::default(),
            Some(w.model.clone()),
            w.model.clone(),
            true,
        )));
        // The window's pixels are read only where a text reader is set up.
        w.ctx.ocr = Some(Arc::new(crate::vision::FakeOcr::new(Vec::new())));
        // One button is too little to tell what the window draws.
        w.update(|s| s.elements.truncate(1));
        w.driver
            .set_capture(WIN, track::capture(710, 480, |x, y| (x, y)));
        tokio::join!(w.run("What is visible?"), async {
            until(|| w.calls() == 1).await;
            w.driver
                .set_capture(WIN, track::capture(710, 480, |x, y| (x, y + up)));
            w.wheel();
        });
        let clicked = w.driver.calls().into_iter().find_map(|c| match c {
            DriverCall::ClickPoint { x, y, .. } => Some((x, y)),
            _ => None,
        });
        assert_eq!(clicked, lands, "{up}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_lost_lease_is_terminal_even_when_the_same_agent_reacquires_it() {
    for next in [None, Some("A"), Some("B")] {
        let w = Window::new(&[CLAIM]);
        let (end, ()) = tokio::join!(w.run("What is visible?"), async {
            until(|| w.calls() == 1).await;
            let mut leases = w.ctx.leases.lock().unwrap();
            leases.release("A", WIN);
            if let Some(agent) = next {
                leases.acquire(agent, WIN).unwrap();
            }
        });
        assert!(matches!(end, DriveEnd::Stopped(_)));
        assert_eq!(w.calls(), 1);
    }
    let w = Window::new(&[CLAIM]);
    w.ctx.leases.lock().unwrap().release("A", WIN);
    assert!(matches!(w.run(TASK).await, DriveEnd::Stopped(_)));
    assert_eq!(w.snapshots(), 0);
}

#[tokio::test(start_paused = true)]
async fn stale_verification_never_resends_an_action_or_uses_a_stale_answer() {
    let w = Window::new(&[CLICK, CLAIM, DONE]);
    w.driver
        .on_click("z0", |s| s.elements[0].value = Some("1".into()));
    let (end, ()) = tokio::join!(w.run(TASK), async {
        until(|| w.calls() == 2).await;
        // The claim was judged from a view that is gone.
        w.scroll();
    });
    assert_eq!(end, DriveEnd::Done { answer: None });
    assert_eq!(w.clicks(), ["z0"]);
    assert_eq!(w.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn safe_and_risky_steps_cannot_dispatch_after_a_quick_pause_or_wheel() {
    for risky in [false, true] {
        for pause in [false, true] {
            let w = Window::new(&[CLICK, ASK, ASK]);
            if risky {
                w.update(|s| s.elements[0].label = "Send".into());
            }
            let (end, ()) = tokio::join!(w.run(if risky { "Send" } else { TASK }), async {
                until(|| w.snapshots() >= 2).await;
                if pause { w.pause() } else { w.wheel() }
            });
            assert!(matches!(end, DriveEnd::Asked(_)), "{end:?}");
            assert!(w.clicks().is_empty());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn another_windows_wheel_or_lease_change_does_not_discard_this_plan() {
    let w = Window::new(&[CLICK, DONE]);
    let (end, ()) = tokio::join!(w.run(TASK), async {
        until(|| w.calls() == 1).await;
        let mut leases = w.ctx.leases.lock().unwrap();
        let id = WindowRef {
            window_id: WIN.window_id + 1,
            ..WIN
        };
        leases.acquire("B", id).unwrap();
        leases.touched(id);
        leases.release("B", id);
    });
    assert_eq!(end, DriveEnd::Done { answer: None });
    assert_eq!(w.clicks(), ["z0"]);
}

#[tokio::test(start_paused = true)]
async fn a_lost_receipt_during_a_pause_still_ends_the_batch() {
    let w = Window::new(&[CLICK, CLICK, DONE]);
    w.driver.set_latency_for("click", Duration::from_millis(50));
    w.driver
        .fail_on("click", wingsuit_hands::DriverError::Timeout);
    let (end, ()) = tokio::join!(w.run(TASK), async {
        until(|| !w.clicks().is_empty()).await;
        w.pause();
    });
    assert!(
        matches!(end, DriveEnd::Ended(StepOutcome::Blocked(_))),
        "{end:?}"
    );
    assert_eq!(w.clicks(), ["z0"]);
    assert_eq!(w.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_changed_recipient_during_preview_invalidates_approval() {
    for change in [false, true] {
        let w = Window::new(&[CLICK, ASK, ASK]);
        w.update(|s| s.elements[0].label = "Send".into());
        let (end, ()) = tokio::join!(w.run("Send"), async {
            until(|| w.snapshots() >= 2).await;
            if change {
                w.update(|s| s.elements[3].value = Some("Other recipient".into()));
            }
        });
        assert!(matches!(end, DriveEnd::Asked(_)), "{end:?}");
        assert_eq!(w.clicks().len(), usize::from(!change));
    }
}

/// The person types or scrolls in the window in front all the while.
async fn keeps_working(w: &Window, for_ms: u64) {
    for _ in 0..for_ms / 50 {
        w.wheel();
        sleep(Duration::from_millis(50)).await;
    }
}

/// Live 2026-12-20: "fill in the form at this address" stood still for 43 s, because the person
/// was typing in another app and each look at it waited for them to stop. What is in a window
/// they work in is not shown, and the agent goes on elsewhere.
#[tokio::test(start_paused = true)]
async fn the_person_working_in_front_does_not_hold_up_a_goal_elsewhere() {
    let file = r#"{"note":"Reading","actions":[{"do":"file","op":"read","name":"Work/plan.txt"}],"done":false}"#;
    let w = Window::new(&[file, ANSWER, ANSWER]);
    w.driver
        .set_latency_for("snapshot", Duration::from_millis(400));
    let started = tokio::time::Instant::now();
    let first = async {
        until_for(Duration::from_secs(60), || w.calls() == 1).await;
        started.elapsed()
    };
    let took = tokio::select! {
        biased;
        took = first => took,
        end = w.run("What is in my plan?") => panic!("{end:?}"),
        () = keeps_working(&w, 60_000) => panic!("nothing was planned in a minute"),
    };
    assert!(took < Duration::from_secs(4), "{took:?}");
    let seen = format!("{:?}", w.model.0.requests()[0].1.messages);
    assert!(seen.contains("working in this window right now"), "{seen}");
    assert!(!seen.contains("Private draft"), "{seen}");
    assert!(!seen.contains("Contours\\\""), "{seen}");
}

/// A goal in the very window they work in: the agent waits for them, sees the window once they
/// pause, and presses nothing before that.
#[tokio::test(start_paused = true)]
async fn a_goal_in_the_window_the_person_works_in_waits_for_them() {
    const WAIT: &str = r#"{"note":"Waiting","actions":[{"do":"wait"}],"done":false}"#;
    let w = Window::new(&[CLICK, WAIT, CLICK, DONE, DONE, DONE]);
    w.driver
        .set_latency_for("snapshot", Duration::from_millis(400));
    let (_, ()) = tokio::join!(w.run(TASK), async {
        keeps_working(&w, 12_000).await;
        assert!(
            w.clicks().is_empty(),
            "pressed in a window they were working in"
        );
        assert!(w.calls() <= 2, "{} plans", w.calls());
    });
    let turns = w.model.0.requests();
    let said = |i: usize| format!("{:?}", turns[i].1.messages);
    assert!(said(0).contains("working in this window"), "{}", said(0));
    assert!(said(1).contains("Contours"), "{}", said(1));
    assert_eq!(w.clicks(), ["z0"]);
}

/// A click every 1.5 s leaves gaps that look quiet but are too short to finish a look.
/// The agent then plans without that window instead of looking again and again.
#[tokio::test(start_paused = true)]
async fn a_person_who_keeps_coming_back_to_the_window_does_not_hold_up_a_goal_elsewhere() {
    let file = r#"{"note":"Reading","actions":[{"do":"file","op":"read","name":"Work/plan.txt"}],"done":false}"#;
    let w = Window::new(&[file, ANSWER, ANSWER]);
    // A look takes longer than what is left of a gap once the window has been quiet.
    w.driver
        .set_latency_for("snapshot", Duration::from_millis(900));
    let clicks = async {
        // One click every 1.5 s, for a minute.
        for _ in 0..40 {
            w.wheel();
            sleep(Duration::from_millis(1500)).await;
        }
    };
    tokio::select! {
        biased;
        () = until_for(Duration::from_secs(15), || w.calls() == 1) => {}
        end = w.run("What is in my plan?") => panic!("{end:?}"),
        () = clicks => panic!("nothing was planned in a minute"),
    }
    let seen = format!("{:?}", w.model.0.requests()[0].1.messages);
    assert!(seen.contains("working in this window right now"), "{seen}");
}

/// A click that changed nothing on screen makes no answer untrue.
#[tokio::test(start_paused = true)]
async fn an_answer_stands_when_a_fresh_read_shows_the_same_view() {
    let w = Window::new(&[ANSWER]);
    let (end, ()) = tokio::join!(w.run("What is visible?"), async {
        until(|| w.calls() == 1).await;
        w.wheel();
    });
    let answer = Some("Preview ready".into());
    assert_eq!(end, DriveEnd::Done { answer });
    assert_eq!(w.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_destination_change_during_review_discards_the_proposed_send() {
    let proceed = r#"{"requested":"Sam","evidence":"Sam","reason":"The intended conversation is open.","expects_reply":false,"decision":"proceed"}"#;
    let w = Window::new(&[CLICK, proceed, ASK, ASK]);
    w.update(|s| {
        s.elements[0].label = "Send".into();
        s.elements[3].label = "Message Sam".into();
        s.elements.push(element(4, "AXHeading", "Sam"));
    });
    let (end, ()) = tokio::join!(w.run("Send the draft to Sam"), async {
        until(|| w.calls() == 2).await;
        w.update(|s| {
            s.elements[3].label = "Message Alex".into();
            s.elements[4].label = "Alex".into();
        });
    });
    assert!(matches!(end, DriveEnd::Asked(_)), "{end:?}");
    assert!(w.clicks().is_empty());
}
