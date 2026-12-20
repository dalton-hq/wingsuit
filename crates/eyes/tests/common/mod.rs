#![allow(dead_code)]
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};

pub fn el(idx: u32, role: &str, label: &str, value: Option<&str>) -> Element {
    Element {
        selected: false,
        idx,
        token: format!("s1:{idx}"),
        role: role.into(),
        label: label.into(),
        value: value.map(str::to_string),
        frame: Rect {
            x: 0.0,
            y: 10.0 * f64::from(idx),
            w: 50.0,
            h: 10.0,
        },
        enabled: true,
        focused: false,
        path: format!("0/{idx}"),
        secure: false,
    }
}

pub fn snap(title: &str, elements: Vec<Element>) -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: WindowRef {
                pid: 1,
                window_id: 2,
            },
            app_name: "Mail".into(),
            bundle_id: "com.apple.mail".into(),
            title: title.into(),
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
