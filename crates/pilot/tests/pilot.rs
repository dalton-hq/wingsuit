//! The conversation controller: partials, turn ends, dictation, edits, stop-all and barge-in.
//!
//! Every test runs on paused tokio time. Ordering is asserted through the `MemorySink` record
//! order and the fakes' recorded calls, never through wall-clock gaps: spans read the real
//! clock, and the machine running these may be heavily loaded.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;
use wingsuit_decide::{
    Answer, DecideError, FakeDecider, Question, Router, SystemOneRequest, SystemOneResponse,
};
use wingsuit_hands::Driver;
use wingsuit_hands::fake::{DriverCall, FakeDriver, OnOpen};
use wingsuit_pilot::config::{ListenMode, PilotConfig};
use wingsuit_pilot::copy;
use wingsuit_pilot::events::{PilotEvent, TaskTag};
use wingsuit_pilot::pilot::{Pilot, PilotDeps, PilotHandle};
use wingsuit_pilot::status::{AgentStatus, PilotStatus, TaskRecord};
use wingsuit_pilot::step::{DICTATION_ONLY, StepOutcome};
use wingsuit_pilot::ui::UiOut;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{
    AgentCard, AgentState, BarKind, BarState, CoreMsg, HotkeyAction, Mark, PanelState, StepLine,
    StepStatus, TaskOverrides, TaskState,
};
use wingsuit_proto::screen::{ActionKind, Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, Span, Tracer, names};

// ---------------------------------------------------------------- fixture

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn el(prefix: &str, idx: u32, role: &str, label: &str, frame: Rect) -> Element {
    Element {
        selected: false,
        idx,
        token: format!("{prefix}:{idx}"),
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

fn frame() -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    }
}

const MAIL: WindowRef = WindowRef {
    pid: 1,
    window_id: 2,
};
const NOTES: WindowRef = WindowRef {
    pid: 3,
    window_id: 4,
};
const VAULT: WindowRef = WindowRef {
    pid: 7,
    window_id: 70,
};

const REPLY_AREA: Rect = Rect {
    x: 20.0,
    y: 200.0,
    w: 600.0,
    h: 200.0,
};

/// The PDF's Mail window: the focused one.
fn mail() -> WindowSnapshot {
    let mut area = el("s1", 3, "AXTextArea", "Your reply", REPLY_AREA);
    area.value = Some("Hi Dana, ".into());
    area.focused = true;
    WindowSnapshot {
        info: WindowInfo {
            win: MAIL,
            app_name: "Mail".into(),
            bundle_id: "com.apple.mail".into(),
            title: "Re: Thursday".into(),
            frame: frame(),
            on_screen: true,
            focused: true,
        },
        elements: vec![
            el("s1", 0, "AXButton", "Save draft", r(100.0, 20.0)),
            el("s1", 1, "AXButton", "Send", r(200.0, 20.0)),
            el("s1", 2, "AXStaticText", "Dana", r(20.0, 60.0)),
            area,
            el("s1", 4, "AXButton", "Reply", r(300.0, 20.0)),
            el("s1", 5, "AXButton", "Flag", r(400.0, 20.0)),
        ],
        t_ns: 1,
    }
}

/// A Notes window behind Mail.
fn notes() -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: NOTES,
            app_name: "Notes".into(),
            bundle_id: "com.apple.Notes".into(),
            title: "Groceries".into(),
            frame: frame(),
            on_screen: true,
            focused: false,
        },
        elements: vec![el(
            "n1",
            0,
            "AXTextArea",
            "Note body",
            Rect {
                x: 10.0,
                y: 100.0,
                w: 500.0,
                h: 300.0,
            },
        )],
        t_ns: 1,
    }
}

/// On the blackout list.
fn vault(focused: bool) -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: VAULT,
            app_name: "1Password".into(),
            bundle_id: "com.1password.1password".into(),
            title: "Vault".into(),
            frame: frame(),
            on_screen: true,
            focused,
        },
        elements: vec![el("v1", 0, "AXButton", "Copy password", r(10.0, 10.0))],
        t_ns: 1,
    }
}

fn label_of(token: &str) -> String {
    mail()
        .elements
        .into_iter()
        .chain(notes().elements)
        .find(|e| e.token == token)
        .map(|e| e.label)
        .unwrap_or_else(|| token.to_string())
}

// ---------------------------------------------------------------- scripted decider

/// The fake picker. Picks follow the first rule whose words appear in what the user said;
/// quick answers come from the fields.
#[derive(Clone)]
struct Brain {
    for_me: f32,
    kind: &'static str,
    kind_conf: f32,
    /// The `window` answer, when that question is asked.
    window: Option<(&'static str, f32)>,
    /// `(said, label, conf, action)`. `label` may list alternatives (`"A|B"`): the first one on
    /// screen is picked.
    rules: Vec<(&'static str, &'static str, f32, &'static str)>,
}

fn brain() -> Brain {
    Brain {
        for_me: 0.9,
        kind: "command",
        kind_conf: 0.9,
        window: None,
        rules: vec![
            ("open notes", "Notes", 0.9, "open"),
            ("click reply", "Reply", 0.9, "click"),
            ("click flag", "Flag", 0.9, "click"),
            ("send it", "Send", 0.9, "click"),
            ("write to dana", "Your reply", 0.9, "type"),
            ("dear dana", "Your reply", 0.9, "type"),
            ("hello world", "Your reply", 0.9, "type"),
            ("change theme", "Flag", 0.9, "click"),
            // Too unsure to guess (below 0.2): it asks.
            // Ruling 3b: below the 0.05 guess floor, with no LLM or vision configured, it asks.
            ("which one", "Reply", 0.04, "click"),
            ("note body", "Note body", 0.9, "click"),
            ("scroll down", "Your reply", 0.9, "scroll"),
            ("write", "Note body|Your reply", 0.9, "type"),
            // Words said with no command before them reach no model: only "type into the
            // focused text field" (`step::DICTATION_ONLY`).
            ("focused text field", "Note body|Your reply", 0.9, "type"),
        ],
    }
}

/// What the user said, from the state (`User said: "…"\nScreen:\n…`).
fn said(state: &str) -> String {
    let rest = state.strip_prefix("User said: \"").unwrap_or(state);
    let end = rest.rfind("\"\nScreen:").unwrap_or(rest.len());
    rest[..end].to_lowercase()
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

fn respond(b: &Brain, req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
    let heard = said(&req.state);
    let rule = b.rules.iter().find(|(s, ..)| heard.contains(s));
    let mut answers = std::collections::BTreeMap::new();
    for (id, q) in &req.questions {
        let a = match (id.as_str(), q) {
            ("element", Question::Choice { criteria, .. }) => {
                let found = rule.and_then(|(_, labels, conf, _)| {
                    labels.split('|').find_map(|label| {
                        criteria
                            .iter()
                            .find(|(_, line)| line.contains(&format!("\"{label}\"")))
                            .map(|(k, _)| (k.clone(), *conf))
                    })
                });
                let (best, conf) =
                    found.unwrap_or_else(|| (criteria.keys().next().unwrap().clone(), 0.3));
                choice(criteria, &best, conf)
            }
            ("action", Question::Choice { criteria, .. }) => {
                choice(criteria, rule.map_or("click", |r| r.3), 0.95)
            }
            ("kind", Question::Choice { criteria, .. }) => choice(criteria, b.kind, b.kind_conf),
            ("window", Question::Choice { criteria, .. }) => match b.window {
                Some((title, p)) if criteria.get(title).is_some() => choice(criteria, title, p),
                _ => choice(criteria, &criteria.keys().next().unwrap().clone(), 0.4),
            },
            (_, Question::Choice { criteria, .. }) => {
                choice(criteria, &criteria.keys().next().unwrap().clone(), 0.9)
            }
            ("for_me", Question::Noul { .. }) => Answer::Noul { yes: b.for_me },
            (_, Question::Noul { .. }) => Answer::Noul { yes: 0.1 },
            (_, Question::Score { criteria, .. }) => Answer::Score {
                best: 1,
                probs: (0..criteria.len())
                    .map(|i| if i == 1 { 0.8 } else { 0.05 })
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

// ---------------------------------------------------------------- harness

/// Keeps every message, with how many driver calls and decide requests had happened when it
/// was sent.
struct ProbeUi {
    generation: Mutex<u64>,
    driver: Arc<FakeDriver>,
    decider: Arc<FakeDecider>,
    log: Mutex<Vec<(CoreMsg, usize, usize)>>,
    /// When each `log` entry was sent, on tokio's clock, index for index.
    times: Mutex<Vec<tokio::time::Instant>>,
}

impl UiOut for ProbeUi {
    fn review_epoch(&self) -> Option<u64> {
        Some(*self.generation.lock().unwrap())
    }

    fn send(&self, msg: CoreMsg) {
        let calls = self.driver.calls().len();
        let asked = self.decider.requests().len();
        self.log.lock().unwrap().push((msg, calls, asked));
        self.times.lock().unwrap().push(tokio::time::Instant::now());
    }
}

struct H {
    driver: Arc<FakeDriver>,
    decider: Arc<FakeDecider>,
    ui: Arc<ProbeUi>,
    sink: Arc<MemorySink>,
    pilot: PilotHandle,
}

fn harness_full(b: Brain, cfg: PilotConfig, delay: Duration, windows: Vec<WindowSnapshot>) -> H {
    let driver = Arc::new(FakeDriver::default());
    for w in windows {
        driver.add_window(w);
    }
    driver.set_apps(vec!["Mail".into(), "Notes".into(), "Safari".into()]);
    let decider = Arc::new(FakeDecider::new(move |req| respond(&b, req)).with_delay(delay));
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let ui = Arc::new(ProbeUi {
        generation: Mutex::default(),
        driver: driver.clone(),
        decider: decider.clone(),
        log: Mutex::new(Vec::new()),
        times: Mutex::new(Vec::new()),
    });
    let pilot = Pilot::spawn(PilotDeps {
        driver: driver.clone() as Arc<dyn Driver>,
        router,
        ui: ui.clone() as Arc<dyn UiOut>,
        tracer,
        cfg: Arc::new(cfg),
        llm: None,
        ocr: None,
        skills: None,
        facts: None,
    });
    H {
        driver,
        decider,
        ui,
        sink,
        pilot,
    }
}

fn harness_with(b: Brain, cfg: PilotConfig) -> H {
    harness_full(b, cfg, Duration::ZERO, vec![mail(), notes(), vault(false)])
}

fn harness() -> H {
    harness_with(brain(), PilotConfig::default())
}

fn always() -> PilotConfig {
    PilotConfig {
        listen_mode: ListenMode::Always,
        ..PilotConfig::default()
    }
}

async fn send(h: &H, ev: PilotEvent) {
    h.pilot.tx.send(ev).await.unwrap();
}

async fn partial(h: &H, utterance: u64, text: &str) {
    send(
        h,
        PilotEvent::Partial {
            utterance,
            text: text.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    // Let the controller take it before the next event.
    tokio::task::yield_now().await;
}

async fn fin(h: &H, utterance: u64, text: &str) {
    send(
        h,
        PilotEvent::Final {
            utterance,
            text: text.into(),
            t_ns: now_ns(),
        },
    )
    .await;
}

async fn turn_end(h: &H) -> u64 {
    let t_ns = now_ns();
    send(
        h,
        PilotEvent::TurnEnd {
            t_ns,
            forced: false,
        },
    )
    .await;
    t_ns
}

async fn typed(h: &H, text: &str) {
    send(
        h,
        PilotEvent::Typed {
            text: text.into(),
            t_ns: now_ns(),
            task: None,
        },
    )
    .await;
}

/// Types `text` as task `id`, with its own `dry_run` when given.
async fn typed_task(h: &H, id: &str, text: &str, dry_run: Option<bool>) {
    send(
        h,
        PilotEvent::Typed {
            text: text.into(),
            t_ns: now_ns(),
            task: Some(TaskTag {
                id: id.into(),
                overrides: TaskOverrides {
                    dry_run,
                    ..Default::default()
                },
            }),
        },
    )
    .await;
}

fn record(h: &H, id: &str) -> Option<TaskRecord> {
    status(h).tasks.into_iter().find(|r| r.id == id)
}

fn task_state(h: &H, id: &str) -> Option<TaskState> {
    record(h, id).map(|r| r.state)
}

/// Says `text` as one utterance: a partial, its final, then the turn end.
async fn say(h: &H, utterance: u64, text: &str) {
    partial(h, utterance, text).await;
    fin(h, utterance, text).await;
    turn_end(h).await;
}

async fn idle(h: &H) {
    assert!(
        h.pilot.idle(Duration::from_secs(60)).await,
        "the pilot never went idle"
    );
}

/// Polls (in paused time) until `cond` holds.
async fn until(cond: impl Fn() -> bool) {
    for _ in 0..20_000 {
        if cond() {
            return;
        }
        tokio::time::sleep(ms(1)).await;
    }
    panic!("condition never held");
}

fn status(h: &H) -> PilotStatus {
    h.pilot.status.borrow().clone()
}

fn msgs(h: &H) -> Vec<CoreMsg> {
    h.ui.log
        .lock()
        .unwrap()
        .iter()
        .map(|(m, ..)| m.clone())
        .collect()
}

fn bars(h: &H) -> Vec<BarState> {
    msgs(h)
        .into_iter()
        .filter_map(|m| match m {
            CoreMsg::Bar(b) => Some(b),
            _ => None,
        })
        .collect()
}

fn marks(h: &H) -> Vec<Mark> {
    msgs(h)
        .into_iter()
        .filter_map(|m| match m {
            CoreMsg::OverlayDraw { mark, .. } => Some(mark),
            _ => None,
        })
        .collect()
}

fn confirms(h: &H) -> usize {
    marks(h)
        .iter()
        .filter(|m| matches!(m, Mark::Confirm { .. }))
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

/// The apps Open steps acted on, one per step: a `driver.action` span with action "open".
/// The step makes no `OpenApp` call for an app that is already running (Notes is, here).
fn opens(h: &H) -> Vec<String> {
    spans(h, names::DRIVER_ACTION)
        .into_iter()
        .filter(|s| s.attrs["action"] == "open")
        .map(|s| s.attrs["label"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// Whether a step has asked for the app list.
fn listed_apps(h: &H) -> bool {
    h.driver
        .calls()
        .iter()
        .any(|c| matches!(c, DriverCall::ListApps))
}

/// Clicked element labels, in order.
fn clicks(h: &H) -> Vec<String> {
    h.driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { target, .. } => Some(label_of(&target.token)),
            _ => None,
        })
        .collect()
}

/// `(element label, text)` for every `type_text`.
fn typed_texts(h: &H) -> Vec<(String, String)> {
    h.driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::TypeText { target, text, .. } => Some((label_of(&target.token), text)),
            _ => None,
        })
        .collect()
}

fn pressed(h: &H) -> Vec<String> {
    h.driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::PressKeys { keys, .. } => Some(keys),
            _ => None,
        })
        .collect()
}

/// Transcripts of the pick bundles asked (the ones with an `element` question).
fn picks_asked(h: &H) -> Vec<String> {
    h.decider
        .requests()
        .into_iter()
        .filter(|r| r.questions.contains_key("element"))
        .map(|r| said(&r.state))
        .collect()
}

fn line(text: &str, status: StepStatus) -> StepLine {
    StepLine {
        text: text.into(),
        status,
    }
}

// ---------------------------------------------------------------- turn end

#[tokio::test(start_paused = true)]
async fn ack_shown_at_turn_end_before_decide() {
    let h = harness();
    partial(&h, 1, "click reply").await;
    turn_end(&h).await;
    idle(&h).await;

    assert_eq!(clicks(&h), vec!["Reply"]);
    let ack = &spans(&h, names::ACK_SHOWN)[0];
    assert_eq!(ack.utterance, Some(1));
    assert!(span_index(&h, names::ACK_SHOWN) < span_index(&h, names::DECIDE));

    // The Thinking bar went out before any driver call or decide request.
    let log = h.ui.log.lock().unwrap().clone();
    let (bar, calls, asked) = log
        .iter()
        .find_map(|(m, c, a)| match m {
            CoreMsg::Bar(b) if b.kind == BarKind::Thinking => Some((b.clone(), *c, *a)),
            _ => None,
        })
        .expect("a Thinking bar");
    assert_eq!(bar.text, copy::thinking("click reply"));
    assert_eq!((calls, asked), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn turn_end_waits_for_the_final() {
    let h = harness();
    partial(&h, 1, "click").await;
    turn_end(&h).await;
    tokio::time::sleep(ms(100)).await;
    fin(&h, 1, "click flag").await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Flag"], "the final, not the partial");
    assert_eq!(picks_asked(&h), vec!["click flag"]);
}

#[tokio::test(start_paused = true)]
async fn turn_end_uses_latest_partial_after_300ms() {
    let h = harness();
    partial(&h, 1, "click reply").await;
    let start = Instant::now();
    turn_end(&h).await;
    until(|| !h.decider.requests().is_empty()).await;
    assert!(start.elapsed() >= ms(300), "{:?}", start.elapsed());
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Reply"]);
}

// ---------------------------------------------------------------- mid-sentence

#[tokio::test(start_paused = true)]
async fn retracted_partial_does_not_fire() {
    let h = harness();
    partial(&h, 1, "open notes").await;
    partial(&h, 1, "open nothing yet").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    idle(&h).await;
    assert!(opens(&h).is_empty());
    assert!(h.decider.requests().is_empty(), "nothing was stable");

    // A probe already under way is cancelled by the partial that retracts it.
    let h = harness_full(
        brain(),
        PilotConfig::default(),
        ms(500),
        vec![mail(), notes()],
    );
    // "open notes" needs no picker (the app is named): the probe is held in a slow app list.
    h.driver.set_latency_for("list_apps", ms(500));
    partial(&h, 1, "open notes").await;
    partial(&h, 1, "open notes").await;
    until(|| listed_apps(&h)).await;
    partial(&h, 1, "open nothing yet").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    idle(&h).await;
    assert!(opens(&h).is_empty());
}

#[tokio::test(start_paused = true)]
async fn safe_step_fires_once_per_utterance() {
    let h = harness();
    partial(&h, 1, "open notes").await;
    partial(&h, 1, "open notes").await;
    until(|| opens(&h) == vec!["Notes"]).await;
    partial(&h, 1, "open notes and").await;
    turn_end(&h).await;
    idle(&h).await;
    assert_eq!(opens(&h), vec!["Notes"], "exactly one OpenApp");
    let st = status(&h);
    assert!(
        st.outcomes.iter().any(|(text, out)| text == "open notes"
            && matches!(out, StepOutcome::Done { action: ActionKind::Open, label, .. } if label == "Notes")),
        "{:?}",
        st.outcomes
    );
}

#[tokio::test(start_paused = true)]
async fn mid_sentence_state_change_waits_for_turn_end() {
    let h = harness();
    partial(&h, 1, "click reply").await;
    partial(&h, 1, "click reply").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(clicks(&h).is_empty(), "a click is a state change: it waits");
    turn_end(&h).await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Reply"]);
}

// ---------------------------------------------------------------- dictation and edits

#[tokio::test(start_paused = true)]
async fn dictation_typed_verbatim() {
    let h = harness();
    say(&h, 1, "write to Dana that I'm late").await;
    idle(&h).await;
    assert_eq!(
        typed_texts(&h),
        vec![("Your reply".to_string(), "I'm late".to_string())]
    );
    // The note under the field says these were the user's own words.
    let note = marks(&h)
        .into_iter()
        .find(|m| matches!(m, Mark::Note { .. }))
        .expect("a dictation note");
    assert_eq!(
        note,
        Mark::Note {
            anchor: REPLY_AREA,
            text: copy::DICTATION_NOTE.into(),
        }
    );
}

#[tokio::test(start_paused = true)]
async fn edit_applies_to_last_dictation() {
    let h = harness();
    say(&h, 1, "Dear Dana,").await;
    idle(&h).await;
    assert_eq!(
        typed_texts(&h),
        vec![("Your reply".to_string(), "Dear Dana,".to_string())]
    );
    say(&h, 2, "make that a colon").await;
    idle(&h).await;
    assert_eq!(pressed(&h), vec!["delete"], "one delete");
    assert_eq!(
        typed_texts(&h),
        vec![
            ("Your reply".to_string(), "Dear Dana,".to_string()),
            ("Your reply".to_string(), ":".to_string()),
        ]
    );
    // An edit asks no model, and the dictation's own pick never had its words.
    assert_eq!(
        picks_asked(&h),
        vec![DICTATION_ONLY],
        "an edit asks no model"
    );
}

#[tokio::test(start_paused = true)]
async fn change_x_to_y_without_match_runs_as_command() {
    let h = harness();
    say(&h, 1, "hello world").await;
    idle(&h).await;
    say(&h, 2, "change theme to dark").await;
    idle(&h).await;
    assert!(pressed(&h).is_empty(), "no backspaces: not an edit");
    assert_eq!(
        typed_texts(&h),
        vec![("Your reply".to_string(), "hello world".to_string())]
    );
    assert_eq!(clicks(&h), vec!["Flag"], "it ran as a command");
    assert!(picks_asked(&h).contains(&"change theme to dark".to_string()));
}

// ---------------------------------------------------------------- stop

#[tokio::test(start_paused = true)]
async fn esc_esc_stops_all_within_100ms() {
    let h = harness();
    typed(&h, "send it").await;
    until(|| confirms(&h) == 1).await;

    let start = Instant::now();
    let t_ns = now_ns();
    send(
        &h,
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns,
        },
    )
    .await;
    until(|| !spans(&h, names::STOP_ALL_DONE).is_empty()).await;
    assert!(
        start.elapsed() < ms(100),
        "stopped after {:?}",
        start.elapsed()
    );

    let requested = &spans(&h, names::STOP_ALL_REQUESTED)[0];
    assert_eq!(requested.start_ns, t_ns, "traced at the event's t_ns");
    assert!(span_index(&h, names::STOP_ALL_REQUESTED) < span_index(&h, names::STOP_ALL_DONE));

    tokio::time::sleep(Duration::from_secs(5)).await;
    idle(&h).await;
    assert!(clicks(&h).is_empty(), "the send never landed");
    assert!(msgs(&h).contains(&CoreMsg::OverlayClear { id: None }));
    let last = bars(&h).last().cloned().unwrap();
    assert_eq!(
        (last.kind, last.text.as_str()),
        (BarKind::Idle, copy::STOPPED)
    );
    assert!(
        status(&h)
            .outcomes
            .iter()
            .any(|(t, o)| t == "send it" && *o == StepOutcome::Cancelled)
    );
}

#[tokio::test(start_paused = true)]
async fn stop_utterance_stops() {
    let h = harness();
    typed(&h, "send it").await;
    until(|| confirms(&h) == 1).await;
    partial(&h, 7, "stop").await;
    let t_ns = turn_end(&h).await;
    until(|| !spans(&h, names::STOP_ALL_DONE).is_empty()).await;
    assert_eq!(spans(&h, names::STOP_ALL_REQUESTED)[0].start_ns, t_ns);

    tokio::time::sleep(Duration::from_secs(5)).await;
    idle(&h).await;
    assert!(clicks(&h).is_empty());
    assert!(
        !picks_asked(&h).contains(&"stop".to_string()),
        "stop is never a command"
    );
    let last = bars(&h).last().cloned().unwrap();
    assert_eq!(last.text, copy::STOPPED);
}

#[tokio::test(start_paused = true)]
async fn stop_button_stops_all() {
    let h = harness();
    typed(&h, "send it").await;
    until(|| confirms(&h) == 1).await;
    send(
        &h,
        PilotEvent::Stop {
            agent: None,
            t_ns: now_ns(),
        },
    )
    .await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    idle(&h).await;
    assert!(clicks(&h).is_empty());
    assert_eq!(spans(&h, names::STOP_ALL_DONE).len(), 1);
}

// ---------------------------------------------------------------- for me?

#[tokio::test(start_paused = true)]
async fn not_for_me_ignored_in_always_mode() {
    let quiet = Brain {
        for_me: 0.1,
        ..brain()
    };
    let h = harness_with(quiet.clone(), always());
    // Not even a mid-sentence probe acts on it.
    partial(&h, 1, "open notes").await;
    partial(&h, 1, "open notes").await;
    tokio::time::sleep(ms(500)).await;
    turn_end(&h).await;
    idle(&h).await;
    say(&h, 2, "click reply").await;
    idle(&h).await;
    assert!(opens(&h).is_empty());
    assert!(clicks(&h).is_empty());
    assert!(picks_asked(&h).is_empty(), "never picked");
    assert_eq!(bars(&h).last().unwrap().kind, BarKind::Listening);

    // Chatter, however sure the model is that it was meant for us.
    let chatter = Brain {
        kind: "chatter",
        kind_conf: 0.8,
        ..brain()
    };
    let h = harness_with(chatter, always());
    say(&h, 1, "click reply").await;
    idle(&h).await;
    assert!(clicks(&h).is_empty());

    // The bar is low on purpose: Kev's for_me sits at 0.43–0.70 whatever is said.
    let unsure = Brain {
        for_me: 0.45,
        ..brain()
    };
    let h = harness_with(unsure, always());
    say(&h, 1, "click reply").await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Reply"]);
}

/// A picker that answers too late to the "for me?" gate is slow, not missing.
#[tokio::test(start_paused = true)]
async fn a_slow_for_me_says_slow_not_missing() {
    let h = harness_full(
        brain(),
        always(),
        Duration::from_secs(10),
        vec![mail(), notes(), vault(false)],
    );
    say(&h, 1, "undo that").await;
    idle(&h).await;
    let bar = bars(&h).last().cloned().unwrap();
    assert_eq!(bar.kind, BarKind::Waiting);
    assert!(
        bar.text
            .ends_with("Kev is slow to answer right now. Try again."),
        "{:?}",
        bar.text
    );
}

#[tokio::test(start_paused = true)]
async fn hold_and_tap_modes_skip_for_me() {
    let quiet = Brain {
        for_me: 0.1,
        kind: "chatter",
        kind_conf: 0.9,
        ..brain()
    };
    for mode in [ListenMode::Hold, ListenMode::Tap] {
        let h = harness_with(
            quiet.clone(),
            PilotConfig {
                listen_mode: mode,
                ..PilotConfig::default()
            },
        );
        say(&h, 1, "click reply").await;
        idle(&h).await;
        assert_eq!(clicks(&h), vec!["Reply"], "{mode:?}");
    }
    // Typed input skips it too, in any mode.
    let h = harness_with(quiet, always());
    typed(&h, "click reply").await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Reply"]);
}

#[tokio::test(start_paused = true)]
async fn config_event_changes_the_mode() {
    let quiet = Brain {
        for_me: 0.1,
        ..brain()
    };
    let h = harness_with(quiet, PilotConfig::default());
    send(&h, PilotEvent::Config(Arc::new(always()))).await;
    say(&h, 1, "click reply").await;
    idle(&h).await;
    assert!(clicks(&h).is_empty(), "Always mode now gates on for_me");
}

// ---------------------------------------------------------------- plans and windows

#[tokio::test(start_paused = true)]
async fn then_steps_run_in_order() {
    let h = harness();
    typed(&h, "click reply then click flag").await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Reply", "Flag"]);
    let labels: Vec<String> = spans(&h, names::DRIVER_ACTION)
        .into_iter()
        .map(|s| s.attrs["label"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(labels, vec!["Reply", "Flag"]);
    let acting: Vec<(String, Option<String>)> = bars(&h)
        .into_iter()
        .filter(|b| b.kind == BarKind::Acting)
        .map(|b| (b.text, b.detail))
        .collect();
    assert_eq!(
        acting,
        vec![
            ("click reply".to_string(), Some("1 / 2".to_string())),
            ("click flag".to_string(), Some("2 / 2".to_string())),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_step_ends_the_plan() {
    let h = harness();
    h.driver.fail_on(
        "click",
        wingsuit_hands::DriverError::NotFound("gone".into()),
    );
    typed(&h, "click reply then click flag").await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Reply"], "never went on to Flag");
    let st = status(&h);
    assert_eq!(st.outcomes.len(), 1);
    assert!(matches!(st.outcomes[0].1, StepOutcome::Failed(_)));
    assert_eq!(st.agents[0].steps[0].status, StepStatus::Failed);
}

#[tokio::test(start_paused = true)]
async fn step_after_open_works_in_the_opened_app() {
    let h = harness();
    typed(&h, "open notes then write that hello").await;
    idle(&h).await;
    assert_eq!(opens(&h), vec!["Notes"]);
    assert_eq!(
        typed_texts(&h),
        vec![("Note body".to_string(), "hello".to_string())]
    );
}

#[tokio::test(start_paused = true)]
async fn named_app_targets_its_window() {
    let h = harness();
    typed(&h, "click note body in Notes").await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Note body"]);
}

#[tokio::test(start_paused = true)]
async fn quick_window_answer_picks_the_window() {
    let b = Brain {
        window: Some(("Groceries", 0.8)),
        ..brain()
    };
    let h = harness_with(b, always());
    say(&h, 1, "write that hello").await;
    idle(&h).await;
    assert_eq!(
        typed_texts(&h),
        vec![("Note body".to_string(), "hello".to_string())]
    );
    // The blacked-out window's title was never sent anywhere.
    for r in h.decider.requests() {
        if let Some(Question::Choice { criteria, .. }) = r.questions.get("window") {
            assert!(criteria.get("Vault").is_none());
        }
        assert!(!r.state.contains("Vault"));
    }

    // Below 0.6 the focused window stands.
    let b = Brain {
        window: Some(("Groceries", 0.5)),
        ..brain()
    };
    let h = harness_with(b, always());
    say(&h, 1, "write that hello").await;
    idle(&h).await;
    assert_eq!(
        typed_texts(&h),
        vec![("Your reply".to_string(), "hello".to_string())]
    );
}

#[tokio::test(start_paused = true)]
async fn which_window_when_none_fits() {
    let h = harness_full(
        brain(),
        PilotConfig::default(),
        Duration::ZERO,
        vec![vault(true)],
    );
    typed(&h, "click reply").await;
    idle(&h).await;
    assert!(h.decider.requests().is_empty());
    assert!(
        !h.driver
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::Snapshot { .. })),
        "the blacked-out window is never looked at"
    );
    let st = status(&h);
    assert_eq!(
        st.outcomes,
        vec![(
            "click reply".to_string(),
            StepOutcome::Waiting(copy::WHICH_WINDOW.into())
        )]
    );
    let last = bars(&h).last().cloned().unwrap();
    assert_eq!(
        (last.kind, last.text.as_str()),
        (BarKind::Waiting, copy::WHICH_WINDOW)
    );
}

// ---------------------------------------------------------------- barge-in and answers

#[tokio::test(start_paused = true)]
async fn barge_in_pauses_then_keep_going_resumes() {
    let h = harness();
    typed(&h, "click reply then click flag").await;
    until(|| {
        marks(&h)
            .iter()
            .any(|m| matches!(m, Mark::GhostCursor { .. }))
    })
    .await;
    send(&h, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    // The step under way is still gliding: it holds before its commit point.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(clicks(&h).is_empty(), "held while the user talks");
    assert_eq!(picks_asked(&h), vec!["click reply"]);

    say(&h, 2, "keep going").await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Reply", "Flag"]);
    assert!(
        !picks_asked(&h).contains(&"keep going".to_string()),
        "a resume word is not a request"
    );
    // The 5 s hold outlived the cursor's TTL, so it was drawn again, in place, before the
    // click landed.
    let reply: Vec<(u64, usize)> =
        h.ui.log
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(m, calls, _)| match m {
                CoreMsg::OverlayDraw {
                    id,
                    mark: Mark::GhostCursor { label, .. },
                    ..
                } if label.contains("Reply") => Some((*id, *calls)),
                _ => None,
            })
            .collect();
    assert_eq!(reply.len(), 2, "drawn, then drawn again on resume");
    assert_eq!(reply[0].0, reply[1].0, "redrawn in place");
    let before_redraw = &h.driver.calls()[..reply[1].1];
    assert!(
        !before_redraw
            .iter()
            .any(|c| matches!(c, DriverCall::Click { .. })),
        "redrawn before the click"
    );
}

#[tokio::test(start_paused = true)]
async fn barge_in_then_stop_word_cancels() {
    let h = harness();
    typed(&h, "click reply then click flag").await;
    until(|| {
        marks(&h)
            .iter()
            .any(|m| matches!(m, Mark::GhostCursor { .. }))
    })
    .await;
    send(&h, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    // The step under way was gliding: it holds before its commit point.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(clicks(&h).is_empty(), "held while the user talks");
    say(&h, 2, "wait").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    idle(&h).await;
    assert!(clicks(&h).is_empty(), "neither step ran");
    assert_eq!(spans(&h, names::STOP_ALL_DONE).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn barge_in_then_new_request_runs_after() {
    let h = harness();
    typed(&h, "click reply then click flag").await;
    until(|| {
        marks(&h)
            .iter()
            .any(|m| matches!(m, Mark::GhostCursor { .. }))
    })
    .await;
    send(&h, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    say(&h, 2, "open notes").await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Reply", "Flag"], "the agents resumed");
    assert_eq!(opens(&h), vec!["Notes"], "and the new request ran");
}

#[tokio::test(start_paused = true)]
async fn answer_reaches_the_asking_agent() {
    let h = harness();
    typed(&h, "click which one").await;
    until(|| marks(&h).iter().any(|m| matches!(m, Mark::Badges { .. }))).await;
    let st = status(&h);
    assert_eq!(st.agents[0].steps[0].status, StepStatus::Question);
    send(
        &h,
        PilotEvent::Answer {
            agent: "A".into(),
            question: 1,
            choice: 2,
        },
    )
    .await;
    idle(&h).await;
    assert_eq!(clicks(&h).len(), 1);
}

// ---------------------------------------------------------------- typed, panel, shutdown

#[tokio::test(start_paused = true)]
async fn typed_text_runs_same_pipeline() {
    let h = harness();
    let start = Instant::now();
    typed(&h, "click reply").await;
    idle(&h).await;
    assert!(
        start.elapsed() < ms(300),
        "no wait for a final: {:?}",
        start.elapsed()
    );
    assert_eq!(clicks(&h), vec!["Reply"]);
    assert!(span_index(&h, names::ACK_SHOWN) < span_index(&h, names::DECIDE));
    let thinking = bars(&h)
        .into_iter()
        .find(|b| b.kind == BarKind::Thinking)
        .unwrap();
    assert_eq!(thinking.text, copy::thinking("click reply"));
    let st = status(&h);
    assert_eq!(st.you_said, "click reply");
    assert!(matches!(
        &st.outcomes[..],
        [(t, StepOutcome::Done { action: ActionKind::Click, .. })] if t == "click reply"
    ));
    assert!(!st.busy);
}

#[tokio::test(start_paused = true)]
async fn panel_shows_you_said_and_steps() {
    let h = harness();
    let text = "click reply then send it";
    typed(&h, text).await;
    until(|| confirms(&h) == 1).await;
    let st = status(&h);
    assert!(st.busy);
    assert_eq!(st.you_said, text);
    assert_eq!(st.agents.len(), 1);
    assert_eq!(st.agents[0].state, AgentState::Confirm);
    assert_eq!(
        st.agents[0].steps,
        vec![
            line("Clicking Reply", StepStatus::Done),
            line("send it", StepStatus::Countdown),
        ]
    );

    idle(&h).await;
    let st = status(&h);
    let steps = vec![
        line("Clicking Reply", StepStatus::Done),
        line("Clicking Send", StepStatus::Done),
    ];
    assert_eq!(
        st.agents,
        vec![AgentStatus {
            name: "A".into(),
            app: "Mail".into(),
            win: Some(MAIL),
            state: AgentState::Done,
            title: "Re: Thursday".into(),
            steps: steps.clone(),
        }]
    );
    assert_eq!(
        st.to_panel("footer"),
        PanelState {
            you_said: text.into(),
            agents: vec![AgentCard {
                agent: "A".into(),
                app: "Mail".into(),
                win: Some(MAIL),
                title: "Re: Thursday".into(),
                state: AgentState::Done,
                steps,
                question: None,
            }],
            footer: "footer".into(),
            changes_task: false,
        }
    );
}

#[tokio::test(start_paused = true)]
async fn shutdown_ends_the_loop() {
    let h = harness();
    typed(&h, "send it").await;
    until(|| confirms(&h) == 1).await;
    send(&h, PilotEvent::Shutdown).await;
    tokio::time::timeout(Duration::from_secs(1), h.pilot.join)
        .await
        .expect("the loop ended")
        .unwrap();
    assert!(
        !h.driver
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::Click { .. })),
        "shutdown cancels what was running"
    );
}

// ---------------------------------------------------------------- fix round 1

/// Driver calls that act on an app, as opposed to looking at it.
fn actions(calls: &[DriverCall]) -> usize {
    calls
        .iter()
        .filter(|c| {
            !matches!(
                c,
                DriverCall::ListWindows
                    | DriverCall::ListApps
                    | DriverCall::Snapshot { .. }
                    | DriverCall::CapturePng { .. }
                    | DriverCall::MenuCommands { .. }
                    | DriverCall::EndSession { .. }
            )
        })
        .count()
}

fn scrolls(h: &H) -> usize {
    h.driver
        .calls()
        .iter()
        .filter(|c| matches!(c, DriverCall::Scroll { .. }))
        .count()
}

/// Ruling 1: a stop while the user is still talking closes that utterance. Its later partials
/// never probe and its turn end runs nothing.
#[tokio::test(start_paused = true)]
async fn stop_mid_utterance_closes_the_utterance() {
    for stop in [
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: 0,
        },
        PilotEvent::Stop {
            agent: None,
            t_ns: 0,
        },
    ] {
        let h = harness_full(
            brain(),
            PilotConfig::default(),
            ms(500),
            vec![mail(), notes()],
        );
        // "open notes" needs no picker (the app is named): the probe is held in a slow app
        // list when the user stops.
        h.driver.set_latency_for("list_apps", ms(500));
        partial(&h, 1, "open notes").await;
        partial(&h, 1, "open notes").await;
        until(|| listed_apps(&h)).await;
        send(&h, stop.clone()).await;
        until(|| !spans(&h, names::STOP_ALL_DONE).is_empty()).await;
        let at_stop = h.driver.calls().len();
        let asked_at_stop = h.decider.requests().len();

        partial(&h, 1, "open notes").await;
        partial(&h, 1, "open notes and click reply").await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        fin(&h, 1, "open notes and click reply").await;
        turn_end(&h).await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        idle(&h).await;

        let after = &h.driver.calls()[at_stop..];
        assert_eq!(
            actions(after),
            0,
            "{stop:?}: acted after the stop: {after:?}"
        );
        assert_eq!(h.decider.requests().len(), asked_at_stop, "{stop:?}");
        assert!(opens(&h).is_empty());
        let last = bars(&h).last().cloned().unwrap();
        assert_eq!(
            (last.kind, last.text.as_str()),
            (BarKind::Idle, copy::STOPPED),
            "{stop:?}"
        );
        assert!(
            !bars(&h).iter().any(|b| b.kind == BarKind::Thinking),
            "the stopped turn shows no ack"
        );

        // The next utterance starts afresh.
        say(&h, 2, "click reply").await;
        idle(&h).await;
        assert_eq!(clicks(&h), vec!["Reply"], "{stop:?}");
    }
}

/// Ruling 2: a mid-sentence fire covers only its own command. The words said after it are
/// still typed.
#[tokio::test(start_paused = true)]
async fn fired_probe_keeps_the_dictation() {
    let mut b = brain();
    // A click on the text area is safe, so it fires mid-sentence.
    b.rules
        .insert(0, ("write to dana", "Your reply", 0.9, "click"));
    let h = harness_with(b, PilotConfig::default());
    partial(&h, 1, "write to Dana").await;
    partial(&h, 1, "write to Dana").await;
    until(|| clicks(&h) == vec!["Your reply"]).await;
    partial(&h, 1, "write to Dana that I'm late").await;
    fin(&h, 1, "write to Dana that I'm late").await;
    turn_end(&h).await;
    idle(&h).await;

    assert_eq!(clicks(&h), vec!["Your reply"], "the click is not repeated");
    assert_eq!(
        typed_texts(&h),
        vec![("Your reply".to_string(), "I'm late".to_string())]
    );
    assert!(
        marks(&h)
            .iter()
            .any(|m| matches!(m, Mark::Note { anchor, .. } if *anchor == REPLY_AREA)),
        "the dictation note"
    );
    assert_eq!(
        picks_asked(&h),
        vec!["write to dana"],
        "typing asks no model"
    );

    // The typed words are the buffer an edit changes.
    say(&h, 2, "change late to early").await;
    idle(&h).await;
    assert_eq!(pressed(&h).len(), 4, "backs up over \"late\"");
}

/// Ruling 3: a punctuated or capitalised final is the same command as the partial that fired.
#[tokio::test(start_paused = true)]
async fn punctuated_final_does_not_repeat_the_fire() {
    let h = harness();
    partial(&h, 1, "open notes").await;
    partial(&h, 1, "open notes").await;
    until(|| opens(&h) == vec!["Notes"]).await;
    fin(&h, 1, "Open  Notes.").await;
    turn_end(&h).await;
    idle(&h).await;
    assert_eq!(opens(&h), vec!["Notes"], "open runs once");

    let h = harness();
    partial(&h, 1, "scroll down").await;
    partial(&h, 1, "scroll down").await;
    until(|| scrolls(&h) == 1).await;
    fin(&h, 1, "Scroll down!").await;
    turn_end(&h).await;
    idle(&h).await;
    assert_eq!(scrolls(&h), 1, "scroll runs once");
}

/// Ruling 4: the next utterance starting inside the 300 ms final wait does not erase the fire
/// the previous turn still has to read.
#[tokio::test(start_paused = true)]
async fn next_utterance_inside_final_wait_keeps_the_fire() {
    let h = harness();
    partial(&h, 1, "open notes").await;
    partial(&h, 1, "open notes").await;
    until(|| opens(&h) == vec!["Notes"]).await;
    turn_end(&h).await;
    tokio::time::sleep(ms(100)).await;
    partial(&h, 2, "hmm").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    idle(&h).await;
    assert_eq!(opens(&h), vec!["Notes"], "the fired step is not run again");

    // The next utterance's own fire is its own: it runs once, and the first stays done.
    partial(&h, 2, "scroll down").await;
    partial(&h, 2, "scroll down").await;
    until(|| scrolls(&h) == 1).await;
    fin(&h, 2, "Scroll down.").await;
    turn_end(&h).await;
    idle(&h).await;
    assert_eq!(scrolls(&h), 1);
    assert_eq!(opens(&h), vec!["Notes"]);
}

/// Sets up "hello world" as the dictation in Mail's reply field.
async fn dictate_hello_world(h: &H) {
    say(h, 1, "hello world").await;
    idle(h).await;
    assert_eq!(
        typed_texts(h),
        vec![("Your reply".to_string(), "hello world".to_string())]
    );
}

fn presses(h: &H) -> usize {
    pressed(h).len()
}

/// Ruling 5: a voice edit stops between keystrokes. Stop after the 2nd of 5 deletes leaves
/// exactly 2, and nothing is typed after it.
#[tokio::test(start_paused = true)]
async fn stop_ends_an_edit_between_keys() {
    let h = harness();
    dictate_hello_world(&h).await;
    h.driver.set_latency(ms(20));
    // "world" → "there": 5 deletes, then "there".
    say(&h, 2, "change world to there").await;
    until(|| presses(&h) == 2).await;
    let start = Instant::now();
    send(
        &h,
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| !spans(&h, names::STOP_ALL_DONE).is_empty()).await;
    assert!(
        start.elapsed() < ms(100),
        "stopped after {:?}",
        start.elapsed()
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    idle(&h).await;
    assert_eq!(presses(&h), 2, "no key after the stop");
    assert_eq!(typed_texts(&h).len(), 1, "nothing typed after the stop");
    let last = bars(&h).last().cloned().unwrap();
    assert_eq!(last.text, copy::STOPPED);

    // The buffer is what the field holds now: "hello wor". Deleting the last word backs up
    // over "wor" and the space: 4 keys.
    h.driver.set_latency(Duration::ZERO);
    say(&h, 3, "delete the last word").await;
    idle(&h).await;
    assert_eq!(presses(&h), 2 + 4);
}

/// Ruling 5: a barge-in pauses an edit between keys, and "keep going" finishes it.
#[tokio::test(start_paused = true)]
async fn barge_in_pauses_an_edit_between_keys() {
    let h = harness();
    dictate_hello_world(&h).await;
    h.driver.set_latency(ms(20));
    say(&h, 2, "change world to there").await;
    until(|| presses(&h) == 2).await;
    send(&h, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(presses(&h), 2, "paused between keys");
    say(&h, 3, "keep going").await;
    idle(&h).await;
    assert_eq!(presses(&h), 5);
    assert_eq!(
        typed_texts(&h).last().cloned(),
        Some(("Your reply".to_string(), "there".to_string()))
    );
}

/// Ruling 6: a key the driver did not deliver ends the edit. The buffer keeps only the keys
/// that landed, and the step fails with a plain reason.
#[tokio::test(start_paused = true)]
async fn undelivered_key_fails_the_edit() {
    let h = harness();
    dictate_hello_world(&h).await;
    h.driver.refuse_nth("press_keys", 3);
    say(&h, 2, "change world to there").await;
    idle(&h).await;
    assert_eq!(presses(&h), 3, "stopped at the refused key");
    assert_eq!(typed_texts(&h).len(), 1, "nothing typed");
    let st = status(&h);
    assert_eq!(st.agents[0].steps[0].status, StepStatus::Failed);
    assert_eq!(st.agents[0].state, AgentState::Failed);
    let last = bars(&h).last().cloned().unwrap();
    assert_eq!(
        (last.kind, last.text.as_str()),
        (BarKind::Waiting, copy::keys_not_delivered("Mail").as_str())
    );

    // 2 deletes landed: the field holds "hello wor".
    say(&h, 3, "delete the last word").await;
    idle(&h).await;
    assert_eq!(presses(&h), 3 + 4);
}

/// Mail is the only window; Notes is not running yet.
fn cold_notes(how: OnOpen) -> H {
    let h = harness_full(
        brain(),
        PilotConfig::default(),
        Duration::ZERO,
        vec![mail()],
    );
    h.driver.on_open("Notes", how);
    h
}

/// Ruling 7: after a cold launch, the next step waits for the opened app's window.
#[tokio::test(start_paused = true)]
async fn step_after_open_waits_for_the_window() {
    let h = cold_notes(OnOpen::Later {
        snapshot: notes(),
        after: Duration::from_secs(2),
    });
    let start = Instant::now();
    typed(&h, "open notes then write that hello").await;
    until(|| !typed_texts(&h).is_empty()).await;
    assert!(
        start.elapsed() >= Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    idle(&h).await;
    assert_eq!(opens(&h), vec!["Notes"]);
    assert_eq!(
        typed_texts(&h),
        vec![("Note body".to_string(), "hello".to_string())],
        "never typed into Mail"
    );
}

/// Ruling 7: when the opened app shows no usable window, the step fails plainly and never
/// falls back to the focused window. An off-screen helper window does not count.
#[tokio::test(start_paused = true)]
async fn step_after_open_without_window_fails() {
    let mut helper = notes();
    helper.info.on_screen = false;
    let h = cold_notes(OnOpen::Later {
        snapshot: helper,
        after: ms(100),
    });
    let start = Instant::now();
    typed(&h, "open notes then write that hello").await;
    idle(&h).await;
    assert!(
        start.elapsed() >= Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(opens(&h), vec!["Notes"]);
    assert!(typed_texts(&h).is_empty(), "nothing typed anywhere");
    assert!(clicks(&h).is_empty());
    let want = copy::opened_no_window("Notes");
    assert_eq!(want, "Notes opened but has no window yet.");
    let st = status(&h);
    assert_eq!(
        st.outcomes.last().unwrap().1,
        StepOutcome::Failed(want.clone())
    );
    assert_eq!(st.agents[0].steps[1].status, StepStatus::Failed);
    let last = bars(&h).last().cloned().unwrap();
    assert_eq!((last.kind, last.text), (BarKind::Waiting, want));

    // Stop ends the wait at once.
    let h = cold_notes(OnOpen::Never);
    typed(&h, "open notes then write that hello").await;
    until(|| opens(&h) == vec!["Notes"]).await;
    tokio::time::sleep(ms(500)).await;
    let start = Instant::now();
    send(
        &h,
        PilotEvent::Stop {
            agent: None,
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| !spans(&h, names::STOP_ALL_DONE).is_empty()).await;
    assert!(start.elapsed() < ms(100), "{:?}", start.elapsed());
    idle(&h).await;
    assert!(typed_texts(&h).is_empty());
}

/// Choice 3: a fired app counts for later steps only when the final kept that fire.
#[tokio::test(start_paused = true)]
async fn contradicted_fire_does_not_pick_the_window() {
    let h = harness();
    partial(&h, 1, "open notes").await;
    partial(&h, 1, "open notes").await;
    until(|| opens(&h) == vec!["Notes"]).await;
    fin(&h, 1, "write that hello").await;
    turn_end(&h).await;
    idle(&h).await;
    assert_eq!(
        typed_texts(&h),
        vec![("Your reply".to_string(), "hello".to_string())],
        "the focused window, not the fired app's"
    );
}

/// Minor 7: Stop while the turn's decide is in flight stops at once, and nothing lands.
#[tokio::test(start_paused = true)]
async fn stop_mid_decide_stops_within_100ms() {
    let h = harness_full(
        brain(),
        PilotConfig::default(),
        ms(800),
        vec![mail(), notes()],
    );
    typed(&h, "click reply").await;
    until(|| !h.decider.requests().is_empty()).await;
    let start = Instant::now();
    send(
        &h,
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| !spans(&h, names::STOP_ALL_DONE).is_empty()).await;
    assert!(
        start.elapsed() < ms(100),
        "stopped after {:?}",
        start.elapsed()
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    idle(&h).await;
    assert_eq!(actions(&h.driver.calls()), 0, "nothing landed");
    assert_eq!(bars(&h).last().unwrap().text, copy::STOPPED);
}

// ---------------------------------------------------------------- fix round 2 (Task 31 re-review)

fn driver_opens(h: &H) -> Vec<String> {
    h.driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::OpenApp { app, .. } => Some(app),
            _ => None,
        })
        .collect()
}

fn list_windows_calls(h: &H) -> usize {
    h.driver
        .calls()
        .iter()
        .filter(|c| matches!(c, DriverCall::ListWindows))
        .count()
}

async fn esc_esc(h: &H) {
    send(
        h,
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
}

/// Ruling 1: the turn ended before the utterance's first words, and the user stopped during
/// the final wait. The late words belong to the stopped utterance: they never probe.
#[tokio::test(start_paused = true)]
async fn stop_in_final_wait_before_words() {
    let h = harness();
    turn_end(&h).await;
    tokio::time::sleep(ms(50)).await;
    esc_esc(&h).await;
    until(|| !spans(&h, names::STOP_ALL_DONE).is_empty()).await;
    let at_stop = h.driver.calls().len();
    partial(&h, 1, "open notes").await;
    partial(&h, 1, "open notes").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    idle(&h).await;
    let after = &h.driver.calls()[at_stop..];
    assert!(after.is_empty(), "nothing after the stop: {after:?}");
    assert!(opens(&h).is_empty());
    assert_eq!(bars(&h).last().unwrap().text, copy::STOPPED);
    // Its turn end runs nothing.
    turn_end(&h).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    idle(&h).await;
    assert!(h.driver.calls()[at_stop..].is_empty());

    // The next utterance (after its speech start) runs.
    send(&h, PilotEvent::SpeechStart { t_ns: now_ns() }).await;
    say(&h, 2, "click reply").await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Reply"]);
}

/// Ruling 1: a stop in the final wait of a turn that never got words does not swallow the next
/// utterance, which starts with its own speech start.
#[tokio::test(start_paused = true)]
async fn stop_before_words_keeps_the_next_utterance() {
    let h = harness();
    turn_end(&h).await;
    esc_esc(&h).await;
    until(|| !spans(&h, names::STOP_ALL_DONE).is_empty()).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    send(&h, PilotEvent::SpeechStart { t_ns: now_ns() }).await;
    say(&h, 5, "click reply").await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Reply"]);
}

/// Mail, with "Dana" a row of the message list.
fn mail_with_dana_row() -> WindowSnapshot {
    let mut snap = mail();
    let dana = snap
        .elements
        .iter_mut()
        .find(|e| e.label == "Dana")
        .unwrap();
    dana.role = "AXRow".into();
    snap
}

/// Ruling 2: "write to Dana that I'm late" fires a click on the "Dana" row mid-sentence. The
/// words never go into the row: they run as a dictation step in that window.
#[tokio::test(start_paused = true)]
async fn fire_on_a_row_never_types_into_it() {
    let mut b = brain();
    b.rules.insert(0, ("write to dana", "Dana", 0.9, "click"));
    b.rules.insert(0, ("i'm late", "Your reply", 0.9, "type"));
    let h = harness_full(
        b,
        PilotConfig::default(),
        Duration::ZERO,
        vec![mail_with_dana_row(), notes()],
    );
    partial(&h, 1, "write to Dana").await;
    partial(&h, 1, "write to Dana").await;
    until(|| clicks(&h) == vec!["Dana"]).await;
    partial(&h, 1, "write to Dana that I'm late").await;
    fin(&h, 1, "write to Dana that I'm late").await;
    turn_end(&h).await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Dana"], "the click is not repeated");
    assert_eq!(
        typed_texts(&h),
        vec![("Your reply".to_string(), "I'm late".to_string())],
        "never typed into the row"
    );
    // The words after the fire are a step of their own: the picker never gets them.
    assert_eq!(picks_asked(&h), vec!["write to dana", DICTATION_ONLY]);
}

/// Ruling 3: a Stop while the Open step reads whether the app runs never opens it.
#[tokio::test(start_paused = true)]
async fn stop_during_app_running_never_opens() {
    let h = harness_full(
        brain(),
        PilotConfig::default(),
        Duration::ZERO,
        vec![mail()],
    );
    h.driver.set_latency(ms(50));
    typed(&h, "open notes").await;
    until(|| list_windows_calls(&h) == 2).await;
    esc_esc(&h).await;
    until(|| !spans(&h, names::STOP_ALL_DONE).is_empty()).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    idle(&h).await;
    assert!(driver_opens(&h).is_empty(), "{:?}", h.driver.calls());
    assert_eq!(bars(&h).last().unwrap().text, copy::STOPPED);
}

/// Ruling 4: "open notes" with Notes running but windowless opens it, and the next step types
/// once its window appears.
#[tokio::test(start_paused = true)]
async fn open_a_running_windowless_app() {
    let mut helper = notes();
    helper.info.on_screen = false;
    let h = harness_full(
        brain(),
        PilotConfig::default(),
        Duration::ZERO,
        vec![mail(), helper],
    );
    let driver = h.driver.clone();
    tokio::spawn(async move {
        until(|| {
            driver
                .calls()
                .iter()
                .any(|c| matches!(c, DriverCall::OpenApp { .. }))
        })
        .await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        driver.add_window(notes());
    });
    typed(&h, "open notes then write that hello").await;
    idle(&h).await;
    assert_eq!(driver_opens(&h), vec!["Notes"]);
    assert_eq!(
        typed_texts(&h),
        vec![("Note body".to_string(), "hello".to_string())]
    );
}

/// Ruling 5: the words after a fire into a text field are shown before they land: a ghost
/// cursor at the field, after the click and before `type_text`.
#[tokio::test(start_paused = true)]
async fn dictation_after_a_fire_shows_the_cursor_first() {
    let mut b = brain();
    b.rules
        .insert(0, ("write to dana", "Your reply", 0.9, "click"));
    let h = harness_with(b, PilotConfig::default());
    partial(&h, 1, "write to Dana").await;
    partial(&h, 1, "write to Dana").await;
    until(|| clicks(&h) == vec!["Your reply"]).await;
    fin(&h, 1, "write to Dana that I'm late").await;
    turn_end(&h).await;
    idle(&h).await;
    let calls = h.driver.calls();
    let click = calls
        .iter()
        .position(|c| matches!(c, DriverCall::Click { .. }))
        .unwrap();
    let typing = calls
        .iter()
        .position(|c| matches!(c, DriverCall::TypeText { .. }))
        .expect("typed");
    let (cx, cy) = REPLY_AREA.center();
    let shown = h.ui.log.lock().unwrap().iter().any(|(m, n, _)| {
        matches!(m, CoreMsg::OverlayDraw { mark: Mark::GhostCursor { x, y, .. }, .. }
            if *x == cx && *y == cy)
            && *n > click
            && *n <= typing
    });
    assert!(
        shown,
        "a cursor at the field between the click and the typing"
    );
    assert_eq!(
        typed_texts(&h),
        vec![("Your reply".to_string(), "I'm late".to_string())]
    );
}

/// Re-review 2, Important 1: a Stop while dictation reads the field draws no cursor after
/// "Stopped" (and nothing is typed).
#[tokio::test(start_paused = true)]
async fn stop_during_the_dictation_snapshot_draws_no_cursor() {
    let mut b = brain();
    b.rules
        .insert(0, ("write to dana", "Your reply", 0.9, "click"));
    let h = harness_with(b, PilotConfig::default());
    partial(&h, 1, "write to Dana").await;
    partial(&h, 1, "write to Dana").await;
    until(|| clicks(&h) == vec!["Your reply"]).await;
    h.driver.set_latency(ms(50));
    let snaps = || {
        h.driver
            .calls()
            .iter()
            .filter(|c| matches!(c, DriverCall::Snapshot { .. }))
            .count()
    };
    let before = snaps();
    fin(&h, 1, "write to Dana that I'm late").await;
    turn_end(&h).await;
    until(|| snaps() > before).await;
    esc_esc(&h).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    idle(&h).await;
    let log = h.ui.log.lock().unwrap().clone();
    let stopped = log
        .iter()
        .position(|(m, _, _)| matches!(m, CoreMsg::Bar(b) if b.text == copy::STOPPED))
        .expect("Stopped shown");
    let late: Vec<_> = log[stopped..]
        .iter()
        .filter_map(|(m, _, _)| match m {
            CoreMsg::OverlayDraw {
                id,
                mark: Mark::GhostCursor { .. },
                ttl_ms,
            } => Some((*id, *ttl_ms)),
            _ => None,
        })
        .collect();
    assert!(typed_texts(&h).is_empty(), "nothing typed");
    assert!(late.is_empty(), "cursor drawn after Stopped: {late:?}");
}

/// Re-review 2, Minor 3: the words go in at least one glide after the cursor reaches the field.
#[tokio::test(start_paused = true)]
async fn dictation_types_a_glide_after_the_cursor() {
    let mut b = brain();
    b.rules
        .insert(0, ("write to dana", "Your reply", 0.9, "click"));
    let cfg = PilotConfig::default();
    let glide = Duration::from_millis(u64::from(cfg.cursor_speed_ms));
    let h = harness_with(b, cfg);
    partial(&h, 1, "write to Dana").await;
    partial(&h, 1, "write to Dana").await;
    until(|| clicks(&h) == vec!["Your reply"]).await;
    let drawn_from = h.ui.log.lock().unwrap().len();
    fin(&h, 1, "write to Dana that I'm late").await;
    turn_end(&h).await;
    idle(&h).await;
    let (cx, cy) = REPLY_AREA.center();
    let log = h.ui.log.lock().unwrap().clone();
    let times = h.ui.times.lock().unwrap().clone();
    let drawn = (drawn_from..log.len())
        .find(|&i| {
            matches!(&log[i].0, CoreMsg::OverlayDraw { mark: Mark::GhostCursor { x, y, .. }, .. }
                if *x == cx && *y == cy)
        })
        .expect("a cursor at the field");
    let calls = h.driver.calls();
    let typing = calls
        .iter()
        .position(|c| matches!(c, DriverCall::TypeText { .. }))
        .expect("typed");
    let typed_at = h.driver.call_times()[typing];
    assert!(
        typed_at.duration_since(times[drawn]) >= glide,
        "typed {:?} after the cursor, glide is {glide:?}",
        typed_at.duration_since(times[drawn])
    );
}

/// Re-review 3: a `type_text` that errors clears the cursor it drew (nothing landed there).
#[tokio::test(start_paused = true)]
async fn failed_dictation_clears_its_cursor() {
    let mut b = brain();
    b.rules
        .insert(0, ("write to dana", "Your reply", 0.9, "click"));
    let h = harness_with(b, PilotConfig::default());
    partial(&h, 1, "write to Dana").await;
    partial(&h, 1, "write to Dana").await;
    until(|| clicks(&h) == vec!["Your reply"]).await;
    h.driver.fail_on(
        "type_text",
        wingsuit_hands::DriverError::Io("the driver went away".into()),
    );
    let from = h.ui.log.lock().unwrap().len();
    fin(&h, 1, "write to Dana that I'm late").await;
    turn_end(&h).await;
    idle(&h).await;
    let log = h.ui.log.lock().unwrap().clone();
    let (cx, cy) = REPLY_AREA.center();
    let id = log[from..]
        .iter()
        .find_map(|(m, _, _)| match m {
            CoreMsg::OverlayDraw {
                id,
                mark: Mark::GhostCursor { x, y, .. },
                ..
            } if *x == cx && *y == cy => Some(*id),
            _ => None,
        })
        .expect("a cursor at the field");
    assert!(
        log[from..].iter().any(|(m, _, _)| matches!(
            m,
            CoreMsg::OverlayClear { id: Some(c) } if *c == id
        )),
        "the cursor at the field is cleared"
    );
}

/// Re-review 2: a refused `type_text` clears the cursor it drew (nothing landed there).
#[tokio::test(start_paused = true)]
async fn refused_dictation_clears_its_cursor() {
    let mut b = brain();
    b.rules
        .insert(0, ("write to dana", "Your reply", 0.9, "click"));
    let h = harness_with(b, PilotConfig::default());
    partial(&h, 1, "write to Dana").await;
    partial(&h, 1, "write to Dana").await;
    until(|| clicks(&h) == vec!["Your reply"]).await;
    h.driver.refuse_nth("type_text", 1);
    let from = h.ui.log.lock().unwrap().len();
    fin(&h, 1, "write to Dana that I'm late").await;
    turn_end(&h).await;
    idle(&h).await;
    let log = h.ui.log.lock().unwrap().clone();
    let (cx, cy) = REPLY_AREA.center();
    let id = log[from..]
        .iter()
        .find_map(|(m, _, _)| match m {
            CoreMsg::OverlayDraw {
                id,
                mark: Mark::GhostCursor { x, y, .. },
                ..
            } if *x == cx && *y == cy => Some(*id),
            _ => None,
        })
        .expect("a cursor at the field");
    assert!(
        log[from..].iter().any(|(m, _, _)| matches!(
            m,
            CoreMsg::OverlayClear { id: Some(c) } if *c == id
        )),
        "the cursor at the field is cleared"
    );
}

/// M1: a barge-in holds the wait for an opened app's window; it does not run out meanwhile.
#[tokio::test(start_paused = true)]
async fn barge_in_holds_the_open_wait() {
    let h = cold_notes(OnOpen::Later {
        snapshot: notes(),
        after: Duration::from_secs(8),
    });
    typed(&h, "open notes then write that hello").await;
    until(|| opens(&h) == vec!["Notes"]).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    send(&h, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(typed_texts(&h).is_empty(), "paused");
    assert!(
        !status(&h)
            .outcomes
            .iter()
            .any(|(_, o)| matches!(o, StepOutcome::Failed(_))),
        "the wait did not run out while paused: {:?}",
        status(&h).outcomes
    );
    say(&h, 2, "keep going").await;
    idle(&h).await;
    assert_eq!(
        typed_texts(&h),
        vec![("Note body".to_string(), "hello".to_string())]
    );
}

/// Re-review 2, Minor 4: a pause that starts during a window listing whose answer comes back
/// past the wait's deadline still holds the wait; it does not fail while the user talks.
#[tokio::test(start_paused = true)]
async fn pause_during_the_last_listing_holds_the_open_wait() {
    // Notes' window comes 20 s after the launch, long after the 5 s wait would end.
    let h = cold_notes(OnOpen::Later {
        snapshot: notes(),
        after: Duration::from_secs(20),
    });
    // Every listing takes longer than the whole 5 s wait, so the wait's first listing is its
    // last, and its answer always comes back past the deadline.
    h.driver
        .set_latency_for("list_windows", Duration::from_secs(6));
    typed(&h, "open notes then write that hello").await;
    // After the launch: the step's own check is one listing and finding the next step's window
    // another; the wait's first poll is the third.
    let wait_listing_entered = || {
        let calls = h.driver.calls();
        calls
            .iter()
            .position(|c| matches!(c, DriverCall::OpenApp { .. }))
            .is_some_and(|open| {
                calls[open..]
                    .iter()
                    .filter(|c| matches!(c, DriverCall::ListWindows))
                    .count()
                    >= 3
            })
    };
    let mut waited = Duration::ZERO;
    while !wait_listing_entered() {
        assert!(
            waited < Duration::from_secs(60),
            "the wait never listed windows: {:?}",
            h.driver.calls()
        );
        tokio::time::sleep(ms(10)).await;
        waited += ms(10);
    }
    // The user starts talking while that listing is out.
    send(&h, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert!(
        !status(&h)
            .outcomes
            .iter()
            .any(|(_, o)| matches!(o, StepOutcome::Failed(_))),
        "the wait did not run out while paused: {:?}",
        status(&h).outcomes
    );
    say(&h, 2, "keep going").await;
    idle(&h).await;
    assert_eq!(
        typed_texts(&h),
        vec![("Note body".to_string(), "hello".to_string())]
    );
}

/// M2: the opened app's window is found whatever the case of its name.
#[tokio::test(start_paused = true)]
async fn opened_app_window_matches_its_name_in_any_case() {
    let mut upper = notes();
    upper.info.app_name = "NOTES".into();
    let h = harness_full(
        brain(),
        PilotConfig::default(),
        Duration::ZERO,
        vec![mail(), upper],
    );
    let start = Instant::now();
    typed(&h, "open notes then write that hello").await;
    idle(&h).await;
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(
        typed_texts(&h),
        vec![("Note body".to_string(), "hello".to_string())]
    );
}

/// M2: the window `open_app` returned picks the next step's window, not a guess by name.
#[tokio::test(start_paused = true)]
async fn step_after_open_uses_the_window_open_returned() {
    let mut late = notes();
    late.info.app_name = "Notes Beta".into();
    let h = cold_notes(OnOpen::Later {
        snapshot: late,
        after: Duration::from_secs(1),
    });
    typed(&h, "open notes then write that hello").await;
    idle(&h).await;
    assert_eq!(driver_opens(&h), vec!["Notes"]);
    assert_eq!(
        typed_texts(&h),
        vec![("Note body".to_string(), "hello".to_string())]
    );
}

// ---------------------------------------------------------------- tagged tasks

fn done_label(out: &StepOutcome) -> Option<(&'static str, &str)> {
    match out {
        StepOutcome::Done { label, .. } => Some(("done", label)),
        StepOutcome::WouldDo { label, .. } => Some(("would_do", label)),
        _ => None,
    }
}

/// A task's own `dry_run` travels with its text and applies to it only, however close the
/// next task follows.
#[tokio::test(start_paused = true)]
async fn a_tasks_overrides_apply_to_that_task_only() {
    let h = harness();
    typed_task(&h, "t1", "send it", Some(true)).await;
    typed_task(&h, "t2", "click reply", None).await;
    until(|| task_state(&h, "t2") == Some(TaskState::Done)).await;
    idle(&h).await;
    assert_eq!(clicks(&h), ["Reply"], "the dry run sent nothing");
    let t1 = record(&h, "t1").unwrap();
    assert_eq!(t1.state, TaskState::Done);
    assert_eq!(t1.outcomes.len(), 1, "{t1:?}");
    assert_eq!(done_label(&t1.outcomes[0].1), Some(("would_do", "Send")));
    let t2 = record(&h, "t2").unwrap();
    assert_eq!(t2.outcomes.len(), 1, "{t2:?}");
    assert_eq!(t2.outcomes[0].0, "click reply");
    assert_eq!(done_label(&t2.outcomes[0].1), Some(("done", "Reply")));
}

/// The pilot says which task it is running, and each task's outcomes are its own.
#[tokio::test(start_paused = true)]
async fn the_running_task_is_published_and_its_outcomes_tagged() {
    let h = harness();
    typed_task(&h, "t1", "send it", None).await;
    typed_task(&h, "t2", "click reply", None).await;
    until(|| confirms(&h) == 1).await;
    let st = status(&h);
    assert_eq!(st.task.as_deref(), Some("t1"));
    assert_eq!(task_state(&h, "t1"), Some(TaskState::Running));
    assert_eq!(task_state(&h, "t2"), Some(TaskState::Queued));
    assert_eq!(st.progress_panel().footer, "1 request queued");

    until(|| status(&h).task.as_deref() == Some("t2")).await;
    until(|| task_state(&h, "t2") == Some(TaskState::Done)).await;
    idle(&h).await;
    assert_eq!(status(&h).task, None);
    assert!(status(&h).progress_panel().footer.is_empty());
    assert_eq!(clicks(&h), ["Send", "Reply"]);
    let t1 = record(&h, "t1").unwrap();
    let t2 = record(&h, "t2").unwrap();
    assert_eq!(t1.outcomes.len(), 1, "{t1:?}");
    assert_eq!(done_label(&t1.outcomes[0].1), Some(("done", "Send")));
    assert_eq!(t2.outcomes.len(), 1, "{t2:?}");
    assert_eq!(done_label(&t2.outcomes[0].1), Some(("done", "Reply")));
}

#[tokio::test(start_paused = true)]
async fn activity_counts_the_queue_without_disclosing_requests_or_covering_review() {
    let h = harness();
    typed_task(&h, "review", "send it", None).await;
    until(|| confirms(&h) == 1).await;
    typed_task(&h, "sensitive-id", "click reply", None).await;
    typed_task(&h, "third", "click reply", None).await;
    until(|| task_state(&h, "third") == Some(TaskState::Queued)).await;
    let panel = status(&h).progress_panel();
    assert_eq!(panel.footer, "2 requests queued");
    assert!(!format!("{panel:?}").contains("sensitive-id"));
    assert_eq!(bars(&h).last().unwrap().kind, BarKind::Confirm);
    cancel(&h, "sensitive-id").await;
    until(|| task_state(&h, "sensitive-id") == Some(TaskState::Done)).await;
    assert_eq!(status(&h).progress_panel().footer, "1 request queued");
    idle(&h).await;
    assert!(status(&h).progress_panel().footer.is_empty());
    assert_eq!(clicks(&h), ["Send", "Reply"]);
}

async fn cancel(h: &H, id: &str) {
    send(
        h,
        PilotEvent::CancelTask {
            task: id.into(),
            t_ns: now_ns(),
        },
    )
    .await;
}

/// Cancelling a queued task drops it, records that it was cancelled, and leaves the running
/// one alone.
#[tokio::test(start_paused = true)]
async fn cancel_task_drops_a_queued_task_and_says_so() {
    let h = harness();
    typed_task(&h, "t1", "send it", None).await;
    typed_task(&h, "t2", "click reply", None).await;
    until(|| confirms(&h) == 1).await;

    cancel(&h, "t2").await;
    until(|| task_state(&h, "t2") == Some(TaskState::Done)).await;
    assert_eq!(
        record(&h, "t2").unwrap().outcomes,
        vec![("click reply".to_string(), StepOutcome::Cancelled)],
        "dropped before it ran: the caller can tell it from nothing to do"
    );
    assert_eq!(task_state(&h, "t1"), Some(TaskState::Running), "t1 runs on");
    assert!(spans(&h, names::STOP_ALL_REQUESTED).is_empty());
    idle(&h).await;
    assert_eq!(clicks(&h), ["Send"]);

    // An unknown task is nothing to cancel.
    cancel(&h, "nope").await;
    idle(&h).await;
}

/// Re-review Important 1: cancelling the running task stops that task only. The queued task
/// behind it runs, the utterance the user is speaking still gets its turn, and it is not a
/// stop-all.
#[tokio::test(start_paused = true)]
async fn cancelling_the_running_task_stops_only_that_task() {
    let h = harness();
    typed_task(&h, "t1", "send it", None).await;
    typed_task(&h, "t2", "click reply", None).await;
    until(|| confirms(&h) == 1).await;
    // The user is still talking.
    partial(&h, 1, "open notes").await;

    cancel(&h, "t1").await;
    until(|| task_state(&h, "t2") == Some(TaskState::Done)).await;
    assert_eq!(
        record(&h, "t1").unwrap().outcomes,
        vec![("send it".to_string(), StepOutcome::Cancelled)]
    );
    assert_eq!(clicks(&h), ["Reply"], "t2 ran; the send never landed");
    assert!(
        spans(&h, names::STOP_ALL_REQUESTED).is_empty(),
        "a task cancel is not a stop-all"
    );
    assert!(
        !bars(&h).iter().any(|b| b.text == copy::STOPPED),
        "the user's bar never says Stopped"
    );

    // The utterance's turn end still runs.
    fin(&h, 1, "open notes").await;
    turn_end(&h).await;
    idle(&h).await;
    assert_eq!(opens(&h), ["Notes"]);
    assert!(spans(&h, names::STOP_ALL_REQUESTED).is_empty());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(clicks(&h), ["Reply"]);
}

/// A running task that is cancelled puts the bar back the way a finished turn does.
#[tokio::test(start_paused = true)]
async fn a_cancelled_running_task_puts_the_bar_back() {
    let h = harness();
    typed_task(&h, "t1", "send it", None).await;
    until(|| confirms(&h) == 1).await;
    cancel(&h, "t1").await;
    until(|| task_state(&h, "t1") == Some(TaskState::Done)).await;
    idle(&h).await;
    let last = bars(&h).last().cloned().unwrap();
    assert_eq!(last.kind, BarKind::Idle, "{last:?}");
    assert_ne!(last.text, copy::STOPPED);
    // Its own marks are gone.
    assert!(
        msgs(&h)
            .iter()
            .any(|m| matches!(m, CoreMsg::OverlayClear { id: Some(_) }))
    );
    assert!(
        !msgs(&h)
            .iter()
            .any(|m| matches!(m, CoreMsg::OverlayClear { id: None })),
        "the user's overlay is not wiped"
    );
}

/// The user's Stop drops queued tasks too, and each says it was cancelled.
#[tokio::test(start_paused = true)]
async fn a_task_the_users_stop_dropped_says_cancelled() {
    let h = harness();
    typed_task(&h, "t1", "send it", None).await;
    typed_task(&h, "t2", "click reply", None).await;
    until(|| confirms(&h) == 1).await;
    esc_esc(&h).await;
    until(|| task_state(&h, "t2") == Some(TaskState::Done)).await;
    idle(&h).await;
    assert_eq!(
        record(&h, "t2").unwrap().outcomes,
        vec![("click reply".to_string(), StepOutcome::Cancelled)]
    );
    assert!(clicks(&h).is_empty());
}

/// Re-review Important 2: an agent's task never lifts the user's barge-in pause. The gate
/// stays shut and the bar stays as the user left it.
#[tokio::test(start_paused = true)]
async fn a_tagged_task_never_lifts_the_users_pause() {
    let h = harness();
    typed_task(&h, "t1", "send it", None).await;
    until(|| confirms(&h) == 1).await;
    send(&h, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    until(|| {
        status(&h)
            .agents
            .iter()
            .any(|a| a.state == AgentState::Paused)
    })
    .await;
    let bars_before = bars(&h).len();

    typed_task(&h, "t2", "click reply", None).await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(
        clicks(&h).is_empty(),
        "still paused: {:?}",
        h.driver.calls()
    );
    assert_eq!(bars(&h).len(), bars_before, "the bar is the user's");
    assert_eq!(task_state(&h, "t2"), Some(TaskState::Queued));
    assert!(
        status(&h)
            .agents
            .iter()
            .any(|a| a.state == AgentState::Paused)
    );

    // The user's own "keep going" resumes: the send lands, then the queued task runs.
    say(&h, 2, "keep going").await;
    until(|| task_state(&h, "t2") == Some(TaskState::Done)).await;
    idle(&h).await;
    assert_eq!(clicks(&h), ["Send", "Reply"]);
}

/// Re-review Important 2: an agent's task never finishes the user's pending turn on its
/// partial words. The user's turn waits for its final as before.
#[tokio::test(start_paused = true)]
async fn a_tagged_task_never_finishes_the_users_turn() {
    let h = harness();
    partial(&h, 1, "click").await;
    turn_end(&h).await;
    typed_task(&h, "t1", "click reply", None).await;
    fin(&h, 1, "click flag").await;
    until(|| task_state(&h, "t1") == Some(TaskState::Done)).await;
    idle(&h).await;
    assert!(
        !picks_asked(&h).contains(&"click".to_string()),
        "the user's turn ran on its final, not its partial: {:?}",
        picks_asked(&h)
    );
    let mut got = clicks(&h);
    got.sort();
    assert_eq!(got, ["Flag", "Reply"]);
}

/// Re-review Important 2: a bare stop or resume word from an agent is not the user's word.
/// It is refused, and the agents stay as they are.
#[tokio::test(start_paused = true)]
async fn a_stop_or_resume_word_as_a_task_is_refused() {
    let h = harness();
    typed_task(&h, "t1", "send it", None).await;
    until(|| confirms(&h) == 1).await;
    send(&h, PilotEvent::BargeIn { t_ns: now_ns() }).await;

    typed_task(&h, "go", "go on", None).await;
    until(|| task_state(&h, "go") == Some(TaskState::Done)).await;
    assert_eq!(
        record(&h, "go").unwrap().outcomes,
        vec![(
            "go on".to_string(),
            StepOutcome::Blocked(copy::SAY_IT_YOURSELF.to_string())
        )]
    );
    assert_eq!(copy::SAY_IT_YOURSELF, "Say that to Wingsuit yourself.");
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(clicks(&h).is_empty(), "the user's pause holds");

    typed_task(&h, "st", "stop", None).await;
    until(|| task_state(&h, "st") == Some(TaskState::Done)).await;
    assert_eq!(
        record(&h, "st").unwrap().outcomes,
        vec![(
            "stop".to_string(),
            StepOutcome::Blocked(copy::SAY_IT_YOURSELF.to_string())
        )]
    );
    assert!(spans(&h, names::STOP_ALL_REQUESTED).is_empty());
    assert_eq!(
        task_state(&h, "t1"),
        Some(TaskState::Running),
        "not stopped"
    );
    say(&h, 2, "keep going").await;
    idle(&h).await;
    assert_eq!(clicks(&h), ["Send"]);
}

// ---------------------------------------------------------------- no shell attached

/// Nothing risky lands unseen: with no shell to show the countdown, a send is refused before
/// anything is shown, and says where to confirm it. Safe and state-change steps still run.
#[tokio::test(start_paused = true)]
async fn headless_refuses_every_risky_commit() {
    let h = harness_with(
        brain(),
        PilotConfig {
            headless: true,
            ..PilotConfig::default()
        },
    );
    typed(&h, "send it").await;
    idle(&h).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(clicks(&h).is_empty(), "{:?}", h.driver.calls());
    assert_eq!(confirms(&h), 0, "no invisible countdown");
    let st = status(&h);
    assert_eq!(
        st.outcomes,
        vec![(
            "send it".to_string(),
            StepOutcome::Blocked(copy::HEADLESS_RISKY.to_string())
        )]
    );
    assert_eq!(
        copy::HEADLESS_RISKY,
        "Open Wingsuit to confirm a send, delete, pay or post."
    );

    typed(&h, "click reply").await;
    idle(&h).await;
    assert_eq!(clicks(&h), ["Reply"]);
}

/// With a shell attached, the same task counts down as before.
#[tokio::test(start_paused = true)]
async fn with_a_shell_the_same_send_counts_down() {
    let h = harness();
    typed(&h, "send it").await;
    until(|| confirms(&h) == 1).await;
    assert!(clicks(&h).is_empty());
    idle(&h).await;
    assert_eq!(clicks(&h), ["Send"]);
}

async fn shell_attached(h: &H, attached: bool) {
    send(h, PilotEvent::Shell { attached }).await;
}

/// No source of input substitutes for a visible, stoppable confirmation.
#[tokio::test(start_paused = true)]
async fn with_no_shell_a_tagged_risky_step_is_refused() {
    let h = harness();
    shell_attached(&h, false).await;
    typed_task(&h, "t1", "send it", None).await;
    until(|| task_state(&h, "t1") == Some(TaskState::Done)).await;
    idle(&h).await;
    assert_eq!(
        record(&h, "t1").unwrap().outcomes,
        vec![(
            "send it".to_string(),
            StepOutcome::Blocked(copy::HEADLESS_RISKY.to_string())
        )]
    );
    assert_eq!(confirms(&h), 0, "no unseen countdown");
    assert!(clicks(&h).is_empty());
    // Safe steps still run.
    typed_task(&h, "t2", "click reply", None).await;
    until(|| task_state(&h, "t2") == Some(TaskState::Done)).await;
    assert_eq!(clicks(&h), ["Reply"]);

    // An interactive turn must also refuse an unseen countdown.
    typed(&h, "send it").await;
    idle(&h).await;
    assert_eq!(confirms(&h), 0);
    assert_eq!(clicks(&h), ["Reply"]);
}

/// Once a shell attaches, the same task counts down; when it goes, the running task stops
/// (its countdown is no longer seen) and a task still queued is refused when its turn comes.
#[tokio::test(start_paused = true)]
async fn the_shell_flag_is_read_when_a_task_starts() {
    let h = harness();
    shell_attached(&h, false).await;
    shell_attached(&h, true).await;
    typed_task(&h, "t1", "send it", None).await;
    until(|| confirms(&h) == 1).await;
    // Queued while a shell is attached; the shell goes before its turn comes.
    typed_task(&h, "t2", "send it", None).await;
    shell_attached(&h, false).await;
    until(|| task_state(&h, "t2") == Some(TaskState::Done)).await;
    idle(&h).await;
    assert!(
        clicks(&h).is_empty(),
        "no send lands unseen: {:?}",
        clicks(&h)
    );
    assert_eq!(
        record(&h, "t2").unwrap().outcomes,
        vec![(
            "send it".to_string(),
            StepOutcome::Blocked(copy::HEADLESS_RISKY.to_string())
        )]
    );
}

/// Re-review 2, Important 1: a shell that leaves while an agent's task runs stops that task.
/// Its countdown is no longer seen, so it never fires, and the task says it was cancelled.
#[tokio::test(start_paused = true)]
async fn a_running_task_stops_when_the_shell_leaves_mid_countdown() {
    let h = harness();
    shell_attached(&h, true).await;
    typed_task(&h, "t1", "send it", None).await;
    until(|| confirms(&h) == 1).await;
    shell_attached(&h, false).await;
    until(|| task_state(&h, "t1") == Some(TaskState::Done)).await;
    idle(&h).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(clicks(&h).is_empty(), "{:?}", h.driver.calls());
    assert_eq!(
        record(&h, "t1").unwrap().outcomes,
        vec![("send it".to_string(), StepOutcome::Cancelled)]
    );
    assert!(
        spans(&h, names::STOP_ALL_REQUESTED).is_empty(),
        "not a stop-all"
    );
}

/// The rest of a running task is stopped too, not just a countdown in progress.
#[tokio::test(start_paused = true)]
async fn a_later_risky_step_never_runs_once_the_shell_leaves() {
    let h = harness();
    shell_attached(&h, true).await;
    typed_task(&h, "t1", "click reply and send it", None).await;
    until(|| clicks(&h) == ["Reply"]).await;
    shell_attached(&h, false).await;
    until(|| task_state(&h, "t1") == Some(TaskState::Done)).await;
    idle(&h).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(clicks(&h), ["Reply"], "Send is never clicked");
}

#[tokio::test(start_paused = true)]
async fn dropped_confirmation_cannot_authorize_a_click_or_poison_the_next_review() {
    let h = harness();
    typed(&h, "send it").await;
    until(|| confirms(&h) == 1).await;
    *h.ui.generation.lock().unwrap() += 1;
    idle(&h).await;
    assert!(clicks(&h).is_empty());
    assert!(matches!(
        status(&h).outcomes.last(),
        Some((_, StepOutcome::Blocked(_)))
    ));
    typed(&h, "send it").await;
    idle(&h).await;
    assert_eq!(clicks(&h), ["Send"]);
    assert_eq!(confirms(&h), 2);
}

#[tokio::test(start_paused = true)]
async fn losing_the_pill_invalidates_a_user_countdown_even_if_it_reconnects() {
    for reconnect in [false, true] {
        let h = harness();
        typed(&h, "send it").await;
        until(|| confirms(&h) == 1).await;
        shell_attached(&h, false).await;
        if reconnect {
            shell_attached(&h, true).await;
        }
        idle(&h).await;
        assert!(clicks(&h).is_empty(), "reconnect={reconnect}");
        assert!(matches!(
            status(&h).outcomes.last(),
            Some((_, StepOutcome::Blocked(_)))
        ));
        if reconnect {
            typed(&h, "send it").await;
            idle(&h).await;
            assert_eq!(clicks(&h), ["Send"]);
            assert_eq!(confirms(&h), 2);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_interactive_safe_step_can_finish_as_the_shell_leaves() {
    let h = harness();
    typed(&h, "click reply").await;
    until(|| !marks(&h).is_empty()).await;
    shell_attached(&h, false).await;
    idle(&h).await;
    assert_eq!(clicks(&h), ["Reply"]);
}

/// Re-review 2, Minor 2: cancelling a running task never puts the rest bar over a bar the
/// user is speaking into.
#[tokio::test(start_paused = true)]
async fn cancelling_a_task_keeps_the_bar_the_user_is_talking_into() {
    let h = harness();
    typed_task(&h, "t1", "send it", None).await;
    until(|| confirms(&h) == 1).await;
    partial(&h, 7, "hey can you").await;
    let before = bars(&h).len();
    cancel(&h, "t1").await;
    until(|| task_state(&h, "t1") == Some(TaskState::Done)).await;
    let after: Vec<BarState> = bars(&h).into_iter().skip(before).collect();
    assert!(
        after.iter().all(|b| b.kind != BarKind::Idle),
        "the rest bar covered the user's words: {after:?}"
    );
}

/// Re-review 3, Minor 2: only a shell that was there and leaves stops a task. A second "no
/// shell" (a refused shell while none is attached) leaves a task that started headless alone.
#[tokio::test(start_paused = true)]
async fn a_second_no_shell_event_cancels_nothing() {
    let h = harness();
    shell_attached(&h, false).await;
    h.driver.set_latency_for("click", Duration::from_secs(2));
    typed_task(&h, "t1", "click reply", None).await;
    until(|| task_state(&h, "t1") == Some(TaskState::Running)).await;
    shell_attached(&h, false).await;
    until(|| task_state(&h, "t1") == Some(TaskState::Done)).await;
    idle(&h).await;
    assert_eq!(clicks(&h), ["Reply"]);
    let outcomes = record(&h, "t1").unwrap().outcomes;
    assert!(
        !outcomes.iter().any(|(_, o)| *o == StepOutcome::Cancelled),
        "{outcomes:?}"
    );
}

/// QA 2026-12-16: the screen-capture alert focused in front. Its title never reaches the
/// quick gate, and the words still land in the frontmost usable window, never "Which window?".
#[tokio::test(start_paused = true)]
async fn a_focused_macos_alert_is_passed_over_and_never_listed() {
    let mut alert = vault(true);
    alert.info.win = WindowRef {
        pid: 90,
        window_id: 900,
    };
    alert.info.app_name = "UserNotificationCenter".into();
    alert.info.bundle_id = "com.apple.UserNotificationCenter".into();
    alert.info.title = "Screen capture alert".into();
    alert.elements = vec![el("a1", 0, "AXButton", "Allow", r(10.0, 10.0))];
    let mut m = mail();
    m.info.focused = false;
    let h = harness_full(brain(), always(), Duration::ZERO, vec![alert, m]);
    say(&h, 1, "click reply").await;
    idle(&h).await;
    assert_eq!(clicks(&h), vec!["Reply"]);
    for r in h.decider.requests() {
        if let Some(Question::Choice { criteria, .. }) = r.questions.get("window") {
            assert!(criteria.get("Screen capture alert").is_none());
        }
        assert!(!r.state.contains("UserNotificationCenter"), "{}", r.state);
    }
    assert!(
        !h.driver
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::Snapshot { win, .. } if win.window_id == 900)),
        "the alert is never looked at"
    );
}
