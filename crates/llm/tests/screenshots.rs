//! Screenshots leave for cloud models as JPEG, encoded by macOS.
#![cfg(target_os = "macos")]

use serde_json::{Value, json};
use url::Url;
use wingsuit_llm::anthropic::AnthropicClient;
use wingsuit_llm::compat::{CompatClient, provider};
use wingsuit_llm::credentials::Credential;
use wingsuit_llm::{LlmClient, LlmMessage, LlmRequest, Part, Role};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend(kind);
    out.extend(data);
    let mut crc = u32::MAX;
    for byte in &out[start..] {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 * (crc & 1));
        }
    }
    out.extend((!crc).to_be_bytes());
}

/// An RGB gradient as an uncompressed PNG, built by hand: this crate has no PNG encoder.
/// Its pixels must fit one stored deflate block of 65,535 bytes.
fn png(w: u32, h: u32) -> Vec<u8> {
    let mut raw: Vec<u8> = Vec::new();
    for y in 0..h {
        raw.push(0); // no row filter
        for x in 0..w {
            raw.extend([(x + y) as u8; 3]);
        }
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    let len = u16::try_from(raw.len()).unwrap();
    let mut idat: Vec<u8> = vec![0x78, 0x01, 0x01]; // zlib header, then one final stored block
    idat.extend(len.to_le_bytes());
    idat.extend((!len).to_le_bytes());
    idat.extend(&raw);
    idat.extend(((b << 16) | a).to_be_bytes());

    let mut ihdr: Vec<u8> = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 2, 0, 0, 0]); // 8-bit RGB
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", b"");
    out
}

/// The media type and bytes each cloud client sends for `image`: OpenAI's, then Claude's.
async fn sent(image: &[u8]) -> [(String, Vec<u8>); 2] {
    let server = MockServer::start().await;
    Mock::given(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    Mock::given(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "content": [{"type": "text", "text": "ok"}], "stop_reason": "end_turn"
        })))
        .mount(&server)
        .await;
    let req = LlmRequest {
        system: "You drive a Mac.".into(),
        messages: vec![LlmMessage {
            role: Role::User,
            parts: vec![Part::ImagePng(image.to_vec())],
        }],
        max_tokens: 100,
        effort: None,
        json_schema: None,
    };
    let base = Url::parse(&format!("{}/v1", server.uri())).unwrap();
    CompatClient::new(provider("openai").unwrap(), base, "sk-test".into(), false)
        .complete("gpt-6-luna", &req)
        .await
        .unwrap();
    let base = Url::parse(&server.uri()).unwrap();
    AnthropicClient::new(base, Credential::ApiKey("sk-test".into()), false)
        .complete("claude-haiku-5-5", &req)
        .await
        .unwrap();
    let requests = server.received_requests().await.unwrap();
    let part = |i: usize| -> Value {
        let body: Value = serde_json::from_slice(&requests[i].body).unwrap();
        let messages = body["messages"].as_array().unwrap();
        messages.last().unwrap()["content"][0].clone()
    };
    let (openai, claude) = (part(0), part(1));
    let url = openai["image_url"]["url"].as_str().unwrap();
    let (kind, data) = url
        .strip_prefix("data:")
        .and_then(|u| u.split_once(";base64,"))
        .unwrap();
    let source = &claude["source"];
    [
        (kind.to_string(), decode(data)),
        (
            source["media_type"].as_str().unwrap().to_string(),
            decode(source["data"].as_str().unwrap()),
        ),
    ]
}

fn decode(base64: &str) -> Vec<u8> {
    let (mut out, mut bits, mut held) = (Vec::new(), 0u32, 0);
    for c in base64.bytes().filter(|c| *c != b'=') {
        let six = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("not base64: {c}"),
        };
        bits = (bits << 6) | u32::from(six);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    out
}

/// Width and height from a JPEG's frame header.
fn jpeg_size(jpeg: &[u8]) -> (u16, u16) {
    let be = |at: usize| u16::from_be_bytes([jpeg[at], jpeg[at + 1]]);
    let mut at = 2; // past the start marker
    while !matches!(jpeg[at + 1], 0xC0..=0xC2) {
        at += 2 + usize::from(be(at + 2));
    }
    (be(at + 7), be(at + 5))
}

#[tokio::test]
async fn a_screenshot_goes_out_as_a_smaller_jpeg_of_the_same_size() {
    let image = png(160, 120);
    for (kind, bytes) in sent(&image).await {
        assert_eq!(kind, "image/jpeg");
        assert!(bytes.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(bytes.len() < image.len());
        assert_eq!(jpeg_size(&bytes), (160, 120));
    }
}

/// A PNG that is already the smaller file, was cut off or can't be read goes out unchanged.
#[tokio::test]
async fn an_image_that_makes_no_smaller_jpeg_goes_out_as_it_is() {
    let whole = png(160, 120);
    let cut_off = whole[..whole.len() / 2].to_vec();
    // It ends like a PNG, so only macOS can tell that it is not one.
    let mut unreadable = b"not a picture".to_vec();
    chunk(&mut unreadable, b"IEND", b"");
    for image in [png(1, 1), cut_off, unreadable] {
        for (kind, bytes) in sent(&image).await {
            assert_eq!(kind, "image/png");
            assert_eq!(bytes, image);
        }
    }
}
