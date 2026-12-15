use wingsuit_proto::ProtoError;
use wingsuit_proto::frame::{
    AudioChunk, Frame, FrameDecoder, KIND_AUDIO, KIND_JSON, MAX_FRAME, encode,
};

fn json_frame() -> Frame {
    Frame::Json(b"{\"type\":\"hello\"}".to_vec())
}

#[test]
fn json_roundtrip() {
    let f = json_frame();
    let bytes = encode(&f);
    assert_eq!(&bytes[0..4], &((1 + 16) as u32).to_be_bytes());
    assert_eq!(bytes[4], KIND_JSON);
    assert_eq!(bytes[4], 1);
    let mut d = FrameDecoder::default();
    d.push(&bytes);
    assert_eq!(d.next_frame().unwrap(), Some(f));
    assert_eq!(d.next_frame().unwrap(), None);
}

#[test]
fn audio_roundtrip() {
    let chunk = AudioChunk {
        t_ns: 42,
        samples: vec![1, -2, 32767, -32768],
    };
    let f = Frame::Audio(chunk.clone());
    let bytes = encode(&f);
    assert_eq!(bytes[4], KIND_AUDIO);
    let payload = &bytes[5..];
    assert_eq!(&payload[0..8], &42u64.to_be_bytes());
    assert_eq!(&payload[8..10], &1i16.to_le_bytes());
    assert_eq!(&payload[10..12], &(-2i16).to_le_bytes());
    assert_eq!(&payload[12..14], &32767i16.to_le_bytes());
    assert_eq!(&payload[14..16], &(-32768i16).to_le_bytes());
    let mut d = FrameDecoder::default();
    d.push(&bytes);
    assert_eq!(d.next_frame().unwrap(), Some(Frame::Audio(chunk)));
}

#[test]
fn byte_by_byte() {
    let f = json_frame();
    let bytes = encode(&f);
    let mut d = FrameDecoder::default();
    for (i, b) in bytes.iter().enumerate() {
        d.push(&[*b]);
        let got = d.next_frame().unwrap();
        if i + 1 < bytes.len() {
            assert_eq!(got, None, "byte {i}");
        } else {
            assert_eq!(got, Some(f.clone()));
        }
    }
}

#[test]
fn two_frames_one_push() {
    let a = json_frame();
    let b = Frame::Audio(AudioChunk {
        t_ns: 7,
        samples: vec![5, 6],
    });
    let mut bytes = encode(&a);
    bytes.extend(encode(&b));
    let mut d = FrameDecoder::default();
    d.push(&bytes);
    assert_eq!(d.next_frame().unwrap(), Some(a));
    assert_eq!(d.next_frame().unwrap(), Some(b));
    assert_eq!(d.next_frame().unwrap(), None);
}

#[test]
fn too_large() {
    let mut d = FrameDecoder::default();
    d.push(&((MAX_FRAME + 1) as u32).to_be_bytes());
    assert_eq!(d.next_frame(), Err(ProtoError::TooLarge(MAX_FRAME + 1)));
}

#[test]
fn unknown_kind() {
    let mut d = FrameDecoder::default();
    d.push(&2u32.to_be_bytes());
    d.push(&[9, 0]);
    assert_eq!(d.next_frame(), Err(ProtoError::UnknownKind(9)));
}

#[test]
fn odd_audio() {
    let mut d = FrameDecoder::default();
    let len = (1 + 8 + 3) as u32;
    d.push(&len.to_be_bytes());
    d.push(&[KIND_AUDIO]);
    d.push(&[0u8; 11]);
    assert_eq!(d.next_frame(), Err(ProtoError::BadAudio));
}

#[test]
fn try_encode_rejects_oversize() {
    use wingsuit_proto::{ProtoError, frame};
    let big = frame::Frame::Json(vec![b' '; frame::MAX_FRAME]);
    assert_eq!(
        frame::try_encode(&big),
        Err(ProtoError::TooLarge(frame::MAX_FRAME + 1))
    );
    let ok = frame::Frame::Json(vec![b' '; frame::MAX_FRAME - 1]);
    assert_eq!(frame::try_encode(&ok).unwrap().len(), 4 + frame::MAX_FRAME);
}
