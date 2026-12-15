//! The core's handle on the shell: what comes in, and a non-blocking way to send out.

use std::sync::{Arc, Mutex};

use tokio::sync::mpsc::{self, error::TrySendError};
use wingsuit_pilot::ui::UiOut;
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::{CoreMsg, ShellMsg};

/// Messages queued per shell connection before [`ShellLink::send`] starts dropping.
pub const OUTBOUND_CAPACITY: usize = 256;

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
/// [`OUTBOUND_CAPACITY`] messages behind, the message is dropped with a warning.
#[derive(Debug, Clone, Default)]
pub struct ShellLink {
    out: Arc<Mutex<Option<mpsc::Sender<CoreMsg>>>>,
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
                tracing::warn!(kind = kind(&msg), "shell is behind; dropping a message");
            }
            Err(TrySendError::Closed(msg)) => {
                tracing::warn!(kind = kind(&msg), "no shell connected; dropping a message");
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
    }
}
