mod common;
use common::{el, snap};
use wingsuit_eyes::diff::diff;

fn base() -> wingsuit_proto::screen::WindowSnapshot {
    let mut reply = el(2, "AXTextArea", "Your reply", Some("Hi"));
    reply.focused = true;
    snap(
        "Re: Q4",
        vec![
            el(0, "AXButton", "Send", None),
            el(1, "AXButton", "Save draft", None),
            reply,
        ],
    )
}

#[test]
fn value_change_detected() {
    let a = base();
    let mut b = base();
    b.elements[2].value = Some("Hi Dana".into());
    let d = diff(&a, &b);
    assert_eq!(d.values_changed, vec![2]);
    assert!(!d.title_changed && !d.focus_changed);
    assert_eq!((d.added, d.removed), (0, 0));
    assert!(d.is_meaningful());
}

#[test]
fn focus_change_detected() {
    let a = base();
    let mut b = base();
    b.elements[2].focused = false;
    b.elements[0].focused = true;
    let d = diff(&a, &b);
    assert!(d.focus_changed);
    assert!(d.values_changed.is_empty());
    assert!(d.is_meaningful());
}

#[test]
fn title_change_detected() {
    let a = base();
    let mut b = base();
    b.info.title = "Sent".into();
    let d = diff(&a, &b);
    assert!(d.title_changed);
    assert!(d.is_meaningful());
}

#[test]
fn identical_is_not_meaningful() {
    let d = diff(&base(), &base());
    assert!(!d.title_changed && !d.focus_changed);
    assert!(d.values_changed.is_empty());
    assert_eq!((d.added, d.removed), (0, 0));
    assert!(!d.is_meaningful());
}

#[test]
fn frame_jitter_and_time_are_not_meaningful() {
    let a = base();
    let mut b = base();
    b.t_ns = 99;
    b.elements[0].frame.x += 3.0;
    assert!(!diff(&a, &b).is_meaningful());
}

#[test]
fn added_removed_counts() {
    let a = base();
    let mut b = base();
    b.elements.remove(1);
    b.elements.push(el(3, "AXButton", "Discard", None));
    b.elements.push(el(4, "AXButton", "Attach", None));
    let d = diff(&a, &b);
    assert_eq!((d.added, d.removed), (2, 1));
    assert!(d.is_meaningful());
}

#[test]
fn duplicate_keys_match_in_order() {
    // Two rows share role, label and path: they still pair one to one.
    let mut a = snap(
        "T",
        vec![
            el(0, "AXCell", "x", Some("1")),
            el(1, "AXCell", "x", Some("2")),
        ],
    );
    for e in &mut a.elements {
        e.path = "0".into();
    }
    let mut b = a.clone();
    b.elements[1].value = Some("3".into());
    let d = diff(&a, &b);
    assert_eq!(d.values_changed, vec![1]);
    assert_eq!((d.added, d.removed), (0, 0));
}
