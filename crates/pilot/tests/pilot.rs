//! The conversation controller: partials, turn ends, dictation, edits, stop-all and barge-in.
//!
//! Every test runs on paused tokio time. Ordering is asserted through the `MemorySink` record
//! order and the fakes' recorded calls, never through wall-clock gaps: spans read the real
//! clock, and the machine running these may be heavily loaded.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use wingsuit_decide::{
    Answer, DecideError, FakeDecider, Question, Router, SystemOneRequest, SystemOneResponse,
};
use wingsuit_hands::Driver;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_pilot::config::{ListenMode, PilotConfig};
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::pilot::{Pilot, PilotDeps, PilotHandle};
use wingsuit_pilot::ui::UiOut;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::CoreMsg;
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, Tracer};

// ---------------------------------------------------------------- fixture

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
    H { driver, pilot }
}

fn harness_with(b: Brain, cfg: PilotConfig) -> H {
    harness_full(b, cfg, Duration::ZERO, vec![mail(), notes(), vault(false)])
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

// ---------------------------------------------------------------- turn end

// ---------------------------------------------------------------- mid-sentence

// ---------------------------------------------------------------- dictation and edits

// ---------------------------------------------------------------- stop

// ---------------------------------------------------------------- for me?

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

// ---------------------------------------------------------------- barge-in and answers

// ---------------------------------------------------------------- typed, panel, shutdown

// ---------------------------------------------------------------- fix round 1

// ---------------------------------------------------------------- fix round 2 (Task 31 re-review)

// ---------------------------------------------------------------- tagged tasks

// ---------------------------------------------------------------- no shell attached
