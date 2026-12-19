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
//! **Single flight.** Every task first waits for every task started before it, so one request
//! runs at a time. Within a request whose tasks span apps, one agent per app (A, B, …) works
//! side by side, each in its own driver session with its own token, pause gate, inbox and undo
//! log (`agents`). An agent takes a window's lease before it works there; the user's hand in a
//! leased window cancels a countdown there or pauses that agent alone. A step the app refuses
//! in the background borrows the screen only after the user's yes, and always gives it back.
//! Voice edits and dictation take no lease, so the user's hand in that window does not pause
//! them (tracked for later).
//!
//! **Focus.** Only an interactive user asking to open something can bring it forward,
//! once the turn ends. Probes, automatic launches, parallel agents and tagged tasks use
//! background input. Nothing moves the user's cursor.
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
use wingsuit_eyes::candidates;
use wingsuit_hands::{Driver, DriverError, ElementRef};
use wingsuit_llm::router::LlmRouter;
use wingsuit_proto::messages::{
    ActivityKind, AgentDot, AgentState, BarFeedback, BarKind, BarState, CoreMsg, HotkeyAction,
    Mark, StepLine, StepStatus, StuckReply, TaskState,
};
use wingsuit_proto::screen::{ActionKind, Element, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{SpanGuard, Tracer, names};

use crate::agent::{AgentCtx, AgentInput, Asks};
use crate::agents::{self, AgentManager, Leased};
use crate::answer::{AskReply, parse_answer};
use crate::commit::{Phase, is_text_role};
use crate::config::{ListenMode, PilotConfig};
use crate::copy;
use crate::crew;
use crate::dictation::{keystrokes, parse_edit, try_apply};
use crate::drive;
use crate::events::{PilotEvent, TaskTag};
use crate::facts::MacFacts;
use crate::files::{self, FilePlan, Files};
use crate::gate::PauseGate;
use crate::notice::NoticeUi;
use crate::plan::{self, Secret, TaskSpec, command_key, shortcut_for};
use crate::rollback::{Scope, UndoEntry, UndoKind, undo_scope};
use crate::skills::{
    SKILLS_ERROR, Selector, Skill, SkillError, SkillStep, SkillStore, app_key, fingerprint,
};
use crate::spans::{Span, SpanLabel, segment, segment_in};
use crate::status::{AgentStatus, PilotStatus, Progress, TASK_HISTORY, TaskRecord};
use crate::step::{
    self, Intent, MODELS_UP, StepOutcome, Stepped, glide_ms, replay_step, run_step_detailed,
};
use crate::sysprompt;
use crate::teach::{self, TeachOutcome};
use crate::text::words;
use crate::ui::{
    MarkIds, NullUi, UiOut, bar_acting, bar_agents, bar_answer, bar_driving, bar_idle,
    bar_listening, bar_paused, bar_problem, bar_thinking, bar_waiting,
};
use crate::verify;
use crate::verify::CaptureGate;
use crate::vision::Ocr;
use crate::web::{self, OpenMode, Opener};

mod destinations;
mod documents;
mod file_launch;
mod file_tools;
#[cfg(target_os = "macos")]
mod image_export;
#[cfg(target_os = "macos")]
mod image_selection;
mod invoice_folder;
mod native_launch;
mod new_document;
mod open_window;
#[cfg(target_os = "macos")]
mod subset;
mod task_input;

/// The agent every request starts on. A request across apps adds B, C, … (`agents::assign`).
const AGENT: &str = "A";
/// Events that may queue before senders wait.
const EVENTS: usize = 64;
/// How long a turn end waits for the utterance's final transcript.
const FINAL_WAIT: Duration = Duration::from_millis(300);
// The last few words can change the destination or add a constraint. Wait
// through the speech finalizer for an unresolved launch, waking on its final.
const DESTINATION_WAIT: Duration = Duration::from_millis(1_600);
/// Below this `for_me`, an utterance in Always mode is not for the pilot. Deliberately low:
/// Kev's `for_me` sits at 0.43–0.70 whatever is said (`systemone.md` §8 item 2). Raise it only
/// when `evals/quick/` shows a model that separates the cases.
const FOR_ME_MIN: f32 = 0.3;
/// At or above this, a `chatter` answer means the utterance is not for the pilot.
const CHATTER_MIN: f32 = 0.7;
/// A quick `window` answer at or above this picks the window.
const WINDOW_MIN: f32 = 0.6;
/// A document title named in the words picks its window only with at least this many letters
/// (pinned): "a" or "q4" are not a document.
const TITLE_MIN_CHARS: usize = 4;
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
            fired: Mutex::new(HashMap::new()),
            dictated: Mutex::new(None),
            last_bar: Mutex::new(None),
            group: Mutex::new(None),
            last_agents: Mutex::new(Vec::new()),
            last_apps: Mutex::new(Vec::new()),
            undo_ask: Mutex::new(None),
            addressed: Mutex::new(None),
            borrowing: Mutex::new(Vec::new()),
            skills,
            recorded: Mutex::new(None),
            shell: watch::channel(true).0,
            llm,
            ocr,
            facts,
            opener,
            files,
            lesson: Mutex::new(None),
            asks: Arc::default(),
            capture: Mutex::default(),
            drive_ask: Mutex::new(None),
            panel_questions: Mutex::default(),
            recent_web: Mutex::new(None),
            worked: Mutex::default(),
            file_ask: Mutex::new(None),
            missing_source_until: Mutex::new(None),
            steering: Mutex::default(),
            internal: internal_tx.clone(),
            mouse: Mutex::default(),
            mouse_ask: tokio::sync::Mutex::new(()),
        });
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
            show_me: None,
            busy: false,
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
    /// Who is working: sessions, tokens, pause gates, inboxes, undo logs and window leases.
    agents: Arc<AgentManager>,
    ids: Arc<MarkIds>,
    status: watch::Sender<PilotStatus>,
    board: Mutex<Board>,
    /// Mid-sentence fires, by utterance. At most one each. An entry stays until that
    /// utterance's turn has read it, or the turn is gone (see `Controller::prune_fired`).
    fired: Mutex<HashMap<u64, Fired>>,
    dictated: Mutex<Option<Dictated>>,
    /// The last bar an agent asked for, shown again when it resumes.
    last_bar: Mutex<Option<BarState>>,
    /// The agents working on one request side by side, while they do.
    group: Mutex<Option<Arc<Group>>>,
    /// The agents the last request ran on, when it ran on more than one: "undo that" means the
    /// one the user last addressed, else it asks which.
    last_agents: Mutex<Vec<String>>,
    /// The app each of those agents worked in, for "the Numbers one".
    last_apps: Mutex<Vec<(String, String)>>,
    /// "Undo which one, A or B?" is up: the user's next words may answer it.
    undo_ask: Mutex<Option<UndoAsk>>,
    /// The agent the user last answered, resumed or touched the window of.
    addressed: Mutex<Option<String>>,
    /// Agents waiting for a yes to borrow the screen, oldest first.
    borrowing: Mutex<Vec<(String, u64)>>,
    skills: Option<Arc<SkillStore>>,
    /// `(undo task, skill id)` of the last skill recorded or replayed: a rollback of that task
    /// forgets it.
    recorded: Mutex<Option<(u64, i64)>>,
    /// A shell is attached to show the overlay and take a Stop (`PilotEvent::Shell`). Agents
    /// watch it: a question open when it leaves ends at once.
    shell: watch::Sender<bool>,
    /// The current LLM router (`None`: no LLM paths).
    llm: Option<watch::Receiver<Arc<LlmRouter>>>,
    ocr: Option<Arc<dyn Ocr>>,
    facts: Option<Arc<dyn MacFacts>>,
    /// Opens web pages by rule (`web`); without it there is no such rule.
    opener: Option<Arc<dyn Opener>>,
    /// The user's folders, for "open that X file" (`files`); it opens through `opener`.
    files: Option<Arc<dyn Files>>,
    /// The lesson being planned or shown, if any.
    lesson: Mutex<Option<Lesson>>,
    /// The numbered asks open now: a number said or typed answers the most recent one.
    asks: Arc<Asks>,
    /// The latest request's capture state, with its utterance.
    capture: Mutex<(u64, Arc<CaptureGate>)>,
    /// The task loop's question, while it waits for the user's reply: the next request answers
    /// it and the loop goes on with the same goal.
    drive_ask: Mutex<Option<DriveAsk>>,
    panel_questions: Mutex<task_input::Questions>,
    /// One short-lived conversation belonging to the pill. Programmatic
    /// tasks cannot read or overwrite it.
    recent_web: Mutex<Option<destinations::Recent>>,
    /// The tabs Wingsuit opened lately, by the page asked for: asked again, it works that tab.
    worked: Mutex<web::Worked>,
    /// One interactive file destination. Tagged tasks neither read nor set it.
    file_ask: Mutex<Option<FileAsk>>,
    /// After a failed lookup, an implicit follow-up has no safe window.
    /// Remember only the deadline, never the file name or its contents.
    missing_source_until: Mutex<Option<Instant>>,
    /// The task loops of the user's own requests that run now, by seat (see `Steering`).
    steering: Mutex<HashMap<u64, Steer>>,
    /// To the controller: words a loop took but never read go back as a request.
    internal: mpsc::UnboundedSender<Internal>,
    /// The windows the person lent their mouse for, and the ones they kept it for a moment ago.
    mouse: Mutex<crate::mouse::Lends>,
    /// Held while one agent asks for the mouse: another agent's ask waits, and takes that answer
    /// when it is about the same window.
    mouse_ask: tokio::sync::Mutex<()>,
}

struct FileAsk {
    pending: crate::sources::new_document::Pending,
    until: Instant,
    shell: watch::Receiver<bool>,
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
    question: String,
    /// The window the loop was working in.
    win: WindowInfo,
    /// When the question went up ([`wingsuit_proto::clock::now_ns`]). Words
    /// typed before it could not have been an answer to it.
    asked_at: u64,
    /// After this, a new request is a new request.
    until: Instant,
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

/// "Undo which one, A or B?", waiting for its answer.
struct UndoAsk {
    /// The undo words asked about ("undo everything"): they run for the agent named.
    text: String,
    /// The agents it asked about, each with the app it worked in.
    agents: Vec<(String, String)>,
}

impl UndoAsk {
    /// The agent `text` names: its letter ("B", "agent B") or its app ("the Numbers one").
    fn answer(&self, text: &str) -> Option<String> {
        let w = words(text);
        let w = w.strip_prefix("the ").unwrap_or(&w);
        let w = w.strip_suffix(" one").unwrap_or(w);
        let w = w.strip_prefix("agent ").unwrap_or(w);
        self.agents
            .iter()
            .find(|(name, app)| {
                w == name.to_lowercase() || (!app.is_empty() && w == app.to_lowercase())
            })
            .map(|(name, _)| name.clone())
    }
}

/// A lesson (teach mode), from the moment the user's how-to question is routed to teach (its
/// turn is queued) until it ends.
struct Lesson {
    /// The utterance of the turn it belongs to: only that turn changes or ends it.
    utterance: u64,
    /// The window it is shown in, once it is: the user's mouse-downs there go to it as
    /// `ShowMe`. `None` while its steps are planned.
    win: Option<WindowRef>,
    /// Its turn's token: a new request from the user ends the lesson.
    cancel: CancellationToken,
    /// Its turn has started teaching: its inbox takes a "just do it" now.
    started: bool,
    /// A "just do it" came before that: the turn takes it when it starts teaching.
    pending: bool,
}

/// Turn `utterance`'s lesson is over (or never was): a lesson of another turn stays.
fn end_lesson(shared: &Shared, utterance: u64) {
    let mut lesson = lock(&shared.lesson);
    if lesson.as_ref().is_some_and(|l| l.utterance == utterance) {
        *lesson = None;
    }
}

impl Shared {
    fn needs_source(&self) -> bool {
        lock(&self.missing_source_until).is_some_and(|until| Instant::now() < until)
    }

    /// The file rule's plan for these words (`files`), when there is such a rule.
    async fn file_to_open(&self, text: &str, cfg: &PilotConfig) -> Option<FilePlan> {
        let (Some(_), Some(found)) = (&self.opener, self.files.as_deref()) else {
            if files::folder_request(text).is_some() {
                return Some(FilePlan::Waiting("I can't access that folder here."));
            }
            return files::explicit(text)
                .map(|_| FilePlan::Waiting("I can't access that file here."));
        };
        files::plan(text, found, self.driver.as_ref(), &cfg.blackout_list()).await
    }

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
            b.generation += 1;
            b.status.interactive = interactive;
            b.status.you_said = you_said.to_string();
            b.status.agents.clear();
            b.status.progress.clear();
            b.status.outcomes.clear();
        });
    }

    fn you_said(&self, text: &str) {
        self.board(|b| b.status.you_said = text.to_string());
    }

    fn set_busy(&self, busy: bool) {
        self.board(|b| b.status.busy = busy);
    }

    fn card(&self, name: &str, win: &WindowInfo, cfg: &PilotConfig) {
        let visible = sysprompt::usable(win) && cfg.blackout_list().allows(&win.bundle_id);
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
    name: String,
    /// What it is doing, lower case.
    doing: String,
    state: AgentState,
    /// Its ask on the bar, and when it went up (oldest shows first).
    ask: Option<(u64, BarState)>,
    /// The user's hand paused it: its paused bar.
    held: Option<BarState>,
}

impl GroupAgent {
    /// Waiting on the user, unless the user's hand paused it: then its Paused dot stays.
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
    /// An agent the user's hand paused stays paused: its ask waits behind its paused bar and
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

    /// Agent `name` waits on the user (a question's badges, the Stuck card), unless it is held.
    fn waiting(&self, name: &str) {
        self.with(name, GroupAgent::wait);
    }

    /// Agent `name` got its answer and works again.
    fn moved_on(&self, name: &str) {
        self.with(name, |a| a.ask = None);
    }

    /// The user's hand paused agent `name`.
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
                    group.set(&self.name, Some(doing), Some(AgentState::Working));
                    self.summary(group);
                    true
                }
                // A model thinking for this agent ("Thinking it over…"): its part of the joint
                // bar, never one agent's bar over the group's.
                BarKind::Thinking => {
                    let doing = bar.text.to_lowercase();
                    group.set(&self.name, Some(doing), Some(AgentState::Working));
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
            CoreMsg::OverlayDraw {
                mark: Mark::Stuck { anchor, .. },
                ..
            } => {
                self.shared.ui.send(msg.clone());
                group.waiting(&self.name);
                self.wait_for_user(anchor.map(|a| a.center()));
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
                    Mark::Stuck { .. } => Some((StepStatus::Question, AgentState::Waiting)),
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
/// countdown, inbox (when `listens`) and undo log, the shared lease table and mark ids. Returns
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
    ctx.countdown = reg.countdown;
    ctx.undo = reg.undo;
    ctx.leases = shared.agents.leases();
    ctx.ids = shared.ids.clone();
    ctx.ocr = shared.ocr.clone();
    ctx.facts = shared.facts.clone();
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
    destination: bool,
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
    /// The agent whose "Show me" the user picked: their next click in its window is the answer.
    show_me: Option<String>,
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
            let file_deadline = lock(&self.shared.file_ask).as_ref().map(|a| a.until);
            let panel_deadline = lock(&self.shared.panel_questions).deadline();
            let web_deadline = lock(&self.shared.recent_web).as_ref().map(|r| r.until);
            tokio::select! {
                biased;
                Some(msg) = self.internal_rx.recv() => self.internal(msg),
                ev = self.rx.recv() => match ev {
                    None | Some(PilotEvent::Shutdown) => break,
                    Some(ev) => self.event(ev),
                },
                () = sleep_until(deadline), if has_deadline => self.finish_turn(),
                () = sleep_until(web_deadline.unwrap_or(deadline)), if web_deadline.is_some() => {
                    lock(&self.shared.recent_web).take_if(|r| Instant::now() >= r.until);
                },
                () = sleep_until(file_deadline.unwrap_or(deadline)), if file_deadline.is_some() => self.expire_file_ask(),
                () = sleep_until(panel_deadline.unwrap_or(deadline)), if panel_deadline.is_some() => self.dismiss_panel_question(),
            }
            self.publish_busy();
        }
        self.shutdown().await;
    }

    fn expire_file_ask(&self) {
        let expired = lock(&self.shared.file_ask).take_if(|a| Instant::now() >= a.until);
        let Some(ask) = expired else { return };
        if self.user_turn_open() || !lock(&self.shared.board).status.interactive {
            return;
        }
        let prompt = bar_waiting(AGENT, ask.pending.question());
        let shown = lock(&self.shared.last_bar)
            .take_if(|b| b.text == prompt.text && b.detail == prompt.detail);
        if shown.is_some() {
            self.shared.agent_state(AGENT, AgentState::Done);
            self.shared.bar(rest_bar(&self.cfg));
        }
    }

    fn publish_busy(&mut self) {
        let busy = self.pending.is_some() || !self.running.is_empty() || self.stopping > 0;
        if busy != self.busy {
            self.busy = busy;
            self.shared.set_busy(busy);
        }
    }

    async fn shutdown(mut self) {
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
            PilotEvent::Activity {
                win, kind, x, y, ..
            } => self.activity(win, kind, x, y),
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
            PilotEvent::Stuck { agent, reply } => match reply {
                StuckReply::Skip => self.to_agent(&agent, AgentInput::Skip),
                StuckReply::ShowMe => self.show_me = Some(agent),
            },
            PilotEvent::Config(cfg) => {
                *lock(&self.shared.recent_web) = None;
                self.dismiss_panel_question();
                self.shared.agents.set_max_agents(cfg.max_agents);
                self.cfg = cfg;
            }
            PilotEvent::Shell { attached } => {
                let was = self.shared.shell.send_replace(attached);
                self.dismiss_panel_question();
                if !attached {
                    *lock(&self.shared.recent_web) = None;
                    *lock(&self.shared.file_ask) = None;
                    *lock(&self.shared.missing_source_until) = None;
                }
                // A shell that was there leaves: an agent's running task can no longer show a
                // countdown or take a Stop, so it stops. Queued ones read the flag when they
                // start. The user's own work runs on. A second "no shell" (a refused shell
                // while none is attached) changes nothing.
                let running = lock(&self.shared.board).status.task.clone();
                if let (true, false, Some(task)) = (was, attached, running) {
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
            self.shared.new_request("", true);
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
        let destination = self.shared.opener.is_some() && drive::destination::possible(&text);
        if destination
            && let Some(p) = self
                .pending
                .as_mut()
                .filter(|p| !p.destination && p.utterance == Some(u))
        {
            // A partial can arrive after TurnEnd. Extend once, still measured
            // from the original boundary. Further revisions cannot stall it.
            p.destination = true;
            p.deadline += DESTINATION_WAIT - FINAL_WAIT;
        }
        // A filename may briefly sound like a command. Wait for the entire
        // answer, including the address check for always-listening speech.
        let first = if lock(&self.shared.file_ask).is_some()
            || self.shared.needs_source()
            || lock(&self.shared.recent_web)
                .as_ref()
                .is_some_and(|r| r.hold_probe(&text))
        {
            None
        } else {
            first_command(&text).map(|s| command_key(&s))
        };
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
        self.spawn_probe(u, text, span, key);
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
        // 1. Ack before anything else. An answer to "Undo which one?" or to an open ask is not a
        // request.
        if !self.answers_undo(&text) && !answers_ask {
            self.ack(utterance, &text);
        }
        // 2. The final usually comes at once. Only extend for a destination
        // that may still change, never for routine short commands.
        let destination = self.shared.opener.is_some() && drive::destination::possible(&text);
        let wait = if destination {
            DESTINATION_WAIT
        } else {
            FINAL_WAIT
        };
        self.pending = Some(Pending {
            utterance,
            t_ns,
            deadline: Instant::now() + wait,
            destination,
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
                // A timeout can close an utterance with just a hypothesis.
                // A new file needs the user's final words for both turns.
                if utt.final_text.is_none() {
                    if p.destination
                        && !lock(&self.shared.fired)
                            .get(&utt.id)
                            .is_some_and(|fired| native_launch::same_open(fired, utt.text()))
                    {
                        self.shared.bar(bar_waiting(
                            AGENT,
                            "I didn't catch the full request. Please say it again.",
                        ));
                        return;
                    }
                    let ask = lock(&self.shared.file_ask)
                        .as_ref()
                        .map(|a| a.pending.question());
                    if ask.is_some() || crate::sources::new_document::parse(utt.text()).is_some() {
                        self.shared.bar(bar_waiting(
                            AGENT,
                            ask.unwrap_or(
                                "I didn't catch the full file request. Please say it again.",
                            ),
                        ));
                        return;
                    }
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
        // An answer to "Undo which one?" belongs to that undo: no new request, no ack.
        let answer = self.answers_undo(&text);
        if !answer {
            if self.agents_busy() {
                self.shared.you_said(&text);
            } else {
                self.shared.new_request(&text, true);
            }
        }
        if !is_stop(&text) && !is_resume(&text) && !is_just_do_it(&text) && !answer {
            self.ack(Some(u), &text);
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

    /// `text` answers the "Undo which one?" question that is up.
    fn answers_undo(&self, text: &str) -> bool {
        lock(&self.shared.undo_ask)
            .as_ref()
            .is_some_and(|ask| ask.answer(text.trim()).is_some())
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
            let invoice = invoice_folder::mentions_folder(&text);
            self.shared.new_request(
                if invoice {
                    "Check invoice folder"
                } else {
                    &text
                },
                false,
            );
            // The first acknowledgment arrives before the file rule can
            // redact a background task's destination.
            let command = drive::background_open(&text);
            let said = command.as_deref().unwrap_or(&text);
            let file = files::explicit(said).is_some()
                || files::follow_up(said).is_some()
                || files::folder_request(said).is_some()
                || invoice;
            self.ack(Some(u), if file { "" } else { &text });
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
        if is_stop(&text) {
            self.stop(t_ns, utterance);
            return false;
        }
        if is_resume(&text) || is_just_do_it(&text) {
            self.dismiss_panel_question();
            *lock(&self.shared.file_ask) = None;
        }
        // "Undo which one, A or B?" is up: a bare agent name (or its app) answers it and is
        // never run as a command. Anything else drops the question and runs as usual.
        let asked = lock(&self.shared.undo_ask).take();
        if let (Some(ask), Some(u)) = (asked, utterance)
            && let Some(agent) = ask.answer(&text)
        {
            self.addressed(&agent);
            self.spawn_turn(u, ask.text, Source::Typed, None);
            return true;
        }
        let continues_goal = !self.barged
            && !self.agents_busy()
            && !self.shared.agents.any_paused()
            && is_resume(&text)
            && words(&text) != "yes"
            && lock(&self.shared.recent_web)
                .as_ref()
                .is_some_and(|r| r.accepts(&text));
        if text.is_empty() || (is_resume(&text) && !continues_goal) {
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
                self.resume(true);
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
        // Anything else resumes the agents and runs as a new request. An agent the user took a
        // window from stays paused.
        if self.barged {
            self.resume(false);
        }
        // "Just do it" while a lesson is up: the lesson acts on its own steps. Before its turn
        // starts teaching, it is kept on the lesson; while its steps are still planned, it waits
        // in the lesson's inbox, and the lesson acts on every step once they are. With no lesson
        // it means nothing to act on: never run as a command.
        if is_just_do_it(&text) {
            // A lesson's turn is queued or running, so the bar goes back to it.
            if self.just_do_it() || self.agents_busy() {
                self.restore_bar();
            } else {
                self.shared.bar(rest_bar(&self.cfg));
            }
            return false;
        }
        let Some(u) = utterance else { return false };
        // A fresh typed command is neither a badge answer nor permission to
        // resume the action the user took over. Voice keeps its barge-in rules.
        if source != Source::Voice {
            for name in self.shared.agents.supersede_waits(&self.shared.asks) {
                self.mark_stopped(&name);
            }
        }
        // A new request from the user ends a lesson: its marks come down, then it runs. An
        // agent's task never gets here: it queues behind the lesson.
        if let Some(lesson) = lock(&self.shared.lesson).as_ref() {
            lesson.cancel.cancel();
            self.shared.new_request(&text, true);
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
        // The mouse is the person's again: the next need asks afresh.
        lock(&self.shared.mouse).clear();
        *lock(&self.shared.undo_ask) = None;
        *lock(&self.shared.drive_ask) = None;
        self.dismiss_panel_question();
        *lock(&self.shared.recent_web) = None;
        *lock(&self.shared.file_ask) = None;
        *lock(&self.shared.missing_source_until) = None;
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
        if agent == AGENT {
            self.dismiss_panel_question();
            *lock(&self.shared.recent_web) = None;
            *lock(&self.shared.file_ask) = None;
        }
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
        // The pilot's own words keep their meaning.
        let own = is_just_do_it(text) || undo_scope(text).is_some() || teach::is_how_to(text);
        if !over || gated || own {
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
            // The user's hand still holds it: the bar says so, never its last step.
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

    /// "just do it" while a lesson is up: to its turn's inbox once it teaches, else kept on
    /// the lesson until it does. False with no lesson.
    fn just_do_it(&self) -> bool {
        let started = {
            let mut lesson = lock(&self.shared.lesson);
            let Some(l) = lesson.as_mut() else {
                return false;
            };
            l.pending |= !l.started;
            l.started
        };
        if started {
            self.to_agent(AGENT, AgentInput::JustDoIt);
        }
        true
    }

    /// The user's own mouse and keys. They end the dictation an edit could change; a click
    /// answers "Show me" or goes to a lesson shown in that window. Otherwise, in a window an
    /// agent holds, they take it back (spec §7.4): a countdown there is cancelled, or the
    /// agent pauses ("Agent B paused in Numbers") until Resume. The other agents go on. A
    /// window no agent holds is the user's own business.
    fn activity(&mut self, win: WindowRef, kind: ActivityKind, x: f64, y: f64) {
        // Wheel and momentum events are observation changes. Keep the lease,
        // refresh the target before input, and leave any manual hold intact.
        if kind == ActivityKind::Scroll {
            lock(&self.shared.agents.leases()).scrolled(win);
            return;
        }
        {
            let mut dictated = lock(&self.shared.dictated);
            if dictated.as_ref().is_some_and(|d| d.win.win == win) {
                *dictated = None;
            }
            drop(dictated);
            // Working in an agent's window is looking at that agent.
            let looked = lock(&self.shared.last_agents)
                .iter()
                .find(|a| self.shared.agent_win(a) == Some(win))
                .cloned();
            if let Some(agent) = looked {
                self.addressed(&agent);
            }
        }
        let lesson = lock(&self.shared.lesson).as_ref().and_then(|l| l.win);
        if kind == ActivityKind::MouseDown && lesson == Some(win) {
            self.to_agent(AGENT, AgentInput::ShowMe { x, y });
            return;
        }
        if kind == ActivityKind::MouseDown
            && let Some(agent) = self.show_me.clone()
            && self.shared.agent_win(&agent) == Some(win)
        {
            self.show_me = None;
            self.to_agent(&agent, AgentInput::ShowMe { x, y });
            return;
        }
        let Some(holder) = self.shared.agents.holder(win) else {
            return;
        };
        if self.shared.agents.touch(&holder, win) {
            return;
        }
        if !self.shared.agents.hold(&holder) {
            return;
        }
        self.shared
            .tracer
            .mark(names::TAKEOVER, None, Some(&holder), json!({"kind": kind}));
        self.shared.agent_state(&holder, AgentState::Paused);
        let app = self.shared.agent_app(&holder);
        let paused = bar_paused(&holder, &copy::paused(&holder, &app));
        match self.shared.group() {
            // An ask of another agent still outranks it.
            Some(g) => {
                g.hold(&holder, paused);
                self.shared.bar(g.bar());
            }
            None => self.shared.bar(paused),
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
            task: None,
        });
    }

    fn spawn_probe(&mut self, utterance: u64, said: String, text: String, key: String) {
        let cancel = self.shared.agents.root().child_token();
        let (mut ctx, _ui, seat_id) =
            seat(&self.shared, AGENT, self.cfg.clone(), cancel.clone(), false);
        ctx.capture = self.shared.capture_gate(utterance);
        let shared = self.shared.clone();
        let probe = Probe {
            shared: self.shared.clone(),
            cfg: self.cfg.clone(),
            ctx,
            utterance,
            said,
            text,
            key: key.clone(),
        };
        self.launch(
            Kind::Probe,
            utterance,
            Some(key),
            cancel,
            move |after| async move {
                probe.run(after).await;
                shared.agents.unregister(seat_id);
            },
        );
    }

    fn spawn_turn(&mut self, utterance: u64, text: String, source: Source, task: Option<TaskTag>) {
        let cancel = self.shared.agents.root().child_token();
        // A task's own settings travel with it and apply to it only.
        let cfg = task
            .as_ref()
            .map_or_else(|| self.cfg.clone(), |t| t.apply(&self.cfg));
        let (mut ctx, ui, seat_id) = seat(&self.shared, AGENT, cfg.clone(), cancel.clone(), true);
        ctx.capture = self.shared.capture_gate(utterance);
        let shared = self.shared.clone();
        // The user's how-to question is a lesson from now on, even while it waits its turn: a
        // "just do it" before it starts teaching is kept for it, and a new request ends it.
        if task.is_none() && teach::is_how_to(&text) {
            *lock(&self.shared.lesson) = Some(Lesson {
                utterance,
                win: None,
                cancel: cancel.clone(),
                started: false,
                pending: false,
            });
        }
        let show_task = task.as_ref().is_some_and(|t| t.overrides.show);
        let id = task.map(|t| t.id);
        // A tagged task that ends without running says it was cancelled.
        let dropped = id
            .clone()
            .map(|id| (id, self.shared.clone(), cancel.clone(), text.clone()));
        let turn = Turn {
            shared: self.shared.clone(),
            gated: source == Source::Voice && cfg.listen_mode == ListenMode::Always,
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
            requested_app: Mutex::new(None),
            cant_tell: Mutex::new(None),
            ran_in: Mutex::new(None),
            seat: seat_id,
            rest: Mutex::new(None),
            files: Mutex::new(file_tools::FileTools::Off),
        };
        self.launch(
            Kind::Turn,
            utterance,
            None,
            cancel,
            move |after| async move {
                turn.run(after).await;
                shared.agents.unregister(seat_id);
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
    /// Agent A's context for it, under its own token.
    ctx: AgentCtx,
    utterance: u64,
    /// Everything heard so far.
    said: String,
    /// Its first command.
    text: String,
    key: String,
}

impl Probe {
    async fn run(self, after: Vec<CancellationToken>) {
        if !wait_all(&after, &self.ctx.cancel).await {
            return;
        }
        // At most one fire per utterance, even after waiting on an earlier probe.
        if lock(&self.shared.fired).contains_key(&self.utterance) {
            return;
        }
        // Repeated fragments like “find me a…” can precede a destination.
        // A stable verb alone does not authorize reading the foreground app.
        if self.shared.opener.is_some() {
            let command = words(&crate::text::unfilled(&self.text));
            if command == "go"
                || matches!(command.split_whitespace().next(), Some("find" | "search"))
            {
                return;
            }
        }
        // A web page to open is the turn end's, by rule: no picker hears of it here.
        if drive::launch_goal(&self.said)
            || drive::background_open(&self.said).is_some()
            || (self.shared.opener.is_some() && web::parse(&self.text).is_some())
        {
            return;
        }
        // On a provisional launch only an installed, named app is safe.
        // Never let a picker try the front window for an unresolved goal.
        if self.shared.opener.is_some() && drive::destination::possible(&self.said) {
            let Some(name) = drive::requested_app(&self.text) else {
                return;
            };
            let apps = tokio::select! {
                biased;
                () = self.ctx.cancel.cancelled() => return,
                res = self.ctx.driver.list_apps() => res.unwrap_or_default(),
            };
            if !step::names_an_app(&apps, &name) {
                return;
            }
        }
        // So is a file to open (`files`).
        if files::follow_up(&self.said).is_some()
            || files::explicit(&self.text).is_some()
            || files::folder_request(&self.said).is_some()
            || invoice_folder::mentions_folder(&self.said)
        {
            return;
        }
        if self
            .shared
            .file_to_open(&self.text, &self.cfg)
            .await
            .is_some()
        {
            return;
        }
        let Ok(windows) = list_windows(&self.shared, &self.ctx.cancel).await else {
            return;
        };
        if drive::requested_app(&self.text)
            .is_some_and(|name| native_launch::blocked(&name, &windows, &self.cfg).is_some())
        {
            return;
        }
        // A reason before the command ("spotify's kinda loud, knock it down") is part of it,
        // and names where it goes: nothing of it fires without it.
        if segment_in(&self.said, |words| names_running_app(&windows, words)) != segment(&self.said)
        {
            return;
        }
        let scroll = step::scroll::parse(&self.said);
        // “Scroll down in …” hasn't named its destination yet. Never ask the
        // picker about the front window on the strength of that partial.
        if scroll.is_none() && plan::hint_for(&self.text, false) == Some(ActionKind::Scroll) {
            return;
        }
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
                &self.ctx.cancel,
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
        let win = if let Some(request) = &scroll {
            let Ok(win) = request.window(&windows) else {
                return;
            };
            if !matches!(
                self.shared
                    .agents
                    .acquire(AGENT, win.win, &self.ctx.cancel, |_| {})
                    .await,
                Leased::Yes
            ) {
                return;
            }
            win.clone()
        } else {
            // An app that is not running: the turn end says so, nothing fires anywhere else.
            if not_open(&self.shared, &windows, &spec, None)
                .await
                .is_some()
            {
                return;
            }
            let Where::Win(win) = target_window(&windows, &spec, quick.as_ref(), None, &self.cfg)
            else {
                return;
            };
            win
        };
        let ctx = &self.ctx;
        // A fire starts the request's undo task; its turn goes on in the same one.
        ctx.undo.lock().await.begin_task();
        let intent = Intent {
            utterance: self.utterance,
            text: spec.text.clone(),
            hint: scroll
                .as_ref()
                .map(|_| ActionKind::Scroll)
                .or_else(|| plan::hint_for(&spec.text, false)),
            dictation: None,
            keys: shortcut_for(&spec.text).map(str::to_string),
            phase: Phase::MidSentence,
        };
        let stepped = run_step_detailed(ctx, &win, &intent).await;
        if scroll.is_some() {
            self.shared.agents.release_all(AGENT);
        }
        let out = stepped.out;
        // A wheel event may already have reached the app when a partial is superseded.
        // Remember an uncertain delivery too, so the final cannot send it again.
        if matches!(out, StepOutcome::Done { .. })
            || (intent.hint == Some(ActionKind::Scroll) && matches!(out, StepOutcome::Blocked(_)))
        {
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
        }
        if let StepOutcome::Done { action, label, .. } = &out {
            self.shared.card(AGENT, &win, &self.cfg);
            let line = self.shared.push_line(AGENT, &spec.text, StepStatus::Done);
            self.shared.set_line(
                &line,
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
    requested_app: Mutex<Option<String>>,
    /// The answer or uncertainty notice to keep after the request ends, including its kind.
    cant_tell: Mutex<Option<BarState>>,
    /// The app of the window the last task ran in (`None` when it found none): what a skipped
    /// question holds (`Held`).
    ran_in: Mutex<Option<String>>,
    /// This agent context's registration with the agent manager.
    seat: u64,
    /// The rest of a request of several steps, for the step running now: if it hands off to
    /// the task loop, the loop takes the request from there ([`Rest`]).
    rest: Mutex<Option<Rest>>,
    /// Wingsuit's own file tools, as the task loop this request runs may pick them.
    files: Mutex<file_tools::FileTools>,
}

/// What a step that hands off gives the task loop, when it is one of several: the whole
/// request, since a later step can lean on an earlier one ("…, then eggs below it"), and the
/// steps already done. Nothing after it then runs as a step of its own.
struct Rest {
    request: String,
    done: Vec<String>,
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
        if changed {
            self.ui
                .send(CoreMsg::Bar(bar_driving(self.name(), phase.label())));
        }
    }

    fn cancel(&self) -> &CancellationToken {
        &self.ctx.cancel
    }

    fn name(&self) -> &str {
        &self.ctx.name
    }

    async fn run(self, after: Vec<CancellationToken>) {
        let shared = self.shared.clone();
        let utterance = self.utterance;
        // Single flight: whatever ran before (a probe, an earlier request) finishes first.
        if !wait_all(&after, self.cancel()).await {
            end_lesson(&shared, utterance);
            return;
        }
        if self.task.is_none() {
            shared.agents.start_user_turn(self.seat);
        }
        let name = self.ctx.name.clone();
        self.go().await;
        // Every window this request held is free again, and its lesson (if any) is over.
        shared.agents.release_all(&name);
        end_lesson(&shared, utterance);
    }

    async fn go(mut self) {
        // The router as it is now: this request keeps it even if it is swapped meanwhile.
        self.ctx.llm = self.shared.llm();
        // With an LLM, a step that would ask (or put up the Stuck card) hands its words to the
        // task loop instead.
        self.ctx.hand_off = self.ctx.llm.is_some();
        self.ctx.written = self.panel_task.is_some() || self.task.is_some();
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
        if let Some(command) = drive::background_open(&self.text) {
            self.text = command;
        } else if self.show_task
            && !self.cfg.dry_run
            && (self.cfg.headless || self.shared.opener.is_none())
        {
            let out = StepOutcome::Blocked(crate::events::SHOW_NEEDS_APP.into());
            self.shared
                .push_outcome(self.task.as_deref(), &self.text, &out);
            self.finish(Some(&out));
            return;
        } else if (self.task.is_none() || self.show_task)
            && !self.cfg.headless
            && !self.cfg.dry_run
            && self.shared.opener.is_some()
        {
            self.open_mode = OpenMode::Visible;
            *lock(&self.requested_app) = drive::requested_app(&self.text);
        }
        let recent = if self.task.is_none() {
            lock(&self.shared.recent_web).take()
        } else {
            None
        };
        let file_ask = if self.task.is_none() {
            lock(&self.shared.file_ask)
                .take()
                .filter(|a| Instant::now() < a.until)
        } else {
            None
        };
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
        // With a model the agent decides what words mean, and picks Wingsuit's own file tools
        // when a request is one of theirs (`file_tools`). With none, the rules run them here,
        // each matched on its phrasings. Either way a private value never reaches them.
        let scripted = self.ctx.llm.is_none();
        if scripted && let Some(request) = invoice_folder::request(&self.text) {
            if self.gated && request.is_none() {
                self.ui.send(CoreMsg::Bar(rest_bar(&self.cfg)));
            } else if !self.gated || self.addressed_by_voice(&[]).await {
                self.invoice_question(request).await;
            }
            return;
        }
        // 3. Segment and plan, before any model hears the words. Skip what already fired
        // mid-sentence.
        let context = reason_apps(&self.shared, self.cancel(), &self.text).await;
        let (spans, unresolved) = crate::spans::segment_request(&self.text, |words| {
            context
                .as_ref()
                .is_some_and(|windows| names_running_app(windows, words))
        });
        // Words that seem to name a document the rules cannot place ("the march
        // invoice" can be a file or a row in the app in front) are not fully
        // understood either. A written request (the Ask panel, `wingsuit do`, MCP) is
        // a request: the agent takes words the rules cannot read, never a field as
        // text (live: "in TextEdit, make eggs bold" was typed into the note). Speech
        // keeps the question, since its unknown words are dictation.
        let unresolved = self.ctx.written
            && (unresolved || crate::sources::unresolved_reference(&self.text).is_some());
        let mut work = plan_work(&spans);
        let private_file_request = || {
            work.iter()
                .any(|w| matches!(w, Work::Task(t) if t.secret != Secret::None))
                || crate::sources::confidential(&self.text)
                || self
                    .ctx
                    .typed_secrets()
                    .iter()
                    .any(|s| !s.is_empty() && self.text.contains(s))
        };
        let private = private_file_request();
        // An unknown clause could contain a private value without its own
        // command verb. Never reinterpret it as an answer, launch or input.
        if unresolved && private {
            self.shared.you_said("Private request");
            self.text = "Private request".into();
            let out = self.drive_blocked("Please ask without including private values.".into());
            self.finish(Some(&out));
            return;
        }
        if self.resume_file_open(&spans).await {
            return;
        }
        // Bind a multi-document copy as a single request, before either
        // folder mention can turn into an unrelated open or click.
        #[cfg(target_os = "macos")]
        if let Some(request) = subset::request(&self.text)
            && (scripted || private_file_request())
        {
            if private_file_request() {
                lock(&self.shared.fired).remove(&self.utterance);
                self.shared.you_said("Copy selection");
                self.text = "Copy selection".into();
                let out = self.drive_blocked("I can't use private fields to select files.".into());
                self.finish(Some(&out));
                return;
            }
            if self.gated && !self.addressed_by_voice(&[]).await {
                return;
            }
            *lock(&self.shared.drive_ask) = None;
            self.copy_subset(request).await;
            return;
        }
        // A brief naming an image is a source even when its .txt name comes
        // first. Resolve the whole request before a file or app launch can
        // consume the opening clause. Conflicting instructions only clarify.
        #[cfg(target_os = "macos")]
        if let Some(request) = image_selection::request(&self.text)
            && (scripted || private_file_request())
        {
            if private_file_request() {
                lock(&self.shared.fired).remove(&self.utterance);
                self.shared.you_said("Image selection");
                self.text = "Image selection".into();
                let out =
                    self.drive_blocked("I can't use a private field to choose an image.".into());
                self.finish(Some(&out));
                return;
            }
            if self.gated && !self.addressed_by_voice(&[]).await {
                return;
            }
            *lock(&self.shared.drive_ask) = None;
            self.select_image(request).await;
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(request) = image_export::parse(&self.text)
            && (scripted || private_file_request())
        {
            if private_file_request() {
                lock(&self.shared.fired).remove(&self.utterance);
                self.shared.you_said("Image export");
                self.text = "Image export".into();
                let out =
                    self.drive_blocked("I can't use a private field for an image export.".into());
                self.finish(Some(&out));
                return;
            }
            if self.gated && !self.addressed_by_voice(&[]).await {
                return;
            }
            self.export_image(request).await;
            return;
        }
        // Bind the entire request before either a source or a trailing Save
        // can be interpreted as an independent, single-window instruction.
        if crate::sources::replacement::possible(&self.text) && (scripted || private_file_request())
        {
            lock(&self.shared.fired).remove(&self.utterance);
            if private_file_request() {
                self.shared.you_said("Document update");
                self.text = "Document update".into();
                let out =
                    self.drive_blocked("I can't use a private field to replace a document.".into());
                self.finish(Some(&out));
                return;
            }
            if self.gated && !self.addressed_by_voice(&[]).await {
                return;
            }
            *lock(&self.shared.drive_ask) = None;
            self.replace_document().await;
            return;
        }
        // A file destination, even an incomplete one, owns its payload.
        // Do not give it to the active field, a previous question, or the
        // address picker when it contains a secret.
        let file = crate::sources::new_document::parse(&self.text)
            .filter(|_| scripted || private_file_request());
        if file.is_some() || file_ask.is_some() {
            use crate::sources::new_document::Intent;
            let private = work
                .iter()
                .any(|w| matches!(w, Work::Task(t) if t.secret != Secret::None))
                || crate::sources::confidential(&self.text)
                || self
                    .ctx
                    .typed_secrets()
                    .iter()
                    .any(|s| self.text.contains(s));
            if private {
                lock(&self.shared.fired).remove(&self.utterance);
                self.shared.board(|b| {
                    if b.status.you_said == self.text {
                        b.status.you_said = "New text file".into();
                    }
                });
                self.text = "New text file".into();
                let out = self.drive_blocked("I can't save private fields to a text file.".into());
                self.finish(Some(&out));
                return;
            }
            let (reply, shell) = match file_ask {
                Some(a) => (a.pending.answer(&self.text), a.shell),
                None => (None, self.shared.shell.subscribe()),
            };
            let answering = reply.is_some();
            if let Some(request) = reply.or(file) {
                if self.gated && !self.for_me().await {
                    return;
                }
                if self.task.is_none() {
                    *lock(&self.shared.drive_ask) = None;
                }
                let attached = || {
                    let shown = shell.borrow();
                    *shown && !shown.has_changed() && !self.cancel().is_cancelled()
                };
                if answering && !attached() {
                    return;
                }
                let request = match request {
                    Ok(Intent::Ask(pending)) => {
                        let question = pending.question();
                        if self.task.is_none() && !self.cfg.headless && !self.cfg.dry_run {
                            let mut slot = lock(&self.shared.file_ask);
                            if attached() {
                                *slot = Some(FileAsk {
                                    pending,
                                    until: Instant::now() + DRIVE_ASK_TTL,
                                    shell,
                                });
                            }
                        }
                        Err(question)
                    }
                    Ok(Intent::Save(req)) => Ok(req),
                    Err(note) => Err(note),
                };
                self.new_document(request).await;
                return;
            }
        }
        // A value for a password field that no rule could take out of the words: nothing of
        // the request runs or goes to a model.
        if let Some(held) = work.iter().find_map(|w| match w {
            Work::Task(t) if t.secret == Secret::Held => Some(t.text.clone()),
            _ => None,
        }) {
            lock(&self.shared.fired).remove(&self.utterance);
            // Overheard (Always mode): words naming a password are never answered, and never
            // go to the model that asks whether they were for us.
            if self.gated {
                self.ui.send(CoreMsg::Bar(rest_bar(&self.cfg)));
                return;
            }
            let out = StepOutcome::Failed(copy::SAY_SECRET_ALONE.to_string());
            self.shared.push_outcome(self.task.as_deref(), &held, &out);
            self.finish(Some(&out));
            return;
        }
        // With a model, a request one of Wingsuit's own file tools may take goes to the agent
        // whole, before any rule reads a launch, a window or a file into its words: the agent
        // reads the window and picks the tool, or does the job in the apps itself.
        if !scripted && !private && file_tools::takes(&self.text) {
            if self.gated && !self.addressed_by_voice(&[]).await {
                return;
            }
            lock(&self.shared.fired).remove(&self.utterance);
            self.ctx.undo.lock().await.begin_task();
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
            self.agent_goal(&windows).await;
            return;
        }
        if !work
            .iter()
            .any(|w| matches!(w, Work::Task(t) if t.secret != Secret::None))
            && (self.open_window_goal().await
                || self.resume_web(recent).await
                || self.external_goal().await)
        {
            return;
        }
        // Recognize natural scroll requests before they can be interpreted as
        // dictation, a reply to an old question or a goal for the task loop.
        let direct_scroll = step::scroll::parse(&self.text);
        if direct_scroll.is_some() && !plan::names_secret(&self.text) {
            work = vec![Work::Task(as_command(&self.text))];
        }
        // The task loop asked a question: these words answer it, and the loop goes on. Only
        // while the question is still on the bar, for a short while, and only when the words
        // are not a request of their own ("open Safari"): then the question is over and they
        // run as said. Words not for the pilot (Always mode) leave it waiting.
        let pending = lock(&self.shared.drive_ask).clone();
        let answers = match &pending {
            Some(ask) => {
                self.task.is_none()
                    && self.ctx.llm.is_some()
                    && !plan::names_secret(&self.text)
                    && !names_source(&self.text)
                    && self.answers_drive_ask(ask, &work).await
            }
            None => false,
        };
        let had_ask = pending.is_some();
        if let Some(ask) = pending.filter(|ask| answers && ask.current()) {
            if self.gated && !self.for_me().await {
                // Not for the pilot: the question stays up, still waiting for its answer.
                self.ui.send(CoreMsg::Bar(ask.prompt()));
                return;
            }
            *lock(&self.shared.drive_ask) = None;
            lock(&self.shared.fired).remove(&self.utterance);
            self.ctx.undo.lock().await.begin_task();
            let goal = format!(
                "{}\nYou asked: {}\nThey answered: {}",
                ask.goal,
                ask.question,
                self.text.trim()
            );
            let windows = list_windows(&self.shared, self.cancel())
                .await
                .unwrap_or_default();
            let start = windows
                .iter()
                .find(|w| {
                    w.win == ask.win.win
                        && w.bundle_id == ask.win.bundle_id
                        && w.title == ask.win.title
                        && sysprompt::usable(w)
                })
                .cloned();
            if start.is_none()
                && let Some(text) = blackout_focus(&windows, &[], &self.cfg)
            {
                let out = self.drive_blocked(text);
                self.finish(Some(&out));
                return;
            }
            // A reply belongs to the exact window that asked. A new front
            // window can be a different document or an unrelated private app.
            let out = self.drive_goal(goal, start).await;
            self.finish(Some(&out));
            return;
        }
        // Not an answer: the loop's question is over.
        if had_ask && self.task.is_none() {
            *lock(&self.shared.drive_ask) = None;
        }
        // A calculation, or a question about this Mac: answered at once, with no model and no
        // window. After the loop's question: words that answer it are never answered here.
        if let Some(text) = self.at_once().await {
            if self.gated && !self.for_me().await {
                return;
            }
            let line = self
                .shared
                .push_line(self.name(), &self.text, StepStatus::Active);
            self.shared
                .set_line(&line, StepStatus::Done, Some(text.clone()), None);
            let out = StepOutcome::Answered { text };
            self.shared
                .push_outcome(self.task.as_deref(), &self.text, &out);
            self.finish(Some(&out));
            return;
        }
        // A value taken out of the words for a password field: the words as said hold it, so
        // they are never learned, and the quick gate hears the tasks instead.
        let secret = work
            .iter()
            .any(|w| matches!(w, Work::Task(t) if t.secret != Secret::None));
        let told = secret.then(|| {
            work.iter()
                .filter_map(|w| match w {
                    Work::Task(t) => Some(t.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", then ")
        });
        // Only a web page to open: by rule, before any model and the task loop (`web`).
        if !secret && self.open_web().await {
            return;
        }
        // Keep follow-ups attached to the file, including commands the fast
        // splitter knows how to run on their own.
        if !secret && let Some(file) = files::follow_up(&self.text) {
            self.file_goal(&file).await;
            return;
        }
        // Only one named file to open: by rule too (`files`).
        if !secret && self.open_file().await {
            return;
        }
        if !secret {
            let missing = (!unresolved)
                .then(|| crate::sources::unresolved_reference(&self.text))
                .flatten();
            let implicit = self.task.is_none()
                && self.shared.needs_source()
                && follows_missing_source(&self.text);
            if let Some(note) = missing.or_else(|| {
                implicit
                    .then_some("Which file? Please open it and repeat your request with its name.")
            }) {
                if self.gated && !self.addressed_by_voice(&[]).await {
                    return;
                }
                lock(&self.shared.fired).remove(&self.utterance);
                let out = StepOutcome::Question(note.to_owned());
                self.ui.send(CoreMsg::Bar(bar_waiting(self.name(), note)));
                self.shared
                    .push_outcome(self.task.as_deref(), &self.text, &out);
                self.finish(Some(&out));
                return;
            }
        }
        // A how-to question about the current app is shown, not acted on (teach mode). Only
        // the user's own requests are taught: an agent's task has no one to click. Its words
        // are a question, never a lone dictation (see below), so the check hears them as said.
        let how_to = self.task.is_none() && teach::is_how_to(&self.text);
        let asked = if how_to && !secret {
            match self.teach_or_quick().await {
                Some(q) => q,
                None => return,
            }
        } else {
            None
        };
        // A how-to question that was not taught runs as a command: its words are not
        // dictation, so the picker may read them. That holds when its quick failed too.
        if how_to {
            for w in &mut work {
                if let Work::Task(t) = w
                    && t.dictation.as_deref() == Some(t.text.as_str())
                {
                    t.dictation = None;
                }
            }
        }
        let fired = lock(&self.shared.fired).remove(&self.utterance);
        // A goal, not one action: the task loop takes it whole (`drive::wants_loop`).
        let goal_tasks: Vec<TaskSpec> = work
            .iter()
            .filter_map(|w| match w {
                Work::Task(t) => Some(t.clone()),
                _ => None,
            })
            .collect();
        let link = drive::link::Request::parse(&self.text);
        let document = drive::local_document(&self.text);
        let compound_launch = drive::launch_goal(&self.text);
        let sources = crate::sources::references(&self.text);
        let handoff = crate::sources::handoff::parse(&self.text);
        let after_edit = (!secret && fired.is_none() && sources.len() <= 1 && !how_to)
            .then(|| native_launch::after_edit(&self.text))
            .flatten();
        let to_loop = direct_scroll.is_none()
            && (fired.is_none() || compound_launch)
            && !secret
            && (link.is_some()
                || handoff.is_some()
                || after_edit.is_some()
                || !sources.is_empty()
                || (goal_tasks.len() == work.len()
                    && ((self.ctx.llm.is_some() && drive::wants_loop(&self.text, &goal_tasks))
                        || document.is_some()
                        || compound_launch)));
        // In the Ask panel the agent is the default. With a model, the rules keep
        // only what they finish on their own (launches, addresses, files, sums,
        // undo and scroll left above; typed text and key shortcuts here). Any
        // other command must still be matched to the screen, and one step may not
        // finish it ("add Dana, her email is …"), so the agent takes it whole and
        // checks the outcome. Without a model the rules run what they can read.
        let agent_command = self.panel_task.is_some()
            && self.ctx.llm.is_some()
            && !secret
            && !private
            && !work.iter().all(rules_finish);
        // Keep known launches and explicit commands on their existing paths.
        // Words the rules cannot account for are one goal for the agent, even
        // when another clause looks like a command or the picker sees a field.
        let agent_task = (unresolved || agent_command)
            && !to_loop
            && direct_scroll.is_none()
            && !how_to
            && (native_launch::request(&self.text).is_none()
                || drive::joined_clauses(&self.text).is_some());
        // One task from the rules, yet two or more command verbs: the LLM splits it.
        if !to_loop
            && !agent_task
            && direct_scroll.is_none()
            && fired.is_none()
            && let Some(llm) = self.ctx.llm.clone()
            && let [Work::Task(only)] = work.as_slice()
            && plan::needs_llm_split(std::slice::from_ref(only), &self.text)
        {
            self.progress(Progress::Plan);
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
        lock(&self.shared.last_agents).clear();
        // Only a request planned whole, with nothing fired before it, is a skill.
        let plain = fired.is_none() && work.iter().all(|w| matches!(w, Work::Task(_)));
        let mut context_app = None;
        if !to_loop
            && let Some(f) = &fired
            && let Some(Work::Task(t)) = work.first()
            && (command_key(&t.text) == f.key
                || native_launch::same_open(f, &t.text)
                || direct_scroll
                    .as_ref()
                    .is_some_and(|request| request.already_fired(&f.key, &f.win)))
        {
            if let StepOutcome::Blocked(note) = &f.outcome {
                // Don't proceed to a dependent click after an uncertain scroll.
                let out = self.drive_blocked(note.clone());
                self.finish(Some(&out));
                return;
            }
            // The fire covers its own command only: the words said after it still go in.
            let Work::Task(t) = work.remove(0) else {
                unreachable!("matched above")
            };
            if let Some(words) = t.dictation {
                work.insert(0, after_fire(f, words));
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
            if let Some(app) = &context_app
                && self.open_mode == OpenMode::Visible
                && !secret
            {
                if self.gated && !self.for_me().await {
                    return;
                }
                self.reveal_app(&app.app, app.win.as_ref()).await;
            }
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
        // Separate tasks the rules mangled into one sentence: one planner question, then one
        // task loop per share. An obvious "in Mail, then in Numbers" stays on the rule split.
        // An edit that ends by opening an app already has its own road (`after_edit`).
        // A link click and an edit-then-launch already have their own roads, with no model.
        // A page, a link, a named document, or an edit that ends in a launch already has
        // its own road. The planner is for separate jobs the rules could not tell apart.
        if after_edit.is_none()
            && link.is_none()
            && sources.is_empty()
            && drive::web_target(&self.text).is_none()
            && self.try_crew(&goal_tasks, to_loop, &windows).await
        {
            return;
        }
        if agent_task {
            self.agent_goal(&windows).await;
            return;
        }
        // 4. In Always mode, were these words for us? Hold, Tap and typed input skip this: the
        // hotkey (or the keyboard) is the signal. A how-to question that was not taught has
        // its answers already, and runs as a command.
        let quick = if asked.is_some() {
            asked
        } else if self.gated {
            // A named source determines the window. Even the local address
            // check must not inspect the foreground text field or unrelated
            // window titles while deciding who the user was speaking to.
            let context: &[WindowInfo] = if !sources.is_empty()
                || handoff.is_some()
                || after_edit.is_some()
                || document.as_ref().is_some_and(drive::LocalDocument::named)
            {
                &[]
            } else {
                &windows
            };
            let heard = self.heard(&work, told.as_deref(), context).await;
            match quick(
                &self.shared,
                &self.cfg,
                self.cancel(),
                self.utterance,
                &heard,
                context,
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

        if let Some(request) = direct_scroll
            && !secret
        {
            let out = match request.window(&windows) {
                Ok(win) => {
                    self.task(
                        &as_command(&self.text),
                        0,
                        1,
                        &windows,
                        quick.as_ref(),
                        Some(win),
                        &mut None,
                        None,
                    )
                    .await
                    .0
                }
                Err(text) => self.drive_blocked(text),
            };
            self.finish(Some(&out));
            return;
        }
        // A matching early launch with more steps uses the same gate as those
        // steps. In particular it never sends raw dictation back to the picker.
        if let Some(app) = &context_app {
            let win = app
                .win
                .as_ref()
                .or_else(|| front_window(&windows, &app.app));
            self.reveal_app(&app.app, win).await;
        }

        if to_loop && let Some(request) = handoff {
            self.handoff_documents(request, &windows).await;
            return;
        }
        let page = to_loop.then(|| drive::web_target(&self.text)).flatten();
        if page.is_none()
            && link.is_none()
            && document.is_none()
            && sources.is_empty()
            && let Some(name) = native_launch::request(&self.text)
        {
            if let Some(text) = native_launch::blocked(&name, &windows, &self.cfg) {
                let out = self.drive_blocked(text);
                self.finish(Some(&out));
                return;
            }
            // A goal must start in the named app. A plain launch needs no front window.
            if to_loop || (plain && work.len() == 1 && front_usable(&windows, &self.cfg).is_none())
            {
                self.native_launch(&name, &windows, fired.as_ref(), to_loop)
                    .await;
                return;
            }
        }
        if to_loop {
            if page.is_none()
                && let Some(text) = blackout_focus(&windows, &goal_tasks, &self.cfg)
            {
                let out = self.drive_blocked(text);
                self.finish(Some(&out));
                return;
            }
            if let Some((doc, job)) = after_edit {
                self.edit_then_launch(doc, job, &windows).await;
                return;
            }
            if page.is_none() && link.is_none() {
                let single_text = sources.len() == 1
                    && (sources[0].off_screen_hint(&windows, &self.cfg).is_some()
                        || (document.is_none()
                            && crate::sources::read_only(&self.text)
                            && sources[0]
                                .window(&windows, &self.cfg)
                                .is_some_and(drive::edit::plain)));
                if sources.len() > 1 || single_text {
                    self.compare_documents(&sources, &windows).await;
                    return;
                }
            }
            let mut verified = None;
            let start = if let Some(page) = page {
                // The page launch also presents its browser. Never launch that browser again.
                lock(&self.requested_app).take();
                match self.web_start(&page, &windows, None).await {
                    Ok((win, page)) => {
                        verified = Some(page);
                        Some(win)
                    }
                    Err(out) => {
                        self.shared
                            .push_outcome(self.task.as_deref(), &self.text, &out);
                        self.finish(Some(&out));
                        return;
                    }
                }
            } else if let Some(request) = link {
                request.window(&windows, &self.cfg)
            } else if let Some(doc) = document.filter(drive::LocalDocument::named) {
                self.named_document(&doc, &windows).await
            } else if !sources.is_empty() {
                match sources.as_slice() {
                    [source] => source.window(&windows, &self.cfg).cloned(),
                    _ => None,
                }
            } else {
                start_window(&windows, &goal_tasks, &self.cfg)
            };
            let out = self.drive_goal_on(self.text.clone(), start, verified).await;
            self.finish(Some(&out));
            return;
        }

        // Tasks in more than one app: one agent per app, side by side (spec §7), for an
        // agent's task (`wingsuit do`, MCP) too.
        if plain {
            let tasks: Vec<TaskSpec> = work
                .iter()
                .filter_map(|w| match w {
                    Work::Task(t) => Some(t.clone()),
                    _ => None,
                })
                .collect();
            let mut groups = agents::assign(tasks, &windows, self.shared.agents.max_agents());
            if groups.len() > 1 {
                self.side_by_side(groups, &windows, quick.as_ref()).await;
                return;
            }
            // One agent: its tasks as grouped, so a task with no app of its own runs in the app
            // of the task before it.
            if let Some((_, tasks)) = groups.pop() {
                work = tasks.into_iter().map(Work::Task).collect();
            }
        }

        // A skill for these words on this screen replays without the decider. Words that held
        // a password are never one.
        let replay = if plain && !secret {
            self.find_skill(&work, &windows, quick.as_ref()).await
        } else {
            None
        };
        let mut replaying = replay.is_some();
        let mut learned: Vec<Option<Learned>> = Vec::new();

        // 5. In order, one at a time; a step that does not land ends the plan. A Stuck step
        // the user skipped (or showed) goes on with the next, and so does a step that ended at
        // a question, for the steps that do not depend on it (`Held`).
        let n = work.len();
        let mut last = None;
        let mut held = Held::default();
        // What of the request is done, for a later step that hands off ([`Rest`]). Words that
        // hold a secret or a private value never go to the loop whole.
        let offer_rest = n > 1 && !secret && !private;
        let mut done: Vec<String> = Vec::new();
        for (i, item) in work.into_iter().enumerate() {
            if self.cancel().is_cancelled() {
                break;
            }
            let own = match &item {
                Work::Task(spec) | Work::TaskIn(spec, _) => Some(spec),
                Work::Dictate { .. } | Work::Edit(_) => None,
            };
            if held.blocks(own, &windows) {
                continue;
            }
            let (spec, pinned) = match item {
                Work::Dictate { win, label, words } => {
                    let out = self.dictate(&win, &label, &words, i, n).await;
                    let go_on = matches!(out, StepOutcome::Done { .. });
                    last = Some(out);
                    if go_on {
                        done.push(format!("type \"{words}\" into {label}"));
                        continue;
                    }
                    break;
                }
                Work::Edit(text) => match self.edit(&text, i, n).await {
                    Some(out) => {
                        let go_on = matches!(out, StepOutcome::Done { .. });
                        last = Some(out);
                        if go_on {
                            done.push(text);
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
            if offer_rest {
                *lock(&self.rest) = Some(Rest {
                    request: self.text.clone(),
                    done: done.clone(),
                });
            }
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
            // The step handed off and the task loop took the rest of the request.
            let took_rest = offer_rest && lock(&self.rest).take().is_none();
            // Any mismatch: the normal loop from this step on.
            replaying &= learn.as_ref().is_some_and(|l| l.replayed);
            learned.push(learn);
            let ran_in = lock(&self.ran_in).take();
            let go_on = held.after(&out, &spec, &windows, ran_in.as_deref());
            if matches!(
                out,
                StepOutcome::Done { .. }
                    | StepOutcome::Answered { .. }
                    | StepOutcome::WouldDo { .. }
            ) {
                done.push(spec.text.clone());
            }
            last = Some(out);
            if took_rest || !go_on {
                break;
            }
        }
        if plain && !secret {
            self.learn(n, &learned, replay.as_ref(), undo_task);
        }
        self.finish(last.as_ref());
    }

    /// Whether these words answer the task loop's question `ask`: it is still on the bar and
    /// within [`DRIVE_ASK_TTL`], and the words are a calculation or a question about this Mac,
    /// or not a request of their own (a command the rules know, an app named, a shortcut, a
    /// menu command or a skill of the asking window's app, or a goal for the loop by
    /// themselves).
    async fn answers_drive_ask(&self, ask: &DriveAsk, work: &[Work]) -> bool {
        if self.reply_to != Some(ask.utterance) || !ask.current() {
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
        let shown = lock(&self.shared.last_bar).as_ref() == Some(&ask.prompt());
        if !shown {
            return false;
        }
        // A sum or a fact question is a reply here, however much it reads like a request.
        if crate::calc::answer(&self.text).is_some() || crate::facts::ask(&self.text).is_some() {
            return true;
        }
        let tasks: Vec<TaskSpec> = work
            .iter()
            .filter_map(|w| match w {
                Work::Task(t) => Some(t.clone()),
                _ => None,
            })
            .collect();
        if tasks.len() != work.len() {
            return false;
        }
        let command = tasks.iter().any(|t| {
            t.app_hint.is_some()
                || t.dictation
                    .as_deref()
                    .is_none_or(|d| d.trim() != t.text.trim())
        });
        if command
            || plan::shortcut_for(&self.text).is_some()
            || drive::wants_loop(&self.text, &tasks)
        {
            return false;
        }
        // A new panel request can name a target without a recognized
        // command verb. Do not inspect the previous app's menus or send
        // the new request to that app's ongoing conversation.
        if self.panel_task.is_some() && !self.plausible_drive_reply(&ask.win).await {
            return false;
        }
        if !self.cfg.blackout_list().allows(&ask.win.bundle_id) {
            return true;
        }
        if let Some(store) = self.shared.skills.as_ref()
            && store.has(&app_key(&ask.win), &self.text).unwrap_or(false)
        {
            return false;
        }
        let menus = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return false,
            m = self.ctx.driver.menu_commands(ask.win.win) => m.unwrap_or_default(),
        };
        crate::menu::menu_by_rule(&menus, &self.text).is_none()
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
            Some(self.name()),
            json!({"op": op, "error": e.to_string()}),
        );
        fallback
    }

    /// The words the quick gate hears for this request. Words that held a password are heard
    /// as `told`: their tasks, which only name the field. Words said with no command before
    /// them, while the focused field is a password field (or the focused window is never
    /// looked at), are heard blank: the gate decides from the rest.
    async fn heard(&self, work: &[Work], told: Option<&str>, windows: &[WindowInfo]) -> String {
        if let Some(told) = told {
            return told.to_string();
        }
        let lone = matches!(work, [Work::Task(t)]
            if t.dictation.as_deref() == Some(t.text.as_str()));
        let Some(win) = windows.iter().find(|w| w.focused).filter(|_| lone) else {
            return self.text.clone();
        };
        if !self.cfg.blackout_list().allows(&win.bundle_id) {
            return String::new();
        }
        match snapshot(&self.shared, &self.ctx, win.win, self.utterance).await {
            Ok(snap)
                if snap
                    .elements
                    .iter()
                    .any(|e| e.focused && verify::is_secure(e)) =>
            {
                String::new()
            }
            _ => self.text.clone(),
        }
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
            // Not taught: it runs as a command, which is no lesson.
            end_lesson(&self.shared, self.utterance);
            return Some(Some(q));
        }
        lock(&self.shared.fired).remove(&self.utterance);
        self.teach(&windows, &q).await;
        None
    }

    /// Teach mode: the steps are drawn in the window the question is about and the user does
    /// them. Nothing acts until "just do it"; the steps left then run as ordinary steps.
    async fn teach(&self, windows: &[WindowInfo], q: &QuickAnswers) {
        let pending = {
            let mut lesson = lock(&self.shared.lesson);
            match lesson.as_mut() {
                Some(l) if l.utterance == self.utterance => {
                    l.started = true;
                    std::mem::take(&mut l.pending)
                }
                // Another turn's lesson (this one was ended): never taken over.
                Some(_) => false,
                None => {
                    *lesson = Some(Lesson {
                        utterance: self.utterance,
                        win: None,
                        cancel: self.cancel().clone(),
                        started: true,
                        pending: false,
                    });
                    false
                }
            }
        };
        // A "just do it" said before the lesson started: its inbox keeps it across the drain.
        if pending {
            self.shared.agents.send(self.name(), AgentInput::JustDoIt);
        }
        self.lesson(windows, q).await;
        end_lesson(&self.shared, self.utterance);
    }

    async fn lesson(&self, windows: &[WindowInfo], q: &QuickAnswers) {
        let spec = as_command(&self.text);
        // Only ever the window the question is about: a lesson drawn over another app would
        // act there on "just do it".
        let blackout = self.cfg.blackout_list();
        let place = match not_open(&self.shared, windows, &spec, None).await {
            Some(app) => Where::NotOpen(app),
            None => target_window(windows, &spec, Some(q), None, &self.cfg),
        };
        let win = match place {
            Where::Win(w) => w,
            Where::NoWindow(app) => {
                let text = copy::no_window(&app);
                self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
                return;
            }
            Where::NotOpen(app) => {
                let text = copy::not_open(&app);
                self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
                return;
            }
            // The window in front is on the blackout list: say so (below), never "which
            // window?". Any other focused window was one `target_window` turned down.
            Where::Opened(_) | Where::Nowhere => match windows
                .iter()
                .find(|w| w.on_screen && w.focused && !blackout.allows(&w.bundle_id))
            {
                Some(w) => w.clone(),
                None => {
                    self.ui
                        .send(CoreMsg::Bar(bar_waiting(self.name(), copy::WHICH_WINDOW)));
                    return;
                }
            },
        };
        self.shared.card(self.name(), &win, &self.cfg);
        let line = self
            .shared
            .push_line(self.name(), &self.text, StepStatus::Active);
        self.ui.set_line(Some(line.clone()));
        let failed = |out: StepOutcome| {
            self.shared
                .set_line(&line, StepStatus::Failed, None, Some(AgentState::Waiting));
            self.ui.set_line(None);
            self.shared.push_outcome(None, &self.text, &out);
        };
        // Never looked at, never sent to a model.
        if !self.cfg.blackout_list().allows(&win.bundle_id) {
            let text = copy::cant_look(&win.app_name);
            self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
            failed(StepOutcome::Blocked(text));
            return;
        }
        let snap = match snapshot(&self.shared, &self.ctx, win.win, self.utterance).await {
            Ok(snap) => snap,
            Err(e) => {
                let text = e.to_string();
                self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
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
            self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
            failed(StepOutcome::Failed(text));
            return;
        }
        if let Some(lesson) = lock(&self.shared.lesson)
            .as_mut()
            .filter(|l| l.utterance == self.utterance)
        {
            lesson.win = Some(win.win);
        }
        let out = teach::run(&self.ctx, &win, &steps).await;
        // The lesson is over: acting on its steps ("just do it") is an ordinary request, which
        // a new one queues behind and never ends.
        end_lesson(&self.shared, self.utterance);
        match out {
            TeachOutcome::Finished => {
                self.shared.set_line(&line, StepStatus::Done, None, None);
                self.ui.set_line(None);
                self.finish(None);
            }
            TeachOutcome::Cancelled => {
                self.shared.set_line(&line, StepStatus::Failed, None, None);
                self.ui.set_line(None);
            }
            TeachOutcome::Blocked(text) => failed(StepOutcome::Blocked(text)),
            TeachOutcome::JustDoIt(i) => {
                self.shared.set_line(&line, StepStatus::Done, None, None);
                self.ui.set_line(None);
                self.act_on(&win, &steps[i..]).await;
            }
        }
    }

    /// "Just do it": the lesson's steps left, as ordinary steps in its window, with every rule
    /// a step has (commit classes, the cursor first, Stop).
    async fn act_on(&self, win: &WindowInfo, rest: &[teach::TeachStep]) {
        self.ctx.undo.lock().await.begin_task();
        lock(&self.shared.last_agents).clear();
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
                secret: plan::Secret::None,
            };
            let (out, _) = self
                .task(&spec, i, n, &windows, None, Some(win), &mut None, None)
                .await;
            let go_on = matches!(
                out,
                StepOutcome::Done { .. }
                    | StepOutcome::WouldDo { .. }
                    | StepOutcome::Stuck { .. }
                    | StepOutcome::Answered { .. }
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
        if names_source(&self.text) || drive::destination::possible(&self.text) {
            return self.addressed_by_voice(&[]).await;
        }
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
                let name = &self.cfg.picker_name;
                let text = match e {
                    DecideError::Timeout => copy::picker_slow(name),
                    _ => copy::missing(name, MODELS_UP),
                };
                self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
                false
            }
        }
    }

    /// "undo that", "undo everything", "roll back": puts back what the agent changed, newest
    /// first, and lists what it could not, on the panel and in the request's (and task's)
    /// outcomes. In a dry run it only says what it would put back.
    async fn undo(&self, scope: Scope) {
        // Several agents changed things: the one the user last turned to, else ask which.
        let many = lock(&self.shared.last_agents).clone();
        let addressed = lock(&self.shared.addressed)
            .clone()
            .filter(|a| many.contains(a));
        if let Some(agent) = addressed.clone().filter(|a| a != self.name()) {
            // Under its own token: Stop for that agent stops its undo, not this turn.
            let (mut ctx, _ui, seat_id) = seat(
                &self.shared,
                &agent,
                self.cfg.clone(),
                self.cancel().child_token(),
                false,
            );
            // Its changes, put back in its own session; the bar and the panel stay this turn's.
            ctx.ui = self.ui.clone() as Arc<dyn UiOut>;
            self.undo_with(&ctx, scope).await;
            self.shared.agents.unregister(seat_id);
            return;
        }
        if many.len() > 1 && addressed.is_none() {
            let text = copy::undo_which(&many);
            let apps = lock(&self.shared.last_apps).clone();
            let agents = many
                .iter()
                .map(|n| {
                    let app = apps
                        .iter()
                        .find(|(a, _)| a == n)
                        .map(|(_, app)| app.clone());
                    (n.clone(), app.unwrap_or_default())
                })
                .collect();
            *lock(&self.shared.undo_ask) = Some(UndoAsk {
                text: self.text.clone(),
                agents,
            });
            let line = self
                .shared
                .push_line(self.name(), &self.text, StepStatus::Question);
            self.shared
                .set_line(&line, StepStatus::Question, None, Some(AgentState::Waiting));
            let out = StepOutcome::Waiting(text.clone());
            self.shared
                .push_outcome(self.task.as_deref(), &self.text, &out);
            self.ui.send(CoreMsg::Bar(bar_waiting(self.name(), &text)));
            return;
        }
        self.undo_with(&self.ctx, scope).await;
    }

    /// Puts back what `ctx`'s agent changed (its undo log, its session).
    async fn undo_with(&self, ctx: &AgentCtx, scope: Scope) {
        let line = self
            .shared
            .push_line(self.name(), &self.text, StepStatus::Active);
        self.ui.set_line(Some(line.clone()));
        self.ui
            .send(CoreMsg::Bar(bar_acting(self.name(), &self.text, 1, 1)));
        let (report, task) = {
            let mut log = ctx.undo.lock().await;
            let task = log.last_task();
            (log.rollback(ctx, scope).await, task)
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
        // Stopped: this turn, or (undoing for another agent) that agent alone.
        if self.cancel().is_cancelled() || ctx.cancel.is_cancelled() {
            return;
        }
        for label in &report.would_undo {
            self.shared
                .push_line(self.name(), &copy::would_undo(label), StepStatus::Done);
        }
        for label in &report.not_undone {
            self.shared
                .push_line(self.name(), &copy::couldnt_undo(label), StepStatus::Failed);
        }
        if report.undone == 0 && report.not_undone.is_empty() && report.would_undo.is_empty() {
            let out = StepOutcome::Failed(copy::NOTHING_TO_UNDO.to_string());
            self.shared.push_outcome(task_id, &self.text, &out);
            self.shared.set_line(&line, StepStatus::Failed, None, None);
            self.shared.agent_state(self.name(), AgentState::Waiting);
            self.ui.send(CoreMsg::Bar(bar_problem(
                self.name(),
                copy::NOTHING_TO_UNDO,
            )));
            return;
        }
        self.shared.set_line(&line, StepStatus::Done, None, None);
        self.finish(None);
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
        // A file tool the loop handed the request to already finished it.
        if self.cancel().is_cancelled() || *lock(&self.files) == file_tools::FileTools::Ran {
            return;
        }
        if self.task.is_none() && self.ui.group().is_none() {
            let missed = matches!(
                last,
                Some(
                    StepOutcome::Waiting(_)
                        | StepOutcome::Blocked(_)
                        | StepOutcome::Question(_)
                        | StepOutcome::Failed(_)
                )
            ) && (self.shared.needs_source() || names_source(&self.text));
            *lock(&self.shared.missing_source_until) =
                missed.then(|| Instant::now() + DRIVE_ASK_TTL);
        }
        if let Some(g) = self.ui.group() {
            let done = matches!(
                last,
                None | Some(
                    StepOutcome::Done { .. }
                        | StepOutcome::WouldDo { .. }
                        | StepOutcome::Asked { .. }
                        | StepOutcome::Cancelled
                        | StepOutcome::Stuck { .. }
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
                let bar = lock(&self.cant_tell)
                    .take()
                    .unwrap_or_else(|| rest_bar(&self.cfg));
                self.ui.send(CoreMsg::Bar(bar));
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
            Some(StepOutcome::Stuck { .. }) => {
                self.shared.agent_state(self.name(), AgentState::Done);
                self.ui.send(CoreMsg::Bar(rest_bar(&self.cfg)));
            }
            // The step's own text is on the bar.
            Some(
                StepOutcome::Waiting(_) | StepOutcome::NeedsForeground(_) | StepOutcome::Deferred,
            ) => self.shared.agent_state(self.name(), AgentState::Waiting),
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
        // A step in an app that is not running opens it first, the way "open X" does: in the
        // background, never activating it. The step then waits for that app's window, as
        // "open X, then …" does, and never runs in another app's window.
        if pinned.is_none()
            && let Some(app) = not_open(&self.shared, windows, spec, context_app.as_ref()).await
        {
            let open = TaskSpec {
                text: format!("open {app}"),
                dictation: None,
                app_hint: Some(app),
                secret: plan::Secret::None,
            };
            let (out, _) =
                Box::pin(self.task(&open, i, n, windows, quick, None, context_app, None)).await;
            if !matches!(
                out,
                StepOutcome::Done {
                    action: ActionKind::Open,
                    ..
                }
            ) {
                return (out, None);
            }
        }
        let line = self
            .shared
            .push_line(self.name(), &spec.text, StepStatus::Active);
        self.ui.set_line(Some(line.clone()));
        self.ui
            .send(CoreMsg::Bar(bar_acting(self.name(), &spec.text, i + 1, n)));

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
                    .send(CoreMsg::Bar(bar_waiting(self.name(), copy::WHICH_WINDOW)));
                Err(StepOutcome::Waiting(copy::WHICH_WINDOW.to_string()))
            }
            Where::NoWindow(app) => {
                let text = copy::no_window(&app);
                self.ui.send(CoreMsg::Bar(bar_waiting(self.name(), &text)));
                Err(StepOutcome::Waiting(text))
            }
            Where::NotOpen(app) => {
                let text = copy::not_open(&app);
                self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
                Err(StepOutcome::Failed(text))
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
                self.shared.set_line(&line, status, None, state);
                self.ui.set_line(None);
                self.shared
                    .push_outcome(self.task.as_deref(), &spec.text, &out);
                return (out, None);
            }
        };
        self.shared.card(self.name(), &win, &self.cfg);
        *lock(&self.ran_in) = Some(win.app_name.clone());
        // The window is this agent's while it works there: another agent waits its turn.
        let mut waited = false;
        let leased = self
            .shared
            .agents
            .acquire(self.name(), win.win, self.cancel(), |holder| {
                waited = true;
                let text = copy::waiting_for(holder);
                self.shared
                    .set_line(&line, StepStatus::Active, Some(text), None);
            })
            .await;
        if waited {
            self.shared
                .set_line(&line, StepStatus::Active, Some(spec.text.clone()), None);
        }
        match leased {
            Leased::Yes => {}
            Leased::Cancelled => {
                let out = StepOutcome::Cancelled;
                self.shared.set_line(&line, StepStatus::Failed, None, None);
                self.ui.set_line(None);
                self.shared
                    .push_outcome(self.task.as_deref(), &spec.text, &out);
                return (out, None);
            }
            // Waiting would never end: its windows go back at once, so the agent it waited on
            // goes on, and the step ends Blocked (not Stuck). Blocked stops this agent's
            // remaining tasks, which is the safer end: the windows they would work in were just
            // given away.
            Leased::Blocked(holder) => {
                self.shared.agents.release_all(self.name());
                let text = copy::blocked_by(&holder);
                self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
                let out = StepOutcome::Blocked(text.clone());
                self.shared.set_line(
                    &line,
                    StepStatus::Failed,
                    Some(text),
                    Some(AgentState::Waiting),
                );
                self.ui.set_line(None);
                self.shared
                    .push_outcome(self.task.as_deref(), &spec.text, &out);
                return (out, None);
            }
        }
        let intent = Intent {
            utterance: self.utterance,
            text: spec.text.clone(),
            hint: plan::hint_for(&spec.text, spec.dictation.is_some()),
            dictation: spec.dictation.clone(),
            keys: shortcut_for(&spec.text).map(str::to_string),
            phase: Phase::EndOfTurn,
        };
        // A written step whose words name another app than this window's (one with no window
        // open, say) never acts here: the task loop takes it, and can open that app.
        let elsewhere = pinned.is_none()
            && context_app.is_none()
            && self.ctx.written
            && step::hands_off_words(&self.ctx, &intent, skill)
            && named_elsewhere(&self.shared, spec, &win).await.is_some();
        let mut stepped = match skill {
            _ if elsewhere => {
                let mut stepped = Stepped::from(StepOutcome::Deferred);
                stepped.hand_off = true;
                stepped
            }
            Some(skill) => replay_step(&self.ctx, &win, &intent, skill).await,
            None => run_step_detailed(&self.ctx, &win, &intent).await,
        };
        // The app takes no input in the background: only with the user's yes, once.
        if matches!(stepped.out, StepOutcome::NeedsForeground(_))
            && let Some(again) = self.borrow(&win, &intent).await
        {
            stepped = again;
        }
        // The step would have asked: the task loop takes its words, in its window, or the rest
        // of the request when this step is one of several.
        if stepped.hand_off {
            let rest = lock(&self.rest).take();
            let goal = drive::Goal {
                utterance: self.utterance,
                text: rest
                    .as_ref()
                    .map_or_else(|| handoff_goal(spec), |r| r.request.clone()),
            };
            let seed = rest
                .iter()
                .flat_map(|r| &r.done)
                .map(|step| format!("{step} → done already, before your first turn"))
                .chain(stepped.tried.take())
                .collect();
            let out = self.drive_in_seeded(&goal, &win, seed).await;
            // A file tool took the request and showed its own line.
            if self.tool_ran() {
                self.shared.drop_line(&line);
                return (out, None);
            }
            let status = match &out {
                StepOutcome::Done { .. }
                | StepOutcome::WouldDo { .. }
                | StepOutcome::Answered { .. } => StepStatus::Done,
                StepOutcome::Asked { .. } | StepOutcome::Question(_) => StepStatus::Question,
                _ => StepStatus::Failed,
            };
            self.shared.set_line(&line, status, None, None);
            self.ui.set_line(None);
            self.shared
                .push_outcome(self.task.as_deref(), &spec.text, &out);
            return (out, None);
        }
        let learned = Learned::of(&stepped, &win, spec, &self.cfg);
        if let Some(text) = &stepped.cant_tell {
            *lock(&self.cant_tell) = Some(bar_problem(self.name(), text));
        }
        let out = stepped.out;
        // 6. A step that waited mid-sentence asks now: `run_step` at the end of the turn puts
        // up the badges itself, so a `Deferred` here only marks the line as a question.
        let (status, text) = match &out {
            StepOutcome::Done { action, label, .. } => {
                if *action == ActionKind::Open {
                    let app = stepped.opened.as_ref().or_else(|| {
                        windows
                            .iter()
                            .find(|w| w.app_name.eq_ignore_ascii_case(label))
                    });
                    self.reveal_app(label, app).await;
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
            StepOutcome::Answered { text } => (StepStatus::Done, Some(text.clone())),
            StepOutcome::Deferred | StepOutcome::NeedsForeground(_) => (StepStatus::Question, None),
            // The user's own click did it.
            StepOutcome::Stuck { skipped: false } => (StepStatus::Done, None),
            StepOutcome::Asked { .. }
            | StepOutcome::Question(_)
            | StepOutcome::Cancelled
            | StepOutcome::Waiting(_)
            | StepOutcome::Blocked(_)
            | StepOutcome::Failed(_)
            | StepOutcome::Stuck { skipped: true } => (StepStatus::Failed, None),
        };
        self.shared.set_line(&line, status, text, None);
        self.ui.set_line(None);
        self.shared
            .push_outcome(self.task.as_deref(), &spec.text, &out);
        (out, learned)
    }

    /// The answer to a request that is only a calculation or a question about this Mac. Never
    /// for words to type ("type 3+4 in the doc" is a command and its words), an edit, a
    /// secret, or a request of several parts.
    async fn at_once(&self) -> Option<String> {
        let spans = segment(&self.text);
        if plan::names_secret(&self.text)
            || spans.len() != 1
            || spans.iter().any(|s| s.label == SpanLabel::Edit)
        {
            return None;
        }
        if let Some(text) = crate::calc::answer(&self.text) {
            return Some(text);
        }
        let asked = crate::facts::ask(&self.text)?;
        let facts = self.shared.facts.as_ref()?.read().await;
        crate::facts::answer(asked, &facts)
    }

    /// A dependent instruction on a URL needs a verified starting window. Only
    /// consider matching browser titles or windows changed by this launch.
    /// Never substitute the current foreground window when loading fails.
    /// Returns the window and the page pinned to the address it was verified at,
    /// which a redirect can have moved within the site.
    async fn web_start(
        &self,
        page: &web::WebRequest,
        before: &[WindowInfo],
        lookup: Option<&crate::sources::year::Lookup>,
    ) -> Result<(WindowInfo, web::WebRequest), StepOutcome> {
        self.try_web_start(page, before, lookup, false)
            .await?
            .map(|(win, url)| {
                let verified = web::WebRequest {
                    url,
                    browser: page.browser,
                };
                (win, verified)
            })
            .ok_or_else(|| StepOutcome::Failed(copy::DRIVE_PAGE_CHANGED.into()))
    }

    /// None means a launch timed out without a single candidate window. A
    /// changed or ambiguous page, refusal, takeover or cancellation is terminal.
    async fn try_web_start(
        &self,
        page: &web::WebRequest,
        before: &[WindowInfo],
        lookup: Option<&crate::sources::year::Lookup>,
        inspect_cover: bool,
    ) -> Result<Option<(WindowInfo, String)>, StepOutcome> {
        let link = if lookup.is_some() {
            None
        } else {
            drive::link::Request::parse(&self.text)
        };
        self.launch_page(page, before, lookup, inspect_cover, link, self.open_mode)
            .await
    }

    /// [`Self::try_web_start`] with the link to look for and the open mode given: the task
    /// loop's own `go` names no link and always opens in the background.
    async fn launch_page(
        &self,
        page: &web::WebRequest,
        before: &[WindowInfo],
        lookup: Option<&crate::sources::year::Lookup>,
        inspect_cover: bool,
        link: Option<drive::link::Request>,
        mode: OpenMode,
    ) -> Result<Option<(WindowInfo, String)>, StepOutcome> {
        let failed = || StepOutcome::Failed(copy::DRIVE_PAGE_CHANGED.into());
        if !page.url.starts_with("https://") {
            return Err(failed());
        }
        let note = |text: &str| {
            self.ui
                .send(CoreMsg::Bar(crate::ui::bar_driving(self.name(), text)));
        };
        note(&format!("Checking {}", page.host()));
        let mut opened = false;
        let mut saw_candidate = false;
        let mut launch_issue = "no_candidate";
        let mut pending_title = None;
        let mut progress_note = false;
        let mut visibility_note = false;
        let mut presentation = self.ctx.gate.watch();
        // Only an unbound, visible public destination may start afresh.
        // A named link, document lookup or background task must remain
        // unambiguous without using the foreground as a tie-breaker.
        let fresh = mode == OpenMode::Visible
            && !self.cfg.headless
            && !self.cfg.dry_run
            && lookup.is_none()
            && link.is_none()
            && page
                .browser
                .is_some_and(|b| self.cfg.blackout_list().allows(b.bundle_id()))
            && drive::web_target(&self.text).is_none();
        let mut old_copies = Vec::new();
        // Windows whose title changed at some point after the open. A tab that loads into a
        // window the person already had changes its title while it loads, and can settle back
        // on the very title it had (the same page, asked again).
        let mut touched: Vec<WindowRef> = Vec::new();
        let mut windows = before.to_owned();
        let site = page.host().split('.').next().unwrap_or("");
        // Tabs Wingsuit opened lately for this very page: whatever their title says, each is
        // checked, and is the page while it shows where it was verified or a page within it.
        let ours = if lookup.is_none() {
            lock(&self.shared.worked).windows(&page.url)
        } else {
            Vec::new()
        };
        let deadline = drive::Deadline::new(&self.ctx.gate, Duration::from_secs(12));
        let mut waiting: Option<(WindowRef, drive::Deadline<'_>)> = None;
        // A warm tab can appear in tens of milliseconds. Back off while the
        // site loads so a slow network doesn't keep the driver busy.
        let mut poll_ms = 40;
        loop {
            if !self.checkpoint().await {
                return Err(StepOutcome::Cancelled);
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
            let requested_browser = |win: &WindowInfo| {
                web::Browser::from_bundle_id(&win.bundle_id)
                    .is_some_and(|b| page.browser.is_none_or(|want| want == b))
            };
            // The launch can succeed in a different Space. Never open another
            // site over it just because we cannot see the new document here.
            // Recompute this even if a loading tab was visible on a previous
            // poll. A Space change can hide it before its toolbar is ready.
            let offscreen = opened
                && windows.iter().any(|win| {
                    !win.on_screen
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
                    sysprompt::usable(win)
                        && self.cfg.blackout_list().allows(&win.bundle_id)
                        && requested_browser(win)
                        && !old_copies.contains(&win.win)
                        && match &waiting {
                            None if lookup.is_some() => {
                                lookup.is_some_and(|q| q.title_matches(win))
                            }
                            Some((bound, _)) => *bound == win.win,
                            None => {
                                win.title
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
                                    || ours.contains(&win.win)
                            }
                        }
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
            if fresh
                && opened
                && waiting.is_none()
                && candidates.len() <= 4
                && !candidates.iter().any(|w| w.focused)
            {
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
                        _ = presentation.changed() => return Err(StepOutcome::Cancelled),
                        address=self.ctx.driver.browser_address(win)=>address,
                    };
                    // Native URL metadata can be absent. If AX already saw
                    // the exact document during a title change, re-read it
                    // only after the independent window list catches up.
                    rechecking_title =
                        (url.is_none() && observed.as_ref() == Some(win)).then_some(win.win);
                    if rechecking_title.is_some()
                        || url.is_some_and(|address| {
                            web::matches_destination(&page.url, &address)
                                || (inspect_cover && web::added_fragment(&page.url, &address))
                        })
                    {
                        candidates.push(win);
                    }
                }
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
                if fresh && snap.as_ref().is_ok_and(sysprompt::asks_to_allow) {
                    return Err(StepOutcome::Waiting(copy::MACOS_PROMPT.into()));
                }
                if rechecking_title == Some(win.win) {
                    if self.cancel().is_cancelled() || presentation.borrow().has_changed() {
                        return Err(StepOutcome::Cancelled);
                    }
                    if !drive::edit::leased(&self.ctx, win.win)
                        || !snap
                            .as_ref()
                            .is_ok_and(|s| &s.info == win && page.launch_document(s, win))
                    {
                        return Err(failed());
                    }
                }
                if opened && waiting.is_none() && lookup.is_none() {
                    // Use only the same, verified window metadata we already
                    // requested. A different URL never authorizes a redirect.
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
                    && let Some(address) = match lookup {
                        Some(q) => q.address(&snap, win),
                        None => page
                            .loaded_address(&snap, win)
                            .or_else(|| {
                                // A tab Wingsuit opened for this page, which the site may have
                                // moved on within it (`/games/tango/` → `…/results/`).
                                let address = web::https_address(&snap, win)?;
                                (ours.contains(&win.win)
                                    && lock(&self.shared.worked)
                                        .left_at(&page.url, win.win, address))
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
                                web::https_address(&snap, win)
                                    .filter(|address| web::same_site(&page.url, address))
                            })
                            .or_else(|| {
                                // Some covers add a fragment before the browser
                                // reports a loaded page. Inspect the same exact
                                // document only when its controls are obstructed.
                                // The interaction loop must re-prove the cover.
                                if !inspect_cover || !fresh || !drive::dismiss::has_layer(&snap) {
                                    return None;
                                }
                                web::https_address(&snap, win)
                                    .filter(|address| web::added_fragment(&page.url, address))
                            }),
                    }
                {
                    let pending = match &link {
                        Some(link) => link
                            .waiting_for(&snap)
                            .map_err(|e| StepOutcome::Failed(e.into()))?,
                        None => None,
                    };
                    if found
                        .replace((win.clone(), pending, address.to_owned()))
                        .is_some()
                    {
                        ambiguous = true;
                        break;
                    }
                    if prefer_focus && win.focused && snap.info.focused {
                        ambiguous = false;
                        break;
                    }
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
                        page.browser.map_or("the browser", web::Browser::name)
                    ));
                }
            }
            if ambiguous {
                if !fresh || opened || waiting.is_some() {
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
            if let Some((win, mut pending, address)) = found {
                if waiting.is_none() && mode == OpenMode::Visible {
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
                            _ = presentation.changed() => return Err(StepOutcome::Cancelled),
                            result = opener.window_exposed(&win) => result.map_err(|_| failed())?,
                        };
                    if !exposed {
                        let label = copy::web_label(
                            page.host(),
                            web::Browser::from_bundle_id(&win.bundle_id),
                        );
                        let shown = web::reveal_page(
                            &self.ctx,
                            opener.as_ref(),
                            &win,
                            &address,
                            self.utterance,
                            &label,
                        )
                        .await?;
                        if let Some(link) = &link {
                            pending = link
                                .waiting_for(&shown)
                                .map_err(|e| StepOutcome::Failed(e.into()))?;
                        }
                    }
                }
                let Some(label) = pending else {
                    // Bind subsequent reads to the actual verified destination after
                    // an allowed redirect. A transient cover fragment only grants
                    // inspection and must be proven again in the interaction loop.
                    let bound = if web::added_fragment(&page.url, &address) {
                        page.url.clone()
                    } else {
                        address
                    };
                    if lookup.is_none() && (opened || ours.contains(&win.win)) {
                        lock(&self.shared.worked).remember(&page.url, win.win, &bound);
                    }
                    return Ok(Some((win, bound)));
                };
                if waiting.is_none() {
                    note(&format!("Looking for “{label}” on {}", page.host()));
                    waiting = Some((
                        win.win,
                        drive::Deadline::new(&self.ctx.gate, Duration::from_secs(3)),
                    ));
                    poll_ms = 40;
                }
            } else if waiting.is_some() {
                // The verified tab disappeared or navigated during rendering.
                // Never restart in another tab or reopen over a user's change.
                return Err(failed());
            } else if !opened {
                if self.ctx.llm.is_none() && link.is_none() && lookup.is_none() {
                    return Err(StepOutcome::Failed(copy::DRIVE_NO_MODEL.into()));
                }
                if self.cfg.dry_run {
                    return Err(StepOutcome::WouldDo {
                        action: ActionKind::Open,
                        label: copy::web_label(page.host(), page.browser),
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
                    page.browser,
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
                let result = opener.open(&page.url, page.browser, mode).await;
                span.attr("action", json!("open"))
                    .attr("ok", json!(result.is_ok()))
                    .end();
                result.map_err(|_| StepOutcome::Failed(copy::web_failed(page.browser)))?;
                *lock(&self.shared.dictated) = None;
                opened = true;
            }
            if waiting.as_ref().is_some_and(|(_, limit)| limit.passed()) {
                return Err(StepOutcome::Failed(
                    "I couldn't find that control on the page, so I didn't click.".into(),
                ));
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
                    let browser = page.browser.map_or("browser", web::Browser::name);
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
                page.browser.map(web::Browser::bundle_id),
            )
            .await
            .map_err(|err| err.map_or(StepOutcome::Cancelled, |_| failed()))?;
        }
    }

    /// Opening a document in the background can publish its title before it
    /// is on screen. Give it a short time to appear. A second match or a
    /// blackout always stops here, before any app is observed or driven.
    async fn named_document(
        &self,
        doc: &drive::LocalDocument,
        windows: &[WindowInfo],
    ) -> Option<WindowInfo> {
        let mut list = windows;
        let mut refreshed;
        for delay in [100, 200, 400, 0] {
            let mut matches = list
                .iter()
                .filter(|w| sysprompt::usable(w) && doc.matches(w));
            if let Some(first) = matches.next() {
                return (matches.next().is_none()
                    && self.cfg.blackout_list().allows(&first.bundle_id))
                .then(|| first.clone());
            }
            if delay == 0 {
                break;
            }
            tokio::select! {
                biased;
                () = self.cancel().cancelled() => return None,
                () = sleep(Duration::from_millis(delay)) => {}
            }
            refreshed = list_windows(&self.shared, self.cancel()).await.ok()?;
            list = &refreshed;
        }
        None
    }

    /// A goal for the task loop, from `start` (`None`: no window to start in). One panel line
    /// for the goal, then one per action. Returns the outcome to finish the request with.
    async fn drive_goal(&self, text: String, start: Option<WindowInfo>) -> StepOutcome {
        self.drive_goal_on(text, start, None).await
    }

    /// [`Self::drive_goal`], on `page` when this request opened and verified one in `start`.
    async fn drive_goal_on(
        &self,
        text: String,
        start: Option<WindowInfo>,
        page: Option<web::WebRequest>,
    ) -> StepOutcome {
        let shown = self.text.clone();
        let line = self
            .shared
            .push_line(self.name(), &shown, StepStatus::Active);
        self.ui.set_line(Some(line.clone()));
        let out = match start {
            None => {
                let named = crate::sources::references(&text);
                let question = match named.as_slice() {
                    [source]
                        if !crate::sources::confidential(&source.name)
                            && !source.name.contains(char::is_control)
                            && source.name.chars().count() < 80 =>
                    {
                        format!(
                            "I need one open window for “{}”. Open it or give me the full filename.",
                            source.name
                        )
                    }
                    _ => copy::WHICH_WINDOW.to_string(),
                };
                self.ui
                    .send(CoreMsg::Bar(bar_waiting(self.name(), &question)));
                StepOutcome::Waiting(question)
            }
            Some(win) => {
                let goal = drive::Goal {
                    utterance: self.utterance,
                    text,
                };
                self.drive_in_on(&goal, &win, Vec::new(), page).await
            }
        };
        // The loop handed the request to a file tool: the tool's own line stands for it.
        if self.tool_ran() {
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

    /// Runs the task loop for `goal` from `win`. A question it asks waits for the user's next
    /// words; an answer it gives stays on the bar.
    async fn drive_in(&self, goal: &drive::Goal, win: &WindowInfo) -> StepOutcome {
        self.drive_in_seeded(goal, win, Vec::new()).await
    }

    /// [`Self::drive_in`], with the loop's history starting at `seed` (what a step that handed
    /// off already did).
    async fn drive_in_seeded(
        &self,
        goal: &drive::Goal,
        win: &WindowInfo,
        seed: Vec<String>,
    ) -> StepOutcome {
        self.drive_in_on(goal, win, seed, None).await
    }

    /// [`Self::drive_in_seeded`], on `page` when one is open and verified in `win`.
    async fn drive_in_on(
        &self,
        goal: &drive::Goal,
        win: &WindowInfo,
        seed: Vec<String>,
        page: Option<web::WebRequest>,
    ) -> StepOutcome {
        self.offer_file_tools(&goal.text);
        let (driven, added) = self.run_loop(goal, win, seed, page).await;
        if std::mem::take(&mut *lock(&self.files)) == file_tools::FileTools::Handed {
            self.ui.set_line(None);
            self.run_file_tool().await;
            *lock(&self.files) = file_tools::FileTools::Ran;
            return driven.outcome(goal);
        }
        if let drive::DriveEnd::Asked(q) = &driven.end
            && self.task.is_none()
        {
            self.ui.remember_question(DriveAsk {
                agent: self.name().to_owned(),
                utterance: self.utterance,
                shell: self.shared.shell.subscribe(),
                cancel: self.cancel().clone(),
                // The reply goes on with the goal as the user corrected it.
                goal: goal.adding(&added).text,
                question: q.clone(),
                win: driven.win.clone(),
                asked_at: wingsuit_proto::clock::now_ns(),
                until: Instant::now() + DRIVE_ASK_TTL,
            });
        }
        driven.outcome(goal)
    }

    /// The task loop on `page`, a web page this request opened and verified in `win`. A question
    /// it asks is the caller's to keep, with the words the user added while it worked.
    async fn drive_on_page(
        &self,
        goal: &drive::Goal,
        win: &WindowInfo,
        page: web::WebRequest,
    ) -> (drive::Driven, Vec<String>) {
        self.run_loop(goal, win, Vec::new(), Some(page)).await
    }

    /// The loop itself, from `win` or on `page` (which starts with no `seed`). The user's own
    /// request takes what they say over it while it runs, and an answer it gives stays on the
    /// bar. Returns what it did and the words the user added, oldest first.
    async fn run_loop(
        &self,
        goal: &drive::Goal,
        win: &WindowInfo,
        seed: Vec<String>,
        page: Option<web::WebRequest>,
    ) -> (drive::Driven, Vec<String>) {
        let host = PanelHost {
            turn: self,
            lines: Mutex::new(Vec::new()),
            added: Mutex::new(Vec::new()),
            files: page.is_none() && *lock(&self.files) == file_tools::FileTools::Offered,
        };
        let steering = self
            .task
            .is_none()
            .then(|| Steering::open(&self.shared, self.seat, self.name(), self.cancel().clone()));
        let driven = match page {
            Some(page) => drive::drive_page(&self.ctx, win, goal, &host, page).await,
            None => drive::drive_seeded(&self.ctx, win, goal, &host, seed).await,
        };
        drop(steering);
        if driven.end == drive::DriveEnd::Handoff {
            *lock(&self.files) = file_tools::FileTools::Handed;
        }
        if let drive::DriveEnd::Done {
            answer: Some(answer),
        } = &driven.end
        {
            *lock(&self.cant_tell) = Some(bar_answer(self.name(), answer));
        }
        if let Some(text) = &driven.cant_tell {
            *lock(&self.cant_tell) = Some(bar_problem(self.name(), text));
        }
        let added = texts(&lock(&host.added));
        (driven, added)
    }

    fn start_group(&self, names: &[String]) -> Arc<Group> {
        *lock(&self.shared.last_agents) = names.to_vec();
        *lock(&self.shared.addressed) = None;
        let group = Arc::new(Group::new(names));
        *lock(&self.shared.group) = Some(group.clone());
        // The cards in order, whichever agent gets going first.
        self.shared.board(|b| {
            for n in names {
                Shared::agent(&mut b.status, n);
            }
        });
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
        ctx.llm = self.ctx.llm.clone();
        ctx.capture = self.ctx.capture.clone();
        ctx.hand_off = ctx.llm.is_some();
        ctx.written = self.ctx.written;
        ctx.undo.lock().await.begin_task();
        ui.join(group.clone());
        Some(Turn {
            shared: self.shared.clone(),
            cfg: self.cfg.clone(),
            ctx,
            ui,
            utterance: self.utterance,
            text: self.text.clone(),
            gated: false,
            panel_task: None,
            reply_to: None,
            task: self.task.clone(),
            show_task: false,
            open_mode: OpenMode::Background,
            requested_app: Mutex::new(None),
            cant_tell: Mutex::new(None),
            ran_in: Mutex::new(None),
            seat: seat_id,
            rest: Mutex::new(None),
            files: Mutex::new(file_tools::FileTools::Off),
        })
    }

    /// One planner question, then one task loop per share. `false` leaves the request on the
    /// road it was already going to take: no model, one agent allowed, a secret, a request
    /// that is not worth sharing, an obvious rule split, or an answer that did not parse.
    async fn try_crew(
        &mut self,
        tasks: &[TaskSpec],
        to_loop: bool,
        windows: &[WindowInfo],
    ) -> bool {
        if self.ctx.llm.is_none() || self.shared.agents.max_agents() <= 1 {
            return false;
        }
        // A value for a secret field stays out of the planner. Naming a locked app ("copy
        // the wifi password") is still a share the other agents can run beside.
        if tasks.iter().any(|t| t.secret != Secret::None) {
            return false;
        }
        if !crew::may_share(&self.text, tasks, to_loop)
            || rules_cover(tasks, windows, self.shared.agents.max_agents())
            || tasks.iter().all(launch_only)
        {
            return false;
        }
        let Some(llm) = self.ctx.llm.clone() else {
            return false;
        };
        let apps = open_apps(windows, &self.cfg);
        self.progress(Progress::Plan);
        let shares = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return true,
            found = crew::shares(&llm, &self.text, &apps, &self.cfg.instructions) => found,
        };
        if shares.is_empty() {
            return false;
        }
        self.dispatch_crew(shares, windows).await;
        true
    }

    /// Each share is one agent's whole goal, run with the task loop, at the same time as the
    /// others. Shares in one app (a share with no app works in the window in front) go to one
    /// agent, in the order they were said: two agents can't work one window at once. Shares
    /// past the agent cap queue on the last agent, in the order they were said.
    async fn dispatch_crew(&mut self, shares: Vec<crew::Share>, windows: &[WindowInfo]) {
        let start = start_window(windows, &[], &self.cfg).map(|w| w.app_name);
        let by_app = same_app(shares, |share| {
            match share
                .app
                .as_deref()
                .map(str::trim)
                .filter(|a| !a.is_empty())
            {
                Some(app) => Some(agents::named_app(windows, app).unwrap_or_else(|| app.into())),
                None => start.clone(),
            }
            .map(|app| app.to_lowercase())
        });
        let grouped: Vec<Vec<crew::Share>> = bucket(by_app, self.shared.agents.max_agents())
            .into_iter()
            .map(|groups| groups.into_iter().flatten().collect())
            .collect();
        if grouped.len() <= 1 {
            let shares = grouped.into_iter().next().unwrap_or_default();
            let _end = self.run_shares(shares, windows).await;
            return;
        }
        // Parallel agents never take the screen. Each one works in its own window.
        self.open_mode = OpenMode::Background;
        let names: Vec<String> = (0..grouped.len()).map(copy::agent_name).collect();
        let group = self.start_group(&names);
        let mut mine = Vec::new();
        let mut joins = Vec::new();
        for (name, shares) in names.iter().cloned().zip(grouped) {
            if name == self.name() {
                mine = shares;
                continue;
            }
            let Some(mut agent) = self.helper(&name, &group).await else {
                break;
            };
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
        let GroupNotice { bar, reply } = AgentEnd::notice(ends, &self.shared.status.borrow())
            .unwrap_or_else(|| GroupNotice::new(rest_bar(&self.cfg)));
        if self.task.is_none() {
            *lock(&self.shared.last_bar) = Some(bar.clone());
            *lock(&self.shared.drive_ask) = reply;
        }
        self.shared.bar(bar);
    }

    /// One agent's shares, in order. A share that names an app starts there, launching the app
    /// in the background when it is not open. A blacked-out app is refused without a look.
    async fn run_shares(&mut self, shares: Vec<crew::Share>, windows: &[WindowInfo]) -> AgentEnd {
        let mut windows = windows.to_vec();
        let mut last = None;
        for (i, share) in shares.into_iter().enumerate() {
            if self.cancel().is_cancelled() {
                break;
            }
            if i > 0 {
                match list_windows(&self.shared, self.cancel()).await {
                    Ok(found) => windows = found,
                    Err(None) => break,
                    Err(Some(_)) => {}
                }
            }
            self.text = share.goal.clone();
            last = Some(self.drive_share(&share, &windows).await);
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
        }
    }

    /// The task loop for one share, from the document its words name, else the app it names,
    /// else the window its words point to or the one in front.
    async fn drive_share(&self, share: &crew::Share, windows: &[WindowInfo]) -> StepOutcome {
        let words = TaskSpec {
            text: share.goal.clone(),
            dictation: None,
            app_hint: None,
            secret: Secret::None,
        };
        let start = start_window(windows, std::slice::from_ref(&words), &self.cfg);
        let Some(app) = share
            .app
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return self.drive_goal(share.goal.clone(), start).await;
        };
        // "In the bot-chat document in TextEdit, open its links in Safari": the planner names
        // the app the work goes on to, and the work starts in the document.
        if let Some(doc) = start.filter(|w| {
            !w.app_name.eq_ignore_ascii_case(app)
                && windows
                    .iter()
                    .any(|o| o.win == w.win && names_document(&o.title, &share.goal))
        }) {
            return self.drive_goal(share.goal.clone(), Some(doc)).await;
        }
        if let Some(text) = native_launch::blocked(app, windows, &self.cfg) {
            return self.drive_blocked(text);
        }
        if let Some(win) = front_window(windows, app)
            .filter(|w| sysprompt::usable(w) && self.cfg.blackout_list().allows(&w.bundle_id))
        {
            return self.drive_goal(share.goal.clone(), Some(win.clone())).await;
        }
        match self.native_start(app, windows, None, true).await {
            Ok(win) => self.drive_goal(share.goal.clone(), Some(win)).await,
            Err(out) => {
                self.show_unresolved(&out);
                self.shared
                    .push_outcome(self.task.as_deref(), &self.text, &out);
                out
            }
        }
    }

    /// The request's tasks, one agent per app, side by side. Agent A works its tasks here;
    /// B, C, … each get their own context (session, token, gate, inbox, undo log) and run at
    /// the same time. The bar shows them together until every agent is through.
    async fn side_by_side(
        &self,
        groups: Vec<(String, Vec<TaskSpec>)>,
        windows: &[WindowInfo],
        quick: Option<&QuickAnswers>,
    ) {
        let names: Vec<String> = groups.iter().map(|(n, _)| n.clone()).collect();
        let group = self.start_group(&names);
        let mut mine = Vec::new();
        let mut others = Vec::new();
        for (name, tasks) in groups {
            if name == self.name() {
                mine = tasks;
                continue;
            }
            let Some(agent) = self.helper(&name, &group).await else {
                break;
            };
            let seat_id = agent.seat;
            let (windows, quick) = (windows.to_vec(), quick.cloned());
            others.push(tokio::spawn(async move {
                let end = agent.run_tasks(tasks, &windows, quick.as_ref()).await;
                agent.shared.agents.unregister(seat_id);
                end
            }));
        }
        let mut ends = vec![self.run_tasks(mine, windows, quick).await];
        for h in others {
            if let Ok(end) = h.await {
                ends.push(end);
            }
        }
        *lock(&self.shared.group) = None;
        *lock(&self.shared.last_apps) = names
            .iter()
            .map(|n| (n.clone(), self.shared.agent_app(n)))
            .collect();
        // A stop-all: "Stopped" stays up.
        if ends.iter().all(|e| e.cancel.is_cancelled()) {
            return;
        }
        // The displayed words and their one reply context must have the same owner.
        let GroupNotice { bar, reply } = AgentEnd::notice(ends, &self.shared.status.borrow())
            .unwrap_or_else(|| GroupNotice::new(rest_bar(&self.cfg)));
        if self.task.is_none() {
            *lock(&self.shared.last_bar) = Some(bar.clone());
            *lock(&self.shared.drive_ask) = reply;
        }
        self.shared.bar(bar);
    }

    /// One agent's share of a request, in order. A step that does not land ends it.
    async fn run_tasks(
        &self,
        tasks: Vec<TaskSpec>,
        windows: &[WindowInfo],
        quick: Option<&QuickAnswers>,
    ) -> AgentEnd {
        let n = tasks.len();
        let mut windows = windows.to_vec();
        let mut context_app = None;
        let mut last = None;
        let mut held = Held::default();
        for (i, spec) in tasks.iter().enumerate() {
            if self.cancel().is_cancelled() {
                break;
            }
            if held.blocks(Some(spec), &windows) {
                continue;
            }
            if i > 0 {
                match list_windows(&self.shared, self.cancel()).await {
                    Ok(w) => windows = w,
                    Err(None) => break,
                    Err(Some(_)) => {}
                }
            }
            let (out, _) = self
                .task(spec, i, n, &windows, quick, None, &mut context_app, None)
                .await;
            let ran_in = lock(&self.ran_in).take();
            let go_on = held.after(&out, spec, &windows, ran_in.as_deref());
            last = Some(out);
            if !go_on {
                break;
            }
        }
        // Its share is done: its windows are free for the agents still working.
        self.shared.agents.release_all(self.name());
        self.shared.agents.finished(self.seat);
        self.finish(last.as_ref());
        let stopped = self.cancel().is_cancelled();
        self.ui.end(stopped, self.cfg.mark_ttl_ms);
        let notice = match last {
            Some(
                StepOutcome::Done { .. }
                | StepOutcome::Answered { .. }
                | StepOutcome::WouldDo { .. },
            ) => lock(&self.cant_tell).take().map(GroupNotice::new),
            Some(out) => lock(&self.ui.asked)
                .take()
                .filter(|n| n.matches(self.name(), &out)),
            None => None,
        };
        AgentEnd {
            cancel: self.cancel().clone(),
            notice,
        }
    }

    /// The app refused input in the background. Once the agent is not paused, asks to borrow
    /// the screen (a bar with Resume) and waits for the user's yes (said, typed, or Resume
    /// tapped on that ask), then runs the step once more with foreground delivery allowed for
    /// this agent's session alone, and gives the screen back whatever happens, a Stop
    /// included. Never without a yes to an ask that was shown: a new request, Skip or Stop is a
    /// no, nothing times out into a yes, and nothing sent before the ask answers it. `None`
    /// when declined. With nobody to say yes (headless, or the shell gone before or during the
    /// ask) it never waits: the step is blocked on the user and the screen is never lent.
    async fn borrow(&self, win: &WindowInfo, intent: &Intent) -> Option<Stepped> {
        match self.ask_to_lend(&copy::borrow(&win.app_name)).await {
            Lending::Yes => {}
            Lending::No => return None,
            Lending::Nobody => return Some(self.nobody_to_lend(&win.app_name)),
        }
        let lent = self
            .in_front(&intent.text, run_step_detailed(&self.ctx, win, intent))
            .await?;
        let mut stepped = match lent {
            Ok(stepped) => stepped,
            Err(why) => return Some(Stepped::from(StepOutcome::Failed(why))),
        };
        // Refused in front too: said plainly, and never asked again unasked.
        if matches!(stepped.out, StepOutcome::NeedsForeground(_)) {
            let text = copy::still_refused(&win.app_name);
            self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
            stepped.out = StepOutcome::Failed(text);
        }
        Some(stepped)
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

    /// Runs `work` with the screen lent to this agent's session alone, and gives it back
    /// whatever happens, a Stop or a panic included. One lend at a time: another agent's
    /// foreground step ends first, and the agent's line says whom it waits for meanwhile
    /// (`doing` again after). `None` when stopped while waiting; `Err` when the screen could not
    /// be lent.
    async fn in_front<T>(
        &self,
        doing: &str,
        work: impl std::future::Future<Output = T>,
    ) -> Option<Result<T, String>> {
        let name = self.name().to_string();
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
        let done = work.await;
        lent.give_back().await;
        Some(Ok(done))
    }

    /// A borrow nobody can say yes to: the bar says what the user would have to do, and the
    /// step is blocked on them.
    fn nobody_to_lend(&self, app: &str) -> Stepped {
        let text = copy::borrow_headless(app);
        self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
        Stepped::from(StepOutcome::Blocked(text))
    }

    /// After typing the user's words: a note under the field, and the words kept for edits.
    /// Words typed into a password field are never kept.
    async fn dictated(&self, win: &WindowInfo, label: &str, words: &str) {
        if let Ok(snap) = snapshot(&self.shared, &self.ctx, win.win, self.utterance).await
            && let Some(field) = find_field(&snap, label)
        {
            if verify::is_secure(field) {
                *lock(&self.shared.dictated) = None;
                return;
            }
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

        let line = self.shared.push_line(self.name(), text, StepStatus::Active);
        self.ui.set_line(Some(line.clone()));
        self.ui
            .send(CoreMsg::Bar(bar_acting(self.name(), text, i + 1, n)));
        let out = self.apply_edit(&last, &after).await;
        let status = match out {
            StepOutcome::Done { .. } => StepStatus::Done,
            _ => StepStatus::Failed,
        };
        self.shared.set_line(&line, status, None, None);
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
            self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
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
        let line = self
            .shared
            .push_line(self.name(), words, StepStatus::Active);
        self.ui.set_line(Some(line.clone()));
        self.ui
            .send(CoreMsg::Bar(bar_acting(self.name(), words, i + 1, n)));
        self.shared.card(self.name(), win, &self.cfg);
        self.ctx.undo.lock().await.begin_step();
        let out = if !self.checkpoint().await {
            StepOutcome::Cancelled
        } else if !self.cfg.blackout_list().allows(&win.bundle_id) {
            let text = copy::blackout(&win.app_name);
            self.ui.send(CoreMsg::Bar(bar_problem(self.name(), &text)));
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
        self.shared.set_line(&line, status, text, None);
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
            .agent(self.name())
            .attr("action", json!("type"))
            .attr("label", json!(label))
            .attr("agent", json!(self.name()))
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
        let s = self.ctx.session.as_str();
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
        let mut secure = false;
        let field = match snapshot(&self.shared, &self.ctx, win.win, self.utterance).await {
            Ok(snap) => find_field(&snap, label)
                .map(|f| {
                    secure = verify::is_secure(f);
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
        let held = self.ctx.gate.is_paused();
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
                    // A password field reads back bullets: never written back.
                    _ if secure => UndoKind::Irreversible(label.to_string()),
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
                agent: self.name().to_string(),
                x,
                y,
                label: format!(
                    "{} · {}",
                    self.name(),
                    copy::step_text(ActionKind::Type, label)
                ),
                state: AgentState::Working,
            },
            ttl_ms: Some(self.cfg.mark_ttl_ms),
        });
        self.shared.tracer.mark(
            names::OVERLAY_SHOWN,
            Some(self.utterance),
            Some(self.name()),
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
            if self.ctx.gate.is_paused() {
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
                if self.ctx.gate.is_paused() {
                    continue;
                }
                return Err(StepOutcome::Failed(copy::opened_no_window(&app.app)));
            }
        }
    }
}

impl Turn {
    fn take_requested_app(&self, label: &str) -> bool {
        lock(&self.requested_app)
            .take_if(|words| step::names_an_app(&[label.to_owned()], words))
            .is_some()
    }

    /// Reveal the requested app at most once, after the driver has verified the launch.
    /// A speculative launch, helper app or generated plan cannot grant this permission.
    async fn reveal_app(&self, label: &str, win: Option<&WindowInfo>) {
        if self.open_mode != OpenMode::Visible || self.ui.group().is_some() {
            return;
        }
        let Some(opener) = self.shared.opener.as_ref() else {
            return;
        };
        if !self.take_requested_app(label) {
            return;
        }
        let blackout = self.cfg.blackout_list();
        if files::bundle_id(label).is_some_and(|id| !blackout.allows(id))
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

    /// A request that only opens a web page (`web`): handed directly to the browser,
    /// with no model and no look at a window. False when the words are anything else, or name
    /// an installed app ("open draw.io").
    async fn open_web(&self) -> bool {
        let Some(opener) = self.shared.opener.clone() else {
            return false;
        };
        let Some(page) = web::parse(&self.text) else {
            return false;
        };
        let host = page.host();
        if page.browser.is_none()
            && self
                .shared
                .driver
                .list_apps()
                .await
                .is_ok_and(|apps| apps.iter().any(|a| a.eq_ignore_ascii_case(host)))
        {
            return false;
        }
        // Overheard words are not a request.
        if self.gated && !self.for_me().await {
            return true;
        }
        let line = self.begin_open(web::RULE).await;
        let browser = match page.browser {
            Some(browser) => Some(browser),
            None => opener.default_browser().await,
        };
        let label = copy::web_label(host, browser);
        let out = if !self.checkpoint().await {
            StepOutcome::Cancelled
        } else if self.cfg.dry_run {
            StepOutcome::WouldDo {
                action: ActionKind::Open,
                label,
                n: 0,
            }
        } else if !self
            .preview_launch(&label, || copy::web_label("a page", browser))
            .await
        {
            StepOutcome::Cancelled
        } else {
            let span = self
                .ctx
                .tracer
                .start(names::DRIVER_ACTION)
                .utterance(self.utterance)
                .agent(self.name());
            let opened = opener.open(&page.url, page.browser, self.open_mode).await;
            span.attr("action", json!("open"))
                .attr("ok", json!(opened.is_ok()))
                .end();
            match opened {
                Ok(()) => {
                    // The caret is somewhere else now: an edit no longer means the last words.
                    self.remember_open(&page, browser);
                    *lock(&self.shared.dictated) = None;
                    StepOutcome::Done {
                        action: ActionKind::Open,
                        label,
                        n: 0,
                        changed: true,
                    }
                }
                Err(_) => StepOutcome::Failed(copy::web_failed(page.browser)),
            }
        };
        self.end_open(line, out);
        true
    }

    /// A named file owns its turn, including a miss. Falling through on a
    /// miss would offer an unrelated foreground window to the picker.
    async fn open_file(&self) -> bool {
        let plan = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return true,
            plan = self.shared.file_to_open(&self.text, &self.cfg) => plan,
        };
        let Some(plan) = plan else { return false };
        self.present_file_plan(plan, false).await
    }

    async fn present_file_plan(&self, plan: FilePlan, folder_reply: bool) -> bool {
        // In always-listening mode a miss authorizes no action. Don't send
        // an overheard filename or the open windows to the address gate.
        if self.gated && !matches!(plan, FilePlan::Open { .. }) {
            self.ui.send(CoreMsg::Bar(rest_bar(&self.cfg)));
            return true;
        }
        // Overheard words are not a request.
        if self.gated && !self.for_me().await {
            return true;
        }
        let line = self.begin_open(files::RULE).await;
        let (selection, name, app, folder) = match plan {
            FilePlan::Open {
                selection,
                name,
                app,
                folder,
            } => (selection, name, app, folder),
            FilePlan::FolderQuestion(file) => {
                self.ask_file_folder(line, file);
                return true;
            }
            FilePlan::Waiting(text) | FilePlan::Blocked(text) => {
                let out = if matches!(plan, FilePlan::Blocked(_)) {
                    StepOutcome::Blocked(text.into())
                } else {
                    StepOutcome::Waiting(text.into())
                };
                self.show_unresolved(&out);
                self.end_open(line, out);
                return true;
            }
        };
        let opener = self
            .shared
            .opener
            .as_ref()
            .expect("checked in file_to_open");
        let label = copy::file_label(&name, app.as_deref());
        let what = if folder.is_some() {
            "a folder"
        } else {
            "a file"
        };
        let mode = folder
            .as_ref()
            .map_or(self.open_mode, |f| f.mode(self.open_mode));
        let files = self
            .shared
            .files
            .as_deref()
            .expect("checked in file_to_open");
        let out = if !self.checkpoint().await {
            StepOutcome::Cancelled
        } else if self.cfg.dry_run {
            StepOutcome::WouldDo {
                action: ActionKind::Open,
                label,
                n: 0,
            }
        } else if !self
            .preview_launch(&label, || copy::file_label(what, app.as_deref()))
            .await
        {
            StepOutcome::Cancelled
        } else {
            let mut reuse = None;
            if let Some(target) = &folder {
                let ready = tokio::select! {
                    biased;
                    () = self.cancel().cancelled() => Err(()),
                    ready = target.ready(files, self.ctx.driver.as_ref()) => ready,
                };
                let mut verified = ready.is_ok();
                if let Ok(Some(win)) = ready {
                    verified = matches!(
                        self.shared
                            .agents
                            .acquire(self.name(), win.win, self.cancel(), |_| {})
                            .await,
                        Leased::Yes
                    ) && target
                        .confirmed(
                            files,
                            self.ctx.driver.as_ref(),
                            OpenMode::Background,
                            Some(&win),
                        )
                        .await;
                    reuse = Some(win);
                }
                if !verified || self.cancel().is_cancelled() || self.ctx.gate.is_paused() {
                    let out = if self.cancel().is_cancelled() || self.ctx.gate.is_paused() {
                        StepOutcome::Cancelled
                    } else {
                        StepOutcome::Failed("I couldn't verify a unique folder in Finder.".into())
                    };
                    self.end_open(line, out);
                    return true;
                }
            } else {
                let ready = tokio::select! {
                    biased;
                    () = self.cancel().cancelled() => false,
                    ready = selection.ready() => ready,
                };
                let cancelled = self.cancel().is_cancelled()
                    || self.ctx.gate.is_paused()
                    || (folder_reply && !self.file_reply_current());
                if !ready || cancelled {
                    let out = if cancelled {
                        StepOutcome::Cancelled
                    } else {
                        StepOutcome::Waiting(files::FILE_CHANGED.into())
                    };
                    self.show_unresolved(&out);
                    self.end_open(line, out);
                    return true;
                }
            }
            let span = self
                .ctx
                .tracer
                .start(names::DRIVER_ACTION)
                .utterance(self.utterance)
                .agent(self.name());
            let opened = match &reuse {
                Some(win) if mode == OpenMode::Visible && !win.focused => {
                    opener.show_window(win).await
                }
                Some(_) => Ok(()),
                None => {
                    opener
                        .open_file(&selection.path, app.as_deref(), mode)
                        .await
                }
            };
            span.attr("action", json!("open"))
                .attr("ok", json!(opened.is_ok()))
                .end();
            match opened {
                Ok(()) => {
                    // The caret is somewhere else now: an edit no longer means the last words.
                    *lock(&self.shared.dictated) = None;
                    if let Some(target) = &folder {
                        let verified = tokio::select! {
                            biased;
                            () = self.cancel().cancelled() => false,
                            result = target.confirmed(files, self.ctx.driver.as_ref(), mode, reuse.as_ref()) => result,
                        };
                        if !verified {
                            let out = if self.cancel().is_cancelled() {
                                StepOutcome::Cancelled
                            } else {
                                StepOutcome::Failed(
                                    "Finder didn't confirm the folder opened.".into(),
                                )
                            };
                            self.end_open(line, out);
                            return true;
                        }
                    }
                    StepOutcome::Done {
                        action: ActionKind::Open,
                        label,
                        n: 0,
                        changed: true,
                    }
                }
                Err(_) => StepOutcome::Failed(copy::file_failed(if self.task.is_some() {
                    if folder.is_some() {
                        "the folder"
                    } else {
                        "the file"
                    }
                } else {
                    &name
                })),
            }
        };
        self.end_open(line, out);
        true
    }

    /// What a rule that opens something does before it: the request is the rule's from here,
    /// traced under `rule`, on a panel line and the bar.
    async fn begin_open(&self, rule: &str) -> LineRef {
        lock(&self.shared.fired).remove(&self.utterance);
        self.ctx.undo.lock().await.begin_task();
        lock(&self.shared.last_agents).clear();
        self.ctx.tracer.mark(
            names::DECIDE_RULE,
            Some(self.utterance),
            Some(self.name()),
            json!({"rule": rule}),
        );
        let text = match rule {
            files::RULE => "Checking the file",
            web::RULE => "Checking the browser",
            _ => "Checking the destination",
        };
        self.shared.push_line(self.name(), text, StepStatus::Active)
    }

    /// A tagged automation may contain a sensitive file or host. Keep the
    /// destination on the user's own interactive turn only.
    async fn preview_launch(&self, label: &str, background: impl FnOnce() -> String) -> bool {
        if self.task.is_some() {
            step::preview_open(&self.ctx, self.utterance, &background()).await
        } else {
            step::preview_open(&self.ctx, self.utterance, label).await
        }
    }

    /// How an opening came out: its line, its outcome and the request's end.
    fn end_open(&self, line: LineRef, out: StepOutcome) {
        let (status, text) = match &out {
            StepOutcome::Done { action, label, .. }
            | StepOutcome::WouldDo { action, label, .. } => {
                (StepStatus::Done, Some(copy::step_text(*action, label)))
            }
            StepOutcome::Answered { text } => (StepStatus::Done, Some(text.clone())),
            StepOutcome::Question(_) => (StepStatus::Question, None),
            _ => (StepStatus::Failed, None),
        };
        self.shared.set_line(&line, status, text, None);
        self.shared
            .push_outcome(self.task.as_deref(), &self.text, &out);
        self.finish(Some(&out));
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
    /// Whether one of Wingsuit's own file tools takes the request ([`file_tools`]).
    files: bool,
}

#[async_trait::async_trait]
impl drive::DriveHost for PanelHost<'_> {
    fn manages_leases(&self) -> bool {
        true
    }

    fn file_tools(&self) -> bool {
        self.files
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
        if acquired {
            self.turn.reveal_app(&win.app_name, Some(win)).await;
        }
        acquired
    }

    /// The web rule's own launch: the same opener, preview, window match and address check,
    /// always in the background, looking for no link.
    async fn go(&self, page: &web::WebRequest) -> Result<(WindowInfo, String), StepOutcome> {
        let turn = self.turn;
        // `Err(None)` is a cancel; a driver error is a page that could not be checked.
        let windows = list_windows(&turn.shared, turn.cancel())
            .await
            .map_err(|err| {
                err.map_or(StepOutcome::Cancelled, |_| {
                    StepOutcome::Failed(copy::web_failed(page.browser))
                })
            })?;
        turn.launch_page(page, &windows, None, false, None, OpenMode::Background)
            .await?
            .ok_or_else(|| StepOutcome::Failed(copy::web_failed(page.browser)))
    }

    async fn ask_pointer(&self, win: &WindowInfo) -> bool {
        let shared = &self.turn.shared;
        // One ask at a time. An agent that asked while another's ask about the same window was
        // up takes that answer: the person is never asked twice for one window at once.
        let _asking = shared.mouse_ask.lock().await;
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
        let yes = matches!(
            self.turn
                .ask_to_lend(&copy::borrow_pointer(&win.app_name))
                .await,
            Lending::Yes
        );
        // A Stop while it was up is a no that clears every lend: nothing to remember.
        if !self.turn.cancel().is_cancelled() {
            lock(&shared.mouse).answer(win.win, yes, tokio::time::Instant::now());
        }
        yes
    }

    fn pointer_lent(&self, win: &WindowInfo) -> bool {
        lock(&self.turn.shared.mouse).lent(win.win, tokio::time::Instant::now())
    }

    async fn click_in_front(
        &self,
        session: &str,
        win: wingsuit_proto::screen::WindowRef,
        x: f64,
        y: f64,
    ) -> Option<Result<wingsuit_hands::driver::ActionOutcome, String>> {
        let driver = self.turn.shared.driver.clone();
        let click = driver.click_point(session, win, x, y);
        match self.turn.in_front(copy::DRIVE_POINTER, click).await? {
            Ok(Ok(done)) => Some(Ok(done)),
            Ok(Err(e)) => Some(Err(e.to_string())),
            Err(why) => Some(Err(why)),
        }
    }

    async fn keys_in_front(
        &self,
        session: &str,
        win: wingsuit_proto::screen::WindowRef,
        keys: &[String],
    ) -> Option<Result<wingsuit_hands::driver::ActionOutcome, String>> {
        let driver = self.turn.shared.driver.clone();
        let cancel = self.turn.cancel();
        let typed = async move {
            let mut done = Err("no keys to press".to_string());
            for key in keys {
                if cancel.is_cancelled() {
                    return Err("stopped".to_string());
                }
                match driver.press_keys(session, win, key).await {
                    Ok(out) => done = Ok(out),
                    Err(e) => return Err(e.to_string()),
                }
            }
            done
        };
        match self.turn.in_front(copy::DRIVE_KEYS, typed).await? {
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

/// The task loop's goal for a step it took over: its words, with the words it was to type
/// said exactly.
fn handoff_goal(spec: &TaskSpec) -> String {
    match spec.dictation.as_deref() {
        Some(words) if words.trim() != spec.text.trim() => {
            format!("{} (type exactly: \"{words}\")", spec.text)
        }
        _ => spec.text.clone(),
    }
}

/// "open Calculator then open Mail": the fast path already opens each one. No planner.
fn launch_only(task: &TaskSpec) -> bool {
    let word = task
        .text
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_ascii_lowercase();
    matches!(word.as_str(), "open" | "launch" | "switch")
}

/// The rules already gave each task a real open app, and those apps are not all the same.
/// An obvious "reply in Mail, then update Numbers" needs no planner question.
fn rules_cover(tasks: &[TaskSpec], windows: &[WindowInfo], max_agents: usize) -> bool {
    if tasks.len() < 2
        || tasks.iter().any(|t| {
            t.dictation
                .as_deref()
                .is_some_and(|d| d.trim() == t.text.trim())
        })
    {
        return false;
    }
    let groups = agents::assign(tasks.to_vec(), windows, max_agents);
    groups.len() >= 2
        && groups.iter().all(|(_, group)| {
            group.iter().all(|task| {
                task.app_hint.as_deref().is_some_and(|hint| {
                    hint.split_whitespace().count() == 1
                        && agents::named_app(windows, hint).is_some()
                })
            })
        })
}

/// Apps a share may be told about: on screen, not a prompt, and not on the blackout list.
fn open_apps(windows: &[WindowInfo], cfg: &PilotConfig) -> Vec<String> {
    let blackout = cfg.blackout_list();
    let mut names = Vec::new();
    for w in windows {
        if w.on_screen
            && !w.app_name.is_empty()
            && blackout.allows(&w.bundle_id)
            && sysprompt::usable(w)
            && !names
                .iter()
                .any(|n: &String| n.eq_ignore_ascii_case(&w.app_name))
        {
            names.push(w.app_name.clone());
        }
    }
    names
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

/// Why the loop may not start: the focused window is on the blackout list or a private browsing
/// window, and the request names no app with a window the loop may use. The loop never starts
/// somewhere the user did not point. A macOS prompt in front is not a refusal: the loop starts
/// in the frontmost window it may use ([`start_window`]) and never reads the prompt.
fn blackout_focus(windows: &[WindowInfo], tasks: &[TaskSpec], cfg: &PilotConfig) -> Option<String> {
    let blackout = cfg.blackout_list();
    let focused = windows.iter().find(|w| w.on_screen && w.focused)?;
    // "This" means the window in front. When that one is off limits, another
    // window is never a silent substitute.
    let refusal = if !blackout.allows(&focused.bundle_id) {
        copy::blackout(&focused.app_name)
    } else if web::private_browser_window(focused) {
        copy::PRIVATE_WINDOW.to_string()
    } else {
        return None;
    };
    let named = tasks.iter().any(|t| {
        t.app_hint
            .as_deref()
            .and_then(|hint| agents::named_app(windows, hint))
            .and_then(|app| front_window(windows, &app))
            .is_some_and(|w| w.on_screen && blackout.allows(&w.bundle_id))
    });
    (!named).then_some(refusal)
}

/// Where the task loop starts: the window of an app the request names, else the focused
/// window, else the first one on screen. Never an app on the blackout list, and never another
/// window when an off-limits window has focus and no app is named ([`blackout_focus`]).
fn start_window(
    windows: &[WindowInfo],
    tasks: &[TaskSpec],
    cfg: &PilotConfig,
) -> Option<WindowInfo> {
    if blackout_focus(windows, tasks, cfg).is_some() {
        return None;
    }
    let blackout = cfg.blackout_list();
    let usable =
        |w: &&WindowInfo| w.on_screen && blackout.allows(&w.bundle_id) && sysprompt::usable(w);
    let named = tasks.iter().find_map(|t| meant_app(windows, t));
    let in_app = |w: &&WindowInfo| {
        usable(w)
            && named
                .as_ref()
                .is_none_or(|app| w.app_name.eq_ignore_ascii_case(app))
    };
    // A short reference like “the packing doc” can mean packing-list.txt.
    // Never guess between two such files or fall back to the unrelated front app.
    // A document named in an app the words name too ("the bot-chat document in TextEdit") is
    // where the work starts, whichever app the work goes on to.
    let mut files = windows
        .iter()
        .filter(|w| {
            in_app(w)
                || (usable(w)
                    && tasks
                        .iter()
                        .any(|task| step::mentions_app(&w.app_name, &task.text)))
        })
        .filter(|w| {
            tasks
                .iter()
                .any(|task| names_document(&w.title, &task.text))
        });
    if let Some(first) = files.next() {
        return files.next().is_none().then(|| first.clone());
    }
    if let Some(app) = named {
        return front_window(windows, &app).filter(usable).cloned();
    }
    tasks
        .iter()
        .find_map(|t| titled_window(windows.iter().filter(usable), &t.text))
        .or_else(|| windows.iter().filter(usable).find(|w| w.focused))
        .or_else(|| windows.iter().find(usable))
        .cloned()
}

/// Only a filename with an explicit matching kind of document qualifies. A
/// passing mention of a word in a window title is not a request to work there.
fn names_document(title: &str, text: &str) -> bool {
    use wingsuit_eyes::text::words as tokens;
    let Some((stem, ext)) = title.split(" — ").next().unwrap_or(title).rsplit_once('.') else {
        return false;
    };
    let kinds: &[&str] = match ext.to_ascii_lowercase().as_str() {
        "txt" | "rtf" | "md" | "doc" | "docx" | "pages" | "pdf" => {
            &["doc", "document", "note", "list", "file"]
        }
        "png" | "jpg" | "jpeg" | "heic" | "tif" | "tiff" => {
            &["picture", "pic", "photo", "image", "file"]
        }
        _ => return false,
    };
    let title = tokens(stem);
    let said = tokens(text);
    said.iter().enumerate().any(|(i, word)| {
        kinds.contains(&word.as_str())
            && (1..=i.min(title.len())).any(|n| {
                title[..n] == said[i - n..i]
                    && title[..n].iter().map(String::len).sum::<usize>() >= TITLE_MIN_CHARS
            })
    })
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
    notice: Option<GroupNotice>,
}

impl AgentEnd {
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
                                && a.win == Some(ask.win.win)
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
            // Words typed into a password field are in the request's text: never stored.
            allowed: cfg.blackout_list().allows(&win.bundle_id) && !stepped.secret,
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
        secret: plan::Secret::None,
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
    windows_for(shared, cancel, None).await
}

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

/// The apps of a plan's steps that ended at a question (ruling 5): the app of the window each
/// one ran in, which need not be the app in front (agents work in background windows). A later
/// step that names another app does not depend on them, so the plan goes on with it; a step in
/// one of their apps, a step that names no app, or words to type may need what they would have
/// done, and does not run. The planner's dependency information is the app each task runs in
/// (`agents::assign`): a step that asked with no app to go by ends the plan, as before.
#[derive(Default)]
struct Held {
    apps: Vec<String>,
}

impl Held {
    /// After a step: whether the plan goes on. Done, would-do and Stuck go on (Stuck always
    /// did); a question goes on only when its app is known.
    /// `ran_in` is the app of the window the step ran in, when it found one.
    fn after(
        &mut self,
        out: &StepOutcome,
        spec: &TaskSpec,
        windows: &[WindowInfo],
        ran_in: Option<&str>,
    ) -> bool {
        match out {
            StepOutcome::Done { .. }
            | StepOutcome::WouldDo { .. }
            | StepOutcome::Stuck { .. }
            | StepOutcome::Answered { .. } => true,
            StepOutcome::Asked { .. } | StepOutcome::Question(_) => match ran_in
                .map(|app| app.trim().to_lowercase())
                .filter(|app| !app.is_empty())
                .or_else(|| task_app(spec, windows))
            {
                Some(app) => {
                    self.apps.push(app);
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// Whether a step (`None`: words to type, or an edit) may depend on a held one. A step that
    /// names no app may: the app in front says nothing about where the plan was working.
    fn blocks(&self, spec: Option<&TaskSpec>, windows: &[WindowInfo]) -> bool {
        if self.apps.is_empty() {
            return false;
        }
        let Some(spec) =
            spec.filter(|s| s.app_hint.as_deref().is_some_and(|h| !h.trim().is_empty()))
        else {
            return true;
        };
        task_app(spec, windows).is_none_or(|app| self.apps.contains(&app))
    }
}

/// The app a task runs in, lowercased: the running app its hint names (else the hint), else the
/// focused app, as `agents::assign` groups it. `None` when there is neither.
fn task_app(spec: &TaskSpec, windows: &[WindowInfo]) -> Option<String> {
    let app = match spec.app_hint.as_deref().map(str::trim) {
        Some(hint) if !hint.is_empty() => {
            agents::named_app(windows, hint).unwrap_or_else(|| hint.to_string())
        }
        _ => windows
            .iter()
            .find(|w| w.on_screen && w.focused)
            .map(|w| w.app_name.clone())?,
    };
    let app = app.trim().to_lowercase();
    (!app.is_empty()).then_some(app)
}

/// Where a task runs.
enum Where {
    Win(WindowInfo),
    /// The app an earlier step opened has no window yet: wait for one.
    Opened(OpenedApp),
    /// A named app is running but has no window on screen: never the focused one instead.
    NoWindow(String),
    /// A named app is not running at all: never another app's window instead.
    NotOpen(String),
    /// No window fits.
    Nowhere,
}

/// The app a task's hint names that is not running at all: no window of it is listed, and the
/// driver's app list has it. Such a step never runs in another app's window. `None` for "open
/// X" (it needs no window), for the app an earlier step of this request opened (its window may
/// still be coming), for a hint that names no app ("in the toolbar", "in the name box"), and
/// when the app list cannot be read.
async fn not_open(
    shared: &Shared,
    windows: &[WindowInfo],
    spec: &TaskSpec,
    context_app: Option<&OpenedApp>,
) -> Option<String> {
    let hint = spec.app_hint.as_deref().filter(|h| !h.trim().is_empty())?;
    if opens_the_app(&spec.text, hint) || agents::named_app(windows, hint).is_some() {
        return None;
    }
    if context_app.is_some_and(|c| step::names_an_app(std::slice::from_ref(&c.app), hint)) {
        return None;
    }
    let apps = shared.driver.list_apps().await.ok()?;
    apps.into_iter()
        .find(|app| step::names_an_app(std::slice::from_ref(app), hint))
}

/// The app a step's words name when it is not `win`'s: the app its hint names, else the one
/// its words name anywhere ([`step::app_named_in`]), among the driver's apps (running or not,
/// with a window open or none). `None` when they name no app or `win`'s own, for "open X" (it
/// needs no window of X), and when the app list cannot be read.
async fn named_elsewhere(shared: &Shared, spec: &TaskSpec, win: &WindowInfo) -> Option<String> {
    let apps = shared.driver.list_apps().await.ok()?;
    let named = spec
        .app_hint
        .as_deref()
        .and_then(|hint| {
            apps.iter()
                .find(|app| step::names_an_app(std::slice::from_ref(app), hint))
                .cloned()
        })
        .or_else(|| step::app_named_in(&apps, &crate::text::unfilled(&spec.text)))?;
    (!named.eq_ignore_ascii_case(&win.app_name) && !opens_the_app(&spec.text, &named))
        .then_some(named)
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
    let usable = |w: &&WindowInfo| allowed(w) && sysprompt::usable(w);
    if let Some(app) = meant_app(windows, spec) {
        if sysprompt::PROMPT_APPS
            .iter()
            .any(|a| a.eq_ignore_ascii_case(&app))
        {
            // A macOS prompt is the user's: never the window, even named outright.
            return Where::Nowhere;
        }
        match front_window(windows, &app) {
            Some(w) => return Where::Win(w.clone()),
            None if spec
                .app_hint
                .as_deref()
                .is_some_and(|hint| opens_the_app(&spec.text, hint)) => {}
            None => {
                return match context_app.filter(|c| c.is_named(&app)) {
                    Some(c) => Where::Opened(c.clone()),
                    None => Where::NoWindow(app),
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
        && let Some(w) = windows.iter().filter(usable).find(|w| w.title == *title)
    {
        return Where::Win(w.clone());
    }
    if let Some(w) = titled_window(windows.iter().filter(usable), &spec.text) {
        return Where::Win(w.clone());
    }
    front_usable(windows, cfg).map_or(Where::Nowhere, Where::Win)
}

/// Where work with no app named goes: the focused window when it is a usable one; when the
/// focused window is a macOS prompt, Wingsuit's own, the system's chrome (or no window is
/// focused), the frontmost usable window. A focused blackout window stands: it is never
/// passed over for one behind it.
fn front_usable(windows: &[WindowInfo], cfg: &PilotConfig) -> Option<WindowInfo> {
    let blackout = cfg.blackout_list();
    let allowed = |w: &&WindowInfo| w.on_screen && blackout.allows(&w.bundle_id);
    match windows.iter().find(|w| w.on_screen && w.focused) {
        Some(f) if !blackout.allows(&f.bundle_id) => None,
        Some(f) if sysprompt::usable(f) => Some(f.clone()),
        _ => windows
            .iter()
            .filter(allowed)
            .find(|w| sysprompt::usable(w))
            .cloned(),
    }
}

/// The running app a task means: the app its hint names, else the one running app with a
/// usable on-screen window that its words name anywhere ([`step::app_named_in`]: "spotify's
/// kinda loud"). Not for "open …" words whose object names no app as a whole: "open the
/// attachment preview" stays in the window.
fn meant_app(windows: &[WindowInfo], spec: &TaskSpec) -> Option<String> {
    if let Some(app) = spec
        .app_hint
        .as_deref()
        .and_then(|hint| agents::named_app(windows, hint))
    {
        return Some(app);
    }
    let said = crate::text::unfilled(&spec.text);
    let w = words(&said);
    if ["open ", "launch ", "switch to "]
        .iter()
        .any(|verb| w.starts_with(verb))
        && spec.app_hint.is_none()
    {
        return None;
    }
    let mut apps: Vec<String> = Vec::new();
    for w in windows.iter().filter(|w| sysprompt::usable(w)) {
        if !apps.contains(&w.app_name) {
            apps.push(w.app_name.clone());
        }
    }
    step::app_named_in(&apps, &said)
}

/// The one window whose document title the words name: the title before " — " (an app's
/// "Edited" or its name), without a file extension, every word of it said in order ("the
/// shopping list i've got up" names `shopping-list.txt`). Two windows that match are no
/// match.
fn titled_window<'a>(
    windows: impl Iterator<Item = &'a WindowInfo>,
    said: &str,
) -> Option<&'a WindowInfo> {
    let said = wingsuit_eyes::text::words(said);
    let mut found = windows.filter(|w| open_window::titled(&w.title, &said));
    let first = found.next()?;
    found.next().is_none().then_some(first)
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

/// "open X", "launch X" or "switch to X" where X is the app `hint` names: it needs no window of
/// X. "open the File menu in Numbers" is not: it acts inside a window of Numbers.
fn opens_the_app(text: &str, hint: &str) -> bool {
    // Match plan::app_hint and step::app_words. Otherwise "open up X for me"
    // looks like a task inside X and not_open prepends a second launch.
    let w = words(&crate::text::unfilled(text));
    ["open ", "launch ", "switch to "]
        .iter()
        .find_map(|verb| w.strip_prefix(verb))
        .is_some_and(|object| {
            step::names_an_app(&[hint.to_string()], object)
                || step::names_an_app(&[object.to_string()], hint)
        })
}

/// The windows to read running apps from, only when `text` holds a reason that could join a
/// command (`spans::segment_in`): most words need no window list to be split.
async fn reason_apps(
    shared: &Shared,
    cancel: &CancellationToken,
    text: &str,
) -> Option<Vec<WindowInfo>> {
    if segment_in(text, |_| true) == segment(text) {
        return None;
    }
    list_windows(shared, cancel).await.ok()
}

/// Whether the words name an app that has a window, on screen or not
/// ([`step::app_named_in`]).
fn names_running_app(windows: &[WindowInfo], words: &str) -> bool {
    let mut apps: Vec<String> = Vec::new();
    for w in windows {
        if !apps.contains(&w.app_name) {
            apps.push(w.app_name.clone());
        }
    }
    step::app_named_in(&apps, &crate::text::unfilled(words)).is_some()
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

/// Work the rules finish without matching words to the screen: text the person
/// spelled out to type, a short key shortcut, or an edit of the last dictation.
fn rules_finish(work: &Work) -> bool {
    match work {
        Work::Task(t) | Work::TaskIn(t, _) => {
            t.dictation
                .as_deref()
                .is_some_and(|d| d.trim() != t.text.trim())
                || (plan::shortcut_for(&t.text).is_some() && t.text.split_whitespace().count() <= 3)
        }
        Work::Edit(_) | Work::Dictate { .. } => true,
    }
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
        secret: plan::Secret::None,
    })
}

fn names_source(text: &str) -> bool {
    files::explicit(text).is_some()
        || files::follow_up(text).is_some()
        || files::folder_request(text).is_some()
        || !crate::sources::references(text).is_empty()
        || crate::sources::unresolved_reference(text).is_some()
        || crate::sources::handoff::parse(text).is_some()
}

/// A pronoun, retry or question fragment after a failed file lookup does
/// not give us permission to read or operate the newly focused application.
fn follows_missing_source(text: &str) -> bool {
    if names_source(text) {
        return false;
    }
    let words = words(&crate::text::unfilled(text));
    if drive::requested_app(text).is_some_and(|name| {
        !matches!(
            name.as_str(),
            "it" | "that" | "there" | "that one" | "it again" | "the file" | "the document"
        )
    }) {
        return false;
    }
    let mut tokens = words.split_whitespace();
    let first = tokens.next().unwrap_or_default();
    let explicit_focus = words.split_whitespace().any(|word| {
        matches!(
            word,
            "screen" | "foreground" | "selected" | "focused" | "selection"
        )
    });
    matches!(
        first,
        "and" | "then" | "also" | "retry" | "again" | "summarize" | "summarise"
    ) || words == "try again"
        || (!explicit_focus
            && (crate::sources::read_only(text) || matches!(first, "give" | "show")))
        || tokens.any(|word| {
            matches!(
                word,
                "it" | "its" | "that" | "them" | "there" | "those" | "again"
            )
        })
}

/// The first command span's text, without a dangling connector.
/// `None` when it says a value for a password field: nothing of it fires mid-sentence, and the
/// turn end plans it.
fn first_command(text: &str) -> Option<String> {
    // File content never belongs to a foreground probe. Returning no key
    // also retires a probe from a shorter, earlier partial.
    if crate::sources::new_document::parse(text).is_some() || names_source(text) {
        return None;
    }
    // Keep a leading destination ("In TextEdit, …") on the probe too.
    if step::scroll::parse(text).is_some() && !plan::names_secret(text) {
        return Some(text.to_owned());
    }
    let span = segment(text)
        .into_iter()
        .find(|s| s.label == SpanLabel::Command)?;
    match plan::split(std::slice::from_ref(&span)).into_iter().next() {
        Some(t) if t.secret != Secret::None => None,
        Some(t) => Some(t.text),
        None => Some(span.text),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Re-review N1: the user's hand pauses an agent just before its ask to borrow the screen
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
            focused,
        }
    }

    fn spec(text: &str, app: Option<&str>) -> TaskSpec {
        TaskSpec {
            text: text.into(),
            dictation: None,
            app_hint: app.map(str::to_string),
            secret: plan::Secret::None,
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
                question: question.into(),
                win: window(name, id, false),
                asked_at: 0,
                until: Instant::now() + DRIVE_ASK_TTL,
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
                reply.win.win.window_id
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

    fn task_of(text: &str) -> TaskSpec {
        as_command(text)
    }

    fn landed(place: Where) -> Option<String> {
        match place {
            Where::Win(w) => Some(w.app_name),
            _ => None,
        }
    }

    /// Every row the teammate suite hit "Which window?" on, with the alert in front.
    #[test]
    fn teammate_wordings_reach_the_right_window_past_a_system_alert() {
        let cfg = PilotConfig::default();
        for focused in [true, false] {
            let windows = desk(focused);
            for (said, want) in [
                ("open up the calculator for me real quick", "Calculator"),
                ("spotify's kinda loud, knock it down a notch", "Spotify"),
                ("flip shuffle on spotify will ya", "Spotify"),
                (
                    "uhh open that blue-swatch pic from the tests folder in preview",
                    "Preview",
                ),
                (
                    "remind me what's on the shopping list i've got up",
                    "TextEdit",
                ),
                // No app, no document: the frontmost normal window, never the alert.
                ("is this thing in light mode or dark mode rn", "Spotify"),
            ] {
                let spec = task_of(said);
                assert_eq!(
                    landed(target_window(&windows, &spec, None, None, &cfg)).as_deref(),
                    Some(want),
                    "{said} (alert focused: {focused})"
                );
                let start = start_window(&windows, std::slice::from_ref(&spec), &cfg);
                assert_eq!(
                    start.map(|w| w.app_name).as_deref(),
                    Some(want),
                    "loop start: {said} (alert focused: {focused})"
                );
            }
        }
    }

    #[test]
    fn a_named_document_behind_the_user_wins_only_when_unique() {
        let cfg = PilotConfig::default();
        let mut windows = vec![
            titled("Notes", 1, "Today", true),
            titled("TextEdit", 2, "packing-list.txt", false),
            titled("Preview", 3, "panorama.png", false),
        ];
        let pick = |windows: &[WindowInfo], text: &str| {
            let tasks = plan::split(&segment(text));
            start_window(windows, &tasks, &cfg).map(|w| w.win.window_id)
        };
        let goal = "in that packing doc swap july for june and save it";
        assert_eq!(pick(&windows, goal), Some(2));
        assert_eq!(
            pick(&windows, "what did we budget? it's in the packing document"),
            Some(2)
        );
        assert_eq!(
            pick(
                &windows,
                "that panorama picture is sideways, turn it upright and save"
            ),
            Some(3)
        );
        assert_eq!(
            pick(&windows, "tell me about packing for the trip"),
            Some(1)
        );
        assert_eq!(pick(&windows, "look at the picture in Notes"), Some(1));
        windows.push(titled("TextEdit", 4, "packing-schedule.txt", false));
        assert_eq!(
            pick(&windows, goal),
            None,
            "ask instead of editing the front window"
        );
        windows[3].on_screen = false;
        assert_eq!(pick(&windows, goal), Some(2));
    }

    /// A goal that names a document and its app, and then another app for the work that
    /// follows, starts in the document. Live 2026-12-19: "in the bot-chat document in TextEdit,
    /// open each link the bot sent in Safari and tell me the title of each page" started in
    /// Safari's front tab, an unrelated page, and the agent answered with that page's title.
    #[test]
    fn a_named_document_in_its_named_app_wins_over_the_app_the_work_goes_to() {
        let cfg = PilotConfig::default();
        let windows = vec![
            titled("Safari", 1, "Sign in", true),
            titled("TextEdit", 2, "bot-chat.txt", false),
        ];
        let said = "in the bot-chat document in TextEdit, open each link the bot sent in Safari and tell me the title of each page";
        let tasks = plan::split(&segment(said));
        assert_eq!(
            start_window(&windows, &tasks, &cfg).map(|w| w.win.window_id),
            Some(2)
        );
        // The agent's goal, whole (`agent_goal`): the app it means, then its window.
        let mut whole = TaskSpec {
            text: said.into(),
            dictation: None,
            app_hint: None,
            secret: plan::Secret::None,
        };
        whole.app_hint = meant_app(&windows, &whole);
        assert_eq!(
            start_window(&windows, std::slice::from_ref(&whole), &cfg).map(|w| w.win.window_id),
            Some(2)
        );
        // Its app unnamed, a document in another app than the one named is not the start.
        let said = "open the bot-chat doc links in Safari";
        let tasks = plan::split(&segment(said));
        assert_eq!(
            start_window(&windows, &tasks, &cfg).map(|w| w.win.window_id),
            Some(1)
        );
    }

    /// A system prompt, Wingsuit or the Dock alone: nothing to act in, so the step asks.
    #[test]
    fn only_system_windows_is_which_window() {
        let cfg = PilotConfig::default();
        let mut own = titled("Wingsuit", 6, "", false);
        own.bundle_id = sysprompt::OWN_BUNDLE.into();
        let windows = vec![
            titled("UserNotificationCenter", 1, "", true),
            titled("SecurityAgent", 2, "", false),
            titled("Dock", 3, "", false),
            own,
        ];
        let spec = task_of("is this thing in light mode or dark mode rn");
        assert!(matches!(
            target_window(&windows, &spec, None, None, &cfg),
            Where::Nowhere
        ));
        assert_eq!(start_window(&windows, &[spec], &cfg), None);
        // Named outright, a prompt is still never the window.
        let spec = task_of("click allow in UserNotificationCenter");
        assert!(!matches!(
            target_window(&windows, &spec, None, None, &cfg),
            Where::Win(_)
        ));
    }

    /// A document title the words name picks that window only when exactly one matches; a
    /// focused usable window otherwise stands.
    #[test]
    fn a_document_named_by_title_is_the_window_when_only_one_matches() {
        let cfg = PilotConfig::default();
        let mut windows = desk(false);
        windows.push(titled("Notes", 7, "Groceries", true));
        let spec = task_of("remind me what's on the shopping list i've got up");
        assert_eq!(
            landed(target_window(&windows, &spec, None, None, &cfg)).as_deref(),
            Some("TextEdit")
        );
        windows.push(titled("Numbers", 8, "Shopping List — Edited", false));
        assert_eq!(
            landed(target_window(&windows, &spec, None, None, &cfg)).as_deref(),
            Some("Notes"),
            "two windows match: the focused one stands"
        );
    }

    /// The user's focused, usable window still wins over the frontmost-window fallback, and a
    /// focused blackout window still asks.
    #[test]
    fn a_usable_focused_window_still_wins() {
        let cfg = PilotConfig::default();
        let mut windows = desk(false);
        windows.push(titled("Notes", 7, "Groceries", true));
        let spec = task_of("is this thing in light mode or dark mode rn");
        assert_eq!(
            landed(target_window(&windows, &spec, None, None, &cfg)).as_deref(),
            Some("Notes")
        );
    }

    /// Finish-tasks review, Important 3: the user works in Notes while the plan works in Mail.
    /// A skipped question in Mail holds Mail, and a later step with no app of its own may need
    /// it: it never runs, whatever app is in front.
    #[test]
    fn a_step_with_no_app_after_a_skipped_question_does_not_run() {
        let windows = [window("Notes", 1, true), window("Mail", 2, false)];
        let mut held = Held::default();
        let asked = spec("find the invoice from Acme", Some("Mail"));
        let skipped = StepOutcome::Asked { answered: false };
        assert!(held.after(&skipped, &asked, &windows, Some("Mail")));
        let next = spec("reply that it's paid", None);
        assert!(
            held.blocks(Some(&next), &windows),
            "depends on the held step"
        );
        assert!(held.blocks(Some(&spec("flag it", Some("Mail"))), &windows));
        assert!(!held.blocks(Some(&spec("open notes", Some("Notes"))), &windows));
        assert!(held.blocks(None, &windows), "words to type");
    }

    /// The app held is the one the asked step ran in, not the app in front: a step with no hint
    /// that ran in Mail (an app an earlier step opened) holds Mail.
    #[test]
    fn a_skipped_question_holds_the_app_it_ran_in() {
        let windows = [window("Notes", 1, true), window("Mail", 2, false)];
        let mut held = Held::default();
        let skipped = StepOutcome::Asked { answered: false };
        assert!(held.after(
            &skipped,
            &spec("click the thing", None),
            &windows,
            Some("Mail")
        ));
        assert!(held.blocks(Some(&spec("flag it", Some("Mail"))), &windows));
        assert!(!held.blocks(Some(&spec("pin it", Some("Notes"))), &windows));
    }
}
