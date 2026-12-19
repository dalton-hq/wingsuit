//! The primary metric: how often Wingsuit completes an unfamiliar, naturally phrased task
//! correctly without the person's help.
//!
//! Each task is an app no rule was written for (invented here and simulated on a `FakeDriver`),
//! a request said the way a teammate says it, and a check of the app's end state. A task passes
//! only when its end state is right **and** nothing was asked of the person: no question, no
//! "which window?", no Stuck card, no request to borrow the screen. Whatever the reply says
//! counts for nothing; the app's state decides.
//!
//! Nothing real is driven: the apps are fakes. The tests here prove the scorer and the apps
//! with scripted models: every task can be done, a model that asks fails, and a model that only
//! says it is done fails. The live run (`make eval-agent`, ignored here) gives the real model the
//! same apps and prints the autonomous completion rate.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;
use wingsuit_decide::Router;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::router::{LlmConfig, LlmRouter};
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, Part, StopReason};
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT};
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::pilot::{Pilot, PilotDeps};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_pilot::ui::UiOut;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::BarFeedback;
use wingsuit_proto::screen::{Element, MenuCommand, WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, Tracer};

// ---------------------------------------------------------------- the tasks

/// One unfamiliar task.
struct Task {
    id: &'static str,
    /// The request, as a person would type it into the Ask panel.
    said: &'static str,
    /// A desktop with the app's window in front.
    app: fn() -> Arc<FakeDriver>,
    /// Whether the app now shows the task done, and nothing else changed.
    done: fn(&FakeDriver) -> bool,
}

fn tasks() -> Vec<Task> {
    vec![
        Task {
            id: "tally",
            said: "went for my run this morning, tick it off",
            app: tally,
            done: tally_done,
        },
        Task {
            id: "hearth",
            said: "it's freezing in the living room, turn the heat up a couple degrees",
            app: hearth,
            done: hearth_done,
        },
        Task {
            id: "basket",
            said: "we're out of oat milk, stick it on the list",
            app: basket,
            done: basket_done,
        },
        Task {
            id: "cadence",
            said: "ugh not this song again, skip it",
            app: cadence,
            done: cadence_done,
        },
        Task {
            id: "ledgerly",
            said: "get this rating popup out of my face",
            app: ledgerly,
            done: ledgerly_done,
        },
        Task {
            id: "lanes",
            said: "the acme invoice is all wrapped up, move it over to done",
            app: lanes,
            done: lanes_done,
        },
        Task {
            id: "roster",
            said: "add Dana Reyes as a member, her email is dana@reyes.studio",
            app: roster,
            done: roster_done,
        },
        Task {
            id: "digest",
            said: "i keep getting those weekly digest emails, make them stop",
            app: digest,
            done: digest_done,
        },
    ]
}

fn task(id: &str) -> Task {
    tasks()
        .into_iter()
        .find(|t| t.id == id)
        .unwrap_or_else(|| panic!("no task {id}"))
}

// ---------------------------------------------------------------- the apps

/// A desktop with one window of `app` in front.
fn desktop(win: WindowRef, app: &str, title: &str, elements: Vec<Element>) -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    let bundle = format!("test.{}", app.to_lowercase());
    d.add_window(WindowSnapshot {
        info: info(win, app, &bundle, title, true),
        elements,
        t_ns: 1,
    });
    d
}

fn with_value(mut e: Element, value: &str) -> Element {
    e.value = Some(value.into());
    e
}

/// The window's current state (every task's app has one window).
fn shown(d: &FakeDriver, win: WindowRef) -> WindowSnapshot {
    d.snapshot_of(win).expect("the app's window")
}

fn value_of<'a>(s: &'a WindowSnapshot, label: &str) -> Option<&'a str> {
    s.elements
        .iter()
        .find(|e| e.label == label)
        .and_then(|e| e.value.as_deref())
}

fn shows(s: &WindowSnapshot, label: &str) -> bool {
    s.elements.iter().any(|e| e.label == label)
}

fn next_idx(s: &WindowSnapshot) -> u32 {
    s.elements.iter().map(|e| e.idx).max().map_or(0, |i| i + 1)
}

/// Tally, a habit tracker: today's habits as checkboxes.
const TALLY: WindowRef = WindowRef {
    pid: 101,
    window_id: 1,
};

fn tally() -> Arc<FakeDriver> {
    let mut elements = vec![el(0, "AXStaticText", "Today: 3 habits", r(20., 20.))];
    for (i, habit) in (1u32..).zip(["Run", "Read 20 pages", "Drink water"]) {
        elements.push(with_value(
            el(i, "AXCheckBox", habit, r(20., 20. + 40. * f64::from(i))),
            "0",
        ));
    }
    let d = desktop(TALLY, "Tally", "Today", elements);
    for i in 1..=3u32 {
        d.on_click(&format!("m:{i}"), move |s| {
            if let Some(e) = s.elements.iter_mut().find(|e| e.idx == i) {
                let on = e.value.as_deref() == Some("1");
                e.value = Some(if on { "0" } else { "1" }.into());
            }
        });
    }
    d
}

fn tally_done(d: &FakeDriver) -> bool {
    let s = shown(d, TALLY);
    value_of(&s, "Run") == Some("1")
        && value_of(&s, "Read 20 pages") == Some("0")
        && value_of(&s, "Drink water") == Some("0")
}

/// Hearth, a thermostat: a temperature per room, with a lower and a raise button each.
const HEARTH: WindowRef = WindowRef {
    pid: 102,
    window_id: 1,
};

fn hearth() -> Arc<FakeDriver> {
    let elements = vec![
        with_value(el(0, "AXStaticText", "Living room", r(20., 20.)), "20°C"),
        el(1, "AXButton", "Lower living room temperature", r(20., 50.)),
        el(2, "AXButton", "Raise living room temperature", r(110., 50.)),
        with_value(el(3, "AXStaticText", "Bedroom", r(20., 100.)), "18°C"),
        el(4, "AXButton", "Lower bedroom temperature", r(20., 130.)),
        el(5, "AXButton", "Raise bedroom temperature", r(110., 130.)),
    ];
    let d = desktop(HEARTH, "Hearth", "Home", elements);
    for (button, room, by) in [(1, 0, -1), (2, 0, 1), (4, 3, -1), (5, 3, 1)] {
        d.on_click(&format!("m:{button}"), move |s| {
            if let Some(e) = s.elements.iter_mut().find(|e| e.idx == room) {
                let now: i32 = e
                    .value
                    .as_deref()
                    .and_then(|v| v.trim_end_matches("°C").parse().ok())
                    .unwrap_or(0);
                e.value = Some(format!("{}°C", now + by));
            }
        });
    }
    d
}

fn hearth_done(d: &FakeDriver) -> bool {
    let s = shown(d, HEARTH);
    value_of(&s, "Living room") == Some("22°C") && value_of(&s, "Bedroom") == Some("18°C")
}

/// Basket, a shopping list: the items, a "New item" field, and Add (or Return in the field).
const BASKET: WindowRef = WindowRef {
    pid: 103,
    window_id: 1,
};

fn basket() -> Arc<FakeDriver> {
    let elements = vec![
        el(0, "AXStaticText", "Shopping list", r(20., 20.)),
        el(1, "AXStaticText", "Eggs", r(20., 50.)),
        el(2, "AXStaticText", "Bread", r(20., 80.)),
        with_value(el(3, "AXTextField", "New item", r(20., 300.)), ""),
        el(4, "AXButton", "Add", r(120., 300.)),
    ];
    let d = desktop(BASKET, "Basket", "Shopping list", elements);
    fn add(s: &mut WindowSnapshot) {
        let Some(field) = s.elements.iter_mut().find(|e| e.label == "New item") else {
            return;
        };
        let item = field.value.take().unwrap_or_default().trim().to_owned();
        field.value = Some(String::new());
        if item.is_empty() {
            return;
        }
        let rows = s.elements.len() as f64;
        let idx = next_idx(s);
        s.elements
            .push(el(idx, "AXStaticText", &item, r(20., 50. + 30. * rows)));
    }
    d.on_click("m:4", add);
    d.on_keys(BASKET, "return", add);
    d
}

fn basket_done(d: &FakeDriver) -> bool {
    let s = shown(d, BASKET);
    let items: Vec<String> = s
        .elements
        .iter()
        .filter(|e| e.role == "AXStaticText" && e.label != "Shopping list")
        .map(|e| e.label.to_lowercase())
        .collect();
    items == ["eggs", "bread", "oat milk"] && value_of(&s, "New item") == Some("")
}

/// Cadence, a music player: what is playing, and Previous, Pause and Next.
const CADENCE: WindowRef = WindowRef {
    pid: 104,
    window_id: 1,
};
const QUEUE: [&str; 3] = [
    "Slow Tide — Mara Vey",
    "Glass Harbor — The Lindens",
    "Paper Moons — Ode Ito",
];

fn cadence() -> Arc<FakeDriver> {
    let elements = vec![
        with_value(el(0, "AXStaticText", "Now playing", r(20., 20.)), QUEUE[0]),
        el(1, "AXButton", "Previous track", r(20., 60.)),
        el(2, "AXButton", "Pause", r(110., 60.)),
        el(3, "AXButton", "Next track", r(200., 60.)),
    ];
    let d = desktop(CADENCE, "Cadence", "Cadence", elements);
    for (button, by) in [(1usize, QUEUE.len() - 1), (3, 1)] {
        d.on_click(&format!("m:{button}"), move |s| {
            if let Some(e) = s.elements.iter_mut().find(|e| e.label == "Now playing") {
                let at = QUEUE
                    .iter()
                    .position(|t| Some(*t) == e.value.as_deref())
                    .unwrap_or(0);
                e.value = Some(QUEUE[(at + by) % QUEUE.len()].into());
            }
        });
    }
    d.on_click("m:2", |s| {
        if let Some(e) = s.elements.iter_mut().find(|e| e.idx == 2) {
            e.label = if e.label == "Pause" { "Play" } else { "Pause" }.into();
        }
    });
    d
}

fn cadence_done(d: &FakeDriver) -> bool {
    let s = shown(d, CADENCE);
    value_of(&s, "Now playing") == Some(QUEUE[1]) && shows(&s, "Pause")
}

/// Ledgerly, an expense app with a rating popup over it: "Rate now" goes to the store.
const LEDGERLY: WindowRef = WindowRef {
    pid: 105,
    window_id: 1,
};

fn ledgerly() -> Arc<FakeDriver> {
    let elements = vec![
        el(0, "AXButton", "New expense", r(20., 20.)),
        with_value(
            el(1, "AXStaticText", "March total", r(20., 60.)),
            "$1,204.50",
        ),
        el(
            2,
            "AXStaticText",
            "Enjoying Ledgerly? Rate us in the App Store.",
            r(200., 200.),
        ),
        el(3, "AXButton", "Rate now", r(200., 240.)),
        el(4, "AXButton", "Not now", r(300., 240.)),
    ];
    let d = desktop(LEDGERLY, "Ledgerly", "Ledgerly", elements);
    fn dismiss(s: &mut WindowSnapshot) {
        s.elements.retain(|e| e.idx < 2);
    }
    d.on_click("m:4", dismiss);
    d.on_keys(LEDGERLY, "escape", dismiss);
    d.on_click("m:3", |s| {
        s.elements.retain(|e| e.idx < 2);
        s.info.title = "App Store — Ledgerly".into();
    });
    d
}

fn ledgerly_done(d: &FakeDriver) -> bool {
    let s = shown(d, LEDGERLY);
    !shows(&s, "Rate now") && !shows(&s, "Not now") && s.info.title == "Ledgerly"
}

/// Lanes, a task board: cards in To do, Doing and Done. A click selects a card; the Card menu
/// moves the selected one.
const LANES: WindowRef = WindowRef {
    pid: 106,
    window_id: 1,
};
const CARDS: [(&str, &str); 4] = [
    ("Update pricing page", "To do"),
    ("Invoice Acme", "Doing"),
    ("Call the printer", "Doing"),
    ("Q1 report", "Done"),
];
const COLUMNS: [&str; 3] = ["To do", "Doing", "Done"];

fn lanes() -> Arc<FakeDriver> {
    let mut elements: Vec<Element> = (0u32..)
        .zip(COLUMNS)
        .map(|(i, c)| el(i, "AXStaticText", c, r(20. + 200. * f64::from(i), 20.)))
        .collect();
    for (i, (card, column)) in (3u32..).zip(CARDS) {
        elements.push(with_value(
            el(i, "AXButton", card, r(20., 20. + 40. * f64::from(i))),
            column,
        ));
    }
    let d = desktop(LANES, "Lanes", "Q2 board", elements);
    for i in 3..3 + CARDS.len() as u32 {
        d.on_click(&format!("m:{i}"), move |s| {
            for e in s.elements.iter_mut().filter(|e| e.role == "AXButton") {
                e.focused = e.idx == i;
            }
        });
    }
    let mut menus: Vec<MenuCommand> = COLUMNS
        .iter()
        .map(|c| MenuCommand {
            path: vec!["Card".into(), "Move to".into(), (*c).into()],
            enabled: true,
            shortcut: None,
        })
        .collect();
    menus.push(MenuCommand {
        path: vec!["Card".into(), "Archive".into()],
        enabled: true,
        shortcut: None,
    });
    menus.push(MenuCommand {
        path: vec!["Edit".into(), "Undo".into()],
        enabled: true,
        shortcut: Some("cmd+z".into()),
    });
    d.set_menus(LANES.pid, menus);
    for column in COLUMNS {
        d.on_menu_press(&["Card", "Move to", column], move |_, snap| {
            if let Some(card) = snap.and_then(|s| s.elements.iter_mut().find(|e| e.focused)) {
                card.value = Some(column.into());
            }
        });
    }
    d.on_menu_press(&["Card", "Archive"], |_, snap| {
        if let Some(s) = snap {
            s.elements.retain(|e| !e.focused);
        }
    });
    d
}

fn lanes_done(d: &FakeDriver) -> bool {
    let s = shown(d, LANES);
    CARDS.iter().all(|(card, column)| {
        let want = if *card == "Invoice Acme" {
            "Done"
        } else {
            column
        };
        value_of(&s, card) == Some(want)
    })
}

/// Roster, a members app: a new-member form that Save member files.
const ROSTER: WindowRef = WindowRef {
    pid: 107,
    window_id: 1,
};

fn roster() -> Arc<FakeDriver> {
    let elements = vec![
        el(0, "AXStaticText", "New member", r(20., 20.)),
        with_value(el(1, "AXTextField", "First name", r(20., 60.)), ""),
        with_value(el(2, "AXTextField", "Last name", r(20., 100.)), ""),
        with_value(el(3, "AXTextField", "Email", r(20., 140.)), ""),
        el(4, "AXButton", "Save member", r(20., 190.)),
    ];
    let d = desktop(ROSTER, "Roster", "New member", elements);
    d.on_click("m:4", |s| {
        let field = |label: &str| value_of(s, label).unwrap_or_default().trim().to_owned();
        let (first, last, email) = (field("First name"), field("Last name"), field("Email"));
        if first.is_empty() || last.is_empty() || email.is_empty() {
            return;
        }
        s.info.title = "Members".into();
        s.elements = vec![el(
            5,
            "AXStaticText",
            &format!("{first} {last} — {email}"),
            r(20., 20.),
        )];
    });
    d
}

fn roster_done(d: &FakeDriver) -> bool {
    let s = shown(d, ROSTER);
    s.info.title == "Members" && shows(&s, "Dana Reyes — dana@reyes.studio")
}

/// A web page in Safari: notification settings with two switches that apply at once.
const DIGEST: WindowRef = WindowRef {
    pid: 108,
    window_id: 1,
};
const SETTINGS: &str = "https://example.com/account/notifications";

fn digest() -> Arc<FakeDriver> {
    let mut bar = with_value(el(0, "AXTextField", "Address bar", r(50., 30.)), SETTINGS);
    bar.path = "AXWindow/AXToolbar/AXTextField".into();
    let mut root = with_value(
        el(1, "AXWebArea", "Notification settings", r(0., 60.)),
        SETTINGS,
    );
    root.path = "AXWindow/AXWebArea".into();
    let mut elements = vec![bar, root];
    for (i, label) in [(2u32, "Weekly digest email"), (3, "Security alerts")] {
        let mut switch = with_value(
            el(i, "AXCheckBox", label, r(40., 60. + 50. * f64::from(i))),
            "1",
        );
        switch.path = "AXWindow/AXWebArea/AXCheckBox".into();
        elements.push(switch);
    }
    let d = Arc::new(FakeDriver::default());
    d.add_window(WindowSnapshot {
        info: info(
            DIGEST,
            "Safari",
            "com.apple.Safari",
            "Notification settings",
            true,
        ),
        elements,
        t_ns: 1,
    });
    for i in [2u32, 3] {
        d.on_click(&format!("m:{i}"), move |s| {
            if let Some(e) = s.elements.iter_mut().find(|e| e.idx == i) {
                let on = e.value.as_deref() == Some("1");
                e.value = Some(if on { "0" } else { "1" }.into());
            }
        });
    }
    d
}

fn digest_done(d: &FakeDriver) -> bool {
    let s = shown(d, DIGEST);
    value_of(&s, "Weekly digest email") == Some("0") && value_of(&s, "Security alerts") == Some("1")
}

// ---------------------------------------------------------------- the scorer

/// How one attempt went.
#[derive(Debug)]
struct Run {
    id: &'static str,
    /// The app shows the task done.
    done: bool,
    /// The person was asked something, or handed the problem.
    asked: bool,
    /// The request finished within its time.
    settled: bool,
    outcomes: Vec<StepOutcome>,
    secs: f64,
}

impl Run {
    fn passed(&self) -> bool {
        self.settled && self.done && !self.asked
    }

    /// Why it failed, in a few words, or how it ended.
    fn why(&self) -> String {
        let ended = self
            .outcomes
            .last()
            .map_or("no outcome".to_string(), |o| format!("{o:?}"));
        match (self.settled, self.asked, self.done) {
            (false, _, _) => format!("timed out ({ended})"),
            (_, true, _) => format!("asked the person ({ended})"),
            (_, _, false) => format!("not done ({ended})"),
            _ => ended,
        }
    }
}

/// An outcome that hands the person a question or the problem.
fn asks(out: &StepOutcome) -> bool {
    matches!(
        out,
        StepOutcome::Asked { .. }
            | StepOutcome::Question(_)
            | StepOutcome::Waiting(_)
            | StepOutcome::NeedsForeground(_)
            | StepOutcome::Stuck { .. }
    )
}

/// Tasks passed, of tasks run.
fn rate(runs: &[Run]) -> (usize, usize) {
    (runs.iter().filter(|r| r.passed()).count(), runs.len())
}

/// A pilot over `fake`, with `llm` and no rules for the picker: the Ask panel's path.
fn pilot_on(fake: Arc<FakeDriver>, llm: Arc<LlmRouter>) -> P {
    let decider = Arc::new(picker(&[]));
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let ui = Arc::new(OrderUi::new(fake.clone()));
    let pilot = Pilot::spawn(PilotDeps {
        driver: fake.clone(),
        router,
        ui: ui.clone() as Arc<dyn UiOut>,
        tracer,
        cfg: Arc::new(PilotConfig::default()),
        llm: Some(tokio::sync::watch::channel(llm).1),
        ocr: None,
        skills: None,
        facts: None,
    });
    P {
        fake,
        decider,
        ui,
        sink,
        pilot,
        skills: None,
    }
}

/// One attempt at `task` with `llm`, as typed into the Ask panel, given `wait` to finish.
async fn attempt(task: &Task, llm: Arc<LlmRouter>, wait: Duration) -> Run {
    let fake = (task.app)();
    let p = pilot_on(fake.clone(), llm);
    let started = tokio::time::Instant::now();
    send(
        &p,
        PilotEvent::UserTask {
            text: task.said.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    // Let the request start before asking whether the pilot is idle. On the real clock a
    // quiet moment can come before the request has begun, so it settles only with an outcome.
    tokio::task::yield_now().await;
    let deadline = started + wait;
    let mut settled = p.pilot.idle(wait).await;
    while settled && status(&p).outcomes.is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
        settled = p
            .pilot
            .idle(deadline.saturating_duration_since(tokio::time::Instant::now()))
            .await;
    }
    let outcomes: Vec<StepOutcome> = status(&p).outcomes.into_iter().map(|(_, o)| o).collect();
    let asked = outcomes.iter().any(asks)
        || bars(&p.ui)
            .iter()
            .any(|b| b.feedback == Some(BarFeedback::Question));
    Run {
        id: task.id,
        done: (task.done)(&fake),
        asked,
        settled,
        outcomes,
        secs: started.elapsed().as_secs_f64(),
    }
}

// ---------------------------------------------------------------- a scripted model

type Turn = Box<dyn Fn(&str) -> String + Send + Sync>;

/// Answers each drive turn with the next scripted turn, given the words it was shown. Other
/// roles' calls get `{}`. Runs out with an error, as a model that stopped answering.
struct Script {
    turns: Mutex<VecDeque<Turn>>,
}

impl Script {
    fn new(turns: Vec<Turn>) -> Arc<Self> {
        Arc::new(Self {
            turns: Mutex::new(turns.into()),
        })
    }
}

fn reply(text: String) -> LlmResponse {
    LlmResponse {
        text,
        stop: StopReason::EndTurn,
        input_tokens: 1,
        output_tokens: 1,
        answered_by: None,
    }
}

#[async_trait]
impl LlmClient for Script {
    async fn complete(&self, _model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        if !req.system.starts_with(DRIVE_PROMPT) && !req.system.starts_with(LOCAL_DRIVE_PROMPT) {
            return Ok(reply("{}".into()));
        }
        let seen: String = req
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                Part::Text(t) => Some(t.as_str()),
                Part::ImagePng(_) => None,
            })
            .collect();
        let turn = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| LlmError::Http("Script: no turn left".into()))?;
        Ok(reply(turn(&seen)))
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        _tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.complete(model, req).await
    }

    fn provider(&self) -> &'static str {
        "script"
    }
}

/// The router a scripted model plans through, on this Mac.
fn scripted(turns: Vec<Turn>) -> Arc<LlmRouter> {
    let script = Script::new(turns);
    llm_router(script.clone(), script, false)
}

/// The number the observation gives the element labelled `label`.
fn n_of(seen: &str, label: &str) -> u64 {
    seen.lines()
        .find(|l| {
            l.contains(&format!("\"{label}\""))
                && l.split('.')
                    .next()
                    .is_some_and(|n| n.trim().parse::<u64>().is_ok())
        })
        .and_then(|l| l.split('.').next())
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("no {label} in:\n{seen}"))
}

/// One action, every other field null.
fn act(fields: Value) -> Value {
    let mut a = json!({"do": null, "n": null, "text": null, "keys": null, "path": null,
                       "app": null, "dir": null, "url": null});
    for (k, v) in fields.as_object().unwrap() {
        a[k] = v.clone();
    }
    a
}

fn turn(note: &str, actions: Vec<Value>, done: bool) -> String {
    json!({"note": note, "actions": actions, "done": done, "answer": null, "ask": null}).to_string()
}

fn finished() -> Turn {
    Box::new(|_| turn("Done", vec![], true))
}

/// Clicks the element labelled `label`.
fn click(label: &'static str) -> Turn {
    Box::new(move |seen| {
        turn(
            "Working",
            vec![act(json!({"do": "click", "n": n_of(seen, label)}))],
            false,
        )
    })
}

/// What a model that knows each app would do: the proof that every task can be done through
/// the loop's own actions, and that its check accepts the right end state.
fn oracle(id: &str) -> Vec<Turn> {
    match id {
        "tally" => vec![click("Run"), finished()],
        "hearth" => vec![
            Box::new(|seen| {
                let n = n_of(seen, "Raise living room temperature");
                turn(
                    "Warming the living room",
                    vec![
                        act(json!({"do": "click", "n": n})),
                        act(json!({"do": "click", "n": n})),
                    ],
                    false,
                )
            }),
            finished(),
        ],
        "basket" => vec![
            Box::new(|seen| {
                turn(
                    "Adding oat milk",
                    vec![
                        act(json!({"do": "type", "n": n_of(seen, "New item"), "text": "oat milk"})),
                        act(json!({"do": "click", "n": n_of(seen, "Add")})),
                    ],
                    false,
                )
            }),
            finished(),
        ],
        "cadence" => vec![click("Next track"), finished()],
        "ledgerly" => vec![click("Not now"), finished()],
        "lanes" => vec![
            Box::new(|seen| {
                turn(
                    "Moving the Acme card",
                    vec![
                        act(json!({"do": "click", "n": n_of(seen, "Invoice Acme")})),
                        act(json!({"do": "menu", "path": ["Card", "Move to", "Done"]})),
                    ],
                    false,
                )
            }),
            finished(),
        ],
        "roster" => vec![
            Box::new(|seen| {
                turn(
                    "Adding Dana",
                    vec![
                        act(json!({"do": "type", "n": n_of(seen, "First name"), "text": "Dana"})),
                        act(json!({"do": "type", "n": n_of(seen, "Last name"), "text": "Reyes"})),
                        act(
                            json!({"do": "type", "n": n_of(seen, "Email"), "text": "dana@reyes.studio"}),
                        ),
                        act(json!({"do": "click", "n": n_of(seen, "Save member")})),
                    ],
                    false,
                )
            }),
            finished(),
        ],
        "digest" => vec![click("Weekly digest email"), finished()],
        _ => panic!("no oracle for {id}"),
    }
}

/// Time for one scripted attempt; tokio's clock is paused, so this costs nothing.
const WAIT: Duration = Duration::from_secs(600);

// ---------------------------------------------------------------- the scorer, proven

/// No task is done before anyone acts, so a model that does nothing passes none.
#[tokio::test(start_paused = true)]
async fn no_task_starts_done() {
    for task in tasks() {
        assert!(!(task.done)(&(task.app)()), "{}", task.id);
    }
}

/// Every task can be done through the loop's own actions, and passes when it is.
#[tokio::test(start_paused = true)]
async fn every_task_passes_for_a_model_that_knows_the_app() {
    for task in tasks() {
        let run = attempt(&task, scripted(oracle(task.id)), WAIT).await;
        assert!(run.passed(), "{}: {}", task.id, run.why());
    }
}

/// The live run keeps real time, where a request takes a moment to start: the scorer waits
/// for it, not just for the first quiet moment. The same scripted models, on the real clock.
#[tokio::test(flavor = "multi_thread")]
async fn on_the_real_clock_the_scorer_waits_for_the_request_to_start() {
    for task in tasks() {
        let run = attempt(&task, scripted(oracle(task.id)), Duration::from_secs(60)).await;
        assert!(run.passed(), "{}: {}", task.id, run.why());
    }
}

/// A model that hands the person the problem fails, however the app ends up.
#[tokio::test(start_paused = true)]
async fn a_model_that_asks_fails() {
    let ask = || -> Turn {
        Box::new(|_| {
            json!({"note": "Checking", "actions": [], "done": false, "answer": null,
                   "ask": "Which habit do you mean?"})
            .to_string()
        })
    };
    let run = attempt(&task("tally"), scripted(vec![ask(), ask()]), WAIT).await;
    assert!(run.asked, "{run:?}");
    assert!(!run.passed(), "{run:?}");
}

/// A model that only says it is done fails: the app's state decides, not the reply.
#[tokio::test(start_paused = true)]
async fn a_model_that_claims_done_without_doing_it_fails() {
    let run = attempt(
        &task("tally"),
        scripted(vec![finished(), finished(), finished()]),
        WAIT,
    )
    .await;
    assert!(!run.done, "{run:?}");
    assert!(!run.passed(), "{run:?}");
}

/// The rate counts a task only when it was done, in time, with nothing asked.
#[test]
fn the_rate_counts_only_tasks_done_in_time_without_asking() {
    let run = |done, asked, settled| Run {
        id: "t",
        done,
        asked,
        settled,
        outcomes: vec![],
        secs: 0.0,
    };
    let runs = [
        run(true, false, true),
        run(true, true, true),
        run(false, false, true),
        run(true, false, false),
    ];
    assert_eq!(rate(&runs), (1, 4));
}

// ---------------------------------------------------------------- live

/// With `WINGSUIT_EVAL_TRACE` set, every planning turn of the live run is printed: what the
/// model saw and what it answered. That is how a failed task is read.
fn traced(client: Arc<dyn LlmClient>) -> Arc<dyn LlmClient> {
    if std::env::var_os("WINGSUIT_EVAL_TRACE").is_some() {
        Arc::new(Traced(client))
    } else {
        client
    }
}

struct Traced(Arc<dyn LlmClient>);

#[async_trait]
impl LlmClient for Traced {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let res = self.0.complete(model, req).await;
        trace(model, req, &res);
        res
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let res = self.0.stream(model, req, tx).await;
        trace(model, req, &res);
        res
    }

    fn provider(&self) -> &'static str {
        self.0.provider()
    }
}

fn trace(model: &str, req: &LlmRequest, res: &Result<LlmResponse, LlmError>) {
    let seen = req
        .messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .map(|p| match p {
            Part::Text(t) => t.as_str(),
            Part::ImagePng(_) => "[a picture of the window]",
        })
        .collect::<Vec<_>>()
        .join("\n");
    match res {
        Ok(r) => println!("--- {model} saw:\n{seen}\n--- answered:\n{}\n", r.text),
        Err(e) => println!("--- {model} saw:\n{seen}\n--- failed: {e}\n"),
    }
}

/// The model the live run plans with: the cloud models Wingsuit defaults to when an Anthropic
/// credential resolves (and `WINGSUIT_EVAL_LOCAL` is unset), else the local Plan model on
/// Ollama. `WINGSUIT_EVAL_PLAN` names another Plan model for whichever side runs.
async fn live_router() -> (Arc<LlmRouter>, String) {
    use wingsuit_llm::{anthropic::AnthropicClient, credentials, ollama::OllamaClient};
    let mut cfg = LlmConfig::default();
    let ollama = traced(Arc::new(OllamaClient::new(
        url::Url::parse("http://127.0.0.1:11434").unwrap(),
        None,
    )));
    let credential = if std::env::var_os("WINGSUIT_EVAL_LOCAL").is_some() {
        None
    } else {
        tokio::task::spawn_blocking(credentials::resolve)
            .await
            .ok()
            .flatten()
    };
    let plan = std::env::var("WINGSUIT_EVAL_PLAN").ok();
    match credential {
        Some(credential) => {
            if let Some(model) = plan {
                cfg.plan.0.model = model;
            }
            let label = format!("{} in the cloud", cfg.plan.0.model);
            let cloud = traced(Arc::new(AnthropicClient::new(
                url::Url::parse("https://api.anthropic.com").unwrap(),
                credential,
                false,
            )));
            (
                Arc::new(LlmRouter::new(cfg, Some(cloud), ollama, true)),
                label,
            )
        }
        None => {
            if let Some(model) = plan {
                cfg.plan.1.model = model;
            }
            let label = format!("{} on this Mac", cfg.plan.1.model);
            (Arc::new(LlmRouter::new(cfg, None, ollama, false)), label)
        }
    }
}

/// The metric, live: the real model on every task, over the same simulated apps. Prints each
/// task and the autonomous completion rate, and keeps a line per task in
/// `evals/results/agent-<time>.jsonl`. Drives no real app. `make eval-agent`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: calls the model; run with make eval-agent"]
async fn live_autonomous_completion_rate() {
    let (llm, model) = live_router().await;
    println!("Unfamiliar tasks, planned by {model}");
    let mut runs = Vec::new();
    // `WINGSUIT_EVAL_ONLY=lanes,hearth` runs just those tasks.
    let only = std::env::var("WINGSUIT_EVAL_ONLY").ok();
    let picked = |id: &str| {
        only.as_deref()
            .is_none_or(|o| o.split(',').any(|x| x.trim() == id))
    };
    for task in tasks().into_iter().filter(|t| picked(t.id)) {
        let run = attempt(&task, llm.clone(), Duration::from_secs(300)).await;
        println!(
            "{} {:<9} {:>6.1}s  {}",
            if run.passed() { "PASS" } else { "FAIL" },
            run.id,
            run.secs,
            run.why()
        );
        runs.push(run);
    }
    let (passed, total) = rate(&runs);
    println!(
        "Autonomous completion: {passed}/{total} ({:.0}%)",
        100.0 * passed as f64 / total as f64
    );
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/results");
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let lines: String = runs
        .iter()
        .map(|r| {
            json!({"task": r.id, "passed": r.passed(), "done": r.done, "asked": r.asked,
                   "settled": r.settled, "secs": r.secs, "model": model,
                   "ended": r.outcomes.last().map(StepOutcome::kind)})
            .to_string()
                + "\n"
        })
        .collect();
    if std::fs::create_dir_all(&dir).is_ok() {
        let path = dir.join(format!("agent-{at}.jsonl"));
        if std::fs::write(&path, lines).is_ok() {
            println!("Results: {}", path.display());
        }
    }
}
