use wingsuit_eyes::candidates::{actionable, app_candidates, build, line};
use wingsuit_proto::screen::{ActionKind, Element, Rect, WindowInfo, WindowRef, WindowSnapshot};

fn el(idx: u32, role: &str, label: &str, value: Option<&str>, frame: Rect) -> Element {
    Element {
        idx,
        token: format!("s1:{idx}"),
        role: role.to_string(),
        label: label.to_string(),
        value: value.map(str::to_string),
        frame,
        enabled: true,
        focused: false,
        path: format!("0/{idx}"),
        secure: false,
    }
}

fn r(x: f64, y: f64) -> Rect {
    Rect {
        x,
        y,
        w: 80.0,
        h: 24.0,
    }
}

fn snap(elements: Vec<Element>) -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: WindowRef {
                pid: 1,
                window_id: 2,
            },
            app_name: "App".into(),
            bundle_id: "com.example.app".into(),
            title: "Window".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            focused: true,
        },
        elements,
        t_ns: 1,
    }
}

/// The PDF's Mail window.
fn mail() -> WindowSnapshot {
    let mut area = el(
        3,
        "AXTextArea",
        "Your reply",
        Some("I'm in, see you Thursday."),
        Rect {
            x: 20.0,
            y: 200.0,
            w: 600.0,
            h: 200.0,
        },
    );
    area.focused = true;
    let mut archive = el(4, "AXButton", "Archive", None, r(300.0, 20.0));
    archive.enabled = false;
    snap(vec![
        el(0, "AXButton", "Save draft", None, r(100.0, 20.0)),
        el(1, "AXButton", "Send", None, r(200.0, 20.0)),
        el(2, "AXStaticText", "Dana", None, r(20.0, 60.0)),
        area,
        archive,
        el(5, "AXButton", "Hidden", None, r(20.0, 5000.0)),
    ])
}

fn labels(snap: &WindowSnapshot, hint: Option<ActionKind>, said: &str, max: usize) -> Vec<String> {
    build(snap, said, hint, max)
        .items
        .iter()
        .map(|c| snap.elements[c.element_idx as usize].label.clone())
        .collect()
}

#[test]
fn send_ranks_first() {
    let s = mail();
    let list = build(&s, "click send", Some(ActionKind::Click), 20);
    let first = list.by_n(1).unwrap();
    assert_eq!(s.elements[first.element_idx as usize].label, "Send");
    assert_eq!(list.win, s.info.win);
}

#[test]
fn prefix_matches() {
    let s = snap(vec![
        el(0, "AXButton", "Costs", None, r(10.0, 10.0)),
        el(1, "AXCell", "Notes", None, r(10.0, 40.0)),
        el(2, "AXCell", "Revenue", None, r(10.0, 70.0)),
    ]);
    assert_eq!(labels(&s, None, "rev", 20)[0], "Revenue");
}

#[test]
fn disabled_and_offscreen_excluded() {
    let s = mail();
    let l = labels(&s, None, "archive hidden", 20);
    assert!(!l.contains(&"Archive".to_string()));
    assert!(!l.contains(&"Hidden".to_string()));
    assert!(
        !l.contains(&"Dana".to_string()),
        "static text is not actionable"
    );
    assert_eq!(l.len(), 3);
}

#[test]
fn max_respected() {
    let els = (0..30)
        .map(|i| {
            el(
                i,
                "AXButton",
                &format!("Item {i}"),
                None,
                r(10.0, 10.0 + 25.0 * f64::from(i)),
            )
        })
        .collect();
    assert_eq!(build(&snap(els), "item", None, 5).items.len(), 5);
}

#[test]
fn numbered_from_one() {
    let list = build(&mail(), "send", None, 20);
    let ns: Vec<u32> = list.items.iter().map(|c| c.n).collect();
    assert_eq!(ns, vec![1, 2, 3]);
    assert!(list.by_n(0).is_none());
    assert!(list.by_n(4).is_none());
    assert_eq!(list.options().get("1"), Some(&list.items[0].line));
}

#[test]
fn render_cuts_whole_lines() {
    let list = build(&mail(), "send", None, 20);
    let full = list.render(10_000);
    assert_eq!(full.lines().count(), 3);
    let cut = list.render(25);
    assert!(cut.chars().count() <= 25);
    assert_eq!(cut, list.items[0].line);
    for l in cut.lines() {
        assert!(list.items.iter().any(|c| c.line == l));
    }
    assert_eq!(list.render(0), "");
}

#[test]
fn no_match_reading_order() {
    let s = mail();
    // Reading order: y then x. Save draft (100,20) < Send (200,20) < reply (20,200).
    assert_eq!(
        labels(&s, None, "banana", 20),
        vec!["Save draft", "Send", "Your reply"]
    );
}

#[test]
fn line_format_exact() {
    let s = mail();
    assert_eq!(line(7, &s.elements[1]), "7. button \"Send\"");
    assert_eq!(
        line(3, &s.elements[3]),
        "3. area \"Your reply\" = \"I'm in, see you Thursday.\" · focused"
    );
}

#[test]
fn line_truncates_value_and_label() {
    let long_value = "x".repeat(100);
    let long_label = "y".repeat(100);
    let e = el(
        0,
        "AXTextField",
        &long_label,
        Some(&long_value),
        r(0.0, 0.0),
    );
    let l = line(1, &e);
    assert!(l.contains('…'));
    assert!(l.starts_with("1. field \""));
    assert!(l.chars().count() < 1 + 2 + 5 + 62 + 4 + 42 + 1);
}

#[test]
fn hint_prior_prefers_fields_for_type() {
    let s = snap(vec![
        el(0, "AXButton", "Reply", None, r(10.0, 10.0)),
        el(1, "AXTextArea", "Reply", None, r(10.0, 50.0)),
    ]);
    assert_eq!(
        build(&s, "reply", Some(ActionKind::Type), 5).items[0].element_idx,
        1
    );
    assert_eq!(
        build(&s, "reply", Some(ActionKind::Click), 5).items[0].element_idx,
        0
    );
}

#[test]
fn actionable_checks() {
    let s = mail();
    assert!(actionable(&s.elements[1]));
    assert!(!actionable(&s.elements[2]));
    assert!(!actionable(&s.elements[4]));
    let mut zero = s.elements[1].clone();
    zero.frame.w = 0.0;
    assert!(!actionable(&zero));
}

#[test]
fn app_candidates_rank() {
    let apps: Vec<String> = ["Mail", "Safari", "Numbers", "Notes"]
        .map(String::from)
        .to_vec();
    let got = app_candidates(&apps, "open numbers", 3);
    assert_eq!(got.len(), 3);
    assert_eq!(got[0], (1, "Numbers".to_string()));
    assert_eq!(got[1].0, 2);
}

#[test]
fn scroll_hint_offers_scroll_areas() {
    let s = snap(vec![
        el(0, "AXButton", "Go", None, r(10.0, 10.0)),
        el(
            1,
            "AXScrollArea",
            "",
            None,
            Rect {
                x: 0.0,
                y: 100.0,
                w: 500.0,
                h: 400.0,
            },
        ),
    ]);
    assert_eq!(build(&s, "scroll down", None, 5).items.len(), 1);
    let list = build(&s, "scroll down", Some(ActionKind::Scroll), 5);
    assert_eq!(list.items.len(), 2);
    assert!(list.items.iter().any(|c| c.element_idx == 1));
}
