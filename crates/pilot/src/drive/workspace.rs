//! Visible workspace labels are context for deciding where to act. They
//! confer neither a click target nor evidence of a completed action.

use super::{interactive, link};
use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};
use wingsuit_proto::screen::{Element, WindowSnapshot};

const MAX_ROWS: usize = 16;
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
    let parts = interactive::visible(snap).filter_map(move |e| {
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

/// Observation-local W rows for mode review only. Never include the tab
/// title, URLs, fields, control values or labels from another document.
pub(super) fn describe(snap: &WindowSnapshot, secrets: &[String]) -> String {
    let mut list = markers(snap).collect::<Vec<_>>();
    list.sort_by_key(|m| m.kind == "text");
    let mut rows = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for marker in list {
        let raw = marker.text.as_ref();
        let label = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if raw.contains("://")
            || raw.contains('@')
            || crate::sources::confidential(raw)
            || crate::sources::confidential(&label)
            || secrets
                .iter()
                .any(|s| !s.is_empty() && (raw.contains(s) || label.contains(s)))
            || (marker.kind == "selected" && interactive::private_or_risky(marker.element, secrets))
            || !seen.insert(label.clone())
        {
            continue;
        }
        rows.push(format!("W{} {} {label:?}", rows.len() + 1, marker.kind));
        if rows.len() == MAX_ROWS {
            break;
        }
    }
    rows.join("\n")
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
    fn independent_workspaces_use_in_page_labels_and_never_current_link_names() {
        let mut snap = page(&[
            ("AXLink", "Tutorial"),
            ("AXStaticText", "Welcome!"),
            ("AXHeading", ""),
            ("AXHeading/AXStaticText", "Official\nassessment"),
            ("AXRadioButton", "Timed"),
            ("AXAlert/AXStaticText", ""),
            ("AXStaticText", "A"),
            ("AXStaticText", "1:02.33"),
        ]);
        snap.elements[1].value = Some("current".into());
        snap.elements[3].value = Some("Official assessment".into());
        snap.elements[5].value = Some("1".into());
        snap.elements[5].enabled = false;
        snap.elements[6].value = Some("Prior attempt resumed".into());
        assert_eq!(
            describe(&snap, &[]),
            "W1 heading \"Official assessment\"\nW2 selected \"Timed\"\nW3 status \"Prior attempt resumed\"\nW4 text \"Welcome!\""
        );
    }

    #[test]
    fn fragmented_headings_bind_the_spelling_without_promoting_input_glyphs() {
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
        assert_eq!(describe(&snap, &[]), "W1 heading \"Live orders\"");
        assert!(describe(&snap, &["Live orders".into()]).is_empty());
        let first = link::active_context(&snap);
        snap.elements[2].label = "v".into();
        snap.elements[3].label = "i".into();
        assert_ne!(link::active_context(&snap), first);
    }

    #[test]
    fn no_fields_hidden_labels_urls_or_private_data_become_workspace_evidence() {
        let mut snap = page(&[
            ("AXTextField/AXStaticText", "Draft"),
            ("AXWebArea/AXHeading", "Frame"),
            ("AXButton/AXStaticText", "Unselected option"),
            ("AXStaticText", "API key"),
            ("AXStaticText", "Wrapped\nprivate value"),
            ("AXHeading", "https://test.example/"),
            ("AXStaticText", "name@example.org"),
            ("AXStaticText", "Detached field text"),
            ("AXTextField", "Input"),
            ("AXHeading", "Hidden"),
            ("AXStaticText", "Offscreen"),
        ]);
        snap.elements[9].frame = snap.elements[8].frame;
        snap.elements[10].secure = true;
        snap.elements[11].frame.x = -400.;
        assert!(describe(&snap, &["Wrapped private value".into()]).is_empty());
    }

    #[test]
    fn headings_survive_a_full_list_and_changes_beyond_the_cap_are_still_checked() {
        let mut snap = page(&[("AXStaticText", "Text"); MAX_ROWS + 3]);
        for (i, el) in snap.elements.iter_mut().skip(1).enumerate() {
            el.label = format!("Caption {i}");
        }
        let late = snap.elements.last_mut().unwrap();
        late.path = "AXWindow/AXWebArea/AXHeading/AXStaticText".into();
        late.label = "Read-only workspace".into();
        let shown = describe(&snap, &[]);
        assert!(shown.starts_with("W1 heading \"Read-only workspace\"\n"));
        assert_eq!(shown.lines().count(), MAX_ROWS);
        let first = link::active_context(&snap);
        snap.elements[MAX_ROWS + 1].label = "Live workspace".into();
        assert_eq!(describe(&snap, &[]), shown);
        assert_ne!(link::active_context(&snap), first);
    }
}
