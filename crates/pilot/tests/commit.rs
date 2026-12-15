use wingsuit_pilot::commit::{ActionClass, Phase, Thresholds, Verdict, classify, verdict};
use wingsuit_proto::screen::ActionKind;

fn t() -> Thresholds {
    Thresholds::default()
}

#[test]
fn thresholds_defaults_and_serde() {
    let d = t();
    assert_eq!((d.safe, d.state, d.ask, d.risky_score), (0.8, 0.7, 0.45, 4));
    let json = serde_json::to_string(&d).unwrap();
    let back: Thresholds = serde_json::from_str(&json).unwrap();
    assert_eq!(back, d);
    let partial: Thresholds = serde_json::from_str(r#"{"safe":0.9}"#).unwrap();
    assert_eq!(partial.safe, 0.9);
    assert_eq!(partial.risky_score, 4);
}

// ---- verdict table, one test per cell ----

#[test]
fn safe_mid_fires_at_or_above_safe() {
    assert_eq!(
        verdict(ActionClass::Safe, 0.8, Phase::MidSentence, &t()),
        Verdict::Fire
    );
    assert_eq!(
        verdict(ActionClass::Safe, 1.0, Phase::MidSentence, &t()),
        Verdict::Fire
    );
}

#[test]
fn safe_mid_waits_below_safe() {
    assert_eq!(
        verdict(ActionClass::Safe, 0.79, Phase::MidSentence, &t()),
        Verdict::Wait
    );
    assert_eq!(
        verdict(ActionClass::Safe, 0.0, Phase::MidSentence, &t()),
        Verdict::Wait
    );
}

#[test]
fn safe_end_fires_at_or_above_state() {
    assert_eq!(
        verdict(ActionClass::Safe, 0.7, Phase::EndOfTurn, &t()),
        Verdict::Fire
    );
    assert_eq!(
        verdict(ActionClass::Safe, 0.95, Phase::EndOfTurn, &t()),
        Verdict::Fire
    );
}

#[test]
fn safe_end_asks_below_state() {
    assert_eq!(
        verdict(ActionClass::Safe, 0.69, Phase::EndOfTurn, &t()),
        Verdict::Ask
    );
}

#[test]
fn dictation_mid_fires_at_or_above_ask() {
    assert_eq!(
        verdict(ActionClass::Dictation, 0.45, Phase::MidSentence, &t()),
        Verdict::Fire
    );
    assert_eq!(
        verdict(ActionClass::Dictation, 0.9, Phase::MidSentence, &t()),
        Verdict::Fire
    );
}

#[test]
fn dictation_mid_waits_below_ask() {
    assert_eq!(
        verdict(ActionClass::Dictation, 0.44, Phase::MidSentence, &t()),
        Verdict::Wait
    );
}

#[test]
fn dictation_end_fires_at_or_above_ask() {
    assert_eq!(
        verdict(ActionClass::Dictation, 0.45, Phase::EndOfTurn, &t()),
        Verdict::Fire
    );
}

#[test]
fn dictation_end_asks_below_ask() {
    assert_eq!(
        verdict(ActionClass::Dictation, 0.44, Phase::EndOfTurn, &t()),
        Verdict::Ask
    );
}

#[test]
fn state_change_mid_always_waits() {
    assert_eq!(
        verdict(ActionClass::StateChange, 0.99, Phase::MidSentence, &t()),
        Verdict::Wait
    );
    assert_eq!(
        verdict(ActionClass::StateChange, 0.1, Phase::MidSentence, &t()),
        Verdict::Wait
    );
}

#[test]
fn state_change_end_fires_at_or_above_state() {
    assert_eq!(
        verdict(ActionClass::StateChange, 0.7, Phase::EndOfTurn, &t()),
        Verdict::Fire
    );
}

#[test]
fn state_change_end_asks_below_state() {
    assert_eq!(
        verdict(ActionClass::StateChange, 0.69, Phase::EndOfTurn, &t()),
        Verdict::Ask
    );
}

#[test]
fn risky_mid_always_waits() {
    assert_eq!(
        verdict(ActionClass::Risky, 0.99, Phase::MidSentence, &t()),
        Verdict::Wait
    );
    assert_eq!(
        verdict(ActionClass::Risky, 0.1, Phase::MidSentence, &t()),
        Verdict::Wait
    );
}

#[test]
fn risky_end_fires_after_confirm_at_or_above_state() {
    assert_eq!(
        verdict(ActionClass::Risky, 0.7, Phase::EndOfTurn, &t()),
        Verdict::FireAfterConfirm
    );
    assert_eq!(
        verdict(ActionClass::Risky, 0.99, Phase::EndOfTurn, &t()),
        Verdict::FireAfterConfirm
    );
}

#[test]
fn risky_end_asks_below_state() {
    assert_eq!(
        verdict(ActionClass::Risky, 0.69, Phase::EndOfTurn, &t()),
        Verdict::Ask
    );
}

// ---- named scenarios ----

#[test]
fn open_is_safe_mid_sentence_at_081() {
    let class = classify(
        ActionKind::Open,
        "AXWindow",
        "Q4 sheet",
        None,
        1,
        false,
        &t(),
    );
    assert_eq!(class, ActionClass::Safe);
    assert_eq!(
        verdict(class, 0.81, Phase::MidSentence, &t()),
        Verdict::Fire
    );
}

#[test]
fn open_waits_mid_sentence_at_079() {
    let class = classify(
        ActionKind::Open,
        "AXWindow",
        "Q4 sheet",
        None,
        1,
        false,
        &t(),
    );
    assert_eq!(
        verdict(class, 0.79, Phase::MidSentence, &t()),
        Verdict::Wait
    );
}

#[test]
fn below_ask_at_end_asks() {
    let class = classify(
        ActionKind::Open,
        "AXWindow",
        "Q4 sheet",
        None,
        1,
        false,
        &t(),
    );
    assert_eq!(verdict(class, 0.3, Phase::EndOfTurn, &t()), Verdict::Ask);
    assert_eq!(
        verdict(ActionClass::Dictation, 0.3, Phase::EndOfTurn, &t()),
        Verdict::Ask
    );
}

#[test]
fn risk_score_four_is_risky() {
    let class = classify(
        ActionKind::Click,
        "AXButton",
        "Archive",
        None,
        4,
        false,
        &t(),
    );
    assert_eq!(class, ActionClass::Risky);
    let class = classify(
        ActionKind::Click,
        "AXButton",
        "Archive",
        None,
        3,
        false,
        &t(),
    );
    assert_eq!(class, ActionClass::StateChange);
}

#[test]
fn risk_score_threshold_follows_thresholds() {
    let strict = Thresholds {
        risky_score: 2,
        ..Thresholds::default()
    };
    let class = classify(
        ActionKind::Click,
        "AXButton",
        "Archive",
        None,
        2,
        false,
        &strict,
    );
    assert_eq!(class, ActionClass::Risky);
}

#[test]
fn click_text_field_is_safe() {
    for role in [
        "AXTextField",
        "AXTextArea",
        "AXSearchField",
        "AXTab",
        "AXRow",
        "text field",
    ] {
        assert_eq!(
            classify(ActionKind::Click, role, "Subject", None, 1, false, &t()),
            ActionClass::Safe,
            "click {role}"
        );
    }
    assert_eq!(
        classify(ActionKind::Select, "AXRow", "Dana", None, 1, false, &t()),
        ActionClass::Safe
    );
}

#[test]
fn click_button_is_state_change() {
    assert_eq!(
        classify(
            ActionKind::Click,
            "AXButton",
            "Archive",
            None,
            1,
            false,
            &t()
        ),
        ActionClass::StateChange
    );
}

#[test]
fn rule_floor_label_is_risky_even_for_safe_kinds() {
    assert_eq!(
        classify(ActionKind::Click, "AXButton", "Send", None, 1, false, &t()),
        ActionClass::Risky
    );
    assert_eq!(
        classify(ActionKind::Open, "AXWindow", "Trash", None, 1, false, &t()),
        ActionClass::Risky
    );
}

#[test]
fn risky_keys_make_shortcut_risky() {
    assert_eq!(
        classify(
            ActionKind::Shortcut,
            "AXWindow",
            "Mail",
            Some("cmd+return"),
            1,
            false,
            &t()
        ),
        ActionClass::Risky
    );
    assert_eq!(
        classify(
            ActionKind::Shortcut,
            "AXWindow",
            "Mail",
            Some("cmd+c"),
            1,
            false,
            &t()
        ),
        ActionClass::StateChange
    );
}

#[test]
fn dictation_type_is_dictation() {
    assert_eq!(
        classify(ActionKind::Type, "AXTextArea", "Body", None, 1, true, &t()),
        ActionClass::Dictation
    );
    // Typing that is not dictation is a state change.
    assert_eq!(
        classify(ActionKind::Type, "AXTextArea", "Body", None, 1, false, &t()),
        ActionClass::StateChange
    );
}

#[test]
fn risk_floor_beats_dictation() {
    assert_eq!(
        classify(ActionKind::Type, "AXTextArea", "Send", None, 1, true, &t()),
        ActionClass::Risky
    );
}

#[test]
fn open_focus_scroll_are_safe() {
    for k in [ActionKind::Open, ActionKind::Focus, ActionKind::Scroll] {
        assert_eq!(
            classify(k, "AXButton", "Whatever", None, 1, false, &t()),
            ActionClass::Safe,
            "{k:?}"
        );
    }
}

#[test]
fn drag_and_shortcut_are_state_changes() {
    for k in [ActionKind::Drag, ActionKind::Shortcut] {
        assert_eq!(
            classify(k, "AXGroup", "Canvas", None, 1, false, &t()),
            ActionClass::StateChange,
            "{k:?}"
        );
    }
}
