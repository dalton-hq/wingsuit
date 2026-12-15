//! Client and question bundles for /v1/systemone decision models.
//!
//! Wire facts: `docs/reference/systemone.md` and its fixtures.

pub mod client;
pub mod error;
pub mod fake;
pub mod wire;

pub use client::HttpDecider;
pub use error::DecideError;
pub use fake::FakeDecider;
pub use wire::{Answer, NoulCriteria, Question, SystemOneRequest, SystemOneResponse};

use async_trait::async_trait;

/// Anything that answers a `/v1/systemone` question bundle.
#[async_trait]
pub trait Decider: Send + Sync {
    async fn ask(&self, req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError>;

    /// A short label for traces: the model for [`HttpDecider`].
    fn name(&self) -> &str;
}
