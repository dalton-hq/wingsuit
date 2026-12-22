use std::fs;
use std::path::PathBuf;

use serde::Serialize;
use serde::de::DeserializeOwned;
use wingsuit_proto::frame::{Frame, FrameDecoder, encode};
use wingsuit_proto::messages::{
    AgentMsg, AgentUpdate, ClaudeState, ClientRole, CloudModel, CloudProvider, CoreMsg,
    ModelsReport, NoFields, OllamaModel, PROTOCOL_VERSION, ProviderState, Secret, ShellMsg,
    SttEngine, TaskState, decode_json, encode_msg,
};

fn dir(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../proto/fixtures")
        .join(name)
}

fn files(name: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir(name))
        .unwrap_or_else(|e| panic!("fixtures dir {name}: {e}"))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    v.sort();
    v
}

/// Parses every fixture as `T`, re-serializes it the way the wire does
/// (through a string, so `f32` fields print their shortest form) and compares
/// JSON values with the file. Unknown fields or missing `null`s would fail here.
fn roundtrip<T: DeserializeOwned + Serialize + PartialEq + std::fmt::Debug>(name: &str) {
    for path in files(name) {
        let text = fs::read_to_string(&path).unwrap();
        let want: serde_json::Value = serde_json::from_str(&text).unwrap();
        let msg: T = serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("{} does not parse: {e}", path.display()));
        let got: serde_json::Value = serde_json::from_slice(&encode_msg(&msg)[5..]).unwrap();
        assert_eq!(got, want, "{} did not round-trip", path.display());
        let again: T = decode_json(&serde_json::to_vec(&want).unwrap()).unwrap();
        assert_eq!(again, msg, "{}", path.display());
    }
}

#[test]
fn every_fixture_roundtrips() {
    roundtrip::<ShellMsg>("shell");
    roundtrip::<CoreMsg>("core");
    roundtrip::<AgentMsg>("agent");
    roundtrip::<AgentUpdate>("to_agent");
}

#[test]
fn fixture_counts() {
    assert_eq!(files("shell").len(), 22);
    assert_eq!(files("core").len(), 23);
    assert_eq!(files("agent").len(), 6);
    assert_eq!(files("to_agent").len(), 6);
}

#[test]
fn an_ask_is_distinct_from_dictation_and_agent_input() {
    let bytes = fs::read(dir("shell").join("user.task.json")).unwrap();
    assert_eq!(
        decode_json::<ShellMsg>(&bytes).unwrap(),
        ShellMsg::UserTask {
            text: "Align the selected shapes".into(),
            t_ns: 61_008_000_000,
        }
    );
    assert!(decode_json::<AgentMsg>(&bytes).is_err());
    let bytes = fs::read(dir("shell").join("user.dismiss.json")).unwrap();
    assert_eq!(
        decode_json::<ShellMsg>(&bytes).unwrap(),
        ShellMsg::UserDismiss {
            t_ns: 61_009_000_000
        }
    );
    assert!(decode_json::<AgentMsg>(&bytes).is_err());
}

/// A shell's hello and an agent's hello never parse as each other, so the server can tell
/// the two roles apart by the first message.
#[test]
fn shell_and_agent_hellos_are_distinct() {
    let shell = std::fs::read(dir("shell").join("hello.json")).unwrap();
    let agent = std::fs::read(dir("agent").join("hello.json")).unwrap();
    assert!(decode_json::<AgentMsg>(&shell).is_err());
    assert!(decode_json::<ShellMsg>(&agent).is_err());
    assert_eq!(
        decode_json::<AgentMsg>(&agent).unwrap(),
        AgentMsg::Hello {
            protocol: PROTOCOL_VERSION,
            role: ClientRole::Agent,
            client: "wingsuit-mcp 0.1.0".into(),
        }
    );
}

/// The shell's `doctor.request` and an agent's never parse as each other, the way the
/// hellos never do: the agent's carries a `request` id, and the shell's takes no fields at all.
#[test]
fn shell_and_agent_doctor_requests_are_distinct() {
    let shell = std::fs::read(dir("shell").join("doctor.request.json")).unwrap();
    let agent = std::fs::read(dir("agent").join("doctor.request.json")).unwrap();
    assert!(decode_json::<AgentMsg>(&shell).is_err());
    assert!(decode_json::<ShellMsg>(&agent).is_err());
    assert_eq!(
        decode_json::<AgentMsg>(&agent).unwrap(),
        AgentMsg::DoctorRequest {
            request: "d1".into()
        }
    );
    assert_eq!(
        decode_json::<ShellMsg>(&shell).unwrap(),
        ShellMsg::DoctorRequest(NoFields {})
    );
}

/// The agent's answer carries the asker's `request` and the shell's check shape.
#[test]
fn agent_doctor_report_carries_the_request() {
    let text = std::fs::read(dir("to_agent").join("doctor.report.json")).unwrap();
    let AgentUpdate::Doctor { request, checks } = decode_json::<AgentUpdate>(&text).unwrap() else {
        panic!("not a doctor report");
    };
    assert_eq!(request, "d1");
    assert_eq!(checks.len(), 2);
    assert!(!checks[1].ok);
    // The same shape as the shell's `doctor.report`.
    let core = std::fs::read(dir("core").join("doctor.report.json")).unwrap();
    let CoreMsg::Doctor { checks: shell } = decode_json::<CoreMsg>(&core).unwrap() else {
        panic!("not a doctor report");
    };
    assert_eq!(shell[0], checks[0]);
}

/// Task 44: the core tells the shell which engine transcribes, so the shell runs Apple's
/// transcriber only while it is the one.
#[test]
fn stt_engine_names_the_engine() {
    let text = std::fs::read(dir("core").join("stt.engine.json")).unwrap();
    assert_eq!(
        decode_json::<CoreMsg>(&text).unwrap(),
        CoreMsg::SttEngine {
            engine: SttEngine::Voxtral
        }
    );
    let apple = serde_json::to_value(CoreMsg::SttEngine {
        engine: SttEngine::Apple,
    })
    .unwrap();
    assert_eq!(
        apple,
        serde_json::json!({"type": "stt.engine", "engine": "apple"})
    );
}

/// The shell says the mic closed after the last audio chunk, so the core ends the open turn
/// once the ears have heard the tail (`ptt-release-brief.md`).
#[test]
fn mic_closed_marks_the_end_of_the_audio() {
    let text = std::fs::read(dir("shell").join("mic.closed.json")).unwrap();
    assert_eq!(
        decode_json::<ShellMsg>(&text).unwrap(),
        ShellMsg::MicClosed {
            t_ns: 47_641_000_000
        }
    );
    assert_eq!(
        serde_json::to_value(ShellMsg::MicClosed { t_ns: 5 }).unwrap(),
        serde_json::json!({"type": "mic.closed", "t_ns": 5})
    );
}

/// The settings page asks which models it can offer, and the answer carries the same `id`,
/// so the page can drop a late answer to an older question.
#[test]
fn models_messages_carry_the_request_id() {
    let text = std::fs::read(dir("shell").join("models.request.json")).unwrap();
    assert_eq!(
        decode_json::<ShellMsg>(&text).unwrap(),
        ShellMsg::ModelsRequest { id: 3 }
    );
    let text = std::fs::read(dir("core").join("models.report.json")).unwrap();
    assert_eq!(
        decode_json::<CoreMsg>(&text).unwrap(),
        CoreMsg::ModelsReport(ModelsReport {
            id: 3,
            claude: ClaudeState::Ready,
            ollama_running: true,
            ollama_models: vec![
                OllamaModel {
                    name: "qwen3.5:9b".into(),
                    vision: true,
                    memory: None,
                },
                OllamaModel {
                    name: "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M".into(),
                    vision: true,
                    memory: None,
                },
            ],
            providers: vec![
                CloudProvider {
                    account: None,
                    managed: false,
                    name: "openrouter".into(),
                    label: "OpenRouter".into(),
                    keys_url: "https://openrouter.ai/settings/keys".into(),
                    state: ProviderState::Ready,
                    models: vec![CloudModel {
                        manual_only: false,
                        id: "google/gemini-3.5-flash".into(),
                        name: "Google: Gemini 3.5 Flash".into(),
                        vision: true,
                    }],
                },
                // A second account can fail while the primary one still works.
                CloudProvider {
                    account: Some("Work".into()),
                    managed: false,
                    name: "openrouter#abc".into(),
                    label: "OpenRouter".into(),
                    keys_url: "https://openrouter.ai/settings/keys".into(),
                    state: ProviderState::Failed,
                    models: vec![],
                },
                CloudProvider {
                    account: None,
                    managed: false,
                    name: "xai".into(),
                    label: "xAI Grok".into(),
                    keys_url: "https://console.x.ai".into(),
                    state: ProviderState::NoKey,
                    models: vec![],
                },
            ],
        })
    );
}

/// A key typed in Settings goes to the core once and is never shown, logged or sent back.
#[test]
fn a_provider_key_is_set_and_never_printed() {
    let text = std::fs::read(dir("shell").join("keys.set.json")).unwrap();
    let msg = decode_json::<ShellMsg>(&text).unwrap();
    assert_eq!(
        msg,
        ShellMsg::KeysSet {
            label: Some("Work".into()),
            provider: "openrouter#abc".into(),
            key: Some(Secret("sk-or-example".into())),
        }
    );
    assert!(!format!("{msg:?}").contains("sk-or-example"));
    // A null key removes it.
    let msg: ShellMsg = decode_json(br#"{"type":"keys.set","provider":"xai","key":null}"#).unwrap();
    assert_eq!(
        msg,
        ShellMsg::KeysSet {
            label: None,
            provider: "xai".into(),
            key: None
        }
    );
}

/// An older core's report, with no providers, still reads.
#[test]
fn a_report_without_providers_reads() {
    let msg: CoreMsg = decode_json(
        br#"{"type":"models.report","id":1,"claude":"ready","ollama_running":false,"ollama_models":[]}"#,
    )
    .unwrap();
    let CoreMsg::ModelsReport(r) = msg else {
        panic!()
    };
    assert!(r.providers.is_empty());
}

#[test]
fn task_states_are_snake_case() {
    for (state, wire) in [
        (TaskState::Queued, "queued"),
        (TaskState::Running, "running"),
        (TaskState::Done, "done"),
    ] {
        assert_eq!(serde_json::to_value(state).unwrap(), wire);
    }
    assert_eq!(serde_json::to_value(ClientRole::Agent).unwrap(), "agent");
}

#[test]
fn protocol_version_is_one() {
    assert_eq!(PROTOCOL_VERSION, 1);
}

#[test]
fn encode_msg_is_a_json_frame() {
    let msg = ShellMsg::UiResume {
        agent: "A".into(),
        paused_only: false,
    };
    let bytes = encode_msg(&msg);
    let mut d = FrameDecoder::default();
    d.push(&bytes);
    let Some(Frame::Json(body)) = d.next_frame().unwrap() else {
        panic!("not a json frame")
    };
    assert_eq!(body, br#"{"type":"ui.resume","agent":"A"}"#);
    assert_eq!(decode_json::<ShellMsg>(&body).unwrap(), msg);
    assert_eq!(encode(&Frame::Json(body)), bytes);
}

#[test]
fn decode_json_reports_bad_json() {
    let err = decode_json::<ShellMsg>(br#"{"type":"nope"}"#).unwrap_err();
    assert!(matches!(err, wingsuit_proto::ProtoError::BadJson(_)));
    let err = decode_json::<CoreMsg>(b"not json").unwrap_err();
    assert!(matches!(err, wingsuit_proto::ProtoError::BadJson(_)));
}

#[test]
fn none_serializes_as_null() {
    let v = serde_json::to_value(ShellMsg::UiStop {
        agent: None,
        t_ns: 5,
    })
    .unwrap();
    assert_eq!(v["agent"], serde_json::Value::Null);
    assert!(v.as_object().unwrap().contains_key("agent"));
}

/// An ask about things with no on-screen position (apps) lists them by name, one per badge;
/// an ask about elements leaves `options` out of the wire entirely.
#[test]
fn badges_carry_their_options_only_when_there_are_any() {
    use wingsuit_proto::messages::Mark;
    let text = std::fs::read(dir("core").join("overlay.draw-badges-options.json")).unwrap();
    let CoreMsg::OverlayDraw {
        mark: Mark::Badges {
            badges, options, ..
        },
        ..
    } = decode_json::<CoreMsg>(&text).unwrap()
    else {
        panic!("not badges");
    };
    assert_eq!(options, vec!["Notion".to_string(), "Motion".to_string()]);
    assert_eq!(badges.len(), options.len());
    let old = std::fs::read(dir("core").join("overlay.draw-badges.json")).unwrap();
    let CoreMsg::OverlayDraw {
        mark: Mark::Badges { options, .. },
        ..
    } = decode_json::<CoreMsg>(&old).unwrap()
    else {
        panic!("not badges");
    };
    assert!(options.is_empty());
}

#[test]
fn paused_panel_resume_is_distinct_from_a_foreground_grant() {
    let msg =
        decode_json::<ShellMsg>(br#"{"type":"ui.resume","agent":"B","paused_only":true}"#).unwrap();
    assert_eq!(
        msg,
        ShellMsg::UiResume {
            agent: "B".into(),
            paused_only: true
        }
    );
    assert_eq!(serde_json::to_value(msg).unwrap()["paused_only"], true);
}

#[test]
fn show_override_is_opt_in_and_legacy_wire_stays_unchanged() {
    use wingsuit_proto::messages::TaskOverrides;
    for payload in [
        serde_json::json!({"dry_run":false}),
        serde_json::json!({"dry_run":false,"show":true}),
    ] {
        let x: TaskOverrides = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(serde_json::to_value(x).unwrap(), payload);
    }
}
