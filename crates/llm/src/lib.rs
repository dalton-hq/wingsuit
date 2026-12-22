//! Anthropic Messages API and Ollama clients with a local-only network policy.

pub mod anthropic;
pub mod backup;
pub mod compat;
pub mod credentials;
pub mod error;
pub mod fake;
pub mod http;
#[cfg(target_os = "macos")]
mod jpeg;
pub mod ollama;
pub mod policy;
mod pool;
pub mod router;
pub mod sse;
pub mod types;

pub use error::LlmError;
pub use types::{
    Effort, LlmClient, LlmEvent, LlmMessage, LlmRequest, LlmResponse, Part, Role, StopReason,
};
