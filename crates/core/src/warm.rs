//! Warms the picker and the local planner up when the user shows they are about to ask.
//!
//! Kev's first request after idling is slow: its weights page back in (7 s was measured on a
//! Mac deep in swap), and the step's 1.5 s decide timeout runs out first. So the moment the
//! user signals intent (the talk hotkey goes down, speech starts, the panel opens, the first
//! key lands in the panel's field) the core sends the `models up` warm-up bundle
//! ([`warm_up_request`]) to the picker. Then, when the planner runs on this Mac, it asks Ollama to
//! load that model: a cold 9B takes about 9 s. A cloud planner is never contacted. The model that
//! sees the screen is not loaded early: the first turn is text, and only one local model stays in
//! memory.
//!
//! - At most one warm-up is in flight, the picker first.
//! - None to the picker while a decide is running, or within [`WARM_QUIET`] of the end of any
//!   decide or warm-up: the picker is warm already. A decide that was dropped (a timeout, a
//!   stop) counts as ended.
//! - Nothing waits on it: [`Warmer::warm`] spawns it and returns.
//! - The planner is asked to load at most once per [`WARM_QUIET`]. Ollama's client leaves it alone
//!   on a small Mac, while a request runs and when another model is in memory.
//! - The results are only a `picker.warm` and a `model.warm` mark (`ok`, `ms`, `cause`).
//! - Never to a non-loopback picker in local-only mode ([`warm_allowed`]).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::watch;
use tokio::time::Instant;
use wingsuit_decide::{DecideError, Decider, SystemOneRequest, SystemOneResponse};
use wingsuit_llm::router::LlmRouter;
use wingsuit_trace::{Tracer, names};

use crate::config::Config;
use crate::runtime::is_local_endpoint;
use crate::sidecars::warm_up_request;

/// No warm-up within this long after a decide or a warm-up ended.
pub const WARM_QUIET: Duration = Duration::from_secs(20);
/// The trace mark a warm-up leaves when it ends.
pub const PICKER_WARM: &str = names::PICKER_WARM;
/// The trace mark an early load of the local planner leaves when it ends.
pub const MODEL_WARM: &str = names::MODEL_WARM;

#[derive(Default)]
struct State {
    warming: bool,
    deciding: usize,
    last_done: Option<Instant>,
    /// When the planner was last asked to load.
    last_load: Option<Instant>,
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Warms the local models on intent. See the module docs for the rules.
pub struct Warmer {
    picker: Arc<dyn Decider>,
    /// The router current now: a settings change replaces it.
    llm: watch::Receiver<Arc<LlmRouter>>,
    state: Arc<Mutex<State>>,
    tracer: Tracer,
}

impl Warmer {
    /// Wraps the router's `quick` and `pick` deciders so every decide is noted, and returns
    /// them with the warmer. Warm-ups go to `pick` itself, not through the wrapper.
    pub fn wrap(
        quick: Arc<dyn Decider>,
        pick: Arc<dyn Decider>,
        llm: watch::Receiver<Arc<LlmRouter>>,
        tracer: Tracer,
    ) -> (Arc<Warmer>, Arc<dyn Decider>, Arc<dyn Decider>) {
        let state = Arc::new(Mutex::new(State::default()));
        let noted = |inner: Arc<dyn Decider>| -> Arc<dyn Decider> {
            Arc::new(Noted {
                inner,
                state: state.clone(),
            })
        };
        let warmer = Arc::new(Warmer {
            picker: pick.clone(),
            llm,
            state: state.clone(),
            tracer,
        });
        // One decider for both stays one: the router's quick fallback depends on it.
        let same = Arc::ptr_eq(&quick, &pick);
        let pick = noted(pick);
        let quick = if same { pick.clone() } else { noted(quick) };
        (warmer, quick, pick)
    }

    /// Sends one warm-up in the background unless the rules say the models are warm or busy.
    /// Returns whether one was sent. Never waits. Must be called inside a Tokio runtime.
    pub fn warm(&self, cause: &'static str) -> bool {
        let main = self.llm.borrow().local_plan();
        let (picker, main) = {
            let mut s = lock(&self.state);
            let quiet = |last: Option<Instant>| last.is_none_or(|t| t.elapsed() >= WARM_QUIET);
            let picker = (s.deciding == 0 && quiet(s.last_done)).then(|| self.picker.clone());
            let main = main.filter(|_| quiet(s.last_load));
            if s.warming || (picker.is_none() && main.is_none()) {
                return false;
            }
            s.warming = true;
            (picker, main)
        };
        let state = self.state.clone();
        let tracer = self.tracer.clone();
        tokio::spawn(async move {
            if let Some(picker) = picker {
                let start = Instant::now();
                let res = picker.ask(&warm_up_request()).await;
                lock(&state).last_done = Some(Instant::now());
                let mut attrs = json!({"ok": res.is_ok(), "ms": millis(start), "cause": cause});
                if let Err(e) = &res {
                    attrs["error"] = json!(e.to_string());
                }
                tracer.mark(PICKER_WARM, None, None, attrs);
            }
            if let Some((client, model)) = main {
                let start = Instant::now();
                let res = client.preload(&model).await;
                lock(&state).last_load = Some(Instant::now());
                let mut attrs = json!({
                    "ok": res.is_ok(),
                    "loaded": matches!(res, Ok(true)),
                    "ms": millis(start),
                    "model": model,
                    "cause": cause,
                });
                if let Err(e) = &res {
                    attrs["error"] = json!(e.to_string());
                }
                tracer.mark(MODEL_WARM, None, None, attrs);
            }
            lock(&state).warming = false;
        });
        true
    }
}

/// Whether a warm-up may go to the config's picker: in local-only mode only to loopback.
/// `Runtime::start` already refuses a remote picker there, and so do the settings; this holds
/// even if a later change slipped past them.
pub fn warm_allowed(cfg: &Config) -> bool {
    !cfg.privacy.local_only || is_local_endpoint(&cfg.models.picker_endpoint)
}

/// Passes each ask through and notes it: running while it runs, ended when it ends or drops.
struct Noted {
    inner: Arc<dyn Decider>,
    state: Arc<Mutex<State>>,
}

/// Ends a noted decide, also when its future is dropped mid-ask.
struct Running<'a>(&'a Mutex<State>);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut s = lock(self.0);
        s.deciding = s.deciding.saturating_sub(1);
        s.last_done = Some(Instant::now());
    }
}

#[async_trait]
impl Decider for Noted {
    async fn ask(&self, req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
        lock(&self.state).deciding += 1;
        let _running = Running(&self.state);
        self.inner.ask(req).await
    }

    fn name(&self) -> &str {
        self.inner.name()
    }
}
