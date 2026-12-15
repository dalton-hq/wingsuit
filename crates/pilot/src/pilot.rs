//! The conversation controller: turns speech, typing and hotkeys into agent steps.
//!
//! One loop owns the conversation: utterances, the turn end, stop and barge-in. It never waits
//! on a model or the driver, so Esc Esc is handled the moment it arrives. The work runs in
//! tasks:
//!
//! - A **probe** tries the first command span mid-sentence once it is stable, under its own
//!   child token. Only safe steps fire then (`run_step` with `Phase::MidSentence`); the next
//!   partial that no longer agrees with it cancels it, up to its commit point.
//! - A **turn** runs the request at the end of the turn: the `for_me` gate (Always mode only),
//!   then each task through `run_step` in agent "A", and voice edits of the last dictation.
//!
//! **Single flight.** Every task first waits for every task started before it. So a decide
//! (or, later, an LLM) call is never in flight while another one starts, and agent "A" does one
//! thing at a time.
//!
//! **Zero stolen focus.** Nothing here activates an app or moves the user's cursor. The
//! driver delivers everything in the background; the overlay only draws.
//!
//! **Rollback and skills.** "undo that", "undo everything" and "roll back" are caught before
//! anything is planned or decided, and put back what agent A changed (`rollback`). A request
//! whose every step passed its check is stored as a skill; the same request on the same screen
//! replays it without the decider, through the same commit rules, cursor, gate and stop.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::json;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, sleep_until};
use tokio_util::sync::CancellationToken;
use wingsuit_decide::{DecideError, DecideInput, QuickAnswers, Router, SpeechKind};
use wingsuit_eyes::candidates::{self, app_candidates};
use wingsuit_hands::{Driver, DriverError, ElementRef};
use wingsuit_llm::router::LlmRouter;
use wingsuit_proto::messages::{
    ActivityKind, AgentState, BarState, CoreMsg, HotkeyAction, Mark, StepLine, StepStatus,
    StuckReply, TaskState,
};
use wingsuit_proto::screen::{ActionKind, Element, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{SpanGuard, Tracer, names};

use crate::agent::{AgentCtx, AgentInput};
use crate::commit::{Phase, is_text_role};
use crate::config::{ListenMode, PilotConfig};
use crate::copy;
use crate::dictation::{keystrokes, parse_edit, try_apply};
use crate::events::{PilotEvent, TaskTag};
use crate::gate::PauseGate;
use crate::lease::LeaseTable;
use crate::plan::{self, TaskSpec, command_key, shortcut_for};
use crate::rollback::{Scope, UndoEntry, UndoKind, UndoLog, undo_scope};
use crate::skills::{
    SKILLS_ERROR, Selector, Skill, SkillError, SkillStep, SkillStore, app_key, fingerprint,
};
use crate::spans::{Span, SpanLabel, segment};
use crate::status::{AgentStatus, PilotStatus, TASK_HISTORY, TaskRecord};
use crate::step::{
    Intent, MODELS_UP, StepOutcome, Stepped, glide_ms, replay_step, run_step_detailed,
};
use crate::teach::{self, TeachOutcome};
use crate::ui::{MarkIds, UiOut, bar_acting, bar_idle, bar_listening, bar_thinking, bar_waiting};
use crate::vision::Ocr;

/// The one agent until many agents arrive (Task 38).
const AGENT: &str = "A";
/// Events that may queue before senders wait.
const EVENTS: usize = 64;
/// How long a turn end waits for the utterance's final transcript.
const FINAL_WAIT: Duration = Duration::from_millis(300);
/// Below this `for_me`, an utterance in Always mode is not for the pilot. Deliberately low:
/// Kev's `for_me` sits at 0.43–0.70 whatever is said (`systemone.md` §8 item 2). Raise it only
/// when `evals/quick/` shows a model that separates the cases.
const FOR_ME_MIN: f32 = 0.3;
/// At or above this, a `chatter` answer means the utterance is not for the pilot.
const CHATTER_MIN: f32 = 0.7;
/// A quick `window` answer at or above this picks the window.
const WINDOW_MIN: f32 = 0.6;
/// A how-to question whose quick `kind` is `question` at or above this is taught, not acted on.
const QUESTION_MIN: f32 = 0.6;
/// While a lesson is up, this whole utterance switches it to acting.
const JUST_DO_IT: &str = "just do it";
/// A whole utterance made of one of these stops (or, after a barge-in, cancels) the agents.
const STOP_WORDS: [&str; 5] = ["stop", "cancel", "wait", "no", "don't"];
/// A whole utterance made of one of these resumes paused agents.
const RESUME_WORDS: [&str; 6] = [
    "keep going",
    "go on",
    "continue",
    "resume",
    "yes",
    "go ahead",
];
/// Typed requests get utterance numbers from here up, clear of the shell's.
const TYPED_UTTERANCES: u64 = 1 << 48;
/// The key a voice edit backs up with.
const DELETE_KEY: &str = "delete";
/// How long a step waits for the window of an app an earlier step opened. A cold launch
/// returns before the app's first window exists (`cua-driver-mcp.md` §6, `launch_app` cold).
const OPEN_WAIT: Duration = Duration::from_secs(5);
/// How often that wait lists the windows again.
const OPEN_POLL: Duration = Duration::from_millis(250);
/// How often `idle` looks again.
const IDLE_TICK: Duration = Duration::from_millis(1);
/// A wait that never ends in practice.
const FAR: Duration = Duration::from_secs(3600);

// ---------------------------------------------------------------- public face

/// What the pilot needs. `llm` is the LLM router for composed text, unsure picks, plan
/// splits and deep think; the core swaps it while the pilot runs (consent, local-only mode,
/// model settings), and each request takes the one current when it starts. `ocr` reads windows
/// with a thin accessibility tree. `skills` is the skills database; without one nothing is
/// recorded or replayed.
pub struct PilotDeps {
    pub driver: Arc<dyn Driver>,
    pub router: Arc<Router>,
    pub ui: Arc<dyn UiOut>,
    pub tracer: Tracer,
    pub cfg: Arc<PilotConfig>,
    pub llm: Option<watch::Receiver<Arc<LlmRouter>>>,
    pub ocr: Option<Arc<dyn Ocr>>,
    pub skills: Option<Arc<SkillStore>>,
}

pub struct PilotHandle {
    pub tx: mpsc::Sender<PilotEvent>,
    pub status: watch::Receiver<PilotStatus>,
    pub join: JoinHandle<()>,
}

impl PilotHandle {
    /// Waits until every event sent so far has been taken and `busy` is false. False when
    /// `timeout` passes first.
    pub async fn idle(&self, timeout: Duration) -> bool {
        let mut status = self.status.clone();
        let drained = |tx: &mpsc::Sender<PilotEvent>| tx.capacity() == tx.max_capacity();
        tokio::time::timeout(timeout, async {
            loop {
                if drained(&self.tx) && !status.borrow_and_update().busy {
                    // The loop sets `busy` in the same breath as it takes an event; look once
                    // more after it had the chance to.
                    sleep(IDLE_TICK).await;
                    if drained(&self.tx) && !status.borrow().busy {
                        return;
                    }
                    continue;
                }
                tokio::select! {
                    _ = status.changed() => {}
                    () = sleep(IDLE_TICK) => {}
                }
            }
        })
        .await
        .is_ok()
    }
}

pub struct Pilot;

impl Pilot {
    /// Starts the controller loop. It runs until `Shutdown`, or until every sender is gone.
    pub fn spawn(deps: PilotDeps) -> PilotHandle {
        let PilotDeps {
            driver,
            router,
            ui,
            tracer,
            cfg,
            llm,
            ocr,
            skills,
        } = deps;
        let (tx, rx) = mpsc::channel(EVENTS);
        let (status_tx, status) = watch::channel(PilotStatus::default());
        // One driver session for agent A, named the way every agent session is.
        let (probe_ctx, _) = AgentCtx::new(
            AGENT,
            driver.clone(),
            router.clone(),
            ui.clone(),
            tracer.clone(),
            cfg.clone(),
        );
        let shared = Arc::new(Shared {
            driver,
            router,
            ui,
            tracer,
            session: probe_ctx.session,
            gate: PauseGate::new(),
            ids: Arc::new(MarkIds::default()),
            status: status_tx,
            board: Mutex::new(Board::default()),
            fired: Mutex::new(HashMap::new()),
            dictated: Mutex::new(None),
            last_bar: Mutex::new(None),
            undo: Arc::default(),
            leases: Arc::default(),
            skills,
            recorded: Mutex::new(None),
            shell: AtomicBool::new(true),
            llm,
            ocr,
            teaching: Mutex::new(None),
        });
        let (internal_tx, internal_rx) = mpsc::unbounded_channel();
        let controller = Controller {
            shared,
            cfg,
            rx,
            internal_tx,
            internal_rx,
            root: CancellationToken::new(),
            running: Vec::new(),
            next_id: 0,
            utt: None,
            pending: None,
            typed_seq: 0,
            stop_unadopted: false,
            barged: false,
            stopping: 0,
            show_me: false,
            busy: false,
        };
        let join = tokio::spawn(controller.run());
        PilotHandle { tx, status, join }
    }
}

// ---------------------------------------------------------------- shared state

/// A mid-sentence step that landed.
#[derive(Debug, Clone)]
struct Fired {
    /// `command_key` of the span it ran.
    key: String,
    outcome: StepOutcome,
    /// The window it acted in.
    win: WindowInfo,
    /// The role of the element it landed on: the words said after it go straight in only when
    /// this is a text field.
    role: Option<String>,
    /// The window `open_app` returned, when it opened an app.
    opened: Option<WindowInfo>,
}

/// An app an earlier step of this request opened, and the window `open_app` returned for it.
#[derive(Debug, Clone)]
struct OpenedApp {
    /// The app's name as the step named it (the app list's label).
    app: String,
    win: Option<WindowInfo>,
}

impl OpenedApp {
    fn from_step(label: &str, win: Option<WindowInfo>) -> Self {
        Self {
            app: label.to_string(),
            win,
        }
    }

    /// Whether `name` (a window's app name) is this app, in any case.
    fn is_named(&self, name: &str) -> bool {
        self.app.eq_ignore_ascii_case(name)
    }
}

/// The last words typed from the user's dictation, and where.
#[derive(Debug, Clone)]
struct Dictated {
    win: WindowInfo,
    /// The field's label, to find it again.
    label: String,
    text: String,
}

/// The status, plus a generation that changes when a new request starts, so a line handed out
/// for an older request is never updated in the new one.
#[derive(Default)]
struct Board {
    status: PilotStatus,
    generation: u64,
}

#[derive(Debug, Clone, Copy)]
struct LineRef {
    generation: u64,
    idx: usize,
}

/// What the loop and its tasks share.
struct Shared {
    driver: Arc<dyn Driver>,
    router: Arc<Router>,
    ui: Arc<dyn UiOut>,
    tracer: Tracer,
    session: String,
    /// Every agent's pause gate: a barge-in pauses them all.
    gate: PauseGate,
    ids: Arc<MarkIds>,
    status: watch::Sender<PilotStatus>,
    board: Mutex<Board>,
    /// Mid-sentence fires, by utterance. At most one each. An entry stays until that
    /// utterance's turn has read it, or the turn is gone (see `Controller::prune_fired`).
    fired: Mutex<HashMap<u64, Fired>>,
    dictated: Mutex<Option<Dictated>>,
    /// The last bar an agent asked for, shown again when it resumes.
    last_bar: Mutex<Option<BarState>>,
    /// Agent A's undo log, across its requests.
    undo: Arc<tokio::sync::Mutex<UndoLog>>,
    /// Window leases (filled in with many agents, Task 38).
    leases: Arc<Mutex<LeaseTable>>,
    skills: Option<Arc<SkillStore>>,
    /// `(undo task, skill id)` of the last skill recorded or replayed: a rollback of that task
    /// forgets it.
    recorded: Mutex<Option<(u64, i64)>>,
    /// A shell is attached to show the overlay and take a Stop (`PilotEvent::Shell`).
    shell: AtomicBool,
    /// The current LLM router (`None`: no LLM paths).
    llm: Option<watch::Receiver<Arc<LlmRouter>>>,
    ocr: Option<Arc<dyn Ocr>>,
    /// The window a lesson is shown in: the user's mouse-downs there go to it as `ShowMe`.
    teaching: Mutex<Option<WindowRef>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// The LLM router as it is now. A request takes it once, when it starts.
    fn llm(&self) -> Option<Arc<LlmRouter>> {
        self.llm.as_ref().map(|rx| rx.borrow().clone())
    }

    fn bar(&self, bar: BarState) {
        self.ui.send(CoreMsg::Bar(bar));
    }

    fn board(&self, f: impl FnOnce(&mut Board)) {
        let mut board = lock(&self.board);
        f(&mut board);
        self.status.send_replace(board.status.clone());
    }

    fn agent(status: &mut PilotStatus) -> &mut AgentStatus {
        if let Some(i) = status.agents.iter().position(|a| a.name == AGENT) {
            return &mut status.agents[i];
        }
        status.agents.push(AgentStatus {
            name: AGENT.to_string(),
            app: String::new(),
            win: None,
            state: AgentState::Working,
            title: String::new(),
            steps: Vec::new(),
        });
        status.agents.last_mut().expect("just pushed")
    }

    /// A new request: a fresh panel.
    fn new_request(&self, you_said: &str) {
        self.board(|b| {
            b.generation += 1;
            b.status.you_said = you_said.to_string();
            b.status.agents.clear();
            b.status.outcomes.clear();
        });
    }

    fn you_said(&self, text: &str) {
        self.board(|b| b.status.you_said = text.to_string());
    }

    fn set_busy(&self, busy: bool) {
        self.board(|b| b.status.busy = busy);
    }

    fn card(&self, win: &WindowInfo) {
        self.board(|b| {
            let a = Self::agent(&mut b.status);
            a.app = win.app_name.clone();
            a.win = Some(win.win);
            a.title = win.title.clone();
        });
    }

    fn agent_state(&self, state: AgentState) {
        self.board(|b| {
            if let Some(a) = b.status.agents.iter_mut().find(|a| a.name == AGENT) {
                a.state = state;
            }
        });
    }

    fn push_line(&self, text: &str, status: StepStatus) -> LineRef {
        let mut line = None;
        self.board(|b| {
            let generation = b.generation;
            let a = Self::agent(&mut b.status);
            a.state = AgentState::Working;
            a.steps.push(StepLine {
                text: text.to_string(),
                status,
            });
            line = Some(LineRef {
                generation,
                idx: a.steps.len() - 1,
            });
        });
        line.expect("set above")
    }

    /// Updates a line of this request (`text` too, when given) and the agent's state.
    fn set_line(
        &self,
        line: LineRef,
        status: StepStatus,
        text: Option<String>,
        state: Option<AgentState>,
    ) {
        self.board(|b| {
            if b.generation != line.generation {
                return;
            }
            let a = Self::agent(&mut b.status);
            if let Some(l) = a.steps.get_mut(line.idx) {
                l.status = status;
                if let Some(text) = text {
                    l.text = text;
                }
            }
            if let Some(state) = state {
                a.state = state;
            }
        });
    }

    /// Records a step's outcome for the current request and, when the step belongs to a
    /// tagged task, for that task.
    fn push_outcome(&self, task: Option<&str>, text: &str, out: &StepOutcome) {
        self.board(|b| {
            let line = (text.to_string(), out.clone());
            if let Some(r) = task.and_then(|id| b.status.tasks.iter_mut().find(|r| r.id == id)) {
                r.outcomes.push(line.clone());
            }
            b.status.outcomes.push(line);
        });
    }

    /// A tagged task ended before it ran (dropped or stopped while queued): it says so, so its
    /// caller can tell it from a task with nothing to do.
    fn task_dropped(&self, id: &str, text: &str) {
        self.board(|b| {
            if let Some(r) = b.status.tasks.iter_mut().find(|r| r.id == id)
                && r.outcomes.is_empty()
            {
                r.outcomes.push((text.to_string(), StepOutcome::Cancelled));
            }
        });
    }

    /// An outcome for task `id` alone: not a step of the user's request.
    fn task_outcome(&self, id: &str, text: &str, out: StepOutcome) {
        self.board(|b| {
            if let Some(r) = b.status.tasks.iter_mut().find(|r| r.id == id) {
                r.outcomes.push((text.to_string(), out));
            }
        });
    }

    fn shell_attached(&self) -> bool {
        self.shell.load(Ordering::SeqCst)
    }

    /// A tagged task arrived. Done tasks beyond [`TASK_HISTORY`] are forgotten, oldest first.
    fn task_queued(&self, id: &str) {
        self.board(|b| {
            let tasks = &mut b.status.tasks;
            tasks.retain(|r| r.id != id);
            tasks.push(TaskRecord {
                id: id.to_string(),
                state: TaskState::Queued,
                outcomes: Vec::new(),
            });
            let done = tasks.iter().filter(|r| r.state == TaskState::Done).count();
            let mut extra = done.saturating_sub(TASK_HISTORY);
            tasks.retain(|r| {
                let drop = extra > 0 && r.state == TaskState::Done;
                extra -= usize::from(drop);
                !drop
            });
        });
    }

    /// A tagged task's turn passed its wait: it is the one running now.
    fn task_running(&self, id: &str) {
        self.board(|b| {
            if let Some(r) = b.status.tasks.iter_mut().find(|r| r.id == id) {
                r.state = TaskState::Running;
            }
            b.status.task = Some(id.to_string());
        });
    }

    /// A tagged task ended: it finished, was stopped, or never ran.
    fn task_done(&self, id: &str) {
        self.board(|b| {
            if let Some(r) = b.status.tasks.iter_mut().find(|r| r.id == id) {
                r.state = TaskState::Done;
            }
            if b.status.task.as_deref() == Some(id) {
                b.status.task = None;
            }
        });
    }

    fn agent_win(&self) -> Option<WindowRef> {
        lock(&self.board)
            .status
            .agents
            .iter()
            .find(|a| a.name == AGENT)
            .and_then(|a| a.win)
    }
}

/// Agent A's way to the screen. It keeps the panel's step line in step with what `run_step`
/// shows, holds the agent's bar back while it is paused, and drops its bar updates once it is
/// stopped, so "Stopped" stays up.
struct AgentUi {
    shared: Arc<Shared>,
    cancel: CancellationToken,
    /// The step line being worked on. `None` for probes, which show a line only once they land.
    line: Mutex<Option<LineRef>>,
}

impl AgentUi {
    fn set_line(&self, line: Option<LineRef>) {
        *lock(&self.line) = line;
    }
}

impl UiOut for AgentUi {
    fn send(&self, msg: CoreMsg) {
        let line = *lock(&self.line);
        match &msg {
            CoreMsg::Bar(bar) => {
                if self.cancel.is_cancelled() {
                    return;
                }
                *lock(&self.shared.last_bar) = Some(bar.clone());
                if self.shared.gate.is_paused() {
                    return;
                }
            }
            CoreMsg::OverlayDraw { mark, .. } => {
                let now = match mark {
                    Mark::Confirm { .. } => Some((StepStatus::Countdown, AgentState::Confirm)),
                    Mark::Badges { .. } => Some((StepStatus::Question, AgentState::Waiting)),
                    Mark::GhostCursor { .. } => Some((StepStatus::Active, AgentState::Working)),
                    Mark::Stuck { .. } => Some((StepStatus::Question, AgentState::Waiting)),
                    _ => None,
                };
                if let (Some(line), Some((status, state))) = (line, now) {
                    self.shared.set_line(line, status, None, Some(state));
                }
            }
            _ => {}
        }
        self.shared.ui.send(msg);
    }
}

/// Agent A's context for one task, sharing the session, the gate and the mark ids.
fn agent_ctx(
    shared: &Shared,
    cfg: Arc<PilotConfig>,
    cancel: CancellationToken,
    ui: Arc<AgentUi>,
) -> (AgentCtx, mpsc::Sender<AgentInput>) {
    let (mut ctx, tx) = AgentCtx::new(
        AGENT,
        shared.driver.clone(),
        shared.router.clone(),
        ui as Arc<dyn UiOut>,
        shared.tracer.clone(),
        cfg,
    );
    ctx.session = shared.session.clone();
    ctx.cancel = cancel;
    ctx.gate = shared.gate.clone();
    ctx.ids = shared.ids.clone();
    ctx.undo = shared.undo.clone();
    ctx.leases = shared.leases.clone();
    ctx.ocr = shared.ocr.clone();
    (ctx, tx)
}

// ---------------------------------------------------------------- the loop

enum Internal {
    /// A probe or turn task returned.
    Finished(u64),
    /// Every task a stop-all cancelled has returned.
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Probe,
    Turn,
}

struct Running {
    id: u64,
    kind: Kind,
    /// The utterance it works for.
    utterance: u64,
    /// For probes: the `command_key` it is trying.
    key: Option<String>,
    cancel: CancellationToken,
    /// Cancelled when the task returns: anyone may wait on it.
    finished: CancellationToken,
    inbox: Option<mpsc::Sender<AgentInput>>,
    /// The tagged task a turn runs.
    task: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TurnState {
    /// Still talking.
    Open,
    /// The turn ended; waiting for the final.
    Ending,
    /// Stopped while the user was still talking: the rest of it is dropped, and its turn end
    /// runs nothing.
    Stopped,
    /// Handled.
    Done,
}

impl TurnState {
    /// Nothing more of this utterance is acted on.
    fn closed(self) -> bool {
        matches!(self, Self::Stopped | Self::Done)
    }
}

struct Utt {
    id: u64,
    partial: String,
    final_text: Option<String>,
    state: TurnState,
    /// `command_key` of the last partial's first command span.
    last_first: Option<String>,
}

impl Utt {
    fn new(id: u64) -> Self {
        Self {
            id,
            partial: String::new(),
            final_text: None,
            state: TurnState::Open,
            last_first: None,
        }
    }

    fn text(&self) -> &str {
        self.final_text.as_deref().unwrap_or(&self.partial)
    }
}

/// A turn end waiting for its final.
struct Pending {
    /// `None` when the turn ended before any words of a new utterance arrived.
    utterance: Option<u64>,
    t_ns: u64,
    deadline: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Voice,
    Typed,
}

struct Controller {
    shared: Arc<Shared>,
    cfg: Arc<PilotConfig>,
    rx: mpsc::Receiver<PilotEvent>,
    internal_tx: mpsc::UnboundedSender<Internal>,
    internal_rx: mpsc::UnboundedReceiver<Internal>,
    /// Agent A's token. Every probe and turn token is its child; a stop cancels and replaces it.
    root: CancellationToken,
    running: Vec<Running>,
    next_id: u64,
    utt: Option<Utt>,
    pending: Option<Pending>,
    typed_seq: u64,
    /// A stop dropped a turn that ended before its utterance's first words: those words, when
    /// they come, belong to a stopped utterance. Cleared by the next speech start.
    stop_unadopted: bool,
    /// A barge-in paused the agents until the new turn ends.
    barged: bool,
    /// Stop-alls still waiting for their tasks to return.
    stopping: usize,
    /// The user picked "Show me": their next click in the agent's window is the answer.
    show_me: bool,
    busy: bool,
}

impl Controller {
    async fn run(mut self) {
        loop {
            let deadline = self
                .pending
                .as_ref()
                .map_or_else(|| Instant::now() + FAR, |p| p.deadline);
            let has_deadline = self.pending.is_some();
            tokio::select! {
                biased;
                Some(msg) = self.internal_rx.recv() => self.internal(msg),
                ev = self.rx.recv() => match ev {
                    None | Some(PilotEvent::Shutdown) => break,
                    Some(ev) => self.event(ev),
                },
                () = sleep_until(deadline), if has_deadline => self.finish_turn(),
            }
            self.publish_busy();
        }
        self.shutdown().await;
    }

    fn publish_busy(&mut self) {
        let busy = self.pending.is_some() || !self.running.is_empty() || self.stopping > 0;
        if busy != self.busy {
            self.busy = busy;
            self.shared.set_busy(busy);
        }
    }

    async fn shutdown(mut self) {
        self.root.cancel();
        self.shared.gate.resume();
        for r in &self.running {
            r.finished.cancelled().await;
        }
        self.running.clear();
        self.pending = None;
        self.publish_busy();
    }

    fn internal(&mut self, msg: Internal) {
        match msg {
            Internal::Finished(id) => {
                if let Some(task) = self
                    .running
                    .iter()
                    .find(|r| r.id == id)
                    .and_then(|r| r.task.as_deref())
                {
                    self.shared.task_done(task);
                }
                self.running.retain(|r| r.id != id);
            }
            Internal::Stopped => self.stopping = self.stopping.saturating_sub(1),
        }
    }

    fn event(&mut self, ev: PilotEvent) {
        match ev {
            PilotEvent::Partial {
                utterance, text, ..
            } => self.partial(utterance, text),
            PilotEvent::Final {
                utterance, text, ..
            } => self.final_text(utterance, text),
            PilotEvent::SpeechStart { .. } => {
                // A new utterance: a stopped one's turn end is behind us, and so are the late
                // words of a stopped turn that never got any.
                if let Some(utt) = self.utt.as_mut().filter(|u| u.state == TurnState::Stopped) {
                    utt.state = TurnState::Done;
                }
                self.stop_unadopted = false;
                if !self.agents_busy() {
                    self.shared.bar(bar_listening(""));
                }
            }
            PilotEvent::TurnEnd { t_ns, .. } => self.turn_end(t_ns),
            PilotEvent::BargeIn { .. } => self.barge_in(),
            PilotEvent::Typed { text, t_ns, task } => self.typed(text, t_ns, task),
            PilotEvent::CancelTask { task, .. } => self.cancel_task(&task),
            PilotEvent::Hotkey {
                action: HotkeyAction::EscEsc,
                t_ns,
            } => self.stop(t_ns, None),
            // Push-to-talk drives the mic in the shell and the ears; nothing to do here.
            PilotEvent::Hotkey { .. } => {}
            PilotEvent::Activity {
                win, kind, x, y, ..
            } => self.activity(win, kind, x, y),
            PilotEvent::Answer { agent, choice, .. } => {
                self.to_agent(&agent, AgentInput::Answer(choice))
            }
            PilotEvent::Stop { agent, t_ns } => {
                if agent.as_deref().is_none_or(|a| a == AGENT) {
                    self.stop(t_ns, None);
                }
            }
            PilotEvent::Resume { agent } => {
                if agent == AGENT {
                    self.resume();
                    self.to_agent(&agent, AgentInput::Resume);
                }
            }
            PilotEvent::Stuck { agent, reply } => match reply {
                StuckReply::Skip => self.to_agent(&agent, AgentInput::Skip),
                StuckReply::ShowMe => self.show_me = agent == AGENT,
            },
            PilotEvent::Config(cfg) => self.cfg = cfg,
            PilotEvent::Shell { attached } => {
                self.shared.shell.store(attached, Ordering::SeqCst);
                // An agent's running task can no longer show a countdown or take a Stop: it
                // stops. Queued ones read the flag when they start. The user's own work runs on.
                let running = lock(&self.shared.board).status.task.clone();
                if let (false, Some(task)) = (attached, running) {
                    self.cancel_task(&task);
                }
            }
            PilotEvent::Shutdown => {}
        }
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// A turn is running or queued.
    fn agents_busy(&self) -> bool {
        self.running.iter().any(|r| r.kind == Kind::Turn)
    }

    // ------------------------------------------------------------ utterances

    /// Makes `u` the current utterance. A turn still waiting on an older one is handled first,
    /// with what it has.
    fn enter_utterance(&mut self, u: u64) {
        if self.utt.as_ref().is_some_and(|x| x.id == u) {
            return;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.utterance.is_some_and(|pu| pu != u))
        {
            self.finish_turn();
        }
        let mut utt = Utt::new(u);
        // A turn that ended before this utterance's first words belongs to it.
        if let Some(p) = self.pending.as_mut().filter(|p| p.utterance.is_none()) {
            p.utterance = Some(u);
            utt.state = TurnState::Ending;
        } else if std::mem::take(&mut self.stop_unadopted) {
            // The user stopped that turn before its words came: these are its words.
            utt.state = TurnState::Stopped;
        }
        self.utt = Some(utt);
        if !self.agents_busy() {
            self.shared.new_request("");
        }
        self.prune_fired(u);
    }

    /// Drops the fires no turn will read: those of utterances that are neither `current`,
    /// waiting for their final, nor in a turn that is queued or running. A turn reads (and
    /// removes) its own entry once the probes before it have returned.
    fn prune_fired(&self, current: u64) {
        let mut live = vec![current];
        live.extend(self.pending.as_ref().and_then(|p| p.utterance));
        live.extend(
            self.running
                .iter()
                .filter(|r| r.kind == Kind::Turn)
                .map(|r| r.utterance),
        );
        lock(&self.shared.fired).retain(|k, _| live.contains(k));
    }

    fn partial(&mut self, u: u64, text: String) {
        self.enter_utterance(u);
        let barged = self.barged;
        let busy = self.agents_busy();
        let Some(utt) = self.utt.as_mut() else { return };
        if utt.state.closed() {
            return;
        }
        utt.partial = text.clone();
        let open = utt.state == TurnState::Open;
        let first = first_command(&text).map(|s| command_key(&s));
        let prev = std::mem::replace(&mut utt.last_first, first.clone());
        self.shared.you_said(&text);
        if !busy || barged {
            self.shared.bar(bar_listening(&text));
        }

        // The next partial cancels a probe it no longer agrees with.
        for r in &self.running {
            if r.kind == Kind::Probe && r.key != first {
                r.cancel.cancel();
            }
        }
        let Some(key) = first else { return };
        let stable = prev.as_deref() == Some(key.as_str());
        let fired = lock(&self.shared.fired).contains_key(&u);
        let probing = self.running.iter().any(|r| {
            r.kind == Kind::Probe && r.key.as_deref() == Some(&key) && !r.cancel.is_cancelled()
        });
        // Rollback words are never tried as a command (a ⌘Z) mid-sentence.
        let undo = undo_scope(&key).is_some() || undo_scope(&text).is_some();
        // A how-to question is shown, never acted on: nothing of it fires mid-sentence.
        let teach = teach::is_how_to(&text) || is_just_do_it(&key);
        if !open
            || !stable
            || fired
            || probing
            || busy
            || undo
            || teach
            || is_stop(&key)
            || is_resume(&key)
        {
            return;
        }
        let span = first_command(&text).expect("a first command span");
        self.spawn_probe(u, span, key);
    }

    fn final_text(&mut self, u: u64, text: String) {
        self.enter_utterance(u);
        let Some(utt) = self.utt.as_mut() else { return };
        if utt.state.closed() {
            return;
        }
        utt.final_text = Some(text.clone());
        self.shared.you_said(&text);
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.utterance == Some(u))
        {
            self.finish_turn();
        }
    }

    fn turn_end(&mut self, t_ns: u64) {
        if self.pending.is_some() {
            return;
        }
        // The turn end of an utterance the user stopped: discarded. "Stopped" stays up.
        if let Some(utt) = self.utt.as_mut().filter(|u| u.state == TurnState::Stopped) {
            utt.state = TurnState::Done;
            return;
        }
        let (utterance, text, has_final) = match self.utt.as_mut() {
            Some(utt) if utt.state == TurnState::Open => {
                utt.state = TurnState::Ending;
                (
                    Some(utt.id),
                    utt.text().to_string(),
                    utt.final_text.is_some(),
                )
            }
            _ => (None, String::new(), false),
        };
        // "stop" needs no final and no ack.
        if is_stop(&text) {
            if let Some(utt) = self.utt.as_mut() {
                utt.state = TurnState::Done;
            }
            self.stop(t_ns, utterance);
            return;
        }
        // 1. Ack before anything else.
        self.ack(utterance, &text);
        // 2. Wait up to 300 ms for the final.
        self.pending = Some(Pending {
            utterance,
            t_ns,
            deadline: Instant::now() + FINAL_WAIT,
        });
        if has_final {
            self.finish_turn();
        }
    }

    /// "Finding Q4 totals" on the bar, and `ack.shown`.
    fn ack(&self, utterance: Option<u64>, text: &str) {
        let first = first_command(text).unwrap_or_default();
        self.shared.bar(bar_thinking(&copy::thinking(&first)));
        self.shared
            .tracer
            .mark(names::ACK_SHOWN, utterance, Some(AGENT), json!({}));
    }

    /// The turn's words are in (or the wait is over): handle them.
    fn finish_turn(&mut self) {
        let Some(p) = self.pending.take() else {
            return;
        };
        let (utterance, text) = match self.utt.as_mut() {
            Some(utt) if p.utterance == Some(utt.id) => {
                utt.state = TurnState::Done;
                (Some(utt.id), utt.text().to_string())
            }
            _ => (p.utterance, String::new()),
        };
        self.request(utterance, text, p.t_ns, Source::Voice, None);
    }

    fn typed(&mut self, text: String, t_ns: u64, task: Option<TaskTag>) {
        if let Some(tag) = task {
            self.tagged(text, tag);
            return;
        }
        if self.pending.is_some() {
            self.finish_turn();
        }
        self.typed_seq += 1;
        let u = TYPED_UTTERANCES + self.typed_seq;
        if self.agents_busy() {
            self.shared.you_said(&text);
        } else {
            self.shared.new_request(&text);
        }
        if !is_stop(&text) && !is_resume(&text) && !self.just_do_it(&text) {
            self.ack(Some(u), &text);
        }
        self.request(Some(u), text, t_ns, Source::Typed, None);
    }

    /// An agent's task (`wingsuit do`, `wingsuit mcp`): queued like any request, but it never
    /// touches the user's turn. A turn waiting for its final keeps waiting, a barge-in pause
    /// stays, and its words are never the user's stop or resume: a bare one is refused (agents
    /// stop with the `stop` tool). The panel and the bar are the user's while the user is
    /// talking or anything is running.
    fn tagged(&mut self, text: String, tag: TaskTag) {
        let id = tag.id.clone();
        self.shared.task_queued(&id);
        let text = text.trim().to_string();
        if is_stop(&text) || is_resume(&text) {
            let out = StepOutcome::Blocked(copy::SAY_IT_YOURSELF.to_string());
            self.shared.task_outcome(&id, &text, out);
            self.shared.task_done(&id);
            return;
        }
        if text.is_empty() {
            self.shared.task_done(&id);
            return;
        }
        self.typed_seq += 1;
        let u = TYPED_UTTERANCES + self.typed_seq;
        if !self.user_turn_open() {
            self.shared.new_request(&text);
            self.ack(Some(u), &text);
        }
        self.spawn_turn(u, text, Source::Typed, Some(tag));
    }

    /// The user is talking, a turn is waiting for its final, the agents are paused for the
    /// user, or something is running.
    fn user_turn_open(&self) -> bool {
        self.agents_busy()
            || self.pending.is_some()
            || self.barged
            || self.shared.gate.is_paused()
            || self
                .utt
                .as_ref()
                .is_some_and(|u| u.state == TurnState::Open)
    }

    /// A tagged task is cancelled: that task only. A queued one is dropped; the running one
    /// stops at its next check and clears its own marks. Nothing else the pilot is doing (the
    /// user's turn, other tasks, the pause) is touched, and it is not a stop-all.
    fn cancel_task(&mut self, task: &str) {
        let Some(r) = self
            .running
            .iter()
            .find(|r| r.task.as_deref() == Some(task))
        else {
            return;
        };
        r.cancel.cancel();
        let running = lock(&self.shared.board).status.task.as_deref() == Some(task);
        if !running {
            return;
        }
        // Its bar updates are dropped from now on: put the bar back the way a finished turn
        // does, unless the user is talking over the agents.
        *lock(&self.shared.last_bar) = None;
        let user_talking = self.barged
            || self.shared.gate.is_paused()
            || self.pending.is_some()
            || self
                .utt
                .as_ref()
                .is_some_and(|u| u.state == TurnState::Open);
        if !user_talking {
            self.shared.agent_state(AgentState::Done);
            self.shared.bar(rest_bar(&self.cfg));
        }
    }

    /// Stop and resume words, or a new request. True when a turn was started for it.
    fn request(
        &mut self,
        utterance: Option<u64>,
        text: String,
        t_ns: u64,
        source: Source,
        task: Option<TaskTag>,
    ) -> bool {
        let text = text.trim().to_string();
        if is_stop(&text) {
            self.stop(t_ns, utterance);
            return false;
        }
        if text.is_empty() || is_resume(&text) {
            if self.barged || self.shared.gate.is_paused() {
                self.resume();
            } else if self.agents_busy() {
                // Nothing to resume: put the agent's bar back over the ack.
                self.restore_bar();
            } else {
                self.shared.bar(rest_bar(&self.cfg));
            }
            return false;
        }
        // Anything else resumes the agents and runs as a new request.
        if self.barged {
            self.resume();
        }
        // "Just do it" while a lesson is up: the lesson acts on its own steps.
        if self.just_do_it(&text) {
            self.to_agent(AGENT, AgentInput::JustDoIt);
            self.restore_bar();
            return false;
        }
        let Some(u) = utterance else { return false };
        self.spawn_turn(u, text, source, task);
        true
    }

    // ------------------------------------------------------------ stop, barge-in, resume

    /// Cancels every agent token, clears the overlay and says "Stopped". `stop_all.done` is
    /// traced once every task it cancelled has returned.
    fn stop(&mut self, t_ns: u64, utterance: Option<u64>) {
        let tracer = self.shared.tracer.clone();
        tracer.mark_at(
            names::STOP_ALL_REQUESTED,
            t_ns,
            utterance,
            None,
            json!({"tasks": self.running.len()}),
        );
        if let Some(p) = self.pending.take() {
            match p.utterance {
                Some(u) => {
                    if let Some(utt) = self.utt.as_mut().filter(|x| x.id == u) {
                        utt.state = TurnState::Done;
                    }
                }
                // Its words are still to come: they must not run.
                None => self.stop_unadopted = true,
            }
        }
        // Stop is absolute: the utterance being spoken is closed too. Its later partials never
        // probe, and its turn end runs nothing.
        if let Some(utt) = self.utt.as_mut().filter(|u| u.state == TurnState::Open) {
            utt.state = TurnState::Stopped;
        }
        self.root.cancel();
        self.root = CancellationToken::new();
        self.barged = false;
        self.shared.gate.resume();
        *lock(&self.shared.last_bar) = None;
        self.shared.ui.send(CoreMsg::OverlayClear { id: None });
        self.shared.bar(BarState {
            text: copy::STOPPED.to_string(),
            ..bar_idle()
        });

        let waits: Vec<CancellationToken> =
            self.running.iter().map(|r| r.finished.clone()).collect();
        if waits.is_empty() {
            tracer.mark(names::STOP_ALL_DONE, utterance, None, json!({}));
            return;
        }
        self.stopping += 1;
        let itx = self.internal_tx.clone();
        tokio::spawn(async move {
            for w in waits {
                w.cancelled().await;
            }
            tracer.mark(names::STOP_ALL_DONE, utterance, None, json!({}));
            let _ = itx.send(Internal::Stopped);
        });
    }

    /// The user spoke over working agents: pause them all until the new turn ends.
    fn barge_in(&mut self) {
        if !self.agents_busy() {
            return;
        }
        self.barged = true;
        self.shared.gate.pause();
        self.shared.agent_state(AgentState::Paused);
        self.shared.bar(bar_listening(""));
    }

    fn resume(&mut self) {
        let was_paused = self.barged || self.shared.gate.is_paused();
        self.barged = false;
        self.shared.gate.resume();
        if was_paused && self.agents_busy() {
            self.shared.agent_state(AgentState::Working);
            self.restore_bar();
        }
    }

    fn restore_bar(&self) {
        if let Some(bar) = lock(&self.shared.last_bar).clone() {
            self.shared.bar(bar);
        }
    }

    /// Input for the agent's running step (the oldest live turn).
    fn to_agent(&self, agent: &str, input: AgentInput) {
        if agent != AGENT {
            return;
        }
        if let Some(tx) = self
            .running
            .iter()
            .filter(|r| r.kind == Kind::Turn && !r.cancel.is_cancelled())
            .find_map(|r| r.inbox.as_ref())
        {
            // A full inbox means the agent is not listening; dropping is right.
            let _ = tx.try_send(input);
        }
    }

    /// "just do it" while a lesson is up.
    fn just_do_it(&self, text: &str) -> bool {
        is_just_do_it(text) && lock(&self.shared.teaching).is_some()
    }

    /// The user's own mouse and keys. Takeover and lease pauses come with many agents (Task
    /// 38); here they answer "Show me", go to a lesson shown in that window, and end the
    /// dictation an edit could change.
    fn activity(&mut self, win: WindowRef, kind: ActivityKind, x: f64, y: f64) {
        if kind == ActivityKind::MouseDown && *lock(&self.shared.teaching) == Some(win) {
            self.to_agent(AGENT, AgentInput::ShowMe { x, y });
        }
        if kind == ActivityKind::MouseDown && self.show_me && self.shared.agent_win() == Some(win) {
            self.show_me = false;
            self.to_agent(AGENT, AgentInput::ShowMe { x, y });
        }
        if matches!(kind, ActivityKind::MouseDown | ActivityKind::KeyDown) {
            let mut dictated = lock(&self.shared.dictated);
            if dictated.as_ref().is_some_and(|d| d.win.win == win) {
                *dictated = None;
            }
        }
    }

    // ------------------------------------------------------------ tasks

    /// Starts `job` after every task already running, and registers it.
    fn launch<F>(
        &mut self,
        kind: Kind,
        utterance: u64,
        key: Option<String>,
        cancel: CancellationToken,
        inbox: Option<mpsc::Sender<AgentInput>>,
        job: impl FnOnce(Vec<CancellationToken>) -> F,
    ) where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let id = self.next_id();
        let after: Vec<CancellationToken> =
            self.running.iter().map(|r| r.finished.clone()).collect();
        let finished = CancellationToken::new();
        let done = finished.clone();
        let itx = self.internal_tx.clone();
        let work = tokio::spawn(job(after));
        tokio::spawn(async move {
            // A panicking task still counts as returned.
            let _ = work.await;
            done.cancel();
            let _ = itx.send(Internal::Finished(id));
        });
        self.running.push(Running {
            id,
            kind,
            utterance,
            key,
            cancel,
            finished,
            inbox,
            task: None,
        });
    }

    fn spawn_probe(&mut self, utterance: u64, text: String, key: String) {
        let cancel = self.root.child_token();
        let probe = Probe {
            shared: self.shared.clone(),
            cfg: self.cfg.clone(),
            cancel: cancel.clone(),
            utterance,
            text,
            key: key.clone(),
        };
        self.launch(
            Kind::Probe,
            utterance,
            Some(key),
            cancel,
            None,
            move |after| probe.run(after),
        );
    }

    fn spawn_turn(&mut self, utterance: u64, text: String, source: Source, task: Option<TaskTag>) {
        let cancel = self.root.child_token();
        let ui = Arc::new(AgentUi {
            shared: self.shared.clone(),
            cancel: cancel.clone(),
            line: Mutex::new(None),
        });
        // A task's own settings travel with it and apply to it only.
        let cfg = task
            .as_ref()
            .map_or_else(|| self.cfg.clone(), |t| t.apply(&self.cfg));
        let (ctx, inbox) = agent_ctx(&self.shared, cfg.clone(), cancel.clone(), ui.clone());
        let id = task.map(|t| t.id);
        // A tagged task that ends without running says it was cancelled.
        let dropped = id
            .clone()
            .map(|id| (id, self.shared.clone(), cancel.clone(), text.clone()));
        let turn = Turn {
            shared: self.shared.clone(),
            gated: source == Source::Voice && cfg.listen_mode == ListenMode::Always,
            cfg,
            ctx,
            ui,
            utterance,
            text,
            task: id.clone(),
            cant_tell: Mutex::new(None),
        };
        self.launch(
            Kind::Turn,
            utterance,
            None,
            cancel,
            Some(inbox),
            move |after| async move {
                turn.run(after).await;
                if let Some((id, shared, cancel, text)) = dropped
                    && cancel.is_cancelled()
                {
                    shared.task_dropped(&id, &text);
                }
            },
        );
        if let Some(r) = self.running.last_mut() {
            r.task = id;
        }
    }
}

// ---------------------------------------------------------------- probe

/// Tries the first command span mid-sentence. Only safe steps fire then; anything else defers
/// to the end of the turn.
struct Probe {
    shared: Arc<Shared>,
    cfg: Arc<PilotConfig>,
    cancel: CancellationToken,
    utterance: u64,
    text: String,
    key: String,
}

impl Probe {
    async fn run(self, after: Vec<CancellationToken>) {
        if !wait_all(&after, &self.cancel).await {
            return;
        }
        // At most one fire per utterance, even after waiting on an earlier probe.
        if lock(&self.shared.fired).contains_key(&self.utterance) {
            return;
        }
        let Ok(windows) = list_windows(&self.shared, &self.cancel).await else {
            return;
        };
        let spec = plan::split(&[Span {
            label: SpanLabel::Command,
            text: self.text.clone(),
        }])
        .into_iter()
        .next()
        .expect("one command, one task");
        let quick = if self.cfg.listen_mode == ListenMode::Always {
            // Never act on words that may not be for us. Unsure means wait for the turn end.
            match quick(
                &self.shared,
                &self.cfg,
                &self.cancel,
                self.utterance,
                &self.text,
                &windows,
            )
            .await
            {
                Ok(q) if !ignored(&q) => Some(q),
                _ => return,
            }
        } else {
            None
        };
        let Where::Win(win) = target_window(&windows, &spec, quick.as_ref(), None, &self.cfg)
        else {
            return;
        };
        let ui = Arc::new(AgentUi {
            shared: self.shared.clone(),
            cancel: self.cancel.clone(),
            line: Mutex::new(None),
        });
        let (ctx, _inbox) = agent_ctx(&self.shared, self.cfg.clone(), self.cancel.clone(), ui);
        // A fire starts the request's undo task; its turn goes on in the same one.
        ctx.undo.lock().await.begin_task();
        let intent = Intent {
            utterance: self.utterance,
            text: spec.text.clone(),
            hint: plan::hint_for(&spec.text, false),
            dictation: None,
            keys: shortcut_for(&spec.text).map(str::to_string),
            phase: Phase::MidSentence,
        };
        let stepped = run_step_detailed(&ctx, &win, &intent).await;
        let out = stepped.out;
        if let StepOutcome::Done { action, label, .. } = &out {
            lock(&self.shared.fired).insert(
                self.utterance,
                Fired {
                    key: self.key.clone(),
                    outcome: out.clone(),
                    win: win.clone(),
                    role: stepped.role,
                    opened: stepped.opened,
                },
            );
            self.shared.card(&win);
            let line = self.shared.push_line(&spec.text, StepStatus::Done);
            self.shared.set_line(
                line,
                StepStatus::Done,
                Some(copy::step_text(*action, label)),
                Some(AgentState::Done),
            );
            self.shared.push_outcome(None, &spec.text, &out);
        }
    }
}

// ---------------------------------------------------------------- turn

/// One request, run at the end of the turn by agent A.
struct Turn {
    shared: Arc<Shared>,
    cfg: Arc<PilotConfig>,
    ctx: AgentCtx,
    ui: Arc<AgentUi>,
    utterance: u64,
    text: String,
    /// Ask whether the words were for us (voice in Always mode).
    gated: bool,
    /// The tagged task this turn runs.
    task: Option<String>,
    /// A risky step's "can't tell" text: the bar keeps it when the request ends.
    cant_tell: Mutex<Option<String>>,
}

/// One item of a request, in the order said.
enum Work {
    Task(TaskSpec),
    /// A task that runs in a window a mid-sentence step already chose.
    TaskIn(TaskSpec, WindowInfo),
    /// A voice edit of the last dictation.
    Edit(String),
    /// Words to type into the field a mid-sentence step already chose.
    Dictate {
        win: WindowInfo,
        label: String,
        words: String,
    },
}

impl Turn {
    fn cancel(&self) -> &CancellationToken {
        &self.ctx.cancel
    }

    async fn run(mut self, after: Vec<CancellationToken>) {
        // Single flight: whatever ran before (a probe, an earlier request) finishes first.
        if !wait_all(&after, self.cancel()).await {
            return;
        }
        // The router as it is now: this request keeps it even if it is swapped meanwhile.
        self.ctx.llm = self.shared.llm();
        if let Some(task) = &self.task {
            self.shared.task_running(task);
            // No shell to show it: an agent's risky step is refused, never counted down unseen.
            if !self.shared.shell_attached() && !self.cfg.headless {
                let cfg = Arc::new(PilotConfig {
                    headless: true,
                    ..(*self.cfg).clone()
                });
                self.cfg = cfg.clone();
                self.ctx.cfg = cfg;
            }
        }
        // Rollback phrases: caught here, before anything is planned, routed or decided. They
        // never become a ⌘Z. In Always mode they are asked "for me?" first, like any words: an
        // overheard "undo that" never rewrites a field.
        if let Some(scope) = undo_scope(&self.text) {
            if self.gated && !self.for_me().await {
                return;
            }
            self.undo(scope).await;
            return;
        }
        // A how-to question about the current app is shown, not acted on (teach mode). Only
        // the user's own requests are taught: an agent's task has no one to click.
        let asked = if self.task.is_none() && teach::is_how_to(&self.text) {
            match self.teach_or_quick().await {
                Some(q) => q,
                None => return,
            }
        } else {
            None
        };
        // 3. Segment and plan. Skip what already fired mid-sentence.
        let mut work = plan_work(&segment(&self.text));
        let fired = lock(&self.shared.fired).remove(&self.utterance);
        // One task from the rules, yet two or more command verbs: the LLM splits it.
        if fired.is_none()
            && let Some(llm) = self.ctx.llm.clone()
            && let [Work::Task(only)] = work.as_slice()
            && plan::needs_llm_split(std::slice::from_ref(only), &self.text)
        {
            let split = tokio::select! {
                biased;
                () = self.cancel().cancelled() => return,
                t = plan::split_with_llm_and(&llm, &self.text, &self.cfg.instructions) => t,
            };
            if split.len() > 1 {
                work = split.into_iter().map(Work::Task).collect();
            }
        }
        if fired.is_none() {
            // A new undo task, unless a mid-sentence fire of this utterance started it.
            self.ctx.undo.lock().await.begin_task();
        }
        let undo_task = self.ctx.undo.lock().await.task();
        // Only a request planned whole, with nothing fired before it, is a skill.
        let plain = fired.is_none() && work.iter().all(|w| matches!(w, Work::Task(_)));
        let mut context_app = None;
        if let Some(f) = fired
            && let Some(Work::Task(t)) = work.first()
            && command_key(&t.text) == f.key
        {
            // The fire covers its own command only: the words said after it still go in.
            let Work::Task(t) = work.remove(0) else {
                unreachable!("matched above")
            };
            if let Some(words) = t.dictation {
                work.insert(0, after_fire(&f, words));
            }
            // Later steps work in the app the fire opened, since the final kept that fire.
            if let StepOutcome::Done {
                action: ActionKind::Open,
                label,
                ..
            } = &f.outcome
            {
                context_app = Some(OpenedApp::from_step(label, f.opened.clone()));
            }
        }
        if work.is_empty() {
            self.finish(None);
            return;
        }
        let mut windows = match list_windows(&self.shared, self.cancel()).await {
            Ok(w) => w,
            Err(None) => return,
            Err(Some(e)) => {
                let out = StepOutcome::Failed(e.to_string());
                self.shared
                    .push_outcome(self.task.as_deref(), &self.text, &out);
                self.finish(Some(&out));
                return;
            }
        };
        // 4. In Always mode, were these words for us? Hold, Tap and typed input skip this: the
        // hotkey (or the keyboard) is the signal. A how-to question that was not taught has
        // its answers already, and runs as a command.
        let quick = if asked.is_some() {
            asked
        } else if self.gated {
            match quick(
                &self.shared,
                &self.cfg,
                self.cancel(),
                self.utterance,
                &self.text,
                &windows,
            )
            .await
            {
                Ok(q) if ignored(&q) => {
                    self.ui.send(CoreMsg::Bar(rest_bar(&self.cfg)));
                    return;
                }
                Ok(q) => Some(q),
                Err(None) => return,
                // No quick answers: the picker is down or slow, and the step will say so.
                Err(Some(_)) => None,
            }
        } else {
            None
        };

        // A skill for these words on this screen replays without the decider.
        let replay = if plain {
            self.find_skill(&work, &windows, quick.as_ref()).await
        } else {
            None
        };
        let mut replaying = replay.is_some();
        let mut learned: Vec<Option<Learned>> = Vec::new();

        // 5. In order, one at a time; a step that does not land ends the plan. A Stuck step
        // the user skipped (or showed) goes on with the next.
        let n = work.len();
        let mut last = None;
        for (i, item) in work.into_iter().enumerate() {
            if self.cancel().is_cancelled() {
                break;
            }
            let (spec, pinned) = match item {
                Work::Dictate { win, label, words } => {
                    let out = self.dictate(&win, &label, &words, i, n).await;
                    let go_on = matches!(out, StepOutcome::Done { .. });
                    last = Some(out);
                    if go_on {
                        continue;
                    }
                    break;
                }
                Work::Edit(text) => match self.edit(&text, i, n).await {
                    Some(out) => {
                        let go_on = matches!(out, StepOutcome::Done { .. });
                        last = Some(out);
                        if go_on {
                            continue;
                        }
                        break;
                    }
                    // Not an edit of this buffer: a command.
                    None => (as_command(&text), None),
                },
                Work::Task(spec) => (spec, None),
                Work::TaskIn(spec, win) => (spec, Some(win)),
            };
            if i > 0 {
                match list_windows(&self.shared, self.cancel()).await {
                    Ok(w) => windows = w,
                    Err(None) => break,
                    Err(Some(_)) => {}
                }
            }
            let skill = replay
                .as_ref()
                .filter(|_| replaying)
                .and_then(|s| s.steps.get(i));
            let (out, learn) = self
                .task(
                    &spec,
                    i,
                    n,
                    &windows,
                    quick.as_ref(),
                    pinned.as_ref(),
                    &mut context_app,
                    skill,
                )
                .await;
            // Any mismatch: the normal loop from this step on.
            replaying &= learn.as_ref().is_some_and(|l| l.replayed);
            learned.push(learn);
            let go_on = matches!(
                out,
                StepOutcome::Done { .. } | StepOutcome::WouldDo { .. } | StepOutcome::Stuck { .. }
            );
            last = Some(out);
            if !go_on {
                break;
            }
        }
        if plain {
            self.learn(n, &learned, replay.as_ref(), undo_task);
        }
        self.finish(last.as_ref());
    }

    /// The skill for this request on the screen its first task starts in. Never looked up (or
    /// looked at) for an app on the blackout list.
    async fn find_skill(
        &self,
        work: &[Work],
        windows: &[WindowInfo],
        quick: Option<&QuickAnswers>,
    ) -> Option<Skill> {
        let store = self.shared.skills.as_ref()?;
        let Some(Work::Task(first)) = work.first() else {
            return None;
        };
        let Where::Win(win) = target_window(windows, first, quick, None, &self.cfg) else {
            return None;
        };
        if !self.cfg.blackout_list().allows(&win.bundle_id) {
            return None;
        }
        let app = app_key(&win);
        let has = store
            .has(&app, &self.text)
            .unwrap_or_else(|e| self.skills_error("has", &e, false));
        if !has || self.cancel().is_cancelled() {
            return None;
        }
        let snap = snapshot(&self.shared, &self.ctx, win.win, self.utterance)
            .await
            .ok()?;
        let skill = store
            .find(&app, &self.text, fingerprint(&snap))
            .unwrap_or_else(|e| self.skills_error("find", &e, None))?;
        (skill.steps.len() == work.len()).then_some(skill)
    }

    /// Records the request as a skill when every step landed on its first try and passed its
    /// check, in one app that is not on the blackout list. Never for a dry run, a stopped
    /// request, or one that hit the Stuck card or a skipped question. A request replayed in
    /// full only counts one more use.
    fn learn(&self, n: usize, learned: &[Option<Learned>], replay: Option<&Skill>, task: u64) {
        let Some(store) = self.shared.skills.as_ref() else {
            return;
        };
        if self.cfg.dry_run || self.cancel().is_cancelled() || learned.len() != n || n == 0 {
            return;
        }
        let Some(steps) = learned
            .iter()
            .map(|l| l.as_ref().filter(|l| l.verified && l.allowed))
            .collect::<Option<Vec<&Learned>>>()
        else {
            return;
        };
        let app = &steps[0].app;
        if steps.iter().any(|l| &l.app != app) {
            return;
        }
        let id = match replay {
            Some(skill) if steps.iter().all(|l| l.replayed) => match store.touch(skill.id) {
                Ok(()) => Some(skill.id),
                Err(e) => self.skills_error("touch", &e, None),
            },
            _ => {
                let Some(fp) = steps[0].fingerprint else {
                    return;
                };
                let recorded: Vec<SkillStep> = steps.iter().map(|l| l.step.clone()).collect();
                store
                    .record(app, &self.text, fp, &recorded)
                    .map(Some)
                    .unwrap_or_else(|e| self.skills_error("record", &e, None))
            }
        };
        if let Some(id) = id {
            *lock(&self.shared.recorded) = Some((task, id));
        }
    }

    /// A skills-database error: traced (never silent), and `fallback` goes on in its place.
    fn skills_error<T>(&self, op: &str, e: &SkillError, fallback: T) -> T {
        self.shared.tracer.mark(
            SKILLS_ERROR,
            Some(self.utterance),
            Some(AGENT),
            json!({"op": op, "error": e.to_string()}),
        );
        fallback
    }

    /// A how-to question: taught when the quick `kind` says question at 0.6 or more. `None`
    /// when the turn is over (taught, stopped, or not for us in Always mode); otherwise the
    /// quick answers, when there are any, for the normal path to go on with.
    async fn teach_or_quick(&self) -> Option<Option<QuickAnswers>> {
        let windows = match list_windows(&self.shared, self.cancel()).await {
            Ok(w) => w,
            Err(None) => return None,
            // The normal path lists again and says what went wrong.
            Err(Some(_)) => return Some(None),
        };
        let q = match quick(
            &self.shared,
            &self.cfg,
            self.cancel(),
            self.utterance,
            &self.text,
            &windows,
        )
        .await
        {
            Ok(q) => q,
            Err(None) => return None,
            Err(Some(_)) => return Some(None),
        };
        if self.gated && ignored(&q) {
            self.ui.send(CoreMsg::Bar(rest_bar(&self.cfg)));
            return None;
        }
        if q.kind != SpeechKind::Question || q.kind_conf < QUESTION_MIN {
            return Some(Some(q));
        }
        lock(&self.shared.fired).remove(&self.utterance);
        self.teach(&windows, &q).await;
        None
    }

    /// Teach mode: the steps are drawn in the window the question is about and the user does
    /// them. Nothing acts until "just do it"; the steps left then run as ordinary steps.
    async fn teach(&self, windows: &[WindowInfo], q: &QuickAnswers) {
        let spec = as_command(&self.text);
        let win = match target_window(windows, &spec, Some(q), None, &self.cfg) {
            Where::Win(w) => w,
            // The window in front is on the blackout list: say so, never "which window?".
            _ => match windows.iter().find(|w| w.on_screen && w.focused) {
                Some(w) => w.clone(),
                None => {
                    self.ui
                        .send(CoreMsg::Bar(bar_waiting(AGENT, copy::WHICH_WINDOW)));
                    return;
                }
            },
        };
        self.shared.card(&win);
        let line = self.shared.push_line(&self.text, StepStatus::Active);
        self.ui.set_line(Some(line));
        let failed = |out: StepOutcome| {
            self.shared
                .set_line(line, StepStatus::Failed, None, Some(AgentState::Waiting));
            self.ui.set_line(None);
            self.shared.push_outcome(None, &self.text, &out);
        };
        // Never looked at, never sent to a model.
        if !self.cfg.blackout_list().allows(&win.bundle_id) {
            let text = copy::cant_look(&win.app_name);
            self.ui.send(CoreMsg::Bar(bar_waiting(AGENT, &text)));
            failed(StepOutcome::Blocked(text));
            return;
        }
        let snap = match snapshot(&self.shared, &self.ctx, win.win, self.utterance).await {
            Ok(snap) => snap,
            Err(e) => {
                let text = e.to_string();
                self.ui.send(CoreMsg::Bar(bar_waiting(AGENT, &text)));
                failed(StepOutcome::Failed(text));
                return;
            }
        };
        let list = candidates::build(&snap, &self.text, None, self.cfg.max_pick);
        let steps = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return,
            s = teach::plan_steps_with(
                self.ctx.llm.as_deref(),
                &self.text,
                &list,
                &self.cfg.instructions,
            ) => s,
        };
        if steps.is_empty() {
            let text = copy::NOTHING_TO_SHOW.to_string();
            self.ui.send(CoreMsg::Bar(bar_waiting(AGENT, &text)));
            failed(StepOutcome::Failed(text));
            return;
        }
        *lock(&self.shared.teaching) = Some(win.win);
        let out = teach::run(&self.ctx, &win, &steps).await;
        *lock(&self.shared.teaching) = None;
        match out {
            TeachOutcome::Finished => {
                self.shared.set_line(line, StepStatus::Done, None, None);
                self.ui.set_line(None);
                self.finish(None);
            }
            TeachOutcome::Cancelled => self.ui.set_line(None),
            TeachOutcome::Blocked(text) => failed(StepOutcome::Blocked(text)),
            TeachOutcome::JustDoIt(i) => {
                self.shared.set_line(line, StepStatus::Done, None, None);
                self.ui.set_line(None);
                self.act_on(&win, &steps[i..]).await;
            }
        }
    }

    /// "Just do it": the lesson's steps left, as ordinary steps in its window, with every rule
    /// a step has (commit classes, the cursor first, Stop).
    async fn act_on(&self, win: &WindowInfo, rest: &[teach::TeachStep]) {
        self.ctx.undo.lock().await.begin_task();
        let n = rest.len();
        let mut last = None;
        for (i, step) in rest.iter().enumerate() {
            if self.cancel().is_cancelled() {
                return;
            }
            let windows = match list_windows(&self.shared, self.cancel()).await {
                Ok(w) => w,
                Err(None) => return,
                Err(Some(e)) => {
                    let out = StepOutcome::Failed(e.to_string());
                    self.shared.push_outcome(None, &step.note, &out);
                    last = Some(out);
                    break;
                }
            };
            let spec = TaskSpec {
                text: step.note.clone(),
                dictation: None,
                app_hint: None,
            };
            let (out, _) = self
                .task(&spec, i, n, &windows, None, Some(win), &mut None, None)
                .await;
            let go_on = matches!(
                out,
                StepOutcome::Done { .. } | StepOutcome::WouldDo { .. } | StepOutcome::Stuck { .. }
            );
            last = Some(out);
            if !go_on {
                break;
            }
        }
        self.finish(last.as_ref());
    }

    /// Always mode: were these words for us? Ignored, uncertain or stopped is no. A picker
    /// that does not answer says so on the bar.
    async fn for_me(&self) -> bool {
        let windows = match list_windows(&self.shared, self.cancel()).await {
            Ok(w) => w,
            Err(None) => return false,
            Err(Some(_)) => Vec::new(),
        };
        match quick(
            &self.shared,
            &self.cfg,
            self.cancel(),
            self.utterance,
            &self.text,
            &windows,
        )
        .await
        {
            Ok(q) if !ignored(&q) => true,
            Ok(_) => {
                self.ui.send(CoreMsg::Bar(rest_bar(&self.cfg)));
                false
            }
            Err(None) => false,
            Err(Some(_)) => {
                let text = copy::missing(&self.cfg.picker_name, MODELS_UP);
                self.ui.send(CoreMsg::Bar(bar_waiting(AGENT, &text)));
                false
            }
        }
    }

    /// "undo that", "undo everything", "roll back": puts back what the agent changed, newest
    /// first, and lists what it could not, on the panel and in the request's (and task's)
    /// outcomes. In a dry run it only says what it would put back.
    async fn undo(&self, scope: Scope) {
        let line = self.shared.push_line(&self.text, StepStatus::Active);
        self.ui.set_line(Some(line));
        self.ui
            .send(CoreMsg::Bar(bar_acting(AGENT, &self.text, 1, 1)));
        let (report, task) = {
            let mut log = self.ctx.undo.lock().await;
            let task = log.last_task();
            (log.rollback(&self.ctx, scope).await, task)
        };
        // A task that was rolled back is not a skill (a dry run rolled nothing back).
        if !self.cfg.dry_run
            && let (Some(task), Some(store)) = (task, self.shared.skills.as_ref())
        {
            let forget = {
                let mut recorded = lock(&self.shared.recorded);
                match *recorded {
                    Some((t, id)) if t == task => {
                        *recorded = None;
                        Some(id)
                    }
                    _ => None,
                }
            };
            // A failed forget is kept aside by the store: that skill is never replayed.
            if let Some(Err(e)) = forget.map(|id| store.forget(id)) {
                self.skills_error("forget", &e, ());
            }
        }
        self.ui.set_line(None);
        let task_id = self.task.as_deref();
        for label in &report.restored {
            let out = StepOutcome::Done {
                action: ActionKind::Type,
                label: label.clone(),
                n: 0,
                changed: true,
            };
            self.shared.push_outcome(task_id, &self.text, &out);
        }
        for label in &report.would_undo {
            let out = StepOutcome::WouldDo {
                action: ActionKind::Type,
                label: label.clone(),
                n: 0,
            };
            self.shared.push_outcome(task_id, &self.text, &out);
        }
        for label in &report.not_undone {
            let out = StepOutcome::Failed(copy::couldnt_undo(label));
            self.shared.push_outcome(task_id, &self.text, &out);
        }
        if self.cancel().is_cancelled() {
            return;
        }
        for label in &report.would_undo {
            self.shared
                .push_line(&copy::would_undo(label), StepStatus::Done);
        }
        for label in &report.not_undone {
            self.shared
                .push_line(&copy::couldnt_undo(label), StepStatus::Failed);
        }
        if report.undone == 0 && report.not_undone.is_empty() && report.would_undo.is_empty() {
            let out = StepOutcome::Failed(copy::NOTHING_TO_UNDO.to_string());
            self.shared.push_outcome(task_id, &self.text, &out);
            self.shared.set_line(line, StepStatus::Failed, None, None);
            self.shared.agent_state(AgentState::Waiting);
            self.ui
                .send(CoreMsg::Bar(bar_waiting(AGENT, copy::NOTHING_TO_UNDO)));
            return;
        }
        self.shared.set_line(line, StepStatus::Done, None, None);
        self.finish(None);
    }

    /// The bar and the card once the request is over.
    fn finish(&self, last: Option<&StepOutcome>) {
        if self.cancel().is_cancelled() {
            return;
        }
        match last {
            None | Some(StepOutcome::Done { .. } | StepOutcome::WouldDo { .. }) => {
                self.shared.agent_state(AgentState::Done);
                // A risky step that may or may not have landed: the bar keeps saying so.
                let bar = match lock(&self.cant_tell).take() {
                    Some(text) => bar_waiting(AGENT, &text),
                    None => rest_bar(&self.cfg),
                };
                self.ui.send(CoreMsg::Bar(bar));
            }
            Some(StepOutcome::Failed(text)) => {
                self.shared.agent_state(AgentState::Failed);
                self.ui.send(CoreMsg::Bar(bar_waiting(AGENT, text)));
            }
            Some(StepOutcome::Asked { .. } | StepOutcome::Cancelled) => {
                self.shared.agent_state(AgentState::Done);
            }
            Some(StepOutcome::Stuck { .. }) => {
                self.shared.agent_state(AgentState::Done);
                self.ui.send(CoreMsg::Bar(rest_bar(&self.cfg)));
            }
            // The step's own text is on the bar.
            Some(
                StepOutcome::Waiting(_)
                | StepOutcome::Blocked(_)
                | StepOutcome::NeedsForeground(_)
                | StepOutcome::Deferred,
            ) => self.shared.agent_state(AgentState::Waiting),
        }
    }

    /// One task. With `skill`, its step replays without the decider. Returns the outcome and,
    /// for a step that landed on an element, what a skill would store of it.
    #[allow(clippy::too_many_arguments)]
    async fn task(
        &self,
        spec: &TaskSpec,
        i: usize,
        n: usize,
        windows: &[WindowInfo],
        quick: Option<&QuickAnswers>,
        pinned: Option<&WindowInfo>,
        context_app: &mut Option<OpenedApp>,
        skill: Option<&SkillStep>,
    ) -> (StepOutcome, Option<Learned>) {
        let line = self.shared.push_line(&spec.text, StepStatus::Active);
        self.ui.set_line(Some(line));
        self.ui
            .send(CoreMsg::Bar(bar_acting(AGENT, &spec.text, i + 1, n)));

        let place = match pinned {
            // The window a mid-sentence step chose, while it is still on screen.
            Some(p) => windows
                .iter()
                .find(|w| w.win == p.win && w.on_screen)
                .cloned()
                .map_or(Where::Nowhere, Where::Win),
            None => target_window(windows, spec, quick, context_app.as_ref(), &self.cfg),
        };
        let found = match place {
            Where::Win(win) => Ok(win),
            Where::Nowhere => {
                self.ui
                    .send(CoreMsg::Bar(bar_waiting(AGENT, copy::WHICH_WINDOW)));
                Err(StepOutcome::Waiting(copy::WHICH_WINDOW.to_string()))
            }
            // Never the focused window instead: that would type into the wrong app.
            Where::Opened(app) => self.opened_window(&app).await,
        };
        let win = match found {
            Ok(win) => win,
            Err(out) => {
                let (status, state) = match out {
                    StepOutcome::Waiting(_) => (StepStatus::Question, Some(AgentState::Waiting)),
                    _ => (StepStatus::Failed, None),
                };
                self.shared.set_line(line, status, None, state);
                self.ui.set_line(None);
                self.shared
                    .push_outcome(self.task.as_deref(), &spec.text, &out);
                return (out, None);
            }
        };
        self.shared.card(&win);
        let intent = Intent {
            utterance: self.utterance,
            text: spec.text.clone(),
            hint: plan::hint_for(&spec.text, spec.dictation.is_some()),
            dictation: spec.dictation.clone(),
            keys: shortcut_for(&spec.text).map(str::to_string),
            phase: Phase::EndOfTurn,
        };
        let stepped = match skill {
            Some(skill) => replay_step(&self.ctx, &win, &intent, skill).await,
            None => run_step_detailed(&self.ctx, &win, &intent).await,
        };
        let learned = Learned::of(&stepped, &win, spec, &self.cfg);
        if let Some(text) = &stepped.cant_tell {
            *lock(&self.cant_tell) = Some(text.clone());
        }
        let out = stepped.out;
        // 6. A step that waited mid-sentence asks now: `run_step` at the end of the turn puts
        // up the badges itself, so a `Deferred` here only marks the line as a question.
        let (status, text) = match &out {
            StepOutcome::Done { action, label, .. } => {
                if *action == ActionKind::Open {
                    *context_app = Some(OpenedApp::from_step(label, stepped.opened));
                }
                match (&spec.dictation, *action) {
                    (Some(words), ActionKind::Type) => self.dictated(&win, label, words).await,
                    // The caret moved somewhere else: an edit no longer means the last words.
                    _ => *lock(&self.shared.dictated) = None,
                }
                (StepStatus::Done, Some(copy::step_text(*action, label)))
            }
            StepOutcome::WouldDo { action, label, .. } => {
                (StepStatus::Done, Some(copy::step_text(*action, label)))
            }
            StepOutcome::Deferred | StepOutcome::NeedsForeground(_) => (StepStatus::Question, None),
            // The user's own click did it.
            StepOutcome::Stuck { skipped: false } => (StepStatus::Done, None),
            StepOutcome::Asked { .. }
            | StepOutcome::Cancelled
            | StepOutcome::Waiting(_)
            | StepOutcome::Blocked(_)
            | StepOutcome::Failed(_)
            | StepOutcome::Stuck { skipped: true } => (StepStatus::Failed, None),
        };
        self.shared.set_line(line, status, text, None);
        self.ui.set_line(None);
        self.shared
            .push_outcome(self.task.as_deref(), &spec.text, &out);
        (out, learned)
    }

    /// After typing the user's words: a note under the field, and the words kept for edits.
    async fn dictated(&self, win: &WindowInfo, label: &str, words: &str) {
        if let Ok(snap) = snapshot(&self.shared, &self.ctx, win.win, self.utterance).await
            && let Some(field) = find_field(&snap, label)
        {
            self.ui.send(CoreMsg::OverlayDraw {
                id: self.shared.ids.next(),
                mark: Mark::Note {
                    anchor: field.frame,
                    text: copy::DICTATION_NOTE.to_string(),
                },
                ttl_ms: Some(self.cfg.mark_ttl_ms),
            });
        }
        *lock(&self.shared.dictated) = Some(Dictated {
            win: win.clone(),
            label: label.to_string(),
            text: words.to_string(),
        });
    }

    /// A voice edit of the last dictation. `None` when it is not an edit of that text, so it
    /// runs as a command instead.
    async fn edit(&self, text: &str, i: usize, n: usize) -> Option<StepOutcome> {
        let op = parse_edit(text)?;
        let last = lock(&self.shared.dictated).clone()?;
        let after = try_apply(&last.text, &op)?;

        let line = self.shared.push_line(text, StepStatus::Active);
        self.ui.set_line(Some(line));
        self.ui
            .send(CoreMsg::Bar(bar_acting(AGENT, text, i + 1, n)));
        let out = self.apply_edit(&last, &after).await;
        let status = match out {
            StepOutcome::Done { .. } => StepStatus::Done,
            _ => StepStatus::Failed,
        };
        self.shared.set_line(line, status, None, None);
        self.ui.set_line(None);
        Some(out)
    }

    async fn apply_edit(&self, last: &Dictated, after: &str) -> StepOutcome {
        if !self.checkpoint().await {
            return StepOutcome::Cancelled;
        }
        self.ctx.undo.lock().await.begin_step();
        if !self.cfg.blackout_list().allows(&last.win.bundle_id) {
            let text = copy::blackout(&last.win.app_name);
            self.ui.send(CoreMsg::Bar(bar_waiting(AGENT, &text)));
            return StepOutcome::Blocked(text);
        }
        let (back, typed) = keystrokes(&last.text, after);
        // For rollback, the field's value as read before the deletes: never rebuilt from the
        // buffer (the caret need not be at the end). `Some(None)`: it could not be read.
        let before = if back > 0 && !typed.is_empty() {
            let read = snapshot(&self.shared, &self.ctx, last.win.win, self.utterance).await;
            Some(
                read.ok()
                    .and_then(|snap| find_field(&snap, &last.label).and_then(|f| f.value.clone())),
            )
        } else {
            None
        };
        let span = self.action_span(&last.label).attr("deletes", json!(back));
        let keyed = self
            .keys(&last.win, &last.label, back, before, &typed, false)
            .await;
        if typed.is_empty() && keyed.deletes > 0 {
            // Only keys went out: nothing recorded the field's value, so it cannot be put back.
            self.ctx.undo.lock().await.push(UndoEntry {
                win: last.win.win,
                bundle_id: last.win.bundle_id.clone(),
                kind: UndoKind::Irreversible(last.label.clone()),
            });
        }
        // The buffer is what the field holds now: only the keys that landed count.
        let now = if keyed.typed {
            after.to_string()
        } else {
            drop_last_chars(&last.text, keyed.deletes)
        };
        if let Some(d) = lock(&self.shared.dictated).as_mut() {
            d.text = now;
        }
        end_span(span, &keyed);
        keyed.end(&last.label)
    }

    /// Types the words said after a mid-sentence step into the field that step chose. Like an
    /// edit, it asks no model: the field is already known.
    async fn dictate(
        &self,
        win: &WindowInfo,
        label: &str,
        words: &str,
        i: usize,
        n: usize,
    ) -> StepOutcome {
        let line = self.shared.push_line(words, StepStatus::Active);
        self.ui.set_line(Some(line));
        self.ui
            .send(CoreMsg::Bar(bar_acting(AGENT, words, i + 1, n)));
        self.shared.card(win);
        self.ctx.undo.lock().await.begin_step();
        let out = if !self.checkpoint().await {
            StepOutcome::Cancelled
        } else if !self.cfg.blackout_list().allows(&win.bundle_id) {
            let text = copy::blackout(&win.app_name);
            self.ui.send(CoreMsg::Bar(bar_waiting(AGENT, &text)));
            StepOutcome::Blocked(text)
        } else {
            let span = self.action_span(label);
            let keyed = self.keys(win, label, 0, None, words, true).await;
            end_span(span, &keyed);
            keyed.end(label)
        };
        let (status, text) = match &out {
            StepOutcome::Done { action, .. } => {
                self.dictated(win, label, words).await;
                (StepStatus::Done, Some(copy::step_text(*action, label)))
            }
            _ => (StepStatus::Failed, None),
        };
        self.shared.set_line(line, status, text, None);
        self.ui.set_line(None);
        self.shared.push_outcome(self.task.as_deref(), words, &out);
        out
    }

    /// The `driver.action` span of an edit or a dictation.
    fn action_span(&self, label: &str) -> SpanGuard {
        self.shared
            .tracer
            .start(names::DRIVER_ACTION)
            .utterance(self.utterance)
            .agent(AGENT)
            .attr("action", json!("type"))
            .attr("label", json!(label))
            .attr("agent", json!(AGENT))
    }

    /// Stop and the pause gate get their say. False when stopped.
    async fn checkpoint(&self) -> bool {
        tokio::select! {
            biased;
            () = self.cancel().cancelled() => return false,
            () = self.shared.gate.wait() => {}
        }
        !self.cancel().is_cancelled()
    }

    /// Sends `back` deletes, then types `typed` into the field labelled `label`: one driver
    /// call each. Before every call Stop and the pause gate get their say, so a stop lands
    /// between two keys, and a key the app did not take ends the run. With `show`, the ghost
    /// cursor is drawn at the field and glides before the words go in, like any step's action.
    /// Typed words are logged for rollback with the field's value from before the keys
    /// (`before`, when the caller read it before its deletes; otherwise read here) and the value
    /// they left, both as read. A value that could not be read is logged as something that
    /// cannot be undone.
    #[allow(clippy::too_many_arguments)]
    async fn keys(
        &self,
        win: &WindowInfo,
        label: &str,
        back: usize,
        before: Option<Option<String>>,
        typed: &str,
        show: bool,
    ) -> Keyed {
        let s = self.shared.session.as_str();
        let d = &self.shared.driver;
        let mut keyed = Keyed {
            deletes: 0,
            typed: false,
            stop: None,
        };
        let refused = || KeyStop::Failed(copy::keys_not_delivered(&win.app_name));
        for _ in 0..back {
            if !self.checkpoint().await {
                keyed.stop = Some(KeyStop::Cancelled);
                return keyed;
            }
            match d.press_keys(s, win.win, DELETE_KEY).await {
                Ok(o) if o.ok => keyed.deletes += 1,
                Ok(_) => {
                    keyed.stop = Some(refused());
                    return keyed;
                }
                Err(e) => {
                    keyed.stop = Some(KeyStop::Failed(e.to_string()));
                    return keyed;
                }
            }
        }
        if typed.is_empty() {
            return keyed;
        }
        if !self.checkpoint().await {
            keyed.stop = Some(KeyStop::Cancelled);
            return keyed;
        }
        let field = match snapshot(&self.shared, &self.ctx, win.win, self.utterance).await {
            Ok(snap) => find_field(&snap, label)
                .map(|f| {
                    let was = before.unwrap_or_else(|| f.value.clone());
                    (
                        ElementRef::from_element(snap.info.win, f),
                        f.frame,
                        Selector::of(f),
                        was,
                    )
                })
                .ok_or_else(|| DriverError::NotFound(label.to_string())),
            Err(e) => Err(e),
        };
        let (field, frame, sel, was) = match field {
            Ok(f) => f,
            Err(e) => {
                keyed.stop = Some(KeyStop::Failed(e.to_string()));
                return keyed;
            }
        };
        // The snapshot took a round trip, and a Stop may have landed meanwhile: never draw
        // after "Stopped".
        if self.cancel().is_cancelled() {
            keyed.stop = Some(KeyStop::Cancelled);
            return keyed;
        }
        // Show it before it lands: the cursor at the field, then the glide. From here on every
        // way out that types nothing clears the cursor, so it never lingers where nothing landed.
        let cursor = show.then(|| self.ids_next());
        if let Some(id) = cursor {
            self.draw_typing_cursor(id, label, frame.center());
            tokio::select! {
                biased;
                () = self.cancel().cancelled() => {
                    self.clear_cursor(cursor);
                    keyed.stop = Some(KeyStop::Cancelled);
                    return keyed;
                }
                () = sleep(Duration::from_millis(glide_ms(self.cfg.cursor_speed_ms))) => {}
            }
        }
        // Look once more before the words go in.
        let held = self.shared.gate.is_paused();
        if !self.checkpoint().await {
            self.clear_cursor(cursor);
            keyed.stop = Some(KeyStop::Cancelled);
            return keyed;
        }
        if let (Some(id), true) = (cursor, held) {
            // Held by a pause: the cursor's TTL may have run out. Redraw it in place.
            self.draw_typing_cursor(id, label, frame.center());
        }
        match d.type_text(s, &field, typed).await {
            Ok(o) if o.ok => {
                keyed.typed = true;
                // What the words left in the field, read back (after the commit point: a read).
                let now = snapshot(&self.shared, &self.ctx, win.win, self.utterance)
                    .await
                    .ok()
                    .and_then(|snap| {
                        snap.elements
                            .iter()
                            .find(|e| e.token == field.token)
                            .or_else(|| sel.find_unique(&snap))
                            .and_then(|e| e.value.clone())
                    });
                let kind = match (was, now) {
                    (Some(before), Some(after)) => UndoKind::ValueChange {
                        target: field.clone(),
                        sel,
                        before,
                        after,
                    },
                    _ => UndoKind::Irreversible(label.to_string()),
                };
                self.ctx.undo.lock().await.push(UndoEntry {
                    win: field.win,
                    bundle_id: win.bundle_id.clone(),
                    kind,
                });
            }
            Ok(_) => {
                self.clear_cursor(cursor);
                keyed.stop = Some(refused());
            }
            Err(e) => {
                self.clear_cursor(cursor);
                keyed.stop = Some(KeyStop::Failed(e.to_string()));
            }
        }
        keyed
    }

    fn ids_next(&self) -> u64 {
        self.shared.ids.next()
    }

    /// Takes down a typing cursor whose words never went in.
    fn clear_cursor(&self, cursor: Option<u64>) {
        if let Some(id) = cursor {
            self.ui.send(CoreMsg::OverlayClear { id: Some(id) });
        }
    }

    /// The ghost cursor at a field the user's words are about to go into.
    fn draw_typing_cursor(&self, id: u64, label: &str, (x, y): (f64, f64)) {
        self.ui.send(CoreMsg::OverlayDraw {
            id,
            mark: Mark::GhostCursor {
                agent: AGENT.to_string(),
                x,
                y,
                label: format!("{AGENT} · {}", copy::step_text(ActionKind::Type, label)),
                state: AgentState::Working,
            },
            ttl_ms: Some(self.cfg.mark_ttl_ms),
        });
        self.shared.tracer.mark(
            names::OVERLAY_SHOWN,
            Some(self.utterance),
            Some(AGENT),
            json!({"mark": "ghost_cursor", "action": ActionKind::Type, "label": label}),
        );
    }

    /// Waits for a window of `app`, which an earlier step of this request opened. Polls the
    /// windows (stop ends the wait at once) for up to `OPEN_WAIT`. A pause holds the clock: the
    /// wait does not run out while the user talks over it.
    async fn opened_window(&self, app: &OpenedApp) -> Result<WindowInfo, StepOutcome> {
        let mut deadline = Instant::now() + OPEN_WAIT;
        loop {
            tokio::select! {
                biased;
                () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
                () = sleep(OPEN_POLL) => {}
            }
            if self.shared.gate.is_paused() {
                let held = Instant::now();
                if !self.checkpoint().await {
                    return Err(StepOutcome::Cancelled);
                }
                deadline += held.elapsed();
            }
            match list_windows(&self.shared, self.cancel()).await {
                Ok(windows) => {
                    if let Some(w) = opened_front_window(&windows, app) {
                        return Ok(w.clone());
                    }
                }
                Err(None) => return Err(StepOutcome::Cancelled),
                // A failed listing is one more try.
                Err(Some(_)) => {}
            }
            if Instant::now() >= deadline {
                // A pause that began while that listing was out has not been counted yet: hold
                // for it (the loop's top) rather than run out while the user talks.
                if self.shared.gate.is_paused() {
                    continue;
                }
                return Err(StepOutcome::Failed(copy::opened_no_window(&app.app)));
            }
        }
    }
}

/// What a skill would store of one task's step.
struct Learned {
    /// The app's key (`skills::app_key`).
    app: String,
    /// The window's app is not on the blackout list.
    allowed: bool,
    step: SkillStep,
    verified: bool,
    fingerprint: Option<u64>,
    replayed: bool,
}

impl Learned {
    /// `None` unless the step landed on an element (a click, a typing, a scroll, a shortcut).
    fn of(stepped: &Stepped, win: &WindowInfo, spec: &TaskSpec, cfg: &PilotConfig) -> Option<Self> {
        let StepOutcome::Done { action, .. } = &stepped.out else {
            return None;
        };
        let sel = stepped.sel.clone()?;
        Some(Self {
            app: app_key(win),
            allowed: cfg.blackout_list().allows(&win.bundle_id),
            step: SkillStep {
                action: *action,
                role: sel.role,
                label: sel.label,
                path: sel.path,
                text: *action == ActionKind::Type && spec.dictation.is_some(),
                class: stepped.class,
                confirmed: stepped.confirmed,
            },
            verified: stepped.verified,
            fingerprint: stepped.fingerprint,
            replayed: stepped.replayed,
        })
    }
}

/// Why a run of keys ended early.
enum KeyStop {
    Cancelled,
    Failed(String),
}

/// What a run of keys did.
struct Keyed {
    /// Deletes that landed.
    deletes: usize,
    /// The text went in.
    typed: bool,
    stop: Option<KeyStop>,
}

impl Keyed {
    fn end(self, label: &str) -> StepOutcome {
        match self.stop {
            None => StepOutcome::Done {
                action: ActionKind::Type,
                label: label.to_string(),
                n: 0,
                changed: true,
            },
            Some(KeyStop::Cancelled) => StepOutcome::Cancelled,
            Some(KeyStop::Failed(text)) => StepOutcome::Failed(text),
        }
    }
}

fn end_span(span: SpanGuard, keyed: &Keyed) {
    let span = span.attr("landed", json!(keyed.deletes));
    match &keyed.stop {
        None => span.end(),
        Some(KeyStop::Cancelled) => span.attr("cancelled", json!(true)).end(),
        Some(KeyStop::Failed(e)) => span.attr("error", json!(e)).end(),
    }
}

/// `text` without its last `n` characters.
fn drop_last_chars(text: &str, n: usize) -> String {
    let keep = text.chars().count().saturating_sub(n);
    text.chars().take(keep).collect()
}

/// What is left of a task whose command already fired mid-sentence: its words.
/// - The fire landed on a text field: the words go straight into it.
/// - It landed on anything else in a window (a row, a tab): a dictation step in that window,
///   so the picker finds the field and the commit rules and the cursor run as usual. The words
///   never go into the row itself.
/// - It chose no element (it opened an app, or scrolled): where a lone dictation goes.
fn after_fire(f: &Fired, words: String) -> Work {
    let dictation = || TaskSpec {
        text: words.clone(),
        dictation: Some(words.clone()),
        app_hint: None,
    };
    match &f.outcome {
        StepOutcome::Done {
            action: ActionKind::Click | ActionKind::Select | ActionKind::Type,
            label,
            ..
        } => {
            if f.role.as_deref().is_some_and(is_text_role) {
                Work::Dictate {
                    win: f.win.clone(),
                    label: label.clone(),
                    words,
                }
            } else {
                Work::TaskIn(dictation(), f.win.clone())
            }
        }
        _ => Work::Task(dictation()),
    }
}

// ---------------------------------------------------------------- helpers

/// Waits for every token in `after`. False when `cancel` fires first.
async fn wait_all(after: &[CancellationToken], cancel: &CancellationToken) -> bool {
    for f in after {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return false,
            () = f.cancelled() => {}
        }
    }
    !cancel.is_cancelled()
}

/// The windows, or `Err(None)` when cancelled.
async fn list_windows(
    shared: &Shared,
    cancel: &CancellationToken,
) -> Result<Vec<WindowInfo>, Option<DriverError>> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(None),
        r = shared.driver.list_windows() => r.map_err(Some),
    }
}

async fn snapshot(
    shared: &Shared,
    ctx: &AgentCtx,
    win: WindowRef,
    utterance: u64,
) -> Result<WindowSnapshot, DriverError> {
    let span = shared
        .tracer
        .start(names::DRIVER_SNAPSHOT)
        .utterance(utterance)
        .agent(AGENT);
    let out = shared.driver.snapshot(&ctx.session, win).await;
    match &out {
        Ok(s) => span.attr("elements", json!(s.elements.len())).end(),
        Err(e) => span.attr("error", json!(e.to_string())).end(),
    }
    out
}

/// The field the user's words went into: by label, the focused one first.
fn find_field<'a>(snap: &'a WindowSnapshot, label: &str) -> Option<&'a Element> {
    let mut same = snap.elements.iter().filter(|e| e.label == label);
    let first = same.clone().next();
    same.find(|e| e.focused).or(first)
}

/// The quick bundle about `text`, with the titles of the windows it may mean. `Err(None)` when
/// cancelled. Never holds a decide open past the timeout or a stop.
async fn quick(
    shared: &Shared,
    cfg: &PilotConfig,
    cancel: &CancellationToken,
    utterance: u64,
    text: &str,
    windows: &[WindowInfo],
) -> Result<QuickAnswers, Option<DecideError>> {
    let blackout = cfg.blackout_list();
    let allowed: Vec<&WindowInfo> = windows
        .iter()
        .filter(|w| w.on_screen && blackout.allows(&w.bundle_id))
        .collect();
    let mut titles: Vec<String> = Vec::new();
    for w in &allowed {
        if !w.title.is_empty() && !titles.contains(&w.title) {
            titles.push(w.title.clone());
        }
    }
    let screen = allowed
        .iter()
        .find(|w| w.focused)
        .map(|w| format!("App: {} — window \"{}\"", w.app_name, w.title))
        .unwrap_or_default();
    let options = BTreeMap::new();
    let input = DecideInput {
        transcript: text,
        utterance,
        window_titles: &titles,
        options: &options,
        screen_text: &screen,
    };
    let timeout = sleep(Duration::from_millis(u64::from(cfg.decide_timeout_ms)));
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(None),
        () = timeout => Err(Some(DecideError::Timeout)),
        r = shared.router.decide(input) => r.map(|d| d.quick).map_err(Some),
    }
}

/// Not for the pilot: `for_me` under the bar, or chatter the model is sure of.
fn ignored(q: &QuickAnswers) -> bool {
    q.for_me < FOR_ME_MIN || (q.kind == SpeechKind::Chatter && q.kind_conf >= CHATTER_MIN)
}

/// Where a task runs.
enum Where {
    Win(WindowInfo),
    /// The app an earlier step opened has no window yet: wait for one.
    Opened(OpenedApp),
    /// No window fits.
    Nowhere,
}

/// Where a task runs:
/// 1. the front window of the running app its words name (matched through `app_candidates`);
/// 2. the front window of the app an earlier step of this request opened, once it has one;
/// 3. the window a quick `window` answer names at 0.6 or more;
/// 4. the focused, on-screen window that is not blacked out.
///
/// A named or opened app never falls through to the focused window: that would act in the
/// wrong app. A named app on the blackout list still wins: the step then says it does not look
/// there. The one exception is "open X" itself ("open", "launch", "switch to"): it needs no
/// window of X, so a running X with no on-screen window resolves like an X that is not running.
fn target_window(
    windows: &[WindowInfo],
    spec: &TaskSpec,
    quick: Option<&QuickAnswers>,
    context_app: Option<&OpenedApp>,
    cfg: &PilotConfig,
) -> Where {
    let blackout = cfg.blackout_list();
    let allowed = |w: &&WindowInfo| w.on_screen && blackout.allows(&w.bundle_id);
    if let Some(app) = spec
        .app_hint
        .as_deref()
        .and_then(|hint| named_app(windows, hint))
    {
        match front_window(windows, &app) {
            Some(w) => return Where::Win(w.clone()),
            None if is_open_form(&spec.text) => {}
            None => {
                return match context_app.filter(|c| c.is_named(&app)) {
                    Some(c) => Where::Opened(c.clone()),
                    None => Where::Nowhere,
                };
            }
        }
    }
    if let Some(app) = context_app {
        return match opened_front_window(windows, app) {
            Some(w) => Where::Win(w.clone()),
            None => Where::Opened(app.clone()),
        };
    }
    if let Some((title, p)) = quick.and_then(|q| q.window.as_ref())
        && *p >= WINDOW_MIN
        && let Some(w) = windows.iter().filter(allowed).find(|w| w.title == *title)
    {
        return Where::Win(w.clone());
    }
    windows
        .iter()
        .filter(allowed)
        .find(|w| w.focused)
        .cloned()
        .map_or(Where::Nowhere, Where::Win)
}

/// The running app `hint` names, if any. An empty name leads the list, so an app only wins
/// when some word of the hint matches it.
fn named_app(windows: &[WindowInfo], hint: &str) -> Option<String> {
    let mut apps = vec![String::new()];
    for w in windows {
        if !apps.contains(&w.app_name) {
            apps.push(w.app_name.clone());
        }
    }
    let (_, best) = app_candidates(&apps, hint, 1).into_iter().next()?;
    (!best.is_empty()).then_some(best)
}

/// An app's front window: its focused one, else its first on-screen one, matching its name in
/// any case. Never an off-screen window: cua lists off-screen helpers for running apps
/// (`cua-driver-mcp.md` §3).
fn front_window<'a>(windows: &'a [WindowInfo], app: &str) -> Option<&'a WindowInfo> {
    let mine = || {
        windows
            .iter()
            .filter(move |w| w.on_screen && w.app_name.eq_ignore_ascii_case(app))
    };
    mine().find(|w| w.focused).or_else(|| mine().next())
}

/// The front window of an app a step opened. The window `open_app` returned decides: that
/// window itself, else the process's focused or first on-screen window. Only without one (the
/// app was already running) does the name decide.
fn opened_front_window<'a>(windows: &'a [WindowInfo], app: &OpenedApp) -> Option<&'a WindowInfo> {
    let by_pid = app.win.as_ref().filter(|o| o.win.pid > 0).and_then(|o| {
        let mine = || {
            windows
                .iter()
                .filter(move |w| w.on_screen && w.win.pid == o.win.pid)
        };
        mine()
            .find(|w| w.win == o.win)
            .or_else(|| mine().find(|w| w.focused))
            .or_else(|| mine().next())
    });
    by_pid.or_else(|| front_window(windows, &app.app))
}

/// "open X", "launch X" or "switch to X": a task that brings an app up.
fn is_open_form(text: &str) -> bool {
    let w = words(text);
    w.starts_with("open ") || w.starts_with("launch ") || w.starts_with("switch to ")
}

/// Tasks and edits in the order said.
fn plan_work(spans: &[Span]) -> Vec<Work> {
    let mut work = Vec::new();
    for run in spans.split_inclusive(|s| s.label == SpanLabel::Edit) {
        let (tasks, edit) = match run.split_last() {
            Some((last, rest)) if last.label == SpanLabel::Edit => (rest, Some(last)),
            _ => (run, None),
        };
        work.extend(plan::split(tasks).into_iter().map(Work::Task));
        if let Some(edit) = edit {
            work.push(Work::Edit(edit.text.clone()));
        }
    }
    work
}

/// An edit that does not apply, as a command.
fn as_command(text: &str) -> TaskSpec {
    plan::split(&[Span {
        label: SpanLabel::Command,
        text: text.to_string(),
    }])
    .into_iter()
    .next()
    .unwrap_or_else(|| TaskSpec {
        text: text.to_string(),
        dictation: None,
        app_hint: None,
    })
}

/// The first command span's text, without a dangling connector.
fn first_command(text: &str) -> Option<String> {
    segment(text)
        .into_iter()
        .find(|s| s.label == SpanLabel::Command)
        .map(|s| {
            plan::split(std::slice::from_ref(&s))
                .into_iter()
                .next()
                .map_or(s.text, |t| t.text)
        })
}

/// Lower case, no punctuation, single spaces.
fn words(text: &str) -> String {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_stop(text: &str) -> bool {
    STOP_WORDS.contains(&words(text).as_str())
}

fn is_resume(text: &str) -> bool {
    RESUME_WORDS.contains(&words(text).as_str())
}

fn is_just_do_it(text: &str) -> bool {
    words(text) == JUST_DO_IT
}

/// Where the bar rests: listening in Always mode, a dot otherwise.
fn rest_bar(cfg: &PilotConfig) -> BarState {
    match cfg.listen_mode {
        ListenMode::Always => bar_listening(""),
        ListenMode::Hold | ListenMode::Tap => bar_idle(),
    }
}
