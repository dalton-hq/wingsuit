//! The embedded daemon's pid file, and the stale daemon a dead core left behind: stopped before
//! a new one is spawned, and never a process that only reuses the pid.
//!
//! Hermetic: processes are a fake table, and the "driver" is a shell script.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use wingsuit_hands::cua::CuaMcpDriver;
use wingsuit_hands::daemon::{self, ProcessTable, Signal};

const PID: i32 = 4242;

/// One process (`PID`) with a command line, alive until what `dies_on` names.
struct Procs {
    command: Mutex<Option<String>>,
    dies_on: Option<&'static str>,
    log: Mutex<Vec<String>>,
}

impl Procs {
    fn new(command: Option<String>, dies_on: Option<&'static str>) -> Self {
        Self {
            command: Mutex::new(command),
            dies_on,
            log: Mutex::default(),
        }
    }

    fn did(&self, what: &str) {
        self.log.lock().unwrap().push(what.to_string());
        if self.dies_on == Some(what) {
            *self.command.lock().unwrap() = None;
        }
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

#[async_trait]
impl ProcessTable for Procs {
    async fn command(&self, pid: i32) -> Option<String> {
        if pid != PID {
            return None;
        }
        self.command.lock().unwrap().clone()
    }

    async fn stop(&self, _binary: &Path, _socket: &Path) {
        self.did("stop");
    }

    fn signal(&self, pid: i32, signal: Signal) {
        assert_eq!(pid, PID, "only the pid in the pid file");
        self.did(match signal {
            Signal::Term => "term",
            Signal::Kill => "kill",
        });
    }
}

fn serve(socket: &Path) -> String {
    format!(
        "/Applications/CuaDriver.app/Contents/MacOS/cua-driver serve --embedded --no-overlay \
         --socket {} --pid-file /x/cua.pid",
        socket.display()
    )
}

/// A home with `cua.pid` naming `PID` and a leftover socket file.
fn leftover() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::Builder::new()
        .prefix("wsd ")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = dir.path().join("cua.sock");
    std::fs::write(dir.path().join("cua.pid"), format!("{PID}\n")).unwrap();
    std::fs::write(&socket, "").unwrap();
    (dir, socket)
}

async fn stop_stale(procs: &Procs, socket: &Path) {
    daemon::stop_stale(procs, Path::new("/bin/cua-driver"), socket).await;
}

fn gone(dir: &tempfile::TempDir) -> bool {
    !dir.path().join("cua.pid").exists() && !dir.path().join("cua.sock").exists()
}

#[test]
fn the_pid_file_sits_beside_its_socket() {
    assert_eq!(
        daemon::pid_file(Path::new("/tmp/w/cua.sock")),
        Path::new("/tmp/w/cua.pid")
    );
    // The doctor's and a headless run's daemons never overwrite the app's.
    assert_eq!(
        daemon::pid_file(Path::new("/tmp/w/cua-doctor.sock")),
        Path::new("/tmp/w/cua-doctor.pid")
    );
}

#[tokio::test(start_paused = true)]
async fn a_stale_daemon_that_ignores_stop_and_term_is_killed() {
    let (dir, socket) = leftover();
    let procs = Procs::new(Some(serve(&socket)), Some("kill"));
    stop_stale(&procs, &socket).await;
    assert_eq!(procs.log(), ["stop", "term", "kill"]);
    assert!(gone(&dir));
}

#[tokio::test(start_paused = true)]
async fn a_stale_daemon_that_leaves_on_stop_is_not_signalled() {
    let (dir, socket) = leftover();
    let procs = Procs::new(Some(serve(&socket)), Some("stop"));
    stop_stale(&procs, &socket).await;
    assert_eq!(procs.log(), ["stop"]);
    assert!(gone(&dir));
}

#[tokio::test(start_paused = true)]
async fn a_stale_daemon_that_leaves_on_term_is_not_killed() {
    let (_dir, socket) = leftover();
    let procs = Procs::new(Some(serve(&socket)), Some("term"));
    stop_stale(&procs, &socket).await;
    assert_eq!(procs.log(), ["stop", "term"]);
}

/// The pid was reused: whatever it is now, it is not our daemon, and it gets no signal.
#[tokio::test(start_paused = true)]
async fn a_pid_that_is_not_our_daemon_is_never_signalled() {
    let (dir, socket) = leftover();
    let other = dir.path().join("cua-doctor.sock");
    let longer = PathBuf::from(format!("{}2", socket.display()));
    for command in [
        "/usr/bin/vim notes.txt".to_string(),
        serve(&other),
        serve(&longer),
        format!(
            "/bin/cua-driver mcp --embedded --socket {}",
            socket.display()
        ),
        format!("/bin/cat serve --socket {}", socket.display()),
    ] {
        std::fs::write(dir.path().join("cua.pid"), format!("{PID}")).unwrap();
        std::fs::write(&socket, "").unwrap();
        let procs = Procs::new(Some(command.clone()), None);
        stop_stale(&procs, &socket).await;
        // At most a polite `stop` to whoever serves our own socket file.
        assert_eq!(procs.log(), ["stop"], "{command}");
        assert!(gone(&dir), "{command}");
    }
}

/// A daemon from before there was a pid file still answers `stop` on our socket.
#[tokio::test(start_paused = true)]
async fn a_leftover_socket_without_a_pid_file_is_asked_to_stop() {
    let (dir, socket) = leftover();
    std::fs::remove_file(dir.path().join("cua.pid")).unwrap();
    let procs = Procs::new(None, None);
    stop_stale(&procs, &socket).await;
    assert_eq!(procs.log(), ["stop"]);
    assert!(gone(&dir));
}

#[tokio::test(start_paused = true)]
async fn a_clean_start_touches_no_process() {
    let dir = tempfile::tempdir().unwrap();
    let procs = Procs::new(None, None);
    stop_stale(&procs, &dir.path().join("cua.sock")).await;
    assert!(procs.log().is_empty());
}

/// `serve` makes the socket and waits; `stop` ends it.
fn script_driver(dir: &Path) -> PathBuf {
    let script = dir.join("cua-driver");
    std::fs::write(
        &script,
        "#!/bin/sh\n\
         [ \"$1\" = serve ] || exit 0\n\
         while [ \"$1\" != --socket ]; do shift; done\n\
         : > \"$2\"; exec sleep 30\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[tokio::test]
async fn starting_stops_the_stale_daemon_and_leaves_a_pid_file_until_shutdown() {
    let (dir, socket) = leftover();
    let procs = Procs::new(Some(serve(&socket)), Some("stop"));
    let driver = CuaMcpDriver::start_with(script_driver(dir.path()), socket.clone(), &procs)
        .await
        .expect("the script makes the socket");
    assert_eq!(procs.log(), ["stop"]);
    // cua-driver writes the pid file; a stand-in that does not gets it written for it.
    let pid = std::fs::read_to_string(dir.path().join("cua.pid")).expect("a pid file");
    let pid: i32 = pid.trim().parse().expect("a pid");
    assert!(pid > 1 && pid != PID);
    driver.shutdown().await;
    assert!(gone(&dir));
}

#[tokio::test]
async fn the_system_table_reads_a_live_command_line() {
    let procs = daemon::SystemProcesses;
    let me = i32::try_from(std::process::id()).unwrap();
    assert!(
        procs
            .command(me)
            .await
            .expect("alive")
            .contains("cua_daemon")
    );
    assert_eq!(procs.command(i32::MAX - 1).await, None);
}
