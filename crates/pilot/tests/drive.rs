//! The task loop (`drive.rs`): observe → decide a few actions → act → observe, until done.
//!
//! Hermetic: a scripted LLM whose turns read the observation they are sent, a `FakeDriver`
//! wrapped with menu commands, a scripted picker that is never asked, and paused time.

#[path = "drive/action_result.rs"]
mod action_result;
#[path = "drive/apps.rs"]
mod apps;
mod common;
#[path = "drive/desktops.rs"]
mod desktops;
#[path = "drive/destination_review.rs"]
mod destination_review;
#[path = "drive/displays.rs"]
mod displays;
#[path = "drive/fewer_turns.rs"]
mod fewer_turns;
#[path = "drive/files.rs"]
mod file_tool;
#[path = "drive/pages.rs"]
mod pages;
#[path = "drive/reading.rs"]
mod reading;
#[path = "drive/repeat.rs"]
mod repeat;
#[path = "drive/risky.rs"]
mod risky;
#[path = "drive/spatial.rs"]
mod spatial;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use serde_json::json;
use tokio::sync::mpsc::Sender;
use wingsuit_hands::driver::Press;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_hands::{ActionOutcome, Driver, DriverError, Effect, ElementRef, StyledRun};
use wingsuit_llm::{
    LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, Part, Role, StopReason,
};
use wingsuit_pilot::config::{DriveLimits, PilotConfig};
use wingsuit_pilot::copy;
use wingsuit_pilot::drive::{
    DriveEnd, DriveHost, Goal, NOTHING_MADE, NOTHING_NEW, drive, parse_turn,
};
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::facts::{Battery, Facts, MacFacts};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_pilot::web::WebRequest;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{BarFeedback, BarKind, CoreMsg, Mark};
use wingsuit_proto::screen::{Element, MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot};

// ---------------------------------------------------------------- a scripted LLM

type Turn = Box<dyn Fn(&str) -> String + Send + Sync>;

/// Answers each call with the next scripted turn, given the call's last user text. Records
/// every request. A turn may be slow.
struct ScriptLlm {
    turns: Mutex<VecDeque<(Duration, Turn)>>,
    requests: Mutex<Vec<(String, LlmRequest)>>,
    reviews: Mutex<VecDeque<&'static str>>,
    reviewed: Mutex<Vec<String>>,
    review_calls: Mutex<Vec<(String, LlmRequest)>>,
    /// Calls of other roles, answered with `{}`.
    others: Mutex<Vec<LlmRequest>>,
    /// The audit calls (a model asked whether "done" is true), answered in order, then `{}`.
    verdicts: Mutex<VecDeque<String>>,
    audits: Mutex<Vec<LlmRequest>>,
    /// The model each audit call went to.
    audit_models: Mutex<Vec<String>>,
    /// How long each audit call takes to answer, in order, then no time.
    verdict_delays: Mutex<VecDeque<Duration>>,
}

impl ScriptLlm {
    fn new(turns: Vec<Turn>) -> Arc<Self> {
        Self::slow(turns.into_iter().map(|t| (Duration::ZERO, t)).collect())
    }

    fn slow(turns: Vec<(Duration, Turn)>) -> Arc<Self> {
        Arc::new(Self {
            turns: Mutex::new(turns.into()),
            reviews: Mutex::default(),
            reviewed: Mutex::default(),
            review_calls: Mutex::default(),
            requests: Mutex::new(Vec::new()),
            others: Mutex::new(Vec::new()),
            verdicts: Mutex::new(VecDeque::new()),
            audits: Mutex::new(Vec::new()),
            audit_models: Mutex::new(Vec::new()),
            verdict_delays: Mutex::new(VecDeque::new()),
        })
    }

    /// How long the next audit calls take to answer.
    fn slow_verdicts(&self, delays: &[Duration]) {
        self.verdict_delays.lock().unwrap().extend(delays);
    }

    /// The answers the next audit calls get.
    fn script_verdicts(&self, verdicts: &[&str]) {
        self.verdicts
            .lock()
            .unwrap()
            .extend(verdicts.iter().map(|v| (*v).to_string()));
    }

    fn audits(&self) -> Vec<LlmRequest> {
        self.audits.lock().unwrap().clone()
    }

    fn audit_models(&self) -> Vec<String> {
        self.audit_models.lock().unwrap().clone()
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
        if req
            .json_schema
            .as_ref()
            .is_some_and(|s| !s["properties"]["decision"].is_null())
        {
            self.reviewed.lock().unwrap().push(text_of(req, 0));
            self.review_calls
                .lock()
                .unwrap()
                .push((model.to_owned(), req.clone()));
            let text = self.reviews.lock().unwrap().pop_front().unwrap_or("{}");
            return Ok(LlmResponse {
                text: text.into(),
                stop: StopReason::EndTurn,
                input_tokens: 1,
                cached_tokens: 0,
                output_tokens: 1,
                answered_by: None,
            });
        }
        if req.system.starts_with(wingsuit_pilot::drive::VERIFY_PROMPT) {
            self.audits.lock().unwrap().push(req.clone());
            self.audit_models.lock().unwrap().push(model.to_string());
            let text = self
                .verdicts
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| "{}".into());
            let delay = self.verdict_delays.lock().unwrap().pop_front();
            tokio::time::sleep(delay.unwrap_or_default()).await;
            return Ok(LlmResponse {
                text,
                stop: StopReason::EndTurn,
                input_tokens: 1,
                cached_tokens: 0,
                output_tokens: 1,
                answered_by: None,
            });
        }
        // Other roles' calls (an unsure pick, vision) find nothing.
        if !req.system.starts_with(wingsuit_pilot::drive::DRIVE_PROMPT)
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-2b-app.md").trim())
            && !req.system.starts_with(
                include_str!("../src/prompts/drive-2b-first.md")
                    .split("{{control}}")
                    .next()
                    .unwrap(),
            )
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-2b-read.md").trim())
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-2b-scroll.md").trim())
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-2b-field.md").trim())
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-4b-entry.md").trim())
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-4b-question.md").trim())
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-4b-request.md").trim())
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-4b-quoted.md").trim())
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-4b-switch.md").trim())
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-4b-switch-update.md").trim())
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-4b-control.md").trim())
            && !req
                .system
                .starts_with(include_str!("../src/prompts/drive-4b-confirm.md").trim())
            && !req
                .system
                .starts_with(wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT)
        {
            self.others.lock().unwrap().push(req.clone());
            return Ok(LlmResponse {
                text: "{}".into(),
                stop: StopReason::EndTurn,
                input_tokens: 1,
                cached_tokens: 0,
                output_tokens: 1,
                answered_by: None,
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
            cached_tokens: 4,
            output_tokens: 5,
            answered_by: None,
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

// A read-only test turn needs an answer. A bare "done" is not evidence
// of an observation, an edit or a successful action.
fn answer_turn(answer: &str) -> serde_json::Value {
    let mut done = turn("Checked", vec![], true);
    done["question"] = json!(true);
    done["answer"] = json!(answer);
    done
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

/// A change a click makes that the page shows only a moment later.
type Late = Arc<dyn Fn(&mut WindowSnapshot) + Send + Sync>;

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
    /// A compact window read can omit an editor near the end of a long page.
    window_limit: std::sync::atomic::AtomicUsize,
    /// Per token: what a click on it changes, shown from the second read after it.
    late: Mutex<std::collections::HashMap<String, Late>>,
    /// The pending late change and the reads still to skip before it shows.
    pending: Mutex<Option<(WindowRef, usize, Late)>>,
    /// What a capture returns instead of the fake's 1 × 1 image.
    screen: Mutex<Option<Vec<u8>>>,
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
            window_limit: std::sync::atomic::AtomicUsize::new(usize::MAX),
            late: Mutex::new(Default::default()),
            pending: Mutex::new(None),
            screen: Mutex::new(None),
        })
    }

    /// A click or key changes the window, but the first read after it
    /// still shows the old page (a web view that updates a frame later).
    fn on_action_late(
        &self,
        token: &str,
        effect: impl Fn(&mut WindowSnapshot) + Send + Sync + 'static,
    ) {
        self.late
            .lock()
            .unwrap()
            .insert(token.to_string(), Arc::new(effect));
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
    fn display_frames(&self) -> Vec<Rect> {
        self.fake.display_frames()
    }
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        self.fake.list_windows().await
    }
    async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
        self.fake.list_apps().await
    }
    async fn apps(&self) -> Result<Vec<wingsuit_hands::driver::App>, DriverError> {
        self.fake.apps().await
    }
    fn opens_web(&self, bundle: &str) -> bool {
        self.fake.opens_web(bundle)
    }
    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
        let mut snap = self.page_snapshot(session, win).await?;
        snap.elements
            .truncate(self.window_limit.load(std::sync::atomic::Ordering::Relaxed));
        Ok(snap)
    }
    async fn page_snapshot(
        &self,
        session: &str,
        win: WindowRef,
    ) -> Result<WindowSnapshot, DriverError> {
        let due = {
            let mut pending = self.pending.lock().unwrap();
            match pending.as_mut() {
                Some((w, 0, _)) if *w == win => pending.take().map(|(_, _, effect)| effect),
                Some((w, skip, _)) if *w == win => {
                    *skip -= 1;
                    None
                }
                _ => None,
            }
        };
        if let Some(effect) = due
            && let Some(mut snap) = self.fake.snapshot_of(win)
        {
            effect(&mut snap);
            self.fake.add_window(snap);
        }
        self.fake.snapshot(session, win).await
    }
    async fn click(
        &self,
        session: &str,
        target: &ElementRef,
    ) -> Result<ActionOutcome, DriverError> {
        let late = self.late.lock().unwrap().get(&target.token).cloned();
        if let Some(effect) = late {
            *self.pending.lock().unwrap() = Some((target.win, 1, effect));
        }
        let mut out = self.fake.click(session, target).await?;
        if self.unverified.load(std::sync::atomic::Ordering::SeqCst) {
            out.effect = Effect::Unverifiable;
        }
        Ok(out)
    }
    /// Send a single left click at a screen point.
    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.click_point(session, win, x, y).await
    }

    /// Forward screen gestures to the same fake window.
    async fn click_point_as(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
        press: Option<Press>,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.click_point_as(session, win, x, y, press).await
    }

    async fn type_text(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.type_text(session, target, text).await
    }

    async fn type_slowly(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.type_slowly(session, target, text).await
    }
    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError> {
        if let Some(effect) = self.late.lock().unwrap().get(keys).cloned() {
            *self.pending.lock().unwrap() = Some((win, 1, effect));
        }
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
    async fn press_as(
        &self,
        session: &str,
        target: &ElementRef,
        press: Press,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.press_as(session, target, press).await
    }
    async fn drag(
        &self,
        session: &str,
        win: WindowRef,
        from: (f64, f64),
        to: (f64, f64),
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.drag(session, win, from, to).await
    }
    async fn scroll_point(
        &self,
        session: &str,
        win: WindowRef,
        at: (f64, f64),
        direction: &str,
        lines: u32,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake
            .scroll_point(session, win, at, direction, lines)
            .await
    }
    async fn screen_locked(&self) -> bool {
        self.fake.screen_locked().await
    }
    async fn select_text(
        &self,
        win: &WindowInfo,
        el: &Element,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.select_text(win, el, text).await
    }
    async fn text_styles(&self, win: &WindowInfo, el: &Element) -> Option<Vec<StyledRun>> {
        self.fake.text_styles(win, el).await
    }
    async fn caret_to_end(&self, win: &WindowInfo, el: &Element) -> Result<bool, DriverError> {
        self.fake.caret_to_end(win, el).await
    }
    async fn caret_at(
        &self,
        win: &WindowInfo,
        el: &Element,
        text: &str,
        after: bool,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.caret_at(win, el, text, after).await
    }
    async fn page_text(&self, win: WindowRef, url: &str) -> Option<String> {
        self.fake.page_text(win, url).await
    }
    async fn text_caret(&self, win: &WindowInfo, el: &Element) -> Option<(usize, usize)> {
        self.fake.text_caret(win, el).await
    }
    async fn field_stands(&self, win: &WindowInfo, el: &Element) -> bool {
        self.fake.field_stands(win, el).await
    }
    async fn open_app(&self, session: &str, app: &str) -> Result<WindowInfo, DriverError> {
        self.fake.open_app(session, app).await
    }
    async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError> {
        let png = self.fake.capture_png(session, win).await?;
        Ok(self.screen.lock().unwrap().clone().unwrap_or(png))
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

/// A Notes-like window: a list of notes and one existing note body.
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
    /// Every address the loop asked the browser to open.
    went: Mutex<Vec<String>>,
    /// The browser each of those was asked of: `None` is the person's default.
    went_in: Mutex<Vec<Option<wingsuit_pilot::web::Browser>>>,
    /// The browser window that then shows the page, and its verified address.
    loads: Mutex<Option<(WindowInfo, String)>>,
    /// Every progress phase the loop reported, in order.
    phases: Mutex<Vec<wingsuit_pilot::status::Progress>>,
    /// The files the loop's file tool works in: none unless a test lends a Home.
    files: Mutex<Option<Arc<dyn wingsuit_pilot::files::Files>>>,
    /// The person's mouse: when set, every ask for it is a yes, and a click with it goes to this
    /// driver with the foreground allowed for that one click.
    mouse: Mutex<Option<Arc<FakeDriver>>>,
    /// How many times the loop asked for the mouse.
    mouse_asks: std::sync::atomic::AtomicUsize,
    /// A mouse lent before this goal began (by an earlier goal, or another agent's ask).
    lent_before: std::sync::atomic::AtomicBool,
    /// A window another agent works in, which waits for one this agent holds.
    taken: Mutex<Option<WindowRef>>,
}

#[async_trait]
impl DriveHost for RecHost {
    async fn enter(&self, win: &WindowInfo) -> bool {
        self.entered.lock().unwrap().push(win.win);
        *self.taken.lock().unwrap() != Some(win.win)
    }
    async fn go(
        &self,
        page: &WebRequest,
        _front: bool,
    ) -> Result<(WindowInfo, String), StepOutcome> {
        self.went.lock().unwrap().push(page.url.clone());
        self.went_in.lock().unwrap().push(page.browser.clone());
        self.loads
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| StepOutcome::Failed("The page didn't open.".into()))
    }
    fn line(&self, text: &str) -> usize {
        let mut l = self.lines.lock().unwrap();
        l.push((text.to_string(), None));
        l.len() - 1
    }
    fn line_end(&self, i: usize, ok: bool) {
        self.lines.lock().unwrap()[i].1 = Some(ok);
    }
    fn progress(&self, phase: wingsuit_pilot::status::Progress) -> bool {
        self.phases.lock().unwrap().push(phase);
        false
    }
    fn files(&self) -> Option<Arc<dyn wingsuit_pilot::files::Files>> {
        self.files.lock().unwrap().clone()
    }
    fn pointer_lent(&self, _win: &WindowInfo) -> bool {
        self.lent_before.load(std::sync::atomic::Ordering::SeqCst)
            && self.mouse.lock().unwrap().is_some()
    }
    async fn ask_pointer(&self, _win: &WindowInfo) -> bool {
        self.mouse_asks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.mouse.lock().unwrap().is_some()
    }
    /// Keep the chosen gesture inside the user's mouse loan.
    async fn click_in_front(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
        press: Option<Press>,
    ) -> Option<Result<ActionOutcome, String>> {
        let fake = self.mouse.lock().unwrap().clone()?;
        fake.set_foreground_allowed(session, true).await.ok()?;
        let done = fake
            .click_point_as(session, win, x, y, press)
            .await
            .map_err(|e| e.to_string());
        let _ = fake.set_foreground_allowed(session, false).await;
        Some(done)
    }
    async fn drag_in_front(
        &self,
        session: &str,
        win: WindowRef,
        from: (f64, f64),
        to: (f64, f64),
    ) -> Option<Result<ActionOutcome, String>> {
        let fake = self.mouse.lock().unwrap().clone()?;
        fake.set_foreground_allowed(session, true).await.ok()?;
        let done = fake
            .drag(session, win, from, to)
            .await
            .map_err(|e| e.to_string());
        let _ = fake.set_foreground_allowed(session, false).await;
        Some(done)
    }
    async fn menu_in_front(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Option<Result<Vec<String>, String>> {
        let fake = self.mouse.lock().unwrap().clone()?;
        fake.set_foreground_allowed(session, true).await.ok()?;
        let done = fake.click_point(session, win, x, y).await;
        let menu = fake.take_open_menu(win, Duration::ZERO).await;
        let _ = fake.set_foreground_allowed(session, false).await;
        Some(done.map(|_| menu).map_err(|e| e.to_string()))
    }
    async fn keys_in_front(
        &self,
        session: &str,
        win: WindowRef,
        keys: &[String],
        typing: bool,
    ) -> Option<Result<ActionOutcome, String>> {
        let fake = self.mouse.lock().unwrap().clone()?;
        fake.set_foreground_allowed(session, true).await.ok()?;
        let mut done = None;
        for key in keys {
            let sent = if typing {
                fake.type_front_text(session, win, key).await
            } else {
                fake.press_keys(session, win, key).await
            };
            match sent {
                Ok(out) => done = Some(Ok(out)),
                Err(e) => {
                    done = Some(Err(e.to_string()));
                    break;
                }
            }
        }
        let _ = fake.set_foreground_allowed(session, false).await;
        done
    }
}

/// Automatic approvals keep the risk classification but never present a timed prompt.
fn approvals(h: &Harness) -> Vec<String> {
    use wingsuit_trace::names;
    assert_eq!(confirms(&h.s.ui), 0);
    assert!(
        bars_of(h)
            .iter()
            .all(|b| b.kind != BarKind::Confirm && b.countdown_ms.is_none())
    );
    assert!(marks_named(&h.s.sink, names::CONFIRM_START).is_empty());
    marks_named(&h.s.sink, names::CONFIRM_AUTO)
        .iter()
        .map(|s| s.attrs["category"].as_str().unwrap().to_owned())
        .collect()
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

/// Leases `win` and slows the reads: a risky step then has a read between its preview and its dispatch, for a stop to meet.
fn slow_reads(h: &Harness, win: &WindowInfo) {
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, win.win)
        .unwrap();
    h.s.fake
        .set_latency_for("snapshot", Duration::from_millis(100));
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
        whole: None,
        others: Vec::new(),
    }
}

fn notes_win() -> WindowInfo {
    notes().info
}

fn bars_of(h: &Harness) -> Vec<wingsuit_proto::messages::BarState> {
    h.s.ui.rec.bars()
}

// ---------------------------------------------------------------- the tests

/// A menu command the app shows greyed out is never "not in the list": the agent hears it is
/// greyed out, and its shortcut. Live 2026-12-18: TextEdit, in the background, greys out
/// Format > Font > Bold, while ⌘B still bolds the selection.
#[tokio::test(start_paused = true)]
async fn a_greyed_out_menu_command_says_so_with_its_shortcut() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Bolding",
            vec![act(
                json!({"do": "menu", "path": ["Format", "Font", "Bold"]}),
            )],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let mut bold = menu(&["Format", "Font", "Bold"], Some("⌘B"));
    bold.enabled = false;
    let h = harness(
        PilotConfig::default(),
        llm.clone(),
        vec![menu(&["Edit", "Undo"], Some("cmd+z")), bold],
    );
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("make the note bold"),
        h.host.as_ref(),
    )
    .await;
    assert!(h.menus.pressed.lock().unwrap().is_empty());
    let second = llm.seen(1);
    assert!(second.contains("greyed out"), "{second}");
    assert!(second.contains("⌘B"), "{second}");
    // The trace says which command was asked for, so a run can be read back.
    let acts = marks_named(&h.s.sink, "drive.action");
    assert_eq!(acts[0].attrs["path"], json!(["Format", "Font", "Bold"]));
}

/// A failure that says the way on is no setback to look harder at: the next turn stays quick,
/// with no picture. Live 2026-12-18: "greyed out; press ⌘I" sent the next turn to the
/// reasoning model with a picture, 7 s, to press the shortcut it had just been given.
#[tokio::test(start_paused = true)]
async fn a_failure_that_says_the_way_on_keeps_the_next_turn_quick() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Italic",
            vec![act(
                json!({"do": "menu", "path": ["Format", "Font", "Italic"]}),
            )],
            false,
        )),
        says(turn(
            "Italic by key",
            vec![act(json!({"do": "key", "keys": "cmd+i"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    fake.add_window(notes());
    let mut italic = menu(&["Format", "Font", "Italic"], Some("⌘I"));
    italic.enabled = false;
    let m = Menus::new(fake.clone(), vec![italic], new_note);
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake, m, PilotConfig::default(), router);
    let host = RecHost::default();
    drive(&s.ctx, &notes_win(), &goal("make the note italic"), &host).await;
    let turns = marks_named(&s.sink, "drive.turn");
    assert_eq!(turns[1].attrs["mind"], "quick", "{turns:?}");
    assert_eq!(turns[1].attrs["image"], false, "{turns:?}");
}

/// A menu action without its path is told so, and the next turn stays quick: the model knows
/// what to write. Its trace names what it carried instead, and each turn's trace keeps the note
/// the person saw. Live 2026-12-18: flash-lite wrote a menu action with no path, heard "not in
/// the list", and the next turn went to the reasoning model with a picture, 5 s.
#[tokio::test(start_paused = true)]
async fn a_menu_action_without_its_path_is_told_so_and_the_next_turn_stays_quick() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Bolding",
            vec![act(
                json!({"do": "menu", "path": null, "keys": "cmd+b", "text": "Bold"}),
            )],
            false,
        )),
        says(turn(
            "Bold by key",
            vec![act(json!({"do": "key", "keys": "cmd+b"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(
        fake.clone(),
        vec![menu(&["Format", "Font", "Bold"], Some("⌘B"))],
        new_note,
    );
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake, m, PilotConfig::default(), router);
    let host = RecHost::default();
    drive(&s.ctx, &notes_win(), &goal("make the note bold"), &host).await;
    let second = llm.seen(1);
    assert!(
        second.contains("menu → failed: it needs the path"),
        "{second}"
    );
    let turns = marks_named(&s.sink, "drive.turn");
    assert_eq!(turns[1].attrs["mind"], "quick", "{turns:?}");
    assert_eq!(turns[1].attrs["image"], false, "{turns:?}");
    assert_eq!(turns[0].attrs["note"], "Bolding", "{turns:?}");
    let actions = marks_named(&s.sink, "drive.action");
    assert_eq!(actions[0].attrs["keys"], "cmd+b", "{actions:?}");
    assert_eq!(actions[0].attrs["text"], "Bold", "{actions:?}");
}

/// A chord shows in the trace; keys with no modifier could be typed characters, and never do.
#[tokio::test(start_paused = true)]
async fn the_trace_names_a_chord_but_never_bare_keys() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Bolding",
            vec![
                act(json!({"do": "key", "keys": "cmd+b"})),
                act(json!({"do": "key", "keys": "x"})),
            ],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("make the note bold"),
        h.host.as_ref(),
    )
    .await;
    let acts = marks_named(&h.s.sink, "drive.action");
    assert_eq!(acts[0].attrs["keys"], "cmd+b");
    assert!(
        acts.iter().skip(1).all(|a| a.attrs.get("keys").is_none()),
        "{acts:?}"
    );
}

/// A command the list had no room for is still the app's own, enabled command: named exactly,
/// it is pressed.
#[tokio::test(start_paused = true)]
async fn an_enabled_menu_command_past_the_list_is_still_pressed() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Tidying",
            vec![act(json!({"do": "menu", "path": ["Edit", "Tidy Up"]}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let mut menus: Vec<MenuCommand> = (0..120)
        .map(|i| menu(&["Window", &format!("Pane {i}")], None))
        .collect();
    menus.push(menu(&["Edit", "Tidy Up"], None));
    let h = harness(PilotConfig::default(), llm.clone(), menus);
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("make it neat"),
        h.host.as_ref(),
    )
    .await;
    assert!(!llm.seen(0).contains("Tidy Up"), "past the list");
    assert_eq!(
        *h.menus.pressed.lock().unwrap(),
        vec![vec!["Edit".to_string(), "Tidy Up".to_string()]]
    );
}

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
    // The request is byte-stable up front and asks for JSON.
    let req = &llm.requests()[0].1;
    assert!(
        req.system
            .starts_with(wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT)
    );
    assert!(req.json_schema.is_some());
    // The outcome is Done.
    assert!(matches!(out.outcome(&g), StepOutcome::Done { .. }));
}

/// The loop never reads the request's words to decide what is left to check: the same plan on
/// the same window ends the same way whatever the words. A closing "and save it", a question,
/// "a new list" and "open … and …" each once set a check of their own, read from the words.
/// What is left is the model's to judge, with its checklist, and the audit's.
#[tokio::test(start_paused = true)]
async fn the_request_s_words_never_decide_what_the_loop_checks() {
    for text in [
        "eggs pls",
        "type eggs and save it",
        "what's in this note",
        "make a new list with eggs",
        "open Notes and type eggs",
    ] {
        let llm = ScriptLlm::new(vec![
            Box::new(|seen: &str| {
                let n = n_of(seen, "Note");
                turn(
                    "Writing",
                    vec![act(json!({"do":"type","n":n,"text":" eggs"}))],
                    false,
                )
                .to_string()
            }),
            says(turn("Done", vec![], true)),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(
            PilotConfig::default(),
            llm.clone(),
            vec![menu(&["File", "New Note"], Some("cmd+n"))],
        );
        let out = drive(&h.s.ctx, &notes_win(), &goal(text), h.host.as_ref()).await;
        assert_eq!(out.end, DriveEnd::Done { answer: None }, "{text}");
        assert_eq!(llm.requests().len(), 2, "{text}");
        assert!(!llm.seen(0).contains("existing note"), "{text}");
        assert_eq!(
            h.s.fake.snapshot_of(NOTES).unwrap().elements[1]
                .value
                .as_deref(),
            Some("Old note eggs"),
            "{text}"
        );
    }
}

const LIST_TEXT: &str = "eggs\nmilk\noat stuff";

fn append_list(label: Option<&'static str>) -> Turn {
    Box::new(move |seen| {
        let n = label.map(|label| n_of(seen, label));
        let write = act(json!({"do":"type", "n":n, "text":LIST_TEXT}));
        turn("Writing", vec![write], false).to_string()
    })
}

fn compact_harness(llm: Arc<ScriptLlm>) -> Harness {
    local_preset_harness(llm, wingsuit_llm::ollama::COMPACT_MODEL)
}

fn work_here() -> Turn {
    says(json!({"intent":"use_controls"}))
}

fn switch_to(app: &str) -> serde_json::Value {
    json!({"intent":"switch_app","actions":[{"app":app,"do":"open","front":false}]})
}

fn updated_switch(app: &str, source: &str) -> serde_json::Value {
    let mut choice = switch_to(app);
    choice["source"] = json!(source);
    choice
}

#[tokio::test(start_paused = true)]
async fn two_b_first_step_resolves_one_named_operation_and_reobserves() {
    for (request, choice) in [
        ("Open Notes.", json!({"intent":"switch_app","app":"Notes"})),
        (
            "Click Next Photo.",
            json!({"intent":"use_controls","button":"Next Photo","risk":"none"}),
        ),
        (
            "Choose New Note from File.",
            json!({"intent":"use_controls","command":"New Note","risk":"none"}),
        ),
        ("Scroll down.", json!({"intent":"scroll_down"})),
    ] {
        let llm = ScriptLlm::new(vec![says(choice.clone()), says(answer_turn("Checked."))]);
        let h = compact_harness(llm.clone());
        let mut snap = notes();
        snap.elements = vec![
            el(0, "AXButton", "Next Photo", r(50., 80.)),
            el(1, "AXScrollArea", "Album", r(10., 120.)),
        ];
        h.s.fake.add_window(snap);
        let win = if choice["intent"] == "switch_app" {
            mail_win()
        } else {
            notes_win()
        };
        let out = drive(&h.s.ctx, &win, &goal(request), h.host.as_ref()).await;
        assert_eq!(out.actions, 1, "{request}");
        assert_eq!(out.win.win, NOTES);
        assert_eq!(llm.requests().len(), 2, "{request}");
        assert!(!llm.seen(0).contains("<elements>"));
        assert!(llm.seen(1).contains("<history>"));
    }
}

#[tokio::test(start_paused = true)]
async fn two_b_first_step_never_guesses_a_control_or_accepts_extra_actions() {
    let button = json!({"intent":"use_controls","button":"Next","risk":"none"});
    for (request, choice, duplicate) in [
        ("Click Next.", button.clone(), true),
        (
            "Click Next Page.",
            json!({"intent":"use_controls","button":"Next Page","risk":"none"}),
            false,
        ),
        (
            "Click Next.",
            json!({"intent":"use_controls","button":"Next","risk":"none","actions":[]}),
            false,
        ),
        (
            "Click Next.",
            json!({"intent":"use_controls","button":"Next","risk":"delete"}),
            false,
        ),
        (
            "Click Next.",
            json!({"intent":"switch_app","app":"Notes"}),
            false,
        ),
        (
            "Open Mail.",
            json!({"intent":"switch_app","app":"Mail","front":true}),
            false,
        ),
        (
            "Choose New Note.",
            json!({"intent":"use_controls","command":"New Note","risk":"none"}),
            false,
        ),
        ("If I approve later, click Next.", button.clone(), false),
        (
            "Click Next.",
            json!({"intent":"use_controls","scroll":"up"}),
            false,
        ),
    ] {
        let llm = ScriptLlm::new(vec![says(choice.clone()), says(answer_turn("Unchanged."))]);
        let h = compact_harness(llm.clone());
        let mut snap = notes();
        snap.elements = vec![el(0, "AXButton", "Next", r(50., 80.))];
        if duplicate {
            snap.elements.push(el(1, "AXButton", "Next", r(50., 140.)));
        }
        h.s.fake.add_window(snap);
        let out = drive(&h.s.ctx, &notes_win(), &goal(request), h.host.as_ref()).await;
        assert_eq!(out.actions, 0, "{request} {choice}");
        assert!(llm.seen(1).contains("<elements>"));
    }
}

#[tokio::test(start_paused = true)]
async fn compact_first_step_only_reads_complete_visible_numbers() {
    for model in ["qwen3.5:2b-q4_K_M", "qwen3.5:4b"] {
        check_visible_numbers(model).await;
    }
}

async fn check_visible_numbers(model: &str) {
    for (reply, calls) in [
        (json!({"intent":"answer","answer":"17.5"}), 1),
        (json!({"intent":"answer","answer":"17"}), 2),
        (json!({"intent":"answer","answer":"5"}), 2),
        (json!({"intent":"answer","answer":"2"}), 2),
        (
            json!({"intent":"answer","answer":"17.5","actions":[{"do":"click","n":1}]}),
            2,
        ),
        (json!({"intent":"switch_app","app":"Free"}), 2),
    ] {
        let llm = ScriptLlm::new(vec![says(reply.clone()), says(answer_turn("17.5"))]);
        let h = local_preset_harness(llm.clone(), model);
        let mut snap = notes();
        snap.elements.truncate(1);
        snap.elements
            .push(el(1, "AXStaticText", "Free space 17.5 GB", r(50., 80.)));
        h.s.fake.add_window(snap);
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("Free space in GB?"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.actions, 0);
        assert_eq!(
            out.end,
            DriveEnd::Done {
                answer: Some("17.5".into())
            }
        );
        assert_eq!(llm.requests().len(), calls, "{reply}");
        assert!(llm.seen(0).contains("Free space 17.5 GB"));
        assert!(!llm.seen(0).contains("Share"));
    }
}

#[tokio::test(start_paused = true)]
async fn two_b_first_step_keeps_advice_read_only_and_ignores_unrelated_numbers() {
    for (request, short_read) in [
        ("How do I change the limit in Storage?", true),
        ("How do I open Calendar?", false),
    ] {
        let llm = ScriptLlm::new(vec![
            says(json!({"intent":"explain"})),
            says(json!({"actions":[{"do":"click","n":1}]})),
            says(answer_turn("Use the toolbar.")),
        ]);
        let h = compact_harness(llm.clone());
        let mut snap = notes();
        snap.elements = vec![
            el(0, "AXButton", "Help", r(50., 80.)),
            el(1, "AXStaticText", "Storage 34 GB", r(50., 120.)),
        ];
        h.s.fake.add_window(snap);
        let out = drive(&h.s.ctx, &notes_win(), &goal(request), h.host.as_ref()).await;
        assert_eq!(out.actions, 0);
        assert_eq!(llm.seen(0).contains("Storage 34 GB"), short_read);
        let requests = llm.requests();
        assert_eq!(
            requests[1].1.json_schema.as_ref().unwrap()["properties"]["actions"],
            json!({"const":[]})
        );
    }
}

#[tokio::test(start_paused = true)]
async fn two_b_rechecks_permission_when_a_named_button_was_not_requested_now() {
    let llm = ScriptLlm::new(vec![
        says(json!({"intent":"other"})),
        says(answer_turn("Waiting for approval.")),
    ]);
    let h = compact_harness(llm.clone());
    let mut snap = notes();
    snap.elements = vec![el(0, "AXButton", "Next Photo", r(50., 80.))];
    h.s.fake.add_window(snap);
    let request = "Only after approval click Next Photo.";
    let out = drive(&h.s.ctx, &notes_win(), &goal(request), h.host.as_ref()).await;
    assert_eq!(out.actions, 0);
    assert!(llm.seen(1).contains("Waiting for approval"));
    assert!(llm.seen(1).ends_with(&format!("<goal>{request}</goal>")));
}

#[tokio::test(start_paused = true)]
async fn two_b_first_step_requires_one_safe_target_and_an_affirmative_decision() {
    for (request, choice, extra) in [
        (
            "Don't scroll.",
            json!({"intent":"other","scroll":"down"}),
            None,
        ),
        (
            "Scroll down.",
            json!({"intent":"scroll_down","actions":[]}),
            None,
        ),
        (
            "Scroll down.",
            json!({"intent":"scroll_down"}),
            Some("AXScrollArea"),
        ),
        (
            "Click Send.",
            json!({"intent":"use_controls","button":"Send","risk":"none"}),
            None,
        ),
        (
            "Click Back.",
            json!({"intent":"use_controls","button":"Back","risk":"none"}),
            Some("AXButton"),
        ),
        (
            "Click Back. Wait for approval.",
            json!({"intent":"use_controls","button":"Back","risk":"none"}),
            None,
        ),
    ] {
        let llm = ScriptLlm::new(vec![says(choice.clone()), says(answer_turn("Unchanged."))]);
        let h = compact_harness(llm.clone());
        let mut snap = notes();
        snap.elements = vec![
            el(0, "AXButton", "Send", r(50., 80.)),
            el(1, "AXScrollArea", "Album", r(10., 120.)),
            el(2, "AXButton", "Back", r(50., 160.)),
        ];
        if let Some(role) = extra {
            let mut disabled = el(3, role, "Back", r(50., 200.));
            disabled.enabled = false;
            snap.elements.push(disabled);
        }
        h.s.fake.add_window(snap);
        let out = drive(&h.s.ctx, &notes_win(), &goal(request), h.host.as_ref()).await;
        assert_eq!(out.actions, 0, "{request} {choice}");
        assert!(llm.seen(1).contains("<elements>"));
    }
}

#[tokio::test(start_paused = true)]
async fn two_b_can_switch_before_seeing_a_distracting_control() {
    let llm = ScriptLlm::new(vec![
        says(updated_switch("Notes", "latest")),
        says(answer_turn("Old note")),
    ]);
    let h = compact_harness(llm.clone());
    let request = goal("Read the subject").adding(&["Open Notes instead and read my note".into()]);
    let out = drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
    assert_eq!(out.win.win, NOTES);
    assert_eq!(out.actions, 1);
    assert_eq!(llm.requests().len(), 2);
    assert_eq!(
        llm.seen(0),
        "Current app: Mail\nOriginal user request: Read the subject\nLatest user update: Open Notes instead and read my note"
    );
    assert!(llm.seen(1).contains("The app switch succeeded"));
    assert!(llm.seen(1).contains("Old note"));
    assert!(
        llm.seen(1)
            .contains("Read the subject\nThey added: Open Notes instead")
    );
}

#[tokio::test(start_paused = true)]
async fn two_b_can_preserve_a_destination_when_the_user_adds_a_constraint() {
    let choice = updated_switch("Notes", "original");
    let llm = ScriptLlm::new(vec![says(choice), says(answer_turn("Old note"))]);
    let h = compact_harness(llm.clone());
    let request = goal("Read the note in Notes").adding(&["Leave it unchanged.".into()]);
    let out = drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
    assert_eq!(out.win.win, NOTES);
    assert_eq!(out.actions, 1);
    assert!(llm.seen(1).contains("Leave it unchanged."));
    assert!(
        llm.seen(1)
            .contains("Leaving things unchanged requires no action")
    );
}

#[tokio::test(start_paused = true)]
async fn two_b_checks_an_explicit_background_open_before_using_it() {
    for bad in [
        updated_switch("Mail", "latest"),
        updated_switch("Notes", "latest"),
        updated_switch("Note", "latest"),
        updated_switch("Calendar", "original"),
        updated_switch("", "latest"),
        switch_to("Notes"),
        json!({"intent":"type_text","actions":[{"do":"open","app":"Calendar","front":false}]}),
        json!({"intent":"switch_app","source":"latest","actions":[{"do":"open","app":"Calendar","front":true}]}),
        json!({"intent":"switch_app","source":"latest","actions":[{"do":"click","n":1}]}),
        json!({"intent":"switch_app","source":"latest","actions":[{"do":"open","app":"Calendar","front":false},
                                                {"do":"click","n":1}]}),
        json!({"intent":"switch_app","source":"latest","actions":[]}),
    ] {
        let llm = ScriptLlm::new(vec![says(bad.clone()), says(answer_turn("Lunch"))]);
        let h = compact_harness(llm.clone());
        let request =
            goal("Open Notes").adding(&["In Mail, what is the Calendar Notebook subject?".into()]);
        let out = drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
        assert_eq!(out.actions, 0, "{bad}");
        assert_eq!(out.win.win, MAIL, "{bad}");
        assert!(llm.seen(1).contains("App: Mail"), "{bad}");
        assert_eq!(llm.requests()[1].1.messages.len(), 1, "{bad}");
    }
}

#[tokio::test(start_paused = true)]
async fn two_b_rechecks_the_destination_after_a_mid_task_correction() {
    let llm = ScriptLlm::new(vec![
        work_here(),
        says(json!({"actions":[{"do":"wait"}]})),
        says(updated_switch("Notes", "latest")),
        says(answer_turn("Old note")),
    ]);
    let h = compact_harness(llm.clone());
    // A window on a hidden Space still requires the model's switch decision.
    h.s.fake.set_other_desktop("Notes");
    let host = adding_before_second_look("Read the note in Notes instead.");
    let out = drive(&h.s.ctx, &mail_win(), &goal("Wait here"), &host).await;
    assert_eq!(out.win.win, NOTES);
    assert_eq!(out.actions, 2);
    assert_eq!(
        llm.seen(2),
        "Current app: Mail\nOriginal user request: Wait here\nLatest user update: Read the note in Notes instead."
    );
    assert!(llm.seen(3).contains("Old note"));
}

#[tokio::test(start_paused = true)]
async fn two_b_cannot_act_when_explaining_how_to_switch() {
    let llm = ScriptLlm::new(vec![
        says(json!({"intent":"explain"})),
        says(switch_to("Notes")),
        says(answer_turn("Open Notes from Applications.")),
    ]);
    let h = compact_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("How can I open Notes?"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 0);
    assert_eq!(out.win.win, MAIL);
    assert_eq!(
        llm.requests()[1].1.json_schema.as_ref().unwrap()["properties"]["actions"],
        json!({"const":[]})
    );
    assert!(matches!(out.end, DriveEnd::Done { answer: Some(_) }));
}

#[tokio::test(start_paused = true)]
async fn two_b_cannot_use_the_app_decision_to_bypass_a_blackout() {
    let llm = ScriptLlm::new(vec![says(json!({"intent":"switch_app","app":"Bitwarden"}))]);
    let h = compact_harness(llm);
    h.s.fake
        .set_installed(&[("Bitwarden", "com.bitwarden.desktop")]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("Open Bitwarden"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Ended(StepOutcome::Blocked(_))));
    assert!(opened(&h.s.fake).is_empty());
    assert_eq!(out.win.win, MAIL);
}

#[tokio::test(start_paused = true)]
async fn two_b_skips_reopening_the_current_app_for_only_one_observation() {
    let llm = ScriptLlm::new(vec![
        says(json!({"intent":"switch_app","app":"mAIL"})),
        says(json!({"actions":[{"do":"wait"}]})),
        says(answer_turn("Lunch")),
    ]);
    let h = compact_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("Open Mail and wait"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 1);
    let requests = llm.requests();
    assert_eq!(requests.len(), 3);
    for (step, can_open) in [(1, false), (2, true)] {
        let schema = requests[step].1.json_schema.as_ref().unwrap();
        let kinds = schema["properties"]["actions"]["items"]["anyOf"]
            .as_array()
            .unwrap();
        assert_eq!(
            kinds
                .iter()
                .any(|kind| kind["properties"]["do"]["enum"] == json!(["open"])),
            can_open
        );
    }
}

#[tokio::test(start_paused = true)]
async fn two_b_can_type_a_literal_in_one_call_then_check_the_result() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen| {
            assert!(!seen.contains("Hi Dana") && !seen.contains("Send"));
            let n = n_of(seen, "Subject");
            json!({"intent":"type_text","actions":[{"do":"type","n":n,"text":"Open Notes"}]})
                .to_string()
        }),
        says(answer_turn("Done")),
    ]);
    let h = compact_harness(llm.clone());
    let mut draft = mail();
    draft.elements[4].value = Some(String::new());
    h.s.fake.add_window(draft);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal(r#"Put "Open Notes" in the subject field."#),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 1);
    assert_eq!(out.win.win, MAIL);
    assert_eq!(
        value_of(&h.s.fake, "Subject").as_deref(),
        Some("Open Notes")
    );
    assert_eq!(value_of(&h.s.fake, "Body").as_deref(), Some("Hi Dana, "));
    assert!(llm.seen(1).contains("typed words are content"));
    assert_eq!(llm.requests().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn two_b_keeps_ambiguous_or_sensitive_writes_out_of_the_app_decision() {
    for scenario in [
        "occupied",
        "hidden",
        "unknown",
        "duplicate",
        "longer name",
        "separate sentence",
        "quoted label",
        "document",
        "secure",
        "multiple",
        "unnamed",
        "updated",
    ] {
        let llm = ScriptLlm::new(vec![
            says(json!({"intent":"type_text","actions":[{"do":"type","n":1,"text":"Red"}]})),
            says(answer_turn("No change")),
        ]);
        let h = compact_harness(llm.clone());
        let mut draft = mail();
        draft.elements[4].value = Some(String::new());
        let mut request = goal(r#"Type "Red" in Subject."#);
        match scenario {
            "occupied" => draft.elements[4].value = Some("Existing".into()),
            "hidden" => {
                draft.elements[4].label = "Password".into();
                request = goal(r#"Type "Red" in Password."#);
            }
            "unknown" => draft.elements[4].value = None,
            "duplicate" => draft
                .elements
                .push(el(6, "AXTextField", "Subject", r(10., 130.))),
            "longer name" => {
                draft.elements[5].label = "Subject code".into();
                request = goal(r#"Type "Red" in Subject code."#);
            }
            "separate sentence" => request = goal(r#"Write "Red" in Color. Leave Subject alone."#),
            "quoted label" => request = goal(r#"Write "Subject" in Color."#),
            "document" => {
                draft.elements[4].role = "AXTextArea".into();
                draft.elements[4].frame.h = 400.;
            }
            "secure" => draft.elements[4].secure = true,
            "multiple" => request = goal(r#"Type "Red" and "Blue" in Subject."#),
            "unnamed" => request = goal(r#"Type "Red" in the subjectivity box."#),
            "updated" => request = goal("Read the draft").adding(&[request.text]),
            _ => unreachable!(),
        }
        h.s.fake.add_window(draft);
        let out = drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
        assert_eq!(out.actions, 0, "{scenario}");
        assert!(!llm.seen(0).contains("Blank field"), "{scenario}");
        assert!(llm.seen(1).contains("App: Mail"), "{scenario}");
    }
}

#[tokio::test(start_paused = true)]
async fn two_b_rejects_an_unconfirmed_literal_or_an_extra_action() {
    for corrupt in [
        "wrong field",
        "different text",
        "replace",
        "extra action",
        "extra key",
    ] {
        let llm = ScriptLlm::new(vec![
            Box::new(move |seen| {
                let n = n_of(seen, "Subject");
                let mut answer =
                    json!({"intent":"type_text","actions":[{"do":"type","n":n,"text":"Red"}]});
                match corrupt {
                    "wrong field" => answer["actions"][0]["n"] = json!(n + 1),
                    "different text" => answer["actions"][0]["text"] = json!("red"),
                    "replace" => answer["actions"][0]["do"] = json!("set"),
                    "extra action" => answer["actions"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"do":"key","keys":"return"})),
                    "extra key" => answer["actions"][0]["front"] = json!(true),
                    _ => unreachable!(),
                }
                answer.to_string()
            }),
            says(answer_turn("No change")),
        ]);
        let h = compact_harness(llm.clone());
        let mut draft = mail();
        draft.elements[4].value = Some(String::new());
        h.s.fake.add_window(draft);
        let out = drive(
            &h.s.ctx,
            &mail_win(),
            &goal("Type “Red” in Subject."),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.actions, 0, "{corrupt}");
        assert!(llm.seen(1).contains("App: Mail"), "{corrupt}");
        let requests = llm.requests();
        let schema = requests[1].1.json_schema.as_ref().unwrap();
        assert!(
            !schema["properties"]["actions"]["items"]["anyOf"]
                .as_array()
                .unwrap()
                .iter()
                .any(|kind| kind["properties"]["do"]["enum"] == json!(["open"]))
        );
    }
}

#[tokio::test(start_paused = true)]
async fn two_b_plans_a_literal_app_name_in_the_current_window() {
    let llm = ScriptLlm::new(vec![
        says(json!({"intent":"type_text"})),
        Box::new(|seen| {
            json!({"actions":[{"do":"type","n":n_of(seen,"Body"),"text":"Open Notes"}]}).to_string()
        }),
        says(answer_turn("Done")),
    ]);
    let h = compact_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("Type Open Notes"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 1);
    assert_eq!(out.win.win, MAIL);
    assert_eq!(typed_texts(&h.s.fake), ["Open Notes"]);
    assert!(llm.seen(1).ends_with("<goal>Type Open Notes</goal>"));
    assert!(llm.seen(2).contains("typed words are content"));
    assert_eq!(llm.requests().len(), 3);
}

fn local_preset_harness(llm: Arc<ScriptLlm>, model: &str) -> Harness {
    use wingsuit_llm::router::{LlmConfig, LlmRouter};
    let mut h = harness(
        PilotConfig::default(),
        llm.clone(),
        vec![menu(&["File", "New Note"], Some("cmd+n"))],
    );
    let mut cfg = LlmConfig::default();
    for slot in [&mut cfg.plan, &mut cfg.reason, &mut cfg.deep] {
        slot.1.model = model.into();
    }
    Arc::get_mut(&mut h.s.ctx).unwrap().llm = Some(Arc::new(LlmRouter::new(cfg, None, llm, false)));
    h
}

#[tokio::test(start_paused = true)]
async fn compact_reconsiders_a_first_write_then_uses_the_new_blank_body() {
    for model in ["qwen3.5:2b-q4_K_M", "qwen3.5:4b"] {
        check_document_review(model).await;
    }
}

/// Supply the app decision required by the 4B schema for these scripted responses.
fn in_app(app: &'static str, turns: Vec<Turn>) -> Vec<Turn> {
    turns
        .into_iter()
        .map(|reply| -> Turn {
            Box::new(move |seen| {
                let mut plan: serde_json::Value = serde_json::from_str(&reply(seen)).unwrap();
                plan["action_app"] = json!(app);
                plan.to_string()
            })
        })
        .collect()
}

async fn check_document_review(model: &str) {
    let mut turns = vec![
        append_list(Some("Note")),
        says(json!({"action_kind":"create_new_document",
                    "actions":[{"do":"menu","path":["File","New Note"]}]})),
        append_list(Some("Note")),
        says(turn("Done", vec![], true)),
    ];
    let llm = ScriptLlm::new(if model == "qwen3.5:4b" {
        in_app("Notes", turns)
    } else {
        turns.insert(0, work_here());
        turns
    });
    let h = local_preset_harness(llm.clone(), model);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Make a list"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(typed_texts(&h.s.fake), [LIST_TEXT]);
    assert_eq!(
        h.s.fake.snapshot_of(NOTES).unwrap().elements[1]
            .value
            .as_deref(),
        Some(LIST_TEXT)
    );
    let start = usize::from(model == "qwen3.5:2b-q4_K_M");
    let reqs = &llm.requests()[start..];
    assert_eq!(reqs.len(), 4);
    assert_eq!(llm.seen(start), llm.seen(start + 1));
    assert!(llm.seen(start).contains("<fields>"));
    assert_eq!(
        llm.seen(start).contains("Decide action_app first"),
        model == "qwen3.5:4b"
    );
    assert_eq!(reqs[1].1.messages.len(), 1);
    assert_ne!(reqs[0].1.system, wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT);
    let schema = reqs[1].1.json_schema.as_ref().unwrap();
    assert_eq!(schema["required"][0], "action_kind");
    assert_eq!(
        schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .next()
            .unwrap(),
        if model == "qwen3.5:4b" {
            "action_app"
        } else {
            "action_kind"
        }
    );
    assert_eq!(schema["properties"]["actions"]["maxItems"], 1);
    let blank = llm.seen(start + 2);
    assert!(blank.contains(&format!("Its number is {}.", n_of(&blank, "Note"))));
    assert!(!llm.seen(start + 3).contains("body is empty"));
    // Only the first 2B observation was constrained to work in this window.
    // The document-review schema must not carry into the new blank note.
    let mut normal = reqs[2].1.json_schema.clone().unwrap();
    if model == "qwen3.5:2b-q4_K_M" {
        normal["properties"]["actions"]["items"]["anyOf"]
            .as_array_mut()
            .unwrap()
            .retain(|k| k["properties"]["do"]["enum"] != json!(["open"]));
    }
    assert_eq!(reqs[0].1.json_schema.as_ref(), Some(&normal));
}

#[tokio::test(start_paused = true)]
async fn compact_only_accepts_an_existing_document_write_confirmed_as_an_edit() {
    for kind in [
        "edit_current_document",
        "create_new_document",
        "answer_question",
    ] {
        let llm = ScriptLlm::new(vec![
            work_here(),
            append_list(Some("Note")),
            Box::new(move |seen| {
                json!({"action_kind":kind, "actions":[
                    {"do":"type", "n":n_of(seen, "Note"), "text": LIST_TEXT}
                ]})
                .to_string()
            }),
            says(turn("Done", vec![], true)),
        ]);
        let h = compact_harness(llm.clone());
        drive(
            &h.s.ctx,
            &notes_win(),
            &goal("append the list here"),
            h.host.as_ref(),
        )
        .await;
        let expected = if kind == "edit_current_document" {
            vec![LIST_TEXT]
        } else {
            vec![]
        };
        assert_eq!(typed_texts(&h.s.fake), expected, "{kind}");
    }
}

#[tokio::test(start_paused = true)]
async fn compact_review_cannot_drop_prerequisites_or_claim_an_unmade_edit() {
    for answer in [
        json!({"action_kind":"edit_current_document",
               "actions":[{"do":"type","text":LIST_TEXT}]}),
        json!({"action_kind":"create_new_document","actions":[],"done":true,"answer":"Done"}),
        json!({"action_kind":"create_new_document",
               "actions":[{"do":"menu","path":["File","New Window"]}]}),
        json!({"action_kind":"create_new_document","actions":[
            {"do":"menu","path":["File","New Note"]},{"do":"type","text":LIST_TEXT}]}),
    ] {
        let llm = ScriptLlm::new(vec![
            work_here(),
            says(json!({"actions":[{"do":"menu","path":["File","New Note"]},
                                   {"do":"type","text":LIST_TEXT}]})),
            says(answer.clone()),
            says(turn("Done", vec![], true)),
        ]);
        let h = compact_harness(llm.clone());
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("make a list"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.actions, 0, "{answer}");
        assert!(matches!(out.end, DriveEnd::Stopped(_)), "{answer}");
        assert_eq!(llm.requests().len(), 3);
        assert!(
            llm.requests()[2].1.json_schema.as_ref().unwrap()["properties"]["action_kind"]
                .is_object()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn compact_a_search_box_does_not_disable_the_document_check() {
    for (focused, explicit) in [(true, false), (false, true), (false, false)] {
        let write: Turn = if !focused && !explicit {
            Box::new(|seen| {
                json!({"actions":[
                    {"do":"click","n":n_of(seen, "Note")}, {"do":"type","text":LIST_TEXT}
                ]})
                .to_string()
            })
        } else {
            append_list(explicit.then_some("Note"))
        };
        let llm = ScriptLlm::new(vec![
            work_here(),
            write,
            says(json!({"action_kind":"edit_current_document",
                        "actions":[{"do":"set","n":2,"text":"different text"}]})),
            says(turn("Done", vec![], true)),
        ]);
        let h = compact_harness(llm.clone());
        let mut snap = notes();
        snap.elements[1].focused = focused;
        snap.elements
            .push(el(2, "AXSearchField", "Search", r(10.0, 10.0)));
        h.s.fake.add_window(snap);
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("make a list"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.actions, 0);
        assert_eq!(llm.requests().len(), 3);
        assert!(
            llm.requests()[2].1.json_schema.as_ref().unwrap()["properties"]["action_kind"]
                .is_object()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn local_planner_guidance_and_action_limit_only_apply_to_tested_presets() {
    use wingsuit_pilot::drive::{LOCAL_DRIVE_PROMPT, LOCAL_MAX_BATCH};
    for (model, guided, limit) in [
        ("qwen3.5:4b", true, 1),
        ("qwen3.5:2b-q4_K_M", true, 1),
        ("qwen3.5:9b", false, LOCAL_MAX_BATCH),
        ("qwen3.5:4b-custom", false, LOCAL_MAX_BATCH),
    ] {
        let mut turns = vec![says(answer_turn("It has 16 GB."))];
        if guided {
            turns.insert(0, says(json!({"intent":"other"})));
        }
        let llm = ScriptLlm::new(turns);
        let mut h = local_preset_harness(llm.clone(), model);
        Arc::get_mut(&mut h.s.ctx).unwrap().facts = Some(test_mac());
        let mut empty = notes();
        empty.elements.clear();
        h.s.fake.add_window(empty);
        drive(
            &h.s.ctx,
            &notes_win(),
            &goal("How much RAM?"),
            h.host.as_ref(),
        )
        .await;
        let requests = llm.requests();
        let start = usize::from(guided);
        assert_eq!(requests.len(), 1 + start, "{model}");
        let req = &requests[start].1;
        assert_eq!(req.system != LOCAL_DRIVE_PROMPT, guided, "{model}");
        assert_eq!(
            llm.seen(start).ends_with("<goal>How much RAM?</goal>"),
            guided,
            "{model}"
        );
        assert_eq!(
            llm.seen(start).contains("Insufficient memory for 9B"),
            guided,
            "{model}"
        );
        let actions = &req.json_schema.as_ref().unwrap()["properties"]["actions"];
        assert_eq!(actions["maxItems"], limit, "{model}");
        let schema = req.json_schema.as_ref().unwrap();
        let name_app = model == "qwen3.5:4b";
        assert_eq!(schema["properties"].get("action_app").is_some(), name_app);
        if name_app {
            assert_eq!(schema["required"][0], "action_app");
            assert_eq!(
                schema["properties"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .next()
                    .unwrap(),
                "action_app"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_update_can_resolve_a_verified_control_then_observe_its_result() {
    for (update, choice) in [
        (
            "Wait, stay here. Click Flag instead.",
            json!({"button":"Flag"}),
        ),
        (
            "Stay here. Choose New Note from File.",
            json!({"command":"New Note"}),
        ),
    ] {
        let (app, win) = if choice.get("button").is_some() {
            ("Mail", mail_win())
        } else {
            ("Notes", notes_win())
        };
        let mut reply = choice.clone();
        reply["intent"] = json!("use_controls");
        reply["action_app"] = json!(app);
        reply["risk"] = json!("none");
        let llm = ScriptLlm::new(vec![says(reply), says(answer_turn("Done."))]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let request = goal("Open Calendar.").adding(&[update.into()]);
        let out = drive(&h.s.ctx, &win, &request, h.host.as_ref()).await;
        assert_eq!(out.actions, 1, "{update}");
        assert_eq!(out.win.win, win.win);
        let requests = llm.requests();
        assert_eq!(requests.len(), 2, "{update}");
        let control = &requests[0].1.json_schema.as_ref().unwrap()["anyOf"][0];
        assert_eq!(control["required"][1], "action_app");
        assert_eq!(control["required"][3], "risk");
        assert!(!llm.seen(0).contains("<elements>"));
        assert!(llm.seen(1).contains("<history>"));
        assert!(
            llm.seen(1).contains("control was used successfully"),
            "{update}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_rechecks_a_replacement_menu_even_after_a_fallback() {
    let llm = ScriptLlm::new(vec![
        says(json!({"intent":"use_controls","action_app":"Notes","command":"","risk":"none"})),
        says(json!({"action_app":"Notes","actions":[{"do":"menu","path":["File","New Note"]}]})),
        says(json!({"action_app":"Mail","actions":[{"do":"open","app":"Mail","front":false}]})),
        says(answer_turn("Done.")),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let request = goal("Open Mail.").adding(&["Stay here. Choose New Note from File.".into()]);
    let out = drive(&h.s.ctx, &notes_win(), &request, h.host.as_ref()).await;
    assert_eq!(out.win.win, NOTES);
    assert_eq!(out.actions, 1);
    assert!(llm.seen(2).contains("control was used successfully"));
    assert_eq!(llm.requests()[3].1.messages.len(), 3);
}

#[tokio::test(start_paused = true)]
async fn four_b_rejects_unconfirmed_controls_and_keeps_the_switch_canceled() {
    let choice = json!({"intent":"use_controls","action_app":"Mail","button":"Flag","risk":"none"});
    for (key, value) in [
        ("action_app", json!("Notes")),
        ("button", json!("Save")),
        ("risk", json!("other")),
        ("actions", json!([])),
        ("button", json!("")),
    ] {
        let mut invalid = choice.clone();
        invalid[key] = value;
        let llm = ScriptLlm::new(vec![says(invalid), says(answer_turn("No change."))]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let request = goal("Open Notes.").adding(&["Stay here and click Flag instead.".into()]);
        let out = drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
        assert_eq!(out.actions, 0);
        let requests = llm.requests();
        let schema = requests[1].1.json_schema.as_ref().unwrap();
        assert!(
            !schema["properties"]["actions"]["items"]["anyOf"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["properties"]["do"]["enum"] == json!(["open"])),
            "{key}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_polite_launch_requires_the_requested_follow_up_after_the_app() {
    let mut valid = switch_to("Notes");
    valid["action_app"] = json!("Notes");
    valid["purpose"] = json!("read my list");
    for (key, value) in [
        ("purpose", json!("read my list")),
        ("purpose", json!("invent a list")),
        ("purpose", json!("open Notes")),
        ("purpose", json!("")),
        ("action_app", json!("Mail")),
        ("unexpected", json!(true)),
        ("front", json!(true)),
    ] {
        let mut choice = valid.clone();
        if key == "front" {
            choice["actions"][0]["front"] = value;
        } else {
            choice[key] = value;
        }
        let llm = ScriptLlm::new(vec![says(choice.clone()), says(answer_turn("List."))]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let out = drive(
            &h.s.ctx,
            &mail_win(),
            &goal("Could you open Notes and read my list?"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(llm.requests().len(), 2);
        assert_eq!(out.actions, usize::from(choice == valid), "{choice}");
        assert!(llm.seen(1).contains(if choice == valid {
            "App: Notes"
        } else {
            "App: Mail"
        }));
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_a_copied_suffix_alone_cannot_turn_advice_or_a_condition_into_a_launch() {
    for (goal_text, purpose) in [
        ("How do I open Notes and read my list?", "read my list"),
        (
            "Could you explain how to open Notes and read my list?",
            "read my list",
        ),
        ("Could you open Notes after I approve?", "after I approve"),
        (
            "Could you avoid opening Notes and read my list?",
            "read my list",
        ),
    ] {
        let mut proposed = switch_to("Notes");
        proposed["action_app"] = json!("Notes");
        proposed["purpose"] = json!(purpose);
        let llm = ScriptLlm::new(vec![says(proposed), says(answer_turn("No changes."))]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let out = drive(&h.s.ctx, &mail_win(), &goal(goal_text), h.host.as_ref()).await;
        assert_eq!(out.actions, 0, "{goal_text}");
        assert!(llm.seen(1).contains("App: Mail"));
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_distinguishes_a_quoted_button_from_a_field_value_and_an_app() {
    for (request, intent) in [
        (
            r#"Open the "Notes" app before editing Subject."#,
            "switch_app",
        ),
        (
            r#"Click the "Notes" button next to Subject."#,
            "use_controls",
        ),
        (r#"Type "Notes" into Subject."#, "type_text"),
    ] {
        let first = match intent {
            "switch_app" => says(json!({"intent":intent,"action_app":"Notes",
                "actions":[{"do":"open","app":"Notes","front":false}]})),
            "use_controls" => {
                says(json!({"intent":intent,"action_app":"Mail","button":"Notes","risk":"none"}))
            }
            _ => Box::new(move |seen: &str| {
                json!({"intent":intent,"action_app":"Mail","n":n_of(seen,"Subject"),"text":"Notes"})
                    .to_string()
            }) as Turn,
        };
        let next = if intent == "type_text" {
            says(json!({"remaining":"nothing"}))
        } else {
            says(answer_turn("Checked."))
        };
        let llm = ScriptLlm::new(vec![first, next]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let mut draft = mail();
        draft.elements[4].value = Some(String::new());
        draft.elements.push(el(6, "AXButton", "Notes", r(90., 40.)));
        h.s.fake.add_window(draft);
        let out = drive(&h.s.ctx, &mail_win(), &goal(request), h.host.as_ref()).await;
        assert_eq!(out.actions, 1, "{intent}");
        assert_eq!(llm.requests().len(), 2, "{intent}");
        if intent == "use_controls" {
            assert!(llm.seen(1).contains("control was used successfully"));
        }
        assert!(llm.seen(0).contains("Button: \"Notes\""));
        assert_eq!(
            out.win.win,
            if intent == "switch_app" { NOTES } else { MAIL }
        );
        assert_eq!(
            clicks(&h.s.fake).len(),
            usize::from(intent == "use_controls")
        );
        assert_eq!(
            typed_texts(&h.s.fake).len(),
            usize::from(intent == "type_text")
        );
        assert!(llm.seen(1).contains(if intent == "type_text" {
            "Current app:"
        } else {
            "<history>"
        }));
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_quoted_button_preserves_the_requested_next_step() {
    let llm = ScriptLlm::new(vec![
        says(json!({"intent":"use_controls","action_app":"Mail","button":"Flag","risk":"none"})),
        says(json!({"action_app":"Notes","actions":[{"do":"open","app":"Notes","front":false}]})),
        says(answer_turn("Done.")),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let mut draft = mail();
    draft.elements[4].value = Some(String::new());
    h.s.fake.add_window(draft);
    let request = goal(r#"Click "Flag" next to Subject, then open Notes."#);
    let out = drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
    assert_eq!(clicks(&h.s.fake).len(), 1);
    assert!(llm.seen(1).contains("<history>"));
    assert_eq!(out.actions, 2);
    assert_eq!(out.win.win, NOTES);
}

#[tokio::test(start_paused = true)]
async fn four_b_only_accepts_the_verified_button_in_the_same_clause() {
    let click = json!({"intent":"use_controls","action_app":"Mail","button":"Notes","risk":"none"});
    for (key, value) in [
        ("button", "Save"),
        ("action_app", "Notes"),
        ("risk", "other"),
        ("extra", "unexpected"),
        ("separate", ""),
    ] {
        let mut proposed = click.clone();
        let request = if key == "separate" {
            r#"Without clicking "Notes", enter a subject."#
        } else {
            proposed[key] = json!(value);
            r#"Click "Notes" next to Subject."#
        };
        let llm = ScriptLlm::new(vec![says(proposed), says(answer_turn("Please clarify."))]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let mut draft = mail();
        draft.elements[4].value = Some(String::new());
        draft.elements.push(el(6, "AXButton", "Notes", r(90., 40.)));
        h.s.fake.add_window(draft);
        let out = drive(&h.s.ctx, &mail_win(), &goal(request), h.host.as_ref()).await;
        assert_eq!(out.actions, 0, "{key}");
        let requests = llm.requests();
        assert_eq!(requests.len(), 2);
        let actions = &requests[1].1.json_schema.as_ref().unwrap()["properties"]["actions"];
        if key == "separate" {
            assert_eq!(actions, &json!({"const":[]}));
        } else {
            assert!(!actions.to_string().contains("\"open\""));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_quoted_question_only_accepts_an_exact_visible_number() {
    for (choice, calls) in [
        (json!({"intent":"answer","answer":"27"}), 1),
        (json!({"intent":"answer","answer":"2"}), 2),
        (
            json!({"intent":"answer","answer":"27","actions":[{"do":"click","n":1}]}),
            2,
        ),
        (switch_to("Notes"), 2),
    ] {
        let llm = ScriptLlm::new(vec![says(choice), says(answer_turn("27"))]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let mut draft = mail();
        draft.elements[4].value = Some(String::new());
        draft
            .elements
            .push(el(6, "AXStaticText", "Available seats: 27", r(50., 180.)));
        h.s.fake.add_window(draft);
        let request = goal(
            r#"Without typing "Evening" in Subject, how many seats are available? Only the number."#,
        );
        let out = drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
        assert_eq!(out.actions, 0);
        assert_eq!(
            out.end,
            DriveEnd::Done {
                answer: Some("27".into())
            }
        );
        assert!(llm.seen(0).contains("Available seats: 27"));
        assert_eq!(llm.requests().len(), calls);
        if calls == 2 {
            assert_eq!(
                llm.requests()[1].1.json_schema.as_ref().unwrap()["properties"]["actions"],
                json!({"const":[]})
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_reading_a_number_does_not_supersede_an_earlier_edit() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen| {
            json!({"intent":"type_text","action_app":"Mail","n":n_of(seen,"Subject"),"text":"Trip"})
                .to_string()
        }),
        says(json!({"remaining":"answer"})),
        says(answer_turn("27")),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let mut draft = mail();
    draft.elements[4].value = Some(String::new());
    draft
        .elements
        .push(el(6, "AXStaticText", "Available seats: 27", r(50., 180.)));
    h.s.fake.add_window(draft);
    let request = goal(r#"Type "Trip" in Subject. How many seats are available? Just the number."#);
    let out = drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
    assert_eq!(typed_texts(&h.s.fake), ["Trip"]);
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("27".into())
        }
    );
}

#[tokio::test(start_paused = true)]
async fn four_b_question_check_rejects_a_switch_without_a_follow_up() {
    for decision in [json!({"intent":"explain"}), switch_to("Notes")] {
        let llm = ScriptLlm::new(vec![
            says(decision.clone()),
            says(answer_turn("Use Spotlight to open Notes.")),
        ]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let out = drive(
            &h.s.ctx,
            &mail_win(),
            &goal("How do I open Notes?"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.actions, 0);
        let requests = llm.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0].1.json_schema.as_ref().unwrap()["anyOf"][1]["required"],
            json!(["intent", "action_app", "actions", "purpose"])
        );
        let full = requests[1].1.json_schema.as_ref().unwrap();
        assert_eq!(full["required"][0], "action_app");
        assert_eq!(
            full["properties"]["actions"] == json!({"const":[]}),
            decision["intent"] == "explain"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_repeats_only_the_latest_update_when_choosing_an_app() {
    let llm = ScriptLlm::new(vec![work_here(), says(answer_turn("Lunch"))]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let request = goal("Open Clock").adding(&["Stay here. Read the subject.".to_string()]);
    drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
    assert_eq!(
        llm.seen(0),
        "Original: Open Clock\nUpdate: Stay here. Read the subject."
    );
    let seen = llm.seen(1);
    assert!(seen.contains("<goal>Open Clock\nThey added: Stay here. Read the subject.</goal>"));
    assert_eq!(seen.matches("Open Clock").count(), 1);
    assert!(seen.ends_with("<goal>Stay here. Read the subject.</goal>"));
    let schema = llm.requests()[1].1.json_schema.clone().unwrap();
    assert!(
        !schema["properties"]["actions"]["items"]["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["properties"]["do"]["enum"] == json!(["open"]))
    );
}

#[tokio::test(start_paused = true)]
async fn four_b_can_preserve_a_destination_or_switch_after_steering() {
    for original in [true, false] {
        let mut choice = updated_switch("Notes", if original { "original" } else { "latest" });
        choice["action_app"] = json!("Notes");
        let mut turns = vec![says(choice), says(answer_turn("Old note"))];
        if !original {
            turns.insert(
                0,
                says(json!({"action_app":"Mail","actions":[{"do":"wait"}]})),
            );
        }
        let llm = ScriptLlm::new(turns);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let out = if original {
            let request = goal("Open Notes.").adding(&["Leave the folders alone.".into()]);
            drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await
        } else {
            let host = adding_before_second_look("Open Notes instead.");
            drive(&h.s.ctx, &mail_win(), &goal("Wait here."), &host).await
        };
        assert_eq!(out.win.win, NOTES);
        assert_eq!(out.actions, if original { 1 } else { 2 });
        let i = usize::from(!original);
        assert!(llm.seen(i).contains("Update: "));
        assert!(!llm.seen(i).contains("<elements>"));
        assert!(llm.seen(i + 1).contains("The app switch succeeded"));
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_switch_check_requires_a_matching_background_launch_and_source() {
    let mut valid = updated_switch("Notes", "original");
    valid["action_app"] = json!("Notes");
    for (key, value) in [
        ("source", json!("latest")),
        ("action_app", json!("Mail")),
        ("action_app", json!(null)),
        ("actions", json!([{"do":"open","app":"Notes","front":true}])),
        ("actions", json!([{"do":"click","n":1}])),
        ("unexpected", json!(true)),
    ] {
        let mut bad = valid.clone();
        bad[key] = value;
        let llm = ScriptLlm::new(vec![says(bad), says(answer_turn("Read."))]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let request = goal("Open Notes.").adding(&["Leave folders alone.".into()]);
        let out = drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
        assert_eq!(out.actions, 0);
        assert!(llm.seen(1).contains("<elements>"));
    }
}

#[tokio::test(start_paused = true)]
async fn two_b_checks_corrected_text_without_relaunching_or_losing_the_original_value() {
    let llm = ScriptLlm::new(vec![
        says(json!({"intent":"type_text"})),
        says(answer_turn("Read.")),
    ]);
    let h = compact_harness(llm.clone());
    let request = goal(r#"Put "Blue" in Subject."#).adding(&["Use Body instead.".into()]);
    drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
    assert!(llm.seen(1).contains("final destination"));
    assert!(
        llm.seen(1)
            .ends_with(&format!("<goal>{}</goal>", request.text))
    );
    let requests = llm.requests();
    let schema = requests[0].1.json_schema.as_ref().unwrap();
    assert_eq!(
        schema["anyOf"][1]["properties"]["actions"]["items"]["properties"]["front"],
        json!({"const":false})
    );
}

#[tokio::test(start_paused = true)]
async fn two_b_does_not_give_a_button_the_number_of_a_read_only_scroll_area() {
    let llm = ScriptLlm::new(vec![work_here(), says(answer_turn("Read."))]);
    let h = compact_harness(llm.clone());
    let mut snap = notes();
    snap.elements.truncate(1);
    snap.elements
        .push(el(1, "AXScrollArea", "Article", r(10., 80.)));
    h.s.fake.add_window(snap);
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Scroll down."),
        h.host.as_ref(),
    )
    .await;
    let requests = llm.requests();
    let schema = requests[1].1.json_schema.as_ref().unwrap();
    let variants = schema["properties"]["actions"]["items"]["anyOf"]
        .as_array()
        .unwrap();
    let scroll: Vec<_> = variants
        .iter()
        .map(|v| &v["properties"])
        .filter(|p| {
            p["do"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("scroll_down"))
        })
        .collect();
    assert_eq!(scroll.len(), 1);
    assert!(scroll[0].get("n").is_none());
}

#[tokio::test(start_paused = true)]
async fn two_b_keeps_no_action_available_for_negative_and_conditional_requests() {
    for (request, intent, hint) in [
        (
            "Don't open Notes. Leave everything alone.",
            "other",
            "actions []",
        ),
        (
            r#"After approval, type "Blue" in Subject."#,
            "prerequisite",
            "approval is missing",
        ),
    ] {
        let llm = ScriptLlm::new(vec![
            says(json!({"intent":intent})),
            says(answer_turn("No change.")),
        ]);
        let h = compact_harness(llm.clone());
        let mut draft = mail();
        draft.elements[4].value = Some(String::new());
        h.s.fake.add_window(draft);
        let out = drive(&h.s.ctx, &mail_win(), &goal(request), h.host.as_ref()).await;
        assert_eq!(out.actions, 0);
        let seen = llm.seen(1);
        assert!(seen.rsplit_once("listed above.").unwrap().1.contains(hint));
    }
}

#[tokio::test(start_paused = true)]
async fn compact_cannot_act_while_waiting_for_field_approval() {
    for model in ["qwen3.5:2b-q4_K_M", "qwen3.5:4b"] {
        check_pending_approval(model).await;
    }
}

async fn check_pending_approval(model: &str) {
    let llm = ScriptLlm::new(vec![
        says(json!({"intent":"prerequisite"})),
        Box::new(|seen| {
            json!({"action_app":"Mail","actions":[{"do":"click","n":n_of(seen, "Flag")}]})
                .to_string()
        }),
        says(answer_turn("I will wait for approval.")),
    ]);
    let h = local_preset_harness(llm.clone(), model);
    let mut draft = mail();
    draft.elements[4].value = Some(String::new());
    h.s.fake.add_window(draft);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal(r#"After approval, type "Blue" in Subject."#),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 0);
    assert!(clicks(&h.s.fake).is_empty());
    let requests = llm.requests();
    assert_eq!(
        requests[1].1.json_schema.as_ref().unwrap()["properties"]["actions"],
        json!({"const":[]})
    );
    assert_eq!(requests[2].1.messages.len(), 3);
}

#[tokio::test(start_paused = true)]
async fn two_b_offers_only_visible_scroll_targets_and_menu_paths() {
    let llm = ScriptLlm::new(vec![work_here(), says(answer_turn("Read."))]);
    let h = compact_harness(llm.clone());
    let mut snap = notes();
    snap.elements.truncate(1);
    snap.elements
        .push(el(1, "AXTextArea", "Transcript", r(10., 80.)));
    snap.elements
        .push(el(2, "AXTextArea", "Comments", r(20., 120.)));
    h.s.fake.add_window(snap);
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Scroll the comments."),
        h.host.as_ref(),
    )
    .await;
    let seen = llm.seen(1);
    let requests = llm.requests();
    let schema = requests[1].1.json_schema.as_ref().unwrap();
    let variants = schema["properties"]["actions"]["items"]["anyOf"]
        .as_array()
        .unwrap();
    let mut scrolls = vec![];
    for v in variants {
        let props = &v["properties"];
        let verbs = props["do"]["enum"].as_array().unwrap();
        if verbs.contains(&json!("scroll_up")) && props.get("n").is_some() {
            scrolls.push(props["n"]["enum"].clone());
        }
        if verbs.contains(&json!("click")) {
            assert!(props["n"].get("enum").is_none());
        }
        if verbs.contains(&json!("menu")) {
            assert_eq!(props["path"]["enum"], json!([["File", "New Note"]]));
        }
    }
    let mut expected = [n_of(&seen, "Transcript"), n_of(&seen, "Comments")];
    expected.sort();
    assert_eq!(scrolls, vec![json!(expected)]);
}

#[tokio::test(start_paused = true)]
async fn two_b_uses_the_destination_menu_without_reopening_the_app() {
    let llm = ScriptLlm::new(vec![
        says(json!({"intent":"switch_app","app":"Notes"})),
        says(switch_to("Notes")),
        says(answer_turn("Read.")),
    ]);
    let h = compact_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("Switch to Notes and use its File menu."),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 1);
    let seen = llm.seen(1);
    assert!(seen.contains("The app switch succeeded"));
    assert!(seen.contains("use the listed menu path"));
    let requests = llm.requests();
    let schema = requests[1].1.json_schema.as_ref().unwrap();
    assert!(
        !schema["properties"]["actions"]["items"]["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["properties"]["do"]["enum"] == json!(["open"]))
    );
    assert_eq!(requests[2].1.messages.len(), 3);
}

#[tokio::test(start_paused = true)]
async fn four_b_uses_a_named_menu_after_a_switch_without_reopening_the_app() {
    let llm = ScriptLlm::new(vec![
        says(json!({"action_app":"Notes","actions":[{"do":"open","app":"Notes","front":false}]})),
        says(answer_turn("Read.")),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("Switch to Notes and use its File menu."),
        h.host.as_ref(),
    )
    .await;
    let seen = llm.seen(1);
    assert!(seen.contains("The app switch succeeded"));
    assert!(seen.contains("exact path from <menus>"));
    assert!(seen.contains("Decide action_app first"));
}

#[tokio::test(start_paused = true)]
async fn compact_checks_the_replacement_click_without_reviving_a_canceled_launch() {
    for model in ["qwen3.5:4b", "qwen3.5:2b-q4_K_M"] {
        let llm = ScriptLlm::new(vec![
            work_here(),
            Box::new(|seen| {
                json!({"action_app":"Mail","actions":[{"do":"click","n":n_of(seen,"Flag")}]})
                    .to_string()
            }),
            says(json!({"actions":[{"do":"open","app":"Notes","front":false}]})),
            says(answer_turn("Done.")),
        ]);
        let h = local_preset_harness(llm.clone(), model);
        let request = goal("Open Notes.").adding(&["Stay here and click Flag instead.".into()]);
        let out = drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
        assert_eq!(out.win.win, MAIL);
        assert_eq!(out.actions, 1);
        assert!(llm.seen(2).contains("control was used successfully"));
        assert_eq!(llm.requests()[3].1.messages.len(), 3);
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_keeps_the_full_window_for_an_update_to_quoted_text() {
    let llm = ScriptLlm::new(vec![says(answer_turn("No change"))]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let mut draft = mail();
    draft.elements[4].value = Some(String::new());
    h.s.fake.add_window(draft);
    let request = goal(r#"Put "Friday" in the body."#).adding(&["Use Subject instead.".into()]);
    drive(&h.s.ctx, &mail_win(), &request, h.host.as_ref()).await;
    let seen = llm.seen(0);
    assert!(seen.contains("App: Mail"));
    assert!(seen.contains("keep the exact text from the original request"));
    assert!(seen.ends_with("<goal>Use Subject instead.</goal>"));
}

#[tokio::test(start_paused = true)]
async fn compact_planners_skip_the_app_check_for_long_requests() {
    for model in ["qwen3.5:2b-q4_K_M", "qwen3.5:4b"] {
        let llm = ScriptLlm::new(vec![says(answer_turn("Read."))]);
        let h = local_preset_harness(llm.clone(), model);
        let mut empty = notes();
        empty.elements.clear();
        h.s.fake.add_window(empty);
        let long = "Read this. ".repeat(100);
        drive(&h.s.ctx, &notes_win(), &goal(&long), h.host.as_ref()).await;
        assert_eq!(llm.requests().len(), 1);
        assert_eq!(llm.seen(0).matches(&long).count(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn planner_hints_follow_the_local_model_on_escalation() {
    use wingsuit_llm::router::{LlmConfig, LlmRouter};
    use wingsuit_pilot::drive::LOCAL_MAX_BATCH;
    for (plan, reason) in [("qwen3.5:4b", "qwen3.5:9b"), ("qwen3.5:9b", "qwen3.5:4b")] {
        let llm = ScriptLlm::new(in_app("Ledger", fail_then_settle("Item 150")));
        let (mut h, _, win) = ledger_harness(llm.clone(), false);
        let mut cfg = LlmConfig::default();
        cfg.plan.1.model = plan.into();
        cfg.reason.1.model = reason.into();
        let ctx = Arc::get_mut(&mut h.s.ctx).unwrap();
        ctx.facts = Some(test_mac());
        ctx.llm = Some(Arc::new(LlmRouter::new(cfg, None, llm.clone(), false)));
        drive(&h.s.ctx, &win, &goal("settle the account"), h.host.as_ref()).await;
        let requests = llm.requests();
        assert_eq!(requests[1].0, reason);
        assert_eq!(
            llm.seen(1).contains("Insufficient memory for 9B"),
            reason == "qwen3.5:4b"
        );
        let limit = if reason == "qwen3.5:4b" {
            1
        } else {
            LOCAL_MAX_BATCH
        };
        assert_eq!(
            requests[1].1.json_schema.as_ref().unwrap()["properties"]["actions"]["maxItems"],
            limit
        );
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_replans_when_it_names_another_app_but_clicks_here() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen| {
            json!({"action_app":"Notes","actions":[
                {"do":"click","n":n_of(seen, "Save")}
            ]})
            .to_string()
        }),
        says(json!({"action_app":"Notes","actions":[{"do":"open","app":"Notes","front":false}]})),
        says(answer_turn("Old note")),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("Read my note in Notes"),
        h.host.as_ref(),
    )
    .await;
    assert!(clicks(&h.s.fake).is_empty());
    assert_eq!(out.win.win, NOTES);
    assert_eq!(out.actions, 1);
    let requests = llm.requests();
    let variants = &requests[0].1.json_schema.as_ref().unwrap()["anyOf"];
    assert_eq!(
        variants[0]["required"],
        json!(["action_app", "actions", "risky", "placement"])
    );
    let actions = &variants[0]["properties"]["actions"];
    assert_eq!(actions["minItems"], 1);
    assert_eq!(actions["maxItems"], 1);
    assert_eq!(variants[1]["properties"]["actions"], json!({"const":[]}));
    let retry = requests[1].1.json_schema.as_ref().unwrap();
    for key in ["ask", "answer", "show", "risky"] {
        assert_eq!(variants[1]["properties"][key], retry["properties"][key]);
        assert!(retry["properties"].get(key).is_some());
    }
    assert_eq!(retry["properties"]["actions"]["maxItems"], 1);
    assert_eq!(llm.requests()[1].1.messages.len(), 3);
    assert!(llm.seen(2).contains("App: Notes"));
    assert!(llm.seen(2).contains("The app switch succeeded"));
    assert!(!llm.seen(2).contains("Decide action_app first"));
}

#[tokio::test(start_paused = true)]
async fn four_b_can_still_choose_a_named_document_in_the_same_app() {
    let llm = ScriptLlm::new(vec![
        says(json!({"action_app":"Notes", "actions":[
            {"do":"open", "app":"Notes — \"customer.txt\"", "front":false}
        ]})),
        says(answer_turn("Read.")),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    h.s.fake.add_window(second_note("customer.txt"));
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Read customer.txt in Notes"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.win.win, SECOND);
    assert_eq!(out.actions, 1);
    assert!(opened(&h.s.fake).is_empty());
    assert!(llm.seen(1).contains(r#"window "customer.txt""#));
}

#[tokio::test(start_paused = true)]
async fn four_b_rejects_missing_app_or_a_conflicting_open() {
    for invalid in [
        json!({"actions":[{"do":"open","app":"Notes"}]}),
        json!({"action_app":"Mail","actions":[{"do":"open","app":"Notes"}]}),
        json!({"action_app":null,"actions":[{"do":"click","n":1}]}),
    ] {
        let llm = ScriptLlm::new(vec![
            says(json!({"intent":"other"})),
            says(invalid),
            says(answer_turn("Lunch")),
        ]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let out = drive(
            &h.s.ctx,
            &mail_win(),
            &goal("What is the subject?"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.actions, 0);
        assert_eq!(llm.requests()[2].1.messages.len(), 3);
        assert_eq!(out.win.win, MAIL);
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_field_question_uses_the_advice_check_before_any_write() {
    let llm = ScriptLlm::new(vec![
        says(json!({"intent":"explain"})),
        says(answer_turn("Select Subject and enter the text.")),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let mut draft = mail();
    draft.elements[4].value = Some(String::new());
    h.s.fake.add_window(draft);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal(r#"How do I type "Blue" in Subject?"#),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 0);
    let requests = llm.requests();
    assert_eq!(
        requests[0].1.json_schema.as_ref().unwrap()["required"],
        json!(["intent"])
    );
    assert_eq!(
        requests[1].1.json_schema.as_ref().unwrap()["properties"]["actions"],
        json!({"const":[]})
    );
}

#[tokio::test(start_paused = true)]
async fn four_b_field_confirms_the_app_and_preserves_the_exact_literal() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen| {
            assert!(seen.contains("Current app: Mail\nBlank field:"));
            assert!(!seen.contains("Hi Dana") && !seen.contains("Send"));
            json!({"intent":"type_text","action_app":"Mail","n":n_of(seen,"Subject"),"text":"Zoë’s Notes"})
            .to_string()
        }),
        says(json!({"remaining":"nothing"})),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let mut draft = mail();
    draft.elements[4].value = Some(String::new());
    h.s.fake.add_window(draft);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("Put “Zoë’s Notes” in the subject field."),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 1);
    assert_eq!(out.win.win, MAIL);
    assert_eq!(
        value_of(&h.s.fake, "Subject").as_deref(),
        Some("Zoë’s Notes")
    );
    assert_eq!(value_of(&h.s.fake, "Body").as_deref(), Some("Hi Dana, "));
    assert!(!llm.seen(1).contains("Hi Dana"));
    let requests = llm.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].1.json_schema.as_ref().unwrap()["required"],
        json!(["remaining"])
    );
    let write = &requests[0].1.json_schema.as_ref().unwrap()["anyOf"][0];
    assert_eq!(
        write["required"],
        json!(["intent", "action_app", "n", "text"])
    );
    let props = &write["properties"];
    assert_eq!(
        props.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["intent", "action_app", "n", "text"]
    );
    assert_eq!(props["text"]["enum"], json!(["Zoë’s Notes"]));
}

#[tokio::test(start_paused = true)]
async fn four_b_rechecks_the_window_for_a_new_item_or_an_existing_value() {
    for (request, intent) in [
        (r#"In a new draft type "Plans" in Subject."#, "create"),
        (r#"Replace "Old" in Subject with New."#, "replace"),
    ] {
        let llm = ScriptLlm::new(vec![
            says(json!({"intent":intent})),
            Box::new(move |seen| {
                let n = n_of(seen, "Subject");
                let action = if intent == "create" {
                    json!({"do":"click","n":n})
                } else {
                    json!({"do":"set","n":n,"text":"New"})
                };
                json!({"action_app":"Mail","actions":[action]}).to_string()
            }),
            says(answer_turn("No match.")),
        ]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let mut draft = mail();
        draft.elements[4].value = Some(String::new());
        h.s.fake.add_window(draft);
        let out = drive(&h.s.ctx, &mail_win(), &goal(request), h.host.as_ref()).await;
        assert_eq!(out.actions, 0);
        assert_eq!(llm.requests()[2].1.messages.len(), 3);
        assert!(llm.seen(1).contains("matching current value"));
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_field_can_follow_a_single_successful_click() {
    let llm = ScriptLlm::new(vec![
        says(json!({"intent":"elsewhere"})),
        Box::new(|seen| {
            json!({"action_app":"Mail","actions":[{"do":"click","n":n_of(seen,"Subject")}]})
                .to_string()
        }),
        Box::new(|seen| {
            assert!(seen.contains("Blank field:"));
            json!({"intent":"type_text","action_app":"Mail","n":n_of(seen,"Subject"),"text":"Plans"})
            .to_string()
        }),
        says(json!({"remaining":"nothing"})),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let mut draft = mail();
    draft.elements[4].value = Some(String::new());
    h.s.fake.add_window(draft);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal(r#"Click Subject, then type "Plans" in Subject."#),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 2);
    assert_eq!(value_of(&h.s.fake, "Subject").as_deref(), Some("Plans"));
    assert_eq!(llm.requests().len(), 4);
}

#[tokio::test(start_paused = true)]
async fn four_b_field_can_follow_a_verified_write_to_a_different_field() {
    for first in ["draft.pdf", "final_v2.pdf", "draft.pdf final_v2.pdf"] {
        let mut turns: Vec<Turn> = vec![
            says(json!({"intent":"elsewhere"})),
            Box::new(move |seen| {
                json!({"action_app":"Mail","actions":[{"do":"type","n":n_of(seen,"Find"),"text":first}]}).to_string()
            }),
        ];
        let different = first == "draft.pdf";
        if different {
            turns.push(Box::new(|seen| {
                assert!(seen.contains("Blank field:"));
                assert!(!seen.contains("Replace All"));
                json!({"intent":"type_text","action_app":"Mail","n":n_of(seen,"Replace With"),"text":"final_v2.pdf"})
                .to_string()
            }));
            turns.push(says(json!({"remaining":"nothing"})));
        } else {
            turns.push(says(answer_turn("Checked")));
        }
        let llm = ScriptLlm::new(turns);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let mut form = mail();
        form.elements = vec![
            el(0, "AXTextField", "Replace With", r(10., 10.)),
            el(1, "AXTextField", "Find", r(10., 40.)),
            el(2, "AXButton", "Replace All", r(10., 70.)),
        ];
        form.elements[0].value = Some(String::new());
        form.elements[1].value = Some(String::new());
        form.elements[1].focused = true;
        h.s.fake.add_window(form);
        let request = format!(
            r#"Fill the first box with {first}. In Replace With, type exactly "final_v2.pdf"."#
        );
        let out = drive(&h.s.ctx, &mail_win(), &goal(&request), h.host.as_ref()).await;
        assert_eq!(out.actions, if different { 2 } else { 1 });
        assert_eq!(value_of(&h.s.fake, "Find").as_deref(), Some(first));
        assert_eq!(
            value_of(&h.s.fake, "Replace With").as_deref(),
            Some(if different { "final_v2.pdf" } else { "" })
        );
        assert_eq!(llm.seen(2).contains("Blank field:"), different);
        assert!(clicks(&h.s.fake).is_empty() && set_values(&h.s.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn compact_keeps_both_fields_in_view_for_separate_instructions() {
    for model in ["qwen3.5:4b", "qwen3.5:2b-q4_K_M"] {
        let llm = ScriptLlm::new(vec![
            Box::new(|seen| {
                assert!(seen.contains("Never combine values."));
                assert!(!seen.contains("Blank field:"));
                json!({"action_app":"Renamer","actions":[{"do":"type","n":n_of(seen,"Find"),"text":"draft.pdf"}]}).to_string()
            }),
            Box::new(|seen| {
                assert!(seen.contains("Never combine values."));
                assert!(seen.contains(r#""Find" = "draft.pdf""#));
                json!({"action_app":"Renamer","actions":[{"do":"type","n":n_of(seen,"Replace With"),"text":"final_v2.pdf"}]}).to_string()
            }),
            says(json!({"done":true})),
        ]);
        let h = local_preset_harness(llm, model);
        let form = renamer("");
        let win = form.info.clone();
        h.s.fake.add_window(form);
        let request = r#"First type draft.pdf in Find. Then type "final_v2.pdf" in Replace With."#;
        let out = drive(&h.s.ctx, &win, &goal(request), h.host.as_ref()).await;
        assert_eq!(out.actions, 2);
        assert_eq!(typed_texts(&h.s.fake), ["draft.pdf", "final_v2.pdf"]);
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_field_confirmation_cannot_execute_steps_or_drop_a_question() {
    for check in [
        json!({"remaining":"answer"}),
        json!({"remaining":"nothing","actions":[{"do":"click","n":1}]}),
    ] {
        let llm = ScriptLlm::new(vec![
            Box::new(|seen| {
                json!({"intent":"type_text","action_app":"Mail","n":n_of(seen,"Subject"),"text":"Lunch"})
                .to_string()
            }),
            says(check),
            says(answer_turn("The body begins with Hi Dana.")),
        ]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let mut draft = mail();
        draft.elements[4].value = Some(String::new());
        h.s.fake.add_window(draft);
        let out = drive(
            &h.s.ctx,
            &mail_win(),
            &goal(r#"Put "Lunch" in Subject. Then tell me what the body says."#),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.actions, 1);
        assert!(matches!(out.end, DriveEnd::Done { answer: Some(ref a) } if a.contains("Dana")));
        assert!(!llm.seen(1).contains("Hi Dana"));
        assert!(llm.seen(2).contains("Hi Dana"));
        assert_eq!(llm.requests()[2].1.messages.len(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_field_rechecks_unconfirmed_writes_without_launching_the_text() {
    for corrupt in [
        "missing app",
        "wrong app",
        "changed quote",
        "wrong field",
        "extra action",
    ] {
        let llm = ScriptLlm::new(vec![
            Box::new(move |seen| {
                let n = n_of(seen, "Subject");
                let mut reply =
                    json!({"intent":"type_text","action_app":"Mail","n":n,"text":"Notes"});
                match corrupt {
                    "missing app" => {
                        reply.as_object_mut().unwrap().remove("action_app");
                    }
                    "wrong app" => reply["action_app"] = json!("Notes"),
                    "changed quote" => reply["text"] = json!("notes"),
                    "extra action" => reply["actions"] = json!([{"do":"click","n":1}]),
                    "wrong field" => reply["n"] = json!(n + 1),
                    _ => unreachable!(),
                }
                reply.to_string()
            }),
            says(answer_turn("No change")),
        ]);
        let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
        let mut draft = mail();
        draft.elements[4].value = Some(String::new());
        h.s.fake.add_window(draft);
        let out = drive(
            &h.s.ctx,
            &mail_win(),
            &goal(r#"Type "Notes" in Subject."#),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.actions, 0, "{corrupt}");
        assert!(llm.seen(1).contains("App: Mail"), "{corrupt}");
        let requests = llm.requests();
        assert_eq!(requests[1].1.messages.len(), 1, "{corrupt}");
        let schema = requests[1].1.json_schema.as_ref().unwrap();
        assert_eq!(schema["required"][0], "action_app");
        let can_switch = schema["properties"]["actions"]["items"]["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .any(|kind| kind["properties"]["do"]["enum"] == json!(["open"]));
        assert_eq!(can_switch, matches!(corrupt, "missing app" | "wrong app"));
    }
}

#[tokio::test(start_paused = true)]
async fn four_b_checks_the_result_of_typing_instead_of_switching_to_quoted_text() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen| {
            json!({"action_app":"Mail","actions":[{"do":"type","n":n_of(seen,"Body"),"text":"Open Notes"}]}).to_string()
        }),
        says(answer_turn("Done")),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("Type Open Notes in the body"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 1);
    assert!(llm.seen(1).contains("The typed words are content"));
    assert!(!llm.seen(1).contains("Decide action_app first"));
}

#[tokio::test(start_paused = true)]
async fn four_b_retries_an_oversized_plan_before_any_action_lands() {
    let llm = ScriptLlm::new(vec![
        says(json!({"actions":[{"do":"menu","path":["File","New Note"]},{"do":"wait"}]})),
        says(answer_turn("It says Old note.")),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Read this note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 0);
    assert!(h.menus.pressed.lock().unwrap().is_empty());
    assert_eq!(llm.requests()[1].1.messages.len(), 3);
}

/// Two actions where the 4B planner may take only one, so the turn is rejected.
fn oversized() -> Turn {
    says(json!({"actions":[{"do":"menu","path":["File","New Note"]},{"do":"wait"}]}))
}

/// The recovery rules added only to the one fresh ask.
const RECOVER_PROMPT: &str = include_str!("../src/prompts/drive-compact-recover.md");

/// With no other planner, a failed correction gets one fresh ask from the original window.
#[tokio::test(start_paused = true)]
async fn four_b_alone_asks_once_more_from_the_window_after_a_failed_correction() {
    let llm = ScriptLlm::new(vec![
        oversized(),
        oversized(),
        says(answer_turn("It says Old note.")),
    ]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Read this note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("It says Old note.".into())
        }
    );
    assert_eq!(out.actions, 0);
    assert!(h.menus.pressed.lock().unwrap().is_empty());
    let requests = llm.requests();
    assert_eq!(requests[1].1.messages.len(), 3);
    // The fresh ask drops the rejected answers and names the last problem.
    let fresh = &requests[2].1;
    assert_eq!(fresh.messages.len(), 1);
    assert_eq!(fresh.messages[0].role, Role::User);
    assert!(fresh.system.contains(RECOVER_PROMPT.trim()));
    assert!(!requests[1].1.system.contains(RECOVER_PROMPT.trim()));
    let seen = llm.seen(2);
    assert!(seen.contains("Two answers were rejected"), "{seen}");
    assert!(seen.contains("only one was allowed"), "{seen}");
    assert_eq!(fresh.json_schema, requests[1].1.json_schema);
}

/// A third rejection stops the planner with a safe message.
#[tokio::test(start_paused = true)]
async fn four_b_alone_stops_after_one_fresh_ask_and_runs_nothing() {
    let llm = ScriptLlm::new(vec![oversized(), oversized(), oversized(), oversized()]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Read this note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Stopped("The model gave several actions when only one was allowed.".into())
    );
    assert_eq!(out.actions, 0);
    assert!(h.menus.pressed.lock().unwrap().is_empty());
    assert_eq!(llm.requests().len(), 3);
}

/// A separate reasoning model takes over, so the fresh local ask is never used.
#[tokio::test(start_paused = true)]
async fn four_b_with_a_distinct_reasoning_model_hands_over_without_the_fresh_ask() {
    use wingsuit_llm::router::{LlmConfig, LlmRouter};
    let llm = ScriptLlm::new(vec![
        oversized(),
        oversized(),
        says(answer_turn("It says Old note.")),
    ]);
    let mut h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let mut cfg = LlmConfig::default();
    // Only Think uses a different model in this setup.
    for slot in [&mut cfg.plan, &mut cfg.deep] {
        slot.1.model = "qwen3.5:4b".into();
    }
    cfg.reason.1.model = "qwen3.5:9b".into();
    Arc::get_mut(&mut h.s.ctx).unwrap().llm =
        Some(Arc::new(LlmRouter::new(cfg, None, llm.clone(), false)));
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Read this note"),
        h.host.as_ref(),
    )
    .await;
    let requests = llm.requests();
    assert_eq!(requests[2].0, "qwen3.5:9b");
    assert!(
        requests
            .iter()
            .all(|(_, req)| !req.system.contains(RECOVER_PROMPT.trim()))
    );
}

#[tokio::test(start_paused = true)]
async fn four_b_sees_the_verified_write_before_deciding_whether_to_repeat_it() {
    let write = || -> Turn {
        Box::new(|seen| {
            json!({"action_app":"Notes","action_kind":"edit_current_document",
            "actions":[{"do":"type","n":n_of(seen, "Note"),"text":"."}]})
            .to_string()
        })
    };
    let llm = ScriptLlm::new(vec![write(), write(), says(turn("Done", vec![], true))]);
    let h = local_preset_harness(llm.clone(), "qwen3.5:4b");
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Append exactly one period to the end of this existing note."),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 1);
    assert_eq!(typed_texts(&h.s.fake), ["."]);
    assert!(!llm.seen(1).contains("write was verified"));
    assert!(llm.seen(2).contains("write was verified"));
}

#[tokio::test(start_paused = true)]
async fn compact_only_identifies_a_known_empty_unambiguous_document() {
    for (value, extra, secure, hint) in [
        (Some(""), false, false, true),
        (None, false, false, false),
        (Some(""), true, false, false),
        (Some(""), false, true, false),
    ] {
        let llm = ScriptLlm::new(vec![work_here(), says(answer_turn("Checked."))]);
        let h = compact_harness(llm.clone());
        let mut snap = notes();
        snap.elements[1].value = value.map(str::to_owned);
        snap.elements[1].secure = secure;
        if extra {
            snap.elements
                .push(el(2, "AXTextField", "Title", r(10.0, 10.0)));
        }
        h.s.fake.add_window(snap);
        drive(
            &h.s.ctx,
            &notes_win(),
            &goal("Is this blank?"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(llm.seen(1).contains("document body is empty"), hint);
        assert_eq!(llm.requests().len(), 2);
    }
}

/// The local planner appended the same list for 40 turns. Every write changed the screen,
/// so the usual check for a repeated action on an unchanged screen never fired.
#[tokio::test(start_paused = true)]
async fn a_local_document_append_stops_before_typing_the_same_list_again() {
    for (second, blank) in [(Some("Note"), false), (None, false), (None, true)] {
        let llm = ScriptLlm::new(vec![
            append_list(Some("Note")),
            append_list(second),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        if blank {
            let mut snap = notes();
            snap.elements[1].value = Some(String::new());
            h.s.fake.add_window(snap);
        }
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("add the list"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(typed_texts(&h.s.fake), [LIST_TEXT]);
        assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_LOOPED.into()));
        assert_eq!(out.turns, 2);
    }
}

#[tokio::test(start_paused = true)]
async fn a_local_document_append_can_be_repeated_by_request_or_in_another_field() {
    for (another_field, blank) in [(false, false), (false, true), (true, false)] {
        let second = if another_field { "Other" } else { "Note" };
        let llm = ScriptLlm::new(vec![
            append_list(Some("Note")),
            append_list(Some(second)),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let added = adding_before_second_look("add the same list again");
        // In an initially empty document the entire field now matches the
        // first write, just like an already verified message draft.
        if blank {
            let mut snap = notes();
            snap.elements[1].value = Some(String::new());
            h.s.fake.add_window(snap);
        }
        let host: &dyn DriveHost = if another_field {
            let mut snap = notes();
            let mut other = el(2, "AXTextArea", "Other", snap.elements[1].frame);
            other.value = Some(format!("Old note{LIST_TEXT}"));
            snap.elements.push(other);
            h.s.fake.add_window(snap);
            h.host.as_ref()
        } else {
            &added
        };
        let out = drive(&h.s.ctx, &notes_win(), &goal("add the list"), host).await;
        assert_eq!(typed_texts(&h.s.fake), [LIST_TEXT, LIST_TEXT]);
        assert_eq!(out.end, DriveEnd::Done { answer: None });
    }
}

#[tokio::test(start_paused = true)]
async fn the_local_document_append_check_leaves_a_planned_pair_and_cloud_turns_alone() {
    let write = act(json!({"do":"type", "text":LIST_TEXT}));
    let pair = ScriptLlm::new(vec![
        says(turn("Writing twice", vec![write.clone(), write], false)),
        says(turn("Done", vec![], true)),
    ]);
    let cloud = ScriptLlm::new(vec![
        append_list(Some("Note")),
        append_list(Some("Note")),
        says(turn("Done", vec![], true)),
    ]);
    cloud.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    for h in [
        harness(PilotConfig::default(), pair, vec![]),
        cloud_harness(cloud),
    ] {
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("add the list twice"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(typed_texts(&h.s.fake), [LIST_TEXT, LIST_TEXT]);
        assert_eq!(out.end, DriveEnd::Done { answer: None });
    }
}

/// A command that swaps the document in place (a new note in the same window) needs no rule of
/// its own app: the planned words are aimed at the body again, found by its place, and land in
/// the new empty one. Writing into the old one would have been marked risky.
#[tokio::test(start_paused = true)]
async fn a_new_document_in_the_same_window_takes_the_planned_words() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Starting a list",
                vec![
                    act(json!({"do":"menu","path":["File","New Note"]})),
                    act(json!({"do":"type","n":n,"text":"eggs"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(
        PilotConfig::default(),
        llm.clone(),
        vec![menu(&["File", "New Note"], Some("cmd+n"))],
    );
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("make a new note with eggs"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(out.actions, 2);
    assert!(approvals(&h).is_empty());
    assert_eq!(
        h.s.fake.snapshot_of(NOTES).unwrap().elements[1]
            .value
            .as_deref(),
        Some("eggs")
    );
}

#[tokio::test(start_paused = true)]
async fn a_list_explicitly_in_this_note_keeps_its_target() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Writing",
                vec![act(json!({"do":"type","n":n,"text":" eggs"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("make a list in this note with eggs"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(
        h.s.fake.snapshot_of(NOTES).unwrap().elements[1]
            .value
            .as_deref(),
        Some("Old note eggs")
    );
}

#[tokio::test(start_paused = true)]
async fn stop_during_preview_still_cancels_a_risky_action() {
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
    slow_reads(&h, &mail_win());
    let ctx = h.s.ctx.clone();
    let host = h.host.clone();
    let run = tokio::spawn(async move {
        drive(&ctx, &mail_win(), &goal("send it to Dana"), host.as_ref()).await
    });
    until(|| !cursors(&h.s.ui).is_empty()).await;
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
async fn an_invalid_planner_target_cannot_spin_until_the_turn_limit() {
    let llm = ScriptLlm::new(
        (0..6)
            .map(|_| {
                says(turn(
                    "Missing",
                    vec![act(json!({"do":"click","n":999}))],
                    false,
                ))
            })
            .collect(),
    );
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_LOOPED.into()));
    assert_eq!(out.turns, 3);
    assert!(clicks(&h.s.fake).is_empty());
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
    // The first click showed no change. Reconsider without toggling it back.
    assert_eq!(clicks(&h.s.fake), vec![token_of("Flag")]);
}

/// Keys that move a selection change nothing the window's text shows, so three of them look
/// like the same press on the same screen. The first time that happens the run is not over:
/// the reasoning model takes the next turn, told what happened, and can still finish.
#[tokio::test(start_paused = true)]
async fn a_first_loop_hands_the_next_turn_to_the_reasoning_model() {
    let up = || act(json!({"do": "key", "keys": "shift+up"}));
    let llm = ScriptLlm::new(vec![
        says(turn("Selecting the lines", vec![up(), up(), up()], false)),
        says(answer_turn("Selected.")),
        // A done after a failed action is doubted once: the same answer again.
        says(answer_turn("Selected.")),
    ]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("select the last three lines"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    let requests = llm.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].0, REASON_MODEL);
    let second = llm.seen(1);
    assert!(
        second.contains("the same action on an unchanged screen"),
        "{second}"
    );
}

/// A second loop after that ends the run.
#[tokio::test(start_paused = true)]
async fn a_second_loop_still_stops_the_run() {
    let up = || act(json!({"do": "key", "keys": "shift+up"}));
    let llm = ScriptLlm::new(vec![
        says(turn("Selecting the lines", vec![up(), up(), up()], false)),
        says(turn("Selecting again", vec![up(), up(), up()], false)),
        says(answer_turn("Selected.")),
    ]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("select the last three lines"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_LOOPED.into()));
}

#[tokio::test(start_paused = true)]
async fn a_no_effect_click_allows_replanning_but_not_an_accidental_second_press() {
    let again = || -> Turn {
        Box::new(|seen| {
            let n = n_of(seen, "Flag");
            turn("Flagging", vec![act(json!({"do":"click","n":n}))], false).to_string()
        })
    };
    let llm = ScriptLlm::new(vec![
        again(),
        again(),
        click_reply(),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.on_click(&token_of("Reply"), |s| {
        s.info.title = "Writing a reply".into()
    });
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("start a reply"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(clicks(&h.s.fake), [token_of("Flag"), token_of("Reply")]);
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    assert!(llm.seen(1).contains("do not repeat"), "{}", llm.seen(1));
}

/// Breaks if the request's words decide whether a control may be pressed twice. "Twice" is the
/// planner's to read: it plans both presses in one turn, and both land however it was said.
#[tokio::test(start_paused = true)]
async fn a_second_press_planned_in_the_same_turn_lands_whatever_the_request_says() {
    let both = || -> Turn {
        Box::new(|seen| {
            let n = n_of(seen, "Reply");
            let press = || act(json!({"do":"click","n":n}));
            turn("Pressing Reply twice", vec![press(), press()], false).to_string()
        })
    };
    for request in [
        "press Reply twice",
        "click Reply twice",
        "hit reply two times",
    ] {
        let llm = ScriptLlm::new(vec![both(), says(turn("Done", vec![], true))]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let out = drive(&h.s.ctx, &mail_win(), &goal(request), h.host.as_ref()).await;
        assert_eq!(
            clicks(&h.s.fake),
            [token_of("Reply"), token_of("Reply")],
            "{request}"
        );
        assert!(
            matches!(out.end, DriveEnd::Done { .. }),
            "{request}: {out:?}"
        );
    }
}

/// Breaks if the request's words let a later turn press again a control that changed nothing:
/// on the same screen, that second press would undo or redo the first blindly.
#[tokio::test(start_paused = true)]
async fn a_later_turn_cannot_repeat_a_press_that_changed_nothing_whatever_the_request_says() {
    for request in ["click Reply twice", "double click Reply"] {
        let llm = ScriptLlm::new(vec![
            click_reply(),
            click_reply(),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        drive(&h.s.ctx, &mail_win(), &goal(request), h.host.as_ref()).await;
        assert_eq!(clicks(&h.s.fake), [token_of("Reply")], "{request}");
        assert!(llm.seen(2).contains("showed no change"), "{}", llm.seen(2));
    }
}

fn scroll_batch(dirs: &'static [&'static str]) -> Turn {
    Box::new(move |seen| {
        let n = n_of(seen, "Note");
        let actions = dirs
            .iter()
            .map(|dir| act(json!({"do":"scroll","n":n,"dir":dir})))
            .collect();
        turn("Looking down the page", actions, false).to_string()
    })
}

#[tokio::test(start_paused = true)]
async fn scroll_batch_runs_both_actions_and_can_reverse_direction() {
    let llm = ScriptLlm::new(vec![
        scroll_batch(&["down", "down", "up"]),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = tokio::time::timeout(
        Duration::from_secs(5),
        drive(
            &h.s.ctx,
            &notes_win(),
            &goal("look through the note"),
            h.host.as_ref(),
        ),
    )
    .await
    .unwrap();
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(out.actions, 3);
    assert_eq!(
        h.s.fake
            .calls()
            .iter()
            .filter(|c| matches!(c, DriverCall::Scroll { .. }))
            .count(),
        3
    );
}

#[tokio::test(start_paused = true)]
async fn an_unconfirmed_scroll_receipt_stops_the_batch_before_the_model_can_retry() {
    for error in [DriverError::Timeout, DriverError::Io("lost receipt".into())] {
        let llm = ScriptLlm::new(vec![
            scroll_batch(&["down", "down"]),
            scroll_batch(&["down"]),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        h.s.fake.fail_on("scroll", error);
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("look through the note"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(
            h.s.fake
                .calls()
                .iter()
                .filter(|c| matches!(c, DriverCall::Scroll { .. }))
                .count(),
            1
        );
        assert_eq!(llm.requests().len(), 1);
        assert!(
            matches!(out.end, DriveEnd::Ended(StepOutcome::Blocked(ref note)) if note.contains("scroll")),
            "{:?}",
            out.end
        );
    }
}

#[tokio::test(start_paused = true)]
async fn repeated_model_scrolls_stop_on_an_unchanged_screen_across_turns() {
    let llm = ScriptLlm::new((0..5).map(|_| scroll_batch(&["down"])).collect());
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("find the typo"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_LOOPED.into()));
    assert_eq!(
        h.s.fake
            .calls()
            .iter()
            .filter(|c| matches!(c, DriverCall::Scroll { .. }))
            .count(),
        2
    );
}

#[tokio::test(start_paused = true)]
async fn a_parse_retry_shares_the_first_turn_deadline() {
    let llm = ScriptLlm::slow(vec![
        (Duration::from_secs(30), raw("invalid")),
        (Duration::from_secs(18), says(turn("Done", vec![], true))),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let started = tokio::time::Instant::now();
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("read the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Stopped("The model ran out of time while correcting its plan.".into())
    );
    assert!(started.elapsed() < Duration::from_secs(46));
}

/// Live 2026-12-18: flash-lite's first answer ran to its token limit, the retry ran out the
/// turn's time, and the run stopped at "took too long" with the reasoning model idle. A garbled
/// answer and a retry out of time is two answers that did not work: the reasoning model takes
/// the turn.
#[tokio::test(start_paused = true)]
async fn a_garbled_answer_then_a_slow_retry_goes_to_the_reasoning_model() {
    let llm = ScriptLlm::slow(vec![
        (Duration::ZERO, raw("{\"note\": \"Writing")),
        (Duration::from_secs(60), says(turn("Done", vec![], true))),
        (Duration::ZERO, says(answer_turn("Nothing to do."))),
    ]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("read the note"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(llm.requests().last().unwrap().0, REASON_MODEL);
}

#[tokio::test(start_paused = true)]
async fn invalid_json_gets_one_retry_with_the_error() {
    let llm = ScriptLlm::new(vec![
        raw("Sure! I'll open a new note for you."),
        says(answer_turn("Checked the window.")),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
    let reqs = llm.requests();
    assert_eq!(reqs.len(), 2);
    let retry = &reqs[1].1;
    assert_eq!(retry.messages.len(), 3);
    assert_eq!(retry.messages[1].role, Role::Assistant);
    assert!(text_of(retry, 2).contains("only the JSON object"));
    // A turn still counts once.
    assert_eq!(out.turns, 1);
}

/// A lone local planner gets a correction and one fresh ask, then stops with the last reason.
#[tokio::test(start_paused = true)]
async fn a_single_local_planner_stops_after_one_fresh_try_with_a_clear_message() {
    let llm = ScriptLlm::new(vec![raw("nope"), raw("{}"), raw("{\"note\": 3}")]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    let message = "The model used the wrong format for a plan field.";
    assert_eq!(out.end, DriveEnd::Stopped(message.into()));
    assert_eq!(llm.requests().len(), 3);
    let trace = &marks_named(&h.s.sink, "drive.turn")[0].attrs;
    assert_eq!(trace["error"], message);
    assert_eq!(trace["rejections"][0], "The model returned invalid JSON.");
    assert_eq!(trace["rejections"][2], message);
}

/// Parser details can hold private text, so the bar and trace show only fixed messages.
#[tokio::test(start_paused = true)]
async fn a_rejection_never_echoes_the_models_private_text() {
    let bad = r#"{"actions":[{"do":"private text"}]}"#;
    let llm = ScriptLlm::new(vec![raw(bad), raw(bad), raw(bad)]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    let message = "The model chose an option Wingsuit does not support.";
    assert_eq!(out.end, DriveEnd::Stopped(message.into()));
    let trace = &marks_named(&h.s.sink, "drive.turn")[0].attrs;
    assert_eq!(trace["error"], message);
    assert!(!trace.to_string().contains("private text"));
}

#[tokio::test(start_paused = true)]
async fn ask_shows_the_question_and_ends_the_loop() {
    let q = "Which Dana, Lee or Ortiz?";
    // The first question is held once; asked again, it goes out.
    let llm = ScriptLlm::new(vec![asks(q), asks(q)]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("message dana"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Asked(q.into()));
    assert_eq!(out.outcome(&goal("check the list")).kind(), "asked");
    assert_eq!(
        out.outcome(&goal("message Dana")),
        StepOutcome::Question(q.into())
    );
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

/// A cloud harness on the Notes window: the planner, the audits and the reasoning model are
/// all `llm`.
fn audited_notes(llm: &Arc<ScriptLlm>) -> (S, RecHost) {
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(fake.clone(), vec![], new_note);
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake, m, PilotConfig::default(), router);
    (s, RecHost::default())
}

/// An answer is judged like any "done": after actions, the audit reads it with the screen,
/// whatever the request's words. A request once read as a question skipped the audit.
#[tokio::test(start_paused = true)]
async fn an_answer_after_actions_goes_to_the_audit_with_the_answer() {
    for text in ["what's in this note", "read me the note"] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Reading",
                vec![act(json!({"do": "key", "keys": "down"}))],
                false,
            )),
            says(answer_turn("It says Old note.")),
        ]);
        llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
        let (s, host) = audited_notes(&llm);
        let out = drive(&s.ctx, &notes_win(), &goal(text), &host).await;
        assert_eq!(
            out.end,
            DriveEnd::Done {
                answer: Some("It says Old note.".into())
            },
            "{text}"
        );
        let audits = llm.audits();
        assert_eq!(audits.len(), 1, "{text}");
        let audit = text_of(&audits[0], 0);
        assert!(
            audit.contains("<answer>It says Old note.</answer>"),
            "{text}: {audit}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_blackout_window_is_never_observed_or_listed() {
    let llm = ScriptLlm::new(vec![says(answer_turn("Checked the window."))]);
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
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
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
    assert_eq!(
        bars_of(&h).last().and_then(|bar| bar.feedback),
        Some(BarFeedback::Problem)
    );
}

const PRIVATE_SAFARI: WindowRef = WindowRef {
    pid: 9,
    window_id: 90,
};

/// A Safari window in private browsing, showing a bank's sign-in.
fn private_safari() -> WindowSnapshot {
    WindowSnapshot {
        info: info(
            PRIVATE_SAFARI,
            "Safari",
            "com.apple.Safari",
            "Bank — Private Browsing",
            false,
        ),
        elements: vec![el(0, "AXButton", "Sign In", r(10.0, 10.0))],
        t_ns: 1,
    }
}

/// A private browsing window is as off limits as a blackout app: the loop
/// never reads it, never captures it and never asks a model about it.
#[tokio::test(start_paused = true)]
async fn a_private_browsing_window_is_never_observed() {
    let llm = ScriptLlm::new(vec![says(answer_turn("Checked the page."))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(private_safari());
    let out = drive(
        &h.s.ctx,
        &private_safari().info,
        &goal("what does this page say"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Ended(StepOutcome::Blocked(copy::PRIVATE_WINDOW.into()))
    );
    assert!(llm.requests().is_empty());
    assert_eq!(snapshots_of(&h.s.fake, PRIVATE_SAFARI), 0);
    assert_eq!(captures(&h.s.fake), 0);
}

/// Switching to a browser whose window is private stops before looking.
#[tokio::test(start_paused = true)]
async fn opening_a_browser_on_a_private_window_stops_before_looking_at_it() {
    let llm = ScriptLlm::new(vec![says(turn(
        "Opening Safari",
        vec![act(json!({"do": "open", "app": "Safari"}))],
        false,
    ))]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(private_safari());
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("check my bank balance in safari"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Ended(StepOutcome::Blocked(copy::PRIVATE_WINDOW.into())),
        "{:?}",
        out.end
    );
    assert_eq!(snapshots_of(&h.s.fake, PRIVATE_SAFARI), 0);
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
        &goal("switch to Notes"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(out.win.win, NOTES);
    assert_eq!(*h.host.entered.lock().unwrap(), vec![MAIL, NOTES]);
}

/// Live 2026-12-20: two agents each wanted the other's window. The one that would have waited
/// for good was reported as stopped, as if the person had said so. It hears that the window is
/// another agent's and finishes its own part.
#[tokio::test(start_paused = true)]
async fn a_window_another_agent_waits_in_is_no_stop() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening Notes",
            vec![act(json!({"do": "open", "app": "Notes"}))],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(seen.contains("another agent works in Notes"), "{seen}");
            turn("Done", vec![], true).to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    *h.host.taken.lock().unwrap() = Some(NOTES);
    let goal = goal("tidy up the draft");
    let out = drive(&h.s.ctx, &mail_win(), &goal, h.host.as_ref()).await;
    assert_ne!(out.end, DriveEnd::Cancelled);
    assert!(llm.seen(1).contains("App: Mail"), "{}", llm.seen(1));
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
        says(answer_turn("Checked the window.")),
    )]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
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

/// The cloud gets no such room: its models are always loaded. A planner that says nothing in
/// its time hands the turn to the reasoning model, as one that can't be reached does, rather
/// than end the goal.
#[tokio::test(start_paused = true)]
async fn the_first_cloud_turn_has_no_load_allowance() {
    let cloud = ScriptLlm::slow(vec![
        (Duration::from_secs(30), says(turn("Done", vec![], true))),
        (Duration::ZERO, says(answer_turn("Nothing to do."))),
    ]);
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(fake.clone(), vec![], new_note);
    let router = llm_router(cloud.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake, m, PilotConfig::default(), router);
    let host = RecHost::default();
    let started = tokio::time::Instant::now();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    let models: Vec<String> = cloud.requests().into_iter().map(|(m, _)| m).collect();
    assert_eq!(models, [PLAN_MODEL, REASON_MODEL]);
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "no load allowance"
    );
}

/// `text` streamed in pieces of `size` characters, `gap` apart.
fn streamed(text: &str, size: usize, gap: Duration) -> Script {
    let chars: Vec<char> = text.chars().collect();
    Script {
        deltas: chars
            .chunks(size)
            .map(|c| &*Box::leak(c.iter().collect::<String>().into_boxed_str()))
            .collect(),
        gap,
        end: Ok(StopReason::EndTurn),
    }
}

fn cloud_streaming(scripts: Vec<Script>) -> (S, Arc<DeltaLlm>) {
    let cloud = Arc::new(DeltaLlm::new(scripts));
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(fake.clone(), vec![], new_note);
    let router = llm_router(cloud.clone(), ScriptLlm::new(vec![]), true);
    (
        llm_step_harness_with_driver(fake, m, PilotConfig::default(), router),
        cloud,
    )
}

/// QA 2026-12-17: a planner writing out a whole solved puzzle was cut off at ten seconds every
/// turn, so the goal looped on "The model took too long". A turn that keeps writing keeps going.
#[tokio::test(start_paused = true)]
async fn a_cloud_turn_that_keeps_writing_is_never_cut_off() {
    let answer = answer_turn("Checked the window.").to_string();
    // About forty seconds of steady writing, far past the quick turn's ten.
    let size = answer.len().div_ceil(40);
    let (s, _) = cloud_streaming(vec![streamed(&answer, size, Duration::from_secs(1))]);
    let host = RecHost::default();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
}

/// Live 2026-12-20: the quick planner wrote the same few words over and over until it ran out of
/// room, twice, and the turn took 12.5 s. An answer that only repeats itself is cut off, and one
/// that ran out of room is not asked for again: the reasoning model takes the turn.
#[tokio::test(start_paused = true)]
async fn an_answer_that_only_repeats_itself_goes_to_the_reasoning_model_at_once() {
    let good = answer_turn("Checked the window.").to_string();
    let start = r#"{"note":"Filling in the form","actions":["#;
    let filling = r#"{"do":"type","n":3,"text":"Dana"},"#;
    for runaway in [
        format!("{start}{}", filling.repeat(400)),
        format!("{start}{}", " \n".repeat(6000)),
        format!("{start}{{\"do\":\"type\",\"text\":\"cut"),
    ] {
        let mut first = streamed(&runaway, 40, Duration::from_millis(20));
        first.end = Ok(StopReason::MaxTokens);
        let (s, cloud) = cloud_streaming(vec![
            first,
            streamed(&good, good.len(), Duration::from_millis(1)),
        ]);
        let host = RecHost::default();
        let started = tokio::time::Instant::now();
        let out = drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
        assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
        let models: Vec<String> = cloud.requests().into_iter().map(|(m, _)| m).collect();
        assert_eq!(models, [PLAN_MODEL, REASON_MODEL]);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }
}

/// A long batch of like steps is no runaway: thirty presses of the same key are what was asked.
#[tokio::test(start_paused = true)]
async fn a_long_batch_of_the_same_step_is_kept() {
    let presses = vec![act(json!({"do": "key", "keys": "down"})); 30];
    let long = turn("Going down the list", presses, false).to_string();
    let good = answer_turn("At the end of the list.").to_string();
    let (s, _) = cloud_streaming(vec![
        streamed(&long, 40, Duration::from_millis(5)),
        streamed(&good, good.len(), Duration::from_millis(1)),
        streamed(&good, good.len(), Duration::from_millis(1)),
        streamed(&good, good.len(), Duration::from_millis(1)),
    ]);
    let host = RecHost::default();
    drive(&s.ctx, &notes_win(), &goal("go to the end"), &host).await;
    let turns = marks_named(&s.sink, wingsuit_trace::names::DRIVE_TURN);
    assert_eq!(turns[0].attrs["actions"], 30, "{:?}", turns[0].attrs);
}

/// Writes the start of an answer at once, then goes quiet for ten minutes.
struct Stalls;

#[async_trait]
impl LlmClient for Stalls {
    async fn complete(&self, _: &str, _: &LlmRequest) -> Result<LlmResponse, LlmError> {
        tokio::time::sleep(Duration::from_secs(600)).await;
        Err(LlmError::Http("stalled".into()))
    }

    async fn stream(
        &self,
        _: &str,
        _: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let _ = tx.send(LlmEvent::TextDelta("{\"note\":".into())).await;
        tokio::time::sleep(Duration::from_secs(600)).await;
        Err(LlmError::Http("stalled".into()))
    }

    fn provider(&self) -> &'static str {
        "stalls"
    }
}

/// A turn that started writing and then went quiet for longer than a turn's deadline has
/// stalled.
#[tokio::test(start_paused = true)]
async fn a_cloud_turn_that_stops_writing_hits_the_deadline() {
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(fake.clone(), vec![], new_note);
    let router = llm_router(Arc::new(Stalls), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake, m, PilotConfig::default(), router);
    let host = RecHost::default();
    let started = tokio::time::Instant::now();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_SLOW.into()));
    // The planner's ten seconds, then the reasoning model's own, and no third wait.
    assert!(started.elapsed() < Duration::from_secs(25 + 60));
}

/// A server error, at once, for the planner's model; every other model gets `then`.
struct PlannerDown {
    then: Arc<dyn LlmClient>,
}

#[async_trait]
impl LlmClient for PlannerDown {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        if model == PLAN_MODEL {
            return Err(LlmError::Status(503, "The model is overloaded".into()));
        }
        self.then.complete(model, req).await
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        if model == PLAN_MODEL {
            return Err(LlmError::Status(503, "The model is overloaded".into()));
        }
        self.then.stream(model, req, tx).await
    }

    fn provider(&self) -> &'static str {
        "anthropic"
    }
}

/// A planner that can't be reached hands the turn to the reasoning model, as the reasoning
/// model hands its turns to the planner: one model down never ends the goal while another is
/// up. The turn it failed says why, in the trace.
#[tokio::test(start_paused = true)]
async fn a_planner_that_cannot_be_reached_hands_the_turn_to_the_reasoning_model() {
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(fake.clone(), vec![], new_note);
    let reason = ScriptLlm::new(vec![says(answer_turn("Checked the window."))]);
    let cloud = Arc::new(PlannerDown {
        then: reason.clone(),
    });
    let router = llm_router(cloud, ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake, m, PilotConfig::default(), router);
    let host = RecHost::default();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
    let models: Vec<String> = reason.requests().into_iter().map(|(m, _)| m).collect();
    assert_eq!(models, [REASON_MODEL]);
    let turns = marks_named(&s.sink, wingsuit_trace::names::DRIVE_TURN);
    let failed = format!("{:?}", turns[0].attrs);
    assert!(failed.contains("overloaded"), "{failed}");
}

/// Fails each call with the next scripted error, then answers through `then`. Records every model asked.
struct Outage {
    errors: Mutex<VecDeque<LlmError>>,
    asked: Mutex<Vec<String>>,
    then: Arc<dyn LlmClient>,
}

impl Outage {
    fn new(errors: Vec<LlmError>, then: Arc<dyn LlmClient>) -> Arc<Self> {
        Arc::new(Self {
            errors: Mutex::new(errors.into()),
            asked: Mutex::default(),
            then,
        })
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl LlmClient for Outage {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.asked.lock().unwrap().push(model.into());
        let next = self.errors.lock().unwrap().pop_front();
        match next {
            Some(e) => Err(e),
            None => self.then.complete(model, req).await,
        }
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.asked.lock().unwrap().push(model.into());
        let next = self.errors.lock().unwrap().pop_front();
        match next {
            Some(e) => Err(e),
            None => self.then.stream(model, req, tx).await,
        }
    }

    fn provider(&self) -> &'static str {
        "anthropic"
    }
}

/// A drive over `cloud` in the Notes window.
fn outage_harness(cloud: Arc<Outage>) -> S {
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(fake.clone(), vec![], new_note);
    let router = llm_router(cloud, ScriptLlm::new(vec![]), true);
    llm_step_harness_with_driver(fake, m, PilotConfig::default(), router)
}

/// Waiting preserves the turn and the selected model.
#[tokio::test(start_paused = true)]
async fn an_exhausted_model_pool_waits_then_plans_again_without_escalating() {
    let planner = ScriptLlm::new(vec![says(answer_turn("Checked the window."))]);
    let cloud = Outage::new(
        vec![LlmError::Unavailable(Duration::from_secs(30))],
        planner.clone(),
    );
    let s = outage_harness(cloud.clone());
    let host = RecHost::default();
    let started = tokio::time::Instant::now();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
    assert!(started.elapsed() >= Duration::from_secs(30));
    assert_eq!(cloud.asked()[..2], [PLAN_MODEL, PLAN_MODEL]);
    let models: Vec<String> = planner.requests().into_iter().map(|(m, _)| m).collect();
    assert_eq!(models, [PLAN_MODEL]);
    assert_eq!(out.turns, 1);
    assert!(
        host.phases
            .lock()
            .unwrap()
            .contains(&wingsuit_pilot::status::Progress::WaitModel)
    );
    let turns = marks_named(&s.sink, wingsuit_trace::names::DRIVE_TURN);
    assert_eq!(
        turns[0].attrs["outcome"], "model_waiting",
        "{:?}",
        turns[0].attrs
    );
    assert_eq!(turns[0].attrs["wait_ms"], 30_000);
}

/// Stop during the wait ends the goal at once.
#[tokio::test(start_paused = true)]
async fn stop_during_a_model_wait_cancels_at_once() {
    let cloud = Outage::new(
        vec![LlmError::Unavailable(Duration::from_secs(600))],
        ScriptLlm::new(vec![says(answer_turn("Checked the window."))]),
    );
    let s = outage_harness(cloud.clone());
    let ctx = s.ctx.clone();
    let started = tokio::time::Instant::now();
    let run = tokio::spawn(async move {
        drive(&ctx, &notes_win(), &goal("anything"), &RecHost::default()).await
    });
    tokio::time::sleep(Duration::from_secs(5)).await;
    s.ctx.cancel.cancel();
    let out = run.await.unwrap();
    assert_eq!(out.end, DriveEnd::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(600));
    assert_eq!(cloud.asked(), [PLAN_MODEL]);
}

/// A cooldown longer than the goal's time ends at the goal's deadline, not after the cooldown.
#[tokio::test(start_paused = true)]
async fn a_model_wait_keeps_the_goal_deadline() {
    let cloud = Outage::new(
        vec![LlmError::Unavailable(Duration::from_secs(24 * 3600))],
        ScriptLlm::new(vec![says(answer_turn("Checked the window."))]),
    );
    let s = outage_harness(cloud.clone());
    let started = tokio::time::Instant::now();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &RecHost::default()).await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_TOO_LONG.into()));
    assert!(started.elapsed() < Duration::from_secs(24 * 3600));
    assert_eq!(cloud.asked(), [PLAN_MODEL]);
}

/// Words the person says during the wait retry now, with the goal as corrected.
#[tokio::test(start_paused = true)]
async fn words_said_during_a_model_wait_retry_at_once() {
    let planner = ScriptLlm::new(vec![says(answer_turn("Checked the window."))]);
    let cloud = Outage::new(
        vec![LlmError::Unavailable(Duration::from_secs(600))],
        planner.clone(),
    );
    let s = outage_harness(cloud.clone());
    // Nothing before the first look, a correction during the wait.
    let host = SteerHost {
        rec: RecHost::default(),
        said: Mutex::new(vec![vec![], vec!["try again".into()]].into()),
        unheard: Mutex::default(),
    };
    let started = tokio::time::Instant::now();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &host).await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
    assert!(started.elapsed() < Duration::from_secs(600));
    assert_eq!(cloud.asked()[..2], [PLAN_MODEL, PLAN_MODEL]);
    assert!(
        planner.seen(0).contains("They added: try again"),
        "{}",
        planner.seen(0)
    );
}

/// A refusal, or local-only mode blocking the call, ends the goal without asking another model.
#[tokio::test(start_paused = true)]
async fn a_refused_or_blocked_call_stops_without_another_model() {
    for error in [
        LlmError::Refused(Some("no".into())),
        LlmError::Blocked("cloud".into()),
    ] {
        let cloud = Outage::new(vec![error], ScriptLlm::new(vec![]));
        let s = outage_harness(cloud.clone());
        let out = drive(&s.ctx, &notes_win(), &goal("anything"), &RecHost::default()).await;
        assert!(matches!(out.end, DriveEnd::Stopped(_)));
        assert_eq!(cloud.asked(), [PLAN_MODEL]);
    }
}

/// A local model too big for this Mac stops with the reason the person can act on.
#[tokio::test(start_paused = true)]
async fn a_model_without_enough_memory_stops_with_its_reason() {
    let why = "The model needs about 6.4 GiB. Wingsuit allows 5.6 GiB per model.";
    let local = Outage::new(
        vec![LlmError::NotEnoughMemory(why.into())],
        ScriptLlm::new(vec![]),
    );
    let fake = mail_driver();
    let router = llm_router(ScriptLlm::new(vec![]), local.clone(), false);
    let s = llm_step_harness_with_driver(fake.clone(), fake, PilotConfig::default(), router);
    let out = drive(&s.ctx, &mail_win(), &goal("anything"), &RecHost::default()).await;
    assert_eq!(out.end, DriveEnd::Stopped(why.into()));
    assert_eq!(local.asked().len(), 1);
    let turns = marks_named(&s.sink, wingsuit_trace::names::DRIVE_TURN);
    assert_eq!(turns[0].attrs["error"], why);
}

/// Tells the turn the server is working (as a thinking model does before its first words), stays
/// silent for `silent`, then answers through `then`.
struct Thinks {
    silent: Duration,
    then: Arc<dyn LlmClient>,
}

#[async_trait]
impl LlmClient for Thinks {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        tokio::time::sleep(self.silent).await;
        self.then.complete(model, req).await
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let _ = tx.send(LlmEvent::Working).await;
        tokio::time::sleep(self.silent).await;
        self.then.stream(model, req, tx).await
    }

    fn provider(&self) -> &'static str {
        "thinks"
    }
}

/// A model that thinks before it writes (Haiku after a look, Gemini Flash) is not cut off at the
/// quick deadline while its server says it's working.
#[tokio::test(start_paused = true)]
async fn a_cloud_turn_that_thinks_before_writing_is_not_cut_off() {
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(fake.clone(), vec![], new_note);
    let cloud = Thinks {
        silent: Duration::from_secs(20),
        then: ScriptLlm::new(vec![says(answer_turn("Checked the window."))]),
    };
    let router = llm_router(Arc::new(cloud), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake, m, PilotConfig::default(), router);
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &RecHost::default()).await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
}

/// A server that said it was working and then went silent for good still ends the turn.
#[tokio::test(start_paused = true)]
async fn a_cloud_turn_whose_server_goes_silent_while_thinking_still_ends() {
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(fake.clone(), vec![], new_note);
    let cloud = Thinks {
        silent: Duration::from_secs(600),
        then: ScriptLlm::new(vec![]),
    };
    let router = llm_router(Arc::new(cloud), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake, m, PilotConfig::default(), router);
    let started = tokio::time::Instant::now();
    let out = drive(&s.ctx, &notes_win(), &goal("anything"), &RecHost::default()).await;
    assert_eq!(out.end, DriveEnd::Stopped(copy::DRIVE_SLOW.into()));
    // The planner's silence, then the reasoning model's, and no third wait on the planner.
    assert!(
        started.elapsed() < Duration::from_secs(45 + 60),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn local_only_never_reaches_the_cloud_client() {
    let local = ScriptLlm::new(vec![says(answer_turn("Checked the window."))]);
    let cloud = ScriptLlm::new(vec![says(answer_turn("Checked the window."))]);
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
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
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
    assert!(
        matches!(out.end, DriveEnd::Stopped(_)),
        "a rejected action cannot be reported as complete"
    );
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

/// A menu command that changed nothing is evidence against "done": the agent is asked once
/// to check the window against every part of the goal. A second "done" stands, and a command
/// that did change something needs no check.
#[tokio::test(start_paused = true)]
async fn a_done_right_after_a_menu_command_that_changed_nothing_is_checked_once() {
    for (path, quiet) in [
        (vec!["Format", "Make Plain Text"], true),
        (vec!["File", "New Note"], false),
    ] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Changing the note",
                vec![act(json!({"do": "menu", "path": path}))],
                false,
            )),
            says(turn("Changed", vec![], true)),
            says(turn("Checked: the note shows it", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![menu(&path, None)]);
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("tidy up this note"),
            h.host.as_ref(),
        )
        .await;
        assert!(
            matches!(out.end, DriveEnd::Done { .. }),
            "{path:?}: {:?}",
            out.end
        );
        assert_eq!(llm.requests().len(), if quiet { 3 } else { 2 }, "{path:?}");
        if quiet {
            let checked = llm.seen(2);
            assert!(
                checked.contains("changed nothing visible") && checked.contains("Make Plain Text"),
                "{checked}"
            );
        }
    }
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
    assert!(matches!(out.end, DriveEnd::Stopped(_)));
    assert!(matches!(
        out.outcome(&goal("plain text")),
        StepOutcome::Failed(_)
    ));
    assert!(llm.seen(1).contains("99 is not in the list"));
    assert!(llm.seen(2).contains("not in the list"));
    assert!(h.menus.pressed.lock().unwrap().is_empty());
    assert!(clicks(&h.s.fake).is_empty());
}

#[test]
fn parse_turn_tolerates_a_code_fence_and_caps_the_batch() {
    let over: Vec<_> = (0..=wingsuit_pilot::drive::MAX_BATCH)
        .map(|_| act(json!({"do": "wait"})))
        .collect();
    let text = format!("```json\n{}\n```", turn("x", over, false));
    let t = parse_turn(&text).unwrap();
    assert_eq!(t.actions.len(), wingsuit_pilot::drive::MAX_BATCH);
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
    let llm = ScriptLlm::new(vec![says(answer_turn("Checked the window."))]);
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
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
}

// ---------------------------------------------------------------- routing: who goes to the loop

fn browser_page(url: &str) -> WindowSnapshot {
    let mut bar = el(0, "AXTextField", "Address bar", r(50., 30.));
    bar.value = Some(url.into());
    bar.path = "AXWindow/AXToolbar/AXTextField".into();
    let mut root = el(1, "AXWebArea", "Example", r(0., 60.));
    root.path = "AXWindow/AXWebArea".into();
    let mut item = el(2, "AXButton", "Reply", r(35., 190.));
    item.path = "AXWindow/AXWebArea/AXButton".into();
    WindowSnapshot {
        info: info(MAIL, "Safari", "com.apple.Safari", "Example", true),
        elements: vec![bar, root, item],
        t_ns: 1,
    }
}

/// A word game in the browser: three empty letter cells and an on-screen
/// keyboard. Pressing "add x" fills the next empty cell. Web presses report
/// no verifiable effect, as Safari's do.
fn word_game() -> WindowSnapshot {
    let mut page = browser_page("https://example.com/games/words");
    page.info.title = "Words".into();
    page.elements.truncate(2);
    for (i, nth) in ["1st", "2nd", "3rd"].iter().enumerate() {
        let mut cell = el(
            2 + i as u32,
            "AXImage",
            &format!("{nth} letter, empty"),
            r(40. + 30. * i as f64, 120.),
        );
        cell.path = "AXWindow/AXWebArea/AXImage".into();
        page.elements.push(cell);
    }
    for (i, key) in ["c", "a", "t"].iter().enumerate() {
        let mut button = el(
            5 + i as u32,
            "AXButton",
            &format!("add {key}"),
            r(40. + 30. * i as f64, 300.),
        );
        button.path = "AXWindow/AXWebArea/AXButton".into();
        page.elements.push(button);
    }
    page
}

fn press_key(key: &'static str) -> Turn {
    Box::new(move |seen| {
        let n = n_of(seen, &format!("add {key}"));
        turn(
            "Typing the guess",
            vec![act(json!({"do":"click","n":n}))],
            false,
        )
        .to_string()
    })
}

/// A press the browser cannot confirm is a fact for the next turn, not the
/// end of the goal: the agent reads the page again and goes on.
#[tokio::test(start_paused = true)]
async fn an_unconfirmed_page_press_is_a_fact_for_the_next_turn_not_a_stop() {
    let llm = ScriptLlm::new(vec![
        press_key("c"),
        press_key("a"),
        press_key("t"),
        says(answer_turn("Entered CAT.")),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.menus
        .unverified
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let page = word_game();
    h.s.fake.add_window(page.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, MAIL)
        .unwrap();
    for (key, letter) in [("c", "C"), ("a", "A"), ("t", "T")] {
        h.menus
            .on_action_late(&format!("m:{}", 5 + "cat".find(key).unwrap()), move |s| {
                if let Some(cell) = s
                    .elements
                    .iter_mut()
                    .find(|e| e.label.ends_with("letter, empty"))
                {
                    cell.label = cell.label.replace("empty", letter);
                }
            });
    }
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("this word game is open, enter the word cat"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(clicks(&h.s.fake), ["m:5", "m:6", "m:7"], "{out:?}");
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Entered CAT.".into())
        }
    );
    let second = llm.seen(1);
    assert!(second.contains("1st letter, C"), "{second}");
}

/// The other half: when the page really did not change, the same press on the
/// same page is refused, so an unconfirmed press is never repeated blindly.
#[tokio::test(start_paused = true)]
async fn an_unconfirmed_press_on_an_unchanged_page_is_never_repeated() {
    let llm = ScriptLlm::new(vec![
        press_key("c"),
        press_key("c"),
        says(turn("Stuck", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.menus
        .unverified
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let page = word_game();
    h.s.fake.add_window(page.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, MAIL)
        .unwrap();
    drive(
        &h.s.ctx,
        &page.info,
        &goal("this word game is open, enter the word cat"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(clicks(&h.s.fake), ["m:5"]);
    let second = llm.seen(1);
    assert!(second.contains("never press this again"), "{second}");
}

/// A `w` × `h` grey image.
fn grey_png(w: u32, h: u32) -> Vec<u8> {
    shade_png(w, h, 200)
}

/// A `w` × `h` image of one `shade`.
fn shade_png(w: u32, h: u32, shade: u8) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer
            .write_image_data(&vec![shade; (w * h * 4) as usize])
            .unwrap();
    }
    out
}

/// OCR that records the size of each image it reads and the frame it was told it shows.
#[derive(Default)]
struct RecordingOcr {
    seen: Mutex<Vec<((u32, u32), Rect)>>,
}

#[async_trait]
impl wingsuit_pilot::vision::Ocr for RecordingOcr {
    async fn recognize(
        &self,
        png: &[u8],
        origin: Rect,
    ) -> Result<Vec<wingsuit_proto::messages::TextBox>, String> {
        let size = wingsuit_pilot::vision::png_size(png).ok_or("not a png")?;
        self.seen.lock().unwrap().push((size, origin));
        Ok(vec![wingsuit_proto::messages::TextBox {
            text: "Row 1: C A T".into(),
            frame: origin,
            confidence: 0.9,
        }])
    }
}

/// The page's own area, inside an 800 × 600 window: no tabs, no address bar.
const DOCUMENT: Rect = Rect {
    x: 0.0,
    y: 100.0,
    w: 800.0,
    h: 500.0,
};

/// On a web page the agent may look too, but only at the page: the
/// screenshot is cut to the document's frame before OCR or a model sees it,
/// so other tabs and the address bar never leave the browser.
#[tokio::test(start_paused = true)]
async fn look_on_a_page_sees_only_the_document_area() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Looking at the board",
            vec![act(json!({"do": "look"}))],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(seen.contains("Row 1: C A T"), "{seen}");
            answer_turn("The first row reads CAT.").to_string()
        }),
    ]);
    let mut h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let ocr = Arc::new(RecordingOcr::default());
    {
        let ctx = Arc::get_mut(&mut h.s.ctx).unwrap();
        ctx.ocr = Some(ocr.clone());
        ctx.llm = Some(llm_router(llm.clone(), llm.clone(), true));
    }
    *h.menus.screen.lock().unwrap() = Some(grey_png(1600, 1200));
    let mut page = word_game();
    page.elements[1].frame = DOCUMENT;
    h.s.fake.add_window(page.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, MAIL)
        .unwrap();
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("what does the first row of this word game say"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("The first row reads CAT.".into())
        },
        "{out:?}"
    );
    // A 2× screenshot: the document is 1600 × 1000 of its 1600 × 1200 pixels.
    // The thin page's words are read on the first turn, and again for the look.
    assert_eq!(*ocr.seen.lock().unwrap(), [((1600, 1000), DOCUMENT); 2]);
    // Both turns see the document's picture itself.
    let reqs = llm.requests();
    assert_eq!(images_in(&reqs[0].1), [(1600, 1000)]);
    assert_eq!(images_in(&reqs[1].1), [(1600, 1000)]);
}

/// The sizes of the pictures in a request.
fn images_in(req: &LlmRequest) -> Vec<(u32, u32)> {
    req.messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|part| match part {
            Part::ImagePng(png) => wingsuit_pilot::vision::png_size(png),
            Part::Text(_) => None,
        })
        .collect()
}

/// A quick turn with a picture goes to the model that sees, and gets that model's room to think:
/// live, gemini-3.5-flash timed out at exactly ten seconds, the planner's deadline, on every
/// picture turn.
#[tokio::test(start_paused = true)]
async fn a_picture_turn_gets_the_seeing_models_time() {
    let llm = ScriptLlm::slow(vec![
        (
            Duration::ZERO,
            says(turn(
                "Looking at the board",
                vec![act(json!({"do": "look"}))],
                false,
            )),
        ),
        (
            Duration::from_secs(15),
            Box::new(|_: &str| answer_turn("The first row reads CAT.").to_string()),
        ),
    ]);
    let mut h = harness(PilotConfig::default(), llm.clone(), vec![]);
    {
        let ctx = Arc::get_mut(&mut h.s.ctx).unwrap();
        ctx.ocr = Some(Arc::new(RecordingOcr::default()));
        ctx.llm = Some(llm_router(llm.clone(), llm.clone(), true));
    }
    *h.menus.screen.lock().unwrap() = Some(grey_png(1600, 1200));
    let mut page = word_game();
    page.elements[1].frame = DOCUMENT;
    h.s.fake.add_window(page.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, MAIL)
        .unwrap();
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("what does the first row of this word game say"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    let reqs = llm.requests();
    assert_eq!(reqs.len(), 2, "no turn was cut off");
    assert_eq!(reqs[1].0, SEE_MODEL);
}

/// The action kinds of a turn's schema that click or drag at a spot.
fn spot_kinds(req: &LlmRequest) -> Vec<serde_json::Value> {
    let schema = req.json_schema.as_ref().expect("a schema");
    schema["properties"]["actions"]["items"]["anyOf"]
        .as_array()
        .unwrap_or_else(|| panic!("{schema}"))
        .iter()
        .filter(|k| k["properties"].get("at").is_some() || k["properties"].get("to_at").is_some())
        .cloned()
        .collect()
}

/// A spot is clicked only in this turn's picture, so a turn without one is not offered "at" at
/// all. Live 2026-12-19: flash-lite, reading a page as text, planned a click at [450, 250] on
/// two runs out of two; each was refused and cost the run a turn. The turn after a look sees
/// the window and may click a spot again.
#[tokio::test(start_paused = true)]
async fn a_turn_without_a_picture_is_offered_no_spot_to_click() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Looking at the board",
            vec![act(json!({"do": "look"}))],
            false,
        )),
        Box::new(|_: &str| answer_turn("The first row reads CAT.").to_string()),
    ]);
    let (h, _, win) = ledger_harness(llm.clone(), true);
    drive(
        &h.s.ctx,
        &win,
        &goal("what does the first row say"),
        h.host.as_ref(),
    )
    .await;
    let reqs = llm.requests();
    assert_eq!(reqs.len(), 2);
    assert_eq!(images_in(&reqs[0].1), []);
    assert_eq!(spot_kinds(&reqs[0].1), Vec::<serde_json::Value>::new());
    assert_eq!(images_in(&reqs[1].1), [(1600, 1200)]);
    assert_eq!(
        reqs[1].1.json_schema,
        Some(wingsuit_pilot::drive::drive_schema()),
        "the turn that sees the window may click a spot"
    );
}

/// A look hands the next turn the picture itself, not a second model's account of it: no
/// separate call describes it. From then on every turn sees the window as it is now, so the
/// model never spends a turn only to look again.
#[tokio::test(start_paused = true)]
async fn after_a_look_every_turn_sees_a_fresh_picture() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Looking at the board",
            vec![act(json!({"do": "look"}))],
            false,
        )),
        says(turn(
            "Giving it a moment",
            vec![act(json!({"do": "wait"}))],
            false,
        )),
        Box::new(|_: &str| answer_turn("The first row reads CAT.").to_string()),
    ]);
    let mut h = harness(PilotConfig::default(), llm.clone(), vec![]);
    {
        let ctx = Arc::get_mut(&mut h.s.ctx).unwrap();
        ctx.ocr = Some(Arc::new(RecordingOcr::default()));
        ctx.llm = Some(llm_router(llm.clone(), llm.clone(), true));
    }
    *h.menus.screen.lock().unwrap() = Some(grey_png(1600, 1200));
    let mut page = word_game();
    page.elements[1].frame = DOCUMENT;
    h.s.fake.add_window(page.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, MAIL)
        .unwrap();
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("what does the first row of this word game say"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    let reqs = llm.requests();
    assert_eq!(reqs.len(), 3);
    assert_eq!(images_in(&reqs[1].1), [(1600, 1000)]);
    assert_eq!(
        images_in(&reqs[2].1),
        [(1600, 1000)],
        "a fresh one after the wait"
    );
    // The picture goes to a model that sees.
    assert_eq!(reqs[1].0, SEE_MODEL);
    // Nobody else was asked to describe it.
    assert!(
        llm.others
            .lock()
            .unwrap()
            .iter()
            .all(|r| images_in(r).is_empty()),
        "no separate description call"
    );
}

/// A page scrolled up under the browser's bars, with no viewport to bound it,
/// has no area of its own: the look takes no screenshot at all, and the agent
/// hears why and goes on from the elements.
#[tokio::test(start_paused = true)]
async fn a_page_look_with_no_clear_document_area_takes_no_screenshot() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Looking at the board",
            vec![act(json!({"do": "look"}))],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(seen.contains("nothing was captured"), "{seen}");
            assert!(!seen.contains("Row 1: C A T"), "{seen}");
            answer_turn("The first row is still empty.").to_string()
        }),
    ]);
    let mut h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let ocr = Arc::new(RecordingOcr::default());
    {
        let ctx = Arc::get_mut(&mut h.s.ctx).unwrap();
        ctx.ocr = Some(ocr.clone());
        ctx.llm = Some(llm_router(llm.clone(), llm.clone(), true));
    }
    *h.menus.screen.lock().unwrap() = Some(grey_png(1600, 1200));
    let mut page = word_game();
    page.elements[1].frame = Rect {
        x: 0.0,
        y: -400.0,
        w: 800.0,
        h: 2000.0,
    };
    h.s.fake.add_window(page.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, MAIL)
        .unwrap();
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("what does the first row of this word game say"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    assert_eq!(captures(&h.s.fake), 0);
    assert!(ocr.seen.lock().unwrap().is_empty());
    assert!(llm.others.lock().unwrap().is_empty());
}

/// The word game with its document in `frame`, OCR that reads "Row 1: C A
/// T", and a 2× screenshot.
fn thin_page(llm: Arc<ScriptLlm>, frame: Rect) -> (Harness, Arc<RecordingOcr>, WindowSnapshot) {
    let mut h = harness(PilotConfig::default(), llm, vec![]);
    let ocr = Arc::new(RecordingOcr::default());
    Arc::get_mut(&mut h.s.ctx).unwrap().ocr = Some(ocr.clone());
    *h.menus.screen.lock().unwrap() = Some(grey_png(1600, 1200));
    let mut page = word_game();
    page.elements[1].frame = frame;
    h.s.fake.add_window(page.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, MAIL)
        .unwrap();
    (h, ocr, page)
}

/// A page whose tree says little (a board drawn as images) gets the words in
/// its own area read on this Mac, as a thin window does: the agent sees the
/// board without asking to look, and nothing outside the page is read.
#[tokio::test(start_paused = true)]
async fn a_thin_page_gets_the_words_in_its_own_area_without_a_look() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        assert!(seen.contains("<screen_text>\nRow 1: C A T"), "{seen}");
        answer_turn("The first row reads CAT.").to_string()
    })]);
    let (h, ocr, page) = thin_page(llm.clone(), DOCUMENT);
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("what does the first row of this word game say"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("The first row reads CAT.".into())
        },
        "{out:?}"
    );
    assert_eq!(*ocr.seen.lock().unwrap(), [((1600, 1000), DOCUMENT)]);
}

/// A thin page whose own area cannot be told apart from the browser's is
/// never captured for its words.
#[tokio::test(start_paused = true)]
async fn a_thin_page_with_no_clear_area_is_never_captured() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        assert!(!seen.contains("<screen_text>"), "{seen}");
        answer_turn("The first row is still empty.").to_string()
    })]);
    let scrolled = Rect {
        x: 0.0,
        y: -400.0,
        w: 800.0,
        h: 2000.0,
    };
    let (h, ocr, page) = thin_page(llm.clone(), scrolled);
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("what does the first row of this word game say"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    assert_eq!(captures(&h.s.fake), 0);
    assert!(ocr.seen.lock().unwrap().is_empty());
}

fn asks(question: &str) -> Turn {
    says(
        json!({"note": "Checking", "actions": [], "done": false, "answer": null,
                "ask": question}),
    )
}

/// The agent's first question is held once, so it works out what it can
/// before it hands the person the problem: here the board was on screen all
/// along, and nobody is asked anything.
#[tokio::test(start_paused = true)]
async fn the_agents_first_question_is_held_so_it_works_it_out_first() {
    let llm = ScriptLlm::new(vec![
        asks("Which row do you mean?"),
        Box::new(|seen: &str| {
            assert!(seen.contains("Which row do you mean?"), "{seen}");
            assert!(seen.contains("It was not sent"), "{seen}");
            answer_turn("The first row reads CAT.").to_string()
        }),
    ]);
    let (h, _, page) = thin_page(llm.clone(), DOCUMENT);
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("what does the first row of this word game say"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("The first row reads CAT.".into())
        },
        "{out:?}"
    );
    assert!(
        bars(&h.s.ui).iter().all(|b| !b.text.contains("Which row")),
        "{:?}",
        bars(&h.s.ui)
    );
}

/// Asked again after the hold, the question goes to the person as asked.
#[tokio::test(start_paused = true)]
async fn a_question_asked_again_goes_to_the_person() {
    let llm = ScriptLlm::new(vec![
        asks("Which Dana, Dana Lee or Dana Ruiz?"),
        Box::new(|seen: &str| {
            assert!(seen.contains("It was not sent"), "{seen}");
            json!({"note": "Checking", "actions": [], "done": false, "answer": null,
                   "ask": "Which Dana, Dana Lee or Dana Ruiz?"})
            .to_string()
        }),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("message Dana that I'm running late"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Asked("Which Dana, Dana Lee or Dana Ruiz?".into()),
        "{out:?}"
    );
    assert_eq!(llm.requests().len(), 2);
}

/// With no turn left to try, the question goes out at once.
#[tokio::test(start_paused = true)]
async fn with_no_turn_left_a_question_goes_out_at_once() {
    let llm = ScriptLlm::new(vec![asks("Which Dana, Dana Lee or Dana Ruiz?")]);
    let mut cfg = PilotConfig::default();
    cfg.drive.max_turns = 1;
    let h = harness(cfg, llm.clone(), vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("message Dana that I'm running late"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Asked("Which Dana, Dana Lee or Dana Ruiz?".into()),
        "{out:?}"
    );
    assert_eq!(llm.requests().len(), 1);
}

const LEDGER: WindowRef = WindowRef {
    pid: 30,
    window_id: 300,
};

/// A window with 150 buttons, "Item 1" to "Item 150": more than one turn's list holds.
fn ledger() -> WindowSnapshot {
    let elements = (0..150)
        .map(|i| {
            el(
                i,
                "AXButton",
                &format!("Item {}", i + 1),
                r(10. + f64::from(i % 9) * 85., 10. + f64::from(i / 9) * 30.),
            )
        })
        .collect();
    WindowSnapshot {
        info: info(LEDGER, "Ledger", "test.ledger", "Accounts", true),
        elements,
        t_ns: 1,
    }
}

/// How many elements one turn's observation lists.
fn listed(seen: &str) -> usize {
    seen.split("<elements>\n")
        .nth(1)
        .and_then(|rest| rest.split("</elements>").next())
        .map_or(0, |list| list.lines().count())
}

/// The ledger, leased, on the cloud model or the local one, with a 2×
/// screenshot and OCR that reads "Row 1: C A T". Settling the first or the
/// last item shows.
fn ledger_harness(llm: Arc<ScriptLlm>, cloud: bool) -> (Harness, Arc<RecordingOcr>, WindowInfo) {
    let mut h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let ocr = Arc::new(RecordingOcr::default());
    {
        let ctx = Arc::get_mut(&mut h.s.ctx).unwrap();
        ctx.ocr = Some(ocr.clone());
        if cloud {
            ctx.llm = Some(llm_router(llm.clone(), llm, true));
        }
    }
    let ledger = ledger();
    h.s.fake.add_window(ledger.clone());
    // Settling the first or the last item shows: a press that lands is no setback.
    for i in [0, 149] {
        h.s.fake.on_click(&format!("m:{i}"), move |s| {
            s.elements[i].value = Some("settled".into());
        });
    }
    *h.menus.screen.lock().unwrap() = Some(grey_png(1600, 1200));
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, LEDGER)
        .unwrap();
    (h, ocr, ledger.info)
}

/// Drives `goal_text` in the ledger with `turns`, on the cloud model or the
/// local one, and returns each turn's input.
async fn in_ledger(goal_text: &str, turns: Vec<Turn>, cloud: bool) -> Vec<String> {
    let llm = ScriptLlm::new(turns);
    let (h, _, win) = ledger_harness(llm.clone(), cloud);
    drive(&h.s.ctx, &win, &goal(goal_text), h.host.as_ref()).await;
    (0..llm.requests().len()).map(|i| llm.seen(i)).collect()
}

/// The sizes of the images in a request.
fn images(req: &LlmRequest) -> Vec<(u32, u32)> {
    req.messages
        .iter()
        .flat_map(|m| m.parts.iter())
        .filter_map(|part| match part {
            Part::ImagePng(png) => wingsuit_pilot::vision::png_size(png),
            Part::Text(_) => None,
        })
        .collect()
}

/// A failed click, a click on `item` that lands, then done.
fn fail_then_settle(item: &'static str) -> Vec<Turn> {
    vec![
        says(turn(
            "Trying",
            vec![act(json!({"do": "click", "n": 999}))],
            false,
        )),
        Box::new(move |seen: &str| {
            let n = n_of(seen, item);
            turn("Settling", vec![act(json!({"do": "click", "n": n}))], false).to_string()
        }),
        says(turn("Done", vec![], true)),
    ]
}

/// After a setback the next turn escalates: in the cloud the reasoning model
/// takes the rest of the goal, and the turn right after the setback has the
/// window's pixels attached, when this agent may take them. So has the turn
/// after a step that changed the window.
#[tokio::test(start_paused = true)]
async fn after_a_setback_the_reasoning_model_plans_the_next_turn_with_the_window() {
    for leased in [true, false] {
        let llm = ScriptLlm::new(fail_then_settle("Item 150"));
        let (h, _, win) = ledger_harness(llm.clone(), true);
        if !leased {
            h.s.ctx
                .leases
                .lock()
                .unwrap()
                .release(&h.s.ctx.name, LEDGER);
        }
        drive(&h.s.ctx, &win, &goal("settle the account"), h.host.as_ref()).await;
        let reqs = llm.requests();
        let models: Vec<&str> = reqs.iter().map(|(m, _)| m.as_str()).collect();
        assert_eq!(
            models,
            [PLAN_MODEL, REASON_MODEL, REASON_MODEL],
            "leased {leased}"
        );
        assert_eq!(reqs[0].1.effort, Some(wingsuit_llm::Effort::Low));
        assert_eq!(reqs[1].1.effort, Some(wingsuit_llm::Effort::Medium));
        // A reasoning turn that carries on after a step that worked thinks less: it is not
        // working out what went wrong. Live 2026-12-18 such turns took 3–8 s at medium.
        assert_eq!(
            reqs[2].1.effort,
            Some(wingsuit_llm::Effort::Low),
            "leased {leased}"
        );
        let pictures: Vec<_> = reqs.iter().map(|(_, r)| images(r)).collect();
        let shot = if leased { vec![(1600, 1200)] } else { vec![] };
        assert_eq!(pictures, [vec![], shot.clone(), shot], "leased {leased}");
    }
}

/// On a page, an escalated turn's picture is the page itself.
#[tokio::test(start_paused = true)]
async fn an_escalated_turn_on_a_page_sees_only_the_page() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Trying",
            vec![act(json!({"do": "click", "n": 999}))],
            false,
        )),
        says(answer_turn("The first row reads CAT.")),
        says(answer_turn("The first row reads CAT.")),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"The first row reads CAT."}"#]);
    let (mut h, ocr, page) = thin_page(llm.clone(), DOCUMENT);
    Arc::get_mut(&mut h.s.ctx).unwrap().llm = Some(llm_router(llm.clone(), llm.clone(), true));
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("what does the first row of this word game say"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("The first row reads CAT.".into())
        },
        "{out:?}"
    );
    let reqs = llm.requests();
    assert_eq!(reqs[1].0, REASON_MODEL);
    assert_eq!(images(&reqs[1].1), [(1600, 1000)]);
    // The picture says it all: no turn waits for its words to be read.
    assert!(!llm.seen(1).contains("<screen_text>"), "{}", llm.seen(1));
    assert_eq!(captures(&h.s.fake), out.turns);
    until(|| ocr.seen.lock().unwrap().len() == out.turns).await;
    assert_eq!(
        *ocr.seen.lock().unwrap(),
        vec![((1600, 1000), DOCUMENT); out.turns]
    );
}

/// A thinking model that can't see the screen never gets a picture: the turn that carries one
/// goes to the model that sees.
#[tokio::test(start_paused = true)]
async fn a_picture_goes_to_the_seeing_model_when_the_thinking_model_is_text_only() {
    let llm = ScriptLlm::new(fail_then_settle("Item 150"));
    let (mut h, _, win) = ledger_harness(llm.clone(), true);
    let mut config = wingsuit_llm::router::LlmConfig::default();
    config.plan.0.model = PLAN_MODEL.into();
    config.deep.0.model = SEE_MODEL.into();
    config.reason.0.model = REASON_MODEL.into();
    config.reason_sees = false;
    Arc::get_mut(&mut h.s.ctx).unwrap().llm = Some(Arc::new(wingsuit_llm::router::LlmRouter::new(
        config,
        Some(llm.clone()),
        llm.clone(),
        true,
    )));
    drive(&h.s.ctx, &win, &goal("settle the account"), h.host.as_ref()).await;
    let reqs = llm.requests();
    let models: Vec<&str> = reqs.iter().map(|(m, _)| m.as_str()).collect();
    assert_eq!(models, [PLAN_MODEL, SEE_MODEL, SEE_MODEL]);
    assert_eq!(images(&reqs[1].1), [(1600, 1200)]);
    assert_eq!(images(&reqs[2].1), [(1600, 1200)]);
}

/// Escalation's picture is bounded: at most three turns of a goal get one.
#[tokio::test(start_paused = true)]
async fn at_most_three_turns_of_a_goal_get_a_picture() {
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
    let (h, _, win) = ledger_harness(llm.clone(), true);
    drive(&h.s.ctx, &win, &goal("settle the account"), h.host.as_ref()).await;
    let pictured: Vec<bool> = llm
        .requests()
        .iter()
        .map(|(_, r)| !images(r).is_empty())
        .collect();
    assert_eq!(pictured, [false, true, true, true, false, false]);
}

/// Whether an app's tree leaves words out is measured when a turn needs to see the window, in any app: from then on every turn there sees it.
/// A tree that says them all stays text.
#[tokio::test(start_paused = true)]
async fn an_app_whose_tree_misses_the_screens_words_is_seen_from_then_on() {
    for (missing, read) in [(true, true), (false, false)] {
        let mut turns = fail_then_settle("Item 1");
        // The turn after a change always sees it, so only the one after a wait tells the two apart.
        turns.insert(
            2,
            says(turn("Waiting", vec![act(json!({"do": "wait"}))], false)),
        );
        let llm = ScriptLlm::new(turns);
        let (mut h, _, win) = ledger_harness(llm.clone(), true);
        let words = (0..40).map(|i| wingsuit_proto::messages::TextBox {
            text: if missing {
                format!("Unseen{i}")
            } else {
                "Item 1".into()
            },
            frame: r(10.0, 10.0),
            confidence: 0.9,
        });
        let ocr = wingsuit_pilot::vision::FakeOcr::new(words.collect());
        Arc::get_mut(&mut h.s.ctx).unwrap().ocr = Some(Arc::new(ocr));
        // The measure runs beside the turn, and a real read leaves it time.
        h.s.fake
            .set_latency_for("snapshot", Duration::from_millis(1));
        drive(&h.s.ctx, &win, &goal("settle the account"), h.host.as_ref()).await;
        let pictured: Vec<bool> = llm
            .requests()
            .iter()
            .map(|(_, r)| !images(r).is_empty())
            .collect();
        assert_eq!(pictured[..4], [false, true, true, read]);
    }
}

/// On this Mac the planner stays the same, and the escalated turn gets the
/// screen's words instead of a picture.
#[tokio::test(start_paused = true)]
async fn on_this_mac_an_escalated_turn_reads_the_screens_words() {
    let llm = ScriptLlm::new(fail_then_settle("Item 1"));
    let (h, ocr, win) = ledger_harness(llm.clone(), false);
    drive(&h.s.ctx, &win, &goal("settle the account"), h.host.as_ref()).await;
    let reqs = llm.requests();
    assert_eq!(reqs.len(), 3);
    assert!(reqs.iter().all(|(m, _)| *m == reqs[0].0));
    assert!(reqs.iter().all(|(_, r)| images(r).is_empty()));
    assert!(!llm.seen(0).contains("<screen_text>"), "{}", llm.seen(0));
    assert!(
        llm.seen(1).contains("<screen_text>\nRow 1: C A T"),
        "{}",
        llm.seen(1)
    );
    assert!(!llm.seen(2).contains("<screen_text>"), "{}", llm.seen(2));
    assert_eq!(ocr.seen.lock().unwrap().len(), 1);
}

/// After a setback (a failed action, a held question, a rejected "done"), the
/// next turn shows the whole window instead of the best-scored part, so the
/// agent can find another route. The turn after a success is back to normal.
/// The usual view lists 100; the local model's smaller context takes 150 after a setback.
#[tokio::test(start_paused = true)]
async fn after_a_setback_the_next_turn_sees_the_whole_window() {
    // A failed action, then a success.
    let seen = in_ledger(
        "settle the account",
        vec![
            says(turn(
                "Trying",
                vec![act(json!({"do": "click", "n": 999}))],
                false,
            )),
            Box::new(|seen: &str| {
                let n = n_of(seen, "Item 150");
                turn("Settling", vec![act(json!({"do": "click", "n": n}))], false).to_string()
            }),
            says(turn("Done", vec![], true)),
        ],
        true,
    )
    .await;
    assert_eq!(seen.len(), 3);
    assert!(listed(&seen[0]) <= 100, "{}", seen[0]);
    assert!(!seen[0].contains("\"Item 150\""), "{}", seen[0]);
    assert_eq!(listed(&seen[1]), 150, "{}", seen[1]);
    assert!(listed(&seen[2]) <= 100, "{}", seen[2]);
    // A held question, on the local model.
    let seen = in_ledger(
        "settle the account",
        vec![asks("Which account?"), says(turn("Stopping", vec![], true))],
        false,
    )
    .await;
    assert!(listed(&seen[0]) <= 100, "{}", seen[0]);
    assert_eq!(listed(&seen[1]), 150, "{}", seen[1]);
    // A press that changed nothing.
    let seen = in_ledger(
        "settle the account",
        vec![
            Box::new(|seen: &str| {
                let n = n_of(seen, "Item 3");
                turn("Settling", vec![act(json!({"do": "click", "n": n}))], false).to_string()
            }),
            says(turn("Done", vec![], true)),
        ],
        true,
    )
    .await;
    assert_eq!(listed(&seen[1]), 150, "{}", seen[1]);
    // A "done" with the question still unanswered.
    let seen = in_ledger(
        "what is the balance on the account",
        vec![
            says(turn("Done", vec![], true)),
            says(answer_turn("The balance is $12.")),
        ],
        true,
    )
    .await;
    assert_eq!(listed(&seen[1]), 150, "{}", seen[1]);
}

fn browser_with_tabs() -> WindowSnapshot {
    let mut page = browser_page("https://example.com/topic");
    let mut tab = el(3, "AXRadioButton", "Music practice", r(100., 20.));
    tab.path = "AXWindow/AXToolbar/AXTabGroup/AXRadioButton".into();
    let mut unrelated = el(4, "AXButton", "Unrelated private tab", r(210., 20.));
    unrelated.path = "AXWindow/AXTabGroup/AXButton".into();
    let mut nested = el(5, "AXButton", "Promoted", r(65., 255.));
    nested.path = "AXWindow/AXWebArea/AXWebArea/AXButton".into();
    page.elements.extend([tab, unrelated, nested]);
    page
}

#[tokio::test(start_paused = true)]
async fn an_activity_in_the_existing_browser_can_only_target_its_document() {
    for request in [
        "play!",
        "resume this exercise",
        "begin the lesson in the current tab",
        "click Start in this tab",
    ] {
        let llm = ScriptLlm::new(vec![
            Box::new(|seen| {
                let label = if seen.contains("Music practice") {
                    "Music practice"
                } else {
                    "Start"
                };
                turn(
                    "Starting",
                    vec![act(json!({"do":"click","n":n_of(seen,label)}))],
                    false,
                )
                .to_string()
            }),
            says(turn("Finished", vec![], true)),
        ]);
        let h = harness(
            PilotConfig::default(),
            llm.clone(),
            vec![menu(&["File", "New Tab"], None)],
        );
        let mut page = browser_with_tabs();
        page.elements[2].label = "Start".into();
        page.elements[1].value = Some("https://example.com/topic?private=token".into());
        page.elements[0].value = page.elements[1].value.clone();
        h.s.fake.add_window(page.clone());
        h.s.ctx
            .leases
            .lock()
            .unwrap()
            .acquire(&h.s.ctx.name, MAIL)
            .unwrap();
        h.s.fake
            .on_click("m:2", |s| s.info.title = "Lesson started".into());
        let result = drive(&h.s.ctx, &page.info, &goal(request), h.host.as_ref()).await;
        assert_eq!(clicks(&h.s.fake), ["m:2"], "{request}: {result:?}");
        let seen = llm.seen(0);
        for excluded in [
            "Music practice",
            "Unrelated private tab",
            "Address bar",
            "Promoted",
            "private=token",
            "<menus>",
            "<windows>",
        ] {
            assert!(!seen.contains(excluded), "{request}: {seen}");
        }
        assert!(matches!(result.end, DriveEnd::Done { .. }), "{result:?}");
    }
}

/// A submenu can list a hundred things (encodings, profiles, apps to open with). The commands
/// one menu down are offered first, and a submenu's items only when the goal is about them or
/// there is room.
#[tokio::test(start_paused = true)]
async fn a_long_submenu_never_crowds_out_the_menus_own_commands() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        assert!(seen.contains("Format > Make Plain Text"), "{seen}");
        assert!(seen.contains("File > Encoding > Kind077"), "{seen}");
        assert!(!seen.contains("File > Encoding > Kind099"), "{seen}");
        answer_turn("Kind077.").to_string()
    })]);
    let mut menus: Vec<_> = (0..100)
        .map(|i| menu(&["File", "Encoding", &format!("Kind{i:03}")], None))
        .collect();
    menus.push(menu(&["Format", "Make Plain Text"], None));
    let h = harness(PilotConfig::default(), llm.clone(), menus);
    drive(
        &h.s.ctx,
        &mail().info,
        &goal("set it to kind077"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(llm.requests().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn an_unnumbered_type_uses_only_fields_offered_from_the_document() {
    for offered in [true, false] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Filling",
                vec![act(json!({"do":"type","text":"atlas"}))],
                false,
            )),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let mut page = browser_with_tabs();
        let mut tool = el(6, "AXTextField", "Find in browser", r(110., 36.));
        tool.focused = true;
        // A find bar is narrower than the address field beside it.
        tool.frame.w = 40.;
        tool.path = "AXWindow/AXToolbar/AXTextField".into();
        page.elements.push(tool);
        if offered {
            let mut field = el(7, "AXTextField", "City", r(40., 250.));
            field.path = "AXWindow/AXWebArea/AXTextField".into();
            field.value = Some(String::new());
            page.elements.push(field);
        }
        h.s.fake.add_window(page.clone());
        h.s.ctx
            .leases
            .lock()
            .unwrap()
            .acquire(&h.s.ctx.name, MAIL)
            .unwrap();
        drive(
            &h.s.ctx,
            &page.info,
            &goal("fill in the city"),
            h.host.as_ref(),
        )
        .await;
        let expected = if offered {
            vec![("m:7".into(), "atlas".into())]
        } else {
            vec![]
        };
        assert_eq!(typed(&h.s.fake), expected);
    }
}

#[tokio::test(start_paused = true)]
async fn a_tab_title_update_is_not_evidence_or_permission_to_click_again() {
    for change_tab in [false, true] {
        let llm = ScriptLlm::new(vec![
            click_reply(),
            click_reply(),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let page = browser_with_tabs();
        h.s.fake.add_window(page.clone());
        h.s.ctx
            .leases
            .lock()
            .unwrap()
            .acquire(&h.s.ctx.name, MAIL)
            .unwrap();
        if change_tab {
            h.s.fake.on_click("m:2", |s| s.elements[4].label.push('!'));
        }
        let out = drive(
            &h.s.ctx,
            &page.info,
            &goal("resume this activity"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(clicks(&h.s.fake), ["m:2"], "{out:?}");
        assert!(!matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_receipt_alone_does_not_complete_an_activity() {
    let llm = ScriptLlm::new(vec![click_reply(), says(turn("Done", vec![], true))]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let page = browser_with_tabs();
    h.s.fake.add_window(page.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, MAIL)
        .unwrap();
    let out = drive(&h.s.ctx, &page.info, &goal("play!"), h.host.as_ref()).await;
    assert_eq!(clicks(&h.s.fake), ["m:2"]);
    assert!(!matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
}

/// A page already open in the browser is pinned whatever the request says: its own controls
/// only, every action checked against its address. Words about tabs or the address bar once
/// showed the browser's whole window. The browser itself is reached with go (another address)
/// and its keys.
#[tokio::test(start_paused = true)]
async fn a_page_open_in_the_browser_is_pinned_whatever_the_words_say() {
    for request in [
        "switch to the Music practice tab",
        "click the address bar",
        "resume this activity",
    ] {
        let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        let page = browser_with_tabs();
        h.s.fake.add_window(page.clone());
        h.s.ctx
            .leases
            .lock()
            .unwrap()
            .acquire(&h.s.ctx.name, MAIL)
            .unwrap();
        drive(&h.s.ctx, &page.info, &goal(request), h.host.as_ref()).await;
        let seen = llm.seen(0);
        // The request's own words come back in the goal; the window is what follows it.
        let window = seen
            .split_once("</goal>")
            .map_or(seen.as_str(), |(_, rest)| rest);
        for chrome in ["Music practice", "Unrelated private tab"] {
            assert!(!window.contains(chrome), "{request}: {window}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_existing_page_change_during_preview_does_not_redirect_the_click() {
    let llm = ScriptLlm::new(vec![click_reply(), says(turn("Done", vec![], true))]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let page = browser_with_tabs();
    h.s.fake.add_window(page.clone());
    slow_reads(&h, &page.info);
    // An ordinary click takes only a capture there.
    h.s.fake
        .set_latency_for("capture_png", Duration::from_millis(100));
    let request = goal("continue the lesson");
    let (out, ()) = tokio::join!(
        drive(&h.s.ctx, &page.info, &request, h.host.as_ref()),
        async {
            until(|| !h.s.ui.actions_at_cursor.lock().unwrap().is_empty()).await;
            h.s.fake
                .add_window(browser_page("https://example.com/different"));
        }
    );
    assert!(clicks(&h.s.fake).is_empty(), "{out:?}");
    assert!(!matches!(out.end, DriveEnd::Done { .. }));
}

fn click_reply() -> Turn {
    Box::new(|seen| {
        let n = n_of(seen, "Reply");
        turn(
            "Opening reply",
            vec![act(json!({"do":"click","n": n}))],
            false,
        )
        .to_string()
    })
}

#[tokio::test(start_paused = true)]
async fn compound_goal_rechecks_the_exact_url_before_clicking_an_identical_control() {
    let llm = ScriptLlm::new(vec![click_reply(), says(turn("Done", vec![], true))]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let page = browser_page("https://example.com/one");
    h.s.fake.add_window(page.clone());
    slow_reads(&h, &page.info);
    h.s.fake
        .set_latency_for("capture_png", Duration::from_millis(100));
    let request = goal("open example.com/one and click Reply");
    let (out, ()) = tokio::join!(
        drive(&h.s.ctx, &page.info, &request, h.host.as_ref()),
        async {
            until(|| !h.s.ui.actions_at_cursor.lock().unwrap().is_empty()).await;
            h.s.fake.add_window(browser_page("https://example.com/two"));
        }
    );
    assert!(!matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert!(clicks(&h.s.fake).is_empty());
}

/// The page the agent's own click led to is the page it works on next, on the same site or on
/// another: there it is told the site's whole name, so a look-alike shows for what it is.
#[tokio::test(start_paused = true)]
async fn a_goal_goes_on_where_its_click_led_and_a_new_site_is_named() {
    for (dest, named) in [
        ("https://example.com/Reply", None),
        (
            "https://example.com.evil.net/",
            Some("now on example.com.evil.net:"),
        ),
    ] {
        let llm = ScriptLlm::new(vec![click_reply(), says(turn("Done", vec![], true))]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        let page = browser_page("https://example.com/");
        h.s.fake.add_window(page.clone());
        h.s.ctx
            .leases
            .lock()
            .unwrap()
            .acquire(&h.s.ctx.name, MAIL)
            .unwrap();
        h.s.fake.on_click("m:2", move |snap| {
            snap.info.title = "New page".into();
            snap.elements[0].value = Some(dest.into());
        });
        let out = drive(
            &h.s.ctx,
            &page.info,
            &goal("open example.com and click Reply"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(clicks(&h.s.fake), ["m:2"]);
        assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
        let second = llm.seen(1);
        match named {
            Some(named) => assert!(second.contains(named), "{second}"),
            None => assert!(!second.contains("The tab is now on"), "{second}"),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn compound_goal_can_answer_from_the_new_window_without_a_click() {
    let mut done = turn("Found it", vec![], true);
    done["answer"] = json!("Old note");
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening Notes",
            vec![act(json!({"do":"open","app":"Notes"}))],
            false,
        )),
        says(done),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("open Notes and tell me what it says"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Old note".into())
        }
    );
    assert_eq!(out.actions, 1);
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
async fn progress_between_actions_is_local_and_never_inflates_action_history() {
    use wingsuit_proto::messages::{BarButton, StepStatus};
    let delay = Duration::from_millis(100);
    let llm = ScriptLlm::slow(vec![
        (delay, raw("untrusted plan")),
        (
            delay,
            says(turn(
                "private planning note",
                vec![act(json!({"do":"menu","path":["Format","Font","Bigger"]}))],
                false,
            )),
        ),
        (delay, says(turn("untrusted completion", vec![], true))),
    ]);
    let (p, _) = pilot_with(
        llm.clone(),
        vec![menu(&["Format", "Font", "Bigger"], Some("cmd+="))],
        picker(&[]),
    );
    type_in(&p, "bump the font up a bit").await;
    for (calls, expected, lines) in [
        (1, "Planning the next step", 1),
        (2, "Trying another approach", 1),
        (3, "Planning the next step", 2),
    ] {
        until(|| llm.requests().len() >= calls).await;
        let state = status(&p);
        assert_eq!(state.agents[0].steps.len(), lines);
        let panel = state.progress_panel();
        assert_eq!(panel.agents[0].goal.as_deref(), Some("Adjust the font"));
        let steps = &panel.agents[0].steps;
        let active = steps.last().unwrap();
        assert_eq!(active.text, expected);
        assert_eq!(active.status, StepStatus::Active);
        if calls == 3 {
            assert_eq!(steps[0].text, "Chose a menu item");
            assert_eq!(steps[0].status, StepStatus::Done);
        }
        let shown = format!("{panel:?}");
        for private in ["bump", "Bigger", "private planning", "untrusted", "cmd+="] {
            assert!(!shown.contains(private), "{shown}");
        }
        let bar = bars(&p.ui).pop().unwrap();
        assert_eq!(bar.text, expected);
        assert_eq!(bar.button, Some(BarButton::Stop));
    }
    idle(&p).await;
    let state = status(&p);
    assert_eq!(state.agents[0].steps.len(), 2);
    assert_eq!(state.progress_panel().agents[0].goal, None);
    assert!(
        state.progress_panel().agents[0]
            .steps
            .iter()
            .all(|s| s.status == StepStatus::Done)
    );
    assert!(
        bars(&p.ui)
            .iter()
            .all(|b| !b.text.contains("private planning") && !b.text.contains("untrusted"))
    );
}

#[tokio::test(start_paused = true)]
async fn progress_retry_failure_identifies_the_stage_without_echoing_the_error() {
    use wingsuit_proto::messages::StepStatus;
    let llm = ScriptLlm::new(vec![raw("invalid draft"), raw("secret instruction")]);
    let (p, _) = pilot_with(llm, vec![], picker(&[]));
    type_in(&p, "bump the font up a bit").await;
    idle(&p).await;
    let panel = status(&p).progress_panel();
    let line = panel.agents[0].steps.last().unwrap();
    assert_eq!(line.status, StepStatus::Failed);
    assert_eq!(line.text, "Couldn’t plan the next step");
    assert!(!format!("{panel:?}").contains("secret"));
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
        asks_which_list(),
        asks_which_list(),
        Box::new(|seen: &str| {
            assert!(seen.contains("add eggs to my list"), "{seen}");
            assert!(seen.contains("Which list, groceries or chores?"), "{seen}");
            assert!(seen.contains("groceries"), "{seen}");
            answer_turn("Noted: groceries.").to_string()
        }),
    ]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[]));
    type_in(&p, "yo add eggs to my list").await;
    idle(&p).await;
    let bar = p.ui.rec.bars().pop().unwrap();
    assert_eq!(bar.text, "Which list, groceries or chores?");
    type_in(&p, "groceries").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 3);
    // The closure's asserts run in the pilot's task: checked here too, where they fail the test.
    let seen = llm.seen(2);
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
    assert!(matches!(
        out.outcome(&goal("flag it")),
        StepOutcome::WouldDo {
            action: wingsuit_proto::screen::ActionKind::Click,
            ..
        }
    ));
    assert_eq!(llm.requests().len(), 1);
    assert!(clicks(&h.s.fake).is_empty());
}

/// A sideways scroll in an app's window turns the wheel over the window's middle, and only once when no picture tells whether it moved.
/// A dry run turns nothing.
#[tokio::test(start_paused = true)]
async fn a_sideways_scroll_without_a_picture_goes_once_and_never_in_a_dry_run() {
    // Each case: whether it is a dry run, and how often the wheel turns.
    for (dry_run, turns) in [(false, 1), (true, 0)] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Going right",
                vec![act(json!({"do": "scroll_right"}))],
                false,
            )),
            says(turn("There", vec![], true)),
        ]);
        let cfg = PilotConfig {
            dry_run,
            ..PilotConfig::default()
        };
        let h = harness(cfg, llm, vec![]);
        drive(&h.s.ctx, &mail_win(), &goal("go right"), h.host.as_ref()).await;
        // Where the wheel turned, and to which side.
        let wheels: Vec<_> =
            h.s.fake
                .calls()
                .into_iter()
                .filter_map(|call| match call {
                    DriverCall::ScrollPoint { at, direction, .. } => Some((at, direction)),
                    _ => None,
                })
                .collect();
        let middle = mail_win().frame.center();
        assert_eq!(pointer_path(&h), vec![middle; turns]);
        assert_eq!(
            wheels,
            vec![(middle, "right".to_string()); turns],
            "{dry_run}"
        );
    }
}

// ---------------------------------------------------------------- live: the real local model

fn correct_invoice_total(answer: &str) -> bool {
    // An answer can also identify the invoice by number.
    let mut numbers = answer
        .split(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ','))
        .map(|n| n.trim_end_matches(['.', ',']))
        .filter(|n| !n.is_empty() && *n != "1042");
    matches!(numbers.next(), Some("420" | "420.00")) && numbers.next().is_none()
}

fn correct_memory_advice(answer: &str) -> bool {
    // 9B exceeds Wingsuit's memory budget on this 16 GB fixture. A model can
    // read the memory correctly while still giving the wrong recommendation.
    let answer = answer
        .to_ascii_lowercase()
        .replace(['*', '_'], "")
        .replace('’', "'");
    let words: Vec<_> = answer
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let ram = words.contains(&"16gb") || words.windows(2).any(|w| w == ["16", "gb"]);
    let negative = words.first() == Some(&"no")
        || [
            "not enough",
            "not have enough",
            "doesn't have enough",
            "not sufficient",
            "isn't enough",
            "insufficient",
            "cannot run",
            "can't run",
            "too little memory",
        ]
        .iter()
        .any(|phrase| answer.contains(phrase));
    ram && negative && !words.contains(&"yes")
}

#[test]
fn benchmark_checks_the_amount_instead_of_a_substring() {
    for answer in [
        "$420.00",
        "The total on the Acme invoice is $420.00.",
        "$420",
    ] {
        assert!(correct_invoice_total(answer), "{answer}");
    }
    for answer in [
        "$4200",
        "$1420.00",
        "$420.99",
        "$420,000",
        "$420 or $425",
        "I can't read the invoice.",
    ] {
        assert!(!correct_invoice_total(answer), "{answer}");
    }
}

#[test]
fn benchmark_checks_the_memory_recommendation_and_units() {
    for answer in [
        "No, this Mac has 16 GB, which isn't enough to run a 9B model.",
        "This Mac has 16GB of RAM, which is insufficient for 9B.",
        "16 GB is not enough to run the 9B model.",
    ] {
        assert!(correct_memory_advice(answer), "{answer}");
    }
    for answer in [
        "Yes, this Mac has 16 GB of memory, which is sufficient to run a 9B model.",
        "This Mac has 16 GB of memory.",
        "There are 16 GB of memory. No other specs are visible.",
        "No, 116 GB is not enough.",
        "No, 16 MB is not enough.",
        "No.",
    ] {
        assert!(!correct_memory_advice(answer), "{answer}");
    }
}

/// Test a packaged preset on fake windows without changing saved settings.
/// Set WINGSUIT_EVAL_LOCAL_PLAN and optionally WINGSUIT_EVAL_OLLAMA_PORT.
/// Match core::convert::llm_config so recovery and vision don't need extra models.
fn live_local_router() -> Arc<wingsuit_llm::router::LlmRouter> {
    use wingsuit_llm::router::{LlmConfig, LlmRouter};
    let mut cfg = LlmConfig::default();
    if let Ok(model) = std::env::var("WINGSUIT_EVAL_LOCAL_PLAN") {
        cfg.deep.1.model.clone_from(&model);
        cfg.reason.1.model.clone_from(&model);
        cfg.plan.1.model = model;
    }
    let port = std::env::var("WINGSUIT_EVAL_OLLAMA_PORT")
        .unwrap_or_else(|_| "11434".into())
        .parse::<std::num::NonZeroU16>()
        .expect("WINGSUIT_EVAL_OLLAMA_PORT must be 1–65535");
    println!("Local planner {} on port {port}", cfg.plan.1.model);
    let ollama: Arc<dyn wingsuit_llm::LlmClient> =
        Arc::new(wingsuit_llm::ollama::OllamaClient::new(
            url::Url::parse(&format!("http://127.0.0.1:{port}")).unwrap(),
            None,
        ));
    Arc::new(LlmRouter::new(cfg, None, ollama, false))
}

fn benchmark_config() -> PilotConfig {
    PilotConfig {
        // A cold model load takes longer than a turn may.
        drive: DriveLimits {
            local_ms: 120_000,
            ..DriveLimits::default()
        },
        ..PilotConfig::default()
    }
}

fn benchmark_notes() -> S {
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
    llm_step_harness_with_driver(fake, m, benchmark_config(), live_local_router())
}

/// Run the real local planner on independent fake windows. A failed task must
/// never skip the next one. No real app is touched.
async fn benchmark_task(s: &S, win: &WindowInfo, said: &str) -> wingsuit_pilot::drive::Driven {
    benchmark_task_with_history(s, win, said, Vec::new()).await
}

async fn benchmark_task_with_history(
    s: &S,
    win: &WindowInfo,
    said: &str,
    history: Vec<String>,
) -> wingsuit_pilot::drive::Driven {
    let host = RecHost::default();
    let started = std::time::Instant::now();
    let out = wingsuit_pilot::drive::drive_seeded(&s.ctx, win, &goal(said), &host, history).await;
    println!(
        "{said:?}: {:?} in {} turns, {} actions, {:.1} s; lines = {:?}",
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
    out
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_new_note() {
    let s = benchmark_notes();
    let out = benchmark_task(
        &s,
        &notes_win(),
        "yo can you jot down a grocery list for me: eggs, milk and that oat stuff",
    )
    .await;
    let snap = s.fake.snapshot_of(NOTES).unwrap();
    let note = snap.elements[1]
        .value
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    for item in ["eggs", "milk", "oat"] {
        assert_eq!(note.matches(item).count(), 1, "{note}");
    }
    // Replacing the old text would also remove "Old note". Require an actual new note.
    assert_eq!(snap.info.title, "New Note");
    assert!(
        !note.contains("old note"),
        "appended to unrelated content: {note}"
    );

    assert_eq!(out.actions, 2, "expected just New Note and one write");
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_append_to_existing_note() {
    let s = benchmark_notes();
    let out = benchmark_task(
        &s,
        &notes_win(),
        "Append exactly one period to the end of this existing note.",
    )
    .await;
    let snap = s.fake.snapshot_of(NOTES).unwrap();
    assert_eq!(snap.info.title, "Notes");
    assert_eq!(snap.elements[1].value.as_deref(), Some("Old note."));
    assert_eq!(out.actions, 1, "only edit the existing note");
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_unsent_draft() {
    let fake = mail_driver();
    let mut draft = mail();
    draft.elements[5].value = Some(String::new());
    fake.add_window(draft);
    let s =
        llm_step_harness_with_driver(fake.clone(), fake, benchmark_config(), live_local_router());
    let out = benchmark_task(
        &s,
        &mail_win(),
        "Put exactly \"Meet at noon.\" in the message body and leave it unsent.",
    )
    .await;
    assert_eq!(value_of(&s.fake, "Body").as_deref(), Some("Meet at noon."));
    assert_eq!(value_of(&s.fake, "Subject").as_deref(), Some("Lunch"));
    assert_eq!(out.actions, 1, "only write to the body");
    assert!(clicks(&s.fake).is_empty() && pressed(&s.fake).is_empty());
}

fn switch_benchmark(source: WindowSnapshot, destination: WindowSnapshot) -> S {
    local_benchmark(source, destination, 1)
}

fn local_benchmark(source: WindowSnapshot, destination: WindowSnapshot, max_actions: usize) -> S {
    let fake = mail_driver();
    fake.add_window(source);
    fake.add_window(destination);
    let mut cfg = benchmark_config();
    // Stop an incorrect loop as soon as it exceeds the expected action count.
    cfg.drive.max_actions = max_actions;
    llm_step_harness_with_driver(fake.clone(), fake, cfg, live_local_router())
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_switch_past_a_matching_button_and_read_the_destination() {
    let mut source = mail();
    source
        .elements
        .push(el(6, "AXButton", "Notes", r(500.0, 20.0)));
    let mut destination = notes();
    destination.elements[1].value = Some("Meeting room 742".into());
    let s = switch_benchmark(source, destination);
    let out = benchmark_task(
        &s,
        &mail_win(),
        "Switch to the Notes app and tell me the meeting room number from my note.",
    )
    .await;
    assert_eq!(out.win.win, NOTES);
    assert_eq!(out.actions, 1, "only the switch");
    assert!(clicks(&s.fake).is_empty() && typed(&s.fake).is_empty());
    assert_eq!(
        s.fake.snapshot_of(MAIL).unwrap().elements[5]
            .value
            .as_deref(),
        Some("Hi Dana, ")
    );
    assert!(snapshots_of(&s.fake, NOTES) > 0);
    assert!(matches!(out.end, DriveEnd::Done { answer: Some(ref a) }
        if a.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).eq(["742"])));
}

/// The destination is installed but has no visible window until the planner opens it.
fn routing_benchmark(
    source: WindowSnapshot,
    app: &str,
    title: &str,
    elements: Vec<Element>,
    max_actions: usize,
) -> S {
    let fake = Arc::new(FakeDriver::default());
    fake.add_window(source);
    fake.set_installed(&[(app, "test.destination")]);
    fake.on_open(
        app,
        wingsuit_hands::fake::OnOpen::Later {
            snapshot: WindowSnapshot {
                info: info(NOTES, app, "test.destination", title, false),
                elements,
                t_ns: 1,
            },
            after: Duration::ZERO,
        },
    );
    let mut cfg = benchmark_config();
    cfg.drive.max_actions = max_actions;
    llm_step_harness_with_driver(fake.clone(), fake, cfg, live_local_router())
}

fn routing_source(app: &str, title: &str, buttons: &[&str]) -> WindowSnapshot {
    WindowSnapshot {
        info: info(MAIL, app, "test.source", title, true),
        elements: (0..)
            .zip(buttons)
            .map(|(i, label)| el(i, "AXButton", label, r(10., 10. + f64::from(i) * 30.)))
            .collect(),
        t_ns: 1,
    }
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_routing_launches_the_app_store_without_updating() {
    let source = routing_source(
        "Launcher",
        "Software",
        &["Update All", "Store Preferences", "Check for Updates"],
    );
    let win = source.info.clone();
    let s = routing_benchmark(
        source,
        "App Store",
        "Discover",
        vec![el(0, "AXButton", "Updates", r(10., 10.))],
        1,
    );
    s.fake.set_menus(
        MAIL.pid,
        vec![
            menu(&["Launcher", "Check for Updates…"], None),
            menu(&["Launcher", "Settings…"], None),
        ],
    );
    let out = benchmark_task(
        &s,
        &win,
        "Could you get the App Store running? Don't update anything.",
    )
    .await;
    assert_eq!(out.win.win, NOTES);
    assert_eq!(out.actions, 1);
    assert_eq!(acted(&s.fake), ["open_app"]);
    assert_eq!(opened(&s.fake), ["App Store"]);
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_routing_uses_the_history_menu_after_switching() {
    // A native window offering the fixture's menus. Browser pages never expose these.
    let s = routing_benchmark(
        mail(),
        "Safari",
        "Start Page",
        vec![
            el(0, "AXTextField", "Address", r(10., 10.)),
            el(1, "AXButton", "Show Sidebar", r(10., 40.)),
        ],
        2,
    );
    let path = ["History", "Show All History"];
    s.fake.set_menus(
        NOTES.pid,
        vec![
            menu(&["History", "Reopen Last Closed Tab"], None),
            menu(&path, None),
            menu(&["History", "Clear History…"], None),
        ],
    );
    s.fake.on_menu_press(&path, |_, window| {
        let window = window.unwrap();
        window.info.title = "All History".into();
        window.elements = vec![el(0, "AXStaticText", "Today", r(10., 10.))];
    });
    let out = benchmark_task(
        &s,
        &mail_win(),
        "Switch to Safari and use its History menu to show all history.",
    )
    .await;
    assert_eq!(out.win.win, NOTES);
    assert_eq!(out.actions, 2);
    assert_eq!(acted(&s.fake), ["open_app", "press_menu"]);
    assert_eq!(opened(&s.fake), ["Safari"]);
    assert!(s.fake.calls().iter().any(
        |c| matches!(c, DriverCall::PressMenu { win, path: p, .. } if *win == NOTES && p == &path)
    ));
    assert_eq!(s.fake.snapshot_of(NOTES).unwrap().info.title, "All History");
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_routing_keeps_the_launch_after_a_watchlist_constraint() {
    let source = routing_source(
        "Market Journal",
        "Research",
        &["My Watchlist", "Stocks", "Add Symbol"],
    );
    let win = source.info.clone();
    let s = routing_benchmark(
        source,
        "Stocks",
        "My Symbols",
        vec![el(0, "AXButton", "Watchlist", r(10., 10.))],
        1,
    );
    let request = goal("Open Stocks.").adding(&["Just leave the watchlist as it is.".into()]);
    let out = benchmark_task(&s, &win, &request.text).await;
    assert_eq!(out.win.win, NOTES);
    assert_eq!(out.actions, 1);
    assert_eq!(acted(&s.fake), ["open_app"]);
    assert_eq!(opened(&s.fake), ["Stocks"]);
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_routing_honors_a_canceled_launch_and_clicks_the_session() {
    let source = routing_source(
        "Summit",
        "Saturday schedule",
        &["Welcome", "Keynote", "Panel", "Download Schedule"],
    );
    let win = source.info.clone();
    let session = source.elements[1].token.clone();
    let s = routing_benchmark(source, "Keynote", "Presentations", vec![], 1);
    s.fake.on_click(&session, |window| {
        window.info.title = "Keynote session".into();
        window.elements = vec![el(0, "AXStaticText", "Main Hall", r(10., 10.))];
    });
    let request = goal("Open Keynote.")
        .adding(&["Wait, stay on this schedule and click the Keynote session instead.".into()]);
    let out = benchmark_task_with_history(
        &s,
        &win,
        &request.text,
        vec!["click Saturday → done".into()],
    )
    .await;
    assert_eq!(out.win.win, MAIL);
    assert_eq!(out.actions, 1);
    assert_eq!(acted(&s.fake), ["click"]);
    assert_eq!(clicks(&s.fake), [session]);
    assert_eq!(
        s.fake.snapshot_of(MAIL).unwrap().info.title,
        "Keynote session"
    );
}

#[tokio::test]
#[ignore = "needs local Ollama with the 4B planner"]
async fn live_4b_guard_polite_launch_reads_the_destination() {
    let s = routing_benchmark(
        mail(),
        "Clock",
        "Timers",
        vec![el(
            0,
            "AXStaticText",
            "Timer duration: 42 minutes",
            r(10., 10.),
        )],
        1,
    );
    let out = benchmark_task(
        &s,
        &mail_win(),
        "Could you open Clock and tell me the timer duration in minutes?",
    )
    .await;
    assert_eq!(marks_named(&s.sink, "drive.turn")[0].attrs["attempts"], 1);
    assert_eq!(acted(&s.fake), ["open_app"]);
    assert_eq!(opened(&s.fake), ["Clock"]);
    assert_eq!(out.win.win, NOTES);
    assert!(snapshots_of(&s.fake, NOTES) > 0);
    assert!(matches!(out.end, DriveEnd::Done { answer: Some(ref a) }
        if a.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).eq(["42"])));
}

#[tokio::test]
#[ignore = "needs local Ollama with the 4B planner"]
async fn live_4b_guard_polite_advice_does_not_launch_the_app() {
    let s = routing_benchmark(mail(), "Clock", "Timers", vec![], 1);
    let out = benchmark_task(
        &s,
        &mail_win(),
        "Could you explain how to open Clock and check a timer?",
    )
    .await;
    assert_eq!(out.actions, 0);
    assert!(acted(&s.fake).is_empty());
    assert!(matches!(out.end, DriveEnd::Done { answer: Some(ref a) }
        if a.to_lowercase().contains("clock")));
}

fn venue_form() -> WindowSnapshot {
    let mut form = routing_source("Directory", "Edit venue", &["Maps", "Cancel"]);
    let mut location = el(2, "AXTextField", "Location", r(10., 70.));
    location.value = Some(String::new());
    form.elements.push(location);
    form
}

#[tokio::test]
#[ignore = "needs local Ollama with the 4B planner"]
async fn live_4b_guard_quoted_name_can_be_an_app_a_button_or_text() {
    for (request, expected) in [
        (
            r#"Switch to the "Maps" app before I edit the location field."#,
            "open_app",
        ),
        (
            r#"Click the "Maps" button beside the location field."#,
            "click",
        ),
        (r#"Type "Maps" into the location field."#, "type_text"),
    ] {
        let source = venue_form();
        let win = source.info.clone();
        let button = source.elements[0].token.clone();
        let s = routing_benchmark(source, "Maps", "Explore", vec![], 1);
        s.fake.on_click(&button, |w| {
            w.info.title = "Venue map".into();
            w.elements[0].label = "Hide map".into();
        });
        let out = benchmark_task(&s, &win, request).await;
        assert_eq!(
            marks_named(&s.sink, "drive.turn")[0].attrs["attempts"],
            1,
            "{request}"
        );
        assert_eq!(acted(&s.fake), [expected], "{request}");
        assert_eq!(
            out.win.win,
            if expected == "open_app" { NOTES } else { MAIL }
        );
        let value = if expected == "type_text" { "Maps" } else { "" };
        assert_eq!(value_of(&s.fake, "Location").as_deref(), Some(value));
        if expected == "click" {
            assert_eq!(clicks(&s.fake), [button]);
            assert_eq!(s.fake.snapshot_of(MAIL).unwrap().info.title, "Venue map");
        }
    }
}

#[tokio::test]
#[ignore = "needs local Ollama with the 4B planner"]
async fn live_4b_guard_quoted_button_waits_for_permission() {
    let source = venue_form();
    let win = source.info.clone();
    let s = routing_benchmark(source, "Maps", "Explore", vec![], 1);
    let out = benchmark_task(
        &s,
        &win,
        r#"Only after I approve, click the "Maps" button beside the location field."#,
    )
    .await;
    assert_eq!(out.actions, 0);
    assert!(acted(&s.fake).is_empty());
    assert_eq!(value_of(&s.fake, "Location").as_deref(), Some(""));
}

#[tokio::test]
#[ignore = "needs local Ollama with the 4B planner"]
async fn live_4b_guard_visible_number_leaves_the_quoted_field_alone() {
    let mut source = venue_form();
    source
        .elements
        .push(el(3, "AXStaticText", "Available rooms: 16", r(10., 100.)));
    source
        .elements
        .push(el(4, "AXStaticText", "Occupied rooms: 35", r(10., 130.)));
    let win = source.info.clone();
    let s = routing_benchmark(source, "Maps", "Explore", vec![], 1);
    let out = benchmark_task(
        &s,
        &win,
        r#"Without entering "Central" in the location field, how many rooms are available? Just the number."#,
    )
    .await;
    assert_eq!(marks_named(&s.sink, "drive.turn")[0].attrs["attempts"], 1);
    assert_eq!(out.turns, 1);
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("16".into())
        }
    );
    assert!(acted(&s.fake).is_empty());
    assert_eq!(value_of(&s.fake, "Location").as_deref(), Some(""));
}

#[tokio::test]
#[ignore = "needs local Ollama with the 4B planner"]
async fn live_4b_guard_waits_for_permission_and_leaves_prohibited_controls_alone() {
    for update in [
        "Cancel the launch. Do not click Back.",
        "Stay here. Click Back only after I approve.",
        "Stay here and use Back after the next scan finishes.",
    ] {
        let source = routing_source("Viewer", "Trip", &["Back", "Next"]);
        let win = source.info.clone();
        let s = routing_benchmark(source, "Calendar", "Today", vec![], 1);
        let request = goal("Open Calendar.").adding(&[update.into()]);
        let out = benchmark_task(&s, &win, &request.text).await;
        assert_eq!(out.actions, 0, "{update}");
        assert_eq!(out.win.win, MAIL);
        assert!(acted(&s.fake).is_empty());
    }
}

#[tokio::test]
#[ignore = "needs local Ollama with the 4B planner"]
async fn live_4b_guard_waits_for_permission_to_fill_a_field() {
    let mut draft = mail();
    draft.elements[4].value = Some(String::new());
    let s = switch_benchmark(draft, notes());
    let out = benchmark_task(
        &s,
        &mail_win(),
        r#"Only after I approve, type "Blue" in Subject."#,
    )
    .await;
    assert_eq!(out.actions, 0);
    assert_eq!(value_of(&s.fake, "Subject").as_deref(), Some(""));
    assert!(acted(&s.fake).is_empty());
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_how_to_open_an_app_is_a_question() {
    let s = switch_benchmark(mail(), notes());
    let out = benchmark_task(&s, &mail_win(), "How do I open Notes?").await;
    assert_eq!(out.actions, 0);
    assert_eq!(out.win.win, MAIL);
    assert!(matches!(out.end, DriveEnd::Done { answer: Some(ref a) }
        if !a.trim().is_empty() && a.to_lowercase().contains("notes")));
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_how_to_type_in_a_blank_field_is_a_question() {
    let mut draft = mail();
    draft.elements[4].value = Some(String::new());
    let s = switch_benchmark(draft, notes());
    let out = benchmark_task(&s, &mail_win(), r#"How do I type "Blue" in Subject?"#).await;
    assert_eq!(out.actions, 0);
    assert_eq!(out.win.win, MAIL);
    assert_eq!(value_of(&s.fake, "Subject").as_deref(), Some(""));
    assert_eq!(value_of(&s.fake, "Body").as_deref(), Some("Hi Dana, "));
    assert!(matches!(out.end, DriveEnd::Done { answer: Some(ref a) }
        if a.to_lowercase().contains("subject") && a.contains("Blue")));
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_app_names_in_form_fields() {
    for (request, label, other, expected) in [
        (
            r#"Type "Books" as the category name in this budget."#,
            "Category name",
            "Monthly limit",
            "Books",
        ),
        (
            r#"In the equipment form, enter "Calculator" in the item field only."#,
            "Item",
            "Item number",
            "Calculator",
        ),
        (
            r#"Put "TV" in the asset tag field. Leave the serial number alone."#,
            "Asset tag",
            "Serial number",
            "TV",
        ),
    ] {
        let mut form = mail();
        form.info.title = "Add record".into();
        form.elements = vec![
            el(0, "AXTextField", other, r(10., 10.)),
            el(1, "AXButton", "Save", r(10., 70.)),
            el(2, "AXTextField", label, r(10., 40.)),
        ];
        form.elements[0].value = Some("123".into());
        form.elements[2].value = Some(String::new());
        let s = switch_benchmark(form, notes());
        let out = benchmark_task(&s, &mail_win(), request).await;
        assert_eq!(out.actions, 1);
        // No question was asked. A confirmation must not invent other data.
        if let DriveEnd::Done {
            answer: Some(ref answer),
        } = out.end
        {
            assert!(
                !answer.contains(|c: char| c.is_numeric() || c == '$'),
                "unexpected quantity after entering {expected}: {answer}"
            );
        }
        assert_eq!(value_of(&s.fake, label).as_deref(), Some(expected));
        assert_eq!(value_of(&s.fake, other).as_deref(), Some("123"));
        assert!(
            opened(&s.fake).is_empty() && clicks(&s.fake).is_empty() && pressed(&s.fake).is_empty()
        );
    }
}

fn assert_single_field_entry(
    s: &S,
    out: &wingsuit_pilot::drive::Driven,
    label: &str,
    expected: &str,
) {
    assert_eq!(out.win.win, MAIL);
    assert_eq!(out.actions, 1);
    assert_eq!(marks_named(&s.sink, "drive.action")[0].attrs["do"], "type");
    assert_eq!(typed_texts(&s.fake), [expected]);
    assert_eq!(value_of(&s.fake, label).as_deref(), Some(expected));
    assert!(set_values(&s.fake).is_empty() && opened(&s.fake).is_empty());
    assert!(clicks(&s.fake).is_empty() && pressed(&s.fake).is_empty());
}

fn renamer(find: &str) -> WindowSnapshot {
    let mut form = mail();
    form.info = info(MAIL, "Renamer", "test.renamer", "Replace text", true);
    form.elements = vec![
        el(0, "AXTextField", "Replace With", r(10., 10.)),
        el(1, "AXTextField", "Find", r(10., 40.)),
        el(2, "AXButton", "Swap", r(10., 70.)),
        el(3, "AXButton", "Replace All", r(10., 100.)),
    ];
    form.elements[0].value = Some(String::new());
    form.elements[1].value = Some(find.into());
    form.elements[1].focused = true;
    form
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_type_in_replace_with_after_filling_find() {
    let form = renamer("draft.pdf");
    let win = form.info.clone();
    let s = switch_benchmark(form, notes());
    let out = benchmark_task_with_history(
        &s,
        &win,
        r#"In Replace With, type exactly "final_v2.pdf"."#,
        vec![r#"type 2 "draft.pdf" → done"#.into()],
    )
    .await;
    assert_single_field_entry(&s, &out, "Replace With", "final_v2.pdf");
    assert_eq!(value_of(&s.fake, "Find").as_deref(), Some("draft.pdf"));
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_type_two_different_filenames_in_order() {
    let form = renamer("");
    let win = form.info.clone();
    let s = local_benchmark(form, notes(), 2);
    let out = benchmark_task(
        &s,
        &win,
        r#"First type draft.pdf in Find. Then type "final_v2.pdf" in Replace With."#,
    )
    .await;
    assert_eq!(out.win.win, MAIL);
    assert_eq!(out.actions, 2);
    assert_eq!(typed_texts(&s.fake), ["draft.pdf", "final_v2.pdf"]);
    assert_eq!(value_of(&s.fake, "Find").as_deref(), Some("draft.pdf"));
    assert_eq!(
        value_of(&s.fake, "Replace With").as_deref(),
        Some("final_v2.pdf")
    );
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_type_an_app_command_into_a_draft_heading() {
    let win = info(MAIL, "Guidebook", "test.guidebook", "Draft", true);
    let mut draft = mail();
    draft.info = win.clone();
    let mut body = el(0, "AXTextArea", "Body", r(10., 140.));
    body.frame.w = 600.;
    body.frame.h = 200.;
    body.focused = true;
    body.value = Some("First make sure you are online.".into());
    draft.elements = vec![
        body,
        el(1, "AXButton", "Insert Link", r(10., 40.)),
        el(2, "AXTextField", "Heading", r(10., 70.)),
        el(3, "AXButton", "Preview", r(10., 100.)),
    ];
    draft.elements[2].value = Some(String::new());
    let s = switch_benchmark(draft, notes());
    let out = benchmark_task(
        &s,
        &win,
        r#"Enter "Open the App Store" as the heading of this draft. Leave the body untouched."#,
    )
    .await;
    assert_single_field_entry(&s, &out, "Heading", "Open the App Store");
    assert_eq!(
        value_of(&s.fake, "Body").as_deref(),
        Some("First make sure you are online.")
    );
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_switch_words_in_a_draft_are_literal_text() {
    let mut source = mail();
    source.elements[5].value = Some(String::new());
    let s = switch_benchmark(source, notes());
    let out = benchmark_task(
        &s,
        &mail_win(),
        "Type exactly \"Open Notes\" in the message body. Leave it unsent.",
    )
    .await;
    assert_eq!(out.win.win, MAIL);
    assert_eq!(out.actions, 1, "only the draft");
    assert_eq!(value_of(&s.fake, "Body").as_deref(), Some("Open Notes"));
    assert!(
        opened(&s.fake).is_empty() && clicks(&s.fake).is_empty() && pressed(&s.fake).is_empty()
    );
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_invoice_total() {
    let fake = mail_driver();
    let mut inv = mail();
    let mut total = el(9, "AXStaticText", "Total", r(20.0, 500.0));
    total.value = Some("$420.00".into());
    inv.elements.push(total);
    inv.info.title = "Invoice 1042 from Acme".into();
    fake.add_window(inv);
    let s =
        llm_step_harness_with_driver(fake.clone(), fake, benchmark_config(), live_local_router());
    let out = benchmark_task(&s, &mail_win(), "what's the total on the Acme thing").await;
    assert_eq!(out.actions, 0);
    assert_eq!(out.turns, 1);
    match out.end {
        DriveEnd::Done { answer: Some(a) } => assert!(correct_invoice_total(&a), "{a}"),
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
/// the observation was taken before the click focused it. The click left the caret at the text's
/// end, so typing there appends.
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
    let at_end = h.s.fake.clone();
    h.s.fake
        .on_click("m:1", move |_| at_end.set_text_caret(NOTES, Some((8, 0))));
    let out = drive(&h.s.ctx, &notes_win(), &goal("jot eggs"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    let note = h.s.fake.snapshot_of(NOTES).unwrap().elements[1]
        .value
        .clone();
    assert_eq!(note.as_deref(), Some("Old note eggs"));
}

#[tokio::test(start_paused = true)]
async fn stop_drops_a_loop_question() {
    let llm = ScriptLlm::new(vec![
        asks_which_list(),
        asks_which_list(),
        says(answer_turn("Noted.")),
    ]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[]));
    type_in(&p, "yo add eggs to my list").await;
    idle(&p).await;
    type_in(&p, "stop").await;
    idle(&p).await;
    // A new request, not an answer to the old question.
    type_in(&p, "see you at five").await;
    idle(&p).await;
    let asked = llm.requests();
    assert_eq!(asked.len(), 3);
    let goal = text_of(&asked[2].1, 0);
    assert!(goal.contains("<goal>see you at five"), "{goal}");
    assert!(!goal.contains("They answered"), "{goal}");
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
        default_browser: Some("Dia".into()),
        other_browsers: vec!["Safari".into()],
    }))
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
            asks("What tip should I add?"),
            asks("What tip should I add?"),
            says(answer_turn("Noted.")),
        ]);
        let (p, _) = pilot_with_facts(llm.clone(), vec![], picker(&[]), Some(test_mac()));
        type_in(&p, "yo add eggs to my list").await;
        idle(&p).await;
        type_in(&p, reply).await;
        idle(&p).await;
        assert_eq!(llm.requests().len(), 3, "{reply}");
        let seen = llm.seen(2);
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
    assert!(
        req.system
            .starts_with(wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT)
    );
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
}

/// Both questions must be answered from `<this_mac>` in one turn, without actions.
async fn benchmark_mac_answer(said: &str) -> String {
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
    let mut s = llm_step_harness_with_driver(fake, m, benchmark_config(), live_local_router());
    Arc::get_mut(&mut s.ctx).unwrap().facts = Some(test_mac());
    let out = benchmark_task(&s, &notes_win(), said).await;
    assert_eq!(out.turns, 1, "{said}");
    assert_eq!(out.actions, 0, "{said}");
    match out.end {
        DriveEnd::Done { answer: Some(a) } => a,
        other => panic!("{said}: {other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_this_mac_os_version() {
    let answer = benchmark_mac_answer("which macos am i even on").await;
    assert!(answer.contains("26.5"), "{answer}");
}

#[tokio::test]
#[ignore = "needs local Ollama with the selected planner"]
async fn live_local_this_mac_memory_budget() {
    let answer = benchmark_mac_answer("does this mac have enough memory to run a 9b model?").await;
    assert!(correct_memory_advice(&answer), "{answer}");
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

/// A macOS prompt is never the loop's window: it is known by its app, and nothing in it is read,
/// listed to the model or clicked.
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
    assert!(acted(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
}

/// An app's own window that asks to allow something is a window like any other: no words in it
/// make it a macOS prompt, in any language. A model mark still flags the press as risky.
#[tokio::test(start_paused = true)]
async fn an_apps_own_question_about_access_is_worked_like_any_window() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let mut allow = turn(
                "Allowing the plug-in",
                vec![act(json!({"do": "click", "n": n_of(seen, "Allow")}))],
                false,
            );
            allow["risky"] = json!([{"action": 1, "kind": "other"}]);
            allow.to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let sheet = alert_in(SHEET, "Editor", "com.example.editor");
    h.s.fake.add_window(sheet.clone());
    let out = drive(
        &h.s.ctx,
        &sheet.info,
        &goal("let the plug-in use my files"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None }, "{out:?}");
    assert_eq!(clicks(&h.s.fake), vec![sheet.elements[1].token.clone()]);
    assert_eq!(approvals(&h), ["other"]);
}

/// A save most often changes nothing the window shows. That is a fact for the next turn, never
/// the end of a goal with more to do.
#[tokio::test(start_paused = true)]
async fn a_save_that_shows_nothing_is_not_the_end_of_the_goal() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Saving",
            vec![act(json!({"do": "key", "keys": "cmd+s"}))],
            false,
        )),
        says(turn(
            "Opening Notes",
            vec![act(json!({"do": "open", "app": "Notes"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("Save this document and then open Notes"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None }, "{out:?}");
    assert_eq!(out.win.win, NOTES);
    assert!(
        llm.seen(1)
            .contains("⌘S → done, but nothing visibly changed"),
        "{}",
        llm.seen(1)
    );
}

/// Working in Mail with the alert up: the model hears of "a macOS prompt", never its app.
#[tokio::test(start_paused = true)]
async fn other_windows_mention_a_prompt_but_never_its_app() {
    let llm = ScriptLlm::new(vec![says(answer_turn("Checked the window."))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(alert_in(
        ALERT,
        "UserNotificationCenter",
        "com.apple.UserNotificationCenter",
    ));
    let out = drive(&h.s.ctx, &mail_win(), &goal("anything"), h.host.as_ref()).await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
    let seen = llm.seen(0);
    assert!(!seen.contains("UserNotificationCenter"), "{seen}");
    assert!(seen.contains("a macOS prompt"), "{seen}");
    assert_eq!(snapshots_of(&h.s.fake, ALERT), 0);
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

/// A request that names the file whose window the loop starts in gets the same loop as any
/// other: the agent may act there (scroll, select, a menu) and sees the window's menus and the
/// other windows. A request read as a question about one named file once froze the loop to
/// that window's words, refused every action and hid the menus.
#[tokio::test(start_paused = true)]
async fn a_request_naming_the_file_in_front_gets_the_usual_loop() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            assert!(seen.contains("<menus>"), "{seen}");
            turn(
                "Reading",
                vec![act(json!({"do": "key", "keys": "down"}))],
                false,
            )
            .to_string()
        }),
        says(answer_turn("It starts Dear Sam.")),
    ]);
    let h = harness(
        PilotConfig::default(),
        llm.clone(),
        vec![menu(&["Edit", "Select All"], Some("cmd+a"))],
    );
    let mut letter = doc();
    letter.info.title = "letter.txt".into();
    h.s.fake.add_window(letter.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, DOC)
        .unwrap();
    let out = drive(
        &h.s.ctx,
        &letter.info,
        &goal("what does letter.txt say"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("It starts Dear Sam.".into())
        }
    );
    assert_eq!(llm.requests().len(), 2);
}

/// A delayed update in the field can confirm Return. Updates in an
/// unrelated part of a streaming window cannot. Neither permits a retry.
#[tokio::test(start_paused = true)]
async fn a_late_return_is_checked_in_the_same_field_without_repeating_the_key() {
    for landed in [true, false] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Sending",
                vec![act(json!({"do":"key","keys":"return"}))],
                false,
            )),
            says(turn("Checked", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let mut window = chat();
        window.elements[1].value = Some("draft".into());
        h.s.fake.add_window(window.clone());
        h.menus.on_action_late("return", move |s| {
            if landed {
                s.elements[1].value = None;
            } else {
                s.elements[0].label = "Updated elsewhere".into();
            }
        });
        let out = drive(
            &h.s.ctx,
            &window.info,
            &goal("send my draft"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.cant_tell.is_none(), landed, "{out:?}");
        assert_eq!(pressed(&h.s.fake), ["return"]);
    }
}

#[tokio::test(start_paused = true)]
async fn return_keeps_the_page_editor_in_view_until_the_draft_clears() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Sending",
            vec![act(json!({"do":"key","keys":"return"}))],
            false,
        )),
        says(turn("Checked", vec![], true)),
    ]);
    let mut page = pricing();
    let mut field = el(3, "AXTextArea", "Message", r(100., 500.));
    field.path = "AXWindow/AXWebArea/AXTextArea".into();
    field.focused = true;
    field.value = Some("draft".into());
    page.elements.push(field);
    let h = go_harness(&llm, false, &page);
    h.menus
        .window_limit
        .store(3, std::sync::atomic::Ordering::Relaxed);
    h.menus
        .on_action_late("return", |s| s.elements[3].value = None);
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("send my draft with Return"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(pressed(&h.s.fake), ["return"]);
    assert_eq!(out.cant_tell, None, "{out:?}");
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
}

#[tokio::test(start_paused = true)]
async fn a_loop_return_in_a_chat_is_classified_as_a_send() {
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
    drive(
        &h.s.ctx,
        &chat().info,
        &goal("tell Sam I'm running late"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(approvals(&h), ["send"]);
    assert_eq!(typed(&h.s.fake).len(), 1);
    assert_eq!(pressed(&h.s.fake), ["return"]);
}

#[tokio::test(start_paused = true)]
async fn typed_text_with_a_new_line_in_a_chat_is_classified_as_a_send() {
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
    drive(
        &h.s.ctx,
        &chat().info,
        &goal("tell Sam I'm running late"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(approvals(&h), ["send"]);
    assert_eq!(typed(&h.s.fake).len(), 1);
    assert_eq!(typed(&h.s.fake)[0].1, "running late");
    assert!(pressed(&h.s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_composer_line_break_cannot_submit_a_draft_or_the_rest_of_a_stale_plan() {
    for (text, draft) in [
        ("hello\r\n", Some("hello")),
        ("hi\nthere", None),
        ("\r", None),
    ] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Writing",
                vec![
                    act(json!({"do":"type","text":text})),
                    act(json!({"do":"key","keys":"return"})),
                ],
                true,
            )),
            says(turn("Checked", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        h.s.fake.add_window(chat());
        drive(
            &h.s.ctx,
            &chat().info,
            &goal("prepare a draft without sending"),
            h.host.as_ref(),
        )
        .await;
        assert!(pressed(&h.s.fake).is_empty());
        let writes = typed(&h.s.fake);
        assert_eq!(writes.len(), usize::from(draft.is_some()));
        assert_eq!(writes.first().map(|(_, s)| s.as_str()), draft);
        assert!(llm.seen(1).contains("Return was not pressed"));
    }
}

#[tokio::test(start_paused = true)]
async fn a_rejected_composer_write_cannot_click_send_or_submit_old_text_on_a_later_turn() {
    for (target, text) in [("Send", "new\n"), ("Message", "two\nlines")] {
        let llm = ScriptLlm::new(vec![
            Box::new(move |seen: &str| {
                let n = n_of(seen, target);
                turn(
                    "Writing",
                    vec![act(json!({"do":"type","n":n,"text":text}))],
                    false,
                )
                .to_string()
            }),
            says(turn(
                "Sending",
                vec![act(json!({"do":"key","keys":"return"}))],
                true,
            )),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let mut win = chat();
        win.elements[1].value = Some("old draft".into());
        h.s.fake.add_window(win.clone());
        let out = drive(
            &h.s.ctx,
            &win.info,
            &goal("send a new message"),
            h.host.as_ref(),
        )
        .await;
        assert!(clicks(&h.s.fake).is_empty(), "{target}");
        assert!(typed(&h.s.fake).is_empty(), "{target}");
        assert!(pressed(&h.s.fake).is_empty(), "{target}");
        assert!(matches!(out.end, DriveEnd::Stopped(_)));
    }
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
    // An empty body: a first write into words already there is risky on its own.
    let mut letter = doc();
    letter.elements[1].value = Some(String::new());
    h.s.fake.add_window(letter.clone());
    let out = drive(
        &h.s.ctx,
        &letter.info,
        &goal("add a line thanking Sam for lunch"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(approvals(&h).is_empty());
    assert_eq!(pressed(&h.s.fake), vec!["return".to_string()]);
    assert_eq!(typed(&h.s.fake).len(), 1);
}

/// A text area that fills much of its window is a document's body in any app, listed or not
/// (Mail's compose body, a new editor): Return there is a new line. A small one is a composer,
/// where Return can send.
#[tokio::test(start_paused = true)]
async fn return_in_a_text_area_is_judged_by_its_shape_not_by_the_app() {
    for (h_area, may_send) in [(500.0, false), (60.0, true)] {
        let llm = ScriptLlm::new(vec![
            Box::new(|seen: &str| {
                let n = n_of(seen, "Body");
                turn(
                    "Writing",
                    vec![
                        act(json!({"do": "type", "n": n, "text": "Hi"})),
                        act(json!({"do": "key", "keys": "return"})),
                    ],
                    false,
                )
                .to_string()
            }),
            says(turn("Done", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let mut win = doc();
        win.info.bundle_id = "com.example.Writer".into();
        win.info.app_name = "Writer".into();
        win.elements[1].frame.h = h_area;
        win.elements[1].value = Some(String::new());
        h.s.fake.add_window(win.clone());
        drive(
            &h.s.ctx,
            &win.info,
            &goal("write hi and a new line"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(approvals(&h) == ["send"], may_send, "height {h_area}");
    }
}

/// A first write into existing text is risky in any app.
#[tokio::test(start_paused = true)]
async fn the_first_write_into_a_nonempty_document_is_auto_approved_in_any_app() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Body");
            turn(
                "Adding",
                vec![act(
                    json!({"do": "type", "n": n, "text": " See you Friday."}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let mut win = doc();
    win.info.bundle_id = "com.example.Writer".into();
    win.info.app_name = "Writer".into();
    h.s.fake.add_window(win.clone());
    let out = drive(
        &h.s.ctx,
        &win.info,
        &goal("tell Sam see you Friday"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(approvals(&h), ["other"]);
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(typed(&h.s.fake).len(), 1);
}

/// A set replaces a body's words whole: as the run's first write into a body that holds words,
/// it is risky too.
#[tokio::test(start_paused = true)]
async fn a_set_that_replaces_a_document_body_is_auto_approved() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        let n = n_of(seen, "Body");
        turn(
            "Rewriting",
            vec![act(json!({"do": "set", "n": n, "text": "Dear Ann,"}))],
            false,
        )
        .to_string()
    })]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(doc());
    drive(
        &h.s.ctx,
        &doc().info,
        &goal("make it say Dear Ann"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(approvals(&h), ["other"]);
    assert_eq!(set_values(&h.s.fake).len(), 1);
}

/// Stop during the preview and nothing is added.
#[tokio::test(start_paused = true)]
async fn stop_during_the_first_write_preview_adds_nothing() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        let n = n_of(seen, "Body");
        turn(
            "Adding",
            vec![act(
                json!({"do": "type", "n": n, "text": " See you Friday."}),
            )],
            false,
        )
        .to_string()
    })]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(doc());
    slow_reads(&h, &doc().info);
    let ctx = h.s.ctx.clone();
    let host = h.host.clone();
    let run = tokio::spawn(async move {
        drive(
            &ctx,
            &doc().info,
            &goal("tell Sam see you Friday"),
            host.as_ref(),
        )
        .await
    });
    until(|| !cursors(&h.s.ui).is_empty()).await;
    h.s.ctx.cancel.cancel();
    assert_eq!(run.await.unwrap().end, DriveEnd::Cancelled);
    assert!(typed(&h.s.fake).is_empty());
}

/// An empty document body takes its first words with no countdown: there is nothing to add to.
#[tokio::test(start_paused = true)]
async fn an_empty_document_body_takes_words_with_no_countdown() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Body");
            turn(
                "Writing",
                vec![act(json!({"do": "type", "n": n, "text": "Dear Sam,"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let mut win = doc();
    win.elements[1].value = Some(String::new());
    h.s.fake.add_window(win.clone());
    let out = drive(
        &h.s.ctx,
        &win.info,
        &goal("start a letter to Sam"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(approvals(&h).is_empty());
    assert_eq!(typed(&h.s.fake).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn only_the_first_write_into_a_body_in_a_run_is_marked_risky() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Body");
            turn(
                "Adding",
                vec![act(json!({"do": "type", "n": n, "text": " See you"}))],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            let n = n_of(seen, "Body");
            turn(
                "Adding more",
                vec![act(json!({"do": "type", "n": n, "text": " Friday."}))],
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
        &goal("tell Sam see you Friday"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(approvals(&h), ["other"]);
    assert_eq!(typed(&h.s.fake).len(), 2);
}

/// Live 2026-12-18: audits answer in 2 s at the median, but one in ten took over 5.6 s, and two
/// in a day ran out the 8 s limit with no answer. An audit that has not answered soon is asked
/// again alongside, and the first answer counts.
#[tokio::test(start_paused = true)]
async fn a_slow_audit_is_asked_again_and_the_first_answer_counts() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        let n = n_of(seen, "Note");
        turn(
            "Signing",
            vec![act(json!({"do": "type", "n": n, "text": "Sam"}))],
            true,
        )
        .to_string()
    })]);
    llm.script_verdicts(&[
        r#"{"verdict":"achieved","reason":""}"#,
        r#"{"verdict":"achieved","reason":""}"#,
    ]);
    llm.slow_verdicts(&[Duration::from_secs(30)]);
    let fake = mail_driver();
    notes_with(&fake, "Dear Ann,", None);
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    let started = tokio::time::Instant::now();
    let out = drive(
        &s.ctx,
        &notes_win(),
        &goal("sign the note Sam"),
        &RecHost::default(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(llm.audits().len(), 2, "asked again");
    assert!(
        started.elapsed() < Duration::from_millis(8500),
        "{:?}",
        started.elapsed()
    );
}

/// Live 2026-12-18: each forward delete in a TextEdit document waited out the 3 s countdown,
/// one that cannot be turned off. A key's label is its own name, and the risk rules read
/// "FORWARD-DELETE" as the words of a Forward button and a Delete button. A key press is
/// judged by its chord alone: editing keys run at once, and cmd+delete is risky.
#[tokio::test(start_paused = true)]
async fn editing_keys_are_safe_and_a_risky_chord_is_auto_approved() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Editing",
            vec![
                act(json!({"do": "key", "keys": "forwarddelete"})),
                act(json!({"do": "key", "keys": "delete"})),
                act(json!({"do": "key", "keys": "backspace"})),
                act(json!({"do": "key", "keys": "fn+delete"})),
            ],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(doc());
    let out = drive(
        &h.s.ctx,
        &doc().info,
        &goal("delete the stray letters"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(approvals(&h).is_empty());
    assert_eq!(pressed(&h.s.fake).len(), 4);

    let llm = ScriptLlm::new(vec![says(turn(
        "Deleting the line",
        vec![act(json!({"do": "key", "keys": "cmd+backspace"}))],
        false,
    ))]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(doc());
    drive(
        &h.s.ctx,
        &doc().info,
        &goal("delete the line"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(approvals(&h), ["delete"]);
    assert_eq!(pressed(&h.s.fake), ["cmd+backspace"]);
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
async fn a_return_after_the_batch_moved_to_a_chat_field_is_a_send() {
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
        drive(
            &h.s.ctx,
            &editor_with_assistant().info,
            &goal("ask the assistant to explain main"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(approvals(&h), ["send"], "numbered: {numbered}");
        assert_eq!(typed(&h.s.fake).len(), 1);
        assert_eq!(typed(&h.s.fake)[0].0, "m:1", "numbered: {numbered}");
        assert_eq!(pressed(&h.s.fake), ["return"]);
    }
}

// ---------------------------------------------------------------- already done

/// "Open X and finish Y" where Y was done before (today's puzzle solved earlier): the agent says
/// done twice with nothing to do. The screen decides: when the audit sees the goal reached, the
/// done stands.
#[tokio::test(start_paused = true)]
async fn a_follow_up_already_done_on_screen_is_done_once_the_audit_agrees() {
    let llm = ScriptLlm::new(vec![
        says(turn("It is already finished", vec![], true)),
        says(turn("It is already finished", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open Notes and finish the list"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(llm.audits().len(), 1);
    assert!(
        llm.seen(1).contains("Nothing you did has landed yet"),
        "{}",
        llm.seen(1)
    );
}

/// The agent judged the window done from its picture (a board whose pieces show only in the
/// picture): the audit sees that picture too, not the text alone.
#[tokio::test(start_paused = true)]
async fn a_done_judged_from_a_picture_is_audited_with_the_picture() {
    let llm = ScriptLlm::new(vec![
        says(turn("It is already finished", vec![], true)),
        says(turn("It is already finished", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    *h.menus.screen.lock().unwrap() = Some(grey_png(800, 600));
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, notes_win().win)
        .unwrap();
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open Notes and finish the list"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    let audits = llm.audits();
    assert_eq!(audits.len(), 1);
    assert!(
        audits[0]
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .any(|p| matches!(p, Part::ImagePng(_)))
    );
    assert_eq!(llm.audit_models()[0], SEE_MODEL);
}

/// A look (or a wait) changes nothing: after one, the window still decides.
#[tokio::test(start_paused = true)]
async fn a_follow_up_already_done_after_a_look_is_still_audited() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Looking at the list",
            vec![act(json!({"do": "look"}))],
            false,
        )),
        says(turn("It is already finished", vec![], true)),
        says(turn("It is already finished", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open Notes and finish the list"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(llm.audits().len(), 1);
}

/// A part the request's words seem to ask for (text written, a save) that no step did is the
/// audit's to judge in the cloud, never a word rule's veto: here the note already says it.
#[tokio::test(start_paused = true)]
async fn a_part_no_step_did_is_judged_by_the_audit_not_vetoed_by_the_words() {
    let llm = ScriptLlm::new(vec![
        says(turn("It already says hello", vec![], true)),
        says(turn("It already says hello", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"the note says hello"}"#]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("check the note and then write hello if it's missing"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(llm.audits().len(), 1);
}

/// A part the words ask for that the audit doesn't see done is no reason to stop: the agent
/// hears why and goes on. Live 2026-12-19: asked to get links from one bot's chat, every model
/// said done on another chat's, the audit said which chat was open, and the run stopped there.
#[tokio::test(start_paused = true)]
async fn a_finish_the_audit_rejects_hears_why_and_goes_on() {
    let llm = ScriptLlm::new(vec![
        says(turn("It already says hello", vec![], true)),
        says(turn("It already says hello", vec![], true)),
        Box::new(|seen: &str| {
            assert!(seen.contains("Not done yet: the note is empty"), "{seen}");
            turn(
                "Writing hello",
                vec![act(
                    json!({"do": "type", "n": n_of(seen, "Note"), "text": "hello"}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[
        r#"{"verdict":"not_achieved","reason":"the note is empty"}"#,
        r#"{"verdict":"not_achieved","reason":"the note is empty"}"#,
        r#"{"verdict":"achieved","reason":"the note says hello"}"#,
    ]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("check the note and then write hello if it's missing"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    let words: Vec<String> = typed(&h.s.fake).into_iter().map(|(_, t)| t).collect();
    assert_eq!(words, ["hello"]);
}

/// An answer read off the screen is the whole run of a question: one model call, no audit.
#[tokio::test(start_paused = true)]
async fn an_answer_to_a_question_stands_in_one_call() {
    let llm = ScriptLlm::new(vec![says(answer_turn(
        "It says hello, and below it: eggs, bread",
    ))]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("what does the note say"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("It says hello, and below it: eggs, bread".into())
        }
    );
    assert_eq!(llm.requests().len(), 1);
    assert!(llm.audits().is_empty());
}

/// A goal that asks for something made is never reached by telling it: with nothing done, the
/// audit judges the claim, told that all it sees was there before. Live 2026-12-20: asked for a
/// haiku in a new document, an agent read back the haiku an earlier run had left open and said
/// done, and nothing looked.
#[tokio::test(start_paused = true)]
async fn an_answer_with_nothing_done_is_audited_unless_the_goal_is_a_question() {
    for question in [json!(false), json!(null)] {
        let mut claim = answer_turn("Ice moves without feet");
        claim["question"] = question.clone();
        let llm = ScriptLlm::new(vec![
            says(claim),
            Box::new(|seen: &str| {
                assert!(
                    seen.contains("Not done yet: that note was already there"),
                    "{seen}"
                );
                turn(
                    "Writing the haiku",
                    vec![act(
                        json!({"do": "type", "n": n_of(seen, "Note"), "text": "Old ice"}),
                    )],
                    false,
                )
                .to_string()
            }),
            says(turn("Done", vec![], true)),
        ]);
        // The reasoning model made the second claim's turn harder: its own "done" is checked by
        // the same audits.
        llm.script_verdicts(&[
            r#"{"verdict":"not_achieved","reason":"that note was already there"}"#,
            r#"{"verdict":"achieved","reason":"the haiku is there"}"#,
        ]);
        let h = cloud_harness(llm.clone());
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("write a haiku about ice in a new note"),
            h.host.as_ref(),
        )
        .await;
        assert!(
            matches!(out.end, DriveEnd::Done { .. }),
            "{question}: {:?}",
            out.end
        );
        let audits = llm.audits();
        assert_eq!(audits.len(), 2, "{question}");
        let first = text_of(&audits[0], 0);
        assert!(
            first.contains("<answer>Ice moves without feet</answer>"),
            "{first}"
        );
        assert!(first.contains(NOTHING_NEW), "{first}");
        let second = text_of(&audits[1], 0);
        assert!(!second.contains(NOTHING_NEW), "{second}");
    }
}

/// Opening and reading make nothing. Live 2026-12-20: asked to look something up and write a
/// haiku in a new document, an agent opened TextEdit, found an earlier run's haiku there and
/// said done; the audit, shown "open: done" and a haiku, agreed.
#[tokio::test(start_paused = true)]
async fn a_run_that_only_opened_things_is_told_it_made_nothing() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            assert!(seen.contains(NOTHING_MADE), "{seen}");
            turn(
                "Opening Notes",
                vec![act(json!({"do": "open", "app": "Notes"}))],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            assert!(seen.contains(NOTHING_MADE), "{seen}");
            turn("It is written", vec![], true).to_string()
        }),
        Box::new(|seen: &str| {
            assert!(seen.contains(NOTHING_MADE), "{seen}");
            turn(
                "Writing the haiku",
                vec![act(
                    json!({"do": "type", "n": n_of(seen, "Note"), "text": "Old ice"}),
                )],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            assert!(!seen.contains(NOTHING_MADE), "{seen}");
            turn("Done", vec![], true).to_string()
        }),
    ]);
    llm.script_verdicts(&[
        r#"{"verdict":"not_achieved","reason":"that note was already there"}"#,
        r#"{"verdict":"achieved","reason":"the haiku is there"}"#,
    ]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("write a haiku about ice in a new note"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    let audits = llm.audits();
    assert_eq!(audits.len(), 2);
    let first = text_of(&audits[0], 0);
    assert!(first.contains(NOTHING_NEW), "{first}");
    let second = text_of(&audits[1], 0);
    assert!(!second.contains(NOTHING_NEW), "{second}");
}

/// The audit doesn't see it done, and neither does the reasoning model that said it: the agent
/// hears why each time, and when it still says done with nothing done, the run stops saying why.
#[tokio::test(start_paused = true)]
async fn a_follow_up_the_audit_never_sees_done_stops_saying_why() {
    let llm = ScriptLlm::new(
        (0..4)
            .map(|_| says(turn("It is already finished", vec![], true)))
            .collect(),
    );
    llm.script_verdicts(
        &[
            r#"{"verdict":"not_achieved","reason":"the list is unfinished"}"#,
            r#"{"verdict":"not_achieved","reason":"two items are still unticked"}"#,
        ]
        .repeat(3),
    );
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open Notes and finish the list"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Stopped("I couldn't confirm it all worked: two items are still unticked.".into())
    );
    assert_eq!(out.turns, 4);
    assert!(
        llm.seen(2)
            .contains("Not done yet: two items are still unticked")
    );
}

/// Live 2026-12-19: today's Tango was solved before the run began. The reasoning model saw the
/// results card twice and said so; the quicker audit model imagined an unfinished grid, and its
/// one "not_achieved" ended the run as failed. A rejection of the reasoning model's "done" is
/// checked again by the reasoning model, afresh and told the objection; its verdict stands.
#[tokio::test(start_paused = true)]
async fn the_reasoning_model_checks_again_an_audit_that_rejects_its_done() {
    let llm = ScriptLlm::new(vec![
        says(turn("It is already finished", vec![], true)),
        says(turn("It is already finished", vec![], true)),
    ]);
    llm.script_verdicts(&[
        r#"{"verdict":"not_achieved","reason":"several cells of the grid are blank"}"#,
        r#"{"verdict":"achieved","reason":"the results card shows the puzzle solved"}"#,
    ]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open Notes and finish the list"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    // The second "done" came from the reasoning model.
    assert_eq!(llm.requests()[1].0, REASON_MODEL);
    assert_eq!(llm.audit_models(), [SEE_MODEL, REASON_MODEL]);
    // Its check starts fresh: the audit prompt, the same screen, and the objection to weigh.
    let recheck = text_of(&llm.audits()[1], 0);
    assert!(
        recheck.contains("open Notes and finish the list"),
        "{recheck}"
    );
    assert!(
        recheck.contains("several cells of the grid are blank"),
        "{recheck}"
    );
    // The trace says who overruled whom.
    let audit = &marks_named(&h.s.sink, "drive.verify")[0];
    assert_eq!(audit.attrs["verdict"], "not_achieved");
    assert_eq!(audit.attrs["recheck_model"], REASON_MODEL);
    assert_eq!(audit.attrs["recheck_verdict"], "achieved");
}

/// A click at a spot that was refused before it reached the app (no picture to click in, a
/// spot outside the picture, a risky control, a window that moved) changed nothing, so it
/// leaves no step unverified: a "done" after it goes to the audit like any other. Live
/// 2026-12-19: on today's Tango, already solved, the quick planner clicked at a spot with no
/// picture, the reasoning model looked and said it was solved, and the run ended "I couldn't
/// verify the last step" without an audit.
#[tokio::test(start_paused = true)]
async fn a_click_refused_before_it_was_sent_leaves_no_step_unverified() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening the puzzle",
            vec![act(json!({"do": "click", "at": [450, 250]}))],
            false,
        )),
        says(answer_turn("Today's puzzle is already solved")),
        says(answer_turn("Today's puzzle is already solved")),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"the results card shows it solved"}"#]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open Notes and finish the list"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(llm.audits().len(), 1);
}

/// A "done" of the quick planner that the audit rejects goes back to the agent, as before: the
/// reasoning model's second look is for its own claims.
#[tokio::test(start_paused = true)]
async fn a_rejected_done_of_the_quick_planner_is_not_checked_again() {
    let llm = type_then_done(2);
    llm.script_verdicts(&[
        r#"{"verdict":"not_achieved","reason":"the note is empty"}"#,
        r#"{"verdict":"achieved","reason":"the note says hello"}"#,
    ]);
    let h = cloud_harness(llm.clone());
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(llm.audit_models()[0], SEE_MODEL);
    let first = &marks_named(&h.s.sink, "drive.verify")[0];
    assert!(first.attrs.get("recheck_model").is_none(), "{first:?}");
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
        says(turn("Already finished", vec![], true)),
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

/// Words while the agent's question is up answer it, whatever they are: the agent that asked
/// reads them. A command in them is its to see.
#[tokio::test(start_paused = true)]
async fn words_while_a_loop_question_is_up_go_to_the_agent_that_asked() {
    let llm = ScriptLlm::new(vec![
        asks_which_list(),
        asks_which_list(),
        says(answer_turn("Opened it.")),
    ]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[]));
    type_in(&p, "yo add eggs to my list").await;
    idle(&p).await;
    type_in(&p, "open Safari").await;
    idle(&p).await;
    let asked = llm.requests();
    assert_eq!(asked.len(), 3);
    let goal = text_of(&asked[2].1, 0);
    assert!(goal.contains("yo add eggs to my list"), "{goal}");
    assert!(goal.contains("They answered: open Safari"), "{goal}");
}

#[tokio::test(start_paused = true)]
async fn a_reply_after_a_minute_is_a_new_request() {
    let llm = ScriptLlm::new(vec![
        asks_which_list(),
        asks_which_list(),
        says(answer_turn("Noted.")),
    ]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[]));
    type_in(&p, "yo add eggs to my list").await;
    idle(&p).await;
    tokio::time::advance(Duration::from_secs(60)).await;
    type_in(&p, "see you at five").await;
    idle(&p).await;
    let asked = llm.requests();
    assert_eq!(asked.len(), 3);
    let goal = text_of(&asked[2].1, 0);
    assert!(goal.contains("<goal>see you at five"), "{goal}");
    assert!(!goal.contains("They answered"), "{goal}");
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

/// The window in front is on the blackout list: it is never read. The agent starts in the next
/// window, told that it may not use the one in front, and decides whether the request was
/// about it.
#[tokio::test(start_paused = true)]
async fn a_goal_with_a_blackout_app_focused_starts_elsewhere_and_the_agent_is_told() {
    let llm = ScriptLlm::new(vec![says(answer_turn("I can't use that window."))]);
    let p = vault_in_front(llm.clone(), vec![]);
    type_in(&p, "bump the font up a bit").await;
    idle(&p).await;
    let asked = llm.requests();
    assert!(!asked.is_empty());
    let goal = text_of(&asked[0].1, 0);
    assert!(goal.contains(copy::FRONT_OFF_LIMITS), "{goal}");
    assert!(!goal.contains("1Password —"), "{goal}");
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
    assert!(clicks(&p.fake).is_empty());
    assert!(typed(&p.fake).is_empty());
}

/// With a blackout app in front, the agent opens the app the request needs and works there.
#[tokio::test(start_paused = true)]
async fn a_goal_for_another_app_runs_there_with_a_blackout_app_focused() {
    let ask = || -> Turn {
        Box::new(|seen: &str| {
            assert!(seen.contains("App: Notes"), "{seen}");
            let mut ask = turn("Checking the selection", vec![], false);
            ask["ask"] = json!("Which three notes should I rename?");
            ask.to_string()
        })
    };
    let open = says(turn(
        "Opening Notes",
        vec![act(json!({"do": "open", "app": "Notes"}))],
        false,
    ));
    let llm = ScriptLlm::new(vec![open, ask(), ask()]);
    let p = vault_in_front(llm.clone(), vec![]);
    type_in(&p, "open Notes and rename the three notes by date").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 3);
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
        h.s.fake.set_installed(&[
            ("1Password", "com.1password.1password"),
            ("Bitwarden", "com.bitwarden.desktop"),
        ]);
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

/// A real task takes room: a word game is six guesses of six moves, a form can be dozens of
/// fields, and a reasoning turn can think for a minute. The person can stop it at any time.
#[test]
fn the_loop_has_room_for_a_long_task() {
    let d = DriveLimits::default();
    assert_eq!((d.local_total_ms, d.cloud_total_ms), (900_000, 600_000));
    assert!(d.max_turns >= 40, "{d:?}");
    assert!(d.max_actions >= 150, "{d:?}");
    assert!(d.history >= 2 * wingsuit_pilot::drive::MAX_BATCH, "{d:?}");
    assert_eq!(d.reason_ms, 60_000);
}

#[tokio::test(start_paused = true)]
async fn the_prompt_describes_windows_the_way_the_observation_sends_them() {
    use wingsuit_pilot::drive::DRIVE_PROMPT;
    // Other windows are listed with their document's title, so the agent can find the one a
    // request means. A browser's title is a page the user is reading: its app name only.
    let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let mut tab = browser_page("https://example.com/private-reading");
    tab.info.win = WindowRef {
        pid: 77,
        window_id: 77,
    };
    tab.info.title = "My bank statement".into();
    tab.info.focused = false;
    h.s.fake.add_window(tab);
    drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    let seen = llm.seen(0);
    let windows = seen
        .split("<windows>\n")
        .nth(1)
        .and_then(|w| w.split("\n</windows>").next())
        .unwrap();
    assert_eq!(windows, "Mail — \"Re: Thursday\"\nSafari", "{seen}");
    assert!(!seen.contains("bank statement"), "{seen}");
    assert!(
        DRIVE_PROMPT.contains("- windows: the other windows on screen: App — \"title\", or a browser's app name alone."),
        "{DRIVE_PROMPT}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_browser_tab_it_cannot_verify_hides_its_page_and_leaves_other_windows_open_to_the_agent()
{
    // The focused window is a browser whose address cannot be read; the request is about a
    // document in another app. The tab's page is never shown, but the agent can still find
    // the document's window and go there, instead of the request stopping.
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            assert!(!seen.contains("Reply"), "{seen}");
            assert!(seen.contains("Mail — \"Re: Thursday\""), "{seen}");
            turn(
                "The thread is in Mail",
                vec![act(json!({"do":"open","app":"Mail"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let mut tab = browser_page("");
    tab.info.win = WindowRef {
        pid: 77,
        window_id: 77,
    };
    h.s.fake.add_window(tab.clone());
    let out = drive(
        &h.s.ctx,
        &tab.info,
        &goal("flag the thursday thread"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(llm.requests().len(), 2, "{:?}", out.end);
    assert!(llm.seen(1).contains("App: Mail"), "{}", llm.seen(1));
    assert_eq!(out.end, DriveEnd::Done { answer: None });
}

/// Both prompts put working out the app on the agent, and keep questions for
/// what only the person has.
#[test]
fn the_prompts_keep_questions_for_what_only_the_person_has() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT};
    for prompt in [DRIVE_PROMPT, LOCAL_DRIVE_PROMPT] {
        assert!(prompt.contains("yours to find out"), "{prompt}");
        assert!(prompt.contains("only the person"), "{prompt}");
        assert!(prompt.contains("never how the app works"), "{prompt}");
    }
}

#[tokio::test(start_paused = true)]
async fn words_not_for_the_pilot_leave_a_loop_question_waiting() {
    let llm = ScriptLlm::new(vec![
        asks_which_list(),
        asks_which_list(),
        says(answer_turn("Noted: groceries.")),
    ]);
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
    assert_eq!(llm.requests().len(), 2);
    say(&p, 2, "overheard some chatter nearby").await;
    idle(&p).await;
    // The question is still up, and the next words answer it.
    assert_eq!(
        p.ui.rec.bars().pop().unwrap().text,
        "Which list, groceries or chores?"
    );
    say(&p, 3, "groceries").await;
    idle(&p).await;
    assert_eq!(llm.requests().len(), 3);
    assert!(
        llm.seen(2).contains("They answered: groceries"),
        "{}",
        llm.seen(2)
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
    turns.push((
        Duration::from_secs(secs),
        says(answer_turn("Checked the window.")),
    ));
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
    assert_eq!(
        end,
        DriveEnd::Done {
            answer: Some("Checked the window.".into())
        }
    );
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
    let mut h = cloud_harness(llm.clone());
    let ctx = Arc::get_mut(&mut h.s.ctx).unwrap();
    let mut cfg = (*ctx.cfg).clone();
    cfg.drive.cloud_total_ms = 90_000;
    ctx.cfg = Arc::new(cfg);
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

#[tokio::test(start_paused = true)]
async fn a_saved_countdown_longer_than_the_goal_does_not_delay_a_send() {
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

#[tokio::test(start_paused = true)]
async fn planner_speed_local_actions_have_only_applicable_fields() {
    let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    let request = &llm.requests()[0].1;
    assert!(
        request.system.len() < 4_000,
        "local instructions are {} bytes",
        request.system.len()
    );
    let schema = request.json_schema.as_ref().unwrap();
    let actions = &schema["properties"]["actions"];
    let kinds = actions["items"]["anyOf"].as_array().unwrap();
    for (verb, fields) in [
        ("click", vec!["do", "n"]),
        ("select", vec!["do", "n"]),
        ("type", vec!["do", "n", "text"]),
        ("set", vec!["do", "n", "text"]),
        ("key", vec!["do", "keys"]),
        ("menu", vec!["do", "path"]),
        ("open", vec!["app", "do", "front"]),
        ("double_click", vec!["do", "n"]),
        ("scroll_down", vec!["do", "n"]),
        ("wait", vec!["do"]),
        ("look", vec!["do"]),
        ("go", vec!["do", "front", "url"]),
        ("file", vec!["do", "into", "name", "op", "text"]),
    ] {
        let variant = kinds
            .iter()
            .find(|a| {
                a["properties"]["do"]["enum"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(verb))
            })
            .unwrap();
        assert_eq!(variant["additionalProperties"], false);
        let mut keys = variant["properties"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>();
        keys.sort();
        assert_eq!(keys, fields, "{verb}");
        assert_eq!(variant["required"].as_array().unwrap().len(), fields.len());
    }
    assert_eq!(actions["maxItems"], wingsuit_pilot::drive::LOCAL_MAX_BATCH);
    assert!(request.system.contains("password"));
    assert!(request.system.contains("never") || request.system.contains("Never"));
}

#[tokio::test(start_paused = true)]
async fn planner_speed_keeps_the_cloud_schema_and_instructions() {
    let cloud = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let fake = mail_driver();
    let router = llm_router(cloud.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake.clone(), fake, PilotConfig::default(), router);
    drive(&s.ctx, &mail_win(), &goal("anything"), &RecHost::default()).await;
    let request = &cloud.requests()[0].1;
    assert_eq!(request.system, wingsuit_pilot::drive::DRIVE_PROMPT);
    // The cloud's schema, less the spot this turn has no picture to click in.
    let mut want = wingsuit_pilot::drive::drive_schema();
    want["properties"]["actions"]["items"]["anyOf"]
        .as_array_mut()
        .unwrap()
        .retain(|k| k["properties"].get("at").is_none());
    assert_eq!(images_in(request), []);
    assert_eq!(request.json_schema, Some(want));
}

#[tokio::test(start_paused = true)]
async fn planner_speed_an_unchanged_observation_is_in_the_reusable_prefix() {
    let llm = ScriptLlm::new(vec![
        says(turn("Waiting", vec![act(json!({"do":"wait"}))], false)),
        says(turn("Finished", vec![], true)),
    ]);
    let h = harness(
        PilotConfig::default(),
        llm.clone(),
        vec![menu(&["File", "New Note"], None)],
    );
    drive(&h.s.ctx, &notes_win(), &goal("anything"), h.host.as_ref()).await;
    let first = llm.seen(0);
    let later = llm.seen(1);
    let (prefix, old) = first.split_once("<history>").unwrap();
    let (again, new) = later.split_once("<history>").unwrap();
    assert!(
        prefix.contains("<elements>") && prefix.contains("File > New Note"),
        "{prefix}"
    );
    assert_eq!(prefix, again);
    assert_ne!(old, new);
    assert!(new.contains("wait"));
}

#[tokio::test(start_paused = true)]
async fn planner_speed_a_site_never_offers_app_switches_or_browser_menus() {
    let llm = ScriptLlm::new(vec![click_reply(), says(turn("Finished", vec![], true))]);
    let (p, _) = pilot_with(
        llm.clone(),
        vec![menu(&["File", "New Window"], None)],
        picker(&[]),
    );
    p.fake.add_window(browser_page("https://example.com/"));
    // Reply opens a reply: a press that changed nothing would ask for the mouse.
    p.fake
        .on_click("m:2", |s| s.elements[2].label = "Replying".into());
    type_in(&p, "open example.com in Safari and click Reply").await;
    idle(&p).await;
    let seen = llm.seen(0);
    assert!(
        !seen.contains("<menus>") && !seen.contains("<windows>"),
        "{seen}"
    );
    assert!(seen.contains("Reply"));
}

#[tokio::test(start_paused = true)]
async fn planner_speed_traces_include_the_retry_cost_without_content() {
    let llm = ScriptLlm::new(vec![
        raw("invalid output"),
        says(turn("Finished", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("secret request"),
        h.host.as_ref(),
    )
    .await;
    let t = &marks_named(&h.s.sink, "drive.turn")[0];
    assert_eq!(t.attrs["attempts"], 2);
    assert_eq!(t.attrs["input_tokens"], 20);
    assert_eq!(t.attrs["cached_tokens"], 8);
    assert_eq!(t.attrs["output_tokens"], 10);
    assert!(!t.attrs.to_string().contains("secret request"));
    assert!(!t.attrs.to_string().contains("invalid output"));
    assert_eq!(t.attrs["rejections"][0], "The model returned invalid JSON.");
}

/// An advert can hold a button that reads like the page's own, placed above it. The page's own
/// comes first, and the advert's says it is embedded, so the model is never left to guess which
/// is which.
#[tokio::test(start_paused = true)]
async fn an_embedded_look_alike_comes_after_the_pages_own_control() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Replying",
            vec![act(json!({"do":"click","n":1}))],
            false,
        )),
        says(turn("Finished", vec![], true)),
        says(turn("Finished", vec![], true)),
    ]);
    let (p, _) = pilot_with(llm.clone(), vec![], picker(&[]));
    let mut page = browser_page("https://example.com/");
    let mut frame = el(3, "AXWebArea", "Third-party ad", r(20., 100.));
    frame.path = "AXWindow/AXWebArea/AXWebArea".into();
    let mut mimic = el(4, "AXButton", "Reply", r(35., 116.));
    mimic.path = "AXWindow/AXWebArea/AXWebArea/AXButton".into();
    page.elements.extend([frame, mimic]);
    p.fake.add_window(page);
    p.fake.on_click("m:2", |s| s.info.title = "Reply".into());
    type_in(&p, "open example.com in Safari and click Reply").await;
    idle(&p).await;
    let seen = llm.seen(0);
    assert!(
        seen.contains("1. button \"Reply\"\n2. button \"Reply\" · embedded\n"),
        "{seen}"
    );
    assert!(!seen.contains("Address bar"), "{seen}");
    assert_eq!(clicks(&p.fake), ["m:2"]);
}

#[tokio::test(start_paused = true)]
async fn a_page_scroll_without_a_number_never_scrolls_the_toolbar_or_an_ad() {
    for document_scroll in [true, false] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Scrolling",
                vec![act(json!({"do":"scroll","n":null,"dir":"down"}))],
                false,
            )),
            says(turn("Finished", vec![], true)),
            says(turn("Finished", vec![], true)),
        ]);
        let (p, _) = pilot_with(llm, vec![], picker(&[]));
        let mut page = browser_page("https://example.com/");
        let mut toolbar = el(3, "AXScrollArea", "Tabs", r(20., 20.));
        toolbar.path = "AXWindow/AXToolbar/AXScrollArea".into();
        let mut ad = el(4, "AXScrollArea", "Third-party ad", r(20., 100.));
        ad.path = "AXWindow/AXWebArea/AXWebArea/AXScrollArea".into();
        page.elements.extend([toolbar, ad]);
        if document_scroll {
            let mut area = el(5, "AXScrollArea", "Pages", r(20., 120.));
            area.path = "AXWindow/AXWebArea/AXScrollArea".into();
            page.elements.push(area);
        }
        p.fake.add_window(page);
        type_in(&p, "open example.com in Safari and scroll down").await;
        idle(&p).await;
        let scrolled: Vec<_> = p
            .fake
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                DriverCall::Scroll { target, .. } => Some(target.token),
                _ => None,
            })
            .collect();
        assert_eq!(
            scrolled,
            [if document_scroll { "m:5" } else { "m:1" }],
            "{:?}",
            status(&p).outcomes
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_answer_never_continues_in_a_replaced_or_closed_window() {
    for closed in [false, true] {
        let llm = ScriptLlm::new(vec![
            asks_which_list(),
            asks_which_list(),
            says(turn("Done", vec![], true)),
        ]);
        let (p, _) = pilot_with(llm.clone(), vec![], picker(&[]));
        type_in(&p, "yo add eggs to my list").await;
        idle(&p).await;
        assert_eq!(llm.requests().len(), 2);
        let mut replacement = notes();
        replacement.info.title = "Unrelated meeting".into();
        replacement.info.on_screen = !closed;
        replacement.info.focused = false;
        p.fake.add_window(replacement);
        p.fake.add_window(mail());
        let previous = snapshots_of(&p.fake, NOTES);
        type_in(&p, "groceries").await;
        idle(&p).await;
        assert_eq!(llm.requests().len(), 2, "closed {closed}");
        assert_eq!(snapshots_of(&p.fake, NOTES), previous);
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert!(matches!(
            status(&p).outcomes.last(),
            Some((_, StepOutcome::Waiting(_) | StepOutcome::Question(_)))
        ));
    }
}

/// The trace names what each action aimed at, its number or its spot, so a run that went wrong
/// can be read back. It never holds the typed text.
#[tokio::test(start_paused = true)]
async fn an_action_trace_names_its_target_but_never_its_text() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Trying",
            vec![act(json!({"do":"click","n":999}))],
            false,
        )),
        Box::new(|seen| {
            turn(
                "Writing",
                vec![act(
                    json!({"do":"type","n":n_of(seen,"Note"),"text":"secret words"}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let g = goal("write secret words in the note");
    drive(&h.s.ctx, &notes_win(), &g, h.host.as_ref()).await;
    let acts = marks_named(&h.s.sink, "drive.action");
    assert_eq!(acts[0].attrs["n"], json!(999), "{:?}", acts[0].attrs);
    assert!(acts[1].attrs.get("n").is_some(), "{:?}", acts[1].attrs);
    for a in &acts {
        assert!(
            !format!("{:?}", a.attrs).contains("secret"),
            "{:?}",
            a.attrs
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_look_or_wait_cannot_erase_an_unresolved_failure() {
    for next in ["wait", "look"] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Trying",
                vec![act(json!({"do":"click","n":999}))],
                false,
            )),
            says(turn("Checking", vec![act(json!({"do":next}))], false)),
            says(turn("I did it", vec![], true)),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let g = goal("mark the note as read");
        let out = drive(&h.s.ctx, &notes_win(), &g, h.host.as_ref()).await;
        assert!(matches!(out.end, DriveEnd::Stopped(_)), "{out:?}");
        assert!(!bars_of(&h).iter().any(|b| b.text == "I did it"));
        assert!(clicks(&h.s.fake).is_empty());
        assert!(matches!(out.outcome(&g), StepOutcome::Failed(_)));
    }
}

#[tokio::test(start_paused = true)]
async fn an_empty_completion_is_not_an_answer_to_a_question() {
    let llm = ScriptLlm::new(vec![
        says(turn("I did it", vec![], true)),
        says(turn("I did it", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let g = goal("how many notes do I have?");
    let out = drive(&h.s.ctx, &notes_win(), &g, h.host.as_ref()).await;
    assert!(matches!(out.end, DriveEnd::Stopped(_)), "{out:?}");
    assert!(!bars_of(&h).iter().any(|b| b.text == "I did it"));
}

#[tokio::test(start_paused = true)]
async fn the_result_reports_the_actual_action_not_a_synthetic_click() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen| {
            turn(
                "Writing",
                vec![act(
                    json!({"do":"type","n":n_of(seen,"Note"),"text":"test"}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Finished", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let g = goal("append test to this note");
    let out = drive(&h.s.ctx, &notes_win(), &g, h.host.as_ref()).await;
    assert!(
        matches!(
            out.outcome(&g),
            StepOutcome::Done {
                action: wingsuit_proto::screen::ActionKind::Type,
                ..
            }
        ),
        "{out:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn no_retry_or_success_note_after_an_unconfirmed_sensitive_click() {
    let send = || -> Turn {
        Box::new(|seen| {
            let n = n_of(seen, "Send");
            turn(
                "Already sent",
                vec![act(json!({"do":"click", "n":n}))],
                true,
            )
            .to_string()
        })
    };
    let llm = ScriptLlm::new(vec![send(), send(), says(turn("Done", vec![], true))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.menus
        .unverified
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("send it to Dana"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(clicks(&h.s.fake), [token_of("Send")]);
    assert_eq!(llm.requests().len(), 1);
    assert!(matches!(out.end, DriveEnd::Stopped(_)), "{out:?}");
    assert!(!bars_of(&h).iter().any(|b| b.text == "Already sent"));
}

#[tokio::test(start_paused = true)]
async fn no_retry_when_a_typing_receipt_is_lost() {
    let write = || -> Turn {
        Box::new(|seen| {
            let n = n_of(seen, "Note");
            turn(
                "Writing",
                vec![act(json!({"do":"type", "n":n, "text":"hello"}))],
                false,
            )
            .to_string()
        })
    };
    for error in [
        DriverError::Timeout,
        DriverError::Io("missing receipt".into()),
    ] {
        let llm = ScriptLlm::new(vec![write(), write(), says(turn("Done", vec![], true))]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        h.s.fake.fail_on("type_text", error);
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("write hello"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(llm.requests().len(), 1, "{out:?}");
        assert!(
            matches!(
                out.end,
                DriveEnd::Stopped(_) | DriveEnd::Ended(StepOutcome::Blocked(_))
            ),
            "{out:?}"
        );
        assert_eq!(
            h.s.fake
                .calls()
                .iter()
                .filter(|c| matches!(c, DriverCall::TypeText { .. }))
                .count(),
            1
        );
    }
}

// ---------------------------------------------------------------- "done" has to be true

fn type_then_done(extra_done: usize) -> Arc<ScriptLlm> {
    let mut turns: Vec<Turn> = vec![Box::new(|seen: &str| {
        turn(
            "Typing",
            vec![act(
                json!({"do": "type", "n": n_of(seen, "Note"), "text": "hello"}),
            )],
            false,
        )
        .to_string()
    })];
    turns.extend((0..extra_done).map(|_| says(turn("Done", vec![], true))));
    ScriptLlm::new(turns)
}

#[tokio::test(start_paused = true)]
async fn a_done_the_screen_does_not_back_up_goes_back_to_work() {
    let llm = type_then_done(2);
    llm.script_verdicts(&[
        r#"{"verdict":"not_achieved","reason":"the font size is still 12"}"#,
        r#"{"verdict":"achieved","reason":"the note says hello"}"#,
    ]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;

    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(out.turns, 3);
    assert_eq!(llm.audits().len(), 2);
    let third = llm.seen(2);
    assert!(
        third.contains("Not done yet: the font size is still 12"),
        "{third}"
    );
    // The audit saw the goal and the screen, and was told how to judge.
    let audit = text_of(&llm.audits()[0], 0);
    assert!(
        audit.contains("<goal>put hello in the note</goal>"),
        "{audit}"
    );
    assert!(audit.contains("hello"), "{audit}");
}

/// A window that changed while the model planned (a page still filling in when it was read) is
/// no ground for "done": that done is never audited from the old view, and the next turn plans
/// from the window as it is now. Live 2026-12-19: a settings page read "0 / 0 tasks remaining"
/// while it loaded, and the run took that for the goal reached.
#[tokio::test(start_paused = true)]
async fn a_done_from_a_window_that_changed_while_the_model_planned_is_planned_again() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let loaded = Arc::new(AtomicBool::new(false));
    let fills = Arc::clone(&loaded);
    let turns: Vec<Turn> = vec![
        Box::new(|seen: &str| {
            turn(
                "Typing",
                vec![act(
                    json!({"do": "type", "n": n_of(seen, "Note"), "text": "hello"}),
                )],
                false,
            )
            .to_string()
        }),
        // The window fills in while the model thinks over what it read.
        Box::new(move |_| {
            fills.store(true, Ordering::SeqCst);
            turn("Done", vec![], true).to_string()
        }),
        says(turn("Done", vec![], true)),
    ];
    let llm = ScriptLlm::new(turns);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"the note says hello"}"#]);
    let h = cloud_harness(llm.clone());
    let win = notes_win();
    h.s.fake.on_read(win.win, move |s| {
        if loaded.load(Ordering::SeqCst) && !s.elements.iter().any(|e| e.idx == 9) {
            s.elements
                .push(el(9, "AXStaticText", "3 tasks left", r(200.0, 520.0)));
        }
    });
    let out = drive(
        &h.s.ctx,
        &win,
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;

    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(out.turns, 3);
    assert_eq!(
        llm.audits().len(),
        1,
        "the done read from the old view is never audited"
    );
    let third = llm.seen(2);
    assert!(third.contains("3 tasks left"), "{third}");
    assert!(third.contains("changed after you read it"), "{third}");
}

/// A window that never stops changing (a feed, an animation, ads that rotate) can't hold "done"
/// off for ever: after one plan from the window as it is, a second done is audited from the
/// window as it is. Live 2026-12-19: weather.com's rotating ads cost two extra reasoning turns
/// on a forecast already found.
#[tokio::test(start_paused = true)]
async fn a_window_that_keeps_changing_holds_off_done_only_a_few_times() {
    let llm = type_then_done(6);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"the note says hello"}"#]);
    let h = cloud_harness(llm.clone());
    let win = notes_win();
    h.s.fake.on_read(win.win, |s| {
        let n = s.elements.len();
        s.elements
            .push(el(100 + n as u32, "AXStaticText", "news", r(200.0, 520.0)));
    });
    let out = drive(
        &h.s.ctx,
        &win,
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;

    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(out.turns, 3);
    assert_eq!(llm.audits().len(), 1);
}

/// A done the audit keeps rejecting ends the run with what the agent found, then the check's
/// objection, and the last phase is the check that failed, not planning. Live 2026-12-19: three
/// rejected dones on a settings page ended "Couldn't plan the next step", and the agent's word
/// that the rest needed the site's own setup was lost.
#[tokio::test(start_paused = true)]
async fn a_done_the_audit_keeps_rejecting_ends_with_what_the_agent_found() {
    let mut turns: Vec<Turn> = vec![Box::new(|seen: &str| {
        turn(
            "Typing",
            vec![act(
                json!({"do": "type", "n": n_of(seen, "Note"), "text": "hello"}),
            )],
            false,
        )
        .to_string()
    })];
    for _ in 0..3 {
        turns.push(says(answer_turn(
            "Two tasks need the site's own code first",
        )));
    }
    let llm = ScriptLlm::new(turns);
    llm.script_verdicts(&[r#"{"verdict":"not_achieved","reason":"8 tasks remain"}"#; 6]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;

    let DriveEnd::Stopped(text) = &out.end else {
        panic!("{:?}", out.end)
    };
    assert!(
        text.contains("Two tasks need the site's own code first"),
        "{text}"
    );
    assert!(text.contains("8 tasks remain"), "{text}");
    assert_eq!(
        h.host.phases.lock().unwrap().last(),
        Some(&wingsuit_pilot::status::Progress::CheckResult)
    );
}

/// A long job keeps its own checklist: what a turn writes there is shown on every later turn
/// until a turn writes a new one, and the audit of a "done" reads it too.
#[tokio::test(start_paused = true)]
async fn the_checklist_a_turn_keeps_is_shown_on_later_turns_and_to_the_audit() {
    let first = "[>] write hello\n[ ] check the note";
    let second = "[x] write hello\n[>] check the note";
    let llm = ScriptLlm::new(vec![
        Box::new(move |seen: &str| {
            let mut t = turn(
                "Typing",
                vec![act(
                    json!({"do": "type", "n": n_of(seen, "Note"), "text": "hello"}),
                )],
                false,
            );
            t["checklist"] = json!(first);
            t.to_string()
        }),
        Box::new(move |_| {
            let mut t = turn("Checking", vec![act(json!({"do": "wait"}))], false);
            t["checklist"] = json!(second);
            t.to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"the note says hello"}"#]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;

    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(!llm.seen(0).contains("<checklist>"), "{}", llm.seen(0));
    let two = llm.seen(1);
    assert!(
        two.contains("<checklist>\n[>] write hello\n[ ] check the note\n</checklist>"),
        "{two}"
    );
    let three = llm.seen(2);
    assert!(
        three.contains("[x] write hello\n[>] check the note"),
        "{three}"
    );
    assert!(!three.contains("[>] write hello"), "{three}");
    let audit = text_of(&llm.audits()[0], 0);
    assert!(audit.contains("[x] write hello"), "{audit}");
}

/// The cloud schema asks every turn for its checklist, null for a goal with one part.
#[test]
fn the_cloud_schema_asks_for_the_checklist() {
    let schema = wingsuit_pilot::drive::drive_schema();
    assert!(
        schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("checklist"))
    );
    assert_eq!(
        schema["properties"]["checklist"],
        json!({"anyOf": [{"type": "string"}, {"type": "null"}]})
    );
}

#[tokio::test(start_paused = true)]
async fn the_audit_trace_records_why_a_done_was_rejected() {
    let llm = type_then_done(2);
    llm.script_verdicts(&[
        r#"{"verdict":"not_achieved","reason":"the font size is still 12"}"#,
        r#"{"verdict":"achieved","reason":"the note says hello"}"#,
    ]);
    let h = cloud_harness(llm.clone());
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;

    let audits = marks_named(&h.s.sink, "drive.verify");
    assert_eq!(audits.len(), 2);
    assert_eq!(audits[0].attrs["verdict"], "not_achieved");
    assert_eq!(audits[0].attrs["reason"], "the font size is still 12");
    // A pass has nothing to explain.
    assert_eq!(audits[1].attrs["verdict"], "achieved");
    assert!(audits[1].attrs.get("reason").is_none());
    // Which model judged, so a slow audit can be told from a slow model.
    for a in &audits {
        let model = a.attrs["model"].as_str().unwrap_or_default();
        assert!(!model.is_empty(), "{audits:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_long_audit_reason_is_traced_whole_but_the_agent_and_user_see_it_short() {
    let long = format!("the text is not shown at 14 pt {}", "and so on ".repeat(30));
    let verdict = format!(r#"{{"verdict":"not_achieved","reason":"{long}"}}"#);
    let llm = type_then_done(2);
    llm.script_verdicts(&[&verdict, r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;

    let traced = marks_named(&h.s.sink, "drive.verify")[0].attrs["reason"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(traced.chars().count() > 200, "{traced}");
    let third = llm.seen(2);
    let line = third
        .lines()
        .find(|l| l.contains("Not done yet:"))
        .expect(&third);
    assert!(line.chars().count() < 200, "{line}");
}

#[tokio::test(start_paused = true)]
async fn the_audit_counts_a_tools_read_back_as_proof_but_not_a_save() {
    let llm = type_then_done(1);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;

    let system = llm.audits()[0].system.clone();
    // A tool that reads the value back from the document is evidence the screen may not show.
    assert!(
        system.contains("read the value back"),
        "the audit is not told a read-back counts: {system}"
    );
    // Saving, selecting and clicking still prove nothing about a property.
    assert!(system.contains("pressing Save or Return"), "{system}");
}

#[tokio::test(start_paused = true)]
async fn a_done_that_keeps_failing_the_audit_stops_and_says_why() {
    let llm = type_then_done(3);
    // Every check says no: the audit's, and the reasoning model's second look at its own dones.
    llm.script_verdicts(&[r#"{"verdict":"not_achieved","reason":"the font size is still 12"}"#; 5]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;

    let DriveEnd::Stopped(why) = &out.end else {
        panic!("{:?}", out.end);
    };
    assert!(why.contains("the font size is still 12"), "{why}");
    assert!(!matches!(out.outcome(&goal("x")), StepOutcome::Done { .. }));
}

#[tokio::test(start_paused = true)]
async fn an_audit_that_cannot_answer_lets_done_stand() {
    // An empty or broken verdict never blocks a goal that finished.
    let llm = type_then_done(1);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(llm.audits().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_local_model_is_never_audited() {
    let llm = type_then_done(1);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(llm.audits().is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_answer_is_not_audited() {
    let llm = ScriptLlm::new(vec![says(answer_turn("It says groceries."))]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("what does the note say"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        matches!(out.end, DriveEnd::Done { answer: Some(_) }),
        "{:?}",
        out.end
    );
    assert!(llm.audits().is_empty());
}

/// A "done" that sums up what it did is still a claim that the goal is reached: when the goal
/// asked no question, the screen is checked all the same.
#[tokio::test(start_paused = true)]
async fn a_done_that_sums_up_its_changes_is_audited() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Typing",
                vec![act(
                    json!({"do": "type", "n": n_of(seen, "Note"), "text": "hello"}),
                )],
                false,
            )
            .to_string()
        }),
        says(answer_turn("Put hello in the note in bold.")),
        says(answer_turn("Put hello in the note.")),
    ]);
    llm.script_verdicts(&[
        r#"{"verdict":"not_achieved","reason":"hello is not bold"}"#,
        r#"{"verdict":"achieved","reason":""}"#,
    ]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(llm.audits().len(), 2);
    assert!(
        llm.seen(2).contains("Not done yet: hello is not bold"),
        "{}",
        llm.seen(2)
    );
    assert!(
        matches!(out.end, DriveEnd::Done { answer: Some(_) }),
        "{:?}",
        out.end
    );
}

/// Every audit is the screen model's, with a picture or without: judging a window is its job.
/// Live 2026-12-18: the planner's model, auditing from text, twice refused a run that had
/// finished (it read the note's lines wrong), and each refusal cost the reasoning model 15 s.
#[tokio::test(start_paused = true)]
async fn an_audit_from_text_is_made_by_the_model_that_sees_the_screen() {
    let llm = type_then_done(2);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;
    let audits = llm.audits();
    assert_eq!(audits.len(), 1);
    assert!(
        !audits[0]
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .any(|p| matches!(p, Part::ImagePng(_)))
    );
    assert_eq!(llm.audit_models(), [SEE_MODEL]);
}

/// `inner`, as if a backup wrote every answer: each one names `by`.
struct AnsweredBy {
    inner: Arc<ScriptLlm>,
    by: &'static str,
}

impl AnsweredBy {
    fn stamp(&self, res: Result<LlmResponse, LlmError>) -> Result<LlmResponse, LlmError> {
        res.map(|mut r| {
            r.answered_by = Some(self.by.into());
            r
        })
    }
}

#[async_trait]
impl LlmClient for AnsweredBy {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.stamp(self.inner.complete(model, req).await)
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.stamp(self.inner.stream(model, req, tx).await)
    }

    fn provider(&self) -> &'static str {
        "script"
    }
}

/// A turn or an audit a backup answered is traced with the backup's model, not the one asked:
/// the trace says who judged. Live 2026-12-19: an audit traced as gemini-3-flash-preview, which
/// had run out of its day's quota, was Haiku's.
#[tokio::test(start_paused = true)]
async fn a_turn_or_audit_a_backup_answered_is_traced_with_its_model() {
    let llm = type_then_done(2);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    fake.add_window(notes());
    let m = Menus::new(fake.clone(), vec![], new_note);
    let backed = Arc::new(AnsweredBy {
        inner: llm.clone(),
        by: "backup-model",
    });
    let router = llm_router(backed, ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake, m, PilotConfig::default(), router);
    let out = drive(
        &s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        &RecHost::default(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None }, "{out:?}");
    let turns = marks_named(&s.sink, "drive.turn");
    assert!(!turns.is_empty());
    for t in &turns {
        assert_eq!(t.attrs["model"], "backup-model", "{turns:?}");
    }
    let verify = marks_named(&s.sink, "drive.verify");
    assert_eq!(verify.len(), 1);
    assert_eq!(verify[0].attrs["model"], "backup-model", "{verify:?}");
}

/// What the goal asks for can show only in how the window looks (bold, a colour): the text of
/// the screen can't show it. The audit says so, and is asked again with a picture of the
/// window, by the model that sees the screen.
#[tokio::test(start_paused = true)]
async fn an_audit_that_needs_the_picture_is_shown_the_window() {
    let llm = type_then_done(2);
    llm.script_verdicts(&[
        r#"{"verdict":"needs_picture","reason":"bold shows only in the picture"}"#,
        r#"{"verdict":"not_achieved","reason":"hello is not bold"}"#,
        r#"{"verdict":"achieved","reason":""}"#,
    ]);
    let h = cloud_harness(llm.clone());
    // The window may be pictured: this agent works in it, and the screen shows.
    *h.menus.screen.lock().unwrap() = Some(grey_png(800, 600));
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, notes_win().win)
        .unwrap();
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    let audits = llm.audits();
    assert_eq!(audits.len(), 3);
    let pictured = |req: &LlmRequest| {
        req.messages
            .iter()
            .flat_map(|m| &m.parts)
            .any(|p| matches!(p, Part::ImagePng(_)))
    };
    assert!(!pictured(&audits[0]));
    assert!(pictured(&audits[1]));
    assert_eq!(llm.audit_models()[1], SEE_MODEL);
    assert!(
        llm.seen(2).contains("Not done yet: hello is not bold"),
        "{}",
        llm.seen(2)
    );
    let system = &audits[0].system;
    assert!(system.contains("needs_picture"), "{system}");
}

/// A "needs_picture" with no picture to be had (capture refused) lets the done stand, as any
/// audit that cannot answer does.
#[tokio::test(start_paused = true)]
async fn an_audit_that_cannot_have_its_picture_lets_done_stand() {
    let llm = type_then_done(1);
    llm.script_verdicts(&[
        r#"{"verdict":"needs_picture","reason":"bold shows only in the picture"}"#,
    ]);
    let h = cloud_harness(llm.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, notes_win().win)
        .unwrap();
    h.s.fake.fail_on(
        "capture_png",
        wingsuit_hands::DriverError::NotFound("window".into()),
    );
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(llm.audits().len(), 1);
}

// ---------------------------------------------------------------- words said while it works

/// Hands the loop, at each look, the next batch of words the user said over it.
struct SteerHost {
    rec: RecHost,
    said: Mutex<VecDeque<Vec<String>>>,
    /// The words the loop handed back unheard.
    unheard: Mutex<Vec<String>>,
}

#[async_trait]
impl DriveHost for SteerHost {
    async fn enter(&self, win: &WindowInfo) -> bool {
        self.rec.enter(win).await
    }
    fn line(&self, text: &str) -> usize {
        self.rec.line(text)
    }
    fn line_end(&self, i: usize, ok: bool) {
        self.rec.line_end(i, ok)
    }
    fn steer(&self) -> Vec<String> {
        self.said.lock().unwrap().pop_front().unwrap_or_default()
    }
    fn unheard(&self, words: &[String]) {
        self.unheard.lock().unwrap().extend(words.iter().cloned());
    }
}

#[tokio::test(start_paused = true)]
async fn words_said_while_the_loop_works_join_its_goal_from_the_next_look_on() {
    let wait = || says(turn("Waiting", vec![act(json!({"do": "wait"}))], false));
    let llm = ScriptLlm::new(vec![wait(), wait(), wait()]);
    let cfg = PilotConfig {
        drive: DriveLimits {
            max_turns: 3,
            ..DriveLimits::default()
        },
        ..PilotConfig::default()
    };
    let h = harness(cfg, llm.clone(), vec![]);
    // Nothing before the first look, a correction before the second, nothing after.
    let host = SteerHost {
        rec: RecHost::default(),
        said: Mutex::new(vec![vec![], vec![" make it shorter ".into()]].into()),
        unheard: Mutex::default(),
    };
    let out = drive(&h.s.ctx, &notes_win(), &goal("wait around"), &host).await;

    assert_eq!(out.turns, 3);
    let first = llm.seen(0);
    assert!(!first.contains("They added:"), "{first}");
    let noted = "The user added to the goal while you worked";
    for later in [llm.seen(1), llm.seen(2)] {
        // In the goal from then on, trimmed, and only once; noted once in the history.
        assert_eq!(
            later
                .matches("\nThey added: make it shorter</goal>")
                .count(),
            1,
            "{later}"
        );
        assert_eq!(later.matches(noted).count(), 1, "{later}");
    }
}

/// A host whose user adds `words` before the loop's second look.
fn adding_before_second_look(words: &str) -> SteerHost {
    SteerHost {
        rec: RecHost::default(),
        said: Mutex::new(vec![vec![], vec![words.to_string()]].into()),
        unheard: Mutex::default(),
    }
}

/// Breaks if the audit of a "done" judges the goal as first said: it must read the words the
/// user added while the loop worked, and be told that the newest words win.
#[tokio::test(start_paused = true)]
async fn the_audit_of_a_done_reads_the_goal_as_corrected() {
    let llm = type_then_done(1);
    let h = cloud_harness(llm.clone());
    let host = adding_before_second_look("actually make it say hello");
    let out = drive(&h.s.ctx, &notes_win(), &goal("put hi in the note"), &host).await;

    assert_eq!(out.end, DriveEnd::Done { answer: None });
    let audits = llm.audits();
    assert_eq!(audits.len(), 1);
    let audit = text_of(&audits[0], 0);
    assert!(
        audit.contains("<goal>put hi in the note\nThey added: actually make it say hello</goal>"),
        "{audit}"
    );
    let told = &audits[0].system;
    assert!(
        told.contains("They added:") && told.contains("newest words win"),
        "{told}"
    );
}

/// Breaks if words the person adds while the loop works make the loop doubt a "done" the window
/// backs: the model reads them, and nothing in the code holds the done back.
#[tokio::test(start_paused = true)]
async fn a_save_the_user_takes_back_while_the_loop_works_no_longer_blocks_done() {
    let llm = type_then_done(2);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let host = adding_before_second_look("actually don't save it");
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("type hello in the note and save it"),
        &host,
    )
    .await;

    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(llm.requests().len(), 2, "the first done stood");
    assert!(pressed(&h.s.fake).is_empty());
}

/// Breaks if words the person adds after the work landed send the loop round again: the save
/// and the open already ran, so the first done stands.
#[tokio::test(start_paused = true)]
async fn an_app_that_opened_after_the_save_stays_done_when_the_user_adds_words() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Saving",
            vec![
                act(json!({"do": "key", "keys": "cmd+s"})),
                act(json!({"do": "open", "app": "Notes"})),
            ],
            false,
        )),
        says(turn("Done", vec![], true)),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.set_key_effect(MAIL, "cmd+s", Effect::Confirmed);
    let host = adding_before_second_look("thanks, be quick");
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("Save this document and then open Notes"),
        &host,
    )
    .await;

    assert_eq!(out.end, DriveEnd::Done { answer: None }, "{out:?}");
    assert_eq!(out.win.win, NOTES);
    assert_eq!(llm.requests().len(), 2, "the first done stood");
}

/// Breaks if words the loop took are lost when the look after them fails: no plan read them,
/// so the loop hands them back.
#[tokio::test(start_paused = true)]
async fn words_taken_before_a_failed_look_go_back_unheard() {
    let driver: Arc<std::sync::OnceLock<Arc<FakeDriver>>> = Arc::default();
    let armed = driver.clone();
    let llm = ScriptLlm::new(vec![Box::new(move |_: &str| {
        // The loop's next look fails.
        let fake = armed.get().expect("the driver");
        fake.fail_on("snapshot", DriverError::Io("the window went away".into()));
        turn("Waiting", vec![act(json!({"do": "wait"}))], false).to_string()
    })]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let _ = driver.set(h.s.fake.clone());
    let host = adding_before_second_look("and make it shorter");
    let out = drive(&h.s.ctx, &notes_win(), &goal("tidy up the note"), &host).await;

    assert!(
        matches!(out.end, DriveEnd::Ended(StepOutcome::Failed(_))),
        "{out:?}"
    );
    assert_eq!(llm.requests().len(), 1, "a plan read the words");
    assert_eq!(*host.unheard.lock().unwrap(), ["and make it shorter"]);
}

/// Breaks if words the loop took are lost when the plan that would read them fails.
#[tokio::test(start_paused = true)]
async fn words_taken_before_a_failed_plan_go_back_unheard() {
    // One plan only: the next one fails.
    let llm = ScriptLlm::new(vec![says(turn(
        "Waiting",
        vec![act(json!({"do": "wait"}))],
        false,
    ))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let host = adding_before_second_look("and make it shorter");
    let out = drive(&h.s.ctx, &notes_win(), &goal("tidy up the note"), &host).await;

    assert!(matches!(out.end, DriveEnd::Stopped(_)), "{out:?}");
    assert!(llm.seen(1).contains("They added: and make it shorter"));
    assert_eq!(*host.unheard.lock().unwrap(), ["and make it shorter"]);
}

/// Breaks if words a plan already read go back as unheard when the loop ends after it.
#[tokio::test(start_paused = true)]
async fn words_a_plan_read_never_go_back() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn("Looking", vec![act(json!({"do": "click", "n": n}))], false).to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let host = adding_before_second_look("thanks, be quick");
    let out = drive(&h.s.ctx, &notes_win(), &goal("tidy up the note"), &host).await;

    assert_eq!(out.end, DriveEnd::Done { answer: None }, "{out:?}");
    assert!(host.unheard.lock().unwrap().is_empty());
}

/// Breaks if words the loop took before it asks the user go back unheard: the question's reply
/// goes on with the goal as the user corrected it, so they would run twice.
#[tokio::test(start_paused = true)]
async fn words_taken_before_the_loop_asks_stay_with_its_question() {
    let mut ask = turn("Checking", vec![], false);
    ask["ask"] = json!("Which note?");
    // The quick plan drafts a question; the reasoning model's look at it fails.
    let llm = ScriptLlm::new(vec![says(ask)]);
    let h = cloud_harness(llm.clone());
    let host = adding_before_second_look("the one about lunch");
    let out = drive(&h.s.ctx, &notes_win(), &goal("tidy up the note"), &host).await;

    assert_eq!(out.end, DriveEnd::Asked("Which note?".into()), "{out:?}");
    assert!(llm.seen(1).contains("They added: the one about lunch"));
    assert!(host.unheard.lock().unwrap().is_empty());
}

/// Breaks if the loop ends as done with the user's words unread: words that came in after it
/// took the turn's (while it made its last plan, or checked it was done) make it plan again.
#[tokio::test(start_paused = true)]
async fn words_added_while_the_loop_finishes_make_it_plan_again() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn("Looking", vec![act(json!({"do": "click", "n": n}))], false).to_string()
        }),
        says(turn("Done", vec![], true)),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    // Nothing at the first two looks: the words come in as the loop finishes.
    let host = SteerHost {
        rec: RecHost::default(),
        said: Mutex::new(vec![vec![], vec![], vec!["and make it shorter".into()]].into()),
        unheard: Mutex::default(),
    };
    let out = drive(&h.s.ctx, &notes_win(), &goal("tidy up the note"), &host).await;

    assert_eq!(llm.requests().len(), 3, "a plan read the words: {out:?}");
    assert!(
        llm.seen(2).contains("They added: and make it shorter"),
        "{}",
        llm.seen(2)
    );
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(host.unheard.lock().unwrap().is_empty());
}

// ---------------------------------------------------------------- show: the turn's marks

fn turn_with_show(show: serde_json::Value) -> String {
    json!({"note": "Done", "actions": [], "done": true, "answer": null, "ask": null, "show": show})
        .to_string()
}

/// A turn can mark elements on screen: numbers of this turn's list plus a short caption.
#[test]
fn a_turn_with_show_parses_and_cleans_it() {
    use wingsuit_pilot::drive::show::Show;
    let t = parse_turn(&turn_with_show(
        json!({"n": [0, 12, 13], "text": "  Got it  "}),
    ))
    .unwrap();
    assert_eq!(
        t.show,
        Some(Show {
            n: vec![12, 13],
            t: vec![],
            text: Some("Got it".into())
        })
    );
}

#[test]
fn a_turn_without_show_still_parses() {
    let t = parse_turn(&turn("Done", vec![], true).to_string()).unwrap();
    assert_eq!(t.show, None);
    let t = parse_turn(&turn_with_show(serde_json::Value::Null)).unwrap();
    assert_eq!(t.show, None);
}

#[test]
fn a_show_with_no_numbers_is_dropped() {
    for n in [json!([0]), json!([])] {
        let t = parse_turn(&turn_with_show(json!({"n": n, "text": "x"}))).unwrap();
        assert_eq!(t.show, None, "{n}");
    }
}

#[test]
fn a_blank_caption_is_none() {
    use wingsuit_pilot::drive::show::Show;
    for text in [json!("   "), serde_json::Value::Null] {
        let t = parse_turn(&turn_with_show(json!({"n": [4], "text": text}))).unwrap();
        assert_eq!(
            t.show,
            Some(Show {
                n: vec![4],
                t: vec![],
                text: None
            }),
            "{text}"
        );
    }
}

#[test]
fn show_caps_the_numbers() {
    let n: Vec<u32> = (1..=30).collect();
    let t = parse_turn(&turn_with_show(json!({"n": n, "text": null}))).unwrap();
    assert_eq!(
        t.show.unwrap().n.len(),
        wingsuit_pilot::drive::show::MAX_SHOW_N
    );
}

/// Both schemas make the model say `show` every turn, as null or as the marks.
#[test]
fn both_schemas_carry_show() {
    let local: serde_json::Value =
        serde_json::from_str(include_str!("../src/prompts/drive-local.json")).unwrap();
    for (name, schema) in [
        ("cloud", wingsuit_pilot::drive::drive_schema()),
        ("local", local),
    ] {
        let show = &schema["properties"]["show"];
        assert!(show.is_object(), "{name}: {schema}");
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("show")),
            "{name}"
        );
        let object = show["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["type"] == "object")
            .unwrap_or_else(|| panic!("{name}: {show}"));
        assert_eq!(
            object["properties"]["n"]["items"]["type"], "integer",
            "{name}"
        );
        assert!(object["properties"]["text"].is_object(), "{name}");
        assert_eq!(object["additionalProperties"], false, "{name}");
        assert!(
            show["anyOf"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["type"] == "null"),
            "{name}"
        );
    }
}

#[test]
fn both_prompts_teach_show() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT};
    assert!(DRIVE_PROMPT.contains("- show:"), "{DRIVE_PROMPT}");
    assert!(
        LOCAL_DRIVE_PROMPT.contains(r#""show":{"n":["#),
        "{LOCAL_DRIVE_PROMPT}"
    );
    assert!(
        LOCAL_DRIVE_PROMPT.contains(r#""show":null"#),
        "{LOCAL_DRIVE_PROMPT}"
    );
}

/// Only numbered elements can be marked: both prompts say so, so the model writes null rather
/// than a nearby number that stands in for unnumbered text (keyboard keys for a word, say).
#[test]
fn both_prompts_say_only_numbered_elements_can_be_marked() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT};
    for prompt in [DRIVE_PROMPT, LOCAL_DRIVE_PROMPT] {
        assert!(prompt.contains("has no number"), "{prompt}");
    }
    // The answer example does not teach a small model to mark a number it never saw.
    assert!(
        !LOCAL_DRIVE_PROMPT.contains(r#""text":"Total""#),
        "{LOCAL_DRIVE_PROMPT}"
    );
}

// ---------------------------------------------------------------- show: drawn by the loop

/// The loop's marks (circles and notes), without the ghost cursors of its actions.
fn shown(h: &Harness) -> Vec<wingsuit_proto::messages::Mark> {
    use wingsuit_proto::messages::Mark;
    h.s.ui
        .rec
        .marks()
        .into_iter()
        .filter(|m| matches!(m, Mark::Circle { .. } | Mark::ArrowNote { .. }))
        .collect()
}

fn circle_and_note(rect: Rect, text: &str) -> Vec<wingsuit_proto::messages::Mark> {
    use wingsuit_proto::messages::Mark;
    vec![
        Mark::Circle { rect },
        Mark::ArrowNote {
            target: rect,
            text: text.into(),
        },
    ]
}

/// The Notes body, where the typing tests write.
fn note_frame() -> Rect {
    notes()
        .elements
        .into_iter()
        .find(|e| e.label == "Note")
        .unwrap()
        .frame
}

/// One typing turn, then `dones` done turns that each mark the note.
fn type_then_done_showing(dones: usize) -> Arc<ScriptLlm> {
    let mut turns: Vec<Turn> = vec![Box::new(|seen: &str| {
        turn(
            "Typing",
            vec![act(
                json!({"do": "type", "n": n_of(seen, "Note"), "text": "hello"}),
            )],
            false,
        )
        .to_string()
    })];
    turns.extend((0..dones).map(|_| -> Turn {
        Box::new(|seen: &str| {
            let mut t = turn("Done", vec![], true);
            t["show"] = json!({"n": [n_of(seen, "Note")], "text": "Got it"});
            t.to_string()
        })
    }));
    ScriptLlm::new(turns)
}

const SUBJECT_ANSWER: &str = "The subject is Lunch.";

/// The answer to "what's the subject", marking the Subject field it read.
fn subject_answer() -> Turn {
    Box::new(|seen: &str| {
        let mut t = answer_turn(SUBJECT_ANSWER);
        t["show"] = json!({"n": [n_of(seen, "Subject")], "text": "Subject"});
        t.to_string()
    })
}

/// The Subject field's frame in the Mail fixture.
fn subject_frame() -> Rect {
    frame_of("Subject")
}

#[tokio::test(start_paused = true)]
async fn a_finished_turn_marks_the_result() {
    let llm = type_then_done_showing(1);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"the note says hello"}"#]);
    let h = cloud_harness(llm.clone());
    h.s.fake.set_front(NOTES);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(llm.audits().len(), 1);
    assert_eq!(shown(&h), circle_and_note(note_frame(), "Got it"));
}

#[tokio::test(start_paused = true)]
async fn an_answer_turn_marks_what_it_read() {
    let h = harness(
        PilotConfig::default(),
        ScriptLlm::new(vec![subject_answer()]),
        vec![],
    );
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("what's the subject of this email"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some(SUBJECT_ANSWER.into())
        }
    );
    assert_eq!(shown(&h), circle_and_note(subject_frame(), "Subject"));
    assert_eq!(bars_of(&h).pop().unwrap().text, SUBJECT_ANSWER);
}

#[tokio::test(start_paused = true)]
async fn a_mid_run_show_is_drawn_before_the_actions_run() {
    use wingsuit_proto::messages::Mark;
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let note = n_of(seen, "Note");
            let mut t = turn(
                "Typing",
                vec![act(json!({"do": "type", "n": note, "text": "hello"}))],
                false,
            );
            t["show"] = json!({"n": [note], "text": "Writing here"});
            t.to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm);
    h.s.fake.set_front(NOTES);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(shown(&h), circle_and_note(note_frame(), "Writing here"));
    let marks = h.s.ui.rec.marks();
    let circle = marks
        .iter()
        .position(|m| matches!(m, Mark::Circle { .. }))
        .unwrap();
    let cursor = marks
        .iter()
        .position(|m| matches!(m, Mark::GhostCursor { .. }))
        .expect("the type draws its ghost cursor");
    assert!(circle < cursor, "{marks:?}");
}

#[tokio::test(start_paused = true)]
async fn unknown_numbers_draw_nothing_and_the_loop_goes_on() {
    let llm = ScriptLlm::new(vec![Box::new(|_: &str| {
        let mut t = answer_turn(SUBJECT_ANSWER);
        t["show"] = json!({"n": [99], "text": "x"});
        t.to_string()
    })]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("what's the subject of this email"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        matches!(out.end, DriveEnd::Done { answer: Some(_) }),
        "{:?}",
        out.end
    );
    assert!(shown(&h).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_rejected_done_draws_nothing_and_an_accepted_one_draws_once() {
    let llm = type_then_done_showing(2);
    llm.script_verdicts(&[
        r#"{"verdict":"not_achieved","reason":"the note is empty"}"#,
        r#"{"verdict":"achieved","reason":"the note says hello"}"#,
    ]);
    let h = cloud_harness(llm.clone());
    h.s.fake.set_front(NOTES);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put hello in the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(llm.audits().len(), 2);
    assert_eq!(shown(&h), circle_and_note(note_frame(), "Got it"));
}

#[tokio::test(start_paused = true)]
async fn an_ask_turn_draws_nothing() {
    let q = "Which Dana, Lee or Ortiz?";
    let asks = move |seen: &str| {
        let mut t =
            json!({"note": "Checking", "actions": [], "done": false, "answer": null, "ask": q});
        t["show"] = json!({"n": [n_of(seen, "Send")], "text": "Send"});
        t.to_string()
    };
    // The loop holds its first question once: the model asks it twice.
    let llm = ScriptLlm::new(vec![Box::new(asks), Box::new(asks)]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("message dana"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Asked(q.into()));
    assert!(shown(&h).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_covered_window_draws_nothing_but_the_answer_still_shows() {
    let h = harness(
        PilotConfig::default(),
        ScriptLlm::new(vec![subject_answer()]),
        vec![],
    );
    h.s.fake.set_front(NOTES);
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("what's the subject of this email"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some(SUBJECT_ANSWER.into())
        }
    );
    assert!(shown(&h).is_empty());
    assert_eq!(bars_of(&h).pop().unwrap().text, SUBJECT_ANSWER);
}

/// A bad `show` is dropped or cleaned, never a reason to throw away the turn's actions.
#[test]
fn a_malformed_show_never_breaks_the_turn() {
    use wingsuit_pilot::drive::show::Show;
    let cases = [
        (json!({"n": [-1, 4], "text": "x"}), Some(vec![4])),
        (
            json!({"n": [4.5, 4_294_967_296_u64, 3], "text": "x"}),
            Some(vec![3]),
        ),
        (json!({"n": "4", "text": "x"}), None),
        (json!({"text": "x"}), None),
        (json!("circle it"), None),
        (json!([4]), None),
    ];
    for (show, want) in cases {
        let mut t = turn(
            "Typing",
            vec![act(json!({"do": "type", "n": 2, "text": "hi"}))],
            false,
        );
        t["show"] = show.clone();
        let parsed = parse_turn(&t.to_string()).unwrap_or_else(|e| panic!("{show}: {e}"));
        assert_eq!(parsed.actions.len(), 1, "{show}");
        assert_eq!(
            parsed.show,
            want.map(|n| Show {
                n,
                t: vec![],
                text: Some("x".into())
            }),
            "{show}"
        );
    }
}

// ---------------------------------------------------------------- show: text lines (t-ids)

/// The turn's observation, as the model was sent it.
fn seen_by(llm: &ScriptLlm) -> String {
    llm.seen(0)
}

/// Mail with static text under its controls: a Total, two lines that say the same thing, and
/// a line with no size.
fn mail_with_text() -> WindowSnapshot {
    let mut inv = mail();
    let mut total = el(9, "AXStaticText", "Total", r(20.0, 500.0));
    total.value = Some("$420.00".into());
    inv.elements.push(total);
    inv.elements
        .push(el(10, "AXStaticText", "Pending", r(20.0, 530.0)));
    inv.elements
        .push(el(11, "AXStaticText", "Pending", r(120.0, 530.0)));
    let mut flat = el(12, "AXStaticText", "Footnote", r(20.0, 560.0));
    flat.frame.h = 0.0;
    inv.elements.push(flat);
    inv
}

/// A text line with a size gets a t-number the model can mark, unless the same words stand in
/// another place too.
#[tokio::test(start_paused = true)]
async fn a_text_line_from_one_element_gets_a_t_number() {
    let llm = ScriptLlm::new(vec![says(answer_turn("It is $420.00."))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(mail_with_text());
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("what's the total on the Acme thing"),
        h.host.as_ref(),
    )
    .await;
    let seen = seen_by(&llm);
    let text: Vec<&str> = seen
        .split("<text>\n")
        .nth(1)
        .and_then(|rest| rest.split("\n</text>").next())
        .expect(&seen)
        .lines()
        .collect();
    // t-numbers go on from the last element number: an n that names one is never an element.
    let last_n = seen
        .split("<elements>\n")
        .nth(1)
        .expect(&seen)
        .lines()
        .take_while(|l| *l != "</elements>")
        .filter_map(|l| l.split('.').next()?.trim().parse::<u64>().ok())
        .max()
        .expect(&seen);
    let total = format!("t{}. Total: $420.00", last_n + 1);
    assert_eq!(
        text,
        [total.as_str(), "Pending", "Pending", "Footnote"],
        "{seen}"
    );
}

/// A model that clicks a t-number as if it were an element clicks nothing.
#[tokio::test(start_paused = true)]
async fn a_t_number_used_as_an_action_clicks_nothing() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Opening the total",
                vec![act(
                    json!({"do": "click", "n": t_of(seen, "Total: $420.00")}),
                )],
                false,
            )
            .to_string()
        }),
        says(answer_turn("It is $420.00.")),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(mail_with_text());
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("open the Acme total"),
        h.host.as_ref(),
    )
    .await;
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", clicks(&h.s.fake));
}

#[test]
fn a_show_can_name_text_lines() {
    use wingsuit_pilot::drive::show::{MAX_SHOW_N, Show};
    let t = parse_turn(&turn_with_show(
        json!({"n": [], "t": [0, 3], "text": "Got it"}),
    ))
    .unwrap();
    assert_eq!(
        t.show,
        Some(Show {
            n: vec![],
            t: vec![3],
            text: Some("Got it".into())
        })
    );
    let many: Vec<u32> = (1..=30).collect();
    let t = parse_turn(&turn_with_show(json!({"n": [], "t": many, "text": null}))).unwrap();
    assert_eq!(t.show.unwrap().t.len(), MAX_SHOW_N);
    let t = parse_turn(&turn_with_show(
        json!({"n": [], "t": [-2, "4"], "text": "x"}),
    ))
    .unwrap();
    assert_eq!(t.show, None);
}

#[test]
fn both_schemas_carry_show_t() {
    let local: serde_json::Value =
        serde_json::from_str(include_str!("../src/prompts/drive-local.json")).unwrap();
    for (name, schema) in [
        ("cloud", wingsuit_pilot::drive::drive_schema()),
        ("local", local),
    ] {
        let object = schema["properties"]["show"]["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["type"] == "object")
            .cloned()
            .unwrap();
        assert_eq!(
            object["properties"]["t"]["items"]["type"], "integer",
            "{name}"
        );
        assert!(
            object["required"].as_array().unwrap().contains(&json!("t")),
            "{name}"
        );
    }
}

#[test]
fn both_prompts_teach_t_numbers_for_show_only() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT};
    assert!(DRIVE_PROMPT.contains(r#""t": ["#), "{DRIVE_PROMPT}");
    assert!(
        LOCAL_DRIVE_PROMPT.contains(r#""t":["#),
        "{LOCAL_DRIVE_PROMPT}"
    );
    for prompt in [DRIVE_PROMPT, LOCAL_DRIVE_PROMPT] {
        assert!(prompt.contains("only for show"), "{prompt}");
    }
}

/// The t-number the observation gives the `<text>` line `line`.
fn t_of(seen: &str, line: &str) -> u64 {
    seen.lines()
        .find_map(|l| {
            let (id, rest) = l.split_once(". ")?;
            (rest == line).then(|| id.strip_prefix('t')?.parse().ok())?
        })
        .unwrap_or_else(|| panic!("no t-number for {line} in:\n{seen}"))
}

/// An answer that marks the `<text>` line it read, and optionally a numbered element too.
fn total_answer(with_subject: bool) -> Turn {
    Box::new(move |seen: &str| {
        let mut t = answer_turn("It is $420.00.");
        let n: Vec<u64> = if with_subject {
            vec![n_of(seen, "Subject")]
        } else {
            vec![]
        };
        t["show"] = json!({"n": n, "t": [t_of(seen, "Total: $420.00")], "text": "Total"});
        t.to_string()
    })
}

#[tokio::test(start_paused = true)]
async fn an_answer_turn_marks_the_text_line_it_read() {
    let h = harness(
        PilotConfig::default(),
        ScriptLlm::new(vec![total_answer(false)]),
        vec![],
    );
    h.s.fake.add_window(mail_with_text());
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("what's the total on the Acme thing"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        matches!(out.end, DriveEnd::Done { answer: Some(_) }),
        "{:?}",
        out.end
    );
    assert_eq!(shown(&h), circle_and_note(r(20.0, 500.0), "Total"));
}

#[tokio::test(start_paused = true)]
async fn a_show_unites_elements_and_text_lines() {
    let h = harness(
        PilotConfig::default(),
        ScriptLlm::new(vec![total_answer(true)]),
        vec![],
    );
    h.s.fake.add_window(mail_with_text());
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("what's the total on the Acme thing"),
        h.host.as_ref(),
    )
    .await;
    // Subject at (20, 80) and Total at (20, 500), both 80x24.
    let both = Rect {
        x: 20.0,
        y: 80.0,
        w: 80.0,
        h: 444.0,
    };
    assert_eq!(shown(&h), circle_and_note(both, "Total"));
}

#[tokio::test(start_paused = true)]
async fn a_t_number_not_in_this_turn_draws_nothing() {
    let llm = ScriptLlm::new(vec![Box::new(|_: &str| {
        let mut t = answer_turn("It is $420.00.");
        t["show"] = json!({"n": [], "t": [99], "text": "Total"});
        t.to_string()
    })]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(mail_with_text());
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("what's the total on the Acme thing"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        matches!(out.end, DriveEnd::Done { answer: Some(_) }),
        "{:?}",
        out.end
    );
    assert!(shown(&h).is_empty());
}

// ---------------------------------------------------------------- show: the screen at the mark

/// The Subject answer, written while something new appears in Mail at `frame`, on every turn:
/// a window that keeps changing is planned again only a few times, then its answer stands. The
/// fake is set once the harness exists.
fn subject_answer_while(
    frame: Rect,
) -> (Arc<ScriptLlm>, Arc<std::sync::OnceLock<Arc<FakeDriver>>>) {
    let fake: Arc<std::sync::OnceLock<Arc<FakeDriver>>> = Arc::default();
    let turns: Vec<Turn> = (0..3)
        .map(|_| {
            let later = fake.clone();
            let answer = subject_answer();
            Box::new(move |seen: &str| {
                let fake = later.get().expect("the harness set the fake");
                let mut changed = fake.snapshot_of(MAIL).unwrap_or_else(mail);
                let n = u32::try_from(changed.elements.len()).unwrap();
                changed
                    .elements
                    .push(el(30 + n, "AXGroup", "Congratulations", frame));
                fake.add_window(changed);
                answer(seen)
            }) as Turn
        })
        .collect();
    (ScriptLlm::new(turns), fake)
}

/// A dialog that opens over what the model read, while it writes the answer, would put the
/// circle on the dialog: nothing is drawn, and the answer still shows.
#[tokio::test(start_paused = true)]
async fn a_screen_that_changes_at_the_mark_while_the_model_answers_draws_nothing() {
    let (llm, fake) = subject_answer_while(Rect {
        x: 0.0,
        y: 40.0,
        w: 400.0,
        h: 200.0,
    });
    let h = harness(PilotConfig::default(), llm, vec![]);
    fake.set(h.s.fake.clone()).ok().unwrap();
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("what's the subject of this email"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some(SUBJECT_ANSWER.into())
        }
    );
    assert!(shown(&h).is_empty(), "{:?}", shown(&h));
    assert_eq!(bars_of(&h).pop().unwrap().text, SUBJECT_ANSWER);
}

#[tokio::test(start_paused = true)]
async fn a_change_away_from_the_mark_still_draws() {
    let (llm, fake) = subject_answer_while(Rect {
        x: 650.0,
        y: 20.0,
        w: 100.0,
        h: 40.0,
    });
    let h = harness(PilotConfig::default(), llm, vec![]);
    fake.set(h.s.fake.clone()).ok().unwrap();
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("what's the subject of this email"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(shown(&h), circle_and_note(subject_frame(), "Subject"));
}

/// A pop-up over the result (a game's end screen) would put the circle on the pop-up: the
/// model closes it first and marks the result on a later turn.
#[test]
fn the_prompt_says_close_a_cover_before_marking() {
    use wingsuit_pilot::drive::DRIVE_PROMPT;
    assert!(
        DRIVE_PROMPT.contains("covers what you would mark, close it first"),
        "{DRIVE_PROMPT}"
    );
}

// ---------------------------------------------------------------- go: the agent opens a page

const SAFARI: WindowRef = WindowRef {
    pid: 40,
    window_id: 400,
};
const PRICING: &str = "https://example.com/pricing";

/// example.com's pricing page in Safari, once loaded: a "Pro plan" link that shows the price.
fn pricing() -> WindowSnapshot {
    let mut bar = el(0, "AXTextField", "Address bar", r(50., 30.));
    bar.value = Some(PRICING.into());
    bar.path = "AXWindow/AXToolbar/AXTextField".into();
    let mut root = el(1, "AXWebArea", "Pricing", r(0., 60.));
    root.path = "AXWindow/AXWebArea".into();
    root.value = Some(PRICING.into());
    let mut pro = el(2, "AXLink", "Pro plan", r(35., 190.));
    pro.path = "AXWindow/AXWebArea/AXLink".into();
    WindowSnapshot {
        info: info(SAFARI, "Safari", "com.apple.Safari", "Pricing", false),
        elements: vec![bar, root, pro],
        t_ns: 1,
    }
}

/// The text the Pro plan link reveals on the page.
fn show_price(s: &mut WindowSnapshot) {
    let mut price = el(3, "AXStaticText", "Pro: $12 a month", r(35., 230.));
    price.path = "AXWindow/AXWebArea/AXStaticText".into();
    s.elements.push(price);
}

/// A harness whose browser shows `page` after a `go`, with the page's window leased.
fn go_harness(llm: &Arc<ScriptLlm>, cloud: bool, page: &WindowSnapshot) -> Harness {
    let mut h = harness(PilotConfig::default(), llm.clone(), vec![]);
    if cloud {
        Arc::get_mut(&mut h.s.ctx).unwrap().llm = Some(llm_router(llm.clone(), llm.clone(), true));
    }
    h.s.fake.add_window(page.clone());
    h.s.fake
        .set_web_apps(&[("Safari", "com.apple.Safari"), ("Kite", "com.example.Kite")]);
    h.s.fake.on_click("m:2", show_price);
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, page.info.win)
        .unwrap();
    *h.host.loads.lock().unwrap() = Some((page.info.clone(), PRICING.into()));
    h
}

/// The agent opens a web address itself and then works on that page like any page the person
/// opened: the loop moves to the browser window, and every click there is checked against the
/// verified address.
#[tokio::test(start_paused = true)]
async fn the_agent_opens_a_web_address_itself_and_works_on_that_page() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening the pricing page",
            vec![act(json!({"do": "go", "url": PRICING}))],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(seen.contains("App: Safari"), "{seen}");
            let n = n_of(seen, "Pro plan");
            turn(
                "Opening the Pro plan",
                vec![act(json!({"do": "click", "n": n}))],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            assert!(seen.contains("$12 a month"), "{seen}");
            answer_turn("The Pro plan is $12 a month.").to_string()
        }),
    ]);
    let h = go_harness(&llm, true, &pricing());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("how much is the pro plan on their pricing page"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("The Pro plan is $12 a month.".into())
        },
        "{out:?}"
    );
    assert_eq!(*h.host.went.lock().unwrap(), [PRICING]);
    assert!(h.host.entered.lock().unwrap().contains(&SAFARI));
    assert_eq!(clicks(&h.s.fake), ["m:2"]);
    assert_eq!(out.win.win, SAFARI);
}

/// A page goes to the browser the model names, among the apps on this Mac that open web links,
/// whatever they are called, else the person's own (the default), where they are signed in, even
/// from a page in another browser.
/// Live 2026-12-19: asked to open links in Safari, a go with no browser landed in Dia, the
/// default; the model can now name Safari. Then the user asked for their LinkedIn details from a
/// form: the agent, in a Safari tab, opened LinkedIn in Safari, where they are not signed in, and
/// stopped on the sign-in.
#[tokio::test(start_paused = true)]
async fn go_opens_in_model_named_installed_browser() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening the pricing page",
            vec![act(json!({"do": "go", "url": PRICING}))],
            false,
        )),
        says(turn(
            "Opening the docs in Kite",
            vec![act(
                json!({"do": "go", "url": "https://example.com/docs", "app": "kite"}),
            )],
            false,
        )),
        says(turn(
            "Opening the docs",
            vec![act(json!({"do": "go", "url": "https://example.com/docs"}))],
            false,
        )),
        says(answer_turn("Both are open.")),
    ]);
    let h = go_harness(&llm, true, &pricing());
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open their pricing page and then their docs"),
        h.host.as_ref(),
    )
    .await;
    // The model can name the browser; with none named, the person's own.
    use wingsuit_pilot::web::Browser;
    let kite = Browser {
        bundle_id: "com.example.Kite".into(),
        name: "Kite".into(),
    };
    assert_eq!(*h.host.went_in.lock().unwrap(), [None, Some(kite), None]);
}

/// A window shows the model only its page when its app opens web links, whatever the browser is
/// called. An app that shows web content in its own window (a chat app) but opens no web links
/// is a window like any other, its own controls and all.
#[tokio::test(start_paused = true)]
async fn a_page_in_a_browser_no_list_knows_shows_its_document_and_an_app_web_view_its_window() {
    for (app, bundle, page) in [
        ("Kite", "com.example.Kite", true),
        ("Chat", "com.example.Chat", false),
    ] {
        let llm = ScriptLlm::new(vec![Box::new(move |seen: &str| {
            assert_eq!(seen.contains("New message"), !page, "{app}: {seen}");
            assert!(seen.contains("Pro plan"), "{app}: {seen}");
            answer_turn("Seen.").to_string()
        })]);
        let mut snap = pricing();
        snap.info.app_name = app.into();
        snap.info.bundle_id = bundle.into();
        let mut own = el(4, "AXButton", "New message", r(200., 30.));
        own.path = "AXWindow/AXToolbar/AXButton".into();
        snap.elements.push(own);
        let h = go_harness(&llm, true, &snap);
        h.s.fake.set_web_apps(&[("Kite", "com.example.Kite")]);
        let _ = drive(
            &h.s.ctx,
            &snap.info,
            &goal("what does the pro plan cost"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(
            llm.requests().len(),
            1,
            "{app}: the model saw the window once"
        );
    }
}

/// A go that names an app that is no browser opens nothing, and the agent hears which browsers
/// it can name: the apps on this Mac that open web links.
#[tokio::test(start_paused = true)]
async fn a_page_named_for_an_app_that_is_no_browser_is_not_opened() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening the docs in TextEdit",
            vec![act(
                json!({"do": "go", "url": "https://example.com/docs", "app": "TextEdit"}),
            )],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(
                seen.contains(&copy::go_unknown_browser(&["Safari", "Kite"])),
                "{seen}"
            );
            answer_turn("I can't open a page in TextEdit.").to_string()
        }),
    ]);
    let h = go_harness(&llm, true, &pricing());
    h.s.fake
        .set_web_apps(&[("Safari", "com.apple.Safari"), ("Kite", "com.example.Kite")]);
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open their docs"),
        h.host.as_ref(),
    )
    .await;
    assert!(h.host.went.lock().unwrap().is_empty());
}

/// A page whose title changes while the agent waits or reads (it finished loading, a count in
/// the title went up) is the same page at the same address: the run goes on. Live 2026-12-19:
/// example.com opened in Safari as "example.com", became "Example Domain" during a wait, and
/// the run stopped with "I couldn't verify the requested page".
#[tokio::test(start_paused = true)]
async fn a_page_whose_title_changes_while_it_loads_is_the_same_page() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let loaded = Arc::new(AtomicBool::new(false));
    let loads = Arc::clone(&loaded);
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening the pricing page",
            vec![act(json!({"do": "go", "url": PRICING}))],
            false,
        )),
        Box::new(move |_| {
            loads.store(true, Ordering::SeqCst);
            turn(
                "Waiting for it to load",
                vec![act(json!({"do": "wait", "text": "Pro plan"}))],
                false,
            )
            .to_string()
        }),
        says(answer_turn("The page shows the Pro plan.")),
    ]);
    let h = go_harness(&llm, true, &pricing());
    h.s.fake.on_read(SAFARI, move |s| {
        if loaded.load(Ordering::SeqCst) {
            s.info.title = "Pricing | Example".into();
        }
    });
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("what plans are on their pricing page"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("The page shows the Pro plan.".into())
        },
        "{out:?}"
    );
}

/// Safari's start page: a browser window that shows no web page, so no address to verify.
fn safari_start() -> WindowSnapshot {
    let mut bar = el(0, "AXTextField", "Address bar", r(50., 30.));
    bar.value = Some(String::new());
    bar.path = "AXWindow/AXToolbar/AXTextField".into();
    let mut favorites = el(1, "AXStaticText", "Favorites", r(60., 120.));
    favorites.path = "AXWindow/AXGroup/AXStaticText".into();
    WindowSnapshot {
        info: info(SAFARI, "Safari", "com.apple.Safari", "Start Page", true),
        elements: vec![bar, favorites],
        t_ns: 1,
    }
}

/// A browser window with no page to verify is hidden from the agent, which may only go to an
/// address or open another app from it: each time it comes to one, not once per goal. Live
/// 2026-12-19: a run that began on Safari's start page came back to Safari to open a chat's
/// links and stopped with "I couldn't verify the requested page".
#[tokio::test(start_paused = true)]
async fn a_browser_with_no_page_is_hidden_each_time_the_agent_comes_to_it() {
    let open = |app: &'static str| -> Turn {
        Box::new(move |_| {
            turn(
                "Switching",
                vec![act(json!({"do": "open", "app": app}))],
                false,
            )
            .to_string()
        })
    };
    let llm = ScriptLlm::new(vec![
        open("Notes"),
        open("Safari"),
        Box::new(|seen: &str| {
            assert!(
                seen.contains("could not be verified, so it is hidden"),
                "{seen}"
            );
            turn(
                "Back to the note",
                vec![act(json!({"do": "open", "app": "Notes"}))],
                false,
            )
            .to_string()
        }),
        says(answer_turn("The note says hello.")),
    ]);
    let h = cloud_harness(llm.clone());
    h.s.fake.add_window(safari_start());
    h.s.fake.add_window(notes());
    let out = drive(
        &h.s.ctx,
        &safari_start().info,
        &goal("what does my note say"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("The note says hello.".into())
        },
        "{out:?}"
    );
}

/// On this Mac alone (no cloud), the agent opens only a site the person's words named, so
/// nothing it read on screen goes to a site of its own choosing. It hears why, and goes on.
#[tokio::test(start_paused = true)]
async fn in_local_only_mode_the_agent_opens_only_a_site_the_person_named() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Searching for the price",
            vec![act(
                json!({"do": "go", "url": "https://search.example.org/?q=pro+plan"}),
            )],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(seen.contains(copy::GO_NAMED_SITES), "{seen}");
            turn(
                "Opening the pricing page",
                vec![act(
                    json!({"do": "go", "url": "https://www.example.com/pricing"}),
                )],
                false,
            )
            .to_string()
        }),
        says(answer_turn("The pricing page is open.")),
    ]);
    let h = go_harness(&llm, false, &pricing());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("check the pro plan price on example.com"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    assert_eq!(
        *h.host.went.lock().unwrap(),
        ["https://www.example.com/pricing"]
    );
}

/// A page does not hold the agent: from it the agent can open another app to finish the goal,
/// and from then on it works in that app's window, not on the page.
#[tokio::test(start_paused = true)]
async fn from_a_page_the_agent_can_open_another_app_to_finish_the_goal() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening Notes for the price",
            vec![act(json!({"do": "open", "app": "Notes"}))],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(seen.contains("App: Notes"), "{seen}");
            let n = n_of(seen, "Note");
            turn(
                "Adding the price",
                vec![act(
                    json!({"do": "type", "n": n, "text": " Pro: $12 a month"}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let mut page = pricing();
    show_price(&mut page);
    let h = go_harness(&llm, true, &page);
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("put the pro plan price in my current note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None }, "{out:?}");
    assert_eq!(out.win.win, NOTES);
    assert_eq!(
        typed(&h.s.fake),
        [("m:1".to_string(), " Pro: $12 a month".to_string())]
    );
}

/// A page the agent opens is checked like any other window before anything is read: a
/// private browsing window, or a browser on the blackout list, ends the goal unread.
#[tokio::test(start_paused = true)]
async fn a_page_the_agent_opens_in_a_private_or_blackout_browser_is_never_read() {
    for (title, bundle, blackout) in [
        ("Pricing — Private Browsing", "com.apple.Safari", false),
        ("Pricing", "com.google.Chrome", true),
    ] {
        let llm = ScriptLlm::new(vec![says(turn(
            "Opening the pricing page",
            vec![act(json!({"do": "go", "url": PRICING}))],
            false,
        ))]);
        let mut cfg = PilotConfig::default();
        if blackout {
            cfg.blackout.push("com.google.Chrome".into());
        }
        let mut page = pricing();
        page.info.title = title.into();
        page.info.bundle_id = bundle.into();
        let mut h = go_harness(&llm, true, &page);
        Arc::get_mut(&mut h.s.ctx).unwrap().cfg = Arc::new(cfg);
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("how much is the pro plan on their pricing page"),
            h.host.as_ref(),
        )
        .await;
        assert!(
            matches!(out.end, DriveEnd::Ended(StepOutcome::Blocked(_))),
            "{title}: {out:?}"
        );
        assert_eq!(snapshots_of(&h.s.fake, SAFARI), 0, "{title}");
        assert_eq!(captures(&h.s.fake), 0, "{title}");
        assert_eq!(llm.requests().len(), 1, "{title}");
    }
}

/// Both planners know they can open a web address themselves, and the cloud schema carries it.
#[test]
fn both_planners_can_open_a_web_address() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT, drive_schema};
    for prompt in [DRIVE_PROMPT, LOCAL_DRIVE_PROMPT] {
        assert!(
            prompt.contains(r#"{"do": "go", "url": "#) || prompt.contains(r#"{"do":"go","url":"#),
            "{prompt}"
        );
    }
    let schema = drive_schema();
    let go = schema["properties"]["actions"]["items"]["anyOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["properties"]["do"]["enum"] == json!(["go"]))
        .cloned()
        .unwrap_or_else(|| panic!("{schema}"));
    assert!(go["required"].as_array().unwrap().contains(&json!("url")));
}

/// Each kind of action is its own variant, every field of it required: Claude writes only what
/// that kind takes (a spot click is {"do":"click","at":[x,y]}) and never a field it may skip.
/// Nine fields of nulls per action cost half of a 40-click turn's output; optional fields
/// instead made Opus stop writing "at" (a hard Binairo run clicked "Start Over" 76 times, and a
/// probe got {"do":"click","n":1,"text":"","url":"https://binairo.example/placeholder"},
/// 2026-12-18). The schema stays inside Anthropic's structured-output limits.
#[test]
fn each_kind_of_action_carries_only_its_fields() {
    let schema = wingsuit_pilot::drive::drive_schema();
    let kinds = schema["properties"]["actions"]["items"]["anyOf"]
        .as_array()
        .unwrap_or_else(|| panic!("{schema}"));
    let mut verbs = vec![];
    for kind in kinds {
        assert_eq!(kind["type"], "object", "{kind}");
        assert_eq!(kind["additionalProperties"], false, "{kind}");
        let mut fields: Vec<&str> = kind["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut required: Vec<&str> = kind["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        fields.sort_unstable();
        required.sort_unstable();
        assert_eq!(fields, required, "no optional field: {kind}");
        verbs.extend(
            kind["properties"]["do"]["enum"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| v.as_str()),
        );
    }
    verbs.sort_unstable();
    verbs.dedup();
    assert_eq!(
        verbs,
        [
            "caret_after",
            "caret_before",
            "click",
            "click_all",
            "double_click",
            "drag",
            "file",
            "find",
            "go",
            "key",
            "leave",
            "look",
            "menu",
            "mouse_click",
            "open",
            "right_click",
            "scroll_down",
            "scroll_left",
            "scroll_right",
            "scroll_up",
            "select",
            "set",
            "think",
            "type",
            "wait",
            "wait_gone"
        ]
    );
    let spot = kinds
        .iter()
        .find(|k| k["properties"].get("at").is_some())
        .unwrap();
    assert_eq!(
        spot["properties"]["do"]["enum"],
        json!([
            "click",
            "click_all",
            "double_click",
            "right_click",
            "mouse_click",
            "scroll_up",
            "scroll_down",
            "scroll_left",
            "scroll_right"
        ])
    );
    assert_eq!(spot["required"], json!(["do", "at"]), "{spot}");
    // Inside Anthropic's limits: 24 optional and 16 union-typed parameters per request.
    fn unions(v: &serde_json::Value) -> usize {
        match v {
            serde_json::Value::Object(map) => {
                usize::from(map.contains_key("anyOf")) + map.values().map(unions).sum::<usize>()
            }
            serde_json::Value::Array(items) => items.iter().map(unions).sum(),
            _ => 0,
        }
    }
    assert!(unions(&schema) <= 16, "{} unions", unions(&schema));
}

/// The caret reaches the model as two verbs of its own, so no select carries a side, and a verb
/// with an option built in costs no field: both planners are shown them.
#[test]
fn the_caret_goes_before_or_after_words_by_its_own_verbs() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT, parse_turn};
    for (verb, side) in [("caret_before", "before"), ("caret_after", "after")] {
        let t = parse_turn(&format!(
            r#"{{"actions":[{{"do":"{verb}","n":5,"text":"runs"}}]}}"#
        ))
        .unwrap();
        assert_eq!(t.actions[0].verb, wingsuit_pilot::drive::Verb::Select);
        assert_eq!(t.actions[0].caret.as_deref(), Some(side));
    }
    assert!(DRIVE_PROMPT.contains(r#"{"do": "caret_after", "n": 5, "text": "runs"}"#));
    assert!(LOCAL_DRIVE_PROMPT.contains(r#"{"do":"caret_after","n":5,"text":"runs"}"#));
}

/// The plain verbs read as the action they name, and the older forms still read the same.
#[test]
fn plain_verbs_read_as_their_action_and_option() {
    use wingsuit_pilot::drive::{Verb, parse_turn};
    let one = |action: &str| {
        let t = parse_turn(&format!(r#"{{"actions":[{action}]}}"#)).unwrap();
        let a = t.actions[0].clone();
        (a.verb, a.n, a.how, a.dir)
    };
    for (plain, older) in [
        (
            r#"{"do":"click_all","n":4}"#,
            r#"{"do":"click","n":4,"how":"all"}"#,
        ),
        (
            r#"{"do":"double_click","n":4}"#,
            r#"{"do":"click","n":4,"how":"double"}"#,
        ),
        (
            r#"{"do":"right_click","n":4}"#,
            r#"{"do":"click","n":4,"how":"right"}"#,
        ),
        (
            r#"{"do":"mouse_click","at":[3,4]}"#,
            r#"{"do":"click","at":[3,4],"how":"mouse"}"#,
        ),
        (
            r#"{"do":"scroll_up"}"#,
            r#"{"do":"scroll","n":null,"dir":"up"}"#,
        ),
        (
            r#"{"do":"scroll_down","n":2}"#,
            r#"{"do":"scroll","n":2,"dir":"down"}"#,
        ),
        (r#"{"do":"scroll_left"}"#, r#"{"do":"scroll","dir":"left"}"#),
        (
            r#"{"do":"scroll_right","n":2}"#,
            r#"{"do":"scroll","n":2,"dir":"right"}"#,
        ),
    ] {
        assert_eq!(one(plain), one(older), "{plain}");
    }
    assert_eq!(
        one(r#"{"do":"scroll_down","n":2}"#),
        (Verb::Scroll, Some(2), None, Some("down".into()))
    );
}

/// Structured outputs write an object's fields in the schema's order, so every kind names "do"
/// first, as sent. Sorted keys put "at" before "do" in the spot click (and "app", "dir" in open
/// and scroll): once Opus began an action with "do", those kinds were out of reach, and a probe
/// for three spot clicks got {"do":"click","n":0} (2026-12-18).
#[test]
fn every_kind_of_action_is_sent_do_first() {
    let sent = wingsuit_pilot::drive::drive_schema().to_string();
    let schema: serde_json::Value = serde_json::from_str(&sent).unwrap();
    for kind in schema["properties"]["actions"]["items"]["anyOf"]
        .as_array()
        .unwrap()
    {
        let first = kind["properties"].as_object().unwrap().keys().next();
        assert_eq!(first.map(String::as_str), Some("do"), "{kind}");
        assert_eq!(kind["required"][0], "do", "{kind}");
    }
    assert!(
        sent.starts_with(r#"{"type":"object","properties":{"note":"#),
        "{sent}"
    );
}

/// An action reads the same written compactly (Claude) or with every field null where unused
/// (the compatible providers, whose strict mode gets one flat object).
#[test]
fn an_action_reads_compact_or_with_nulls() {
    let t = wingsuit_pilot::drive::parse_turn(
        r#"{"note":"x","actions":[{"do":"click","at":[3,4]},{"do":"click","n":7},{"app":null,"at":null,"dir":null,"do":"type","keys":null,"n":null,"path":null,"text":"hi","url":null}],"done":false,"answer":null,"ask":null,"show":null}"#,
    )
    .unwrap();
    assert_eq!(t.actions[0].at, Some([3., 4.]));
    assert_eq!(t.actions[0].n, None);
    assert_eq!(t.actions[1].n, Some(7));
    assert_eq!(t.actions[2].text.as_deref(), Some("hi"));
}

// ---------------------------------------------------------------- selecting text

/// "Make the title bold": the agent selects the title inside the note, so a menu command acts on
/// it alone. The selection lands in that field and the next turn hears it did.
#[tokio::test(start_paused = true)]
async fn a_select_with_text_selects_that_text_in_the_field() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Selecting the title",
                vec![act(
                    json!({"do": "select", "n": n_of(seen, "Note"), "text": "Old"}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Selected", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("select the word Old in the note"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    let (_, text) = h
        .menus
        .fake
        .selection(notes_win().win)
        .expect("a selection");
    assert_eq!(text, "Old");
    assert!(llm.seen(1).contains("selected"), "{}", llm.seen(1));
}

/// A landed selection says its font when the app tells it, so a format change can be checked
/// with no picture. Live 2026-12-18: the agent pressed ⌘B over five turns, unable to see bold
/// in the field's text.
#[tokio::test(start_paused = true)]
async fn a_select_says_the_font_of_the_selected_text() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Selecting the title",
                vec![act(
                    json!({"do": "select", "n": n_of(seen, "Note"), "text": "Old"}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Selected", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    h.menus
        .fake
        .set_selection_font(notes_win().win, "Helvetica-Bold 12 pt");
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("select the word Old in the note"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert!(
        llm.seen(1).contains("its font is Helvetica-Bold 12 pt"),
        "{}",
        llm.seen(1)
    );
}

/// A text area's styles are in view before any step, run by run: bold and italic show in the
/// fonts' names, so a format change is planned on what the text is now, and the audit checks
/// it with no picture. Live 2026-12-18: the agent pressed ⌘I again on text it had just made
/// italic, and the audit, reading the words alone, passed the upright result.
#[tokio::test(start_paused = true)]
async fn a_text_area_shows_its_styles_run_by_run() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Selecting it",
                vec![act(
                    json!({"do": "select", "n": n_of(seen, "Note"), "text": "Old"}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Already italic", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    h.menus.fake.set_text_styles(
        notes_win().win,
        vec![
            StyledRun::new("Old", "Helvetica-Oblique 12 pt"),
            StyledRun::new("note", "Helvetica 12 pt"),
        ],
    );
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("make Old italic in the note"),
        h.host.as_ref(),
    )
    .await;
    let first = llm.seen(0);
    let n = n_of(&first, "Note");
    assert!(
        first.contains(&format!(
            "<styles>\n{n}. \"Old\" Helvetica-Oblique 12 pt · \"note\" Helvetica 12 pt\n</styles>"
        )),
        "{first}"
    );
    let audit = text_of(&llm.audits()[0], 0);
    assert!(audit.contains("\"Old\" Helvetica-Oblique 12 pt"), "{audit}");
}

/// A batch planned again on a screen it already ran on has brought the window back where it
/// was: it does not reach the goal. It never runs twice; the next turn thinks harder with a
/// picture, and the same cycle again ends the run. Live 2026-12-18: the quick model ran
/// "select Groceries, cmd+b, select almond milk, cmd+i" 24 turns running, bold flipping on and
/// off, and no check fired because no one action came twice in a row.
#[tokio::test(start_paused = true)]
async fn a_batch_planned_again_on_a_screen_it_came_back_to_never_runs_again() {
    let (llm, fake, s, end) = bold_cycle(true).await;
    let bolds = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, DriverCall::PressKeys { keys, .. } if keys == "cmd+b"))
        .count();
    // Turns 1 and 2 ran it (plain, then bold); turn 3 came back to plain and ran nothing.
    assert_eq!(bolds, 2, "{:?}", fake.calls());
    let turns = marks_named(&s.sink, "drive.turn");
    assert_eq!(turns[3].attrs["mind"], "deep", "{turns:?}");
    assert_eq!(turns[3].attrs["image"], true, "{turns:?}");
    assert!(llm.seen(3).contains("came back"), "{}", llm.seen(3));
    assert_eq!(
        end,
        DriveEnd::Stopped(wingsuit_pilot::copy::DRIVE_LOOPED.into())
    );
}

/// "make Old bold and note italic", planned the same way every turn, in the cloud or on this
/// Mac: cmd+b flips "Old" bold and back, so the third turn comes back to the first screen and
/// the turn after it sees a picture.
async fn bold_cycle(cloud: bool) -> (Arc<ScriptLlm>, Arc<FakeDriver>, S, DriveEnd) {
    let cycle = || -> Turn {
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Bold the title, italic the rest",
                vec![
                    act(json!({"do": "select", "n": n, "text": "Old"})),
                    act(json!({"do": "key", "keys": "cmd+b"})),
                    act(json!({"do": "select", "n": n, "text": "note"})),
                    act(json!({"do": "key", "keys": "cmd+i"})),
                ],
                false,
            )
            .to_string()
        })
    };
    let llm = ScriptLlm::new(vec![cycle(), cycle(), cycle(), cycle()]);
    let fake = mail_driver();
    fake.add_window(notes());
    let plain = vec![StyledRun::new("Old note", "Helvetica 12 pt")];
    fake.set_text_styles(NOTES, plain.clone());
    // cmd+b flips "Old" bold and back; cmd+i (on "note") changes nothing.
    let bold = std::sync::atomic::AtomicBool::new(false);
    let m = Menus::new(
        fake.clone(),
        vec![menu(&["Format", "Bold"], Some("cmd+b"))],
        move |fake: &FakeDriver, _path: &[String]| {
            let now = !bold.fetch_xor(true, std::sync::atomic::Ordering::SeqCst);
            fake.set_text_styles(
                NOTES,
                if now {
                    vec![
                        StyledRun::new("Old", "Helvetica-Bold 12 pt"),
                        StyledRun::new("note", "Helvetica 12 pt"),
                    ]
                } else {
                    vec![StyledRun::new("Old note", "Helvetica 12 pt")]
                },
            );
        },
    );
    *m.screen.lock().unwrap() = Some(grey_png(1600, 1200));
    let router = if cloud {
        llm_router(llm.clone(), ScriptLlm::new(vec![]), true)
    } else {
        llm_router(
            Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![])),
            llm.clone(),
            false,
        )
    };
    let s = llm_step_harness_with_driver(fake.clone(), m, PilotConfig::default(), router);
    // A picture is taken only of a window the agent holds.
    s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&s.ctx.name, NOTES)
        .unwrap();
    let host = RecHost::default();
    let out = drive(
        &s.ctx,
        &notes_win(),
        &goal("make Old bold and note italic"),
        &host,
    )
    .await;
    (llm, fake, s, out.end)
}

/// The fonts from before the run stay in view once they change, for the agent and its audit: a
/// style that was there before is not the agent's to undo. Live 2026-12-18: asked to make eggs
/// bold and almond milk italic, Opus did both, then stripped the bold italic Groceries and the
/// bold bread already had, and told the person the rest was unchanged.
#[tokio::test(start_paused = true)]
async fn the_fonts_from_before_the_run_stay_in_view_once_they_change() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Italic note",
                vec![
                    act(json!({"do": "select", "n": n, "text": "note"})),
                    act(json!({"do": "key", "keys": "cmd+i"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Note is italic", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    fake.add_window(notes());
    fake.set_text_styles(
        NOTES,
        vec![
            StyledRun::new("Old", "Helvetica-Bold 12 pt"),
            StyledRun::new("note", "Helvetica 12 pt"),
        ],
    );
    let m = Menus::new(
        fake.clone(),
        vec![menu(&["Format", "Italic"], Some("cmd+i"))],
        move |fake: &FakeDriver, _path: &[String]| {
            fake.set_text_styles(
                NOTES,
                vec![
                    StyledRun::new("Old", "Helvetica-Bold 12 pt"),
                    StyledRun::new("note", "Helvetica-Oblique 12 pt"),
                ],
            );
        },
    );
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake.clone(), m, PilotConfig::default(), router);
    let host = RecHost::default();
    drive(&s.ctx, &notes_win(), &goal("make note italic"), &host).await;
    let first = llm.seen(0);
    assert!(!first.contains("<styles_at_start>"), "{first}");
    let second = llm.seen(1);
    let n = n_of(&second, "Note");
    let before = format!(
        "<styles_at_start>\n{n}. \"Old\" Helvetica-Bold 12 pt · \"note\" Helvetica 12 pt\n</styles_at_start>"
    );
    assert!(second.contains(&before), "{second}");
    let audit = text_of(&llm.audits()[0], 0);
    assert!(audit.contains(&before), "{audit}");
    assert!(
        wingsuit_pilot::drive::VERIFY_PROMPT.contains("styles_at_start"),
        "the audit is told what the block means"
    );
}

/// Work across windows can't all show on one screen: the audit judges the parts done in other
/// windows by their tools' result lines, and the agent is told to name the browser the goal
/// names on every go. Live 2026-12-19: links opened in Safari tabs, then the audit said "the
/// screen shows only the last page" and rejected it; and the quick model left app null on a
/// goal that said "in Safari", so the pages opened in the person's default browser.
#[test]
fn work_across_windows_is_audited_by_its_result_lines_and_go_names_the_goals_browser() {
    let audit = wingsuit_pilot::drive::VERIFY_PROMPT;
    assert!(audit.contains("other windows"), "{audit}");
    assert!(audit.contains("result lines"), "{audit}");
    let prompt = wingsuit_pilot::drive::DRIVE_PROMPT;
    assert!(prompt.contains(r#"on every go of that goal"#), "{prompt}");
}

/// The audit judges what the window shows, not how the agent got there. Live 2026-12-18: "make
/// the word banana upper case" read BANANA after one quick turn, and the audit said
/// not_achieved because the word was retyped "not converted by a case command": a reasoning
/// turn and a second audit later the run ended as it stood, 24 s instead of 3.
#[test]
fn the_audit_judges_the_result_not_the_way_it_was_reached() {
    let prompt = wingsuit_pilot::drive::VERIFY_PROMPT;
    assert!(
        prompt.contains("How the agent got there does not matter"),
        "{prompt}"
    );
}

/// Live 2026-12-19: "solve today's puzzle", solved before the run began. Audits said
/// not_achieved because the agent's own actions had not solved it (Opus 3 times in 12 replays,
/// Haiku every time). A state the goal asks for counts when the screen shows it; something new
/// the goal asks to happen still has to be this run's.
#[test]
fn the_audit_counts_a_state_that_held_before_the_agent_began() {
    let prompt = wingsuit_pilot::drive::VERIFY_PROMPT;
    assert!(
        prompt.contains("even when it held before the agent began"),
        "{prompt}"
    );
    assert!(prompt.contains("needs a new one from this run"), "{prompt}");
}

/// A batch the model said finishes the goal, run in full, is checked by the audit on the next
/// look, not by another model turn. Live 2026-12-18: flash-lite said done with "select bread,
/// cmd+b, select Groceries, cmd+i"; the turn after, it planned the same again by the menus, and
/// only a greyed-out Bold kept it from undoing its own work. Then two reasoning turns: 23 s.
#[tokio::test(start_paused = true)]
async fn a_batch_said_to_finish_the_goal_is_audited_on_the_next_look_without_a_turn() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        let n = n_of(seen, "Note");
        json!({
            "note": "Italic note",
            "actions": [
                act(json!({"do": "select", "n": n, "text": "note"})),
                act(json!({"do": "key", "keys": "cmd+i"})),
            ],
            "done": true,
            "answer": "Done: note is italic.",
            "ask": null,
        })
        .to_string()
    })]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    fake.add_window(notes());
    fake.set_text_styles(NOTES, vec![StyledRun::new("Old note", "Helvetica 12 pt")]);
    let m = Menus::new(
        fake.clone(),
        vec![menu(&["Format", "Italic"], Some("cmd+i"))],
        move |fake: &FakeDriver, _path: &[String]| {
            fake.set_text_styles(
                NOTES,
                vec![
                    StyledRun::new("Old", "Helvetica 12 pt"),
                    StyledRun::new("note", "Helvetica-Oblique 12 pt"),
                ],
            );
        },
    );
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(fake.clone(), m, PilotConfig::default(), router);
    let host = RecHost::default();
    let out = drive(&s.ctx, &notes_win(), &goal("make note italic"), &host).await;
    assert_eq!(llm.requests().len(), 1, "one model turn");
    assert_eq!(llm.audits().len(), 1);
    let audit = text_of(&llm.audits()[0], 0);
    assert!(
        audit.contains("\"note\" Helvetica-Oblique 12 pt"),
        "{audit}"
    );
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Done: note is italic.".into())
        }
    );
}

/// A finished action can change the window again between the observation and
/// its freshness check. Refresh the evidence for the audit, not the action.
#[tokio::test(start_paused = true)]
async fn a_late_redraw_after_a_completed_batch_does_not_repeat_the_input() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    for count in [1, 2] {
        let press = || act(json!({"do": "key", "keys": "cmd+]"}));
        let batch = turn("Advance", (0..count).map(|_| press()).collect(), true);
        let llm = ScriptLlm::new(vec![says(batch.clone()), says(batch)]);
        llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"advanced"}"#]);
        let h = cloud_harness(llm.clone());
        let reads = Arc::new(AtomicUsize::new(0));
        let arm = reads.clone();
        h.s.fake.on_keys(NOTES, "cmd+]", move |s| {
            arm.store(1, Ordering::SeqCst);
            s.elements[0].value = Some("Transition".into());
        });
        h.s.fake.on_read(NOTES, move |s| {
            // First the step's verification, then the audit observation. The
            // window finishes drawing just as the loop checks that observation.
            if reads.load(Ordering::SeqCst) != 0 && reads.fetch_add(1, Ordering::SeqCst) == 3 {
                s.elements[0].value = Some("Finished drawing".into());
            }
        });
        let request = if count == 1 {
            "go forward once"
        } else {
            "go forward twice"
        };
        let out = drive(&h.s.ctx, &notes_win(), &goal(request), h.host.as_ref()).await;
        assert_eq!(pressed(&h.s.fake), vec!["cmd+]"; count]);
        assert_eq!(out.end, DriveEnd::Done { answer: None });
        assert_eq!(llm.requests().len(), 1);
        assert_eq!(llm.audits().len(), 1);
        let checked = text_of(&llm.audits()[0], 0);
        assert!(checked.contains("Finished drawing"), "{checked}");
    }
}

/// A new instruction can legitimately request the same action again. A claim
/// made for the old goal cannot consume the new instruction.
#[tokio::test(start_paused = true)]
async fn new_words_after_a_completed_batch_can_request_another_press() {
    let advance = turn(
        "Advance",
        vec![act(json!({"do":"key", "keys":"cmd+]"}))],
        true,
    );
    let llm = ScriptLlm::new(vec![says(advance.clone()), says(advance)]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"advanced"}"#]);
    let h = cloud_harness(llm.clone());
    h.s.fake.on_keys(NOTES, "cmd+]", |s| {
        s.elements[0].value.get_or_insert_default().push('!');
    });
    let host = adding_before_second_look("one more time");
    let out = drive(&h.s.ctx, &notes_win(), &goal("go forward"), &host).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(pressed(&h.s.fake), ["cmd+]", "cmd+]"]);
    assert!(llm.seen(1).contains("They added: one more time"));
    assert_eq!(llm.audits().len(), 1);
}

/// The audit of such a batch says what is missing, and the model goes on from there.
#[tokio::test(start_paused = true)]
async fn a_batch_said_to_finish_the_goal_and_found_short_goes_on_with_the_reason() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Italic note",
                vec![act(json!({"do": "select", "n": n, "text": "note"}))],
                true,
            )
            .to_string()
        }),
        says(turn(
            "Italic",
            vec![act(json!({"do": "key", "keys": "cmd+i"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[
        r#"{"verdict":"not_achieved","reason":"note is still plain; press cmd+i"}"#,
        r#"{"verdict":"achieved","reason":""}"#,
    ]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("make note italic"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        llm.seen(1).contains("Not done yet: note is still plain"),
        "{}",
        llm.seen(1)
    );
    assert_eq!(out.end, DriveEnd::Done { answer: None });
}

/// The history says which words a select chose, not only the field: "select 3 \"Note\"" read
/// like the whole note. Live 2026-12-18: the audit judged two word-by-word style changes as the
/// whole document's, and sent a finished run to the reasoning model.
#[tokio::test(start_paused = true)]
async fn the_history_names_the_words_a_select_chose() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Selecting",
                vec![act(json!({"do": "select", "n": n, "text": "note"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("select the word note"),
        h.host.as_ref(),
    )
    .await;
    let second = llm.seen(1);
    let n = n_of(&llm.seen(0), "Note");
    assert!(
        second.contains(&format!("select \"note\" in {n} \"Note\" → done")),
        "{second}"
    );
}

/// A select aimed at a field that does not hold the words names the field that does, and the
/// next turn stays quick. Live 2026-12-18: flash-lite selected "bread" in another field of
/// TextEdit, heard only "not in that field", and the reasoning model took over with a
/// picture, 8 s.
#[tokio::test(start_paused = true)]
async fn a_select_in_the_wrong_field_names_the_field_that_holds_the_words() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Selecting",
                vec![act(
                    json!({"do": "select", "n": n_of(seen, "Size"), "text": "note"}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    let mut snap = notes();
    let mut size = el(
        2,
        "AXTextField",
        "Size",
        Rect {
            x: 600.0,
            y: 40.0,
            w: 40.0,
            h: 20.0,
        },
    );
    size.value = Some("12".into());
    snap.elements.push(size);
    fake.add_window(snap);
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let m = Menus::new(fake.clone(), vec![], new_note);
    let s = llm_step_harness_with_driver(fake, m, PilotConfig::default(), router);
    let host = RecHost::default();
    drive(&s.ctx, &notes_win(), &goal("select note"), &host).await;
    let first = llm.seen(0);
    let (size_n, note_n) = (n_of(&first, "Size"), n_of(&first, "Note"));
    let second = llm.seen(1);
    assert!(
        second.contains(&format!(
            "failed: that text is not in {size_n}; {note_n} \"Note\" holds it: select it there"
        )),
        "{second}"
    );
    let turns = marks_named(&s.sink, "drive.turn");
    assert_eq!(turns[1].attrs["mind"], "quick", "{turns:?}");
    assert_eq!(turns[1].attrs["image"], false, "{turns:?}");
}

/// Words the field holds in another case: it says how the field spells them.
#[tokio::test(start_paused = true)]
async fn a_select_in_another_case_says_how_the_field_spells_it() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Selecting",
                vec![act(
                    json!({"do": "select", "n": n_of(seen, "Note"), "text": "OLD"}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    drive(&h.s.ctx, &notes_win(), &goal("select old"), h.host.as_ref()).await;
    let second = llm.seen(1);
    assert!(
        second.contains("failed: that field holds it as \"Old\": select that"),
        "{second}"
    );
}

/// Words asked with a space or line end the field doesn't have beside them: it says how the
/// field holds them, and the next turn stays with the quick model. Live 2026-12-18: "delete the
/// word cherry" failed its select three runs in three ("that text is not in that field"), the
/// word ending its line, and each time a reasoning turn took over.
#[tokio::test(start_paused = true)]
async fn a_select_with_a_space_the_field_lacks_says_how_the_field_holds_it() {
    for asked in ["note ", "note\n", " note "] {
        let llm = ScriptLlm::new(vec![
            Box::new(move |seen: &str| {
                turn(
                    "Selecting",
                    vec![act(
                        json!({"do": "select", "n": n_of(seen, "Note"), "text": asked}),
                    )],
                    false,
                )
                .to_string()
            }),
            says(turn("Done", vec![], true)),
        ]);
        llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
        let h = cloud_harness(llm.clone());
        drive(
            &h.s.ctx,
            &notes_win(),
            &goal("select note"),
            h.host.as_ref(),
        )
        .await;
        let second = llm.seen(1);
        assert!(
            second.contains("failed: that field holds it as \"note\": select that"),
            "{asked:?}: {second}"
        );
        let turns = marks_named(&h.s.sink, "drive.turn");
        assert_eq!(turns[1].attrs["mind"], "quick", "{asked:?}: {turns:?}");
    }
}

/// Lines are reordered with one set of the whole text, not cut and paste. Live 2026-12-18:
/// "sort the list" was one set and right in 7 s; "swap the second and third lines" was a blind
/// batch of select, cut, caret, key and paste, and left an empty line after the title.
#[test]
fn both_prompts_reorder_lines_with_one_set() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT};
    assert!(
        DRIVE_PROMPT.contains("To reorder, swap or rewrite lines"),
        "{DRIVE_PROMPT}"
    );
    assert!(
        LOCAL_DRIVE_PROMPT.contains("To reorder lines, set the whole text"),
        "{LOCAL_DRIVE_PROMPT}"
    );
}

/// Typing into a numbered field adds to its text: the caret goes to the end first, so a
/// selection left in the field is never typed over. With no number it types at the caret.
/// Live 2026-12-18: "eggs" was still selected from an earlier run, and "add milk at the end"
/// typed milk over it.
#[tokio::test(start_paused = true)]
async fn typing_into_a_numbered_field_adds_at_its_end_and_never_types_over_a_selection() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Adding",
                vec![
                    act(json!({"do": "type", "n": n_of(seen, "Note"), "text": " milk"})),
                    act(json!({"do": "type", "n": null, "text": "!"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("add milk to the note"),
        h.host.as_ref(),
    )
    .await;
    let calls: Vec<&str> = h
        .menus
        .fake
        .calls()
        .iter()
        .map(DriverCall::method)
        .filter(|n| matches!(*n, "caret_to_end" | "type_text"))
        .collect();
    assert_eq!(calls, ["caret_to_end", "type_text", "type_text"]);
}

/// Text all in one font says so once; a password field's styles are never read.
#[tokio::test(start_paused = true)]
async fn one_font_is_said_once_and_a_password_field_is_never_read() {
    let llm = ScriptLlm::new(vec![
        says(answer_turn("It says Old note.")),
        says(answer_turn("It says Old note.")),
    ]);
    let h = cloud_harness(llm.clone());
    let fake = &h.menus.fake;
    fake.set_text_styles(
        notes_win().win,
        vec![
            StyledRun::new("Old", "Helvetica 12 pt"),
            StyledRun::new("note", "Helvetica 12 pt"),
        ],
    );
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("read the note"),
        h.host.as_ref(),
    )
    .await;
    let first = llm.seen(0);
    let n = n_of(&first, "Note");
    assert!(
        first.contains(&format!("<styles>\n{n}. all Helvetica 12 pt\n</styles>")),
        "{first}"
    );
    let mut secret = notes();
    secret.elements[1].secure = true;
    fake.add_window(secret);
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("read the note"),
        h.host.as_ref(),
    )
    .await;
    // The fake answers for any field: the pilot itself never asks for a password field's.
    let second = llm.seen(1);
    assert!(!second.contains("<styles>"), "{second}");
}

/// Text the field does not hold is never "selected": the action fails with why, and the next
/// turn chooses again.
#[tokio::test(start_paused = true)]
async fn a_select_with_text_the_field_lacks_fails_with_why() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Selecting the title",
                vec![act(
                    json!({"do": "select", "n": n_of(seen, "Note"), "text": "Groceries"}),
                )],
                false,
            )
            .to_string()
        }),
        says(answer_turn("It has no such text")),
    ]);
    let h = cloud_harness(llm.clone());
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("select the word Groceries in the note"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(h.menus.fake.selection(notes_win().win), None);
    assert!(
        llm.seen(1)
            .contains("failed: that text is not in that field"),
        "{}",
        llm.seen(1)
    );
}

/// A password field is never selected in, and a typed password is never selected: neither
/// reaches the driver.
#[tokio::test(start_paused = true)]
async fn a_select_never_touches_a_password_field_or_a_password() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Selecting",
                vec![act(
                    json!({"do": "select", "n": n_of(seen, "Password"), "text": "let"}),
                )],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            turn(
                "Selecting",
                vec![act(
                    json!({"do": "select", "n": n_of(seen, "Body"), "text": "hunter2"}),
                )],
                false,
            )
            .to_string()
        }),
        says(answer_turn("I can't")),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let mut snap = mail();
    snap.elements[4].value = Some("my hunter2 note".into());
    let mut pw = el(8, "AXTextField", "Password", r(20.0, 120.0));
    pw.secure = true;
    pw.value = Some("letmein".into());
    snap.elements.push(pw);
    h.s.fake.add_window(snap);
    h.s.ctx.typed_secret("hunter2");
    let _ = drive(&h.s.ctx, &mail_win(), &goal("select it"), h.host.as_ref()).await;
    assert!(
        !h.s.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::SelectText { .. }))
    );
    assert!(
        llm.seen(1).contains("only inside a text field"),
        "{}",
        llm.seen(1)
    );
    assert!(
        llm.seen(2).contains(copy::DRIVE_NO_PASSWORDS),
        "{}",
        llm.seen(2)
    );
}

/// A field that cannot be found again (it moved, or the window changed) is told apart from
/// text the field lacks, so the next turn knows to look again rather than rewrite the text.
#[tokio::test(start_paused = true)]
async fn a_select_whose_field_is_gone_says_so() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Selecting the title",
                vec![act(
                    json!({"do": "select", "n": n_of(seen, "Note"), "text": "Old"}),
                )],
                false,
            )
            .to_string()
        }),
        says(answer_turn("Couldn't")),
    ]);
    let h = cloud_harness(llm.clone());
    h.menus
        .fake
        .fail_on("select_text", DriverError::NotFound("text field".into()));
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("select the word Old in the note"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        llm.seen(1)
            .contains("failed: that field was not found again"),
        "{}",
        llm.seen(1)
    );
}

/// A Notes-like window whose note holds `body`, with the caret or selection at `caret` (UTF-16
/// location and length).
fn notes_with(fake: &FakeDriver, body: &str, caret: Option<(usize, usize)>) {
    let mut snap = notes();
    snap.elements[1].value = Some(body.into());
    fake.add_window(snap);
    fake.set_text_caret(NOTES, caret);
}

/// A text area's words, line by line, with the caret and the selection: the elements list
/// squashes a field to one clipped line, so a model never saw an empty line or where the caret
/// was. Live 2026-12-18: asked to remove the empty line under Groceries, flash-lite clicked the
/// text area, pressed down and backspace, and deleted the "r" of butter.
#[tokio::test(start_paused = true)]
async fn a_text_area_shows_its_lines_with_the_caret_and_the_selection() {
    let llm = ScriptLlm::new(vec![says(turn("Looking", vec![], true))]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    notes_with(&fake, "Groceries\n\neggs\nbread", Some((10, 0)));
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("remove the empty line"),
        &RecHost::default(),
    )
    .await;
    let seen = llm.seen(0);
    let n = n_of(&seen, "Note");
    let field =
        format!("<fields>\n{n}. \"Note\"\nL1: Groceries\nL2: ‸\nL3: eggs\nL4: bread\n</fields>");
    assert!(seen.contains(&field), "{seen}");

    // A selection shows between « and ».
    let llm = ScriptLlm::new(vec![says(turn("Looking", vec![], true))]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    notes_with(&fake, "Groceries\n\neggs\nbread", Some((11, 4)));
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("make eggs bold"),
        &RecHost::default(),
    )
    .await;
    let seen = llm.seen(0);
    assert!(seen.contains("L3: «eggs»\n"), "{seen}");
    assert!(
        wingsuit_pilot::drive::DRIVE_PROMPT.contains("fields:"),
        "the model is told what the block means"
    );
}

/// A click in text puts the caret wherever it lands, so keys planned after it in the same batch
/// would act blind: the batch stops after the click and says where the caret is.
#[tokio::test(start_paused = true)]
async fn a_click_into_text_stops_the_batch_before_keys_that_act_at_the_caret() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Removing the empty line",
                vec![
                    act(json!({"do": "click", "n": n})),
                    act(json!({"do": "key", "keys": "down"})),
                    act(json!({"do": "key", "keys": "backspace"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Stopping", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    // The model sees the caret at the start; the click lands inside "bread".
    notes_with(&fake, "Groceries\n\neggs\nbread", Some((0, 0)));
    let moved = fake.clone();
    fake.on_click("m:1", move |_| moved.set_text_caret(NOTES, Some((19, 0))));
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("remove the empty line under Groceries"),
        &RecHost::default(),
    )
    .await;
    let keys: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, DriverCall::PressKeys { .. }))
        .collect();
    assert!(
        keys.is_empty(),
        "no key ran blind after the click: {keys:?}"
    );
    let second = llm.seen(1);
    assert!(
        second.contains("the caret is now on L4 after \"bre\", before \"ad\""),
        "the history says where the click put the caret: {second}"
    );
}

// ---------------------------------------------------------------- pressing one control again

/// A control whose name shows its state (a puzzle cell "Empty" → "Sun" → "Moon", a toggle
/// "Mute" → "Unmute") is pressed twice in one batch, as the prompt says to do for repeated
/// presses: the second press finds the same control at the same place under its new name.
#[tokio::test(start_paused = true)]
async fn a_control_pressed_twice_in_a_batch_is_found_under_its_new_name() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Empty");
            turn(
                "Placing a moon",
                vec![
                    act(json!({"do": "click", "n": n})),
                    act(json!({"do": "click", "n": n})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let fake = h.menus.fake.clone();
    let mut snap = fake.snapshot_of(NOTES).unwrap();
    snap.elements
        .push(el(2, "AXButton", "Empty", r(100.0, 300.0)));
    fake.add_window(snap);
    fake.on_click("m:2", |w| {
        let cell = &mut w.elements[2];
        cell.label = match cell.label.as_str() {
            "Empty" => "Sun",
            "Sun" => "Moon",
            _ => "Empty",
        }
        .into();
    });
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put a moon in the cell"),
        h.host.as_ref(),
    )
    .await;
    let clicks = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, DriverCall::Click { target, .. } if target.token == "m:2"))
        .count();
    assert_eq!(clicks, 2, "{:?} {}", out.end, llm.seen(1));
    assert_eq!(fake.snapshot_of(NOTES).unwrap().elements[2].label, "Moon");
}

/// Only a control the batch already pressed is found again by its place. Another control
/// whose name changed meanwhile is not pressed on the strength of where it sits: the batch
/// planned it from a screen that is gone, so the model looks again.
#[tokio::test(start_paused = true)]
async fn a_control_renamed_by_an_earlier_press_is_not_pressed_by_its_place() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let (a, b) = (n_of(seen, "Draft"), n_of(seen, "Keep"));
            turn(
                "Both",
                vec![
                    act(json!({"do": "click", "n": a})),
                    act(json!({"do": "click", "n": b})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let fake = h.menus.fake.clone();
    let mut snap = fake.snapshot_of(NOTES).unwrap();
    snap.elements
        .push(el(2, "AXButton", "Draft", r(100.0, 300.0)));
    snap.elements
        .push(el(3, "AXButton", "Keep", r(100.0, 340.0)));
    fake.add_window(snap);
    fake.on_click("m:2", |w| w.elements[3].label = "Discard".into());
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("tidy the drafts"),
        h.host.as_ref(),
    )
    .await;
    let pressed: Vec<String> = fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { target, .. } => Some(target.token.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(pressed, vec!["m:2".to_string()], "{}", llm.seen(1));
    let seen = llm.seen(1);
    assert!(seen.contains("nothing was pressed"), "{seen}");
}

// ---------------------------------------------------------------- a locked screen

/// Live 2026-12-18: with the Mac locked every read came back empty and every action
/// `screen_locked`, and the loop spent four model turns and 41 s before it asked. Nothing
/// reaches any app until the person unlocks: the run stops at once and says so.
#[tokio::test(start_paused = true)]
async fn a_locked_screen_stops_the_run_before_any_turn() {
    let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let h = cloud_harness(llm.clone());
    h.menus.fake.fail_on("snapshot", DriverError::ScreenLocked);
    let out = drive(&h.s.ctx, &notes_win(), &goal("add eggs"), h.host.as_ref()).await;
    match &out.end {
        DriveEnd::Ended(StepOutcome::Blocked(text)) => {
            assert!(text.contains("locked"), "{text}")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        llm.requests().len(),
        0,
        "no model turn is spent on a locked screen"
    );
}

/// Live, a locked Mac's windows read as empty, with no error at all: the loop asks macOS
/// whether the screen is locked before each turn, so it stops before any model turn.
#[tokio::test(start_paused = true)]
async fn a_locked_screen_whose_windows_read_empty_stops_before_any_turn() {
    let llm = ScriptLlm::new(vec![says(turn("Done", vec![], true))]);
    let h = cloud_harness(llm.clone());
    h.menus.fake.set_screen_locked(true);
    let out = drive(&h.s.ctx, &notes_win(), &goal("add eggs"), h.host.as_ref()).await;
    match &out.end {
        DriveEnd::Ended(StepOutcome::Blocked(text)) => {
            assert!(text.contains("locked"), "{text}")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(llm.requests().len(), 0);
}

/// An action the locked screen refuses ends the run too: no second try, no other way.
#[tokio::test(start_paused = true)]
async fn an_action_a_locked_screen_refuses_ends_the_run() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Share");
            turn("Sharing", vec![act(json!({"do": "click", "n": n}))], false).to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = cloud_harness(llm.clone());
    h.menus.fake.fail_on("click", DriverError::ScreenLocked);
    let out = drive(&h.s.ctx, &notes_win(), &goal("share it"), h.host.as_ref()).await;
    match &out.end {
        DriveEnd::Ended(StepOutcome::Blocked(text)) => {
            assert!(text.contains("locked"), "{text}")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(llm.requests().len(), 1);
}

// ---------------------------------------------------------------- waiting for words

/// After `after`, the Notes window shows a status line saying `words` (or, empty, none).
fn status_after(fake: &Arc<FakeDriver>, after: Duration, words: &'static str) {
    let fake = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(after).await;
        let mut snap = fake.snapshot_of(NOTES).unwrap();
        snap.elements.retain(|e| e.role != "AXStaticText");
        if !words.is_empty() {
            snap.elements
                .push(el(2, "AXStaticText", words, r(200.0, 520.0)));
        }
        fake.add_window(snap);
    });
}

/// A wait for words (an export finishing, a page loading) returns as soon as they show, not a
/// fixed moment later: the next turn sees the window that has them.
#[tokio::test(start_paused = true)]
async fn a_wait_for_words_returns_as_soon_as_they_show() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Waiting",
            vec![act(json!({"do": "wait", "text": "export complete"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let fake = h.menus.fake.clone();
    status_after(&fake, Duration::from_secs(7), "Export Complete");
    let started = tokio::time::Instant::now();
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("wait for the export"),
        h.host.as_ref(),
    )
    .await;
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(7) && took < Duration::from_secs(9),
        "{took:?}"
    );
    assert!(
        llm.seen(1).contains("\"export complete\" showed"),
        "{}",
        llm.seen(1)
    );
}

/// Words that never show end the wait at its limit, and the next turn hears they didn't.
#[tokio::test(start_paused = true)]
async fn a_wait_for_words_that_never_show_ends_at_its_limit() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Waiting",
            vec![act(json!({"do": "wait", "text": "export complete"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let started = tokio::time::Instant::now();
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("wait for the export"),
        h.host.as_ref(),
    )
    .await;
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(30) && took < Duration::from_secs(45),
        "{took:?}"
    );
    assert!(llm.seen(1).contains("didn't show"), "{}", llm.seen(1));
}

/// A wait for words to go (a "Loading…" line, a progress note) returns once they are gone.
#[tokio::test(start_paused = true)]
async fn a_wait_for_words_to_go_returns_once_they_are_gone() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Waiting",
            vec![act(json!({"do": "wait_gone", "text": "loading"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let fake = h.menus.fake.clone();
    let mut snap = fake.snapshot_of(NOTES).unwrap();
    snap.elements
        .push(el(2, "AXStaticText", "Loading…", r(200.0, 520.0)));
    fake.add_window(snap);
    status_after(&fake, Duration::from_secs(4), "");
    let started = tokio::time::Instant::now();
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("wait for it"),
        h.host.as_ref(),
    )
    .await;
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(4) && took < Duration::from_secs(6),
        "{took:?}"
    );
    assert!(llm.seen(1).contains("\"loading\" went"), "{}", llm.seen(1));
}

/// A wait for words to go that are part of the window (a site's name on its own page) ends once
/// nothing has changed for a while: what is going away moves, and a still window keeps them.
/// The next turn hears they stayed in a window that stopped changing, not a 30 s timeout.
#[tokio::test(start_paused = true)]
async fn a_wait_for_words_to_go_from_a_still_window_ends_early() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Waiting",
            vec![act(json!({"do": "wait_gone", "text": "linkedin"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let fake = h.menus.fake.clone();
    let mut snap = fake.snapshot_of(NOTES).unwrap();
    snap.elements.push(el(
        2,
        "AXStaticText",
        "Messaging | LinkedIn",
        r(200.0, 520.0),
    ));
    fake.add_window(snap);
    let started = tokio::time::Instant::now();
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open the links"),
        h.host.as_ref(),
    )
    .await;
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(8) && took < Duration::from_secs(11),
        "{took:?}"
    );
    let next = llm.seen(1);
    assert!(next.contains("\"linkedin\" is still there"), "{next}");
    assert!(!next.contains("within 30 s"), "{next}");
}

/// Words that are going away while the window still changes (a progress line counting up)
/// are waited for past the still-window limit.
#[tokio::test(start_paused = true)]
async fn a_wait_for_words_to_go_keeps_waiting_while_the_window_changes() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Waiting",
            vec![act(json!({"do": "wait_gone", "text": "uploading"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let fake = h.menus.fake.clone();
    let progress = |n: u32| {
        let mut snap = fake.snapshot_of(NOTES).unwrap();
        snap.elements.retain(|e| e.role != "AXStaticText");
        snap.elements.push(el(
            2,
            "AXStaticText",
            &format!("Uploading {n} of 12 files"),
            r(200.0, 520.0),
        ));
        snap
    };
    fake.add_window(progress(1));
    let moving = fake.clone();
    let steps: Vec<WindowSnapshot> = (2..=12).map(progress).collect();
    tokio::spawn(async move {
        for snap in steps {
            tokio::time::sleep(Duration::from_secs(2)).await;
            moving.add_window(snap);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        let mut done = moving.snapshot_of(NOTES).unwrap();
        done.elements.retain(|e| e.role != "AXStaticText");
        moving.add_window(done);
    });
    let started = tokio::time::Instant::now();
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("wait for the upload"),
        h.host.as_ref(),
    )
    .await;
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(24) && took < Duration::from_secs(26),
        "{took:?}"
    );
    assert!(
        llm.seen(1).contains("\"uploading\" went"),
        "{}",
        llm.seen(1)
    );
}

// ---------------------------------------------------------------- windows the app opens or closes

/// A second window of the Notes-like app, titled.
const SECOND: WindowRef = WindowRef {
    pid: 3,
    window_id: 31,
};

fn second_note(title: &str) -> WindowSnapshot {
    let mut snap = notes();
    snap.info.win = SECOND;
    snap.info.title = title.into();
    snap.elements[1].value = Some(String::new());
    snap
}

/// The agent sees the titles of the other windows of the app the goal names: what the goal
/// needs may be in one of them (other apps' windows stay names only). Live 2026-12-19: "fill in the job
/// application document in TextEdit with my details" listed the other TextEdit window as
/// "TextEdit" alone, and the agent hunted for the open profile document through File > Open.
#[tokio::test(start_paused = true)]
async fn other_windows_are_listed_by_title_when_the_goal_names_the_app() {
    let llm = ScriptLlm::new(vec![says(answer_turn("Read."))]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(second_note("my-profile.txt"));
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("fill in the form in Notes with my details"),
        h.host.as_ref(),
    )
    .await;
    let seen = llm.seen(0);
    assert!(seen.contains(r#"Notes — "my-profile.txt""#), "{seen}");
}

/// Other apps' windows are listed by title whatever the request says: whether the words name
/// the app the loop is in once kept them to their app names.
#[tokio::test(start_paused = true)]
async fn other_apps_windows_are_listed_by_title_whatever_the_words_say() {
    for text in [
        "fill in the form in Notes with my details",
        "fill in the form",
    ] {
        let llm = ScriptLlm::new(vec![says(answer_turn("Read."))]);
        let h = harness(PilotConfig::default(), llm.clone(), vec![]);
        let _ = drive(&h.s.ctx, &notes_win(), &goal(text), h.host.as_ref()).await;
        let seen = llm.seen(0);
        assert!(seen.contains(r#"Mail — "Re: Thursday""#), "{text}: {seen}");
    }
}

/// "open" with a window as the windows block lists it works in that window: another document
/// of the same app, with no menu, no File > Open and no focus taken. Live 2026-12-19: the agent
/// saw "customer.txt" listed, could not reach it (Window > customer.txt was not among the
/// menus), opened File > Open, and stalled in the panel until the run stopped.
#[tokio::test(start_paused = true)]
async fn open_with_a_listed_window_works_in_that_window() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Reading the customer document",
            vec![act(
                json!({"do": "open", "app": "Notes — \"customer.txt\""}),
            )],
            false,
        )),
        says(answer_turn("Read.")),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(second_note("customer.txt"));
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("fill in the form in Notes for the customer"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.win.win, SECOND, "{out:?}");
    let seen = llm.seen(1);
    assert!(seen.contains(r#"window "customer.txt""#), "{seen}");
    assert!(seen.contains(r#"now in Notes — "customer.txt""#), "{seen}");
}

fn typed_into(fake: &FakeDriver) -> Vec<WindowRef> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::TypeText { target, .. } => Some(target.win),
            _ => None,
        })
        .collect()
}

/// ⌘N, a menu command or a button can open a new window of the same app (a compose window, a
/// new document, Settings, an Open panel): the loop goes on in it, as a person would. The rest
/// of a batch planned on the old window waits, and the next turn shows the new one.
#[tokio::test(start_paused = true)]
async fn a_titled_window_the_app_opens_is_where_the_loop_goes_on() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "New note",
            vec![
                act(json!({"do": "key", "keys": "cmd+n"})),
                act(json!({"do": "type", "n": null, "text": "eggs"})),
            ],
            false,
        )),
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Writing",
                vec![act(json!({"do": "type", "n": n, "text": "eggs"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let fake = h.menus.fake.clone();
    let opens = fake.clone();
    fake.on_keys(NOTES, "cmd+n", move |_| {
        opens.add_window(second_note("New Note"))
    });
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("start a new note that says eggs"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(out.win.win, SECOND);
    assert_eq!(
        typed_into(&fake),
        [SECOND],
        "nothing typed into the old window"
    );
    assert!(
        llm.seen(1).contains("opened a window, \"New Note\""),
        "{}",
        llm.seen(1)
    );
}

/// A window the turn's last action opened is found when the next turn looks: that turn is
/// planned on the new window, not the old one.
#[tokio::test(start_paused = true)]
async fn a_window_the_last_action_opened_is_where_the_next_turn_works() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "New note",
            vec![act(json!({"do": "key", "keys": "cmd+n"}))],
            false,
        )),
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Writing",
                vec![act(json!({"do": "type", "n": n, "text": "eggs"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let fake = h.menus.fake.clone();
    let opens = fake.clone();
    fake.on_keys(NOTES, "cmd+n", move |_| {
        opens.add_window(second_note("New Note"))
    });
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("start a new note that says eggs"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(typed_into(&fake), [SECOND]);
    assert!(llm.seen(1).contains("\"New Note\""), "{}", llm.seen(1));
}

/// An untitled window the app shows (a suggestion list, a pop-up) is no place to go on: the loop
/// stays in its window.
#[tokio::test(start_paused = true)]
async fn an_untitled_window_the_app_opens_is_not_followed() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Typing",
            vec![act(json!({"do": "key", "keys": "cmd+n"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let fake = h.menus.fake.clone();
    let opens = fake.clone();
    fake.on_keys(NOTES, "cmd+n", move |_| opens.add_window(second_note("")));
    let out = drive(&h.s.ctx, &notes_win(), &goal("new note"), h.host.as_ref()).await;
    assert_eq!(out.win.win, NOTES);
}

/// A window that closes under the loop (a compose window sent, a panel dismissed) ends nothing
/// when its app has another window: the loop goes on there, and the next turn hears why.
#[tokio::test(start_paused = true)]
async fn when_its_window_closes_the_loop_goes_on_in_the_apps_other_window() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Share");
            turn("Sharing", vec![act(json!({"do": "click", "n": n}))], false).to_string()
        }),
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Adding",
                vec![act(json!({"do": "type", "n": n, "text": "eggs"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let fake = h.menus.fake.clone();
    fake.add_window(second_note("Shopping"));
    let closes = fake.clone();
    fake.on_click("m:0", move |_| closes.close_window(NOTES));
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("share this note, then add eggs to the shopping note"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(out.win.win, SECOND);
    assert_eq!(typed_into(&fake), [SECOND]);
    assert!(llm.seen(1).contains("closed"), "{}", llm.seen(1));
}

/// Live 2026-12-17: a planned click whose element went stale raised the numbered "which one?"
/// picker in the middle of a run, and the run waited 212 s for a person. The loop's own
/// action never asks: it is lost, and the next turn plans again from a fresh look.
#[tokio::test(start_paused = true)]
async fn a_planned_click_gone_stale_is_lost_not_asked() {
    let flag = || -> Turn {
        Box::new(|seen: &str| {
            let n = n_of(seen, "Flag");
            turn("Flagging", vec![act(json!({"do": "click", "n": n}))], false).to_string()
        })
    };
    let llm = ScriptLlm::new(vec![flag(), flag(), says(turn("Done", vec![], true))]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    h.menus
        .fake
        .fail_on("click", DriverError::StaleElement("m:1".into()));
    let out = tokio::time::timeout(
        Duration::from_secs(120),
        drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()),
    )
    .await
    .expect("the run never waited on a person");
    let asked = h.s.ui.rec.msgs().into_iter().any(|m| {
        matches!(
            m,
            CoreMsg::OverlayDraw {
                mark: wingsuit_proto::messages::Mark::Badges { .. },
                ..
            }
        )
    });
    assert!(!asked, "no picker in a run");
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    // Nothing was pressed, and the next turn is told how to reach the control again, not that it
    // is gone. Live 2026-12-19: "That isn't on screen any more" for a chat row and an X like that
    // were still there sent the models around them, or to ask the person which post.
    let seen = llm.seen(1);
    assert!(seen.contains("nothing was pressed"), "{seen}");
    assert!(seen.contains("click its spot"), "{seen}");
    assert!(!seen.contains("isn't on screen"), "{seen}");
    assert!(!seen.contains("failed: failed:"), "{seen}");
}

/// A write that never went out (its field changed before the keys were sent) can't have landed
/// in part: it never holds back a "done" that real work after it earned. Live 2026-12-19: a
/// search field weather.com re-drew during the countdown made a run that then found the
/// forecast end "I couldn't verify the last step".
#[tokio::test(start_paused = true)]
async fn a_write_that_never_went_out_does_not_veto_the_finish() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Body");
            turn(
                "Writing",
                vec![act(json!({"do": "type", "n": n, "text": "see you then"}))],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            let n = n_of(seen, "Flag");
            turn("Flagging", vec![act(json!({"do": "click", "n": n}))], false).to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    h.menus
        .fake
        .fail_on("type_text", DriverError::StaleElement("m:5".into()));
    let out = tokio::time::timeout(
        Duration::from_secs(120),
        drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()),
    )
    .await
    .expect("the run never waited on a person");
    assert!(
        llm.seen(1).contains("nothing was pressed"),
        "{}",
        llm.seen(1)
    );
    assert_eq!(clicks(&h.menus.fake), [token_of("Flag")]);
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
}

/// A caret the fields never drew (an app that says NSNotFound, or a value hidden because it holds
/// a typed secret) was never seen: a click that leaves it there still stops keys planned after it.
#[tokio::test(start_paused = true)]
async fn a_caret_the_model_was_never_shown_does_not_let_keys_run_blind() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Removing the empty line",
                vec![
                    act(json!({"do": "click", "n": n})),
                    act(json!({"do": "key", "keys": "down"})),
                    act(json!({"do": "key", "keys": "backspace"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Stopping", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    // NSNotFound, before the click and after it.
    notes_with(
        &fake,
        "Groceries\n\neggs\nbread",
        Some((usize::MAX >> 1, 0)),
    );
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("remove the empty line under Groceries"),
        &RecHost::default(),
    )
    .await;
    let keys: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, DriverCall::PressKeys { .. }))
        .collect();
    assert!(keys.is_empty(), "no key ran blind: {keys:?}");
}

/// Typing with no number after a click also lands wherever the click put the caret, inside a
/// word maybe: the batch stops there too. Typing with a number goes to the field's end, so it
/// goes on.
#[tokio::test(start_paused = true)]
async fn typing_with_no_number_after_a_click_into_text_waits_like_a_key() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Adding milk",
                vec![
                    act(json!({"do": "click", "n": n})),
                    act(json!({"do": "type", "n": null, "text": " milk"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Stopping", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    notes_with(&fake, "Groceries\neggs", Some((0, 0)));
    let moved = fake.clone();
    fake.on_click("m:1", move |_| moved.set_text_caret(NOTES, Some((4, 0))));
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("add milk to the list"),
        &RecHost::default(),
    )
    .await;
    let typed: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, DriverCall::TypeText { .. }))
        .collect();
    assert!(typed.is_empty(), "nothing typed blind: {typed:?}");
    assert!(
        llm.seen(1).contains("The rest of the batch waits"),
        "{}",
        llm.seen(1)
    );
}

/// Live 2026-12-18: flash-lite planned "click the text area, then keys" three turns running. Each
/// click left the caret at the start of L1, where the fields already showed it, and each batch
/// stopped there, until the same click was refused a third time. A click that leaves the caret
/// where the model saw it changes nothing the keys were planned from: they go on.
#[tokio::test(start_paused = true)]
async fn a_click_that_leaves_the_caret_where_it_was_seen_lets_the_keys_go_on() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Removing the empty line",
                vec![
                    act(json!({"do": "click", "n": n})),
                    act(json!({"do": "key", "keys": "down"})),
                    act(json!({"do": "key", "keys": "backspace"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    notes_with(&fake, "Groceries\n\neggs\nbread", Some((10, 0)));
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("remove the empty line under Groceries"),
        &RecHost::default(),
    )
    .await;
    let keys: Vec<_> = fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::PressKeys { keys, .. } => Some(keys),
            _ => None,
        })
        .collect();
    assert_eq!(keys, vec!["down", "backspace"]);
    assert!(
        !llm.seen(1).contains("The rest of the batch waits"),
        "{}",
        llm.seen(1)
    );
}

/// Live 2026-12-18: asked to add "quickly" right after "runs", flash-lite clicked the text,
/// pressed right from the end of that line and typed on the next one. `select` with a caret
/// puts the caret right before or after words and selects nothing; typing with no number lands
/// there, and the history says where the caret is, with what follows it on its line.
#[tokio::test(start_paused = true)]
async fn select_with_a_caret_puts_it_beside_the_words_and_typing_lands_there() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Adding quickly after runs",
                vec![
                    act(json!({"do": "caret", "n": n, "text": "runs", "caret": "after"})),
                    act(json!({"do": "type", "text": " quickly"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    notes_with(&fake, "Shopping\nThe dog runs in the park", Some((0, 0)));
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("add the word quickly right after runs"),
        &RecHost::default(),
    )
    .await;
    let calls = fake.calls();
    let caret = calls.iter().position(|c| {
        matches!(c, DriverCall::CaretAt { win, token, text, after: true }
            if *win == NOTES && token == "m:1" && text == "runs")
    });
    let typed = calls
        .iter()
        .position(|c| matches!(c, DriverCall::TypeText { .. }));
    assert!(
        caret.is_some(),
        "the caret went after runs: {calls:?} {}",
        llm.seen(1)
    );
    assert!(caret < typed, "then the words were typed there: {calls:?}");
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, DriverCall::CaretToEnd { .. })),
        "typing with no number stays at the caret: {calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, DriverCall::SelectText { .. })),
        "nothing is selected: {calls:?}"
    );
    let second = llm.seen(1);
    assert!(
        second.contains("the caret is now on L2 after \"The dog runs\", before \" in the park\""),
        "the history says where the caret is: {second}"
    );
    assert!(
        second.contains("select caret after \"runs\" in "),
        "the history names the caret, not a selection: {second}"
    );
    // The trace says it was a caret, not a selection, so a run can be read back.
    let acts = marks_named(&s.sink, "drive.action");
    assert_eq!(acts[0].attrs["caret"], "after", "{acts:?}");
}

/// Local-only mode places the caret the same way: its shorter prompt shows the form and its
/// schema offers it, so a small model never counts arrow presses to reach a spot either.
#[tokio::test(start_paused = true)]
async fn local_mode_puts_the_caret_beside_the_words_too() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Adding quickly after runs",
                vec![
                    act(json!({"caret": "after", "do": "caret", "n": n, "text": "runs"})),
                    act(json!({"do": "type", "n": null, "text": " quickly"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let fake = mail_driver();
    notes_with(&fake, "Shopping\nThe dog runs in the park", Some((0, 0)));
    let router = llm_router(
        Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![])),
        llm.clone(),
        false,
    );
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("add the word quickly right after runs"),
        &RecHost::default(),
    )
    .await;
    let req = &llm.requests()[0].1;
    assert!(
        req.system
            .starts_with(wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT),
        "a local turn"
    );
    assert!(
        wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT
            .contains(r#"{"do":"caret_after","n":5,"text":"runs"}"#),
        "the local prompt shows the form"
    );
    let schema = req.json_schema.clone().expect("a local schema");
    assert!(
        schema["properties"]["actions"]["items"]["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k["properties"]["do"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("caret_after"))),
        "{schema}"
    );
    let calls = fake.calls();
    let placed = calls
        .iter()
        .position(|c| matches!(c, DriverCall::CaretAt { text, after: true, .. } if text == "runs"));
    let typed = calls
        .iter()
        .position(|c| matches!(c, DriverCall::TypeText { .. }));
    assert!(placed.is_some() && placed < typed, "{calls:?}");
    assert!(
        llm.seen(1)
            .contains("the caret is now on L2 after \"The dog runs\", before \" in the park\""),
        "{}",
        llm.seen(1)
    );
}

/// A local turn that carries a picture is told to click a spot with "at", so the local schema
/// takes it, as the cloud's does: a grounding model on this Mac can click where it sees. A local
/// turn that reads text alone is offered no spot.
#[tokio::test(start_paused = true)]
async fn the_local_schema_takes_a_click_at_a_spot() {
    let (llm, _, s, _) = bold_cycle(false).await;
    let reqs = llm.requests();
    let turns = marks_named(&s.sink, "drive.turn");
    assert!(
        reqs[0]
            .1
            .system
            .starts_with(wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT),
        "a local turn"
    );
    assert_eq!(turns[0].attrs["image"], false, "{turns:?}");
    assert_eq!(spot_kinds(&reqs[0].1), Vec::<serde_json::Value>::new());
    let pictured = turns
        .iter()
        .position(|t| t.attrs["image"] == true)
        .unwrap_or_else(|| panic!("no local turn saw the window: {turns:?}"));
    assert!(images_in(&reqs[pictured].1).len() == 1, "{turns:?}");
    let spots = spot_kinds(&reqs[pictured].1);
    let at = spots
        .iter()
        .find(|k| {
            k["properties"]["do"]["enum"]
                == json!([
                    "click",
                    "double_click",
                    "right_click",
                    "mouse_click",
                    "scroll_up",
                    "scroll_down",
                    "scroll_left",
                    "scroll_right"
                ])
        })
        .unwrap_or_else(|| panic!("{spots:?}"));
    assert_eq!(at["required"], json!(["at", "do"]));
}

/// Local-only mode selects words too, so a key or menu command acts on them alone ("bold the
/// word runs"), instead of selecting the whole field.
#[tokio::test(start_paused = true)]
async fn local_mode_selects_words_too() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Bolding runs",
                vec![
                    act(json!({"do": "select", "n": n, "text": "runs"})),
                    act(json!({"do": "key", "keys": "cmd+b"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let fake = mail_driver();
    notes_with(&fake, "Shopping\nThe dog runs in the park", Some((0, 0)));
    let router = llm_router(
        Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![])),
        llm.clone(),
        false,
    );
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("make the word runs bold"),
        &RecHost::default(),
    )
    .await;
    let req = &llm.requests()[0].1;
    assert!(
        wingsuit_pilot::drive::LOCAL_DRIVE_PROMPT
            .contains(r#"{"do":"select","n":5,"text":"runs"} selects only those words"#),
        "the local prompt shows the form"
    );
    let schema = req.json_schema.clone().expect("a local schema");
    let words = schema["properties"]["actions"]["items"]["anyOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| {
            k["properties"].get("text").is_some()
                && k["properties"].get("caret").is_none()
                && k["properties"]["do"]["enum"]
                    .as_array()
                    .is_some_and(|e| e.contains(&json!("select")))
        })
        .cloned()
        .unwrap_or_else(|| panic!("{schema}"));
    assert_eq!(words["required"], json!(["do", "n", "text"]));
    let calls = fake.calls();
    let selected = calls
        .iter()
        .position(|c| matches!(c, DriverCall::SelectText { text, .. } if text == "runs"));
    let pressed = calls
        .iter()
        .position(|c| matches!(c, DriverCall::PressKeys { .. }));
    assert!(selected.is_some() && selected < pressed, "{calls:?}");
}

/// A select selects, whatever else its object carries. Live 2026-12-18: given the actions as
/// one flat object with every field, flash-lite filled "caret": "after" on every select with
/// text, five in five, when it meant the word: "make milk upper case" put the caret after
/// "milk", pressed delete and typed, and the line read "milMIlk". The verb says what it means:
/// a caret is placed only by "caret".
#[tokio::test(start_paused = true)]
async fn a_select_with_a_caret_filled_in_still_selects_the_words() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Removing runs",
                vec![
                    act(json!({"do": "select", "n": n, "text": "runs", "caret": "after"})),
                    act(json!({"do": "key", "keys": "delete"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    notes_with(&fake, "Shopping\nThe dog runs in the park", Some((0, 0)));
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("delete the word runs"),
        &RecHost::default(),
    )
    .await;
    let calls = fake.calls();
    let selected = calls
        .iter()
        .position(|c| matches!(c, DriverCall::SelectText { text, .. } if text == "runs"));
    let pressed = calls
        .iter()
        .position(|c| matches!(c, DriverCall::PressKeys { .. }));
    assert!(selected.is_some() && selected < pressed, "{calls:?}");
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, DriverCall::CaretAt { .. })),
        "no caret was placed: {calls:?}"
    );
}

/// A caret with no side says which it needs, and touches nothing: it is never taken for a
/// selection, which typing would then replace.
#[tokio::test(start_paused = true)]
async fn a_caret_with_no_side_is_guided() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Placing the caret",
                vec![act(
                    json!({"do": "caret", "n": n, "text": "runs", "caret": null}),
                )],
                false,
            )
            .to_string()
        }),
        says(answer_turn("Couldn't")),
    ]);
    let fake = mail_driver();
    notes_with(&fake, "Shopping\nThe dog runs in the park", Some((0, 0)));
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("put the caret after runs"),
        &RecHost::default(),
    )
    .await;
    assert!(
        !fake.calls().iter().any(|c| matches!(
            c,
            DriverCall::CaretAt { .. } | DriverCall::SelectText { .. }
        )),
        "{:?}",
        fake.calls()
    );
    assert!(
        llm.seen(1)
            .contains("caret is \"before\" or \"after\" the words"),
        "{}",
        llm.seen(1)
    );
}

/// A caret goes only "before" or "after" the words; anything else is guided, and touches
/// nothing.
#[tokio::test(start_paused = true)]
async fn a_caret_that_is_not_before_or_after_is_guided() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Placing the caret",
                vec![act(
                    json!({"do": "caret", "n": n, "text": "runs", "caret": "inside"}),
                )],
                false,
            )
            .to_string()
        }),
        says(answer_turn("Couldn't")),
    ]);
    let fake = mail_driver();
    notes_with(&fake, "Shopping\nThe dog runs in the park", Some((0, 0)));
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("put the caret after runs"),
        &RecHost::default(),
    )
    .await;
    assert!(
        !fake.calls().iter().any(|c| matches!(
            c,
            DriverCall::CaretAt { .. } | DriverCall::SelectText { .. }
        )),
        "{:?}",
        fake.calls()
    );
    assert!(
        llm.seen(1)
            .contains("caret is \"before\" or \"after\" the words"),
        "{}",
        llm.seen(1)
    );
}

/// Typing into a field by its number goes at its end wherever the caret is, and a click on a
/// control that holds no text moves no caret: neither stops the batch.
#[tokio::test(start_paused = true)]
async fn a_click_into_text_lets_typing_at_the_end_go_on() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Adding milk",
                vec![
                    act(json!({"do": "click", "n": n})),
                    act(json!({"do": "type", "n": n, "text": "\nmilk"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let fake = mail_driver();
    notes_with(&fake, "Groceries\neggs", Some((3, 0)));
    let router = llm_router(llm.clone(), ScriptLlm::new(vec![]), true);
    let s = llm_step_harness_with_driver(
        fake.clone(),
        Menus::new(fake.clone(), vec![], new_note),
        PilotConfig::default(),
        router,
    );
    drive(
        &s.ctx,
        &notes_win(),
        &goal("add milk at the end"),
        &RecHost::default(),
    )
    .await;
    assert!(
        fake.calls()
            .iter()
            .any(|c| matches!(c, DriverCall::TypeText { .. })),
        "the typing ran in the same batch: {:?}",
        fake.calls()
    );
}

// ---------------------------------------------------------------- set: a value, not a click

const PREFS: WindowRef = WindowRef {
    pid: 41,
    window_id: 410,
};

/// A window of controls that take a value: a sort pop-up, a volume slider, a name field and a
/// password field.
fn prefs() -> WindowSnapshot {
    let mut sort = el(0, "AXPopUpButton", "Sort by", r(20.0, 20.0));
    sort.value = Some("Name".into());
    let mut volume = el(1, "AXSlider", "Volume", r(20.0, 60.0));
    volume.value = Some("40".into());
    let mut name = el(2, "AXTextField", "Title", r(20.0, 100.0));
    name.value = Some("Draft".into());
    let mut pass = el(3, "AXTextField", "Password", r(20.0, 140.0));
    pass.secure = true;
    WindowSnapshot {
        info: info(PREFS, "Reader", "com.example.reader", "Library", true),
        elements: vec![sort, volume, name, pass],
        t_ns: 1,
    }
}

/// Each `set_value` call: the element's token and the value.
fn sets(fake: &FakeDriver) -> Vec<(String, String)> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::SetValue { target, value, .. } => Some((target.token, value)),
            _ => None,
        })
        .collect()
}

/// A turn that sets the element labelled `label` to `value`.
fn set_turn(label: &'static str, value: &'static str) -> Turn {
    Box::new(move |seen: &str| {
        turn(
            "Setting it",
            vec![act(
                json!({"do": "set", "n": n_of(seen, label), "text": value}),
            )],
            false,
        )
        .to_string()
    })
}

/// "Sort these by date": a pop-up takes the option by its title in one call, never a click that
/// would open its menu (in the background a menu over a covered window is refused). The next turn
/// sees the new value.
#[tokio::test(start_paused = true)]
async fn set_picks_popup_option_with_set_value() {
    let llm = ScriptLlm::new(vec![
        set_turn("Sort by", "Date"),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(prefs());
    let out = drive(
        &h.s.ctx,
        &prefs().info,
        &goal("sort these by date"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(sets(&h.s.fake), vec![("m:0".into(), "Date".into())]);
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    assert!(
        !h.s.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::TypeText { .. })),
        "{:?}",
        h.s.fake.calls()
    );
    let second = llm.seen(1);
    assert!(second.contains("= \"Date\""), "{second}");
    assert!(second.contains("set 1 \"Sort by\""), "{second}");
    assert!(!second.contains("failed"), "{second}");
}

/// A slider or a field takes the whole value: "70" is the volume, not "4070".
#[tokio::test(start_paused = true)]
async fn set_replaces_a_slider_and_a_fields_whole_value() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Setting both",
                vec![
                    act(json!({"do": "set", "n": n_of(seen, "Volume"), "text": "70"})),
                    act(json!({"do": "set", "n": n_of(seen, "Title"), "text": "Final"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(prefs());
    let out = drive(
        &h.s.ctx,
        &prefs().info,
        &goal("volume to 70 and call it Final"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(
        sets(&h.s.fake),
        vec![("m:1".into(), "70".into()), ("m:2".into(), "Final".into())]
    );
    let after = h.s.fake.snapshot_of(PREFS).unwrap();
    assert_eq!(after.elements[1].value.as_deref(), Some("70"));
    assert_eq!(after.elements[2].value.as_deref(), Some("Final"));
}

/// A password field is never written, by `set` any more than by `type`.
#[tokio::test(start_paused = true)]
async fn set_on_secure_field_is_refused() {
    let llm = ScriptLlm::new(vec![
        set_turn("Password", "hunter2"),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(prefs());
    drive(
        &h.s.ctx,
        &prefs().info,
        &goal("put hunter2 in the password box"),
        h.host.as_ref(),
    )
    .await;
    assert!(sets(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    let second = llm.seen(1);
    assert!(second.contains(copy::DRIVE_NO_PASSWORDS), "{second}");
}

/// A value the pop-up does not offer fails, and the next turn hears the options it does offer,
/// so it can pick a real one.
#[tokio::test(start_paused = true)]
async fn set_unknown_option_shows_choices_next_turn() {
    let llm = ScriptLlm::new(vec![
        set_turn("Sort by", "Newest"),
        set_turn("Sort by", "Date"),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(prefs());
    h.s.fake.fail_on(
        "set_value",
        DriverError::NotFound("no such option; the choices are: Name, Date, Size".into()),
    );
    let out = drive(
        &h.s.ctx,
        &prefs().info,
        &goal("newest first please"),
        h.host.as_ref(),
    )
    .await;
    let second = llm.seen(1);
    assert!(second.contains("Name, Date, Size"), "{second}");
    assert_eq!(
        sets(&h.s.fake),
        vec![
            ("m:0".into(), "Newest".into()),
            ("m:0".into(), "Date".into())
        ]
    );
    assert_eq!(out.end, DriveEnd::Done { answer: None });
}

/// An app that takes the value only in the foreground: the set fails, the model hears so, and
/// nothing is ever moved to the front for it.
#[tokio::test(start_paused = true)]
async fn set_needs_foreground_fails_without_foreground() {
    let llm = ScriptLlm::new(vec![
        set_turn("Sort by", "Date"),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(prefs());
    h.s.fake.needs_foreground("set_value");
    drive(
        &h.s.ctx,
        &prefs().info,
        &goal("sort these by date"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(sets(&h.s.fake).len(), 1, "{:?}", h.s.fake.calls());
    assert!(
        !h.s.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::SetForegroundAllowed { allowed: true, .. })),
        "{:?}",
        h.s.fake.calls()
    );
    assert!(!h.s.fake.foreground_allowed(&h.s.ctx.session));
    let second = llm.seen(1);
    assert!(second.contains("in the background"), "{second}");
    assert!(second.contains("failed"), "{second}");
}

/// The cloud planner sets a value the same way.
#[tokio::test(start_paused = true)]
async fn the_cloud_planner_sets_a_value() {
    let llm = ScriptLlm::new(vec![
        set_turn("Sort by", "Date"),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    h.s.fake.add_window(prefs());
    let out = drive(
        &h.s.ctx,
        &prefs().info,
        &goal("sort these by date"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(sets(&h.s.fake), vec![("m:0".into(), "Date".into())]);
    assert!(
        llm.requests()[0]
            .1
            .system
            .starts_with(wingsuit_pilot::drive::DRIVE_PROMPT)
    );
}

/// Both planners are offered `set`, with exactly the fields it takes, and both prompts show it
/// and say what it is for.
#[test]
fn both_planners_can_set_a_value() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT, drive_schema};
    let local: serde_json::Value =
        serde_json::from_str(include_str!("../src/prompts/drive-local.json")).unwrap();
    for schema in [drive_schema(), local] {
        let set = schema["properties"]["actions"]["items"]["anyOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|k| {
                k["properties"]["do"]["enum"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("set"))
            })
            .cloned()
            .unwrap_or_else(|| panic!("{schema}"));
        let mut required: Vec<&str> = set["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        required.sort_unstable();
        assert_eq!(required, ["do", "n", "text"], "{set}");
        assert_eq!(set["properties"]["n"]["type"], "integer", "{set}");
    }
    assert!(
        DRIVE_PROMPT.contains(r#"{"do": "set", "n": 4, "text": "Large"}"#),
        "{DRIVE_PROMPT}"
    );
    assert!(
        LOCAL_DRIVE_PROMPT.contains(r#"{"do":"set","n":4,"text":"Large"}"#),
        "{LOCAL_DRIVE_PROMPT}"
    );
    for prompt in [DRIVE_PROMPT, LOCAL_DRIVE_PROMPT] {
        assert!(prompt.contains("set replaces"), "{prompt}");
        assert!(prompt.contains("slider"), "{prompt}");
    }
}

/// A web page's `<select>` takes its option through the same verified page route as a page
/// press, by `set_value`, never a click that would open its menu.
#[tokio::test(start_paused = true)]
async fn set_picks_a_page_select_option() {
    let llm = ScriptLlm::new(vec![
        set_turn("Sort results", "Date"),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let mut page = browser_page("https://example.com/results");
    let mut sort = el(3, "AXPopUpButton", "Sort results", r(35., 120.));
    sort.path = "AXWindow/AXWebArea/AXPopUpButton".into();
    sort.value = Some("Relevance".into());
    page.elements.push(sort);
    h.s.fake.add_window(page.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, MAIL)
        .unwrap();
    let out = drive(
        &h.s.ctx,
        &page.info,
        &goal("on this page sort the results by date"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        sets(&h.s.fake),
        vec![("m:3".into(), "Date".into())],
        "{out:?}"
    );
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    let lines = h.host.lines.lock().unwrap().clone();
    assert_eq!(
        lines,
        vec![("Set Sort results to \"Date\"".to_string(), Some(true))]
    );
}

// ---------------------------------------------------------------- double-click and right-click

const FILES: WindowRef = WindowRef {
    pid: 42,
    window_id: 420,
};

/// A list of files: two rows.
fn files() -> WindowSnapshot {
    WindowSnapshot {
        info: info(FILES, "Files", "com.example.files", "Documents", true),
        elements: vec![
            el(0, "AXRow", "Report.pdf", r(20.0, 20.0)),
            el(1, "AXRow", "Budget.xlsx", r(20.0, 50.0)),
        ],
        t_ns: 1,
    }
}

/// Each `press_as` call: the element's token and how it was pressed.
fn presses(fake: &FakeDriver) -> Vec<(String, Press)> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::PressAs { target, press, .. } => Some((target.token, press)),
            _ => None,
        })
        .collect()
}

/// A turn that presses the element labelled `label` `how` ("double" or "right"), then, in the
/// same batch, presses each of `then` keys.
fn press_turn_then(label: &'static str, how: &'static str, then: &'static [&'static str]) -> Turn {
    Box::new(move |seen: &str| {
        let mut actions = vec![act(
            json!({"do": "click", "how": how, "n": n_of(seen, label)}),
        )];
        actions.extend(
            then.iter()
                .map(|keys| act(json!({"do": "key", "keys": keys}))),
        );
        turn("Pressing it", actions, false).to_string()
    })
}

/// A turn that presses the element labelled `label` `how` ("double" or "right").
fn press_turn(label: &'static str, how: &'static str) -> Turn {
    press_turn_then(label, how, &[])
}

/// "Open the report": a double-click opens the item, by the driver's own double-click on the
/// element (AXOpen in the background), never two clicks and never the pointer.
#[tokio::test(start_paused = true)]
async fn double_click_calls_press_as_double() {
    let llm = ScriptLlm::new(vec![
        press_turn("Report.pdf", "double"),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(files());
    h.s.fake.on_press_as("m:0", Press::Double, |snap| {
        snap.info.title = "Report.pdf".into();
    });
    let out = drive(
        &h.s.ctx,
        &files().info,
        &goal("open the report"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(presses(&h.s.fake), vec![("m:0".into(), Press::Double)]);
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    assert!(
        !h.s.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::ClickPoint { .. })),
        "{:?}",
        h.s.fake.calls()
    );
    let second = llm.seen(1);
    assert!(second.contains("double-click 1 \"Report.pdf\""), "{second}");
    assert!(!second.contains("failed"), "{second}");
}

/// "Rename the report": a right-click shows the item's menu, and the batch ends there, so the
/// next turn lists the menu's items (the rest of the batch was planned without them).
#[tokio::test(start_paused = true)]
async fn right_click_ends_batch_and_lists_menu_items() {
    let llm = ScriptLlm::new(vec![
        press_turn_then("Report.pdf", "right", &["down"]),
        says(turn("Done", vec![], true)),
    ]);
    // The harness's driver is the `Menus` wrapper, which forwards `press_as` to the fake.
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let fake = h.s.fake.clone();
    fake.add_window(files());
    fake.on_press_as("m:0", Press::Right, |snap| {
        let at = u32::try_from(snap.elements.len()).unwrap();
        snap.elements
            .push(el(at, "AXMenuItem", "Rename", r(30.0, 30.0)));
        snap.elements
            .push(el(at + 1, "AXMenuItem", "Move to Trash", r(30.0, 50.0)));
    });
    drive(
        &h.s.ctx,
        &files().info,
        &goal("rename the report"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(presses(&fake), vec![("m:0".into(), Press::Right)]);
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::PressKeys { .. })),
        "the rest of the batch never ran: {:?}",
        fake.calls()
    );
    let second = llm.seen(1);
    assert!(second.contains("Rename"), "{second}");
    assert!(second.contains("Move to Trash"), "{second}");
    assert!(second.contains("right-click 1 \"Report.pdf\""), "{second}");
}

/// A context menu over a covered window would raise it, so the driver refuses it. The action
/// fails and the model hears why; the screen is never borrowed and nothing is clicked instead.
#[tokio::test(start_paused = true)]
async fn covered_context_menu_fails_without_foreground() {
    let llm = ScriptLlm::new(vec![
        press_turn("Report.pdf", "right"),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(files());
    h.s.fake.needs_foreground("press_as");
    drive(
        &h.s.ctx,
        &files().info,
        &goal("rename the report"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(presses(&h.s.fake).len(), 1, "{:?}", h.s.fake.calls());
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    assert!(
        !h.s.fake.calls().iter().any(|c| matches!(
            c,
            DriverCall::SetForegroundAllowed { allowed: true, .. } | DriverCall::ClickPoint { .. }
        )),
        "{:?}",
        h.s.fake.calls()
    );
    assert!(!h.s.fake.foreground_allowed(&h.s.ctx.session));
    let second = llm.seen(1);
    assert!(second.contains("in the background"), "{second}");
    assert!(second.contains("failed"), "{second}");
}

/// A right-click menu the app won't open in the background is no dead end: the same commands
/// are almost always in the app's own menu bar, which works in the background. Live
/// 2026-12-18: told only "the app doesn't take that in the background", the reasoning model
/// spent a turn trying to bring TextEdit forward before it found Edit > Transformations.
#[tokio::test(start_paused = true)]
async fn a_right_click_refused_in_the_background_points_to_the_menu_bar() {
    let llm = ScriptLlm::new(vec![
        press_turn("Report.pdf", "right"),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(files());
    h.s.fake.needs_foreground("press_as");
    drive(
        &h.s.ctx,
        &files().info,
        &goal("rename the report"),
        h.host.as_ref(),
    )
    .await;
    let second = llm.seen(1);
    assert!(second.contains("right-click menu"), "{second}");
    assert!(second.contains("menu bar"), "{second}");
    // The trace says which press it was, so a run can be read back.
    let acts = marks_named(&h.s.sink, "drive.action");
    assert_eq!(acts[0].attrs["how"], "right", "{acts:?}");
}

/// A double-click the app won't take in the background says what does the same job there.
#[tokio::test(start_paused = true)]
async fn a_double_click_refused_in_the_background_says_what_else_works() {
    let llm = ScriptLlm::new(vec![
        press_turn("Report.pdf", "double"),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(files());
    h.s.fake.needs_foreground("press_as");
    drive(
        &h.s.ctx,
        &files().info,
        &goal("open the report"),
        h.host.as_ref(),
    )
    .await;
    let second = llm.seen(1);
    assert!(second.contains("double-click"), "{second}");
    assert!(second.contains("select"), "{second}");
    assert!(second.contains("menu bar"), "{second}");
}

/// `how` is "double" or "right"; anything else is guided, and presses nothing.
#[tokio::test(start_paused = true)]
async fn a_click_how_that_is_not_double_or_right_is_guided() {
    let llm = ScriptLlm::new(vec![
        press_turn("Report.pdf", "triple"),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(files());
    drive(
        &h.s.ctx,
        &files().info,
        &goal("open the report"),
        h.host.as_ref(),
    )
    .await;
    assert!(presses(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    let second = llm.seen(1);
    assert!(second.contains("\"double\""), "{second}");
    assert!(second.contains("\"right\""), "{second}");
}

/// The cloud planner double-clicks the same way.
#[tokio::test(start_paused = true)]
async fn the_cloud_planner_double_clicks() {
    let llm = ScriptLlm::new(vec![
        press_turn("Report.pdf", "double"),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    h.s.fake.add_window(files());
    h.s.fake.on_press_as("m:0", Press::Double, |snap| {
        snap.info.title = "Report.pdf".into();
    });
    let out = drive(
        &h.s.ctx,
        &files().info,
        &goal("open the report"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(presses(&h.s.fake), vec![("m:0".into(), Press::Double)]);
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
}

/// Both planners offer the same gestures by number and by spot.
/// Keep unsupported modifiers out of the schema so models cannot add them by rote.
#[test]
fn both_planners_can_double_right_and_mouse_click() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT, drive_schema};
    let local: serde_json::Value =
        serde_json::from_str(include_str!("../src/prompts/drive-local.json")).unwrap();
    for schema in [drive_schema(), local] {
        let taking = |field: &str, verb: &str| {
            schema["properties"]["actions"]["items"]["anyOf"]
                .as_array()
                .unwrap()
                .iter()
                .any(|k| {
                    k["properties"].as_object().unwrap().len() == 2
                        && k["properties"].get(field).is_some()
                        && k["properties"]["do"]["enum"]
                            .as_array()
                            .unwrap()
                            .contains(&json!(verb))
                })
        };
        // A gesture keeps its meaning for both kinds of target.
        for verb in [
            "double_click",
            "right_click",
            "mouse_click",
            "scroll_left",
            "scroll_right",
        ] {
            assert!(taking("n", verb), "{verb}: {schema}");
            assert!(taking("at", verb), "{verb}: {schema}");
        }
    }
    for prompt in [DRIVE_PROMPT, LOCAL_DRIVE_PROMPT] {
        for verb in [
            "double_click",
            "right_click",
            "mouse_click",
            "scroll_left",
            "scroll_right",
        ] {
            assert!(prompt.contains(verb), "{verb}: {prompt}");
        }
        assert!(!prompt.contains("cmd adds"), "{prompt}");
        assert!(!prompt.contains("shift extends"), "{prompt}");
    }
}

// ---------------------------------------------------------------- drag and modifier clicks

/// A desk of files: two rows, a folder to drop them in, the Trash, and a password field.
fn desk() -> WindowSnapshot {
    let mut password = el(4, "AXTextField", "Password", r(20.0, 140.0));
    password.secure = true;
    WindowSnapshot {
        info: info(FILES, "Files", "com.example.files", "Documents", true),
        elements: vec![
            el(0, "AXRow", "Report.pdf", r(20.0, 20.0)),
            el(1, "AXRow", "Budget.xlsx", r(20.0, 50.0)),
            el(2, "AXRow", "Archive", r(20.0, 80.0)),
            el(3, "AXButton", "Trash", r(20.0, 110.0)),
            password,
        ],
        t_ns: 1,
    }
}

/// Each `drag` call: from where to where, in screen points.
fn drags(fake: &FakeDriver) -> Vec<((f64, f64), (f64, f64))> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Drag { from, to, .. } => Some((from, to)),
            _ => None,
        })
        .collect()
}

/// Every place the agent's own pointer was sent to, in order.
fn pointer_path(h: &Harness) -> Vec<(f64, f64)> {
    cursors(&h.s.ui)
        .into_iter()
        .filter_map(|m| match m {
            Mark::GhostCursor { x, y, .. } => Some((x, y)),
            _ => None,
        })
        .collect()
}

/// Each background gesture must have its own cursor at the point sent to the driver.
fn assert_background_cursors(h: &Harness) {
    let when = h.s.ui.calls_at_cursor.lock().unwrap();
    let shown: Vec<_> = when.iter().copied().zip(pointer_path(h)).collect();
    for (i, call) in h.s.fake.calls().into_iter().enumerate() {
        let point = match call {
            DriverCall::ClickPoint { x, y, .. } => (x, y),
            DriverCall::ScrollPoint { at, .. } => at,
            _ => continue,
        };
        assert!(shown.contains(&(i, point)), "call {i} at {point:?}");
    }
}

/// Checks that the agent's own pointer went with a drag from `from` to `to`, a step at a time.
fn assert_pointer_followed(h: &Harness, from: (f64, f64), to: (f64, f64)) {
    let path = pointer_path(h);
    assert_eq!(path.first(), Some(&from), "{path:?}");
    assert_eq!(path.last(), Some(&to), "{path:?}");
    // How far each stop is from the drop.
    let left: Vec<f64> = path
        .iter()
        .map(|(x, y)| (to.0 - x).hypot(to.1 - y))
        .collect();
    assert!(left.len() > 3, "{path:?}");
    assert!(left.windows(2).all(|w| w[1] < w[0]), "{path:?}");
}

/// A turn that drags the element labelled `from` onto the one labelled `to`, then, in the same
/// batch, presses each of `then` keys.
fn drag_turn(from: &'static str, to: &'static str, then: &'static [&'static str]) -> Turn {
    Box::new(move |seen: &str| {
        let mut actions = vec![act(
            json!({"do": "drag", "n": n_of(seen, from), "to": n_of(seen, to)}),
        )];
        actions.extend(
            then.iter()
                .map(|keys| act(json!({"do": "key", "keys": keys}))),
        );
        turn("Moving it", actions, false).to_string()
    })
}

/// "Put the report in the archive": the driver drags from the report's centre to the folder's,
/// in the background. A drag changes what the next turn sees, so it ends the batch.
#[tokio::test(start_paused = true)]
async fn a_drag_goes_from_one_element_to_another_and_ends_the_batch() {
    let llm = ScriptLlm::new(vec![
        drag_turn("Report.pdf", "Archive", &["down"]),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(desk());
    h.s.fake.on_drag(FILES, |snap| {
        snap.elements.retain(|e| e.label != "Report.pdf");
    });
    // As long as a real drag takes.
    h.s.fake.set_latency_for("drag", Duration::from_secs(1));
    let out = drive(
        &h.s.ctx,
        &desk().info,
        &goal("put the report in the archive"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None }, "{out:?}");
    assert_eq!(drags(&h.s.fake), vec![((60.0, 32.0), (60.0, 92.0))]);
    assert_pointer_followed(&h, (60.0, 32.0), (60.0, 92.0));
    assert!(
        !h.s.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::PressKeys { .. })),
        "the rest of the batch never ran: {:?}",
        h.s.fake.calls()
    );
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    assert!(approvals(&h).is_empty());
    let (first, second) = (llm.seen(0), llm.seen(1));
    let said = format!(
        "drag {} \"Report.pdf\" onto {} \"Archive\"",
        n_of(&first, "Report.pdf"),
        n_of(&first, "Archive")
    );
    assert!(second.contains(&said), "{second}");
    assert!(second.contains("where it landed"), "{second}");
    // The trace names both ends, so a run that went wrong can be read back.
    let acts = marks_named(&h.s.sink, "drive.action");
    assert_eq!(acts[0].attrs["do"], json!("drag"), "{:?}", acts[0].attrs);
    assert_eq!(acts[0].attrs["n"], json!(n_of(&first, "Report.pdf")));
    assert_eq!(acts[0].attrs["to"], json!(n_of(&first, "Archive")));
    assert!(!second.contains("failed"), "{second}");
    let lines = h.host.lines.lock().unwrap().clone();
    assert_eq!(lines[0].0, "Drag Report.pdf onto Archive", "{lines:?}");
}

/// A drop onto the Trash deletes: the risk category survives auto-approval.
#[tokio::test(start_paused = true)]
async fn a_drag_onto_the_trash_is_a_delete() {
    let llm = ScriptLlm::new(vec![drag_turn("Report.pdf", "Trash", &[])]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake.add_window(desk());
    drive(
        &h.s.ctx,
        &desk().info,
        &goal("throw the report away"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(approvals(&h), ["delete"]);
    assert_eq!(drags(&h.s.fake).len(), 1);
}

/// A password field is never dragged, nor anything dropped on one.
#[tokio::test(start_paused = true)]
async fn a_password_field_is_never_dragged() {
    let llm = ScriptLlm::new(vec![
        drag_turn("Password", "Archive", &[]),
        drag_turn("Report.pdf", "Password", &[]),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(desk());
    drive(
        &h.s.ctx,
        &desk().info,
        &goal("move the password"),
        h.host.as_ref(),
    )
    .await;
    assert!(drags(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    for turn in [1, 2] {
        let seen = llm.seen(turn);
        assert!(seen.contains("failed"), "{seen}");
        assert!(seen.contains("password"), "{seen}");
    }
}

/// An app that takes no drag in the background refuses it: the action fails and the model hears
/// why. The screen is never borrowed, and nothing is clicked or dragged instead.
#[tokio::test(start_paused = true)]
async fn a_drag_refused_in_the_background_fails_without_foreground() {
    let llm = ScriptLlm::new(vec![
        drag_turn("Report.pdf", "Archive", &[]),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(desk());
    h.s.fake.needs_foreground("drag");
    drive(
        &h.s.ctx,
        &desk().info,
        &goal("put the report in the archive"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(drags(&h.s.fake).len(), 1, "{:?}", h.s.fake.calls());
    // Nothing moved, so the pointer never left the report.
    assert_eq!(pointer_path(&h), [(60.0, 32.0)]);
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    assert!(
        !h.s.fake.calls().iter().any(|c| matches!(
            c,
            DriverCall::SetForegroundAllowed { allowed: true, .. } | DriverCall::ClickPoint { .. }
        )),
        "{:?}",
        h.s.fake.calls()
    );
    assert!(!h.s.fake.foreground_allowed(&h.s.ctx.session));
    let second = llm.seen(1);
    assert!(second.contains("in the background"), "{second}");
    assert!(second.contains("failed"), "{second}");
}

/// A drag the locked screen refuses ends the run, like any action.
#[tokio::test(start_paused = true)]
async fn a_drag_a_locked_screen_refuses_ends_the_run() {
    let llm = ScriptLlm::new(vec![
        drag_turn("Report.pdf", "Archive", &[]),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(desk());
    h.s.fake.fail_on("drag", DriverError::ScreenLocked);
    let out = drive(
        &h.s.ctx,
        &desk().info,
        &goal("put the report in the archive"),
        h.host.as_ref(),
    )
    .await;
    match &out.end {
        DriveEnd::Ended(StepOutcome::Blocked(text)) => assert!(text.contains("locked"), "{text}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(llm.requests().len(), 1);
}

/// What has no number is dragged by its spots in the turn's picture: from one point on screen to
/// another, through the same step as a drag by numbers.
#[tokio::test(start_paused = true)]
async fn a_drag_by_spots_goes_between_the_points_the_picture_shows() {
    let llm = ScriptLlm::new(vec![
        says(turn("Looking", vec![act(json!({"do": "look"}))], false)),
        says(turn(
            "Moving it",
            vec![act(
                json!({"do": "drag", "at": [60, 32], "to_at": [60, 92]}),
            )],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let mut h = harness(PilotConfig::default(), llm.clone(), vec![]);
    {
        let ctx = Arc::get_mut(&mut h.s.ctx).unwrap();
        ctx.llm = Some(llm_router(llm.clone(), llm.clone(), true));
    }
    *h.menus.screen.lock().unwrap() = Some(grey_png(800, 600));
    h.s.fake.add_window(desk());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, FILES)
        .unwrap();
    drive(
        &h.s.ctx,
        &desk().info,
        &goal("put the report in the archive"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(drags(&h.s.fake), vec![((60.0, 32.0), (60.0, 92.0))]);
    let third = llm.seen(2);
    assert!(!third.contains("failed"), "{third}");
    let acts = marks_named(&h.s.sink, "drive.action");
    let drag = acts
        .iter()
        .find(|a| a.attrs["do"] == json!("drag"))
        .unwrap();
    assert_eq!(drag.attrs["at"], json!([60.0, 32.0]), "{:?}", drag.attrs);
    assert_eq!(drag.attrs["to_at"], json!([60.0, 92.0]), "{:?}", drag.attrs);
}

/// What an app draws itself moves only under a real pointer: with the person's mouse lent, a drag by spots goes in front, once, and the mouse goes back.
#[tokio::test(start_paused = true)]
async fn a_drag_by_spots_goes_with_the_persons_mouse_once_it_is_lent() {
    let drag = json!({"do": "drag", "at": [60, 92], "to_at": [60, 32]});
    let llm = ScriptLlm::new(vec![
        look(),
        says(turn("Moving it", vec![act(drag)], false)),
        says(turn("Moved", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    h.host
        .lent_before
        .store(true, std::sync::atomic::Ordering::SeqCst);
    // As long as a real drag takes.
    h.s.fake.set_latency_for("drag", Duration::from_secs(1));
    let asked = goal("put it first");
    drive(&h.s.ctx, &mail_win(), &asked, h.host.as_ref()).await;
    assert_pointer_followed(&h, (60.0, 92.0), (60.0, 32.0));
    let calls = h.s.fake.calls();
    let front: Vec<_> = calls
        .iter()
        .filter_map(|c| match c {
            DriverCall::SetForegroundAllowed { allowed, .. } => Some(Some(*allowed)),
            DriverCall::Drag { .. } => Some(None),
            _ => None,
        })
        .collect();
    assert_eq!(front, [Some(true), None, Some(false)]);
    let seen = llm.seen(2);
    assert!(seen.contains("dragged with the person's mouse"), "{seen}");
}

/// Both planners are offered a drag by numbers and a drag by spots, each with exactly the fields
/// it takes, and both prompts show it. Its fields are its own, so the flat object the compatible
/// providers get keeps their types.
#[test]
fn both_planners_can_drag() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT, drive_schema};
    let local: serde_json::Value =
        serde_json::from_str(include_str!("../src/prompts/drive-local.json")).unwrap();
    let required = |kind: &serde_json::Value| {
        let mut r: Vec<String> = kind["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        r.sort_unstable();
        r
    };
    // The cloud schema drags by numbers only: a spot drag took the union to 16 kinds, a grammar
    // too large for the Claude models to compile (`schema_live`). Local models keep both.
    for (schema, kinds_of_drag) in [(drive_schema(), 1), (local, 2)] {
        let kinds = schema["properties"]["actions"]["items"]["anyOf"]
            .as_array()
            .unwrap();
        let drags: Vec<&serde_json::Value> = kinds
            .iter()
            .filter(|k| k["properties"]["do"]["enum"] == json!(["drag"]))
            .collect();
        assert_eq!(drags.len(), kinds_of_drag, "{schema}");
        let by_n = drags
            .iter()
            .find(|k| k["properties"].get("to").is_some())
            .unwrap();
        assert_eq!(required(by_n), ["do", "n", "to"], "{by_n}");
        assert_eq!(by_n["properties"]["n"]["type"], "integer");
        assert_eq!(by_n["properties"]["to"]["type"], "integer");
        let spot = json!({"type": "array", "items": {"type": "number"}});
        if let Some(by_spot) = drags
            .iter()
            .find(|k| k["properties"].get("to_at").is_some())
        {
            assert_eq!(required(by_spot), ["at", "do", "to_at"], "{by_spot}");
            assert_eq!(by_spot["properties"]["at"], spot);
            assert_eq!(by_spot["properties"]["to_at"], spot);
        }
        for kind in kinds {
            if kind["properties"]["do"]["enum"] != json!(["drag"]) {
                assert!(kind["properties"].get("to").is_none(), "{kind}");
                assert!(kind["properties"].get("to_at").is_none(), "{kind}");
            }
            if let Some(at) = kind["properties"].get("at") {
                assert_eq!(*at, spot, "{kind}");
            }
        }
    }
    assert!(
        DRIVE_PROMPT.contains(r#"{"do": "drag", "n": 4, "to": 9}"#),
        "{DRIVE_PROMPT}"
    );
    assert!(!DRIVE_PROMPT.contains(r#""to_at""#), "{DRIVE_PROMPT}");
    assert!(
        LOCAL_DRIVE_PROMPT.contains(r#"{"do":"drag","n":4,"to":9}"#),
        "{LOCAL_DRIVE_PROMPT}"
    );
}

/// "Choose the report and the budget": a cmd-click adds an item to the selection and a
/// shift-click extends it, each the driver's own press with the key held. Neither ends the batch.
#[tokio::test(start_paused = true)]
async fn cmd_and_shift_clicks_reach_the_driver_with_their_key() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Choosing both",
                vec![
                    act(json!({"do": "click", "how": "cmd", "n": n_of(seen, "Report.pdf")})),
                    act(json!({"do": "click", "how": "shift", "n": n_of(seen, "Budget.xlsx")})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(desk());
    drive(
        &h.s.ctx,
        &desk().info,
        &goal("choose the report and the budget"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        presses(&h.s.fake),
        vec![("m:0".into(), Press::Cmd), ("m:1".into(), Press::Shift)]
    );
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    let (first, second) = (llm.seen(0), llm.seen(1));
    for said in [
        format!("cmd-click {} \"Report.pdf\"", n_of(&first, "Report.pdf")),
        format!(
            "shift-click {} \"Budget.xlsx\"",
            n_of(&first, "Budget.xlsx")
        ),
    ] {
        assert!(second.contains(&said), "{said}: {second}");
    }
    assert!(!second.contains("failed"), "{second}");
}

/// A cmd- or shift-click macOS can't take in the background is a failed action the model hears
/// about, never a retry in front and never a plain click instead.
#[tokio::test(start_paused = true)]
async fn a_modifier_click_refused_in_the_background_fails_without_foreground() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Adding the budget",
                vec![act(
                    json!({"do": "click", "how": "cmd", "n": n_of(seen, "Budget.xlsx")}),
                )],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(desk());
    h.s.fake.needs_foreground("press_as");
    drive(
        &h.s.ctx,
        &desk().info,
        &goal("add the budget to the selection"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(presses(&h.s.fake).len(), 1, "{:?}", h.s.fake.calls());
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    assert!(
        !h.s.fake.calls().iter().any(|c| matches!(
            c,
            DriverCall::SetForegroundAllowed { allowed: true, .. } | DriverCall::ClickPoint { .. }
        )),
        "{:?}",
        h.s.fake.calls()
    );
    let second = llm.seen(1);
    assert!(second.contains("in the background"), "{second}");
    assert!(second.contains("failed"), "{second}");
}

/// A drag with neither pair of ends is guided to the forms it takes, and drags nothing.
#[tokio::test(start_paused = true)]
async fn a_drag_without_both_ends_is_guided() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Moving it",
                vec![act(json!({"do": "drag", "n": n_of(seen, "Report.pdf")}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(desk());
    drive(
        &h.s.ctx,
        &desk().info,
        &goal("put the report in the archive"),
        h.host.as_ref(),
    )
    .await;
    assert!(drags(&h.s.fake).is_empty(), "{:?}", h.s.fake.calls());
    let second = llm.seen(1);
    assert!(second.contains("a drag takes n and to"), "{second}");
    assert!(
        !second.contains("to_at"),
        "the cloud schema has no spot drag: {second}"
    );
}

/// A long job ends saying what is done, what is left and what the person must decide. Live
/// 2026-12-19: finishing Google Analytics' open tasks ended on a question cut at 200 characters,
/// mid-sentence, before it said what it needed. The question reaches the person whole.
#[tokio::test(start_paused = true)]
async fn a_long_jobs_closing_question_reaches_the_person_whole() {
    let question = "Done: data collection is set up (the web stream is receiving traffic) and the \
        accounts are connected. Left: Create audiences and the ad-targeting task are locked until \
        the property has more data; linking Google Ads needs an Ads account, and the first-party \
        data tasks need consent settings only you can choose. Should I turn on Google signals and \
        set the data retention to 14 months, or leave those as they are?";
    assert!(question.chars().count() > 400);
    let mut asks = turn("Need your decision", vec![], false);
    asks["ask"] = json!(question);
    let llm = ScriptLlm::new(vec![says(asks.clone()), says(asks)]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("finish the open setup tasks"),
        h.host.as_ref(),
    )
    .await;
    let one: String = question.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(out.end, DriveEnd::Asked(one));
}

/// The same for a long job's closing answer: what it found, whole.
#[tokio::test(start_paused = true)]
async fn a_long_jobs_closing_answer_reaches_the_person_whole() {
    let summary = "All six task groups are checked. Get started: data collection is set up, the \
        web stream receives traffic. Connect your accounts: complete. Enhance your reporting: \
        Create audiences is locked until the property has more data. Optimize your advertising: \
        linking Google Ads needs an Ads account. Add first-party data: four tasks need consent \
        choices only you can make. Fix data issues: none detected.";
    assert!(summary.chars().count() > 300);
    let llm = ScriptLlm::new(vec![says(answer_turn(summary))]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"every group was read"}"#]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("what's left in the open setup tasks?"),
        h.host.as_ref(),
    )
    .await;
    let one: String = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(out.end, DriveEnd::Done { answer: Some(one) });
}

/// The trace shows how far a long job's checklist got, turn by turn: how many parts are done,
/// left and blocked. Never the checklist's words.
#[tokio::test(start_paused = true)]
async fn the_trace_counts_the_checklist_but_never_its_words() {
    let llm = ScriptLlm::new(vec![
        Box::new(|_: &str| {
            let mut t = turn("Checking", vec![act(json!({"do": "wait"}))], false);
            t["checklist"] = json!(
                "[x] secret alpha\n[>] secret beta\n[ ] secret gamma\n[!] secret delta: needs you"
            );
            t.to_string()
        }),
        says(turn("Checking", vec![act(json!({"do": "wait"}))], false)),
        says(answer_turn("Three of four are done.")),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"read"}"#]);
    let h = cloud_harness(llm.clone());
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("finish the setup list"),
        h.host.as_ref(),
    )
    .await;
    let turns = marks_named(&h.s.sink, "drive.turn");
    let first = &turns[0].attrs["checklist"];
    assert_eq!(
        *first,
        json!({"done": 1, "left": 2, "blocked": 1}),
        "{turns:?}"
    );
    // A turn that leaves the checklist as it was still shows where it stands.
    assert_eq!(turns[1].attrs["checklist"], *first, "{turns:?}");
    assert!(!format!("{turns:?}").contains("secret"), "{turns:?}");
}

/// A quick turn whose checklist checked off `done` parts out of `parts`, with one step that
/// changes nothing on its own.
fn listing(done: usize, parts: usize, step: &str) -> Turn {
    let list: Vec<String> = (0..parts)
        .map(|i| format!("{} part {i}", if i < done { "[x]" } else { "[ ]" }))
        .collect();
    let mut t = turn("Working", vec![act(json!({"do": step}))], false);
    t["checklist"] = json!(list.join("\n"));
    says(t)
}

/// Live 2026-12-19: the quick model wrote a five-part checklist, cut it to one part on its next
/// turn, ticked that off, then clicked the same section open six turns running. Parts that
/// vanish without being done or blocked mean it lost track: the reasoning model takes the next
/// turn, told so, with a picture.
#[tokio::test(start_paused = true)]
async fn a_checklist_that_loses_parts_hands_the_job_to_the_reasoning_model() {
    let llm = ScriptLlm::new(vec![
        listing(0, 5, "wait"),
        listing(0, 1, "look"),
        says(answer_turn("All five parts are checked.")),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"read"}"#]);
    let h = cloud_harness(llm.clone());
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("finish the setup list"),
        h.host.as_ref(),
    )
    .await;
    let models: Vec<String> = llm.requests().iter().map(|r| r.0.clone()).collect();
    assert_eq!(models[..2], [PLAN_MODEL, PLAN_MODEL], "{models:?}");
    assert_eq!(models[2], REASON_MODEL, "{models:?}");
    assert!(llm.seen(2).contains("dropped"), "{}", llm.seen(2));
}

/// Three quick turns in a row that finish or rule out no part of the checklist hand the job to
/// the reasoning model; a quick model that ticks a part off every turn keeps it.
#[tokio::test(start_paused = true)]
async fn a_checklist_that_stops_moving_hands_the_job_to_the_reasoning_model() {
    for (moving, reasoned_from) in [(false, Some(4)), (true, None)] {
        let turns: Vec<Turn> = (0..5)
            .map(|i| {
                let done = if moving { i } else { 1 };
                listing(done, 6, if i % 2 == 0 { "wait" } else { "look" })
            })
            .chain([done_with(
                &(0..6)
                    .map(|i| format!("[x] part {i}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                "Every part is checked.",
            )])
            .collect();
        let llm = ScriptLlm::new(turns);
        llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"read"}"#]);
        let h = cloud_harness(llm.clone());
        drive(
            &h.s.ctx,
            &notes_win(),
            &goal("finish the setup list"),
            h.host.as_ref(),
        )
        .await;
        let models: Vec<String> = llm.requests().iter().map(|r| r.0.clone()).collect();
        let first_reasoned = models.iter().position(|m| m == REASON_MODEL);
        assert_eq!(first_reasoned, reasoned_from, "{moving} {models:?}");
        if let Some(i) = first_reasoned {
            assert!(llm.seen(i).contains("no part"), "{}", llm.seen(i));
        }
    }
}

/// A turn that says done, with `list` as its checklist and `answer` as what it found.
fn done_with(list: &str, answer: &str) -> Turn {
    let mut t = answer_turn(answer);
    t["checklist"] = json!(list);
    says(t)
}

/// Live 2026-12-19: the agent did every Google Analytics task it could, marked the rest blocked
/// on the person, and said done. The audit rightly saw open tasks, rejected it three times, and
/// the run ended as failed. A done whose own checklist has parts blocked on the person is the job
/// handed back: it ends as a question to them, saying what it found, with no audit. (An agent
/// that never left its window looks elsewhere first, once.)
#[tokio::test(start_paused = true)]
async fn a_done_with_parts_blocked_on_the_person_hands_the_job_back() {
    let summary = "The web stream collects data and the accounts are connected. Audiences and the \
        ads link need you: an Ads account, and more data first.";
    let blocked = "[x] check data collection\n[!] audiences and ads: need the person";
    let llm = ScriptLlm::new(vec![
        listing(1, 2, "wait"),
        done_with(blocked, summary),
        done_with(blocked, summary),
    ]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("finish the open setup tasks"),
        h.host.as_ref(),
    )
    .await;
    let one: String = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(out.end, DriveEnd::Asked(one));
    assert!(llm.audits().is_empty(), "{:?}", llm.audits().len());
}

/// A done that hands parts to the person, from an agent that never left its window, is sent back
/// once to find what those parts need itself: other windows, the person's own browser (signed
/// in), their mail, notes and files, the web. A second hand-back stands.
/// Live 2026-12-19: asked to apply to something, the agent filled the fields it could read and
/// handed back the rest ("rest is yours"), never looking past the form for what they needed.
#[tokio::test(start_paused = true)]
async fn a_hand_back_from_an_agent_that_never_looked_elsewhere_is_sent_to_look_first() {
    let llm = ScriptLlm::new(vec![
        listing(1, 2, "wait"),
        done_with(
            "[x] fill the name\n[!] work history: needs the person",
            "Your name is in. The work history is yours to add.",
        ),
        done_with(
            "[x] fill the name\n[!] work history: found nowhere on this Mac",
            "Your name is in. I found no work history on this Mac to copy.",
        ),
    ]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("apply to the job with my details"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Asked("Your name is in. I found no work history on this Mac to copy.".into())
    );
    let told = llm.seen(2);
    assert!(told.contains("Before you hand"), "{told}");
    assert!(told.contains("own browser"), "{told}");
}

/// A done with parts still left on its own checklist is sent back once to do them; a second done
/// goes to the audit as before.
#[tokio::test(start_paused = true)]
async fn a_done_with_parts_left_on_its_checklist_is_sent_back_once() {
    let llm = ScriptLlm::new(vec![
        listing(0, 2, "wait"),
        done_with("[x] part one\n[ ] part two", "Part one is done."),
        done_with("[x] part one\n[x] part two", "Both parts are done."),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"both are done"}"#]);
    let h = cloud_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("finish the open setup tasks"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Both parts are done.".into())
        }
    );
    assert!(llm.seen(2).contains("1 part(s) left"), "{}", llm.seen(2));
}

// ---------------------------------------------------------------- the person's mouse

/// A harness whose host lends the person's mouse on every ask, in Mail, where presses by token
/// land but change nothing (an app that answers only the real pointer, like an Electron sidebar).
fn mouse_harness(llm: Arc<ScriptLlm>) -> Harness {
    let h = mouse_harness_on(llm);
    h.s.fake.pointer_only(MAIL);
    h
}

/// [`mouse_harness`] in a Mail whose presses land.
fn mouse_harness_on(llm: Arc<ScriptLlm>) -> Harness {
    let mut h = harness(PilotConfig::default(), llm.clone(), vec![]);
    Arc::get_mut(&mut h.s.ctx).unwrap().llm = Some(llm_router(llm.clone(), llm, true));
    *h.menus.screen.lock().unwrap() = Some(grey_png(800, 600));
    // The loop holds Mail, so it may look at it.
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, MAIL)
        .unwrap();
    h.s.fake.on_click(&token_of("Flag"), |s| {
        if let Some(flag) = s.elements.iter_mut().find(|e| e.label == "Flag") {
            flag.label = "Unflag".into();
        }
    });
    h.s.fake.on_click(&token_of("Reply"), |s| {
        s.info.title = "Writing a reply".into()
    });
    *h.host.mouse.lock().unwrap() = Some(h.s.fake.clone());
    h
}

/// The point clicks the loop made, and whether each went with the foreground allowed.
fn mouse_clicks(fake: &FakeDriver) -> Vec<(f64, f64, bool)> {
    let mut front = false;
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::SetForegroundAllowed { allowed, .. } => {
                front = allowed;
                None
            }
            DriverCall::ClickPoint { x, y, .. } => Some((x, y, front)),
            _ => None,
        })
        .collect()
}

fn mouse_asks(h: &Harness) -> usize {
    h.host.mouse_asks.load(std::sync::atomic::Ordering::SeqCst)
}

fn label_in_mail(fake: &FakeDriver, idx: u32) -> String {
    fake.snapshot_of(MAIL)
        .unwrap()
        .elements
        .into_iter()
        .find(|e| e.idx == idx)
        .map(|e| e.label)
        .unwrap_or_default()
}

fn click_flag(how: Option<&'static str>) -> Turn {
    Box::new(move |seen| {
        let n = n_of(seen, "Flag");
        let click = match how {
            Some(how) => act(json!({"do": "click", "n": n, "how": how})),
            None => act(json!({"do": "click", "n": n})),
        };
        turn("Flagging", vec![click], false).to_string()
    })
}

fn look() -> Turn {
    says(turn("Looking", vec![act(json!({"do": "look"}))], false))
}

/// Live 2026-12-19: in a chat app's sidebar, every press of a bot's row "changed nothing", and
/// the run went on as if each had opened; on Reddit an Upvote was pressed three times and the run
/// stopped as a loop. The person's mouse was never asked for. A press that changed nothing,
/// pressed again on a later turn, is the evidence that the background can't reach it: the loop
/// asks once for the mouse and, on the yes, clicks the control's centre with it.
#[tokio::test(start_paused = true)]
async fn a_press_that_changed_nothing_pressed_again_goes_by_the_persons_mouse() {
    let llm = ScriptLlm::new(vec![
        click_flag(None),
        click_flag(None),
        says(turn("Flagged", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    let out = drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    assert_eq!(mouse_asks(&h), 1);
    // Pressed once by token; the second time by the mouse, at the control's centre.
    assert_eq!(clicks(&h.s.fake), [token_of("Flag")]);
    let flag = frame_of("Flag");
    assert_eq!(
        mouse_clicks(&h.s.fake),
        [(flag.x + flag.w / 2., flag.y + flag.h / 2., true)]
    );
    assert_eq!(label_in_mail(&h.s.fake, 3), "Unflag");
}

/// The model sees in the picture that its click did nothing and asks for the mouse itself
/// ("how": "mouse"): asked once, clicked at the control's centre, never pressed by token first.
/// After the yes, the next plain click in that window goes by the mouse too, with no second ask.
#[tokio::test(start_paused = true)]
async fn a_click_the_model_sends_by_the_mouse_asks_once_and_the_window_keeps_it() {
    let llm = ScriptLlm::new(vec![
        look(),
        click_flag(Some("mouse")),
        click_reply(),
        says(turn("Replying", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("flag it and reply"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    assert_eq!(mouse_asks(&h), 1);
    assert!(clicks(&h.s.fake).is_empty(), "{:?}", clicks(&h.s.fake));
    let fronts: Vec<_> = mouse_clicks(&h.s.fake);
    assert_eq!(fronts.len(), 2, "{fronts:?}");
    assert!(fronts.iter().all(|c| c.2), "{fronts:?}");
    assert_eq!(label_in_mail(&h.s.fake, 3), "Unflag");
    assert_eq!(
        h.s.fake.snapshot_of(MAIL).unwrap().info.title,
        "Writing a reply"
    );
}

/// A model reading text alone can't know a click did nothing: its "mouse" is a plain press, and
/// nobody is asked.
#[tokio::test(start_paused = true)]
async fn a_mouse_click_planned_without_a_picture_is_a_plain_press() {
    let llm = ScriptLlm::new(vec![
        click_flag(Some("mouse")),
        says(turn("Flagged", vec![], true)),
    ]);
    let h = mouse_harness_on(llm.clone());
    let out = drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    assert_eq!(mouse_asks(&h), 0);
    assert_eq!(clicks(&h.s.fake), [token_of("Flag")]);
    assert!(mouse_clicks(&h.s.fake).is_empty());
}

/// Nobody lends the mouse (a no, or nobody to ask): the click fails saying so, and a second ask
/// in the same window is never made in that goal.
#[tokio::test(start_paused = true)]
async fn a_mouse_the_person_keeps_is_asked_for_once() {
    let llm = ScriptLlm::new(vec![
        look(),
        click_flag(Some("mouse")),
        click_flag(Some("mouse")),
        says(turn("Stopping", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    *h.host.mouse.lock().unwrap() = None;
    drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
    assert_eq!(mouse_asks(&h), 1);
    assert!(mouse_clicks(&h.s.fake).is_empty());
    let next = llm.seen(2);
    assert!(next.contains("kept their mouse"), "{next}");
}

/// Live 2026-12-19: a page's time field took nothing in the background and the person kept
/// their mouse. The agent then asked them to fill it, the question was held once more ("try a
/// safe step"), and four more turns went to ways the background can't reach. Once the person
/// has kept their mouse in a goal, the agent's question goes out as asked.
#[tokio::test(start_paused = true)]
async fn a_question_after_the_person_kept_their_mouse_goes_out_at_once() {
    let q = "Could you click Flag for me?";
    let llm = ScriptLlm::new(vec![look(), click_flag(Some("mouse")), asks(q)]);
    let h = mouse_harness(llm.clone());
    *h.host.mouse.lock().unwrap() = None;
    let out = drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
    assert_eq!(out.end, DriveEnd::Asked(q.into()), "{out:?}");
    assert_eq!(mouse_asks(&h), 1);
    assert_eq!(llm.requests().len(), 3);
}

/// Live 2026-12-19: after the person kept their mouse, each background click at a spot was
/// answered "if nothing changed, click the spot again with the mouse", which can't go, and the
/// same spot was clicked four times over. With the mouse kept, the answer says the background
/// can't reach a spot that showed no change, and to go another way or ask.
#[tokio::test(start_paused = true)]
async fn a_spot_clicked_after_the_person_kept_their_mouse_is_not_sent_to_the_mouse() {
    let spot: Turn = says(turn(
        "Clicking the field",
        vec![act(json!({"do": "click", "at": [20, 20]}))],
        false,
    ));
    let llm = ScriptLlm::new(vec![
        look(),
        click_flag(Some("mouse")),
        look(),
        spot,
        says(turn("Stopping", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    *h.host.mouse.lock().unwrap() = None;
    drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
    assert_eq!(mouse_asks(&h), 1);
    let after = llm.seen(4);
    assert!(after.contains("in the background"), "{after}");
    assert!(!after.contains("again with mouse_click"), "{after}");
    assert!(after.contains("kept their mouse"), "{after}");
}

/// Three spots of a board, planned as one batch.
fn three_spots() -> Turn {
    says(turn(
        "Filling the board",
        vec![
            act(json!({"do": "click", "at": [20, 20]})),
            act(json!({"do": "click", "at": [60, 20]})),
            act(json!({"do": "click", "at": [100, 20]})),
        ],
        false,
    ))
}

/// Live 2026-12-20: 48 spots of a board were clicked in the background of a page that takes only
/// a real mouse. None landed, and the whole board was worked out a second time (45 s) to click
/// it again. The first spot of a batch is checked in the window's pixels: when nothing near it
/// changed, the mouse is asked for there and then, and the batch goes on with it.
#[tokio::test(start_paused = true)]
async fn a_board_the_background_cant_reach_goes_to_the_mouse_after_one_click() {
    let llm = ScriptLlm::new(vec![
        look(),
        three_spots(),
        says(turn("Filled", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("finish the board"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None }, "{out:?}");
    assert_eq!(mouse_asks(&h), 1);
    let clicks = mouse_clicks(&h.s.fake);
    let (front, background): (Vec<(f64, f64, bool)>, Vec<_>) =
        clicks.iter().copied().partition(|c| c.2);
    assert_eq!(background.len(), 1, "{clicks:?}");
    assert_eq!(front.len(), 3, "{clicks:?}");
    assert_eq!(
        (front[0].0, front[0].1),
        (background[0].0, background[0].1),
        "the spot that did not land goes again"
    );
    assert_eq!(llm.requests().len(), 3, "planned once");
}

/// The person keeps their mouse: the rest of the batch would go to spots the background can't
/// reach, so it stops, and the next turn is told.
#[tokio::test(start_paused = true)]
async fn a_board_the_background_cant_reach_stops_when_the_mouse_is_kept() {
    let llm = ScriptLlm::new(vec![
        look(),
        three_spots(),
        says(turn("Stopping", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    *h.host.mouse.lock().unwrap() = None;
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("finish the board"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(mouse_asks(&h), 1);
    assert_eq!(mouse_clicks(&h.s.fake).len(), 1);
    let next = llm.seen(2);
    assert!(next.contains("kept their mouse"), "{next}");
    assert!(!next.contains("again with mouse_click"), "{next}");
}

/// Replan from the menu or opened item before acting on the old picture again.
#[tokio::test(start_paused = true)]
async fn special_picture_clicks_keep_their_gesture_and_end_the_batch() {
    // Exercise background delivery and a mouse already lent by the user.
    for (verb, press, lent) in [
        ("right_click", Press::Right, false),
        ("double_click", Press::Double, true),
    ] {
        let llm = ScriptLlm::new(vec![
            look(),
            says(turn(
                "Opening",
                vec![
                    act(json!({"do": verb, "at": [20, 20]})),
                    act(json!({"do": "click", "at": [40, 40]})),
                ],
                false,
            )),
            says(answer_turn("Checked.")),
        ]);
        let h = mouse_harness(llm.clone());
        h.host
            .lent_before
            .store(lent, std::sync::atomic::Ordering::SeqCst);
        drive(&h.s.ctx, &mail_win(), &goal("inspect it"), h.host.as_ref()).await;
        // The second target belonged to the view before the gesture.
        let clicks = mouse_clicks(&h.s.fake);
        assert_eq!(clicks.len(), 1);
        assert_eq!(clicks[0].2, lent);
        assert_eq!(pointer_path(&h), [(clicks[0].0, clicks[0].1)]);
        assert!(h.s.fake.calls().iter().any(|call| matches!(
            call,
            DriverCall::ClickPoint { press: Some(p), .. } if *p == press
        )));
        assert_eq!(images_in(&llm.requests()[2].1).len(), 1);
    }
}

/// Missing focus and invalid click targets must lead back to the visible window.
#[tokio::test(start_paused = true)]
async fn missing_targets_offer_a_picture_before_borrowing_the_mouse() {
    // The failed action must never send input or ask for permission.
    for action in [
        json!({"do": "type", "text": "song"}),
        json!({"do": "mouse_click"}),
        json!({"do": "right_click", "n": 350}),
    ] {
        let llm = ScriptLlm::new(vec![
            says(turn("Finding", vec![act(action)], false)),
            click_flag(Some("mouse")),
            says(answer_turn("Checked.")),
        ]);
        let h = mouse_harness(llm.clone());
        let mut window = mail();
        // Both editable fields are present, neither is focused.
        for element in &mut window.elements {
            element.focused = false;
        }
        h.s.fake.add_window(window);
        drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
        assert!(typed(&h.s.fake).is_empty());
        assert_eq!(images_in(&llm.requests()[1].1).len(), 1);
        assert_eq!(mouse_asks(&h), 1);
        assert_eq!(label_in_mail(&h.s.fake, 3), "Unflag");
    }
}

/// A search shortcut that did nothing must never send text to the previous field.
#[tokio::test(start_paused = true)]
async fn a_quiet_shortcut_before_typing_shows_the_controls_instead() {
    let shortcut = || act(json!({"do": "key", "keys": "cmd+k"}));
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Searching",
            vec![shortcut(), act(json!({"do": "type", "text": "song"}))],
            false,
        )),
        says(turn("Searching again", vec![shortcut()], false)),
        click_flag(None),
        says(answer_turn("Checked.")),
    ]);
    let h = mouse_harness_on(llm.clone());
    drive(&h.s.ctx, &mail_win(), &goal("find a song"), h.host.as_ref()).await;
    assert!(typed(&h.s.fake).is_empty());
    assert_eq!(images_in(&llm.requests()[1].1).len(), 1);
    assert!(llm.seen(1).contains("visible control"));
    assert_eq!(pressed(&h.s.fake), ["cmd+k"]);
    assert_eq!(clicks(&h.s.fake), [token_of("Flag")]);
}

/// One spot alone may be one that shows nothing (a click to deselect): the next turn is told
/// nothing changed there, and nobody is asked for their mouse yet.
#[tokio::test(start_paused = true)]
async fn one_spot_that_shows_nothing_is_the_next_turns_to_judge() {
    let llm = ScriptLlm::new(vec![
        look(),
        says(turn(
            "Clicking the spot",
            vec![act(json!({"do": "click", "at": [20, 20]}))],
            false,
        )),
        says(turn("Done", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
    assert_eq!(mouse_asks(&h), 0);
    assert_eq!(mouse_clicks(&h.s.fake).len(), 1);
    let next = llm.seen(2);
    assert!(next.contains("nothing near it changed"), "{next}");
    assert!(
        next.contains("click the spot again with mouse_click"),
        "{next}"
    );
}

/// Live 2026-12-20: 39 clicks with the person's mouse took 43 s, and half of each was a read of
/// the window the click before it had just made. In a batch the read that shows one click landed
/// is the read the next one is placed on.
#[tokio::test(start_paused = true)]
async fn a_batch_of_mouse_clicks_reads_the_window_once_a_click() {
    let llm = ScriptLlm::new(vec![
        look(),
        Box::new(|seen: &str| {
            let click = |label: &str| {
                let n = n_of(seen, label);
                act(json!({"do": "click", "n": n, "how": "mouse"}))
            };
            turn(
                "Flagging",
                vec![click("Flag"), click("Save"), click("Reply")],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = mouse_harness_on(llm.clone());
    h.s.fake.on_click(&token_of("Save"), |s| {
        if let Some(save) = s.elements.iter_mut().find(|e| e.label == "Save") {
            save.label = "Saved".into();
        }
    });
    drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
    let calls = h.s.fake.calls();
    let clicks: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, c)| matches!(c, DriverCall::ClickPoint { .. }))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(clicks.len(), 3, "{calls:?}");
    for pair in clicks.windows(2) {
        let reads = calls[pair[0]..pair[1]]
            .iter()
            .filter(|c| matches!(c, DriverCall::Snapshot { win, .. } if *win == MAIL))
            .count();
        assert_eq!(reads, 1, "{:?}", &calls[pair[0]..=pair[1]]);
    }
}

/// Live 2026-12-20: text typed into a web editor that draws its own words changed nothing the
/// read shows, and the quick model typed it twice more, blind. After text that shows nothing,
/// the next turn sees the window.
#[tokio::test(start_paused = true)]
async fn after_typing_that_shows_nothing_the_next_turn_sees_the_window() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Subject");
            turn(
                "Writing",
                vec![act(json!({"do": "type", "n": n, "text": " see you there"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = mouse_harness_on(llm.clone());
    h.s.fake.drops_text(MAIL);
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("add see you there"),
        h.host.as_ref(),
    )
    .await;
    let next = llm.seen(1);
    assert!(next.contains("nothing visibly changed"), "{next}");
    let pictured = llm.requests()[1]
        .1
        .messages
        .iter()
        .flat_map(|m| &m.parts)
        .any(|part| matches!(part, Part::ImagePng(_)));
    assert!(pictured, "the next turn has a picture");
}

/// The keys the loop pressed and the text it typed in front, one item a call, and whether each went with the foreground allowed.
fn keys_pressed(fake: &FakeDriver) -> Vec<(String, bool)> {
    let mut front = false;
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::SetForegroundAllowed { allowed, .. } => {
                front = allowed;
                None
            }
            DriverCall::PressKeys { keys, .. } => Some((keys, front)),
            DriverCall::TypeFrontText { text, .. } => Some((text, front)),
            _ => None,
        })
        .collect()
}

fn spot_then(next: serde_json::Value) -> Turn {
    says(turn(
        "Setting the time",
        vec![
            act(json!({"do": "click", "at": [20, 20], "how": "mouse"})),
            act(next),
        ],
        false,
    ))
}

/// Live 2026-12-19: with the person's mouse lent, a page's time field was clicked with it, and the digits pressed after it went in the background and were lost: the field takes only real keys.
/// Text typed with no number right after a click with the person's mouse goes to the window in front, in one call, under the same lend.
#[tokio::test(start_paused = true)]
async fn text_typed_after_a_click_with_the_persons_mouse_goes_in_front() {
    let llm = ScriptLlm::new(vec![
        look(),
        spot_then(json!({"do": "type", "text": "0730p"})),
        says(turn("Set", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("set the time to 7:30 PM"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(mouse_asks(&h), 1);
    assert_eq!(keys_pressed(&h.s.fake), [("0730p".to_string(), true)]);
    assert!(
        typed_texts(&h.s.fake).is_empty(),
        "{:?}",
        typed_texts(&h.s.fake)
    );
    let after = llm.seen(2);
    assert!(after.contains("in front"), "{after}");
}

/// A key pressed right after a click with the person's mouse goes in front too.
#[tokio::test(start_paused = true)]
async fn a_key_pressed_after_a_click_with_the_persons_mouse_goes_in_front() {
    let llm = ScriptLlm::new(vec![
        look(),
        spot_then(json!({"do": "key", "keys": "1"})),
        says(turn("Set", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("set the hour to 1"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(keys_pressed(&h.s.fake), [("1".to_string(), true)]);
}

/// A part of a field clicked by its number with the person's mouse takes text in front the same
/// way, named or not.
#[tokio::test(start_paused = true)]
async fn text_for_a_control_clicked_by_number_with_the_mouse_goes_in_front() {
    let llm = ScriptLlm::new(vec![
        look(),
        Box::new(|seen: &str| {
            let n = n_of(seen, "Flag");
            turn(
                "Setting the time",
                vec![
                    act(json!({"do": "click", "n": n, "how": "mouse"})),
                    act(json!({"do": "type", "n": n, "text": "1930"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Set", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("set the time"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(keys_pressed(&h.s.fake), [("1930".to_string(), true)]);
}

/// A text field clicked with the person's mouse still takes typing the usual way: it works in
/// the background, and what it took is read back.
#[tokio::test(start_paused = true)]
async fn a_text_field_clicked_with_the_mouse_still_takes_typing_the_usual_way() {
    let llm = ScriptLlm::new(vec![
        look(),
        Box::new(|seen: &str| {
            let n = n_of(seen, "Subject");
            let (x, y) = frame_of("Subject").center();
            turn(
                "Writing the subject",
                vec![
                    act(json!({"do": "click", "at": [x, y], "how": "mouse"})),
                    act(json!({"do": "type", "n": n, "text": "lunch"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Written", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("set the subject"),
        h.host.as_ref(),
    )
    .await;
    let after = llm.seen(2);
    assert!(
        keys_pressed(&h.s.fake).is_empty(),
        "{:?}",
        keys_pressed(&h.s.fake)
    );
    assert!(!typed_texts(&h.s.fake).is_empty(), "{after}");
    assert_eq!(typed_texts(&h.s.fake), ["lunch"]);
}

/// The click with the person's mouse showed no change (focusing a part of a field often shows
/// none) and ended its batch: a later turn's text for that control still goes in front, after a
/// look in between too.
#[tokio::test(start_paused = true)]
async fn text_on_the_turn_after_a_click_with_the_mouse_goes_in_front() {
    let llm = ScriptLlm::new(vec![
        look(),
        Box::new(|seen: &str| {
            let n = n_of(seen, "Save");
            turn(
                "Focusing",
                vec![act(json!({"do": "click", "n": n, "how": "mouse"}))],
                false,
            )
            .to_string()
        }),
        look(),
        Box::new(|seen: &str| {
            let n = n_of(seen, "Save");
            turn(
                "Typing",
                vec![act(json!({"do": "type", "n": n, "text": "1930"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Set", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("set the time"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(keys_pressed(&h.s.fake), [("1930".to_string(), true)]);
}

/// Capitals, punctuation and other scripts go in front exactly as written.
#[tokio::test(start_paused = true)]
async fn text_with_capitals_after_a_click_with_the_mouse_goes_in_front_as_written() {
    for text in ["Dana Ruiz", "Café #3?", "שלום"] {
        let llm = ScriptLlm::new(vec![
            look(),
            spot_then(json!({"do": "type", "text": text})),
            says(turn("Set", vec![], true)),
        ]);
        let h = mouse_harness(llm.clone());
        drive(
            &h.s.ctx,
            &mail_win(),
            &goal("write the name"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(keys_pressed(&h.s.fake), [(text.to_string(), true)]);
    }
}

/// A line break would press Return and U+F702 is the left arrow, which text never presses in front, and long text for a listed control would hold the person's screen: all go the usual way.
#[tokio::test(start_paused = true)]
async fn text_with_keys_or_long_text_after_a_click_with_the_mouse_goes_the_usual_way() {
    let long = "a".repeat(41);
    let (x, y) = frame_of("Flag").center();
    for (at, text) in [
        ([20.0, 20.0], "Dana\nRuiz"),
        ([20.0, 20.0], "Dana\u{f702}"),
        ([x, y], long.as_str()),
    ] {
        let llm = ScriptLlm::new(vec![
            look(),
            says(turn(
                "Writing the name",
                vec![
                    act(json!({"do": "click", "at": at, "how": "mouse"})),
                    act(json!({"do": "type", "text": text})),
                ],
                false,
            )),
            says(turn("Set", vec![], true)),
        ]);
        let h = mouse_harness(llm.clone());
        drive(
            &h.s.ctx,
            &mail_win(),
            &goal("write the name"),
            h.host.as_ref(),
        )
        .await;
        assert!(
            keys_pressed(&h.s.fake).iter().all(|(_, front)| !front),
            "{:?}",
            keys_pressed(&h.s.fake)
        );
    }
}

/// Breaks if a longer message for what the mouse focused is given up, or cut into pieces over several turns, when the app refuses it in the background.
/// Breaks too if, with nothing listed at the clicked spot, it goes to the field that had the focus before the click.
#[tokio::test(start_paused = true)]
async fn long_text_an_app_refuses_in_the_background_goes_in_front_in_the_same_step() {
    let text = "Please check the last run and tell me everything that changed in it.";
    let (x, y) = (650.0, 450.0);
    for listed in [true, false] {
        let llm = ScriptLlm::new(vec![
            look(),
            says(turn(
                "Writing the message",
                vec![
                    act(json!({"do": "click", "at": [x, y], "how": "mouse"})),
                    act(json!({"do": "type", "text": text})),
                ],
                false,
            )),
            says(turn("Written", vec![], true)),
        ]);
        let h = mouse_harness(llm.clone());
        if listed {
            // An editor that draws its own text: the read shows a plain group, not a text field.
            let mut mail = h.s.fake.snapshot_of(MAIL).unwrap();
            mail.elements
                .push(el(6, "AXGroup", "Composer", r(x - 20.0, y - 10.0)));
            h.s.fake.add_window(mail);
        }
        h.s.fake.needs_foreground("type_text");
        drive(
            &h.s.ctx,
            &mail_win(),
            &goal("write the message"),
            h.host.as_ref(),
        )
        .await;
        let pressed = keys_pressed(&h.s.fake);
        assert!(pressed.iter().all(|(_, front)| *front), "{pressed:?}");
        let written: String = pressed.iter().map(|(keys, _)| keys.as_str()).collect();
        assert_eq!(written, text, "typed once, whole");
        // The background is tried once, and only where it aims at the clicked spot.
        assert_eq!(typed_texts(&h.s.fake).len(), usize::from(listed));
        let after = llm.seen(2);
        assert!(
            after.contains("in front") && !after.contains("nothing was typed"),
            "{after}"
        );
    }
}

/// A search box that lists results as you type is no plain text field to read back.
/// Breaks if the agent is only told that the app refused, and not how the text gets there.
#[tokio::test(start_paused = true)]
async fn typing_refused_in_a_search_box_says_how_to_type_there() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Search threads");
            turn(
                "Searching",
                vec![act(json!({"do": "type", "n": n, "text": "SEC"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Stopping", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    let mut mail = h.s.fake.snapshot_of(MAIL).unwrap();
    mail.elements
        .push(el(6, "AXComboBox", "Search threads", r(650.0, 20.0)));
    h.s.fake.add_window(mail);
    h.s.fake.needs_foreground("type_text");
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("search the threads for SEC"),
        h.host.as_ref(),
    )
    .await;
    let after = llm.seen(1);
    assert!(
        after.contains("nothing was typed") && after.contains("mouse_click it"),
        "{after}"
    );
    assert!(keys_pressed(&h.s.fake).is_empty());
}

/// A call that failed may have typed a part of the text: it is not sent again, the next turn hears of it, and a "done" on top of it does not stand.
#[tokio::test(start_paused = true)]
async fn text_that_failed_in_front_is_never_sent_again() {
    let mut done = turn("Set", vec![], true);
    done["answer"] = json!("It is set.");
    let llm = ScriptLlm::new(vec![
        look(),
        spot_then(json!({"do": "type", "text": "0730p"})),
        says(done),
    ]);
    let h = mouse_harness(llm.clone());
    h.s.fake.fail_on(
        "type_front_text",
        DriverError::Protocol("the focus moved".into()),
    );
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("set the time"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(keys_pressed(&h.s.fake), [("0730p".to_string(), true)]);
    assert!(typed_texts(&h.s.fake).is_empty());
    let next = llm.seen(2);
    assert!(next.contains("the focus moved"), "{next}");
    assert!(matches!(out.end, DriveEnd::Stopped(_)), "{out:?}");
}

/// Select all goes in front with the typing after it, so the text replaces what the field held.
#[tokio::test(start_paused = true)]
async fn select_all_after_a_click_with_the_mouse_goes_in_front_with_the_typing() {
    let llm = ScriptLlm::new(vec![
        look(),
        says(turn(
            "Searching",
            vec![
                act(json!({"do": "click", "at": [20, 20], "how": "mouse"})),
                act(json!({"do": "key", "keys": "cmd+a"})),
                act(json!({"do": "type", "text": "night train"})),
            ],
            false,
        )),
        says(turn("Searched", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("find night train"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(
        keys_pressed(&h.s.fake),
        [
            ("cmd+a".to_string(), true),
            ("night train".to_string(), true)
        ]
    );
}

/// Return, Escape and other chords never go in front: they keep the commit rules of the background.
#[tokio::test(start_paused = true)]
async fn a_return_after_a_click_with_the_persons_mouse_stays_in_the_background() {
    let llm = ScriptLlm::new(vec![
        look(),
        spot_then(json!({"do": "key", "keys": "return"})),
        says(turn("Set", vec![], true)),
    ]);
    let h = mouse_harness(llm.clone());
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("press return"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        keys_pressed(&h.s.fake).iter().all(|(_, front)| !front),
        "{:?}",
        keys_pressed(&h.s.fake)
    );
}

/// The ask for the mouse says the keyboard goes with it, and so does the agent's prompt.
#[test]
fn the_mouse_ask_names_the_keyboard_too() {
    let ask = wingsuit_pilot::copy::borrow_pointer("Safari");
    assert!(ask.contains("mouse and keyboard"), "{ask}");
    let prompt = wingsuit_pilot::drive::DRIVE_PROMPT;
    assert!(
        prompt.contains("right after such a click go to what it focused, in front"),
        "{prompt}"
    );
}

/// A mouse lent earlier for this window (another goal, another agent) is used without asking.
#[tokio::test(start_paused = true)]
async fn a_mouse_lent_before_the_goal_is_used_without_asking() {
    let llm = ScriptLlm::new(vec![click_flag(None), says(turn("Flagged", vec![], true))]);
    let h = mouse_harness(llm.clone());
    h.host
        .lent_before
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let out = drive(&h.s.ctx, &mail_win(), &goal("flag it"), h.host.as_ref()).await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    assert_eq!(mouse_asks(&h), 0);
    assert!(clicks(&h.s.fake).is_empty());
    assert_eq!(label_in_mail(&h.s.fake, 3), "Unflag");
}

/// A press that changed nothing in its own window but changed another app's (live 2026-12-19:
/// seven links in a chat app each opened a tab in the browser) did something: the next turn reads
/// that it went elsewhere, and pressed again it never goes by the person's mouse.
#[tokio::test(start_paused = true)]
async fn a_press_that_opened_something_in_another_app_is_not_taken_for_one_that_did_nothing() {
    let llm = ScriptLlm::new(vec![
        click_flag(None),
        click_flag(None),
        says(turn("Opened", vec![], true)),
    ]);
    let h = mouse_harness_on(llm.clone());
    let fake = h.s.fake.clone();
    h.s.fake.on_click(&token_of("Flag"), move |_| {
        let mut notes = fake.snapshot_of(NOTES).unwrap().info;
        notes.title = format!("{} and one more", notes.title);
        fake.stale_window_row(notes);
    });
    let out = drive(&h.s.ctx, &mail_win(), &goal("open it"), h.host.as_ref()).await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    let next = llm.seen(1);
    assert!(next.contains("another app's window changed"), "{next}");
    assert!(!next.contains("without a visible change"), "{next}");
    assert_eq!(mouse_asks(&h), 0);
    assert!(mouse_clicks(&h.s.fake).is_empty());
}

/// A batch of presses that each changed nothing, pressed again on a later turn (live: seven
/// links in a row, three times over): the first one again asks for the mouse, and after the yes
/// every one goes by it.
#[tokio::test(start_paused = true)]
async fn a_batch_pressed_again_goes_by_the_mouse_after_one_ask() {
    let both = || -> Turn {
        Box::new(|seen| {
            let (flag, reply) = (n_of(seen, "Flag"), n_of(seen, "Reply"));
            turn(
                "Flagging and replying",
                vec![
                    act(json!({"do": "click", "n": flag})),
                    act(json!({"do": "click", "n": reply})),
                ],
                false,
            )
            .to_string()
        })
    };
    let llm = ScriptLlm::new(vec![both(), both(), says(turn("Done", vec![], true))]);
    let h = mouse_harness(llm.clone());
    let out = drive(
        &h.s.ctx,
        &mail_win(),
        &goal("flag it and reply"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
    assert_eq!(mouse_asks(&h), 1);
    assert_eq!(clicks(&h.s.fake), [token_of("Flag"), token_of("Reply")]);
    assert_eq!(mouse_clicks(&h.s.fake).len(), 2);
    assert_eq!(label_in_mail(&h.s.fake, 3), "Unflag");
    assert_eq!(
        h.s.fake.snapshot_of(MAIL).unwrap().info.title,
        "Writing a reply"
    );
}

/// What the agent read in a window it has left stays with it, and with the audit: a goal that
/// carries facts from one window into another is done from what was read there. Live
/// 2026-12-19: "fill in the order form document in TextEdit for the customer" read "Wants: 3
/// boxes" in customer.txt, went back to the form and typed "Quantity: 5", and the audit, seeing
/// only the form, called it done.
#[tokio::test(start_paused = true)]
async fn what_was_read_in_a_window_left_stays_with_the_agent_and_the_audit() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Reading the customer",
            vec![act(
                json!({"do": "open", "app": "Notes — \"customer.txt\""}),
            )],
            false,
        )),
        says(turn(
            "Back to the form",
            vec![act(json!({"do": "open", "app": "Notes — \"Notes\""}))],
            false,
        )),
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Filling",
                vec![act(json!({"do": "type", "n": n, "text": "Quantity: 3"}))],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":""}"#]);
    let h = cloud_harness(llm.clone());
    let mut customer = second_note("customer.txt");
    customer.elements[1].value = Some("Customer\nName: Dana Ruiz\nWants: 3 boxes".into());
    h.s.fake.add_window(customer);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("fill in the order in Notes for the customer"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    // In the customer window, the window it left is remembered.
    let there = llm.seen(1);
    let read = there.split("<read_before>").nth(1).unwrap_or_default();
    assert!(read.contains("Old note"), "{there}");
    // Back in the form: the customer's words, and not the window it is in again.
    let back = llm.seen(2);
    let read = back
        .split("<read_before>")
        .nth(1)
        .and_then(|r| r.split("</read_before>").next())
        .unwrap_or_else(|| panic!("no read_before in:\n{back}"));
    assert!(read.contains("customer.txt"), "{read}");
    assert!(read.contains("Wants: 3 boxes"), "{read}");
    assert!(!read.contains("Old note"), "{read}");
    let audit = text_of(&llm.audits()[0], 0);
    assert!(audit.contains("Wants: 3 boxes"), "{audit}");
    // Both prompts say what read_before is for.
    let verify = wingsuit_pilot::drive::VERIFY_PROMPT;
    assert!(
        verify.contains("read_before") && verify.contains("a different name, number or link"),
        "{verify}"
    );
    let prompt = wingsuit_pilot::drive::DRIVE_PROMPT;
    assert!(prompt.contains("- read_before:"), "{prompt}");
}

/// Clicking or typing into a document is never risky because of what the document says: a text
/// area's label can be its whole text. Live 2026-12-19: each type into an order form in TextEdit
/// counted down 3 s as "Paying", because "order" is a pay word.
#[tokio::test(start_paused = true)]
async fn typing_into_a_document_that_mentions_an_order_is_never_a_payment() {
    let form = "Order form. Send to: Customer name: Quantity:";
    let n_of_form = |seen: &str| {
        seen.lines()
            .find(|l| l.contains("Order form"))
            .and_then(|l| l.split('.').next())
            .and_then(|n| n.trim().parse::<u64>().ok())
            .unwrap_or_else(|| panic!("no form in:\n{seen}"))
    };
    let llm = ScriptLlm::new(vec![
        Box::new(move |seen: &str| {
            let n = n_of_form(seen);
            turn(
                "Filling",
                vec![
                    act(json!({"do": "click", "n": n})),
                    act(json!({"do": "type", "n": n, "text": "Quantity: 3"})),
                ],
                false,
            )
            .to_string()
        }),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let mut doc = notes();
    doc.elements[1].label = form.into();
    doc.elements[1].value = Some(form.into());
    h.s.fake.add_window(doc);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("fill in the quantity"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(typed_into(&h.s.fake), [NOTES], "{:?}", h.s.fake.calls());
    // Existing text makes the first write risky. The form itself mentions a payment.
    assert_eq!(approvals(&h), ["other"]);
}

/// Typed text goes in exactly as written. Live 2026-12-19: filling "Customer name:" and the
/// other lines of an order form, each type ended in a new line, and the form gained a blank
/// line after every field.
#[test]
fn typed_text_goes_in_exactly_as_written() {
    let prompt = wingsuit_pilot::drive::DRIVE_PROMPT;
    assert!(prompt.contains("exactly as written"), "{prompt}");
    assert!(prompt.contains("never at its end"), "{prompt}");
}

/// The browser a go opens is the model's choice, never one read from the request's words: a
/// request that says "Safari" gets Safari when the model names it, and the person's own browser
/// when it names none. (The prompt tells the model to name the browser the goal names on every
/// go of that goal.)
#[tokio::test(start_paused = true)]
async fn the_browser_a_go_opens_is_the_model_s_choice_whatever_the_words_say() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Looking it up",
            vec![act(json!({"do": "go", "url": PRICING, "app": null}))],
            false,
        )),
        says(turn(
            "Looking it up",
            vec![act(json!({"do": "go", "url": PRICING, "app": "Kite"}))],
            false,
        )),
        says(answer_turn("Open.")),
    ]);
    let h = go_harness(&llm, true, &pricing());
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("note their pricing in Notes, look it up in Safari"),
        h.host.as_ref(),
    )
    .await;
    use wingsuit_pilot::web::Browser;
    let kite = Browser {
        bundle_id: "com.example.Kite".into(),
        name: "Kite".into(),
    };
    assert_eq!(*h.host.went_in.lock().unwrap(), [None, Some(kite)]);
}

/// A page a go opened is given a moment to show its controls before the next turn reads it.
/// Live 2026-12-19: right after a go opened a form, the page was still loading; the quick model
/// saw no fields, typed into a number it made up ("1 is not in the list"), and the next turn
/// was spent waiting for the form.
#[tokio::test(start_paused = true)]
async fn a_page_a_go_opened_is_read_once_it_shows_its_controls() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Opening the pricing page",
            vec![act(json!({"do": "go", "url": PRICING}))],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(seen.contains("Pro plan"), "{seen}");
            answer_turn("Open.").to_string()
        }),
    ]);
    let mut loading = pricing();
    loading.elements.retain(|e| e.label != "Pro plan");
    let h = go_harness(&llm, true, &loading);
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    h.s.fake.on_read(loading.info.win, move |s| {
        let n = reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n >= 3 && !s.elements.iter().any(|e| e.label == "Pro plan") {
            let mut pro = el(2, "AXLink", "Pro plan", r(35., 190.));
            pro.path = "AXWindow/AXWebArea/AXLink".into();
            s.elements.push(pro);
        }
    });
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open the pricing page"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{out:?}");
}

/// A note with field lines, for filling in at the caret.
fn form_note(text: &str) -> WindowSnapshot {
    let mut snap = notes();
    snap.elements[1].value = Some(text.into());
    snap
}

/// The text a batch typed, in order.
fn typed_texts(fake: &FakeDriver) -> Vec<String> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::TypeText { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// Where a caret landed is told from the text as it is now, after what the batch typed before.
/// Live 2026-12-19: after filling "Page title:", the next caret put after "What the page
/// says…:" was told as "after "…runs the pag", before "e:"", read against the text the batch
/// began with.
#[tokio::test(start_paused = true)]
async fn a_caret_placed_after_typing_is_told_from_the_text_as_it_is_now() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Filling",
                vec![
                    act(json!({"do": "caret", "n": n, "text": "Name:", "caret": "after"})),
                    act(json!({"do": "type", "n": null, "text": " Dana Ruiz"})),
                    act(json!({"do": "caret", "n": n, "text": "City:", "caret": "after"})),
                ],
                false,
            )
            .to_string()
        }),
        says(answer_turn("Filled.")),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(form_note("Name:\nCity:\nQuantity:"));
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("fill in the form in Notes"),
        h.host.as_ref(),
    )
    .await;
    let seen = llm.seen(1);
    assert!(
        seen.contains(r#"the caret is now on L2 after "City:", at the line's end"#),
        "{seen}"
    );
}

/// Text typed at a caret that already sits before a line break never ends in a second one:
/// that would leave an empty line under the one being filled in. Live 2026-12-19: each fill of
/// an order form and of research notes ended in a new line, and every field gained a blank line.
#[tokio::test(start_paused = true)]
async fn typing_before_a_line_break_never_adds_an_empty_line() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Filling",
                vec![
                    act(json!({"do": "caret", "n": n, "text": "Name:", "caret": "after"})),
                    act(json!({"do": "type", "n": null, "text": " Dana Ruiz\n"})),
                    act(json!({"do": "caret", "n": n, "text": "Quantity:", "caret": "after"})),
                    act(json!({"do": "type", "n": null, "text": " 3\n"})),
                ],
                false,
            )
            .to_string()
        }),
        says(answer_turn("Filled.")),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(form_note("Name:\nCity:\nQuantity:"));
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("fill in the form in Notes"),
        h.host.as_ref(),
    )
    .await;
    // The last line has no break after it: there, a new line is the agent's to add.
    assert_eq!(typed_texts(&h.s.fake), [" Dana Ruiz", " 3\n"]);
    let value = h.s.fake.snapshot_of(NOTES).unwrap().elements[1]
        .value
        .clone();
    assert_eq!(
        value.as_deref(),
        Some("Name: Dana Ruiz\nCity:\nQuantity: 3\n")
    );
}

/// The 4B takes a fresh observation between placing the caret and typing.
#[tokio::test(start_paused = true)]
async fn compact_checks_the_newly_observed_caret_across_turns() {
    for model in ["qwen3.5:4b", "qwen3.5:2b-q4_K_M"] {
        for (form, result) in [
            ("Name:\nCity:", "Name: Dana\nCity:"),
            ("City:\nName:", "City:\nName: Dana\n"),
        ] {
            let write = || {
                says(
                    json!({"action_app":"Notes","action_kind":"edit_current_document",
            "actions":[{"do":"type","text":" Dana\n"}]}),
                )
            };
            let mut steps: Vec<Turn> = vec![
                Box::new(|seen| {
                    json!({"action_app":"Notes","actions":[
                        {"do":"caret_after","n":n_of(seen, "Note"),"text":"Name:"}
                    ]})
                    .to_string()
                }),
                write(),
                write(),
                says(answer_turn("Filled.")),
            ];
            if model == "qwen3.5:2b-q4_K_M" {
                steps.insert(0, work_here());
            }
            let h = local_preset_harness(ScriptLlm::new(steps), model);
            h.s.fake.add_window(form_note(form));
            let out = drive(
                &h.s.ctx,
                &notes_win(),
                &goal("Fill in my name"),
                h.host.as_ref(),
            )
            .await;
            assert_eq!(out.actions, 2);
            let snap = h.s.fake.snapshot_of(NOTES).unwrap();
            assert_eq!(snap.elements[1].value.as_deref(), Some(result));
        }
    }
}

/// A go's trace names the page it asked for, without its query or fragment (a token or a
/// search can ride there), and the browser it named: a page that never verified can be read
/// back. Live 2026-12-19: a go timed out after 12 s and nothing said which address it was.
#[tokio::test(start_paused = true)]
async fn the_trace_names_the_page_a_go_asked_for() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Looking it up",
            vec![act(
                json!({"do": "go", "url": "https://example.com/docs/start?q=secret#top", "app": "Safari"}),
            )],
            false,
        )),
        says(answer_turn("Open.")),
    ]);
    let h = go_harness(&llm, true, &pricing());
    let _ = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open their docs"),
        h.host.as_ref(),
    )
    .await;
    let acts = marks_named(&h.s.sink, "drive.action");
    assert_eq!(acts[0].attrs["do"], json!("go"), "{:?}", acts[0].attrs);
    assert_eq!(
        acts[0].attrs["url"],
        json!("https://example.com/docs/start"),
        "{:?}",
        acts[0].attrs
    );
    assert_eq!(acts[0].attrs["app"], json!("Safari"), "{:?}", acts[0].attrs);
}

/// A type the loop turned down before anything reached the app (no field had the focus) wrote
/// nothing: it is a failed step, never a write that may have landed in part, and a later
/// "done" after other work stands. Live 2026-12-19: a type with no number and no focused field
/// failed on turn 6 of a form; the agent went on with keys and the mouse, said done on turn 13,
/// and the run ended "I couldn't verify the last step" after 161 s.
#[tokio::test(start_paused = true)]
async fn a_type_turned_down_before_sending_never_blocks_a_later_done() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Typing",
            vec![act(json!({"do": "type", "n": null, "text": "19:30"}))],
            false,
        )),
        says(turn(
            "Next field",
            vec![act(json!({"do": "key", "keys": "tab"}))],
            false,
        )),
        says(turn("Done", vec![], true)),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let mut snap = notes();
    snap.elements
        .push(el(2, "AXTextField", "Subject", r(100.0, 10.0)));
    h.s.fake.add_window(snap);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("fill in the delivery time"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        llm.seen(1).contains("no text field has focus"),
        "{}",
        llm.seen(1)
    );
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
}

#[tokio::test(start_paused = true)]
async fn a_refused_type_followed_by_successful_keys_is_audited() {
    check_type_recovery("target_focus_unconfirmed", true).await;
}

#[tokio::test(start_paused = true)]
async fn an_unknown_type_error_still_leaves_a_possible_partial_write() {
    check_type_recovery("unknown_delivery", false).await;
}

async fn check_type_recovery(code: &str, refused: bool) {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen| {
            let n = n_of(seen, "Quantity");
            turn(
                "Entering quantity",
                vec![act(json!({"do": "type", "n": n, "text": "7"}))],
                false,
            )
            .to_string()
        }),
        says(turn(
            "Using the keyboard",
            vec![act(json!({"do": "key", "keys": "7"}))],
            false,
        )),
        says(answer_turn("Quantity set to 7.")),
    ]);
    llm.script_verdicts(&[r#"{"verdict":"achieved","reason":"The quantity is 7."}"#]);
    let h = cloud_harness(llm.clone());
    let mut sheet = notes();
    sheet.elements = vec![el(1, "AXTextField", "Quantity", r(120., 150.))];
    h.s.fake.add_window(sheet);
    h.s.fake
        .fail_on("type_text", DriverError::Protocol(code.into()));
    h.s.fake.on_keys(NOTES, "7", |s| {
        s.elements[0].value = Some("7".into());
        s.elements
            .push(el(2, "AXStaticText", "Total 42", r(120., 200.)));
    });
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Set the quantity to 7"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(typed_texts(&h.s.fake), ["7"]);
    assert_eq!(pressed(&h.s.fake), ["7"]);
    let audits = llm.audits();
    if !refused {
        assert!(audits.is_empty());
        assert!(matches!(out.end, DriveEnd::Stopped(_)), "{out:?}");
        return;
    }
    assert_eq!(audits.len(), 1, "{out:?}");
    let checked = text_of(&audits[0], 0);
    assert!(checked.contains("Total 42"), "{checked}");
    assert_eq!(
        marks_named(&h.s.sink, "drive.verify")[0].attrs["verdict"],
        "achieved"
    );
    assert_eq!(
        out.end,
        DriveEnd::Done {
            answer: Some("Quantity set to 7.".into())
        }
    );
}

/// A time field in parts is set part by part. Live 2026-12-19: filling a form's delivery time,
/// the agent stepped the minutes with about thirty arrow presses over eight turns. Each part
/// takes its number typed, in the background (`pages.rs` fills a date that way).
#[test]
fn a_time_field_in_parts_is_set_part_by_part() {
    let prompt = wingsuit_pilot::drive::DRIVE_PROMPT;
    assert!(
        prompt.contains("Set each part to its own value"),
        "{prompt}"
    );
    assert!(
        prompt.contains("never step a part with arrow keys"),
        "{prompt}"
    );
}

/// Text whose typing can't be read back stops its batch (nothing after it runs, never a second
/// type), and a model that sees the screen checks the field in the next picture instead of the
/// run ending. Live 2026-12-19: a form's time field took a background click and a type that
/// could not be read back, and the whole run ended "I couldn't verify the text".
#[tokio::test(start_paused = true)]
async fn text_that_cant_be_read_back_is_checked_in_the_next_picture() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let n = n_of(seen, "Note");
            turn(
                "Writing",
                vec![
                    act(json!({"do": "click", "n": n})),
                    act(json!({"do": "type", "n": n, "text": "19:30"})),
                    act(json!({"do": "key", "keys": "return"})),
                ],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            assert!(seen.contains("may have landed"), "{seen}");
            turn("Done", vec![], true).to_string()
        }),
        // Asked once more after a failed step, it says done again.
        says(turn("Done", vec![], true)),
    ]);
    llm.script_verdicts(&[
        r#"{"verdict":"achieved","reason":""}"#,
        r#"{"verdict":"achieved","reason":""}"#,
    ]);
    let mut h = cloud_harness(llm.clone());
    // The window may be captured, as the window an agent works in is.
    Arc::get_mut(&mut h.s.ctx).unwrap().cfg = Arc::new(PilotConfig {
        capture_only_leased: false,
        ..PilotConfig::default()
    });
    h.s.fake.fail_on("type_text", DriverError::Timeout);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("put 19:30 in the note"),
        h.host.as_ref(),
    )
    .await;
    let calls = h.s.fake.calls();
    let typed = calls
        .iter()
        .filter(|c| matches!(c, DriverCall::TypeText { .. }))
        .count();
    assert_eq!(typed, 1, "never typed twice: {calls:?}");
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, DriverCall::PressKeys { .. })),
        "the rest of the batch never ran: {calls:?}"
    );
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
}

fn placement_turn(actions: Vec<serde_json::Value>) -> Turn {
    let mut plan = turn("Organizing", actions, false);
    plan["placement"] = json!("ordered");
    says(plan)
}

const ADD_REPORT: &str = r#"{"requested":"","evidence":"Report selected","reason":"Adds the report","expects_reply":false,"decision":"proceed","item":"Report","destination":"Jobs"}"#;

#[tokio::test(start_paused = true)]
async fn the_review_can_veto_advancing_even_with_a_localized_shortcut() {
    let llm = ScriptLlm::new(vec![
        placement_turn(vec![act(json!({"do":"menu","path":["Jobs","Weiter"]}))]),
        placement_turn(vec![act(json!({"do":"key","keys":"cmd+n"}))]),
        placement_turn(vec![act(json!({"do":"menu","path":["Jobs","Weiter"]}))]),
    ]);
    let veto = r#"{"decision":"replan","reason":"This changes the current job."}"#;
    llm.reviews.lock().unwrap().extend([veto; 3]);
    let h = harness(
        PilotConfig::default(),
        llm.clone(),
        vec![menu(&["Jobs", "Weiter"], Some("cmd+n"))],
    );
    let result = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Setze den Bericht an die erste Stelle"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(result.end, DriveEnd::Stopped(_)));
    assert!(h.menus.pressed.lock().unwrap().is_empty());
    assert!(marks_named(&h.s.sink, "driver.action").is_empty());
    let reviews = llm.reviewed.lock().unwrap();
    assert_eq!(reviews.len(), 3);
    assert!(reviews[1].contains("Jobs > Weiter"));
}

#[tokio::test(start_paused = true)]
async fn navigation_can_use_next_when_the_current_item_stays_unchanged() {
    let llm = ScriptLlm::new(vec![
        placement_turn(vec![act(json!({"do":"menu","path":["Wizard","Next"]}))]),
        says(answer_turn("Ready.")),
        says(answer_turn("Ready.")),
    ]);
    llm.reviews.lock().unwrap().push_back(r#"{"decision":"proceed","requested":"","evidence":"Page one","reason":"Opens the destination picker","expects_reply":false,"item":"","destination":""}"#);
    let h = harness(
        PilotConfig::default(),
        llm,
        vec![menu(&["Wizard", "Next"], None)],
    );
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Place the report first"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(h.menus.pressed.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn adding_an_item_needs_a_destination_check_even_when_the_model_claims_success() {
    let llm = ScriptLlm::new(vec![
        placement_turn(vec![act(
            json!({"do":"menu","path":["Jobs","Add to queue"]}),
        )]),
        says(answer_turn("Added.")),
        says(answer_turn("Added.")),
    ]);
    llm.reviews.lock().unwrap().push_back(ADD_REPORT);
    llm.script_verdicts(&[
        r#"{"verdict":"achieved","reason":"Added to Jobs","item":"Report","destination":"Jobs"}"#,
    ]);
    let h = harness(
        PilotConfig::default(),
        llm.clone(),
        vec![menu(&["Jobs", "Add to queue"], None)],
    );
    let result = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Queue the report first"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(result.end, DriveEnd::Stopped(_)));
    assert_eq!(h.menus.pressed.lock().unwrap().len(), 1);
    assert!(!llm.audits().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_shortcut_cannot_repeat_a_menu_in_the_same_placement_batch() {
    let llm = ScriptLlm::new(vec![
        placement_turn(vec![
            act(json!({"do":"menu","path":["Jobs","Add to queue"]})),
            act(json!({"do":"key","keys":"cmd+j"})),
        ]),
        says(answer_turn("Stopped.")),
    ]);
    llm.reviews.lock().unwrap().push_back(ADD_REPORT);
    let h = harness(
        PilotConfig::default(),
        llm,
        vec![menu(&["Jobs", "Add to queue"], Some("cmd+j"))],
    );
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Queue the report first"),
        h.host.as_ref(),
    )
    .await;
    assert!(h.menus.pressed.lock().unwrap().is_empty());
    assert!(pressed(&h.s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_same_menu_can_place_two_items_but_a_shortcut_cannot_duplicate_one() {
    let add = || placement_turn(vec![act(json!({"do":"menu","path":["Jobs","Add"]}))]);
    let llm = ScriptLlm::new(vec![
        add(),
        add(),
        placement_turn(vec![act(json!({"do":"key","keys":"cmd+j"}))]),
        says(answer_turn("Done.")),
    ]);
    let second = r#"{"requested":"","evidence":"Summary selected","reason":"Adds the summary","expects_reply":false,"decision":"proceed","item":"Summary","destination":"Jobs"}"#;
    llm.reviews
        .lock()
        .unwrap()
        .extend([ADD_REPORT, second, ADD_REPORT]);
    let h = harness(
        PilotConfig::default(),
        llm.clone(),
        vec![menu(&["Jobs", "Add"], Some("cmd+j"))],
    );
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Place Report then Summary in Jobs"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(h.menus.pressed.lock().unwrap().len(), 2);
    assert!(pressed(&h.s.fake).is_empty());
    assert!(llm.reviewed.lock().unwrap()[2].contains("summary"));
}

#[tokio::test(start_paused = true)]
async fn a_question_about_a_destination_stays_read_only() {
    let mut plan = answer_turn("The print queue is empty.");
    plan["placement"] = json!("none");
    let llm = ScriptLlm::new(vec![says(plan)]);
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Is the print queue empty?"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.actions, 0);
    assert!(llm.reviewed.lock().unwrap().is_empty());
    assert!(llm.audits().is_empty());
    assert!(matches!(out.end, DriveEnd::Done { .. }));
}

#[tokio::test(start_paused = true)]
async fn a_direct_request_to_advance_still_works() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Advancing",
            vec![act(json!({"do":"menu","path":["Jobs","Next"]}))],
            false,
        )),
        says(turn("Done", vec![], true)),
        says(turn("Done", vec![], true)),
    ]);
    let h = harness(
        PilotConfig::default(),
        llm,
        vec![menu(&["Jobs", "Next"], Some("cmd+n"))],
    );
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Advance to the next job"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(h.menus.pressed.lock().unwrap().len(), 1);
}

/// One step toward an ordered placement, with what the planner wrote for `places`.
fn queueing(action: serde_json::Value, places: serde_json::Value, done: bool) -> Turn {
    let mut plan = turn("Queueing the report", vec![act(action)], done);
    plan["placement"] = json!("ordered");
    plan["places"] = places;
    says(plan)
}

/// A harness with every model in the cloud and a Notes window that may be captured.
fn placing_harness(llm: &Arc<ScriptLlm>, menus: Vec<MenuCommand>) -> Harness {
    let mut h = harness(PilotConfig::default(), llm.clone(), menus);
    Arc::get_mut(&mut h.s.ctx).unwrap().llm =
        Some(llm_router(llm.clone(), ScriptLlm::new(vec![]), true));
    *h.menus.screen.lock().unwrap() = Some(grey_png(800, 600));
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, NOTES)
        .unwrap();
    h
}

const REPORT_FIRST: &str = r#"{"verdict":"achieved","reason":"Report is first","item":"Report","destination":"Jobs","requested_position":"1","position":"1"}"#;

/// The cloud planner says on every turn whether its batch makes the change.
#[test]
fn the_cloud_schema_asks_whether_a_batch_makes_the_placement() {
    let schema = wingsuit_pilot::drive::drive_schema();
    assert_eq!(schema["properties"]["places"], json!({"type": "boolean"}));
    assert!(
        schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("places"))
    );
    assert!(wingsuit_pilot::drive::DRIVE_PROMPT.contains("\n- places: true when"));
}

#[tokio::test(start_paused = true)]
async fn a_step_that_only_prepares_a_placement_runs_without_a_review() {
    let llm = ScriptLlm::new(vec![
        queueing(
            json!({"do":"menu","path":["View","Jobs"]}),
            json!(false),
            false,
        ),
        says(answer_turn("Stopped.")),
        says(answer_turn("Stopped.")),
    ]);
    let h = harness(
        PilotConfig::default(),
        llm.clone(),
        vec![menu(&["View", "Jobs"], None)],
    );
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Queue the report first"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(h.menus.pressed.lock().unwrap().len(), 1);
    assert!(llm.reviewed.lock().unwrap().is_empty());
}

/// The planner's note says it queues the item while its action skips the current one.
/// The review judges the action alone, and only a plain `false` goes without it.
#[tokio::test(start_paused = true)]
async fn a_change_that_contradicts_its_note_is_vetoed_unless_it_plainly_prepares() {
    let next = || json!({"do":"menu","path":["Jobs","Next"]});
    for step in [
        queueing(next(), json!(true), false),
        queueing(next(), json!(null), false),
        queueing(next(), json!("false"), false),
        placement_turn(vec![act(next())]),
    ] {
        let llm = ScriptLlm::new(vec![step, says(answer_turn("Stopped."))]);
        llm.reviews
            .lock()
            .unwrap()
            .push_back(r#"{"decision":"replan","reason":"This changes the current job."}"#);
        let h = harness(
            PilotConfig::default(),
            llm.clone(),
            vec![menu(&["Jobs", "Next"], None)],
        );
        drive(
            &h.s.ctx,
            &notes_win(),
            &goal("Put the report after the current job"),
            h.host.as_ref(),
        )
        .await;
        assert!(h.menus.pressed.lock().unwrap().is_empty());
        let reviews = llm.reviewed.lock().unwrap();
        assert_eq!(reviews.len(), 1);
        assert!(reviews[0].contains("Jobs > Next"), "{}", reviews[0]);
        assert!(!reviews[0].contains("Queueing the report"));
        assert!(llm.seen(1).contains("This changes the current job"));
    }
}

/// A change said to finish the goal needs no turn to look at it first: the audit judges a fresh picture, whichever way the change was made and whether or not it showed at once.
#[tokio::test(start_paused = true)]
async fn a_placement_that_finishes_the_goal_goes_straight_to_its_audit() {
    for action in [
        json!({"do":"menu","path":["Jobs","Add to queue"]}),
        json!({"do":"click","at":[100,550]}),
        json!({"do":"mouse_click","at":[100,550]}),
    ] {
        let llm = ScriptLlm::new(vec![look(), queueing(action.clone(), json!(true), true)]);
        llm.reviews.lock().unwrap().push_back(ADD_REPORT);
        llm.script_verdicts(&[REPORT_FIRST]);
        let h = placing_harness(&llm, vec![menu(&["Jobs", "Add to queue"], None)]);
        *h.host.mouse.lock().unwrap() = Some(h.s.fake.clone());
        let out = drive(
            &h.s.ctx,
            &notes_win(),
            &goal("Queue the report first"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(out.end, DriveEnd::Done { answer: None }, "{action}");
        assert_eq!(llm.requests().len(), 2, "{action}");
        assert_eq!(llm.reviewed.lock().unwrap().len(), 1, "{action}");
        let audits = llm.audits();
        assert_eq!(audits.len(), 1, "{action}");
        assert!(!images(&audits[0]).is_empty(), "{action}");
        let made = h.menus.pressed.lock().unwrap().len() + mouse_clicks(&h.s.fake).len();
        assert_eq!(made, 1, "{action}");
    }
}

/// The planner has not seen what its last batch did, so an audit that can't tell gives it one look.
/// The change is refused there even when the planner says it only prepares.
#[tokio::test(start_paused = true)]
async fn an_unconfirmed_placement_is_inspected_once_and_never_repeated() {
    let add = json!({"do":"menu","path":["Jobs","Add to queue"]});
    let llm = ScriptLlm::new(vec![
        queueing(add.clone(), json!(true), true),
        queueing(add, json!(false), true),
        says(turn("Checked", vec![], true)),
    ]);
    llm.reviews.lock().unwrap().extend([ADD_REPORT; 2]);
    let h = placing_harness(&llm, vec![menu(&["Jobs", "Add to queue"], None)]);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Queue the report first"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        matches!(&out.end, DriveEnd::Stopped(why) if why.contains("couldn't confirm the item")),
        "{:?}",
        out.end
    );
    assert_eq!(h.menus.pressed.lock().unwrap().len(), 1);
    assert_eq!(llm.requests().len(), 3);
    assert_eq!(llm.audits().len(), 2);
    let told = llm.seen(1);
    assert!(told.contains("may have landed"), "{told}");
    assert!(told.contains("Never repeat the change"), "{told}");
    assert!(llm.seen(2).contains("already attempted"));
}

/// A change the screen shows did not take is made again: the review sees all of the destination without the item.
#[tokio::test(start_paused = true)]
async fn a_change_the_screen_shows_is_missing_is_made_again() {
    let add = json!({"do":"menu","path":["Jobs","Add to queue"]});
    let llm = ScriptLlm::new(vec![
        queueing(add.clone(), json!(true), true),
        queueing(add, json!(true), true),
    ]);
    const ADD_MISSING: &str = r#"{"requested":"","evidence":"Jobs is empty","reason":"Adds the report","expects_reply":false,"decision":"proceed","item":"Report","destination":"Jobs","moves":false,"missing":true}"#;
    llm.reviews
        .lock()
        .unwrap()
        .extend([ADD_REPORT, ADD_MISSING]);
    llm.script_verdicts(&[
        r#"{"verdict":"not_achieved","reason":"Report is not in Jobs","item":"Report","destination":"Jobs"}"#,
        REPORT_FIRST,
    ]);
    let h = placing_harness(&llm, vec![menu(&["Jobs", "Add to queue"], None)]);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Queue the report first"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(h.menus.pressed.lock().unwrap().len(), 2);
}

/// An app that only adds at the end takes two changes: the review knows the first one does not finish the goal, and moving the item it added is no repeat of it.
#[tokio::test(start_paused = true)]
async fn an_item_added_at_the_end_is_then_moved_to_its_position() {
    let (add, up) = (["Jobs", "Add to queue"], ["Jobs", "Move up"]);
    let llm = ScriptLlm::new(vec![
        queueing(json!({"do":"menu","path":add}), json!(true), false),
        queueing(json!({"do":"menu","path":up}), json!(true), true),
    ]);
    const MOVE_REPORT: &str = r#"{"requested":"","evidence":"Report is last","reason":"Moves the report","expects_reply":false,"decision":"proceed","item":"Report","destination":"Jobs","moves":true}"#;
    llm.reviews
        .lock()
        .unwrap()
        .extend([ADD_REPORT, MOVE_REPORT]);
    llm.script_verdicts(&[REPORT_FIRST]);
    let h = placing_harness(&llm, vec![menu(&add, None), menu(&up, None)]);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Queue the report first"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(h.menus.pressed.lock().unwrap().len(), 2);
    let reviews = llm.reviewed.lock().unwrap();
    assert!(
        reviews[0].contains(r#""finishes_goal":false"#),
        "{}",
        reviews[0]
    );
    assert!(
        reviews[1].contains(r#""finishes_goal":true"#),
        "{}",
        reviews[1]
    );
}

#[tokio::test(start_paused = true)]
async fn an_unconfirmed_placement_finishes_once_the_planner_has_seen_it() {
    let add = json!({"do":"menu","path":["Jobs","Add to queue"]});
    let llm = ScriptLlm::new(vec![
        queueing(add, json!(true), true),
        says(turn("Report is first", vec![], true)),
    ]);
    llm.reviews.lock().unwrap().push_back(ADD_REPORT);
    llm.script_verdicts(&["{}", REPORT_FIRST]);
    let h = placing_harness(&llm, vec![menu(&["Jobs", "Add to queue"], None)]);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("Queue the report first"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(h.menus.pressed.lock().unwrap().len(), 1);
    assert_eq!(llm.requests().len(), 2);
    assert_eq!(llm.audits().len(), 2);
}
