use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};

fn snapshot() -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: WindowRef {
                pid: 412,
                window_id: 9001,
            },
            app_name: "Mail".into(),
            bundle_id: "com.apple.mail".into(),
            title: "Re: Q4 planning".into(),
            frame: Rect {
                x: 100.0,
                y: 80.0,
                w: 900.0,
                h: 700.0,
            },
            on_screen: true,
            other_desktop: false,
            focused: false,
        },
        elements: vec![
            Element {
                selected: false,
                idx: 0,
                token: "t0".into(),
                role: "AXButton".into(),
                label: "Send".into(),
                value: None,
                frame: Rect {
                    x: 800.0,
                    y: 100.0,
                    w: 60.0,
                    h: 24.0,
                },
                enabled: true,
                focused: false,
                path: "0.1".into(),
                secure: false,
            },
            Element {
                selected: false,
                idx: 1,
                token: "t1".into(),
                role: "AXTextArea".into(),
                label: "Body".into(),
                value: Some("hello".into()),
                frame: Rect {
                    x: 120.0,
                    y: 200.0,
                    w: 700.0,
                    h: 400.0,
                },
                enabled: true,
                focused: true,
                path: "0.2".into(),
                secure: false,
            },
        ],
        t_ns: 1_000,
    }
}

#[test]
fn digest_ignores_frames() {
    let a = snapshot();
    let mut b = snapshot();
    b.t_ns = 999_999;
    b.elements[0].frame.x += 50.0;
    b.elements[1].frame.h = 1.0;
    b.info.frame.w = 1.0;
    assert_eq!(a.digest(), b.digest());
}

/// A scroll leaves every word and changes which of them show: an element beyond the window, or
/// on its edge a point high, as Chromium puts it, doesn't show.
#[test]
fn view_sees_a_scroll_and_not_a_small_shift() {
    let a = snapshot();
    let mut b = snapshot();
    b.elements[0].frame.x += 5.0;
    b.elements[1].frame.y += 10.0;
    assert_eq!(a.view(), b.view());
    let mut beyond = snapshot();
    beyond.elements[0].frame.y = -400.0;
    assert_ne!(a.view(), beyond.view());
    let mut on_the_edge = snapshot();
    on_the_edge.elements[0].frame.h = 1.0;
    assert_ne!(a.view(), on_the_edge.view());
    assert_eq!(a.digest(), beyond.digest());
}

#[test]
fn digest_sees_value() {
    let a = snapshot();
    let mut b = snapshot();
    b.elements[1].value = Some("hello!".into());
    assert_ne!(a.digest(), b.digest());
}

#[test]
fn digest_sees_title_and_flags() {
    let a = snapshot();
    let mut b = snapshot();
    b.info.title = "other".into();
    assert_ne!(a.digest(), b.digest());
    let mut c = snapshot();
    c.elements[0].enabled = false;
    assert_ne!(a.digest(), c.digest());
    // field boundaries matter: moving text between label and value changes the digest
    let mut d = snapshot();
    d.elements[0].label = "Se".into();
    d.elements[0].value = Some("nd".into());
    assert_ne!(a.digest(), d.digest());
}

#[test]
fn digest_is_stable() {
    // Golden value: the digest algorithm must never change across releases.
    assert_eq!(snapshot().digest(), 11166970983149839240);
}

#[test]
fn rect_ops() {
    let r = Rect {
        x: 0.0,
        y: 0.0,
        w: 10.0,
        h: 10.0,
    };
    let near = Rect {
        x: 5.0,
        y: 5.0,
        w: 10.0,
        h: 10.0,
    };
    let far = Rect {
        x: 20.0,
        y: 20.0,
        w: 1.0,
        h: 1.0,
    };
    assert!(r.intersects(&near));
    assert!(!r.intersects(&far));
    assert_eq!(r.center(), (5.0, 5.0));
    assert!(r.contains(9.9, 9.9));
    assert!(!r.contains(10.0, 10.0));
    assert_eq!(r.area(), 100.0);
}

#[test]
fn clock_monotonic() {
    let a = now_ns();
    let b = now_ns();
    assert!(a > 0);
    assert!(b >= a);
}

/// `secure` is left out of the JSON when false, and old JSON without it still parses.
#[test]
fn secure_flag_is_optional_on_the_wire() {
    let snap = snapshot();
    let json = serde_json::to_value(&snap.elements[0]).unwrap();
    assert!(json.get("secure").is_none(), "{json}");
    let back: Element = serde_json::from_value(json).unwrap();
    assert!(!back.secure);
    let mut pw = snap.elements[1].clone();
    pw.secure = true;
    let json = serde_json::to_value(&pw).unwrap();
    assert_eq!(json["secure"], serde_json::json!(true));
    assert_eq!(serde_json::from_value::<Element>(json).unwrap(), pw);
}

/// A row or item that becomes selected is a change on screen. Only a selection is hashed, so
/// the golden digest of a window with nothing selected holds.
#[test]
fn digest_sees_a_selection() {
    let a = snapshot();
    let mut b = snapshot();
    b.elements[0].selected = true;
    assert_ne!(a.digest(), b.digest());
}
