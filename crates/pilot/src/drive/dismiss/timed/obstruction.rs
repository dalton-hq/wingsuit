//! WebKit can publish the heading and status before it exposes the embedded
//! document. This check only vetoes page input. It never binds a timer or
//! makes the control inside or below a panel eligible for a press.
use super::{Element, WindowSnapshot, countdown, encloses, title};

fn outer_row(root: &Element, e: &Element) -> bool {
    let Some(path) = e
        .path
        .strip_prefix(&root.path)
        .and_then(|p| p.strip_prefix('/'))
    else {
        return false;
    };
    let mut parts = path.rsplit('/');
    parts.next() == Some(e.role.as_str())
        && parts.all(|r| matches!(r, "AXGroup" | "AXHeading" | "AXScrollArea" | "AXDialog"))
}

fn caption(e: &Element) -> Option<&str> {
    if !matches!(e.role.as_str(), "AXStaticText" | "AXHeading") || !(8.0..=48.).contains(&e.frame.h)
    {
        return None;
    }
    let label = e.label.trim();
    let text = if label.is_empty() {
        e.value.as_deref()?.trim()
    } else {
        label
    };
    (!text.is_empty() && text.len() <= 128).then_some(text)
}

fn loading(text: &str) -> bool {
    let lower = text
        .trim_end_matches(['.', '…'])
        .trim_end()
        .to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "loading" | "ad loading" | "advertisement loading" | "loading ad" | "loading advertisement"
    )
}

pub(super) fn suspected(snap: &WindowSnapshot, root: &Element) -> bool {
    let (win, page) = (snap.info.frame, root.frame);
    let (left, top) = (win.x.max(page.x), win.y.max(page.y));
    let width = (win.x + win.w).min(page.x + page.w) - left;
    let height = (win.y + win.h).min(page.y + page.h) - top;
    let (x, y) = (left + width / 2., top + height / 2.);
    let centered = |e: &Element| {
        !e.secure
            && (e.frame.center().0 - x).abs() <= 8.
            && encloses(win, e.frame)
            && encloses(page, e.frame)
            && outer_row(root, e)
    };
    snap.elements.iter().any(|heading| {
        let h = heading.frame;
        let above = y - h.center().1;
        if !(32.0..=height * 0.42).contains(&above)
            || !centered(heading)
            || !caption(heading).is_some_and(title)
        {
            return false;
        }
        snap.elements.iter().any(|other| {
            let f = other.frame;
            let gap = f.y - (h.y + h.h);
            if gap < 0. || !centered(other) {
                return false;
            }
            let below = f.center().1 - y;
            if other.role == "AXWebArea" {
                return gap <= 80. && f.w >= 96. && f.h >= 64. && below.abs() <= height * 0.12;
            }
            let Some(status) = caption(other) else {
                return false;
            };
            // A loading label sits in the middle of the future frame.
            // The timer sits below it, opposite the heading. Inline banners
            // and unrelated clocks elsewhere on the page don't form a pair.
            gap >= 24.
                && ((below.abs() <= height * 0.12 && loading(status))
                    || ((32.0..=height * 0.42).contains(&below)
                        && (above - below).abs() <= height * 0.18
                        && countdown(status).is_some()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        drive::{dismiss, interactive, link},
        skills::Selector,
        web::WebRequest,
    };
    use serde_json::json;
    use wingsuit_hands::cua::parse_window_state;

    // Exercise the driver's parent-index reconstruction. The page extends
    // below the window. Enter is visible below the panel but behind its shade.
    fn sample() -> WindowSnapshot {
        let mut snap = parse_window_state(&json!({
            "pid": 71, "window_id": 4, "window_title": "Practice",
            "elements": [
                {"element_index": 1, "role": "AXWindow",
                 "frame": {"x": 0, "y": 25, "w": 1800, "h": 1080}},
                {"element_index": 3, "parent_index": 1, "role": "AXWebArea",
                 "value": "https://example.org/practice",
                 "frame": {"x": 0, "y": 125, "w": 1800, "h": 3200}},
                {"element_index": 5, "parent_index": 1, "role": "AXToolbar"},
                {"element_index": 6, "parent_index": 5, "role": "AXTextField",
                 "label": "Smart Search Field"},
                {"element_index": 7, "parent_index": 3, "role": "AXButton",
                 "label": "Enter", "element_token":"entry",
                 "frame": {"x": 1100, "y": 806, "w": 90, "h": 52}},
                {"element_index": 11, "parent_index": 3, "role": "AXGroup"},
                {"element_index": 14, "parent_index": 11, "role": "AXStaticText",
                 "label": "Please view this ad to continue",
                 "frame": {"x": 789, "y": 453, "w": 222, "h": 19}},
                {"element_index": 17, "parent_index": 11, "role": "AXStaticText",
                 "value": "You will receive your reward in 12 seconds",
                 "frame": {"x": 764, "y": 763, "w": 272, "h": 17}}
            ]
        }))
        .unwrap();
        snap.info.bundle_id = "com.apple.Safari".into();
        snap
    }

    #[test]
    fn a_late_status_or_grouped_frame_vetoes_the_same_enabled_button() {
        let mut clear = sample();
        clear.elements.truncate(5);
        let button = &clear.elements[4];
        let target = link::Request::Bound {
            page: WebRequest {
                url: clear.elements[1].value.clone().unwrap(),
                browser: None,
            },
            selector: Selector::of(button),
            siblings: vec![button.frame],
            frame: button.frame,
            state: interactive::target_state(&clear, button),
            correction: false,
        };
        assert!(target.target(&clear, &clear.info).is_some());
        for signal in ["countdown", "loading", "frame", "direct"] {
            let mut covered = sample();
            let status = &mut covered.elements[7];
            match signal {
                "loading" => {
                    status.frame.y = 608.;
                    status.value = None;
                    status.label = "Ad Loading...".into();
                }
                "frame" => {
                    status.role = "AXWebArea".into();
                    status.path = "AXWindow/AXWebArea/AXGroup/AXGroup/AXWebArea".into();
                    status.value = None;
                    status.frame = super::super::Rect {
                        x: 750.,
                        y: 490.,
                        w: 300.,
                        h: 250.,
                    };
                }
                "direct" => {
                    status.path = "AXWindow/AXWebArea/AXStaticText".into();
                    status.label = "Continue in 4 seconds".into();
                    status.value = None;
                    covered.elements[6].path = "AXWindow/AXWebArea/AXStaticText".into();
                }
                _ => {}
            }
            assert!(dismiss::obstructed(&covered), "{signal}");
            assert!(target.target(&covered, &clear.info).is_none(), "{signal}");
            assert!(dismiss::probe(&covered, &[], None).is_err(), "{signal}");
        }
    }

    #[test]
    fn a_banner_or_unrelated_status_does_not_block_the_page() {
        for case in [
            "side",
            "top",
            "nested",
            "clock",
            "no heading",
            "no status",
            "link",
        ] {
            let mut snap = sample();
            match case {
                "side" => {
                    for e in &mut snap.elements[6..] {
                        e.frame.x += 480.;
                    }
                }
                "top" => {
                    snap.elements[6].frame.y = 180.;
                    snap.elements[7].frame.y = 280.;
                }
                "nested" => {
                    snap.elements[7].path = "AXWindow/AXWebArea/AXWebArea/AXStaticText".into()
                }
                "clock" => snap.elements[7].value = Some("Elapsed time: 12 seconds".into()),
                "no heading" => {
                    snap.elements.remove(6);
                }
                "no status" => {
                    snap.elements.pop();
                }
                "link" => snap.elements[6].path = "AXWindow/AXWebArea/AXLink/AXStaticText".into(),
                _ => unreachable!(),
            }
            assert!(!dismiss::obstructed(&snap), "{case}");
        }
    }
}
