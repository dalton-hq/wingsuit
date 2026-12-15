//! The core's handle on the shell: what comes in, and a non-blocking way to send out.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{self, error::TrySendError};
use wingsuit_pilot::ui::UiOut;
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::{CoreMsg, ShellMsg};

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
}

/// Sends core messages to whichever shell is connected. Cheap to clone; every clone
/// follows the same connection.
///
/// `send` never blocks: when no shell is connected or the shell is
/// [`OUTBOUND_CAPACITY`] messages behind, the message is dropped. No shell is a normal state
/// (logged at `debug`); a full queue is a warning, rate-limited by [`DropLimiter`].
#[derive(Debug, Clone, Default)]
pub struct ShellLink {
    out: Arc<Mutex<Option<mpsc::Sender<CoreMsg>>>>,
    full_drops: Arc<Mutex<DropLimiter>>,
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
