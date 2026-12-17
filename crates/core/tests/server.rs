//! Task 29: the shell socket server, the shell link and the fake shell.
//!
//! Hermetic: the shell is a real Unix-socket peer inside this process. Sockets live in short
//! `/tmp/ws-XXXX` dirs because `sun_path` holds at most 103 bytes. Every await is bounded.

use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use wingsuit_core::link::{Inbound, ShellLink};
use wingsuit_core::server::{ServerError, core_running, serve, serve_within};
use wingsuit_core::testing::FakeShell;
use wingsuit_pilot::ui::UiOut;
use wingsuit_proto::frame::{AudioChunk, Frame, FrameDecoder};
use wingsuit_proto::messages::{
    AgentMsg, AgentUpdate, BarButton, BarKind, BarState, ClientRole, CoreMsg, MAX_AGENT_CLIENTS,
    PROTOCOL_VERSION, ShellMsg, StatusReport, TaskOverrides, TaskState, decode_json, encode_msg,
};

const T: Duration = Duration::from_secs(3);
const QUIET: Duration = Duration::from_millis(200);

fn short_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("ws-")
        .tempdir_in("/tmp")
        .unwrap()
}

fn sock(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("core.sock")
}

fn core_hello() -> CoreMsg {
    CoreMsg::Hello {
        protocol: PROTOCOL_VERSION,
        core_version: env!("CARGO_PKG_VERSION").into(),
    }
}

fn speak(text: &str) -> CoreMsg {
    CoreMsg::Speak { text: text.into() }
}

fn not_hello(m: &CoreMsg) -> bool {
    !matches!(m, CoreMsg::Hello { .. })
}

async fn next(rx: &mut mpsc::Receiver<Inbound>) -> Inbound {
    timeout(T, rx.recv())
        .await
        .expect("timed out waiting for an inbound event")
        .expect("inbound channel closed")
}

async fn assert_quiet(rx: &mut mpsc::Receiver<Inbound>) {
    if let Ok(ev) = timeout(QUIET, rx.recv()).await {
        panic!("expected no inbound event, got {ev:?}");
    }
}

async fn connect(path: &Path) -> FakeShell {
    timeout(T, FakeShell::connect(path))
        .await
        .expect("connect timed out")
        .expect("connect failed")
}

/// A fake shell that has finished the hello exchange.
async fn connected_shell(path: &Path, rx: &mut mpsc::Receiver<Inbound>) -> FakeShell {
    let mut shell = connect(path).await;
    timeout(T, shell.hello()).await.unwrap().unwrap();
    assert_eq!(next(rx).await, Inbound::Connected);
    shell
}

#[tokio::test]
async fn hello_exchange() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();
    assert!(!link.is_connected());

    let mut shell = connect(&path).await;
    assert_eq!(shell.recv_timeout(T).await, Some(core_hello()));

    // Not connected until the shell says hello back.
    assert_quiet(&mut rx).await;
    assert!(!link.is_connected());

    shell.hello().await.unwrap();
    assert_eq!(next(&mut rx).await, Inbound::Connected);
    assert!(link.is_connected());
    // The shell's hello is the handshake, not a message for the pilot.
    assert_quiet(&mut rx).await;
}

#[tokio::test]
async fn json_and_audio_frames_both_ways() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();
    let mut shell = connected_shell(&path, &mut rx).await;

    // Shell -> core: JSON and audio, in order.
    let partial = ShellMsg::TranscriptPartial {
        utterance: 1,
        text: "open the q4 sheet".into(),
        t_ns: 42,
    };
    let chunk = AudioChunk {
        t_ns: 7,
        samples: (0..512).map(|i| i as i16 - 256).collect(),
    };
    shell.send(partial.clone()).await.unwrap();
    shell.send_audio(chunk.clone()).await.unwrap();
    shell
        .send(ShellMsg::UiConsent { cloud: false })
        .await
        .unwrap();
    assert_eq!(next(&mut rx).await, Inbound::Msg(partial));
    assert_eq!(next(&mut rx).await, Inbound::Audio(chunk));
    assert_eq!(
        next(&mut rx).await,
        Inbound::Msg(ShellMsg::UiConsent { cloud: false })
    );

    // Core -> shell, through the link and through the `UiOut` trait.
    let bar = CoreMsg::Bar(BarState {
        kind: BarKind::Listening,
        text: "Listening".into(),
        detail: None,
        agents: vec![],
        button: Some(BarButton::Stop),
        countdown_ms: None,
        borrow_id: None,
        feedback: None,
    });
    link.send(bar.clone());
    link.send(CoreMsg::SttFinalize {
        utterance: 1,
        through_ns: 9,
    });
    let ui: &dyn UiOut = &link;
    ui.send(speak("Done"));

    assert_eq!(shell.recv_until(not_hello, T).await, Some(bar.clone()));
    assert_eq!(
        shell.recv_timeout(T).await,
        Some(CoreMsg::SttFinalize {
            utterance: 1,
            through_ns: 9,
        })
    );
    assert_eq!(shell.recv_timeout(T).await, Some(speak("Done")));
    assert_eq!(
        shell.received(),
        vec![
            core_hello(),
            bar,
            CoreMsg::SttFinalize {
                utterance: 1,
                through_ns: 9,
            },
            speak("Done")
        ]
    );
}

#[tokio::test]
async fn protocol_mismatch_disconnects() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();

    let mut shell = connect(&path).await;
    shell
        .send(ShellMsg::Hello {
            protocol: PROTOCOL_VERSION + 1,
            app_version: "from the future".into(),
        })
        .await
        .unwrap();
    assert_eq!(next(&mut rx).await, Inbound::Disconnected);
    assert!(shell.wait_closed(T).await, "core closes the connection");
    assert!(!link.is_connected());
    assert_eq!(shell.received(), vec![core_hello()]);

    // A shell that speaks the right protocol still gets in.
    let mut good = connected_shell(&path, &mut rx).await;
    link.send(speak("hi"));
    assert_eq!(good.recv_until(not_hello, T).await, Some(speak("hi")));
}

#[tokio::test]
async fn first_message_must_be_hello() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();

    let mut shell = connect(&path).await;
    shell
        .send(ShellMsg::UiConsent { cloud: true })
        .await
        .unwrap();
    assert_eq!(next(&mut rx).await, Inbound::Disconnected);
    assert!(shell.wait_closed(T).await);
    assert!(!link.is_connected());
}

#[tokio::test]
async fn second_core_refused() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();
    let mut shell = connected_shell(&path, &mut rx).await;

    let err = serve_within(&path, Duration::ZERO)
        .await
        .expect_err("a second core is refused");
    assert!(matches!(err, ServerError::AlreadyRunning), "{err:?}");

    // The second core's probe neither replaced nor disconnected the first core's shell.
    assert_quiet(&mut rx).await;
    assert!(link.is_connected());
    link.send(speak("still here"));
    assert_eq!(
        shell.recv_until(not_hello, T).await,
        Some(speak("still here"))
    );
    assert!(path.exists());
}

#[tokio::test]
async fn stale_socket_replaced() {
    let dir = short_dir();
    let path = sock(&dir);
    // A socket file left behind by a core that died.
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    assert!(path.exists());

    let (link, mut rx, _server) = serve(&path).await.unwrap();
    let mut shell = connected_shell(&path, &mut rx).await;
    link.send(speak("fresh"));
    assert_eq!(shell.recv_until(not_hello, T).await, Some(speak("fresh")));
}

#[tokio::test]
async fn non_socket_file_is_left_alone() {
    let dir = short_dir();
    let path = sock(&dir);
    std::fs::write(&path, "not a socket").unwrap();

    let err = serve(&path).await.expect_err("a regular file is refused");
    assert!(matches!(err, ServerError::NotASocket(_)), "{err:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not a socket");
}

#[tokio::test]
async fn socket_mode_0600() {
    let dir = short_dir();
    let path = sock(&dir);
    let (_link, _rx, _server) = serve(&path).await.unwrap();
    let meta = std::fs::symlink_metadata(&path).unwrap();
    assert!(meta.file_type().is_socket());
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
}

#[tokio::test]
async fn long_socket_path_rejected() {
    let dir = short_dir();
    let prefix = dir.path().as_os_str().len() + 1;
    let path_of_len = |len: usize| dir.path().join("s".repeat(len - prefix));

    for len in [104, 200] {
        let long = path_of_len(len);
        assert_eq!(long.as_os_str().len(), len);
        let err = serve(&long).await.expect_err("too long for sun_path");
        assert!(
            matches!(err, ServerError::PathTooLong { len: l } if l == len),
            "{err:?}"
        );
        assert!(!long.exists());
    }

    // 103 bytes plus the NUL fills sun_path exactly.
    let fits = path_of_len(103);
    let (_link, mut rx, _server) = serve(&fits).await.expect("103 bytes fit");
    let _shell = connected_shell(&fits, &mut rx).await;
}

#[tokio::test]
async fn link_drops_when_disconnected_without_blocking() {
    // A link no server ever attached drops everything.
    let lonely = ShellLink::default();
    assert!(!lonely.is_connected());
    lonely.send(speak("nobody"));

    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();

    let started = Instant::now();
    for i in 0..10_000 {
        link.send(CoreMsg::OverlayClear { id: Some(i) });
    }
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "send blocked: {:?}",
        started.elapsed()
    );

    // A shell that connects later gets none of them.
    let mut shell = connected_shell(&path, &mut rx).await;
    assert_eq!(shell.recv_timeout(T).await, Some(core_hello()));
    assert_eq!(shell.recv_timeout(QUIET).await, None);

    // When the shell goes away, the link drops again.
    drop(shell);
    assert_eq!(next(&mut rx).await, Inbound::Disconnected);
    assert!(!link.is_connected());
    let started = Instant::now();
    for i in 0..10_000 {
        link.send(CoreMsg::OverlayClear { id: Some(i) });
    }
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn link_drops_when_full_without_blocking() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();

    // A raw shell that says hello and then stops reading.
    let mut raw = timeout(T, UnixStream::connect(&path))
        .await
        .unwrap()
        .unwrap();
    raw.write_all(&encode_msg(&ShellMsg::Hello {
        protocol: PROTOCOL_VERSION,
        app_version: "raw".into(),
    }))
    .await
    .unwrap();
    assert_eq!(next(&mut rx).await, Inbound::Connected);
    let before = link.review_epoch().expect("fresh connection");

    // ~20 MB: far more than the socket buffer plus 256 queued messages.
    let text = "x".repeat(1000);
    let sent = 20_000;
    let started = Instant::now();
    for _ in 0..sent {
        link.send(speak(&text));
    }
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "send blocked: {:?}",
        started.elapsed()
    );
    assert!(link.is_connected(), "dropping is not disconnecting");
    assert_ne!(link.review_epoch(), Some(before));

    // Now read what made it through: some, but far from all.
    let mut decoder = FrameDecoder::default();
    let mut buf = vec![0u8; 64 * 1024];
    let mut frames = 0usize;
    loop {
        match timeout(Duration::from_millis(300), raw.read(&mut buf)).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Ok(n)) => decoder.push(&buf[..n]),
            Ok(Err(e)) => panic!("read failed: {e}"),
        }
        while let Some(frame) = decoder.next_frame().unwrap() {
            assert!(matches!(frame, Frame::Json(_)));
            frames += 1;
        }
    }
    // The core's hello is one of the frames.
    assert!(frames > 1, "nothing arrived");
    assert!(frames < sent, "{frames} frames: nothing was dropped");
    assert!(link.review_epoch().is_some_and(|now| now > before));
}

#[tokio::test]
async fn a_review_delayed_before_the_socket_write_cannot_be_used_after_delivery() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();
    let mut shell = connected_shell(&path, &mut rx).await;
    let before = link.review_epoch().unwrap();
    let confirm = CoreMsg::Bar(wingsuit_pilot::ui::bar_confirm("A", "Saving in 3 s", 3000));

    // Hold this runtime's writer off the CPU until the virtual clock has advanced.
    // Don't let paused time affect handshakes or the bounded peer read.
    tokio::time::pause();
    link.send(confirm.clone());
    assert_eq!(link.review_epoch(), None);
    tokio::time::advance(Duration::from_millis(150)).await;
    tokio::time::resume();
    assert_eq!(shell.recv_until(not_hello, T).await, Some(confirm));
    assert!(link.review_epoch().is_some_and(|fresh| fresh > before));
}

#[tokio::test]
async fn oversized_review_invalidates_the_epoch_and_the_next_review_can_recover() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();
    let mut shell = connected_shell(&path, &mut rx).await;
    let before = link.review_epoch().unwrap();
    let confirm = |title: &str| CoreMsg::Bar(wingsuit_pilot::ui::bar_confirm("A", title, 3000));
    link.send(confirm(&"x".repeat(wingsuit_proto::frame::MAX_FRAME)));
    let marker = speak("after the rejected frame");
    link.send(marker.clone());
    assert_eq!(shell.recv_until(not_hello, T).await, Some(marker));
    let fresh = link.review_epoch().unwrap();
    assert!(
        fresh > before,
        "a rejected confirmation must invalidate its review"
    );
    let next = confirm("Saving a new file in 3 s");
    link.send(next.clone());
    assert_eq!(shell.recv_until(not_hello, T).await, Some(next));
    assert_eq!(link.review_epoch(), Some(fresh));
}

#[tokio::test]
async fn new_shell_replaces_old() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();

    let mut old = connected_shell(&path, &mut rx).await;
    let before = link.review_epoch().unwrap();
    let mut new = connected_shell(&path, &mut rx).await;
    assert!(link.review_epoch().is_some_and(|now| now > before));
    assert!(old.wait_closed(T).await, "the old shell is closed");
    // A shell is still connected, so no Disconnected.
    assert_quiet(&mut rx).await;
    assert!(link.is_connected());

    link.send(speak("to the new one"));
    assert_eq!(
        new.recv_until(not_hello, T).await,
        Some(speak("to the new one"))
    );
    new.send(ShellMsg::UiConsent { cloud: false })
        .await
        .unwrap();
    assert_eq!(
        next(&mut rx).await,
        Inbound::Msg(ShellMsg::UiConsent { cloud: false })
    );
}

#[tokio::test]
async fn shell_hangup_emits_disconnected() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();
    assert_eq!(link.review_epoch(), None);
    let shell = connected_shell(&path, &mut rx).await;
    assert!(link.is_connected());
    assert!(link.review_epoch().is_some());
    drop(shell);
    assert_eq!(next(&mut rx).await, Inbound::Disconnected);
    assert!(!link.is_connected());
    assert_eq!(link.review_epoch(), None);
}

#[tokio::test]
async fn dropping_inbound_stops_server_and_removes_socket() {
    let dir = short_dir();
    let path = sock(&dir);
    let (_link, rx, server) = serve(&path).await.unwrap();
    assert!(path.exists());
    drop(rx);
    timeout(T, server)
        .await
        .expect("server did not stop")
        .unwrap();
    assert!(!path.exists());
}

// ---- Hardening: the core.lock flock ----

/// Takes the lock the way a running core would, from outside the server.
fn hold_lock(dir: &tempfile::TempDir) -> std::fs::File {
    use std::os::unix::io::AsRawFd;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.path().join("core.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    f
}

#[tokio::test]
async fn held_lock_refuses_without_touching_the_socket() {
    let dir = short_dir();
    let path = sock(&dir);
    // A stale socket that the old probe-then-remove code would have deleted.
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    let _lock = hold_lock(&dir);

    let start = Instant::now();
    let err = serve_within(&path, Duration::from_millis(300))
        .await
        .expect_err("lock is held elsewhere");
    assert!(matches!(err, ServerError::AlreadyRunning), "{err:?}");
    assert!(
        start.elapsed() >= Duration::from_millis(300),
        "it waited out the grace before giving up"
    );
    assert!(
        std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_socket()
    );
}

/// An app relaunch: the old copy's core still holds the lock while it shuts down. The new core
/// waits for it within the grace instead of giving up (and exiting 3) at once.
#[tokio::test]
async fn a_lock_freed_within_the_grace_is_taken() {
    let dir = short_dir();
    let path = sock(&dir);
    let lock = hold_lock(&dir);
    let start = Instant::now();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        drop(lock);
    });
    let (_link, _rx, _task) = serve_within(&path, Duration::from_secs(3))
        .await
        .expect("the old core let go within the grace");
    assert!(start.elapsed() >= Duration::from_millis(400));
}

#[tokio::test]
async fn lock_is_released_when_the_server_stops() {
    let dir = short_dir();
    let path = sock(&dir);
    let (_link, rx, task) = serve(&path).await.unwrap();
    drop(rx);
    timeout(T, task).await.expect("server stops").unwrap();
    assert!(!path.exists());
    let (_link, _rx, _task) = serve(&path).await.expect("the lock was released");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_servers_exactly_one_binds() {
    for round in 0..20 {
        let dir = short_dir();
        let path = sock(&dir);
        // Both race over the same stale socket.
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        let a = tokio::spawn({
            let p = path.clone();
            async move { serve_within(&p, Duration::ZERO).await }
        });
        let b = tokio::spawn({
            let p = path.clone();
            async move { serve_within(&p, Duration::ZERO).await }
        });
        let (a, b) = (
            timeout(T, a).await.unwrap().unwrap(),
            timeout(T, b).await.unwrap().unwrap(),
        );
        let (winner, loser) = match (a, b) {
            (Ok(w), Err(e)) | (Err(e), Ok(w)) => (w, e),
            (Ok(_), Ok(_)) => panic!("round {round}: both servers bound the same socket"),
            (Err(a), Err(b)) => panic!("round {round}: neither bound: {a:?} / {b:?}"),
        };
        assert!(matches!(loser, ServerError::AlreadyRunning), "{loser:?}");
        // The loser did not remove the winner's socket: a shell can still connect.
        assert!(
            std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_socket()
        );
        let (_link, mut rx, _task) = winner;
        let _shell = connected_shell(&path, &mut rx).await;
    }
}

// ---------------------------------------------------------------- agent clients

/// A raw agent client: it sees every frame the core sends it.
struct RawAgent {
    stream: UnixStream,
    decoder: FrameDecoder,
}

impl RawAgent {
    async fn connect(path: &Path) -> Self {
        let stream = timeout(T, UnixStream::connect(path))
            .await
            .unwrap()
            .unwrap();
        let mut agent = Self {
            stream,
            decoder: FrameDecoder::default(),
        };
        let hello = agent.frame(T).await.expect("the core says hello first");
        let Frame::Json(bytes) = hello else {
            panic!("audio before hello")
        };
        assert_eq!(decode_json::<CoreMsg>(&bytes).unwrap(), core_hello());
        agent
    }

    async fn send(&mut self, msg: &AgentMsg) {
        self.stream.write_all(&encode_msg(msg)).await.unwrap();
    }

    async fn hello(&mut self, protocol: u32) {
        self.send(&AgentMsg::Hello {
            protocol,
            role: ClientRole::Agent,
            client: "test-agent".into(),
        })
        .await;
    }

    /// The next frame, or `None` on timeout or close.
    async fn frame(&mut self, d: Duration) -> Option<Frame> {
        let deadline = tokio::time::Instant::now() + d;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if let Some(f) = self.decoder.next_frame().unwrap() {
                return Some(f);
            }
            match tokio::time::timeout_at(deadline, self.stream.read(&mut buf)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return None,
                Ok(Ok(n)) => self.decoder.push(&buf[..n]),
            }
        }
    }

    async fn update(&mut self, d: Duration) -> Option<AgentUpdate> {
        match self.frame(d).await? {
            Frame::Json(bytes) => Some(
                decode_json::<AgentUpdate>(&bytes)
                    .unwrap_or_else(|e| panic!("not an agent update ({e}): {bytes:?}")),
            ),
            Frame::Audio(_) => panic!("an agent never gets audio"),
        }
    }

    /// Says hello and returns the client number the core gave it.
    async fn join(path: &Path) -> (Self, u64) {
        let mut agent = Self::connect(path).await;
        agent.hello(PROTOCOL_VERSION).await;
        match agent.update(T).await {
            Some(AgentUpdate::Ready {
                client,
                supports_show: true,
            }) => (agent, client),
            other => panic!("expected ready, got {other:?}"),
        }
    }

    /// True once the core closed the connection (within `d`).
    async fn closed(&mut self, d: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + d;
        let mut buf = vec![0u8; 1024];
        loop {
            match tokio::time::timeout_at(deadline, self.stream.read(&mut buf)).await {
                Ok(Ok(0)) | Ok(Err(_)) => return true,
                Ok(Ok(_)) => {}
                Err(_) => return false,
            }
        }
    }
}

/// An agent joins beside the shell: it never replaces the shell's link, never hears the
/// shell's messages, and what it says reaches the core tagged with its number.
#[tokio::test]
async fn an_agent_client_joins_beside_the_shell() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();
    let mut shell = connected_shell(&path, &mut rx).await;

    let (mut agent, client) = RawAgent::join(&path).await;
    // The shell is still the one the link sends to: no Connected for an agent.
    assert_quiet(&mut rx).await;
    assert!(link.is_connected());
    link.send(speak("still the shell's"));
    assert_eq!(
        shell.recv_until(not_hello, T).await,
        Some(speak("still the shell's"))
    );
    link.send(CoreMsg::Bar(BarState {
        kind: BarKind::Acting,
        text: "Clicking Reply".into(),
        detail: None,
        agents: Vec::new(),
        button: Some(BarButton::Stop),
        countdown_ms: None,
        borrow_id: None,
        feedback: None,
    }));
    assert!(
        shell
            .recv_until(|m| matches!(m, CoreMsg::Bar(_)), T)
            .await
            .is_some()
    );
    assert!(
        agent.frame(QUIET).await.is_none(),
        "an agent never hears the bar or the overlay"
    );

    // Agent -> core, tagged with its number. Audio from an agent is dropped.
    let submit = AgentMsg::TaskSubmit {
        task: "t1".into(),
        text: "click reply".into(),
        overrides: TaskOverrides {
            dry_run: Some(true),
            ..Default::default()
        },
        t_ns: 5,
    };
    agent
        .stream
        .write_all(&wingsuit_proto::frame::encode(&Frame::Audio(AudioChunk {
            t_ns: 1,
            samples: vec![0; 512],
        })))
        .await
        .unwrap();
    agent.send(&submit).await;
    assert_eq!(
        next(&mut rx).await,
        Inbound::Agent {
            client,
            msg: submit
        }
    );

    // Core -> this agent only.
    let update = AgentUpdate::TaskUpdate {
        task: "t1".into(),
        state: TaskState::Running,
        outcomes: Vec::new(),
        agents: Vec::new(),
    };
    assert!(link.send_agent(client, update.clone()));
    assert_eq!(agent.update(T).await, Some(update));
    assert!(!link.send_agent(
        client + 100,
        AgentUpdate::Ready {
            client: 0,
            supports_show: true
        }
    ));
    assert_eq!(
        shell.recv_timeout(QUIET).await,
        None,
        "the shell never hears agent updates"
    );

    // The agent hanging up is not the shell hanging up.
    drop(agent);
    assert_quiet(&mut rx).await;
    assert!(link.is_connected());
}

/// At most four agents at once; a fifth is refused and closed, and a place frees up when one
/// leaves.
#[tokio::test]
async fn at_most_four_agent_clients() {
    let dir = short_dir();
    let path = sock(&dir);
    let (_link, _rx, _server) = serve(&path).await.unwrap();
    assert_eq!(MAX_AGENT_CLIENTS, 4);
    let mut agents = Vec::new();
    let mut clients = std::collections::BTreeSet::new();
    for _ in 0..MAX_AGENT_CLIENTS {
        let (agent, client) = RawAgent::join(&path).await;
        assert!(clients.insert(client), "client numbers are distinct");
        agents.push(agent);
    }
    let mut fifth = RawAgent::connect(&path).await;
    fifth.hello(PROTOCOL_VERSION).await;
    match fifth.update(T).await {
        Some(AgentUpdate::Refused { reason }) => assert!(reason.contains('4'), "{reason}"),
        other => panic!("expected refused, got {other:?}"),
    }
    assert!(fifth.closed(T).await);

    drop(agents.pop());
    // The server notices the hang-up; then there is room again.
    let deadline = Instant::now() + T;
    loop {
        let mut again = RawAgent::connect(&path).await;
        again.hello(PROTOCOL_VERSION).await;
        match again.update(T).await {
            Some(AgentUpdate::Ready { .. }) => break,
            Some(AgentUpdate::Refused { .. }) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => panic!("expected ready, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn an_agent_with_another_protocol_is_refused() {
    let dir = short_dir();
    let path = sock(&dir);
    let (link, mut rx, _server) = serve(&path).await.unwrap();
    let mut agent = RawAgent::connect(&path).await;
    agent.hello(PROTOCOL_VERSION + 1).await;
    match agent.update(T).await {
        Some(AgentUpdate::Refused { reason }) => assert!(reason.contains("protocol"), "{reason}"),
        other => panic!("expected refused, got {other:?}"),
    }
    assert!(agent.closed(T).await);
    // Not news for the core: no shell came or went.
    assert_quiet(&mut rx).await;
    assert!(!link.is_connected());
}

/// The probe `wingsuit mcp` uses: a serving core answers; no socket, or a dead core's socket,
/// does not.
#[tokio::test]
async fn core_running_answers_only_for_a_live_core() {
    let dir = short_dir();
    let path = sock(&dir);
    assert!(!core_running(&path).await, "no socket");
    let (_link, rx, server) = serve(&path).await.unwrap();
    assert!(core_running(&path).await);
    // A dead core's socket file stays behind when the process dies; a stale file refuses.
    drop(rx);
    let _ = timeout(T, server).await;
    let stale = std::os::unix::net::UnixListener::bind(&path).unwrap();
    drop(stale);
    assert!(!core_running(&path).await, "a stale socket");
    let _ = StatusReport::default();
}
