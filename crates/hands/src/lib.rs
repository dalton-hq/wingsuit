//! Driver trait, cua-driver MCP client and a fake driver.

pub mod cua;
pub mod driver;
pub mod error;
pub mod fake;
pub mod mcp;

pub use driver::{ActionOutcome, Driver, Effect, ElementRef};
pub use error::DriverError;
