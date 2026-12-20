use wingsuit_eyes::blackout::Blackout;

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
