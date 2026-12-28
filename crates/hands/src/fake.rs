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
        /// None records a single left click.
        press: Option<Press>,
        x: f64,
        y: f64,
    },
    TypeText {
        session: String,
        target: ElementRef,
        text: String,
    },
    TypeSlowly {
        session: String,
        target: ElementRef,
        text: String,
    },
    /// Text typed in the window the person lent.
    TypeFrontText {
        /// The session that holds the lend.
        session: String,
        /// The lent window.
        win: WindowRef,
        /// The text as it was sent.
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
    /// The wheel turned over a point.
    ScrollPoint {
        /// The session it ran in.
        session: String,
        /// The window under the point.
        win: WindowRef,
        /// The point, in global screen points.
        at: (f64, f64),
        /// The side whose content comes into view.
        direction: String,
        /// How far.
        lines: u32,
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
            Self::TypeSlowly { .. } => "type_slowly",
            Self::TypeFrontText { .. } => "type_front_text",
            Self::PressKeys { .. } => "press_keys",
            Self::Scroll { .. } => "scroll",
            Self::ScrollPoint { .. } => "scroll_point",
            Self::SetValue { .. } => "set_value",
            Self::PressAs { .. } => "press_as",
            Self::Drag { .. } => "drag",
            Self::OpenApp { .. } => "open_app",
            Self::CapturePng { .. } => "capture_png",
            Self::EndSession { .. } => "end_session",
            Self::SetForegroundAllowed { .. } => "set_foreground_allowed",
            Self::MenuCommands { .. } => "menu_commands",
            Self::PressMenu { .. } => "press_menu",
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
            | Self::SelectText { .. }
            | Self::CaretToEnd { .. }
            | Self::CaretAt { .. } => None,
            Self::Snapshot { session, .. }
            | Self::Click { session, .. }
            | Self::ClickPoint { session, .. }
            | Self::TypeText { session, .. }
            | Self::TypeSlowly { session, .. }
            | Self::TypeFrontText { session, .. }
            | Self::PressKeys { session, .. }
            | Self::Scroll { session, .. }
            | Self::ScrollPoint { session, .. }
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
type ScrollEffect = Arc<dyn Fn(&mut WindowSnapshot, i32) + Send + Sync>;
/// What turning the wheel over a point does, given how many lines it turned.
type WheelEffect = Arc<dyn Fn(u32) + Send + Sync>;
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
    display_frames: Vec<Rect>,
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
    on_scroll: HashMap<WindowRef, ScrollEffect>,
    /// What the wheel over a point of the window does ([`FakeDriver::on_scroll_point`]).
    on_scroll_point: HashMap<WindowRef, WheelEffect>,
    key_effects: HashMap<(WindowRef, String), Effect>,
    /// The text selected in a field, by window: the field's token and the text.
    selections: HashMap<WindowRef, (String, String)>,
    /// The font a selection in a window says it has ([`FakeDriver::set_selection_font`]).
    selection_fonts: HashMap<WindowRef, String>,
    /// The font runs a text area in a window reports ([`FakeDriver::set_text_styles`]).
    text_styles: HashMap<WindowRef, Vec<crate::driver::StyledRun>>,
    /// The whole text of a window's page, by its address ([`FakeDriver::set_page_text`]).
    page_text: HashMap<WindowRef, (String, String)>,
    /// Where the caret is in a window's text fields ([`FakeDriver::set_text_caret`]).
    text_caret: HashMap<WindowRef, (usize, usize)>,
    /// What [`Driver::secure_focus`] answers ([`FakeDriver::set_secure_focus`]).
    secure_focus: Option<bool>,
    /// Where [`Driver::caret_at`] put the caret, in UTF-16 units: typing then goes in there, as
    /// it does in a real text area, and the caret moves on past it.
    typing_at: HashMap<WindowRef, usize>,
    scroll_positions: HashMap<WindowRef, VecDeque<Option<ScrollPosition>>>,
    apps: Vec<String>,
    /// The apps that open web links, as LaunchServices would list them.
    web_apps: Vec<crate::driver::App>,
    /// Installed apps that open no web links, for [`Driver::apps`].
    installed: Vec<crate::driver::App>,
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
    drops_text: HashSet<WindowRef>,
    /// Windows that give every control a new token each time they are read, as the driver does.
    fresh_tokens: HashSet<WindowRef>,
    /// The field with the focus in a window where a value set from outside also lands in that
    /// field, as in Safari's pages: `None` until one has it.
    set_spills: HashMap<WindowRef, Option<String>>,
    /// The menu a window opens when one of its controls is clicked in front.
    menus_open: HashMap<WindowRef, Vec<String>>,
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
        s.windows.insert(snapshot.info.win, snapshot);
    }

    /// Closes `win`, as the app or the user would: it is listed and read no more. Safe inside
    /// an effect, which never brings it back.
    pub fn close_window(&self, win: WindowRef) {
        self.lock().windows.remove(&win);
    }

    /// Replace the display layout, main display first.
    pub fn set_display_frames(&self, frames: Vec<Rect>) {
        self.lock().display_frames = crate::driver::distinct_display_frames(frames);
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

    /// When something in `win` is scrolled, `effect` changes its snapshot, given the lines
    /// scrolled (negative is down).
    pub fn on_scroll(
        &self,
        win: WindowRef,
        effect: impl Fn(&mut WindowSnapshot, i32) + Send + Sync + 'static,
    ) {
        self.lock().on_scroll.insert(win, Arc::new(effect));
    }

    /// Run `effect` with the lines turned whenever the wheel turns over a point of `win`.
    /// It runs outside the fake's lock, so it may give the window another picture.
    pub fn on_scroll_point(&self, win: WindowRef, effect: impl Fn(u32) + Send + Sync + 'static) {
        self.lock().on_scroll_point.insert(win, Arc::new(effect));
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

    /// Moves every window of `app` (by name, any case) to a desktop that isn't showing.
    pub fn set_other_desktop(&self, app: &str) {
        for snap in self.lock().windows.values_mut() {
            if snap.info.app_name.eq_ignore_ascii_case(app) {
                snap.info.on_screen = false;
                snap.info.other_desktop = true;
            }
        }
    }

    /// Set the reported effect of one shortcut in one window. Other keys stay unverifiable.
    pub fn set_key_effect(&self, win: WindowRef, keys: &str, effect: Effect) {
        self.lock()
            .key_effects
            .insert((win, keys.to_owned()), effect);
    }

    /// Consecutive viewport samples, then None. A sample never changes a snapshot.
    pub fn set_scroll_positions(&self, win: WindowRef, positions: Vec<Option<ScrollPosition>>) {
        self.lock().scroll_positions.insert(win, positions.into());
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

    /// The installed apps that open web links, by (name, bundle id): [`Driver::opens_web`] is
    /// true for these alone, and [`Driver::apps`] lists them.
    pub fn set_web_apps(&self, apps: &[(&str, &str)]) {
        self.lock().web_apps = named_apps(apps);
    }

    /// The other installed apps, by (name, bundle id), as [`Driver::apps`] lists them.
    pub fn set_installed(&self, apps: &[(&str, &str)]) {
        self.lock().installed = named_apps(apps);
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

    /// `win` takes typed text and shows none of it, like a web editor that draws its own words
    /// and answers only real keys.
    /// Every read of `win` gives its controls new tokens: one from an earlier read is stale.
    pub fn fresh_tokens(&self, win: WindowRef) {
        self.lock().fresh_tokens.insert(win);
    }

    /// A value set on a field of `win` also replaces the one in the field that has the focus.
    pub fn set_spills(&self, win: WindowRef) {
        self.lock().set_spills.insert(win, None);
    }

    /// A click in front in `win` opens a menu of `titles`, which only [`Driver::take_open_menu`]
    /// tells.
    pub fn opens_menu(&self, win: WindowRef, titles: &[&str]) {
        let titles = titles.iter().map(|t| t.to_string()).collect();
        self.lock().menus_open.insert(win, titles);
    }

    pub fn drops_text(&self, win: WindowRef) {
        self.lock().drops_text.insert(win);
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

    /// The page at `url` in `win` reads as `text` from its start to its end, whatever part of it
    /// the snapshots show.
    pub fn set_page_text(&self, win: WindowRef, url: &str, text: &str) {
        self.lock().page_text.insert(win, (url.into(), text.into()));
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

    /// Whether the keyboard focus is in a password field, as the driver tells it from now on; None: it does not know.
    pub fn set_secure_focus(&self, secure: Option<bool>) {
        self.lock().secure_focus = secure;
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

fn named_apps(apps: &[(&str, &str)]) -> Vec<crate::driver::App> {
    apps.iter()
        .map(|(name, bundle_id)| crate::driver::App {
            name: (*name).into(),
            bundle_id: (*bundle_id).into(),
        })
        .collect()
}

#[async_trait]
impl Driver for FakeDriver {
    fn display_frames(&self) -> Vec<Rect> {
        self.lock().display_frames.clone()
    }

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

    async fn apps(&self) -> Result<Vec<crate::driver::App>, DriverError> {
        self.enter(DriverCall::ListApps).await?;
        let s = self.lock();
        Ok(s.web_apps.iter().chain(&s.installed).cloned().collect())
    }

    fn opens_web(&self, bundle: &str) -> bool {
        self.lock()
            .web_apps
            .iter()
            .any(|app| app.bundle_id.eq_ignore_ascii_case(bundle))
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
            if state.fresh_tokens.contains(&win)
                && let Some(snap) = state.windows.get_mut(&win)
            {
                for e in &mut snap.elements {
                    let (base, read) = e.token.split_once('@').unwrap_or((&e.token, "0"));
                    let read = read.parse::<u32>().unwrap_or_default() + 1;
                    e.token = format!("{base}@{read}");
                }
            }
        }
        let mut snap = self.snapshot_of(win).ok_or_else(|| not_found(win))?;
        snap.t_ns = now_ns();
        Ok(snap)
    }

    async fn browser_address(&self, win: &WindowInfo) -> Option<String> {
        if !self.opens_web(&win.bundle_id) {
            return None;
        }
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

    async fn page_text(&self, win: WindowRef, url: &str) -> Option<String> {
        let state = self.lock();
        let (at, text) = state.page_text.get(&win)?;
        (at == url).then(|| text.clone())
    }

    async fn secure_focus(&self, _win: WindowRef) -> Option<bool> {
        self.lock().secure_focus
    }

    async fn field_stands(&self, win: &WindowInfo, el: &Element) -> bool {
        self.lock().windows.get(&win.win).is_some_and(|now| {
            now.elements
                .iter()
                .any(|e| e.role == el.role && e.frame == el.frame)
        })
    }

    async fn text_caret(&self, win: &WindowInfo, el: &Element) -> Option<(usize, usize)> {
        if el.secure {
            return None;
        }
        self.lock().text_caret.get(&win.win).copied()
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
        if let Some(focus) = self.lock().set_spills.get_mut(&target.win) {
            *focus = Some(target.token.clone());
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

    async fn take_open_menu(&self, win: WindowRef, _wait: std::time::Duration) -> Vec<String> {
        let s = self.lock();
        match s.foreground.is_empty() {
            true => Vec::new(),
            false => s.menus_open.get(&win).cloned().unwrap_or_default(),
        }
    }

    /// Send a single left click at a screen point.
    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError> {
        self.click_point_as(session, win, x, y, None).await
    }

    /// Apply the gesture to the same screen point as a plain click.
    async fn click_point_as(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
        press: Option<Press>,
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::ClickPoint {
                session: session.into(),
                win,
                press,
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
                .and_then(|e| match press {
                    // Separate menu and open effects from ordinary activation.
                    Some(p) => s.on_press_as.get(&(e.token.clone(), p)).cloned(),
                    // A plain click uses the same handler as a numbered click.
                    None => s.on_click.get(&e.token).cloned(),
                });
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
        if self.lock().drops_text.contains(&target.win) {
            self.require_window(target.win)?;
            return Ok(outcome(Effect::Unverifiable, "typed"));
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

    async fn type_front_text(
        &self,
        session: &str,
        win: WindowRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::TypeFrontText {
                session: session.into(),
                win,
                text: text.into(),
            })
            .await?
        {
            return Ok(refused());
        }
        // The real driver types in front only while the person lends the window.
        if !self.foreground_allowed(session) {
            return Err(DriverError::BackgroundUnsupported("text in front".into()));
        }
        self.require_window(win)?;
        Ok(outcome(Effect::Unverifiable, "typed in front"))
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
            let s = self.lock();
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
        let mut state = self.lock();
        if let Some(slot) = state.windows.get_mut(&win) {
            *slot = snap;
        }
        let effect = state
            .key_effects
            .get(&(win, keys.to_owned()))
            .copied()
            .unwrap_or(Effect::Confirmed);
        Ok(outcome(effect, "pressed keys"))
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
        let moves = self.lock().on_scroll.get(&target.win).cloned();
        self.with_element(target, |snap, _| {
            if let Some(moves) = moves {
                moves(snap, dy);
            }
        })?;
        Ok(outcome(Effect::Unverifiable, "scrolled"))
    }

    async fn scroll_point(
        &self,
        session: &str,
        win: WindowRef,
        at: (f64, f64),
        direction: &str,
        lines: u32,
    ) -> Result<ActionOutcome, DriverError> {
        // The call is recorded whether it lands or is refused.
        if !self
            .enter(DriverCall::ScrollPoint {
                session: session.into(),
                win,
                at,
                direction: direction.into(),
                lines,
            })
            .await?
        {
            return Ok(refused());
        }
        self.require_window(win)?;
        let effect = self.lock().on_scroll_point.get(&win).cloned();
        // Only a window with an effect shows anything of it.
        if let Some(effect) = effect {
            effect(lines);
        }
        Ok(outcome(Effect::Unverifiable, "scrolled"))
    }

    async fn type_slowly(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        if !self
            .enter(DriverCall::TypeSlowly {
                session: session.into(),
                target: target.clone(),
                text: text.into(),
            })
            .await?
        {
            return Ok(refused());
        }
        if self.lock().drops_text.contains(&target.win) {
            return Ok(outcome(Effect::Unverifiable, "typed"));
        }
        self.with_element(target, |snap, i| {
            snap.elements[i].value = Some(text.to_string());
        })?;
        Ok(outcome(Effect::Unverifiable, "typed"))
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
        let mut s = self.lock();
        if let Some(focus) = s.set_spills.get_mut(&target.win)
            && let Some(had) = focus.replace(target.token.clone())
            && let Some(snap) = s.windows.get_mut(&target.win)
            && let Some(e) = snap.elements.iter_mut().find(|e| e.token == had)
        {
            e.value = Some(value.to_string());
        }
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
            other_desktop: false,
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
