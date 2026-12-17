//! What a web page shows its reader: the visible parts of the verified document, and a digest
//! of its input state. The exact-link opener, the workspace markers and dialog dismissal bind
//! their checks to these.
use super::*;
use std::hash::{Hash, Hasher};

pub(super) fn visible(snap: &WindowSnapshot) -> impl Iterator<Item = &Element> {
    let viewport = snap
        .elements
        .iter()
        .find(|e| link::in_document(e) && e.role == "AXWebArea")
        .map(|e| e.frame);
    snap.elements.iter().filter(move |e| {
        let (x, y) = e.frame.center();
        snap.info.on_screen
            && e.frame.area() > 0.
            && snap.info.frame.contains(x, y)
            && viewport.is_some_and(|v| v.contains(x, y))
            && link::in_document(e)
            && !e.secure
            && !e
                .path
                .split('/')
                .any(|part| matches!(part, "AXToolbar" | "AXSecureTextField"))
    })
}

/// A rotating banner or countdown away from a control is not a new
/// document. Bind input to edits, focused values and the visible glyphs.
pub(super) fn control_state(snap: &WindowSnapshot) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    link::active_context(snap).hash(&mut h);
    for e in visible(snap).filter(|e| commit::is_text_role(&e.role) || glyph(e).is_some()) {
        (&e.role, &e.label, &e.value).hash(&mut h);
        if commit::is_text_role(&e.role) {
            (&e.path, e.focused, e.enabled, verify::is_secure(e)).hash(&mut h);
        }
    }
    h.finish()
}

fn glyph(el: &Element) -> Option<char> {
    if el.role != "AXStaticText"
        || el.secure
        || el.path.split('/').any(|part| {
            matches!(
                part,
                "AXButton" | "AXLink" | "AXComboBox" | "AXSearchField" | "AXSecureTextField"
            ) || commit::is_text_role(part)
        })
    {
        return None;
    }
    let t = if el.label.trim().is_empty() {
        el.value.as_deref()?
    } else {
        &el.label
    }
    .trim();
    (t.len() == 1 && t.as_bytes()[0].is_ascii_alphanumeric()).then(|| t.as_bytes()[0] as char)
}
