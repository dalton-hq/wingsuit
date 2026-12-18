//! One agent step: snapshot → list → decide → commit rules → show → confirm → act → check.
//!
//! Every timing test runs on paused tokio time. Span ordering is asserted through record and
//! call order, because spans read the real clock (`now_ns`), not tokio's.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use wingsuit_decide::{
    Answer, DecideError, FakeDecider, Question, Router, SystemOneRequest, SystemOneResponse,
};
use wingsuit_eyes::candidates::build;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_hands::{Driver, DriverError};
use wingsuit_pilot::agent::{AgentCtx, AgentInput};
use wingsuit_pilot::commit::{Phase, Thresholds};
use wingsuit_pilot::config::{ListenMode, PilotConfig};
use wingsuit_pilot::copy;
use wingsuit_pilot::risk::{RiskCategory, category};
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_pilot::ui::{RecordingUi, UiOut};
use wingsuit_proto::messages::{AgentState, BarKind, BarState, CoreMsg, Mark};
use wingsuit_proto::screen::{ActionKind, Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, Span, Tracer, names};

// ---------------------------------------------------------------- fixture

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn el(idx: u32, role: &str, label: &str, frame: Rect) -> Element {
    Element {
        selected: false,
        idx,
        token: format!("s1:{idx}"),
        role: role.into(),
        label: label.into(),
        value: None,
        frame,
        enabled: true,
        focused: false,
        path: format!("0/{idx}"),
        secure: false,
    }
}

fn r(x: f64, y: f64) -> Rect {
    Rect {
        x,
        y,
        w: 80.0,
        h: 24.0,
    }
}

const MAIL: WindowRef = WindowRef {
    pid: 1,
    window_id: 2,
};

/// The PDF's Mail window (Task 5), plus "Reply" and "Flag" buttons.
fn mail() -> WindowSnapshot {
    let mut area = el(
        3,
        "AXTextArea",
        "Your reply",
        Rect {
            x: 20.0,
            y: 200.0,
            w: 600.0,
            h: 200.0,
        },
    );
    area.value = Some("Hi Dana, ".into());
    area.focused = true;
    let mut archive = el(6, "AXButton", "Archive", r(500.0, 20.0));
    archive.enabled = false;
    WindowSnapshot {
        info: WindowInfo {
            win: MAIL,
            app_name: "Mail".into(),
            bundle_id: "com.apple.mail".into(),
            title: "Re: Thursday".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            focused: true,
        },
        elements: vec![
            el(0, "AXButton", "Save draft", r(100.0, 20.0)),
            el(1, "AXButton", "Send", r(200.0, 20.0)),
            el(2, "AXStaticText", "Dana", r(20.0, 60.0)),
            area,
            el(4, "AXButton", "Reply", r(300.0, 20.0)),
            el(5, "AXButton", "Flag", r(400.0, 20.0)),
            archive,
        ],
        t_ns: 1,
    }
}

fn one_password() -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: WindowRef {
                pid: 7,
                window_id: 70,
            },
            app_name: "1Password".into(),
            bundle_id: "com.1password.1password".into(),
            title: "Vault".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            focused: true,
        },
        elements: vec![el(0, "AXButton", "Copy password", r(10.0, 10.0))],
        t_ns: 1,
    }
}

fn token_of(label: &str) -> String {
    mail()
        .elements
        .iter()
        .find(|e| e.label == label)
        .map(|e| e.token.clone())
        .unwrap()
}

fn frame_of(label: &str) -> Rect {
    mail()
        .elements
        .iter()
        .find(|e| e.label == label)
        .map(|e| e.frame)
        .unwrap()
}

// ---------------------------------------------------------------- scripted decider

/// What the fake picker answers. The element is found by its label, so the tests do not depend
/// on candidate order.
#[derive(Clone, Copy)]
struct Script {
    label: Option<&'static str>,
    conf: f32,
    action: &'static str,
    action_conf: f32,
    /// 0-based risk level (0 = nothing changes .. 4 = sends, deletes, pays or posts).
    risk_level: u32,
}

fn pick(label: &'static str, conf: f32, action: &'static str) -> Script {
    Script {
        label: Some(label),
        conf,
        action,
        action_conf: 0.95,
        risk_level: 1,
    }
}

fn choice(criteria: &wingsuit_decide::wire::Criteria, best: &str, p: f32) -> Answer {
    let rest = if criteria.len() > 1 {
        (1.0 - p) / (criteria.len() - 1) as f32
    } else {
        0.0
    };
    Answer::Choice {
        best: best.to_string(),
        probs: criteria
            .keys()
            .map(|k| (k.clone(), if k == best { p } else { rest.min(p - 0.01) }))
            .collect(),
    }
}

/// Answers keyed on the question set: a bundle with an `action` question is the pick bundle,
/// anything else is the quick bundle.
fn respond(s: Script, req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
    let mut answers = std::collections::BTreeMap::new();
    for (id, q) in &req.questions {
        let a = match (id.as_str(), q) {
            ("element", Question::Choice { criteria, .. }) => {
                let best = s
                    .label
                    .and_then(|l| {
                        criteria
                            .iter()
                            .find(|(_, line)| line.contains(&format!("\"{l}\"")))
                            .map(|(k, _)| k.clone())
                    })
                    .unwrap_or_else(|| criteria.keys().next().unwrap().clone());
                choice(criteria, &best, s.conf)
            }
            ("action", Question::Choice { criteria, .. }) => {
                choice(criteria, s.action, s.action_conf)
            }
            ("kind", Question::Choice { criteria, .. }) => choice(criteria, "command", 0.9),
            (_, Question::Choice { criteria, .. }) => {
                choice(criteria, &criteria.keys().next().unwrap().clone(), 0.9)
            }
            ("for_me", Question::Noul { .. }) => Answer::Noul { yes: 0.9 },
            (_, Question::Noul { .. }) => Answer::Noul { yes: 0.1 },
            (_, Question::Score { criteria, .. }) => Answer::Score {
                best: s.risk_level,
                probs: (0..criteria.len())
                    .map(|i| if i as u32 == s.risk_level { 0.8 } else { 0.05 })
                    .collect(),
            },
        };
        answers.insert(id.clone(), a);
    }
    Ok(SystemOneResponse {
        answers,
        server_ms: None,
    })
}

fn decider(s: Script) -> FakeDecider {
    FakeDecider::new(move |req| respond(s, req))
}

// ---------------------------------------------------------------- harness

/// Records everything like `RecordingUi`, and also how many driver clicks had happened when
/// each ghost cursor was drawn.
struct ProbeUi {
    rec: RecordingUi,
    driver: Arc<FakeDriver>,
    clicks_at_cursor: Mutex<Vec<usize>>,
}

impl UiOut for ProbeUi {
    fn send(&self, msg: CoreMsg) {
        if let CoreMsg::OverlayDraw {
            mark: Mark::GhostCursor { .. },
            ..
        } = &msg
        {
            let n = clicks(&self.driver).len();
            self.clicks_at_cursor.lock().unwrap().push(n);
        }
        self.rec.send(msg);
    }
}

struct H {
    driver: Arc<FakeDriver>,
    decider: Arc<FakeDecider>,
    ui: Arc<ProbeUi>,
    sink: Arc<MemorySink>,
    ctx: Arc<AgentCtx>,
    tx: mpsc::Sender<AgentInput>,
}

/// The default driver: the Mail and 1Password windows.
fn mail_driver() -> Arc<FakeDriver> {
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(mail());
    driver.add_window(one_password());
    driver
}

fn harness_with(decider: FakeDecider, cfg: PilotConfig) -> H {
    harness_on(mail_driver(), decider, cfg)
}

/// A harness over a driver the test set up (and may change from inside the decider).
fn harness_on(driver: Arc<FakeDriver>, decider: FakeDecider, cfg: PilotConfig) -> H {
    let decider = Arc::new(decider);
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let ui = Arc::new(ProbeUi {
        rec: RecordingUi::default(),
        driver: driver.clone(),
        clicks_at_cursor: Mutex::new(Vec::new()),
    });
    let (ctx, tx) = AgentCtx::new(
        "A",
        driver.clone() as Arc<dyn Driver>,
        router,
        ui.clone() as Arc<dyn UiOut>,
        tracer,
        Arc::new(cfg),
    );
    H {
        driver,
        decider,
        ui,
        sink,
        ctx: Arc::new(ctx),
        tx,
    }
}

fn harness(s: Script) -> H {
    harness_with(decider(s), PilotConfig::default())
}

fn intent(text: &str, phase: Phase) -> Intent {
    Intent {
        utterance: 1,
        text: text.into(),
        hint: None,
        dictation: None,
        keys: None,
        phase,
    }
}

fn mail_win() -> WindowInfo {
    mail().info
}

async fn run(h: &H, intent: &Intent) -> StepOutcome {
    run_step(&h.ctx, &mail_win(), intent).await
}

fn spawn(h: &H, win: WindowInfo, intent: Intent) -> JoinHandle<StepOutcome> {
    let ctx = h.ctx.clone();
    tokio::spawn(async move { run_step(&ctx, &win, &intent).await })
}

fn clicks(driver: &FakeDriver) -> Vec<String> {
    driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { target, .. } => Some(target.token),
            _ => None,
        })
        .collect()
}

/// Calls that change something in another app.
fn actions(driver: &FakeDriver) -> Vec<DriverCall> {
    driver
        .calls()
        .into_iter()
        .filter(|c| {
            !matches!(
                c,
                DriverCall::ListWindows
                    | DriverCall::ListApps
                    | DriverCall::Snapshot { .. }
                    | DriverCall::CapturePng { .. }
                    | DriverCall::MenuCommands { .. }
            )
        })
        .collect()
}

fn snapshots(driver: &FakeDriver) -> usize {
    driver
        .calls()
        .iter()
        .filter(|c| matches!(c, DriverCall::Snapshot { .. }))
        .count()
}

fn spans(h: &H, name: &str) -> Vec<Span> {
    h.sink
        .spans()
        .into_iter()
        .filter(|s| s.name == name)
        .collect()
}

fn span_index(h: &H, name: &str) -> usize {
    h.sink
        .spans()
        .iter()
        .position(|s| s.name == name)
        .unwrap_or_else(|| panic!("no {name} span"))
}

fn bars(h: &H) -> Vec<BarState> {
    h.ui.rec.bars()
}

fn marks(h: &H) -> Vec<Mark> {
    h.ui.rec.marks()
}

/// `(id, mark)` for every mark drawn.
fn draws(h: &H) -> Vec<(u64, Mark, Option<u32>)> {
    h.ui.rec
        .msgs()
        .into_iter()
        .filter_map(|m| match m {
            CoreMsg::OverlayDraw { id, mark, ttl_ms } => Some((id, mark, ttl_ms)),
            _ => None,
        })
        .collect()
}

fn cleared(h: &H) -> Vec<Option<u64>> {
    h.ui.rec
        .msgs()
        .into_iter()
        .filter_map(|m| match m {
            CoreMsg::OverlayClear { id } => Some(id),
            _ => None,
        })
        .collect()
}

fn badges(h: &H) -> Vec<Mark> {
    marks(h)
        .into_iter()
        .filter(|m| matches!(m, Mark::Badges { .. }))
        .collect()
}

fn confirms(h: &H) -> Vec<Mark> {
    marks(h)
        .into_iter()
        .filter(|m| matches!(m, Mark::Confirm { .. }))
        .collect()
}

fn speaks(h: &H) -> Vec<String> {
    h.ui.rec
        .msgs()
        .into_iter()
        .filter_map(|m| match m {
            CoreMsg::Speak { text } => Some(text),
            _ => None,
        })
        .collect()
}

/// Polls (in paused time) until `cond` holds.
async fn until(cond: impl Fn() -> bool) {
    for _ in 0..10_000 {
        if cond() {
            return;
        }
        tokio::time::sleep(ms(1)).await;
    }
    panic!("condition never held");
}

// ---------------------------------------------------------------- config and risk categories

#[test]
fn config_defaults_match_brief() {
    let c = PilotConfig::default();
    assert_eq!(c.thresholds, Thresholds::default());
    assert_eq!(c.countdown_ms, 3000);
    assert_eq!(
        c.confirm,
        BTreeSet::from([
            RiskCategory::Send,
            RiskCategory::Delete,
            RiskCategory::Pay,
            RiskCategory::Post,
            RiskCategory::Other,
        ])
    );
    assert_eq!(c.cursor_speed_ms, 180);
    assert_eq!(c.mark_ttl_ms, 4000);
    assert_eq!(c.max_pick, 40);
    assert_eq!(c.max_quick, 20);
    assert_eq!(c.decide_timeout_ms, 1500);
    assert_eq!(c.loop_limit, 3);
    assert!(c.capture_only_leased);
    assert_eq!(c.blackout, wingsuit_eyes::blackout::Blackout::default_ids());
    assert_eq!(c.listen_mode, ListenMode::Hold);
    assert!(!c.dry_run);
    assert_eq!(c.picker_name, "Kev");
    assert!(!c.speak_confirms);
    assert_eq!(c.training_log, None);
    assert!(
        !c.headless,
        "a shell is attached unless the runtime says otherwise"
    );
}

#[test]
fn other_category_is_always_confirmed() {
    let mut c = PilotConfig::default();
    c.confirm.clear();
    assert!(c.needs_confirm(RiskCategory::Other));
    assert!(!c.needs_confirm(RiskCategory::Send));
    c.confirm.insert(RiskCategory::Send);
    assert!(c.needs_confirm(RiskCategory::Send));
}

#[test]
fn risk_categories_follow_the_lists() {
    use RiskCategory::*;
    for l in [
        "Send",
        "Send now",
        "Reply all",
        "Forward",
        "Submit",
        "Transfer",
    ] {
        assert_eq!(category(l, None), Some(Send), "{l}");
    }
    for k in ["cmd+return", "cmd+enter", "cmd+shift+d", "⌘⇧d"] {
        assert_eq!(category("Mail", Some(k)), Some(Send), "{k}");
    }
    for l in [
        "Delete",
        "Delete forever",
        "Remove",
        "Move to Trash",
        "Trash",
        "Empty Trash",
        "Erase",
        "Discard",
        "Overwrite",
        "Replace All",
    ] {
        assert_eq!(category(l, None), Some(Delete), "{l}");
    }
    for k in ["cmd+delete", "cmd+backspace", "shift+cmd+delete"] {
        assert_eq!(category("Finder", Some(k)), Some(Delete), "{k}");
    }
    for l in [
        "Pay",
        "Pay now",
        "Buy",
        "Buy now",
        "Purchase",
        "Place order",
        "Order",
        "Checkout",
    ] {
        assert_eq!(category(l, None), Some(Pay), "{l}");
    }
    for l in ["Post", "Publish", "Tweet"] {
        assert_eq!(category(l, None), Some(Post), "{l}");
    }
    for l in ["Unsubscribe", "Sign out", "Log out"] {
        assert_eq!(category(l, None), Some(Other), "{l}");
    }
    assert_eq!(category("Reply", None), None);
    assert_eq!(category("Save draft", None), None);
    assert_eq!(category("Sender", None), None);
    // Words from two categories: always confirmed.
    assert_eq!(category("Submit order", None), Some(Other));
}

// ---------------------------------------------------------------- the step

#[tokio::test(start_paused = true)]
async fn clicks_reply_with_overlay_before_action() {
    let h = harness(pick("Reply", 0.9, "click"));
    h.driver.on_click(&token_of("Reply"), |s| {
        s.info.title = "Re: Re: Thursday".into();
    });
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert_eq!(
        out,
        StepOutcome::Done {
            action: ActionKind::Click,
            label: "Reply".into(),
            n: 1,
            changed: true,
        }
    );
    assert_eq!(clicks(&h.driver), vec![token_of("Reply")]);

    // The ghost cursor was drawn before any click, at Reply's center.
    assert_eq!(*h.ui.clicks_at_cursor.lock().unwrap(), vec![0]);
    let (cx, cy) = frame_of("Reply").center();
    let cursor = draws(&h)
        .into_iter()
        .find(|(_, m, _)| matches!(m, Mark::GhostCursor { .. }))
        .unwrap();
    assert_eq!(
        cursor.1,
        Mark::GhostCursor {
            agent: "A".into(),
            x: cx,
            y: cy,
            label: "A · Clicking Reply".into(),
            state: AgentState::Working,
        }
    );
    assert_eq!(cursor.2, Some(4000));

    let shown = &spans(&h, names::OVERLAY_SHOWN)[0];
    let action = &spans(&h, names::DRIVER_ACTION)[0];
    assert!(shown.start_ns < action.start_ns);
    assert!(span_index(&h, names::OVERLAY_SHOWN) < span_index(&h, names::DRIVER_ACTION));
    assert_eq!(action.attrs["action"], "click");
    assert_eq!(action.attrs["label"], "Reply");
    assert_eq!(action.attrs["n"], 1);
    assert_eq!(action.attrs["agent"], "A");
    assert_eq!(action.agent.as_deref(), Some("A"));
    assert_eq!(action.utterance, Some(1));

    // snapshot → candidates → … → verify, each traced.
    assert!(span_index(&h, names::DRIVER_SNAPSHOT) < span_index(&h, names::CANDIDATES));
    assert!(span_index(&h, names::DRIVER_ACTION) < span_index(&h, names::VERIFY));
    assert_eq!(snapshots(&h.driver), 2, "before and after");
}

#[tokio::test(start_paused = true)]
async fn decide_state_holds_app_window_and_focus_only() {
    let h = harness(pick("Reply", 0.9, "click"));
    run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    let reqs = h.decider.requests();
    let pick_req = reqs
        .iter()
        .find(|r| r.questions.contains_key("element"))
        .expect("a pick bundle");
    assert!(pick_req.state.contains("click reply"));
    assert!(pick_req.state.contains("Mail"));
    assert!(pick_req.state.contains("Re: Thursday"));
    assert!(pick_req.state.contains("Your reply"), "the focused element");
    // The numbered list goes only into the element criteria.
    for r in &reqs {
        assert!(!r.state.contains("button \"Reply\""), "{}", r.state);
        assert!(!r.state.contains("1. "), "{}", r.state);
    }
    let Question::Choice { criteria, .. } = &pick_req.questions["element"] else {
        panic!("element is a choice");
    };
    let list = build(&mail(), "click reply", None, 40);
    let sent: std::collections::BTreeMap<String, String> = criteria
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    assert_eq!(sent, list.options());
    assert!(criteria.iter().any(|(_, l)| l.contains("button \"Reply\"")));
}

#[tokio::test(start_paused = true)]
async fn risky_send_waits_for_countdown_then_clicks() {
    let h = harness(pick("Send", 0.9, "click"));
    let start = Instant::now();
    let task = spawn(&h, mail_win(), intent("send it", Phase::EndOfTurn));
    // Cursor glide (180 ms), then the 3000 ms countdown.
    tokio::time::sleep(ms(180 + 2990)).await;
    assert!(clicks(&h.driver).is_empty(), "no click before 3000 ms");
    assert_eq!(confirms(&h).len(), 1);
    let out = task.await.unwrap();
    assert!(start.elapsed() >= ms(180 + 3000));
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(clicks(&h.driver), vec![token_of("Send")]);

    assert_eq!(
        confirms(&h)[0],
        Mark::Confirm {
            agent: "A".into(),
            rect: frame_of("Send"),
            title: copy::confirm_title("send", Some("it"), 3000),
            subtitle: copy::CONFIRM_SUBTITLE.into(),
            countdown_ms: 3000,
        }
    );
    let confirm_bar = bars(&h)
        .into_iter()
        .find(|b| b.kind == BarKind::Confirm)
        .unwrap();
    assert_eq!(confirm_bar.text, "Sending it in 3 s");
    assert_eq!(confirm_bar.countdown_ms, Some(3000));
    assert!(span_index(&h, names::CONFIRM_START) < span_index(&h, names::DRIVER_ACTION));
    assert!(speaks(&h).is_empty(), "speak_confirms is off by default");
}

#[tokio::test(start_paused = true)]
async fn stop_during_countdown_prevents_click() {
    let h = harness(pick("Send", 0.9, "click"));
    let task = spawn(&h, mail_win(), intent("send it", Phase::EndOfTurn));
    tokio::time::sleep(ms(180 + 2900)).await;
    assert_eq!(confirms(&h).len(), 1, "in the countdown");
    h.ctx.cancel.cancel();
    let out = task.await.unwrap();
    assert_eq!(out, StepOutcome::Cancelled);
    assert!(clicks(&h.driver).is_empty());
    assert!(actions(&h.driver).is_empty());

    // The cursor and the confirm mark are both cleared, and the bar goes idle.
    let ids: Vec<u64> = draws(&h).into_iter().map(|(id, _, _)| id).collect();
    let cleared = cleared(&h);
    for id in ids {
        assert!(cleared.contains(&Some(id)), "mark {id} not cleared");
    }
    assert_eq!(bars(&h).last().unwrap().kind, BarKind::Idle);
}

#[tokio::test(start_paused = true)]
async fn stop_while_decider_hangs() {
    let h = harness_with(
        decider(pick("Reply", 0.9, "click")).with_delay(Duration::from_secs(10)),
        PilotConfig::default(),
    );
    let start = Instant::now();
    let task = spawn(&h, mail_win(), intent("click reply", Phase::EndOfTurn));
    tokio::time::sleep(ms(100)).await;
    h.ctx.cancel.cancel();
    let out = task.await.unwrap();
    assert_eq!(out, StepOutcome::Cancelled);
    assert!(
        start.elapsed() <= ms(110),
        "cancelled at {:?}",
        start.elapsed()
    );
    assert!(actions(&h.driver).is_empty());
}

#[tokio::test(start_paused = true)]
async fn decide_timeout_waits_on_picker() {
    let h = harness_with(
        decider(pick("Reply", 0.9, "click")).with_delay(Duration::from_secs(10)),
        PilotConfig::default(),
    );
    let start = Instant::now();
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    // Slow is not dead: a Kev paging its weights back in after idling is still running. It
    // gets five times the decide timeout before the step gives up.
    let text = "Kev is slow to answer right now. Try again.";
    assert_eq!(out, StepOutcome::Waiting(text.into()));
    assert_eq!(start.elapsed(), ms(7500));
    assert!(actions(&h.driver).is_empty());
    let all = bars(&h);
    assert!(
        all.iter().any(|b| b.kind == BarKind::Thinking
            && b.text == "Kev is slow right now. Still working on it."),
        "past the decide timeout the bar says it is still working: {all:?}"
    );
    let bar = all.last().cloned().unwrap();
    assert_eq!(bar.kind, BarKind::Waiting);
    assert_eq!(bar.text, text);
}

/// A Kev slower than the decide timeout but inside the patience still acts: the user never
/// re-asks for something Kev was about to answer.
#[tokio::test(start_paused = true)]
async fn a_slow_picker_inside_the_patience_still_acts() {
    let h = harness_with(
        decider(pick("Reply", 0.9, "click")).with_delay(Duration::from_secs(3)),
        PilotConfig::default(),
    );
    let start = Instant::now();
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert!(
        !matches!(out, StepOutcome::Waiting(_)),
        "a 3 s answer is used, not dropped: {out:?}"
    );
    assert!(start.elapsed() >= ms(3000));
    assert_eq!(actions(&h.driver).len(), 1, "it clicked Reply");
}

/// The quick answers came back, so the picker is up: a pick that failed is a slow one.
#[tokio::test(start_paused = true)]
async fn a_failed_pick_with_quick_answers_says_slow() {
    let s = pick("Reply", 0.9, "click");
    let h = harness_with(
        FakeDecider::new(move |req| {
            if req.questions.contains_key("element") {
                Err(DecideError::Timeout)
            } else {
                respond(s, req)
            }
        }),
        PilotConfig::default(),
    );
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert_eq!(
        out,
        StepOutcome::Waiting("Kev is slow to answer right now. Try again.".into())
    );
    assert!(actions(&h.driver).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_picker_that_is_not_running_says_so_when_quick_answers() {
    // A separate quick server answers; the picker refuses the connection. That is not "slow":
    // the user has to start it.
    let s = pick("Reply", 0.9, "click");
    let h = harness_with(
        FakeDecider::new(move |req| {
            if req.questions.contains_key("element") {
                Err(DecideError::Unavailable("connection refused".into()))
            } else {
                respond(s, req)
            }
        }),
        PilotConfig::default(),
    );
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert_eq!(
        out,
        StepOutcome::Waiting("Kev isn't running. Run wingsuit models up.".into())
    );
    assert!(actions(&h.driver).is_empty());
}

#[tokio::test(start_paused = true)]
async fn low_confidence_asks_with_badges_then_uses_answer() {
    // Ruling 3b: below the 0.05 guess floor, with no LLM or vision configured, it asks.
    let h = harness(pick("Reply", 0.04, "click"));
    let text = "click the reply button";
    let list = build(&mail(), text, None, 40);
    let task = spawn(&h, mail_win(), intent(text, Phase::EndOfTurn));
    until(|| !badges(&h).is_empty()).await;

    let Mark::Badges {
        agent,
        badges: shown,
        question,
        hint,
        ..
    } = &badges(&h)[0]
    else {
        unreachable!()
    };
    assert_eq!(agent, "A", "the badges name the agent the answer goes to");
    assert_eq!(shown.len(), 4);
    for (i, b) in shown.iter().enumerate() {
        let c = &list.items[i];
        assert_eq!(b.n, c.n);
        let el = mail()
            .elements
            .into_iter()
            .find(|e| e.idx == c.element_idx)
            .unwrap();
        assert_eq!(b.rect, el.frame);
    }
    assert_eq!(question, "Which one?");
    assert_eq!(hint, &copy::badges_hint(4));
    let bar = bars(&h)
        .into_iter()
        .rfind(|b| b.kind == BarKind::Waiting)
        .unwrap();
    assert_eq!(
        format!("{} {}", bar.text, bar.detail.clone().unwrap_or_default()),
        "Which one? 1–4"
    );
    assert_eq!(bar.agents[0].state, AgentState::Waiting);
    assert!(clicks(&h.driver).is_empty(), "nothing fires while asking");

    h.tx.send(AgentInput::Answer(2)).await.unwrap();
    let out = task.await.unwrap();
    let c2 = list.by_n(2).unwrap();
    let el2 = mail()
        .elements
        .into_iter()
        .find(|e| e.idx == c2.element_idx)
        .unwrap();
    assert_eq!(clicks(&h.driver), vec![el2.token.clone()]);
    assert!(
        matches!(&out, StepOutcome::Done { n: 2, label, .. } if *label == el2.label),
        "{out:?}"
    );
    // The badges were cleared once answered.
    let badge_id = draws(&h)
        .into_iter()
        .find(|(_, m, _)| matches!(m, Mark::Badges { .. }))
        .map(|(id, _, ttl)| {
            assert_eq!(ttl, None, "badges persist until answered");
            id
        })
        .unwrap();
    assert!(cleared(&h).contains(&Some(badge_id)));
}

#[tokio::test(start_paused = true)]
async fn skip_ends_the_question_unanswered() {
    // Ruling 3b: below the 0.05 guess floor, with no LLM or vision configured, it asks.
    let h = harness(pick("Reply", 0.04, "click"));
    let task = spawn(&h, mail_win(), intent("click reply", Phase::EndOfTurn));
    until(|| !badges(&h).is_empty()).await;
    h.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
    assert!(actions(&h.driver).is_empty());
}

/// A Safe click (the reply field): only a Safe action retries after a stale element (fix round
/// 2, ruling 6); a state change asks at once (`state_change_never_retargets_…`).
#[tokio::test(start_paused = true)]
async fn stale_element_resnapshots_once_then_asks() {
    let h = harness(pick("Your reply", 0.9, "click"));
    h.driver
        .fail_on("click", DriverError::StaleElement("s1:3".into()));
    h.driver
        .fail_on("click", DriverError::StaleElement("s1:3".into()));
    let task = spawn(
        &h,
        mail_win(),
        intent("click the reply field", Phase::EndOfTurn),
    );
    until(|| !badges(&h).is_empty()).await;
    assert_eq!(clicks(&h.driver).len(), 2, "one try and one retry");
    assert_eq!(
        snapshots(&h.driver),
        1 + 2,
        "the first plus two re-snapshots"
    );

    h.tx.send(AgentInput::Skip).await.unwrap();
    let out = task.await.unwrap();
    assert_eq!(out, StepOutcome::Asked { answered: false });
    assert_eq!(clicks(&h.driver).len(), 2, "never a third click");
    // Never a click at stale coordinates.
    assert!(
        !h.driver
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::ClickPoint { .. }))
    );
}

#[tokio::test(start_paused = true)]
async fn blackout_window_never_snapshotted() {
    let h = harness(pick("Copy password", 0.9, "click"));
    let win = one_password().info;
    let out = run_step(&h.ctx, &win, &intent("copy the password", Phase::EndOfTurn)).await;
    let text = copy::blackout("1Password");
    assert_eq!(out, StepOutcome::Blocked(text.clone()));
    assert!(
        h.driver.calls().is_empty(),
        "no driver call of any kind: {:?}",
        h.driver.calls()
    );
    assert!(h.decider.requests().is_empty());
    let bar = bars(&h).last().cloned().unwrap();
    assert_eq!(bar.kind, BarKind::Waiting);
    assert_eq!(bar.text, text);
}

#[tokio::test(start_paused = true)]
async fn decider_down_shows_waiting_message() {
    let h = harness_with(
        FakeDecider::new(|_| Err(DecideError::Unavailable("connection refused".into()))),
        PilotConfig::default(),
    );
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    let text = "Kev isn't running. Run wingsuit models up.";
    assert_eq!(out, StepOutcome::Waiting(text.into()));
    let bar = bars(&h).last().cloned().unwrap();
    assert_eq!(bar.kind, BarKind::Waiting);
    assert_eq!(bar.text, text);
    assert!(actions(&h.driver).is_empty());
}

#[tokio::test(start_paused = true)]
async fn mid_sentence_state_change_defers() {
    let h = harness(pick("Reply", 0.95, "click"));
    let out = run(&h, &intent("click reply", Phase::MidSentence)).await;
    assert_eq!(out, StepOutcome::Deferred);
    assert!(actions(&h.driver).is_empty());
    assert!(
        !marks(&h)
            .iter()
            .any(|m| matches!(m, Mark::GhostCursor { .. }))
    );
}

#[tokio::test(start_paused = true)]
async fn mid_sentence_low_confidence_defers_without_badges() {
    let h = harness(pick("Reply", 0.3, "click"));
    let out = run(&h, &intent("click reply", Phase::MidSentence)).await;
    assert_eq!(out, StepOutcome::Deferred);
    assert!(badges(&h).is_empty(), "never ask while the user is talking");
    assert!(actions(&h.driver).is_empty());
}

#[tokio::test(start_paused = true)]
async fn dictation_types_exact_text() {
    let h = harness(pick("Your reply", 0.9, "type"));
    let mut i = intent("write to Dana that I'm late", Phase::EndOfTurn);
    i.hint = Some(ActionKind::Type);
    i.dictation = Some("I'm late".into());
    let out = run(&h, &i).await;
    assert!(
        matches!(&out, StepOutcome::Done { action: ActionKind::Type, label, changed: true, .. } if label == "Your reply"),
        "{out:?}"
    );
    let typed: Vec<(String, String)> = h
        .driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::TypeText { target, text, .. } => Some((target.token, text)),
            _ => None,
        })
        .collect();
    assert_eq!(
        typed,
        vec![(token_of("Your reply"), "I'm late".to_string())]
    );
}

#[tokio::test(start_paused = true)]
async fn unchecked_send_category_fires_without_countdown() {
    let cfg = PilotConfig {
        confirm: BTreeSet::from([
            RiskCategory::Delete,
            RiskCategory::Pay,
            RiskCategory::Post,
            RiskCategory::Other,
        ]),
        ..PilotConfig::default()
    };
    let h = harness_with(decider(pick("Send", 0.9, "click")), cfg);
    let start = Instant::now();
    let out = run(&h, &intent("send it", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(start.elapsed(), ms(180), "only the cursor glide");
    assert_eq!(clicks(&h.driver), vec![token_of("Send")]);
    assert!(confirms(&h).is_empty());
    assert!(spans(&h, names::CONFIRM_START).is_empty());

    // Still only at end of turn.
    let h = harness_with(
        decider(pick("Send", 0.9, "click")),
        PilotConfig {
            confirm: BTreeSet::from([RiskCategory::Other]),
            ..PilotConfig::default()
        },
    );
    let out = run(&h, &intent("send it", Phase::MidSentence)).await;
    assert_eq!(out, StepOutcome::Deferred);
    assert!(actions(&h.driver).is_empty());
}

#[tokio::test(start_paused = true)]
async fn dry_run_returns_would_do_without_actions() {
    let h = harness_with(
        decider(pick("Reply", 0.9, "click")),
        PilotConfig {
            dry_run: true,
            ..PilotConfig::default()
        },
    );
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert_eq!(
        out,
        StepOutcome::WouldDo {
            action: ActionKind::Click,
            label: "Reply".into(),
            n: 1,
        }
    );
    assert!(actions(&h.driver).is_empty());
    assert!(
        !marks(&h)
            .iter()
            .any(|m| matches!(m, Mark::GhostCursor { .. }))
    );
}

#[tokio::test(start_paused = true)]
async fn paused_gate_blocks_until_resume() {
    let h = harness(pick("Reply", 0.9, "click"));
    h.ctx.gate.pause();
    let task = spawn(&h, mail_win(), intent("click reply", Phase::EndOfTurn));
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(h.driver.calls().is_empty(), "nothing runs while paused");
    assert!(h.decider.requests().is_empty());
    h.ctx.gate.resume();
    let out = task.await.unwrap();
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(clicks(&h.driver), vec![token_of("Reply")]);
}

#[tokio::test(start_paused = true)]
async fn stop_while_paused_cancels() {
    let h = harness(pick("Reply", 0.9, "click"));
    h.ctx.gate.pause();
    let task = spawn(&h, mail_win(), intent("click reply", Phase::EndOfTurn));
    tokio::time::sleep(ms(50)).await;
    h.ctx.cancel.cancel();
    assert_eq!(task.await.unwrap(), StepOutcome::Cancelled);
    assert!(h.driver.calls().is_empty());
}

#[tokio::test(start_paused = true)]
async fn open_uses_app_candidates_without_snapshot() {
    let h = harness(pick("Notes", 0.9, "open"));
    h.driver
        .set_apps(vec!["Mail".into(), "Notes".into(), "Safari".into()]);
    let out = run(&h, &intent("open notes", Phase::MidSentence)).await;
    assert_eq!(
        out,
        StepOutcome::Done {
            action: ActionKind::Open,
            label: "Notes".into(),
            n: 1,
            changed: true,
        }
    );
    assert_eq!(snapshots(&h.driver), 0);
    // Notes was not running: it is opened, and running afterwards is the change.
    assert_eq!(
        h.driver.calls(),
        vec![
            DriverCall::ListApps,
            DriverCall::ListWindows,
            DriverCall::OpenApp {
                session: h.ctx.session.clone(),
                app: "Notes".into(),
            },
            DriverCall::ListWindows,
        ]
    );
    let cursor = marks(&h)
        .into_iter()
        .find(|m| matches!(m, Mark::GhostCursor { .. }))
        .unwrap();
    let Mark::GhostCursor { label, .. } = cursor else {
        unreachable!()
    };
    assert_eq!(label, "A · Opening Notes");

    // The hint alone also takes the app path.
    let h = harness(pick("Notes", 0.9, "open"));
    h.driver.set_apps(vec!["Notes".into()]);
    let mut i = intent("notes please", Phase::EndOfTurn);
    i.hint = Some(ActionKind::Open);
    let out = run(&h, &i).await;
    assert!(
        matches!(
            out,
            StepOutcome::Done {
                action: ActionKind::Open,
                ..
            }
        ),
        "{out:?}"
    );
    assert_eq!(snapshots(&h.driver), 0);
}

#[tokio::test(start_paused = true)]
async fn zero_cursor_speed_flashes_50ms() {
    let h = harness_with(
        decider(pick("Reply", 0.9, "click")),
        PilotConfig {
            cursor_speed_ms: 0,
            ..PilotConfig::default()
        },
    );
    let start = Instant::now();
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(start.elapsed(), ms(50));

    let h = harness(pick("Reply", 0.9, "click"));
    let start = Instant::now();
    run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert_eq!(start.elapsed(), ms(180), "the default glide");
}

#[tokio::test(start_paused = true)]
async fn speaks_confirm_only_when_enabled() {
    let h = harness_with(
        decider(pick("Send", 0.9, "click")),
        PilotConfig {
            speak_confirms: true,
            ..PilotConfig::default()
        },
    );
    run(&h, &intent("send it", Phase::EndOfTurn)).await;
    assert_eq!(speaks(&h), vec![copy::spoken_confirm("send", Some("it"))]);

    let h = harness(pick("Send", 0.9, "click"));
    run(&h, &intent("send it", Phase::EndOfTurn)).await;
    assert!(speaks(&h).is_empty());
    assert_eq!(confirms(&h).len(), 1, "the countdown itself still runs");
}

#[tokio::test(start_paused = true)]
async fn training_log_written_only_when_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("training.jsonl");
    let on = PilotConfig {
        training_log: Some(path.clone()),
        ..PilotConfig::default()
    };
    let h = harness_with(decider(pick("Reply", 0.9, "click")), on.clone());
    run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "one line per step");
    let row: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert!(row["t_ns"].as_u64().unwrap() > 0);
    assert_eq!(row["transcript"], "click reply");
    let list: Vec<String> = build(&mail(), "click reply", None, 40)
        .items
        .into_iter()
        .map(|c| c.line)
        .collect();
    assert_eq!(row["list"], serde_json::json!(list));
    assert_eq!(row["pick"]["n"], 1);
    assert!((row["pick"]["conf"].as_f64().unwrap() - 0.9).abs() < 1e-3);
    assert_eq!(row["action"], "click");
    assert_eq!(row["outcome"], "done");

    // Off: the same harness and config, with only the log switched off. Nothing is appended,
    // nothing else appears next to the log, and no write is even attempted (no error mark).
    // `training_log` is an `Option<PathBuf>`, so "off" carries no path: this half can only
    // catch a write to a path the step was not given.
    let off = PilotConfig {
        training_log: None,
        ..on
    };
    let h = harness_with(decider(pick("Reply", 0.9, "click")), off);
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert!(spans(&h, "training_log.error").is_empty());
}

#[tokio::test(start_paused = true)]
async fn background_unsupported_needs_foreground() {
    let h = harness(pick("Reply", 0.9, "click"));
    h.driver.fail_on(
        "click",
        DriverError::BackgroundUnsupported("no ax route".into()),
    );
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert_eq!(out, StepOutcome::NeedsForeground(copy::borrow("Mail")));
    assert_eq!(
        clicks(&h.driver).len(),
        1,
        "never retried in the foreground"
    );
    // The step never asks itself: the pilot does, once the agent is not paused (review 38,
    // Critical 2).
    assert!(bars(&h).iter().all(|b| b.text != copy::borrow("Mail")));
}

#[tokio::test(start_paused = true)]
async fn not_found_fails() {
    let h = harness(pick("Reply", 0.9, "click"));
    h.driver
        .fail_on("click", DriverError::NotFound("window 1:2".into()));
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Failed(_)), "{out:?}");
    assert_eq!(clicks(&h.driver).len(), 1);
}

// ---------------------------------------------------------------- controller rulings (Task 31)

fn pressed(driver: &FakeDriver) -> Vec<String> {
    driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::PressKeys { keys, .. } => Some(keys),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn shortcut_presses_intent_keys() {
    let h = harness(pick("Save draft", 0.9, "shortcut"));
    let mut i = intent("save", Phase::EndOfTurn);
    i.hint = Some(ActionKind::Shortcut);
    i.keys = Some("cmd+s".into());
    let out = run(&h, &i).await;
    assert!(
        matches!(
            out,
            StepOutcome::Done {
                action: ActionKind::Shortcut,
                ..
            }
        ),
        "{out:?}"
    );
    assert_eq!(pressed(&h.driver), vec!["cmd+s".to_string()]);
    assert!(clicks(&h.driver).is_empty());
}

#[tokio::test(start_paused = true)]
async fn shortcut_without_keys_fails_and_never_presses_the_label() {
    let h = harness(pick("Save draft", 0.9, "shortcut"));
    let out = run(&h, &intent("save", Phase::EndOfTurn)).await;
    assert_eq!(out, StepOutcome::Failed(copy::NO_SHORTCUT.into()));
    assert!(pressed(&h.driver).is_empty(), "never presses the label");
    assert!(actions(&h.driver).is_empty());
    assert!(
        !marks(&h)
            .iter()
            .any(|m| matches!(m, Mark::GhostCursor { .. })),
        "fails before anything is shown"
    );
}

#[tokio::test(start_paused = true)]
async fn shortcut_risk_floor_sees_the_keys() {
    // "Flag" is harmless; ⌘↩ sends. The keys alone put it behind the countdown.
    let h = harness(pick("Flag", 0.9, "shortcut"));
    let mut i = intent("send it", Phase::EndOfTurn);
    i.keys = Some("cmd+return".into());
    let task = spawn(&h, mail_win(), i);
    tokio::time::sleep(ms(180 + 2900)).await;
    assert_eq!(confirms(&h).len(), 1, "in the countdown");
    assert!(pressed(&h.driver).is_empty(), "nothing pressed yet");
    let out = task.await.unwrap();
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(pressed(&h.driver), vec!["cmd+return".to_string()]);
}

/// No words to type: typing is a click, which puts the caret in the field.
#[tokio::test(start_paused = true)]
async fn type_without_dictation_focuses_the_field() {
    let h = harness(pick("Your reply", 0.9, "type"));
    let mut i = intent("write to Dana", Phase::EndOfTurn);
    i.hint = Some(ActionKind::Type);
    let out = run(&h, &i).await;
    assert!(
        matches!(&out, StepOutcome::Done { action: ActionKind::Click, label, .. } if label == "Your reply"),
        "{out:?}"
    );
    assert_eq!(clicks(&h.driver), vec![token_of("Your reply")]);
    assert!(
        !h.driver
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::TypeText { .. })),
        "never types the label"
    );
}

// ---------------------------------------------------------------- fix round 1 (Task 30 review)

/// Mail with two rows that each have a "Delete" button: row A (y 100) and row B (y 140).
fn rows(a: (u32, &str, f64), b: (u32, &str, f64), a_first: bool) -> WindowSnapshot {
    let mut snap = mail();
    let row = |(idx, token, y): (u32, &str, f64)| {
        let mut e = el(idx, "AXButton", "Delete", r(300.0, y));
        e.token = token.into();
        e
    };
    let (a, b) = (row(a), row(b));
    snap.elements
        .extend(if a_first { vec![a, b] } else { vec![b, a] });
    snap
}

/// The rows re-render while the picker decides, so the picked token is stale at the click.
fn rerendering_rows(after: WindowSnapshot) -> H {
    let driver = mail_driver();
    driver.add_window(rows((10, "s1:10", 100.0), (11, "s1:11", 140.0), true));
    let d = driver.clone();
    let s = pick("Delete", 0.9, "click");
    let decider = FakeDecider::new(move |req| {
        d.add_window(after.clone());
        respond(s, req)
    });
    harness_on(driver, decider, PilotConfig::default())
}

#[tokio::test(start_paused = true)]
async fn stale_retry_takes_the_match_nearest_the_old_frame() {
    // Row B comes first in the fresh tree; row A is 3 px from where it was. A Safe click
    // (a row): only a Safe action may follow a re-read (fix round 2, ruling 6).
    let h = rerender_pick(
        safe_rows(&[(10, "s1:10", 100.0), (11, "s1:11", 140.0)]),
        safe_rows(&[(21, "s2:21", 140.0), (20, "s2:20", 103.0)]),
        ROW,
    );
    let out = run(&h, &intent("click the first one", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(
        clicks(&h.driver),
        vec!["s1:10".to_string(), "s2:20".to_string()],
        "the retry lands on row A, never on row B"
    );
}

#[tokio::test(start_paused = true)]
async fn stale_retry_never_lands_on_the_other_row() {
    // Two matches, neither within 8 px of the old frame: ask instead of guessing.
    let h = rerendering_rows(rows((20, "s2:20", 130.0), (21, "s2:21", 140.0), false));
    let task = spawn(
        &h,
        mail_win(),
        intent("delete the first one", Phase::EndOfTurn),
    );
    until(|| !badges(&h).is_empty()).await;
    assert_eq!(clicks(&h.driver), vec!["s1:10".to_string()], "no retry");
    h.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(task.await.unwrap(), StepOutcome::Asked { answered: false });
    assert_eq!(clicks(&h.driver), vec!["s1:10".to_string()]);
}

// -- fix round 2: re-find only across a re-read, never a re-layout

/// Mail with a "Delete" button per row, in the order given: `(idx, token, y)`. `idx` is the
/// document order.
fn delete_rows(rows: &[(u32, &str, f64)]) -> WindowSnapshot {
    let mut snap = mail();
    snap.elements.extend(rows.iter().map(|&(idx, token, y)| {
        let mut e = el(idx, "AXButton", "Delete", r(300.0, y));
        e.token = token.into();
        e
    }));
    snap
}

/// The label of a message row: clicking it only selects it (a Safe action).
const ROW: &str = "Thursday";

/// Mail with a message row labelled [`ROW`] per `(idx, token, y)`, in the order given.
fn safe_rows(rows: &[(u32, &str, f64)]) -> WindowSnapshot {
    let mut snap = mail();
    snap.elements.extend(rows.iter().map(|&(idx, token, y)| {
        let mut e = el(idx, "AXRow", ROW, r(300.0, y));
        e.token = token.into();
        e
    }));
    snap
}

/// `before` is on screen; it re-renders as `after` while the picker decides, so the picked
/// token ("s1:10", the first row) is stale at the click.
fn rerender(before: WindowSnapshot, after: WindowSnapshot) -> H {
    rerender_pick(before, after, "Delete")
}

/// [`rerender`], with the picker choosing `label`.
fn rerender_pick(before: WindowSnapshot, after: WindowSnapshot, label: &'static str) -> H {
    let driver = mail_driver();
    driver.add_window(before);
    let d = driver.clone();
    let s = pick(label, 0.9, "click");
    let decider = FakeDecider::new(move |req| {
        d.add_window(after.clone());
        respond(s, req)
    });
    harness_on(driver, decider, PilotConfig::default())
}

/// The step asks on the fresh list and never clicks again: the only click is the stale one.
async fn asks_without_a_retry(h: &H, why: &str) {
    let task = spawn(
        h,
        mail_win(),
        intent("delete the first one", Phase::EndOfTurn),
    );
    until(|| !badges(h).is_empty() || task.is_finished()).await;
    assert!(!badges(h).is_empty(), "{why}: no question");
    assert_eq!(clicks(&h.driver), vec!["s1:10".to_string()], "{why}");
    h.tx.send(AgentInput::Skip).await.unwrap();
    assert_eq!(
        task.await.unwrap(),
        StepOutcome::Asked { answered: false },
        "{why}"
    );
    assert_eq!(clicks(&h.driver), vec!["s1:10".to_string()], "{why}");
}

#[tokio::test(start_paused = true)]
async fn stale_retry_asks_when_the_list_shifts_by_one_row() {
    let two = || delete_rows(&[(10, "s1:10", 100.0), (11, "s1:11", 140.0)]);
    for (why, after) in [
        (
            // Row B now sits at A's old centre, and A is one row lower.
            "rows swapped",
            delete_rows(&[(21, "s2:21", 100.0), (20, "s2:20", 140.0)]),
        ),
        (
            // A new row above: it sits at A's old centre; A and B are one row lower.
            "row inserted above",
            delete_rows(&[
                (20, "s2:20", 100.0),
                (21, "s2:21", 140.0),
                (22, "s2:22", 180.0),
            ]),
        ),
        (
            // Row A is gone; B moved up into its place.
            "target row removed",
            delete_rows(&[(20, "s2:20", 100.0)]),
        ),
    ] {
        let h = rerender(two(), after);
        asks_without_a_retry(&h, why).await;
    }
}

#[tokio::test(start_paused = true)]
async fn stale_retry_asks_when_the_lone_match_moved() {
    let h = rerender(
        delete_rows(&[(10, "s1:10", 100.0)]),
        delete_rows(&[(20, "s2:20", 300.0)]),
    );
    asks_without_a_retry(&h, "moved 200 pt").await;
}

#[tokio::test(start_paused = true)]
async fn stale_retry_follows_jitter_on_every_row() {
    // Both rows moved 3 pt: a re-read, so the original target's partner is clicked.
    let h = rerender_pick(
        safe_rows(&[(10, "s1:10", 100.0), (11, "s1:11", 140.0)]),
        safe_rows(&[(20, "s2:20", 103.0), (21, "s2:21", 143.0)]),
        ROW,
    );
    let out = run(&h, &intent("click the first one", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(
        clicks(&h.driver),
        vec!["s1:10".to_string(), "s2:20".to_string()]
    );
}

#[tokio::test(start_paused = true)]
async fn stale_retry_of_a_lone_match_follows_it_within_the_radius() {
    let h = rerender_pick(
        safe_rows(&[(10, "s1:10", 100.0)]),
        safe_rows(&[(20, "s2:20", 104.0)]),
        ROW,
    );
    let out = run(&h, &intent("click it", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(
        clicks(&h.driver),
        vec!["s1:10".to_string(), "s2:20".to_string()]
    );
}

fn scrolls(driver: &FakeDriver) -> Vec<i32> {
    driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Scroll { dy, .. } => Some(dy),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn scroll_direction_comes_from_the_words() {
    for (text, dy) in [
        ("scroll up", 5),
        ("scroll the reply back up", 5),
        ("scroll down", -5),
        ("scroll the reply", -5),
        ("scroll to the upload", -5),
        // The first of "up" or "down" wins.
        ("scroll down to the sign up button", -5),
        ("scroll up to the download link", 5),
    ] {
        let h = harness(pick("Your reply", 0.9, "scroll"));
        let mut i = intent(text, Phase::EndOfTurn);
        i.hint = Some(ActionKind::Scroll);
        let out = run(&h, &i).await;
        assert!(
            matches!(
                out,
                StepOutcome::Done {
                    action: ActionKind::Scroll,
                    ..
                }
            ),
            "{text}: {out:?}"
        );
        assert_eq!(scrolls(&h.driver), vec![dy], "{text}");
    }
}

fn opened(driver: &FakeDriver) -> Vec<String> {
    driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::OpenApp { app, .. } => Some(app),
            _ => None,
        })
        .collect()
}

/// Mail with a "New tab" button and an "Inbox" row.
fn mail_with_tabs() -> Arc<FakeDriver> {
    let driver = mail_driver();
    let mut snap = mail();
    snap.elements
        .push(el(7, "AXButton", "New tab", r(600.0, 20.0)));
    snap.elements.push(el(8, "AXRow", "Inbox", r(20.0, 100.0)));
    driver.add_window(snap);
    driver.set_apps(vec![
        "Mail".into(),
        "Notes".into(),
        "Safari".into(),
        "Preview".into(),
    ]);
    driver
}

/// `mail_with_tabs`, with apps whose names are common nouns, plurals and vendor names.
fn many_apps() -> Arc<FakeDriver> {
    let driver = mail_with_tabs();
    driver.set_apps(
        [
            "Mail",
            "Notes",
            "Safari",
            "Preview",
            "Messages",
            "Photos",
            "Reminders",
            "Photo Booth",
            "Visual Studio Code",
            "Google Chrome",
            "Microsoft Word",
            "Firefox",
            "Adobe Photoshop",
            "Apple Configurator",
            "Mozilla Thunderbird",
            "JetBrains Toolbox",
            "Calculator",
        ]
        .map(String::from)
        .to_vec(),
    );
    driver
}

#[tokio::test(start_paused = true)]
async fn open_a_new_tab_reaches_the_window() {
    // Kev answers "open" for an on-screen element: that clicks it, never `open_app`.
    let h = harness_on(
        mail_with_tabs(),
        decider(pick("New tab", 0.9, "open")),
        PilotConfig::default(),
    );
    let mut i = intent("open a new tab", Phase::EndOfTurn);
    i.hint = Some(ActionKind::Open);
    let out = run(&h, &i).await;
    assert!(
        matches!(&out, StepOutcome::Done { action: ActionKind::Click, label, .. } if label == "New tab"),
        "{out:?}"
    );
    assert!(snapshots(&h.driver) >= 1, "the window was snapshotted");
    assert!(opened(&h.driver).is_empty());
    let tab = h
        .driver
        .snapshot_of(MAIL)
        .unwrap()
        .elements
        .into_iter()
        .find(|e| e.label == "New tab")
        .unwrap();
    assert_eq!(clicks(&h.driver), vec![tab.token]);
}

#[tokio::test(start_paused = true)]
async fn open_words_without_an_app_take_the_window_path() {
    for text in [
        "open a new tab",
        "open the attachment",
        "switch to the inbox",
        "launch the thing",
        // An app's name inside a longer phrase is not that app.
        "open the attachment preview",
        "open notes from yesterday",
        // A singular noun is not the app with its plural name.
        "open the message",
        "open the photo",
        "open the note",
        "open the reminder",
        // A word inside a longer app name is not that app (Photo Booth, Visual Studio Code).
        "open the code",
    ] {
        let h = harness_on(
            many_apps(),
            decider(pick("Inbox", 0.9, "click")),
            PilotConfig {
                dry_run: true,
                ..PilotConfig::default()
            },
        );
        let mut i = intent(text, Phase::EndOfTurn);
        i.hint = Some(ActionKind::Open);
        let out = run(&h, &i).await;
        assert_eq!(snapshots(&h.driver), 1, "{text}: {out:?}");
        assert!(
            !matches!(
                out,
                StepOutcome::WouldDo {
                    action: ActionKind::Open,
                    ..
                }
            ),
            "{text}: {out:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn open_an_app_by_name_takes_the_app_path() {
    for (text, app) in [
        ("open Notes", "Notes"),
        ("launch the Notes app", "Notes"),
        ("switch to safari", "Safari"),
        ("open safri", "Safari"),
        ("switch to the Notes window", "Notes"),
        ("open my Safari", "Safari"),
        // A multi-word app by its short name: the name without its vendor word.
        ("open chrome", "Google Chrome"),
        ("open word", "Microsoft Word"),
        // Every vendor word in the pinned list, so a typo there fails here.
        ("open photoshop", "Adobe Photoshop"),
        ("open configurator", "Apple Configurator"),
        ("open thunderbird", "Mozilla Thunderbird"),
        ("open toolbox", "JetBrains Toolbox"),
        ("launch the Firefox app", "Firefox"),
        // QA 2026-12-16 (s03): filler and "open up" never hide the app.
        ("open up the calculator for me real quick", "Calculator"),
        ("can you pull up safari pls", "Safari"),
        ("bring up notes rn", "Notes"),
        ("fire up chrome will ya", "Google Chrome"),
    ] {
        let h = harness_on(
            many_apps(),
            decider(pick(app, 0.9, "open")),
            PilotConfig::default(),
        );
        let out = run(&h, &intent(text, Phase::EndOfTurn)).await;
        assert_eq!(
            out,
            StepOutcome::Done {
                action: ActionKind::Open,
                label: app.into(),
                n: 1,
                changed: true,
            },
            "{text}"
        );
        assert_eq!(snapshots(&h.driver), 0, "{text}");
        assert_eq!(opened(&h.driver), vec![app.to_string()], "{text}");
    }
}

#[tokio::test(start_paused = true)]
async fn open_a_running_app_makes_no_driver_call() {
    let h = harness_on(
        mail_with_tabs(),
        decider(pick("Mail", 0.9, "open")),
        PilotConfig::default(),
    );
    let out = run(&h, &intent("open mail", Phase::EndOfTurn)).await;
    assert_eq!(
        out,
        StepOutcome::Done {
            action: ActionKind::Open,
            label: "Mail".into(),
            n: 1,
            changed: false,
        }
    );
    assert!(actions(&h.driver).is_empty(), "{:?}", h.driver.calls());
}

/// Re-review 2, Minor 1: whether the app runs is read again after a pause, so an app whose
/// windows closed while the step was held is opened rather than reported as already open.
#[tokio::test(start_paused = true)]
async fn open_rereads_the_running_app_after_a_pause() {
    let h = harness_on(
        mail_with_tabs(),
        decider(pick("Mail", 0.9, "open")),
        PilotConfig::default(),
    );
    let task = spawn(&h, mail_win(), intent("open mail", Phase::EndOfTurn));
    // Past the read, inside the glide: a barge-in holds the step before the commit point.
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.ctx.gate.pause();
    tokio::time::sleep(Duration::from_secs(2)).await;
    // Meanwhile the user closes Mail's last window.
    h.driver.set_on_screen("Mail", false);
    h.ctx.gate.resume();
    let out = task.await.unwrap();
    assert!(
        matches!(
            &out,
            StepOutcome::Done {
                action: ActionKind::Open,
                ..
            }
        ),
        "{out:?}"
    );
    // Before the fix the stale "running" read skipped the launch.
    assert_eq!(opened(&h.driver), vec!["Mail".to_string()]);
}

#[tokio::test(start_paused = true)]
async fn training_log_error_is_traced_and_never_fails_the_step() {
    let dir = tempfile::tempdir().unwrap();
    // A directory is not a file it can append to.
    let h = harness_with(
        decider(pick("Reply", 0.9, "click")),
        PilotConfig {
            training_log: Some(dir.path().to_path_buf()),
            ..PilotConfig::default()
        },
    );
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    let marks = spans(&h, "training_log.error");
    assert_eq!(marks.len(), 1, "one error mark");
    let attrs = serde_json::to_string(&marks[0].attrs).unwrap();
    assert!(
        !marks[0].attrs["error"].as_str().unwrap().is_empty(),
        "{attrs}"
    );
    assert!(!attrs.contains("click reply"), "never the row: {attrs}");
    assert!(!attrs.contains("Reply"), "never the row: {attrs}");
    assert_eq!(marks[0].agent.as_deref(), Some("A"));
}

// -- M1: Stop coverage

#[tokio::test(start_paused = true)]
async fn stop_during_glide_prevents_click() {
    let h = harness(pick("Reply", 0.9, "click"));
    let task = spawn(&h, mail_win(), intent("click reply", Phase::EndOfTurn));
    tokio::time::sleep(ms(100)).await;
    assert_eq!(*h.ui.clicks_at_cursor.lock().unwrap(), vec![0], "gliding");
    h.ctx.cancel.cancel();
    assert_eq!(task.await.unwrap(), StepOutcome::Cancelled);
    assert!(actions(&h.driver).is_empty());
    let cursor = draws(&h)
        .into_iter()
        .find(|(_, m, _)| matches!(m, Mark::GhostCursor { .. }))
        .unwrap()
        .0;
    assert!(cleared(&h).contains(&Some(cursor)));
    assert_eq!(bars(&h).last().unwrap().kind, BarKind::Idle);
}

#[tokio::test(start_paused = true)]
async fn stop_while_asking_clears_badges() {
    // Ruling 3b: below the 0.05 guess floor, with no LLM or vision configured, it asks.
    let h = harness(pick("Reply", 0.04, "click"));
    let task = spawn(&h, mail_win(), intent("click reply", Phase::EndOfTurn));
    until(|| !badges(&h).is_empty()).await;
    h.ctx.cancel.cancel();
    assert_eq!(task.await.unwrap(), StepOutcome::Cancelled);
    assert!(actions(&h.driver).is_empty());
    let badge = draws(&h)
        .into_iter()
        .find(|(_, m, _)| matches!(m, Mark::Badges { .. }))
        .unwrap()
        .0;
    assert!(cleared(&h).contains(&Some(badge)));
    assert_eq!(bars(&h).last().unwrap().kind, BarKind::Idle);
}

#[tokio::test(start_paused = true)]
async fn stop_during_reask_after_two_stales() {
    // A Safe click, so the one retry runs (ruling 6).
    let h = harness(pick("Your reply", 0.9, "click"));
    h.driver
        .fail_on("click", DriverError::StaleElement("s1:3".into()));
    h.driver
        .fail_on("click", DriverError::StaleElement("s1:3".into()));
    let task = spawn(
        &h,
        mail_win(),
        intent("click the reply field", Phase::EndOfTurn),
    );
    until(|| !badges(&h).is_empty()).await;
    h.ctx.cancel.cancel();
    assert_eq!(task.await.unwrap(), StepOutcome::Cancelled);
    assert_eq!(clicks(&h.driver).len(), 2, "never a third click");
    let ids: Vec<u64> = draws(&h).into_iter().map(|(id, _, _)| id).collect();
    for id in ids {
        assert!(cleared(&h).contains(&Some(id)), "mark {id} not cleared");
    }
    assert_eq!(bars(&h).last().unwrap().kind, BarKind::Idle);
}

// -- M2: consent coverage

/// The countdown ran: a confirm mark, and no action until 3000 ms after the glide.
async fn assert_countdown(h: &H, task: JoinHandle<StepOutcome>) {
    tokio::time::sleep(ms(180 + 2900)).await;
    assert_eq!(confirms(h).len(), 1, "in the countdown");
    assert!(actions(&h.driver).is_empty(), "nothing before 3000 ms");
    let out = task.await.unwrap();
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(actions(&h.driver).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn high_risk_score_alone_gets_the_countdown() {
    // "Flag" matches no rule; a risk level of 3 is a score of 4.
    let mut s = pick("Flag", 0.9, "click");
    s.risk_level = 3;
    let h = harness(s);
    let task = spawn(&h, mail_win(), intent("flag it", Phase::EndOfTurn));
    assert_countdown(&h, task).await;
}

#[tokio::test(start_paused = true)]
async fn other_category_counts_down_with_confirm_emptied() {
    let driver = mail_driver();
    let mut snap = mail();
    snap.elements
        .push(el(7, "AXButton", "Sign out", r(600.0, 20.0)));
    driver.add_window(snap);
    let h = harness_on(
        driver,
        decider(pick("Sign out", 0.9, "click")),
        PilotConfig {
            confirm: BTreeSet::new(),
            ..PilotConfig::default()
        },
    );
    let task = spawn(&h, mail_win(), intent("sign out", Phase::EndOfTurn));
    assert_countdown(&h, task).await;
}

// -- M7

#[tokio::test(start_paused = true)]
async fn failure_after_the_commit_point_clears_the_cursor() {
    let h = harness(pick("Reply", 0.9, "click"));
    h.driver
        .fail_on("click", DriverError::NotFound("window 1:2".into()));
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Failed(_)), "{out:?}");
    let cursor = draws(&h)
        .into_iter()
        .find(|(_, m, _)| matches!(m, Mark::GhostCursor { .. }))
        .unwrap()
        .0;
    assert!(cleared(&h).contains(&Some(cursor)));
}

// -- pause (barge-in) after the step started

#[tokio::test(start_paused = true)]
async fn pause_during_countdown_restarts_it_on_resume() {
    let h = harness(pick("Send", 0.9, "click"));
    let start = Instant::now();
    let task = spawn(&h, mail_win(), intent("send it", Phase::EndOfTurn));
    // The countdown starts after the 180 ms glide.
    tokio::time::sleep(ms(180 + 1500)).await;
    h.ctx.gate.pause();
    tokio::time::sleep(ms(5000 - 1500)).await;
    assert!(clicks(&h.driver).is_empty(), "frozen while paused");
    h.ctx.gate.resume();
    tokio::time::sleep(ms(2990)).await;
    assert!(
        clicks(&h.driver).is_empty(),
        "the countdown restarted from 3000 ms"
    );
    let out = task.await.unwrap();
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    let t = start.elapsed();
    assert!(
        t >= ms(180 + 8000) && t < ms(180 + 8100),
        "clicked at {t:?}"
    );
    assert_eq!(clicks(&h.driver), vec![token_of("Send")]);
    // The confirm is shown again for the fresh countdown, on the same mark.
    let confirm_bars: Vec<BarState> = bars(&h)
        .into_iter()
        .filter(|b| b.kind == BarKind::Confirm)
        .collect();
    assert_eq!(confirm_bars.len(), 2, "shown, then shown again on resume");
    assert!(confirm_bars.iter().all(|b| b.countdown_ms == Some(3000)));
    let confirm_ids: Vec<u64> = draws(&h)
        .into_iter()
        .filter(|(_, m, _)| matches!(m, Mark::Confirm { .. }))
        .map(|(id, _, _)| id)
        .collect();
    assert_eq!(confirm_ids.len(), 2);
    assert_eq!(confirm_ids[0], confirm_ids[1], "redrawn in place");
}

#[tokio::test(start_paused = true)]
async fn stop_while_paused_in_countdown_cancels() {
    let h = harness(pick("Send", 0.9, "click"));
    let task = spawn(&h, mail_win(), intent("send it", Phase::EndOfTurn));
    tokio::time::sleep(ms(180 + 1500)).await;
    h.ctx.gate.pause();
    tokio::time::sleep(ms(5000)).await;
    h.ctx.cancel.cancel();
    assert_eq!(task.await.unwrap(), StepOutcome::Cancelled);
    assert!(actions(&h.driver).is_empty());
    let ids: Vec<u64> = draws(&h).into_iter().map(|(id, _, _)| id).collect();
    for id in ids {
        assert!(cleared(&h).contains(&Some(id)), "mark {id} not cleared");
    }
}

#[tokio::test(start_paused = true)]
async fn pause_during_glide_holds_before_the_commit_point() {
    let h = harness(pick("Reply", 0.9, "click"));
    let start = Instant::now();
    let task = spawn(&h, mail_win(), intent("click reply", Phase::EndOfTurn));
    tokio::time::sleep(ms(100)).await;
    h.ctx.gate.pause();
    tokio::time::sleep(ms(1900)).await;
    assert!(actions(&h.driver).is_empty(), "held while paused");
    h.ctx.gate.resume();
    let out = task.await.unwrap();
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(start.elapsed(), ms(2000), "fires on resume");
    assert_eq!(clicks(&h.driver), vec![token_of("Reply")]);
}

// -- fix round 2: the cursor is on screen when the action lands

/// `(id, ttl)` of every ghost cursor drawn.
fn cursor_draws(h: &H) -> Vec<(u64, Option<u32>)> {
    draws(h)
        .into_iter()
        .filter(|(_, m, _)| matches!(m, Mark::GhostCursor { .. }))
        .map(|(id, _, ttl)| (id, ttl))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn pause_after_the_glide_redraws_the_cursor_before_the_click() {
    let h = harness(pick("Reply", 0.9, "click"));
    let task = spawn(&h, mail_win(), intent("click reply", Phase::EndOfTurn));
    tokio::time::sleep(ms(100)).await;
    h.ctx.gate.pause();
    tokio::time::sleep(ms(5000)).await;
    assert_eq!(cursor_draws(&h).len(), 1, "no redraw while paused");
    h.ctx.gate.resume();
    let out = task.await.unwrap();
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    let draws = cursor_draws(&h);
    assert_eq!(draws.len(), 2, "drawn, then drawn again on resume");
    assert_eq!(draws[0].0, draws[1].0, "redrawn in place");
    assert_eq!(draws[1].1, Some(4000), "a fresh TTL");
    assert_eq!(
        *h.ui.clicks_at_cursor.lock().unwrap(),
        vec![0, 0],
        "both before the click"
    );
    assert_eq!(clicks(&h.driver), vec![token_of("Reply")]);
}

#[tokio::test(start_paused = true)]
async fn pause_during_countdown_redraws_the_cursor_and_the_confirm() {
    let h = harness(pick("Send", 0.9, "click"));
    let task = spawn(&h, mail_win(), intent("send it", Phase::EndOfTurn));
    tokio::time::sleep(ms(180 + 1500)).await;
    h.ctx.gate.pause();
    tokio::time::sleep(ms(5000)).await;
    h.ctx.gate.resume();
    let out = task.await.unwrap();
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    // Cursor, confirm; then, on resume, the cursor again and the confirm again, in place. The
    // fresh 3000 ms countdown is more than half the cursor's TTL, so the cursor is drawn once
    // more at the commit point (fix round 2, ruling 7).
    let shown: Vec<(&str, u64)> = draws(&h)
        .into_iter()
        .filter_map(|(id, m, _)| match m {
            Mark::GhostCursor { .. } => Some(("cursor", id)),
            Mark::Confirm { .. } => Some(("confirm", id)),
            _ => None,
        })
        .collect();
    let kinds: Vec<&str> = shown.iter().map(|(k, _)| *k).collect();
    assert_eq!(
        kinds,
        vec!["cursor", "confirm", "cursor", "confirm", "cursor"]
    );
    assert_eq!(shown[0].1, shown[2].1);
    assert_eq!(shown[0].1, shown[4].1);
    assert_eq!(shown[1].1, shown[3].1);
    assert_eq!(*h.ui.clicks_at_cursor.lock().unwrap(), vec![0, 0, 0]);
}

// -- Shortcut cursor label

#[tokio::test(start_paused = true)]
async fn shortcut_cursor_shows_the_keys() {
    let h = harness(pick("Save draft", 0.9, "shortcut"));
    let mut i = intent("new tab", Phase::EndOfTurn);
    i.keys = Some("cmd+t".into());
    let out = run(&h, &i).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    let Some(Mark::GhostCursor { label, .. }) = marks(&h)
        .into_iter()
        .find(|m| matches!(m, Mark::GhostCursor { .. }))
    else {
        panic!("no cursor")
    };
    assert_eq!(label, "A · Pressing ⌘T");
}

// -- StepOutcome as JSON

#[test]
fn step_outcome_json_round_trips() {
    let cases = [
        (
            StepOutcome::Done {
                action: ActionKind::Click,
                label: "Reply".into(),
                n: 1,
                changed: true,
            },
            serde_json::json!({"done": {"action": "click", "label": "Reply", "n": 1, "changed": true}}),
        ),
        (
            StepOutcome::WouldDo {
                action: ActionKind::Open,
                label: "Notes".into(),
                n: 2,
            },
            serde_json::json!({"would_do": {"action": "open", "label": "Notes", "n": 2}}),
        ),
        (StepOutcome::Deferred, serde_json::json!("deferred")),
        (
            StepOutcome::Asked { answered: false },
            serde_json::json!({"asked": {"answered": false}}),
        ),
        (StepOutcome::Cancelled, serde_json::json!("cancelled")),
        (
            StepOutcome::Waiting("w".into()),
            serde_json::json!({"waiting": "w"}),
        ),
        (
            StepOutcome::Blocked("b".into()),
            serde_json::json!({"blocked": "b"}),
        ),
        (
            StepOutcome::NeedsForeground("n".into()),
            serde_json::json!({"needs_foreground": "n"}),
        ),
        (
            StepOutcome::Failed("f".into()),
            serde_json::json!({"failed": "f"}),
        ),
    ];
    for (out, want) in cases {
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v, want, "{out:?}");
        let back: StepOutcome = serde_json::from_value(v).unwrap();
        assert_eq!(back, out);
    }
}

// -- fix round 2 (Task 31): no silent retarget of a confirmed or state-changing action

/// Ruling 6: a confirmed Delete whose element went stale asks again, even when every "Delete"
/// sits at its old centre: a new row at the top of a fixed list looks just like a re-read.
#[tokio::test(start_paused = true)]
async fn confirmed_delete_never_retargets_after_a_stale_element() {
    let h = rerender(
        delete_rows(&[(10, "s1:10", 100.0), (11, "s1:11", 140.0)]),
        delete_rows(&[(20, "s2:20", 100.0), (21, "s2:21", 140.0)]),
    );
    asks_without_a_retry(&h, "same centres").await;
    assert_eq!(confirms(&h).len(), 1, "the confirm was shown");
}

/// Ruling 6: a state change (a plain button) never retargets either.
#[tokio::test(start_paused = true)]
async fn state_change_never_retargets_after_a_stale_element() {
    let button = |rows: &[(u32, &str, f64)]| {
        let mut snap = mail();
        snap.elements.extend(rows.iter().map(|&(idx, token, y)| {
            let mut e = el(idx, "AXButton", "Mark read", r(300.0, y));
            e.token = token.into();
            e
        }));
        snap
    };
    let h = rerender_pick(
        button(&[(10, "s1:10", 100.0), (11, "s1:11", 140.0)]),
        button(&[(20, "s2:20", 100.0), (21, "s2:21", 140.0)]),
        "Mark read",
    );
    asks_without_a_retry(&h, "state change").await;
    assert!(confirms(&h).is_empty());
}

/// Ruling 6: a Safe click still follows a re-read at the same centres.
#[tokio::test(start_paused = true)]
async fn safe_click_still_refinds_after_a_stale_element() {
    let h = rerender_pick(
        safe_rows(&[(10, "s1:10", 100.0), (11, "s1:11", 140.0)]),
        safe_rows(&[(20, "s2:20", 100.0), (21, "s2:21", 140.0)]),
        ROW,
    );
    let out = run(&h, &intent("click the first one", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(
        clicks(&h.driver),
        vec!["s1:10".to_string(), "s2:20".to_string()]
    );
}

// -- fix round 2 (Task 31): the cursor is on screen at the commit point

/// Ruling 7: a 5000 ms countdown outlasts the cursor's 4000 ms TTL. With no pause, the cursor
/// is redrawn in place, with a fresh TTL, before the click.
#[tokio::test(start_paused = true)]
async fn long_countdown_redraws_the_cursor_before_the_click() {
    let h = harness_with(
        decider(pick("Send", 0.9, "click")),
        PilotConfig {
            countdown_ms: 5000,
            ..PilotConfig::default()
        },
    );
    let out = run(&h, &intent("send it", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    let draws = cursor_draws(&h);
    assert_eq!(
        draws.len(),
        2,
        "drawn, then drawn again at the commit point"
    );
    assert_eq!(draws[0].0, draws[1].0, "redrawn in place");
    assert_eq!(draws[1].1, Some(4000));
    assert_eq!(*h.ui.clicks_at_cursor.lock().unwrap(), vec![0, 0]);
    assert_eq!(clicks(&h.driver), vec![token_of("Send")]);
}

/// Ruling 7: a short step is not redrawn: the cursor is still fresh at the commit point.
#[tokio::test(start_paused = true)]
async fn short_step_draws_the_cursor_once() {
    let h = harness(pick("Reply", 0.9, "click"));
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(cursor_draws(&h).len(), 1);
}

// ---------------------------------------------------------------- no shell attached

fn headless() -> PilotConfig {
    PilotConfig {
        headless: true,
        ..PilotConfig::default()
    }
}

/// With no shell attached, a risky step ends `Blocked` before anything is drawn or clicked:
/// no ghost cursor, no countdown nobody can see.
#[tokio::test(start_paused = true)]
async fn headless_blocks_a_risky_step_before_anything_is_shown() {
    let h = harness_with(decider(pick("Send", 0.9, "click")), headless());
    let out = run(&h, &intent("send it", Phase::EndOfTurn)).await;
    assert_eq!(out, StepOutcome::Blocked(copy::HEADLESS_RISKY.into()));
    assert!(clicks(&h.driver).is_empty());
    assert!(actions(&h.driver).is_empty());
    assert!(marks(&h).is_empty(), "{:?}", marks(&h));
    assert_eq!(bars(&h).last().unwrap().text, copy::HEADLESS_RISKY);
}

/// Safe and state-change steps run headless as before.
#[tokio::test(start_paused = true)]
async fn headless_runs_safe_and_state_change_steps() {
    let h = harness_with(decider(pick("Reply", 0.9, "click")), headless());
    let out = run(&h, &intent("click reply", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    assert_eq!(clicks(&h.driver), vec![token_of("Reply")]);
}

/// A dry run never acts, so it still says what it would do.
#[tokio::test(start_paused = true)]
async fn headless_dry_run_still_says_what_it_would_do() {
    let cfg = PilotConfig {
        dry_run: true,
        ..headless()
    };
    let h = harness_with(decider(pick("Send", 0.9, "click")), cfg);
    let out = run(&h, &intent("send it", Phase::EndOfTurn)).await;
    assert!(matches!(out, StepOutcome::WouldDo { .. }), "{out:?}");
    assert!(clicks(&h.driver).is_empty());
}

// ---------------------------------------------------------------- QA 2026-12-16: macOS prompts

/// The screen-capture alert up during QA: five elements, "Allow" and "Open System Settings".
fn capture_alert(app: &str, bundle: &str) -> WindowSnapshot {
    let mut s = mail();
    s.info.app_name = app.into();
    s.info.bundle_id = bundle.into();
    s.info.title = String::new();
    s.elements = vec![
        el(
            0,
            "AXStaticText",
            "“Wingsuit” is requesting to bypass the system private window picker and directly access your screen and audio.",
            r(20.0, 20.0),
        ),
        el(1, "AXButton", "Allow", r(100.0, 120.0)),
        el(2, "AXButton", "Open System Settings", r(200.0, 120.0)),
        el(3, "AXButton", "Help", r(20.0, 120.0)),
        el(4, "AXImage", "", r(20.0, 60.0)),
    ];
    s
}

/// A macOS prompt is the user's to answer: never a target and never clicked, whether it is
/// known by its app or by what it asks.
#[tokio::test(start_paused = true)]
async fn a_macos_prompt_is_never_acted_in() {
    // Known by its app: no driver call of any kind.
    let alert = capture_alert("UserNotificationCenter", "com.apple.UserNotificationCenter");
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(alert.clone());
    let h = harness_on(
        driver,
        decider(pick("Allow", 0.95, "click")),
        PilotConfig::default(),
    );
    let out = run_step(
        &h.ctx,
        &alert.info,
        &intent("click allow", Phase::EndOfTurn),
    )
    .await;
    assert_eq!(out, StepOutcome::Blocked(copy::MACOS_PROMPT.into()));
    assert_eq!(snapshots(&h.driver), 0);
    assert!(clicks(&h.driver).is_empty());

    // Known by what it asks, in any app's window: read, never clicked.
    let sheet = capture_alert("Safari", "com.apple.Safari");
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(sheet.clone());
    let h = harness_on(
        driver,
        decider(pick("Allow", 0.95, "click")),
        PilotConfig::default(),
    );
    let out = run_step(
        &h.ctx,
        &sheet.info,
        &intent("click allow", Phase::EndOfTurn),
    )
    .await;
    assert_eq!(out, StepOutcome::Blocked(copy::MACOS_PROMPT.into()));
    assert!(clicks(&h.driver).is_empty());
    assert!(h.decider.requests().is_empty(), "never listed to a model");
}
