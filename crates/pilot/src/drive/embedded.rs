//! The documents embedded in a web page: a form, a player, an advert, a dialog over the page,
//! sometimes the page's whole app. Their controls are offered to the model like the page's own,
//! each marked with where it sits. Where they sit decides everything here; what they say is
//! never read, so it works in any language and on any site.
//!
//! An embedded document over the whole page is *in front*: the model is told, sees a picture,
//! and gets that document's controls first. The tree can also report one the screen does not
//! show (a copy of the site parked behind the page, an empty advert slot): when the page's own
//! words show through it in the window's pixels, it is hidden, and nothing in it is offered.

use std::collections::HashMap;
use wingsuit_eyes::candidates::Place;
use wingsuit_proto::{
    messages::TextBox,
    screen::{Element, Rect, WindowSnapshot},
};

/// How many documents `e` is in: 1 for the page's own elements, more inside an embedded one.
fn depth(e: &Element) -> usize {
    e.path.split('/').filter(|p| *p == "AXWebArea").count()
}

/// An element of the page's own document.
pub(super) fn own(e: &Element) -> bool {
    depth(e) == 1
}

/// An element of the page: of its own document or of one embedded in it.
pub(super) fn on_page(e: &Element) -> bool {
    depth(e) >= 1
}

/// A document embedded in the page: where it sits, and its elements.
struct Frame<'a> {
    rect: Rect,
    /// The document itself, then everything in it (documents inside it too).
    elements: &'a [Element],
}

/// The documents embedded in the page's own one, as the tree lists them: each document, then
/// what is in it. Paths name roles, not nodes, so only the order tells two of them apart.
fn frames(snap: &WindowSnapshot) -> Vec<Frame<'_>> {
    let all = &snap.elements;
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(root) = all.get(i) {
        let mut end = i + 1;
        if root.role == "AXWebArea" && depth(root) > 1 {
            let inside = format!("{}/", root.path);
            end += all[end..]
                .iter()
                .take_while(|e| e.path.starts_with(&inside))
                .count();
            out.push(Frame {
                rect: root.frame,
                elements: &all[i..end],
            });
        }
        i = end;
    }
    out
}

/// What of `rect` shows in `view`.
fn shown(view: Rect, rect: Rect) -> Rect {
    let (x, y) = (rect.x.max(view.x), rect.y.max(view.y));
    Rect {
        x,
        y,
        w: (rect.x + rect.w).min(view.x + view.w) - x,
        h: (rect.y + rect.h).min(view.y + view.h) - y,
    }
}

/// The part of the page its window shows. `None` without exactly one page document.
fn view(snap: &WindowSnapshot) -> Option<Rect> {
    let mut pages = snap
        .elements
        .iter()
        .filter(|e| e.role == "AXWebArea" && own(e));
    let page = pages.next()?;
    let view = shown(snap.info.frame, page.frame);
    (pages.next().is_none() && view.w > 0. && view.h > 0.).then_some(view)
}

/// Where the embedded documents sit that lie over the whole page, as the tree tells it.
pub(super) fn fronts(snap: &WindowSnapshot) -> Vec<Rect> {
    let Some(view) = view(snap) else {
        return Vec::new();
    };
    frames(snap)
        .iter()
        .map(|f| f.rect)
        .filter(|rect| {
            let seen = shown(view, *rect);
            seen.w >= view.w * 0.9 && seen.h >= view.h * 0.9
        })
        .collect()
}

/// Those of `fronts` the screen does not show: the page's own words, read in the window's
/// pixels, are where the tree puts them. Without pixels the tree is taken at its word.
pub(super) fn hidden(
    snap: &WindowSnapshot,
    fronts: &[Rect],
    boxes: Option<&[TextBox]>,
) -> Vec<Rect> {
    let (Some(view), Some(boxes)) = (view(snap), boxes) else {
        return Vec::new();
    };
    let words = words(snap);
    fronts
        .iter()
        .copied()
        .filter(|rect| shows_through(shown(view, *rect), &words, boxes))
        .collect()
}

/// The page as the model is offered it, and where each embedded element sits (by its index):
/// the page's own document and every embedded one but those in `hidden`, what is in front
/// first. Addresses are left out: they can hold private queries.
pub(super) fn page(
    snap: &WindowSnapshot,
    hidden: &[Rect],
) -> (WindowSnapshot, HashMap<u32, Place>) {
    let fronts = fronts(snap);
    let mut places = HashMap::new();
    let (mut front, mut inside) = (Vec::new(), Vec::new());
    for frame in frames(snap)
        .into_iter()
        .filter(|f| !hidden.iter().any(|h| same_place(h, &f.rect)))
    {
        let (place, into) = if fronts.contains(&frame.rect) {
            (Place::Front, &mut front)
        } else {
            (Place::Embedded, &mut inside)
        };
        for e in frame.elements {
            places.insert(e.idx, place);
            into.push(e);
        }
    }
    let own = snap.elements.iter().filter(|e| own(e));
    let elements = front.into_iter().chain(own).chain(inside).map(nameless);
    let page = WindowSnapshot {
        info: snap.info.clone(),
        elements: elements.collect(),
        t_ns: snap.t_ns,
    };
    (page, places)
}

fn nameless(e: &Element) -> Element {
    let mut e = e.clone();
    if e.role == "AXWebArea" {
        e.value = None;
    }
    e
}

/// What of the page an action could have changed: its own document, which documents are in
/// front of it, and the embedded documents the run worked in (`worked`). The rest changes by
/// itself, like an advert, and says nothing about a press.
pub(super) fn state(snap: &WindowSnapshot, worked: &[Rect]) -> WindowSnapshot {
    let fronts = fronts(snap);
    let mut elements: Vec<Element> = snap
        .elements
        .iter()
        .filter(|e| own(e))
        .map(nameless)
        .collect();
    for frame in frames(snap) {
        if worked.iter().any(|at| same_place(at, &frame.rect)) {
            elements.extend(frame.elements.iter().map(nameless));
        } else if fronts.contains(&frame.rect) {
            let mut root = nameless(&frame.elements[0]);
            root.label.clear();
            elements.push(root);
        }
    }
    WindowSnapshot {
        info: snap.info.clone(),
        elements,
        t_ns: snap.t_ns,
    }
}

/// The same document after the page scrolled: as wide and tall, at the same distance from the
/// side.
pub(super) fn same_place(a: &Rect, b: &Rect) -> bool {
    [(a.x, b.x), (a.w, b.w), (a.h, b.h)]
        .iter()
        .all(|(a, b)| (a - b).abs() < 1.)
}

/// Where the embedded document that holds `el` sits. `None` for the page's own elements.
pub(super) fn holder(snap: &WindowSnapshot, el: &Element) -> Option<Rect> {
    frames(snap)
        .iter()
        .find(|f| f.elements.iter().any(|e| e.idx == el.idx))
        .map(|f| f.rect)
}

/// What a scroll with no target moves: the document in front of the page, else the page.
pub(super) fn scrolls<'a>(snap: &'a WindowSnapshot, hidden: &[Rect]) -> Option<&'a Element> {
    fn area<'a>(elements: &mut dyn Iterator<Item = &'a Element>) -> Option<&'a Element> {
        let mut document = None;
        for e in elements {
            match e.role.as_str() {
                "AXScrollArea" => return Some(e),
                "AXWebArea" if document.is_none() => document = Some(e),
                _ => {}
            }
        }
        document
    }
    let fronts = fronts(snap);
    frames(snap)
        .iter()
        .filter(|f| fronts.contains(&f.rect))
        .find(|f| !hidden.iter().any(|h| same_place(h, &f.rect)))
        .and_then(|f| area(&mut f.elements.iter()))
        .or_else(|| area(&mut snap.elements.iter().filter(|e| own(e))))
}

/// Whether the page shows a control yet, of its own or in a document in front of it: an advert
/// often loads first.
pub(super) fn filled(snap: &WindowSnapshot) -> bool {
    let (mut page, places) = page(snap, &[]);
    page.elements
        .retain(|e| places.get(&e.idx) != Some(&Place::Embedded));
    wingsuit_eyes::sparse::actionable_count(&page) > 0
}

/// Whether an embedded document not in `hidden` lies over the middle of `el`: a click at that
/// point would land on it. What is in front of the page lies over the rest, never under it.
pub(super) fn covered(snap: &WindowSnapshot, el: &Element, hidden: &[Rect]) -> bool {
    let (x, y) = el.frame.center();
    let fronts = fronts(snap);
    let frames = frames(snap);
    let seen: Vec<_> = frames
        .iter()
        .filter(|f| !hidden.iter().any(|h| same_place(h, &f.rect)))
        .collect();
    let holds = |f: &Frame<'_>| f.elements.iter().any(|e| e.idx == el.idx);
    if seen.iter().any(|f| fronts.contains(&f.rect) && holds(f)) {
        return false;
    }
    seen.iter().any(|f| f.rect.contains(x, y) && !holds(f))
}

/// The page's own visible words, as the tree names them.
fn words(snap: &WindowSnapshot) -> Vec<(&Element, String)> {
    snap.elements
        .iter()
        .filter(|e| {
            matches!(
                e.role.as_str(),
                "AXStaticText" | "AXHeading" | "AXButton" | "AXLink"
            ) && !e.secure
                && own(e)
                && e.frame.w >= 4.
                && e.frame.h >= 6.
        })
        .filter_map(|e| {
            let said = if e.label.trim().is_empty() {
                e.value.as_deref()?
            } else {
                &e.label
            };
            let word = plain(said);
            (letters(&word) >= 4).then_some((e, word))
        })
        .collect()
}

/// At least two of the page's words read where the tree puts them inside `region`, and, when
/// the middle of `region` holds page text, some of it read there too: a sheet that dims the
/// page can show its edges through, and holds its own panel in the middle.
fn shows_through(region: Rect, words: &[(&Element, String)], boxes: &[TextBox]) -> bool {
    let middle = Rect {
        x: region.x + region.w / 4.,
        y: region.y + region.h / 4.,
        w: region.w / 2.,
        h: region.h / 2.,
    };
    let inside = |f: Rect, r: Rect| r.contains(f.center().0, f.center().1);
    let read = boxes
        .iter()
        .filter(|b| {
            words
                .iter()
                .any(|(e, w)| inside(e.frame, region) && matches(b, e, w))
        })
        .count();
    let mut text = words
        .iter()
        .filter(|(e, _)| matches!(e.role.as_str(), "AXStaticText" | "AXHeading"))
        .filter(|(e, _)| inside(e.frame, middle))
        .peekable();
    let middle_read =
        text.peek().is_none() || text.any(|(e, w)| boxes.iter().any(|b| matches(b, e, w)));
    read >= 2 && middle_read
}

/// `seen` is this element's text, read where the tree puts it.
fn matches(seen: &TextBox, e: &Element, word: &str) -> bool {
    let read = plain(&seen.text);
    let (short, long) = if read.len() <= word.len() {
        (read.as_str(), word)
    } else {
        (word, read.as_str())
    };
    seen.frame.intersects(&e.frame) && letters(short) >= 4 && long.contains(short)
}

/// Lowercase letters and digits, single spaces between words.
fn plain(text: &str) -> String {
    text.split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_proto::screen::{WindowInfo, WindowRef};

    const PAGE: Rect = Rect {
        x: 0.,
        y: 80.,
        w: 800.,
        h: 520.,
    };

    fn el(idx: u32, path: &str, label: &str, frame: Rect) -> Element {
        Element {
            selected: false,
            idx,
            token: format!("t{idx}"),
            role: path.rsplit('/').next().unwrap().into(),
            label: label.into(),
            value: None,
            frame,
            enabled: true,
            focused: false,
            path: path.into(),
            secure: false,
        }
    }

    fn at(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    fn snap(elements: Vec<Element>) -> WindowSnapshot {
        WindowSnapshot {
            info: WindowInfo {
                win: WindowRef {
                    pid: 1,
                    window_id: 2,
                },
                app_name: "Safari".into(),
                bundle_id: "com.apple.Safari".into(),
                title: "Page".into(),
                frame: at(0., 0., 800., 600.),
                on_screen: true,
                other_desktop: false,
                focused: false,
            },
            elements,
            t_ns: 1,
        }
    }

    const DOC: &str = "AXWindow/AXWebArea";
    const INNER: &str = "AXWindow/AXWebArea/AXWebArea";

    /// A page with a button, two adverts of one size that share a path, and a sheet over it all.
    fn page_of(second: &str, cover: bool) -> WindowSnapshot {
        let mut all = vec![
            el(0, DOC, "Page", PAGE),
            el(
                1,
                &format!("{DOC}/AXButton"),
                "Weiter",
                at(40., 200., 80., 24.),
            ),
            el(2, INNER, "", at(500., 100., 250., 120.)),
            el(
                3,
                &format!("{INNER}/AXLink"),
                "Schuhe",
                at(520., 110., 80., 20.),
            ),
            el(4, INNER, "", at(500., 300., 250., 200.)),
            el(
                5,
                &format!("{INNER}/AXWebArea"),
                "",
                at(500., 300., 250., 200.),
            ),
            el(
                6,
                &format!("{INNER}/AXWebArea/AXLink"),
                second,
                at(520., 310., 80., 20.),
            ),
        ];
        if cover {
            all.push(el(7, INNER, "", PAGE));
            all.push(el(
                8,
                &format!("{INNER}/AXButton"),
                "Schließen",
                at(700., 90., 60., 24.),
            ));
        }
        snap(all)
    }

    #[test]
    fn each_embedded_document_holds_its_own_elements_though_paths_repeat() {
        let page = page_of("Hüte", true);
        let held: Vec<Vec<u32>> = frames(&page)
            .iter()
            .map(|f| f.elements.iter().map(|e| e.idx).collect())
            .collect();
        assert_eq!(held, [vec![2, 3], vec![4, 5, 6], vec![7, 8]]);
        let at = |i: usize| holder(&page, &page.elements[i]);
        assert_eq!(at(1), None, "the page's own button");
        assert_eq!(at(6), Some(page.elements[4].frame));
    }

    #[test]
    fn what_is_in_front_comes_first_and_addresses_are_left_out() {
        let mut read = page_of("Hüte", true);
        read.elements[0].value = Some("https://example.org/?token=1".into());
        read.elements[7].value = Some("https://ads.example/?user=2".into());
        let (offered, places) = page(&read, &[]);
        let order: Vec<u32> = offered.elements.iter().map(|e| e.idx).collect();
        assert_eq!(order, [7, 8, 0, 1, 2, 3, 4, 5, 6]);
        assert!(offered.elements.iter().all(|e| e.value.is_none()));
        assert_eq!(places.get(&8), Some(&Place::Front));
        assert_eq!(places.get(&3), Some(&Place::Embedded));
        assert_eq!(places.get(&1), None);
        let (offered, _) = page(&read, &fronts(&read));
        assert!(offered.elements.iter().all(|e| e.idx < 7), "hidden");
    }

    #[test]
    fn only_a_document_over_the_whole_page_is_in_front() {
        assert_eq!(fronts(&page_of("Hüte", true)), [PAGE]);
        assert!(fronts(&page_of("Hüte", false)).is_empty());
    }

    /// An advert that changes on its own leaves the page as it was; one the run works in, or a
    /// document that comes in front, does not.
    #[test]
    fn only_what_the_run_works_in_counts_as_a_change() {
        let digest = |snap: &WindowSnapshot, worked: &[Rect]| state(snap, worked).digest();
        let (before, after) = (page_of("Hüte", false), page_of("Mäntel", false));
        assert_eq!(digest(&before, &[]), digest(&after, &[]));
        let worked = [before.elements[4].frame];
        assert_ne!(digest(&before, &worked), digest(&after, &worked));
        assert_ne!(digest(&before, &[]), digest(&page_of("Hüte", true), &[]));
        // Scrolled, it is still the same document.
        let mut scrolled = after.clone();
        for e in &mut scrolled.elements[4..] {
            e.frame.y -= 120.;
        }
        assert_ne!(digest(&before, &worked), digest(&scrolled, &worked));
    }

    #[test]
    fn a_point_under_another_document_is_covered_unless_nobody_sees_it() {
        let page = page_of("Hüte", true);
        let (button, close) = (&page.elements[1], &page.elements[8]);
        assert!(covered(&page, button, &[]));
        assert!(!covered(&page, close, &[]), "in the document in front");
        assert!(!covered(&page, button, &fronts(&page)), "it is hidden");
        assert!(!covered(&page_of("Hüte", false), button, &[]));
    }

    fn read(text: &str, x: f64, y: f64) -> TextBox {
        TextBox {
            text: text.into(),
            frame: at(x, y, 120., 18.),
            confidence: 0.9,
        }
    }

    /// The page's words in the pixels disprove what the tree reports; words at the page's edges
    /// alone do not, when its middle shows something else.
    #[test]
    fn the_pages_own_words_in_the_pixels_tell_a_hidden_document() {
        let mut page = page_of("Hüte", true);
        let text = |idx, words: &str, x, y| {
            el(
                idx,
                &format!("{DOC}/AXStaticText"),
                words,
                at(x, y, 140., 20.),
            )
        };
        page.elements.insert(1, text(20, "Überschrift", 40., 90.));
        page.elements.insert(2, text(21, "Fußzeile", 40., 560.));
        page.elements
            .insert(3, text(22, "Mitte der Seite", 330., 330.));
        let edges = vec![read("Überschrift", 42., 91.), read("Fußzeile", 42., 561.)];
        let mut all = edges.clone();
        all.push(read("Mitte der Seite", 332., 331.));
        let over = fronts(&page);
        assert_eq!(hidden(&page, &over, Some(&all)), over);
        assert!(hidden(&page, &over, Some(&edges)).is_empty());
        assert!(hidden(&page, &over, None).is_empty(), "no pixels");
    }
}
