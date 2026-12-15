//! Driver trait, cua-driver MCP client and a fake driver.

pub mod driver;
pub mod error;
pub mod fake;

pub use driver::{ActionOutcome, Driver, Effect, ElementRef};
pub use error::DriverError;
