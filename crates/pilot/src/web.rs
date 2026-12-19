//! Web pages the agent opens with its `go` action, and the checks around them.
//!
//! The agent loop picks the address; this module keeps it honest: https only, the page
//! verified by its loaded address before anything acts on it, [`Opener`] handing the address
//! to the browser in the background unless the person asked to see it.
//!
//! An address the person asks for is their own browsing, in their own browser: Wingsuit itself
//! sends nothing off this Mac. Local only covers what Wingsuit sends.

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use tokio::process::Command;
use tokio::time::timeout;
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowSnapshot};
use wingsuit_proto::secret;

use crate::{agent::AgentCtx, copy, drive::edit, files, step::StepOutcome};

/// A browser the user can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Browser {
    Safari,
    Chrome,
    Firefox,
    Arc,
    Brave,
    Edge,
    Dia,
}

/// A request that only needs a page opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebRequest {
    /// The full `http(s)` address.
    pub url: String,
    /// The browser the words named; `None` is the user's default.
    pub browser: Option<Browser>,
}

/// Prefer the loaded top-level document URL. An unfocused browser toolbar
/// supplies it on drivers without AXWebArea.url. Never trust a page field.
pub(crate) fn https_address<'a>(snap: &'a WindowSnapshot, win: &WindowInfo) -> Option<&'a str> {
    checked_address(snap, win).ok()
}

fn top_level_document(e: &Element) -> bool {
    e.role == "AXWebArea" && e.path.split('/').filter(|p| *p == "AXWebArea").count() == 1
}

/// The overlap of two rectangles with positive area.
fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let (x0, y0) = (a.x.max(b.x), a.y.max(b.y));
    let (x1, y1) = ((a.x + a.w).min(b.x + b.w), (a.y + a.h).min(b.y + b.h));
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    })
}

/// The part of a browser window that shows the page itself: the one top-level document, cut
/// to the window and to the scroll area that clips it, so a screenshot cut to it never shows
/// the tabs, the address bar or a panel of the browser's own. `None` when there is no single
/// document, or when anything outside the page still shows inside the area: a scrolled document
/// with no viewport to bound it reaches up under the browser's bars.
pub(crate) fn document_area(snap: &WindowSnapshot) -> Option<Rect> {
    document_cut(snap).ok()
}

/// [`document_area`], or why there is none, in a word the trace may keep: `no_document`,
/// `two_documents`, `under_bars`, `off_window`, `outside_shows` (with the role of what shows).
pub(crate) fn document_cut(snap: &WindowSnapshot) -> Result<Rect, String> {
    let mut roots = snap.elements.iter().filter(|e| top_level_document(e));
    let root = roots.next().ok_or("no_document")?;
    if roots.next().is_some() {
        return Err("two_documents".into());
    }
    let under = |e: &Element, parent: &str| {
        e.path
            .strip_prefix(parent)
            .is_some_and(|rest| rest.starts_with('/'))
    };
    // Paths name roles, not nodes: every element on the document's path is taken as an
    // ancestor, and every scroll area among them clips it.
    let above = |e: &Element| under(root, &e.path);
    let views: Vec<&Element> = snap
        .elements
        .iter()
        .filter(|e| e.role == "AXScrollArea" && above(e) && e.frame.intersects(&root.frame))
        .collect();
    let window = snap.info.frame;
    if views.is_empty() && (root.frame.y < window.y || root.frame.x < window.x) {
        return Err("under_bars".into());
    }
    let mut area = overlap(root.frame, window).ok_or("off_window")?;
    for view in &views {
        area = overlap(area, view.frame).ok_or("off_window")?;
    }
    let outside: Vec<&Element> = snap
        .elements
        .iter()
        .filter(|&e| {
            !std::ptr::eq(e, root)
                && !under(e, &root.path)
                && !above(e)
                && !views.iter().any(|v| under(e, &v.path))
        })
        .collect();
    // The browser's own controls over the page (a sidebar, a find bar): each one moves the
    // area's edge past it, on the side that keeps the most of the page.
    let whole = area.w * area.h;
    while let Some(e) = outside.iter().find(|e| overlaps(e.frame, area)) {
        // Without a viewport the page may run under the browser's bars, which may show parts
        // the tree doesn't list: nothing is cut, and there is no area.
        if views.is_empty() {
            return Err(format!("outside_shows:{}", e.role));
        }
        area = past(area, e.frame).ok_or_else(|| format!("outside_shows:{}", e.role))?;
        if area.w * area.h < whole * MIN_PAGE_SHARE {
            return Err(format!("outside_shows:{}", e.role));
        }
    }
    Ok(area)
}

/// The page's geometry for the trace, as numbers and roles only (no labels or addresses): the
/// top-level documents' frames, the viewports around the first, and the browser's own
/// elements that overlap it.
pub(crate) fn page_geometry(snap: &WindowSnapshot) -> String {
    let f = |r: Rect| format!("{:.0},{:.0},{:.0},{:.0}", r.x, r.y, r.w, r.h);
    let roots: Vec<&Element> = snap
        .elements
        .iter()
        .filter(|e| top_level_document(e))
        .collect();
    let Some(root) = roots.first() else {
        return "no_document".into();
    };
    let under = |e: &Element, parent: &str| {
        e.path
            .strip_prefix(parent)
            .is_some_and(|rest| rest.starts_with('/'))
    };
    let views = snap
        .elements
        .iter()
        .filter(|e| e.role == "AXScrollArea" && under(root, &e.path))
        .map(|e| f(e.frame))
        .collect::<Vec<_>>();
    let outside = snap
        .elements
        .iter()
        .filter(|e| {
            !std::ptr::eq(*e, *root)
                && !under(e, &root.path)
                && !under(root, &e.path)
                && e.frame.intersects(&root.frame)
        })
        .take(12)
        .map(|e| format!("{}@{}", e.role, f(e.frame)))
        .collect::<Vec<_>>();
    format!(
        "win={} docs={} root={} views=[{}] outside=[{}]",
        f(snap.info.frame),
        roots.len(),
        f(root.frame),
        views.join(" "),
        outside.join(" ")
    )
}

/// Overlap by more than [`EDGE`] each way. Frames that meet are often a point into each other
/// (Dia's sidebar rows end at x 252 and its page starts at 251): that is touching.
fn overlaps(a: Rect, b: Rect) -> bool {
    overlap(a, b).is_some_and(|o| o.w > EDGE && o.h > EDGE)
}

/// Points of rounding where two frames meet.
const EDGE: f64 = 2.0;

/// What is left of a page area once it is cut past a control: the most of it with no part
/// of `control`, or `None` when nothing is.
fn past(area: Rect, control: Rect) -> Option<Rect> {
    let (right, bottom) = (area.x + area.w, area.y + area.h);
    let (c_right, c_bottom) = (control.x + control.w, control.y + control.h);
    [
        // Its left edge past the control's right, its right edge before the control's left,
        // and the same for the top and the bottom.
        Rect {
            x: c_right,
            w: right - c_right,
            ..area
        },
        Rect {
            w: control.x - area.x,
            ..area
        },
        Rect {
            y: c_bottom,
            h: bottom - c_bottom,
            ..area
        },
        Rect {
            h: control.y - area.y,
            ..area
        },
    ]
    .into_iter()
    .filter(|r| r.w > 0. && r.h > 0.)
    .max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)))
}

/// The least of a page's area a cut past the browser's controls may keep: below it, the
/// picture would be the browser more than the page.
const MIN_PAGE_SHARE: f64 = 0.4;

/// Keep rejection reasons safe to record. Never log addresses, titles or field values.
pub(crate) fn checked_address<'a>(
    snap: &'a WindowSnapshot,
    win: &WindowInfo,
) -> Result<&'a str, &'static str> {
    if !snap.info.on_screen {
        return Err("window_hidden");
    }
    if snap.info.win != win.win || snap.info.bundle_id != win.bundle_id {
        return Err("window_changed");
    }
    if snap.info.title != win.title {
        return Err("title_changed");
    }
    if crate::sysprompt::asks_to_allow(snap) {
        return Err("permission_prompt");
    }
    let inside = |e: &Element, role: &str| e.path.split('/').any(|part| part == role);
    let mut bars = snap.elements.iter().filter(|e| {
        e.role == "AXTextField"
            && inside(e, "AXToolbar")
            && !inside(e, "AXWebArea")
            && matches!(
                e.label.to_ascii_lowercase().as_str(),
                "smart search field" | "address and search bar" | "address bar"
            )
    });
    let bar = bars.next();
    if bars.next().is_some() {
        return Err("toolbar_ambiguous");
    }
    match bar {
        Some(bar) if bar.focused => return Err("toolbar_editing"),
        Some(bar) if bar.secure || !bar.enabled => return Err("toolbar_unavailable"),
        Some(_) => {}
        // A browser that shows no address bar (Dia) still reports the page's own address on its
        // top-level document, and that address alone verifies the page. Elsewhere a window
        // without one is a tab still loading, and an app's own web view is no browser page.
        None if Browser::from_bundle_id(&win.bundle_id).is_some_and(|b| !b.shows_address_bar()) => {
        }
        None => return Err("toolbar_missing"),
    }
    let mut roots = snap.elements.iter().filter(|e| top_level_document(e));
    let root = roots.next().ok_or("document_missing")?;
    if roots.next().is_some() {
        return Err("document_ambiguous");
    }
    let loaded = root.value.as_deref();
    let shown = bar.and_then(|bar| bar.value.as_deref());
    // During navigation the old document can still be actionable while a new
    // address is already in the toolbar. Wait for them to agree. Safari may
    // instead show only a domain or no value at all when the bar is collapsed.
    if let (Some(loaded), Some(shown)) = (loaded, shown)
        && (wingsuit_hands::cua::toolbar_host_conflicts(loaded, shown)
            || (shown.contains("://") && !same_address(loaded, shown)))
    {
        return Err("toolbar_disagrees");
    }
    loaded
        .or(shown)
        .filter(|url| url.starts_with("https://"))
        .ok_or("https_unverified")
}

/// A word without the quotes and punctuation around it.
fn bare(token: &str) -> &str {
    let t = token.trim_start_matches(['"', '\'', '(', '“', '‘']);
    let t = t.trim_end_matches(['.', ',', '!', '?', ';', ':', '"', '\'', '…', '”', '’']);
    // A closing bracket that opens inside the word belongs to it ("…/Set_(game)").
    if t.contains('(') {
        t
    } else {
        t.trim_end_matches(')')
    }
}

impl Browser {
    /// What the user reads.
    pub fn name(self) -> &'static str {
        match self {
            Browser::Safari => "Safari",
            Browser::Chrome => "Chrome",
            Browser::Firefox => "Firefox",
            Browser::Arc => "Arc",
            Browser::Brave => "Brave",
            Browser::Edge => "Edge",
            Browser::Dia => "Dia",
        }
    }

    /// The application's name, for `open -a`.
    pub(crate) fn app(self) -> &'static str {
        match self {
            Browser::Chrome => "Google Chrome",
            Browser::Brave => "Brave Browser",
            Browser::Edge => "Microsoft Edge",
            _ => self.name(),
        }
    }

    /// The browser a model named: by what the user reads ("Chrome"), its application name
    /// ("Google Chrome") or its bundle id, in any case.
    pub fn named(name: &str) -> Option<Browser> {
        let name = name.trim();
        Self::ALL.into_iter().find(|b| {
            [b.name(), b.app(), b.bundle_id()]
                .iter()
                .any(|n| n.eq_ignore_ascii_case(name))
        })
    }

    pub(crate) fn from_bundle_id(id: &str) -> Option<Browser> {
        Self::ALL
            .into_iter()
            .find(|b| b.bundle_id().eq_ignore_ascii_case(id))
    }

    pub(crate) const ALL: [Self; 7] = [
        Self::Safari,
        Self::Chrome,
        Self::Firefox,
        Self::Arc,
        Self::Brave,
        Self::Edge,
        Self::Dia,
    ];

    pub(crate) fn bundle_id(self) -> &'static str {
        match self {
            Self::Safari => "com.apple.Safari",
            Self::Chrome => "com.google.Chrome",
            Self::Firefox => "org.mozilla.firefox",
            Self::Arc => "company.thebrowser.Browser",
            Self::Brave => "com.brave.Browser",
            Self::Edge => "com.microsoft.edgemac",
            Self::Dia => "company.thebrowser.dia",
        }
    }

    /// Whether its windows show accessibility an address bar. Dia's do not: a window holds only
    /// the page, whose own address the browser reports on the document (read 2026-12-17). In the
    /// others a window without one is a tab still loading.
    pub(crate) fn shows_address_bar(self) -> bool {
        !matches!(self, Self::Dia)
    }
}

impl WebRequest {
    /// The verified loaded URL. Keep the actual destination after a known
    /// redirect so the subsequent action is pinned to that document.
    pub(crate) fn loaded_address<'a>(
        &self,
        snap: &'a WindowSnapshot,
        win: &WindowInfo,
    ) -> Option<&'a str> {
        let browser = Browser::from_bundle_id(&win.bundle_id)?;
        if self.browser.is_some_and(|b| b != browser) {
            return None;
        }
        let address = https_address(snap, win)?;
        matches_destination(&self.url, address).then_some(address)
    }

    /// Once an action has been planned, a fresh redirect is a change.
    pub(crate) fn matches_exactly(&self, snap: &WindowSnapshot, win: &WindowInfo) -> bool {
        self.loaded_address(snap, win)
            .is_some_and(|url| same_address(&self.url, url))
    }

    /// A title racing a visible launch can justify one more observation.
    /// Require the requested URL on the document itself, even when the
    /// browser normally supports a toolbar-only fallback. The caller must
    /// still match the new title against an independent window enumeration.
    pub(crate) fn launch_document(&self, snap: &WindowSnapshot, win: &WindowInfo) -> bool {
        let seen = &snap.info;
        wingsuit_hands::driver::browser_window(win)
            && wingsuit_hands::driver::browser_window(seen)
            && seen.win == win.win
            && seen.bundle_id == win.bundle_id
            && seen.app_name == win.app_name
            && seen.frame == win.frame
            && self.matches_exactly(snap, seen)
            && snap.elements.iter().any(|e| {
                top_level_document(e)
                    && !e.secure
                    && e.path.starts_with("AXWindow/")
                    && e.path.ends_with("/AXWebArea")
                    && e.value.is_some()
            })
    }

    /// The address's host, as the user would say it: no `www.`.
    pub fn host(&self) -> &str {
        let rest = self.url.split_once("://").map_or("", |(_, rest)| rest);
        let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        host.strip_prefix("www.").unwrap_or(host)
    }
}

/// Keep ports, case-sensitive paths, queries and fragments intact. No URL
/// supplied by page content is used for matching.
pub(crate) fn https_parts(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    Some((host, path.strip_prefix('/').unwrap_or(path)))
}

fn same_address(expected: &str, loaded: &str) -> bool {
    let (Some((host, path)), Some((actual, tail))) = (https_parts(expected), https_parts(loaded))
    else {
        return false;
    };
    host.eq_ignore_ascii_case(actual) && path == tail
}

/// The only extra component here is a new nonempty fragment. This is
/// evidence for inspecting a possible cover, never permission to use a page.
pub(crate) fn added_fragment(expected: &str, loaded: &str) -> bool {
    !expected.contains('#')
        && loaded
            .split_once('#')
            .is_some_and(|(base, fragment)| !fragment.is_empty() && same_address(expected, base))
}

/// Whether `loaded` is on the site `expected` names: both https, the same host (case aside,
/// with or without a leading `www.`) and the same port. The path, query and fragment may
/// differ. This is evidence only for a page Wingsuit itself just opened, never for a page the
/// person already had.
pub(crate) fn same_site(expected: &str, loaded: &str) -> bool {
    let (Some((host, _)), Some((actual, _))) = (https_parts(expected), https_parts(loaded)) else {
        return false;
    };
    let bare = |h: &str| {
        let h = h.to_ascii_lowercase();
        h.strip_prefix("www.").map(str::to_owned).unwrap_or(h)
    };
    !host.contains('@') && !actual.contains('@') && !host.is_empty() && bare(host) == bare(actual)
}

/// Whether `loaded` is a page within the page `asked` names: the same https host (case aside)
/// and port, and a path that goes on from the asked path at a `/`. The asked path must be more
/// than the site's root, with no query or fragment: `/games/tango/` holds
/// `/games/tango/results/`, never `/games/tango-archive/`, and `/` holds nothing.
pub(crate) fn within(asked: &str, loaded: &str) -> bool {
    let (Some((host, path)), Some((actual, tail))) = (https_parts(asked), https_parts(loaded))
    else {
        return false;
    };
    let base = path.trim_end_matches('/');
    !host.contains('@')
        && host.eq_ignore_ascii_case(actual)
        && !base.is_empty()
        && !path.contains(['?', '#'])
        && tail
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The tabs Wingsuit opened lately, by the page each was asked for: the window it is in and the
/// address it was verified at. Asked for the same page again, Wingsuit works that tab rather
/// than opening another one, while the tab still shows that address or a page within the one
/// asked for ([`Worked::left_at`]). A tab the person had keeps the exact-address rule.
#[derive(Default)]
pub(crate) struct Worked(std::collections::VecDeque<WorkedTab>);

struct WorkedTab {
    asked: String,
    win: wingsuit_proto::screen::WindowRef,
    address: String,
    at: tokio::time::Instant,
}

impl Worked {
    /// How long a tab Wingsuit opened stays the page asked for. Left longer, it can show a
    /// stale page (yesterday's puzzle), and a fresh tab loads the current one.
    pub(crate) const FRESH: Duration = Duration::from_secs(15 * 60);
    const KEEP: usize = 16;

    /// Notes that the page asked as `asked` was verified at `address` in `win`, now.
    pub(crate) fn remember(
        &mut self,
        asked: &str,
        win: wingsuit_proto::screen::WindowRef,
        address: &str,
    ) {
        self.0
            .retain(|tab| !(tab.win == win && same_address(&tab.asked, asked)));
        self.0.push_front(WorkedTab {
            asked: asked.to_owned(),
            win,
            address: address.to_owned(),
            at: tokio::time::Instant::now(),
        });
        self.0.truncate(Self::KEEP);
    }

    fn lately(&self, asked: &str) -> impl Iterator<Item = &WorkedTab> {
        self.0
            .iter()
            .filter(move |tab| tab.at.elapsed() < Self::FRESH && same_address(&tab.asked, asked))
    }

    /// The windows where Wingsuit opened the page asked as `asked` lately.
    pub(crate) fn windows(&self, asked: &str) -> Vec<wingsuit_proto::screen::WindowRef> {
        self.lately(asked).map(|tab| tab.win).collect()
    }

    /// Whether `win`'s tab, now at `address`, is the one Wingsuit opened lately for `asked`:
    /// still at the address it was verified at, or at a page within the one asked for.
    pub(crate) fn left_at(
        &self,
        asked: &str,
        win: wingsuit_proto::screen::WindowRef,
        address: &str,
    ) -> bool {
        self.lately(asked).any(|tab| {
            tab.win == win && (same_address(&tab.address, address) || within(asked, address))
        })
    }
}

/// A redirect is not blanket permission to act on another origin or path.
/// Beyond the exact address, allow only a bare home page that lands on its
/// `www.` twin or back. Changed paths, queries, fragments, ports and hosts
/// stay unverified.
pub(crate) fn matches_destination(expected: &str, loaded: &str) -> bool {
    if same_address(expected, loaded) {
        return true;
    }
    let (Some((host, "")), Some((actual, ""))) = (https_parts(expected), https_parts(loaded))
    else {
        return false;
    };
    let (host, actual) = (host.to_ascii_lowercase(), actual.to_ascii_lowercase());
    host != actual
        && !host.contains(['@', ':'])
        && (actual.strip_prefix("www.") == Some(host.as_str())
            || host.strip_prefix("www.") == Some(actual.as_str()))
}

// ---------------------------------------------------------------- opening

/// The rule's name in `decide.rule`.
pub const RULE: &str = "web";

/// Only an interactive request can ask LaunchServices to bring its destination forward.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenMode {
    #[default]
    Background,
    Visible,
}

impl OpenMode {
    pub(crate) fn args(self, app: Option<&str>) -> Option<Vec<String>> {
        let mut args = Vec::new();
        if self == Self::Background {
            args.push("-g".to_owned());
        }
        if let Some(app) = app {
            // `open` has no end-of-options marker. Accept application names only,
            // never paths, option-like strings or control characters.
            if app.trim().is_empty()
                || app.trim_start().starts_with('-')
                || app.contains('/')
                || app.contains(char::is_control)
                || matches!(app, "." | "..")
            {
                return None;
            }
            args.extend(["-a".to_owned(), app.to_owned()]);
        }
        Some(args)
    }
}

/// Hands a validated destination to LaunchServices. No shell reads its arguments.
#[async_trait]
pub trait Opener: Send + Sync {
    /// Opens `url` in `browser` (or the default browser).
    async fn open(&self, url: &str, browser: Option<Browser>, mode: OpenMode)
    -> Result<(), String>;

    /// Reveals a running application without resubmitting its file or URL.
    async fn show_app(&self, _app: &str) -> Result<(), String> {
        Err("this opener cannot show applications".into())
    }

    /// Present the exact requested window. An app-wide reveal can surface a
    /// different document, so an opener without this capability must decline.
    async fn show_window(&self, _win: &WindowInfo) -> Result<(), String> {
        Err("this opener cannot show a specific window".into())
    }

    /// True only when the requested window is exposed on the current Space.
    /// A missing window or an unavailable stack cannot authorize a raise.
    async fn window_exposed(&self, _win: &WindowInfo) -> Result<bool, String> {
        Err("this opener cannot check window order".into())
    }

    /// Openers that dispatch to a blocking worker must check again on that worker.
    async fn show_window_if(
        &self,
        win: &WindowInfo,
        current: Box<dyn Fn() -> bool + Send>,
    ) -> Result<(), String> {
        if !current() {
            return Err("window presentation interrupted".into());
        }
        self.show_window(win).await
    }

    /// Opens the file at `path` in `app` (or the default handler).
    async fn open_file(
        &self,
        _path: &Path,
        _app: Option<&str>,
        _mode: OpenMode,
    ) -> Result<(), String> {
        Err("this opener opens no files".into())
    }

    /// The user's default browser, when it is one of these.
    async fn default_browser(&self) -> Option<Browser> {
        None
    }
}

/// How long `open` (or the preference read) gets to return.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// LaunchServices through `/usr/bin/open`, with `-g` for background work.
#[derive(Debug, Default)]
pub struct MacOpener;

#[async_trait]
impl Opener for MacOpener {
    async fn open(
        &self,
        url: &str,
        browser: Option<Browser>,
        mode: OpenMode,
    ) -> Result<(), String> {
        let args = open_args(url, browser, mode).ok_or("invalid web address")?;
        run("/usr/bin/open", &args).await.map(drop)
    }

    async fn show_app(&self, app: &str) -> Result<(), String> {
        let args = OpenMode::Visible
            .args(Some(app))
            .ok_or("invalid application name")?;
        run("/usr/bin/open", &args).await.map(drop)
    }

    #[cfg(target_os = "macos")]
    async fn show_window(&self, win: &WindowInfo) -> Result<(), String> {
        self.show_window_if(win, Box::new(|| true)).await
    }

    #[cfg(target_os = "macos")]
    async fn window_exposed(&self, win: &WindowInfo) -> Result<bool, String> {
        let win = win.clone();
        tokio::task::spawn_blocking(move || wingsuit_hands::ax::window_exposed(&win))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())
    }

    #[cfg(target_os = "macos")]
    async fn show_window_if(
        &self,
        win: &WindowInfo,
        current: Box<dyn Fn() -> bool + Send>,
    ) -> Result<(), String> {
        let win = win.clone();
        tokio::task::spawn_blocking(move || {
            wingsuit_hands::ax::raise_window_if(&win, Duration::from_millis(150), current)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
    }

    async fn open_file(
        &self,
        path: &Path,
        app: Option<&str>,
        mode: OpenMode,
    ) -> Result<(), String> {
        let args = files::open_args(path, app, mode).ok_or("invalid file or application name")?;
        run("/usr/bin/open", &args).await.map(drop)
    }

    async fn default_browser(&self) -> Option<Browser> {
        let home = std::env::var("HOME").ok()?;
        let plist = format!(
            "{home}/Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist"
        );
        let args = ["-extract", "LSHandlers", "json", "-o", "-", &plist].map(String::from);
        let json = run("/usr/bin/plutil", &args).await.ok()?;
        default_from_handlers(&json)
    }
}

/// The one web address the agent asked to open, as the web rule would open it: https only,
/// with no user or password in it and naming no secret. `None` for anything else.
pub(crate) fn agent_address(url: &str) -> Option<WebRequest> {
    let url = url.trim();
    // An address is one word: its path and query words ("reset-password", "otp=…") count.
    let words = url.replace(|c: char| !c.is_alphanumeric(), " ");
    if url.is_empty() || url.contains(char::is_whitespace) || secret::names_secret(&words) {
        return None;
    }
    let url = url_of(url, true)?;
    // A plain-http address is asked for over https, the only way a go opens a page; one on this
    // Mac or its network (localhost, a numeric host) stays out.
    let url = match url.strip_prefix("http://") {
        Some(rest) => {
            let host = rest.split(['/', '?', '#', ':']).next().unwrap_or_default();
            let numeric = host.split('.').all(|l| l.parse::<u8>().is_ok());
            if host == "localhost" || numeric {
                return None;
            }
            format!("https://{rest}")
        }
        None => url,
    };
    url.starts_with("https://")
        .then_some(WebRequest { url, browser: None })
}

/// Whether the words hold a web address ("example.com", "https://…"), by its shape alone.
pub(crate) fn names_address(text: &str) -> bool {
    text.split_whitespace()
        .any(|word| url_of(bare(word), false).is_some())
}

/// Whether `url` is on a site the words name as an address ("example.com", "https://…"): the
/// same host, with or without "www.", or a page under it.
pub(crate) fn names_site(text: &str, url: &str) -> bool {
    fn site(host: &str) -> String {
        let host = host.to_ascii_lowercase();
        host.strip_prefix("www.")
            .map_or(host.clone(), str::to_owned)
    }
    let Some((host, _)) = https_parts(url) else {
        return false;
    };
    let host = site(host);
    text.split_whitespace()
        .filter_map(|word| url_of(bare(word), false))
        .filter_map(|named| https_parts(&named).map(|(named, _)| site(named)))
        .any(|named| host == named || host.ends_with(&format!(".{named}")))
}

/// Browser privacy indicators are separate title components. Don't treat
/// articles discussing private browsing as a browser mode.
/// A browser window in private mode, by its title. Its pages are never read,
/// captured or acted on.
pub(crate) fn private_browser_window(win: &WindowInfo) -> bool {
    Browser::from_bundle_id(&win.bundle_id).is_some()
        && (private_window(&win.title)
            || matches!(
                win.title.trim().to_ascii_lowercase().as_str(),
                "private browsing" | "private window" | "incognito" | "inprivate"
            ))
}

pub(crate) fn private_window(title: &str) -> bool {
    let title = title.trim().to_ascii_lowercase();
    [" — ", " - ", " – "].iter().any(|separator| {
        title.rsplit_once(separator).is_some_and(|(_, suffix)| {
            matches!(
                suffix,
                "private browsing" | "private window" | "incognito" | "inprivate"
            )
        })
    })
}

/// The caller has identified one matching page. Revalidate it before and after
/// raising exactly its window. A wrong tab with the same title must not be used.
pub(crate) async fn reveal_page(
    ctx: &AgentCtx,
    opener: &dyn Opener,
    win: &WindowInfo,
    address: &str,
    utterance: u64,
    label: &str,
) -> Result<WindowSnapshot, StepOutcome> {
    let changed = || StepOutcome::Failed(copy::DRIVE_PAGE_CHANGED.into());
    if ctx.cfg.headless
        || ctx.cfg.dry_run
        || !ctx.cfg.blackout_list().allows(&win.bundle_id)
        || !crate::sysprompt::usable(win)
        || Browser::from_bundle_id(&win.bundle_id).is_none()
    {
        return Err(changed());
    }
    if private_window(&win.title) {
        return Err(StepOutcome::Failed(
            "That page is in a private window, so I left it alone.".into(),
        ));
    }
    // The lookup already verified the page. Show the public destination
    // before bringing it forward, then check again after the cancellable lead.
    let paused = ctx.gate.watch();
    let cancel = ctx.cancel.clone();
    let still_current = move || {
        let gate = paused.borrow();
        !*gate && !gate.has_changed() && !cancel.is_cancelled()
    };
    if !crate::step::preview_open(ctx, utterance, label).await || !still_current() {
        return Err(StepOutcome::Cancelled);
    }
    let check = || async {
        ctx.gate.wait().await;
        if !edit::leased(ctx, win.win) {
            return Err(changed());
        }
        let snap = ctx
            .driver
            .page_snapshot(&ctx.session, win.win)
            .await
            .map_err(|_| changed())?;
        if https_address(&snap, win) != Some(address)
            || ctx.gate.is_paused()
            || !edit::leased(ctx, win.win)
        {
            return Err(changed());
        }
        Ok(snap)
    };
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => Err(StepOutcome::Cancelled),
        result = async {
            check().await?;
            let span = ctx.tracer.start(wingsuit_trace::names::DRIVER_ACTION)
                .utterance(utterance).agent(&ctx.name);
            let shown = opener.show_window_if(win, Box::new(still_current.clone())).await;
            span.attr("action", serde_json::json!("open"))
                .attr("reused", serde_json::json!(true))
                .attr("ok", serde_json::json!(shown.is_ok()))
                .end();
            if !still_current() {
                return Err(StepOutcome::Cancelled);
            }
            shown.map_err(|_| StepOutcome::Failed(
                "I couldn't bring that browser window forward, so I stopped.".into()
            ))?;
            check().await
        } => result,
    }
}

/// Runs one system tool with its arguments (no shell) and returns what it printed.
async fn run(tool: &str, args: &[String]) -> Result<String, String> {
    let child = Command::new(tool).args(args).kill_on_drop(true).output();
    let out = timeout(OPEN_TIMEOUT, child)
        .await
        .map_err(|_| "timed out".to_string())?
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn open_args(url: &str, browser: Option<Browser>, mode: OpenMode) -> Option<Vec<String>> {
    if !url.starts_with("https://") && !url.starts_with("http://") || url.contains(char::is_control)
    {
        return None;
    }
    let mut args = mode.args(browser.map(Browser::app))?;
    args.push(url.to_owned());
    Some(args)
}

/// The browser LaunchServices' handler list (as JSON) gives web pages to. With no entry for
/// `https` it is Safari; `None` for a browser not in [`Browser`], or a list that won't read.
pub(crate) fn default_from_handlers(json: &str) -> Option<Browser> {
    let handlers: Vec<serde_json::Value> = serde_json::from_str(json).ok()?;
    let https = handlers
        .iter()
        .find(|h| h["LSHandlerURLScheme"].as_str() == Some("https"));
    match https {
        Some(h) => Browser::from_bundle_id(h["LSHandlerRoleAll"].as_str()?),
        None => Some(Browser::Safari),
    }
}

// ---------------------------------------------------------------- wikipedia

// ---------------------------------------------------------------- addresses

/// Top-level domains read as a web address. Endings that are more often a file name (`md`,
/// `rs`, `py`, `zip`, `mov`, …) are left out.
const TLDS: [&str; 66] = [
    "com", "org", "net", "io", "ai", "app", "dev", "co", "edu", "gov", "mil", "info", "biz", "me",
    "tv", "xyz", "tech", "so", "gg", "sh", "ly", "uk", "us", "ca", "de", "fr", "es", "it", "nl",
    "se", "no", "fi", "dk", "ch", "at", "be", "pl", "pt", "ie", "il", "in", "jp", "cn", "kr", "au",
    "nz", "br", "mx", "ar", "ru", "za", "eu", "asia", "news", "blog", "shop", "store", "online",
    "site", "cloud", "page", "wiki", "design", "studio", "fyi", "to",
];
/// Endings that also name files ("wingsuit.app", "deploy.sh"): an address only with a scheme,
/// `www.` or a path.
const FILE_LIKE: [&str; 4] = ["app", "sh", "so", "pl"];
/// Endings that name files as often as sites ("logo.ai", "read.me"): an address with a scheme,
/// `www.` or a path, or when the words are about the web: a browser or a tab, "website", or
/// a verb that goes somewhere ([`GO_THERE`]).
const FILE_OR_SITE: [&str; 3] = ["ai", "info", "me"];

fn url_of(word: &str, webby: bool) -> Option<String> {
    let lower = word.to_ascii_lowercase();
    let scheme = ["https://", "http://"]
        .into_iter()
        .find(|s| lower.starts_with(s));
    let rest = &word[scheme.map_or(0, str::len)..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    // A user or password in the address is a secret: not ours to pass on.
    if authority.contains('@') || (scheme.is_none() && tail.contains("://")) {
        return None;
    }
    let authority = authority.to_ascii_lowercase();
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, true),
        Some(_) => return None,
        None => (authority.as_str(), false),
    };
    let labels: Vec<&str> = host.split('.').collect();
    let well_formed = labels
        .iter()
        .all(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    if !well_formed {
        return None;
    }
    let numeric = labels.len() == 4 && labels.iter().all(|l| l.parse::<u8>().is_ok());
    let local = (host == "localhost" && (port || scheme.is_some())) || numeric;
    if !local {
        let tld = *labels.last()?;
        if labels.len() < 2 || (scheme.is_none() && !TLDS.contains(&tld)) {
            return None;
        }
        let file = FILE_LIKE.contains(&tld) || (!webby && FILE_OR_SITE.contains(&tld));
        if file && scheme.is_none() && labels[0] != "www" && tail.is_empty() {
            return None;
        }
    }
    let scheme = scheme.unwrap_or(if local { "http://" } else { "https://" });
    Some(format!("{scheme}{authority}{tail}"))
}

#[cfg(test)]
mod tests {
    use super::Browser::{Arc, Brave, Chrome, Dia, Edge, Safari};
    use super::*;

    #[test]
    fn a_browser_is_named_by_its_name_its_app_or_its_bundle_id() {
        assert_eq!(Browser::named("safari"), Some(Safari));
        assert_eq!(Browser::named(" Google Chrome "), Some(Chrome));
        assert_eq!(Browser::named("chrome"), Some(Chrome));
        assert_eq!(Browser::named("Brave Browser"), Some(Brave));
        assert_eq!(Browser::named("company.thebrowser.Browser"), Some(Arc));
        assert_eq!(Browser::named("DIA"), Some(Dia));
        assert_eq!(Browser::named("TextEdit"), None);
        assert_eq!(Browser::named(""), None);
    }

    #[test]
    fn a_home_page_may_land_on_its_www_twin_and_nothing_else() {
        // Any site, no list: a bare home page and its `www.` host are one page.
        assert!(matches_destination(
            "https://example.org",
            "https://www.example.org/"
        ));
        assert!(matches_destination(
            "https://www.example.org/",
            "https://example.org"
        ));
        // A path, another host, another scheme or a search that became an article are not.
        assert!(!matches_destination(
            "https://example.org/a",
            "https://www.example.org/a"
        ));
        assert!(!matches_destination(
            "https://example.org",
            "https://www.example.com"
        ));
        assert!(!matches_destination(
            "https://example.org",
            "http://www.example.org"
        ));
        assert!(!matches_destination(
            "https://en.wikipedia.org/wiki/Special:Search?search=Owls",
            "https://en.wikipedia.org/wiki/Owls"
        ));
    }

    #[test]
    fn the_same_site_is_its_host_with_or_without_www() {
        let asked = "https://www.puzzle-binairo.com/";
        for (landed, same) in [
            ("https://www.puzzle-binairo.com/binairo-6x6-easy/", true),
            ("https://puzzle-binairo.com/", true),
            ("https://WWW.Puzzle-Binairo.com/en/", true),
            ("https://www.puzzle-binairo.com", true),
            ("http://www.puzzle-binairo.com/", false),
            ("https://www.puzzle-binairo.com.evil.org/", false),
            ("https://evil.org/www.puzzle-binairo.com/", false),
            ("https://www.puzzle-binairo.com@evil.org/", false),
            ("https://www.puzzle-binairo.com:8443/", false),
            ("https://games.puzzle-binairo.com/", false),
        ] {
            assert_eq!(same_site(asked, landed), same, "{landed}");
        }
        assert!(!same_site("http://example.com/", "https://example.com/"));
    }

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    fn node(role: &str, path: &str, frame: Rect) -> Element {
        Element {
            selected: false,
            idx: 0,
            token: String::new(),
            role: role.into(),
            label: String::new(),
            value: None,
            frame,
            enabled: true,
            focused: false,
            path: path.into(),
            secure: false,
        }
    }

    const VIEW: &str = "AXWindow/AXSplitGroup/AXTabGroup/AXGroup/AXScrollArea";

    /// Safari, scrolled down: the document's frame starts far above the window
    /// and runs far below it. Only its scroll area shows.
    fn scrolled_safari(elements: Vec<Element>) -> WindowSnapshot {
        let mut all = vec![
            node("AXWindow", "AXWindow", rect(0., 0., 800., 600.)),
            node(
                "AXTextField",
                "AXWindow/AXToolbar/AXTextField",
                rect(200., 30., 400., 24.),
            ),
            node(
                "AXRadioButton",
                "AXWindow/AXGroup/AXRadioButton",
                rect(0., 70., 200., 28.),
            ),
            node("AXScrollArea", VIEW, rect(0., 100., 800., 500.)),
            node(
                "AXScrollBar",
                &format!("{VIEW}/AXScrollBar"),
                rect(785., 100., 15., 500.),
            ),
            node(
                "AXWebArea",
                &format!("{VIEW}/AXWebArea"),
                rect(0., -900., 800., 3000.),
            ),
            node(
                "AXLink",
                &format!("{VIEW}/AXWebArea/AXLink"),
                rect(40., 200., 80., 20.),
            ),
        ];
        all.extend(elements);
        WindowSnapshot {
            info: WindowInfo {
                win: wingsuit_proto::screen::WindowRef {
                    pid: 9,
                    window_id: 90,
                },
                app_name: "Safari".into(),
                bundle_id: "com.apple.Safari".into(),
                title: "Words".into(),
                frame: rect(0., 0., 800., 600.),
                on_screen: true,
                focused: true,
            },
            elements: all,
            t_ns: 1,
        }
    }

    #[test]
    fn the_page_area_is_the_document_cut_to_its_viewport() {
        let snap = scrolled_safari(vec![]);
        assert_eq!(document_area(&snap), Some(rect(0., 100., 800., 500.)));
    }

    #[test]
    fn an_unscrolled_page_with_no_viewport_is_its_own_frame_in_the_window() {
        let mut snap = scrolled_safari(vec![]);
        snap.elements
            .retain(|e| !matches!(e.role.as_str(), "AXScrollArea" | "AXScrollBar"));
        snap.elements
            .iter_mut()
            .filter(|e| e.role == "AXWebArea")
            .for_each(|e| e.frame = rect(0., 100., 800., 700.));
        assert_eq!(document_area(&snap), Some(rect(0., 100., 800., 500.)));
    }

    /// Without the viewport that clips it, a scrolled document reaches up
    /// over the tabs and the address bar: nothing may be cut from it.
    #[test]
    fn a_page_that_reaches_under_the_browsers_bars_has_no_area() {
        let mut scrolled = scrolled_safari(vec![]);
        scrolled
            .elements
            .retain(|e| !matches!(e.role.as_str(), "AXScrollArea" | "AXScrollBar"));
        assert_eq!(document_area(&scrolled), None);
        let mut nudged = scrolled_safari(vec![]);
        nudged
            .elements
            .retain(|e| !matches!(e.role.as_str(), "AXScrollArea" | "AXScrollBar"));
        nudged
            .elements
            .iter_mut()
            .filter(|e| e.role == "AXWebArea")
            .for_each(|e| e.frame = rect(0., 60., 800., 3000.));
        assert_eq!(document_area(&nudged), None);
    }

    /// A panel of the browser's own over the page (a sidebar, a find bar) is cut away: the
    /// area's nearest edge moves past it, so the cut never shows it.
    #[test]
    fn browser_controls_over_the_page_are_cut_away() {
        let panel = node(
            "AXButton",
            "AXWindow/AXSplitGroup/AXGroup/AXButton",
            rect(10., 300., 120., 24.),
        );
        assert_eq!(
            document_area(&scrolled_safari(vec![panel])),
            Some(rect(130., 100., 670., 500.))
        );
        // A find bar along the bottom moves the bottom edge up.
        let find = node(
            "AXTextField",
            "AXWindow/AXGroup/AXTextField",
            rect(300., 560., 300., 30.),
        );
        assert_eq!(
            document_area(&scrolled_safari(vec![find])),
            Some(rect(0., 100., 800., 460.))
        );
        // Controls all over the page leave too little of it: no area.
        let left = node(
            "AXButton",
            "AXWindow/AXGroup/AXButton",
            rect(0., 100., 380., 500.),
        );
        let right = node(
            "AXButton",
            "AXWindow/AXGroup/AXButton",
            rect(420., 100., 380., 500.),
        );
        assert_eq!(document_area(&scrolled_safari(vec![left, right])), None);
    }

    /// Dia, as read on 2026-12-18: no viewport, and the sidebar's rows end one point into the
    /// page (x 252 against 251). Frames that meet are touching: the page has its area.
    #[test]
    fn dias_sidebar_touching_the_page_leaves_its_area() {
        let mut snap = scrolled_safari(vec![]);
        snap.info.frame = rect(0., 39., 1800., 1072.);
        snap.info.bundle_id = "company.thebrowser.dia".into();
        let row = "AXWindow/AXGroup/AXOutline/AXRow";
        snap.elements = vec![
            node("AXWindow", "AXWindow", rect(0., 39., 1800., 1072.)),
            node(
                "AXDisclosureTriangle",
                &format!("{row}/AXDisclosureTriangle"),
                rect(-1., 227., 253., 36.),
            ),
            node(
                "AXRadioButton",
                &format!("{row}/AXRadioButton"),
                rect(-1., 525., 253., 43.),
            ),
            node(
                "AXButton",
                &format!("{row}/AXButton"),
                rect(-1., 900., 253., 43.),
            ),
            node(
                "AXWebArea",
                "AXWindow/AXGroup/AXGroup/AXWebArea",
                rect(251., 86., 1544., 1020.),
            ),
        ];
        assert_eq!(document_area(&snap), Some(rect(251., 86., 1544., 1020.)));
        // A row reaching well into the page is the browser's own over it: no area.
        snap.elements[2].frame = rect(-1., 525., 300., 43.);
        assert_eq!(
            document_cut(&snap),
            Err("outside_shows:AXRadioButton".into())
        );
    }

    #[test]
    fn why_there_is_no_area_is_said_in_a_word() {
        let mut none = scrolled_safari(vec![]);
        none.elements.retain(|e| e.role != "AXWebArea");
        assert_eq!(document_cut(&none), Err("no_document".into()));
        let left = node(
            "AXButton",
            "AXWindow/AXGroup/AXButton",
            rect(0., 100., 380., 500.),
        );
        let right = node(
            "AXButton",
            "AXWindow/AXGroup/AXButton",
            rect(420., 100., 380., 500.),
        );
        assert_eq!(
            document_cut(&scrolled_safari(vec![left, right])),
            Err("outside_shows:AXButton".into())
        );
        assert_eq!(
            document_cut(&scrolled_safari(vec![])),
            Ok(rect(0., 100., 800., 500.))
        );
    }

    #[test]
    fn no_single_top_level_document_means_no_area() {
        let mut none = scrolled_safari(vec![]);
        none.elements.retain(|e| e.role != "AXWebArea");
        assert_eq!(document_area(&none), None);
        let second = node(
            "AXWebArea",
            "AXWindow/AXSplitGroup/AXTabGroup/AXGroup/AXWebArea",
            rect(0., 100., 400., 500.),
        );
        assert_eq!(document_area(&scrolled_safari(vec![second])), None);
        // A frame inside the page is part of the page, not a second document.
        let frame = node(
            "AXWebArea",
            &format!("{VIEW}/AXWebArea/AXGroup/AXWebArea"),
            rect(40., 300., 300., 200.),
        );
        assert_eq!(
            document_area(&scrolled_safari(vec![frame])),
            Some(rect(0., 100., 800., 500.))
        );
    }

    #[test]
    fn open_arguments_show_only_an_interactive_destination() {
        use OpenMode::{Background, Visible};
        assert_eq!(
            open_args("https://example.com", Some(Chrome), Visible).unwrap(),
            ["-a", "Google Chrome", "https://example.com"]
        );
        assert_eq!(
            open_args("https://example.com", None, Visible).unwrap(),
            ["https://example.com"]
        );
        assert_eq!(Visible.args(Some("Notes")).unwrap(), ["-a", "Notes"]);
        for bad in ["", "  -a", "-n", "../Terminal", "A\nB"] {
            assert_eq!(Visible.args(Some(bad)), None);
            assert_eq!(Background.args(Some(bad)), None);
        }
        for bad in ["-a", "file:///etc/passwd", "example.com", "https://a\nb"] {
            assert_eq!(open_args(bad, None, Visible), None);
        }
        assert_eq!(
            open_args("https://example.com", None, Background).unwrap(),
            ["-g", "https://example.com"]
        );
        assert_eq!(
            open_args("https://example.com", Some(Chrome), Background).unwrap(),
            ["-g", "-a", "Google Chrome", "https://example.com"]
        );
        assert_eq!(
            open_args("https://example.com", Some(Brave), Background).unwrap()[2],
            "Brave Browser"
        );
        assert_eq!(
            open_args("https://example.com", Some(Edge), Background).unwrap()[2],
            "Microsoft Edge"
        );
    }

    #[test]
    fn the_default_browser_is_read_from_the_handler_list() {
        let chrome = r#"[{"LSHandlerURLScheme":"mailto","LSHandlerRoleAll":"com.apple.mail"},
            {"LSHandlerURLScheme":"https","LSHandlerRoleAll":"com.google.chrome"}]"#;
        assert_eq!(default_from_handlers(chrome), Some(Chrome));
        let dia = r#"[{"LSHandlerURLScheme":"https","LSHandlerRoleAll":"company.thebrowser.dia"}]"#;
        assert_eq!(default_from_handlers(dia), Some(Dia));
        let none = r#"[{"LSHandlerContentType":"public.html","LSHandlerRoleAll":"x"}]"#;
        assert_eq!(default_from_handlers(none), Some(Safari));
        let other = r#"[{"LSHandlerURLScheme":"https","LSHandlerRoleAll":"com.example.other"}]"#;
        assert_eq!(default_from_handlers(other), None);
        assert_eq!(default_from_handlers("not json"), None);
    }

    fn dia_node(role: &str, label: &str, path: &str, value: Option<&str>) -> Element {
        Element {
            selected: false,
            idx: 0,
            token: String::new(),
            role: role.into(),
            label: label.into(),
            value: value.map(Into::into),
            frame: wingsuit_proto::screen::Rect::default(),
            enabled: true,
            focused: false,
            path: path.into(),
            secure: false,
        }
    }

    fn dia_window(elements: Vec<Element>) -> WindowSnapshot {
        WindowSnapshot {
            info: WindowInfo {
                win: wingsuit_proto::screen::WindowRef {
                    pid: 9,
                    window_id: 80650,
                },
                app_name: "Dia".into(),
                bundle_id: "company.thebrowser.dia".into(),
                title: "Tango | LinkedIn".into(),
                frame: wingsuit_proto::screen::Rect::default(),
                on_screen: true,
                focused: true,
            },
            elements,
            t_ns: 1,
        }
    }

    /// Dia shows accessibility no address bar, only the page; the browser itself reports the
    /// page's address on its top-level document, so that address verifies the page. Anything
    /// less settled than one https document still does not.
    #[test]
    fn a_window_without_an_address_bar_is_verified_by_its_document() {
        const GAME: &str = "https://www.linkedin.com/games/tango";
        let page = |url: Option<&str>| dia_node("AXWebArea", "Tango", "AXWindow/AXWebArea", url);
        let button = dia_node("AXButton", "Start", "AXWindow/AXWebArea/AXButton", None);
        let snap = dia_window(vec![page(Some(GAME)), button.clone()]);
        assert_eq!(checked_address(&snap, &snap.info), Ok(GAME));
        for (elements, reason) in [
            (vec![page(None), button.clone()], "https_unverified"),
            (
                vec![page(Some("http://example.org/")), button.clone()],
                "https_unverified",
            ),
            (
                vec![page(Some(GAME)), page(Some(GAME))],
                "document_ambiguous",
            ),
            (vec![button.clone()], "document_missing"),
        ] {
            let snap = dia_window(elements);
            assert_eq!(checked_address(&snap, &snap.info), Err(reason));
        }
        let mut editing = dia_node(
            "AXTextField",
            "address bar",
            "AXWindow/AXToolbar/AXTextField",
            Some(GAME),
        );
        editing.focused = true;
        let snap = dia_window(vec![page(Some(GAME)), editing]);
        assert_eq!(
            checked_address(&snap, &snap.info),
            Err("toolbar_editing"),
            "an address bar the user is typing in still stops it"
        );
        let mut loading = dia_window(vec![page(Some(GAME)), button.clone()]);
        loading.info.app_name = "Safari".into();
        loading.info.bundle_id = "com.apple.Safari".into();
        assert_eq!(
            checked_address(&loading, &loading.info),
            Err("toolbar_missing"),
            "a Safari tab without its address bar is still loading"
        );
        let mut app = dia_window(vec![page(Some(GAME)), button]);
        app.info.app_name = "Slack".into();
        app.info.bundle_id = "com.tinyspeck.slackmacgap".into();
        assert_eq!(
            checked_address(&app, &app.info),
            Err("toolbar_missing"),
            "an app's own web view is not a browser page"
        );
    }

    /// The agent's own `go`: one plain https address, as the web rule would open it.
    #[test]
    fn the_agent_opens_only_one_plain_https_address() {
        for (asked, opened) in [
            ("https://example.com/pricing", "https://example.com/pricing"),
            (
                "  https://en.wikipedia.org/wiki/Octopus ",
                "https://en.wikipedia.org/wiki/Octopus",
            ),
            ("example.com", "https://example.com"),
            ("www.example.com/a?b=1#c", "https://www.example.com/a?b=1#c"),
            // A plain-http address is asked for over https: the only way a go opens a page.
            (
                "http://httpbin.org/forms/post",
                "https://httpbin.org/forms/post",
            ),
            ("HTTP://Example.com", "https://example.com"),
        ] {
            assert_eq!(
                agent_address(asked),
                Some(WebRequest {
                    url: opened.into(),
                    browser: None
                }),
                "{asked}"
            );
        }
        for asked in [
            "",
            "http://localhost:3000",
            "http://192.168.1.4/admin",
            "localhost:3000",
            "https://me:hunter2@example.com",
            "https://example.com/a b",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "notes.txt",
            "https://example.com/reset-password",
            "example.com and other.org",
        ] {
            assert_eq!(agent_address(asked), None, "{asked:?}");
        }
    }

    /// In local-only mode the agent may open only a site the person's own words named, or a
    /// page under it.
    #[test]
    fn a_site_counts_as_named_only_when_the_words_give_it() {
        for (said, url) in [
            (
                "check the pro plan price on example.com",
                "https://example.com/pricing",
            ),
            (
                "check the pro plan price on example.com.",
                "https://www.example.com/pricing",
            ),
            ("what does www.example.com say", "https://example.com/"),
            (
                "what's on https://news.example.com/today",
                "https://news.example.com/x",
            ),
        ] {
            assert!(names_site(said, url), "{said} {url}");
        }
        // A site said by name only is no address: no list of nicknames stands in for one.
        for (said, url) in [
            (
                "look up octopus on wikipedia",
                "https://en.wikipedia.org/wiki/Octopus",
            ),
            (
                "check the pro plan price on example.com",
                "https://example.com.evil.org/",
            ),
            (
                "check the pro plan price on example.com",
                "https://other.org/",
            ),
            ("check the pro plan price", "https://example.com/pricing"),
            ("open notes.txt", "https://notes.txt/"),
            ("what does news.example.com say", "https://example.com/"),
            ("check example.com", "http://example.com/"),
        ] {
            assert!(!names_site(said, url), "{said} {url}");
        }
    }
}
