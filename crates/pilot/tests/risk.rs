use wingsuit_pilot::risk::{RISKY_KEYS, RISKY_WORDS, rule_floor};

#[test]
fn send_is_risky() {
    assert!(rule_floor("Send", None));
    assert!(rule_floor("SEND", None));
    assert!(rule_floor("Send now", None));
    assert!(rule_floor("Click Send button", None));
}

#[test]
fn save_draft_is_not() {
    assert!(!rule_floor("Save draft", None));
    assert!(!rule_floor("Reply", None));
    assert!(!rule_floor("", None));
}

#[test]
fn sender_is_not() {
    assert!(!rule_floor("Sender", None));
    assert!(!rule_floor("Sender: Dana", None));
    assert!(!rule_floor("Postal code", None));
    assert!(!rule_floor("Ordered list", None));
}

#[test]
fn cmd_shift_d_is_risky() {
    assert!(rule_floor("Mail", Some("cmd+shift+d")));
    assert!(rule_floor("Mail", Some("cmd+return")));
    assert!(rule_floor("Mail", Some("shift+cmd+delete")));
    assert!(!rule_floor("Mail", Some("cmd+c")));
    assert!(!rule_floor("Mail", Some("cmd+shift+d+x")));
}

#[test]
fn move_to_trash_phrase() {
    assert!(rule_floor("Move to Trash", None));
    assert!(rule_floor("move to trash", None));
    assert!(rule_floor("Empty Trash…", None));
    assert!(!rule_floor("Move to folder", None));
}

#[test]
fn punctuation_separates_words() {
    assert!(rule_floor("Delete, forever", None));
    assert!(rule_floor("(Submit)", None));
}

#[test]
fn pinned_lists_are_complete() {
    assert_eq!(RISKY_WORDS.len(), 30);
    assert_eq!(RISKY_KEYS.len(), 6);
    for w in ["reply all", "log out", "replace all", "place order"] {
        assert!(RISKY_WORDS.contains(&w), "{w}");
        assert!(rule_floor(w, None), "{w}");
    }
}

#[test]
fn risky_keys_ignore_order_and_aliases() {
    for k in [
        "cmd+shift+delete",
        "shift+cmd+delete",
        "command+shift+backspace",
        "command+delete",
        "Command + Backspace",
        "⌘+return",
        "⌘⇧+d",
        "command+shift+d",
        " CMD+RETURN ",
    ] {
        assert!(rule_floor("Mail", Some(k)), "{k}");
    }
}

#[test]
fn harmless_chords_are_not_risky() {
    for k in [
        "cmd+c",
        "cmd+shift+4",
        "alt+delete",
        "ctrl+cmd+delete",
        "delete",
        "cmd+shift+d+x",
        "",
    ] {
        assert!(!rule_floor("Mail", Some(k)), "{k}");
    }
}
