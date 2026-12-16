//! Wire protocol, shared screen types and the shared clock for Wingsuit.

pub mod clock;
pub mod frame;
pub mod messages;
pub mod screen;
pub mod secret;

use thiserror::Error;

/// Errors from the frame codec and JSON message helpers.
#[derive(Debug, Error, PartialEq)]
pub enum ProtoError {
    /// A frame header declared more than `frame::MAX_FRAME` bytes.
    #[error("frame too large: {0} bytes")]
    TooLarge(usize),
    /// The kind byte was not a known frame kind. A zero-length frame (no kind
    /// byte at all) is reported as `UnknownKind(0)`.
    #[error("unknown frame kind: {0}")]
    UnknownKind(u8),
    /// An audio payload was shorter than its timestamp or had an odd sample byte count.
    #[error("malformed audio frame")]
    BadAudio,
    /// JSON (de)serialization failed; carries the serde_json error text.
    #[error("bad json: {0}")]
    BadJson(String),
}
