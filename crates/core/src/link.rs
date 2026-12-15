//! The core's handle on the shell and the agent clients: what comes in, and a non-blocking way
//! to send out.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{self, error::TrySendError};
use wingsuit_pilot::ui::UiOut;
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::{AgentMsg, AgentUpdate, CoreMsg, ShellMsg, TaskOverrides};

/// Messages queued per shell connection before [`ShellLink::send`] starts dropping.
pub const OUTBOUND_CAPACITY: usize = 256;

/// At most one "shell is behind" warning per this long.
pub const DROP_LOG_INTERVAL: Duration = Duration::from_secs(5);

/// Decides when a dropped message earns a log line: the first one right away, then one per
/// [`DROP_LOG_INTERVAL`], each carrying the number of drops since the previous line.
#[derive(Debug, Default)]
pub struct DropLimiter {
    last_logged: Option<Instant>,
    since_last: u64,
}

impl DropLimiter {
    /// Records a drop at `now`. Returns `Some(n)` when a line should be logged, where `n`
    /// counts the drops it covers (this one included); `None` while rate-limited.
    pub fn record(&mut self, now: Instant) -> Option<u64> {
        self.since_last += 1;
        let due = self
            .last_logged
            .is_none_or(|t| now.saturating_duration_since(t) >= DROP_LOG_INTERVAL);
        due.then(|| {
            self.last_logged = Some(now);
            std::mem::take(&mut self.since_last)
        })
    }
}

/// What the server hands the core, in arrival order.
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    Msg(ShellMsg),
    Audio(AudioChunk),
    /// A shell finished the hello exchange and is now the one the link sends to.
    Connected,
    /// No shell is connected any more: it hung up, or it was refused at hello.
    Disconnected,
    /// A message from agent client `client` (`wingsuit mcp` relaying through this core).
    Agent {
        client: u64,
        msg: AgentMsg,
    },
    /// A typed task with its own id and settings, from this process (`wingsuit do`, or a
    /// `wingsuit mcp` running its own headless core).
    Task {
        id: String,
        text: String,
        overrides: TaskOverrides,
        t_ns: u64,
    },
    /// Cancels the task with this id: stopped if it is running, dropped if it is queued.
    CancelTask {
        id: String,
        t_ns: u64,
    },
}

/// Sends core messages to whichever shell is connected. Cheap to clone; every clone
/// follows the same connection.
///
/// `send` never blocks: when no shell is connected or the shell is
/// [`OUTBOUND_CAPACITY`] messages behind, the message is dropped. No shell is a normal state
/// (logged at `debug`); a full queue is a warning, rate-limited by [`DropLimiter`].
///
/// Agent clients have their own queues, by client number ([`ShellLink::send_agent`]); they
/// never get what [`ShellLink::send`] sends.
#[derive(Debug, Clone, Default)]
pub struct ShellLink {
    out: Arc<Mutex<Option<mpsc::Sender<CoreMsg>>>>,
    full_drops: Arc<Mutex<DropLimiter>>,
    agents: Arc<Mutex<HashMap<u64, mpsc::Sender<AgentUpdate>>>>,
}

impl ShellLink {
    /// Queues `msg` for the shell, or drops it.
    pub fn send(&self, msg: CoreMsg) {
        let result = match &*self.out.lock().unwrap() {
            Some(tx) => tx.try_send(msg),
            None => Err(TrySendError::Closed(msg)),
        };
        match result {
            Ok(()) => {}
            Err(TrySendError::Full(msg)) => {
                let due = self.full_drops.lock().unwrap().record(Instant::now());
                if let Some(dropped) = due {
                    tracing::warn!(
                        kind = kind(&msg),
                        dropped,
                        "shell is behind; dropping messages"
                    );
                }
            }
            Err(TrySendError::Closed(msg)) => {
                tracing::debug!(kind = kind(&msg), "no shell connected; dropping a message");
            }
        }
    }

    /// True while a shell that finished the hello exchange is connected.
    pub fn is_connected(&self) -> bool {
        self.out
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|tx| !tx.is_closed())
    }

    /// Points the link at a new connection's queue, replacing any previous one.
    pub(crate) fn attach(&self, tx: mpsc::Sender<CoreMsg>) {
        *self.out.lock().unwrap() = Some(tx);
    }

    pub(crate) fn detach(&self) {
        *self.out.lock().unwrap() = None;
    }

    /// Queues `msg` for agent client `client`. False when there is no such client, or it is
    /// [`OUTBOUND_CAPACITY`] messages behind (the message is dropped).
    pub fn send_agent(&self, client: u64, msg: AgentUpdate) -> bool {
        match self.agent(client) {
            Some(tx) => match tx.try_send(msg) {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(client, "agent client is gone or behind: {e}");
                    false
                }
            },
            None => false,
        }
    }

    /// Agent client `client`'s queue, while it is connected.
    pub fn agent(&self, client: u64) -> Option<mpsc::Sender<AgentUpdate>> {
        self.agents.lock().unwrap().get(&client).cloned()
    }

    pub(crate) fn attach_agent(&self, client: u64, tx: mpsc::Sender<AgentUpdate>) {
        self.agents.lock().unwrap().insert(client, tx);
    }

    pub(crate) fn detach_agent(&self, client: u64) {
        self.agents.lock().unwrap().remove(&client);
    }
}

impl UiOut for ShellLink {
    fn send(&self, msg: CoreMsg) {
        ShellLink::send(self, msg);
    }
}

/// The wire name of a message, for logs (never its contents).
fn kind(msg: &CoreMsg) -> &'static str {
    match msg {
        CoreMsg::Hello { .. } => "hello",
        CoreMsg::Bar(_) => "bar.state",
        CoreMsg::OverlayDraw { .. } => "overlay.draw",
        CoreMsg::OverlayClear { .. } => "overlay.clear",
        CoreMsg::Panel(_) => "panel.update",
        CoreMsg::Speak { .. } => "speak",
        CoreMsg::OcrRequest { .. } => "ocr.request",
        CoreMsg::Settings { .. } => "settings.snapshot",
        CoreMsg::Latency { .. } => "latency.update",
        CoreMsg::ConsentRequest { .. } => "consent.request",
        CoreMsg::SttFinalize { .. } => "stt.finalize",
        CoreMsg::SttEngine { .. } => "stt.engine",
        CoreMsg::Doctor { .. } => "doctor.report",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_drop_logs_then_one_line_per_interval_with_the_count() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut l = DropLimiter::default();

        assert_eq!(l.record(at(0)), Some(1), "the first drop logs at once");
        assert_eq!(l.record(at(10)), None);
        assert_eq!(l.record(at(2_000)), None);
        assert_eq!(l.record(at(4_999)), None);
        // 3 drops were held back, and this one is the 4th since the last line.
        assert_eq!(l.record(at(5_000)), Some(4));
        // The count starts over after a line.
        assert_eq!(l.record(at(5_001)), None);
        assert_eq!(l.record(at(9_999)), None);
        // Exactly one interval after the last line is due again: 3 drops since.
        assert_eq!(l.record(at(10_000)), Some(3));
    }

    #[test]
    fn quiet_spells_do_not_log_on_their_own() {
        let t0 = Instant::now();
        let mut l = DropLimiter::default();
        assert_eq!(l.record(t0), Some(1));
        // A long gap: the next drop logs, counting only itself.
        assert_eq!(l.record(t0 + Duration::from_secs(60)), Some(1));
    }
}
