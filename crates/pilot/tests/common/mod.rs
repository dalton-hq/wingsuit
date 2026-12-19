//! Shared fixtures for the Task 35 tests (checks, stuck card, rollback, skills): a Mail-like
//! window, a picker scripted by the words it is asked about, a driver whose clicks report what
//! a real AXPress reports (`unverifiable`), and step and pilot harnesses.
//!
//! Every test runs on paused tokio time and touches no real app, mic or network.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;
use wingsuit_decide::{
    Answer, DecideError, FakeDecider, Question, Router, SystemOneRequest, SystemOneResponse,
};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_hands::{ActionOutcome, Driver, DriverError, Effect, ElementRef};
use wingsuit_llm::router::{LlmConfig, LlmRouter};
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, StopReason};
use wingsuit_pilot::agent::{AgentCtx, AgentInput};
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::pilot::{Pilot, PilotDeps, PilotHandle};
use wingsuit_pilot::skills::SkillStore;
use wingsuit_pilot::status::PilotStatus;
use wingsuit_pilot::ui::{RecordingUi, UiOut};
use wingsuit_pilot::vision::Ocr;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{BarState, CoreMsg, Mark};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, Span, Tracer};

// ---------------------------------------------------------------- fixture

pub fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

pub fn el(idx: u32, role: &str, label: &str, frame: Rect) -> Element {
    Element {
        selected: false,
        idx,
        token: format!("m:{idx}"),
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

pub fn r(x: f64, y: f64) -> Rect {
    Rect {
        x,
        y,
        w: 80.0,
        h: 24.0,
    }
}

pub const MAIL: WindowRef = WindowRef {
    pid: 1,
    window_id: 2,
};

pub const VAULT: WindowRef = WindowRef {
    pid: 7,
    window_id: 70,
};

pub fn info(win: WindowRef, app: &str, bundle: &str, title: &str, focused: bool) -> WindowInfo {
    WindowInfo {
        win,
        app_name: app.into(),
        bundle_id: bundle.into(),
        title: title.into(),
        frame: Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        },
        on_screen: true,
        focused,
    }
}

/// A compose window: Save, Send, Reply and Flag buttons, a Subject field and a Body area.
pub fn mail() -> WindowSnapshot {
    let mut subject = el(4, "AXTextField", "Subject", r(20.0, 80.0));
    subject.value = Some("Lunch".into());
    let mut body = el(
        5,
        "AXTextArea",
        "Body",
        Rect {
            x: 20.0,
            y: 200.0,
            w: 600.0,
            h: 200.0,
        },
    );
    body.value = Some("Hi Dana, ".into());
    body.focused = true;
    WindowSnapshot {
        info: info(MAIL, "Mail", "com.apple.mail", "Re: Thursday", true),
        elements: vec![
            el(0, "AXButton", "Save", r(100.0, 20.0)),
            el(1, "AXButton", "Send", r(200.0, 20.0)),
            el(2, "AXButton", "Reply", r(300.0, 20.0)),
            el(3, "AXButton", "Flag", r(400.0, 20.0)),
            subject,
            body,
        ],
        t_ns: 1,
    }
}

/// A password manager on the default blackout list.
pub fn vault() -> WindowSnapshot {
    WindowSnapshot {
        info: info(
            VAULT,
            "1Password",
            "com.1password.1password",
            "Vault",
            false,
        ),
        elements: vec![el(0, "AXButton", "Copy password", r(10.0, 10.0))],
        t_ns: 1,
    }
}

pub fn element(label: &str) -> Element {
    mail()
        .elements
        .into_iter()
        .find(|e| e.label == label)
        .unwrap()
}

pub fn token_of(label: &str) -> String {
    element(label).token
}

pub fn frame_of(label: &str) -> Rect {
    element(label).frame
}

pub fn mail_win() -> WindowInfo {
    mail().info
}

// ---------------------------------------------------------------- scripted picker

/// One rule of the scripted picker: when the request's state holds `said`, pick the element
/// labelled `label` with `action`.
#[derive(Clone, Copy)]
pub struct Rule {
    pub said: &'static str,
    pub label: &'static str,
    pub action: &'static str,
}

pub fn rule(said: &'static str, label: &'static str, action: &'static str) -> Rule {
    Rule {
        said,
        label,
        action,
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

/// How the scripted picker answers.
#[derive(Clone, Copy)]
pub struct Tune {
    /// The `for_me` yes probability.
    pub for_me: f32,
    /// The `risk` level index (the risk score is the index + 1).
    pub risk_level: usize,
    /// The confidence of the element answer.
    pub p: f32,
}

impl Default for Tune {
    fn default() -> Self {
        Self {
            for_me: 0.9,
            risk_level: 1,
            p: 0.9,
        }
    }
}

fn respond(rules: &[Rule], req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
    respond_tuned(rules, Tune::default(), req)
}

pub fn respond_tuned(
    rules: &[Rule],
    tune: Tune,
    req: &SystemOneRequest,
) -> Result<SystemOneResponse, DecideError> {
    let rule = rules
        .iter()
        .find(|r| req.state.contains(r.said))
        .or(rules.first())
        .copied();
    let mut answers = BTreeMap::new();
    for (id, q) in &req.questions {
        let a = match (id.as_str(), q) {
            ("element", Question::Choice { criteria, .. }) => {
                let best = rule
                    .and_then(|r| {
                        criteria
                            .iter()
                            .find(|(_, line)| line.contains(&format!("\"{}\"", r.label)))
                            .map(|(k, _)| k.clone())
                    })
                    .unwrap_or_else(|| criteria.keys().next().unwrap().clone());
                choice(criteria, &best, tune.p)
            }
            ("action", Question::Choice { criteria, .. }) => {
                choice(criteria, rule.map_or("click", |r| r.action), 0.95)
            }
            ("kind", Question::Choice { criteria, .. }) => choice(criteria, "command", 0.9),
            (_, Question::Choice { criteria, .. }) => {
                choice(criteria, &criteria.keys().next().unwrap().clone(), 0.9)
            }
            ("for_me", Question::Noul { .. }) => Answer::Noul { yes: tune.for_me },
            (_, Question::Noul { .. }) => Answer::Noul { yes: 0.1 },
            (_, Question::Score { criteria, .. }) => Answer::Score {
                best: tune.risk_level as u32,
                probs: (0..criteria.len())
                    .map(|i| if i == tune.risk_level { 0.8 } else { 0.05 })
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

pub fn picker(rules: &[Rule]) -> FakeDecider {
    let rules = rules.to_vec();
    FakeDecider::new(move |req| respond(&rules, req))
}

/// Like [`picker`], but the element answer has only `p` confidence.
pub fn unsure_picker(rules: &[Rule], p: f32) -> FakeDecider {
    let rules = rules.to_vec();
    FakeDecider::new(move |req| {
        respond_tuned(
            &rules,
            Tune {
                p,
                ..Tune::default()
            },
            req,
        )
    })
}

/// A picker with its own quick answers: `for_me` and the risk level.
pub fn picker_tuned(rules: &[Rule], tune: Tune) -> FakeDecider {
    let rules = rules.to_vec();
    FakeDecider::new(move |req| respond_tuned(&rules, tune, req))
}

/// Like [`picker`], but a quick bundle (no `element` question) about `said` times out.
pub fn quick_down(said: &'static str, rules: &[Rule]) -> FakeDecider {
    let rules = rules.to_vec();
    FakeDecider::new(move |req| {
        if !req.questions.contains_key("element") && req.state.contains(said) {
            Err(DecideError::Timeout)
        } else {
            respond(&rules, req)
        }
    })
}

/// Pick requests (bundles with an `element` question) the picker got.
pub fn picks(decider: &FakeDecider) -> usize {
    decider
        .requests()
        .iter()
        .filter(|r| r.questions.contains_key("element"))
        .count()
}

// ---------------------------------------------------------------- a driver like the real one

/// Delegates to a [`FakeDriver`], but its clicks report `unverifiable`, as a real AXPress does
/// (`cua-driver-mcp.md` §5): only the check after the click can tell whether it worked.
pub struct AxPress(pub Arc<FakeDriver>);

#[async_trait]
impl Driver for AxPress {
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        self.0.list_windows().await
    }
    async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
        self.0.list_apps().await
    }
    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
        self.0.snapshot(session, win).await
    }
    async fn click(
        &self,
        session: &str,
        target: &ElementRef,
    ) -> Result<ActionOutcome, DriverError> {
        let mut o = self.0.click(session, target).await?;
        o.effect = Effect::Unverifiable;
        Ok(o)
    }
    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.click_point(session, win, x, y).await
    }
    async fn type_text(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.type_text(session, target, text).await
    }
    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.press_keys(session, win, keys).await
    }
    async fn scroll(
        &self,
        session: &str,
        target: &ElementRef,
        dy: i32,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.scroll(session, target, dy).await
    }
    async fn set_value(
        &self,
        session: &str,
        target: &ElementRef,
        value: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.set_value(session, target, value).await
    }
    async fn open_app(&self, session: &str, app: &str) -> Result<WindowInfo, DriverError> {
        self.0.open_app(session, app).await
    }
    async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError> {
        self.0.capture_png(session, win).await
    }
    async fn end_session(&self, session: &str) -> Result<(), DriverError> {
        self.0.end_session(session).await
    }
    async fn set_foreground_allowed(
        &self,
        session: &str,
        allowed: bool,
    ) -> Result<(), DriverError> {
        self.0.set_foreground_allowed(session, allowed).await
    }
}

/// Delegates to a [`FakeDriver`], but the values of the fields named in `hidden` cannot be
/// read (a secure field, or a custom or web control with no AXValue), and `type_text` reports
/// `confirmed` only when `confirms` is set (otherwise `unverifiable`).
pub struct Blind {
    pub fake: Arc<FakeDriver>,
    pub hidden: Vec<String>,
    pub confirms: bool,
}

#[async_trait]
impl Driver for Blind {
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        self.fake.list_windows().await
    }
    async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
        self.fake.list_apps().await
    }
    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
        let mut snap = self.fake.snapshot(session, win).await?;
        for e in &mut snap.elements {
            if self.hidden.contains(&e.label) {
                e.value = None;
            }
        }
        Ok(snap)
    }
    async fn click(
        &self,
        session: &str,
        target: &ElementRef,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.click(session, target).await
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
        let mut o = self.fake.type_text(session, target, text).await?;
        if !self.confirms {
            o.effect = Effect::Unverifiable;
        }
        Ok(o)
    }
    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.fake.press_keys(session, win, keys).await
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
    async fn set_foreground_allowed(
        &self,
        session: &str,
        allowed: bool,
    ) -> Result<(), DriverError> {
        self.fake.set_foreground_allowed(session, allowed).await
    }
}

/// Delegates to a [`FakeDriver`], but a secure field reads back bullets, one per character, as
/// a real password field does; `type_text` reports `unverifiable`.
pub struct Bullets(pub Arc<FakeDriver>);

#[async_trait]
impl Driver for Bullets {
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        self.0.list_windows().await
    }
    async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
        self.0.list_apps().await
    }
    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
        let mut snap = self.0.snapshot(session, win).await?;
        for e in snap.elements.iter_mut().filter(|e| e.secure) {
            e.value = e.value.as_ref().map(|v| "•".repeat(v.chars().count()));
        }
        Ok(snap)
    }
    async fn click(
        &self,
        session: &str,
        target: &ElementRef,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.click(session, target).await
    }
    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.click_point(session, win, x, y).await
    }
    async fn type_text(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        let mut o = self.0.type_text(session, target, text).await?;
        o.effect = Effect::Unverifiable;
        Ok(o)
    }
    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.press_keys(session, win, keys).await
    }
    async fn scroll(
        &self,
        session: &str,
        target: &ElementRef,
        dy: i32,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.scroll(session, target, dy).await
    }
    async fn set_value(
        &self,
        session: &str,
        target: &ElementRef,
        value: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.set_value(session, target, value).await
    }
    async fn open_app(&self, session: &str, app: &str) -> Result<WindowInfo, DriverError> {
        self.0.open_app(session, app).await
    }
    async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError> {
        self.0.capture_png(session, win).await
    }
    async fn end_session(&self, session: &str) -> Result<(), DriverError> {
        self.0.end_session(session).await
    }
}

/// Delegates to a [`FakeDriver`], but `type_text` reports it delivered the words and nothing
/// lands: the field keeps its value, so the check after typing fails.
pub struct Deaf(pub Arc<FakeDriver>);

#[async_trait]
impl Driver for Deaf {
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        self.0.list_windows().await
    }
    async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
        self.0.list_apps().await
    }
    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
        self.0.snapshot(session, win).await
    }
    async fn click(
        &self,
        session: &str,
        target: &ElementRef,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.click(session, target).await
    }
    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.click_point(session, win, x, y).await
    }
    async fn type_text(
        &self,
        _session: &str,
        _target: &ElementRef,
        _text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        Ok(ActionOutcome {
            ok: true,
            background: true,
            effect: Effect::Unverifiable,
            detail: "typed".into(),
        })
    }
    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.press_keys(session, win, keys).await
    }
    async fn scroll(
        &self,
        session: &str,
        target: &ElementRef,
        dy: i32,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.scroll(session, target, dy).await
    }
    async fn set_value(
        &self,
        session: &str,
        target: &ElementRef,
        value: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.0.set_value(session, target, value).await
    }
    async fn open_app(&self, session: &str, app: &str) -> Result<WindowInfo, DriverError> {
        self.0.open_app(session, app).await
    }
    async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError> {
        self.0.capture_png(session, win).await
    }
    async fn end_session(&self, session: &str) -> Result<(), DriverError> {
        self.0.end_session(session).await
    }
}

/// Like [`Deaf`] (typing lands nowhere), but once a screenshot is taken (deep think takes one
/// before it answers) every element but the one labelled `keep` is gone from the window: deep
/// think's answer is no longer there on the next attempt (`Halt::Lost`).
pub struct Vanishing {
    pub deaf: Deaf,
    pub keep: &'static str,
    pub captured: Mutex<bool>,
}

#[async_trait]
impl Driver for Vanishing {
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        self.deaf.list_windows().await
    }
    async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
        self.deaf.list_apps().await
    }
    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
        let mut snap = self.deaf.snapshot(session, win).await?;
        if *self.captured.lock().unwrap() {
            snap.elements.retain(|e| e.label == self.keep);
        }
        Ok(snap)
    }
    async fn click(
        &self,
        session: &str,
        target: &ElementRef,
    ) -> Result<ActionOutcome, DriverError> {
        self.deaf.click(session, target).await
    }
    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError> {
        self.deaf.click_point(session, win, x, y).await
    }
    async fn type_text(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.deaf.type_text(session, target, text).await
    }
    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.deaf.press_keys(session, win, keys).await
    }
    async fn scroll(
        &self,
        session: &str,
        target: &ElementRef,
        dy: i32,
    ) -> Result<ActionOutcome, DriverError> {
        self.deaf.scroll(session, target, dy).await
    }
    async fn set_value(
        &self,
        session: &str,
        target: &ElementRef,
        value: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.deaf.set_value(session, target, value).await
    }
    async fn open_app(&self, session: &str, app: &str) -> Result<WindowInfo, DriverError> {
        self.deaf.open_app(session, app).await
    }
    async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError> {
        *self.captured.lock().unwrap() = true;
        self.deaf.capture_png(session, win).await
    }
    async fn end_session(&self, session: &str) -> Result<(), DriverError> {
        self.deaf.end_session(session).await
    }
}

pub fn mail_driver() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    d.add_window(mail());
    d.add_window(vault());
    d
}

// ---------------------------------------------------------------- recorded calls

pub fn clicks(d: &FakeDriver) -> Vec<String> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { target, .. } => Some(target.token),
            _ => None,
        })
        .collect()
}

pub fn captures(d: &FakeDriver) -> usize {
    d.calls()
        .iter()
        .filter(|c| matches!(c, DriverCall::CapturePng { .. }))
        .count()
}

pub fn set_values(d: &FakeDriver) -> Vec<(String, String)> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::SetValue { target, value, .. } => Some((target.token, value)),
            _ => None,
        })
        .collect()
}

pub fn typed(d: &FakeDriver) -> Vec<(String, String)> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::TypeText { target, text, .. } => Some((target.token, text)),
            _ => None,
        })
        .collect()
}

pub fn pressed(d: &FakeDriver) -> Vec<String> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::PressKeys { keys, .. } => Some(keys),
            _ => None,
        })
        .collect()
}

pub fn snapshots_of(d: &FakeDriver, win: WindowRef) -> usize {
    d.calls()
        .iter()
        .filter(|c| matches!(c, DriverCall::Snapshot { win: w, .. } if *w == win))
        .count()
}

pub fn value_of(d: &FakeDriver, label: &str) -> Option<String> {
    d.snapshot_of(MAIL)
        .unwrap()
        .elements
        .into_iter()
        .find(|e| e.label == label)
        .and_then(|e| e.value)
}

// ---------------------------------------------------------------- ui

/// Records everything, and how many driver actions (clicks and set_values) had happened when
/// each ghost cursor was drawn.
pub struct OrderUi {
    pub rec: RecordingUi,
    pub driver: Arc<FakeDriver>,
    pub actions_at_cursor: Mutex<Vec<usize>>,
    /// How many driver calls of any kind had happened when each ghost cursor was drawn.
    pub calls_at_cursor: Mutex<Vec<usize>>,
}

impl OrderUi {
    pub fn new(driver: Arc<FakeDriver>) -> Self {
        Self {
            rec: RecordingUi::default(),
            driver,
            actions_at_cursor: Mutex::new(Vec::new()),
            calls_at_cursor: Mutex::new(Vec::new()),
        }
    }
}

impl UiOut for OrderUi {
    fn send(&self, msg: CoreMsg) {
        if let CoreMsg::OverlayDraw {
            mark: Mark::GhostCursor { .. },
            ..
        } = &msg
        {
            let n = clicks(&self.driver).len() + set_values(&self.driver).len();
            self.actions_at_cursor.lock().unwrap().push(n);
            let all = self.driver.calls().len();
            self.calls_at_cursor.lock().unwrap().push(all);
        }
        self.rec.send(msg);
    }
}

pub fn stucks(ui: &OrderUi) -> Vec<Mark> {
    ui.rec
        .marks()
        .into_iter()
        .filter(|m| matches!(m, Mark::Stuck { .. }))
        .collect()
}

pub fn confirms(ui: &OrderUi) -> usize {
    ui.rec
        .marks()
        .iter()
        .filter(|m| matches!(m, Mark::Confirm { .. }))
        .count()
}

pub fn cursors(ui: &OrderUi) -> Vec<Mark> {
    ui.rec
        .marks()
        .into_iter()
        .filter(|m| matches!(m, Mark::GhostCursor { .. }))
        .collect()
}

pub fn bars(ui: &OrderUi) -> Vec<BarState> {
    ui.rec.bars()
}

// ---------------------------------------------------------------- step harness

pub struct S {
    pub fake: Arc<FakeDriver>,
    pub decider: Arc<FakeDecider>,
    pub ui: Arc<OrderUi>,
    pub sink: Arc<MemorySink>,
    pub ctx: Arc<AgentCtx>,
    pub tx: mpsc::Sender<AgentInput>,
}

/// A step harness. With `axpress`, clicks report `unverifiable` like a real AXPress.
pub fn step_harness(
    fake: Arc<FakeDriver>,
    axpress: bool,
    decider: FakeDecider,
    cfg: PilotConfig,
) -> S {
    let driver: Arc<dyn Driver> = if axpress {
        Arc::new(AxPress(fake.clone()))
    } else {
        fake.clone()
    };
    step_harness_with(fake, driver, decider, cfg)
}

/// A step harness that drives `driver` (which wraps `fake`).
pub fn step_harness_with(
    fake: Arc<FakeDriver>,
    driver: Arc<dyn Driver>,
    decider: FakeDecider,
    cfg: PilotConfig,
) -> S {
    let decider = Arc::new(decider);
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let ui = Arc::new(OrderUi::new(fake.clone()));
    let (ctx, tx) = AgentCtx::new(
        "A",
        driver,
        router,
        ui.clone() as Arc<dyn UiOut>,
        tracer,
        Arc::new(cfg),
    );
    S {
        fake,
        decider,
        ui,
        sink,
        ctx: Arc::new(ctx),
        tx,
    }
}

/// A step harness whose agent has an LLM router and an OCR engine.
pub fn llm_step_harness(
    fake: Arc<FakeDriver>,
    decider: FakeDecider,
    cfg: PilotConfig,
    llm: Option<Arc<LlmRouter>>,
    ocr: Option<Arc<dyn Ocr>>,
) -> S {
    llm_step_harness_with(fake, false, decider, cfg, llm, ocr)
}

/// [`llm_step_harness`]; with `axpress`, clicks report `unverifiable` like a real AXPress.
pub fn llm_step_harness_with(
    fake: Arc<FakeDriver>,
    axpress: bool,
    decider: FakeDecider,
    cfg: PilotConfig,
    llm: Option<Arc<LlmRouter>>,
    ocr: Option<Arc<dyn Ocr>>,
) -> S {
    let decider = Arc::new(decider);
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let ui = Arc::new(OrderUi::new(fake.clone()));
    let driver: Arc<dyn Driver> = if axpress {
        Arc::new(AxPress(fake.clone()))
    } else {
        fake.clone()
    };
    let (mut ctx, tx) = AgentCtx::new(
        "A",
        driver,
        router,
        ui.clone() as Arc<dyn UiOut>,
        tracer,
        Arc::new(cfg),
    );
    ctx.llm = llm;
    ctx.ocr = ocr;
    S {
        fake,
        decider,
        ui,
        sink,
        ctx: Arc::new(ctx),
        tx,
    }
}

pub fn marks_named(sink: &MemorySink, name: &str) -> Vec<Span> {
    sink.spans()
        .into_iter()
        .filter(|s| s.name == name)
        .collect()
}

/// Polls (in paused time) until `cond` holds.
pub async fn until(cond: impl Fn() -> bool) {
    for _ in 0..20_000 {
        if cond() {
            return;
        }
        tokio::time::sleep(ms(1)).await;
    }
    panic!("condition never held");
}

// ---------------------------------------------------------------- pilot harness

pub struct P {
    pub fake: Arc<FakeDriver>,
    pub decider: Arc<FakeDecider>,
    pub ui: Arc<OrderUi>,
    pub sink: Arc<MemorySink>,
    pub pilot: PilotHandle,
    pub skills: Option<Arc<SkillStore>>,
}

pub fn pilot_harness(
    fake: Arc<FakeDriver>,
    axpress: bool,
    decider: FakeDecider,
    cfg: PilotConfig,
    skills: Option<Arc<SkillStore>>,
) -> P {
    let driver: Arc<dyn Driver> = if axpress {
        Arc::new(AxPress(fake.clone()))
    } else {
        fake.clone()
    };
    pilot_harness_with(fake, driver, decider, cfg, skills)
}

/// A pilot harness that drives `driver` (which wraps `fake`).
pub fn pilot_harness_with(
    fake: Arc<FakeDriver>,
    driver: Arc<dyn Driver>,
    decider: FakeDecider,
    cfg: PilotConfig,
    skills: Option<Arc<SkillStore>>,
) -> P {
    let decider = Arc::new(decider);
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let ui = Arc::new(OrderUi::new(fake.clone()));
    let pilot = Pilot::spawn(PilotDeps {
        driver,
        router,
        ui: ui.clone() as Arc<dyn UiOut>,
        tracer,
        cfg: Arc::new(cfg),
        llm: None,
        ocr: None,
        skills: skills.clone(),
        facts: None,
    });
    P {
        fake,
        decider,
        ui,
        sink,
        pilot,
        skills,
    }
}

pub async fn send(p: &P, ev: PilotEvent) {
    p.pilot.tx.send(ev).await.unwrap();
}

pub async fn type_in(p: &P, text: &str) {
    send(
        p,
        PilotEvent::Typed {
            text: text.into(),
            t_ns: now_ns(),
            task: None,
        },
    )
    .await;
}

/// Types `text` as task `id`, with its own `dry_run` when given.
pub async fn type_task(p: &P, id: &str, text: &str, dry_run: Option<bool>) {
    send(
        p,
        PilotEvent::Typed {
            text: text.into(),
            t_ns: now_ns(),
            task: Some(wingsuit_pilot::events::TaskTag {
                id: id.into(),
                overrides: wingsuit_proto::messages::TaskOverrides {
                    dry_run,
                    ..Default::default()
                },
            }),
        },
    )
    .await;
}

/// Says `text` as one utterance: a partial, its final, then the turn end.
pub async fn say(p: &P, utterance: u64, text: &str) {
    send(
        p,
        PilotEvent::Partial {
            utterance,
            text: text.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    tokio::task::yield_now().await;
    send(
        p,
        PilotEvent::Final {
            utterance,
            text: text.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    send(
        p,
        PilotEvent::TurnEnd {
            t_ns: now_ns(),
            forced: false,
        },
    )
    .await;
}

/// The outcomes recorded for task `id`.
pub fn task_outcomes(p: &P, id: &str) -> Vec<(String, wingsuit_pilot::step::StepOutcome)> {
    status(p)
        .tasks
        .into_iter()
        .find(|r| r.id == id)
        .map(|r| r.outcomes)
        .unwrap_or_default()
}

pub async fn idle(p: &P) {
    assert!(
        p.pilot.idle(Duration::from_secs(60)).await,
        "the pilot never went idle"
    );
}

pub fn status(p: &P) -> PilotStatus {
    p.pilot.status.borrow().clone()
}

pub fn store(dir: &tempfile::TempDir) -> Arc<SkillStore> {
    Arc::new(SkillStore::open(&dir.path().join("skills.db")).unwrap())
}

/// Like [`pilot_harness`], with an LLM router the test can swap while the pilot runs.
pub fn llm_pilot_harness(
    fake: Arc<FakeDriver>,
    decider: FakeDecider,
    cfg: PilotConfig,
    llm: tokio::sync::watch::Receiver<Arc<LlmRouter>>,
) -> P {
    llm_pilot_harness_with(fake.clone(), fake, decider, cfg, llm, None)
}

/// [`llm_pilot_harness`] that drives `driver` (which wraps `fake`), with a skills store.
pub fn llm_pilot_harness_with(
    fake: Arc<FakeDriver>,
    driver: Arc<dyn Driver>,
    decider: FakeDecider,
    cfg: PilotConfig,
    llm: tokio::sync::watch::Receiver<Arc<LlmRouter>>,
    skills: Option<Arc<SkillStore>>,
) -> P {
    llm_pilot_harness_facts(fake, driver, decider, cfg, llm, skills, None)
}

/// [`llm_pilot_harness_with`] that knows this Mac's `facts`.
pub fn llm_pilot_harness_facts(
    fake: Arc<FakeDriver>,
    driver: Arc<dyn Driver>,
    decider: FakeDecider,
    cfg: PilotConfig,
    llm: tokio::sync::watch::Receiver<Arc<LlmRouter>>,
    skills: Option<Arc<SkillStore>>,
    facts: Option<Arc<dyn wingsuit_pilot::facts::MacFacts>>,
) -> P {
    let decider = Arc::new(decider);
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let ui = Arc::new(OrderUi::new(fake.clone()));
    let pilot = Pilot::spawn(PilotDeps {
        driver,
        router,
        ui: ui.clone() as Arc<dyn UiOut>,
        tracer,
        cfg: Arc::new(cfg),
        llm: Some(llm),
        ocr: None,
        skills: skills.clone(),
        facts,
    });
    P {
        fake,
        decider,
        ui,
        sink,
        pilot,
        skills,
    }
}

// ---------------------------------------------------------------- language models

/// A router over a cloud and a local client. `use_cloud` is the user's consent.
/// The test router's cloud planner.
pub const PLAN_MODEL: &str = "claude-opus-5-5";
/// The test router's cloud reasoning model, where a hard loop turn escalates.
pub const REASON_MODEL: &str = "claude-reason-test";
/// The model that sees the screen: any turn with a picture goes to it.
pub const SEE_MODEL: &str = "claude-fable-5-2";
/// Every role's model on this Mac in the test router.
pub const LOCAL_MODEL: &str = "qwen3.5:9b";

/// The model each request went to, in order.
pub fn models_of(llm: &wingsuit_llm::fake::FakeLlm) -> Vec<String> {
    llm.requests().into_iter().map(|(model, _)| model).collect()
}

/// A drafted question costs one planner turn and one reasoning turn before it reaches the
/// person.
pub const ASKED: [&str; 2] = [PLAN_MODEL, REASON_MODEL];

pub fn llm_router(
    cloud: Arc<dyn LlmClient>,
    local: Arc<dyn LlmClient>,
    use_cloud: bool,
) -> Arc<LlmRouter> {
    // Explicitly distinct fake roles let integration tests detect accidental
    // cross-routing even when a fresh install uses Haiku for all three.
    let mut config = LlmConfig::default();
    config.plan.0.model = PLAN_MODEL.into();
    config.deep.0.model = SEE_MODEL.into();
    config.reason.0.model = REASON_MODEL.into();
    Arc::new(LlmRouter::new(config, Some(cloud), local, use_cloud))
}

/// The task loop's first turn on a request one of Wingsuit's own file tools takes: it hands
/// the request to them, before it changes anything.
pub const FILES_TURN: &str = r#"{"note":"Handing this to the file tools","actions":[{"do":"files"}],"answer":null,"ask":null,"done":false,"checklist":null}"#;

/// The only thing a model was asked: the task loop's one turn, which handed the request to
/// Wingsuit's own file tools ([`FILES_TURN`]).
pub fn only_the_handoff(model: &wingsuit_llm::fake::FakeLlm) {
    let asked = model.requests();
    assert_eq!(asked.len(), 1, "only the handoff turn: {asked:?}");
}

pub fn end_turn(text: &str) -> Result<LlmResponse, LlmError> {
    Ok(LlmResponse {
        text: text.into(),
        stop: StopReason::EndTurn,
        input_tokens: 10,
        output_tokens: 5,
        answered_by: None,
    })
}

/// One scripted streamed answer: these deltas, `gap` apart, then `end`.
pub struct Script {
    pub deltas: Vec<&'static str>,
    pub gap: Duration,
    pub end: Result<StopReason, LlmError>,
}

/// An `LlmClient` that streams exactly the scripted deltas (the `FakeLlm` cuts every 4 chars).
/// It records every `(model, request)`. With no script left, every call is an error.
#[derive(Default)]
pub struct DeltaLlm {
    scripts: Mutex<std::collections::VecDeque<Script>>,
    requests: Mutex<Vec<(String, LlmRequest)>>,
}

impl DeltaLlm {
    pub fn new(scripts: Vec<Script>) -> Self {
        Self {
            scripts: Mutex::new(scripts.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn requests(&self) -> Vec<(String, LlmRequest)> {
        self.requests.lock().unwrap().clone()
    }

    pub fn models(&self) -> Vec<String> {
        self.requests().into_iter().map(|(m, _)| m).collect()
    }
}

#[async_trait]
impl LlmClient for DeltaLlm {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        let (tx, mut rx) = mpsc::channel(64);
        let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let out = self.stream(model, req, tx).await;
        let _ = drain.await;
        out
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: mpsc::Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.requests
            .lock()
            .unwrap()
            .push((model.to_string(), req.clone()));
        let script = self.scripts.lock().unwrap().pop_front();
        let Some(script) = script else {
            return Err(LlmError::Http("DeltaLlm: no script left".into()));
        };
        let mut text = String::new();
        for d in &script.deltas {
            if !script.gap.is_zero() {
                tokio::time::sleep(script.gap).await;
            }
            text.push_str(d);
            tx.send(LlmEvent::TextDelta(d.to_string()))
                .await
                .map_err(|_| LlmError::Http("stream consumer dropped".into()))?;
        }
        match script.end {
            Ok(StopReason::Refusal(why)) => Err(LlmError::Refused(why)),
            Ok(stop) => Ok(LlmResponse {
                text,
                stop,
                input_tokens: 10,
                output_tokens: 5,
                answered_by: None,
            }),
            Err(e) => Err(e),
        }
    }

    fn provider(&self) -> &'static str {
        "delta"
    }
}

pub fn script(deltas: &[&'static str]) -> Script {
    Script {
        deltas: deltas.to_vec(),
        gap: Duration::ZERO,
        end: Ok(StopReason::EndTurn),
    }
}

/// A model that hands a request to Wingsuit's own file tools on its first task-loop turn
/// ([`FILES_TURN`]); when none took it, it says it can't, and the done audit agrees. Tests of
/// the file tools use it: nothing reaches them before the model.
#[derive(Default)]
pub struct Handoff {
    requests: Mutex<Vec<(String, LlmRequest)>>,
    goals: Mutex<Vec<String>>,
}

/// What a request's first message says between `<goal>` and `</goal>`.
fn goal_in(req: &LlmRequest) -> Option<String> {
    let text: String = req
        .messages
        .first()?
        .parts
        .iter()
        .filter_map(|p| match p {
            wingsuit_llm::Part::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    let start = text.find("<goal>")? + "<goal>".len();
    let end = text[start..].find("</goal>")? + start;
    Some(text[start..end].to_string())
}

impl Handoff {
    pub fn requests(&self) -> Vec<(String, LlmRequest)> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl LlmClient for Handoff {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.requests
            .lock()
            .unwrap()
            .push((model.to_string(), req.clone()));
        if req.system.starts_with("You are the hands of Wingsuit")
            || req.system.starts_with("You operate a Mac")
        {
            let goal = goal_in(req).unwrap_or_default();
            let mut goals = self.goals.lock().unwrap();
            if goals.contains(&goal) {
                end_turn(
                    r#"{"note":"Can't","actions":[],"answer":"I can't do that here.","ask":null,"done":true,"show":null}"#,
                )
            } else {
                goals.push(goal);
                end_turn(FILES_TURN)
            }
        } else if req.system.starts_with("You audit") {
            end_turn(r#"{"verdict":"achieved","reason":"it says so"}"#)
        } else {
            Err(LlmError::Http("Handoff: not a task-loop turn".into()))
        }
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        _tx: mpsc::Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.complete(model, req).await
    }

    fn provider(&self) -> &'static str {
        "handoff"
    }
}

/// A router whose every model is [`Handoff`], on this Mac only: nothing leaves loopback.
pub fn handoff_router() -> Arc<LlmRouter> {
    let model = Arc::new(Handoff::default());
    llm_router(model.clone(), model, false)
}
