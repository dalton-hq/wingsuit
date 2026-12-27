//! Web pages the agent opens with its `go` action, and the checks around them.
//!
//! The agent loop picks the address; this module keeps it honest: https only, the page
//! verified by its loaded address before anything acts on it, [`Opener`] handing the address
//! to the browser in the background unless the person asked to see it.
//!
//! An address the person asks for is their own browsing, in their own browser: Wingsuit itself
//! sends nothing off this Mac. Local only covers what Wingsuit sends.

use std::time::Duration;

use async_trait::async_trait;
use tokio::process::Command;
use tokio::time::timeout;
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowSnapshot};
use wingsuit_proto::secret;

use crate::{agent::AgentCtx, copy, drive::edit, step::StepOutcome};

/// A browser: an app on this Mac that opens web links, as macOS lists them
/// (`Driver::opens_web`), whatever it is called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Browser {
    pub bundle_id: String,
    /// What the person reads.
    pub name: String,
}

/// A request that only needs a page opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebRequest {
    /// The full `http(s)` address.
    pub url: String,
    /// The browser the words named; `None` is the user's default.
    pub browser: Option<Browser>,
}

/// The address of the page `win` shows: the web, this Mac's network, a file. Prefer the loaded
/// top-level document URL. An unfocused browser toolbar supplies it on drivers without
/// AXWebArea.url. Never trust a page field.
pub(crate) fn page_address<'a>(snap: &'a WindowSnapshot, win: &WindowInfo) -> Option<&'a str> {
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
    if views.is_empty() {
        // Without a viewport the document may run under browser bars the tree only partly
        // describes. A document filling the window can instead have just the Mac's window
        // buttons over it. Check every overlap against the original area before cutting off
        // that strip, including controls that would disappear with the first button.
        let mut top = area.y;
        for e in outside.iter().filter(|e| overlaps(e.frame, area)) {
            if root.frame != window || !window_button(e, window) {
                return Err(format!("outside_shows:{}", e.role));
            }
            top = top.max(e.frame.y + e.frame.h + EDGE);
        }
        let h = area.h - (top - area.y);
        if h < area.h * MIN_PAGE_SHARE {
            return Err("outside_shows:AXButton".into());
        }
        return Ok(Rect { y: top, h, ..area });
    }
    // The browser's own controls over the page (a sidebar, a find bar): each one moves the
    // area's edge past it, on the side that keeps the most of the page.
    let whole = area.w * area.h;
    while let Some(e) = outside.iter().find(|e| overlaps(e.frame, area)) {
        area = past(area, e.frame).ok_or_else(|| format!("outside_shows:{}", e.role))?;
        if area.w * area.h < whole * MIN_PAGE_SHARE {
            return Err(format!("outside_shows:{}", e.role));
        }
    }
    Ok(area)
}

/// A traffic light is a small direct child of the window in its top-left corner.
/// A similarly named button in a toolbar or sidebar cannot establish a safe crop.
fn window_button(e: &Element, window: Rect) -> bool {
    let f = e.frame;
    e.role == "AXButton"
        && e.path == "AXWindow/AXButton"
        && wingsuit_hands::cua::WINDOW_BUTTONS
            .iter()
            .any(|(_, name)| e.label == *name)
        && f.w <= 24.
        && f.h <= 24.
        && f.x >= window.x
        && f.y >= window.y
        && f.x + f.w <= window.x + 96.
        && f.y + f.h <= window.y + 48.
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
    if !snap.info.workable() {
        return Err("window_hidden");
    }
    if snap.info.win != win.win || snap.info.bundle_id != win.bundle_id {
        return Err("window_changed");
    }
    if snap.info.title != win.title {
        return Err("title_changed");
    }
    let fields = wingsuit_hands::driver::address_fields(&snap.elements);
    if fields.len() > 1 {
        return Err("toolbar_ambiguous");
    }
    let bar = fields.first().map(|i| &snap.elements[*i]);
    match bar {
        Some(bar) if bar.focused => return Err("toolbar_editing"),
        Some(bar) if bar.secure || !bar.enabled => return Err("toolbar_unavailable"),
        // A browser that shows no address field still reports the page's own address on its
        // top-level document, and that address alone verifies the page. Whether the app is a
        // browser at all (and not an app's own web view) is `Driver::opens_web`, asked first.
        Some(_) | None => {}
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
        .filter(|url| address_parts(url).is_some())
        .ok_or("address_unverified")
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
    /// The browser `win` belongs to, when its app opens web links.
    pub(crate) fn of(driver: &dyn wingsuit_hands::Driver, win: &WindowInfo) -> Option<Browser> {
        driver.opens_web(&win.bundle_id).then(|| Browser {
            bundle_id: win.bundle_id.clone(),
            name: win.app_name.clone(),
        })
    }

    /// The installed and running apps that open web links.
    pub(crate) async fn installed(driver: &dyn wingsuit_hands::Driver) -> Vec<Browser> {
        let mut found: Vec<Browser> = Vec::new();
        for app in driver.apps().await.unwrap_or_default() {
            if driver.opens_web(&app.bundle_id) && !found.iter().any(|b| b.is(&app.bundle_id)) {
                found.push(Browser {
                    bundle_id: app.bundle_id,
                    name: app.name,
                });
            }
        }
        found
    }

    /// Whether a window of `bundle` is one of this browser's.
    pub fn is(&self, bundle: &str) -> bool {
        self.bundle_id.eq_ignore_ascii_case(bundle)
    }

    /// The browser among `apps` a model named: by its name or its bundle id, in any case, else by
    /// words of its name ("chrome" for Google Chrome) when one alone has them all.
    pub fn named(name: &str, apps: &[Browser]) -> Option<Browser> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        if let Some(b) = apps
            .iter()
            .find(|b| b.name.eq_ignore_ascii_case(name) || b.is(name))
        {
            return Some(b.clone());
        }
        let words = |s: &str| -> Vec<String> {
            s.split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .map(str::to_lowercase)
                .collect()
        };
        let asked = words(name);
        let mut found = apps.iter().filter(|b| {
            let has = words(&b.name);
            !asked.is_empty() && asked.iter().all(|w| has.contains(w))
        });
        let first = found.next()?;
        found.next().is_none().then(|| first.clone())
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
        // A request bound to a browser is verified in that browser alone. An unbound one is
        // checked only in windows whose app opens web links (`Driver::opens_web`).
        if self.browser.as_ref().is_some_and(|b| !b.is(&win.bundle_id)) {
            return None;
        }
        let address = page_address(snap, win)?;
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
/// An address in its parts: the scheme with its "://", the host with any port (empty for a
/// file), and what follows the first `/`.
pub(crate) fn address_parts(url: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = url.split_at(url.find("://")? + "://".len());
    let name = scheme.trim_end_matches("://");
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    Some((scheme, host, path.strip_prefix('/').unwrap_or(path)))
}

/// A host and what follows it.
type Place<'a> = (&'a str, &'a str);

/// The parts of two addresses that are reached the same way (both https, both http).
fn alike<'a, 'b>(a: &'a str, b: &'b str) -> Option<(Place<'a>, Place<'b>)> {
    let (way, host, path) = address_parts(a)?;
    let (other_way, other, tail) = address_parts(b)?;
    way.eq_ignore_ascii_case(other_way)
        .then_some(((host, path), (other, tail)))
}

/// An address without its query or fragment, where a token or a search can ride.
pub(crate) fn plain_address(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

/// A place by the name the agent is told it: the site, or the file.
pub(crate) fn place_name(url: &str) -> String {
    match address_parts(url) {
        Some((_, "", path)) => format!("the file {}", path.rsplit('/').next().unwrap_or(path)),
        Some((_, host, _)) => host.to_owned(),
        None => "another page".into(),
    }
}

fn same_address(expected: &str, loaded: &str) -> bool {
    let Some(((host, path), (actual, tail))) = alike(expected, loaded) else {
        return false;
    };
    host.eq_ignore_ascii_case(actual) && path == tail
}

/// Whether `loaded` is on the site `expected` names: reached the same way, the same host (case aside,
/// with or without a leading `www.`) and the same port. The path, query and fragment may
/// differ. This is evidence only for a page Wingsuit itself just opened, never for a page the
/// person already had.
pub(crate) fn same_site(expected: &str, loaded: &str) -> bool {
    let Some(((host, _), (actual, _))) = alike(expected, loaded) else {
        return false;
    };
    let bare = |h: &str| {
        let h = h.to_ascii_lowercase();
        h.strip_prefix("www.").map(str::to_owned).unwrap_or(h)
    };
    !host.contains('@') && !actual.contains('@') && !host.is_empty() && bare(host) == bare(actual)
}

/// Whether `loaded` is a page within the page `asked` names: the same host (case aside)
/// and port, and a path that goes on from the asked path at a `/`. The asked path must be more
/// than the site's root, with no query or fragment: `/games/tango/` holds
/// `/games/tango/results/`, never `/games/tango-archive/`, and `/` holds nothing.
pub(crate) fn within(asked: &str, loaded: &str) -> bool {
    let Some(((host, path), (actual, tail))) = alike(asked, loaded) else {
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
    let Some(((host, ""), (actual, ""))) = alike(expected, loaded) else {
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
    /// `open`'s options for showing `app` by its name.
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
    async fn open(
        &self,
        url: &str,
        browser: Option<&Browser>,
        mode: OpenMode,
    ) -> Result<(), String>;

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
        browser: Option<&Browser>,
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
}

/// The one web address the agent asked to open: https, or http for a page on this Mac or its
/// network ([`on_this_network`]), with no user or password in it and naming no secret. `None`
/// for anything else.
pub(crate) fn agent_address(url: &str) -> Option<WebRequest> {
    let url = url.trim();
    // An address is one word: its path and query words ("reset-password", "otp=…") count.
    let words = url.replace(|c: char| !c.is_alphanumeric(), " ");
    if url.is_empty() || url.contains(char::is_whitespace) || secret::names_secret(&words) {
        return None;
    }
    let url = url_of(url)?;
    // A plain-http address on the web is asked for over https.
    let url = match url.strip_prefix("http://") {
        Some(rest) if !on_this_network(&url) => format!("https://{rest}"),
        _ => url,
    };
    Some(WebRequest { url, browser: None })
}

/// Whether `url` is served from this Mac or by a bare number (a router, a server at home), so
/// it can be reached from here alone. The agent opens one only when the person's words name it.
pub(crate) fn on_this_network(url: &str) -> bool {
    let Some((_, host, _)) = address_parts(url) else {
        return false;
    };
    let host = host.split(':').next().unwrap_or(host);
    let host = host.to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.split('.').all(|l| l.parse::<u8>().is_ok())
}

/// Whether a `go` may open `url`: https, or a page on this Mac or its network.
pub(crate) fn may_open(url: &str) -> bool {
    url.starts_with("https://") || (url.starts_with("http://") && on_this_network(url))
}

/// Whether `url` is on a site the words name as an address ("example.com", "https://…"): the
/// same host, with or without "www.", or a page under it.
pub(crate) fn names_site(text: &str, url: &str) -> bool {
    fn site(host: &str) -> String {
        let host = host.to_ascii_lowercase();
        host.strip_prefix("www.")
            .map_or(host.clone(), str::to_owned)
    }
    let Some((_, host, _)) = address_parts(url).filter(|_| may_open(url)) else {
        return false;
    };
    let host = site(host);
    // People say "localhost, port 3000": the name alone names this Mac.
    let name = host.split(':').next().unwrap_or(&host);
    if on_this_network(url)
        && text
            .split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '-'))
            .any(|word| bare(word).eq_ignore_ascii_case(name))
    {
        return true;
    }
    text.split_whitespace()
        .filter_map(|word| url_of(bare(word)))
        .filter_map(|named| address_parts(&named).map(|(_, named, _)| site(named)))
        .any(|named| host == named || host.ends_with(&format!(".{named}")))
}

/// Browser privacy indicators are separate title components. Don't treat
/// articles discussing private browsing as a browser mode.
/// A window in private mode, by its title, in any app: its pages are never read, captured or
/// acted on. An app that is no browser and names a window so is left alone the same way.
pub(crate) fn private_browser_window(win: &WindowInfo) -> bool {
    private_window(&win.title)
        || matches!(
            win.title.trim().to_ascii_lowercase().as_str(),
            "private browsing" | "private window" | "incognito" | "inprivate"
        )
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
/// [`StepOutcome::Cancelled`] when it was stopped, or paused meanwhile.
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
        || !ctx.driver.opens_web(&win.bundle_id)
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
        // A pause says nothing of the page: the caller checks it again after Resume.
        if !still_current() {
            return Err(StepOutcome::Cancelled);
        }
        if page_address(&snap, win) != Some(address) || !edit::leased(ctx, win.win) {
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

fn open_args(url: &str, browser: Option<&Browser>, mode: OpenMode) -> Option<Vec<String>> {
    if !url.starts_with("https://") && !url.starts_with("http://") || url.contains(char::is_control)
    {
        return None;
    }
    let mut args = mode.args(None)?;
    if let Some(browser) = browser {
        // `open` has no end-of-options marker. A bundle id is reverse-DNS words only.
        let id = browser.bundle_id.as_str();
        if id.is_empty()
            || id.starts_with(['-', '.'])
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
            || id.contains("..")
        {
            return None;
        }
        args.extend(["-b".to_owned(), id.to_owned()]);
    }
    args.push(url.to_owned());
    Some(args)
}

// ---------------------------------------------------------------- addresses

/// The address `word` spells, with a scheme: "example.com/a" is "https://example.com/a". Any
/// host whose last part isn't a number will do, since which endings exist changes every year.
fn url_of(word: &str) -> Option<String> {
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
        let ending = labels.last()?;
        if labels.len() < 2 || ending.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let scheme = scheme.unwrap_or(if local { "http://" } else { "https://" });
    Some(format!("{scheme}{authority}{tail}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn browser(name: &str, bundle_id: &str) -> Browser {
        Browser {
            bundle_id: bundle_id.into(),
            name: name.into(),
        }
    }

    /// The browsers are the apps on this Mac that open web links: a model names one by its name,
    /// by words of it ("chrome" for Google Chrome) or by its bundle id. No list of browsers.
    #[test]
    fn a_browser_is_named_by_its_name_a_word_of_it_or_its_bundle_id() {
        let kite = browser("Kite", "com.example.Kite");
        let chrome = browser("Google Chrome", "com.example.Chrome");
        let brave = browser("Brave Browser", "com.example.Brave");
        let apps = [kite.clone(), chrome.clone(), brave.clone()];
        assert_eq!(Browser::named("kite", &apps), Some(kite.clone()));
        assert_eq!(
            Browser::named(" Google Chrome ", &apps),
            Some(chrome.clone())
        );
        assert_eq!(Browser::named("chrome", &apps), Some(chrome));
        assert_eq!(Browser::named("Brave", &apps), Some(brave));
        assert_eq!(
            Browser::named("COM.EXAMPLE.KITE", &apps),
            Some(kite.clone())
        );
        assert_eq!(Browser::named("TextEdit", &apps), None);
        assert_eq!(Browser::named("", &apps), None);
        assert_eq!(Browser::named("kite", &[]), None);
        // Its whole name wins over a word of another's; two that share the word are no answer.
        let beta = browser("Kite Beta", "com.example.KiteBeta");
        assert_eq!(
            Browser::named("kite", &[kite, beta.clone()]),
            Some(browser("Kite", "com.example.Kite"))
        );
        let dev = browser("Kite Dev", "com.example.KiteDev");
        assert_eq!(Browser::named("kite", &[beta, dev]), None);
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
                other_desktop: false,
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

    /// An app draws its document through the title bar. Only the native window buttons
    /// are above it. Coordinates are global, including on a display to the left.
    fn full_window_document() -> WindowSnapshot {
        let window = rect(-900., 50., 800., 600.);
        let mut root = node("AXWebArea", "AXWindow/AXGroup/AXWebArea", window);
        root.value = Some("app://local/workspace".into());
        let mut snap = page_window(vec![node("AXWindow", "AXWindow", window), root]);
        snap.info.frame = window;
        for (x, name) in [
            (15., "close window"),
            (61., "full screen"),
            (38., "minimize window"),
        ] {
            let frame = rect(window.x + x, window.y + 20., 16., 16.);
            let mut button = node("AXButton", "AXWindow/AXButton", frame);
            button.label = name.into();
            snap.elements.push(button);
        }
        snap
    }

    #[test]
    fn a_full_window_document_is_cut_below_the_window_buttons() {
        let snap = full_window_document();
        assert_eq!(document_cut(&snap), Ok(rect(-900., 88., 800., 562.)));
    }

    #[test]
    fn window_buttons_cannot_hide_other_browser_controls_even_in_the_strip() {
        let snap = full_window_document();
        let top = rect(-807., 66., 400., 18.);
        for control in [
            node("AXTextField", "AXWindow/AXToolbar/AXTextField", top),
            node("AXButton", "AXWindow/AXButton", snap.elements[2].frame),
            node(
                "AXGroup",
                "AXWindow/AXSidebar/AXGroup",
                rect(-900., 90., 180., 520.),
            ),
        ] {
            let mut covered = snap.clone();
            covered.elements.push(control.clone());
            assert_eq!(
                document_cut(&covered),
                Err(format!("outside_shows:{}", control.role))
            );
        }
    }

    #[test]
    fn a_window_button_label_alone_does_not_allow_a_crop() {
        let mut snap = full_window_document();
        snap.elements[2].path = "AXWindow/AXToolbar/AXButton".into();
        assert_eq!(document_area(&snap), None);
        let mut snap = full_window_document();
        snap.elements[2].frame.y += 100.;
        assert_eq!(document_area(&snap), None);
        let mut snap = full_window_document();
        snap.elements[1].frame.h += 100.;
        assert_eq!(document_area(&snap), None);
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
        let kite = browser("Kite", "com.example.Kite");
        assert_eq!(
            open_args("https://example.com", Some(&kite), Visible).unwrap(),
            ["-b", "com.example.Kite", "https://example.com"]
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
            open_args("https://example.com", Some(&kite), Background).unwrap(),
            ["-g", "-b", "com.example.Kite", "https://example.com"]
        );
        // `open` has no end-of-options marker: a bundle id is reverse-DNS words, nothing else.
        for bad in ["", "-a", "../Kite", "com.example\nKite", "com example"] {
            let odd = browser("Kite", bad);
            assert_eq!(
                open_args("https://example.com", Some(&odd), Visible),
                None,
                "{bad}"
            );
        }
    }

    fn labelled(role: &str, label: &str, path: &str, value: Option<&str>) -> Element {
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

    fn page_window(elements: Vec<Element>) -> WindowSnapshot {
        WindowSnapshot {
            info: WindowInfo {
                win: wingsuit_proto::screen::WindowRef {
                    pid: 9,
                    window_id: 80650,
                },
                app_name: "Kite".into(),
                bundle_id: "com.example.Kite".into(),
                title: "Tango | LinkedIn".into(),
                frame: wingsuit_proto::screen::Rect::default(),
                on_screen: true,
                other_desktop: false,
                focused: true,
            },
            elements,
            t_ns: 1,
        }
    }

    /// A browser may show accessibility no address bar, only the page (Dia, read 2026-12-17); the
    /// browser itself reports the page's address on its top-level document, so that address
    /// verifies the page, in any browser: on the web, on this Mac or a file. Anything less
    /// settled than one document with an address still does not. Whether the app is a browser at all is `Driver::opens_web`, asked before.
    #[test]
    fn a_window_without_an_address_bar_is_verified_by_its_document() {
        const GAME: &str = "https://www.linkedin.com/games/tango";
        let page = |url: Option<&str>| labelled("AXWebArea", "Tango", "AXWindow/AXWebArea", url);
        let button = labelled("AXButton", "Start", "AXWindow/AXWebArea/AXButton", None);
        let snap = page_window(vec![page(Some(GAME)), button.clone()]);
        assert_eq!(checked_address(&snap, &snap.info), Ok(GAME));
        for url in [
            "http://example.org/",
            "http://localhost:3000/a",
            "file:///Users/sam/a.html",
        ] {
            let snap = page_window(vec![page(Some(url)), button.clone()]);
            assert_eq!(checked_address(&snap, &snap.info), Ok(url));
        }
        for (elements, reason) in [
            (vec![page(None), button.clone()], "address_unverified"),
            (
                vec![page(Some("about:blank")), button.clone()],
                "address_unverified",
            ),
            (
                vec![page(Some(GAME)), page(Some(GAME))],
                "document_ambiguous",
            ),
            (vec![button.clone()], "document_missing"),
        ] {
            let snap = page_window(elements);
            assert_eq!(checked_address(&snap, &snap.info), Err(reason));
        }
    }

    /// The address field is the one text field in the window's toolbar, outside the page, in any
    /// language and any browser: found by where it is, never by what it is called.
    #[test]
    fn address_field_found_by_structure_with_localized_label() {
        const PAGE: &str = "https://example.com/pricing";
        let doc = || labelled("AXWebArea", "Preise", "AXWindow/AXWebArea", Some(PAGE));
        let field = |value: &str, focused: bool| {
            let mut f = labelled(
                "AXTextField",
                "Adresse und Suche",
                "AXWindow/AXGroup/AXToolbar/AXTextField",
                Some(value),
            );
            f.focused = focused;
            f
        };
        let check = |elements: Vec<Element>| {
            let snap = page_window(elements);
            checked_address(&snap, &snap.info).map(str::to_owned)
        };
        assert_eq!(check(vec![doc(), field(PAGE, false)]), Ok(PAGE.into()));
        assert_eq!(
            check(vec![doc(), field("https://other.example/", false)]),
            Err("toolbar_disagrees"),
            "the field was found: it shows another address"
        );
        assert_eq!(
            check(vec![doc(), field(PAGE, true)]),
            Err("toolbar_editing"),
            "an address field the user is typing in stops it"
        );
        let in_page = labelled(
            "AXTextField",
            "Search",
            "AXWindow/AXWebArea/AXToolbar/AXTextField",
            Some("https://other.example/"),
        );
        assert_eq!(
            check(vec![doc(), in_page]),
            Ok(PAGE.into()),
            "a field inside the page is the page's own"
        );
        // A search box beside it is narrower, and says nothing about the address.
        let mut find = field("other.example", true);
        find.frame.w = 40.;
        let mut wide = field(PAGE, false);
        wide.frame.w = 600.;
        assert_eq!(check(vec![doc(), find, wide]), Ok(PAGE.into()));
        assert_eq!(
            check(vec![doc(), field(PAGE, false), field(PAGE, false)]),
            Err("toolbar_ambiguous")
        );
    }

    /// The agent's own `go`: one plain https address, or http on this Mac or its network.
    #[test]
    fn the_agent_opens_only_one_plain_address() {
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
            // Any site ending: there is no list of the ones that count.
            ("docs.rs/serde", "https://docs.rs/serde"),
            ("louvre.museum", "https://louvre.museum"),
            ("wiki.corp.internal", "https://wiki.corp.internal"),
            ("localhost:3000", "http://localhost:3000"),
            ("http://192.168.1.4/admin", "http://192.168.1.4/admin"),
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
            "https://me:hunter2@example.com",
            "https://example.com/a b",
            "javascript:alert(1)",
            "file:///etc/passwd",
            // One word is no address, nor is a number.
            "pricing",
            "3.5",
            "v1.2.3",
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
            ("read the serde page on docs.rs", "https://docs.rs/serde"),
            (
                "(louvre.museum) when is it open?",
                "https://www.louvre.museum/",
            ),
            ("test the form on localhost:3000", "http://localhost:3000/a"),
            ("test it on localhost, port 3000", "http://localhost:3000/a"),
            ("restart the router at 192.168.1.1", "http://192.168.1.1/"),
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
            ("open notes.txt", "https://example.com/notes.txt"),
            ("what's 3.5 times 4", "https://example.com/"),
            ("what does news.example.com say", "https://example.com/"),
            ("check example.com", "http://example.com/"),
            ("check the sign-up form", "http://localhost:3000/a"),
            ("look at 192.168.1.20", "http://192.168.1.1/"),
        ] {
            assert!(!names_site(said, url), "{said} {url}");
        }
    }
}
