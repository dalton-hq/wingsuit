//! Screen to a short numbered list, diffs and blackout.

pub mod blackout;
pub mod candidates;
pub mod diff;
pub mod menu;
pub mod ocr;
pub mod pixels;
pub mod roles;
pub mod sparse;
pub mod text;

/// Errors from the eyes crate.
#[derive(Debug, thiserror::Error)]
pub enum EyesError {
    #[error("png decode failed: {0}")]
    Png(#[from] png::DecodingError),
    #[error("unsupported image: {0}")]
    Unsupported(String),
}
