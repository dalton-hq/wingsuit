//! A core without a working driver. It stays up, so the shell has something to show, and says
//! why: on the bar, and as the outcome of every task (the [`NoDriver`] fails each call with the
//! reason). It does not try again on its own: the user reopens Wingsuit after fixing it.

use std::path::PathBuf;

use async_trait::async_trait;
use wingsuit_hands::cua::CuaMcpDriver;
use wingsuit_hands::{ActionOutcome, Driver, DriverError, ElementRef};
use wingsuit_proto::screen::{WindowInfo, WindowRef, WindowSnapshot};

use crate::doctor::{self, Check};

// cua-driver is "background control" to people, as in the Setup window, whose row says how to
// fix it.
/// No cua-driver binary.
pub const CUA_MISSING: &str = "Wingsuit can't use your apps: its background control is missing. Open Setup from the menu bar icon to fix it.";
/// A binary whose daemon would not start.
pub const CUA_DID_NOT_START: &str = "Wingsuit can't use your apps: its background control didn't start. Open Setup from the menu bar icon to fix it.";
/// A daemon of another version than the pinned one.
pub const CUA_WRONG_VERSION: &str = "Wingsuit can't use your apps: its background control is the wrong version. Open Setup from the menu bar icon to fix it.";

/// The embedded driver on `socket`, started and of the pinned version; otherwise what to tell
/// the user. The binary is the one the doctor checks ([`doctor::cua_binary`]).
pub(super) async fn start(socket: PathBuf) -> Result<CuaMcpDriver, &'static str> {
    let Some(binary) = doctor::cua_binary() else {
        tracing::error!("cua-driver is not installed");
        return Err(CUA_MISSING);
    };
    let driver = CuaMcpDriver::start(binary, socket).await.map_err(|e| {
        tracing::error!("starting the embedded cua-driver daemon: {e}");
        CUA_DID_NOT_START
    })?;
    // The version shows only on a connection, so make one now rather than fail the first task.
    // Read-only and never prompts. Any other failure stays with the call that meets it.
    if let Err(e @ DriverError::UnsupportedVersion { .. }) = driver.permissions().await {
        tracing::error!("{e}");
        driver.shutdown().await;
        return Err(CUA_WRONG_VERSION);
    }
    Ok(driver)
}

/// The doctor's checks for a core that started without a driver: a driver that checks out now
/// was fixed since, and only reopening Wingsuit picks it up.
pub(super) fn since_fixed(checks: &mut [Check]) {
    for check in checks.iter_mut().filter(|c| c.id == "cua_driver" && c.ok) {
        *check = Check::fail(
            "cua_driver",
            "works now, but Wingsuit started without it",
            "Quit Wingsuit from its menu bar icon, then open it again.",
        );
    }
}

/// The driver of a core that has none: every call fails with why.
pub(super) struct NoDriver(pub(super) &'static str);

impl NoDriver {
    fn fail<T>(&self) -> Result<T, DriverError> {
        Err(DriverError::Unavailable(self.0.to_string()))
    }
}

#[async_trait]
impl Driver for NoDriver {
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        self.fail()
    }

    async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
        self.fail()
    }

    async fn snapshot(&self, _: &str, _: WindowRef) -> Result<WindowSnapshot, DriverError> {
        self.fail()
    }

    async fn click(&self, _: &str, _: &ElementRef) -> Result<ActionOutcome, DriverError> {
        self.fail()
    }

    async fn click_point(
        &self,
        _: &str,
        _: WindowRef,
        _: f64,
        _: f64,
    ) -> Result<ActionOutcome, DriverError> {
        self.fail()
    }

    async fn type_text(
        &self,
        _: &str,
        _: &ElementRef,
        _: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.fail()
    }

    async fn press_keys(
        &self,
        _: &str,
        _: WindowRef,
        _: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.fail()
    }

    async fn scroll(&self, _: &str, _: &ElementRef, _: i32) -> Result<ActionOutcome, DriverError> {
        self.fail()
    }

    async fn set_value(
        &self,
        _: &str,
        _: &ElementRef,
        _: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.fail()
    }

    async fn open_app(&self, _: &str, _: &str) -> Result<WindowInfo, DriverError> {
        self.fail()
    }

    async fn capture_png(&self, _: &str, _: WindowRef) -> Result<Vec<u8>, DriverError> {
        self.fail()
    }

    async fn end_session(&self, _: &str) -> Result<(), DriverError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_fixed_since_start_asks_for_a_reopen() {
        let mut checks = vec![
            Check::pass("cua_driver", "0.76.3 at /x/cua-driver"),
            Check::pass("picker", "kev answers"),
        ];
        since_fixed(&mut checks);
        assert!(!checks[0].ok, "{checks:?}");
        assert!(
            checks[0]
                .fix
                .as_deref()
                .is_some_and(|f| f.contains("open it again")),
            "{checks:?}"
        );
        assert!(checks[1].ok, "other checks are left alone: {checks:?}");
    }

    #[test]
    fn a_driver_still_broken_keeps_the_doctors_own_reason() {
        let broken = Check::fail("cua_driver", "not found", "Run ./install.sh.");
        let mut checks = vec![broken.clone()];
        since_fixed(&mut checks);
        assert_eq!(checks, [broken]);
    }
}
