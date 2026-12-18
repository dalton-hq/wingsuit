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

/// The exact, same-origin web area containing a verified overlay close button.
/// Retain locally for native hit testing only. Do not trace its address.
#[derive(Clone, Debug, PartialEq)]
pub struct WebButtonLayer {
    pub address: String,
    pub frame: Rect,
}

pub(crate) fn web_contains(outer: Rect, inner: Rect) -> bool {
    [outer, inner].iter().all(|r| {
        r.w > 0.
            && r.h > 0.
            && [r.x, r.y, r.w, r.h, r.x + r.w, r.y + r.h]
                .iter()
                .all(|n| n.is_finite())
    }) && outer.x <= inner.x
        && outer.y <= inner.y
        && inner.x + inner.w <= outer.x + outer.w
        && inner.y + inner.h <= outer.y + outer.h
}

impl WebButtonLayer {
    pub(crate) fn substantial(frame: Rect, window: Rect) -> bool {
        frame.w >= window.w * 0.70 && frame.h >= window.h * 0.65
    }

    /// Require literal HTTPS authorities, including any explicit port. Never
    /// equate a sibling host, a path prefix or an address from a toolbar.
    pub(crate) fn permits(&self, page: &str, window: Rect, label: &str, button: Rect) -> bool {
        fn authority(address: &str) -> Option<&str> {
            address
                .strip_prefix("https://")?
                .split(['/', '?', '#'])
                .next()
        }
        matches!(label, "Close ad" | "Close advertisement")
            && browser_url(page)
            && browser_url(&self.address)
            && !self.address.contains(['?', '#'])
            && page != self.address
            && authority(page)
                .zip(authority(&self.address))
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            && web_contains(window, self.frame)
            && Self::substantial(self.frame, window)
            && web_contains(self.frame, button)
    }

    pub(crate) fn covers_page(&self, page: Rect, window: Rect) -> bool {
        let f = self.frame;
        web_contains(page, f)
            && f.x == page.x.max(window.x)
            && f.y == page.y.max(window.y)
            && f.x + f.w == (page.x + page.w).min(window.x + window.w)
            && f.y + f.h == (page.y + page.h).min(window.y + window.h)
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

/// Which background path delivered a document command. Safe to trace without
/// copying driver summaries or document information.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FormatRoute {
    Shortcut,
    Menu,
    TextRange,
    /// The app's scripting interface: an exact change, sent without activating the app.
    AppleEvents,
}

/// Only the document formats for which the pilot has a guarded operation.
pub(crate) fn format_supported(win: &WindowInfo, require_selection: bool) -> bool {
    let Some((_, suffix)) = win.title.rsplit_once('.') else {
        return false;
    };
    match win.bundle_id.as_str() {
        "com.apple.TextEdit" => suffix.eq_ignore_ascii_case("rtf"),
        "com.apple.Preview" if !require_selection => matches!(
            suffix.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "tiff" | "tif" | "heic"
        ),
        _ => false,
    }
}

/// A stale WindowServer entry must be absent from a complete, independently
/// resolved list of this process's AXWindows. Missing IDs are not evidence.
pub(crate) fn preview_peers_absent(
    candidate: &WindowInfo,
    hidden: &[WindowRef],
    live: impl IntoIterator<Item = Option<u32>>,
) -> bool {
    if !candidate.on_screen
        || candidate.bundle_id != "com.apple.Preview"
        || candidate.win.pid <= 0
        || candidate.win.window_id == 0
        || hidden.is_empty()
        || hidden.iter().any(|peer| {
            peer.pid != candidate.win.pid || peer.window_id == 0 || *peer == candidate.win
        })
    {
        return false;
    }
    let mut ids = std::collections::HashSet::new();
    for id in live {
        let Some(id) = id else { return false };
        if id == 0 || !ids.insert(id) {
            return false;
        }
    }
    ids.contains(&candidate.win.window_id)
        && hidden.iter().all(|peer| !ids.contains(&peer.window_id))
}

/// Local metadata for a visible Finder file. Never include in traces.
#[derive(Clone, PartialEq, Eq)]
pub struct FinderFile {
    pub filename: String,
    pub url: String,
}

/// Only a visible Finder window can supply a directory URL.
pub fn finder_window(win: &WindowInfo) -> bool {
    win.on_screen
        && win.win.pid > 0
        && win.win.window_id != 0
        && win.app_name == "Finder"
        && win.bundle_id == "com.apple.finder"
        && !win.title.trim().is_empty()
}

/// This narrow check is only for the front browser after a visible launch.
pub fn browser_window(win: &WindowInfo) -> bool {
    win.focused && web_window(win)
}

/// Background AX actions require the same verified browser, without focus.
pub(crate) fn web_window(win: &WindowInfo) -> bool {
    if !win.on_screen
        || win.win.pid <= 0
        || win.win.window_id == 0
        || win.title.trim().is_empty()
        || win.title.chars().any(char::is_control)
    {
        return false;
    }
    let title = win.title.to_ascii_lowercase();
    let private = title
        .split(|c: char| !c.is_alphanumeric())
        .any(|part| matches!(part, "incognito" | "inprivate" | "private"));
    !private
        && matches!(
            (
                win.bundle_id.to_ascii_lowercase().as_str(),
                win.app_name.as_str()
            ),
            ("com.apple.safari", "Safari")
                | ("com.google.chrome", "Google Chrome" | "Chrome")
                | ("org.mozilla.firefox", "Firefox")
                | ("company.thebrowser.browser", "Arc")
                | ("com.brave.browser", "Brave Browser" | "Brave")
                | ("com.microsoft.edgemac", "Microsoft Edge" | "Edge")
                | ("company.thebrowser.dia", "Dia")
        )
}

/// Keep the exact URL for the caller's destination check. Do not expose
/// non-web documents, credentials, or malformed authority strings.
pub(crate) fn browser_url(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("https://") else {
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

/// Background GUI automation. Every action is delivered without activating or
/// raising the target app and without moving the user's cursor.
///
/// `session` names one agent session; implementations keep per-session state
/// (element tokens, connections) apart.
#[async_trait]
pub trait Driver: Send + Sync {
    /// Every window, front to back (z-order).
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError>;

    /// Current Space only. A missing window here says nothing about duplicates
    /// on another desktop or a minimized document.
    async fn visible_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        let mut windows = self.list_windows().await?;
        windows.retain(|win| win.on_screen);
        Ok(windows)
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

    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError>;

    /// Local, exact browser window metadata only. Never log this address
    /// or fall back to a screen read, toolbar draft or page snapshot.
    async fn browser_address(&self, _win: &WindowInfo) -> Option<String> {
        None
    }

    /// Press exactly the verified web button, never the point under it.
    /// The caller's lease and cancellation guard runs at the native commit.
    /// Unsupported platforms refuse this operation without a click fallback.
    async fn press_web_button(
        &self,
        _win: &WindowInfo,
        _address: &str,
        _label: &str,
        _frame: Rect,
        _current: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<ActionOutcome, DriverError> {
        Err(DriverError::BackgroundUnsupported("web button".into()))
    }

    /// Separate authority for a verified viewport overlay. A page-level button
    /// press never accepts a nested document, even one on the same origin.
    async fn press_web_layer_button(
        &self,
        _win: &WindowInfo,
        _address: &str,
        _layer: &WebButtonLayer,
        _label: &str,
        _frame: Rect,
        _current: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<ActionOutcome, DriverError> {
        Err(DriverError::BackgroundUnsupported(
            "web layer button".into(),
        ))
    }

    /// For a named website only. When available, put the loaded document URL
    /// in the outer AXWebArea value and omit any pending toolbar search draft.
    /// A bound same-origin dismissal layer can carry a second local URL.
    /// Neither document address belongs in a model prompt or trace.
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

    /// The exact Finder window's AXDocument. None if the attribute is not
    /// supplied. Never guess from a row, the title or a path control.
    async fn finder_document(&self, _win: &WindowInfo) -> Result<Option<String>, DriverError> {
        Ok(None)
    }

    /// All file rows of one entirely visible Finder list. A row never
    /// authorizes access to sibling files or walking the parent folder.
    async fn finder_visible_files(&self, _win: &WindowInfo) -> Option<Vec<FinderFile>> {
        None
    }

    /// The local AXDocument URL for this exact TextEdit or Preview window.
    /// Never infer a file from a title, log the URL, or send it to a model.
    async fn document_url(&self, _win: &WindowInfo) -> Option<String> {
        None
    }

    /// A second, process-scoped window listing after opening an image.
    /// Include hidden windows so the caller can still check for duplicates.
    /// This never launches or activates Preview and cannot attest to a file.
    async fn preview_windows(&self) -> Option<Vec<WindowInfo>> {
        None
    }

    /// True only if the requested Preview window exists and all competing
    /// offscreen WindowServer IDs are demonstrably absent from AXWindows.
    async fn preview_has_no_peers(&self, _win: &WindowInfo, _hidden: &[WindowRef]) -> bool {
        false
    }

    /// The complete contents of the named plain-text document, with whitespace intact.
    /// A display snapshot alone may be clipped or trimmed and cannot be used to rewrite it.
    /// None if the driver cannot attest to the window, field or complete value.
    async fn document_text(&self, _win: &WindowInfo) -> Option<String> {
        None
    }

    /// Read-only evidence may come from a non-main window if its exact identity
    /// can be attested. Never use this result as authorization to edit or save.
    async fn read_only_document(&self, win: &WindowInfo) -> Option<String> {
        self.document_text(win).await
    }

    /// The app's main window is this saved TextEdit RTF or Preview image, with no sheet.
    /// When requested, also verify the full, nonempty TextEdit body is selected.
    async fn format_target(&self, _win: &WindowInfo, _require_selection: bool) -> bool {
        false
    }

    /// Point sizes indexed by UTF-16 offset for a short, verified TextEdit
    /// document. No text or font names leave the native read.
    async fn font_sizes(&self, _win: &WindowInfo) -> Option<Vec<f64>> {
        None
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

    /// Insert `text` into the element (appends; it does not replace).
    async fn type_text(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError>;

    /// One key (`return`) or a chord (`cmd+z`), sent to `win`.
    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError>;

    /// Whether [`set_font_size`](Self::set_font_size) can reach this saved TextEdit RTF: the
    /// route exists and macOS has not refused it. Asks nobody, so it never shows a prompt.
    async fn scripted_font_size(&self, _win: &WindowInfo) -> bool {
        false
    }

    /// Sets every character of `win`'s document to `points` through the app's scripting
    /// interface, without activating it. TextEdit's Bigger and Smaller only work while it is
    /// the active app; this works in the background. The first use may show macOS's one-time
    /// Automation consent prompt. The effect is unverifiable: read the sizes back.
    async fn set_font_size(
        &self,
        _win: &WindowInfo,
        _points: u32,
    ) -> Result<ActionOutcome, DriverError> {
        Err(DriverError::NotFound("no scripting route".into()))
    }

    /// A guarded TextEdit or Preview formatting command. Save always uses
    /// `press_keys` so that the driver can verify its effect on disk.
    async fn press_format_keys(
        &self,
        session: &str,
        win: &WindowInfo,
        keys: &str,
    ) -> Result<(ActionOutcome, FormatRoute), DriverError> {
        self.press_keys(session, win.win, keys)
            .await
            .map(|out| (out, FormatRoute::Shortcut))
    }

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
