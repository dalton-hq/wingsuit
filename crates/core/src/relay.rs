//! An agent client of a running core: how `wingsuit mcp` relays through Wingsuit.app.
//!
//! It connects to `core.sock`, answers the core's `hello` with the agent role, and from then on
//! may only submit tasks, stop, and ask for the status. Its tasks run in the app's pilot, so
//! the user's overlay shows them and the user's Stop (and Esc Esc) stops them. When the
//! connection closes, the core cancels whatever this client still had running (only that).
//! Its status shows only its own tasks: never what the user said, or window titles.
//!
//! [`do_text`] is `wingsuit do`: through the app when it runs, otherwise in a headless core of
//! its own, the same rule as `wingsuit mcp`.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::frame::{Frame, FrameDecoder};
use wingsuit_proto::messages::{
    AgentMsg, AgentSummary, AgentUpdate, ClientRole, CoreMsg, DoctorCheckMsg, OutcomeLine,
    PROTOCOL_VERSION, StatusReport, TaskLine, TaskOverrides, TaskState, decode_json, encode_msg,
};

use crate::config::Config;
use crate::runtime::{RunOpts, Runtime};
use crate::{convert, server};

/// How long the core has to say hello and take the client, or to answer a status request.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
const READ_BUF: usize = 64 * 1024;
const AUDIO: &str = "audio frame";

#[derive(Debug, Error)]
pub enum RelayError {
    #[error("core socket: {0}")]
    Io(#[from] io::Error),
    #[error("Wingsuit did not take this agent: {0}")]
    Refused(String),
    #[error("Wingsuit did not answer in time")]
    Timeout,
    #[error("Wingsuit closed the connection")]
    Closed,
    #[error("Wingsuit said something unexpected: {0}")]
    Protocol(String),
}

/// What a relayed task did, as the core reported it.
#[derive(Debug, Clone, PartialEq)]
pub struct RelayReport {
    /// The task's own steps.
    pub outcomes: Vec<OutcomeLine>,
    pub agents: Vec<AgentSummary>,
    /// False when the wait ran out, or the core went away, before the task was done.
    pub finished: bool,
}

/// A submitted task: its id, and its updates from the core. Keep it to wait on the task.
#[derive(Debug, Clone)]
pub struct RelayTicket {
    pub id: String,
    updates: watch::Receiver<Option<Latest>>,
}

/// The latest update of one task.
#[derive(Debug, Clone)]
struct Latest {
    state: TaskState,
    outcomes: Vec<OutcomeLine>,
    agents: Vec<AgentSummary>,
}

#[derive(Default)]
struct Pending {
    tasks: HashMap<String, watch::Sender<Option<Latest>>>,
    statuses: HashMap<u64, oneshot::Sender<StatusReport>>,
    doctors: HashMap<String, oneshot::Sender<Vec<DoctorCheckMsg>>>,
    /// The last [`FINISHED_KEPT`] tasks that finished on this connection, oldest first.
    finished: VecDeque<TaskLine>,
}

/// How many finished tasks a relay remembers for [`Relay::finished`].
pub const FINISHED_KEPT: usize = 32;

/// A connection to a running core, as an agent client.
pub struct Relay {
    client: u64,
    supports_show: bool,
    out: mpsc::UnboundedSender<AgentMsg>,
    pending: Arc<Mutex<Pending>>,
    /// Cancelled once the connection is gone.
    closed: CancellationToken,
    next: AtomicU64,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Relay {
    /// Connects to the core at `path` and joins as an agent client.
    pub async fn connect(path: &Path) -> Result<Relay, RelayError> {
        let stream = UnixStream::connect(path).await?;
        let (mut read, mut write) = stream.into_split();
        let mut decoder = FrameDecoder::default();
        let mut buf = vec![0u8; READ_BUF];
        let (client, supports_show) = timeout(ANSWER_TIMEOUT, async {
            match next_json(&mut read, &mut decoder, &mut buf).await? {
                bytes if matches!(decode_json::<CoreMsg>(&bytes), Ok(CoreMsg::Hello { .. })) => {}
                bytes => {
                    return Err(RelayError::Protocol(
                        String::from_utf8_lossy(&bytes).into_owned(),
                    ));
                }
            }
            let hello = AgentMsg::Hello {
                protocol: PROTOCOL_VERSION,
                role: ClientRole::Agent,
                client: format!("wingsuit-mcp {}", env!("CARGO_PKG_VERSION")),
            };
            write.write_all(&encode_msg(&hello)).await?;
            let bytes = next_json(&mut read, &mut decoder, &mut buf).await?;
            match decode_json::<AgentUpdate>(&bytes) {
                Ok(AgentUpdate::Ready {
                    client,
                    supports_show,
                }) => Ok((client, supports_show)),
                Ok(AgentUpdate::Refused { reason }) => Err(RelayError::Refused(reason)),
                _ => Err(RelayError::Protocol(
                    String::from_utf8_lossy(&bytes).into_owned(),
                )),
            }
        })
        .await
        .map_err(|_| RelayError::Timeout)??;

        let pending = Arc::new(Mutex::new(Pending::default()));
        let closed = CancellationToken::new();
        let (out, out_rx) = mpsc::unbounded_channel();
        let writer = tokio::spawn(write_loop(write, out_rx, closed.clone()));
        let reader = tokio::spawn(read_loop(
            read,
            decoder,
            buf,
            pending.clone(),
            closed.clone(),
        ));
        tracing::info!(client, "relaying through the running Wingsuit core");
        Ok(Relay {
            client,
            supports_show,
            out,
            pending,
            closed,
            next: AtomicU64::new(0),
            reader,
            writer,
        })
    }

    /// The client number the core gave this connection.
    pub fn client(&self) -> u64 {
        self.client
    }

    /// False once the core has closed the connection.
    pub fn is_alive(&self) -> bool {
        !self.closed.is_cancelled()
    }

    /// A fresh task id on this connection.
    pub fn task_id(&self) -> String {
        format!("t{}", self.next.fetch_add(1, Ordering::SeqCst) + 1)
    }

    fn send(&self, msg: AgentMsg) -> Result<(), RelayError> {
        if self.closed.is_cancelled() {
            return Err(RelayError::Closed);
        }
        self.out.send(msg).map_err(|_| RelayError::Closed)
    }

    /// Submits `text` as task `id` with its own settings. Its updates are kept from now on in
    /// the ticket, so none is missed; the core's last one (`done`) ends them.
    pub fn submit_as(
        &self,
        id: &str,
        text: &str,
        overrides: TaskOverrides,
    ) -> Result<RelayTicket, RelayError> {
        if overrides.show && overrides.dry_run != Some(true) && !self.supports_show {
            return Err(RelayError::Refused(
                "The running core doesn't support --show. Update and reopen Wingsuit.app.".into(),
            ));
        }
        let (tx, updates) = watch::channel(None);
        lock(&self.pending).tasks.insert(id.to_string(), tx);
        let sent = self.send(AgentMsg::TaskSubmit {
            task: id.to_string(),
            text: text.to_string(),
            overrides,
            t_ns: now_ns(),
        });
        if let Err(e) = sent {
            lock(&self.pending).tasks.remove(id);
            return Err(e);
        }
        Ok(RelayTicket {
            id: id.to_string(),
            updates,
        })
    }

    /// [`Self::submit_as`] with a fresh id.
    pub async fn submit(
        &self,
        text: &str,
        overrides: TaskOverrides,
    ) -> Result<RelayTicket, RelayError> {
        let id = self.task_id();
        self.submit_as(&id, text, overrides)
    }

    /// Waits up to `limit` for the task to be done and returns its outcomes (those so far
    /// when the wait runs out or the core goes away).
    pub async fn wait_task(&self, ticket: &RelayTicket, limit: Duration) -> RelayReport {
        let mut rx = ticket.updates.clone();
        let done = |l: &Option<Latest>| l.as_ref().is_some_and(|l| l.state == TaskState::Done);
        let waited = tokio::select! {
            r = timeout(limit, rx.wait_for(done)) => matches!(r, Ok(Ok(_))),
            () = self.closed.cancelled() => false,
        };
        let finished = waited || done(&rx.borrow());
        let latest = rx.borrow().clone();
        let (outcomes, agents) = latest.map_or_else(Default::default, |l| (l.outcomes, l.agents));
        RelayReport {
            outcomes,
            agents,
            finished,
        }
    }

    /// Cancels task `id`: stopped if it is running, dropped if it is queued.
    pub async fn cancel_task(&self, id: &str) {
        let _ = self.send(AgentMsg::TaskStop {
            task: Some(id.to_string()),
            agent: None,
            t_ns: now_ns(),
        });
    }

    /// The Stop button: every agent, or the named one.
    pub async fn stop(&self, agent: Option<String>) {
        let _ = self.send(AgentMsg::TaskStop {
            task: None,
            agent,
            t_ns: now_ns(),
        });
    }

    /// The tasks that finished on this connection (the last [`FINISHED_KEPT`]), oldest first.
    /// A new connection is a new client to the core, which then shows only that client's
    /// tasks: keep these to report them after this one is let go.
    pub fn finished(&self) -> Vec<TaskLine> {
        lock(&self.pending).finished.iter().cloned().collect()
    }

    /// Nothing is waiting on this connection: no task out, no status or doctor asked.
    pub fn is_idle(&self) -> bool {
        let pending = lock(&self.pending);
        pending.tasks.is_empty() && pending.statuses.is_empty() && pending.doctors.is_empty()
    }

    /// What the core's pilot is doing now, as far as this client may see: whether it is busy,
    /// each agent's state, and this client's own tasks.
    pub async fn status(&self) -> Result<StatusReport, RelayError> {
        let request = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = oneshot::channel();
        lock(&self.pending).statuses.insert(request, tx);
        let asked = self.send(AgentMsg::StatusGet { request });
        let answer = match asked {
            Ok(()) => tokio::select! {
                r = timeout(ANSWER_TIMEOUT, rx) => match r {
                    Ok(Ok(status)) => Ok(status),
                    Ok(Err(_)) => Err(RelayError::Closed),
                    Err(_) => Err(RelayError::Timeout),
                },
                () = self.closed.cancelled() => Err(RelayError::Closed),
            },
            Err(e) => Err(e),
        };
        lock(&self.pending).statuses.remove(&request);
        answer
    }
}

impl Relay {
    /// The running core's doctor checks, waiting up to `limit` for them (its cua-driver check
    /// alone may take 25 s). Its cua-driver was started by the core, so the permissions it
    /// reports are the app's own, not this process's.
    pub async fn doctor(&self, limit: Duration) -> Result<Vec<DoctorCheckMsg>, RelayError> {
        let request = format!("d{}", self.next.fetch_add(1, Ordering::SeqCst) + 1);
        let (tx, rx) = oneshot::channel();
        lock(&self.pending).doctors.insert(request.clone(), tx);
        let asked = self.send(AgentMsg::DoctorRequest {
            request: request.clone(),
        });
        let answer = match asked {
            Ok(()) => tokio::select! {
                r = timeout(limit, rx) => match r {
                    Ok(Ok(checks)) => Ok(checks),
                    Ok(Err(_)) => Err(RelayError::Closed),
                    Err(_) => Err(RelayError::Timeout),
                },
                () = self.closed.cancelled() => Err(RelayError::Closed),
            },
            Err(e) => Err(e),
        };
        lock(&self.pending).doctors.remove(&request);
        answer
    }
}

/// The next JSON frame, read through `buf`. Audio is not for agents: it is an error.
async fn next_json(
    read: &mut OwnedReadHalf,
    decoder: &mut FrameDecoder,
    buf: &mut [u8],
) -> Result<Vec<u8>, RelayError> {
    loop {
        match decoder.next_frame() {
            Ok(Some(Frame::Json(bytes))) => return Ok(bytes),
            Ok(Some(Frame::Audio(_))) => return Err(RelayError::Protocol(AUDIO.into())),
            Ok(None) => {}
            Err(e) => return Err(RelayError::Protocol(e.to_string())),
        }
        match read.read(buf).await? {
            0 => return Err(RelayError::Closed),
            n => decoder.push(&buf[..n]),
        }
    }
}

async fn write_loop(
    mut write: OwnedWriteHalf,
    mut out: mpsc::UnboundedReceiver<AgentMsg>,
    closed: CancellationToken,
) {
    while let Some(msg) = out.recv().await {
        if write.write_all(&encode_msg(&msg)).await.is_err() {
            break;
        }
    }
    closed.cancel();
}

async fn read_loop(
    mut read: OwnedReadHalf,
    mut decoder: FrameDecoder,
    mut buf: Vec<u8>,
    pending: Arc<Mutex<Pending>>,
    closed: CancellationToken,
) {
    loop {
        let bytes = match next_json(&mut read, &mut decoder, &mut buf).await {
            Ok(bytes) => bytes,
            // Never sent to agents; skip it rather than give up.
            Err(RelayError::Protocol(e)) if e == AUDIO => continue,
            Err(e) => {
                tracing::warn!("the relay to the core ended: {e}");
                break;
            }
        };
        match decode_json::<AgentUpdate>(&bytes) {
            Ok(AgentUpdate::TaskUpdate {
                task,
                state,
                outcomes,
                agents,
            }) => {
                let mut pending = lock(&pending);
                let latest_outcomes = outcomes.clone();
                if let Some(tx) = pending.tasks.get(&task) {
                    tx.send_replace(Some(Latest {
                        state,
                        outcomes,
                        agents,
                    }));
                }
                // The last update: the ticket keeps it, and nothing more will come.
                if state == TaskState::Done && pending.tasks.remove(&task).is_some() {
                    if pending.finished.len() == FINISHED_KEPT {
                        pending.finished.pop_front();
                    }
                    pending.finished.push_back(TaskLine {
                        task,
                        state,
                        outcomes: latest_outcomes,
                    });
                }
            }
            Ok(AgentUpdate::Status { request, status }) => {
                if let Some(tx) = lock(&pending).statuses.remove(&request) {
                    let _ = tx.send(status);
                }
            }
            Ok(AgentUpdate::Doctor { request, checks }) => {
                if let Some(tx) = lock(&pending).doctors.remove(&request) {
                    let _ = tx.send(checks);
                }
            }
            Ok(AgentUpdate::Ready { .. } | AgentUpdate::Refused { .. }) => {}
            Err(e) => tracing::warn!("skipping a core message: {e}"),
        }
    }
    closed.cancel();
}

// ---------------------------------------------------------------- wingsuit do

/// What `wingsuit do` did.
#[derive(Debug, Clone, PartialEq)]
pub struct DoReport {
    /// The task's own steps.
    pub outcomes: Vec<OutcomeLine>,
    /// False when the wait ran out, or the app went away, first.
    pub finished: bool,
    /// Why it did not finish, when the app went away mid-task.
    pub error: Option<String>,
}

/// `wingsuit do`: runs `text` as one task and waits up to `timeout` for it. While a core
/// answers on `core_socket` (Wingsuit.app), the task goes through it, so the user sees it and
/// can stop it; a core that answers but refuses is an error, never a reason to act unseen.
/// Otherwise the task runs in a headless core started from `cfg` and `opts` (`socket` is
/// ignored), where every risky step is refused.
pub async fn do_text(
    core_socket: Option<&Path>,
    text: &str,
    overrides: TaskOverrides,
    timeout: Duration,
    cfg: Config,
    opts: RunOpts,
) -> anyhow::Result<DoReport> {
    if let Some(path) = core_socket
        && server::core_running(path).await
    {
        let relay = Relay::connect(path)
            .await
            .context("Wingsuit is running but did not take the task")?;
        let ticket = relay.submit(text, overrides).await?;
        let report = relay.wait_task(&ticket, timeout).await;
        let error = (!report.finished && !relay.is_alive())
            .then(|| "Wingsuit closed before the task finished".to_string());
        // Hanging up cancels the task if it is still going.
        drop(relay);
        return Ok(DoReport {
            outcomes: report.outcomes,
            finished: report.finished,
            error,
        });
    }
    if overrides.show && overrides.dry_run != Some(true) {
        anyhow::bail!(wingsuit_pilot::events::SHOW_NEEDS_APP);
    }
    let rt = Runtime::start(
        cfg,
        RunOpts {
            socket: None,
            // No shell will ever show this core's countdowns.
            headless: true,
            ..opts
        },
    )
    .await?;
    let report = rt.run_task(text, overrides, timeout).await;
    rt.shutdown().await;
    Ok(DoReport {
        outcomes: convert::outcome_lines(&report.outcomes),
        finished: report.finished,
        error: None,
    })
}
