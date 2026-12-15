//! Length-prefixed frame codec: `[u32 BE len = 1 + payload.len()][u8 kind][payload]`.
//!
//! Kind 1 is UTF-8 JSON. Kind 2 is audio: `[u64 BE t_ns][i16 LE samples…]`.

use crate::ProtoError;

pub const KIND_JSON: u8 = 1;
pub const KIND_AUDIO: u8 = 2;
/// Largest accepted `len` field (kind byte plus payload): 1 MiB.
pub const MAX_FRAME: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq)]
pub struct AudioChunk {
    pub t_ns: u64,
    pub samples: Vec<i16>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Json(Vec<u8>),
    Audio(AudioChunk),
}

/// Encodes a frame, header included. Fails with `TooLarge` when the frame's
/// `len` field (kind byte plus payload) would exceed `MAX_FRAME`, which the
/// peer's decoder would reject. Senders must drop or split such messages.
pub fn try_encode(frame: &Frame) -> Result<Vec<u8>, ProtoError> {
    let (kind, payload): (u8, Vec<u8>) = match frame {
        Frame::Json(bytes) => (KIND_JSON, bytes.clone()),
        Frame::Audio(chunk) => {
            let mut p = Vec::with_capacity(8 + chunk.samples.len() * 2);
            p.extend_from_slice(&chunk.t_ns.to_be_bytes());
            for s in &chunk.samples {
                p.extend_from_slice(&s.to_le_bytes());
            }
            (KIND_AUDIO, p)
        }
    };
    let len = 1 + payload.len();
    if len > MAX_FRAME {
        return Err(ProtoError::TooLarge(len));
    }
    let mut out = Vec::with_capacity(4 + len);
    out.extend_from_slice(&(len as u32).to_be_bytes());
    out.push(kind);
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Encodes a frame, header included.
///
/// # Panics
/// If the frame exceeds `MAX_FRAME`. Use [`try_encode`] for data whose size is
/// not bounded (OCR results, panel updates).
pub fn encode(frame: &Frame) -> Vec<u8> {
    try_encode(frame).expect("frame exceeds MAX_FRAME; use try_encode")
}

/// Incremental decoder: `push` bytes as they arrive, then drain with `next_frame`.
/// After an `Err` the stream is out of sync and the connection should be dropped.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Returns `Ok(None)` until a whole frame is buffered. An oversized header is
    /// rejected as soon as the 4 length bytes arrive, before any payload is buffered.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, ProtoError> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if len > MAX_FRAME {
            return Err(ProtoError::TooLarge(len));
        }
        if len == 0 {
            return Err(ProtoError::UnknownKind(0));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let kind = self.buf[4];
        let payload = &self.buf[5..4 + len];
        let frame = match kind {
            KIND_JSON => Frame::Json(payload.to_vec()),
            KIND_AUDIO => {
                if payload.len() < 8 || !(payload.len() - 8).is_multiple_of(2) {
                    return Err(ProtoError::BadAudio);
                }
                let mut ts = [0u8; 8];
                ts.copy_from_slice(&payload[..8]);
                let samples = payload[8..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| i16::from_le_bytes(*c))
                    .collect();
                Frame::Audio(AudioChunk {
                    t_ns: u64::from_be_bytes(ts),
                    samples,
                })
            }
            other => return Err(ProtoError::UnknownKind(other)),
        };
        self.buf.drain(..4 + len);
        Ok(Some(frame))
    }
}
