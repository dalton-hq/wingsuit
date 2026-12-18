//! Driver trait, cua-driver MCP client and a fake driver.

#[cfg(target_os = "macos")]
pub mod ax;
pub mod cua;
pub mod daemon;
pub mod driver;
pub mod error;
pub mod fake;
pub mod mcp;
pub mod menu;
#[cfg(target_os = "macos")]
pub mod script;

pub use driver::{ActionOutcome, Driver, Effect, ElementRef, ScrollPosition, StyledRun};
pub use error::DriverError;
