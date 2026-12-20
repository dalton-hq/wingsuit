//! Windows whose accessibility tree says too little, measured and never looked up by app: few
//! actionable elements, controls with no names, or words on screen the tree leaves out. Their
//! steps read the pixels early: the OCR's text joins what the agent sees.

use std::collections::HashSet;

use wingsuit_proto::messages::TextBox;
use wingsuit_proto::screen::WindowSnapshot;

use crate::candidates::actionable;
use crate::ocr::elements_from_ocr;

/// Fewer actionable elements than this, and a window is sparse (pinned).
pub const SPARSE_BELOW: usize = 25;

/// Under this share of controls that say anything about themselves, a window is sparse.
const NAMED_SHARE: f64 = 0.5;
/// Over this share of the screen's words missing from the tree, an app describes itself poorly.
pub const MISSED_SHARE: f64 = 0.4;
/// Fewer words on screen than this say nothing about the tree.
const MIN_WORDS: usize = 30;

/// How many of the window's elements a step could act on.
pub fn actionable_count(snap: &WindowSnapshot) -> usize {
    snap.elements.iter().filter(|e| actionable(e)).count()
}

/// Whether the snapshot says too little, measured on the window itself: fewer than
/// [`SPARSE_BELOW`] actionable elements, or most of them with neither a name nor a value.
pub fn is_sparse(snap: &WindowSnapshot) -> bool {
    let (mut all, mut said) = (0usize, 0usize);
    for e in snap.elements.iter().filter(|e| actionable(e)) {
        all += 1;
        let says = |s: &str| !s.trim().is_empty();
        if says(&e.label) || e.value.as_deref().is_some_and(says) {
            said += 1;
        }
    }
    all < SPARSE_BELOW || (said as f64) < all as f64 * NAMED_SHARE
}

/// The share of the words the OCR read on screen that no element says, in any app. `None` when
/// the screen shows too few words to judge by.
pub fn tree_misses(snap: &WindowSnapshot, boxes: &[TextBox]) -> Option<f64> {
    fn words(text: &str) -> impl Iterator<Item = String> + '_ {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() > 1)
            .map(str::to_lowercase)
    }
    let shown: Vec<String> = boxes.iter().flat_map(|b| words(&b.text)).collect();
    if shown.len() < MIN_WORDS {
        return None;
    }
    let said: HashSet<String> = snap
        .elements
        .iter()
        .flat_map(|e| words(&e.label).chain(words(e.value.as_deref().unwrap_or_default())))
        .chain(words(&snap.info.title))
        .collect();
    let missed = shown.iter().filter(|w| !said.contains(*w)).count();
    Some(missed as f64 / shown.len() as f64)
}

/// The window's elements with the OCR's lines after them, as one snapshot to list candidates
/// from. The OCR lines are numbered after the tree's last `idx`; a line that only repeats an
/// actionable element's label is dropped (the element is the better target). The result is
/// for candidates only: the check after an action diffs the driver's own snapshot.
pub fn merge_ocr(snap: &WindowSnapshot, boxes: &[TextBox]) -> WindowSnapshot {
    let next = snap.elements.iter().map(|e| e.idx + 1).max().unwrap_or(0);
    let named: Vec<String> = snap
        .elements
        .iter()
        .filter(|e| actionable(e))
        .map(|e| e.label.trim().to_lowercase())
        .collect();
    let mut elements = snap.elements.clone();
    elements.extend(
        elements_from_ocr(boxes)
            .into_iter()
            .filter(|e| !named.contains(&e.label.trim().to_lowercase()))
            .map(|mut e| {
                e.idx += next;
                e.token = format!("ocr:{}", e.idx);
                e
            }),
    );
    WindowSnapshot {
        info: snap.info.clone(),
        elements,
        t_ns: snap.t_ns,
    }
}
