//! Test helpers: a fake Swift shell that talks to the core over the real socket.

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout_at};
use wingsuit_pilot::web::{Browser, OpenMode, Opener};
use wingsuit_proto::frame::{self, AudioChunk, Frame, FrameDecoder};
use wingsuit_proto::messages::{CoreMsg, PROTOCOL_VERSION, ShellMsg, decode_json};

/// A shell peer on the core's Unix socket, inside the test process. It reads in the
/// background: every `CoreMsg` lands in [`received`](Self::received) and in a queue that
/// the `recv_*` methods take from.
pub struct FakeShell {
    write: OwnedWriteHalf,
    queue: mpsc::UnboundedReceiver<CoreMsg>,
    history: Arc<Mutex<Vec<CoreMsg>>>,
    reader: JoinHandle<()>,
}

impl FakeShell {
    /// Connects to the core at `path`. The core's `hello` arrives as the first message.
    pub async fn connect(path: impl AsRef<Path>) -> io::Result<Self> {
        let stream = UnixStream::connect(path).await?;
        let (mut read, write) = stream.into_split();
        let (tx, queue) = mpsc::unbounded_channel();
        let history = Arc::new(Mutex::new(Vec::new()));
        let seen = history.clone();
        let reader = tokio::spawn(async move {
            let mut decoder = FrameDecoder::default();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match read.read(&mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => decoder.push(&buf[..n]),
                }
                loop {
                    match decoder.next_frame() {
                        Ok(Some(Frame::Json(bytes))) => match decode_json::<CoreMsg>(&bytes) {
                            Ok(msg) => {
                                seen.lock().unwrap().push(msg.clone());
                                let _ = tx.send(msg);
                            }
                            Err(e) => eprintln!("fake shell: bad message from core: {e}"),
                        },
                        Ok(Some(Frame::Audio(_))) => eprintln!("fake shell: unexpected audio"),
                        Ok(None) => break,
                        Err(e) => {
                            eprintln!("fake shell: stream out of sync: {e}");
                            return;
                        }
                    }
                }
            }
        });
        Ok(Self {
            write,
            queue,
            history,
            reader,
        })
    }

    /// Answers the core's hello with this build's protocol version.
    pub async fn hello(&mut self) -> io::Result<()> {
        self.send(ShellMsg::Hello {
            protocol: PROTOCOL_VERSION,
            app_version: "fake-shell".into(),
        })
        .await
    }

    pub async fn send(&mut self, msg: ShellMsg) -> io::Result<()> {
        let json = serde_json::to_vec(&msg).expect("protocol messages always serialize");
        self.write_frame(&Frame::Json(json)).await
    }

    pub async fn send_audio(&mut self, chunk: AudioChunk) -> io::Result<()> {
        self.write_frame(&Frame::Audio(chunk)).await
    }

    /// The next message not yet taken, or `None` on timeout or once the core has closed
    /// the connection and everything was taken.
    pub async fn recv_timeout(&mut self, d: Duration) -> Option<CoreMsg> {
        timeout_at(Instant::now() + d, self.queue.recv())
            .await
            .ok()
            .flatten()
    }

    /// Takes messages until one matches `pred` and returns it, or `None` if none does
    /// within `d`.
    pub async fn recv_until(
        &mut self,
        pred: impl Fn(&CoreMsg) -> bool,
        d: Duration,
    ) -> Option<CoreMsg> {
        let deadline = Instant::now() + d;
        loop {
            let msg = timeout_at(deadline, self.queue.recv()).await.ok()??;
            if pred(&msg) {
                return Some(msg);
            }
        }
    }

    /// Every message received so far, taken or not, in order.
    pub fn received(&self) -> Vec<CoreMsg> {
        self.history.lock().unwrap().clone()
    }

    /// True once the core has closed the connection (within `d`). Takes any messages
    /// still queued; they stay in [`received`](Self::received).
    pub async fn wait_closed(&mut self, d: Duration) -> bool {
        let deadline = Instant::now() + d;
        loop {
            match timeout_at(deadline, self.queue.recv()).await {
                Ok(None) => return true,
                Ok(Some(_)) => {}
                Err(_) => return false,
            }
        }
    }

    async fn write_frame(&mut self, f: &Frame) -> io::Result<()> {
        let bytes =
            frame::try_encode(f).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        self.write.write_all(&bytes).await
    }
}

impl Drop for FakeShell {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// Browser presentation requests recorded in memory, without a system opener.
#[derive(Default)]
pub struct FakeBrowser(Mutex<Vec<(String, OpenMode)>>);

impl FakeBrowser {
    pub fn opened(&self) -> Vec<(String, OpenMode)> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Opener for FakeBrowser {
    async fn open(&self, url: &str, _: Option<&Browser>, mode: OpenMode) -> Result<(), String> {
        self.0.lock().unwrap().push((url.into(), mode));
        Ok(())
    }
}
