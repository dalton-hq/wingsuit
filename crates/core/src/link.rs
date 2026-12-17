//! The core's handle on the shell and the agent clients: what comes in, and a non-blocking way
//! to send out.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{self, error::TrySendError};
use wingsuit_pilot::ui::UiOut;
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::{
    AgentMsg, AgentUpdate, BarKind, CoreMsg, Mark, ShellMsg, TaskOverrides,
};

/// Messages queued per shell connection before [`ShellLink::send`] starts dropping.
pub const OUTBOUND_CAPACITY: usize = 256;

/// Don't count a stalled write as the user's time to review a confirmation.
const REVIEW_WRITE_LIMIT: Duration = Duration::from_millis(100);

fn confirmation(msg: &CoreMsg) -> bool {
    matches!(msg, CoreMsg::Bar(bar) if bar.kind == BarKind::Confirm)
        || matches!(
            msg,
            CoreMsg::OverlayDraw {
                mark: Mark::Confirm { .. },
                ..
            }
        )
}

/// Send, loss accounting and review checks share one lock. A later successful send
/// cannot clear a loss observed by another agent. Only confirmations need timestamps,
/// in the same order as the single FIFO writer (at most the queue plus one in flight).
#[derive(Debug, Default)]
struct ShellQueue {
    tx: Option<mpsc::Sender<CoreMsg>>,
    epoch: u64,
    pending: VecDeque<tokio::time::Instant>,
}

impl ShellQueue {
    fn invalidate(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
    }
}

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
    out: Arc<Mutex<ShellQueue>>,
    full_drops: Arc<Mutex<DropLimiter>>,
    agents: Arc<Mutex<HashMap<u64, mpsc::Sender<AgentUpdate>>>>,
}

impl ShellLink {
    /// Queues `msg` for the shell, or drops it.
    pub fn send(&self, msg: CoreMsg) {
        let result = {
            let mut queue = self.out.lock().unwrap();
            let review = confirmation(&msg).then(tokio::time::Instant::now);
            let result = match &queue.tx {
                Some(tx) => tx.try_send(msg),
                None => Err(TrySendError::Closed(msg)),
            };
            if result.is_err() {
                queue.invalidate();
            } else if let Some(start) = review {
                queue.pending.push_back(start);
            }
            result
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
            .tx
            .as_ref()
            .is_some_and(|tx| !tx.is_closed())
    }

    /// Only this writer can complete reviews for this connection. Keep a weak
    /// sender so replacement closes the old channel even with a blocked writer.
    pub(crate) fn attach(&self, tx: mpsc::Sender<CoreMsg>) -> impl Fn(&CoreMsg, bool) + use<> {
        let writer = tx.downgrade();
        let state = self.out.clone();
        {
            let mut queue = state.lock().unwrap();
            queue.invalidate();
            queue.pending.clear();
            queue.tx = Some(tx);
        }
        move |msg, written| {
            let review = confirmation(msg);
            if written && !review {
                return;
            }
            let mut queue = state.lock().unwrap();
            let Some(tx) = writer.upgrade() else { return };
            if !queue
                .tx
                .as_ref()
                .is_some_and(|current| current.same_channel(&tx))
            {
                return;
            }
            let late = review
                && queue
                    .pending
                    .pop_front()
                    .is_none_or(|start| start.elapsed() >= REVIEW_WRITE_LIMIT);
            if !written || late {
                queue.invalidate();
            }
        }
    }

    pub(crate) fn detach(&self) {
        let mut queue = self.out.lock().unwrap();
        queue.invalidate();
        queue.pending.clear();
        queue.tx = None;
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

    /// Proves continuity through the socket write. AppKit rendering is asynchronous.
    fn review_epoch(&self) -> Option<u64> {
        let queue = self.out.lock().unwrap();
        let tx = queue.tx.as_ref()?;
        (!tx.is_closed() && tx.capacity() > 0 && queue.pending.is_empty() && queue.epoch < u64::MAX)
            .then_some(queue.epoch)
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
        CoreMsg::ModelsReport(_) => "models.report",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_pilot::ui::{bar_confirm, bar_idle};

    fn confirm(agent: &str) -> CoreMsg {
        CoreMsg::Bar(bar_confirm(agent, "Saving a new file in 3 s", 3000))
    }

    #[tokio::test(start_paused = true)]
    async fn a_pending_or_slow_socket_write_cannot_finish_a_review() {
        let link = ShellLink::default();
        let (tx, mut rx) = mpsc::channel(4);
        let report = link.attach(tx);
        let initial = link.review_epoch().unwrap();
        link.send(CoreMsg::OverlayDraw {
            id: 1,
            mark: Mark::Confirm {
                agent: "A".into(),
                rect: Default::default(),
                title: "Sending in 3 s".into(),
                subtitle: "Say stop to cancel".into(),
                countdown_ms: 3000,
            },
            ttl_ms: None,
        });
        let overlay = rx.try_recv().unwrap();
        assert_eq!(link.review_epoch(), None, "dequeue alone is not a write");
        tokio::time::advance(REVIEW_WRITE_LIMIT).await;
        link.send(confirm("B"));
        report(&overlay, true);
        assert_eq!(link.review_epoch(), None, "B's bar is still pending");
        report(&rx.try_recv().unwrap(), true);
        let fresh = link.review_epoch().unwrap();
        assert!(fresh > initial, "B's timely write cannot erase A's delay");
        link.send(confirm("A"));
        report(&rx.try_recv().unwrap(), true);
        assert_eq!(link.review_epoch(), Some(fresh), "the next review recovers");
    }

    #[test]
    fn a_dropped_review_invalidates_all_clones_after_the_queue_drains() {
        let link = ShellLink::default();
        let (tx, mut rx) = mpsc::channel(1);
        let report = link.attach(tx);
        let ui: Arc<dyn UiOut> = Arc::new(link.clone());
        let initial = ui.review_epoch().unwrap();
        link.send(CoreMsg::Bar(bar_idle()));
        assert_eq!(ui.review_epoch(), None, "no queue space to send a review");
        for agent in ["A", "B"] {
            ui.send(confirm(agent));
        }
        report(&rx.try_recv().unwrap(), true);
        assert!(rx.try_recv().is_err());
        let fresh = ui.review_epoch().unwrap();
        assert!(fresh > initial);
        ui.send(confirm("A"));
        report(&rx.try_recv().unwrap(), true);
        assert_eq!(link.review_epoch(), Some(fresh));
        drop(rx);
        assert_eq!(ui.review_epoch(), None, "the writer closed before detach");
    }

    #[test]
    fn a_previous_writer_cannot_complete_the_new_shells_review() {
        let link = ShellLink::default();
        let (tx, mut rx) = mpsc::channel(4);
        let old = link.attach(tx.clone());
        link.send(confirm("A"));
        let late = rx.try_recv().unwrap();
        let (next, mut new_rx) = mpsc::channel(4);
        let new = link.attach(next);
        let fresh = link.review_epoch().unwrap();
        link.send(confirm("A"));
        old(&late, true);
        assert_eq!(link.review_epoch(), None);
        new(&new_rx.try_recv().unwrap(), true);
        assert_eq!(link.review_epoch(), Some(fresh));
        drop(tx);
    }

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
