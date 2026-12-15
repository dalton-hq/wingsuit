//! The pause gate: agents wait here while the user has paused them.

use std::sync::Arc;

use tokio::sync::watch;

#[derive(Debug, Clone)]
pub struct PauseGate {
    tx: Arc<watch::Sender<bool>>,
}

impl Default for PauseGate {
    fn default() -> Self {
        Self::new()
    }
}

impl PauseGate {
    pub fn new() -> Self {
        Self {
            tx: Arc::new(watch::channel(false).0),
        }
    }

    pub fn pause(&self) {
        self.tx.send_replace(true);
    }

    pub fn resume(&self) {
        self.tx.send_replace(false);
    }

    pub fn is_paused(&self) -> bool {
        *self.tx.borrow()
    }

    /// Returns at once when running; otherwise waits until `resume`.
    pub async fn wait(&self) {
        let mut rx = self.tx.subscribe();
        // The sender lives in `self`, so this can only return Ok.
        let _ = rx.wait_for(|paused| !*paused).await;
    }

    /// Returns at once when paused; otherwise waits until `pause`.
    pub async fn wait_paused(&self) {
        let mut rx = self.tx.subscribe();
        // The sender lives in `self`, so this can only return Ok.
        let _ = rx.wait_for(|paused| *paused).await;
    }
}
