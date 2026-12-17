//! Every unit-enum value on the wire, in one shared file (`proto/fixtures/enums.json`)
//! that the Swift mirror round-trips too. The per-message fixtures only show one value
//! of each enum; this file pins all of them.

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use wingsuit_proto::messages::*;

fn enums() -> serde_json::Map<String, Value> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../proto/fixtures/enums.json"
    );
    let text = std::fs::read_to_string(path).expect("read enums.json");
    serde_json::from_str::<Value>(&text)
        .unwrap()
        .as_object()
        .unwrap()
        .clone()
}

fn roundtrip_all<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(
    name: &str,
    all: &[T],
) {
    let map = enums();
    let wire: Vec<String> = map[name]
        .as_array()
        .unwrap_or_else(|| panic!("{name} missing from enums.json"))
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        wire.len(),
        all.len(),
        "{name}: enums.json lists every variant once"
    );
    for (s, v) in wire.iter().zip(all) {
        let parsed: T = serde_json::from_value(Value::String(s.clone()))
            .unwrap_or_else(|e| panic!("{name}: {s:?} does not parse: {e}"));
        assert_eq!(&parsed, v, "{name}: {s:?}");
        assert_eq!(serde_json::to_value(v).unwrap(), Value::String(s.clone()));
    }
}

// Exhaustive matches: adding a variant without updating `all` and enums.json fails to compile.
fn all_hotkeys() -> Vec<HotkeyAction> {
    use HotkeyAction::*;
    let all = vec![PttDown, PttUp, Toggle, EscEsc];
    for v in &all {
        match v {
            PttDown | PttUp | Toggle | EscEsc => {}
        }
    }
    all
}
fn all_activity() -> Vec<ActivityKind> {
    use ActivityKind::*;
    let all = vec![MouseDown, KeyDown, Scroll];
    for v in &all {
        match v {
            MouseDown | KeyDown | Scroll => {}
        }
    }
    all
}
fn all_stuck() -> Vec<StuckReply> {
    use StuckReply::*;
    let all = vec![ShowMe, Skip];
    for v in &all {
        match v {
            ShowMe | Skip => {}
        }
    }
    all
}
fn all_bar_kinds() -> Vec<BarKind> {
    use BarKind::*;
    let all = vec![
        Idle, Listening, Thinking, Acting, Agents, Waiting, Confirm, Paused,
    ];
    for v in &all {
        match v {
            Idle | Listening | Thinking | Acting | Agents | Waiting | Confirm | Paused => {}
        }
    }
    all
}
fn all_bar_buttons() -> Vec<BarButton> {
    use BarButton::*;
    let all = vec![Stop, Resume];
    for v in &all {
        match v {
            Stop | Resume => {}
        }
    }
    all
}
fn all_bar_feedback() -> Vec<BarFeedback> {
    use BarFeedback::*;
    let all = vec![Answer, Question, Problem];
    for v in &all {
        match v {
            Answer | Question | Problem => {}
        }
    }
    all
}
fn all_agent_states() -> Vec<AgentState> {
    use AgentState::*;
    let all = vec![Working, Waiting, Confirm, Paused, Done, Failed];
    for v in &all {
        match v {
            Working | Waiting | Confirm | Paused | Done | Failed => {}
        }
    }
    all
}
fn all_step_statuses() -> Vec<StepStatus> {
    use StepStatus::*;
    let all = vec![Done, Active, Countdown, Question, Failed];
    for v in &all {
        match v {
            Done | Active | Countdown | Question | Failed => {}
        }
    }
    all
}

fn all_stt_engines() -> Vec<SttEngine> {
    use SttEngine::*;
    let all = vec![Apple, Voxtral];
    for v in &all {
        match v {
            Apple | Voxtral => {}
        }
    }
    all
}

fn all_ui_intents() -> Vec<UiIntentKind> {
    use UiIntentKind::*;
    let all = vec![PanelOpen, PanelTyping];
    for v in &all {
        match v {
            PanelOpen | PanelTyping => {}
        }
    }
    all
}

fn all_claude_states() -> Vec<ClaudeState> {
    use ClaudeState::*;
    let all = vec![Ready, Found, SignedOut];
    for v in &all {
        match v {
            Ready | Found | SignedOut => {}
        }
    }
    all
}

#[test]
fn every_unit_enum_value_roundtrips() {
    roundtrip_all("HotkeyAction", &all_hotkeys());
    roundtrip_all("ActivityKind", &all_activity());
    roundtrip_all("StuckReply", &all_stuck());
    roundtrip_all("BarKind", &all_bar_kinds());
    roundtrip_all("BarButton", &all_bar_buttons());
    roundtrip_all("BarFeedback", &all_bar_feedback());
    roundtrip_all("AgentState", &all_agent_states());
    roundtrip_all("StepStatus", &all_step_statuses());
    roundtrip_all("SttEngine", &all_stt_engines());
    roundtrip_all("UiIntentKind", &all_ui_intents());
    roundtrip_all("ClaudeState", &all_claude_states());
}

#[test]
fn enums_json_has_no_extra_enums() {
    let mut names: Vec<String> = enums().keys().cloned().collect();
    names.sort();
    assert_eq!(
        names,
        [
            "ActivityKind",
            "AgentState",
            "BarButton",
            "BarFeedback",
            "BarKind",
            "ClaudeState",
            "HotkeyAction",
            "StepStatus",
            "SttEngine",
            "StuckReply",
            "UiIntentKind"
        ]
    );
}
