//! Errors from the ears crate.

use std::path::PathBuf;

/// Everything that can go wrong in VAD, Smart Turn or feature extraction.
#[derive(Debug, thiserror::Error)]
pub enum EarsError {
    /// ONNX Runtime could not be loaded or initialized.
    #[error("onnx runtime unavailable: {0}")]
    Runtime(String),
    /// A model file is not where it was expected.
    #[error("model file not found: {}", .0.display())]
    ModelMissing(PathBuf),
    /// An ONNX Runtime call failed.
    #[error("onnx runtime: {0}")]
    Ort(#[from] ort::Error),
    /// The caller passed a frame of the wrong length.
    #[error("bad frame: expected {expected} samples, got {got}")]
    BadFrame { expected: usize, got: usize },
    /// The model returned something we did not expect.
    #[error("unexpected model output: {0}")]
    BadOutput(String),
    /// A speech-to-text engine could not start (its binary is missing or would not run).
    #[error("speech to text: {0}")]
    Stt(String),
}

impl From<ort::Error<ort::session::builder::SessionBuilder>> for EarsError {
    fn from(e: ort::Error<ort::session::builder::SessionBuilder>) -> Self {
        EarsError::Ort(e.into())
    }
}
