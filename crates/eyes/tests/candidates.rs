use wingsuit_eyes::candidates::{
    CandidateList, HIDDEN, Place, actionable, build, build_hiding, build_placed, hide, line,
    line_hiding,
};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};

fn el(idx: u32, role: &str, label: &str, value: Option<&str>, frame: Rect) -> Element {
    Element {
        selected: false,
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
            other_desktop: false,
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

fn lines(list: &CandidateList) -> String {
    let lines: Vec<&str> = list.items.iter().map(|c| c.line.as_str()).collect();
    lines.join("\n")
}

fn labels(snap: &WindowSnapshot, said: &str, max: usize) -> Vec<String> {
    build(snap, said, max)
        .items
        .iter()
        .map(|c| snap.elements[c.element_idx as usize].label.clone())
        .collect()
}

#[test]
fn send_ranks_first() {
    let s = mail();
    let list = build(&s, "click send", 20);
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
    assert_eq!(labels(&s, "rev", 20)[0], "Revenue");
}

#[test]
fn disabled_and_offscreen_excluded() {
    let s = mail();
    let l = labels(&s, "archive hidden", 20);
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
    assert_eq!(build(&snap(els), "item", 5).items.len(), 5);
}

#[test]
fn numbered_from_one() {
    let list = build(&mail(), "send", 20);
    let ns: Vec<u32> = list.items.iter().map(|c| c.n).collect();
    assert_eq!(ns, vec![1, 2, 3]);
    assert!(list.by_n(0).is_none());
    assert!(list.by_n(4).is_none());
}

#[test]
fn no_match_reading_order() {
    let s = mail();
    // Reading order: y then x. Save draft (100,20) < Send (200,20) < reply (20,200).
    assert_eq!(
        labels(&s, "banana", 20),
        vec!["Save draft", "Send", "Your reply"]
    );
}

/// What a page holds above the part on screen sits on that part's upper edge in Chromium, a
/// point high: first in reading order, and not what anyone sees.
#[test]
fn what_shows_comes_before_what_is_scrolled_away() {
    let above = |i: u32, label: &str| {
        let mut e = el(i, "AXLink", label, None, r(20.0, 60.0));
        e.frame.h = 1.0;
        e
    };
    let s = snap(vec![
        above(0, "Contents"),
        above(1, "History"),
        el(2, "AXLink", "Breeding", None, r(20.0, 300.0)),
    ]);
    assert_eq!(
        labels(&s, "banana", 20),
        vec!["Breeding", "Contents", "History"]
    );
    // One the words name comes first wherever it is: it can be pressed there.
    assert_eq!(labels(&s, "open the history", 1), vec!["History"]);
}

/// The table of a web page: a row of cells, one of them holding a button and one nothing.
fn table() -> WindowSnapshot {
    let at = |i: u32, role: &str, label: &str, x: f64, path: &str| {
        let mut e = el(i, role, label, None, r(x, 100.0));
        e.path = format!("AXWindow/AXTable/{path}");
        e
    };
    snap(vec![
        at(0, "AXRow", "", 20.0, "AXRow"),
        at(1, "AXCell", "Ada Moss", 20.0, "AXRow/AXCell"),
        at(
            2,
            "AXStaticText",
            "Ada Moss",
            20.0,
            "AXRow/AXCell/AXStaticText",
        ),
        at(3, "AXCell", "", 110.0, "AXRow/AXCell"),
        at(4, "AXButton", "Delete", 110.0, "AXRow/AXCell/AXButton"),
        at(5, "AXCell", "", 200.0, "AXRow/AXCell"),
        at(6, "AXRow", "", 20.0, "AXRow"),
    ])
}

/// Live 2026-12-20: a table of five rows by four put 49 nameless rows and cells on the list.
#[test]
fn a_nameless_row_or_cell_gives_way_to_what_it_holds() {
    // An empty cell can be one to fill in: it stays, after everything with a name.
    assert_eq!(
        labels(&table(), "banana", 20),
        ["Ada Moss", "Delete", "", ""]
    );
    assert_eq!(labels(&table(), "banana", 2), ["Ada Moss", "Delete"]);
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
fn actionable_checks() {
    let s = mail();
    assert!(actionable(&s.elements[1]));
    assert!(!actionable(&s.elements[2]));
    assert!(!actionable(&s.elements[4]));
    let mut zero = s.elements[1].clone();
    zero.frame.w = 0.0;
    assert!(!actionable(&zero));
}

// ---------------------------------------------------------------- values never shown

/// Fix round 4, Important 2 (a): a field whose name names a secret (a plain CVC or PIN box is
/// common) never shows its value, in the line or the list built from the snapshot. Its name
/// still shows, so "click the security code field" still finds it.
#[test]
fn a_field_named_for_a_secret_never_shows_its_value() {
    for label in [
        "Security code",
        "Password",
        "Your PIN",
        "One-time code",
        "CVC",
        "Verification code",
    ] {
        let e = el(1, "AXTextField", label, Some("123"), r(0.0, 0.0));
        assert_eq!(line(1, &e), format!("1. field \"{label}\" = \"{HIDDEN}\""));
        let list = build(&snap(vec![e]), "click pay", 10);
        let lines = lines(&list);
        assert!(!lines.contains("123") && lines.contains(label), "{lines}");
    }
    let name = el(1, "AXTextField", "Name", Some("Dana"), r(0.0, 0.0));
    assert_eq!(line(1, &name), "1. field \"Name\" = \"Dana\"");
}

/// Fix round 4, Important 2 (b): a value that holds a secret typed earlier in the run is
/// never shown, whatever the field is named; nor is a label that holds it (a text area's
/// label can be its value, and OCR labels are the text on screen).
#[test]
fn a_secret_typed_earlier_is_never_shown() {
    let typed = vec!["5566".to_string()];
    let code = el(1, "AXTextField", "Enter code", Some("5566"), r(0.0, 0.0));
    assert_eq!(
        line_hiding(1, &code, &typed),
        format!("1. field \"Enter code\" = \"{HIDDEN}\"")
    );
    let echo = el(
        2,
        "AXTextArea",
        "code 5566 sent",
        Some("x 5566 y"),
        r(0.0, 40.0),
    );
    assert_eq!(
        line_hiding(2, &echo, &typed),
        format!("2. area \"{HIDDEN}\" = \"{HIDDEN}\"")
    );
    let pay = el(3, "AXButton", "Pay", None, r(0.0, 80.0));
    let list = build_hiding(&snap(vec![code, echo, pay]), "click pay", 10, &typed);
    let lines = lines(&list);
    assert!(!lines.contains("5566") && lines.contains("Pay"), "{lines}");
    // Nothing typed: shown as before.
    let plain = el(1, "AXTextField", "Enter code", Some("5566"), r(0.0, 0.0));
    assert_eq!(line_hiding(1, &plain, &[]), line(1, &plain));
    assert!(line(1, &plain).contains("5566"));
}

/// Free text built from a snapshot (the focused field's name, a field's value for Compose)
/// has every secret typed earlier in the run masked.
#[test]
fn hide_masks_every_secret_typed_earlier() {
    let typed = vec!["5566".to_string(), "open sesame".to_string(), String::new()];
    assert_eq!(
        hide("Focused: field \"5566\" and open sesame", &typed),
        format!("Focused: field \"{HIDDEN}\" and {HIDDEN}")
    );
    assert_eq!(hide("nothing here", &typed), "nothing here");
}

/// A selected row, item or tab says so, so a model sees which mailbox, file or sidebar entry
/// is current without clicking it again.
#[test]
fn a_selected_element_says_so() {
    let mut row = el(0, "AXRow", "Inbox", None, r(0.0, 0.0));
    assert!(!line(4, &row).contains("selected"));
    row.selected = true;
    assert!(
        line(4, &row).ends_with("\"Inbox\" · selected"),
        "{}",
        line(4, &row)
    );
}

/// The window's own buttons are always offered, whatever the words say and in any language,
/// and always last: on top of the cap, so they never take a better element's place.
#[test]
fn the_windows_own_buttons_come_last_and_never_take_a_place() {
    let s = snap(vec![
        el(0, "AXButton", "close window", None, r(10.0, 5.0)),
        el(1, "AXButton", "minimize window", None, r(30.0, 5.0)),
        el(2, "AXTextField", "Search", None, r(200.0, 5.0)),
        el(3, "AXButton", "Send", None, r(200.0, 40.0)),
    ]);
    for said in ["close it", "cierra la ventana", "send"] {
        let got = labels(&s, said, 20);
        assert_eq!(got.len(), 4, "{said}");
        assert_eq!(got[2..], ["close window", "minimize window"], "{said}");
    }
    assert_eq!(
        labels(&s, "send", 1),
        ["Send", "close window", "minimize window"]
    );
}

/// What lies over a web page comes before everything under it, even a better match for the
/// words, and never loses its place to the cap; the rest keeps its order.
#[test]
fn what_is_in_front_of_a_page_leads_the_list() {
    let page = snap(vec![
        el(1, "AXButton", "Pay now", None, r(40.0, 100.0)),
        el(2, "AXButton", "Schuhe", None, r(40.0, 140.0)),
        el(3, "AXButton", "Schließen", None, r(40.0, 400.0)),
    ]);
    let places = [(2, Place::Embedded), (3, Place::Front)].into();
    let list = build_placed(&page, "pay now", 2, &[], &places);
    let lines: Vec<&str> = list.items.iter().map(|c| c.line.as_str()).collect();
    assert_eq!(
        lines,
        [
            "1. button \"Schließen\" · in front",
            "2. button \"Pay now\""
        ]
    );
    let list = build_placed(&page, "", 10, &[], &places);
    assert_eq!(list.items[2].line, "3. button \"Schuhe\" · embedded");
}
