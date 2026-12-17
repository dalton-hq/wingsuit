//! The Unix socket the Swift shell connects to.
//!
//! One shell at a time. On connect the core sends `hello`, and the connection becomes the
//! active shell only once the shell answers `hello` with the same protocol version, so a
//! probe (or a wrong-version shell) never displaces a working one. A newer shell that
//! completes the exchange replaces the old one.
//!
//! An **agent client** (`wingsuit mcp` relaying through this core) answers the same `hello`
//! with the agent role instead. It joins beside the shell and never replaces it: it gets its
//! own queue on the link, never hears audio, the bar or the overlay, and may only submit tasks,
//! stop and ask for the status. At most [`MAX_AGENT_CLIENTS`] are connected at once.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinHandle, JoinSet};
use tokio::time::timeout;
use wingsuit_proto::frame::{self, Frame, FrameDecoder};
use wingsuit_proto::messages::{
    AgentMsg, AgentUpdate, ClientRole, CoreMsg, MAX_AGENT_CLIENTS, PROTOCOL_VERSION, ShellMsg,
    decode_json, encode_msg,
};

use crate::link::{Inbound, OUTBOUND_CAPACITY, ShellLink};

/// `sizeof(sun_path)` on macOS, including the trailing NUL. Longer paths are silently
/// truncated by the kernel, so paths of this many bytes or more are refused.
pub const SUN_PATH_MAX: usize = 104;
/// Inbound events buffered before the server stops reading from the shell.
pub const INBOUND_CAPACITY: usize = 1024;
/// How long a new connection has to say hello.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long to wait for an existing socket to answer before calling it live.
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const READ_BUF: usize = 64 * 1024;

/// The exit status of `wingsuit run` (and the app's bundled `wingsuit-core run`) when another core
/// already serves the socket ([`ServerError::AlreadyRunning`]). The app's launcher reads it as "a core
/// is already there: don't launch again". Every other failure exits with status 1.
pub const ALREADY_RUNNING_EXIT: u8 = 3;

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("socket path is {len} bytes; macOS allows at most {}", SUN_PATH_MAX - 1)]
    PathTooLong { len: usize },
    #[error("another Wingsuit core is already serving this socket")]
    AlreadyRunning,
    #[error("{0} exists and is not a socket; not removing it")]
    NotASocket(PathBuf),
    #[error("socket: {0}")]
    Io(#[from] io::Error),
}

/// The lock file that sits next to the socket (in the core's home directory).
pub const LOCK_FILE: &str = "core.lock";

/// Binds `path` (mode 0600) and serves shells on it.
///
/// Before it probes or removes anything it takes an exclusive `flock` on `core.lock` in the
/// socket's directory and holds it until the server stops, so two cores starting together
/// cannot both decide the other's socket is stale. A core that can't get the lock returns
/// [`ServerError::AlreadyRunning`] and leaves the socket alone.
///
/// Returns the link for sending to the shell, the inbound events, and the server task.
/// The server stops, closing the shell and removing the socket file, when the inbound
/// receiver is dropped or the task is aborted.
pub async fn serve(
    path: &Path,
) -> Result<(ShellLink, mpsc::Receiver<Inbound>, JoinHandle<()>), ServerError> {
    serve_within(path, TAKEOVER_GRACE).await
}

/// How long a starting core keeps trying for a socket another core still holds. An app relaunch
/// starts the new copy's core while the old copy's core may still be shutting down; giving up at
/// once would exit [`ALREADY_RUNNING_EXIT`], which the launcher takes as final.
///
/// A busy core can hold the lock longer than this while it stops (its pilot and ears stop
/// budgets add up to about 7 s). That is still safe: a core that holds the lock keeps its
/// listener and answers the hello until it exits, so the new shell is connected to it by the
/// time this core gives up, and the launcher ignores an exit 3 while connected. The probe in
/// the second wait can run past the grace by up to its own 1 s timeout. A `wingsuit run` next to
/// a live core takes this long to say so.
pub const TAKEOVER_GRACE: Duration = Duration::from_secs(3);

/// How often a waiting core tries again within the grace.
const TAKEOVER_RETRY: Duration = Duration::from_millis(100);

/// [`serve`], trying for at most `grace` while another core holds the lock or answers on the
/// socket. `Duration::ZERO` gives up at once.
pub async fn serve_within(
    path: &Path,
    grace: Duration,
) -> Result<(ShellLink, mpsc::Receiver<Inbound>, JoinHandle<()>), ServerError> {
    let len = path.as_os_str().len();
    if len >= SUN_PATH_MAX {
        return Err(ServerError::PathTooLong { len });
    }
    let deadline = tokio::time::Instant::now() + grace;
    let lock = loop {
        match take_lock(path) {
            Err(ServerError::AlreadyRunning) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(TAKEOVER_RETRY).await;
            }
            taken => break taken?,
        }
    };
    loop {
        match clear_stale(path).await {
            Err(ServerError::AlreadyRunning) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(TAKEOVER_RETRY).await;
            }
            cleared => break cleared?,
        }
    }
    let listener = match UnixListener::bind(path) {
        Ok(l) => l,
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(ServerError::AlreadyRunning),
        Err(e) => return Err(e.into()),
    };
    let socket_file = SocketFile {
        path: path.to_path_buf(),
        _lock: lock,
    };
    fs::set_permissions(path, Permissions::from_mode(0o600))?;

    let link = ShellLink::default();
    let (inbound_tx, inbound_rx) = mpsc::channel(INBOUND_CAPACITY);
    let task = tokio::spawn(run(listener, socket_file, link.clone(), inbound_tx));
    Ok((link, inbound_rx, task))
}

/// Takes the exclusive, non-blocking `flock` on `core.lock` beside `socket`. The lock lives
/// as long as the returned file; the kernel drops it if the process dies.
fn take_lock(socket: &Path) -> Result<File, ServerError> {
    let dir = match socket.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join(LOCK_FILE))?;
    // SAFETY: `flock` on a descriptor we own for the duration of the call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(file);
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::WouldBlock {
        Err(ServerError::AlreadyRunning)
    } else {
        Err(err.into())
    }
}

/// What is at a socket path.
enum Probe {
    /// Something accepted (or is too busy to refuse): a core is running there.
    Running,
    /// A socket file nobody serves: a dead core's.
    Stale,
    Absent,
}

async fn probe(path: &Path) -> io::Result<Probe> {
    match timeout(PROBE_TIMEOUT, UnixStream::connect(path)).await {
        Ok(Ok(_)) | Err(_) => Ok(Probe::Running),
        Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionRefused => Ok(Probe::Stale),
        Ok(Err(e)) if e.kind() == io::ErrorKind::NotFound => Ok(Probe::Absent),
        Ok(Err(e)) => Err(e),
    }
}

/// Whether a core answers on `path`. The probe connection says nothing, so the core takes it
/// for a probe and never for a shell.
pub async fn core_running(path: &Path) -> bool {
    matches!(probe(path).await, Ok(Probe::Running))
}

/// Refuses a live core and removes a dead one's socket file. Never removes anything that
/// is not a socket.
async fn clear_stale(path: &Path) -> Result<(), ServerError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {}
        Ok(_) => return Err(ServerError::NotASocket(path.to_path_buf())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    match probe(path).await? {
        Probe::Running => Err(ServerError::AlreadyRunning),
        Probe::Stale => {
            tracing::info!(path = %path.display(), "removing a stale core socket");
            match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            }
        }
        Probe::Absent => Ok(()),
    }
}

/// Removes the socket file when the server goes away, however it goes, then (as a field,
/// dropped after this runs) releases the lock, so the next core never sees a half-gone state.
struct SocketFile {
    path: PathBuf,
    _lock: File,
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// From connection tasks to the server loop.
enum Ctl {
    /// A shell completed the hello exchange.
    Ready(Handshaken),
    /// An agent client completed the hello exchange.
    Agent(Handshaken),
    /// A shell sent something other than a matching hello; it has been closed.
    Refused,
    /// Connection `epoch` ended.
    Closed { epoch: u64 },
    /// Agent client `client` hung up.
    AgentClosed { client: u64 },
}

struct Handshaken {
    read: OwnedReadHalf,
    write: OwnedWriteHalf,
    decoder: FrameDecoder,
}

/// The active shell's tasks; dropping this aborts them, closing the connection.
struct Active {
    epoch: u64,
    tasks: [AbortHandle; 2],
}

impl Drop for Active {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

async fn run(
    listener: UnixListener,
    _socket_file: SocketFile,
    link: ShellLink,
    inbound: mpsc::Sender<Inbound>,
) {
    let (ctl_tx, mut ctl_rx) = mpsc::channel::<Ctl>(16);
    let mut handshakes = JoinSet::new();
    let mut active: Option<Active> = None;
    let mut epoch = 0u64;
    let mut agents: HashMap<u64, Active> = HashMap::new();
    let mut next_client = 0u64;

    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    handshakes.spawn(handshake(stream, ctl_tx.clone()));
                }
                Err(e) => {
                    tracing::warn!("accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
            Some(_) = handshakes.join_next(), if !handshakes.is_empty() => {}
            Some(ctl) = ctl_rx.recv() => match ctl {
                Ctl::Ready(conn) => {
                    // Close the old shell first so nothing more is read from it.
                    drop(active.take());
                    epoch += 1;
                    let (out_tx, out_rx) = mpsc::channel(OUTBOUND_CAPACITY);
                    let report = link.attach(out_tx);
                    if inbound.send(Inbound::Connected).await.is_err() {
                        break;
                    }
                    let closed = Ctl::Closed { epoch };
                    let writer = tokio::spawn(write_loop(conn.write, out_rx, closed, ctl_tx.clone(), report));
                    let reader = tokio::spawn(read_loop(
                        conn.read,
                        conn.decoder,
                        epoch,
                        inbound.clone(),
                        ctl_tx.clone(),
                    ));
                    active = Some(Active {
                        epoch,
                        tasks: [writer.abort_handle(), reader.abort_handle()],
                    });
                }
                Ctl::Agent(conn) => {
                    if agents.len() >= MAX_AGENT_CLIENTS {
                        let why = format!("{MAX_AGENT_CLIENTS} agents are connected already");
                        tracing::warn!("refusing an agent client: {why}");
                        tokio::spawn(refuse_agent(conn.write, why));
                        continue;
                    }
                    next_client += 1;
                    let client = next_client;
                    let (out_tx, out_rx) = mpsc::channel(OUTBOUND_CAPACITY);
                    let _ = out_tx.try_send(AgentUpdate::Ready { client, supports_show: true });
                    link.attach_agent(client, out_tx);
                    let closed = Ctl::AgentClosed { client };
                    let writer = tokio::spawn(write_loop(conn.write, out_rx, closed, ctl_tx.clone(), |_, _| {}));
                    let reader = tokio::spawn(agent_read_loop(
                        conn.read,
                        conn.decoder,
                        client,
                        inbound.clone(),
                        ctl_tx.clone(),
                    ));
                    tracing::info!(client, "agent client connected");
                    agents.insert(client, Active {
                        epoch: client,
                        tasks: [writer.abort_handle(), reader.abort_handle()],
                    });
                }
                Ctl::AgentClosed { client } => {
                    if agents.remove(&client).is_some() {
                        link.detach_agent(client);
                        tracing::info!(client, "agent client left");
                    }
                }
                Ctl::Refused => {
                    // Only news when no other shell is connected.
                    if active.is_none() && inbound.send(Inbound::Disconnected).await.is_err() {
                        break;
                    }
                }
                Ctl::Closed { epoch: closed } => {
                    if active.as_ref().is_some_and(|a| a.epoch == closed) {
                        active = None;
                        link.detach();
                        if inbound.send(Inbound::Disconnected).await.is_err() {
                            break;
                        }
                    }
                }
            },
            _ = inbound.closed() => break,
        }
    }
    link.detach();
    for (client, _) in agents.drain() {
        link.detach_agent(client);
    }
}

/// Sends the core's hello and waits for the shell's.
async fn handshake(stream: UnixStream, ctl: mpsc::Sender<Ctl>) {
    let outcome = timeout(HANDSHAKE_TIMEOUT, async {
        let (mut read, mut write) = stream.into_split();
        let hello = CoreMsg::Hello {
            protocol: PROTOCOL_VERSION,
            core_version: env!("CARGO_PKG_VERSION").into(),
        };
        write.write_all(&encode_msg(&hello)).await.ok()?;
        let mut decoder = FrameDecoder::default();
        let mut buf = vec![0u8; READ_BUF];
        loop {
            match decoder.next_frame() {
                Ok(Some(first)) => return Some((first_hello(first), read, write, decoder)),
                Ok(None) => {}
                Err(e) => return Some((Err(Refusal::Shell(e.to_string())), read, write, decoder)),
            }
            match read.read(&mut buf).await {
                Ok(0) | Err(_) => return None,
                Ok(n) => decoder.push(&buf[..n]),
            }
        }
    })
    .await;

    let msg = match outcome {
        Ok(Some((Ok(role), read, write, decoder))) => {
            let conn = Handshaken {
                read,
                write,
                decoder,
            };
            match role {
                Role::Shell => Ctl::Ready(conn),
                Role::Agent => Ctl::Agent(conn),
            }
        }
        Ok(Some((Err(Refusal::Agent(why)), _, write, _))) => {
            tracing::warn!("refusing an agent client: {why}");
            refuse_agent(write, why).await;
            return;
        }
        Ok(Some((Err(Refusal::Shell(why)), ..))) => {
            tracing::warn!("refusing a shell: {why}");
            Ctl::Refused
        }
        // Closed or silent before saying anything: a probe, not a shell.
        Ok(None) | Err(_) => return,
    };
    let _ = ctl.send(msg).await;
}

/// Who said hello.
enum Role {
    Shell,
    Agent,
}

/// Why a first message was refused, and whom to tell.
enum Refusal {
    Shell(String),
    Agent(String),
}

/// The role when the first frame is a `hello` with our protocol version. An agent's hello
/// carries a role, so it never parses as a shell's (and the other way round).
fn first_hello(frame: Frame) -> Result<Role, Refusal> {
    let Frame::Json(bytes) = frame else {
        return Err(Refusal::Shell("audio before hello".into()));
    };
    if let Ok(AgentMsg::Hello {
        protocol,
        role: ClientRole::Agent,
        client,
    }) = decode_json::<AgentMsg>(&bytes)
    {
        return if protocol == PROTOCOL_VERSION {
            tracing::info!(%client, "agent client said hello");
            Ok(Role::Agent)
        } else {
            Err(Refusal::Agent(format!(
                "agent {client} speaks protocol {protocol}, core speaks {PROTOCOL_VERSION}"
            )))
        };
    }
    match decode_json::<ShellMsg>(&bytes) {
        Ok(ShellMsg::Hello {
            protocol,
            app_version,
        }) => {
            if protocol == PROTOCOL_VERSION {
                tracing::info!(%app_version, "shell connected");
                Ok(Role::Shell)
            } else {
                Err(Refusal::Shell(format!(
                    "shell {app_version} speaks protocol {protocol}, core speaks {PROTOCOL_VERSION}"
                )))
            }
        }
        Ok(_) => Err(Refusal::Shell("first message was not hello".into())),
        Err(e) => Err(Refusal::Shell(e.to_string())),
    }
}

/// Tells an agent client why it was not taken, and hangs up.
async fn refuse_agent(mut write: OwnedWriteHalf, reason: String) {
    let _ = write
        .write_all(&encode_msg(&AgentUpdate::Refused { reason }))
        .await;
    let _ = write.shutdown().await;
}

/// Reads an agent client's messages. Audio and repeated hellos are dropped: an agent may only
/// submit tasks, stop and ask for the status.
async fn agent_read_loop(
    mut read: OwnedReadHalf,
    mut decoder: FrameDecoder,
    client: u64,
    inbound: mpsc::Sender<Inbound>,
    ctl: mpsc::Sender<Ctl>,
) {
    let mut buf = vec![0u8; READ_BUF];
    'conn: loop {
        loop {
            let msg = match decoder.next_frame() {
                Ok(Some(Frame::Json(bytes))) => match decode_json::<AgentMsg>(&bytes) {
                    Ok(AgentMsg::Hello { .. }) => continue,
                    Ok(msg) => msg,
                    Err(e) => {
                        tracing::warn!(client, "skipping an agent message: {e}");
                        continue;
                    }
                },
                Ok(Some(Frame::Audio(_))) => {
                    tracing::debug!(client, "dropping audio from an agent client");
                    continue;
                }
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!(client, "agent stream out of sync, closing: {e}");
                    break 'conn;
                }
            };
            if inbound.send(Inbound::Agent { client, msg }).await.is_err() {
                break 'conn;
            }
        }
        match read.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => decoder.push(&buf[..n]),
        }
    }
    let _ = ctl.send(Ctl::AgentClosed { client }).await;
}

async fn read_loop(
    mut read: OwnedReadHalf,
    mut decoder: FrameDecoder,
    epoch: u64,
    inbound: mpsc::Sender<Inbound>,
    ctl: mpsc::Sender<Ctl>,
) {
    let mut buf = vec![0u8; READ_BUF];
    'conn: loop {
        loop {
            let event = match decoder.next_frame() {
                Ok(Some(Frame::Json(bytes))) => match decode_json::<ShellMsg>(&bytes) {
                    Ok(msg) => Inbound::Msg(msg),
                    Err(e) => {
                        tracing::warn!(
                            "skipping a shell message the core does not understand: {e}"
                        );
                        continue;
                    }
                },
                Ok(Some(Frame::Audio(chunk))) => Inbound::Audio(chunk),
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!("shell stream out of sync, closing: {e}");
                    break 'conn;
                }
            };
            if inbound.send(event).await.is_err() {
                break 'conn;
            }
        }
        match read.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => decoder.push(&buf[..n]),
        }
    }
    let _ = ctl.send(Ctl::Closed { epoch }).await;
}

/// Writes a connection's queue. `closed` goes to the server loop if a write fails.
async fn write_loop<M: Serialize>(
    mut write: OwnedWriteHalf,
    mut out: mpsc::Receiver<M>,
    closed: Ctl,
    ctl: mpsc::Sender<Ctl>,
    report: impl Fn(&M, bool),
) {
    while let Some(msg) = out.recv().await {
        let json = serde_json::to_vec(&msg).expect("protocol messages always serialize");
        let bytes = match frame::try_encode(&Frame::Json(json)) {
            Ok(b) => b,
            Err(e) => {
                report(&msg, false);
                tracing::warn!("dropping a message for the shell: {e}");
                continue;
            }
        };
        if write.write_all(&bytes).await.is_err() {
            out.close();
            report(&msg, false);
            let _ = ctl.send(closed).await;
            return;
        }
        report(&msg, true);
    }
    // The link moved on (detached or replaced): finish our side.
    let _ = write.shutdown().await;
}
