//! How an action is classed before it runs: what counts down, what is only looking around.

use wingsuit_pilot::commit::{ActionClass, classify};
use wingsuit_proto::screen::ActionKind;

fn class(action: ActionKind, role: &str, label: &str) -> ActionClass {
    classify(action, role, label, None, false)
}

#[test]
fn opening_focusing_and_scrolling_are_safe() {
    for action in [ActionKind::Open, ActionKind::Focus, ActionKind::Scroll] {
        assert_eq!(
            class(action, "AXWindow", "Q4 sheet"),
            ActionClass::Safe,
            "{action:?}"
        );
    }
}

#[test]
fn a_click_that_only_moves_the_caret_or_selection_is_safe() {
    for role in [
        "AXTextField",
        "AXTextArea",
        "AXSearchField",
        "AXTab",
        "AXRow",
        "text field",
    ] {
        assert_eq!(
            class(ActionKind::Click, role, "Subject"),
            ActionClass::Safe,
            "click {role}"
        );
    }
    assert_eq!(
        class(ActionKind::Select, "AXRow", "Dana"),
        ActionClass::Safe
    );
}

#[test]
fn a_click_on_a_button_changes_something() {
    assert_eq!(
        class(ActionKind::Click, "AXButton", "Archive"),
        ActionClass::StateChange
    );
}

#[test]
fn a_risky_label_is_risky_for_every_kind_of_action() {
    assert_eq!(
        class(ActionKind::Click, "AXButton", "Send"),
        ActionClass::Risky
    );
    assert_eq!(
        class(ActionKind::Open, "AXWindow", "Trash"),
        ActionClass::Risky
    );
}

#[test]
fn risky_keys_make_a_shortcut_risky() {
    let keys = |keys| classify(ActionKind::Shortcut, "AXWindow", "Mail", Some(keys), false);
    assert_eq!(keys("cmd+return"), ActionClass::Risky);
    assert_eq!(keys("cmd+c"), ActionClass::StateChange);
}

#[test]
fn dictated_words_are_dictation_and_other_typing_is_a_change() {
    assert_eq!(
        classify(ActionKind::Type, "AXTextArea", "Body", None, true),
        ActionClass::Dictation
    );
    assert_eq!(
        classify(ActionKind::Type, "AXTextArea", "Body", None, false),
        ActionClass::StateChange
    );
    // Dictating doesn't make a risky place safe.
    assert_eq!(
        classify(
            ActionKind::Type,
            "AXTextField",
            "Delete forever",
            None,
            true
        ),
        ActionClass::Risky
    );
}
