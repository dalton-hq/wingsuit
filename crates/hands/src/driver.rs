//! The `Driver` trait: everything Wingsuit's agents do to other apps goes through it.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use wingsuit_proto::screen::{Element, MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot};

use crate::error::DriverError;

/// An actionable element: the window it lives in, the driver's token for it
/// (valid until the next snapshot of that window in the same session) and its
/// frame in global screen points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElementRef {
    pub win: WindowRef,
    pub token: String,
    pub frame: Rect,
}

impl ElementRef {
    pub fn from_element(win: WindowRef, element: &Element) -> Self {
        Self {
            win,
            token: element.token.clone(),
            frame: element.frame,
        }
    }
}

/// Read-only evidence of a vertical viewport. Contains neither text nor element labels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollPosition {
    /// First visible UTF-16 offset, when reported by a text view.
    pub start: Option<usize>,
    /// Fraction of the way from top to bottom, in [0, 1].
    pub bar: Option<f64>,
}

impl ScrollPosition {
    /// A viewport may move part of a line before its first visible character changes.
    /// Require one shared signal to move as requested and none to move against it.
    pub fn moved(&self, after: &Self, dy: i32) -> bool {
        let expected = dy.cmp(&0);
        if dy == 0 {
            return false;
        }
        let start = self.start.zip(after.start).map(|(a, b)| a.cmp(&b));
        let bar = match self.bar.zip(after.bar) {
            Some((a, b)) if (0.0..=1.0).contains(&a) && (0.0..=1.0).contains(&b) => {
                a.partial_cmp(&b)
            }
            Some(_) => return false,
            None => None,
        };
        let signals = [start, bar];
        signals.contains(&Some(expected)) && !signals.contains(&Some(expected.reverse()))
    }
}

/// What the driver could prove about an action. Mirrors cua-driver's `effect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// A read-back proved the action landed.
    Confirmed,
    /// The action was sent but nothing could check it (AXPress, scroll, menu
    /// chords). Neither a failure nor a success: verify with the next diff.
    Unverifiable,
    /// The driver suspects it did nothing, or only part of it landed.
    Unconfirmed,
    /// The driver reported no effect we recognise.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionOutcome {
    /// The driver accepted and delivered the action.
    pub ok: bool,
    /// It was delivered without raising or activating the target.
    pub background: bool,
    pub effect: Effect,
    /// Short human-readable note, already stripped of other apps' window names.
    pub detail: String,
}

/// This narrow check is only for the front browser after a visible launch. Whether the app is a
/// browser at all is the caller's question: [`Driver::opens_web`].
pub fn browser_window(win: &WindowInfo) -> bool {
    win.focused && web_window(win)
}

/// Background AX actions require the same window shape, without focus: a bound, titled window
/// an agent can work in whose title marks no private mode. Whether its app opens web links is
/// [`Driver::opens_web`]; the page itself is proved by its one top-level web document.
pub(crate) fn web_window(win: &WindowInfo) -> bool {
    if !win.workable()
        || win.win.pid <= 0
        || win.win.window_id == 0
        || win.title.trim().is_empty()
        || win.title.chars().any(char::is_control)
    {
        return false;
    }
    let title = win.title.to_ascii_lowercase();
    !title
        .split(|c: char| !c.is_alphanumeric())
        .any(|part| matches!(part, "incognito" | "inprivate" | "private"))
}

/// Keep the exact URL for the caller's destination check: a page served over the web or from
/// this Mac. Do not expose non-web documents, credentials, or malformed authority strings.
pub(crate) fn browser_url(value: &str) -> bool {
    let Some(rest) = ["https://", "http://"]
        .iter()
        .find_map(|scheme| value.strip_prefix(scheme))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok_and(|n| n > 0) => host,
        Some(_) => return false,
        None => authority,
    };
    !value
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// A browser window's address field, found by where it is and never by what it is called, so in
/// any language and any browser: the widest text field in the window's toolbar, outside the page.
/// A search box or find bar beside it is narrower. Indices into `elements`: none when the browser
/// shows no address field, several when equally wide ones can't be told apart.
pub fn address_fields(elements: &[Element]) -> Vec<usize> {
    let inside = |e: &Element, role: &str| e.path.split('/').any(|part| part == role);
    let fields: Vec<(usize, f64)> = elements
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.role == "AXTextField" && inside(e, "AXToolbar") && !inside(e, "AXWebArea")
        })
        .map(|(i, e)| (i, e.frame.w))
        .collect();
    let widest = fields.iter().map(|(_, w)| *w).fold(f64::MIN, f64::max);
    fields
        .into_iter()
        .filter(|(_, w)| *w >= widest)
        .map(|(i, _)| i)
        .collect()
}

/// An app on this Mac: what the person reads and its bundle id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub name: String,
    pub bundle_id: String,
}

/// A press other than a plain click, for [`Driver::press_as`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Press {
    /// Opens the item (AXOpen), as a double-click does.
    Double,
    /// Shows the item's context menu (AXShowMenu), as a right-click does.
    Right,
    /// A click with ⌘ held: adds the item to a selection, or takes it out (a link opens in a new
    /// tab).
    Cmd,
    /// A click with ⇧ held: extends a selection to the item.
    Shift,
}

impl Press {
    /// The modifier key a modified click holds: `None` for a double or right click.
    pub fn modifier(self) -> Option<&'static str> {
        match self {
            Press::Double | Press::Right => None,
            Press::Cmd => Some("cmd"),
            Press::Shift => Some("shift"),
        }
    }
}

/// Keep the main-first order, counting mirrored displays at the same bounds only once.
pub(crate) fn distinct_display_frames(frames: impl IntoIterator<Item = Rect>) -> Vec<Rect> {
    let mut distinct = Vec::new();
    for frame in frames {
        if frame.w > 0.
            && frame.h > 0.
            && [frame.x, frame.y, frame.w, frame.h]
                .into_iter()
                .all(f64::is_finite)
            && !distinct.contains(&frame)
        {
            distinct.push(frame);
        }
    }
    distinct
}

/// Background GUI automation. Every action is delivered without activating or
/// raising the target app and without moving the user's cursor.
///
/// `session` names one agent session; implementations keep per-session state
/// (element tokens, connections) apart.
#[async_trait]
pub trait Driver: Send + Sync {
    /// Active display frames in the same global top-left points as windows, main first.
    /// Empty when unknown. Reads only geometry, never pixels.
    fn display_frames(&self) -> Vec<Rect> {
        Vec::new()
    }

    /// Every window, front to back (z-order).
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError>;

    /// Current Space only. A missing window here says nothing about duplicates
    /// on another desktop or a minimized document.
    async fn visible_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        let mut windows = self.list_windows().await?;
        windows.retain(|win| win.on_screen);
        Ok(windows)
    }

    /// The windows an agent can work in: those on screen, and those on a desktop that isn't
    /// showing. It asks every app about every desktop, so it costs more than
    /// [`visible_windows`](Self::visible_windows).
    async fn workable_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        let mut windows = self.list_windows().await?;
        windows.retain(WindowInfo::workable);
        Ok(windows)
    }

    /// The ids of all the windows app `pid` has, shown or not, cheaply: whether one came that
    /// [`visible_windows`](Self::visible_windows) leaves out. `None` when it cannot tell.
    async fn window_ids(&self, _pid: i32) -> Option<std::collections::HashSet<u32>> {
        None
    }

    /// All visible windows, including system prompts, plus at least the hidden
    /// windows of this bundle. Use a full listing when other hidden apps matter.
    async fn windows_including_hidden(
        &self,
        _bundle: &str,
    ) -> Result<Vec<WindowInfo>, DriverError> {
        self.list_windows().await
    }

    /// Running and installed app names.
    async fn list_apps(&self) -> Result<Vec<String>, DriverError>;

    /// Running and installed apps, with their bundle ids. Apps without one are left out.
    async fn apps(&self) -> Result<Vec<App>, DriverError> {
        Ok(Vec::new())
    }

    /// Whether macOS lists `bundle` (in any case) among the apps that open web links:
    /// LaunchServices' `https` handlers, read from its database, never by asking the app. A
    /// window of such an app is a browser window; its one top-level web document is a page.
    fn opens_web(&self, _bundle: &str) -> bool {
        false
    }

    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError>;

    /// Whether the app of `win` has the keyboard focus in a password field, told by the focused element's role alone.
    /// `None` when that does not settle it: the caller reads the window.
    async fn secure_focus(&self, _win: WindowRef) -> Option<bool> {
        None
    }

    /// Whether field `el` of `win` is still where the last read showed it.
    /// A driver that can't tell says no.
    async fn field_stands(&self, _win: &WindowInfo, _el: &Element) -> bool {
        false
    }

    /// Local, exact browser window metadata only. Never log this address
    /// or fall back to a screen read, toolbar draft or page snapshot.
    async fn browser_address(&self, _win: &WindowInfo) -> Option<String> {
        None
    }

    /// For a named website only. When available, put the loaded document URL
    /// in the outer AXWebArea value and omit any pending toolbar search draft.
    /// The address never belongs in a model prompt or trace.
    async fn page_snapshot(
        &self,
        session: &str,
        win: WindowRef,
    ) -> Result<WindowSnapshot, DriverError> {
        self.snapshot(session, win).await
    }

    /// Read the leading table of a verified article. Its cells can be
    /// beyond the ordinary page budget. Always recheck the returned URL.
    async fn article_snapshot(
        &self,
        session: &str,
        win: WindowRef,
    ) -> Result<WindowSnapshot, DriverError> {
        self.page_snapshot(session, win).await
    }

    /// Selects the first `text` inside the text field or text area `el` of `win` (as the last
    /// snapshot showed it), through Accessibility: the app is never activated, and neither the
    /// focus nor the pointer moves. `ok` only when the selection reads back as exactly `text`.
    /// Never in a password field. A menu command or key then acts on that text alone. The
    /// outcome's `detail` is [`selected_detail`]: the selection's font, when the app tells it.
    async fn select_text(
        &self,
        _win: &WindowInfo,
        _el: &Element,
        _text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        Err(DriverError::BackgroundUnsupported("text selection".into()))
    }

    /// Puts the caret right before (`after` false) or right after the first `text` in text
    /// field `el` of `win` (as the last snapshot showed it), through Accessibility, selecting
    /// nothing: a key or typing then acts there. The app is never activated, and neither the
    /// focus nor the pointer moves. `ok` only when the caret reads back there. Never in a
    /// password field.
    async fn caret_at(
        &self,
        _win: &WindowInfo,
        _el: &Element,
        _text: &str,
        _after: bool,
    ) -> Result<ActionOutcome, DriverError> {
        Err(DriverError::BackgroundUnsupported("text selection".into()))
    }

    /// Puts the caret at the end of text field `el` of `win` (as the last snapshot showed it),
    /// through Accessibility, so text typed into it next adds to its text and types over no
    /// selection. The app is never activated, and neither the focus nor the pointer moves.
    /// `Ok(false)` when this driver puts no caret. Never in a password field.
    async fn caret_to_end(&self, _win: &WindowInfo, _el: &Element) -> Result<bool, DriverError> {
        Ok(false)
    }

    /// Where the caret is in text field `el` of `win`, or what it selects: the selection's
    /// location and length in UTF-16 units of the field's value (a caret has length 0). Read
    /// through Accessibility without moving the focus, the selection or the pointer. None when
    /// the app does not tell, or for a password field.
    async fn text_caret(&self, _win: &WindowInfo, _el: &Element) -> Option<(usize, usize)> {
        None
    }

    /// All the words of the web page at `url` in window `win`, from its start to its end, also
    /// those beyond the window. Read through Accessibility: nothing is focused, scrolled or
    /// moved. None when the window shows no such page, or the browser does not tell.
    async fn page_text(&self, _win: WindowRef, _url: &str) -> Option<String> {
        None
    }

    /// Every control and link of the web page at `url` in window `win`, in the page's order, also
    /// those a snapshot's cap leaves out. Read through Accessibility, for telling where they are:
    /// they carry no token. None when the window shows no such page, or the browser does not tell.
    async fn page_controls(&self, _win: WindowRef, _url: &str) -> Option<Vec<Element>> {
        None
    }

    /// The fonts of text area `el`'s text, run by run in order, read through Accessibility
    /// without moving the focus, the selection or the pointer. None when the app does not tell
    /// them, or for a password field.
    async fn text_styles(&self, _win: &WindowInfo, _el: &Element) -> Option<Vec<StyledRun>> {
        None
    }

    async fn click(&self, session: &str, target: &ElementRef)
    -> Result<ActionOutcome, DriverError>;

    /// Click at `(x, y)` in global screen points inside `win`.
    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError>;

    /// Click a screen point with an optional gesture, preserving plain-click drivers.
    async fn click_point_as(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
        press: Option<Press>,
    ) -> Result<ActionOutcome, DriverError> {
        // A left click could play the item instead of opening its menu.
        if press.is_some() {
            return Err(DriverError::BackgroundUnsupported("point gesture".into()));
        }
        self.click_point(session, win, x, y).await
    }

    /// Insert `text` into the element (appends; it does not replace).
    async fn type_text(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError>;

    /// Types `text` with a pause between keys, for a control that reads them one at a time: a
    /// page's closed drop-down (the option's name picks it) or one part of its date or time (the
    /// number replaces it). Sent at once, all but the first key are lost there.
    async fn type_slowly(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.type_text(session, target, text).await
    }

    /// The titles in the menu the app of `win` has open on screen, waiting up to `wait` for one
    /// to open, and closes it. Nothing when none opens. A page's drop-down tells its options only
    /// while it is open, and it stays open only while its window is in front.
    async fn take_open_menu(&self, _win: WindowRef, _wait: std::time::Duration) -> Vec<String> {
        Vec::new()
    }

    /// Type `text` in the lent window independently of the active keyboard layout, with a pause between keys.
    /// A call that fails may have typed a part of it.
    async fn type_front_text(
        &self,
        _session: &str,
        _win: WindowRef,
        _text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        Err(DriverError::BackgroundUnsupported("text in front".into()))
    }

    /// One key (`return`) or a chord (`cmd+z`), sent to `win`.
    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError>;

    /// Sample the exact window and target viewport without capturing pixels or document
    /// contents. Returns None when no unique viewport can be established.
    async fn scroll_position(
        &self,
        _win: &WindowInfo,
        _target: &ElementRef,
    ) -> Option<ScrollPosition> {
        None
    }

    /// Scroll by `dy` lines: negative scrolls down (content moves up), positive scrolls up.
    async fn scroll(
        &self,
        session: &str,
        target: &ElementRef,
        dy: i32,
    ) -> Result<ActionOutcome, DriverError>;

    /// Turns the wheel over the point `at` (global screen points) of window `win`, in the background.
    /// `direction` is "up", "down", "left" or "right": the side whose content comes into view.
    /// `lines` is how far.
    /// The user's pointer never moves, and the driver never verifies what moved.
    /// A driver without a background route refuses.
    async fn scroll_point(
        &self,
        session: &str,
        win: WindowRef,
        at: (f64, f64),
        direction: &str,
        lines: u32,
    ) -> Result<ActionOutcome, DriverError> {
        let _ = (session, win, at, direction, lines);
        Err(DriverError::BackgroundUnsupported("scroll".into()))
    }

    /// Replace the element's value. Used for rollback, because ⌘Z cannot undo
    /// text typed through Accessibility.
    async fn set_value(
        &self,
        session: &str,
        target: &ElementRef,
        value: &str,
    ) -> Result<ActionOutcome, DriverError>;

    /// Whether the Mac's screen is locked, so nothing reaches any app. Asked before each turn.
    async fn screen_locked(&self) -> bool {
        false
    }

    /// Presses the element `press`-wise, by its token, in the background: a double-click opens
    /// it, a right-click shows its context menu, a ⌘- or ⇧-click adds it to a selection or
    /// extends one. A driver without such a route refuses, and a context menu over a covered
    /// window is refused too (it would raise the window).
    async fn press_as(
        &self,
        session: &str,
        target: &ElementRef,
        press: Press,
    ) -> Result<ActionOutcome, DriverError> {
        let _ = (session, target);
        Err(DriverError::BackgroundUnsupported(
            match press {
                Press::Double => "double_click",
                Press::Right => "right_click",
                Press::Cmd | Press::Shift => "modified_click",
            }
            .into(),
        ))
    }

    /// Presses at `from`, moves to `to` and releases there, in window `win`, in the background:
    /// both ends in global screen points. The user's pointer never moves and the window is never
    /// raised. A drag is never verified by the driver: what moved shows in the next read. A
    /// driver without a background route refuses, and so does an app whose drop needs the real
    /// pointer (a drag-and-drop session that does not land in the background).
    async fn drag(
        &self,
        session: &str,
        win: WindowRef,
        from: (f64, f64),
        to: (f64, f64),
    ) -> Result<ActionOutcome, DriverError> {
        let _ = (session, win, from, to);
        Err(DriverError::BackgroundUnsupported("drag".into()))
    }

    /// Launch (or resolve, if running) an app without activating it, and
    /// return its main window.
    async fn open_app(&self, session: &str, app: &str) -> Result<WindowInfo, DriverError>;

    /// PNG of one window (works on covered windows).
    async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError>;

    async fn end_session(&self, session: &str) -> Result<(), DriverError>;

    /// Lets `session`'s later actions be delivered in the foreground (`allowed`), or puts it
    /// back to background only. Only ever after the user said yes to "borrow the screen", and
    /// always switched off again after the one retry. A driver without a foreground route
    /// keeps everything in the background.
    async fn set_foreground_allowed(
        &self,
        session: &str,
        allowed: bool,
    ) -> Result<(), DriverError> {
        let _ = (session, allowed);
        Ok(())
    }

    /// The menu-bar commands of `win`'s app, read without opening a menu or activating the app.
    async fn menu_commands(&self, win: WindowRef) -> Result<Vec<MenuCommand>, DriverError> {
        let _ = win;
        Ok(Vec::new())
    }

    /// Presses the menu item at `path` in `win`'s app, in the background, never activating it.
    async fn press_menu(
        &self,
        session: &str,
        win: WindowRef,
        path: &[String],
    ) -> Result<ActionOutcome, DriverError> {
        let _ = (session, win, path);
        Err(DriverError::BackgroundUnsupported("menus".into()))
    }

    /// Where the menu bar shows the top-level menu `title` of `win`'s app, in global screen
    /// points, when it is known (the ghost cursor points there before a menu press).
    async fn menu_title_frame(&self, win: WindowRef, title: &str) -> Option<Rect> {
        let _ = (win, title);
        None
    }
}

/// One stretch of a text area in one font: its words and the font ("Helvetica-Bold 12 pt").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledRun {
    pub text: String,
    pub font: String,
}

impl StyledRun {
    pub fn new(text: &str, font: &str) -> Self {
        Self {
            text: text.into(),
            font: font.into(),
        }
    }
}

/// What a landed text selection says: its font when the app tells it ("Helvetica-Bold 12 pt"),
/// so a format change can be checked with no picture.
pub fn selected_detail(font: Option<&str>) -> String {
    match font {
        Some(font) if !font.is_empty() => format!("the text is selected; its font is {font}"),
        _ => "the text is selected".into(),
    }
}
