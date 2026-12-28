//! The conversation controller: turns speech, typing and hotkeys into agent steps.
//!
//! One loop owns the conversation: utterances, the turn end, stop and barge-in. It never waits
//! on a model or the driver, so Esc Esc is handled the moment it arrives. The work runs in
//! tasks:
//!
//! - A **turn** runs the request at the end of the turn: the `for_me` gate (Always mode only),
//!   then the task loop in agent "A" ([`crate::drive`]).
//!
//! **Single flight.** Every task first waits for every task started before it, so one request
//! runs at a time. Within a request whose tasks span apps, one agent per app (A, B, …) works
//! side by side, each in its own driver session with its own token, pause gate, inbox and undo
//! log (`agents`). An agent takes a window's lease before it works there.
//! It gives back the window it left.
//! The user's own clicks, keys and scrolling never pause an agent.
//! It reads a window they touched again before it acts there.
//! A step the app refuses
//! in the background borrows the screen only after the user's yes, and always gives it back.
//!
//! **Focus.** Only an interactive user asking to open something can bring it forward,
//! once the turn ends. Probes, automatic launches, parallel agents and tagged tasks use
//! background input. Nothing moves the user's cursor.
//!
//! **Skills.** A request whose every step passed its check is stored as a skill; the same
//! request on the same screen replays it without the decider, through the same commit rules,
//! cursor, gate and stop.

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
use wingsuit_hands::{Driver, DriverError};
use wingsuit_llm::router::{LlmRole, LlmRouter};
use wingsuit_proto::messages::{
    ActivityKind, AgentDot, AgentState, BarFeedback, BarKind, BarState, CoreMsg, HotkeyAction,
    Mark, StepLine, StepStatus, TaskState,
};
use wingsuit_proto::screen::{ActionKind, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{Tracer, names};

use crate::agent::{AgentCtx, AgentInput, Asks};
use crate::agents::{AgentManager, Leased};
use crate::answer::{AskReply, parse_answer};
use crate::checkpoint::{Checkpoint, Saved};
use crate::config::{ListenMode, PilotConfig};
use crate::copy;
use crate::crew;
use crate::drive;
use crate::events::{PilotEvent, TaskTag};
use crate::facts::MacFacts;
use crate::files::Files;
use crate::gate::PauseGate;
use crate::notice::NoticeUi;
use crate::risk::RiskCategory;
use crate::skills::SkillStore;
use crate::status::{AgentStatus, PanelGoal, PilotStatus, Progress, TASK_HISTORY, TaskRecord};
use crate::step::{self, StepOutcome};
use crate::sysprompt;
use crate::text::words;
use crate::ui::{
    MarkIds, NullUi, UiOut, bar_agents, bar_answer, bar_driving, bar_idle, bar_listening,
    bar_paused, bar_problem, bar_thinking, bar_waiting,
};
use crate::verify;
use crate::verify::CaptureGate;
use crate::vision::Ocr;
use crate::web::{self, OpenMode, Opener};

mod resume;
mod task_input;

/// The agent every request starts on. A request the agent shares adds B, C, … (`crew`).
const AGENT: &str = "A";
/// Events that may queue before senders wait.
const EVENTS: usize = 64;
/// How long a turn end waits for the utterance's final transcript, whatever its words: a late
/// correction ("Open Wordle" … "and win it") is never cut off by a guess at what was meant.
const FINAL_WAIT: Duration = Duration::from_millis(1_600);
/// Below this `for_me`, an utterance in Always mode is not for the pilot. Deliberately low:
/// Kev's `for_me` sits at 0.43–0.70 whatever is said (`systemone.md` §8 item 2). Raise it only
/// when `evals/quick/` shows a model that separates the cases.
const FOR_ME_MIN: f32 = 0.3;
/// At or above this, a `chatter` answer means the utterance is not for the pilot.
const CHATTER_MIN: f32 = 0.7;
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
/// How often `idle` looks again.
const IDLE_TICK: Duration = Duration::from_millis(1);
/// A wait that never ends in practice.
const FAR: Duration = Duration::from_secs(3600);

// ---------------------------------------------------------------- public face

/// What the pilot needs. `llm` is the LLM router the agent loop runs on; the core swaps it
/// while the pilot runs (consent, local-only mode, model settings), and each request takes the
/// one current when it starts. `ocr` reads windows with a thin accessibility tree. `skills` is
/// the skills database, for the notes about apps (`notes`) and the checkpoints of running tasks
/// (`checkpoint`): nothing records or replays skills while every request goes to the agent loop.
pub struct PilotDeps {
    pub driver: Arc<dyn Driver>,
    pub router: Arc<Router>,
    pub ui: Arc<dyn UiOut>,
    pub tracer: Tracer,
    pub cfg: Arc<PilotConfig>,
    pub llm: Option<watch::Receiver<Arc<LlmRouter>>>,
    pub ocr: Option<Arc<dyn Ocr>>,
    pub skills: Option<Arc<SkillStore>>,
    /// Facts about this Mac, for questions answered at once and the loop's `<this_mac>`.
    pub facts: Option<Arc<dyn MacFacts>>,
}

pub struct PilotHandle {
    pub tx: mpsc::Sender<PilotEvent>,
    pub status: watch::Receiver<PilotStatus>,
    pub join: JoinHandle<()>,
    agents: Arc<AgentManager>,
}

impl PilotHandle {
    /// The agent manager the pilot's agents share (who is live, window leases, pauses). For
    /// tests that need a window held, or waited for, outside a request; nothing else should
    /// take leases behind the pilot's back.
    #[doc(hidden)]
    pub fn agents(&self) -> &Arc<AgentManager> {
        &self.agents
    }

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
        Pilot::spawn_opening(deps, None)
    }

    /// [`Pilot::spawn`] with `opener`: a request that only opens a web page goes straight to
    /// the browser (`web`). Without one, it is a step like any other.
    pub fn spawn_opening(deps: PilotDeps, opener: Option<Arc<dyn Opener>>) -> PilotHandle {
        Pilot::spawn_finding(deps, opener, None)
    }

    /// [`Pilot::spawn_opening`] with `files`: "open that X file" is found in the user's folders
    /// and opened too (`files`).
    pub fn spawn_finding(
        deps: PilotDeps,
        opener: Option<Arc<dyn Opener>>,
        files: Option<Arc<dyn Files>>,
    ) -> PilotHandle {
        let PilotDeps {
            driver,
            router,
            ui,
            tracer,
            cfg,
            llm,
            ocr,
            skills,
            facts,
        } = deps;
        let (tx, rx) = mpsc::channel(EVENTS);
        let (status_tx, status) = watch::channel(PilotStatus::default());
        let (internal_tx, internal_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            driver,
            router,
            ui: Arc::new(NoticeUi::new(ui)),
            tracer,
            agents: Arc::new(AgentManager::new(cfg.max_agents, CancellationToken::new())),
            ids: Arc::new(MarkIds::default()),
            status: status_tx,
            board: Mutex::new(Board::default()),
            last_bar: Mutex::new(None),
            group: Mutex::new(None),
            last_agents: Mutex::new(Vec::new()),
            last_apps: Mutex::new(Vec::new()),
            addressed: Mutex::new(None),
            borrowing: Mutex::new(Vec::new()),
            shell: watch::channel(true).0,
            llm,
            ocr,
            facts,
            opener,
            files,
            asks: Arc::default(),
            capture: Mutex::default(),
            trees: Arc::default(),
            unfinished: Mutex::new(
                skills
                    .as_ref()
                    .filter(|_| !cfg.headless)
                    .and_then(|store| store.checkpoints().ok())
                    .unwrap_or_default(),
            ),
            store: skills,
            closing: AtomicBool::new(false),
            drive_ask: Mutex::new(None),
            worked: Mutex::default(),
            steering: Mutex::default(),
            internal: internal_tx.clone(),
            mouse: Mutex::default(),
            always_allow_input: watch::channel(cfg.always_allow_mouse_keyboard).0,
            mouse_ask: tokio::sync::Mutex::new(()),
        });
        shared.offer();
        let agents = shared.agents.clone();
        let controller = Controller {
            shared,
            cfg,
            rx,
            internal_tx,
            internal_rx,
            running: Vec::new(),
            next_id: 0,
            utt: None,
            pending: None,
            typed_seq: 0,
            stop_unadopted: false,
            barged: false,
            stopping: 0,
            busy: false,
            offered: false,
            resuming: None,
        };
        let join = tokio::spawn(controller.run());
        PilotHandle {
            tx,
            status,
            join,
            agents,
        }
    }
}

// ---------------------------------------------------------------- shared state

/// The status, plus a generation that changes when a new request starts, so a line handed out
/// for an older request is never updated in the new one.
#[derive(Default)]
struct Board {
    status: PilotStatus,
    generation: u64,
}

impl Board {
    fn clear_agents(&mut self) {
        self.generation += 1;
        self.status.agents.clear();
        self.status.progress.clear();
    }

    fn assign_share(&mut self, name: &str, share: &crew::Share) {
        self.status.progress.remove(name);
        let card = Shared::agent(&mut self.status, name);
        card.goal = Some(PanelGoal::new(&share.goal));
        card.win = None;
        card.app.clear();
        card.title.clear();
    }
}

#[derive(Debug, Clone)]
struct LineRef {
    generation: u64,
    agent: String,
    idx: usize,
}

/// What the loop and its tasks share.
struct Shared {
    driver: Arc<dyn Driver>,
    router: Arc<Router>,
    ui: Arc<dyn UiOut>,
    tracer: Tracer,
    /// Who is working: sessions, tokens, pause gates, inboxes and window leases.
    agents: Arc<AgentManager>,
    ids: Arc<MarkIds>,
    status: watch::Sender<PilotStatus>,
    board: Mutex<Board>,
    /// The last bar an agent asked for, shown again when it resumes.
    last_bar: Mutex<Option<BarState>>,
    /// The agents working on one request side by side, while they do.
    group: Mutex<Option<Arc<Group>>>,
    /// The agents the last request ran on, when it ran on more than one: "undo that" means the
    /// one the user last addressed, else it asks which.
    last_agents: Mutex<Vec<String>>,
    /// The app each of those agents worked in, for "the Numbers one".
    last_apps: Mutex<Vec<(String, String)>>,
    /// The agent the user last answered, resumed or touched the window of.
    addressed: Mutex<Option<String>>,
    /// Agents waiting for a yes to borrow the screen, oldest first.
    borrowing: Mutex<Vec<(String, u64)>>,
    /// A shell is attached to show the overlay and take a Stop (`PilotEvent::Shell`). Agents
    /// watch it: a question open when it leaves ends at once.
    shell: watch::Sender<bool>,
    /// The current LLM router (`None`: no LLM paths).
    llm: Option<watch::Receiver<Arc<LlmRouter>>>,
    ocr: Option<Arc<dyn Ocr>>,
    facts: Option<Arc<dyn MacFacts>>,
    /// Opens web pages by rule (`web`); without it there is no such rule.
    opener: Option<Arc<dyn Opener>>,
    /// The person's folders, for the agent's file tool.
    files: Option<Arc<dyn Files>>,
    /// The numbered asks open now: a number said or typed answers the most recent one.
    asks: Arc<Asks>,
    /// The latest request's capture state, with its utterance.
    capture: Mutex<(u64, Arc<CaptureGate>)>,
    /// Which apps' trees were measured to leave words out.
    trees: Arc<crate::agent::Trees>,
    /// Where the notes about apps and sites, and the user's running tasks, are kept.
    store: Option<Arc<SkillStore>>,
    /// The tasks a crash or a restart cut off, the latest last, with their rows.
    unfinished: Mutex<Vec<(i64, Saved)>>,
    /// Wingsuit is quitting with a task at work: that task can go on after the next start.
    closing: AtomicBool,
    /// The task loop's question, while it waits for the user's reply: the next request answers
    /// it and the loop goes on with the same goal.
    drive_ask: Mutex<Option<DriveAsk>>,
    /// The tabs Wingsuit opened lately, by the page asked for: asked again, it works that tab.
    worked: Mutex<web::Worked>,
    /// The task loops of the user's own requests that run now, by seat (see `Steering`).
    steering: Mutex<HashMap<u64, Steer>>,
    /// To the controller: words a loop took but never read go back as a request.
    internal: mpsc::UnboundedSender<Internal>,
    /// The windows the person lent their mouse for, and the ones they kept it for a moment ago.
    mouse: Mutex<crate::mouse::Lends>,
    /// Live even for running turns, which otherwise keep their starting config.
    always_allow_input: watch::Sender<bool>,
    /// Held while one agent asks for the mouse: another agent's ask waits, and takes that answer
    /// when it is about the same window.
    mouse_ask: tokio::sync::Mutex<()>,
}

/// A normal question belongs to the window that asked it. A target
/// clarification has no such window yet.
#[derive(Debug, Clone)]
enum ReplyTarget {
    Window(WindowInfo),
    Choose(drive::WindowQuestion),
}

/// A question the task loop asked.
#[derive(Debug, Clone)]
struct DriveAsk {
    agent: String,
    utterance: u64,
    shell: watch::Receiver<bool>,
    cancel: CancellationToken,
    /// The goal, with any earlier questions and replies.
    goal: String,
    panel_goal: PanelGoal,
    question: String,
    target: ReplyTarget,
    /// When the question went up ([`wingsuit_proto::clock::now_ns`]). Words
    /// typed before it could not have been an answer to it.
    asked_at: u64,
    /// After this, a new request is a new request.
    until: Instant,
    /// What a resumed task had done when it asked.
    saved: Option<Saved>,
}

impl DriveAsk {
    fn prompt(&self) -> BarState {
        bar_waiting(&self.agent, &self.question)
    }

    fn current(&self) -> bool {
        let shell = self.shell.borrow();
        *shell && !shell.has_changed() && !self.cancel.is_cancelled() && Instant::now() < self.until
    }
}

/// How long a task loop's question waits for its reply.
const DRIVE_ASK_TTL: Duration = Duration::from_secs(45);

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

    /// The capture state of utterance `utterance`: one per request, so its probe and its turn
    /// say the consent sentence once, and the next request tries again.
    fn capture_gate(&self, utterance: u64) -> Arc<CaptureGate> {
        let mut gate = lock(&self.capture);
        if gate.0 != utterance {
            *gate = (utterance, Arc::default());
        }
        gate.1.clone()
    }

    fn board(&self, f: impl FnOnce(&mut Board)) {
        let mut board = lock(&self.board);
        f(&mut board);
        // Under the board's lock, so the last status sent says how things are. Nothing that
        // holds `steering` publishes the board.
        board.status.changes_task = steerable(&mut lock(&self.steering)).is_some();
        for card in &mut board.status.agents {
            // Nobody works under this name yet, or any more.
            let Some((seat, held)) = self.agents.at_work(&card.name) else {
                continue;
            };
            // A card keeps the seat it was made for, so its Pause never reaches a later task.
            let own = *card.seat.get_or_insert(seat);
            // A step that shows late never hides the user's Pause, nor the Resume with it.
            if held && own == seat && card.state == AgentState::Working {
                card.state = AgentState::Paused;
            }
        }
        self.status.send_replace(board.status.clone());
    }

    /// A loop that typed text could change opened, closed or was stopped: the panel says so.
    fn steering_changed(&self) {
        self.board(|_| {});
    }

    fn group(&self) -> Option<Arc<Group>> {
        lock(&self.group).clone()
    }

    /// Agent `name`'s card, made (last in the list) when it has none yet.
    fn agent<'a>(status: &'a mut PilotStatus, name: &str) -> &'a mut AgentStatus {
        if let Some(i) = status.agents.iter().position(|a| a.name == name) {
            return &mut status.agents[i];
        }
        status.agents.push(AgentStatus {
            name: name.to_string(),
            seat: None,
            goal: None,
            app: String::new(),
            win: None,
            state: AgentState::Working,
            title: String::new(),
            steps: Vec::new(),
        });
        status.agents.last_mut().expect("just pushed")
    }

    /// A new request: a fresh panel.
    fn new_request(&self, you_said: &str, interactive: bool) {
        self.board(|b| {
            b.clear_agents();
            b.status.interactive = interactive;
            b.status.you_said = you_said.to_string();
            b.status.outcomes.clear();
        });
    }

    fn you_said(&self, text: &str) {
        self.board(|b| b.status.you_said = text.to_string());
    }

    fn set_busy(&self, busy: bool) {
        self.board(|b| b.status.busy = busy);
    }

    fn show_goal(&self, name: &str, goal: PanelGoal) {
        self.board(|b| Self::agent(&mut b.status, name).goal = Some(goal));
    }

    fn card(&self, name: &str, win: &WindowInfo, cfg: &PilotConfig) {
        let visible =
            win.on_screen && sysprompt::usable(win) && cfg.blackout_list().allows(&win.bundle_id);
        self.board(|b| {
            let a = Self::agent(&mut b.status, name);
            a.app = win.app_name.clone();
            a.win = visible.then_some(win.win);
            a.title = win.title.clone();
        });
    }

    fn agent_state(&self, name: &str, state: AgentState) {
        self.board(|b| {
            if let Some(a) = b.status.agents.iter_mut().find(|a| a.name == name) {
                a.state = state;
            }
        });
    }

    fn push_line(&self, name: &str, text: &str, status: StepStatus) -> LineRef {
        let mut line = None;
        self.board(|b| {
            let generation = b.generation;
            b.status.progress.remove(name);
            let a = Self::agent(&mut b.status, name);
            a.state = AgentState::Working;
            a.steps.push(StepLine {
                text: text.to_string(),
                status,
            });
            line = Some(LineRef {
                generation,
                agent: name.to_string(),
                idx: a.steps.len() - 1,
            });
        });
        line.expect("set above")
    }

    /// Updates a line of this request (`text` too, when given) and the agent's state.
    fn set_line(
        &self,
        line: &LineRef,
        status: StepStatus,
        text: Option<String>,
        state: Option<AgentState>,
    ) {
        self.board(|b| {
            if b.generation != line.generation {
                return;
            }
            if matches!(status, StepStatus::Question | StepStatus::Countdown) {
                b.status.progress.remove(&line.agent);
            }
            let a = Self::agent(&mut b.status, &line.agent);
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

    /// Takes a line of this request off the panel again: a goal line the task loop handed to a
    /// file tool, which showed its own. Only once the tool is through: later lines move up.
    fn drop_line(&self, line: &LineRef) {
        self.board(|b| {
            if b.generation != line.generation {
                return;
            }
            let a = Self::agent(&mut b.status, &line.agent);
            if line.idx < a.steps.len() {
                a.steps.remove(line.idx);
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
        *self.shell.borrow()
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
            // A task can have queued behind a user's request. Keep this board
            // redacted until the user starts a fresh one, including after reconnect.
            b.status.interactive = false;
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

    fn agent_win(&self, name: &str) -> Option<WindowRef> {
        lock(&self.board)
            .status
            .agents
            .iter()
            .find(|a| a.name == name)
            .and_then(|a| a.win)
    }

    /// The app on agent `name`'s card.
    fn agent_app(&self, name: &str) -> String {
        lock(&self.board)
            .status
            .agents
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.app.clone())
            .unwrap_or_default()
    }

    /// Agent `name` is working again: its card and its dot.
    fn working(&self, name: &str) {
        self.agent_state(name, AgentState::Working);
        if let Some(g) = self.group() {
            g.resumed(name);
        }
    }
}

// ---------------------------------------------------------------- agents side by side

/// The agents of one request working at once, for the bar. While any agent waits on the user,
/// the bar says so, never the joint summary. Highest first:
/// 1. an ask (a question, or the ask to borrow the screen) of an agent that is not paused, the
///    oldest first;
/// 2. an agent the user paused, with its Resume ("Agent B paused in Numbers");
/// 3. one dot each and the summary, "A clicking reply · B clicking update totals", which never
///    says a paused agent is acting.
struct Group {
    agents: Mutex<Vec<GroupAgent>>,
}

struct GroupAgent {
    name: String, // agent letter: A, B, …
    /// What it is doing, lower case.
    doing: String,
    state: AgentState, // the state its dot shows
    /// Its ask on the bar, and when it went up (oldest shows first).
    ask: Option<(u64, BarState)>,
    /// The user paused it: its paused bar.
    held: Option<BarState>,
}

impl GroupAgent {
    /// Waiting on the user, unless the user paused it: then its Paused dot stays.
    fn wait(&mut self) {
        if self.held.is_none() {
            self.state = AgentState::Waiting;
        }
    }
}

impl Group {
    fn new(names: &[String]) -> Self {
        Self {
            agents: Mutex::new(
                names
                    .iter()
                    .map(|n| GroupAgent {
                        name: n.clone(),
                        doing: String::new(),
                        state: AgentState::Working,
                        ask: None,
                        held: None,
                    })
                    .collect(),
            ),
        }
    }

    fn with(&self, name: &str, f: impl FnOnce(&mut GroupAgent)) {
        if let Some(a) = lock(&self.agents).iter_mut().find(|a| a.name == name) {
            f(a);
        }
    }

    fn set(&self, name: &str, doing: Option<String>, state: Option<AgentState>) {
        self.with(name, |a| {
            if let Some(doing) = doing {
                a.doing = doing;
            }
            if let Some(state) = state {
                a.state = state;
            }
        });
    }

    /// Agent `name` asks the user something: shown ahead of the summary until it moves on.
    /// An agent the user paused stays paused: its ask waits behind its paused bar and
    /// comes up when it is resumed.
    fn ask(&self, name: &str, bar: BarState) {
        static ASKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = ASKS.fetch_add(1, Ordering::Relaxed);
        self.with(name, |a| {
            a.ask = Some((seq, bar));
            a.doing = copy::WAITING_FOR_YOU.to_string();
            a.wait();
        });
    }

    /// Agent `name` waits on the user (a question's badges), unless it is held.
    fn waiting(&self, name: &str) {
        self.with(name, GroupAgent::wait);
    }

    /// Agent `name` got its answer and works again.
    fn moved_on(&self, name: &str) {
        self.with(name, |a| a.ask = None);
    }

    /// The user paused agent `name`.
    fn hold(&self, name: &str, bar: BarState) {
        self.with(name, |a| {
            a.held = Some(bar);
            a.state = AgentState::Paused;
        });
    }

    /// Agent `name` goes on after a pause: waiting again if its ask is still open.
    fn resumed(&self, name: &str) {
        self.with(name, |a| {
            a.held = None;
            a.state = if a.ask.is_some() {
                AgentState::Waiting
            } else {
                AgentState::Working
            };
        });
    }

    /// Agent `name`'s share is over: nothing of it is waiting any more.
    fn ended(&self, name: &str) {
        self.with(name, |a| {
            a.ask = None;
            a.held = None;
        });
    }

    /// The agent whose ask is on the bar.
    fn shown_ask(&self) -> Option<String> {
        let agents = lock(&self.agents);
        Self::front_ask(&agents).map(|a| a.name.clone())
    }

    fn front_ask(agents: &[GroupAgent]) -> Option<&GroupAgent> {
        agents
            .iter()
            .filter(|a| a.state != AgentState::Paused)
            .filter_map(|a| a.ask.as_ref().map(|(seq, _)| (*seq, a)))
            .min_by_key(|(seq, _)| *seq)
            .map(|(_, a)| a)
    }

    fn bar(&self) -> BarState {
        let agents = lock(&self.agents);
        if let Some((_, ask)) = Self::front_ask(&agents).and_then(|a| a.ask.as_ref()) {
            return ask.clone();
        }
        if let Some(held) = agents.iter().find_map(|a| a.held.clone()) {
            return held;
        }
        let dots: Vec<AgentDot> = agents
            .iter()
            .map(|a| AgentDot {
                agent: a.name.clone(),
                state: a.state,
            })
            .collect();
        let summary = agents
            .iter()
            .map(|a| {
                if a.state == AgentState::Paused {
                    format!("{} {}", a.name, copy::PAUSED)
                } else if a.doing.is_empty() {
                    a.name.clone()
                } else {
                    format!("{} {}", a.name, a.doing)
                }
            })
            .collect::<Vec<_>>()
            .join(" · ");
        bar_agents(dots, &summary)
    }
}

/// One agent's way to the screen. It keeps the panel's step line in step with what `run_step`
/// shows, holds the agent's bar back while it is paused, and drops its bar updates once it is
/// stopped, so "Stopped" stays up. Working alongside other agents, its acting bars become the
/// group's bar, and its ghost cursor says when it waits for the user and when it is done.
struct AgentUi {
    shared: Arc<Shared>,
    name: String,
    cancel: CancellationToken,
    gate: PauseGate,
    /// The step line being worked on. `None` for probes, which show a line only once they land.
    line: Mutex<Option<LineRef>>,
    group: Mutex<Option<Arc<Group>>>,
    /// The last ghost cursor drawn: its id and point.
    cursor: Mutex<Option<(u64, f64, f64)>>,
    /// That cursor says "waiting for you" now.
    waiting: AtomicBool,
    /// Only the question that survives its own agent's last step can take a reply.
    asked: Mutex<Option<GroupNotice>>,
}

impl AgentUi {
    fn new(shared: Arc<Shared>, name: &str, cancel: CancellationToken, gate: PauseGate) -> Self {
        Self {
            shared,
            name: name.to_string(),
            cancel,
            gate,
            line: Mutex::new(None),
            group: Mutex::new(None),
            cursor: Mutex::new(None),
            waiting: AtomicBool::new(false),
            asked: Mutex::new(None),
        }
    }

    fn set_line(&self, line: Option<LineRef>) {
        *lock(&self.line) = line;
    }

    fn join(&self, group: Arc<Group>) {
        *lock(&self.group) = Some(group);
    }

    fn group(&self) -> Option<Arc<Group>> {
        lock(&self.group).clone()
    }

    fn remember_question(&self, ask: DriveAsk) {
        if self.group().is_none() {
            *lock(&self.shared.drive_ask) = Some(ask);
        } else if let Some(notice) = lock(&self.asked).as_mut()
            && notice.bar == ask.prompt()
        {
            // Other agents may still ask. Never race them for the shared reply slot.
            notice.reply = Some(ask);
        }
    }

    /// The group's bar, unless this agent is stopped or paused.
    fn summary(&self, group: &Group) {
        if self.cancel.is_cancelled() || self.gate.is_paused() {
            return;
        }
        self.shared.bar(group.bar());
    }

    /// Draws this agent's cursor again with a new tag: where it was, else at `at`.
    fn retag(&self, label: String, state: AgentState, at: Option<(f64, f64)>, ttl: Option<u32>) {
        let (id, x, y) = {
            let mut cursor = lock(&self.cursor);
            match (*cursor, at) {
                (Some(c), _) => c,
                (None, Some((x, y))) => *cursor.insert((self.shared.ids.next(), x, y)),
                (None, None) => return,
            }
        };
        self.shared.ui.send(CoreMsg::OverlayDraw {
            id,
            mark: Mark::GhostCursor {
                agent: self.name.clone(),
                x,
                y,
                label,
                state,
            },
            ttl_ms: ttl,
        });
    }

    /// The cursor waits for the user.
    fn wait_for_user(&self, at: Option<(f64, f64)>) {
        self.retag(
            copy::cursor_waiting(&self.name),
            AgentState::Waiting,
            at,
            None,
        );
        self.waiting
            .store(lock(&self.cursor).is_some(), Ordering::SeqCst);
    }

    /// Its ask was answered (or declined): the next one, if any, takes the bar.
    fn answered(&self) {
        if let Some(g) = self.group() {
            g.moved_on(&self.name);
            self.summary(&g);
        }
    }

    /// The agent is through: its cursor says done (and fades), or goes when it was stopped.
    /// Nothing of it waits on the user any more.
    fn end(&self, stopped: bool, ttl: u32) {
        if let Some(g) = self.group() {
            g.ended(&self.name);
            self.summary(&g);
        }
        let waiting = self.waiting.swap(false, Ordering::SeqCst);
        if !stopped {
            self.retag(
                copy::cursor_done(&self.name),
                AgentState::Done,
                None,
                Some(ttl),
            );
        } else if waiting && let Some((id, ..)) = *lock(&self.cursor) {
            self.shared.ui.send(CoreMsg::OverlayClear { id: Some(id) });
        }
    }

    /// In a group: what this message means for the group's bar and this agent's cursor. True
    /// when it is handled (or held back) here.
    fn grouped(&self, group: &Group, msg: &CoreMsg) -> bool {
        match msg {
            CoreMsg::Bar(bar) => match bar.kind {
                BarKind::Acting => {
                    let doing = bar.text.to_lowercase();
                    group.moved_on(&self.name);
                    // A paused agent stays paused in the group's bar.
                    let state = (!self.gate.is_paused()).then_some(AgentState::Working);
                    group.set(&self.name, Some(doing), state);
                    self.summary(group);
                    true
                }
                // A model thinking for this agent ("Thinking it over…"): its part of the joint
                // bar, never one agent's bar over the group's.
                BarKind::Thinking => {
                    let doing = bar.text.to_lowercase();
                    let state = (!self.gate.is_paused()).then_some(AgentState::Working);
                    group.set(&self.name, Some(doing), state);
                    self.summary(group);
                    true
                }
                // A step's rest bar: the others may still be working.
                BarKind::Idle | BarKind::Listening => {
                    self.summary(group);
                    true
                }
                // A question, or the ask to borrow the screen (the paused shape, for its Resume
                // button).
                BarKind::Waiting | BarKind::Paused
                    if bar.kind == BarKind::Waiting || bar.borrow_id.is_some() =>
                {
                    *lock(&self.asked) = Some(GroupNotice::new(bar.clone()));
                    if self.cancel.is_cancelled() {
                        return true;
                    }
                    group.ask(&self.name, bar.clone());
                    self.wait_for_user(None);
                    // Ahead of the summary while it waits (unless it is paused: then its ask is
                    // not up, and its Resume is never a yes).
                    self.summary(group);
                    true
                }
                _ => false,
            },
            CoreMsg::OverlayDraw {
                id,
                mark:
                    Mark::GhostCursor {
                        x,
                        y,
                        label,
                        state: AgentState::Working,
                        ..
                    },
                ..
            } => {
                let old = lock(&self.cursor).replace((*id, *x, *y));
                if self.waiting.swap(false, Ordering::SeqCst)
                    && let Some((old, ..)) = old.filter(|(old, ..)| old != id)
                {
                    self.shared.ui.send(CoreMsg::OverlayClear { id: Some(old) });
                }
                let tag = format!("{} · ", self.name);
                let doing = label.strip_prefix(&tag).unwrap_or(label).to_lowercase();
                let paused = self.gate.is_paused();
                if !paused {
                    group.moved_on(&self.name);
                }
                let state = (!paused).then_some(AgentState::Working);
                group.set(&self.name, Some(doing), state);
                self.shared.ui.send(msg.clone());
                self.summary(group);
                true
            }
            CoreMsg::OverlayDraw {
                mark: Mark::Badges { anchor, .. },
                ..
            } => {
                self.shared.ui.send(msg.clone());
                group.waiting(&self.name);
                // An ask listed by the bar (no anchor) leaves the cursor where it is.
                self.wait_for_user((anchor.area() > 0.0).then(|| anchor.center()));
                true
            }
            _ => false,
        }
    }
}

impl Drop for AgentUi {
    fn drop(&mut self) {
        // Probes and single turns have no group completion tag. Retire their
        // last working pointer as soon as the owner finishes. A late clear
        // names only this mark, so it cannot erase the next action's cursor.
        if self.group().is_none()
            && let Some((id, ..)) = lock(&self.cursor).take()
        {
            self.shared.ui.send(CoreMsg::OverlayClear { id: Some(id) });
        }
    }
}

impl UiOut for AgentUi {
    fn review_epoch(&self) -> Option<u64> {
        self.shared.ui.review_epoch()
    }

    fn send(&self, msg: CoreMsg) {
        let line = lock(&self.line).clone();
        let group = self.group();
        match &msg {
            CoreMsg::Bar(bar) => {
                if self.cancel.is_cancelled() {
                    return;
                }
                // A notice, not this agent's question: straight to the bar.
                if bar.text == copy::SCREEN_CONSENT {
                    self.shared.ui.send(msg);
                    return;
                }
                if group.is_none() {
                    *lock(&self.shared.last_bar) = Some(bar.clone());
                }
            }
            CoreMsg::OverlayDraw { id, mark, .. } => {
                if group.is_none()
                    && let Mark::GhostCursor {
                        x,
                        y,
                        state: AgentState::Working,
                        ..
                    } = mark
                {
                    *lock(&self.cursor) = Some((*id, *x, *y));
                }
                let now = match mark {
                    Mark::Confirm { .. } => Some((StepStatus::Countdown, AgentState::Confirm)),
                    Mark::Badges { .. } => Some((StepStatus::Question, AgentState::Waiting)),
                    Mark::GhostCursor { .. } => Some((StepStatus::Active, AgentState::Working)),
                    _ => None,
                };
                // A paused agent stays paused on its card, whatever it still draws.
                let state = now
                    .map(|(_, state)| state)
                    .filter(|_| !self.gate.is_paused());
                if let (Some(line), Some((status, _))) = (line, now) {
                    self.shared.set_line(&line, status, None, state);
                }
            }
            CoreMsg::OverlayClear { id } if group.is_none() => {
                lock(&self.cursor).take_if(|(active, ..)| id.is_none_or(|id| id == *active));
            }
            _ => {}
        }
        if let Some(g) = &group
            && self.grouped(g, &msg)
        {
            return;
        }
        if matches!(msg, CoreMsg::Bar(_)) && self.gate.is_paused() {
            return;
        }
        self.shared.ui.send(msg);
    }
}

/// Agent `name`'s driver session: one per agent, for as long as the pilot runs.
fn session_of(name: &str) -> String {
    format!("wingsuit-{name}")
}

/// A context of agent `name`, registered with the agent manager: its own session, gate,
/// inbox (when `listens`), the shared lease table and mark ids. Returns
/// the registration id to unregister when the context is done.
fn seat(
    shared: &Arc<Shared>,
    name: &str,
    cfg: Arc<PilotConfig>,
    cancel: CancellationToken,
    listens: bool,
) -> (AgentCtx, Arc<AgentUi>, u64) {
    let (mut ctx, tx) = AgentCtx::new(
        name,
        shared.driver.clone(),
        shared.router.clone(),
        Arc::new(NullUi),
        shared.tracer.clone(),
        cfg,
    );
    let reg = shared
        .agents
        .register(name, cancel.clone(), listens.then_some(tx));
    let ui = Arc::new(AgentUi::new(
        shared.clone(),
        name,
        cancel.clone(),
        reg.gate.clone(),
    ));
    ctx.ui = ui.clone() as Arc<dyn UiOut>;
    ctx.session = session_of(name);
    ctx.cancel = cancel;
    ctx.gate = reg.gate;
    ctx.leases = shared.agents.leases();
    ctx.ids = shared.ids.clone();
    ctx.ocr = shared.ocr.clone();
    ctx.facts = shared.facts.clone();
    ctx.trees = shared.trees.clone();
    ctx.notes = shared.store.clone();
    ctx.shell = Some(shared.shell.subscribe());
    ctx.asks = shared.asks.clone();
    (ctx, ui, reg.id)
}

// ---------------------------------------------------------------- the loop

enum Internal {
    /// A probe or turn task returned.
    Finished(u64),
    /// Every task a stop-all cancelled has returned.
    Stopped,
    /// Words the user said or typed over a task loop that it took but never read: it ended
    /// first.
    Unread(Said),
}

struct Running {
    id: u64,
    cancel: CancellationToken,
    /// Cancelled when the task returns: anyone may wait on it.
    finished: CancellationToken,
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
}

impl Utt {
    fn new(id: u64) -> Self {
        Self {
            id,
            partial: String::new(),
            final_text: None,
            state: TurnState::Open,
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
    UserTask(u64),
}

impl Source {
    /// Where words came from, for the trace.
    fn traced(self) -> &'static str {
        match self {
            Self::Voice => "voice",
            Self::Typed => "typed",
            Self::UserTask(_) => "panel",
        }
    }
}

struct Controller {
    shared: Arc<Shared>,
    cfg: Arc<PilotConfig>,
    rx: mpsc::Receiver<PilotEvent>,
    internal_tx: mpsc::UnboundedSender<Internal>,
    internal_rx: mpsc::UnboundedReceiver<Internal>,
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
    busy: bool,
    /// The bar's last question was about an unfinished task: the next words may answer it.
    offered: bool,
    /// The task the next turn goes on with.
    resuming: Option<Arc<Checkpoint>>,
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
        // A task the user stopped is over. One the quit cuts off is not.
        let stopped = self
            .running
            .first()
            .is_some_and(|r| r.cancel.is_cancelled());
        self.shared.closing.store(!stopped, Ordering::Relaxed);
        self.shared.agents.stop_all();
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
            // They run as a request of their own, as they did before loops took words.
            Internal::Unread(said) => {
                self.spawn_turn(said.utterance, said.text, said.source, None);
            }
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
            PilotEvent::Typed { text, t_ns, task } => self.typed(text, t_ns, task, Source::Typed),
            PilotEvent::UserTask { text, t_ns } => {
                self.typed(text, t_ns, None, Source::UserTask(t_ns))
            }
            PilotEvent::UserDismiss => self.dismiss_idle_question(),
            PilotEvent::CancelTask { task, .. } => self.cancel_task(&task),
            PilotEvent::Hotkey {
                action: HotkeyAction::EscEsc,
                t_ns,
            } => self.stop(t_ns, None),
            // Push-to-talk drives the mic in the shell and the ears; nothing to do here.
            PilotEvent::Hotkey { .. } => {}
            PilotEvent::Activity { win, kind, .. } => self.activity(win, kind),
            PilotEvent::Answer {
                question, choice, ..
            } if self.answers_offer(question) => self.settle_offer(choice == 1),
            PilotEvent::Answer { agent, choice, .. } => {
                self.addressed(&agent);
                self.to_agent(&agent, AgentInput::Answer(choice))
            }
            // `ui.stop` with an agent stops only that one while others work. One exception: an
            // agent's task (`wingsuit do`, MCP) that spans apps is one task, so its sub-agents'
            // tokens are children of the task's: Stop for its agent A stops B, C, … too.
            PilotEvent::Stop { agent, t_ns } => match agent {
                None => self.stop(t_ns, None),
                Some(agent) => {
                    let live = self.shared.agents.live();
                    let mine = live.contains(&agent);
                    if mine && live.iter().any(|n| *n != agent) {
                        // The others go on.
                        self.stop_one(&agent, t_ns);
                    } else if mine || agent == AGENT {
                        self.stop(t_ns, None);
                    }
                }
            },
            PilotEvent::RetryModel { agent } => self.shared.agents.retry_model(&agent),
            PilotEvent::Pause { agent, seat } => self.pause(&agent, seat),
            PilotEvent::Resume { agent } => {
                if self.shared.agents.is_paused(&agent) {
                    self.addressed(&agent);
                    if self.barged {
                        self.resume(false);
                    }
                    if self.shared.agents.is_held(&agent) {
                        self.shared.agents.resume(&agent);
                        self.shared.working(&agent);
                        self.restore_bar();
                    }
                }
            }
            PilotEvent::AllowForeground { agent, borrow_id } => {
                if self
                    .shown_borrower()
                    .is_some_and(|(who, id)| who == agent && id == borrow_id)
                {
                    self.addressed(&agent);
                    self.to_agent(&agent, AgentInput::AllowForeground(borrow_id));
                }
            }
            PilotEvent::Config(cfg) => {
                self.shared.agents.set_max_agents(cfg.max_agents);
                if cfg.always_allow_mouse_keyboard != self.cfg.always_allow_mouse_keyboard {
                    // No previous yes or no should survive a change in how the user lends input.
                    lock(&self.shared.mouse).clear();
                    self.shared
                        .always_allow_input
                        .send_replace(cfg.always_allow_mouse_keyboard);
                }
                self.cfg = cfg;
            }
            PilotEvent::Shell { attached } => {
                let was = self.shared.shell.send_replace(attached);
                // A shell that was there leaves: an agent's running task can no longer take
                // a Stop, so it stops. Queued ones read the flag when they
                // start. The user's own work runs on. A second "no shell" (a refused shell
                // while none is attached) changes nothing.
                let running = lock(&self.shared.board).status.task.clone();
                if let (true, false, Some(task)) = (was, attached, running) {
                    self.cancel_task(&task);
                }
                if attached && !was {
                    self.ask_unfinished();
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
        !self.running.is_empty()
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
            self.shared.new_request("", true);
        }
    }

    /// Words still being said: shown, never acted on. Only the turn end commits them, and
    /// then the agent reads them whole.
    fn partial(&mut self, u: u64, text: String) {
        self.enter_utterance(u);
        let barged = self.barged;
        let busy = self.agents_busy();
        let Some(utt) = self.utt.as_mut() else { return };
        if utt.state.closed() {
            return;
        }
        utt.partial = text.clone();
        self.shared.you_said(&text);
        if !busy || barged {
            self.shared.bar(bar_listening(&text));
        }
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
        // An answer to an open ask ("2", "the second one", "never mind") is no request: no ack,
        // and "cancel" skips the ask rather than stopping everything.
        let answers_ask = self.ask_reply(&text).is_some();
        // "stop" needs no final and no ack.
        if is_stop(&text) && !answers_ask {
            if let Some(utt) = self.utt.as_mut() {
                utt.state = TurnState::Done;
            }
            self.stop(t_ns, utterance);
            return;
        }
        // 1. Ack before anything else. An answer to an open ask is not a request.
        if !answers_ask {
            self.ack(utterance);
        }
        // 2. The final usually comes at once; until it does, nothing is sent anywhere.
        self.pending = Some(Pending {
            utterance,
            t_ns,
            deadline: Instant::now() + FINAL_WAIT,
        });
        if has_final {
            self.finish_turn();
        }
    }

    /// "Thinking" on the bar, and `ack.shown`.
    fn ack(&self, utterance: Option<u64>) {
        self.shared.bar(bar_thinking(copy::THINKING));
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
                // A timeout can close an utterance with just a hypothesis: words still being
                // recognized are never acted on, whatever they say. They are asked for again.
                if utt.final_text.is_none() {
                    self.shared.bar(bar_waiting(AGENT, copy::SAY_AGAIN));
                    return;
                }
                (Some(utt.id), utt.text().to_string())
            }
            _ => (p.utterance, String::new()),
        };
        self.request(utterance, text, p.t_ns, Source::Voice);
    }

    fn typed(&mut self, text: String, t_ns: u64, task: Option<TaskTag>, source: Source) {
        if let Some(tag) = task {
            self.tagged(text, tag);
            return;
        }
        // An answer to the open ask goes to the agent asking: no new request, no ack.
        if let Some((agent, reply)) = self.ask_reply(&text) {
            self.answer_ask(&agent, reply);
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
            self.shared.new_request(&text, true);
        }
        if !is_stop(&text) && !is_resume(&text) {
            self.ack(Some(u));
        }
        self.request(Some(u), text, t_ns, source);
    }

    /// The agent whose ask `text` answers, and how: the most recently shown of the asks open
    /// now. `None` with no ask open, or for words that are no answer.
    fn ask_reply(&self, text: &str) -> Option<(String, AskReply)> {
        let agent = self.shared.asks.latest()?;
        parse_answer(text).map(|reply| (agent, reply))
    }

    /// Sends an answer to agent `agent`'s open ask. A barge-in pause ends: the user has
    /// answered.
    fn answer_ask(&mut self, agent: &str, reply: AskReply) {
        if self.barged {
            self.resume(false);
        }
        self.addressed(agent);
        let input = match reply {
            AskReply::Choice(n) => AgentInput::Answer(n),
            AskReply::Skip => AgentInput::Skip,
        };
        self.to_agent(agent, input);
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
            self.shared.new_request(&text, false);
            self.ack(Some(u));
        }
        self.spawn_turn(u, text, Source::Typed, Some(tag));
    }

    /// The user is talking, a turn is waiting for its final, the agents are paused for the
    /// user, or something is running.
    fn user_turn_open(&self) -> bool {
        self.agents_busy()
            || self.pending.is_some()
            || self.barged
            || self.shared.agents.any_paused()
            || self
                .utt
                .as_ref()
                .is_some_and(|u| u.state == TurnState::Open)
    }

    /// A tagged task is cancelled: that task only. A queued one is dropped; the running one
    /// stops at its next check and clears its own marks. Nothing else the pilot is doing (the
    /// user's turn, other tasks, the pause) is touched, and it is not a stop-all. Every card of
    /// the running one that had not finished says so (Failed, as Stop for one agent does),
    /// whether or not the user is talking; only the bar waits for the user.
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
        // Every agent the task runs on: their turns return early once cancelled, and never
        // set their cards again.
        self.shared.board(|b| {
            for a in b
                .status
                .agents
                .iter_mut()
                .filter(|a| a.state != AgentState::Done)
            {
                a.state = AgentState::Failed;
            }
        });
        // Its bar updates are dropped from now on: put the bar back the way a finished turn
        // does, unless the user is talking over the agents.
        *lock(&self.shared.last_bar) = None;
        let user_talking = self.barged
            || self.shared.agents.any_paused()
            || self.pending.is_some()
            || self
                .utt
                .as_ref()
                .is_some_and(|u| u.state == TurnState::Open);
        if !user_talking {
            self.shared.bar(rest_bar(&self.cfg));
        }
    }

    /// The user's stop and resume words, or a new request of theirs. True when a turn was
    /// started for it. Agents' tasks never come here (`tagged`).
    fn request(&mut self, utterance: Option<u64>, text: String, t_ns: u64, source: Source) -> bool {
        let text = text.trim().to_string();
        // An answer to the open ask goes to the agent asking, never as a new request.
        if let Some((agent, reply)) = self.ask_reply(&text) {
            self.answer_ask(&agent, reply);
            return false;
        }
        if let Some(go_on) = self.offer_reply(&text) {
            self.settle_offer(go_on);
            return go_on;
        }
        if is_stop(&text) {
            self.stop(t_ns, utterance);
            return false;
        }
        if text.is_empty() || is_resume(&text) {
            // A yes to the ask to borrow the screen on the bar now. A resume word meant for a
            // pause is never one: an agent that is paused has no ask up.
            if let Some((agent, id)) = self
                .shown_borrower()
                .filter(|_| matches!(words(&text).as_str(), "yes" | "go ahead"))
            {
                self.to_agent(&agent, AgentInput::AllowForeground(id));
                return false;
            }
            if self.barged || self.shared.agents.any_paused() {
                // Silence ends the barge-in alone: an agent the user paused waits for a word or Resume.
                self.resume(!text.is_empty());
            } else if self.agents_busy() {
                // Nothing to resume: put the agent's bar back over the ack.
                self.restore_bar();
            } else {
                self.shared.bar(rest_bar(&self.cfg));
            }
            return false;
        }
        // Words over the one task loop running go to its goal, and it goes on: spoken ones end
        // the barge-in pause, and the loop's bar comes back over the ack.
        if self.steer(source, utterance, &text) {
            if self.barged {
                self.resume(false);
            } else {
                self.restore_bar();
            }
            return false;
        }
        // Anything else resumes the agents and runs as a new request.
        // An agent the user paused stays paused.
        if self.barged {
            self.resume(false);
        }
        let Some(u) = utterance else { return false };
        // A fresh typed command is neither a badge answer nor permission to
        // resume the action the user paused. Voice keeps its barge-in rules.
        if source != Source::Voice {
            for name in self.shared.agents.supersede_waits(&self.shared.asks) {
                self.mark_stopped(&name);
            }
        }
        // A new request is a no to borrowing the screen.
        let borrowers = std::mem::take(&mut *lock(&self.shared.borrowing));
        for (agent, _) in borrowers {
            self.to_agent(&agent, AgentInput::Skip);
        }
        self.spawn_turn(u, text, source, None);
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
        self.shared.agents.stop_all();
        // A loop still winding down takes no more changes.
        self.shared.steering_changed();
        self.barged = false;
        lock(&self.shared.borrowing).clear();
        // Forget one-time answers. Stop cancels active work without changing the preference.
        lock(&self.shared.mouse).clear();
        *lock(&self.shared.drive_ask) = None;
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

    /// Stops one agent of several: the others go on, and the bar is theirs. Traced as a
    /// stop-all pair tagged with the agent: `stop_all.done` once its contexts have returned.
    /// Its windows are free for the others once they have, never while a driver call it already
    /// sent is still landing. Its card and dot say it did not finish (Failed), never Done.
    fn stop_one(&mut self, agent: &str, t_ns: u64) {
        let tracer = self.shared.tracer.clone();
        tracer.mark_at(
            names::STOP_ALL_REQUESTED,
            t_ns,
            None,
            Some(agent),
            json!({"only": agent}),
        );
        let done = self.shared.agents.stop(agent);
        let name = agent.to_string();
        let shared = self.shared.clone();
        tokio::spawn(async move {
            for d in done {
                d.cancelled().await;
            }
            shared.agents.release_all(&name);
            tracer.mark(
                names::STOP_ALL_DONE,
                None,
                Some(&name),
                json!({"only": name}),
            );
        });
        lock(&self.shared.borrowing).retain(|(n, _)| n != agent);
        self.mark_stopped(agent);
    }

    fn mark_stopped(&self, agent: &str) {
        self.shared.agent_state(agent, AgentState::Failed);
        if let Some(g) = self.shared.group() {
            g.ended(agent);
            g.set(
                agent,
                Some(copy::STOPPED.to_lowercase()),
                Some(AgentState::Failed),
            );
            self.shared.bar(g.bar());
        }
    }

    /// The user spoke over working agents: pause them all until the new turn ends.
    fn barge_in(&mut self) {
        if !self.agents_busy() {
            return;
        }
        self.barged = true;
        self.shared.agents.pause_all();
        for name in self.shared.agents.live() {
            self.shared.agent_state(&name, AgentState::Paused);
            if let Some(g) = self.shared.group() {
                g.set(&name, None, Some(AgentState::Paused));
            }
        }
        self.shared.bar(bar_listening(""));
    }

    /// Words the user said or typed over working agents, for the one task loop running: they
    /// join its goal (`DriveHost::steer`), and a plan it is making without them is dropped.
    /// False, and nothing taken, when no single loop runs.
    fn steer(&self, source: Source, utterance: Option<u64>, text: &str) -> bool {
        // Spoken words reach a loop over a barge-in; typed ones always do.
        let over = self.barged || source != Source::Voice;
        // Always listening, spoken words must first pass the check that they were for the
        // pilot: only a request of their own makes it.
        let gated = source == Source::Voice && self.cfg.listen_mode == ListenMode::Always;
        if !over || gated {
            return false;
        }
        let Some(u) = utterance else { return false };
        let mut steering = lock(&self.shared.steering);
        let Some((seat, slot)) = steerable(&mut steering) else {
            return false;
        };
        slot.said.push(Said {
            utterance: u,
            text: text.to_string(),
            source,
        });
        // A loop working on, unpaused, drops the plan it is making without them: before it can
        // take them, so the plan it makes with them stands.
        self.shared.agents.nudge(seat);
        let agent = slot.agent.clone();
        drop(steering);
        self.shared.tracer.mark(
            names::CORRECTION_SENT,
            Some(u),
            Some(&agent),
            json!({"source": source.traced()}),
        );
        true
    }

    /// Ends a barge-in pause and, with `all`, the user's holds too.
    fn resume(&mut self, all: bool) {
        let was_paused = self.barged || self.shared.agents.any_paused();
        self.barged = false;
        if all {
            self.shared.agents.resume_all();
        } else {
            self.shared.agents.resume_unheld();
        }
        if was_paused && self.agents_busy() {
            for name in self.shared.agents.live() {
                if !self.shared.agents.is_held(&name) {
                    self.shared.working(&name);
                }
            }
            self.restore_bar();
        }
    }

    /// Only the current visible request is eligible for the foreground.
    /// Check the id again at the point of use, after any queued UI messages.
    fn shown_borrower(&self) -> Option<(String, u64)> {
        if self.barged {
            return None;
        }
        let borrowing = lock(&self.shared.borrowing).clone();
        let shown = match self.shared.group() {
            Some(g) => g.shown_ask()?,
            None => borrowing.first()?.0.clone(),
        };
        if self.shared.agents.is_paused(&shown) {
            return None;
        }
        borrowing.into_iter().find(|(name, _)| name == &shown)
    }

    fn restore_bar(&self) {
        let agents = &self.shared.agents;
        if let Some(g) = self.shared.group() {
            self.shared.bar(g.bar());
        } else if let Some(held) = agents.live().into_iter().find(|n| agents.is_held(n)) {
            // The user still holds it: the bar says so, never its last step.
            let app = self.shared.agent_app(&held);
            self.shared
                .bar(bar_paused(&held, &copy::paused(&held, &app)));
        } else if let Some(bar) = lock(&self.shared.last_bar).clone() {
            self.shared.bar(bar);
        }
    }

    /// The user turned to agent `agent`: "undo that" means it.
    fn addressed(&self, agent: &str) {
        *lock(&self.shared.addressed) = Some(agent.to_string());
    }

    /// Input for agent `agent`'s running step (its oldest live context that listens).
    fn to_agent(&self, agent: &str, input: AgentInput) {
        self.shared.agents.send(agent, input);
    }

    /// The user's own mouse and keys never pause an agent.
    /// An agent in the same window reads it again before it acts there.
    fn activity(&mut self, win: WindowRef, kind: ActivityKind) {
        lock(&self.shared.agents.leases()).touched(win, kind);
        // Scrolling past a window is not turning to its agent.
        if kind == ActivityKind::Scroll {
            return;
        }
        // Working in an agent's window is looking at that agent.
        let looked = lock(&self.shared.last_agents)
            .iter()
            .find(|a| self.shared.agent_win(a) == Some(win))
            .cloned();
        if let Some(agent) = looked {
            self.addressed(&agent);
        }
    }

    /// The panel's Pause: `agent` waits ("Agent B paused in Numbers") until Resume.
    /// The others go on. `seat` is the one its card was made for.
    fn pause(&mut self, agent: &str, seat: u64) {
        // Finished, stopped or already held: nothing to pause.
        if !self.shared.agents.hold(agent, seat) {
            return;
        }
        self.shared
            .tracer
            .mark(names::AGENT_PAUSED, None, Some(agent), json!({}));
        self.shared.agent_state(agent, AgentState::Paused);
        let app = self.shared.agent_app(agent);
        let paused = bar_paused(agent, &copy::paused(agent, &app));
        match self.shared.group() {
            // An ask of another agent still outranks it.
            Some(g) => {
                g.hold(agent, paused);
                self.shared.bar(g.bar());
            }
            None => self.shared.bar(paused),
        }
    }

    // ------------------------------------------------------------ tasks

    /// Starts `job` after every task already running, and registers it.
    fn launch<F>(
        &mut self,
        cancel: CancellationToken,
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
            cancel,
            finished,
            task: None,
        });
    }

    fn spawn_turn(&mut self, utterance: u64, text: String, source: Source, task: Option<TaskTag>) {
        let cancel = self.shared.agents.root().child_token();
        // A task's own settings travel with it and apply to it only.
        let cfg = task
            .as_ref()
            .map_or_else(|| self.cfg.clone(), |t| t.apply(&self.cfg));
        let (mut ctx, ui, seat_id) = seat(&self.shared, AGENT, cfg.clone(), cancel.clone(), true);
        ctx.capture = self.shared.capture_gate(utterance);
        self.offered = false;
        ctx.checkpoint = match self.resuming.take() {
            None if task.is_none() => self.shared.checkpoint(&cfg),
            resuming => resuming,
        };
        let shared = self.shared.clone();
        let show_task = task.as_ref().is_some_and(|t| t.overrides.show);
        let id = task.map(|t| t.id);
        // A tagged task that ends without running says it was cancelled.
        let dropped = id
            .clone()
            .map(|id| (id, self.shared.clone(), cancel.clone(), text.clone()));
        let turn = Turn {
            shared: self.shared.clone(),
            gated: source == Source::Voice && cfg.listen_mode == ListenMode::Always,
            spoken: source == Source::Voice,
            panel_task: self.submit_panel_task(source),
            reply_to: lock(&self.shared.drive_ask)
                .as_ref()
                .map(|ask| ask.utterance),
            cfg,
            ctx,
            ui,
            utterance,
            text,
            task: id.clone(),
            show_task,
            open_mode: OpenMode::Background,
            cant_tell: Mutex::new(None),
            seat: seat_id,
            split: Mutex::new(Split::Off),
            share_of: None,
            others: Vec::new(),
        };
        self.launch(cancel, move |after| async move {
            turn.run(after).await;
            shared.agents.unregister(seat_id);
            if let Some((id, shared, cancel, text)) = dropped
                && cancel.is_cancelled()
            {
                shared.task_dropped(&id, &text);
            }
        });
        if let Some(r) = self.running.last_mut() {
            r.task = id;
        }
    }
}

// ---------------------------------------------------------------- probe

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
    /// Said, not typed: words said while a password field has focus are its value.
    spoken: bool,
    /// An explicit Ask request must never fall back to implicit dictation.
    panel_task: Option<task_input::Submission>,
    /// A queued request cannot become an answer to a question asked later.
    reply_to: Option<u64>,
    /// The tagged task this turn runs.
    task: Option<String>,
    /// Only the submitting user can request that a tagged task reveal its destination.
    show_task: bool,
    /// Set once from the original end-of-turn request, before any model can rewrite it.
    open_mode: OpenMode,
    /// The answer or uncertainty notice to keep after the request ends, including its kind.
    cant_tell: Mutex<Option<BarState>>,
    /// This agent context's registration with the agent manager.
    seat: u64,
    /// Whether the loop's first turn may share the request among agents, and the shares it
    /// gave ([`drive::DriveEnd::Split`]).
    split: Mutex<Split>,
    /// The whole request, while this agent works on its share of it.
    share_of: Option<String>,
    /// The other shares of it, which other agents do.
    others: Vec<String>,
}

/// Whether a request's loop may share it among agents ([`drive::DriveHost::splits`]).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Split {
    /// Not this loop: a share, a helper, a page, or one agent allowed.
    Off,
    /// The first loop of the user's request, while no group runs.
    Offered,
    /// The model shared it: one agent per share runs next.
    Handed(Vec<crew::Share>),
}

impl Turn {
    /// A phase is presentation only. It never counts as a step or supplies
    /// text to the planner. Do not take over a pause, review or question.
    fn progress(&self, phase: Progress) {
        if self.cancel().is_cancelled() || self.ctx.gate.is_paused() {
            return;
        }
        let mut changed = false;
        self.shared.board(|b| {
            let agent = Shared::agent(&mut b.status, self.name());
            if matches!(
                agent.state,
                AgentState::Paused | AgentState::Confirm | AgentState::Waiting
            ) {
                return;
            }
            agent.state = AgentState::Working;
            changed = b.status.progress.insert(self.name().to_owned(), phase) != Some(phase);
        });
        // A confirmed end keeps the words of its check on the pill.
        if changed && phase != Progress::Confirmed {
            self.ui
                .send(CoreMsg::Bar(bar_driving(self.name(), phase.label())));
        }
    }

    /// The final check of the last goal confirmed it.
    fn confirmed(&self) -> bool {
        lock(&self.shared.board).status.progress.get(self.name()) == Some(&Progress::Confirmed)
    }

    fn cancel(&self) -> &CancellationToken {
        &self.ctx.cancel
    }

    fn name(&self) -> &str {
        &self.ctx.name
    }

    async fn run(self, after: Vec<CancellationToken>) {
        let shared = self.shared.clone();
        // Single flight: whatever ran before (an earlier request) finishes first.
        if !wait_all(&after, self.cancel()).await {
            return;
        }
        // Queued turns reuse agent letters only after the previous turn has released them.
        if !shared.status.borrow().agents.is_empty() {
            shared.board(Board::clear_agents);
        }
        if self.task.is_none() {
            shared.agents.start_user_turn(self.seat);
        }
        let name = self.ctx.name.clone();
        let checkpoint = self.ctx.checkpoint.clone();
        let cancel = self.ctx.cancel.clone();
        self.go().await;
        if let Some(checkpoint) = checkpoint {
            shared.settle_checkpoint(&checkpoint, cancel.is_cancelled());
        }
        // Every window this request held is free again.
        shared.agents.release_all(&name);
    }

    async fn go(mut self) {
        // The router as it is now: this request keeps it even if it is swapped meanwhile.
        self.ctx.llm = self.shared.llm();
        self.ctx.hand_off = self.ctx.llm.is_some();
        self.ctx.written = self.panel_task.is_some() || self.task.is_some();
        if let Some(task) = &self.task {
            self.shared.task_running(task);
            // An agent needs an attached shell for risky steps.
            if !self.shared.shell_attached() && !self.cfg.headless {
                let cfg = Arc::new(PilotConfig {
                    headless: true,
                    ..(*self.cfg).clone()
                });
                self.cfg = cfg.clone();
                self.ctx.cfg = cfg;
            }
        }
        if self.show_task
            && !self.cfg.dry_run
            && (self.cfg.headless || self.shared.opener.is_none())
        {
            let out = StepOutcome::Blocked(crate::events::SHOW_NEEDS_APP.into());
            self.shared
                .push_outcome(self.task.as_deref(), &self.text, &out);
            self.finish(Some(&out));
            return;
        }
        // The user's own request (or a task asked to show its result) may bring forward what
        // the agent opens for them, when the agent says the person asked to see it.
        if (self.task.is_none() || self.show_task)
            && !self.cfg.headless
            && !self.cfg.dry_run
            && self.shared.opener.is_some()
        {
            self.open_mode = OpenMode::Visible;
        }
        // Words that hold a password, or a private value while the model is in the cloud,
        // never go to a model: not even to the one that asks whether they were for us.
        if let Some(note) = self.private_words().await {
            if self.gated {
                self.ui.send(CoreMsg::Bar(rest_bar(&self.cfg)));
                return;
            }
            self.shared.you_said(copy::PRIVATE_REQUEST);
            self.text = copy::PRIVATE_REQUEST.into();
            let out = self.drive_blocked(note.into());
            self.finish(Some(&out));
            return;
        }
        // The agent asked a question: the next words answer it, and it goes on, while the
        // question is still on the bar and for a short while. Which words they are does not
        // matter: the agent reads them, and a new request in them is its to see.
        let pending = lock(&self.shared.drive_ask).clone();
        if let Some(ask) = pending.filter(|ask| self.answers_drive_ask(ask)) {
            if self.gated && !self.for_me().await {
                // Not for the pilot: the question stays up, still waiting for its answer.
                self.ui.send(CoreMsg::Bar(ask.prompt()));
                return;
            }
            *lock(&self.shared.drive_ask) = None;
            if let (Some(checkpoint), Some(saved)) = (&self.ctx.checkpoint, &ask.saved) {
                checkpoint.carry(saved.clone());
            }
            self.shared.show_goal(self.name(), ask.panel_goal);
            let goal = format!(
                "{}\nYou asked: {}\nThey answered: {}",
                ask.goal,
                ask.question,
                self.text.trim()
            );
            let windows = list_windows(&self.shared, self.cancel())
                .await
                .unwrap_or_default();
            let start =
                match &ask.target {
                    ReplyTarget::Choose(question) => {
                        question.answer(&self.ctx, &windows, &self.text).map(Some)
                    }
                    ReplyTarget::Window(original) => {
                        // Ordinary replies stay in the window that asked. Only a
                        // live question can be redirected, including within one app.
                        if let Some(current) = windows.iter().find(|w| {
                            drive::windows::same_window(original, w) && sysprompt::usable(w)
                        }) {
                            drive::windows::requested(&self.ctx, &windows, &self.text, &ask.goal)
                                .map(|choice| {
                                    Some(choice.unwrap_or_else(|| {
                                        drive::windows::Target::document(current.clone())
                                    }))
                                })
                        } else {
                            Ok(None)
                        }
                    }
                };
            let out = if matches!(start, Ok(None))
                && let Some(text) = blackout_focus(&windows, &self.cfg)
            {
                self.drive_blocked(text)
            } else {
                self.drive_goal_on(goal, start).await
            };
            self.finish(Some(&out));
            return;
        }
        if self.task.is_none() {
            *lock(&self.shared.drive_ask) = None;
        }
        // Only the agent reads a request. With no model there is nothing to guess with.
        if self.ctx.llm.is_none() {
            let out = self.drive_blocked(copy::NO_MODEL.into());
            self.finish(Some(&out));
            return;
        }
        // In Always mode, were these words for us? Hold, Tap and typed input skip this: the
        // hotkey (or the keyboard) is the signal.
        if self.gated && !self.for_me().await {
            return;
        }
        let goal = PanelGoal::new(&self.text);
        self.shared.show_goal(self.name(), goal);
        lock(&self.shared.last_agents).clear();
        let windows = match list_windows(&self.shared, self.cancel()).await {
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
        let resumed = self.ctx.checkpoint.as_ref().and_then(|c| c.resumed_app());
        if let Some(app) = resumed {
            self.go_on(&app, &windows).await;
            return;
        }
        self.agent_goal(&windows).await;
    }

    /// Whether these words answer the task loop's question `ask`: they came after it (a reply
    /// to this turn's question), it is still on the bar and within [`DRIVE_ASK_TTL`]. Only the
    /// user's own words answer it, never an agent's task.
    fn answers_drive_ask(&self, ask: &DriveAsk) -> bool {
        if self.task.is_some()
            || self.ctx.llm.is_none()
            || self.reply_to != Some(ask.utterance)
            || !ask.current()
        {
            return false;
        }
        // Typed before the question went up: the words were not written for it.
        if self
            .panel_task
            .as_ref()
            .is_some_and(|s| !s.after(ask.asked_at))
        {
            return false;
        }
        lock(&self.shared.last_bar).as_ref() == Some(&ask.prompt())
    }

    /// Why these words may not go to a model, when they may not: they hold a value for a
    /// password field or one typed into one earlier, or, with the planner in the cloud, they
    /// name a private value. Said while a password field has focus, they are taken for its
    /// value.
    async fn private_words(&self) -> Option<&'static str> {
        let typed = self.ctx.typed_secrets();
        if crate::secrets::holds_secret(&self.text)
            || typed
                .iter()
                .any(|s| !s.is_empty() && self.text.contains(s.as_str()))
        {
            return Some(copy::NO_SECRETS);
        }
        let cloud = self
            .ctx
            .llm
            .as_ref()
            .is_some_and(|llm| llm.uses_cloud_for(LlmRole::Plan));
        if cloud && crate::sources::confidential(&self.text) {
            return Some(copy::PRIVATE_VALUES);
        }
        if self.spoken && self.ctx.llm.is_some() && self.secure_focus().await {
            return Some(copy::SECURE_FOCUS);
        }
        None
    }

    /// The focused field of the window in front is a password field. A window on the blackout
    /// list is never looked at.
    async fn secure_focus(&self) -> bool {
        let Ok(windows) = list_windows(&self.shared, self.cancel()).await else {
            return false;
        };
        let Some(win) = windows
            .iter()
            .find(|w| w.on_screen && w.focused && self.cfg.blackout_list().allows(&w.bundle_id))
        else {
            return false;
        };
        // The focused field alone settles most cases, without reading the window.
        if let Some(secure) = self.shared.driver.secure_focus(win.win).await {
            return secure;
        }
        snapshot(&self.shared, &self.ctx, win.win, self.utterance)
            .await
            .is_ok_and(|snap| {
                snap.elements
                    .iter()
                    .any(|e| e.focused && verify::is_secure(e))
            })
    }

    /// Always mode: were these words for us? Ignored, uncertain or stopped is no. A picker
    /// that does not answer says so on the bar.
    async fn for_me(&self) -> bool {
        let windows = match list_windows(&self.shared, self.cancel()).await {
            Ok(w) => w,
            Err(None) => return false,
            Err(Some(_)) => Vec::new(),
        };
        self.addressed_by_voice(&windows).await
    }

    async fn addressed_by_voice(&self, windows: &[WindowInfo]) -> bool {
        match quick(
            &self.shared,
            &self.cfg,
            self.cancel(),
            self.utterance,
            &self.text,
            windows,
        )
        .await
        {
            Ok(q) if !ignored(&q) => true,
            Ok(_) => {
                self.ui.send(CoreMsg::Bar(rest_bar(&self.cfg)));
                false
            }
            Err(None) => false,
            Err(Some(e)) => {
                let text = match e {
                    DecideError::Timeout => copy::ALWAYS_SLOW,
                    _ => copy::ALWAYS_DOWN,
                };
                self.ui.send(CoreMsg::Bar(bar_problem(self.name(), text)));
                false
            }
        }
    }

    /// These outcomes need a message even when the request has no agent card.
    /// Failed requests and answers are published by finish().
    fn show_unresolved(&self, out: &StepOutcome) {
        let bar = match out {
            StepOutcome::Waiting(text) | StepOutcome::Question(text) => {
                bar_waiting(self.name(), text)
            }
            StepOutcome::Blocked(text) => bar_problem(self.name(), text),
            _ => return,
        };
        self.ui.send(CoreMsg::Bar(bar));
    }

    /// The bar and the card once the request is over. Alongside other agents, the bar is the
    /// group's until every agent is through (`side_by_side`).
    fn finish(&self, last: Option<&StepOutcome>) {
        if self.cancel().is_cancelled() {
            return;
        }
        if let Some(g) = self.ui.group() {
            let done = matches!(
                last,
                None | Some(
                    StepOutcome::Done { .. }
                        | StepOutcome::WouldDo { .. }
                        | StepOutcome::Asked { .. }
                        | StepOutcome::Cancelled
                        | StepOutcome::Answered { .. }
                )
            );
            if done {
                self.shared.agent_state(self.name(), AgentState::Done);
                g.set(self.name(), Some("done".into()), Some(AgentState::Done));
                self.ui.summary(&g);
                return;
            }
        }
        match last {
            None | Some(StepOutcome::Done { .. } | StepOutcome::WouldDo { .. }) => {
                self.shared.agent_state(self.name(), AgentState::Done);
                // A risky step that may or may not have landed: the bar keeps saying so.
                let held = lock(&self.cant_tell).take();
                // Done needs a finished last step and no doubt left over.
                let confirmed = held.is_none()
                    && matches!(last, Some(StepOutcome::Done { .. }))
                    && self.confirmed();
                let rest = held.unwrap_or_else(|| rest_bar(&self.cfg));
                if confirmed {
                    self.ui.send(CoreMsg::Bar(done_bar(&rest)));
                    // The word shows once: no later request brings it back.
                    *lock(&self.shared.last_bar) = Some(rest);
                } else {
                    self.ui.send(CoreMsg::Bar(rest));
                }
            }
            // The answer stays on the bar when the request ends.
            Some(StepOutcome::Answered { text }) => {
                self.shared.agent_state(self.name(), AgentState::Done);
                lock(&self.cant_tell).take();
                self.ui.send(CoreMsg::Bar(bar_answer(self.name(), text)));
            }
            Some(StepOutcome::Failed(text)) => {
                self.shared.agent_state(self.name(), AgentState::Failed);
                self.ui.send(CoreMsg::Bar(bar_problem(self.name(), text)));
            }
            // A terminal block cannot accept a reply. Keeping the failed
            // card gives the shell a typed error signal even when the
            // explanation sounds like an ordinary sentence.
            Some(StepOutcome::Blocked(_)) => {
                self.shared.agent_state(self.name(), AgentState::Failed);
            }
            Some(StepOutcome::Question(_)) => {
                if !self.ctx.gate.is_paused() {
                    self.shared.agent_state(self.name(), AgentState::Waiting);
                }
            }
            Some(StepOutcome::Asked { .. } | StepOutcome::Cancelled) => {
                self.shared.agent_state(self.name(), AgentState::Done);
            }
            // The step's own text is on the bar.
            Some(
                StepOutcome::Waiting(_) | StepOutcome::NeedsForeground(_) | StepOutcome::Deferred,
            ) => self.shared.agent_state(self.name(), AgentState::Waiting),
        }
    }

    /// Opens `page` and waits for a window that verifiably shows it. None means
    /// the launch timed out without a single candidate window. A changed or
    /// ambiguous page, refusal, takeover or cancellation is terminal. The task
    /// loop's own `go` opens in the background unless the person asked to see it.
    async fn launch_page(
        &self,
        page: &web::WebRequest,
        before: &[WindowInfo],
        mode: OpenMode,
    ) -> Result<Option<(WindowInfo, String)>, StepOutcome> {
        let failed = || StepOutcome::Failed(copy::GO_NOT_SHOWN.into());
        if !web::may_open(&page.url) {
            return Err(failed());
        }
        let note = |text: &str| {
            self.ui
                .send(CoreMsg::Bar(crate::ui::bar_driving(self.name(), text)));
        };
        note(&format!("Checking {}", page.host()));
        let mut opened = false;
        let mut opened_at: Option<tokio::time::Instant> = None;
        let mut saw_candidate = false;
        let mut launch_issue = "no_candidate";
        let mut pending_title = None;
        let mut progress_note = false;
        let mut visibility_note = false;
        let mut presentation = self.ctx.gate.watch();
        // Only an unbound, visible public destination may start afresh.
        // A background task must remain unambiguous without using the
        // foreground as a tie-breaker.
        let fresh = mode == OpenMode::Visible
            && !self.cfg.headless
            && !self.cfg.dry_run
            && page
                .browser
                .as_ref()
                .is_some_and(|b| self.cfg.blackout_list().allows(&b.bundle_id));
        let mut old_copies = Vec::new();
        // Windows whose title changed at some point after the open. A tab that loads into a
        // window the person already had changes its title while it loads, and can settle back
        // on the very title it had (the same page, asked again).
        let mut touched: Vec<WindowRef> = Vec::new();
        let mut before = before.to_owned();
        let mut windows = before.clone();
        let site = page.host().split('.').next().unwrap_or("");
        // Tabs Wingsuit opened lately for this very page: whatever their title says, each is
        // checked, and is the page while it shows where it was verified or a page within it.
        let ours = lock(&self.shared.worked).windows(&page.url);
        // An address can send the tab on to another site (a short link, a sign-in). Where it
        // settles is the page that opened, when the window is one the open can have landed in:
        // a new one, or the browser's front one. Any other that changes is the person's.
        let mut sent_on: Option<(WindowRef, String, tokio::time::Instant)> = None;
        let deadline = drive::Deadline::new(&self.ctx.gate, Duration::from_secs(12));
        // A warm tab can appear in tens of milliseconds. Back off while the
        // site loads so a slow network doesn't keep the driver busy.
        let mut poll_ms = 40;
        'look: loop {
            if !self.checkpoint().await {
                return Err(StepOutcome::Cancelled);
            }
            // After a pause the page is looked for among the windows as they are now.
            if presentation.has_changed().unwrap_or(false) {
                presentation.borrow_and_update();
                windows = windows_for(
                    &self.shared,
                    self.cancel(),
                    page.browser.as_ref().map(|b| b.bundle_id.as_str()),
                )
                .await
                .map_err(|err| err.map_or(StepOutcome::Cancelled, |_| failed()))?;
                // A window the person opened during the pause is not one this page opened.
                if !opened {
                    before.clone_from(&windows);
                }
            }
            // A prompt that came up while the page opened may be the open's own: the user
            // answers it first. One already up before (another app's consent) is not this
            // page's.
            if (opened || fresh)
                && windows.iter().any(|win| {
                    win.on_screen
                        && sysprompt::is_prompt(win)
                        && !before.iter().any(|b| b.win == win.win && b.on_screen)
                })
            {
                return Err(StepOutcome::Waiting(copy::MACOS_PROMPT.into()));
            }
            // A window of an app that opens web links: the one asked for, else any.
            let requested_browser = |win: &WindowInfo| {
                self.ctx.driver.opens_web(&win.bundle_id)
                    && page
                        .browser
                        .as_ref()
                        .is_none_or(|want| want.is(&win.bundle_id))
            };
            // A page opened in the background can load on a desktop that isn't showing, and is
            // read there. One the person asked to see has to be where they look.
            let reachable = |win: &WindowInfo| {
                win.on_screen || (mode == OpenMode::Background && win.other_desktop)
            };
            // The launch can succeed where nothing can read it (another Space, minimised).
            // Never open another site over it just because we cannot see the new document here.
            // Recompute this even if a loading tab was visible on a previous
            // poll. A Space change can hide it before its toolbar is ready.
            let offscreen = opened
                && windows.iter().any(|win| {
                    !reachable(win)
                        && requested_browser(win)
                        && !before
                            .iter()
                            .any(|w| !w.on_screen && w.win == win.win && w.title == win.title)
                });
            saw_candidate |= offscreen;
            if opened {
                for win in windows.iter().filter(|w| requested_browser(w)) {
                    if !touched.contains(&win.win)
                        && !before
                            .iter()
                            .any(|w| w.win == win.win && w.title == win.title)
                    {
                        touched.push(win.win);
                    }
                }
            }
            // Where this open can have landed: a new window, or one it changed. A visible
            // launch checks a window that went back to its old title through the focused
            // window below, which wants the exact document; elsewhere a window the open
            // changed at any point is where it landed.
            let landed = |win: &WindowInfo| {
                opened
                    && if fresh {
                        !before
                            .iter()
                            .any(|w| w.win == win.win && w.title == win.title)
                    } else {
                        touched.contains(&win.win)
                    }
            };
            let mut candidates: Vec<_> = windows
                .iter()
                .filter(|win| {
                    reachable(win)
                        && sysprompt::usable(win)
                        && self.cfg.blackout_list().allows(&win.bundle_id)
                        && requested_browser(win)
                        && !old_copies.contains(&win.win)
                        && (win
                            .title
                            .split(|ch: char| !ch.is_alphanumeric() && ch != '-')
                            .any(|word| word.eq_ignore_ascii_case(site))
                            || (site.len() >= 6
                                && win.title.split(['|', '–', '—', '-']).any(|part| {
                                    let compact = part
                                        .chars()
                                        .filter(|ch| ch.is_alphanumeric())
                                        .collect::<String>()
                                        .to_ascii_lowercase();
                                    compact.starts_with(&site.to_ascii_lowercase())
                                }))
                            || landed(win)
                            || ours.contains(&win.win))
                })
                .collect();
            // A racing title can identify at most the very next observation.
            let observed = pending_title.take();
            let mut rechecking_title = None;
            // Safari can reuse both the active window and its title for a
            // new document. For a visible launch only, identify a single
            // focused window by URL metadata before reading any contents.
            // A stale copy or a private tab is never eligible for this probe.
            // Another window may mention the site in its title while the
            // newly loaded tab does not. Include both in the ordinary
            // ambiguity check. Focus never breaks a tie after a launch.
            if fresh && opened && candidates.len() <= 4 && !candidates.iter().any(|w| w.focused) {
                let mut focused = windows.iter().filter(|win| {
                    win.focused
                        && sysprompt::usable(win)
                        && requested_browser(win)
                        && !web::private_window(&win.title)
                        && !old_copies.contains(&win.win)
                        && self.cfg.blackout_list().allows(&win.bundle_id)
                        && before.iter().any(|old| {
                            old.win == win.win
                                && old.on_screen
                                && old.title == win.title
                                && old.bundle_id == win.bundle_id
                        })
                });
                if let Some(win) = focused.next()
                    && focused.next().is_none()
                {
                    let url = tokio::select! {
                        biased;
                        () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
                        _ = presentation.changed() => {
                            presentation.mark_changed();
                            continue;
                        }
                        address=self.ctx.driver.browser_address(win)=>address,
                    };
                    // Native URL metadata can be absent. If AX already saw
                    // the exact document during a title change, re-read it
                    // only after the independent window list catches up.
                    rechecking_title =
                        (url.is_none() && observed.as_ref() == Some(win)).then_some(win.win);
                    if rechecking_title.is_some()
                        || url.is_some_and(|address| web::matches_destination(&page.url, &address))
                    {
                        candidates.push(win);
                    }
                }
            }
            // A background open can put its tab in the browser's front window under the very title
            // that was there (the same page, open already): no window seems to have changed. Its
            // address tells it, and only the exact one counts below.
            if !fresh
                && candidates.is_empty()
                && opened_at.is_some_and(|at| at.elapsed() >= SAME_TITLE_WAIT)
                && let Some(win) = windows.iter().find(|win| {
                    reachable(win)
                        && requested_browser(win)
                        && sysprompt::usable(win)
                        && !web::private_window(&win.title)
                        && self.cfg.blackout_list().allows(&win.bundle_id)
                        && before.iter().any(|b| reachable(b) && b.win == win.win)
                })
                && self
                    .ctx
                    .driver
                    .browser_address(win)
                    .await
                    .is_none_or(|at| web::matches_destination(&page.url, &at))
            {
                candidates.push(win);
            }
            // A focused name is a hint, never identity. Check its actual
            // document before looking at or revealing any of the other copies.
            let prefer_focus = fresh
                && !opened
                && candidates.len() > 1
                && candidates.iter().filter(|w| w.focused).count() == 1;
            if prefer_focus {
                candidates.sort_by_key(|w| !w.focused);
            }
            // A window with no title is a bubble of the browser's (a permission it asks for, a
            // saved password), never the one with the tabs.
            let has_tabs = |w: &&WindowInfo| requested_browser(w) && !w.title.trim().is_empty();
            let front = before
                .iter()
                .find(|w| w.on_screen && has_tabs(w))
                .or_else(|| before.iter().find(|w| reachable(w) && has_tabs(w)))
                .map(|w| w.win);
            let opens_into = |win: &WindowInfo| {
                landed(win)
                    && (front == Some(win.win) || !before.iter().any(|w| w.win == win.win))
                    && !web::private_browser_window(win)
            };
            let mut elsewhere: Vec<(WindowInfo, String)> = Vec::new();
            let mut found = None;
            let mut ambiguous = candidates.len() > 4;
            let mut checks = BTreeMap::<&'static str, u8>::new();
            for win in candidates.iter().copied().take(4) {
                saw_candidate = true;
                if fresh && web::private_window(&win.title) {
                    return Err(StepOutcome::Failed(
                        "That page is in a private window, so I left it alone.".into(),
                    ));
                }
                if ambiguous && !(prefer_focus && win.focused) {
                    break;
                }
                if !matches!(
                    self.shared
                        .agents
                        .acquire(self.name(), win.win, self.cancel(), |_| {})
                        .await,
                    Leased::Yes
                ) {
                    return Err(failed());
                }
                let snap = tokio::select! {
                    biased;
                    () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
                    s = self.ctx.driver.page_snapshot(&self.ctx.session,win.win) => s,
                };
                if rechecking_title == Some(win.win) {
                    if self.cancel().is_cancelled() {
                        return Err(StepOutcome::Cancelled);
                    }
                    // A pause leaves this read behind.
                    if presentation.has_changed().unwrap_or(false) {
                        continue 'look;
                    }
                    if !drive::edit::leased(&self.ctx, win.win)
                        || !snap
                            .as_ref()
                            .is_ok_and(|s| &s.info == win && page.launch_document(s, win))
                    {
                        return Err(failed());
                    }
                }
                if opened {
                    if let Ok(snap) = &snap
                        && opens_into(win)
                        && let Some(address) = web::page_address(snap, win)
                    {
                        elsewhere.push((win.clone(), address.to_owned()));
                    }
                    // Use only the same, verified window metadata we already
                    // requested.
                    let reason = match &snap {
                        Ok(snap) => match web::checked_address(snap, win) {
                            Ok(address) if !web::matches_destination(&page.url, address) => {
                                "different_address"
                            }
                            Ok(_) => "loading",
                            Err("title_changed") if fresh && page.launch_document(snap, win) => {
                                pending_title = Some(snap.info.clone());
                                "title_changed"
                            }
                            Err(reason) => reason,
                        },
                        Err(_) => "unreadable",
                    };
                    *checks.entry(reason).or_default() += 1;
                }
                if let Ok(snap) = snap
                    && let Some(address) = page
                        .loaded_address(&snap, win)
                        .or_else(|| {
                            // A tab Wingsuit opened for this page, which the site may have
                            // moved on within it (`/games/tango/` → `…/results/`).
                            let address = web::page_address(&snap, win)?;
                            (ours.contains(&win.win)
                                && lock(&self.shared.worked).left_at(&page.url, win.win, address))
                            .then_some(address)
                        })
                        .or_else(|| {
                            // A page Wingsuit just opened can land elsewhere on its
                            // own site (`/` → `/binairo-6x6-easy/`, `/en/`). Only a
                            // window that appeared or changed since the open may
                            // show it; a page the person already had keeps the
                            // exact rule.
                            if !landed(win) {
                                return None;
                            }
                            web::page_address(&snap, win)
                                .filter(|address| web::same_site(&page.url, address))
                        })
                {
                    if found.replace((win.clone(), address.to_owned())).is_some() {
                        ambiguous = true;
                        break;
                    }
                    if prefer_focus && win.focused && snap.info.focused {
                        ambiguous = false;
                        break;
                    }
                }
            }
            if found.is_none() && !ambiguous {
                match (elsewhere.as_slice(), &sent_on) {
                    ([(win, address)], Some((was, at, since)))
                        if win.win == *was && address == at =>
                    {
                        if since.elapsed() >= SENT_ON_SETTLE {
                            found = Some((win.clone(), address.clone()));
                        }
                    }
                    ([(win, address)], _) => {
                        sent_on = Some((win.win, address.clone(), tokio::time::Instant::now()));
                    }
                    _ => sent_on = None,
                }
            }
            // Only local categories from this observation belong in the
            // timeout diagnostic. Never keep an earlier tab's failure or URL.
            if let Some((&reason, _)) = checks.first_key_value() {
                launch_issue = if checks.len() == 1 {
                    reason
                } else {
                    "multiple_reasons"
                };
                if found.is_none() && !progress_note && fresh && poll_ms >= 350 {
                    progress_note = true;
                    note(if launch_issue == "different_address" {
                        "The address changed. Checking where the page landed…"
                    } else {
                        "Waiting for the page to finish loading…"
                    });
                }
            } else if opened && candidates.is_empty() {
                launch_issue = if offscreen {
                    "offscreen"
                } else {
                    "no_candidate"
                };
                if fresh && offscreen && !visibility_note && poll_ms >= 350 {
                    visibility_note = true;
                    note(&format!(
                        "Bring {} into view. I’m still checking for the page.",
                        page.browser
                            .as_ref()
                            .map_or("the browser", |b| b.name.as_str())
                    ));
                }
            }
            if ambiguous {
                if !fresh || opened {
                    return Err(failed());
                }
                // Opening the validated address is safe. Guessing which copy
                // to operate is not. Ignore every old candidate, even if its
                // title subsequently changes. A window becoming visible after
                // a Space switch also cannot establish a new document.
                old_copies = candidates
                    .iter()
                    .map(|win| win.win)
                    .chain(before.iter().filter(|w| !w.on_screen).map(|w| w.win))
                    .collect();
                found = None;
            }
            if let Some((win, address)) = found {
                if mode == OpenMode::Visible {
                    let opener = self.shared.opener.as_ref().ok_or_else(failed)?;
                    if !self.checkpoint().await {
                        return Err(StepOutcome::Cancelled);
                    }
                    // LaunchServices can report success while a different window
                    // still covers this document. Never infer exposure from focus.
                    let exposed = opened
                        && tokio::select! {
                            biased;
                            () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
                            _ = presentation.changed() => {
                                presentation.mark_changed();
                                continue;
                            }
                            result = opener.window_exposed(&win) => result.map_err(|_| failed())?,
                        };
                    if !exposed {
                        let label = copy::web_label(
                            page.host(),
                            web::Browser::of(self.ctx.driver.as_ref(), &win).as_ref(),
                        );
                        let shown = web::reveal_page(
                            &self.ctx,
                            opener.as_ref(),
                            &win,
                            &address,
                            self.utterance,
                            &label,
                        )
                        .await;
                        match shown {
                            Ok(_) => {}
                            // Only a pause got in the way: the page is checked again after it.
                            Err(StepOutcome::Cancelled) if !self.cancel().is_cancelled() => {
                                presentation.mark_changed();
                                continue;
                            }
                            Err(out) => return Err(out),
                        }
                    }
                }
                // Bind subsequent reads to the actual verified destination after
                // an allowed redirect.
                let bound = address;
                if opened || ours.contains(&win.win) {
                    lock(&self.shared.worked).remember(&page.url, win.win, &bound);
                }
                return Ok(Some((win, bound)));
            } else if !opened {
                if self.ctx.llm.is_none() {
                    return Err(StepOutcome::Failed(copy::DRIVE_NO_MODEL.into()));
                }
                if self.cfg.dry_run {
                    return Err(StepOutcome::WouldDo {
                        action: ActionKind::Open,
                        label: copy::web_label(page.host(), page.browser.as_ref()),
                        n: 0,
                    });
                }
                let opener = self.shared.opener.as_ref().ok_or_else(failed)?;
                let label = copy::web_label(
                    if self.task.is_some() && mode != OpenMode::Visible {
                        "a page"
                    } else {
                        page.host()
                    },
                    page.browser.as_ref(),
                );
                if !step::preview_open(&self.ctx, self.utterance, &label).await {
                    return Err(StepOutcome::Cancelled);
                }
                let span = self
                    .ctx
                    .tracer
                    .start(names::DRIVER_ACTION)
                    .utterance(self.utterance)
                    .agent(self.name());
                let result = opener.open(&page.url, page.browser.as_ref(), mode).await;
                span.attr("action", json!("open"))
                    .attr("ok", json!(result.is_ok()))
                    .end();
                result.map_err(|_| StepOutcome::Failed(copy::web_failed(page.browser.as_ref())))?;
                opened = true;
                opened_at = Some(tokio::time::Instant::now());
            }
            if deadline.passed() {
                self.ctx.tracer.mark(
                    names::DECIDE_RULE,
                    Some(self.utterance),
                    Some(self.name()),
                    json!({"rule":"web.launch","issue":launch_issue,"opened":opened,
                           "candidate":saw_candidate,"current_candidates":candidates.len(),
                           "checks":checks}),
                );
                if opened && !saw_candidate && self.checkpoint().await {
                    return Ok(None);
                }
                // Opened, and only a window on another desktop (or minimized) shows it: say
                // where it is, however it was opened.
                if launch_issue == "offscreen" {
                    let browser = page.browser.as_ref().map_or("browser", |b| b.name.as_str());
                    return Err(StepOutcome::Failed(format!(
                        "I can’t see the {browser} window on this desktop. Bring it into view and try again."
                    )));
                }
                if fresh && launch_issue == "different_address" {
                    return Err(StepOutcome::Failed(
                        "The browser landed at a different address. I left that page alone.".into(),
                    ));
                }
                return Err(failed());
            }
            tokio::select! {
                biased;
                () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
                () = sleep(Duration::from_millis(poll_ms)) => {}
            }
            poll_ms = (poll_ms * 2).min(350);
            windows = windows_for(
                &self.shared,
                self.cancel(),
                page.browser.as_ref().map(|b| b.bundle_id.as_str()),
            )
            .await
            .map_err(|err| err.map_or(StepOutcome::Cancelled, |_| failed()))?;
        }
    }

    /// A goal for the task loop, from `start` (`None`: no window to start in). One panel line
    /// for the goal, then one per action. Returns the outcome to finish the request with.
    async fn drive_goal(&self, text: String, start: Option<WindowInfo>) -> StepOutcome {
        self.drive_goal_on(text, Ok(start.map(drive::windows::Target::document)))
            .await
    }

    /// Keep the chosen identity through the lease wait, or ask before observing.
    async fn drive_goal_on(
        &self,
        text: String,
        start: Result<Option<drive::windows::Target>, drive::WindowQuestion>,
    ) -> StepOutcome {
        let shown = self.text.clone();
        let line = self
            .shared
            .push_line(self.name(), &shown, StepStatus::Active);
        self.ui.set_line(Some(line.clone()));
        let out = match start {
            Err(choices) => {
                let question = choices.prompt();
                self.ui
                    .send(CoreMsg::Bar(bar_waiting(self.name(), question)));
                self.remember_question(text, question, ReplyTarget::Choose(choices));
                StepOutcome::Question(question.into())
            }
            Ok(None) => {
                let question = copy::WHICH_WINDOW.to_string();
                self.ui
                    .send(CoreMsg::Bar(bar_waiting(self.name(), &question)));
                StepOutcome::Waiting(question)
            }
            Ok(Some(win)) => {
                let goal = drive::Goal {
                    utterance: self.utterance,
                    text,
                    whole: self.share_of.clone(),
                    others: self.others.clone(),
                };
                // The shares of a split request are steps of the one that was asked.
                if let Some(checkpoint) = &self.ctx.checkpoint
                    && goal.whole.is_none()
                {
                    checkpoint.start(&goal.text);
                }
                self.drive_in_on(&goal, &win).await
            }
        };
        // The loop handed the request to agents: their own lines stand for it.
        if matches!(*lock(&self.split), Split::Handed(_)) {
            self.shared.drop_line(&line);
            return out;
        }
        let (status, state) = match &out {
            StepOutcome::Done { .. }
            | StepOutcome::WouldDo { .. }
            | StepOutcome::Answered { .. } => (StepStatus::Done, None),
            StepOutcome::Asked { .. } | StepOutcome::Question(_) | StepOutcome::Waiting(_) => {
                (StepStatus::Question, Some(AgentState::Waiting))
            }
            _ => (StepStatus::Failed, None),
        };
        self.shared.set_line(&line, status, None, state);
        self.ui.set_line(None);
        self.shared.push_outcome(self.task.as_deref(), &shown, &out);
        out
    }

    /// A goal that may not start: the focused window is on the blackout list and the request
    /// names no other app. Said like the fast path says it; nothing is looked at.
    fn drive_blocked(&self, text: String) -> StepOutcome {
        let shown = self.text.clone();
        let line = self
            .shared
            .push_line(self.name(), &shown, StepStatus::Active);
        self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
        let out = StepOutcome::Blocked(text);
        self.shared.set_line(&line, StepStatus::Failed, None, None);
        self.shared.push_outcome(self.task.as_deref(), &shown, &out);
        out
    }

    async fn drive_in_on(
        &self,
        goal: &drive::Goal,
        target: &drive::windows::Target,
    ) -> StepOutcome {
        let (driven, added) = self.run_loop(goal, target).await;
        let reply = match &driven.end {
            drive::DriveEnd::Asked(q) => {
                Some((q.as_str(), ReplyTarget::Window(driven.win.clone())))
            }
            drive::DriveEnd::Choose(choices) => {
                Some((choices.prompt(), ReplyTarget::Choose(choices.clone())))
            }
            _ => None,
        };
        if let Some((question, target)) = reply {
            self.remember_question(goal.adding(&added).text, question, target);
        }
        driven.outcome(goal)
    }

    fn remember_question(&self, goal: String, question: &str, target: ReplyTarget) {
        if self.task.is_none() {
            let panel_goal = self
                .shared
                .status
                .borrow()
                .agents
                .iter()
                .find(|a| a.name == self.name())
                .and_then(|a| a.goal)
                .unwrap_or_else(|| PanelGoal::new(&self.text));
            self.ui.remember_question(DriveAsk {
                agent: self.name().to_owned(),
                utterance: self.utterance,
                shell: self.shared.shell.subscribe(),
                cancel: self.cancel().clone(),
                goal,
                panel_goal,
                question: question.into(),
                target,
                asked_at: wingsuit_proto::clock::now_ns(),
                until: Instant::now() + DRIVE_ASK_TTL,
                saved: self.ctx.checkpoint.as_ref().and_then(|c| c.carried()),
            });
        }
    }

    /// The loop itself, from the selected window. The user's own
    /// request takes what they say over it while it runs, and an answer it gives stays on the
    /// bar. Returns what it did and the words the user added, oldest first.
    async fn run_loop(
        &self,
        goal: &drive::Goal,
        target: &drive::windows::Target,
    ) -> (drive::Driven, Vec<String>) {
        let host = PanelHost {
            turn: self,
            lines: Mutex::new(Vec::new()),
            added: Mutex::new(Vec::new()),
            splits: *lock(&self.split) == Split::Offered,
        };
        let steering = self
            .task
            .is_none()
            .then(|| Steering::open(&self.shared, self.seat, self.name(), self.cancel().clone()));
        let driven = drive::drive_from(
            &self.ctx,
            &target.window,
            goal,
            &host,
            self.ctx
                .checkpoint
                .as_ref()
                .map(|c| c.told())
                .unwrap_or_default(),
            None,
            Some(target),
        )
        .await;
        drop(steering);
        // A paused agent's bars are dropped, so what this one has to tell waits for Resume.
        self.checkpoint().await;
        // Only the request's first loop may share it.
        *lock(&self.split) = match &driven.end {
            drive::DriveEnd::Split(shares) => Split::Handed(shares.clone()),
            _ => Split::Off,
        };
        if let drive::DriveEnd::Done {
            answer: Some(answer),
        } = &driven.end
        {
            *lock(&self.cant_tell) = Some(bar_answer(self.name(), answer));
        }
        if let Some(text) = &driven.cant_tell {
            // The driver accepted the action. Only the result check failed.
            self.progress(Progress::CheckResult);
            *lock(&self.cant_tell) = Some(bar_problem(self.name(), text));
        }
        let added = texts(&lock(&host.added));
        (driven, added)
    }

    /// The agent split the request ([`drive::DriveEnd::Split`]): each share is one agent's whole
    /// goal, run with the task loop, at the same time as the others. Shares in one app (a share
    /// with no app works in the window in front) go to one agent, in the order the agent gave
    /// them: two agents can't work one window at once. Shares past the agent cap queue on the
    /// last agent, in order.
    async fn dispatch_crew(&mut self, shares: Vec<crew::Share>, windows: &[WindowInfo]) {
        let start = usable_start(windows, &self.cfg).map(|w| w.app_name);
        let by_app = same_app(shares, |share| {
            share
                .app
                .as_deref()
                .map(str::trim)
                .filter(|a| !a.is_empty())
                .map(|app| drive::window_parts(app).map_or(app, |(name, _)| name.trim()))
                .or(start.as_deref())
                .map(str::to_lowercase)
        });
        let grouped: Vec<Vec<crew::Share>> = bucket(by_app, self.shared.agents.max_agents())
            .into_iter()
            .map(|groups| groups.into_iter().flatten().collect())
            .collect();
        let names: Vec<String> = (0..grouped.len()).map(copy::agent_name).collect();
        // The cards in order, whichever agent gets going first.
        self.shared.board(|b| {
            for (name, shares) in names.iter().zip(&grouped) {
                if let Some(share) = shares.first() {
                    b.assign_share(name, share);
                }
            }
        });
        if grouped.len() <= 1 {
            let shares = grouped.into_iter().next().unwrap_or_default();
            let _end = self.run_shares(shares, windows).await;
            return;
        }
        // Parallel agents never take the screen. Each one works in its own window.
        self.open_mode = OpenMode::Background;
        let group = self.start_group(&names);
        let mut mine = Vec::new();
        let mut joins = Vec::new();
        let parts: Vec<Vec<String>> = grouped.iter().map(|g| crew::parts(g)).collect();
        for (i, (name, shares)) in names.iter().cloned().zip(grouped).enumerate() {
            let others = parts.iter().enumerate().filter(|(j, _)| *j != i);
            let others = others.flat_map(|(_, part)| part.clone()).collect();
            if name == self.name() {
                mine = shares;
                self.others = others;
                continue;
            }
            let Some(mut agent) = self.helper(&name, &group).await else {
                break;
            };
            agent.others = others;
            let seat = agent.seat;
            let windows = windows.to_vec();
            joins.push(tokio::spawn(async move {
                let end = agent.run_shares(shares, &windows).await;
                agent.shared.agents.unregister(seat);
                end
            }));
        }
        let mut ends = vec![self.run_shares(mine, windows).await];
        for join in joins {
            if let Ok(end) = join.await {
                ends.push(end);
            }
        }
        *lock(&self.shared.group) = None;
        *lock(&self.shared.last_apps) = names
            .iter()
            .map(|n| (n.clone(), self.shared.agent_app(n)))
            .collect();
        if ends.iter().all(|e| e.cancel.is_cancelled()) {
            return;
        }
        let confirmed = AgentEnd::all_confirmed(&ends, names.len());
        let GroupNotice { bar, reply } = AgentEnd::notice(ends, &self.shared.status.borrow())
            .unwrap_or_else(|| GroupNotice::new(rest_bar(&self.cfg)));
        if self.task.is_none() {
            *lock(&self.shared.last_bar) = Some(bar.clone());
            *lock(&self.shared.drive_ask) = reply;
        }
        self.shared
            .bar(if confirmed { done_bar(&bar) } else { bar });
    }

    /// One agent's shares, in order. A share that names an app starts there, launching the app
    /// in the background when it is not open. A blacked-out app is refused without a look.
    async fn run_shares(&mut self, shares: Vec<crew::Share>, windows: &[WindowInfo]) -> AgentEnd {
        let mut windows = windows.to_vec();
        let mut last = None;
        // Every share, not only the last one.
        let mut confirmed = true;
        self.share_of = Some(self.text.clone());
        let parts = crew::parts(&shares);
        let others = std::mem::take(&mut self.others);
        for (i, share) in shares.into_iter().enumerate() {
            // Its own shares come one at a time: the rest are not this goal either.
            let own = parts.iter().enumerate().filter(|(j, _)| *j != i);
            self.others = own.map(|(_, part)| part.clone()).collect();
            self.others.extend(others.iter().cloned());
            if self.cancel().is_cancelled() {
                break;
            }
            if i > 0 {
                self.shared.board(|b| b.assign_share(self.name(), &share));
                match list_windows(&self.shared, self.cancel()).await {
                    Ok(found) => windows = found,
                    Err(None) => break,
                    Err(Some(_)) => {}
                }
            }
            self.text = share.goal.clone();
            last = Some(self.drive_share(&share, &windows).await);
            confirmed &= self.confirmed();
        }
        // One unconfirmed share leaves the whole request unconfirmed.
        if !confirmed {
            self.shared.board(|b| {
                b.status.progress.remove(self.name());
            });
        }
        self.shared.agents.release_all(self.name());
        self.shared.agents.finished(self.seat);
        self.finish(last.as_ref());
        let stopped = self.cancel().is_cancelled();
        self.ui.end(stopped, self.cfg.mark_ttl_ms);
        let notice = match &last {
            Some(
                StepOutcome::Done { .. }
                | StepOutcome::Answered { .. }
                | StepOutcome::WouldDo { .. },
            ) => lock(&self.cant_tell).take().map(GroupNotice::new),
            Some(out) => lock(&self.ui.asked)
                .take()
                .filter(|n| n.matches(self.name(), out)),
            None => None,
        };
        AgentEnd {
            cancel: self.cancel().clone(),
            notice,
            confirmed: confirmed && matches!(last, Some(StepOutcome::Done { .. })),
        }
    }

    /// The task loop for one share. A share the agent gave an app starts in that app's window,
    /// launched in the background when it has none; a share with no app starts in the window
    /// in front. A blacked-out app is refused without a look.
    async fn drive_share(&self, share: &crew::Share, windows: &[WindowInfo]) -> StepOutcome {
        let Some(app) = share
            .app
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            let start = usable_start(windows, &self.cfg);
            return self.drive_goal(share.goal.clone(), start).await;
        };
        match self.share_start(app, windows).await {
            Ok(win) => self.drive_goal(share.goal.clone(), Some(win)).await,
            Err(out) => {
                self.show_unresolved(&out);
                self.shared
                    .push_outcome(self.task.as_deref(), &self.text, &out);
                out
            }
        }
    }

    /// The window a share in `app` starts in: the app's front window, else the one it opens
    /// with when launched in the background. Never a window on the blackout list.
    async fn share_start(
        &self,
        app: &str,
        windows: &[WindowInfo],
    ) -> Result<WindowInfo, StepOutcome> {
        let blackout = self.cfg.blackout_list();
        if drive::window_parts(app).is_some()
            && let Some(window) = drive::listed_window(&self.ctx, None, app).await
        {
            return Ok(window);
        }
        if let Some(win) = front_window(windows, app) {
            if !blackout.allows(&win.bundle_id) {
                return Err(StepOutcome::Blocked(copy::blackout(&win.app_name)));
            }
            if sysprompt::usable(win) && !web::private_browser_window(win) {
                return Ok(win.clone());
            }
        }
        match drive::check_launch(&self.ctx, app).await {
            Err(drive::LaunchBlock::Private) => {
                return Err(StepOutcome::Blocked(copy::blackout(app)));
            }
            Err(drive::LaunchBlock::MissingWindow) => {
                return Err(StepOutcome::Failed(drive::WINDOW_MISSING.into()));
            }
            Ok(()) => {}
        }
        if self.cfg.dry_run {
            return Err(StepOutcome::WouldDo {
                action: ActionKind::Open,
                label: app.to_owned(),
                n: 0,
            });
        }
        if drive::asks_first(&self.ctx, app).await {
            crate::confirm::direct(&self.ctx, self.utterance, RiskCategory::Other).await?;
        }
        // A paused agent opens nothing until it is resumed.
        if !self.checkpoint().await {
            return Err(StepOutcome::Cancelled);
        }
        let opened = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return Err(StepOutcome::Cancelled),
            opened = self.ctx.driver.open_app(&self.ctx.session, app) => opened,
        };
        let opened = opened.map_err(|e| StepOutcome::Failed(e.to_string()))?;
        // Running with no window open: its menu bar is the way in.
        match drive::app_window(&self.ctx, app, Some(opened.clone()))
            .await
            .or_else(|| Some(opened).filter(drive::windowless))
        {
            Some(win) if blackout.allows(&win.bundle_id) => Ok(win),
            Some(win) => Err(StepOutcome::Blocked(copy::blackout(&win.app_name))),
            None => Err(StepOutcome::Failed(copy::opened_no_window(app))),
        }
    }

    fn start_group(&self, names: &[String]) -> Arc<Group> {
        *lock(&self.shared.last_agents) = names.to_vec();
        *lock(&self.shared.addressed) = None;
        let group = Arc::new(Group::new(names));
        *lock(&self.shared.group) = Some(group.clone());
        self.ui.join(group.clone());
        group
    }

    async fn helper(&self, name: &str, group: &Arc<Group>) -> Option<Turn> {
        // Never started after a stop-all. An agent's task is one task: cancelling it (or the
        // shell going away) stops every agent it runs on.
        let cancel = match &self.task {
            Some(_) if self.cancel().is_cancelled() => return None,
            Some(_) => self.cancel().child_token(),
            None => self.shared.agents.child(self.cancel())?,
        };
        let (mut ctx, ui, seat_id) = seat(&self.shared, name, self.cfg.clone(), cancel, true);
        if self.task.is_none() {
            self.shared.agents.start_user_turn(seat_id);
        }
        // Its card was made before it had a seat, and can be paused from here on.
        self.shared.board(|_| {});
        ctx.llm = self.ctx.llm.clone();
        ctx.capture = self.ctx.capture.clone();
        ctx.checkpoint = self.ctx.checkpoint.clone();
        ctx.hand_off = ctx.llm.is_some();
        ctx.written = self.ctx.written;
        ui.join(group.clone());
        Some(Turn {
            shared: self.shared.clone(),
            cfg: self.cfg.clone(),
            ctx,
            ui,
            utterance: self.utterance,
            text: self.text.clone(),
            gated: false,
            spoken: false,
            panel_task: None,
            reply_to: None,
            task: self.task.clone(),
            show_task: false,
            open_mode: OpenMode::Background,
            cant_tell: Mutex::new(None),
            seat: seat_id,
            split: Mutex::new(Split::Off),
            share_of: None,
            others: Vec::new(),
        })
    }

    /// Asks with `text` to borrow the screen (a bar with Allow) once the agent is not paused,
    /// and waits for the user's yes (said, typed, or Allow tapped on that ask). A new request,
    /// Skip or Stop is a no, nothing times out into a yes, and nothing sent before the ask
    /// answers it. An ask nobody answers within `LEND_ASK_LIMIT` is withdrawn as a no, so a goal
    /// never waits on it for good. With nobody to say yes (headless, or the shell gone before or
    /// during the ask) it never waits.
    async fn ask_to_lend(&self, text: &str) -> Lending {
        let name = self.name().to_string();
        if self.cfg.headless || !self.shared.shell_attached() {
            return Lending::Nobody;
        }
        // A pause first: the ask goes up only once the user has let the agent go on.
        if !self.checkpoint().await {
            return Lending::No;
        }
        // A shell that left during the pause: nobody can answer the ask. One that leaves while
        // it is up ends it (`detached`).
        let mut shell = self.ctx.shell.clone();
        if !self.shared.shell_attached() {
            return Lending::Nobody;
        }
        let mut automatic = self.shared.always_allow_input.subscribe();
        if *automatic.borrow() {
            return Lending::Automatic;
        }
        let reply = {
            let mut inbox = self.ctx.inbox.lock().await;
            // A second yes to an earlier ask never approves this one.
            while inbox.try_recv().is_ok() {}
            let borrow_id = wingsuit_proto::clock::now_ns();
            let mut ask = bar_paused(&name, text);
            ask.borrow_id = Some(borrow_id);
            lock(&self.shared.borrowing).push((name.clone(), borrow_id));
            self.ui.send(CoreMsg::Bar(ask));
            let unanswered = tokio::time::sleep(LEND_ASK_LIMIT);
            tokio::pin!(unanswered);
            let reply = loop {
                // A detach first: when it also stops an agent's task, the outcome still says
                // the user was needed.
                tokio::select! {
                    biased;
                    () = step::detached(&mut shell) => break Lending::Nobody,
                    () = self.cancel().cancelled() => break Lending::No,
                    () = &mut unanswered => break Lending::No,
                    input = inbox.recv() => match input {
                        Some(AgentInput::AllowForeground(id)) if id == borrow_id => break Lending::Yes,
                        Some(AgentInput::Skip) | None => break Lending::No,
                        Some(_) => {}
                    },
                    Ok(_) = automatic.wait_for(|allowed| *allowed) => break Lending::Automatic,
                }
            };
            lock(&self.shared.borrowing).retain(|(_, id)| *id != borrow_id);
            self.ui.answered();
            reply
        };
        match reply {
            Lending::Yes if self.cancel().is_cancelled() => Lending::No,
            reply => reply,
        }
    }

    /// The setting only replaces the answer to a loan request. It cannot
    /// supply a shell, a window lease, or ownership of the foreground.
    fn input_allowed(&self, win: WindowRef) -> bool {
        !self.cancel().is_cancelled()
            && !self.ctx.gate.is_paused()
            && !step::nobody_there(&self.ctx)
            && self.shared.agents.holder(win).as_deref() == Some(self.name())
            && (*self.shared.always_allow_input.borrow()
                || lock(&self.shared.mouse).lent(win, tokio::time::Instant::now()))
    }

    /// Runs `work` with the screen lent to this agent's session alone, and gives it back
    /// whatever happens, a Stop or a panic included. One lend at a time: another agent's
    /// foreground step ends first, and the agent's line says whom it waits for meanwhile
    /// (`doing` again after). `None` when stopped or permission was withdrawn while waiting.
    /// `Err` when the screen could not be lent, or the person used `win` or paused the agent
    /// meanwhile: `work` was chosen for the window as it was before.
    async fn in_front<T>(
        &self,
        win: WindowRef,
        doing: &str,
        work: impl std::future::Future<Output = T>,
    ) -> Option<Result<T, String>> {
        let name = self.name().to_string();
        let gate = self.ctx.gate.watch();
        // Counts the person's input in the window.
        let viewport = || lock(&self.ctx.leases).viewport(win);
        let shown = viewport();
        let line = lock(&self.ui.line).clone();
        let mut waited = false;
        let turn = self
            .shared
            .agents
            .lend(&name, self.cancel(), |holder| {
                waited = true;
                if let Some(line) = &line {
                    let text = copy::waiting_for(holder);
                    self.shared
                        .set_line(line, StepStatus::Active, Some(text), None);
                }
            })
            .await;
        if waited && let Some(line) = &line {
            self.shared
                .set_line(line, StepStatus::Active, Some(doing.to_string()), None);
        }
        let _turn = turn?;
        // Only a Stop ends the agent here. After a pause or the person's own input it looks again.
        if !self.cancel().is_cancelled()
            && (viewport() != shown
                || self.ctx.gate.is_paused()
                || gate.has_changed().unwrap_or(true))
        {
            return Some(Err(copy::DRIVE_VIEW_MOVED.into()));
        }
        // The user may have withdrawn access while another agent had the screen.
        if !self.input_allowed(win) {
            return None;
        }
        let driver = self.shared.driver.clone();
        let session = self.ctx.session.clone();
        if let Err(e) = driver.set_foreground_allowed(&session, true).await {
            return Some(Err(e.to_string()));
        }
        let lent = Lent {
            driver,
            session,
            armed: true,
        };
        let done = if self.input_allowed(win) {
            Some(Ok(work.await))
        } else {
            None
        };
        lent.give_back().await;
        done
    }

    /// Stop and the pause gate get their say. False when stopped.
    async fn checkpoint(&self) -> bool {
        tokio::select! {
            biased;
            () = self.cancel().cancelled() => return false,
            () = self.ctx.gate.wait() => {}
        }
        !self.cancel().is_cancelled()
    }
}

impl Turn {
    /// Bring an app the agent opened to the front, when its model said the person asked to
    /// see it: only on the person's own request in view, never for a helper agent or a group,
    /// and never a window on the blackout list.
    async fn reveal_app(&self, label: &str, win: Option<&WindowInfo>) {
        if self.open_mode != OpenMode::Visible || self.ui.group().is_some() {
            return;
        }
        let Some(opener) = self.shared.opener.as_ref() else {
            return;
        };
        let blackout = self.cfg.blackout_list();
        if drive::check_launch(&self.ctx, label).await.is_err()
            || win.is_some_and(|w| !blackout.allows(&w.bundle_id))
            || !self.checkpoint().await
        {
            return;
        }
        // A probe can have found an already running app without launching it. Check
        // its current bundle before revealing it, including user-defined blackouts.
        if win.is_none() {
            let Ok(windows) = list_windows(&self.shared, self.cancel()).await else {
                return;
            };
            if !front_window(&windows, label).is_some_and(|w| blackout.allows(&w.bundle_id))
                || !self.checkpoint().await
            {
                return;
            }
        }
        let result = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return,
            result = opener.show_app(label) => result,
        };
        if result.is_err() {
            *lock(&self.cant_tell) = Some(bar_problem(
                self.name(),
                &format!("I couldn't bring {label} to the front."),
            ));
        }
    }
}

/// A task loop of the user's own request, while it runs (see `Steering`).
struct Steer {
    /// The agent whose loop it is.
    agent: String,
    /// The loop's turn: words never go to a loop that was stopped.
    cancel: CancellationToken,
    /// What the user said or typed over the loop that it has not read yet.
    said: Vec<Said>,
}

/// Words the user said or typed over a task loop, for its goal.
#[derive(Clone)]
struct Said {
    utterance: u64,
    text: String,
    /// Words the loop never reads run as a request from where they came: typed text is never
    /// checked as overheard speech.
    source: Source,
}

/// The one task loop of the user's own request that runs, unstopped, by seat: what they say or
/// type over it joins its goal. `None` with no such loop, or with two at once: which one the
/// words are for is unclear.
fn steerable(steering: &mut HashMap<u64, Steer>) -> Option<(u64, &mut Steer)> {
    let mut open = steering
        .iter_mut()
        .filter(|(_, s)| !s.cancel.is_cancelled());
    match (open.next(), open.next()) {
        (Some((&seat, slot)), None) => Some((seat, slot)),
        _ => None,
    }
}

/// The words of `said`, oldest first.
fn texts(said: &[Said]) -> Vec<String> {
    said.iter().map(|s| s.text.clone()).collect()
}

/// While the user's own task loop runs, what they say or type over it goes to its goal
/// (`Controller::steer`). Closing it hands back what the loop never read: those words run as a
/// request of their own, unless the loop was stopped.
struct Steering<'a> {
    shared: &'a Shared,
    seat: u64,
}

impl<'a> Steering<'a> {
    fn open(shared: &'a Shared, seat: u64, agent: &str, cancel: CancellationToken) -> Self {
        let slot = Steer {
            agent: agent.to_string(),
            cancel,
            said: Vec::new(),
        };
        lock(&shared.steering).insert(seat, slot);
        shared.steering_changed();
        Self { shared, seat }
    }
}

impl Drop for Steering<'_> {
    fn drop(&mut self) {
        let Some(slot) = lock(&self.shared.steering).remove(&self.seat) else {
            return;
        };
        self.shared.steering_changed();
        let stopped = slot.cancel.is_cancelled();
        for said in slot.said {
            self.shared.tracer.mark(
                names::CORRECTION_RETURNED,
                Some(said.utterance),
                Some(&slot.agent),
                json!({"outcome": if stopped { "dropped" } else { "request" }}),
            );
            if !stopped {
                let _ = self.shared.internal.send(Internal::Unread(said));
            }
        }
    }
}

/// The task loop’s connection to the panel and this turn’s window leases.
struct PanelHost<'a> {
    turn: &'a Turn,
    lines: Mutex<Vec<LineRef>>,
    /// What the user added to the goal while the loop worked, oldest first.
    added: Mutex<Vec<Said>>,
    /// Whether the first turn may share the request among agents ([`Split::Offered`]).
    splits: bool,
}

#[async_trait::async_trait]
impl drive::DriveHost for PanelHost<'_> {
    fn manages_leases(&self) -> bool {
        true
    }

    fn files(&self) -> Option<Arc<dyn Files>> {
        self.turn.shared.files.clone()
    }

    fn splits(&self) -> bool {
        self.splits
    }

    fn progress(&self, phase: Progress) -> bool {
        self.turn.progress(phase);
        true
    }

    fn steer(&self) -> Vec<String> {
        let said = lock(&self.turn.shared.steering)
            .get_mut(&self.turn.seat)
            .map(|slot| std::mem::take(&mut slot.said))
            .unwrap_or_default();
        for s in &said {
            self.turn.shared.tracer.mark(
                names::CORRECTION_READ,
                Some(s.utterance),
                Some(self.turn.name()),
                json!({}),
            );
        }
        let words = texts(&said);
        if let Some(checkpoint) = &self.turn.ctx.checkpoint
            && !words.is_empty()
        {
            checkpoint.correct(&words, |goal| drive::with_added(goal, &words));
        }
        if let Some(goal) = words.iter().rev().find_map(|s| PanelGoal::change(s)) {
            self.turn.shared.show_goal(self.turn.name(), goal);
        }
        lock(&self.added).extend(said);
        words
    }

    fn unheard(&self, words: &[String]) {
        // The last words it took go back where it took them from, ahead of any said since:
        // closing the steering runs them as a request of their own, unless the loop was stopped.
        let back: Vec<_> = {
            let added = lock(&self.added);
            added[added.len().saturating_sub(words.len())..].to_vec()
        };
        if let Some(slot) = lock(&self.turn.shared.steering).get_mut(&self.turn.seat) {
            slot.said.splice(0..0, back);
        }
    }

    async fn enter(&self, win: &WindowInfo) -> bool {
        self.turn.shared.card(self.turn.name(), win, &self.turn.cfg);
        let acquired = matches!(
            self.turn
                .shared
                .agents
                .acquire(self.turn.name(), win.win, self.turn.cancel(), |_| {})
                .await,
            Leased::Yes
        );
        // The agent works in one window at a time: the one it came from is free again.
        if acquired {
            self.turn.shared.agents.keep_only(self.turn.name(), win.win);
        }
        acquired
    }

    async fn show(&self, win: &WindowInfo) {
        self.turn.reveal_app(&win.app_name, Some(win)).await;
    }

    fn can_present(&self, win: WindowRef) -> bool {
        self.turn.ui.group().is_none() && self.turn.input_allowed(win)
    }

    async fn refresh_window(&self, win: &WindowInfo) -> Result<(), &'static str> {
        match self
            .turn
            .in_front(
                win.win,
                "Bringing the window into view",
                self.refresh_lent_window(win),
            )
            .await
        {
            Some(Ok(result)) => result,
            Some(Err(_)) => Err("I couldn't start foreground control."),
            None => Err("I don't have foreground access to this window."),
        }
    }

    async fn refresh_lent_window(&self, win: &WindowInfo) -> Result<(), &'static str> {
        let turn = self.turn;
        let opener = turn
            .shared
            .opener
            .as_ref()
            .ok_or("This session cannot show windows.")?;
        if !win.other_desktop
            || turn.cfg.dry_run
            || turn.cfg.headless
            || turn.ui.group().is_some()
            || win.bundle_id.is_empty()
            || !turn.cfg.blackout_list().allows(&win.bundle_id)
            || web::private_browser_window(win)
            || !sysprompt::usable(win)
        {
            return Err("This window cannot be brought forward in this session.");
        }
        // App activation can pick a different window. Resolve identity again
        // after waiting for the foreground and refuse ambiguity.
        let driver = &turn.shared.driver;
        let windows = driver
            .list_windows()
            .await
            .map_err(|_| "I couldn't check the open windows.")?;
        let mut candidates = windows.iter().filter(|w| {
            w.workable()
                && (w.bundle_id == win.bundle_id || w.app_name.eq_ignore_ascii_case(&win.app_name))
        });
        let current = candidates
            .next()
            .ok_or("The original window disappeared.")?;
        if candidates.next().is_some() {
            return Err(
                "This app has multiple windows. I couldn't bring just the requested one forward.",
            );
        }
        if current.win != win.win
            || current.bundle_id != win.bundle_id
            || current.app_name != win.app_name
            || !sysprompt::usable(current)
            || web::private_browser_window(current)
        {
            return Err("The app or window changed before I could bring it forward.");
        }
        if current.on_screen {
            return Ok(());
        }
        // A navigation may have changed the title since the model's turn.
        // Require two current sources to agree before presenting that view.
        if current.title != win.title {
            let fresh = driver
                .snapshot(&turn.ctx.session, win.win)
                .await
                .map_err(|_| "I couldn't verify the new window title.")?;
            if fresh.info.win != current.win
                || fresh.info.bundle_id != current.bundle_id
                || fresh.info.title != current.title
                || !fresh.info.other_desktop
            {
                return Err(
                    "The window and its contents still disagree. I couldn't verify the new title.",
                );
            }
        }
        if driver.screen_locked().await || !turn.input_allowed(win.win) {
            return Err("I lost foreground access before the window could be shown.");
        }
        opener
            .show_app(&current.app_name)
            .await
            .map_err(|_| "macOS couldn't bring this app forward.")?;
        let shown = async {
            // WindowServer can expose a single frame during a Space transition
            // before the app is ready for input. Require a stable visible read.
            let mut was_visible = false;
            loop {
                if !turn.input_allowed(win.win) {
                    return Err("I lost foreground access while checking the window.");
                }
                let visible = driver
                    .snapshot(&turn.ctx.session, win.win)
                    .await
                    .is_ok_and(|snap| {
                        snap.info.win == win.win
                            && snap.info.bundle_id == win.bundle_id
                            && snap.info.on_screen
                            && !snap.info.other_desktop
                            && !web::private_browser_window(&snap.info)
                            && sysprompt::usable(&snap.info)
                    });
                if visible && was_visible {
                    return Ok(());
                }
                was_visible = visible;
                sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::select! {
            () = turn.cancel().cancelled() => Err("Stopped while checking the window."),
            result = tokio::time::timeout(Duration::from_secs(3), shown) =>
                result.unwrap_or(Err("macOS didn't show the original window in time.")),
        }
    }

    /// The web rule's own launch: the same opener, preview, window match and address check,
    /// always in the background, looking for no link.
    async fn go(
        &self,
        page: &web::WebRequest,
        front: bool,
    ) -> Result<(WindowInfo, String), StepOutcome> {
        let turn = self.turn;
        // `Err(None)` is a cancel; a driver error is a page that could not be checked.
        let windows = list_windows(&turn.shared, turn.cancel())
            .await
            .map_err(|err| {
                err.map_or(StepOutcome::Cancelled, |_| {
                    StepOutcome::Failed(copy::web_failed(page.browser.as_ref()))
                })
            })?;
        // In view only when the model said the person asked to see it, on their own request.
        let mode = if front && turn.open_mode == OpenMode::Visible && turn.ui.group().is_none() {
            OpenMode::Visible
        } else {
            OpenMode::Background
        };
        turn.launch_page(page, &windows, mode)
            .await?
            .ok_or_else(|| StepOutcome::Failed(copy::web_failed(page.browser.as_ref())))
    }

    async fn ask_pointer(&self, win: &WindowInfo) -> bool {
        let shared = &self.turn.shared;
        // One ask at a time. An agent that asked while another's ask about the same window was
        // up takes that answer: the person is never asked twice for one window at once.
        let _asking = shared.mouse_ask.lock().await;
        if self.turn.cancel().is_cancelled() || step::nobody_there(&self.turn.ctx) {
            return false;
        }
        {
            let now = tokio::time::Instant::now();
            let mut lends = lock(&shared.mouse);
            if lends.lent(win.win, now) {
                return true;
            }
            if lends.kept_lately(win.win, now) {
                return false;
            }
        }
        let yes = match self
            .turn
            .ask_to_lend(&copy::borrow_pointer(&win.app_name))
            .await
        {
            // An automatic answer is never a ten-minute window loan.
            Lending::Automatic => return self.turn.input_allowed(win.win),
            Lending::Yes => true,
            Lending::No => false,
            Lending::Nobody => return false,
        };
        // A Stop while it was up is a no that clears every lend: nothing to remember.
        if !self.turn.cancel().is_cancelled() {
            lock(&shared.mouse).answer(win.win, yes, tokio::time::Instant::now());
        }
        yes
    }

    fn pointer_lent(&self, win: &WindowInfo) -> bool {
        // A new goal still starts in the background unless the user lent this window.
        !step::nobody_there(&self.turn.ctx)
            && lock(&self.turn.shared.mouse).lent(win.win, tokio::time::Instant::now())
    }

    fn pointer_still_lent(&self, win: WindowRef) -> bool {
        self.turn.input_allowed(win)
    }

    /// Keep the chosen gesture inside the user's mouse loan.
    /// Preserve the gesture when the user lends Wingsuit the pointer.
    async fn click_in_front(
        &self,
        session: &str,
        win: wingsuit_proto::screen::WindowRef,
        x: f64,
        y: f64,
        press: Option<wingsuit_hands::driver::Press>,
    ) -> Option<Result<wingsuit_hands::driver::ActionOutcome, String>> {
        let driver = self.turn.shared.driver.clone();
        let click = driver.click_point_as(session, win, x, y, press);
        match self.turn.in_front(win, copy::DRIVE_POINTER, click).await? {
            Ok(Ok(done)) => Some(Ok(done)),
            Ok(Err(e)) => Some(Err(e.to_string())),
            Err(why) => Some(Err(why)),
        }
    }

    async fn drag_in_front(
        &self,
        session: &str,
        win: wingsuit_proto::screen::WindowRef,
        from: (f64, f64),
        to: (f64, f64),
    ) -> Option<Result<wingsuit_hands::driver::ActionOutcome, String>> {
        let driver = self.turn.shared.driver.clone();
        let drag = driver.drag(session, win, from, to);
        // The outer result is the lend, the inner one is the driver's.
        match self.turn.in_front(win, copy::DRIVE_POINTER, drag).await? {
            Ok(Ok(done)) => Some(Ok(done)),
            Ok(Err(e)) => Some(Err(e.to_string())),
            Err(why) => Some(Err(why)),
        }
    }

    async fn menu_in_front(
        &self,
        session: &str,
        win: wingsuit_proto::screen::WindowRef,
        x: f64,
        y: f64,
    ) -> Option<Result<Vec<String>, String>> {
        let driver = self.turn.shared.driver.clone();
        // Read beside the click: the driver gives the front back as the click returns, and the
        // menu closes with it.
        let opened = async move {
            let click = driver.click_point(session, win, x, y);
            let menu = driver.take_open_menu(win, MENU_OPENS);
            tokio::pin!(click, menu);
            tokio::select! {
                titles = &mut menu => (click.await, titles),
                done = &mut click => {
                    let late = tokio::time::timeout(MENU_LATE, menu).await;
                    (done, late.unwrap_or_default())
                }
            }
        };
        match self.turn.in_front(win, copy::DRIVE_POINTER, opened).await? {
            Ok((Ok(_), menu)) => Some(Ok(menu)),
            Ok((Err(e), _)) => Some(Err(e.to_string())),
            Err(why) => Some(Err(why)),
        }
    }

    async fn input_in_front(&self, input: drive::FieldInput<'_>) -> drive::FieldResult {
        match self
            .turn
            .in_front(input.window(), copy::DRIVE_KEYS, input.deliver())
            .await
        {
            Some(Ok(out)) => out,
            Some(Err(why)) if why == copy::DRIVE_VIEW_MOVED => drive::FieldResult::Moved,
            Some(Err(_)) => drive::FieldResult::Failed(copy::BACKGROUND_TYPING),
            None => drive::FieldResult::Cancelled,
        }
    }

    async fn keys_in_front(
        &self,
        session: &str,
        win: wingsuit_proto::screen::WindowRef,
        keys: &[String],
        typing: bool,
    ) -> Option<Result<wingsuit_hands::driver::ActionOutcome, String>> {
        let driver = self.turn.shared.driver.clone();
        let typed = async move {
            let mut done = Err("no keys to press".to_string());
            for key in keys {
                if !self.turn.input_allowed(win) {
                    return Err("stopped".to_string());
                }
                // Text goes as written, and a key goes by its name.
                let result = if typing {
                    driver.type_front_text(session, win, key).await
                } else {
                    driver.press_keys(session, win, key).await
                };
                match result {
                    Ok(out) => done = Ok(out),
                    Err(e) => return Err(e.to_string()),
                }
            }
            done
        };
        match self.turn.in_front(win, copy::DRIVE_KEYS, typed).await? {
            Ok(done) => Some(done),
            Err(why) => Some(Err(why)),
        }
    }

    fn line(&self, text: &str) -> usize {
        let line = self
            .turn
            .shared
            .push_line(self.turn.name(), text, StepStatus::Active);
        self.turn.ui.set_line(Some(line.clone()));
        let label = crate::status::progress_label(text, StepStatus::Active);
        let message = {
            let board = lock(&self.turn.shared.board);
            let app = board.status.agents.iter().find(|agent| {
                board.status.interactive
                    && agent.name == self.turn.name()
                    && agent.win.is_some()
                    && !agent.app.is_empty()
                    && !label.starts_with("Opening")
                    && label != crate::status::WAITING
            });
            app.map_or_else(|| label.into(), |a| format!("{label} in {}", a.app))
        };
        self.turn
            .ui
            .send(CoreMsg::Bar(bar_driving(self.turn.name(), &message)));
        let mut lines = lock(&self.lines);
        lines.push(line);
        lines.len() - 1
    }

    fn line_end(&self, i: usize, ok: bool) {
        let line = lock(&self.lines).get(i).cloned();
        if let Some(line) = line {
            let status = if ok {
                StepStatus::Done
            } else {
                StepStatus::Failed
            };
            self.turn.shared.set_line(&line, status, None, None);
            self.turn.ui.set_line(None);
        }
    }
}

/// `items` grouped by the app each works in, each group in the order said and the groups in
/// the order their first item was said. An item with no app is a group of its own.
fn same_app<T>(items: Vec<T>, app: impl Fn(&T) -> Option<String>) -> Vec<Vec<T>> {
    let mut groups: Vec<(Option<String>, Vec<T>)> = Vec::new();
    for item in items {
        let key = app(&item);
        match groups.iter_mut().find(|(k, _)| key.is_some() && *k == key) {
            Some((_, group)) => group.push(item),
            None => groups.push((key, vec![item])),
        }
    }
    groups.into_iter().map(|(_, group)| group).collect()
}

/// Shares past `max` queue on the last agent, in the order they were said.
fn bucket<T>(mut items: Vec<T>, max: usize) -> Vec<Vec<T>> {
    let max = max.max(1);
    if items.len() <= max {
        return items.into_iter().map(|item| vec![item]).collect();
    }
    let rest = items.split_off(max - 1);
    let mut groups: Vec<Vec<T>> = items.into_iter().map(|item| vec![item]).collect();
    groups.push(rest);
    groups
}

/// Where an agent starts when nothing else says: the focused window it may use, else the first
/// one on screen it may use. Never a window on the blackout list, a private browsing window or
/// a macOS prompt.
fn usable_start(windows: &[WindowInfo], cfg: &PilotConfig) -> Option<WindowInfo> {
    let blackout = cfg.blackout_list();
    let usable = |w: &&WindowInfo| {
        w.on_screen
            && blackout.allows(&w.bundle_id)
            && sysprompt::usable(w)
            && !web::private_browser_window(w)
    };
    windows
        .iter()
        .filter(usable)
        .find(|w| w.focused)
        .or_else(|| windows.iter().find(usable))
        .cloned()
}

/// Why the loop may not start in the focused window: it is on the blackout list or a private
/// browsing window. A macOS prompt in front is not a refusal: the loop starts in the frontmost
/// window it may use and never reads the prompt.
fn blackout_focus(windows: &[WindowInfo], cfg: &PilotConfig) -> Option<String> {
    let focused = windows.iter().find(|w| w.on_screen && w.focused)?;
    if !cfg.blackout_list().allows(&focused.bundle_id) {
        Some(copy::blackout(&focused.app_name))
    } else if web::private_browser_window(focused) {
        Some(copy::PRIVATE_WINDOW.to_string())
    } else {
        None
    }
}

/// A passive message left by one agent. Only a task-loop question can have a reply.
struct GroupNotice {
    bar: BarState,
    reply: Option<DriveAsk>,
}

impl GroupNotice {
    fn new(bar: BarState) -> Self {
        Self { bar, reply: None }
    }

    fn matches(&self, agent: &str, out: &StepOutcome) -> bool {
        // A numbered choice, a countdown or a foreground request is over with its step.
        if self.bar.kind != BarKind::Waiting
            || self.bar.borrow_id.is_some()
            || self.bar.button.is_some()
            || self.bar.countdown_ms.is_some()
        {
            return false;
        }
        match out {
            StepOutcome::Question(text) => self.bar == bar_waiting(agent, text),
            StepOutcome::Failed(_) | StepOutcome::Blocked(_) => {
                self.bar.feedback == Some(BarFeedback::Problem) && self.reply.is_none()
            }
            StepOutcome::Waiting(_) | StepOutcome::NeedsForeground(_) | StepOutcome::Deferred => {
                self.reply.is_none()
            }
            _ => false,
        }
    }
}

struct AgentEnd {
    /// A finished agent can still be stopped while its peers are running.
    cancel: CancellationToken,
    /// What the agent still has to tell the person.
    notice: Option<GroupNotice>,
    /// Its work is done, and the final check confirmed all of it.
    confirmed: bool,
}

impl AgentEnd {
    /// Every one of the request's `agents` did its part, confirmed, with nothing left to say.
    /// An agent that never started has no end here.
    fn all_confirmed(ends: &[Self], agents: usize) -> bool {
        ends.len() == agents
            && ends
                .iter()
                .all(|end| end.confirmed && end.notice.is_none() && !end.cancel.is_cancelled())
    }

    fn notice(ends: Vec<Self>, status: &PilotStatus) -> Option<GroupNotice> {
        ends.into_iter()
            .filter(|end| !end.cancel.is_cancelled())
            .filter_map(|end| end.notice)
            .filter(|notice| {
                notice.reply.as_ref().is_none_or(|ask| {
                    ask.current()
                        && notice.bar == ask.prompt()
                        && status.agents.iter().any(|a| {
                            a.name == ask.agent
                                && a.state == AgentState::Waiting
                                && match &ask.target {
                                    ReplyTarget::Window(w) => a.win == Some(w.win),
                                    ReplyTarget::Choose(_) => true,
                                }
                        })
                })
            })
            // Stable agent order, regardless of which planner answered first.
            .min_by_key(|notice| match notice.bar.feedback {
                Some(BarFeedback::Question) => 0,
                Some(BarFeedback::Problem) => 1,
                _ => 2,
            })
    }
}

/// The user's answer to an ask to borrow the screen.
/// How long an ask to borrow the screen or the mouse stays up unanswered before it is a no. Live,
/// one unanswered ask held a click for 412 s.
const LEND_ASK_LIMIT: Duration = Duration::from_secs(60);

enum Lending {
    /// The live setting, valid only while it stays on.
    Automatic,
    Yes,
    No,
    /// Nobody can answer: headless, or the shell is gone.
    Nobody,
}

/// The screen lent to an agent's session. Given back with `give_back`; dropped without it (a
/// panic in the retry), it is given back from a task of its own.
struct Lent {
    driver: Arc<dyn Driver>,
    session: String,
    armed: bool,
}

impl Lent {
    async fn give_back(mut self) {
        self.armed = false;
        let _ = self
            .driver
            .set_foreground_allowed(&self.session, false)
            .await;
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let driver = self.driver.clone();
        let session = std::mem::take(&mut self.session);
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let _ = driver.set_foreground_allowed(&session, false).await;
            });
        }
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
    windows_for(shared, cancel, None).await
}

/// How long a tab that was sent on to another site must stay at one address to be the page that
/// opened.
const SENT_ON_SETTLE: Duration = Duration::from_millis(1200);
/// How long a background open gets to show in some window's title before the browser's front
/// window is asked for its address: a page opened where the same one was changes no title.
const SAME_TITLE_WAIT: Duration = Duration::from_millis(700);

/// How long a click in front may take to open a menu, and how long one may still open after the
/// click returned.
const MENU_OPENS: Duration = Duration::from_millis(2000);
const MENU_LATE: Duration = Duration::from_millis(300);

/// Preserve hidden copies of the requested app. With an unknown target
/// (including the default browser), keep the full cross-app inventory.
async fn windows_for(
    shared: &Shared,
    cancel: &CancellationToken,
    bundle: Option<&str>,
) -> Result<Vec<WindowInfo>, Option<DriverError>> {
    let query = match bundle {
        Some(bundle) => shared.driver.windows_including_hidden(bundle),
        None => shared.driver.list_windows(),
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(None),
        r = query => r.map_err(Some),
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
        .agent(&ctx.name);
    let out = shared.driver.snapshot(&ctx.session, win).await;
    match &out {
        Ok(s) => span.attr("elements", json!(s.elements.len())).end(),
        Err(e) => span.attr("error", json!(e.to_string())).end(),
    }
    out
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
    // A macOS prompt is never listed to a model, not even by its title.
    let allowed: Vec<&WindowInfo> = windows
        .iter()
        .filter(|w| w.on_screen && blackout.allows(&w.bundle_id) && !sysprompt::is_prompt(w))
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
        r = shared.router.quick(input) => r.map_err(Some),
    }
}

/// Not for the pilot: `for_me` under the bar, or chatter the model is sure of.
fn ignored(q: &QuickAnswers) -> bool {
    q.for_me < FOR_ME_MIN || (q.kind == SpeechKind::Chatter && q.kind_conf >= CHATTER_MIN)
}

/// An app's front window: its focused one, else its first on screen, else one on a desktop that
/// isn't showing, matching its name in any case. Never any other off-screen window: cua lists
/// off-screen helpers for running apps (`cua-driver-mcp.md` §3).
fn front_window<'a>(windows: &'a [WindowInfo], app: &str) -> Option<&'a WindowInfo> {
    let mine = || {
        windows
            .iter()
            .filter(move |w| w.workable() && w.app_name.eq_ignore_ascii_case(app))
    };
    mine()
        .find(|w| w.focused)
        .or_else(|| mine().find(|w| w.on_screen))
        .or_else(|| mine().next())
}

fn is_stop(text: &str) -> bool {
    STOP_WORDS.contains(&words(text).as_str())
}

fn is_resume(text: &str) -> bool {
    RESUME_WORDS.contains(&words(text).as_str())
}

/// Where the bar rests: listening in Always mode, a dot otherwise.
fn rest_bar(cfg: &PilotConfig) -> BarState {
    match cfg.listen_mode {
        ListenMode::Always => bar_listening(""),
        ListenMode::Hold | ListenMode::Tap => bar_idle(),
    }
}

/// The rest bar with the word a confirmed request ends on. The shell shows it for a moment.
fn done_bar(rest: &BarState) -> BarState {
    let mut bar = rest.clone();
    match bar.kind {
        // The text of a listening bar is the person's speech.
        BarKind::Listening => bar.detail = Some(copy::DONE.into()),
        _ => bar.text = copy::DONE.into(),
    }
    bar
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Re-review N1: the user pauses an agent just before its ask to borrow the screen
    /// goes up. The ask never replaces the paused bar or the Paused dot; it comes up on resume.
    #[test]
    fn a_borrow_ask_after_a_hold_waits_behind_the_paused_bar() {
        let g = Group::new(&["A".to_string(), "B".to_string()]);
        let paused = bar_paused("B", &copy::paused("B", "Numbers"));
        g.hold("B", paused.clone());
        let ask = bar_paused("B", &copy::borrow("Numbers"));
        g.ask("B", ask.clone());
        assert_eq!(g.bar(), paused);
        assert_eq!(g.shown_ask(), None, "no ask is up: a yes cannot reach it");
        let state = lock(&g.agents)
            .iter()
            .find(|a| a.name == "B")
            .map(|a| a.state);
        assert_eq!(state, Some(AgentState::Paused));
        g.resumed("B");
        assert_eq!(g.bar(), ask);
        assert_eq!(g.shown_ask().as_deref(), Some("B"));
    }

    fn window(app: &str, id: u32, focused: bool) -> WindowInfo {
        WindowInfo {
            win: WindowRef {
                pid: id as i32,
                window_id: id,
            },
            app_name: app.into(),
            bundle_id: String::new(),
            title: String::new(),
            frame: wingsuit_proto::screen::Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            other_desktop: false,
            focused,
        }
    }

    #[test]
    fn grouped_prompts_keep_only_the_displayed_agents_reply() {
        let shell = watch::channel(true).0;
        let question = "Please name the color.";
        let end = |name: &str, id| {
            let ask = DriveAsk {
                agent: name.into(),
                utterance: 1,
                shell: shell.subscribe(),
                cancel: CancellationToken::new(),
                goal: format!("Choose a color in {name}"),
                panel_goal: PanelGoal::new("Choose a color"),
                question: question.into(),
                target: ReplyTarget::Window(window(name, id, false)),
                asked_at: 0,
                until: Instant::now() + DRIVE_ASK_TTL,
                saved: None,
            };
            let notice = GroupNotice {
                bar: ask.prompt(),
                reply: Some(ask),
            };
            assert!(notice.matches(name, &StepOutcome::Question(question.into())));
            assert!(!notice.matches("Z", &StepOutcome::Question(question.into())));
            assert!(!notice.matches(name, &StepOutcome::Blocked(question.into())));
            assert!(!notice.matches(name, &StepOutcome::Cancelled));
            AgentEnd {
                cancel: CancellationToken::new(),
                notice: Some(notice),
                confirmed: false,
            }
        };
        let mut status = PilotStatus::default();
        for (name, id) in [("A", 1), ("B", 2)] {
            let card = Shared::agent(&mut status, name);
            card.state = AgentState::Waiting;
            card.win = Some(window(name, id, false).win);
        }
        let choose = |ends, status: &PilotStatus| {
            AgentEnd::notice(ends, status).map(|shown| {
                let reply = shown.reply.unwrap();
                assert_eq!(reply.prompt(), shown.bar);
                let ReplyTarget::Window(w) = reply.target else {
                    unreachable!()
                };
                w.win.window_id
            })
        };
        assert_eq!(choose(vec![end("A", 1), end("B", 2)], &status), Some(1));
        let stopped = end("A", 1);
        stopped.cancel.cancel();
        assert_eq!(choose(vec![stopped, end("B", 2)], &status), Some(2));
        assert_eq!(choose(vec![end("A", 2)], &status), None);
        for state in [AgentState::Paused, AgentState::Failed, AgentState::Done] {
            status.agents[0].state = state;
            assert_eq!(choose(vec![end("A", 1), end("B", 2)], &status), Some(2));
        }
        let detached = end("B", 2);
        shell.send_replace(false);
        shell.send_replace(true);
        assert_eq!(choose(vec![detached], &status), None);
    }

    /// "Done" needs every agent's own confirmed end.
    #[test]
    fn a_group_says_done_only_when_every_agent_confirmed_its_part() {
        let end = |confirmed| AgentEnd {
            cancel: CancellationToken::new(),
            notice: None,
            confirmed,
        };
        assert!(AgentEnd::all_confirmed(&[end(true), end(true)], 2));
        assert!(!AgentEnd::all_confirmed(&[end(true), end(false)], 2));
        assert!(!AgentEnd::all_confirmed(&[end(true)], 2), "one never ran");
        let stopped = end(true);
        stopped.cancel.cancel();
        assert!(!AgentEnd::all_confirmed(&[end(true), stopped], 2));
        let mut unsure = end(true);
        unsure.notice = Some(GroupNotice::new(bar_idle()));
        assert!(!AgentEnd::all_confirmed(&[end(true), unsure], 2));
    }

    /// The word never takes the place of the person's speech on a listening bar.
    #[test]
    fn done_goes_beside_the_microphone_in_always_mode() {
        let idle = done_bar(&bar_idle());
        assert_eq!((idle.text.as_str(), idle.detail), ("Done", None));
        let listening = done_bar(&bar_listening(""));
        assert_eq!(listening.text, "");
        assert_eq!(listening.detail.as_deref(), Some("Done"));
    }

    // ------------------------------------------------ QA 2026-12-16: the right window

    fn titled(app: &str, id: u32, title: &str, focused: bool) -> WindowInfo {
        WindowInfo {
            title: title.into(),
            ..window(app, id, focused)
        }
    }

    /// The desk during QA, front to back: the macOS screen-capture alert in front (focused or,
    /// as cua reports an app it does not list, not), then Spotify, a TextEdit document,
    /// Preview and Calculator.
    fn desk(alert_focused: bool) -> Vec<WindowInfo> {
        vec![
            titled("UserNotificationCenter", 1, "", alert_focused),
            titled("Spotify", 2, "Spotify Premium", false),
            titled("TextEdit", 3, "shopping-list.txt", false),
            titled("Preview", 4, "receipt.pdf", false),
            titled("Calculator", 5, "Calculator", false),
        ]
    }

    /// The agent starts in the frontmost window it may use: never the macOS prompt in front,
    /// whether cua reports it focused or not.
    #[test]
    fn the_agent_starts_past_a_macos_prompt_in_front() {
        let cfg = PilotConfig::default();
        for alert_focused in [true, false] {
            let start = usable_start(&desk(alert_focused), &cfg).map(|w| w.app_name);
            assert_eq!(start.as_deref(), Some("Spotify"), "{alert_focused}");
        }
        let mut desk = desk(true);
        desk[2].focused = true;
        let start = usable_start(&desk, &cfg).map(|w| w.app_name);
        assert_eq!(start.as_deref(), Some("TextEdit"));
    }
}
