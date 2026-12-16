//! The task loop (`drive.rs`): observe → decide a few actions → act → observe, until done.
//!
//! Hermetic: a scripted LLM whose turns read the observation they are sent, a `FakeDriver`
//! wrapped with menu commands, a scripted picker that is never asked, and paused time.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use serde_json::json;
use tokio::sync::mpsc::Sender;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_hands::{ActionOutcome, Driver, DriverError, Effect, ElementRef};
use wingsuit_llm::{
    LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, Part, Role, StopReason,
};
use wingsuit_pilot::config::{DriveLimits, PilotConfig};
use wingsuit_pilot::copy;
use wingsuit_pilot::drive::{DriveEnd, DriveHost, Goal, drive, parse_turn};
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::facts::{Battery, Facts, MacFacts};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{BarKind, CoreMsg};
use wingsuit_proto::screen::{MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot};

// ---------------------------------------------------------------- a scripted LLM

type Turn = Box<dyn Fn(&str) -> String + Send + Sync>;

/// Answers each call with the next scripted turn, given the call's last user text. Records
/// every request. A turn may be slow.
struct ScriptLlm {
    turns: Mutex<VecDeque<(Duration, Turn)>>,
    requests: Mutex<Vec<(String, LlmRequest)>>,
    /// Calls of other roles, answered with `{}`.
    others: Mutex<Vec<LlmRequest>>,
}

impl ScriptLlm {
    fn new(turns: Vec<Turn>) -> Arc<Self> {
        Self::slow(turns.into_iter().map(|t| (Duration::ZERO, t)).collect())
    }

    fn slow(turns: Vec<(Duration, Turn)>) -> Arc<Self> {
        Arc::new(Self {
            turns: Mutex::new(turns.into()),
            requests: Mutex::new(Vec::new()),
            others: Mutex::new(Vec::new()),
        })
    }

    fn requests(&self) -> Vec<(String, LlmRequest)> {
        self.requests.lock().unwrap().clone()
    }

    /// The user text of request `i`'s first message.
    fn seen(&self, i: usize) -> String {
        text_of(&self.requests()[i].1, 0)
    }
}

fn text_of(req: &LlmRequest, msg: usize) -> String {
    req.messages[msg]
        .parts
        .iter()
        .filter_map(|p| match p {
            Part::Text(t) => Some(t.clone()),
            Part::ImagePng(_) => None,
        })
        .collect()
}

#[async_trait]
impl LlmClient for ScriptLlm {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        // Other roles' calls (an unsure pick, vision) find nothing.
        if !req.system.starts_with(wingsuit_pilot::drive::DRIVE_PROMPT) {
            self.others.lock().unwrap().push(req.clone());
            return Ok(LlmResponse {
                text: "{}".into(),
                stop: StopReason::EndTurn,
                input_tokens: 1,
                output_tokens: 1,
            });
        }
        self.requests
            .lock()
            .unwrap()
            .push((model.to_string(), req.clone()));
        let next = self.turns.lock().unwrap().pop_front();
        let Some((delay, turn)) = next else {
            return Err(LlmError::Http("ScriptLlm: no turn left".into()));
        };
        tokio::time::sleep(delay).await;
        let last = text_of(req, req.messages.len() - 1);
        Ok(LlmResponse {
            text: turn(&last),
            stop: StopReason::EndTurn,
            input_tokens: 10,
            output_tokens: 5,
        })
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

/// A turn that always answers `v`.
fn says(v: serde_json::Value) -> Turn {
    let text = v.to_string();
    Box::new(move |_| text.clone())
}

fn raw(text: &'static str) -> Turn {
    Box::new(move |_| text.to_string())
}

/// One action with every other field null.
fn act(fields: serde_json::Value) -> serde_json::Value {
    let mut a = json!({"do": null, "n": null, "text": null, "keys": null, "path": null, "app": null, "dir": null});
    for (k, v) in fields.as_object().unwrap() {
        a[k] = v.clone();
    }
    a
}

fn turn(note: &str, actions: Vec<serde_json::Value>, done: bool) -> serde_json::Value {
    json!({"note": note, "actions": actions, "done": done, "answer": null, "ask": null})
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

// ---------------------------------------------------------------- a driver with menus

/// What pressing a menu command does to the fake's windows.
type OnPress = Box<dyn Fn(&FakeDriver, &[String]) + Send + Sync>;

/// Delegates to a [`FakeDriver`] and adds menu commands: pressing one records its path and
/// runs its effect on the window.
struct Menus {
    fake: Arc<FakeDriver>,
    menus: Vec<MenuCommand>,
    pressed: Mutex<Vec<Vec<String>>>,
    on_press: OnPress,
    /// `press_menu` is the trait's default (no background route).
    unsupported: bool,
    /// Clicks land but nothing can confirm them (an AXPress), so a step's check fails.
    unverified: std::sync::atomic::AtomicBool,
}

impl Menus {
    fn new(
        fake: Arc<FakeDriver>,
        menus: Vec<MenuCommand>,
        on_press: impl Fn(&FakeDriver, &[String]) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            fake,
            menus,
            pressed: Mutex::new(Vec::new()),
            on_press: Box::new(on_press),
            unsupported: false,
            unverified: std::sync::atomic::AtomicBool::new(false),
        })
    }
}

fn menu(path: &[&str], shortcut: Option<&str>) -> MenuCommand {
    MenuCommand {
        path: path.iter().map(|s| s.to_string()).collect(),
        enabled: true,
        shortcut: shortcut.map(str::to_string),
    }
}

#[async_trait]
impl Driver for Menus {
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        self.fake.list_windows().await
    }
    async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
        self.fake.list_apps().await
    }
    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
        self.fake.snapshot(session, win).await
    }
    async fn click(
        &self,
        session: &str,
        target: &ElementRef,
    ) -> Result<ActionOutcome, DriverError> {
        let mut out = self.fake.click(session, target).await?;
        if self.unverified.load(std::sync::atomic::Ordering::SeqCst) {
            out.effect = Effect::Unverifiable;
        }
        Ok(out)
    }
    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.click_point(session, win, x, y).await
    }
    async fn type_text(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.type_text(session, target, text).await
    }
    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError> {
        let out = self.fake.press_keys(session, win, keys).await?;
        // A menu's shortcut does what the menu does, as in a real app.
        if let Some(m) = self
            .menus
            .iter()
            .find(|m| m.shortcut.as_deref() == Some(keys))
        {
            (self.on_press)(&self.fake, &m.path);
        }
        Ok(out)
    }
    async fn scroll(
        &self,
        session: &str,
        target: &ElementRef,
        dy: i32,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.scroll(session, target, dy).await
    }
    async fn set_value(
        &self,
        session: &str,
        target: &ElementRef,
        value: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.set_value(session, target, value).await
    }
    async fn open_app(&self, session: &str, app: &str) -> Result<WindowInfo, DriverError> {
        self.fake.open_app(session, app).await
    }
    async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError> {
        self.fake.capture_png(session, win).await
    }
    async fn end_session(&self, session: &str) -> Result<(), DriverError> {
        self.fake.end_session(session).await
    }
    async fn menu_commands(&self, _win: WindowRef) -> Result<Vec<MenuCommand>, DriverError> {
        Ok(self.menus.clone())
    }
    async fn press_menu(
        &self,
        _session: &str,
        _win: WindowRef,
        path: &[String],
    ) -> Result<ActionOutcome, DriverError> {
        if self.unsupported {
            return Err(DriverError::BackgroundUnsupported("menus".into()));
        }
        self.pressed.lock().unwrap().push(path.to_vec());
        (self.on_press)(&self.fake, path);
        Ok(ActionOutcome {
            ok: true,
            background: true,
            effect: Effect::Unverifiable,
            detail: "pressed".into(),
        })
    }
}

// ---------------------------------------------------------------- fixtures

const NOTES: WindowRef = WindowRef {
    pid: 3,
    window_id: 30,
};

/// A Notes-like window: a list of notes and one empty note body.
fn notes() -> WindowSnapshot {
    let mut body = el(
        1,
        "AXTextArea",
        "Note",
        Rect {
            x: 200.0,
            y: 100.0,
            w: 500.0,
            h: 400.0,
        },
    );
    body.value = Some("Old note".into());
    WindowSnapshot {
        info: info(NOTES, "Notes", "com.apple.Notes", "Notes", true),
        elements: vec![el(0, "AXButton", "Share", r(600.0, 10.0)), body],
        t_ns: 1,
    }
}

/// "File > New Note" empties the body, as a new note would.
fn new_note(fake: &FakeDriver, path: &[String]) {
    if path.last().is_some_and(|p| p == "New Note") {
        let mut snap = fake.snapshot_of(NOTES).unwrap();
        snap.elements[1].value = Some(String::new());
        snap.info.title = "New Note".into();
        fake.add_window(snap);
    }
}

struct Harness {
    s: S,
    menus: Arc<Menus>,
    host: Arc<RecHost>,
}

/// Records the panel lines and how each ended.
#[derive(Default)]
struct RecHost {
    lines: Mutex<Vec<(String, Option<bool>)>>,
    entered: Mutex<Vec<WindowRef>>,
}

#[async_trait]
impl DriveHost for RecHost {
    async fn enter(&self, win: &WindowInfo) -> bool {
        self.entered.lock().unwrap().push(win.win);
        true
    }
    fn line(&self, text: &str) -> usize {
        let mut l = self.lines.lock().unwrap();
        l.push((text.to_string(), None));
        l.len() - 1
    }
    fn line_end(&self, i: usize, ok: bool) {
        self.lines.lock().unwrap()[i].1 = Some(ok);
    }
}

fn harness(cfg: PilotConfig, llm: Arc<ScriptLlm>, menus: Vec<MenuCommand>) -> Harness {
    harness_with(cfg, llm, menus, false)
}

fn harness_with(
    cfg: PilotConfig,
    llm: Arc<ScriptLlm>,
    menus: Vec<MenuCommand>,
    unsupported: bool,
) -> Harness {
    let fake = mail_driver();
    fake.add_window(notes());
    let mut m = Menus::new(fake.clone(), menus, new_note);
    Arc::get_mut(&mut m).unwrap().unsupported = unsupported;
    let router = llm_router(
        Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![])),
        llm,
        false,
    );
    let s = llm_step_harness_with_driver(fake, m.clone(), cfg, router);
    Harness {
        s,
        menus: m,
        host: Arc::new(RecHost::default()),
    }
}

/// A step harness with an LLM, driving `driver`.
fn llm_step_harness_with_driver(
    fake: Arc<FakeDriver>,
    driver: Arc<dyn Driver>,
    cfg: PilotConfig,
    llm: Arc<wingsuit_llm::router::LlmRouter>,
) -> S {
    let mut s = step_harness_with(fake, driver, picker(&[]), cfg);
    Arc::get_mut(&mut s.ctx).unwrap().llm = Some(llm);
    s
}

fn goal(text: &str) -> Goal {
    Goal {
        utterance: 7,
        text: text.into(),
    }
}

fn notes_win() -> WindowInfo {
    notes().info
}

fn bars_of(h: &Harness) -> Vec<wingsuit_proto::messages::BarState> {
    h.s.ui.rec.bars()
}

// ---------------------------------------------------------------- the tests

#[tokio::test(start_paused = true)]
async fn a_three_turn_goal_uses_a_menu_types_and_reports_done() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Starting a note",
            vec![act(json!({"do": "menu", "path": ["File", "New Note"]}))],
            false,
        )),
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Writing the list",
                vec![act(
                    json!({"do": "type", "n": n, "text": "eggs, milk, oat milk"}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(
        PilotConfig::default(),
        llm.clone(),
        vec![
            menu(&["File", "New Note"], Some("cmd+n")),
            menu(&["Edit", "Undo"], Some("cmd+z")),
        ],
    );
    let g = goal("yo can you jot down a grocery list: eggs, milk and that oat stuff");
    let out = drive(&h.s.ctx, &notes_win(), &g, h.host.as_ref()).await;

    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!((out.turns, out.actions), (3, 2));
    assert_eq!(
        *h.menus.pressed.lock().unwrap(),
        vec![vec!["File".to_string(), "New Note".to_string()]]
    );
    let note = h.s.fake.snapshot_of(NOTES).unwrap().elements[1]
        .value
        .clone();
    assert_eq!(note.as_deref(), Some("eggs, milk, oat milk"));
    // The model saw the menus and the goal, and the history of what it did.
    let first = llm.seen(0);
    assert!(first.contains("File > New Note [cmd+n]"), "{first}");
    assert!(first.contains("<goal>yo can you jot down"), "{first}");
    let third = llm.seen(2);
    assert!(third.contains("menu File > New Note → done"), "{third}");
    assert!(
        third.contains("type 2 \"eggs, milk, oat milk\" → done") || third.contains("→ done"),
        "{third}"
    );
    // Each action is a panel line, done; each turn's note went on the bar.
    let lines = h.host.lines.lock().unwrap().clone();
    assert_eq!(
        lines,
        vec![
            ("Choose File > New Note".to_string(), Some(true)),
            ("Type \"eggs, milk, oat milk\"".to_string(), Some(true)),
        ]
    );
    let notes_shown: Vec<String> = bars_of(&h)
        .into_iter()
        .filter(|b| b.kind == BarKind::Acting)
        .map(|b| b.text)
        .collect();
    assert!(
        notes_shown.contains(&"Writing the list".to_string()),
        "{notes_shown:?}"
    );
    // Traced: three turns, two actions.
    assert_eq!(marks_named(&h.s.sink, "drive.turn").len(), 3);
    assert_eq!(marks_named(&h.s.sink, "drive.action").len(), 2);
    let t = &marks_named(&h.s.sink, "drive.turn")[0];
    assert!(t.attrs.get("model").is_some() && t.attrs.get("ms").is_some());
    assert_eq!(t.attrs["actions"], json!(1));
    // The typed text is in the undo log like a step's.
    assert!(!h.s.ctx.undo.lock().await.is_empty());
    // The request is byte-stable up front and asks for JSON.
    let req = &llm.requests()[0].1;
    assert!(req.system.starts_with(wingsuit_pilot::drive::DRIVE_PROMPT));
    assert!(req.json_schema.is_some());
    // The outcome is Done.
    assert!(matches!(out.outcome(&g), StepOutcome::Done { .. }));
}

#[tokio::test(start_paused = true)]
async fn a_risky_action_in_the_loop_counts_down_and_stop_cancels_it() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        let n = n_of(seen, "Send");
        turn(
            "Sending it",
            vec![act(json!({"do": "click", "n": n}))],
            false,
        )
        .to_string()
    })]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let ctx = h.s.ctx.clone();
    let host = h.host.clone();
    let run = tokio::spawn(async move {
        drive(&ctx, &mail_win(), &goal("send it to Dana"), host.as_ref()).await
    });
    until(|| confirms(&h.s.ui) == 1).await;
    assert!(clicks(&h.s.fake).is_empty());
    h.s.ctx.cancel.cancel();
    let out = run.await.unwrap();
    assert_eq!(out.end, DriveEnd::Cancelled);
    assert!(!clicks(&h.s.fake).contains(&token_of("Send")));
    assert_eq!(h.host.lines.lock().unwrap()[0].1, Some(false));
}

#[tokio::test(start_paused = true)]
async fn the_turn_budget_stops_the_loop_in_plain_words() {
    let wait = || says(turn("Waiting", vec![act(json!({"do": "wait"}))], false));
    let llm = ScriptLlm::new(vec![wait(), wait(), wait()]);
    let cfg = PilotConfig {
        drive: DriveLimits {
            max_turns: 2,
            ..DriveLimits::default()
        },
        ..PilotConfig::default()
    };
    let h = harness(cfg, llm.clone(), vec![]);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("wait around"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_BUDGET.into()));
    assert_eq!(out.turns, 2);
    assert_eq!(llm.requests().len(), 2);
    let last = bars_of(&h).pop().unwrap();
    assert_eq!(
        (last.kind, last.text.as_str()),
        (BarKind::Waiting, copy::DRIVE_BUDGET)
    );
    assert_eq!(
        out.outcome(&goal("x")),
        StepOutcome::Failed(copy::DRIVE_BUDGET.into())
    );
}

#[tokio::test(start_paused = true)]
async fn the_action_budget_stops_mid_batch() {
    let five = (0..5).map(|_| act(json!({"do": "wait"}))).collect();
    let llm = ScriptLlm::new(vec![says(turn("Waiting", five, false))]);
    let cfg = PilotConfig {
        drive: DriveLimits {
            max_actions: 3,
            ..DriveLimits::default()
        },
        ..PilotConfig::default()
    };
    let h = harness(cfg, llm, vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("wait"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_BUDGET.into()));
    assert_eq!(out.actions, 3);
}

#[tokio::test(start_paused = true)]
async fn the_loop_detector_stops_the_same_click_on_the_same_screen() {
    let flag = || -> Turn {
        Box::new(|seen: &str| {
            let n = n_of(seen, "Flag");
            turn("Flagging", vec![act(json!({"do": "click", "n": n}))], false).to_string()
        })
    };
    let llm = ScriptLlm::new((0..6).map(|_| flag()).collect());
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_LOOPED.into()));
    // Two clicks landed; the third never did.
    assert_eq!(clicks(&h.s.fake), vec![token_of("Flag"), token_of("Flag")]);
}

#[tokio::test(start_paused = true)]
async fn invalid_json_gets_one_retry_with_the_error() {
    let llm = ScriptLlm::new(vec![
        raw("Sure! I'll open a new note for you."),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    let reqs = llm.requests();
    assert_eq!(reqs.len(), 2);
    let retry = &reqs[1].1;
    assert_eq!(retry.messages.len(), 3);
    assert_eq!(retry.messages[1].role, Role::Assistant);
    assert!(text_of(retry, 2).contains("only the JSON object"));
    // A turn still counts once.
    assert_eq!(out.turns, 1);
}

#[tokio::test(start_paused = true)]
async fn invalid_json_twice_stops_with_a_clear_message() {
    let llm = ScriptLlm::new(vec![raw("nope"), raw("{\"note\": 3}")]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_CONFUSED.into()));
    assert_eq!(llm.requests().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn ask_shows_the_question_and_ends_the_loop() {
    let q = "Which Dana, Lee or Ortiz?";
    let llm = ScriptLlm::new(vec![says(
        json!({"note": "Checking", "actions": [], "done": false, "answer": null, "ask": q}),
    )]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("message dana"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Asked(q.into()));
    let last = bars_of(&h).pop().unwrap();
    assert_eq!((last.kind, last.text.as_str()), (BarKind::Waiting, q));
    assert!(
        h.s.fake
            .calls()
            .iter()
            .all(|c| !matches!(c, DriverCall::Click { .. }))
    );
}

#[tokio::test(start_paused = true)]
async fn a_question_goal_reads_the_window_and_returns_its_answer() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        assert!(seen.contains("Total: $420.00"), "{seen}");
        json!({"note": "Reading", "actions": [], "done": true,
               "answer": "The Acme invoice comes to $420.00.", "ask": null})
        .to_string()
    })]);
    let cfg = PilotConfig {
        speak_confirms: true,
        ..PilotConfig::default()
    };
    let h = harness(cfg, llm, vec![]);
    let mut inv = mail();
    let mut total = el(9, "AXStaticText", "Total", r(20.0, 500.0));
    total.value = Some("$420.00".into());
    inv.elements.push(total);
    h.s.fake.add_window(inv);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("what's the total on the Acme thing"),
        h.host.as_ref(),
    )
    .await;
    let answer = "The Acme invoice comes to $420.00.";
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some(answer.into())
        }
    );
    let last = bars_of(&h).pop().unwrap();
    assert_eq!(last.text, answer);
    assert!(
        h.s.ui
            .rec
            .msgs()
            .iter()
            .any(|m| matches!(m, CoreMsg::Speak { text } if text == answer))
    );
}

#[tokio::test(start_paused = true)]
async fn a_blackout_window_is_never_observed_or_listed() {
    let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    // Started in the password manager: nothing is read, nothing is asked.
    let out = drive(
        &h.s.ctx,
        &vault().info,
        &goal("copy my bank password"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Ended(StepOutcome::Blocked(_))));
    assert!(llm.requests().is_empty());
    assert_eq!(snapshots_of(&h.s.fake, VAULT), 0);
    assert_eq!(captures(&h.s.fake), 0);
    // Working in Mail, the vault's window is not among the windows the model is told about.
    let out = drive(&h.s.ctx, &mail_win(), &goal("anything"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    let seen = llm.seen(0);
    assert!(!seen.contains("1Password"), "{seen}");
    assert!(seen.contains("Notes"), "{seen}");
    assert_eq!(snapshots_of(&h.s.fake, VAULT), 0);
}

#[tokio::test(start_paused = true)]
async fn opening_a_blackout_app_stops_before_looking_at_it() {
    let llm = ScriptLlm::new(vec![says(turn(
        "Opening",
        vec![act(json!({"do": "open", "app": "1Password"}))],
        false,
    ))]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("open my vault"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        matches!(out.end, DriveEnd::Ended(StepOutcome::Blocked(_))),
        "{:?}",
        out.end
    );
    assert_eq!(snapshots_of(&h.s.fake, VAULT), 0);
    assert_eq!(out.win.win, MAIL);
}

#[tokio::test(start_paused = true)]
async fn open_switches_the_loop_to_that_apps_window() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening Notes",
            vec![act(json!({"do": "open", "app": "Notes"}))],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(seen.contains("App: Notes"), "{seen}");
            turn("Done", vec![], true).to_string()
        }),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("jot it in notes"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(out.win.win, NOTES);
    assert_eq!(*h.host.entered.lock().unwrap(), vec![MAIL, NOTES]);
}

#[tokio::test(start_paused = true)]
async fn a_slow_model_hits_the_deadline() {
    // Past even the first turn's room to load the model.
    let llm = ScriptLlm::slow(vec![(
        Duration::from_secs(60),
        says(turn("Done", vec![], true)),
    )]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_SLOW.into()));
}

/// QA 2026-12-16: every goal stopped at "The model took too long" while qwen3.5:9b loaded
/// (about 16 s cold on a 16 GB Mac). The first local turn has room to load the model.
#[tokio::test(start_paused = true)]
async fn the_first_local_turn_has_room_to_load_the_model() {
    let llm = ScriptLlm::slow(vec![(
        Duration::from_secs(30),
        says(turn("Done", vec![], true)),
    )]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
}

/// Once the model is loaded, a turn as slow as a cold load is too slow.
#[tokio::test(start_paused = true)]
async fn a_later_slow_turn_still_hits_the_deadline() {
    let llm = ScriptLlm::slow(vec![
        (
            Duration::from_secs(1),
            says(turn("Waiting", vec![act(json!({"do": "wait"}))], false)),
        ),
        (Duration::from_secs(30), says(turn("Done", vec![], true))),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_SLOW.into()));
}

/// The cloud gets no such room: its models are always loaded.
#[tokio::test(start_paused = true)]
async fn the_first_cloud_turn_has_no_load_allowance() {
    let cloud = ScriptLlm::slow(vec![(
        Duration::from_secs(30),
        says(turn("Done", vec![], true)),
    )]);
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(fake.clone(), vec![], new_note);
    let router = llm_router(cloud, ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake, m, PilotConfig::default(), router);
    let host = RecHost::default();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_SLOW.into()));
}

#[tokio::test(start_paused = true)]
async fn local_only_never_reaches_the_cloud_client() {
    let local = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let cloud = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let fake = mail_driver();
    let router = llm_router(cloud.clone(), local.clone(), false);
    let s = llm_step_harness_with_driver(fake.clone(), fake, PilotConfig::default(), router);
    let out = drive(
        &s.ctx,
        &mail_win(),
        &goal("anything"),
        &wingsuit_pilot::drive::NoHost,
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(local.requests().len(), 1);
    assert!(cloud.requests().is_empty());
}

#[tokio::test(start_paused = true)]
async fn typed_secrets_and_password_fields_never_reach_the_model() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            assert!(!seen.contains("hunter2"), "{seen}");
            let n = n_of(seen, "Password");
            turn(
                "Typing",
                vec![act(json!({"do": "type", "n": n, "text": "letmein"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let mut snap = mail();
    snap.elements[4].value = Some("my hunter2 note".into());
    let mut pw = el(8, "AXTextField", "Password", r(20.0, 120.0));
    pw.secure = true;
    snap.elements.push(pw);
    h.s.fake.add_window(snap);
    h.s.ctx.typed_secret("hunter2");
    let out = drive(&h.s.ctx, &mail_win(), &goal("log in"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(typed(&h.s.fake).is_empty());
    assert!(
        llm.seen(1).contains(copy::DRIVE_NO_PASSWORDS),
        "{}",
        llm.seen(1)
    );
}

#[tokio::test(start_paused = true)]
async fn a_menu_the_app_cannot_take_in_the_background_is_a_failed_action_not_a_borrow() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "New note",
            vec![
                act(json!({"do": "menu", "path": ["File", "New Note"]})),
                act(json!({"do": "key", "keys": "cmd+n"})),
            ],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(seen.contains(copy::DRIVE_NO_MENUS), "{seen}");
            turn(
                "Shortcut",
                vec![act(json!({"do": "key", "keys": "cmd+n"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness_with(
        PilotConfig::default(),
        llm,
        vec![menu(&["File", "New Note"], Some("cmd+n"))],
        true,
    );
    let out = drive(&h.s.ctx, &notes_win(), &goal("new note"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    // The failed menu ended its batch: the shortcut ran once, on the next turn.
    assert_eq!(pressed(&h.s.fake), vec!["cmd+n".to_string()]);
    assert!(
        !h.s.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::SetForegroundAllowed { .. }))
    );
}

#[tokio::test(start_paused = true)]
async fn an_invented_number_or_menu_fails_without_acting() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Trying",
            vec![act(json!({"do": "click", "n": 99}))],
            false,
        )),
        says(turn(
            "Trying",
            vec![act(
                json!({"do": "menu", "path": ["Format", "Make Plain Text"]}),
            )],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("plain text"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(llm.seen(1).contains("99 is not in the list"));
    assert!(llm.seen(2).contains("not in the list"));
    assert!(h.menus.pressed.lock().unwrap().is_empty());
    assert!(clicks(&h.s.fake).is_empty());
}

#[test]
fn parse_turn_tolerates_a_code_fence_and_caps_the_batch() {
    let six: Vec<_> = (0..6).map(|_| act(json!({"do": "wait"}))).collect();
    let text = format!("```json\n{}\n```", turn("x", six, false));
    let t = parse_turn(&text).unwrap();
    assert_eq!(t.actions.len(), 5);
    assert!(
        parse_turn(
            "{\"note\": \"x\", \"actions\": [], \"done\": false, \"answer\": null, \"ask\": \"\"}"
        )
        .is_err()
    );
    assert!(
        parse_turn("{\"note\": \"x\", \"actions\": [{\"do\": \"fly\"}], \"done\": false}").is_err()
    );
}

#[tokio::test(start_paused = true)]
async fn pause_holds_the_loop_before_its_next_turn() {
    let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.ctx.gate.pause();
    let ctx = h.s.ctx.clone();
    let host = h.host.clone();
    let run =
        tokio::spawn(
            async move { drive(&ctx, &notes_win(), &goal("anything"), host.as_ref()).await },
        );
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(llm.requests().is_empty());
    h.s.ctx.gate.resume();
    let out = run.await.unwrap();
    assert_eq!(out.end, DriveEnd::Done { answer: None });
}

// ---------------------------------------------------------------- routing: who goes to the loop

/// Pinned: what stays on the fast path (rules, shortcuts, the picker) and what is a goal for
/// the loop, said the way a teammate would say it.
#[test]
fn the_router_sends_goals_to_the_loop_and_keeps_simple_commands_fast() {
    use wingsuit_pilot::drive::wants_loop;
    use wingsuit_pilot::plan::split;
    use wingsuit_pilot::spans::segment;
    let fast = [
        "open Safari",
        "play",
        "click Reply",
        "save",
        "save the file",
        "scroll down",
        "type hello world",
        "open Notes and type buy milk",
        "new tab",
        "press return",
        "select all",
        "zoom in",
        "reply to Dana saying I'll be late",
        "click the blue button in the top right corner",
        "write a note about lunch",
        "set my PIN to 4321",
        "type my password hunter2",
        "how do I export a PDF",
        // Words said with no command are dictation, typed where the user is.
        "see you at five",
        "are you free tomorrow?",
        "sounds good, thanks a lot",
        "hello Dana",
        // Two commands the rules cannot split: the Plan role splits them into fast steps.
        "save the draft before you send it",
        // Dictated to someone else: a lead with no request after it is still dictation.
        "Can you pick up milk on the way home?",
        "hey are you free tomorrow?",
        "let me know when you land",
        "I need to leave early today",
        "let's meet at 5",
        "can you send me the deck when you get a sec",
        // "remind me to …" with no question after it is dictation, as before.
        "remind me to call mom",
        // Asked of someone else, not of the pilot.
        "how are you doing today",
        "is that you at the door?",
        // Saying what the speaker will do is dictation, save or not.
        "I'll fix the deck tonight and save",
        "ok now save",
        "hi Dana, can you fix the deck when you get a sec",
    ];
    let goals = [
        "make a note with my grocery list: eggs, milk and that oat stuff",
        "yo can you jot down a grocery list with eggs, milk and that oat stuff",
        "find the invoice from Acme and tell me the total",
        "what's the total on the Acme thing",
        "how many unread emails do I have",
        "when is my next meeting?",
        "rename the three screenshots on the desktop to march-1, march-2, march-3",
        "set the font of this doc to 14 pt and save it as notes.txt",
        "bump the font up a bit",
        "get rid of that draft",
        "start a new doc and write a two-line haiku about coffee",
        "close every tab except this one",
        "can you open Safari",
        "could you archive all the newsletters from this week",
        "please clean up my desktop",
        "go through my inbox and flag anything from my boss that needs a reply today",
        "tell me the total on the Acme invoice",
        "hey what's the total on the Acme thing",
        "do me a favor and rename these files by date",
        // QA 2026-12-16 (s15): a question with "remind me" in front is still a question.
        "remind me what's on the shopping list i've got up",
        "remind me when the dentist thing is",
        // A question that opens with "how's" or "is" asks for an answer, never a click.
        "how's the battery on my AirPods",
        "how is the upload going in that window",
        "is spotify in dark mode",
        "are the notes in this doc numbered",
        // QA 2026-12-16: a change, then a save, said like a teammate, is one goal.
        "oh and butter, stick it at the bottom of that grocery doc n save",
        "i can barely read that letter in textedit, bump the font up a bit and save",
        "theres a typo in the launch note, 'recieve'… fix it n save pls",
        "add up the numbers in the expenses doc and write Total: whatever it comes to at the bottom, then save",
        "priya's taking over from dana on the handoff doc… swap the name everywhere, leave the rest, save",
        // A later clause that asks for a change.
        "the intro reads weird, swap the first two lines",
    ];
    for text in fast {
        let tasks = split(&segment(text));
        assert!(
            !wants_loop(text, &tasks),
            "should stay on the fast path: {text}"
        );
    }
    for text in goals {
        let tasks = split(&segment(text));
        assert!(wants_loop(text, &tasks), "should go to the loop: {text}");
    }
}

// ---------------------------------------------------------------- routing in the pilot

fn pilot_with(
    llm: Arc<ScriptLlm>,
    menus: Vec<MenuCommand>,
    decider: wingsuit_decide::FakeDecider,
) -> (P, Arc<Menus>) {
    pilot_full(llm, menus, decider, PilotConfig::default(), None)
}

fn pilot_with_facts(
    llm: Arc<ScriptLlm>,
    menus: Vec<MenuCommand>,
    decider: wingsuit_decide::FakeDecider,
    facts: Option<Arc<dyn MacFacts>>,
) -> (P, Arc<Menus>) {
    pilot_full(llm, menus, decider, PilotConfig::default(), facts)
}

fn pilot_cfg(
    llm: Arc<ScriptLlm>,
    menus: Vec<MenuCommand>,
    decider: wingsuit_decide::FakeDecider,
    cfg: PilotConfig,
) -> (P, Arc<Menus>) {
    pilot_full(llm, menus, decider, cfg, None)
}

fn pilot_full(
    llm: Arc<ScriptLlm>,
    menus: Vec<MenuCommand>,
    decider: wingsuit_decide::FakeDecider,
    cfg: PilotConfig,
    facts: Option<Arc<dyn MacFacts>>,
) -> (P, Arc<Menus>) {
    let fake = mail_driver();
    fake.add_window(notes());
    // Notes is the focused window; Mail is behind it.
    let mut m = mail();
    m.info.focused = false;
    fake.add_window(m);
    let menus = Menus::new(fake.clone(), menus, |fake: &FakeDriver, path: &[String]| {
        if path.last().is_some_and(|p| p == "Bigger") {
            let mut snap = fake.snapshot_of(NOTES).unwrap();
            snap.info.title = "Notes (bigger)".into();
            fake.add_window(snap);
        }
    });
    let router = llm_router(
        Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![])),
        llm,
        false,
    );
    let (_tx, rx) = tokio::sync::watch::channel(router);
    std::mem::forget(_tx);
    let p = llm_pilot_harness_facts(fake, menus.clone(), decider, cfg, rx, None, facts);
    (p, menus)
}

#[tokio::test(start_paused = true)]
async fn a_goal_said_like_a_teammate_runs_the_loop_not_dictation() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Making the font bigger",
            vec![act(
                json!({"do": "menu", "path": ["Format", "Font", "Bigger"]}),
            )],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let (p, menus) = pilot_with(
        llm.clone(),
        vec![menu(&["Format", "Font", "Bigger"], Some("cmd+="))],
        picker(&[]),
    );
    type_in(&p, "bump the font up a bit").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 2);
    assert!(llm.seen(0).contains("App: Notes"), "{}", llm.seen(0));
    assert_eq!(menus.pressed.lock().unwrap().len(), 1);
    // Nothing was typed: the words were never dictation.
    assert!(typed(&p.fake).is_empty());
    let st = status(&p);
    assert!(
        matches!(st.outcomes.last(), Some((_, StepOutcome::Done { .. }))),
        "{:?}",
        st.outcomes
    );
    // The panel: the goal's line, then one line per action.
    let lines: Vec<String> = st.agents[0].steps.iter().map(|l| l.text.clone()).collect();
    assert!(
        lines.contains(&"Choose Format > Font > Bigger".to_string()),
        "{lines:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_simple_command_keeps_the_fast_path_and_never_calls_the_loop() {
    let llm = ScriptLlm::new(vec![]);
    let (p, _) = pilot_with(
        llm.clone(),
        vec![],
        picker(&[rule("flag", "Flag", "click")]),
    );
    // Mail in front for this one.
    let mut m = mail();
    m.info.focused = true;
    p.fake.add_window(m);
    let mut n = notes();
    n.info.focused = false;
    p.fake.add_window(n);
    type_in(&p, "click flag").await;
    idle(&p).await;
    assert!(llm.requests().is_empty());
    assert_eq!(clicks(&p.fake), vec![token_of("Flag")]);
}

#[tokio::test(start_paused = true)]
async fn plain_dictation_is_still_typed_where_the_user_is() {
    let llm = ScriptLlm::new(vec![]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[rule("see", "Note", "type")]));
    type_in(&p, "see you at five").await;
    idle(&p).await;
    assert!(llm.requests().is_empty());
    assert_eq!(typed(&p.fake).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_step_that_would_ask_hands_its_words_to_the_loop() {
    // The picker has no idea: no guess is worth making, and the step would ask "Which one?".
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            assert!(seen.contains("<goal>click the thingy</goal>"), "{seen}");
            let n = n_of(seen, "Share");
            turn(
                "Clicking it",
                vec![act(json!({"do": "click", "n": n}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let (p, _) = pilot_with(
        llm.clone(),
        vec![],
        unsure_picker(&[rule("thingy", "Share", "click")], 0.01),
    );
    type_in(&p, "click the thingy").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 2);
    // No badges went up: nobody was asked.
    assert!(
        p.ui.rec
            .marks()
            .iter()
            .all(|m| !matches!(m, wingsuit_proto::messages::Mark::Badges { .. }))
    );
    let st = status(&p);
    assert!(
        matches!(st.outcomes.last(), Some((_, StepOutcome::Done { .. }))),
        "{:?}",
        st.outcomes
    );
}

#[tokio::test(start_paused = true)]
async fn the_users_reply_to_a_loop_question_goes_on_with_the_same_goal() {
    let llm = ScriptLlm::new(vec![
        says(
            json!({"note": "Checking", "actions": [], "done": false, "answer": null,
                    "ask": "Which list, groceries or chores?"}),
        ),
        Box::new(|seen: &str| {
            assert!(seen.contains("add eggs to my list"), "{seen}");
            assert!(seen.contains("Which list, groceries or chores?"), "{seen}");
            assert!(seen.contains("groceries"), "{seen}");
            turn("Done", vec![], true).to_string()
        }),
    ]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[]));
    type_in(&p, "yo add eggs to my list").await;
    idle(&p).await;
    let bar = p.ui.rec.bars().pop().unwrap();
    assert_eq!(bar.text, "Which list, groceries or chores?");
    type_in(&p, "groceries").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 2);
    // The closure's asserts run in the pilot's task: checked here too, where they fail the test.
    let seen = llm.seen(1);
    assert!(seen.contains("add eggs to my list"), "{seen}");
    assert!(
        seen.contains("You asked: Which list, groceries or chores?"),
        "{seen}"
    );
    assert!(seen.contains("They answered: groceries"), "{seen}");
    // "groceries" was never typed as dictation.
    assert!(typed(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_dry_run_plans_one_batch_and_acts_on_nothing() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Flag");
            turn("Flagging", vec![act(json!({"do": "click", "n": n}))], false).to_string()
        }),
        says(turn("never", vec![], true)),
    ]);
    let cfg = PilotConfig {
        dry_run: true,
        ..PilotConfig::default()
    };
    let h = harness(cfg, llm.clone(), vec![]);
    let out = drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(llm.requests().len(), 1);
    assert!(clicks(&h.s.fake).is_empty());
}

// ---------------------------------------------------------------- live: the real local model

/// The loop against the real local Plan model (Ollama `qwen3.5:9b` on loopback), over fake
/// windows: proves the prompt and schema work with the model local-only mode uses, and prints
/// the timings. Touches no app. Run with `cargo test -p wingsuit-pilot --test drive -- --ignored
/// --nocapture` while Ollama runs.
#[tokio::test]
#[ignore = "needs Ollama with qwen3.5:9b on 127.0.0.1:11434"]
async fn live_local_model_runs_two_goals() {
    let ollama: Arc<dyn wingsuit_llm::LlmClient> =
        Arc::new(wingsuit_llm::ollama::OllamaClient::new(
            url::Url::parse("http://127.0.0.1:11434").unwrap(),
            None,
        ));
    let router = llm_router(
        Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![])),
        ollama,
        false,
    );
    let cfg = PilotConfig {
        cursor_speed_ms: 0,
        // A cold model load takes longer than a turn may.
        drive: DriveLimits {
            local_ms: 120_000,
            ..DriveLimits::default()
        },
        ..PilotConfig::default()
    };

    // 1. A note, said like a teammate.
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(
        fake.clone(),
        vec![
            menu(&["File", "New Note"], Some("cmd+n")),
            menu(&["File", "Close"], Some("cmd+w")),
            menu(&["Edit", "Undo"], Some("cmd+z")),
            menu(&["Format", "Font", "Bigger"], Some("cmd+=")),
        ],
        new_note,
    );
    let s = llm_step_harness_with_driver(fake.clone(), m.clone(), cfg.clone(), router.clone());
    let host = RecHost::default();
    let started = std::time::Instant::now();
    let g = goal("yo can you jot down a grocery list for me: eggs, milk and that oat stuff");
    let out = drive(&s.ctx, &notes_win(), &g, &host).await;
    let note = fake.snapshot_of(NOTES).unwrap().elements[1].value.clone();
    println!(
        "note goal: {:?} in {} turns, {} actions, {:.1} s; note = {note:?}; lines = {:?}",
        out.end,
        out.turns,
        out.actions,
        started.elapsed().as_secs_f64(),
        host.lines.lock().unwrap()
    );
    for a in marks_named(&s.sink, "drive.action") {
        println!("  action {} → {}", a.attrs["do"], a.attrs["outcome"]);
    }
    for t in marks_named(&s.sink, "drive.turn") {
        println!(
            "  turn {} ms={} actions={}",
            t.attrs["turn"], t.attrs["ms"], t.attrs["actions"]
        );
    }
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert!(note.unwrap_or_default().to_lowercase().contains("eggs"));

    // 2. A question, answered from the window.
    let fake = mail_driver();
    let mut inv = mail();
    let mut total = el(9, "AXStaticText", "Total", r(20.0, 500.0));
    total.value = Some("$420.00".into());
    inv.elements.push(total);
    inv.info.title = "Invoice 1042 from Acme".into();
    fake.add_window(inv);
    let s = llm_step_harness_with_driver(fake.clone(), fake, cfg, router);
    let started = std::time::Instant::now();
    let g = goal("what's the total on the Acme thing");
    let out = drive(&s.ctx, &mail_win(), &g, &wingsuit_pilot::drive::NoHost).await;
    for a in marks_named(&s.sink, "drive.action") {
        println!("  action {} → {}", a.attrs["do"], a.attrs["outcome"]);
    }
    println!(
        "question goal: {:?} in {} turns, {:.1} s",
        out.end,
        out.turns,
        started.elapsed().as_secs_f64()
    );
    match out.end {
        DriveEnd::Done { answer: Some(a) } => assert!(a.contains("420"), "{a}"),
        other => panic!("{other:?}"),
    }
}

/// Small local models write 0 for "no number": it means none, never element 0.
#[test]
fn parse_turn_reads_n_zero_as_no_number() {
    let text = turn(
        "x",
        vec![act(json!({"do": "scroll", "n": 0, "dir": "down"}))],
        false,
    );
    let t = parse_turn(&text.to_string()).unwrap();
    assert_eq!(t.actions[0].n, None);
}

/// "Click the field, then type" in one batch: the type goes where the click went, even though
/// the observation was taken before the click focused it.
#[tokio::test(start_paused = true)]
async fn type_with_no_number_goes_into_the_field_just_clicked() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Writing",
                vec![
                    act(json!({"do": "click", "n": n})),
                    act(json!({"do": "type", "text": " eggs"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("jot eggs"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    let note = h.s.fake.snapshot_of(NOTES).unwrap().elements[1]
        .value
        .clone();
    assert_eq!(note.as_deref(), Some("Old note eggs"));
}

/// The loop never closes or quits on its own: ⌘W, ⌘Q and Close or Quit menu commands need
/// the user's words to say so.
#[tokio::test(start_paused = true)]
async fn closing_or_quitting_needs_the_users_words() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Tidying up",
            vec![act(json!({"do": "key", "keys": "cmd+w"}))],
            false,
        )),
        says(turn(
            "Tidying up",
            vec![act(json!({"do": "menu", "path": ["File", "Close"]}))],
            false,
        )),
        says(turn("Done", vec![], true)),
        // Said by the user: it closes.
        says(turn(
            "Closing",
            vec![act(json!({"do": "key", "keys": "cmd+w"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(
        PilotConfig::default(),
        llm.clone(),
        vec![menu(&["File", "Close"], Some("cmd+w"))],
    );
    let out = drive(&h.s.ctx, &notes_win(), &goal("jot eggs"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(pressed(&h.s.fake).is_empty());
    assert!(h.menus.pressed.lock().unwrap().is_empty());
    assert!(llm.seen(1).contains("failed"), "{}", llm.seen(1));
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("close this window"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(pressed(&h.s.fake), vec!["cmd+w".to_string()]);
}

/// Undo is the user's call too: an unasked ⌘Z (or Edit > Undo) never runs.
#[tokio::test(start_paused = true)]
async fn undo_needs_the_users_words() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Fixing",
            vec![act(json!({"do": "key", "keys": "cmd+z"}))],
            false,
        )),
        says(turn(
            "Fixing",
            vec![act(json!({"do": "menu", "path": ["Edit", "Undo"]}))],
            false,
        )),
        says(turn("Done", vec![], true)),
        says(turn(
            "Undoing",
            vec![act(json!({"do": "key", "keys": "cmd+z"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(
        PilotConfig::default(),
        llm,
        vec![menu(&["Edit", "Undo"], Some("cmd+z"))],
    );
    let out = drive(&h.s.ctx, &notes_win(), &goal("jot eggs"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(pressed(&h.s.fake).is_empty());
    assert!(h.menus.pressed.lock().unwrap().is_empty());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("revert my last change"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(pressed(&h.s.fake), vec!["cmd+z".to_string()]);
}

#[tokio::test(start_paused = true)]
async fn stop_drops_a_loop_question() {
    let llm = ScriptLlm::new(vec![says(
        json!({"note": "Checking", "actions": [], "done": false, "answer": null,
               "ask": "Which list, groceries or chores?"}),
    )]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[rule("see", "Note", "type")]));
    type_in(&p, "yo add eggs to my list").await;
    idle(&p).await;
    type_in(&p, "stop").await;
    idle(&p).await;
    // Plain dictation again, not an answer to the old question.
    type_in(&p, "see you at five").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 1);
    assert_eq!(typed(&p.fake).len(), 1);
}

/// The loop's answer to a question is an answer, never a click.
#[tokio::test(start_paused = true)]
async fn an_answer_ends_as_answered_not_a_click() {
    let llm = ScriptLlm::new(vec![says(json!({
        "note": "Reading it", "actions": [], "done": true,
        "answer": "You're on macOS Tahoe 26.1.", "ask": null
    }))]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let g = goal("which macos am i even on");
    let out = drive(&h.s.ctx, &notes_win(), &g, h.host.as_ref()).await;
    assert_eq!(
        out.outcome(&g),
        StepOutcome::Answered {
            text: "You're on macOS Tahoe 26.1.".into()
        }
    );
}

// ---------------------------------------------------------------- answers at once

struct FakeFacts(Facts);

#[async_trait]
impl MacFacts for FakeFacts {
    async fn read(&self) -> Facts {
        self.0.clone()
    }
}

fn test_mac() -> Arc<dyn MacFacts> {
    Arc::new(FakeFacts(Facts {
        os_name: Some("macOS".into()),
        os_version: Some("26.5".into()),
        computer_name: Some("Test Mac".into()),
        model: Some("Mac15,6 (Apple M3 Pro)".into()),
        memory_bytes: Some(16 * (1 << 30)),
        free_bytes: Some(212_000_000_000),
        dark: Some(true),
        date: Some("Wednesday, December 16, 2026".into()),
        time: Some("4:52 AM".into()),
        zone: Some("IST".into()),
        battery: Some(Battery {
            percent: 85,
            charging: false,
        }),
    }))
}

/// A calculation is answered at once: no model, no picker, no window, well under 50 ms.
#[tokio::test]
async fn arithmetic_is_answered_at_once_with_no_model_or_window() {
    let llm = ScriptLlm::new(vec![]);
    let (p, _) = pilot_with_facts(llm.clone(), vec![], picker(&[]), Some(test_mac()));
    for (said, want) in [
        ("what's 18% of 245", "18% of 245 is 44.1"),
        ("what is 1299 times 3", "1299 × 3 is 3897"),
    ] {
        let id = format!("t-{said}");
        let started = std::time::Instant::now();
        type_task(&p, &id, said, None).await;
        idle(&p).await;
        let took = started.elapsed();
        assert!(took < Duration::from_millis(50), "{said}: {took:?}");
        assert_eq!(
            task_outcomes(&p, &id),
            vec![(
                said.to_string(),
                StepOutcome::Answered { text: want.into() }
            )]
        );
        // The answer stays on the bar.
        let last = bars(&p.ui).pop().unwrap();
        assert_eq!(last.text, want);
    }
    assert!(llm.requests().is_empty());
    assert!(p.decider.requests().is_empty());
    assert!(clicks(&p.fake).is_empty() && typed(&p.fake).is_empty());
}

/// While the loop waits for a reply, words that read as a calculation or a fact are that
/// reply: they reach the loop and are not answered in its place.
#[tokio::test(start_paused = true)]
async fn a_reply_that_reads_as_an_answer_goes_to_the_loop_question() {
    for (reply, not_said) in [
        ("what's 15% of 80", "15% of 80 is 12"),
        ("calculate 12 squared", "12² is 144"),
        ("what time is it", "It's 4:52 AM IST."),
    ] {
        let llm = ScriptLlm::new(vec![
            says(
                json!({"note": "Checking", "actions": [], "done": false, "answer": null,
                       "ask": "What tip should I add?"}),
            ),
            says(turn("Done", vec![], true)),
        ]);
        let (p, _) = pilot_with_facts(llm.clone(), vec![], picker(&[]), Some(test_mac()));
        type_in(&p, "yo add eggs to my list").await;
        idle(&p).await;
        type_in(&p, reply).await;
        idle(&p).await;
        assert_eq!(llm.requests().len(), 2, "{reply}");
        let seen = llm.seen(1);
        assert!(seen.contains(&format!("They answered: {reply}")), "{seen}");
        let st = status(&p);
        assert!(
            st.outcomes.iter().all(|(_, o)| *o
                != StepOutcome::Answered {
                    text: not_said.into()
                }),
            "{reply}: {:?}",
            st.outcomes
        );
    }
}

/// Once the loop's question is stale, a calculation is answered at once again.
#[tokio::test(start_paused = true)]
async fn a_calculation_after_a_stale_loop_question_is_answered_at_once() {
    let llm = ScriptLlm::new(vec![asks_which_list()]);
    let (p, _) = pilot_with_facts(llm.clone(), vec![], picker(&[]), Some(test_mac()));
    type_in(&p, "yo add eggs to my list").await;
    idle(&p).await;
    tokio::time::advance(Duration::from_secs(60)).await;
    type_in(&p, "what's 15% of 80").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 1);
    assert_eq!(
        status(&p).outcomes.last().map(|(_, o)| o.clone()),
        Some(StepOutcome::Answered {
            text: "15% of 80 is 12".into()
        })
    );
}

/// Nothing of a calculation or a fact question fires mid-sentence: no part of one is a command,
/// so a "Calculate" control is never clicked ahead of the answer.
#[tokio::test(start_paused = true)]
async fn a_calculation_or_fact_never_fires_mid_sentence() {
    for said in [
        "calculate 12 squared",
        "compute 3 plus 4",
        "what's 18% of 245",
        "work out 120 split three ways",
        "can you tell me what time it is",
    ] {
        let llm = ScriptLlm::new(vec![]);
        let (p, _) = pilot_with_facts(
            llm.clone(),
            vec![],
            picker(&[rule("calculate", "Note", "click")]),
            Some(test_mac()),
        );
        send(
            &p,
            PilotEvent::Partial {
                utterance: 1,
                text: said.into(),
                t_ns: now_ns(),
            },
        )
        .await;
        send(
            &p,
            PilotEvent::Partial {
                utterance: 1,
                text: said.into(),
                t_ns: now_ns(),
            },
        )
        .await;
        idle(&p).await;
        assert!(clicks(&p.fake).is_empty(), "{said}");
        assert!(p.decider.requests().is_empty(), "{said}");
    }
}

/// The computer's name is the user's: the loop's model reads it only when the goal asks about
/// the name.
#[tokio::test(start_paused = true)]
async fn the_loop_reads_the_computer_name_only_when_the_goal_asks_for_it() {
    for (said, named) in [
        ("is there enough memory on here for a 9b model?", false),
        ("yo rename the screenshots on my computer by name", false),
        ("is there a surname in the computer name?", true),
        ("can you check the hostname against the wiki", true),
    ] {
        let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
        let (p, _) = pilot_with_facts(llm.clone(), vec![], picker(&[]), Some(test_mac()));
        type_task(&p, "t1", said, None).await;
        idle(&p).await;
        assert_eq!(llm.requests().len(), 1, "{said}");
        let seen = llm.seen(0);
        assert!(seen.contains("Memory: 16 GB"), "{seen}");
        assert_eq!(seen.contains("Test Mac"), named, "{said}: {seen}");
    }
}

/// A sum inside a command that types is the command's, never an answer.
#[tokio::test(start_paused = true)]
async fn a_sum_to_type_is_not_answered() {
    let llm = ScriptLlm::new(vec![]);
    let (p, _) = pilot_with_facts(llm, vec![], picker(&[]), Some(test_mac()));
    type_task(&p, "t1", "type 3+4 in the doc", None).await;
    idle(&p).await;
    assert!(
        !task_outcomes(&p, "t1")
            .iter()
            .any(|(_, o)| matches!(o, StepOutcome::Answered { .. })),
        "{:?}",
        task_outcomes(&p, "t1")
    );
}

/// A question about this Mac is answered from its facts, with no model.
#[tokio::test(start_paused = true)]
async fn a_question_about_this_mac_is_answered_from_its_facts() {
    let llm = ScriptLlm::new(vec![]);
    let (p, _) = pilot_with_facts(llm.clone(), vec![], picker(&[]), Some(test_mac()));
    for (said, want) in [
        ("which macos am i even on", "You're on macOS Tahoe 26.5."),
        (
            "what is this computer called?",
            "This Mac is called Test Mac.",
        ),
        (
            "how much ram has this thing got anyway",
            "This Mac has 16 GB of memory.",
        ),
        (
            "is this thing in light mode or dark mode rn",
            "It's in dark mode.",
        ),
    ] {
        type_task(&p, said, said, None).await;
        idle(&p).await;
        assert_eq!(
            task_outcomes(&p, said),
            vec![(
                said.to_string(),
                StepOutcome::Answered { text: want.into() }
            )]
        );
    }
    assert!(llm.requests().is_empty());
    // The computer's name is never traced.
    let traced = format!("{:?}", p.sink.spans());
    assert!(!traced.contains("Test Mac"), "{traced}");
}

/// A question the table misses goes to the loop, which reads this Mac's facts in the turn's
/// user message (the system prompt stays byte-stable) and can answer in one turn.
#[tokio::test(start_paused = true)]
async fn the_loop_reads_this_mac_and_answers_in_one_turn() {
    let llm = ScriptLlm::new(vec![says(json!({
        "note": "Reading it", "actions": [], "done": true,
        "answer": "Yes: it has 16 GB of memory.", "ask": null
    }))]);
    let (p, _) = pilot_with_facts(llm.clone(), vec![], picker(&[]), Some(test_mac()));
    let said = "is there enough memory on here for a 9b model?";
    type_task(&p, "t1", said, None).await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 1);
    let seen = llm.seen(0);
    assert!(seen.contains("<this_mac>"), "{seen}");
    assert!(seen.contains("Memory: 16 GB"), "{seen}");
    assert!(seen.contains("System: macOS Tahoe 26.5"), "{seen}");
    let req = &llm.requests()[0].1;
    assert!(req.system.starts_with(wingsuit_pilot::drive::DRIVE_PROMPT));
    assert!(!req.system.contains("<this_mac>"));
    assert_eq!(
        task_outcomes(&p, "t1"),
        vec![(
            said.to_string(),
            StepOutcome::Answered {
                text: "Yes: it has 16 GB of memory.".into()
            }
        )]
    );
    let traced = format!("{:?}", p.sink.spans());
    assert!(!traced.contains("Test Mac"), "{traced}");
}

/// A question's observation is short: the window's own text first, a few candidates, few
/// menus. A busy unrelated window no longer fills the turn.
#[tokio::test(start_paused = true)]
async fn a_question_sees_a_trimmed_observation() {
    let busy: Vec<MenuCommand> = (0..80)
        .map(|i| menu(&["View", &format!("Option {i}")], None))
        .collect();
    let mut snap = notes();
    for i in 0..160u32 {
        snap.elements.push(el(
            10 + i,
            "AXButton",
            &format!("Tool {i}"),
            r(10.0 + f64::from(i), 600.0),
        ));
    }
    let llm = ScriptLlm::new(vec![
        says(turn("Done", vec![], true)),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), busy);
    h.s.fake.add_window(snap);
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("which macos am i even on"),
        h.host.as_ref(),
    )
    .await;
    let seen = llm.seen(0);
    let elements = seen
        .split("<elements>")
        .nth(1)
        .unwrap()
        .split("</elements>")
        .next()
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();
    assert!(elements <= 30, "{elements} elements");
    let menus = seen.matches("View > Option").count();
    assert!(menus <= 20, "{menus} menus");
    // A goal that is no question keeps the full view.
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("bump the font up a bit"),
        h.host.as_ref(),
    )
    .await;
    assert!(llm.seen(1).matches("View > Option").count() > 20);
}

/// The local model answers a question about this Mac from `<this_mac>` in one turn, with fake
/// windows. Run with `cargo test -p wingsuit-pilot --test drive live_local_this_mac -- --ignored
/// --nocapture` while Ollama runs.
#[tokio::test]
#[ignore = "needs Ollama with qwen3.5:9b on 127.0.0.1:11434"]
async fn live_local_this_mac_answers_in_one_turn() {
    let ollama: Arc<dyn wingsuit_llm::LlmClient> =
        Arc::new(wingsuit_llm::ollama::OllamaClient::new(
            url::Url::parse("http://127.0.0.1:11434").unwrap(),
            None,
        ));
    let router = llm_router(
        Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![])),
        ollama,
        false,
    );
    let cfg = PilotConfig {
        cursor_speed_ms: 0,
        drive: DriveLimits {
            local_ms: 120_000,
            ..DriveLimits::default()
        },
        ..PilotConfig::default()
    };
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(
        fake.clone(),
        vec![
            menu(&["File", "New Note"], Some("cmd+n")),
            menu(&["Format", "Font", "Bigger"], Some("cmd+=")),
        ],
        new_note,
    );
    let mut s = llm_step_harness_with_driver(fake.clone(), m, cfg, router);
    Arc::get_mut(&mut s.ctx).unwrap().facts = Some(test_mac());
    for (said, want) in [
        ("which macos am i even on", "26.5"),
        ("does this mac have enough memory to run a 9b model?", "16"),
    ] {
        let started = std::time::Instant::now();
        let out = drive(
            &s.ctx,
            &notes_win(),
            &goal(said),
            &wingsuit_pilot::drive::NoHost,
        )
        .await;
        println!(
            "{said:?}: {:?} in {} turns, {} actions, {:.1} s",
            out.end,
            out.turns,
            out.actions,
            started.elapsed().as_secs_f64()
        );
        assert_eq!(out.turns, 1, "{said}");
        assert_eq!(out.actions, 0, "{said}");
        match &out.end {
            DriveEnd::Done { answer: Some(a) } => assert!(a.contains(want), "{said}: {a}"),
            other => panic!("{said}: {other:?}"),
        }
    }
}

// ---------------------------------------------------------------- QA 2026-12-16: wandering

const ALERT: WindowRef = WindowRef {
    pid: 90,
    window_id: 900,
};
const SHEET: WindowRef = WindowRef {
    pid: 91,
    window_id: 910,
};
const TERM: WindowRef = WindowRef {
    pid: 92,
    window_id: 920,
};

/// The screen-capture alert up during QA, as `app`'s window.
fn alert_in(win: WindowRef, app: &str, bundle: &str) -> WindowSnapshot {
    WindowSnapshot {
        info: info(win, app, bundle, "", true),
        elements: vec![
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
        ],
        t_ns: 1,
    }
}

fn terminal() -> WindowSnapshot {
    WindowSnapshot {
        info: info(TERM, "Terminal", "com.apple.Terminal", "zsh", true),
        elements: vec![
            el(0, "AXTextArea", "shell", r(20.0, 60.0)),
            el(1, "AXButton", "New Tab", r(100.0, 20.0)),
        ],
        t_ns: 1,
    }
}

fn acted(fake: &FakeDriver) -> Vec<&'static str> {
    fake.calls()
        .iter()
        .map(|c| c.method())
        .filter(|n| {
            matches!(
                *n,
                "click" | "press_keys" | "press_menu" | "open_app" | "type_text" | "set_value"
            )
        })
        .collect()
}

/// A macOS prompt is never the loop's window: by its app, nothing is read or asked; by what
/// it asks, it is read once and never clicked or listed to the model.
#[tokio::test(start_paused = true)]
async fn the_loop_never_starts_in_or_clicks_a_macos_prompt() {
    let llm = ScriptLlm::new(vec![says(turn(
        "Allowing",
        vec![act(json!({"do": "click", "n": 2}))],
        false,
    ))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let alert = alert_in(
        ALERT,
        "UserNotificationCenter",
        "com.apple.UserNotificationCenter",
    );
    h.s.fake.add_window(alert.clone());
    let out = drive(
        &h.s.ctx,
        &alert.info,
        &goal("which macos am i on"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Ended(StepOutcome::Blocked(copy::MACOS_PROMPT.into()))
    );
    assert!(llm.requests().is_empty());
    assert_eq!(snapshots_of(&h.s.fake, ALERT), 0);

    let sheet = alert_in(SHEET, "Safari", "com.apple.Safari");
    h.s.fake.add_window(sheet.clone());
    let out = drive(
        &h.s.ctx,
        &sheet.info,
        &goal("which macos am i on"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Ended(StepOutcome::Blocked(copy::MACOS_PROMPT.into()))
    );
    assert!(llm.requests().is_empty(), "never listed to a model");
    assert!(acted(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
}

/// Working in Mail with the alert up: the model hears of "a macOS prompt", never its app.
#[tokio::test(start_paused = true)]
async fn other_windows_mention_a_prompt_but_never_its_app() {
    let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(alert_in(
        ALERT,
        "UserNotificationCenter",
        "com.apple.UserNotificationCenter",
    ));
    let out = drive(&h.s.ctx, &mail_win(), &goal("anything"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    let seen = llm.seen(0);
    assert!(!seen.contains("UserNotificationCenter"), "{seen}");
    assert!(seen.contains("a macOS prompt"), "{seen}");
    assert_eq!(snapshots_of(&h.s.fake, ALERT), 0);
}

/// ⌘K (Connect to Server), ⌘⌫ and their menu items only when the words ask.
#[tokio::test(start_paused = true)]
async fn connect_and_delete_keys_and_menus_need_asking() {
    for (keys, said) in [
        ("cmd+k", "connect"),
        ("cmd+backspace", "delete"),
        ("⌘⌫", "delete"),
    ] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Pressing",
                vec![act(json!({"do": "key", "keys": keys}))],
                false,
            )),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        drive(
            &h.s.ctx,
            &mail_win(),
            &goal("which macos am i on"),
            h.host.as_ref(),
        )
        .await;
        assert!(
            acted(&h.s.fake).is_empty(),
            "{keys}: {:?}",
            h.s.fake.calls()
        );
        assert!(llm.seen(1).contains(copy::DRIVE_NOT_ASKED), "{keys}");
        // Asked for, it runs.
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Pressing",
                vec![act(json!({"do": "key", "keys": keys}))],
                false,
            )),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let g = format!("{said} it");
        drive(&h.s.ctx, &mail_win(), &goal(&g), h.host.as_ref()).await;
        assert_eq!(acted(&h.s.fake), vec!["press_keys"], "{keys}");
    }
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Connecting",
            vec![act(
                json!({"do": "menu", "path": ["Go", "Connect to Server…"]}),
            )],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(
        PilotConfig::default(),
        llm,
        vec![menu(&["Go", "Connect to Server…"], Some("cmd+k"))],
    );
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("which macos am i on"),
        h.host.as_ref(),
    )
    .await;
    assert!(h.menus.pressed.lock().unwrap().is_empty());
    assert!(acted(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
}

/// No action in System Settings, Keychain Access, Passwords, Terminal or Activity Monitor
/// unless the words name it; never opening one unasked.
#[tokio::test(start_paused = true)]
async fn sensitive_apps_need_naming() {
    // Started in Terminal for a goal that does not name it: nothing is acted on there.
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "New Tab");
            turn("Clicking", vec![act(json!({"do": "click", "n": n}))], false).to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(terminal());
    drive(
        &h.s.ctx,
        &terminal().info,
        &goal("is it dark mode"),
        h.host.as_ref(),
    )
    .await;
    assert!(acted(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    assert!(llm.seen(1).contains("Terminal"), "{}", llm.seen(1));
    // Named, it acts.
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "New Tab");
            turn("Clicking", vec![act(json!({"do": "click", "n": n}))], false).to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(terminal());
    drive(
        &h.s.ctx,
        &terminal().info,
        &goal("new tab in terminal"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(acted(&h.s.fake), vec!["click"]);

    // Opening System Settings for a question that does not name it: refused, even with a why.
    for app in [
        "System Settings",
        "Keychain Access",
        "Passwords",
        "Terminal",
        "Activity Monitor",
    ] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Checking the version there",
                vec![act(json!({"do": "open", "app": app}))],
                false,
            )),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        drive(
            &h.s.ctx,
            &mail_win(),
            &goal("which macos am i on"),
            h.host.as_ref(),
        )
        .await;
        assert!(acted(&h.s.fake).is_empty(), "{app}: {:?}", h.s.fake.calls());
    }
}

/// Opening an app the goal does not name needs a why in the note.
#[tokio::test(start_paused = true)]
async fn opening_an_unnamed_app_needs_a_why() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "",
            vec![act(json!({"do": "open", "app": "Notes"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("save the address somewhere"),
        h.host.as_ref(),
    )
    .await;
    assert!(acted(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    assert!(llm.seen(1).contains(copy::DRIVE_SAY_WHY), "{}", llm.seen(1));
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Notes keeps the address",
            vec![act(json!({"do": "open", "app": "Notes"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("save the address somewhere"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        acted(&h.s.fake).contains(&"open_app") || h.host.entered.lock().unwrap().contains(&NOTES)
    );
}

// ---------------------------------------------------------------- a loop Return is a send

const CHAT: WindowRef = WindowRef {
    pid: 11,
    window_id: 110,
};
const DOC: WindowRef = WindowRef {
    pid: 12,
    window_id: 120,
};

/// A Messages-like chat: a single-line message field with focus, and a Send button.
fn chat() -> WindowSnapshot {
    let mut field = el(1, "AXTextField", "Message", r(20.0, 500.0));
    field.focused = true;
    WindowSnapshot {
        info: info(CHAT, "Messages", "com.apple.MobileSMS", "Sam", true),
        elements: vec![el(0, "AXButton", "Send", r(700.0, 500.0)), field],
        t_ns: 1,
    }
}

/// A TextEdit document: one multi-line body with focus.
fn doc() -> WindowSnapshot {
    let mut body = el(
        1,
        "AXTextArea",
        "Body",
        Rect {
            x: 20.0,
            y: 40.0,
            w: 700.0,
            h: 500.0,
        },
    );
    body.focused = true;
    body.value = Some("Dear Sam,".into());
    WindowSnapshot {
        info: info(DOC, "TextEdit", "com.apple.TextEdit", "Letter", true),
        elements: vec![el(0, "AXButton", "Bold", r(20.0, 10.0)), body],
        t_ns: 1,
    }
}

#[tokio::test(start_paused = true)]
async fn a_loop_return_in_a_chat_counts_down_as_a_send() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        let n = n_of(seen, "Message");
        turn(
            "Telling Sam",
            vec![
                act(json!({"do": "type", "n": n, "text": "running late"})),
                act(json!({"do": "key", "keys": "return"})),
            ],
            false,
        )
        .to_string()
    })]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(chat());
    let ctx = h.s.ctx.clone();
    let host = h.host.clone();
    let run = tokio::spawn(async move {
        drive(
            &ctx,
            &chat().info,
            &goal("tell Sam I'm running late"),
            host.as_ref(),
        )
        .await
    });
    until(|| confirms(&h.s.ui) == 1).await;
    // The words went in; the Return waits for the countdown.
    assert_eq!(typed(&h.s.fake).len(), 1);
    assert!(pressed(&h.s.fake).is_empty());
    let title = h.s.ui.rec.bars().pop().unwrap().text;
    assert!(title.starts_with("Sending"), "{title}");
    h.s.ctx.cancel.cancel();
    let out = run.await.unwrap();
    assert_eq!(out.end, DriveEnd::Cancelled);
    assert!(pressed(&h.s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn typed_text_with_a_new_line_in_a_chat_counts_down_as_a_send() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        let n = n_of(seen, "Message");
        turn(
            "Telling Sam",
            vec![act(json!({"do": "type", "n": n, "text": "running late\n"}))],
            false,
        )
        .to_string()
    })]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(chat());
    let ctx = h.s.ctx.clone();
    let host = h.host.clone();
    let run = tokio::spawn(async move {
        drive(
            &ctx,
            &chat().info,
            &goal("tell Sam I'm running late"),
            host.as_ref(),
        )
        .await
    });
    until(|| confirms(&h.s.ui) == 1).await;
    assert!(typed(&h.s.fake).is_empty());
    h.s.ctx.cancel.cancel();
    let out = run.await.unwrap();
    assert_eq!(out.end, DriveEnd::Cancelled);
    assert!(typed(&h.s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_loop_return_in_a_document_is_a_new_line_with_no_countdown() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Body");
            turn(
                "Writing",
                vec![
                    act(json!({"do": "key", "keys": "return"})),
                    act(json!({"do": "type", "n": n, "text": "Thanks for lunch.\nSee you soon."})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(doc());
    let out = drive(
        &h.s.ctx,
        &doc().info,
        &goal("add a line thanking Sam for lunch"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(confirms(&h.s.ui), 0);
    assert_eq!(pressed(&h.s.fake), vec!["return".to_string()]);
    assert_eq!(typed(&h.s.fake).len(), 1);
}

/// Xcode as observed: the editor (a document text area) has the focus, and the assistant's
/// single-line field is beside it.
fn editor_with_assistant() -> WindowSnapshot {
    let mut editor = el(
        0,
        "AXTextArea",
        "Editor",
        Rect {
            x: 20.0,
            y: 40.0,
            w: 500.0,
            h: 500.0,
        },
    );
    editor.focused = true;
    editor.value = Some("fn main() {}".into());
    let ask = el(1, "AXTextField", "Ask assistant", r(600.0, 500.0));
    WindowSnapshot {
        info: info(DOC, "Xcode", "com.apple.dt.Xcode", "main.swift", true),
        elements: vec![editor, ask],
        t_ns: 1,
    }
}

/// Review M1: the batch moved to the assistant's field, so its Return sends, whatever had
/// the focus when the window was observed. With or without a number on the `type`.
#[tokio::test(start_paused = true)]
async fn a_return_after_the_batch_moved_to_a_chat_field_counts_down() {
    for numbered in [true, false] {
        let llm = ScriptLlm::new(vec![Box::new(move |seen: &str| {
            let n = n_of(seen, "Ask assistant");
            let mut type_it = json!({"do": "type", "text": "explain main"});
            if numbered {
                type_it["n"] = json!(n);
            }
            turn(
                "Asking",
                vec![
                    act(json!({"do": "click", "n": n})),
                    act(type_it),
                    act(json!({"do": "key", "keys": "return"})),
                ],
                false,
            )
            .to_string()
        })]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        h.s.fake.add_window(editor_with_assistant());
        let ctx = h.s.ctx.clone();
        let host = h.host.clone();
        let run = tokio::spawn(async move {
            drive(
                &ctx,
                &editor_with_assistant().info,
                &goal("ask the assistant to explain main"),
                host.as_ref(),
            )
            .await
        });
        until(|| confirms(&h.s.ui) == 1 || run.is_finished()).await;
        assert_eq!(confirms(&h.s.ui), 1, "numbered: {numbered}");
        // The words went into the field clicked, and the Return waits.
        assert_eq!(typed(&h.s.fake).len(), 1);
        assert_eq!(typed(&h.s.fake)[0].0, "m:1", "numbered: {numbered}");
        assert!(pressed(&h.s.fake).is_empty());
        h.s.ctx.cancel.cancel();
        assert_eq!(run.await.unwrap().end, DriveEnd::Cancelled);
    }
}

// ---------------------------------------------------------------- a new window ends the batch

#[tokio::test(start_paused = true)]
async fn a_batch_ends_after_open_so_the_new_window_is_observed_first() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Save");
            turn(
                "Opening Notes",
                vec![
                    act(json!({"do": "open", "app": "Notes"})),
                    act(json!({"do": "click", "n": n})),
                    act(json!({"do": "type", "text": "eggs"})),
                ],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            assert!(seen.contains("App: Notes"), "{seen}");
            assert!(seen.contains("open Notes → done"), "{seen}");
            turn("Done", vec![], true).to_string()
        }),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("jot eggs in notes"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(llm.requests().len(), 2);
    // Nothing was clicked or typed in Notes before Notes was observed.
    assert!(clicks(&h.s.fake).is_empty());
    assert!(typed(&h.s.fake).is_empty());
    assert_eq!(out.actions, 1);
}

// ---------------------------------------------------------------- a loop question's reply

fn asks_which_list() -> Turn {
    says(
        json!({"note": "Checking", "actions": [], "done": false, "answer": null,
               "ask": "Which list, groceries or chores?"}),
    )
}

fn opened(d: &FakeDriver) -> Vec<String> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::OpenApp { app, .. } => Some(app),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_command_after_a_loop_question_runs_as_its_own_request() {
    let llm = ScriptLlm::new(vec![asks_which_list()]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[]));
    p.fake
        .set_apps(vec!["Safari".into(), "Notes".into(), "Mail".into()]);
    type_in(&p, "yo add eggs to my list").await;
    idle(&p).await;
    type_in(&p, "open Safari").await;
    idle(&p).await;
    // Safari opened on the fast path; the loop was never asked again.
    assert_eq!(llm.requests().len(), 1);
    assert_eq!(opened(&p.fake), vec!["Safari".to_string()]);
    // The question is over: plain words later are a new request too.
    type_in(&p, "groceries").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_reply_after_a_minute_is_a_new_request() {
    let llm = ScriptLlm::new(vec![asks_which_list()]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[rule("see", "Note", "type")]));
    type_in(&p, "yo add eggs to my list").await;
    idle(&p).await;
    tokio::time::advance(Duration::from_secs(60)).await;
    type_in(&p, "see you at five").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 1);
    assert_eq!(typed(&p.fake).len(), 1);
}

// ---------------------------------------------------------------- where the loop starts

/// The pilot with 1Password (on the blackout list) focused, Notes and Mail behind it.
fn vault_in_front(llm: Arc<ScriptLlm>, menus: Vec<MenuCommand>) -> P {
    let (p, _) = pilot_with(llm, menus, picker(&[]));
    let mut n = notes();
    n.info.focused = false;
    p.fake.add_window(n);
    let mut v = vault();
    v.info.focused = true;
    p.fake.add_window(v);
    p
}

#[tokio::test(start_paused = true)]
async fn a_goal_with_a_blackout_app_focused_is_blocked_not_run_elsewhere() {
    let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let p = vault_in_front(llm.clone(), vec![]);
    type_in(&p, "bump the font up a bit").await;
    idle(&p).await;
    assert!(llm.requests().is_empty());
    assert_eq!(snapshots_of(&p.fake, NOTES), 0);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
    let st = status(&p);
    assert_eq!(
        st.outcomes.last().map(|(_, o)| o.clone()),
        Some(StepOutcome::Blocked(copy::blackout("1Password"))),
    );
}

#[tokio::test(start_paused = true)]
async fn a_goal_that_names_an_app_runs_there_with_a_blackout_app_focused() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        assert!(seen.contains("App: Notes"), "{seen}");
        turn("Done", vec![], true).to_string()
    })]);
    let p = vault_in_front(llm.clone(), vec![]);
    type_in(&p, "open Notes and rename the three notes by date").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 1);
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
}

// ---------------------------------------------------------------- minor fixes

#[tokio::test(start_paused = true)]
async fn a_blackout_app_is_never_launched_by_the_loop() {
    for app in ["1Password", "Bitwarden"] {
        let llm = ScriptLlm::new(vec![says(turn(
            "Opening",
            vec![act(json!({"do": "open", "app": app}))],
            false,
        ))]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let out = drive(
            &h.s.ctx,
            &mail_win(),
            &goal("open my vault"),
            h.host.as_ref(),
        )
        .await;
        assert!(
            matches!(out.end, DriveEnd::Ended(StepOutcome::Blocked(_))),
            "{app}: {:?}",
            out.end
        );
        assert!(opened(&h.s.fake).is_empty(), "{app} was launched");
        assert_eq!(out.win.win, MAIL);
    }
}

#[tokio::test(start_paused = true)]
async fn back_or_exit_in_passing_never_unlocks_close_quit_or_undo() {
    for (said, keys) in [
        ("get back to Dana about lunch", "cmd+w"),
        ("find the exit survey", "cmd+q"),
        ("write back to Sam", "cmd+z"),
    ] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Working",
                vec![act(json!({"do": "key", "keys": keys}))],
                false,
            )),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        let out = drive(&h.s.ctx, &notes_win(), &goal(said), h.host.as_ref()).await;
        assert_eq!(out.end, DriveEnd::Done { answer: None });
        assert!(pressed(&h.s.fake).is_empty(), "{said}: {keys} was pressed");
        assert!(llm.seen(1).contains(copy::DRIVE_NO_CLOSE), "{said}");
    }
    // Said as a phrase, it may.
    for (said, keys) in [
        ("go back to the last page", "cmd+z"),
        ("exit out of Preview", "cmd+q"),
    ] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Working",
                vec![act(json!({"do": "key", "keys": keys}))],
                false,
            )),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let out = drive(&h.s.ctx, &notes_win(), &goal(said), h.host.as_ref()).await;
        assert_eq!(out.end, DriveEnd::Done { answer: None });
        assert_eq!(pressed(&h.s.fake), vec![keys.to_string()], "{said}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_loop_stops_at_its_wall_clock_cap_in_plain_words() {
    // Each turn is slow but within its own deadline; together they run past the cap.
    let slow_wait = || {
        (
            Duration::from_secs(8),
            says(turn("Waiting", vec![act(json!({"do": "wait"}))], false)),
        )
    };
    let llm = ScriptLlm::slow((0..10).map(|_| slow_wait()).collect());
    let cfg = PilotConfig {
        drive: DriveLimits {
            local_total_ms: 30_000,
            ..DriveLimits::default()
        },
        ..PilotConfig::default()
    };
    let h = harness(cfg, llm.clone(), vec![]);
    let started = tokio::time::Instant::now();
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("wait around"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_TOO_LONG.into()));
    assert!(
        started.elapsed() <= Duration::from_secs(31),
        "{:?}",
        started.elapsed()
    );
    assert!(out.turns < 10);
    let last = bars_of(&h).pop().unwrap();
    assert_eq!(last.text, copy::DRIVE_TOO_LONG);
}

#[test]
fn the_wall_clock_cap_defaults_to_three_minutes_local_and_ninety_seconds_cloud() {
    let d = DriveLimits::default();
    assert_eq!((d.local_total_ms, d.cloud_total_ms), (180_000, 90_000));
}

#[tokio::test(start_paused = true)]
async fn a_stuck_step_hands_off_with_what_it_already_tried() {
    let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let (p, menus) = pilot_with(
        llm.clone(),
        vec![],
        picker(&[rule("flag", "Flag", "click")]),
    );
    menus
        .unverified
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let mut m = mail();
    m.info.focused = true;
    p.fake.add_window(m);
    let mut n = notes();
    n.info.focused = false;
    p.fake.add_window(n);
    type_in(&p, "click flag").await;
    idle(&p).await;
    // The step clicked twice, its check failed, and the loop took over knowing that.
    assert_eq!(clicks(&p.fake), vec![token_of("Flag"), token_of("Flag")]);
    assert_eq!(llm.requests().len(), 1);
    let seen = llm.seen(0);
    let history = seen
        .split("<history>")
        .nth(1)
        .and_then(|h| h.split("</history>").next())
        .unwrap_or_default()
        .to_string();
    assert!(history.contains("Flag"), "{seen}");
    assert!(history.contains("twice"), "{seen}");
}

#[tokio::test(start_paused = true)]
async fn the_prompt_describes_windows_the_way_the_observation_sends_them() {
    use wingsuit_pilot::drive::DRIVE_PROMPT;
    // The observation lists other windows by app name only: never a title.
    let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    let seen = llm.seen(0);
    let windows = seen
        .split("<windows>\n")
        .nth(1)
        .and_then(|w| w.split("\n</windows>").next())
        .unwrap();
    assert_eq!(windows, "Mail", "{seen}");
    assert!(!DRIVE_PROMPT.contains("App — \"title\""));
    assert!(
        DRIVE_PROMPT.contains("- windows: the apps of the other windows on screen, by name."),
        "{DRIVE_PROMPT}"
    );
}

#[tokio::test(start_paused = true)]
async fn words_not_for_the_pilot_leave_a_loop_question_waiting() {
    let llm = ScriptLlm::new(vec![asks_which_list(), says(turn("Done", vec![], true))]);
    // Always mode: only the overheard line is not for the pilot.
    let decider = wingsuit_decide::FakeDecider::new(|req| {
        let for_me = if req.state.contains("overheard") {
            0.05
        } else {
            0.9
        };
        respond_tuned(
            &[],
            Tune {
                for_me,
                ..Tune::default()
            },
            req,
        )
    });
    let cfg = PilotConfig {
        listen_mode: wingsuit_pilot::config::ListenMode::Always,
        ..PilotConfig::default()
    };
    let (p, _) = pilot_cfg(llm.clone(), vec![], decider, cfg);
    say(&p, 1, "yo add eggs to my list").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 1);
    say(&p, 2, "overheard some chatter nearby").await;
    idle(&p).await;
    // The question is still up, and the next words answer it.
    assert_eq!(
        p.ui.rec.bars().pop().unwrap().text,
        "Which list, groceries or chores?"
    );
    say(&p, 3, "groceries").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 2);
    assert!(
        llm.seen(1).contains("They answered: groceries"),
        "{}",
        llm.seen(1)
    );
    assert!(typed(&p.fake).is_empty());
}

// ---------------------------------------------------------------- the deadline and pauses

/// [`harness`] with the cloud model, whose goals have 90 s and whose turns have 10 s.
fn cloud_harness(llm: Arc<ScriptLlm>) -> Harness {
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(fake.clone(), vec![], new_note);
    let router = llm_router(llm, ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake, m.clone(), PilotConfig::default(), router);
    Harness {
        s,
        menus: m,
        host: Arc::new(RecHost::default()),
    }
}

/// `n` turns of `secs` each that only wait, then one that says done.
fn waiting_turns(n: usize, secs: u64) -> Vec<(Duration, Turn)> {
    let mut turns: Vec<(Duration, Turn)> = (0..n)
        .map(|_| {
            (
                Duration::from_secs(secs),
                says(turn("Waiting", vec![act(json!({"do": "wait"}))], false)),
            )
        })
        .collect();
    turns.push((Duration::from_secs(secs), says(turn("Done", vec![], true))));
    turns
}

/// Runs a goal, pausing it `after` it starts and resuming `held` later.
async fn drive_paused(h: &Harness, text: &str, after: Duration, held: Duration) -> DriveEnd {
    let ctx = h.s.ctx.clone();
    let host = h.host.clone();
    let text = text.to_string();
    let run = tokio::spawn(async move {
        drive(&ctx, &mail_win(), &goal(&text), host.as_ref())
            .await
            .end
    });
    tokio::time::sleep(after).await;
    h.s.ctx.gate.pause();
    tokio::time::sleep(held).await;
    h.s.ctx.gate.resume();
    run.await.unwrap()
}

/// Review I3: a cloud goal paused 20 s in for 75 s goes on where it was. The next model turn
/// runs and the goal finishes: the paused time is not the goal's.
#[tokio::test(start_paused = true)]
async fn a_pause_does_not_use_up_the_goals_time() {
    let llm = ScriptLlm::slow(waiting_turns(3, 8));
    let h = cloud_harness(llm.clone());
    let end = drive_paused(
        &h,
        "anything",
        Duration::from_secs(20),
        Duration::from_secs(75),
    )
    .await;
    assert_eq!(end, DriveEnd::Done { answer: None });
    assert_eq!(llm.requests().len(), 4);
}

/// The same when the pause holds the step of an action, inside the batch.
#[tokio::test(start_paused = true)]
async fn a_pause_during_an_action_does_not_use_up_the_goals_time() {
    let llm = ScriptLlm::slow(vec![
        (
            Duration::from_secs(5),
            Box::new(|seen: &str| {
                let n = n_of(seen, "Save");
                let click = || act(json!({"do": "click", "n": n}));
                turn("Saving", vec![click(), act(json!({"do": "wait"}))], false).to_string()
            }) as Turn,
        ),
        (Duration::from_secs(5), says(turn("Done", vec![], true))),
    ]);
    let h = cloud_harness(llm.clone());
    let end = drive_paused(
        &h,
        "save it",
        Duration::from_secs(2),
        Duration::from_secs(120),
    )
    .await;
    assert_eq!(end, DriveEnd::Done { answer: None });
    assert_eq!(clicks(&h.s.fake), vec![token_of("Save")]);
    assert_eq!(llm.requests().len(), 2);
}

/// The total still applies to the time the goal works, before and after a pause.
#[tokio::test(start_paused = true)]
async fn the_total_still_applies_to_working_time() {
    let llm = ScriptLlm::slow(waiting_turns(12, 9));
    let h = cloud_harness(llm.clone());
    let started = tokio::time::Instant::now();
    let end = drive_paused(
        &h,
        "anything",
        Duration::from_secs(20),
        Duration::from_secs(75),
    )
    .await;
    assert_eq!(end, DriveEnd::Stopped(copy::DRIVE_TOO_LONG.into()));
    // The 75 s on top of the 90 s of work, give or take the turn it was cut in.
    let took = started.elapsed();
    assert!(
        (Duration::from_secs(155)..=Duration::from_secs(166)).contains(&took),
        "{took:?}"
    );
}

/// A risky step's countdown waits on the user (to say stop): not the goal's time either.
#[tokio::test(start_paused = true)]
async fn a_countdown_does_not_use_up_the_goals_time() {
    let cfg = PilotConfig {
        drive: DriveLimits {
            local_total_ms: 2_000,
            ..DriveLimits::default()
        },
        ..PilotConfig::default()
    };
    assert!(cfg.countdown_ms > cfg.drive.local_total_ms);
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Send");
            turn(
                "Sending it",
                vec![act(json!({"do": "click", "n": n}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(cfg, llm.clone(), vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("send it to Dana"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(clicks(&h.s.fake), vec![token_of("Send")]);
}
