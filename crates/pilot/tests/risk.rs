use wingsuit_pilot::risk::{RISKY_KEYS, RISKY_WORDS, RiskCategory, category, rule_floor};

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

/// A Mac set to British English calls the Trash the Bin: a drop on it, or Move to Bin, deletes
/// just the same.
#[test]
fn the_bin_is_the_trash() {
    for label in ["Bin", "Move to Bin", "Empty Bin…"] {
        assert!(rule_floor(label, None), "{label}");
        assert_eq!(category(label, None), Some(RiskCategory::Delete), "{label}");
    }
    assert!(!rule_floor("Binder", None));
    assert!(!rule_floor("Cabinet", None));
}

#[test]
fn punctuation_separates_words() {
    assert!(rule_floor("Delete, forever", None));
    assert!(rule_floor("(Submit)", None));
}

#[test]
fn pinned_lists_are_complete() {
    assert_eq!(RISKY_WORDS.len(), 43);
    assert_eq!(RISKY_KEYS.len(), 9);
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

/// ⌘Delete with more modifiers is still a delete: in Finder ⌥⇧⌘Delete empties the Trash with
/// no dialog and ⌥⌘Delete deletes immediately. Any chord of ⌘, Delete and only modifiers counts.
#[test]
fn cmd_delete_with_more_modifiers_is_a_risky_delete() {
    for k in [
        "cmd+alt+shift+delete",
        "cmd+alt+delete",
        "cmd+alt+backspace",
        "fn+cmd+delete",
        "ctrl+cmd+delete",
        "⌘⌥⇧DELETE",
    ] {
        assert!(rule_floor("Finder", Some(k)), "{k}");
        assert_eq!(
            category("Finder", Some(k)),
            Some(RiskCategory::Delete),
            "{k}"
        );
    }
    // A delete without ⌘, or ⌘ with another key as well, stays off the floor.
    for k in [
        "alt+delete",
        "shift+delete",
        "cmd+alt+delete+x",
        "cmd+alt+d",
    ] {
        assert!(!rule_floor("Finder", Some(k)), "{k}");
    }
}

#[test]
fn harmless_chords_are_not_risky() {
    for k in [
        "cmd+c",
        "cmd+shift+4",
        "alt+delete",
        "delete",
        "cmd+shift+d+x",
        "",
    ] {
        assert!(!rule_floor("Mail", Some(k)), "{k}");
    }
}

/// Irreversible words (final review I5): each one is on the floor, as the label a real button
/// shows, and each is `Other`, which always confirms whatever categories the user turned off.
#[test]
fn irreversible_words_always_confirm() {
    for (word, label) in [
        ("don't save", "Don\u{2019}t Save"),
        ("decline", "Decline"),
        ("quit", "Quit Numbers"),
        ("leave", "Leave Meeting"),
        ("block", "Block Contact"),
        ("restart", "Restart Now"),
        ("shut down", "Shut Down\u{2026}"),
        ("turn off", "Turn Off"),
        ("disable", "Disable Account"),
        ("revert", "Revert to Saved"),
        ("reset", "Reset All Settings"),
    ] {
        assert!(RISKY_WORDS.contains(&word), "{word}");
        assert!(rule_floor(label, None), "{label}");
        assert_eq!(category(label, None), Some(RiskCategory::Other), "{label}");
    }
    // Plain neighbours stay off the floor.
    for label in [
        "Save",
        "Turn On",
        "Shut",
        "Enable",
        "Leaves",
        "Blocks per page",
    ] {
        assert!(!rule_floor(label, None), "{label}");
    }
}
