//! The tree can report a cover the screen does not show: a frame the size of
//! the page that a site keeps hidden (a copy of itself parked behind the
//! page), or an ad slot left empty. The pixels decide. When the page's own
//! words show through the reported cover where the tree puts them, nothing
//! visible covers the page, and its controls may be pressed while the tree
//! keeps reporting the same cover.
use super::{Element, WindowSnapshot, document, layer, timed};
use wingsuit_proto::{messages::TextBox, screen::Rect};

/// What the pixels say about the cover the tree reports.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Cover {
    /// The tree reports no cover.
    #[default]
    None,
    /// A cover the pixels show, or one nothing disproved.
    Shown,
    /// The page's own words show through the cover the tree reports.
    Unseen(Evidence),
}

impl Cover {
    /// The evidence a click may pass, when the pixels disproved the cover.
    pub(crate) fn unseen(&self) -> Option<Evidence> {
        match self {
            Self::Unseen(evidence) => Some(evidence.clone()),
            _ => None,
        }
    }
}

/// The tree's evidence of a cover: which check fires, and where the nested
/// documents in view sit. Page text is left out: a clock on the page changes
/// every second, a new frame or a moved one does not.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Evidence {
    timed: bool,
    layer: bool,
    frames: Vec<Rect>,
}

/// The tree's evidence, when it reports a cover.
pub(crate) fn evidence(snap: &WindowSnapshot) -> Option<Evidence> {
    let root = document(snap)?;
    let (timed, layer) = (timed::suspected(snap, root), layer::suspected(snap, root));
    if !timed && !layer {
        return None;
    }
    let view = layer::visible(snap.info.frame, root.frame);
    Some(Evidence {
        timed,
        layer,
        frames: snap
            .elements
            .iter()
            .filter(|e| nested(e) && e.frame.intersects(&view))
            .map(|e| e.frame)
            .collect(),
    })
}

/// Whether the cover the tree reports is on screen, from the text read in
/// the window's pixels. Without pixels the tree decides.
pub(crate) fn cover(snap: &WindowSnapshot, boxes: Option<&[TextBox]>) -> Cover {
    let Some(evidence) = evidence(snap) else {
        return Cover::None;
    };
    let (Some(root), Some(boxes), Some(claimed)) = (document(snap), boxes, claimed(snap)) else {
        return Cover::Shown;
    };
    let view = layer::visible(snap.info.frame, root.frame);
    let words = words(snap, root);
    let through = |frame: &Rect| shows_through(layer::visible(view, *frame), &words, boxes);
    if !claimed.is_empty() && claimed.iter().all(through) {
        Cover::Unseen(evidence)
    } else {
        Cover::Shown
    }
}

/// A document inside the page's document.
fn nested(e: &Element) -> bool {
    e.role == "AXWebArea" && e.path.split('/').filter(|p| *p == "AXWebArea").count() > 1
}

/// The frames of the nested documents that alone make the page look covered.
/// `None` when the page looks covered without any of them: a caption alone
/// has no frame the pixels could clear.
fn claimed(snap: &WindowSnapshot) -> Option<Vec<Rect>> {
    let keeping = |kept: Option<usize>| WindowSnapshot {
        info: snap.info.clone(),
        elements: snap
            .elements
            .iter()
            .enumerate()
            .filter(|(i, e)| !nested(e) || Some(*i) == kept)
            .map(|(_, e)| e.clone())
            .collect(),
        t_ns: snap.t_ns,
    };
    if super::obstructed(&keeping(None)) {
        return None;
    }
    Some(
        snap.elements
            .iter()
            .enumerate()
            .filter(|(i, e)| nested(e) && super::obstructed(&keeping(Some(*i))))
            .map(|(_, e)| e.frame)
            .collect(),
    )
}

/// The page's own visible words, as the tree names them.
fn words<'a>(snap: &'a WindowSnapshot, root: &Element) -> Vec<(&'a Element, String)> {
    snap.elements
        .iter()
        .filter(|e| {
            matches!(
                e.role.as_str(),
                "AXStaticText" | "AXHeading" | "AXButton" | "AXLink"
            ) && !e.secure
                && e.path.starts_with(&format!("{}/", root.path))
                && e.path.split('/').filter(|p| *p == "AXWebArea").count() == 1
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

/// At least two of the page's words read where the tree puts them inside
/// `region`, and, when the middle of `region` holds page text, some of it
/// read there too: a sheet that dims the page can show its edges through,
/// and holds its own panel in the middle.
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
