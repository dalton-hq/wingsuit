//! Visible workspace labels are context for deciding where to act. They
//! confer neither a click target nor evidence of a completed action.

use super::{link, page_controls};
use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};
use wingsuit_proto::screen::{Element, WindowSnapshot};

const MAX_LABEL: usize = 120;

fn control(role: &str) -> bool {
    role.ends_with("Button")
        || role.ends_with("Field")
        || role.starts_with("AXMenu")
        || matches!(
            role,
            "AXLink"
                | "AXToolbar"
                | "AXTextArea"
                | "AXComboBox"
                | "AXCheckBox"
                | "AXSlider"
                | "AXFrame"
                | "AXIFrame"
        )
}

struct Marker<'a> {
    kind: &'static str,
    text: Cow<'a, str>,
    element: &'a Element,
}

impl<'a> Marker<'a> {
    /// Some headings contain separate static children for each word or
    /// letter. Assemble them before privacy checks and before binding the
    /// text, so reordering the same glyphs cannot preserve a stale decision.
    fn extend(&mut self, next: &Self) -> bool {
        if !matches!(self.kind, "heading" | "status") || self.element.path != next.element.path {
            return false;
        }
        let a = self.element.frame;
        let b = next.element.frame;
        let gap = b.x - a.x - a.w;
        let h = a.h.min(b.h);
        if (a.center().1 - b.center().1).abs() > 0.25 * h || !(-1.0..=0.65 * h).contains(&gap) {
            return false;
        }
        let previous = if self.element.label.trim().is_empty() {
            self.element.value.as_deref().unwrap_or_default()
        } else {
            &self.element.label
        };
        let glyphs = previous.trim().chars().count() == 1 && next.text.chars().count() == 1;
        if !glyphs && self.element.role != "AXStaticText" {
            return false;
        }
        if !glyphs || gap > h * 0.25 {
            self.text.to_mut().push(' ');
        }
        self.text.to_mut().push_str(&next.text);
        self.element = next.element;
        true
    }
}

/// Read directly from the verified document. A heading can have an empty
/// name and a static child, and a selected control may no longer be offered.
/// An exact link to this URL says nothing about a restored in-page session.
fn markers(snap: &WindowSnapshot) -> impl Iterator<Item = Marker<'_>> {
    let unique = snap
        .elements
        .iter()
        .filter(|e| e.role == "AXWebArea" && link::in_document(e))
        .count()
        == 1;
    let blocked = snap
        .elements
        .iter()
        .filter(|e| {
            e.secure || control(&e.role) || (e.role == "AXWebArea" && !link::in_document(e))
        })
        .map(|e| e.frame)
        .collect::<Vec<_>>();
    let parts = page_controls::visible(snap).filter_map(move |e| {
        if !unique
            || !e.path.starts_with("AXWindow/")
            || e.path.rsplit_once('/')?.0.split('/').any(control)
        {
            return None;
        }
        let kind = match e.role.as_str() {
            "AXRadioButton" | "AXCheckBox" | "AXButton"
                if matches!(e.value.as_deref(), Some("1" | "true")) =>
            {
                "selected"
            }
            "AXHeading" | "AXStaticText" | "AXStatus" | "AXStatusText" => {
                let (x, y) = e.frame.center();
                if blocked.iter().any(|r| r.contains(x, y)) {
                    return None;
                }
                if e.path.split('/').any(|role| role == "AXHeading") {
                    "heading"
                } else if e.path.split('/').any(|role| {
                    matches!(
                        role,
                        "AXAlert" | "AXStatus" | "AXStatusText" | "AXLiveRegion"
                    )
                }) {
                    "status"
                } else {
                    "text"
                }
            }
            _ => return None,
        };
        let text = if e.label.trim().is_empty() && kind != "selected" {
            e.value.as_deref()?
        } else {
            &e.label
        };
        let text = text.trim();
        if text.is_empty() || text.len() > MAX_LABEL * 4 {
            return None;
        }
        Some(Marker {
            kind,
            text: Cow::Borrowed(text),
            element: e,
        })
    });
    let mut labels = Vec::<Marker<'_>>::new();
    for part in parts {
        if !labels.last_mut().is_some_and(|last| last.extend(&part)) {
            labels.push(part);
        }
    }
    labels.into_iter().filter(|m| {
        // Keep individual input glyphs, numbers and paragraphs out.
        (2..=MAX_LABEL).contains(&m.text.chars().count()) && m.text.chars().any(char::is_alphabetic)
    })
}

fn clock(digits: &str) -> bool {
    let Some((hours, rest)) = digits.split_once(':') else {
        return false;
    };
    let field = |s: &str| s.len() == 2 && s.parse::<u8>().is_ok_and(|n| n < 60);
    let time = match rest.split_once(['.', ',']) {
        Some((t, f)) if !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()) => t,
        Some(_) => return false,
        None => rest,
    };
    hours.bytes().all(|b| b.is_ascii_digit())
        && match time.split_once(':') {
            Some((m, s)) => field(m) && field(s),
            None => field(time),
        }
}

/// Only the local binding sees the unabridged marker set. Keep a clock's
/// caption while allowing its digits to advance between two key previews.
pub(super) fn text_context(snap: &WindowSnapshot) -> u64 {
    let mut labels = markers(snap)
        .filter(|m| m.kind != "selected")
        .map(|m| {
            let mut h = DefaultHasher::new();
            (&m.element.path, m.kind).hash(&mut h);
            for word in m.text.split_whitespace() {
                let digits = word.trim_matches(|c: char| !c.is_ascii_digit());
                if clock(digits) {
                    word.split_once(digits).hash(&mut h);
                } else {
                    word.hash(&mut h);
                }
            }
            h.finish()
        })
        .collect::<Vec<_>>();
    labels.sort_unstable();
    let mut h = DefaultHasher::new();
    labels.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_proto::screen::{Rect, WindowInfo, WindowRef};

    fn page(rows: &[(&str, &str)]) -> WindowSnapshot {
        let frame = Rect {
            x: 0.,
            y: 0.,
            w: 640.,
            h: 720.,
        };
        let mut snap = WindowSnapshot {
            info: WindowInfo {
                win: WindowRef {
                    pid: 30,
                    window_id: 70,
                },
                app_name: "Safari".into(),
                bundle_id: "com.apple.Safari".into(),
                title: "Unrelated tab title".into(),
                frame,
                on_screen: true,
                focused: false,
            },
            elements: vec![],
            t_ns: 0,
        };
        for (i, (path, label)) in std::iter::once(("", "Site name"))
            .chain(rows.iter().copied())
            .enumerate()
        {
            let path = if i == 0 {
                "AXWindow/AXWebArea".into()
            } else {
                format!("AXWindow/AXWebArea/{path}")
            };
            snap.elements.push(Element {
                selected: false,
                idx: i as u32,
                token: String::new(),
                role: path.rsplit('/').next().unwrap().into(),
                label: label.into(),
                path,
                value: None,
                frame: if i == 0 {
                    frame
                } else {
                    Rect {
                        x: 20.,
                        y: i as f64 * 18.,
                        w: 280.,
                        h: 16.,
                    }
                },
                enabled: true,
                focused: false,
                secure: false,
            });
        }
        snap
    }

    #[test]
    fn fragmented_headings_bind_their_spelling() {
        let mut snap = page(&[
            ("AXHeading/AXStaticText", "L"),
            ("AXHeading/AXStaticText", "i"),
            ("AXHeading/AXStaticText", "v"),
            ("AXHeading/AXStaticText", "e"),
            ("AXHeading/AXStaticText", "orders"),
            ("AXStaticText", "A"),
            ("AXStaticText", "B"),
        ]);
        for (i, e) in snap.elements.iter_mut().skip(1).enumerate() {
            e.frame = Rect {
                x: 20. + 10. * i as f64,
                y: 80.,
                w: 10.,
                h: 16.,
            };
        }
        let first = link::active_context(&snap);
        snap.elements[2].label = "v".into();
        snap.elements[3].label = "i".into();
        assert_ne!(link::active_context(&snap), first);
    }

    #[test]
    fn a_change_late_in_a_long_page_still_changes_its_context() {
        let mut snap = page(&[("AXStaticText", "Text"); 19]);
        for (i, el) in snap.elements.iter_mut().skip(1).enumerate() {
            el.label = format!("Caption {i}");
        }
        let late = snap.elements.last_mut().unwrap();
        late.path = "AXWindow/AXWebArea/AXHeading/AXStaticText".into();
        late.label = "Read-only workspace".into();
        let first = link::active_context(&snap);
        snap.elements[18].label = "Live workspace".into();
        assert_ne!(link::active_context(&snap), first);
    }
}
