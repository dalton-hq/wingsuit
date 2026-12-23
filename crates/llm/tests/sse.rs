use std::path::PathBuf;
use wingsuit_llm::sse::{MessageAssembler, SseEvent, SseParser};
use wingsuit_llm::{LlmError, StopReason};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/reference/llm-fixtures/anthropic-synthetic")
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Feeds `bytes` in `chunk`-byte pieces. Returns the text deltas and the final result.
fn run(bytes: &[u8], chunk: usize) -> (Vec<String>, Result<wingsuit_llm::LlmResponse, LlmError>) {
    let mut parser = SseParser::new();
    let mut asm = MessageAssembler::new();
    let mut deltas = Vec::new();
    let mut events: Vec<SseEvent> = Vec::new();
    for piece in bytes.chunks(chunk) {
        events.extend(parser.feed(piece));
    }
    events.extend(parser.finish());
    for ev in &events {
        match asm.push(ev) {
            Ok(Some(d)) => deltas.push(d),
            Ok(None) => {}
            Err(e) => return (deltas, Err(e)),
        }
    }
    (deltas, asm.finish())
}

/// (file, concatenated text_delta text, stop reason). Derived by reading each fixture.
fn expectations() -> Vec<(&'static str, &'static str, StopReason)> {
    use StopReason::*;
    vec![
        ("sse-docs-basic-verbatim.sse", "Hello!", EndTurn),
        (
            "sse-docs-thinking-verbatim.sse",
            "The greatest common divisor of 1071 and 462 is **21**.",
            EndTurn,
        ),
        (
            "sse-fable-deep-think-summarized.sse",
            r#"{"action":"click","x":612,"y":148,"user_message":"Fill in the file name first; Save is disabled until then."}"#,
            EndTurn,
        ),
        (
            "sse-fallback-before-output.sse",
            r#"{"action":"click","x":88,"y":412,"user_message":"Open Keychain Access from the sidebar."}"#,
            EndTurn,
        ),
        (
            "sse-fallback-mid-stream.sse",
            r#"{"subtasks":[{"id":"A","app":"Terminal","goal":"List the open ports","depends_on":[]}]}"#,
            EndTurn,
        ),
        (
            "sse-haiku-composed-text-no-thinking-block.sse",
            "Yes, 3pm works for me.",
            EndTurn,
        ),
        (
            "sse-haiku-composed-text.sse",
            "Count me in for Friday!",
            EndTurn,
        ),
        ("sse-max-tokens-after-thinking.sse", "", MaxTokens),
        (
            "sse-opus-plan-structured-output.sse",
            r#"{"subtasks":[{"id":"A","app":"Mail","goal":"Find the newest email from Acme with an invoice","depends_on":[]},{"id":"B","app":"Mail","goal":"Reply to it saying the invoice is paid","depends_on":["A"]}]}"#,
            EndTurn,
        ),
        (
            "sse-refusal-before-output.sse",
            "",
            Refusal(Some(
                "This request was declined because it could enable cyber harm.".into(),
            )),
        ),
        (
            "sse-refusal-mid-stream.sse",
            "Sure, here is the",
            Refusal(None),
        ),
        ("sse-unknown-event-and-block.sse", "On my way.", EndTurn),
    ]
}

#[test]
fn parses_fixture_stream() {
    let manifest: serde_json::Value = serde_json::from_slice(&fixture("MANIFEST.json")).unwrap();
    let listed: Vec<&str> = manifest["files"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| k.starts_with("sse-"))
        .map(|k| k.as_str())
        .collect();
    let table = expectations();
    // The error fixture has no final response; `error_after_200_maps_to_error` covers it.
    const ERROR_FIXTURE: &str = "sse-error-overloaded-mid-stream.sse";
    // Every SSE fixture in the manifest is covered, and every one on disk is in the manifest.
    for name in &listed {
        assert!(
            *name == ERROR_FIXTURE || table.iter().any(|(n, _, _)| n == name),
            "{name} has no expectation"
        );
    }
    let on_disk: Vec<String> = std::fs::read_dir(dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("sse-") && n.ends_with(".sse"))
        .collect();
    for n in &on_disk {
        assert!(
            listed.contains(&n.as_str()),
            "{n} missing from MANIFEST.json"
        );
    }
    assert_eq!(on_disk.len(), table.len() + 1);

    for (name, text, stop) in table {
        let bytes = fixture(name);
        for chunk in [7usize, 1, 3, 4096] {
            let (deltas, res) = run(&bytes, chunk);
            let res = res.unwrap_or_else(|e| panic!("{name} chunk {chunk}: {e:?}"));
            assert_eq!(deltas.concat(), text, "{name} chunk {chunk}");
            assert_eq!(res.text, text, "{name} chunk {chunk}");
            assert_eq!(res.stop, stop, "{name} chunk {chunk}");
        }
    }
}

#[test]
fn deltas_arrive_incrementally_and_usage_is_reported() {
    let (deltas, res) = run(&fixture("sse-haiku-composed-text.sse"), 7);
    assert_eq!(deltas, vec!["Count me in", " for Friday", "!"]);
    let res = res.unwrap();
    // 38 uncached + 612 cache-read prompt tokens; output tokens from the final message_delta.
    assert_eq!(res.input_tokens, 38 + 612);
    assert_eq!(res.cached_tokens, 612);
    assert_eq!(res.output_tokens, 57);
}

#[test]
fn missing_usage_is_zero() {
    let (_, res) = run(&fixture("sse-docs-thinking-verbatim.sse"), 7);
    let res = res.unwrap();
    assert_eq!((res.input_tokens, res.output_tokens), (0, 0));
    assert_eq!(res.cached_tokens, 0);
}

#[test]
fn unknown_events_ignored() {
    let (deltas, res) = run(&fixture("sse-unknown-event-and-block.sse"), 7);
    assert_eq!(deltas, vec!["On my way."]);
    assert_eq!(res.unwrap().stop, StopReason::EndTurn);
}

#[test]
fn error_after_200_maps_to_error() {
    let (deltas, res) = run(&fixture("sse-error-overloaded-mid-stream.sse"), 7);
    assert_eq!(deltas, vec!["Running about ten"]);
    match res {
        Err(LlmError::Status(529, msg)) => assert!(msg.contains("overloaded_error"), "{msg}"),
        other => panic!("expected Status(529), got {other:?}"),
    }
}

#[test]
fn mid_stream_refusal_reported_after_text() {
    let (deltas, res) = run(&fixture("sse-refusal-mid-stream.sse"), 7);
    assert_eq!(deltas, vec!["Sure, here is the"]);
    assert_eq!(res.unwrap().stop, StopReason::Refusal(None));
}

#[test]
fn handles_ping_and_split_lines() {
    let mut p = SseParser::new();
    // A line split mid-field-name, a \r\n terminated event, a comment, a ping and multi-line data.
    assert!(p.feed(b": comment\r\neve").is_empty());
    assert!(p.feed(b"nt: ping\r\nda").is_empty());
    let evs = p.feed(b"ta: {\"type\":\"ping\"}\r\n\r\n");
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].event, "ping");
    assert_eq!(evs[0].data["type"], "ping");

    let evs = p.feed(b"event: x\ndata: {\"a\":\ndata: 1}\n\n");
    assert_eq!(evs.len(), 1, "multi-line data joins with \\n");
    assert_eq!(evs[0].data["a"], 1);

    // No event name: falls back to data.type.
    let evs = p.feed(b"data:{\"type\":\"message_stop\"}\n\n");
    assert_eq!(evs[0].event, "message_stop");
}

#[test]
fn multibyte_utf8_split_across_chunks() {
    let raw = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"héllo — 日本\"}}\n\n";
    let mut p = SseParser::new();
    let mut evs = Vec::new();
    for b in raw.as_bytes().chunks(1) {
        evs.extend(p.feed(b));
    }
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].data["delta"]["text"], "héllo — 日本");
}

#[test]
fn truncated_stream_without_message_stop_is_an_error() {
    let full = fixture("sse-haiku-composed-text.sse");
    let cut = String::from_utf8_lossy(&full);
    let cut = cut
        .split("event: message_delta")
        .next()
        .unwrap()
        .as_bytes()
        .to_vec();
    let (_, res) = run(&cut, 7);
    assert!(matches!(res, Err(LlmError::Http(_))), "{res:?}");
}

#[test]
fn thinking_text_never_leaks_into_output() {
    let raw = String::from_utf8(fixture("sse-fable-deep-think-summarized.sse")).unwrap();
    let thinking: Vec<String> = raw
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .filter_map(|d| serde_json::from_str::<serde_json::Value>(d).ok())
        .filter(|v| v["delta"]["type"] == "thinking_delta")
        .map(|v| v["delta"]["thinking"].as_str().unwrap().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    assert!(
        !thinking.is_empty(),
        "fixture should carry summarized thinking text"
    );
    let (deltas, res) = run(raw.as_bytes(), 7);
    let res = res.unwrap();
    for t in &thinking {
        assert!(!res.text.contains(t.as_str()), "thinking leaked: {t}");
        assert!(deltas.iter().all(|d| !d.contains(t.as_str())));
    }
}
