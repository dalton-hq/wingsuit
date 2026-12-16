//! An in-memory [`Driver`] for tests: scripted windows, recorded calls and
//! injectable failures and latency.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::{MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot};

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
    SetForegroundAllowed {
        session: String,
        allowed: bool,
    },
    MenuCommands {
        win: WindowRef,
    },
    PressMenu {
        session: String,
        win: WindowRef,
        path: Vec<String>,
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
            Self::SetForegroundAllowed { .. } => "set_foreground_allowed",
            Self::MenuCommands { .. } => "menu_commands",
            Self::PressMenu { .. } => "press_menu",
        }
    }

    /// The session the call ran in, if it has one.
    pub fn session(&self) -> Option<&str> {
        match self {
            Self::ListWindows | Self::ListApps | Self::MenuCommands { .. } => None,
            Self::Snapshot { session, .. }
            | Self::Click { session, .. }
            | Self::ClickPoint { session, .. }
            | Self::TypeText { session, .. }
            | Self::PressKeys { session, .. }
            | Self::Scroll { session, .. }
            | Self::SetValue { session, .. }
            | Self::OpenApp { session, .. }
            | Self::CapturePng { session, .. }
            | Self::EndSession { session }
            | Self::SetForegroundAllowed { session, .. }
            | Self::PressMenu { session, .. } => Some(session),
        }
    }
}

type ClickEffect = Arc<dyn Fn(&mut WindowSnapshot) + Send + Sync>;
/// What pressing a menu item does: to the app's menus, and to the window it was pressed for.
type MenuEffect = Arc<dyn Fn(&mut Vec<MenuCommand>, Option<&mut WindowSnapshot>) + Send + Sync>;

/// How `open_app` brings up an app that has no window yet.
#[derive(Debug, Clone, Default)]
pub enum OnOpen {
    /// A blank window appears at once.
    #[default]
    Window,
    /// `snapshot` appears `after` the call: a cold launch returns before the app's first window
    /// exists (`launch_app` with `windows: []`, `window_ready: false`).
    Later {
        snapshot: WindowSnapshot,
        after: Duration,
    },
    /// The app launches but never shows a window.
    Never,
}

#[derive(Default)]
struct State {
    windows: BTreeMap<WindowRef, WindowSnapshot>,
    on_click: HashMap<String, ClickEffect>,
    apps: Vec<String>,
    fail_next: Option<DriverError>,
    fail_on: HashMap<&'static str, VecDeque<DriverError>>,
    latency: Duration,
    /// Per method, a latency that replaces `latency`.
    latency_for: HashMap<&'static str, Duration>,
    calls: Vec<DriverCall>,
    call_times: Vec<tokio::time::Instant>,
    opened: u32,
    on_open: HashMap<String, OnOpen>,
    /// Windows that join `windows` once their time comes (tokio time).
    later: Vec<(tokio::time::Instant, WindowSnapshot)>,
    /// Apps launched with no window yet.
    launched: Vec<String>,
    /// Per method: calls still to go until one is refused (`ok: false`).
    refuse: HashMap<&'static str, Vec<usize>>,
    /// Sessions whose actions may be delivered in the foreground.
    foreground: HashSet<String>,
    /// Methods the app takes only in the foreground: in the background they fail with
    /// `BackgroundUnsupported`.
    needs_foreground: HashSet<&'static str>,
    /// Each app's menu-bar commands, by pid.
    menus: HashMap<i32, Vec<MenuCommand>>,
    /// Menu-bar title frames, by pid and title.
    menu_titles: HashMap<(i32, String), Rect>,
    on_menu_press: HashMap<Vec<String>, MenuEffect>,
}

impl State {
    /// Moves every late window whose time has come into `windows`.
    fn settle(&mut self) {
        if self.later.is_empty() {
            return;
        }
        let now = tokio::time::Instant::now();
        let (due, rest): (Vec<_>, Vec<_>) = self.later.drain(..).partition(|(at, _)| *at <= now);
        self.later = rest;
        for (_, snap) in due {
            self.windows.insert(snap.info.win, snap);
        }
    }

    /// Counts a call of `method`; true when this is the one to refuse.
    fn refused(&mut self, method: &'static str) -> bool {
        let Some(left) = self.refuse.get_mut(method) else {
            return false;
        };
        let mut hit = false;
        for n in left.iter_mut() {
            *n -= 1;
            hit |= *n == 0;
        }
        left.retain(|n| *n > 0);
        hit
    }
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

/// Accepted but not delivered.
fn refused() -> ActionOutcome {
    ActionOutcome {
        ok: false,
        background: true,
        effect: Effect::Unverifiable,
        detail: "refused".to_string(),
    }
}

fn not_found(win: WindowRef) -> DriverError {
    DriverError::NotFound(format!("window {}:{}", win.pid, win.window_id))
}

impl FakeDriver {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panicking test closure must not wedge every later call.
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.settle();
        s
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

    /// Shows or hides every window of `app` (by name, any case), as if the user closed or
    /// minimised them: `list_windows` reports them with `on_screen` set to `on_screen`.
    pub fn set_on_screen(&self, app: &str, on_screen: bool) {
        for snap in self.lock().windows.values_mut() {
            if snap.info.app_name.eq_ignore_ascii_case(app) {
                snap.info.on_screen = on_screen;
            }
        }
    }

    /// The menu-bar commands of app `pid` (`menu_commands`, `press_menu`).
    pub fn set_menus(&self, pid: i32, menus: Vec<MenuCommand>) {
        self.lock().menus.insert(pid, menus);
    }

    /// Where app `pid`'s menu bar shows the menu `title` (`menu_title_frame`).
    pub fn set_menu_title_frame(&self, pid: i32, title: &str, frame: Rect) {
        self.lock()
            .menu_titles
            .insert((pid, title.to_string()), frame);
    }

    /// Run `effect` whenever the menu item at `path` is pressed: on the app's menus, and on the
    /// window it was pressed for (when the fake has it). It runs on copies, outside the lock.
    pub fn on_menu_press(
        &self,
        path: &[&str],
        effect: impl Fn(&mut Vec<MenuCommand>, Option<&mut WindowSnapshot>) + Send + Sync + 'static,
    ) {
        self.lock().on_menu_press.insert(
            path.iter().map(|s| s.to_string()).collect(),
            Arc::new(effect),
        );
    }

    /// App `pid`'s menu-bar commands now, without recording a call.
    pub fn menus_of(&self, pid: i32) -> Vec<MenuCommand> {
        self.lock().menus.get(&pid).cloned().unwrap_or_default()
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

    /// How `open_app` brings up `app` when it has no window yet.
    pub fn on_open(&self, app: &str, how: OnOpen) {
        self.lock().on_open.insert(app.to_string(), how);
    }

    /// The `nth` call of `method` from now (1 is the next one) is accepted but not delivered:
    /// it returns `ok: false` and changes nothing. Only actions that return an outcome count.
    pub fn refuse_nth(&self, method: &'static str, nth: usize) {
        assert!(nth > 0, "nth counts from 1");
        self.lock().refuse.entry(method).or_default().push(nth);
    }

    /// Calls of `method` fail with `BackgroundUnsupported` unless their session was allowed the
    /// foreground (`set_foreground_allowed`), like an app that refuses background input.
    pub fn needs_foreground(&self, method: &'static str) {
        self.lock().needs_foreground.insert(method);
    }

    /// Whether `session` may act in the foreground now.
    pub fn foreground_allowed(&self, session: &str) -> bool {
        self.lock().foreground.contains(session)
    }

    /// Every call sleeps this long before doing anything.
    pub fn set_latency(&self, latency: Duration) {
        self.lock().latency = latency;
    }

    /// Calls of `method` sleep this long instead of the common latency.
    pub fn set_latency_for(&self, method: &'static str, latency: Duration) {
        self.lock().latency_for.insert(method, latency);
    }

    pub fn calls(&self) -> Vec<DriverCall> {
        self.lock().calls.clone()
    }

    /// When each call in [`calls`](Self::calls) was entered, on tokio's clock (so paused-time
    /// tests can check gaps), index for index.
    pub fn call_times(&self) -> Vec<tokio::time::Instant> {
        self.lock().call_times.clone()
    }

    /// The window's current state, without recording a call.
    pub fn snapshot_of(&self, win: WindowRef) -> Option<WindowSnapshot> {
        self.lock().windows.get(&win).cloned()
    }

    /// Records the call, applies latency, then returns the queued failure if any. `Ok(false)`
    /// means the call is refused: an action then reports `ok: false` and changes nothing.
    async fn enter(&self, call: DriverCall) -> Result<bool, DriverError> {
        let (latency, refused) = {
            let mut s = self.lock();
            s.calls.push(call.clone());
            s.call_times.push(tokio::time::Instant::now());
            let latency = s
                .latency_for
                .get(call.method())
                .copied()
                .unwrap_or(s.latency);
            (latency, s.refused(call.method()))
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
        if s.needs_foreground.contains(call.method())
            && !call.session().is_some_and(|x| s.foreground.contains(x))
        {
            return Err(DriverError::BackgroundUnsupported(
                call.method().to_string(),
            ));
        }
        Ok(!refused)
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
        if !self
            .enter(DriverCall::Click {
                session: session.into(),
                target: target.clone(),
            })
            .await?
        {
            return Ok(refused());
        }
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
        if !self
            .enter(DriverCall::ClickPoint {
                session: session.into(),
                win,
                x,
                y,
            })
            .await?
        {
            return Ok(refused());
        }
        self.require_window(win)?;
        Ok(outcome(Effect::Unverifiable, "clicked point"))
    }

    async fn type_text(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::TypeText {
                session: session.into(),
                target: target.clone(),
                text: text.into(),
            })
            .await?
        {
            return Ok(refused());
        }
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
        if !self
            .enter(DriverCall::PressKeys {
                session: session.into(),
                win,
                keys: keys.into(),
            })
            .await?
        {
            return Ok(refused());
        }
        self.require_window(win)?;
        Ok(outcome(Effect::Unverifiable, "pressed keys"))
    }

    async fn scroll(
        &self,
        session: &str,
        target: &ElementRef,
        dy: i32,
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::Scroll {
                session: session.into(),
                target: target.clone(),
                dy,
            })
            .await?
        {
            return Ok(refused());
        }
        self.with_element(target, |_, _| ())?;
        Ok(outcome(Effect::Unverifiable, "scrolled"))
    }

    async fn set_value(
        &self,
        session: &str,
        target: &ElementRef,
        value: &str,
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::SetValue {
                session: session.into(),
                target: target.clone(),
                value: value.into(),
            })
            .await?
        {
            return Ok(refused());
        }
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
        let mut info = WindowInfo {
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
        let how = s.on_open.get(app).cloned().unwrap_or_default();
        if !matches!(how, OnOpen::Window) {
            // Running, but no window yet: what a cold `launch_app` returns.
            info.win.window_id = 0;
            info.on_screen = false;
            if !s.launched.iter().any(|a| a == app) {
                s.launched.push(app.to_string());
                if let OnOpen::Later { snapshot, after } = how {
                    info.win.pid = snapshot.info.win.pid;
                    let at = tokio::time::Instant::now() + after;
                    s.later.push((at, snapshot));
                }
            }
            return Ok(info);
        }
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
        .map(|_| ())
    }

    async fn menu_commands(&self, win: WindowRef) -> Result<Vec<MenuCommand>, DriverError> {
        self.enter(DriverCall::MenuCommands { win }).await?;
        Ok(self.menus_of(win.pid))
    }

    async fn press_menu(
        &self,
        session: &str,
        win: WindowRef,
        path: &[String],
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::PressMenu {
                session: session.into(),
                win,
                path: path.to_vec(),
            })
            .await?
        {
            return Ok(refused());
        }
        let (mut menus, mut snap, effect) = {
            let s = self.lock();
            let menus = s.menus.get(&win.pid).cloned().unwrap_or_default();
            if !menus.iter().any(|m| m.enabled && m.path == path) {
                return Err(DriverError::NotFound(format!(
                    "menu item {}",
                    path.join(" › ")
                )));
            }
            (
                menus,
                s.windows.get(&win).cloned(),
                s.on_menu_press.get(path).cloned(),
            )
        };
        if let Some(effect) = effect {
            effect(&mut menus, snap.as_mut());
            let mut s = self.lock();
            s.menus.insert(win.pid, menus);
            if let (Some(snap), Some(slot)) = (snap, s.windows.get_mut(&win)) {
                *slot = snap;
            }
        }
        Ok(outcome(Effect::Unverifiable, "pressed menu item"))
    }

    async fn menu_title_frame(&self, win: WindowRef, title: &str) -> Option<Rect> {
        self.lock()
            .menu_titles
            .get(&(win.pid, title.to_string()))
            .copied()
    }

    async fn set_foreground_allowed(
        &self,
        session: &str,
        allowed: bool,
    ) -> Result<(), DriverError> {
        self.enter(DriverCall::SetForegroundAllowed {
            session: session.into(),
            allowed,
        })
        .await?;
        let mut s = self.lock();
        if allowed {
            s.foreground.insert(session.to_string());
        } else {
            s.foreground.remove(session);
        }
        Ok(())
    }
}
