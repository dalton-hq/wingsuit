//! Sparse windows: when the tree says too little, and the OCR's text merged into it.

use wingsuit_eyes::candidates::build;
use wingsuit_eyes::ocr::is_ocr;
use wingsuit_eyes::sparse::{SPARSE_BELOW, is_sparse, merge_ocr, tree_misses};
use wingsuit_proto::messages::TextBox;
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};

fn button(idx: u32, label: &str) -> Element {
    Element {
        selected: false,
        idx,
        token: format!("s1:{idx}"),
        role: "AXButton".into(),
        label: label.into(),
        value: None,
        frame: Rect {
            x: 10.0,
            y: 10.0 + 30.0 * f64::from(idx),
            w: 80.0,
            h: 24.0,
        },
        enabled: true,
        focused: false,
        path: format!("0/{idx}"),
        secure: false,
    }
}

fn snap(bundle: &str, buttons: u32) -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: WindowRef {
                pid: 1,
                window_id: 2,
            },
            app_name: "App".into(),
            bundle_id: bundle.into(),
            title: "Window".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 2000.0,
                h: 2000.0,
            },
            on_screen: true,
            focused: true,
        },
        elements: (0..buttons).map(|i| button(i, &format!("B{i}"))).collect(),
        t_ns: 1,
    }
}

fn text(t: &str, x: f64, y: f64) -> TextBox {
    TextBox {
        text: t.into(),
        frame: Rect {
            x,
            y,
            w: 60.0,
            h: 20.0,
        },
        confidence: 0.9,
    }
}

/// Measured on the window, never by the app's name: few controls, or controls with no names.
#[test]
fn few_controls_or_unnamed_ones_are_sparse_in_any_app() {
    let n = u32::try_from(SPARSE_BELOW).unwrap();
    assert!(is_sparse(&snap("com.example.any", n - 1)));
    assert!(!is_sparse(&snap("com.example.any", n)));
    let mut unnamed = snap("com.example.any", 200);
    for e in unnamed.elements.iter_mut().take(120) {
        e.label = " ".into();
    }
    assert!(is_sparse(&unnamed), "most controls have no name");
    for e in unnamed.elements.iter_mut().take(60) {
        e.label = "Named".into();
    }
    assert!(!is_sparse(&unnamed), "most controls have one");
    // A field with words in it is readable without a label.
    let mut filled = snap("com.example.any", 40);
    for e in &mut filled.elements {
        e.label = String::new();
        e.value = Some("Lisbon".into());
    }
    assert!(!is_sparse(&filled));
}

/// How much of what the screen shows the tree leaves out: words the OCR read that no element
/// says, in any app.
#[test]
fn the_words_a_tree_misses_are_measured_against_the_screen() {
    let mut s = snap("com.example.any", 30);
    s.elements[0].label = "Inbox Sent Drafts Archive".into();
    s.elements[1].value = Some("Quarterly plan for the Lisbon office".into());
    let said: Vec<TextBox> = [
        "Inbox",
        "Sent",
        "Drafts",
        "Archive",
        "quarterly plan",
        "Lisbon office",
    ]
    .iter()
    .map(|t| text(t, 0.0, 0.0))
    .collect();
    assert_eq!(tree_misses(&s, &said), None, "too few words to judge by");
    let many: Vec<TextBox> = (0..5).flat_map(|_| said.clone()).collect();
    assert_eq!(tree_misses(&s, &many), Some(0.0), "the tree says them all");
    let mut half = many.clone();
    half.extend((0..40).map(|i| text(&format!("missing{i}"), 0.0, 0.0)));
    let missed = tree_misses(&s, &half).unwrap();
    assert!((missed - 0.5).abs() < 0.01, "{missed}");
    // Marks and single letters (an icon the OCR misread) are no words.
    let noise: Vec<TextBox> = (0..60).map(|_| text("x •", 0.0, 0.0)).collect();
    assert_eq!(tree_misses(&s, &noise), None);
}

#[test]
fn the_ocr_text_joins_the_tree_without_repeats() {
    let s = snap("com.spotify.client", 3);
    let merged = merge_ocr(
        &s,
        &[
            text("Daily Mix 1", 500.0, 400.0),
            text("b1", 10.0, 40.0),
            text("Discover", 500.0, 440.0),
        ],
    );
    // The tree first, unchanged; then the new lines, numbered after it.
    assert_eq!(&merged.elements[..3], &s.elements[..]);
    let read: Vec<(u32, &str)> = merged.elements[3..]
        .iter()
        .map(|e| (e.idx, e.label.as_str()))
        .collect();
    assert_eq!(
        read,
        vec![(3, "Daily Mix 1"), (5, "Discover")],
        "B1 is a button"
    );
    assert!(merged.elements[3..].iter().all(is_ocr));
    assert!(!merged.elements[..3].iter().any(is_ocr));
    let tokens: Vec<&str> = merged.elements.iter().map(|e| e.token.as_str()).collect();
    let mut unique = tokens.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(tokens.len(), unique.len());
    // Both kinds are offered to the picker.
    let list = build(&merged, "click daily mix", None, 40);
    assert_eq!(list.items.len(), 5);
    assert!(
        list.items[0].line.contains("\"Daily Mix 1\""),
        "{:?}",
        list.items
    );
}
