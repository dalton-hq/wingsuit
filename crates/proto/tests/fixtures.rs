use std::fs;
use std::path::PathBuf;

use serde::Serialize;
use serde::de::DeserializeOwned;
use wingsuit_proto::frame::{Frame, FrameDecoder, encode};
use wingsuit_proto::messages::{CoreMsg, PROTOCOL_VERSION, ShellMsg, decode_json, encode_msg};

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
}

#[test]
fn fixture_counts() {
    assert_eq!(files("shell").len(), 14);
    assert_eq!(files("core").len(), 20);
}

#[test]
fn protocol_version_is_one() {
    assert_eq!(PROTOCOL_VERSION, 1);
}

#[test]
fn encode_msg_is_a_json_frame() {
    let msg = ShellMsg::UiResume { agent: "A".into() };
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
