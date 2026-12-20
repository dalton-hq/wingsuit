//! One agent's context: what it drives, decides with and shows on, and how it is stopped,
//! paused and answered.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tokio::sync::futures::Notified;
use tokio::sync::{Mutex, Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;
use wingsuit_decide::Router;
use wingsuit_hands::Driver;
use wingsuit_llm::router::LlmRouter;
use wingsuit_proto::screen::WindowRef;
use wingsuit_trace::Tracer;

use crate::config::PilotConfig;
use crate::facts::MacFacts;
use crate::gate::PauseGate;
use crate::lease::LeaseTable;
use crate::loopdet::LoopDetector;
use crate::ui::{MarkIds, UiOut};
use crate::verify::CaptureGate;
use crate::vision::Ocr;

/// What the user tells a running agent.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentInput {
    /// A numbered choice: "two", or a click on badge 2.
    Answer(u32),
    Skip,
    AllowForeground(u64),
}

/// A soft confirm's countdown, as the controller sees it: whether one is running, and a way to
/// cancel it when the user touches its window (spec §7.4).
#[derive(Debug, Default)]
pub struct Countdown {
    counting: AtomicBool,
    touched: Notify,
    /// Every window whose contents the pending action depends on.
    windows: std::sync::Mutex<Vec<WindowRef>>,
}

impl Countdown {
    /// A countdown starts in `win`: the returned future completes when [`Countdown::touch`]
    /// is called for that window before [`Countdown::disarm`].
    pub fn arm(&self, win: WindowRef) -> Notified<'_> {
        self.arm_windows([win])
    }

    pub(crate) fn arm_windows(&self, wins: impl IntoIterator<Item = WindowRef>) -> Notified<'_> {
        // Registered before the flag goes up, so no touch in between is lost.
        let touched = self.touched.notified();
        let mut windows = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        windows.clear();
        windows.extend(wins);
        self.counting.store(true, Ordering::SeqCst);
        touched
    }

    /// The countdown is over (or paused).
    pub fn disarm(&self) {
        self.counting.store(false, Ordering::SeqCst);
    }

    pub fn is_counting(&self) -> bool {
        self.counting.load(Ordering::SeqCst)
    }

    /// The user touched `win`: cancels the running countdown if it is in that window. True
    /// when one was.
    pub fn touch(&self, win: WindowRef) -> bool {
        let here = self
            .windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&win);
        if !self.is_counting() || !here {
            return false;
        }
        self.touched.notify_waiters();
        true
    }
}

/// The numbered asks open now, across agents, oldest first. A number the user says or types
/// while one is open answers the most recent one (ruling 4).
#[derive(Debug, Default)]
pub struct Asks {
    open: std::sync::Mutex<Vec<(u64, String)>>,
    seq: AtomicU64,
}

/// An open ask of one agent, until dropped.
#[derive(Debug)]
pub struct AskOpen {
    asks: Arc<Asks>,
    id: u64,
}

impl Drop for AskOpen {
    fn drop(&mut self) {
        self.asks
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _)| *id != self.id);
    }
}

impl Asks {
    /// Agent `agent` shows an ask: open until the returned guard is dropped.
    pub fn open(self: &Arc<Self>, agent: &str) -> AskOpen {
        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        self.open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, agent.to_string()));
        AskOpen {
            asks: self.clone(),
            id,
        }
    }

    /// The agent whose ask was shown last, of those still open.
    pub fn latest(&self) -> Option<String> {
        self.open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last()
            .map(|(_, agent)| agent.clone())
    }

    /// Dismiss only the question still open for this agent. Keep its guard
    /// from closing and a later question from opening while sending the skip.
    pub(crate) fn dismiss(&self, agent: &str, skip: impl FnOnce() -> bool) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = open.iter().position(|(_, name)| name == agent)
            && skip()
        {
            open.remove(i);
        }
    }
}

/// How many inputs may queue for an agent before senders wait.
const INBOX: usize = 16;

/// Driver sessions are unique per agent context, so a reused agent name never inherits another
/// session's element tokens.
static SESSIONS: AtomicU64 = AtomicU64::new(0);

/// Which apps' accessibility trees leave out much of what their windows show, as measured on
/// this Mac while Wingsuit runs: by app, and for a page by site. Nothing is known beforehand.
#[derive(Debug, Default)]
pub struct Trees(std::sync::Mutex<HashMap<String, bool>>);

impl Trees {
    fn known(&self) -> std::sync::MutexGuard<'_, HashMap<String, bool>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether `place`'s tree was measured to leave words out.
    pub fn poor(&self, place: &str) -> bool {
        self.known().get(place).copied().unwrap_or(false)
    }

    /// Whether `place` was measured.
    pub fn measured(&self, place: &str) -> bool {
        self.known().contains_key(place)
    }

    pub fn note(&self, place: String, poor: bool) {
        self.known().insert(place, poor);
    }
}

pub struct AgentCtx {
    /// "A", "B", …
    pub name: String,
    /// The driver session this agent's calls run in.
    pub session: String,
    pub driver: Arc<dyn Driver>,
    pub router: Arc<Router>,
    pub ui: Arc<dyn UiOut>,
    pub tracer: Tracer,
    pub cfg: Arc<PilotConfig>,
    /// Stop. Cancelling it ends the current step at its next check, never after its commit point.
    pub cancel: CancellationToken,
    pub gate: PauseGate,
    /// Overlay mark ids. Share one counter between agents so ids never collide.
    pub ids: Arc<MarkIds>,
    pub inbox: Mutex<mpsc::Receiver<AgentInput>>,
    /// Who holds which window. Pixels of a window are taken only while this agent holds it
    /// (`capture_only_leased`).
    pub leases: Arc<std::sync::Mutex<LeaseTable>>,
    /// The same action on the same screen, again and again: a loop.
    pub loops: std::sync::Mutex<LoopDetector>,
    /// The LLM router this agent's step started with (`None`: no LLM paths). A router swapped
    /// in while the step runs applies from the next request on.
    pub llm: Option<Arc<LlmRouter>>,
    /// Text recognition for windows whose accessibility tree is nearly empty.
    pub ocr: Option<Arc<dyn Ocr>>,
    /// Facts about this Mac, for the task loop's `<this_mac>` block.
    pub facts: Option<Arc<dyn MacFacts>>,
    /// The soft confirm counting down now, for the user's touch to cancel.
    pub countdown: Arc<Countdown>,
    /// What this run knows about screen capture. A controller shares it between a request's
    /// agents.
    pub capture: Arc<CaptureGate>,
    /// Which apps' trees were measured to leave words out. A controller shares it between its
    /// agents and keeps it from one request to the next.
    pub trees: Arc<Trees>,
    /// Whether a shell is attached to show a question and take its answer (`None`: always,
    /// as far as this agent knows). A question open when it turns false ends at once.
    pub shell: Option<watch::Receiver<bool>>,
    /// The asks open now: this agent's own while it asks. Shared with the controller, which
    /// routes a spoken or typed number to the most recent one.
    pub asks: Arc<Asks>,
    /// A step that would ask hands its words to the task loop
    /// instead (`drive.rs`), when this agent has an LLM. Off unless the controller sets it.
    pub hand_off: bool,
    /// The request was written to Wingsuit (the Ask panel, `wingsuit do`, the MCP server), not
    /// spoken. Words the parser took for dictation are then a request too: when the window has
    /// nowhere to type them, the task loop takes them. Spoken dictation never reaches a model,
    /// since it may be a password for a field not yet known.
    pub written: bool,
    /// The secrets this context typed (a value taken out of a command, or words typed into a
    /// password field), so no later line, screen text or log shows them. In memory only, for
    /// this context's run: never persisted, logged or traced.
    typed: std::sync::Mutex<Vec<String>>,
}

impl AgentCtx {
    /// A new agent with a fresh cancel token, pause gate, mark-id counter, driver session, lease
    /// table and loop detector, and no LLM or OCR.
    /// The fields are public: a controller that shares a gate, ids or a parent token across
    /// agents sets them after construction. Returns the sender for [`AgentInput`]s.
    pub fn new(
        name: impl Into<String>,
        driver: Arc<dyn Driver>,
        router: Arc<Router>,
        ui: Arc<dyn UiOut>,
        tracer: Tracer,
        cfg: Arc<PilotConfig>,
    ) -> (Self, mpsc::Sender<AgentInput>) {
        let name = name.into();
        let seq = SESSIONS.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::channel(INBOX);
        let loop_limit = cfg.loop_limit;
        let ctx = Self {
            session: format!("agent-{name}-{seq}"),
            name,
            driver,
            router,
            ui,
            tracer,
            cfg,
            cancel: CancellationToken::new(),
            gate: PauseGate::new(),
            ids: Arc::new(MarkIds::default()),
            inbox: Mutex::new(rx),
            leases: Arc::default(),
            loops: std::sync::Mutex::new(LoopDetector::new(loop_limit)),
            llm: None,
            ocr: None,
            facts: None,
            countdown: Arc::default(),
            capture: Arc::default(),
            trees: Arc::default(),
            shell: None,
            asks: Arc::default(),
            hand_off: false,
            written: false,
            typed: std::sync::Mutex::default(),
        };
        (ctx, tx)
    }

    /// Remembers `words` as a secret typed in this run ([`AgentCtx::typed_secrets`]).
    pub fn typed_secret(&self, words: &str) {
        let mut typed = self.typed.lock().unwrap_or_else(|e| e.into_inner());
        if !words.is_empty() && !typed.iter().any(|t| t == words) {
            typed.push(words.to_string());
        }
    }

    /// The secrets typed in this run: no line, screen text or log built from a snapshot after
    /// them shows them (`wingsuit_eyes::candidates::line_hiding`).
    pub fn typed_secrets(&self) -> Vec<String> {
        self.typed.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}
