//! An in-memory [`Driver`] for tests: scripted windows, recorded calls and
//! injectable failures and latency.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::{Rect, WindowInfo, WindowRef, WindowSnapshot};

use crate::driver::{ActionOutcome, Driver, Effect, ElementRef};
use crate::error::DriverError;

/// One recorded call, with its arguments.
#[derive(Debug, Clone, PartialEq)]
pub enum DriverCall {
    ListWindows,
    ListApps,
    Snapshot {
        session: String,
        win: WindowRef,
    },
    Click {
        session: String,
        target: ElementRef,
    },
    ClickPoint {
        session: String,
        win: WindowRef,
        x: f64,
        y: f64,
    },
    TypeText {
        session: String,
        target: ElementRef,
        text: String,
    },
    PressKeys {
        session: String,
        win: WindowRef,
        keys: String,
    },
    Scroll {
        session: String,
        target: ElementRef,
        dy: i32,
    },
    SetValue {
        session: String,
        target: ElementRef,
        value: String,
    },
    OpenApp {
        session: String,
        app: String,
    },
    CapturePng {
        session: String,
        win: WindowRef,
    },
    EndSession {
        session: String,
    },
}

impl DriverCall {
    /// The trait method name, as used by [`FakeDriver::fail_on`].
    pub fn method(&self) -> &'static str {
        match self {
            Self::ListWindows => "list_windows",
            Self::ListApps => "list_apps",
            Self::Snapshot { .. } => "snapshot",
            Self::Click { .. } => "click",
            Self::ClickPoint { .. } => "click_point",
            Self::TypeText { .. } => "type_text",
            Self::PressKeys { .. } => "press_keys",
            Self::Scroll { .. } => "scroll",
            Self::SetValue { .. } => "set_value",
            Self::OpenApp { .. } => "open_app",
            Self::CapturePng { .. } => "capture_png",
            Self::EndSession { .. } => "end_session",
        }
    }
}

type ClickEffect = Arc<dyn Fn(&mut WindowSnapshot) + Send + Sync>;

#[derive(Default)]
struct State {
    windows: BTreeMap<WindowRef, WindowSnapshot>,
    on_click: HashMap<String, ClickEffect>,
    apps: Vec<String>,
    fail_next: Option<DriverError>,
    fail_on: HashMap<&'static str, VecDeque<DriverError>>,
    latency: Duration,
    calls: Vec<DriverCall>,
    opened: u32,
}

/// A scripted in-memory driver. Share it behind an `Arc` to inspect it while code under test drives it.
#[derive(Default)]
pub struct FakeDriver {
    state: Mutex<State>,
}

/// A 1x1 transparent PNG.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

fn outcome(effect: Effect, detail: &str) -> ActionOutcome {
    ActionOutcome {
        ok: true,
        background: true,
        effect,
        detail: detail.to_string(),
    }
}

fn not_found(win: WindowRef) -> DriverError {
    DriverError::NotFound(format!("window {}:{}", win.pid, win.window_id))
}

impl FakeDriver {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panicking test closure must not wedge every later call.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn add_window(&self, snapshot: WindowSnapshot) {
        self.lock().windows.insert(snapshot.info.win, snapshot);
    }

    /// Run `effect` on the clicked element's window whenever `token` is clicked.
    /// The effect gets a copy and runs outside the fake's lock, so it may call
    /// back into the fake; the copy replaces the window when it returns.
    pub fn on_click(
        &self,
        token: &str,
        effect: impl Fn(&mut WindowSnapshot) + Send + Sync + 'static,
    ) {
        self.lock()
            .on_click
            .insert(token.to_string(), Arc::new(effect));
    }

    pub fn set_apps(&self, apps: Vec<String>) {
        self.lock().apps = apps;
    }

    /// The next call of any method fails once with `err`.
    pub fn fail_next(&self, err: DriverError) {
        self.lock().fail_next = Some(err);
    }

    /// Queue one failure for the next call of `method` (e.g. `"click"`).
    pub fn fail_on(&self, method: &'static str, err: DriverError) {
        self.lock()
            .fail_on
            .entry(method)
            .or_default()
            .push_back(err);
    }

    /// Every call sleeps this long before doing anything.
    pub fn set_latency(&self, latency: Duration) {
        self.lock().latency = latency;
    }

    pub fn calls(&self) -> Vec<DriverCall> {
        self.lock().calls.clone()
    }

    /// The window's current state, without recording a call.
    pub fn snapshot_of(&self, win: WindowRef) -> Option<WindowSnapshot> {
        self.lock().windows.get(&win).cloned()
    }

    /// Records the call, applies latency, then returns the queued failure if any.
    async fn enter(&self, call: DriverCall) -> Result<(), DriverError> {
        let latency = {
            let mut s = self.lock();
            s.calls.push(call.clone());
            s.latency
        };
        if !latency.is_zero() {
            tokio::time::sleep(latency).await;
        }
        let mut s = self.lock();
        if let Some(err) = s.fail_next.take() {
            return Err(err);
        }
        if let Some(err) = s
            .fail_on
            .get_mut(call.method())
            .and_then(VecDeque::pop_front)
        {
            return Err(err);
        }
        Ok(())
    }

    /// Runs `f` on the target element's window and the element's index.
    fn with_element<T>(
        &self,
        target: &ElementRef,
        f: impl FnOnce(&mut WindowSnapshot, usize) -> T,
    ) -> Result<T, DriverError> {
        let mut s = self.lock();
        let snap = s
            .windows
            .get_mut(&target.win)
            .ok_or_else(|| not_found(target.win))?;
        let i = snap
            .elements
            .iter()
            .position(|e| e.token == target.token)
            .ok_or_else(|| DriverError::StaleElement(target.token.clone()))?;
        Ok(f(snap, i))
    }

    fn require_window(&self, win: WindowRef) -> Result<(), DriverError> {
        if self.lock().windows.contains_key(&win) {
            Ok(())
        } else {
            Err(not_found(win))
        }
    }
}

#[async_trait]
impl Driver for FakeDriver {
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        self.enter(DriverCall::ListWindows).await?;
        Ok(self
            .lock()
            .windows
            .values()
            .map(|s| s.info.clone())
            .collect())
    }

    async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
        self.enter(DriverCall::ListApps).await?;
        Ok(self.lock().apps.clone())
    }

    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
        self.enter(DriverCall::Snapshot {
            session: session.into(),
            win,
        })
        .await?;
        let mut snap = self.snapshot_of(win).ok_or_else(|| not_found(win))?;
        snap.t_ns = now_ns();
        Ok(snap)
    }

    async fn click(
        &self,
        session: &str,
        target: &ElementRef,
    ) -> Result<ActionOutcome, DriverError> {
        self.enter(DriverCall::Click {
            session: session.into(),
            target: target.clone(),
        })
        .await?;
        // The effect runs on a copy, outside the lock, so it may call back
        // into the fake (open a sheet, read `calls()`) without deadlocking.
        // Its result replaces the clicked window afterwards.
        let (mut snap, effect) = {
            let s = self.lock();
            let snap = s
                .windows
                .get(&target.win)
                .ok_or_else(|| not_found(target.win))?;
            if !snap.elements.iter().any(|e| e.token == target.token) {
                return Err(DriverError::StaleElement(target.token.clone()));
            }
            (snap.clone(), s.on_click.get(&target.token).cloned())
        };
        if let Some(effect) = effect {
            effect(&mut snap);
            if let Some(slot) = self.lock().windows.get_mut(&target.win) {
                *slot = snap;
            }
        }
        Ok(outcome(Effect::Confirmed, "clicked"))
    }

    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError> {
        self.enter(DriverCall::ClickPoint {
            session: session.into(),
            win,
            x,
            y,
        })
        .await?;
        self.require_window(win)?;
        Ok(outcome(Effect::Unverifiable, "clicked point"))
    }

    async fn type_text(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.enter(DriverCall::TypeText {
            session: session.into(),
            target: target.clone(),
            text: text.into(),
        })
        .await?;
        self.with_element(target, |snap, i| {
            snap.elements[i]
                .value
                .get_or_insert_with(String::new)
                .push_str(text);
        })?;
        Ok(outcome(Effect::Confirmed, "typed"))
    }

    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.enter(DriverCall::PressKeys {
            session: session.into(),
            win,
            keys: keys.into(),
        })
        .await?;
        self.require_window(win)?;
        Ok(outcome(Effect::Unverifiable, "pressed keys"))
    }

    async fn scroll(
        &self,
        session: &str,
        target: &ElementRef,
        dy: i32,
    ) -> Result<ActionOutcome, DriverError> {
        self.enter(DriverCall::Scroll {
            session: session.into(),
            target: target.clone(),
            dy,
        })
        .await?;
        self.with_element(target, |_, _| ())?;
        Ok(outcome(Effect::Unverifiable, "scrolled"))
    }

    async fn set_value(
        &self,
        session: &str,
        target: &ElementRef,
        value: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.enter(DriverCall::SetValue {
            session: session.into(),
            target: target.clone(),
            value: value.into(),
        })
        .await?;
        self.with_element(target, |snap, i| {
            snap.elements[i].value = Some(value.to_string());
        })?;
        Ok(outcome(Effect::Confirmed, "set value"))
    }

    async fn open_app(&self, session: &str, app: &str) -> Result<WindowInfo, DriverError> {
        self.enter(DriverCall::OpenApp {
            session: session.into(),
            app: app.into(),
        })
        .await?;
        let mut s = self.lock();
        if let Some(existing) = s.windows.values().find(|w| w.info.app_name == app) {
            return Ok(existing.info.clone());
        }
        s.opened += 1;
        let n = s.opened;
        let info = WindowInfo {
            win: WindowRef {
                pid: 10_000 + n as i32,
                window_id: 20_000 + n,
            },
            app_name: app.to_string(),
            bundle_id: String::new(),
            title: String::new(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            focused: false,
        };
        s.windows.insert(
            info.win,
            WindowSnapshot {
                info: info.clone(),
                elements: Vec::new(),
                t_ns: now_ns(),
            },
        );
        Ok(info)
    }

    async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError> {
        self.enter(DriverCall::CapturePng {
            session: session.into(),
            win,
        })
        .await?;
        self.require_window(win)?;
        Ok(TINY_PNG.to_vec())
    }

    async fn end_session(&self, session: &str) -> Result<(), DriverError> {
        self.enter(DriverCall::EndSession {
            session: session.into(),
        })
        .await
    }
}
