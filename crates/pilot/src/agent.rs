//! One agent's context: what it drives, decides with and shows on, and how it is stopped,
//! paused and answered.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::{Mutex, mpsc, watch};
use tokio_util::sync::CancellationToken;
use wingsuit_decide::Router;
use wingsuit_hands::Driver;
use wingsuit_llm::router::LlmRouter;
use wingsuit_trace::Tracer;

use crate::config::PilotConfig;
use crate::gate::PauseGate;
use crate::lease::LeaseTable;
use crate::loopdet::LoopDetector;
use crate::rollback::UndoLog;
use crate::ui::{MarkIds, UiOut};
use crate::vision::Ocr;

/// What the user tells a running agent.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentInput {
    /// A numbered choice: "two", or a click on badge 2.
    Answer(u32),
    Skip,
    /// The user pointed at the thing the agent could not find (global screen points).
    ShowMe {
        x: f64,
        y: f64,
    },
    Resume,
    Yes,
}

/// How many inputs may queue for an agent before senders wait.
const INBOX: usize = 16;

/// Driver sessions are unique per agent context, so a reused agent name never inherits another
/// session's element tokens.
static SESSIONS: AtomicU64 = AtomicU64::new(0);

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
    /// What this agent changed, for "undo that". Share it across contexts of one agent.
    pub undo: Arc<Mutex<UndoLog>>,
    /// The same action on the same screen, again and again: a loop.
    pub loops: std::sync::Mutex<LoopDetector>,
    /// The LLM router this agent's step started with (`None`: no LLM paths). A router swapped
    /// in while the step runs applies from the next request on.
    pub llm: Option<Arc<LlmRouter>>,
    /// Text recognition for windows whose accessibility tree is nearly empty.
    pub ocr: Option<Arc<dyn Ocr>>,
    /// Whether a shell is attached to show a question and take its answer (`None`: always,
    /// as far as this agent knows). A question open when it turns false ends at once.
    pub shell: Option<watch::Receiver<bool>>,
}

impl AgentCtx {
    /// A new agent with a fresh cancel token, pause gate, mark-id counter, driver session, lease
    /// table, undo log and loop detector, and no LLM or OCR.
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
            undo: Arc::default(),
            loops: std::sync::Mutex::new(LoopDetector::new(loop_limit)),
            llm: None,
            ocr: None,
            shell: None,
        };
        (ctx, tx)
    }
}
