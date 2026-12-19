use wingsuit_eyes::blackout::Blackout;
use wingsuit_eyes::ocr::elements_from_ocr;
use wingsuit_proto::messages::TextBox;
use wingsuit_proto::screen::Rect;

#[test]
fn blackout_blocks_bundle() {
    let b = Blackout::new(Blackout::default_ids());
    assert!(!b.allows("com.1password.1password"));
    assert!(b.allows("com.apple.mail"));
    assert_eq!(
        Blackout::default_ids(),
        [
            "com.1password.1password",
            "com.agilebits.onepassword7",
            "com.bitwarden.desktop",
            "com.apple.keychainaccess",
            "com.apple.Passwords"
        ]
    );
}

#[test]
fn case_insensitive() {
    let b = Blackout::new(Blackout::default_ids());
    assert!(!b.allows("COM.APPLE.PASSWORDS"));
    assert!(!b.allows("com.bitwarden.Desktop"));
    let custom = Blackout::new(["Com.Example.Secret".to_string()]);
    assert!(!custom.allows("com.example.secret"));
    assert!(custom.allows("com.apple.mail"));
}

#[test]
fn empty_blackout_allows_all() {
    assert!(Blackout::new(Vec::<String>::new()).allows("com.1password.1password"));
}

#[test]
fn ocr_boxes_become_elements() {
    let boxes = vec![
        TextBox {
            text: "Revenue".into(),
            frame: Rect {
                x: 1.0,
                y: 2.0,
                w: 30.0,
                h: 10.0,
            },
            confidence: 0.9,
        },
        TextBox {
            text: "Costs".into(),
            frame: Rect {
                x: 50.0,
                y: 2.0,
                w: 30.0,
                h: 10.0,
            },
            confidence: 0.8,
        },
    ];
    let els = elements_from_ocr(&boxes);
    assert_eq!(els.len(), 2);
    assert_eq!(els[1].idx, 1);
    assert_eq!(els[1].token, "ocr:1");
    assert_eq!(els[0].role, "AXStaticText");
    assert_eq!(els[0].label, "Revenue");
    assert_eq!(els[0].frame, boxes[0].frame);
    assert!(els[0].enabled && !els[0].focused);
    assert_eq!(els[0].path, "ocr");
    assert_eq!(els[0].value, None);
}

#[test]
fn default_blackout_is_the_default_list_not_empty() {
    let b = wingsuit_eyes::blackout::Blackout::default();
    for id in wingsuit_eyes::blackout::Blackout::default_ids() {
        assert!(!b.allows(&id), "{id} must be blocked by Default");
    }
    assert!(b.allows("com.apple.mail"));
}

/// The Settings window's defaults (used for Reset and for a config without the key) list the
/// same apps as the core's built-in list: a shorter Swift list would let Keychain Access or
/// 1Password 7 be captured after a reset.
#[test]
fn the_settings_window_defaults_list_every_built_in_blackout_app() {
    let swift = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../shell/Sources/UI/SettingsWindow.swift"
    ))
    .unwrap();
    let line = swift
        .lines()
        .find(|l| l.contains("\"safety.blackout\""))
        .expect("the Settings defaults have a safety.blackout entry");
    for id in Blackout::default_ids() {
        assert!(
            line.contains(&format!("\"{id}\"")),
            "{id} is missing from: {line}"
        );
    }
}
