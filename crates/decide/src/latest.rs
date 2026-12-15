//! Latest wins, single flight.
//!
//! `/v1/systemone` servers never cancel a request: a client that hangs up still occupies Kev
//! until its request finishes (`systemone.md` §4.7, §8 item 3). So instead of aborting and
//! resending, at most one future runs at a time, the newest submission waits in a single queue
//! slot, and everything older is dropped.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::oneshot;

type Job<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

struct State<T> {
    /// A driver task is running a future.
    busy: bool,
    /// Where the running future's result goes. `None` once it was superseded or cancelled.
    running_tx: Option<oneshot::Sender<T>>,
    /// The one future waiting to run.
    queued: Option<(Job<T>, oneshot::Sender<T>)>,
}

/// Runs the newest submitted future; every older one's receiver errors.
///
/// - If nothing is running, a submitted future starts at once.
/// - If one is running, the submitted future takes the single queue slot. Any future already
///   queued is dropped without running.
/// - A superseded running future is left to finish, and its result is dropped.
/// - When the running future finishes, the queued one starts.
///
/// Futures run on Tokio tasks, so `submit` must be called inside a Tokio runtime.
pub struct LatestWins<T: Send + 'static> {
    state: Arc<Mutex<State<T>>>,
}

impl<T: Send + 'static> Default for LatestWins<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Send + 'static> LatestWins<T> {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                busy: false,
                running_tx: None,
                queued: None,
            })),
        }
    }

    /// Submits `f`, superseding every earlier submission. Their receivers error at once.
    pub fn submit<F>(&self, f: F) -> oneshot::Receiver<T>
    where
        F: Future<Output = T> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let job: Job<T> = Box::pin(f);
        let mut st = lock(&self.state);
        if st.busy {
            let superseded = (st.running_tx.take(), st.queued.replace((job, tx)));
            drop(st);
            // Dropped outside the lock: a future's destructor may do real work.
            drop(superseded);
        } else {
            st.busy = true;
            st.running_tx = Some(tx);
            drop(st);
            tokio::spawn(drive(self.state.clone(), job));
        }
        rx
    }

    /// Drops the queued future and errors every pending receiver. A running future is left
    /// to finish, and its result is dropped.
    pub fn cancel(&self) {
        let mut st = lock(&self.state);
        let dropped = (st.running_tx.take(), st.queued.take());
        drop(st);
        drop(dropped);
    }
}

/// Runs `job`, then whatever is queued, until the queue is empty.
async fn drive<T: Send + 'static>(state: Arc<Mutex<State<T>>>, mut job: Job<T>) {
    loop {
        // Its own task, so a panicking future cannot wedge the queue.
        let out = tokio::spawn(job).await;
        let mut st = lock(&state);
        let tx = st.running_tx.take();
        let next = match st.queued.take() {
            Some((next, next_tx)) => {
                st.running_tx = Some(next_tx);
                Some(next)
            }
            None => {
                st.busy = false;
                None
            }
        };
        drop(st);
        if let (Some(tx), Ok(out)) = (tx, out) {
            // The receiver may be gone; then nobody wants the result.
            let _ = tx.send(out);
        }
        match next {
            Some(next) => job = next,
            None => return,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
