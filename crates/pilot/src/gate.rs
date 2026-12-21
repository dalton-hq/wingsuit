//! The pause gate: agents wait here while the user has paused them. It also keeps how long the
//! agent has been held for the user, so that time is not counted against a goal's deadline.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

#[derive(Debug, Clone)]
pub struct PauseGate {
    tx: Arc<watch::Sender<bool>>,
    held: Arc<Mutex<Held>>,
    pub(crate) retry_model: Arc<tokio::sync::Notify>,
}

/// The time held for the user: paused, or inside a [`PauseGate::hold`]. Both at once counts
/// once.
#[derive(Debug, Default)]
struct Held {
    paused: bool,
    /// The pause, and each live hold.
    reasons: u32,
    since: Option<Instant>,
    total: Duration,
}

impl Held {
    fn enter(&mut self) {
        if self.reasons == 0 {
            self.since = Some(Instant::now());
        }
        self.reasons += 1;
    }

    fn leave(&mut self) {
        self.reasons -= 1;
        if self.reasons == 0
            && let Some(since) = self.since.take()
        {
            self.total += since.elapsed();
        }
    }
}

/// A wait on the user other than a pause, until dropped.
pub struct Hold<'a>(&'a PauseGate);

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.0.held().leave();
    }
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
            held: Arc::default(),
            retry_model: Arc::default(),
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn pause(&self) {
        let mut held = self.held();
        if !std::mem::replace(&mut held.paused, true) {
            held.enter();
        }
        self.tx.send_replace(true);
    }

    pub fn resume(&self) {
        let mut held = self.held();
        if std::mem::replace(&mut held.paused, false) {
            held.leave();
        }
        self.tx.send_replace(false);
    }

    /// Counts the time until the guard is dropped as held for the user: a countdown during
    /// which they may say stop.
    pub fn hold(&self) -> Hold<'_> {
        self.held().enter();
        Hold(self)
    }

    /// How long, in all, the agent has been held for the user, a wait still on included.
    pub fn held_for(&self) -> Duration {
        let held = self.held();
        held.total + held.since.map_or(Duration::ZERO, |since| since.elapsed())
    }

    pub fn is_paused(&self) -> bool {
        *self.tx.borrow()
    }

    /// A pending commit must detect even a pause followed by a quick resume.
    pub(crate) fn watch(&self) -> watch::Receiver<bool> {
        self.tx.subscribe()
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
