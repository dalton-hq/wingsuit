//! Leaving with the parent. The shell starts the core, and a shell that is killed cannot stop
//! it: the core notices for itself and shuts down as for `SIGTERM`, which stops the driver.
//!
//! The kernel reports the exit (`kqueue`), so waiting costs no timer and no wake-ups.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

/// How often a process is looked for when the kernel will not report its exit.
const FALLBACK_POLL: Duration = Duration::from_secs(1);

/// Whether the process that started this one (`started_under`) is still its parent (`now`).
/// A process launchd started itself (parent 1) has none to leave with.
pub fn is_same_parent(started_under: u32, now: u32) -> bool {
    started_under <= 1 || now == started_under
}

/// Resolves once the process that started this one is gone. Call it early: the parent is noted
/// at the call, and one that had already exited by then is not seen.
pub fn gone() -> impl Future<Output = ()> {
    let started_under = std::os::unix::process::parent_id();
    async move {
        if started_under <= 1 {
            return std::future::pending().await;
        }
        exited(started_under).await;
    }
}

/// Resolves once process `pid` has exited, at once when there is no such process.
pub async fn exited(pid: u32) {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    match watch(pid) {
        Ok(Some(exit)) => drop(exit.readable().await),
        Ok(None) => {}
        Err(e) => {
            tracing::warn!("the kernel will not report process {pid}'s exit ({e}); looking for it");
            // SAFETY: signal 0 only checks that the process exists.
            while unsafe { libc::kill(pid, 0) } == 0 {
                tokio::time::sleep(FALLBACK_POLL).await;
            }
        }
    }
}

/// A descriptor that turns readable when `pid` exits. `None`: it is gone already.
fn watch(pid: libc::pid_t) -> io::Result<Option<AsyncFd<OwnedFd>>> {
    // SAFETY: kqueue takes nothing; a non-negative result is a new descriptor we own.
    let queue = unsafe {
        let fd = libc::kqueue();
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        OwnedFd::from_raw_fd(fd)
    };
    let change = libc::kevent {
        ident: pid as usize,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    // SAFETY: one initialized change, no room for events, no timeout.
    let added = unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            &change,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    };
    if added < 0 {
        let e = io::Error::last_os_error();
        return if e.raw_os_error() == Some(libc::ESRCH) {
            Ok(None)
        } else {
            Err(e)
        };
    }
    // SAFETY: the `AsyncFd` owns the queue's descriptor until it is dropped, and an `OwnedFd`
    // always gives the same one.
    let exit = unsafe { AsyncFd::register_with_interest(queue, Interest::READABLE) }?;
    Ok(Some(exit))
}
