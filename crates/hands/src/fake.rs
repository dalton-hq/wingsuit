//! An in-memory [`Driver`] for tests: scripted windows, recorded calls and
//! injectable failures and latency.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::{Element, MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot};

use crate::driver::{ActionOutcome, Driver, Effect, ElementRef, Press, ScrollPosition};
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
    PressAs {
        session: String,
        target: ElementRef,
        press: Press,
    },
    /// A press at `from`, a move and a release at `to`, in global screen points.
    Drag {
        session: String,
        win: WindowRef,
        from: (f64, f64),
        to: (f64, f64),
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
    /// The whole document's text set to `points` through the app's scripting interface.
    SetFontSize {
        win: WindowRef,
        points: u32,
    },
    SelectText {
        win: WindowRef,
        token: String,
        text: String,
    },
    CaretToEnd {
        win: WindowRef,
        token: String,
    },
    CaretAt {
        win: WindowRef,
        token: String,
        text: String,
        after: bool,
    },
}

/// What setting a document's font size through the app's scripting interface does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scripting {
    /// Every character takes the size.
    Lands,
    /// The app takes the event and nothing changes.
    ChangesNothing,
    /// macOS refuses the event: the user turned the Automation grant down.
    Refused,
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
            Self::PressAs { .. } => "press_as",
            Self::Drag { .. } => "drag",
            Self::OpenApp { .. } => "open_app",
            Self::CapturePng { .. } => "capture_png",
            Self::EndSession { .. } => "end_session",
            Self::SetForegroundAllowed { .. } => "set_foreground_allowed",
            Self::MenuCommands { .. } => "menu_commands",
            Self::PressMenu { .. } => "press_menu",
            Self::SetFontSize { .. } => "set_font_size",
            Self::SelectText { .. } => "select_text",
            Self::CaretToEnd { .. } => "caret_to_end",
            Self::CaretAt { .. } => "caret_at",
        }
    }

    /// The session the call ran in, if it has one.
    pub fn session(&self) -> Option<&str> {
        match self {
            Self::ListWindows
            | Self::ListApps
            | Self::MenuCommands { .. }
            | Self::SetFontSize { .. }
            | Self::SelectText { .. }
            | Self::CaretToEnd { .. }
            | Self::CaretAt { .. } => None,
            Self::Snapshot { session, .. }
            | Self::Click { session, .. }
            | Self::ClickPoint { session, .. }
            | Self::TypeText { session, .. }
            | Self::PressKeys { session, .. }
            | Self::Scroll { session, .. }
            | Self::SetValue { session, .. }
            | Self::PressAs { session, .. }
            | Self::Drag { session, .. }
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
    /// The window `list_windows` reports first (in front of the rest), as if raised.
    front: Option<WindowRef>,
    /// What a capture of the window returns, instead of [`TINY_PNG`].
    captures: HashMap<WindowRef, Vec<u8>>,
    server_rows: Vec<WindowInfo>,
    stale_rows: HashMap<WindowRef, WindowInfo>,
    browser_addresses: HashMap<WindowRef, Option<String>>,
    on_click: HashMap<String, ClickEffect>,
    on_press_as: HashMap<(String, Press), ClickEffect>,
    on_drag: HashMap<WindowRef, ClickEffect>,
    on_keys: HashMap<(WindowRef, String), ClickEffect>,
    key_effects: HashMap<(WindowRef, String), Effect>,
    selected_all: HashSet<WindowRef>,
    /// The text selected in a field, by window: the field's token and the text.
    selections: HashMap<WindowRef, (String, String)>,
    /// The font a selection in a window says it has ([`FakeDriver::set_selection_font`]).
    selection_fonts: HashMap<WindowRef, String>,
    /// The font runs a text area in a window reports ([`FakeDriver::set_text_styles`]).
    text_styles: HashMap<WindowRef, Vec<crate::driver::StyledRun>>,
    /// Where the caret is in a window's text fields ([`FakeDriver::set_text_caret`]).
    text_caret: HashMap<WindowRef, (usize, usize)>,
    /// Where [`Driver::caret_at`] put the caret, in UTF-16 units: typing then goes in there, as
    /// it does in a real text area, and the caret moves on past it.
    typing_at: HashMap<WindowRef, usize>,
    font_sizes: HashMap<WindowRef, Vec<f64>>,
    /// The sizes Bigger and Smaller step through, as the system font panel does.
    font_ladders: HashMap<WindowRef, Vec<f64>>,
    /// How many of the next Bigger and Smaller presses change nothing, as a shortcut that
    /// never reached the app.
    dropped_font_presses: HashMap<WindowRef, u32>,
    /// Windows whose app can set a font size through its scripting interface, and how.
    scripting: HashMap<WindowRef, Scripting>,
    scroll_positions: HashMap<WindowRef, VecDeque<Option<ScrollPosition>>>,
    finder_documents: HashMap<WindowRef, VecDeque<Option<String>>>,
    document_urls: HashMap<WindowRef, String>,
    finder_files: HashMap<WindowRef, VecDeque<Vec<crate::driver::FinderFile>>>,
    apps: Vec<String>,
    fail_next: Option<DriverError>,
    fail_on: HashMap<&'static str, VecDeque<DriverError>>,
    screen_locked: bool,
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
    /// Windows that answer only the real pointer: presses and background clicks change nothing.
    pointer_only: HashSet<WindowRef>,
    /// Pointer-only windows that also take a background point click (LinkedIn Tango in Dia).
    points_land: HashSet<WindowRef>,
    /// Pointer-only windows whose presses the driver says probably did nothing.
    presses_noop: HashSet<WindowRef>,
    /// What changes in a window on its own each time it is read (a game's clock).
    on_read: HashMap<WindowRef, ClickEffect>,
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
        let mut s = self.lock();
        s.selected_all.remove(&snapshot.info.win);
        s.windows.insert(snapshot.info.win, snapshot);
    }

    /// Closes `win`, as the app or the user would: it is listed and read no more. Safe inside
    /// an effect, which never brings it back.
    pub fn close_window(&self, win: WindowRef) {
        self.lock().windows.remove(&win);
    }

    /// Locks or unlocks the screen, as `screen_locked` reports it.
    pub fn set_screen_locked(&self, locked: bool) {
        self.lock().screen_locked = locked;
    }

    /// The pixels a capture of `win` returns from now on.
    pub fn set_capture(&self, win: WindowRef, png: Vec<u8>) {
        self.lock().captures.insert(win, png);
    }

    /// Raises `win` in front of every other window: `list_windows` reports it first, the rest
    /// in their usual order.
    pub fn set_front(&self, win: WindowRef) {
        self.lock().front = Some(win);
    }

    /// Simulate a stale WindowServer entry with no live AX window.
    pub fn add_window_server_row(&self, row: WindowInfo) {
        self.lock().server_rows.push(row);
    }

    /// The desktop-wide listing still reports this older window state,
    /// while process-scoped and document reads see the live window.
    pub fn stale_window_row(&self, row: WindowInfo) {
        self.lock().stale_rows.insert(row.win, row);
    }

    /// Simulate native window metadata independently of the page's AX tree.
    pub fn set_browser_address(&self, win: WindowRef, address: Option<String>) {
        self.lock().browser_addresses.insert(win, address);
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

    /// Run `effect` on the element's window whenever `token` is pressed `press`-wise
    /// ([`Driver::press_as`]), as [`Self::on_click`] does for a click.
    pub fn on_press_as(
        &self,
        token: &str,
        press: Press,
        effect: impl Fn(&mut WindowSnapshot) + Send + Sync + 'static,
    ) {
        self.lock()
            .on_press_as
            .insert((token.to_string(), press), Arc::new(effect));
    }

    /// Run `effect` on window `win` whenever something is dragged in it ([`Driver::drag`]), as
    /// [`Self::on_click`] does for a click.
    pub fn on_drag(
        &self,
        win: WindowRef,
        effect: impl Fn(&mut WindowSnapshot) + Send + Sync + 'static,
    ) {
        self.lock().on_drag.insert(win, Arc::new(effect));
    }

    /// Run `effect` on window `win` whenever `keys` are pressed there, as [`Self::on_click`]
    /// does for a click; such a press reports a confirmed effect.
    pub fn on_keys(
        &self,
        win: WindowRef,
        keys: &str,
        effect: impl Fn(&mut WindowSnapshot) + Send + Sync + 'static,
    ) {
        self.lock()
            .on_keys
            .insert((win, keys.to_owned()), Arc::new(effect));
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

    /// Set the reported effect of one shortcut in one window. Other keys stay unverifiable.
    pub fn set_key_effect(&self, win: WindowRef, keys: &str, effect: Effect) {
        self.lock()
            .key_effects
            .insert((win, keys.to_owned()), effect);
    }

    /// Makes `cmd++` and `cmd+-` move every size in `win` to the next one up or down `ladder`
    /// (ascending), and stay put at its ends.
    /// The next `n` Bigger and Smaller presses on `win` are delivered but change nothing.
    pub fn drop_font_presses(&self, win: WindowRef, n: u32) {
        self.lock().dropped_font_presses.insert(win, n);
    }

    /// Lets `win`'s app set its document's font size through scripting, to the effect `how`.
    pub fn set_scripting(&self, win: WindowRef, how: Scripting) {
        self.lock().scripting.insert(win, how);
    }

    pub fn set_font_ladder(&self, win: WindowRef, ladder: Vec<f64>) {
        self.lock().font_ladders.insert(win, ladder);
    }

    pub fn set_font_sizes(&self, win: WindowRef, sizes: Vec<f64>) {
        self.lock().font_sizes.insert(win, sizes);
    }

    /// Consecutive viewport samples, then None. A sample never changes a snapshot.
    pub fn set_scroll_positions(&self, win: WindowRef, positions: Vec<Option<ScrollPosition>>) {
        self.lock().scroll_positions.insert(win, positions.into());
    }

    pub fn set_finder_visible_files(
        &self,
        win: WindowRef,
        lists: Vec<Vec<crate::driver::FinderFile>>,
    ) {
        self.lock().finder_files.insert(win, lists.into());
    }

    /// Window-level URLs in order of observation, never inferred from a row.
    pub fn set_finder_documents(&self, win: WindowRef, urls: Vec<Option<String>>) {
        self.lock().finder_documents.insert(win, urls.into());
    }

    pub fn set_document_url(&self, win: WindowRef, url: impl Into<String>) {
        self.lock().document_urls.insert(win, url.into());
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
    /// it returns `ok: false` and changes nothing. The document reads return `None`
    /// instead, so missing main-window and read-only proofs can be tested separately.
    pub fn refuse_nth(&self, method: &'static str, nth: usize) {
        assert!(nth > 0, "nth counts from 1");
        self.lock().refuse.entry(method).or_default().push(nth);
    }

    /// Calls of `method` fail with `BackgroundUnsupported` unless their session was allowed the
    /// foreground (`set_foreground_allowed`), like an app that refuses background input.
    pub fn needs_foreground(&self, method: &'static str) {
        self.lock().needs_foreground.insert(method);
    }

    /// `win` answers only the real pointer, like a web game that listens for mouse events
    /// (LinkedIn Tango): a press by token and a background point click are delivered and change
    /// nothing. A point click in a session allowed the foreground lands on the element under it.
    pub fn pointer_only(&self, win: WindowRef) {
        self.lock().pointer_only.insert(win);
    }

    /// `win` takes a point click in the background too, the way a page that ignores an
    /// Accessibility press still takes a synthetic mouse event at the point.
    pub fn points_land(&self, win: WindowRef) {
        self.lock().points_land.insert(win);
    }

    /// A press in pointer-only `win` comes back as the driver's `suspected_noop`
    /// (`Effect::Unconfirmed`): its controls don't advertise AXPress, as Dia's page buttons don't.
    pub fn presses_noop(&self, win: WindowRef) {
        self.lock().presses_noop.insert(win);
    }

    /// `win` changes on its own: `tick` runs on it before every read, like a page's ticking clock.
    pub fn on_read(
        &self,
        win: WindowRef,
        tick: impl Fn(&mut WindowSnapshot) + Send + Sync + 'static,
    ) {
        self.lock().on_read.insert(win, Arc::new(tick));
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

    /// The text last selected in `win` by [`Driver::select_text`]: the field's token and the
    /// text.
    pub fn selection(&self, win: WindowRef) -> Option<(String, String)> {
        self.lock().selections.get(&win).cloned()
    }

    /// The font a text selection in `win` reports from now on ("Helvetica-Bold 12 pt").
    pub fn set_selection_font(&self, win: WindowRef, font: &str) {
        self.lock().selection_fonts.insert(win, font.to_string());
    }

    /// The font runs a text area in `win` reports from now on. Answered for any field, so a
    /// test sees what the caller itself asks for.
    pub fn set_text_styles(&self, win: WindowRef, runs: Vec<crate::driver::StyledRun>) {
        self.lock().text_styles.insert(win, runs);
    }

    /// Where the caret (location, length in UTF-16 units) is in `win`'s text fields from now
    /// on; None: the app does not tell.
    pub fn set_text_caret(&self, win: WindowRef, caret: Option<(usize, usize)>) {
        let mut state = self.lock();
        match caret {
            Some(c) => state.text_caret.insert(win, c),
            None => state.text_caret.remove(&win),
        };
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

    fn document_read(&self, win: &WindowInfo, method: &'static str) -> Option<String> {
        let mut state = self.lock();
        if state.refused(method) {
            return None;
        }
        let snap = state.windows.get(&win.win)?;
        let field = snap.elements.iter().find(|e| e.role == "AXTextArea")?;
        field.value.clone()
    }

    /// Records the call, applies latency, then returns the queued failure if any. `Ok(false)`
    /// means the call is refused: an action then reports `ok: false` and changes nothing.
    async fn enter(&self, call: DriverCall) -> Result<bool, DriverError> {
        let (latency, refused) = {
            let mut s = self.lock();
            match &call {
                DriverCall::Click { target, .. }
                | DriverCall::PressAs { target, .. }
                | DriverCall::TypeText { target, .. }
                | DriverCall::SetValue { target, .. } => {
                    s.selected_all.remove(&target.win);
                }
                DriverCall::ClickPoint { win, .. } | DriverCall::Drag { win, .. } => {
                    s.selected_all.remove(win);
                }
                DriverCall::PressKeys { win, keys, .. }
                    if !matches!(keys.as_str(), "cmd++" | "cmd+-" | "cmd+s") =>
                {
                    s.selected_all.remove(win);
                }
                _ => {}
            }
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
        let state = self.lock();
        let mut rows: Vec<WindowInfo> = state
            .windows
            .values()
            .map(|s| state.stale_rows.get(&s.info.win).unwrap_or(&s.info).clone())
            .chain(state.server_rows.iter().cloned())
            .collect();
        if let Some(at) = state
            .front
            .and_then(|front| rows.iter().position(|w| w.win == front))
        {
            let raised = rows.remove(at);
            rows.insert(0, raised);
        }
        Ok(rows)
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
        {
            let mut state = self.lock();
            if let Some(tick) = state.on_read.get(&win).cloned()
                && let Some(snap) = state.windows.get_mut(&win)
            {
                tick(snap);
            }
        }
        let mut snap = self.snapshot_of(win).ok_or_else(|| not_found(win))?;
        snap.t_ns = now_ns();
        Ok(snap)
    }

    async fn browser_address(&self, win: &WindowInfo) -> Option<String> {
        let state = self.lock();
        let page = state.windows.get(&win.win)?;
        if page.info != *win || !crate::driver::browser_window(win) {
            return None;
        }
        if let Some(address) = state.browser_addresses.get(&win.win) {
            return address.clone().filter(|s| crate::driver::browser_url(s));
        }
        let mut roots = page.elements.iter().filter(|el| {
            el.role == "AXWebArea" && el.path.split('/').filter(|p| *p == "AXWebArea").count() == 1
        });
        let root = roots.next()?;
        if roots.next().is_some()
            || root.secure
            || !root.path.starts_with("AXWindow/")
            || !root.path.ends_with("/AXWebArea")
        {
            return None;
        }
        root.value
            .as_ref()
            .filter(|s| crate::driver::browser_url(s))
            .cloned()
    }

    async fn finder_document(&self, win: &WindowInfo) -> Result<Option<String>, DriverError> {
        let mut state = self.lock();
        if !crate::driver::finder_window(win)
            || !state.windows.get(&win.win).is_some_and(|s| s.info == *win)
        {
            return Err(not_found(win.win));
        }
        Ok(state
            .finder_documents
            .get_mut(&win.win)
            .and_then(VecDeque::pop_front)
            .flatten())
    }

    async fn finder_visible_files(
        &self,
        win: &WindowInfo,
    ) -> Option<Vec<crate::driver::FinderFile>> {
        let mut state = self.lock();
        if !crate::driver::finder_window(win) || state.windows.get(&win.win)?.info != *win {
            return None;
        }
        state.finder_files.get_mut(&win.win)?.pop_front()
    }

    async fn document_url(&self, win: &WindowInfo) -> Option<String> {
        let mut state = self.lock();
        if state.refused("document_url") || state.windows.get(&win.win)?.info != *win {
            return None;
        }
        state.document_urls.get(&win.win).cloned()
    }

    async fn preview_windows(&self) -> Option<Vec<WindowInfo>> {
        let state = self.lock();
        let windows: Vec<_> = state
            .windows
            .values()
            .filter(|s| s.info.bundle_id == "com.apple.Preview")
            .map(|s| s.info.clone())
            .collect();
        let pid = windows.first()?.win.pid;
        windows.iter().all(|w| w.win.pid == pid).then_some(windows)
    }

    async fn preview_has_no_peers(&self, win: &WindowInfo, hidden: &[WindowRef]) -> bool {
        let state = self.lock();
        let ids = state
            .windows
            .keys()
            .filter(|id| id.pid == win.win.pid)
            .map(|id| Some(id.window_id));
        state.windows.get(&win.win).is_some_and(|w| w.info == *win)
            && crate::driver::preview_peers_absent(win, hidden, ids)
    }

    async fn document_text(&self, win: &WindowInfo) -> Option<String> {
        self.document_read(win, "document_text")
    }

    async fn read_only_document(&self, win: &WindowInfo) -> Option<String> {
        self.document_read(win, "read_only_document")
    }

    async fn format_target(&self, win: &WindowInfo, require_selection: bool) -> bool {
        let s = self.lock();
        crate::driver::format_supported(win, require_selection)
            && !s
                .windows
                .keys()
                .any(|w| w.pid == win.win.pid && *w != win.win)
            && s.windows.get(&win.win).is_some_and(|snap| {
                snap.info.title == win.title
                    && snap.info.bundle_id == win.bundle_id
                    && !snap
                        .elements
                        .iter()
                        .any(|e| matches!(e.role.as_str(), "AXSheet" | "AXDialog"))
            })
            && (!require_selection || s.selected_all.contains(&win.win))
    }

    async fn font_sizes(&self, win: &WindowInfo) -> Option<Vec<f64>> {
        self.lock().font_sizes.get(&win.win).cloned()
    }

    async fn scripted_font_size(&self, win: &WindowInfo) -> bool {
        crate::driver::format_supported(win, true) && self.lock().scripting.contains_key(&win.win)
    }

    async fn select_text(
        &self,
        win: &WindowInfo,
        el: &Element,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::SelectText {
                win: win.win,
                token: el.token.clone(),
                text: text.into(),
            })
            .await?
        {
            return Ok(refused());
        }
        let mut s = self.lock();
        let snap = s.windows.get(&win.win).ok_or_else(|| not_found(win.win))?;
        let field = snap
            .elements
            .iter()
            .find(|e| e.token == el.token && e.role == el.role)
            .ok_or_else(|| DriverError::StaleElement(el.token.clone()))?;
        if field.secure
            || !matches!(
                field.role.as_str(),
                "AXTextArea" | "AXTextField" | "AXComboBox"
            )
            || text.is_empty()
            || !field.value.as_deref().unwrap_or_default().contains(text)
        {
            return Err(DriverError::NotFound("that text".into()));
        }
        s.selections
            .insert(win.win, (el.token.clone(), text.to_string()));
        let detail =
            crate::driver::selected_detail(s.selection_fonts.get(&win.win).map(String::as_str));
        Ok(outcome(Effect::Confirmed, &detail))
    }

    async fn caret_at(
        &self,
        win: &WindowInfo,
        el: &Element,
        text: &str,
        after: bool,
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::CaretAt {
                win: win.win,
                token: el.token.clone(),
                text: text.into(),
                after,
            })
            .await?
        {
            return Ok(refused());
        }
        let mut s = self.lock();
        let snap = s.windows.get(&win.win).ok_or_else(|| not_found(win.win))?;
        let field = snap
            .elements
            .iter()
            .find(|e| e.token == el.token && e.role == el.role)
            .ok_or_else(|| DriverError::StaleElement(el.token.clone()))?;
        let value = field.value.as_deref().unwrap_or_default();
        let at = (!field.secure && !text.is_empty())
            .then(|| value.find(text))
            .flatten()
            .filter(|_| {
                matches!(
                    field.role.as_str(),
                    "AXTextArea" | "AXTextField" | "AXComboBox"
                )
            })
            .ok_or_else(|| DriverError::NotFound("that text".into()))?;
        let end = if after { at + text.len() } else { at };
        let units = value[..end].encode_utf16().count();
        s.text_caret.insert(win.win, (units, 0));
        s.typing_at.insert(win.win, units);
        Ok(outcome(Effect::Confirmed, "the caret is there"))
    }

    /// Typing here appends anyway: the call is recorded.
    async fn caret_to_end(&self, win: &WindowInfo, el: &Element) -> Result<bool, DriverError> {
        if !self
            .enter(DriverCall::CaretToEnd {
                win: win.win,
                token: el.token.clone(),
            })
            .await?
        {
            return Ok(false);
        }
        Ok(!el.secure)
    }

    async fn text_styles(
        &self,
        win: &WindowInfo,
        _el: &Element,
    ) -> Option<Vec<crate::driver::StyledRun>> {
        self.lock().text_styles.get(&win.win).cloned()
    }

    async fn text_caret(&self, win: &WindowInfo, el: &Element) -> Option<(usize, usize)> {
        if el.secure {
            return None;
        }
        self.lock().text_caret.get(&win.win).copied()
    }

    async fn set_font_size(
        &self,
        win: &WindowInfo,
        points: u32,
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::SetFontSize {
                win: win.win,
                points,
            })
            .await?
        {
            return Ok(refused());
        }
        self.require_window(win.win)?;
        let mut s = self.lock();
        match s.scripting.get(&win.win).copied() {
            None => Err(DriverError::NotFound("no scripting route".into())),
            Some(Scripting::Refused) => Err(DriverError::Permission("automation".into())),
            Some(how) => {
                if how == Scripting::Lands
                    && let Some(sizes) = s.font_sizes.get_mut(&win.win)
                {
                    sizes.fill(f64::from(points));
                }
                Ok(outcome(Effect::Unverifiable, "set the font size"))
            }
        }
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
            if s.pointer_only.contains(&target.win) {
                if s.presses_noop.contains(&target.win) {
                    return Ok(outcome(
                        Effect::Unconfirmed,
                        "pressed, probably to no effect",
                    ));
                }
                return Ok(outcome(Effect::Unverifiable, "pressed"));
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

    async fn screen_locked(&self) -> bool {
        self.lock().screen_locked
    }

    async fn press_as(
        &self,
        session: &str,
        target: &ElementRef,
        press: Press,
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::PressAs {
                session: session.into(),
                target: target.clone(),
                press,
            })
            .await?
        {
            return Ok(refused());
        }
        // As for a click: the effect runs on a copy, outside the lock.
        let (mut snap, effect) = {
            let s = self.lock();
            let snap = s
                .windows
                .get(&target.win)
                .ok_or_else(|| not_found(target.win))?;
            if !snap.elements.iter().any(|e| e.token == target.token) {
                return Err(DriverError::StaleElement(target.token.clone()));
            }
            let key = (target.token.clone(), press);
            (snap.clone(), s.on_press_as.get(&key).cloned())
        };
        if let Some(effect) = effect {
            effect(&mut snap);
            if let Some(slot) = self.lock().windows.get_mut(&target.win) {
                *slot = snap;
            }
        }
        Ok(outcome(
            Effect::Confirmed,
            match press {
                Press::Double => "opened",
                Press::Right => "showed its menu",
                Press::Cmd => "cmd-clicked",
                Press::Shift => "shift-clicked",
            },
        ))
    }

    async fn drag(
        &self,
        session: &str,
        win: WindowRef,
        from: (f64, f64),
        to: (f64, f64),
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::Drag {
                session: session.into(),
                win,
                from,
                to,
            })
            .await?
        {
            return Ok(refused());
        }
        // As for a click: the effect runs on a copy, outside the lock.
        let (mut snap, effect) = {
            let s = self.lock();
            let snap = s.windows.get(&win).ok_or_else(|| not_found(win))?;
            (snap.clone(), s.on_drag.get(&win).cloned())
        };
        if let Some(effect) = effect {
            effect(&mut snap);
            if let Some(slot) = self.lock().windows.get_mut(&win) {
                *slot = snap;
            }
        }
        // cua-driver never verifies a drag.
        Ok(outcome(Effect::Unverifiable, "dragged"))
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
        // The real pointer, with the user's yes (or a window that takes background points): it
        // lands on the innermost element under it.
        let (mut snap, effect) = {
            let s = self.lock();
            if !s.foreground.contains(session) && !s.points_land.contains(&win) {
                return Ok(outcome(Effect::Unverifiable, "clicked point"));
            }
            let snap = s.windows.get(&win).ok_or_else(|| not_found(win))?;
            let effect = snap
                .elements
                .iter()
                .rev()
                .find(|e| e.frame.contains(x, y))
                .and_then(|e| s.on_click.get(&e.token).cloned());
            (snap.clone(), effect)
        };
        if let Some(effect) = effect {
            effect(&mut snap);
            if let Some(slot) = self.lock().windows.get_mut(&win) {
                *slot = snap;
            }
        }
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
        let at = self.lock().typing_at.get(&target.win).copied();
        let moved = self.with_element(target, |snap, i| {
            let value = snap.elements[i].value.get_or_insert_with(String::new);
            let byte = at.and_then(|units| {
                let mut seen = 0;
                value
                    .char_indices()
                    .map(|(b, c)| {
                        let here = (seen, b);
                        seen += c.len_utf16();
                        here
                    })
                    .chain(std::iter::once((value.encode_utf16().count(), value.len())))
                    .find(|(u, _)| *u == units)
                    .map(|(_, b)| b)
            });
            match byte {
                Some(b) => {
                    value.insert_str(b, text);
                    at.map(|units| units + text.encode_utf16().count())
                }
                None => {
                    value.push_str(text);
                    None
                }
            }
        })?;
        if let Some(units) = moved {
            let mut s = self.lock();
            s.typing_at.insert(target.win, units);
            s.text_caret.insert(target.win, (units, 0));
        }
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
        let (mut snap, change) = {
            let mut s = self.lock();
            if keys == "cmd+a" {
                s.selected_all.insert(win);
            }
            let dropped = matches!(keys, "cmd++" | "cmd+-")
                && s.dropped_font_presses
                    .get_mut(&win)
                    .is_some_and(|n| std::mem::replace(n, n.saturating_sub(1)) > 0);
            if matches!(keys, "cmd++" | "cmd+-")
                && !dropped
                && let Some(ladder) = s.font_ladders.get(&win).cloned()
                && let Some(sizes) = s.font_sizes.get_mut(&win)
            {
                for size in sizes {
                    *size = if keys == "cmd++" {
                        ladder.iter().copied().find(|l| *l > *size)
                    } else {
                        ladder.iter().rev().copied().find(|l| *l < *size)
                    }
                    .unwrap_or(*size);
                }
            }
            let Some(change) = s.on_keys.get(&(win, keys.to_owned())).cloned() else {
                let effect = s
                    .key_effects
                    .get(&(win, keys.to_owned()))
                    .copied()
                    .unwrap_or(Effect::Unverifiable);
                return Ok(outcome(effect, "pressed keys"));
            };
            (
                s.windows.get(&win).cloned().ok_or_else(|| not_found(win))?,
                change,
            )
        };
        // As for a click: on a copy, outside the lock.
        change(&mut snap);
        if let Some(slot) = self.lock().windows.get_mut(&win) {
            *slot = snap;
        }
        Ok(outcome(Effect::Confirmed, "pressed keys"))
    }

    async fn scroll_position(
        &self,
        win: &WindowInfo,
        target: &ElementRef,
    ) -> Option<ScrollPosition> {
        let delay = self.lock().latency_for.get("scroll_position").copied();
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        let mut s = self.lock();
        let snap = s.windows.get(&win.win)?;
        if !win.on_screen
            || !snap.info.on_screen
            || target.win != win.win
            || snap.info.title != win.title
            || snap.info.bundle_id != win.bundle_id
            || target.token.is_empty()
            || !snap
                .elements
                .iter()
                .any(|e| e.token == target.token && !e.secure)
        {
            return None;
        }
        s.scroll_positions.get_mut(&win.win)?.pop_front()?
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
        Ok(self
            .lock()
            .captures
            .get(&win)
            .cloned()
            .unwrap_or_else(|| TINY_PNG.to_vec()))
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

#[tokio::test]
async fn unsupported_web_press_never_falls_back_to_a_coordinate_click() {
    let driver = FakeDriver::default();
    let win = driver.open_app("a", "Safari").await.unwrap();
    let before = driver.calls().len();
    let result = driver
        .press_web_button(
            &win,
            "https://example.org/",
            "Close",
            Rect {
                x: 400.0,
                y: 300.0,
                w: 30.0,
                h: 30.0,
            },
            std::sync::Arc::new(|| true),
        )
        .await;
    assert!(result.is_err());
    let result = driver
        .press_web_layer_button(
            &win,
            "https://example.org/#overlay",
            &crate::driver::WebButtonLayer {
                address: "https://example.org/".into(),
                frame: win.frame,
            },
            "Close ad",
            Rect {
                x: 400.,
                y: 300.,
                w: 30.,
                h: 30.,
            },
            std::sync::Arc::new(|| true),
        )
        .await;
    assert!(matches!(result, Err(DriverError::BackgroundUnsupported(_))));
    assert_eq!(driver.calls().len(), before);
}

#[tokio::test]
async fn a_document_url_requires_a_current_snapshot_for_that_exact_window() {
    let driver = FakeDriver::default();
    let mut win = driver.open_app("a", "TextEdit").await.unwrap();
    win.bundle_id = "com.apple.TextEdit".into();
    win.title = "Packing.txt".into();
    let mut snap = driver.snapshot_of(win.win).unwrap();
    snap.info = win.clone();
    driver.add_window(snap.clone());
    assert_eq!(driver.document_url(&win).await, None);
    let url = "file:///Users/sample/Packing.txt";
    driver.set_document_url(win.win, url);
    assert_eq!(driver.document_url(&win).await.as_deref(), Some(url));
    snap.info.title = "Another.txt".into();
    driver.add_window(snap);
    assert_eq!(driver.document_url(&win).await, None);
}

#[tokio::test]
async fn format_target_requires_a_successful_selection_in_the_same_document() {
    let driver = FakeDriver::default();
    let mut win = driver.open_app("a", "TextEdit").await.unwrap();
    win.bundle_id = "com.apple.TextEdit".into();
    win.title = "note.RTF".into();
    let mut snap = driver.snapshot_of(win.win).unwrap();
    snap.info = win.clone();
    driver.add_window(snap.clone());
    assert!(driver.format_target(&win, false).await);
    assert!(!driver.format_target(&win, true).await);
    driver.refuse_nth("press_keys", 1);
    driver.press_keys("a", win.win, "cmd+a").await.unwrap();
    assert!(!driver.format_target(&win, true).await);
    driver.press_keys("a", win.win, "cmd+a").await.unwrap();
    assert!(driver.format_target(&win, true).await);
    driver.press_keys("a", win.win, "right").await.unwrap();
    assert!(!driver.format_target(&win, true).await);
    snap.info.title = "other.rtf".into();
    driver.add_window(snap);
    assert!(!driver.format_target(&win, false).await);
}

#[tokio::test]
async fn preview_formatting_requires_a_supported_image() {
    let driver = FakeDriver::default();
    let mut win = driver.open_app("a", "Preview").await.unwrap();
    win.bundle_id = "com.apple.Preview".into();
    for ext in ["png", "JPG", "jpeg", "tiff", "tif", "heic", "pdf", "rtf"] {
        win.title = format!("photo.{ext}");
        let mut snap = driver.snapshot_of(win.win).unwrap();
        snap.info = win.clone();
        driver.add_window(snap);
        assert_eq!(
            driver.format_target(&win, false).await,
            !matches!(ext, "pdf" | "rtf")
        );
        assert!(!driver.format_target(&win, true).await);
    }
}

#[tokio::test]
async fn a_scripted_font_size_reaches_only_a_set_up_rich_text_document() {
    let driver = FakeDriver::default();
    let mut win = driver.open_app("a", "TextEdit").await.unwrap();
    win.bundle_id = "com.apple.TextEdit".into();
    win.title = "note.rtf".into();
    let mut snap = driver.snapshot_of(win.win).unwrap();
    snap.info = win.clone();
    driver.add_window(snap);
    driver.set_font_sizes(win.win, vec![12., 12.]);
    assert!(!driver.scripted_font_size(&win).await);
    assert!(driver.set_font_size(&win, 14).await.is_err());

    driver.set_scripting(win.win, Scripting::Lands);
    assert!(driver.scripted_font_size(&win).await);
    let out = driver.set_font_size(&win, 14).await.unwrap();
    assert_eq!(out.effect, Effect::Unverifiable);
    assert_eq!(driver.font_sizes(&win).await, Some(vec![14., 14.]));

    driver.set_scripting(win.win, Scripting::ChangesNothing);
    driver.set_font_size(&win, 18).await.unwrap();
    assert_eq!(driver.font_sizes(&win).await, Some(vec![14., 14.]));

    driver.set_scripting(win.win, Scripting::Refused);
    assert_eq!(
        driver.set_font_size(&win, 18).await,
        Err(DriverError::Permission("automation".into()))
    );

    let mut plain = win.clone();
    plain.title = "note.txt".into();
    assert!(!driver.scripted_font_size(&plain).await);
}

#[tokio::test]
async fn a_text_selection_lands_only_on_text_the_field_holds() {
    let driver = FakeDriver::default();
    let win = driver.open_app("a", "TextEdit").await.unwrap();
    let mut snap = driver.snapshot_of(win.win).unwrap();
    let field = |idx: u32, token: &str, value: &str, secure: bool| Element {
        selected: false,
        idx,
        token: token.into(),
        role: if secure { "AXTextField" } else { "AXTextArea" }.into(),
        label: String::new(),
        value: Some(value.into()),
        frame: Rect {
            x: 10.0,
            y: 10.0 + f64::from(idx) * 50.0,
            w: 300.0,
            h: 40.0,
        },
        enabled: true,
        focused: false,
        path: String::new(),
        secure,
    };
    snap.elements = vec![
        field(1, "t1", "Shopping\neggs\nmilk", false),
        field(2, "t2", "hunter2", true),
    ];
    driver.add_window(snap.clone());
    let out = driver
        .select_text(&win, &snap.elements[0], "Shopping")
        .await
        .unwrap();
    assert!(out.ok);
    assert_eq!(out.effect, Effect::Confirmed);
    assert_eq!(
        driver.selection(win.win),
        Some(("t1".to_string(), "Shopping".to_string()))
    );
    assert!(
        driver
            .select_text(&win, &snap.elements[0], "bread")
            .await
            .is_err()
    );
    assert!(
        driver
            .select_text(&win, &snap.elements[1], "hunter")
            .await
            .is_err()
    );
    assert_eq!(
        driver.calls().last().map(DriverCall::method),
        Some("select_text")
    );
}
