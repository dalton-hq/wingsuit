//! A web page's words from its start to its end in one read, those beyond the window included.
//! An element tree is read node by node and stops at a cap, long before a long page ends. The
//! page's own text markers give all of it at once, in Safari and Chromium alike.
//!
//! Safari's text has its lines and its tables' cells apart. Chromium's has nothing between
//! one block and the next, so there the page's pieces are read one by one and laid out
//! ([`page_layout`]): a few thousand pieces take a fraction of a second.

use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use wingsuit_proto::screen::Element;

use super::page_layout::{Holder, Piece, laid_out};
use super::viewport::Read;
use super::*;

/// The whole read. An unresponsive browser must not hold the turn.
const BUDGET: Duration = Duration::from_millis(600);
/// Reading the pieces of a page that has not been laid out yet.
const PIECES_BUDGET: Duration = Duration::from_millis(2500);
/// How many paragraphs are looked at for what the browser puts between two.
const PARAGRAPHS: usize = 8;
/// The pages kept laid out: the same text again needs no second look at its pieces.
const KEPT: usize = 4;
/// Elements visited while looking for the document, so browser chrome can't hold the worker.
const MAX_NODES: usize = 2000;

/// The web documents under `window`, outermost only: what a document holds is never visited.
fn documents<T>(window: T, children: impl Fn(&T) -> Vec<(String, T)>) -> Vec<T> {
    let mut found = Vec::new();
    let mut left = vec![window];
    for _ in 0..MAX_NODES {
        let Some(next) = left.pop() else {
            break;
        };
        for (role, child) in children(&next) {
            if role == "AXWebArea" {
                found.push(child);
            } else {
                left.push(child);
            }
        }
    }
    found
}

/// Pages laid out before: their text as the browser gives it, and laid out.
#[derive(Default)]
pub struct LaidOut(Mutex<Vec<PageLayout>>);

struct PageLayout {
    win: WindowRef,
    url: String,
    plain: String,
    text: String,
}

impl LaidOut {
    fn get(&self, win: WindowRef, url: &str, plain: &str) -> Option<String> {
        let kept = self.0.lock().ok()?;
        kept.iter()
            .find(|p| p.win == win && p.url == url && p.plain == plain)
            .map(|p| p.text.clone())
    }

    fn keep(&self, win: WindowRef, url: &str, plain: String, text: &str) {
        if let Ok(mut kept) = self.0.lock() {
            kept.truncate(KEPT - 1);
            kept.insert(
                0,
                PageLayout {
                    win,
                    url: url.to_owned(),
                    plain,
                    text: text.to_owned(),
                },
            );
        }
    }
}

/// Whether document `page` is the one at `url`.
fn shows(read: &Read, page: &Cf, url: &str) -> bool {
    location::address(read, page).as_deref() == Some(url)
}

/// The one document at `url` in window `win`.
fn document(win: WindowRef, url: &str, read: &Read) -> Option<Cf> {
    let app = AxMenus::new(win.pid, BUDGET).ok()?;
    let window = windows_of(|name| read.get(&app.app, name))
        .into_iter()
        .find(|w| window_id(w) == Some(win.window_id))?;
    let children = |el: &Cf| {
        let Some(list) = read.get(el, "AXChildren") else {
            return Vec::new();
        };
        array_items(list.0)
            .into_iter()
            .filter_map(|child| Some((read.text(&child, "AXRole")?, child)))
            .collect()
    };
    let mut pages = documents(window, children)
        .into_iter()
        .filter(|page| shows(read, page, url));
    let page = pages.next()?;
    pages.next().is_none().then_some(page)
}

/// All the text of the page at `url` in window `win`. None when the window shows no such page,
/// or another one by the time its text is read. Nothing is activated, focused or moved.
pub fn read(win: WindowRef, url: &str, laid: &LaidOut) -> Option<String> {
    let deadline = Instant::now() + BUDGET;
    let read = Read(deadline);
    let page = document(win, url, &read)?;
    let markers = Markers {
        page: &page,
        deadline,
    };
    let start = markers.at("AXStartTextMarker")?;
    let plain = markers.text(&start, &markers.at("AXEndTextMarker")?)?;
    if let Some(text) = laid.get(win, url, &plain) {
        return shows(&read, &page, url).then_some(text);
    }
    if !markers.run_together(&start) {
        return shows(&read, &page, url).then_some(plain);
    }
    let deadline = Instant::now() + PIECES_BUDGET;
    let text = in_pieces(&page, deadline)?;
    if !shows(&Read(deadline), &page, url) {
        return None;
    }
    laid.keep(win, url, plain, &text);
    Some(text)
}

/// Every control and link of the page at `url` in window `win`, in the page's order, wherever
/// the page is scrolled to. None as for [`read`]. Nothing is activated, focused or moved.
pub fn controls(win: WindowRef, url: &str) -> Option<Vec<Element>> {
    let page = document(win, url, &Read(Instant::now() + BUDGET))?;
    let deadline = Instant::now() + PIECES_BUDGET;
    let in_time = |el: &Cf| {
        let left = deadline.checked_duration_since(Instant::now())?;
        (left >= Duration::from_millis(1)).then(|| set_timeout(el, left))
    };
    let of_control = names(&[
        "AXRole",
        "AXTitle",
        "AXDescription",
        "AXValue",
        "AXFrame",
        "AXEnabled",
        "AXSelected",
        "AXSubrole",
        "AXTitleUIElement",
    ])?;
    in_time(&page)?;
    let search = search_for(&["AXControlSearchKey", "AXLinkSearchKey"])?;
    let found = asked(&page, "AXUIElementsForSearchPredicate", &search)?;
    let mut controls = Vec::new();
    for el in array_items(found.0) {
        in_time(&el)?;
        // One that is gone by now, or tells no place, can't be used.
        let Some(v) = several(&el, &of_control) else {
            continue;
        };
        let (Some(role), Some(frame)) = (v.string(0), v.frame(4)) else {
            continue;
        };
        let named = |i: usize| v.string(i).filter(|s| !s.trim().is_empty());
        // A box named by a label beside it says so only through that label.
        let beside = || {
            let label = v.element(8)?;
            in_time(&label)?;
            ["AXTitle", "AXValue", "AXDescription"]
                .into_iter()
                .find_map(|name| string_attr(&label, name).filter(|s| !s.trim().is_empty()))
        };
        controls.push(Element {
            idx: u32::try_from(controls.len()).ok()?,
            token: String::new(),
            label: named(1)
                .or_else(|| named(2))
                .or_else(beside)
                .unwrap_or_default(),
            value: v
                .string(3)
                .or_else(|| borrowed_i64(v.at(3)).map(|n| n.to_string())),
            frame,
            enabled: borrowed_bool(v.at(5)).unwrap_or(true),
            focused: false,
            path: format!("AXWindow/AXWebArea/{role}"),
            secure: v.string(7).as_deref() == Some("AXSecureTextField"),
            selected: borrowed_bool(v.at(6)).unwrap_or(false),
            role,
        });
    }
    shows(&Read(Instant::now() + BUDGET), &page, url).then_some(controls)
}

/// A document's text by its text markers: places between two characters.
struct Markers<'a> {
    page: &'a Cf,
    deadline: Instant,
}

impl Markers<'_> {
    fn in_time(&self) -> Option<()> {
        let left = self.deadline.checked_duration_since(Instant::now())?;
        (left >= Duration::from_millis(1)).then(|| set_timeout(self.page, left))
    }

    fn at(&self, name: &str) -> Option<Cf> {
        self.in_time()?;
        attr(self.page, name).ok()?
    }

    /// The text between two markers.
    fn text(&self, from: &Cf, to: &Cf) -> Option<String> {
        self.in_time()?;
        let ends = array(&[from, to])?;
        let range = asked(self.page, "AXTextMarkerRangeForUnorderedTextMarkers", &ends)?;
        self.in_time()?;
        borrowed_string(asked(self.page, "AXStringForTextMarkerRange", &range)?.0)
    }

    /// Whether the browser puts nothing between one paragraph and the next.
    fn run_together(&self, start: &Cf) -> bool {
        let next = |from: &Cf| {
            self.in_time()?;
            asked(self.page, "AXNextParagraphEndTextMarkerForTextMarker", from)
        };
        let mut before = String::new();
        let mut at = next(start);
        for _ in 0..PARAGRAPHS {
            let Some(end) = at else { return false };
            let Some(text) = self.text(start, &end) else {
                return false;
            };
            if let Some(glued) = glued(&before, &text) {
                return glued;
            }
            before = text;
            at = next(&end).filter(|next| !same(next, &end));
        }
        false
    }
}

/// Whether the paragraph that makes `before` into `text` follows with nothing between. None
/// when the two don't tell.
fn glued(before: &str, text: &str) -> Option<bool> {
    let said = |s: &str| s.chars().any(char::is_alphanumeric);
    let added = text.strip_prefix(before)?;
    if !said(before) || !said(added) {
        return None;
    }
    let apart = |c: Option<char>| c.is_some_and(char::is_whitespace);
    Some(!apart(before.chars().next_back()) && !apart(added.chars().next()))
}

/// An element as the key of a map.
#[derive(Clone)]
struct Node(std::rc::Rc<Cf>);

impl Node {
    fn new(element: Cf) -> Self {
        Self(std::rc::Rc::new(element))
    }
}

impl PartialEq for Node {
    fn eq(&self, other: &Self) -> bool {
        same(&self.0, &other.0)
    }
}

impl Eq for Node {}

impl Hash for Node {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // SAFETY: a live CF object.
        unsafe { CFHash(self.0.0) }.hash(state);
    }
}

fn same(a: &Cf, b: &Cf) -> bool {
    // SAFETY: both are live CF objects.
    unsafe { CFEqual(a.0, b.0) }
}

fn array(items: &[&Cf]) -> Option<Cf> {
    let items: Vec<CFTypeRef> = items.iter().map(|i| i.0).collect();
    // SAFETY: the items are live, and the array retains them.
    Cf::owned(unsafe {
        CFArrayCreate(
            std::ptr::null(),
            items.as_ptr(),
            items.len() as CFIndex,
            &kCFTypeArrayCallBacks,
        )
    })
}

fn names(names: &[&str]) -> Option<Cf> {
    let names: Vec<Cf> = names.iter().map(|n| Cf::string(n)).collect();
    array(&names.iter().collect::<Vec<_>>())
}

/// What a control shows is its value, and what it is for its name: only the name is the
/// page's own words.
const FILLED_IN: [&str; 4] = ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"];

/// The page's text from its pieces: every text, and every control by its name.
fn in_pieces(page: &Cf, deadline: Instant) -> Option<String> {
    let in_time = |el: &Cf| {
        let left = deadline.checked_duration_since(Instant::now())?;
        (left >= Duration::from_millis(1)).then(|| set_timeout(el, left))
    };
    let of_piece = names(&[
        "AXRole",
        "AXValue",
        "AXTitle",
        "AXDescription",
        "AXParent",
        "AXFrame",
    ])?;
    let of_holder = names(&["AXRole", "AXSubrole", "AXColumnIndexRange", "AXParent"])?;
    in_time(page)?;
    let found = asked(
        page,
        "AXUIElementsForSearchPredicate",
        &search_for(&EVERYTHING_SAID)?,
    )?;
    let pieces = array_items(found.0).into_iter().map(|el| {
        in_time(&el)?;
        // A piece that is gone by now says nothing.
        let Some(v) = several(&el, &of_piece) else {
            return Some(Piece {
                node: Node::new(el),
                text: String::new(),
                control: false,
                parent: None,
                frame: None,
            });
        };
        let role = v.string(0).unwrap_or_default();
        let name = || {
            [2, 3]
                .into_iter()
                .find_map(|i| v.string(i).filter(|s| !s.is_empty()))
        };
        let (text, control) = match role.as_str() {
            "AXStaticText" | "AXListMarker" => (v.string(1).or_else(name), false),
            _ if FILLED_IN.contains(&role.as_str()) => (None, false),
            // A line break is a group named by it.
            "AXGroup" => (name(), false),
            // A pop-up without a name of its own says what is chosen.
            _ => (name().or_else(|| v.string(1)), true),
        };
        Some(Piece {
            node: Node::new(el),
            text: text.unwrap_or_default(),
            control,
            parent: v.element(4).map(Node::new),
            frame: v.frame(5),
        })
    });
    laid_out(pieces, |node| {
        in_time(&node.0)?;
        let v = several(&node.0, &of_holder)?;
        let role = v.string(0)?;
        let inline = role == "AXLink" || v.string(1).is_some_and(|s| s.ends_with("StyleGroup"));
        let column: Option<CFRange> = borrowed_ax_value(v.at(2), AX_VALUE_CF_RANGE);
        Some(Holder {
            inline,
            column: column.and_then(|r| usize::try_from(r.location).ok()),
            parent: v.element(3).map(Node::new),
            role,
        })
    })
}

/// What the page's text is made of: its texts, and its controls by their names.
const EVERYTHING_SAID: [&str; 2] = ["AXStaticTextSearchKey", "AXControlSearchKey"];

/// The search for all of a document's elements of these kinds, in order.
fn search_for(kinds: &[&str]) -> Option<Cf> {
    let all: i32 = -1;
    let keys = [
        Cf::string("AXSearchKey"),
        Cf::string("AXDirection"),
        Cf::string("AXResultsLimit"),
        Cf::string("AXImmediateDescendantsOnly"),
    ];
    // SAFETY: the number is copied out of a live i32, and the boolean is a constant.
    let (limit, no) = unsafe {
        (
            Cf::owned(CFNumberCreate(
                std::ptr::null(),
                NUMBER_SINT32,
                (&raw const all).cast(),
            ))?,
            Cf::retained(kCFBooleanFalse)?,
        )
    };
    let values = [names(kinds)?, Cf::string("AXDirectionNext"), limit, no];
    let (keys_, values_) = (keys.each_ref().map(|k| k.0), values.each_ref().map(|v| v.0));
    // SAFETY: keys and values are live and as many as counted; the dictionary retains them.
    Cf::owned(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys_.as_ptr(),
            values_.as_ptr(),
            keys_.len() as CFIndex,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    })
}

/// Several attributes of one element, read in one question.
struct Values(Cf);

fn several(el: &Cf, names: &Cf) -> Option<Values> {
    let mut out: CFTypeRef = std::ptr::null();
    // SAFETY: live element and attribute array; `out` receives a +1 array on success.
    let code = unsafe { AXUIElementCopyMultipleAttributeValues(el.0, names.0, 0, &mut out) };
    (code == AX_SUCCESS)
        .then(|| Cf::owned(out).map(Values))
        .flatten()
}

impl Values {
    /// The value at `i`, borrowed. One that failed is an AXValue of the error type, which
    /// every reader rejects by its type.
    fn at(&self, i: usize) -> CFTypeRef {
        // SAFETY: an array we own; the index is checked against its count.
        unsafe {
            if (i as CFIndex) < CFArrayGetCount(self.0.0) {
                CFArrayGetValueAtIndex(self.0.0, i as CFIndex)
            } else {
                std::ptr::null()
            }
        }
    }

    fn string(&self, i: usize) -> Option<String> {
        borrowed_string(self.at(i))
    }

    fn element(&self, i: usize) -> Option<Cf> {
        let el = self.at(i);
        // SAFETY: the value is borrowed from a live array; its type is checked.
        let is = !el.is_null() && unsafe { CFGetTypeID(el) == AXUIElementGetTypeID() };
        is.then(|| Cf::retained(el)).flatten()
    }

    fn frame(&self, i: usize) -> Option<Rect> {
        let r: CGRect = borrowed_ax_value(self.at(i), AX_VALUE_CGRECT)?;
        Some(Rect {
            x: r.at.x,
            y: r.at.y,
            w: r.size.w,
            h: r.size.h,
        })
    }
}

/// What `el` answers to parameterized attribute `name` for `about`.
fn asked(el: &Cf, name: &str, about: &Cf) -> Option<Cf> {
    let key = Cf::string(name);
    let mut out = std::ptr::null();
    // SAFETY: all argument handles are live. Copy returns a +1 reference.
    let code =
        unsafe { AXUIElementCopyParameterizedAttributeValue(el.0, key.0, about.0, &mut out) };
    (code == AX_SUCCESS).then(|| Cf::owned(out)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_windows_documents_and_never_looks_inside_one() {
        let found = documents(0, |i| match i {
            0 => vec![("AXToolbar".into(), 1), ("AXGroup".into(), 2)],
            1 => vec![("AXTextField".into(), 3)],
            2 => vec![("AXGroup".into(), 4), ("AXWebArea".into(), 5)],
            4 => vec![("AXWebArea".into(), 6)],
            3 => Vec::new(),
            _ => panic!("looked inside a document"),
        });
        assert_eq!(found, [5, 6]);
    }

    /// Safari puts a line between two paragraphs, and Chromium nothing. A line break inside
    /// one says nothing about that, and neither does a piece without words.
    #[test]
    fn two_paragraphs_tell_whether_the_text_runs_together() {
        assert_eq!(glued("Orders", "Orders\n\nCustomer"), Some(false));
        assert_eq!(glued("Orders", "OrdersCustomer"), Some(true));
        assert_eq!(glued("One\nline", "One\nlineNext"), Some(true));
        assert_eq!(glued("", "Orders"), None);
        assert_eq!(glued("Orders", "Orders\u{fffc}"), None);
        assert_eq!(glued("Orders", "Other words"), None);
    }

    #[test]
    fn a_page_is_kept_laid_out_until_its_text_changes() {
        let laid = LaidOut::default();
        let win = WindowRef {
            pid: 42,
            window_id: 1,
        };
        let other = WindowRef {
            window_id: 2,
            ..win
        };
        let url = "https://example.com/a";
        laid.keep(win, url, "123".into(), "1 | 23");
        assert_eq!(laid.get(win, url, "123").as_deref(), Some("1 | 23"));
        assert_eq!(laid.get(win, url, "124"), None);
        // "12 | 3" on a different page has the very same raw text.
        assert_eq!(laid.get(other, url, "123"), None);
        assert_eq!(laid.get(win, "https://example.com/b", "123"), None);
        for i in 0..KEPT {
            laid.keep(win, url, format!("page {i}"), "text");
        }
        assert_eq!(laid.get(win, url, "123"), None);
        assert!(laid.get(win, url, "page 0").is_some());
    }

    #[test]
    fn a_tree_without_end_stops() {
        assert!(documents(0, |i| vec![("AXGroup".into(), i + 1)]).is_empty());
    }
}
