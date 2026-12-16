//! The embedded daemon's pid file, and the daemon a dead core left behind.
//!
//! `cua-driver serve` outlives a parent that dies without stopping it. Its pid file sits beside
//! its socket, so the next start can find it, stop it and serve the socket afresh. A pid is
//! only ever signalled while its command line is a `cua-driver serve` for **our** socket: pids
//! are reused, and nothing else is ours to stop.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use tokio::process::Command;
use tokio::time::sleep;

use crate::cua::EMBEDDED_ENV;

/// How long the daemon gets to leave after each of `stop`, `SIGTERM` and `SIGKILL`.
pub const STALE_GRACE: Duration = Duration::from_secs(1);
/// How often a stopping daemon is looked at.
const STALE_POLL: Duration = Duration::from_millis(50);
/// The longest a `cua-driver stop` may take.
pub(crate) const STOP_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Term,
    Kill,
}

/// The processes of this Mac, as far as stopping a stale daemon needs them.
#[async_trait]
pub trait ProcessTable: Send + Sync {
    /// The command line of the live process `pid`; `None` when there is none.
    async fn command(&self, pid: i32) -> Option<String>;
    /// `cua-driver stop --socket <socket>`: asks whoever serves `socket` to leave.
    async fn stop(&self, binary: &Path, socket: &Path);
    fn signal(&self, pid: i32, signal: Signal);
}

/// The real ones.
pub struct SystemProcesses;

#[async_trait]
impl ProcessTable for SystemProcesses {
    async fn command(&self, pid: i32) -> Option<String> {
        let output = Command::new("/bin/ps")
            .args(["-ww", "-o", "command=", "-p", &pid.to_string()])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(STOP_TIMEOUT, output)
            .await
            .ok()?
            .ok()?;
        let command = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (output.status.success() && !command.is_empty()).then_some(command)
    }

    async fn stop(&self, binary: &Path, socket: &Path) {
        let stop = Command::new(binary)
            .arg("stop")
            .arg("--socket")
            .arg(socket)
            .envs(EMBEDDED_ENV)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status();
        let _ = tokio::time::timeout(STOP_TIMEOUT, stop).await;
    }

    fn signal(&self, pid: i32, signal: Signal) {
        let signal = match signal {
            Signal::Term => libc::SIGTERM,
            Signal::Kill => libc::SIGKILL,
        };
        // Never 0 or -1, which would mean a whole process group.
        if pid > 1 {
            // SAFETY: `kill` takes plain integers and touches no memory of ours.
            unsafe { libc::kill(pid, signal) };
        }
    }
}

/// `cua.sock`'s pid file is `cua.pid`, beside it. Every socket has its own, so the doctor's
/// daemon or a headless run's never overwrites the app's.
pub fn pid_file(socket: &Path) -> PathBuf {
    socket.with_extension("pid")
}

/// Whether `command` is a `cua-driver serve` for exactly `socket`. `ps` prints arguments
/// unquoted, so the path (which has spaces) ends at the next flag or the line's end.
fn serves(command: &str, socket: &Path) -> bool {
    let Some((program, args)) = command.split_once(" serve ") else {
        return false;
    };
    if !program.ends_with("cua-driver") {
        return false;
    }
    let flag = format!("--socket {}", socket.display());
    let args = format!(" {args}");
    args.split_once(&format!(" {flag}"))
        .is_some_and(|(_, rest)| rest.is_empty() || rest.starts_with(" --"))
}

/// The pid `file` names: a bare number, or a JSON object's `pid`.
fn read_pid(file: &Path) -> Option<i32> {
    let text = std::fs::read_to_string(file).ok()?;
    let text = text.trim();
    text.parse::<i32>().ok().or_else(|| {
        let json: serde_json::Value = serde_json::from_str(text).ok()?;
        i32::try_from(json.get("pid")?.as_i64()?).ok()
    })
}

/// True once `pid` is no longer our daemon, waiting at most [`STALE_GRACE`].
async fn left(procs: &dyn ProcessTable, pid: i32, socket: &Path) -> bool {
    let polls = STALE_GRACE.as_millis() / STALE_POLL.as_millis();
    for _ in 0..polls {
        if !still_ours(procs, pid, socket).await {
            return true;
        }
        sleep(STALE_POLL).await;
    }
    !still_ours(procs, pid, socket).await
}

async fn still_ours(procs: &dyn ProcessTable, pid: i32, socket: &Path) -> bool {
    procs.command(pid).await.is_some_and(|c| serves(&c, socket))
}

/// Stops the daemon a dead core left on `socket`, then removes its pid and socket files.
/// Called before a new daemon is spawned there.
pub async fn stop_stale(procs: &dyn ProcessTable, binary: &Path, socket: &Path) {
    let file = pid_file(socket);
    let own = i32::try_from(std::process::id()).ok();
    let stale = match read_pid(&file).filter(|pid| *pid > 1 && Some(*pid) != own) {
        Some(pid) if still_ours(procs, pid, socket).await => Some(pid),
        _ => None,
    };
    // Also without a pid: a daemon from before there was one still listens on the socket.
    if stale.is_some() || socket.exists() {
        procs.stop(binary, socket).await;
    }
    if let Some(pid) = stale
        && !left(procs, pid, socket).await
    {
        // `left` just saw it as ours; the signal follows at once.
        procs.signal(pid, Signal::Term);
        if !left(procs, pid, socket).await {
            procs.signal(pid, Signal::Kill);
            left(procs, pid, socket).await;
        }
    }
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_file(socket);
}
