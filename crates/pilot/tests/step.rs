//! An action's settings, risk categories and outcome format.

use std::collections::BTreeSet;

use wingsuit_pilot::commit::Thresholds;
use wingsuit_pilot::config::{ListenMode, PilotConfig};
use wingsuit_pilot::risk::{RiskCategory, category};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_proto::screen::ActionKind;

// ---------------------------------------------------------------- config and risk categories

#[test]
fn config_defaults_match_brief() {
    let c = PilotConfig::default();
    assert_eq!(c.thresholds, Thresholds::default());
    assert_eq!(c.countdown_ms, 3000);
    assert_eq!(
        c.confirm,
        BTreeSet::from([
            RiskCategory::Send,
            RiskCategory::Delete,
            RiskCategory::Pay,
            RiskCategory::Post,
            RiskCategory::Other,
        ])
    );
    assert_eq!(c.cursor_speed_ms, 180);
    assert_eq!(c.mark_ttl_ms, 4000);
    assert_eq!(c.max_pick, 40);
    assert_eq!(c.max_quick, 20);
    assert_eq!(c.decide_timeout_ms, 1500);
    assert_eq!(c.loop_limit, 3);
    assert!(c.capture_only_leased);
    assert_eq!(c.blackout, wingsuit_eyes::blackout::Blackout::default_ids());
    assert_eq!(c.listen_mode, ListenMode::Hold);
    assert!(!c.dry_run);
    assert_eq!(c.picker_name, "Kev");
    assert!(!c.speak_confirms);
    assert_eq!(c.training_log, None);
    assert!(
        !c.headless,
        "a shell is attached unless the runtime says otherwise"
    );
}

#[test]
fn other_category_is_always_confirmed() {
    let mut c = PilotConfig::default();
    c.confirm.clear();
    assert!(c.needs_confirm(RiskCategory::Other));
    assert!(!c.needs_confirm(RiskCategory::Send));
    c.confirm.insert(RiskCategory::Send);
    assert!(c.needs_confirm(RiskCategory::Send));
}

#[test]
fn risk_categories_follow_the_lists() {
    use RiskCategory::*;
    for l in [
        "Send",
        "Send now",
        "Reply all",
        "Forward",
        "Submit",
        "Transfer",
    ] {
        assert_eq!(category(l, None), Some(Send), "{l}");
    }
    for k in ["cmd+return", "cmd+enter", "cmd+shift+d", "⌘⇧d"] {
        assert_eq!(category("Mail", Some(k)), Some(Send), "{k}");
    }
    for l in [
        "Delete",
        "Delete forever",
        "Remove",
        "Move to Trash",
        "Trash",
        "Empty Trash",
        "Erase",
        "Discard",
        "Overwrite",
        "Replace All",
    ] {
        assert_eq!(category(l, None), Some(Delete), "{l}");
    }
    for k in ["cmd+delete", "cmd+backspace", "shift+cmd+delete"] {
        assert_eq!(category("Finder", Some(k)), Some(Delete), "{k}");
    }
    for l in [
        "Pay",
        "Pay now",
        "Buy",
        "Buy now",
        "Purchase",
        "Place order",
        "Order",
        "Checkout",
    ] {
        assert_eq!(category(l, None), Some(Pay), "{l}");
    }
    for l in ["Post", "Publish", "Tweet"] {
        assert_eq!(category(l, None), Some(Post), "{l}");
    }
    for l in ["Unsubscribe", "Sign out", "Log out"] {
        assert_eq!(category(l, None), Some(Other), "{l}");
    }
    assert_eq!(category("Reply", None), None);
    assert_eq!(category("Save draft", None), None);
    assert_eq!(category("Sender", None), None);
    // Words from two categories: always confirmed.
    assert_eq!(category("Submit order", None), Some(Other));
}

// ---------------------------------------------------------------- the step

// ---------------------------------------------------------------- controller rulings (Task 31)

// ---------------------------------------------------------------- fix round 1 (Task 30 review)

// -- fix round 2: re-find only across a re-read, never a re-layout

// -- M1: Stop coverage

// -- M2: consent coverage

// -- M7

// -- pause (barge-in) after the step started

// -- fix round 2: the cursor is on screen when the action lands

// -- Shortcut cursor label

// -- StepOutcome as JSON

#[test]
fn step_outcome_json_round_trips() {
    let cases = [
        (
            StepOutcome::Done {
                action: ActionKind::Click,
                label: "Reply".into(),
                n: 1,
                changed: true,
            },
            serde_json::json!({"done": {"action": "click", "label": "Reply", "n": 1, "changed": true}}),
        ),
        (
            StepOutcome::WouldDo {
                action: ActionKind::Open,
                label: "Notes".into(),
                n: 2,
            },
            serde_json::json!({"would_do": {"action": "open", "label": "Notes", "n": 2}}),
        ),
        (StepOutcome::Deferred, serde_json::json!("deferred")),
        (
            StepOutcome::Asked { answered: false },
            serde_json::json!({"asked": {"answered": false}}),
        ),
        (StepOutcome::Cancelled, serde_json::json!("cancelled")),
        (
            StepOutcome::Waiting("w".into()),
            serde_json::json!({"waiting": "w"}),
        ),
        (
            StepOutcome::Blocked("b".into()),
            serde_json::json!({"blocked": "b"}),
        ),
        (
            StepOutcome::NeedsForeground("n".into()),
            serde_json::json!({"needs_foreground": "n"}),
        ),
        (
            StepOutcome::Failed("f".into()),
            serde_json::json!({"failed": "f"}),
        ),
    ];
    for (out, want) in cases {
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v, want, "{out:?}");
        let back: StepOutcome = serde_json::from_value(v).unwrap();
        assert_eq!(back, out);
    }
}

// -- fix round 2 (Task 31): no silent retarget of a confirmed or state-changing action

// -- fix round 2 (Task 31): the cursor is on screen at the commit point

// ---------------------------------------------------------------- no shell attached

// ---------------------------------------------------------------- QA 2026-12-16: macOS prompts
