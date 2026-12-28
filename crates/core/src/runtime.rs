//! The running core: the shell socket, the ears, the decide router, the LLM router, the driver
//! and the pilot, wired together.
//!
//! One loop owns everything that changes: the config and the shell's utterance numbers. It
//! reads what the shell (or a headless source, through [`Runtime::push_shell`]) sends, maps it
//! to pilot events, and answers settings and consent itself. The ears run on their own thread
//! and hand back what they hear, so turn-end inference never holds the loop up.
//!
//! **Privacy.** In local-only mode a non-loopback picker or quick endpoint refuses to start,
//! and the LLM router gets no Anthropic client. The Anthropic client exists only with cloud
//! consent and credentials, and it sits behind a gate that closes the moment consent is
//! withdrawn, so a router built earlier can never reach the cloud afterwards.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinHandle};
use url::Url;
use wingsuit_decide::{
    DecideError, Decider, HttpDecider, Router, SystemOneRequest, SystemOneResponse,
};
use wingsuit_ears::models::{silero_path, smart_turn_path};
use wingsuit_ears::turn::OpeningCue;
use wingsuit_ears::voxtral::VoxtralOpts;
use wingsuit_ears::{
    EarEvent, Ears, Resting, SileroVad, SmartTurn, SttEvent, TurnConfig, TurnModel, Vad,
};
use wingsuit_hands::Driver;
use wingsuit_hands::cua::CuaMcpDriver;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::anthropic::{AnthropicClient, CredentialSource};
use wingsuit_llm::compat::{CompatClient, KeyApi, KeyProvider, key_provider, key_providers};
use wingsuit_llm::credentials::{self, Credential};
use wingsuit_llm::ollama::OllamaClient;
use wingsuit_llm::router::LlmRouter;
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, policy};
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::copy;
use wingsuit_pilot::events::{PilotEvent, TaskTag};
use wingsuit_pilot::files::{Files, MacFiles};
use wingsuit_pilot::pilot::{Pilot, PilotDeps, PilotHandle};
use wingsuit_pilot::skills::SkillStore;
use wingsuit_pilot::status::PilotStatus;
use wingsuit_pilot::step::StepOutcome;
use wingsuit_pilot::ui::UiOut;
use wingsuit_pilot::vision::Ocr;
use wingsuit_pilot::web::{MacOpener, Opener};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::{
    AgentMsg, AgentUpdate, BarKind, BarState, ClaudeState, CloudModel, CloudProvider, CoreMsg,
    DoctorCheckMsg, HotkeyAction, ModelsReport, OllamaModel, ProviderState, ShellMsg,
    TaskOverrides, TaskState, TextBox, UiIntentKind,
};
use wingsuit_proto::screen::Rect;
use wingsuit_trace::{MemorySink, SqliteSink, Tracer, names};

use crate::config::{Config, ConfigError, is_loopback_url};
use crate::convert::{self, cloud_allowed, llm_config, pilot_config};
use crate::link::{Inbound, ShellLink};
use crate::warm::{self, Warmer};
use crate::{doctor, ollama_tags, paths, server};

mod driver_down;
mod stt;

pub use driver_down::{CUA_DID_NOT_START, CUA_MISSING, CUA_WRONG_VERSION};

/// The bar when Silero or Smart Turn can't be loaded. `./install.sh` fetches them.
pub const SPEECH_MODELS_MISSING: &str = "Wingsuit can't hear you: its speech models are missing. Reinstall Wingsuit, or type your request in the panel.";
/// The bar when the user consents to the cloud with neither a provider key nor a Claude sign-in.
pub const SIGN_IN_FIRST: &str = "To use cloud models, connect a provider in Settings › Models.";
/// The bar when the notes about apps could not be deleted.
pub const NOTES_NOT_DELETED: &str =
    "Wingsuit couldn't delete its app notes. Restart Wingsuit and try again.";
/// The bar when a key typed in Settings could not be written.
pub const KEY_NOT_SAVED: &str =
    "I couldn't save that key. Check that Wingsuit's folder is writable.";
/// The Anthropic API origin.
pub const ANTHROPIC_API: &str = "https://api.anthropic.com";
/// The embedded cua-driver daemon's socket, in the core's home.
pub const CUA_SOCKET: &str = "cua.sock";
/// Headless events buffered before [`Runtime::push_shell`] waits.
const PUSH_CAPACITY: usize = 1024;
/// `models.request` answers waiting for the loop. The page keeps only the newest anyway.
const LOOKED_CAPACITY: usize = 8;
/// First-partial bookkeeping keeps this many utterance numbers.
const SEEN_UTTERANCES: usize = 256;
/// How long shutdown waits for the pilot to finish.
const PILOT_STOP: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------- options

/// Which driver acts on the desktop.
pub enum DriverChoice {
    /// cua-driver 0.76.3, embedded (`serve --embedded`), started and stopped by the runtime.
    Cua,
    Fake(Arc<FakeDriver>),
}

/// The rule that opens web pages acts for real only beside the real desktop, never beside a
/// fake driver.
fn web_opener(driver: &DriverChoice) -> Option<Arc<dyn Opener>> {
    match driver {
        DriverChoice::Cua => Some(Arc::new(MacOpener)),
        DriverChoice::Fake(_) => None,
    }
}

/// The agent's file tool reaches the user's folders only beside the real desktop.
fn file_finder(driver: &DriverChoice) -> Option<MacFiles> {
    match driver {
        DriverChoice::Cua => MacFiles::new(),
        DriverChoice::Fake(_) => None,
    }
}

/// Where spans go.
pub enum TraceChoice {
    /// `<home>/traces.db`.
    Sqlite,
    Memory(Arc<MemorySink>),
}

/// How audio becomes turn events.
pub enum EarsChoice {
    /// Silero VAD and Smart Turn from the models cache. When they are missing, a final
    /// transcript stands in for the turn end and the bar says so.
    Models,
    Scripted(Box<dyn Vad>, Box<dyn TurnModel>),
    /// No ears: audio is ignored and a final transcript stands in for the turn end.
    Off,
}

/// Where Anthropic credentials come from.
#[derive(Debug, Clone)]
pub enum CredentialChoice {
    /// `credentials::resolve()`: `ANTHROPIC_API_KEY`, else the `ant` CLI's login.
    Resolve,
    /// Only these environment variables, and never `ant` (tests).
    Env(HashMap<String, String>),
    /// Like `Env`, and counts the full lookups (tests).
    Counting(HashMap<String, String>, Arc<AtomicUsize>),
    /// Like `Env`, but the test can change the variables while the core runs (a sign-in that
    /// happens after launch).
    Shared(Arc<std::sync::Mutex<HashMap<String, String>>>),
    /// Like `Shared`, and each full lookup first waits for the gate (tests: an `ant` that takes
    /// its time refreshing a token).
    Gated(
        Arc<std::sync::Mutex<HashMap<String, String>>>,
        Arc<tokio::sync::Mutex<()>>,
    ),
}

impl CredentialChoice {
    /// The credential, if any. `Resolve` may run `ant` for up to 10 s, off the async threads.
    ///
    /// Crate-private on purpose: call it only once the cloud is allowed (consent given and
    /// local-only off). Outside callers use [`CredentialChoice::resolve_if_allowed`].
    pub(crate) async fn resolve(&self) -> Option<Credential> {
        match self {
            CredentialChoice::Resolve => {
                let choice = self.clone();
                tokio::task::spawn_blocking(move || choice.lookup())
                    .await
                    .ok()
                    .flatten()
            }
            CredentialChoice::Gated(_, gate) => {
                let _wait = gate.lock().await;
                self.lookup()
            }
            _ => self.lookup(),
        }
    }

    /// The lookup itself. `Resolve` blocks while `ant` runs.
    fn lookup(&self) -> Option<Credential> {
        match self {
            CredentialChoice::Resolve => {
                // One `ant` at a time: a settings change and a page's question can each look the
                // credentials up, and two token refreshes at once could trip over each other.
                static ANT: Mutex<()> = Mutex::new(());
                let _one = ANT.lock().unwrap_or_else(|e| e.into_inner());
                credentials::resolve()
            }
            CredentialChoice::Env(vars) => {
                credentials::resolve_with(|k| vars.get(k).cloned(), |_, _| None)
            }
            CredentialChoice::Counting(vars, n) => {
                n.fetch_add(1, Ordering::SeqCst);
                credentials::resolve_with(|k| vars.get(k).cloned(), |_, _| None)
            }
            CredentialChoice::Shared(vars) | CredentialChoice::Gated(vars, _) => {
                let vars = vars.lock().unwrap_or_else(|e| e.into_inner()).clone();
                credentials::resolve_with(|k| vars.get(k).cloned(), |_, _| None)
            }
        }
    }

    /// Whether credentials look present, offline: never runs `ant` and never touches the
    /// network, so it is what to ask before the user consents to the cloud.
    pub fn present(&self) -> bool {
        match self {
            CredentialChoice::Resolve => credentials::present_offline(),
            CredentialChoice::Env(vars) | CredentialChoice::Counting(vars, _) => {
                credentials::present_with(|k| vars.get(k).cloned(), |_| false)
            }
            CredentialChoice::Shared(vars) | CredentialChoice::Gated(vars, _) => {
                let vars = vars.lock().unwrap_or_else(|e| e.into_inner()).clone();
                credentials::present_with(|k| vars.get(k).cloned(), |_| false)
            }
        }
    }

    /// An environment variable, as this choice sees the environment: the real one for
    /// `Resolve`, else only the test's variables.
    pub fn var(&self, key: &str) -> Option<String> {
        match self {
            CredentialChoice::Resolve => std::env::var(key).ok(),
            CredentialChoice::Env(vars) | CredentialChoice::Counting(vars, _) => {
                vars.get(key).cloned()
            }
            CredentialChoice::Shared(vars) | CredentialChoice::Gated(vars, _) => vars
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(key)
                .cloned(),
        }
    }

    /// Whether the only credential in sight is an `ant` profile (offline).
    pub fn needs_ant(&self) -> bool {
        match self {
            CredentialChoice::Resolve => credentials::needs_ant_offline(),
            CredentialChoice::Env(vars) | CredentialChoice::Counting(vars, _) => {
                credentials::needs_ant_with(|k| vars.get(k).cloned(), |_| false)
            }
            CredentialChoice::Shared(vars) | CredentialChoice::Gated(vars, _) => {
                let vars = vars.lock().unwrap_or_else(|e| e.into_inner()).clone();
                credentials::needs_ant_with(|k| vars.get(k).cloned(), |_| false)
            }
        }
    }

    /// The full lookup only when the cloud is allowed; otherwise nothing, so nothing can
    /// leave loopback before consent.
    pub async fn resolve_if_allowed(&self, cfg: &Config) -> Option<Credential> {
        // Other providers do not need access to the Claude login.
        if cfg.models.claude_enabled && cloud_allowed(cfg) {
            self.resolve().await
        } else {
            None
        }
    }
}

pub struct RunOpts {
    /// The shell socket. `None` runs headless: input comes only from [`Runtime::push_shell`].
    pub socket: Option<PathBuf>,
    pub driver: DriverChoice,
    /// `(quick, pick)`. `None` builds HTTP deciders from the config.
    pub deciders: Option<(Arc<dyn Decider>, Arc<dyn Decider>)>,
    /// `None` builds the router from the config and the credentials, and rebuilds it when the
    /// model or privacy settings change. `Some` is kept for the whole run and is **not** behind
    /// the cloud gate: the caller owns its privacy (only the bench passes one, with no cloud
    /// client).
    pub llm: Option<Arc<LlmRouter>>,
    /// The clients the config-built router uses in place of the real HTTP ones (tests). The
    /// router is still rebuilt on settings changes, and Anthropic still sits behind the cloud
    /// gate, consent and a credential. Ignored when `llm` is set.
    pub llm_clients: Option<LlmClients>,
    pub trace: TraceChoice,
    pub ears: EarsChoice,
    pub credentials: CredentialChoice,
    /// No shell will ever show this runtime's overlay or take its Stop (`wingsuit mcp` with the
    /// app not running). The pilot then refuses every risky commit.
    pub headless: bool,
    /// How Voxtral runs when `models.stt = "voxtral"` (its final's timing, its watchdog). Tests
    /// widen the wall-clock windows so a loaded machine can't miss them.
    pub voxtral: VoxtralOpts,
}

/// The real thing: the default socket, cua-driver, HTTP deciders, SQLite traces, the ONNX
/// ears and real credentials.
impl Default for RunOpts {
    fn default() -> Self {
        Self {
            socket: Some(paths::socket_path()),
            driver: DriverChoice::Cua,
            deciders: None,
            llm: None,
            llm_clients: None,
            trace: TraceChoice::Sqlite,
            ears: EarsChoice::Models,
            credentials: CredentialChoice::Resolve,
            headless: false,
            voxtral: VoxtralOpts::default(),
        }
    }
}

/// Stand-ins for the real LLM clients (see [`RunOpts::llm_clients`]).
#[derive(Clone)]
pub struct LlmClients {
    pub anthropic: Arc<dyn LlmClient>,
    pub ollama: Arc<dyn LlmClient>,
}

/// What a submitted task did.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskReport {
    /// `(step text, outcome)` for each of the task's own steps, in order.
    pub outcomes: Vec<(String, StepOutcome)>,
    /// False when the wait ran out (or the pilot went away) first.
    pub finished: bool,
}

// ---------------------------------------------------------------- runtime

pub struct Runtime {
    pilot: PilotHandle,
    link: ShellLink,
    push: mpsc::Sender<Pushed>,
    core: JoinHandle<()>,
    /// Resolves when the ears thread has ended; awaited at shutdown before the flush.
    ears_done: Option<oneshot::Receiver<()>>,
    server: Option<JoinHandle<()>>,
    cua: Option<Arc<CuaMcpDriver>>,
    tracer: Tracer,
    llm: Arc<watch::Sender<Arc<LlmRouter>>>,
    ocr: Option<Arc<ShellOcr>>,
    next_task: AtomicU64,
}

impl Runtime {
    /// Starts everything. Refuses a non-loopback picker or quick endpoint in local-only mode
    /// before anything is built.
    pub async fn start(cfg: Config, opts: RunOpts) -> Result<Runtime> {
        Self::start_in(cfg, opts, paths::home(), None).await
    }

    /// Exercise the shell and agent sockets with browser planning enabled on
    /// a fake desktop. No native browser, user files or persisted skills.
    pub async fn start_with_fake_browser(
        cfg: Config,
        opts: RunOpts,
        home: PathBuf,
        browser: Arc<crate::testing::FakeBrowser>,
    ) -> Result<Runtime> {
        anyhow::ensure!(matches!(opts.driver, DriverChoice::Fake(_)));
        anyhow::ensure!(matches!(opts.trace, TraceChoice::Memory(_)));
        Self::start_in(cfg, opts, home, Some(browser)).await
    }

    async fn start_in(
        cfg: Config,
        opts: RunOpts,
        home: PathBuf,
        fake_browser: Option<Arc<crate::testing::FakeBrowser>>,
    ) -> Result<Runtime> {
        check_endpoints(&cfg)?;
        cfg.validate().context("config")?;
        paths::ensure_dirs_in(&home).context("creating the Wingsuit directory")?;

        let files = file_finder(&opts.driver).map(|f| Arc::new(f) as Arc<dyn Files>);

        // Skills persist alongside the traces: a run that keeps its traces in memory (tests, a
        // fake driver) learns nothing it would replay later.
        let persistent = matches!(opts.trace, TraceChoice::Sqlite);
        let tracer = match opts.trace {
            TraceChoice::Sqlite => {
                let sink = SqliteSink::open_with_attempt_log(
                    &home.join("traces.db"),
                    &home.join("logs/model-attempts.jsonl"),
                )
                .context("traces.db")?;
                Tracer::new(run_id(), Arc::new(sink))
            }
            TraceChoice::Memory(sink) => Tracer::new(run_id(), sink),
        };

        // Before consent, only an offline look: `ant` can refresh a token over the network.
        let cred = opts.credentials.resolve_if_allowed(&cfg).await;
        let cred_present =
            cfg.models.claude_enabled && (cred.is_some() || opts.credentials.present());
        let gate = Arc::new(AtomicBool::new(cloud_allowed(&cfg)));
        let clients = opts.llm_clients.clone();
        let llm_injected = opts.llm.is_some();
        let llm = match opts.llm {
            Some(llm) => llm,
            None => build_llm(
                &cfg,
                cred.clone(),
                &opts.credentials,
                &gate,
                clients.as_ref(),
                &home,
                &tracer,
            )?,
        };

        let (quick, pick, swaps) = match opts.deciders {
            Some((quick, pick)) => (quick, pick, None),
            None => {
                let (q, p) = http_deciders(&cfg)?;
                let quick = Arc::new(SwapDecider::new("quick", q));
                let pick = Arc::new(SwapDecider::new("picker", p));
                (
                    quick.clone() as Arc<dyn Decider>,
                    pick.clone() as Arc<dyn Decider>,
                    Some((quick, pick)),
                )
            }
        };

        // The shell socket comes first: it takes `core.lock`, so a second core gives up here,
        // before it could touch the first one's cua-driver socket. (If a later step fails,
        // dropping the receiver stops the server and removes the socket.)
        let (link, inbound, server) = match &opts.socket {
            Some(path) => {
                let (link, rx, task) = server::serve(path)
                    .await
                    .with_context(|| format!("serving {}", path.display()))?;
                (link, Some(rx), Some(task))
            }
            None => (ShellLink::default(), None, None),
        };

        let opener = fake_browser
            .map(|b| b as Arc<dyn Opener>)
            .or_else(|| web_opener(&opts.driver));
        // Without a working driver the core stays up and says why (see `driver_down`).
        let (driver, cua, driver_down): (Arc<dyn Driver>, _, _) = match opts.driver {
            DriverChoice::Fake(d) => (d, None, None),
            DriverChoice::Cua => {
                match driver_down::start(home.join(cua_socket(opts.socket.is_some()))).await {
                    Ok(d) => {
                        let d = Arc::new(d);
                        (d.clone() as Arc<dyn Driver>, Some(d), None)
                    }
                    Err(why) => (Arc::new(driver_down::NoDriver(why)), None, Some(why)),
                }
            }
        };

        let (ears, ears_missing) = match opts.ears {
            EarsChoice::Off => (None, false),
            EarsChoice::Scripted(vad, turn) => (
                Some(Ears::new(vad, turn, TurnConfig::default(), tracer.clone())),
                false,
            ),
            EarsChoice::Models => match load_ears(tracer.clone()).await {
                Ok(ears) => (Some(ears), false),
                Err(e) => {
                    tracing::warn!("speech models unavailable, using final transcripts: {e}");
                    (None, true)
                }
            },
        };

        // The skills database in this run's home. A database that will not open costs the
        // skills, never the run.
        let skills = if persistent {
            match SkillStore::open(&paths::skills_db_in(&home)) {
                Ok(store) => Some(Arc::new(store)),
                Err(e) => {
                    tracing::warn!("skills unavailable: {e}");
                    None
                }
            }
        } else {
            None
        };
        // Every decide is noted, so a warm-up on intent goes only to a picker gone quiet.
        let (warmer, quick, pick) = Warmer::wrap(quick, pick, tracer.clone());
        let router = Arc::new(Router::new(quick, pick, tracer.clone()));
        // Published again on every rebuild: each step takes the router current when it starts.
        let (llm, llm_rx) = watch::channel(llm);
        // OCR goes through the shell, so only a core that serves one has it.
        let ocr = opts
            .socket
            .is_some()
            .then(|| Arc::new(ShellOcr::new(link.clone())));
        let deps = PilotDeps {
            driver,
            router,
            ui: Arc::new(link.clone()) as Arc<dyn UiOut>,
            tracer: tracer.clone(),
            cfg: Arc::new(PilotConfig {
                headless: opts.headless,
                ..pilot_config(&cfg)
            }),
            llm: Some(llm_rx),
            ocr: ocr.clone().map(|o| o as Arc<dyn Ocr>),
            skills: skills.clone(),
            facts: Some(Arc::new(wingsuit_pilot::facts::SystemFacts::new())),
        };
        let pilot = Pilot::spawn_finding(deps, opener, files);
        // A core that serves a shell starts with none attached: until one connects, an agent's
        // risky steps are refused rather than counted down unseen. A core with no socket says
        // what it is with `headless`.
        if opts.socket.is_some() {
            let _ = pilot.tx.send(PilotEvent::Shell { attached: false }).await;
        }

        let llm = Arc::new(llm);
        let (push, push_rx) = mpsc::channel(PUSH_CAPACITY);
        let (looked_tx, looked_rx) = mpsc::channel(LOOKED_CAPACITY);
        let (ears, heard, ears_done) = match ears {
            Some(ears) => {
                let (thread, heard, done) =
                    EarsThread::spawn(ears, pilot.status.clone(), opts.voxtral.clone(), EARS_REST)?;
                (Some(thread), Some(heard), Some(done))
            }
            None => (None, None, None),
        };
        let mut core = Core {
            cfg,
            skills,
            config_path: home.join("config.toml"),
            link: link.clone(),
            pilot: pilot.tx.clone(),
            status: pilot.status.clone(),
            panel_task: None,
            tracer: tracer.clone(),
            ears,
            ears_missing,
            missing_shown: false,
            driver_down,
            credentials: opts.credentials,
            cred,
            cred_present,
            gate,
            llm: llm.clone(),
            clients,
            llm_injected,
            ocr: ocr.clone(),
            swaps,
            seen: BTreeSet::new(),
            last_vad: 0,
            shell_utterance: None,
            doctor: Arc::new(Mutex::new(DoctorRuns::default())),
            doctor_task: None,
            models_task: None,
            looked: looked_tx,
            headless: opts.headless,
            stt: stt::SttState::default(),
            warmer,
        };
        core.choose_stt();
        let core = tokio::spawn(core.run(inbound, push_rx, heard, looked_rx));

        Ok(Runtime {
            pilot,
            link,
            push,
            core,
            ears_done,
            server,
            cua,
            tracer,
            llm,
            ocr,
            next_task: AtomicU64::new(0),
        })
    }

    pub fn pilot(&self) -> &PilotHandle {
        &self.pilot
    }

    /// The link to the shell (drops everything while none is connected).
    pub fn link(&self) -> &ShellLink {
        &self.link
    }

    pub fn tracer(&self) -> &Tracer {
        &self.tracer
    }

    /// The LLM router as of the latest settings. A step already running keeps the one it
    /// started with, whose cloud client closes when consent is withdrawn.
    pub fn llm(&self) -> Arc<LlmRouter> {
        self.llm.borrow().clone()
    }

    /// The shell's OCR, when this core serves a shell.
    pub fn ocr(&self) -> Option<Arc<ShellOcr>> {
        self.ocr.clone()
    }

    /// Hands the core an event as if the shell had sent it (headless sources: files, `do`).
    pub async fn push_shell(&self, ev: Inbound) {
        let _ = self.push.send(Pushed::Ev(ev)).await;
    }

    /// Waits until the ears have heard every chunk pushed before this call and the loop has
    /// handled what they heard. At once when there are no ears. Replays call it before they
    /// type or wait for idle, since the ears run on their own thread.
    pub async fn ears_settled(&self) {
        let (tx, rx) = oneshot::channel();
        if self.push.send(Pushed::SettleEars(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// A fresh id for a task submitted from this process.
    pub fn task_id(&self) -> String {
        format!(
            "local-{}",
            self.next_task.fetch_add(1, Ordering::SeqCst) + 1
        )
    }

    /// Types `text` to the pilot as task `id`, with its own settings. They travel with the
    /// text, so they apply to this task only, however close the next one follows.
    pub async fn submit_as(&self, id: &str, text: &str, overrides: TaskOverrides) {
        self.push_shell(Inbound::Task {
            id: id.to_string(),
            text: text.to_string(),
            overrides,
            t_ns: now_ns(),
        })
        .await;
    }

    /// [`Self::submit_as`] with a fresh id, which it returns.
    pub async fn submit(&self, text: &str, overrides: TaskOverrides) -> String {
        let id = self.task_id();
        self.submit_as(&id, text, overrides).await;
        id
    }

    /// Waits up to `timeout` for task `id` to be done, and returns its own outcomes (those so
    /// far, when the wait runs out).
    pub async fn wait_task(&self, id: &str, timeout: Duration) -> TaskReport {
        let mut status = self.pilot.status.clone();
        let done = |s: &PilotStatus| {
            s.tasks
                .iter()
                .any(|r| r.id == id && r.state == TaskState::Done)
        };
        let finished = matches!(
            tokio::time::timeout(timeout, status.wait_for(done)).await,
            Ok(Ok(_))
        );
        let outcomes = self
            .pilot
            .status
            .borrow()
            .tasks
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.outcomes.clone())
            .unwrap_or_default();
        TaskReport { outcomes, finished }
    }

    /// Submits `text` and waits for its outcome: `wingsuit do`, and `do_task` in a
    /// `wingsuit mcp` that runs its own core.
    pub async fn run_task(
        &self,
        text: &str,
        overrides: TaskOverrides,
        timeout: Duration,
    ) -> TaskReport {
        let id = self.submit(text, overrides).await;
        self.wait_task(&id, timeout).await
    }

    /// Cancels task `id`: stopped if it is running, dropped if it is queued. Ordered after its
    /// submission, so a cancel never overtakes the task it cancels.
    pub async fn cancel_task(&self, id: &str) {
        self.push_shell(Inbound::CancelTask {
            id: id.to_string(),
            t_ns: now_ns(),
        })
        .await;
    }

    /// Stops the pilot, the shell socket and the cua-driver daemon, and flushes the traces.
    pub async fn shutdown(self) {
        let Runtime {
            pilot,
            core,
            ears_done,
            server,
            cua,
            tracer,
            push,
            ..
        } = self;
        let PilotHandle { tx, join, .. } = pilot;
        let _ = tx.send(PilotEvent::Shutdown).await;
        drop(tx);
        if tokio::time::timeout(PILOT_STOP, join).await.is_err() {
            tracing::warn!("the pilot did not stop in time");
        }
        drop(push);
        core.abort();
        let _ = core.await;
        // The loop is gone, so the ears drop their backlog; wait out the chunk in hand.
        if let Some(done) = ears_done
            && tokio::time::timeout(EARS_STOP, done).await.is_err()
        {
            tracing::warn!("the ears did not stop in time");
        }
        if let Some(server) = server {
            server.abort();
            let _ = server.await;
        }
        tracer.flush();
        if let Some(cua) = cua {
            match Arc::try_unwrap(cua) {
                Ok(cua) => cua.shutdown().await,
                // Still referenced somewhere: dropping it kills the daemon (`kill_on_drop`).
                Err(cua) => drop(cua),
            }
        }
    }
}

/// The shell-serving core owns [`CUA_SOCKET`] (it holds `core.lock`). A headless run
/// (`wingsuit do`) gets its own, so it never replaces a running core's daemon socket.
fn cua_socket(serves_shell: bool) -> String {
    if serves_shell {
        CUA_SOCKET.to_string()
    } else {
        format!("cua-{}.sock", std::process::id())
    }
}

fn run_id() -> String {
    format!("run-{}", wingsuit_proto::clock::now_ns())
}

/// True when `raw` may serve in local-only mode: loopback by the config's own rule and by the
/// LLM crate's policy, both on the raw string as `url` parses it.
pub(crate) fn is_local_endpoint(raw: &str) -> bool {
    is_loopback_url(raw) && Url::parse(raw).is_ok_and(|u| policy::check_url(&u, true).is_ok())
}

/// In local-only mode the picker and quick endpoints must be loopback ([`is_local_endpoint`]).
fn check_endpoints(cfg: &Config) -> Result<()> {
    if !cfg.privacy.local_only {
        return Ok(());
    }
    for (key, raw) in [
        ("models.picker_endpoint", &cfg.models.picker_endpoint),
        ("models.quick_endpoint", &cfg.models.quick_endpoint),
    ] {
        if !is_local_endpoint(raw) {
            return Err(ConfigError::NotLoopback { key: key.into() }.into());
        }
    }
    Ok(())
}

/// An HTTP decider for `url` asking `model`, with the config's timeout and `KEV_API_KEY`.
/// It checks nothing: the caller has already held `url` to local-only mode.
pub(crate) fn http_decider_for(cfg: &Config, url: Url, model: &str) -> Arc<dyn Decider> {
    // Longer than the step's patience, so the step decides when to give up, not the client.
    let patience = u64::from(wingsuit_pilot::step::DECIDE_PATIENCE + 1);
    let timeout = Duration::from_millis(u64::from(cfg.models.decide_timeout_ms) * patience);
    let key = std::env::var("KEV_API_KEY").ok().filter(|k| !k.is_empty());
    Arc::new(HttpDecider::new(url, model.to_string(), timeout, key))
}

/// `(quick, pick)` HTTP deciders for the config's endpoints, refused as a whole when local-only
/// mode is on and either endpoint is remote. One decider serves both when they are the same
/// server and model.
pub(crate) fn http_deciders(cfg: &Config) -> Result<(Arc<dyn Decider>, Arc<dyn Decider>)> {
    check_endpoints(cfg)?;
    let m = &cfg.models;
    let make = |what: &str, raw: &str, model: &str| -> Result<Arc<dyn Decider>> {
        let url =
            Url::parse(raw).with_context(|| format!("models.{what}_endpoint is not a URL"))?;
        Ok(http_decider_for(cfg, url, model))
    };
    let pick = make("picker", &m.picker_endpoint, &m.picker_model)?;
    let quick = if m.quick_endpoint == m.picker_endpoint && m.quick_model == m.picker_model {
        pick.clone()
    } else {
        make("quick", &m.quick_endpoint, &m.quick_model)?
    };
    Ok((quick, pick))
}

/// The LLM router for `cfg`: Ollama always, and Anthropic (behind `gate`) only with cloud
/// consent, local-only off and a credential.
fn build_llm(
    cfg: &Config,
    cred: Option<Credential>,
    credentials: &CredentialChoice,
    gate: &Arc<AtomicBool>,
    clients: Option<&LlmClients>,
    home: &Path,
    tracer: &Tracer,
) -> Result<Arc<LlmRouter>> {
    let ollama_url =
        Url::parse(&cfg.models.ollama_url).context("models.ollama_url is not a URL")?;
    let ollama: Arc<dyn LlmClient> = match clients {
        Some(c) => c.ollama.clone(),
        // On a Mac under 32 GB the 9B models free their memory sooner (`SMALL_MAC_KEEP_ALIVE`).
        None => Arc::new(
            OllamaClient::new(ollama_url, None).with_memory(crate::sysinfo::total_ram_bytes()),
        ),
    };
    let use_cloud = cloud_allowed(cfg);
    let anthropic = match cred {
        Some(cred)
            if use_cloud && cfg.models.claude_enabled && account_allowed(cfg, "anthropic") =>
        {
            let inner: Arc<dyn LlmClient> = match clients {
                Some(c) => c.anthropic.clone(),
                None => {
                    let base = Url::parse(ANTHROPIC_API).expect("constant URL");
                    Arc::new(
                        cloud_client(base, cred, credentials, gate)
                            .retry_selected_only(cfg.models.retry_selected_only),
                    )
                }
            };
            Some(Arc::new(CloudGate {
                inner,
                open: gate.clone(),
            }) as Arc<dyn LlmClient>)
        }
        _ => None,
    };
    let router = LlmRouter::new(llm_config(cfg), anthropic, ollama, use_cloud)
        .retry_selected_only(cfg.models.retry_selected_only);
    // Injected clients are a test's whole cloud: no real provider is added to them.
    let keys = match clients {
        None if use_cloud => crate::keys::load(home),
        _ => Default::default(),
    };
    let router = with_providers(router, cfg, &keys, gate);
    Ok(Arc::new(router.with_failover(tracer.clone())))
}

/// Limit earlier cloud consent to accounts selected for a job.
fn account_allowed(cfg: &Config, account: &str) -> bool {
    let m = &cfg.models;
    cfg.privacy.connected_provider_consent
        || [&m.llm_plan, &m.llm_deep, &m.llm_reason, &m.llm_backup]
            .into_iter()
            .any(|id| {
                // Only bare Claude IDs belong to the external sign-in.
                if account == "anthropic" {
                    id.starts_with("claude-")
                } else {
                    // Match the full account prefix, including a named key.
                    id.split_once(':')
                        .is_some_and(|(prefix, _)| prefix == account)
                }
            })
}

/// Identify credentials that Settings cannot replace or remove.
fn managed_key(p: KeyProvider, account: &str) -> bool {
    // The external Claude connection owns environment credentials, so saved API keys stay editable.
    match p.api {
        KeyApi::Anthropic => false,
        // An environment override controls only the primary account.
        KeyApi::Compat(c) => account == p.name && std::env::var_os(c.key_env).is_some(),
    }
}

/// Use the same API and saved credential for discovery and task requests.
fn key_client(p: KeyProvider, key: String, selected_only: bool) -> Arc<dyn LlmClient> {
    match p.api {
        // Each compatible service has its own versioned base URL.
        KeyApi::Compat(compat) => {
            let base = Url::parse(compat.base).expect("constant URL");
            Arc::new(CompatClient::new(compat, base, key, false))
        }
        // Console keys use the native Claude API independently of sign-in.
        KeyApi::Anthropic => {
            let base = Url::parse(ANTHROPIC_API).expect("constant URL");
            Arc::new(
                AnthropicClient::new(base, Credential::ApiKey(key), false)
                    .retry_selected_only(selected_only),
            )
        }
    }
}

/// Connect only accounts covered by the user's cloud consent.
fn with_providers(
    mut router: LlmRouter,
    cfg: &Config,
    keys: &std::collections::HashMap<String, String>,
    gate: &Arc<AtomicBool>,
) -> LlmRouter {
    if !cloud_allowed(cfg) {
        return router;
    }
    for (account, key) in keys {
        if !account_allowed(cfg, account) {
            continue;
        }
        // Unknown saved accounts cannot supply a request destination.
        let Some(p) = key_provider(account) else {
            continue;
        };
        // Keep the live consent check around every account client.
        let inner = key_client(p, key.clone(), cfg.models.retry_selected_only);
        router = router.with_account(
            account,
            Arc::new(CloudGate {
                inner,
                open: gate.clone(),
            }),
        );
    }
    router
}

/// The Anthropic client the router uses. Its bearer token is short-lived, so after a 401 it
/// looks `credentials` up again, for as long as `gate` is open.
fn cloud_client(
    base: Url,
    cred: Credential,
    credentials: &CredentialChoice,
    gate: &Arc<AtomicBool>,
) -> AnthropicClient {
    let credentials = credentials.clone();
    AnthropicClient::new(base, cred, false)
        .with_refresh(while_open(gate.clone(), move || credentials.lookup()))
}

/// `lookup` for as long as the cloud is allowed, both before it and after it: `ant` can take
/// seconds, and nothing is retried once consent is withdrawn.
fn while_open(
    gate: Arc<AtomicBool>,
    lookup: impl Fn() -> Option<Credential> + Send + Sync + 'static,
) -> CredentialSource {
    Arc::new(move || {
        let open = || gate.load(Ordering::SeqCst);
        if !open() {
            return None;
        }
        lookup().filter(|_| open())
    })
}

async fn load_ears(tracer: Tracer) -> Result<Ears> {
    tokio::task::spawn_blocking(move || -> Result<Ears> {
        let vad = Resting::load(|| SileroVad::load(&silero_path()))?;
        let turn = Resting::load(|| SmartTurn::load(&smart_turn_path()))?;
        Ok(Ears::new(
            Box::new(vad),
            Box::new(turn),
            TurnConfig::default(),
            tracer,
        ))
    })
    .await?
}

// ---------------------------------------------------------------- the ears thread

/// What the ears heard and the loop has not handled yet. When it is full the ears wait, and
/// the audio queues before them.
const HEARD_CAPACITY: usize = 256;

/// How long [`Runtime::shutdown`] waits for the ears thread to finish its current chunk.
const EARS_STOP: Duration = Duration::from_secs(2);

/// The speech models leave memory after this long without audio. Coming back takes about 35 ms,
/// and the audio that arrives meanwhile waits its turn.
const EARS_REST: Duration = Duration::from_secs(60);

/// To the ears thread, in arrival order.
enum ToEars {
    /// The talk key went down: audio follows, so get the models ready.
    Wake,
    Audio(AudioChunk),
    /// Ordered with the audio. Only a coarse hint crosses the thread boundary.
    Cue {
        vad: u64,
        t_ns: u64,
        cue: OpeningCue,
    },
    /// The mic closed (`mic.closed`): the open turn ends, after every chunk sent before it.
    EndOfAudio,
    /// Answered once every chunk sent before it was heard.
    Settle(oneshot::Sender<()>),
    /// Start Voxtral beside the ears (see `stt`).
    SttStart {
        generation: u64,
        first_utterance: u64,
    },
    /// Stop Voxtral.
    SttStop,
    /// Close Voxtral's utterance (push-to-talk released).
    SttEnd,
}

/// From the ears thread, in the order it heard them.
enum Heard {
    /// One chunk's events, and the utterance the ears were on after it.
    Events {
        events: Vec<EarEvent>,
        utterance: u64,
    },
    /// The loop answers it once it has handled every event before it.
    Settled(oneshot::Sender<()>),
    /// What Voxtral heard.
    Stt(Vec<SttEvent>),
    /// Voxtral is running.
    SttStarted { generation: u64 },
    /// Voxtral would not start, or stopped working.
    SttFailed {
        generation: u64,
        reason: String,
        /// Audio chunks it dropped (its queue was full).
        dropped: u64,
    },
}

/// The ears on their own thread: VAD on every chunk and Smart Turn at every pause (15–60 ms)
/// never hold up the loop, so transcripts, stop words and agents' messages go on being
/// handled while a turn end is worked out.
struct EarsThread {
    tx: std::sync::mpsc::Sender<ToEars>,
}

impl EarsThread {
    /// Starts the thread. It ends when the loop drops this handle or the receiver; the
    /// returned receiver resolves when it has ended, so [`Runtime::shutdown`] can wait for it
    /// with a time limit and never leave a blocking task behind.
    fn spawn(
        mut ears: Ears,
        status: watch::Receiver<PilotStatus>,
        voxtral: VoxtralOpts,
        rest_after: Duration,
    ) -> Result<(Self, mpsc::Receiver<Heard>, oneshot::Receiver<()>)> {
        let (tx, rx) = std::sync::mpsc::channel::<ToEars>();
        let (heard_tx, heard_rx) = mpsc::channel(HEARD_CAPACITY);
        // Dropped when the thread ends, however it ends (a panic too): what shutdown waits on.
        let (done_tx, done_rx) = oneshot::channel::<()>();
        std::thread::Builder::new()
            .name("wingsuit-ears".into())
            .spawn(move || {
                let _done = done_tx;
                // Voxtral, when it runs: it hears each chunk before the ears do, and a turn end
                // waits on this thread for Voxtral's final (see `stt`).
                let mut stt = stt::EarsStt::new(voxtral);
                // When the models were last needed; `None` while they rest.
                let mut used = Some(Instant::now());
                while let Ok(msg) =
                    stt.recv(&rx, used.map(|t| rest_after.saturating_sub(t.elapsed())))
                {
                    // The loop is gone: drop the backlog rather than hear it after shutdown.
                    if heard_tx.is_closed() {
                        break;
                    }
                    match &msg {
                        Some(ToEars::Audio(_) | ToEars::Wake) => {
                            if used.is_none()
                                && let Err(e) = ears.wake()
                            {
                                // As for models missing at the start: final transcripts end
                                // turns from now on.
                                tracing::warn!("the speech models would not load again: {e}");
                                break;
                            }
                            used = Some(Instant::now());
                        }
                        None if used.is_some_and(|t| t.elapsed() >= rest_after) => {
                            // An open turn keeps them for another round.
                            used = (!ears.rest()).then(Instant::now);
                        }
                        _ => {}
                    }
                    let heard = match msg {
                        Some(ToEars::Audio(chunk)) => {
                            ears.set_busy(status.borrow().busy);
                            stt.audio(&chunk);
                            let events = ears.push(&chunk);
                            stt.heard(&events);
                            (!events.is_empty()).then(|| Heard::Events {
                                events,
                                utterance: ears.utterance(),
                            })
                        }
                        Some(ToEars::Wake) => None,
                        Some(ToEars::Cue { vad, t_ns, cue }) => {
                            ears.cue(vad, t_ns, cue);
                            None
                        }
                        Some(ToEars::EndOfAudio) => {
                            let events = ears.end_of_audio();
                            stt.heard(&events);
                            (!events.is_empty()).then(|| Heard::Events {
                                events,
                                utterance: ears.utterance(),
                            })
                        }
                        Some(ToEars::Settle(done)) => Some(Heard::Settled(done)),
                        Some(ToEars::SttStart {
                            generation,
                            first_utterance,
                        }) => {
                            stt.start(generation, first_utterance);
                            None
                        }
                        Some(ToEars::SttStop) => {
                            stt.stop();
                            None
                        }
                        Some(ToEars::SttEnd) => {
                            stt.end();
                            None
                        }
                        None => None,
                    };
                    if let Some(heard) = heard {
                        stt.pass(heard);
                    }
                    stt.poll();
                    if stt
                        .take()
                        .into_iter()
                        .any(|h| heard_tx.blocking_send(h).is_err())
                    {
                        break;
                    }
                }
            })
            .context("starting the ears thread")?;
        Ok((EarsThread { tx }, heard_rx, done_rx))
    }
}

/// What [`Runtime::push_shell`] and [`Runtime::ears_settled`] hand the loop.
enum Pushed {
    Ev(Inbound),
    SettleEars(oneshot::Sender<()>),
}

/// A bar that waits on the user, with no agent dot.
fn system_bar(text: &str) -> CoreMsg {
    CoreMsg::Bar(BarState {
        kind: BarKind::Waiting,
        text: text.to_string(),
        detail: None,
        agents: Vec::new(),
        button: None,
        countdown_ms: None,
        borrow_id: None,
        feedback: Some(wingsuit_proto::messages::BarFeedback::Problem),
    })
}

// ---------------------------------------------------------------- the loop

struct Core {
    cfg: Config,
    /// Holds the notes about apps and sites, which the user can delete.
    skills: Option<Arc<SkillStore>>,
    /// Warms the picker when the user is about to ask (see `warm`).
    warmer: Arc<Warmer>,
    config_path: PathBuf,
    link: ShellLink,
    pilot: mpsc::Sender<PilotEvent>,
    status: tokio::sync::watch::Receiver<PilotStatus>,
    /// Only the connected shell needs progress updates. Reconnecting starts a fresh feed.
    panel_task: Option<AbortOnDrop>,
    tracer: Tracer,
    /// `None` with no ears: then the final transcript stands in for the turn end.
    ears: Option<EarsThread>,
    /// `EarsChoice::Models` and the models did not load.
    ears_missing: bool,
    /// The missing-models bar was shown for audio already.
    missing_shown: bool,
    /// Why there is no working driver, when there is none (see `driver_down`).
    driver_down: Option<&'static str>,
    credentials: CredentialChoice,
    /// Resolved only once the cloud is allowed (see [`CredentialChoice::resolve_if_allowed`]).
    cred: Option<Credential>,
    /// Credentials look present (found offline): ask for consent on connect.
    cred_present: bool,
    /// Open while the cloud is allowed.
    gate: Arc<AtomicBool>,
    llm: Arc<watch::Sender<Arc<LlmRouter>>>,
    /// See [`RunOpts::llm_clients`]; kept for rebuilds.
    clients: Option<LlmClients>,
    /// [`RunOpts::llm`] was given: that router stays for the whole run, as injected deciders
    /// do, so a settings change can never swap in one that reaches a real Ollama.
    llm_injected: bool,
    /// Takes the shell's `ocr.result` replies.
    ocr: Option<Arc<ShellOcr>>,
    /// The config-built deciders, swapped when their settings change.
    swaps: Option<(Arc<SwapDecider>, Arc<SwapDecider>)>,
    /// Utterances that had their first partial.
    seen: BTreeSet<u64>,
    /// Correlates STT timings and hints to the active VAD segment. A wordless
    /// segment advances the ears' counter without advancing the transcriber's.
    last_vad: u64,
    /// The utterance the shell is transcribing, from its latest transcript.
    shell_utterance: Option<u64>,
    /// `doctor.request` runs (see [`Core::doctor`]).
    doctor: Arc<Mutex<DoctorRuns>>,
    /// The running doctor task, stopped when the loop stops.
    doctor_task: Option<AbortOnDrop>,
    /// The running `models.request` lookup. A newer request stops it: the page keeps only the
    /// newest answer anyway.
    models_task: Option<AbortOnDrop>,
    /// Where that lookup hands its answer back to this loop.
    looked: mpsc::Sender<Looked>,
    /// See [`RunOpts::headless`]; kept across settings changes.
    headless: bool,
    /// Which engine transcribes (see `stt`).
    stt: stt::SttState,
}

/// The doctor's runs for `doctor.request`: one at a time, off the loop.
#[derive(Default)]
struct DoctorRuns {
    running: bool,
    /// Requested by the shell while a run was going: one more run, with the config as of that
    /// request.
    again: Option<Config>,
    /// Who gets the running run's report.
    askers: Vec<DoctorAsker>,
    /// Who gets the next run's report (the shell, when it asked during a run).
    next: Vec<DoctorAsker>,
}

/// Who asked for a doctor report, and so gets it.
#[derive(Debug, Clone, PartialEq)]
enum DoctorAsker {
    Shell,
    /// An agent client (`wingsuit doctor` reading the app's own grants), by its `request`.
    Agent {
        client: u64,
        request: String,
    },
}

impl DoctorRuns {
    fn add(list: &mut Vec<DoctorAsker>, asker: DoctorAsker) {
        if !list.contains(&asker) {
            list.push(asker);
        }
    }
}

/// Aborts a task when dropped (the loop's spawned work dies with the loop).
struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Clears `running` if a doctor run panics, so later requests are still answered.
struct DoctorReset(Arc<Mutex<DoctorRuns>>);

impl Drop for DoctorReset {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let mut runs = self.0.lock().unwrap_or_else(|e| e.into_inner());
            runs.running = false;
            runs.again = None;
            runs.askers.clear();
            runs.next.clear();
        }
    }
}

async fn recv<T>(rx: &mut Option<mpsc::Receiver<T>>) -> Option<T> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// A `models.request`'s lookups, done off the loop: the credential if one was looked up, and
/// what Ollama has.
struct Looked {
    id: u64,
    cred: Option<Credential>,
    ollama_running: bool,
    ollama_models: Vec<OllamaModel>,
    providers: Vec<CloudProvider>,
}

/// Check saved accounts together only after cloud consent.
async fn cloud_providers(
    keys: std::collections::HashMap<String, String>,
    labels: std::collections::HashMap<String, String>,
    allowed: bool,
) -> Vec<CloudProvider> {
    // (provider, account id) pairs in display order.
    let mut accounts = Vec::new();
    // A base row keeps each provider available in Add, even without a primary key.
    for p in key_providers() {
        accounts.push((p, p.name.to_string()));
        // Keep account order stable across refreshes.
        let prefix = format!("{}#", p.name);
        let mut extra: Vec<_> = keys.keys().filter(|id| id.starts_with(&prefix)).collect();
        extra.sort();
        accounts.extend(extra.into_iter().map(|id| (p, id.clone())));
    }
    let asks = accounts.into_iter().map(|(p, name)| {
        let key = keys.get(&name).cloned();
        // Only the primary id can come from the provider's environment variable.
        let managed = managed_key(p, &name);
        // Only saved keys can have a display name.
        let account = labels.get(&name).cloned();
        async move {
            // Show saved accounts before consent without contacting providers.
            let (state, models) = match key {
                None => (ProviderState::NoKey, Vec::new()),
                Some(_) if !allowed => (ProviderState::Unchecked, Vec::new()),
                Some(key) => {
                    // Each client already knows how to list its own chat models.
                    match key_client(p, key, false).models().await {
                        Ok(listed) => (
                            ProviderState::Ready,
                            listed
                                .into_iter()
                                .map(|m| CloudModel {
                                    manual_only: m.manual_only(),
                                    id: m.id,
                                    name: m.name,
                                    vision: m.vision,
                                })
                                .collect(),
                        ),
                        Err(e) => {
                            tracing::info!("{} model list: {e}", p.name);
                            (ProviderState::Failed, Vec::new())
                        }
                    }
                }
            };
            CloudProvider {
                name,
                account,
                managed,
                label: p.label.into(),
                keys_url: p.keys_url.into(),
                state,
                models,
            }
        }
    });
    futures::future::join_all(asks).await
}

/// The loop's next piece of work.
enum Next {
    In(Inbound),
    Heard(Heard),
    Looked(Looked),
    SettleEars(oneshot::Sender<()>),
}

impl Core {
    async fn run(
        mut self,
        mut inbound: Option<mpsc::Receiver<Inbound>>,
        push: mpsc::Receiver<Pushed>,
        mut heard: Option<mpsc::Receiver<Heard>>,
        looked: mpsc::Receiver<Looked>,
    ) {
        let mut looked = Some(looked);
        let mut push = Some(push);
        // Runs until both sources are gone (or the task is aborted by `shutdown`). The ears
        // only answer what those sources sent, so they keep nothing alive on their own.
        while inbound.is_some() || push.is_some() {
            let next = tokio::select! {
                ev = recv(&mut inbound) => match ev {
                    Some(ev) => Next::In(ev),
                    None => {
                        inbound = None;
                        continue;
                    }
                },
                ev = recv(&mut push) => match ev {
                    Some(Pushed::Ev(ev)) => Next::In(ev),
                    Some(Pushed::SettleEars(done)) => Next::SettleEars(done),
                    None => {
                        push = None;
                        continue;
                    }
                },
                l = recv(&mut looked) => match l {
                    Some(l) => Next::Looked(l),
                    None => {
                        looked = None;
                        continue;
                    }
                },
                h = recv(&mut heard) => match h {
                    Some(h) => Next::Heard(h),
                    None => {
                        // The thread is gone (it panicked): final transcripts end turns now.
                        heard = None;
                        self.lose_ears();
                        continue;
                    }
                },
            };
            match next {
                Next::In(ev) => self.handle(ev).await,
                Next::Heard(h) => self.heard(h).await,
                Next::Looked(l) => self.looked(l),
                Next::SettleEars(done) => self.settle_ears(done),
            }
        }
    }

    /// The ears thread is gone: from now on the final transcript is the turn end.
    fn lose_ears(&mut self) {
        if self.ears.take().is_some() {
            tracing::warn!("the ears stopped; final transcripts end turns from now on");
            self.tracer
                .mark_at("ears.lost", now_ns(), None, None, serde_json::Value::Null);
            self.stt_lost_ears();
        }
    }

    /// Answers `done` once the ears heard everything sent before it (at once with no ears).
    fn settle_ears(&mut self, done: oneshot::Sender<()>) {
        let Some(ears) = self.ears.as_ref() else {
            let _ = done.send(());
            return;
        };
        if let Err(std::sync::mpsc::SendError(ToEars::Settle(done))) =
            ears.tx.send(ToEars::Settle(done))
        {
            self.lose_ears();
            let _ = done.send(());
        }
    }

    async fn tell_pilot(&mut self, ev: PilotEvent) {
        let _ = self.pilot.send(ev).await;
    }

    fn snapshot(&self) {
        self.link.send(CoreMsg::Settings {
            settings: self.cfg.to_json(),
        });
    }

    async fn handle(&mut self, ev: Inbound) {
        match ev {
            Inbound::Connected => {
                // Before anything else, so an agent's task that follows sees the shell.
                self.tell_pilot(PilotEvent::Shell { attached: true }).await;
                self.snapshot();
                self.announce_stt();
                let privacy = &self.cfg.privacy;
                if self.cred_present && !privacy.cloud_consent && !privacy.cloud_consent_asked {
                    self.link.send(CoreMsg::ConsentRequest {
                        text: copy::CONSENT.to_string(),
                    });
                }
                if self.ears_missing {
                    self.link.send(system_bar(SPEECH_MODELS_MISSING));
                }
                // Last, so it is the bar left showing: nothing works without the driver.
                if let Some(why) = self.driver_down {
                    self.link.send(system_bar(why));
                }
                let task = tokio::spawn(forward_panel(self.link.clone(), self.status.clone()));
                self.panel_task = Some(AbortOnDrop(task.abort_handle()));
            }
            Inbound::Disconnected => {
                self.panel_task = None;
                self.tell_pilot(PilotEvent::Shell { attached: false }).await;
            }
            Inbound::Audio(chunk) => self.audio(chunk),
            Inbound::Msg(msg) => self.msg(msg).await,
            Inbound::Task {
                id,
                text,
                overrides,
                t_ns,
            } => {
                let task = Some(TaskTag { id, overrides });
                self.tell_pilot(PilotEvent::Typed { text, t_ns, task })
                    .await;
            }
            Inbound::CancelTask { id, t_ns } => {
                self.tell_pilot(PilotEvent::CancelTask { task: id, t_ns })
                    .await;
            }
            Inbound::Agent { client, msg } => self.agent(client, msg).await,
        }
    }

    /// An agent client may only submit tasks, stop, and ask for the status. Its tasks run in
    /// the same pilot as the user's voice, so the overlay shows them and Stop stops them.
    async fn agent(&mut self, client: u64, msg: AgentMsg) {
        match msg {
            AgentMsg::Hello { .. } => {}
            AgentMsg::TaskSubmit {
                task,
                text,
                overrides,
                t_ns,
            } => {
                // Gone already: nobody to tell, and nothing to run for it.
                let Some(tx) = self.link.agent(client) else {
                    return;
                };
                let id = agent_task_id(client, &task);
                tokio::spawn(forward_task(
                    tx,
                    self.status.clone(),
                    self.pilot.clone(),
                    id.clone(),
                    task,
                ));
                let task = Some(TaskTag { id, overrides });
                self.tell_pilot(PilotEvent::Typed { text, t_ns, task })
                    .await;
            }
            AgentMsg::TaskStop {
                task: Some(task),
                t_ns,
                ..
            } => {
                let task = agent_task_id(client, &task);
                self.tell_pilot(PilotEvent::CancelTask { task, t_ns }).await;
            }
            AgentMsg::TaskStop {
                task: None,
                agent,
                t_ns,
            } => self.tell_pilot(PilotEvent::Stop { agent, t_ns }).await,
            AgentMsg::StatusGet { request } => {
                // Only this client's own work: never the user's words, steps or windows.
                let status =
                    convert::agent_status_report(&self.status.borrow(), &agent_prefix(client));
                self.link
                    .send_agent(client, AgentUpdate::Status { request, status });
            }
            // Its answer goes to this client only.
            AgentMsg::DoctorRequest { request } => {
                self.doctor(DoctorAsker::Agent { client, request })
            }
        }
    }

    /// Hands the chunk to the ears thread; what it hears comes back through [`Core::heard`].
    fn audio(&mut self, chunk: AudioChunk) {
        let Some(ears) = self.ears.as_ref() else {
            if self.ears_missing && !self.missing_shown {
                self.missing_shown = true;
                self.link.send(system_bar(SPEECH_MODELS_MISSING));
            }
            return;
        };
        if ears.tx.send(ToEars::Audio(chunk)).is_err() {
            self.lose_ears();
        }
    }

    /// The mic closed after its last chunk: the ears end the open turn once they have heard
    /// that chunk (they get this in order behind the audio). With no ears the final transcript
    /// is the turn end, so there is nothing to do.
    fn mic_closed(&mut self) {
        let Some(ears) = self.ears.as_ref() else {
            return;
        };
        if ears.tx.send(ToEars::EndOfAudio).is_err() {
            self.lose_ears();
        }
    }

    async fn heard(&mut self, heard: Heard) {
        let (events, ears_utterance) = match heard {
            Heard::Events { events, utterance } => (events, utterance),
            Heard::Settled(done) => {
                let _ = done.send(());
                return;
            }
            Heard::Stt(events) => return self.stt_events(events).await,
            Heard::SttStarted { generation } => return self.stt_started(generation),
            Heard::SttFailed {
                generation,
                reason,
                dropped,
            } => {
                return self.stt_failed(generation, &reason, dropped);
            }
        };
        for ev in events {
            match ev {
                EarEvent::SpeechStart { t_ns } => {
                    self.last_vad = ears_utterance;
                    self.warm("speech");
                    self.tell_pilot(PilotEvent::SpeechStart { t_ns }).await;
                }
                EarEvent::TurnEnd { t_ns, forced, .. } => {
                    self.tell_pilot(PilotEvent::TurnEnd { t_ns, forced }).await;
                    // Voxtral's utterance was closed on the ears thread already.
                    if !self.stt.voxtral() {
                        self.link.send(CoreMsg::SttFinalize {
                            utterance: self.shell_utterance.unwrap_or(ears_utterance),
                            through_ns: t_ns,
                        });
                    }
                }
                EarEvent::BargeIn { t_ns } => {
                    self.tell_pilot(PilotEvent::BargeIn { t_ns }).await;
                }
                // The ears trace the pause themselves (`vad.speech_end`).
                EarEvent::SpeechPause { .. } => {}
                EarEvent::SpeechResume { t_ns } => {
                    self.tracer.mark_at(
                        "vad.speech_resume",
                        t_ns,
                        Some(ears_utterance),
                        None,
                        serde_json::Value::Null,
                    );
                }
            }
        }
    }

    /// Warms the picker up in the background, when the rules allow (see `warm`).
    fn warm(&self, cause: &'static str) {
        if warm::warm_allowed(&self.cfg) {
            self.warmer.warm(cause);
        }
    }

    async fn msg(&mut self, msg: ShellMsg) {
        let ev = match msg {
            ShellMsg::TranscriptPartial {
                utterance: shell,
                text,
                t_ns,
            } => {
                // `None`: Voxtral transcribes, and the shell's words are not what counts.
                let Some(utterance) = self.shell_transcript(shell) else {
                    return;
                };
                self.shell_utterance = Some(shell);
                return self.transcript_partial(utterance, text, t_ns).await;
            }
            ShellMsg::TranscriptFinal {
                utterance: shell,
                text,
                t_ns,
            } => {
                let Some(utterance) = self.shell_transcript(shell) else {
                    return;
                };
                self.shell_utterance = Some(shell);
                return self.transcript_final(utterance, text, t_ns).await;
            }
            ShellMsg::UserTyped { text, t_ns } => PilotEvent::Typed {
                text,
                t_ns,
                task: None,
            },
            ShellMsg::UserTask { text, t_ns } => PilotEvent::UserTask { text, t_ns },
            ShellMsg::UserDismiss { .. } => PilotEvent::UserDismiss,
            ShellMsg::Hotkey { action, t_ns } => {
                if matches!(action, HotkeyAction::PttDown | HotkeyAction::Toggle) {
                    self.warm("hotkey");
                    // No answer needed: a thread that is gone shows on the next chunk.
                    if let Some(ears) = &self.ears {
                        let _ = ears.tx.send(ToEars::Wake);
                    }
                }
                self.stt_hotkey(action);
                PilotEvent::Hotkey { action, t_ns }
            }
            ShellMsg::UserActivity {
                win,
                kind,
                x,
                y,
                t_ns,
            } => PilotEvent::Activity {
                win,
                kind,
                x,
                y,
                t_ns,
            },
            ShellMsg::UiAnswer {
                agent,
                question,
                choice,
            } => PilotEvent::Answer {
                agent,
                question,
                choice,
            },
            ShellMsg::UiStop { agent, t_ns } => PilotEvent::Stop { agent, t_ns },
            ShellMsg::UiRetryModel { agent } => PilotEvent::RetryModel { agent },
            ShellMsg::UiPause { agent, seat } => PilotEvent::Pause { agent, seat },
            ShellMsg::UiResume { agent, .. } => PilotEvent::Resume { agent },
            ShellMsg::UiAllowForeground { agent, borrow_id } => {
                PilotEvent::AllowForeground { agent, borrow_id }
            }
            ShellMsg::UiConsent { cloud } => return self.consent(cloud).await,
            ShellMsg::SettingsSet { key, value } => return self.set(&key, value).await,
            // The server answers hello; OCR results have no reader yet.
            ShellMsg::OcrResult { request, boxes } => {
                if let Some(ocr) = &self.ocr {
                    ocr.deliver(request, boxes);
                }
                return;
            }
            ShellMsg::Hello { .. } => return,
            ShellMsg::DoctorRequest(_) => return self.doctor(DoctorAsker::Shell),
            ShellMsg::MemoryForget(_) => {
                let forgot = self.skills.as_ref().map(|store| store.forget_notes());
                if !matches!(forgot, Some(Ok(_))) {
                    tracing::warn!("app notes not deleted: {forgot:?}");
                    self.link.send(system_bar(NOTES_NOT_DELETED));
                }
                return;
            }
            ShellMsg::ModelsRequest { id } => return self.models(id),
            ShellMsg::ModelsUseLocal { current, model } => {
                return self
                    .edit_settings(|cfg| cfg.use_local_model(&current, model))
                    .await;
            }
            // A label can change without sending the key back to Settings.
            ShellMsg::KeysRename { provider, label } => {
                return self.set_key(&provider, None, Some(&label)).await;
            }
            ShellMsg::KeysSet {
                provider,
                key,
                label,
            } => {
                // Keep the secret borrowed only while saving the account.
                let key = key.as_ref().map(|k| k.0.as_str());
                return self.set_key(&provider, key, label.as_deref()).await;
            }
            ShellMsg::MicClosed { .. } => return self.mic_closed(),
            ShellMsg::UiIntent { kind, .. } => {
                return self.warm(match kind {
                    UiIntentKind::PanelOpen => "panel_open",
                    UiIntentKind::PanelTyping => "panel_typing",
                });
            }
        };
        self.tell_pilot(ev).await;
    }

    /// A partial transcript, from the shell or Voxtral.
    async fn transcript_partial(&mut self, utterance: u64, text: String, t_ns: u64) {
        if let Some(ears) = &self.ears
            && self.last_vad != 0
        {
            let _ = ears.tx.send(ToEars::Cue {
                vad: self.last_vad,
                t_ns,
                cue: OpeningCue::from_partial(&text),
            });
        }
        if !text.trim().is_empty() && self.seen.insert(utterance) {
            if self.seen.len() > SEEN_UTTERANCES {
                self.seen.pop_first();
            }
            self.tracer.mark_at(
                names::STT_FIRST_PARTIAL,
                t_ns,
                Some(utterance),
                None,
                serde_json::json!({"vad_at_receipt": self.ears.is_some().then_some(self.last_vad)}),
            );
        }
        self.mark(names::STT_PARTIAL, t_ns, utterance);
        self.tell_pilot(PilotEvent::Partial {
            utterance,
            text,
            t_ns,
        })
        .await;
    }

    /// A final transcript, from the shell or Voxtral.
    async fn transcript_final(&mut self, utterance: u64, text: String, t_ns: u64) {
        self.mark(names::STT_FINAL, t_ns, utterance);
        self.tell_pilot(PilotEvent::Final {
            utterance,
            text,
            t_ns,
        })
        .await;
        if self.ears.is_none() {
            // No ears: the final transcript is the turn end.
            self.tell_pilot(PilotEvent::TurnEnd {
                t_ns,
                forced: false,
            })
            .await;
        }
    }

    /// Answers `doctor.request` with a `doctor.report`, off this loop: the checks can take
    /// seconds (cua-driver up to 25 s). Runs never overlap, so cua-driver is never started twice
    /// at once. While a run is going, the shell's requests make exactly one more run after it
    /// (its settings may have changed), and an agent's request is answered by the run already
    /// going (its cua-driver check comes first, so `wingsuit doctor` does not wait for two runs).
    /// Each report goes only to whoever asked for it.
    fn doctor(&mut self, asker: DoctorAsker) {
        {
            let mut runs = self.doctor.lock().unwrap_or_else(|e| e.into_inner());
            if runs.running {
                match asker {
                    DoctorAsker::Shell => {
                        runs.again = Some(self.cfg.clone());
                        DoctorRuns::add(&mut runs.next, asker);
                    }
                    DoctorAsker::Agent { .. } => DoctorRuns::add(&mut runs.askers, asker),
                }
                return;
            }
            runs.running = true;
            runs.askers = vec![asker];
        }
        let runs = self.doctor.clone();
        let link = self.link.clone();
        let creds = self.credentials.clone();
        let mut cfg = self.cfg.clone();
        let home = self.home().to_path_buf();
        let driver_down = self.driver_down.is_some();
        let task = tokio::spawn(async move {
            let _reset = DoctorReset(runs.clone());
            loop {
                let mut report = doctor::run_with(&cfg, &creds, &home).await;
                if driver_down {
                    driver_down::since_fixed(&mut report.checks);
                }
                // The Setup window shows these fixes, and the user types them in a shell.
                report.name_the_cli();
                let checks: Vec<DoctorCheckMsg> = report.checks.iter().map(Into::into).collect();
                // Who gets this report, and whether another run follows, in one step: an agent
                // asking from now on starts a run of its own.
                let (askers, more) = {
                    let mut state = runs.lock().unwrap_or_else(|e| e.into_inner());
                    let askers = std::mem::take(&mut state.askers);
                    let more = match state.again.take() {
                        Some(next) => {
                            cfg = next;
                            state.askers = std::mem::take(&mut state.next);
                            true
                        }
                        None => {
                            state.running = false;
                            false
                        }
                    };
                    (askers, more)
                };
                for asker in askers {
                    match asker {
                        DoctorAsker::Shell => link.send(CoreMsg::Doctor {
                            checks: checks.clone(),
                        }),
                        DoctorAsker::Agent { client, request } => {
                            link.send_agent(
                                client,
                                AgentUpdate::Doctor {
                                    request,
                                    checks: checks.clone(),
                                },
                            );
                        }
                    }
                }
                if !more {
                    return;
                }
            }
        });
        self.doctor_task = Some(AbortOnDrop(task.abort_handle()));
    }

    fn mark(&self, name: &str, t_ns: u64, utterance: u64) {
        self.tracer
            .mark_at(name, t_ns, Some(utterance), None, serde_json::Value::Null);
    }

    async fn set(&mut self, key: &str, value: serde_json::Value) {
        self.edit_settings(|next| {
            next.set_key(key, value)?;
            // The General checkbox answers the consent question too.
            if key == "privacy.cloud_consent" {
                next.privacy.cloud_consent_asked = true;
            }
            Ok(())
        })
        .await;
    }

    async fn edit_settings(&mut self, edit: impl FnOnce(&mut Config) -> Result<(), ConfigError>) {
        let mut next = self.cfg.clone();
        match edit(&mut next).and_then(|()| next.save(&self.config_path)) {
            Ok(()) => self.apply(next).await,
            Err(e) => {
                self.snapshot();
                self.link.send(system_bar(&e.to_string()));
            }
        }
    }

    /// Wingsuit's folder: the config's, where `keys.toml` lives too.
    fn home(&self) -> &Path {
        self.config_path.parent().unwrap_or(Path::new("."))
    }

    /// Keeps or removes a provider's key, then puts it to work. The key is never echoed.
    async fn set_key(&mut self, provider: &str, key: Option<&str>, label: Option<&str>) {
        // Validate account ids before using them as file keys.
        let Some(p) = key_provider(provider) else {
            self.link.send(system_bar(&format!(
                "{provider} is not a provider Wingsuit knows."
            )));
            return;
        };
        // Editing the file cannot replace an environment override.
        if managed_key(p, provider) {
            self.link
                .send(system_bar("This key is set in the environment."));
            return;
        }
        // Keep the saved choices available for rollback until the key write succeeds.
        let mut next = self.cfg.clone();
        // Clear all assignments in one save before a primary id can be reused.
        if label.is_none() && key.is_none_or(|k| k.trim().is_empty()) {
            next.clear_account(provider);
        }
        // A failed settings write must leave the key in place.
        if next != self.cfg
            && let Err(e) = next.save(&self.config_path)
        {
            self.link.send(system_bar(&e.to_string()));
            return;
        }
        // Without a label, retain the existing replace and remove commands.
        let saved = match label {
            // Add and rename keep labels beside their keys.
            Some(name) => crate::keys::edit(self.home(), provider, name, key),
            // A null key without a label removes the account.
            None => crate::keys::save(self.home(), provider, key),
        };
        // A failed edit must not change the live client.
        if let Err(e) = saved {
            tracing::warn!("keys.toml: {e}");
            // Restore the assignments if the key file could not be updated.
            if next != self.cfg
                && let Err(error) = self.cfg.save(&self.config_path)
            {
                tracing::warn!("could not restore model choices: {error}");
                self.apply(next).await;
            }
            self.link.send(system_bar(KEY_NOT_SAVED));
            return;
        }
        // Apply publishes a single snapshot and rebuilds the router for changed slots.
        if next != self.cfg {
            self.apply(next).await;
        // Renaming alone must not reset rate limits or replace live clients.
        } else if key.is_some() || label.is_none() {
            self.rebuild_llm();
        }
    }

    async fn consent(&mut self, cloud: bool) {
        let mut next = self.cfg.clone();
        if cloud {
            // Consent also works with only a named API key.
            if next.models.claude_enabled {
                self.cred = self.credentials.resolve().await;
            }
            // A provider key is enough: its jobs need no Claude sign-in.
            if self.cred.is_none() && crate::keys::load(self.home()).is_empty() {
                self.link.send(system_bar(SIGN_IN_FIRST));
                return;
            }
            next.privacy.cloud_consent = true;
            next.privacy.connected_provider_consent = true;
            next.privacy.local_only = false;
            next.privacy.cloud_consent_asked = true;
        } else if let Err(e) = next.set_key("privacy.cloud_consent", serde_json::Value::Bool(false))
        {
            self.link.send(system_bar(&e.to_string()));
            return;
        } else {
            // "Stay local" is an answer: don't ask again on the next connection.
            next.privacy.cloud_consent_asked = true;
        }
        match next.save(&self.config_path) {
            Ok(()) => self.apply(next).await,
            Err(e) => {
                self.snapshot();
                self.link.send(system_bar(&e.to_string()));
            }
        }
    }

    /// Takes a saved config: tells the pilot, closes or opens the cloud gate, rebuilds the
    /// LLM router and the deciders when their settings changed, and echoes the snapshot.
    async fn apply(&mut self, next: Config) {
        let prev = std::mem::replace(&mut self.cfg, next);
        let cfg = &self.cfg;
        // Close first, so nothing reaches the cloud while the rest is rebuilt.
        self.gate.store(cloud_allowed(cfg), Ordering::SeqCst);
        // Drop cached credentials and pending lookups when disconnecting Claude.
        if !cfg.models.claude_enabled {
            self.cred = None;
            self.cred_present = false;
            // Leave unrelated model refreshes running after Claude is already off.
            if prev.models.claude_enabled {
                self.models_task = None;
            }
        // A settings change can enable cloud access without a consent message.
        } else if cloud_allowed(cfg) && self.cred.is_none() {
            self.cred = self.credentials.resolve().await;
        }
        if prev.models != self.cfg.models || prev.privacy != self.cfg.privacy {
            self.rebuild_llm();
            let cfg = &self.cfg;
            if let Some((quick, pick)) = &self.swaps {
                match http_deciders(cfg) {
                    Ok((q, p)) => {
                        quick.swap(q);
                        pick.swap(p);
                    }
                    Err(e) => {
                        tracing::warn!("model endpoints unusable: {e:#}");
                        let why = e.to_string();
                        quick.swap(Arc::new(Refuse(why.clone())));
                        pick.swap(Arc::new(Refuse(why)));
                    }
                }
            }
        }
        if prev.models.stt != self.cfg.models.stt {
            self.choose_stt();
        }
        let pilot_cfg = Arc::new(PilotConfig {
            headless: self.headless,
            ..pilot_config(&self.cfg)
        });
        self.tell_pilot(PilotEvent::Config(pilot_cfg)).await;
        self.snapshot();
    }

    /// Publishes a new LLM router for the current config and credential. A step already
    /// running keeps the router it started with. An injected router ([`RunOpts::llm`]) stays.
    fn rebuild_llm(&mut self) {
        if self.llm_injected {
            return;
        }
        match build_llm(
            &self.cfg,
            self.cred.clone(),
            &self.credentials,
            &self.gate,
            self.clients.as_ref(),
            self.home(),
            &self.tracer,
        ) {
            Ok(llm) => {
                self.llm.send_replace(llm);
            }
            Err(e) => tracing::warn!("keeping the previous LLM router: {e:#}"),
        }
    }

    /// Answers `models.request`: the lookups run off this loop, and [`Core::looked`] sends the
    /// `models.report`. With the cloud allowed and no credential held, it looks the credentials
    /// up again (as a settings change does), so "Check again" after `ant auth login` puts Claude
    /// to work with no other change; `ant` may take 10 s, so the loop doesn't wait on it. Before
    /// consent nothing runs `ant`. A newer request stops this one's lookups.
    fn models(&mut self, id: u64) {
        // A provider list refresh must not reconnect a removed sign-in.
        let lookup =
            (self.cfg.models.claude_enabled && cloud_allowed(&self.cfg) && self.cred.is_none())
                .then(|| self.credentials.clone());
        let url = self.cfg.models.ollama_url.clone();
        let back = self.looked.clone();
        // The provider report must describe the same keys it checks.
        let (keys, labels) = crate::keys::load_accounts(self.home());
        let allowed = cloud_allowed(&self.cfg);
        let task = tokio::spawn(async move {
            let sign_in = async {
                match &lookup {
                    Some(credentials) => credentials.resolve().await,
                    None => None,
                }
            };
            let (cred, tags, providers) = tokio::join!(
                sign_in,
                ollama_tags::fetch(&url),
                cloud_providers(keys, labels, allowed)
            );
            let (ollama_running, ollama_models) = match tags {
                Ok(tags) => (true, ollama_tags::installed(&tags)),
                Err(_) => (false, Vec::new()),
            };
            let _ = back
                .send(Looked {
                    id,
                    cred,
                    ollama_running,
                    ollama_models,
                    providers,
                })
                .await;
        });
        self.models_task = Some(AbortOnDrop(task.abort_handle()));
    }

    /// Back on the loop: a credential found off it goes to work, while the cloud is still
    /// allowed and none is held; then the report says what the router can use now.
    fn looked(&mut self, l: Looked) {
        if let Some(cred) = l.cred
            && self.cfg.models.claude_enabled
            && cloud_allowed(&self.cfg)
            && self.cred.is_none()
        {
            self.cred = Some(cred);
            self.rebuild_llm();
        }
        self.link.send(CoreMsg::ModelsReport(ModelsReport {
            id: l.id,
            claude: self.claude_state(),
            ollama_running: l.ollama_running,
            ollama_models: l.ollama_models,
            providers: l.providers,
        }));
    }

    /// What the router can use: a credential the core holds, one that only looks present
    /// (offline), or none.
    fn claude_state(&self) -> ClaudeState {
        if self.cred.is_some() {
            ClaudeState::Ready
        } else if self.cfg.models.claude_enabled && self.credentials.present() {
            ClaudeState::Found
        } else {
            ClaudeState::SignedOut
        }
    }
}

/// Send a snapshot on attach, then coalesce board writes for one short frame.
/// The pilot still sends acknowledgments, stops and countdowns directly.
async fn forward_panel(link: ShellLink, mut status: watch::Receiver<PilotStatus>) {
    let mut previous = None;
    loop {
        let panel = status.borrow_and_update().progress_panel();
        if previous.as_ref() != Some(&panel) {
            link.send(CoreMsg::Panel(panel.clone()));
            previous = Some(panel);
        }
        if status.changed().await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// The pilot's id for agent client `client`'s task `task`: clients never share ids.
fn agent_task_id(client: u64, task: &str) -> String {
    format!("{}{task}", agent_prefix(client))
}

/// What every pilot id of agent client `client`'s tasks starts with.
fn agent_prefix(client: u64) -> String {
    format!("agent{client}/")
}

/// Sends agent client `tx` an update whenever its task `task` (the pilot's `id`) changes,
/// until it is done. A client that hangs up first has the task cancelled (that task only):
/// nothing it asked for runs after it is gone.
async fn forward_task(
    tx: mpsc::Sender<AgentUpdate>,
    mut status: tokio::sync::watch::Receiver<PilotStatus>,
    pilot: mpsc::Sender<PilotEvent>,
    id: String,
    task: String,
) {
    let mut sent: Option<(TaskState, usize, usize)> = None;
    loop {
        let update = {
            let s = status.borrow_and_update();
            s.tasks.iter().find(|r| r.id == id).map(|r| {
                let steps = s.agents.iter().map(|a| a.steps.len()).sum::<usize>();
                (
                    (r.state, r.outcomes.len(), steps),
                    AgentUpdate::TaskUpdate {
                        task: task.clone(),
                        state: r.state,
                        outcomes: convert::outcome_lines(&r.outcomes),
                        // Each agent's state, never what it works on: that may be the user's.
                        agents: convert::agent_states(&s),
                    },
                )
            })
        };
        if let Some((key, update)) = update
            && sent != Some(key)
        {
            sent = Some(key);
            if key.0 == TaskState::Done {
                // The last update always goes: the client waits for it.
                let _ = tx.send(update).await;
                return;
            }
            // A full queue drops a progress update; the next change still goes.
            if let Err(mpsc::error::TrySendError::Closed(_)) = tx.try_send(update) {
                break;
            }
        }
        tokio::select! {
            changed = status.changed() => if changed.is_err() { return },
            () = tx.closed() => break,
        }
    }
    let _ = pilot
        .send(PilotEvent::CancelTask {
            task: id,
            t_ns: now_ns(),
        })
        .await;
}

// ---------------------------------------------------------------- swappable parts

/// A decider whose server can change while the pilot holds it.
struct SwapDecider {
    label: &'static str,
    inner: RwLock<Arc<dyn Decider>>,
}

impl SwapDecider {
    fn new(label: &'static str, inner: Arc<dyn Decider>) -> Self {
        Self {
            label,
            inner: RwLock::new(inner),
        }
    }

    fn swap(&self, next: Arc<dyn Decider>) {
        *self.inner.write().unwrap_or_else(|e| e.into_inner()) = next;
    }
}

#[async_trait]
impl Decider for SwapDecider {
    async fn ask(&self, req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
        let inner = self.inner.read().unwrap_or_else(|e| e.into_inner()).clone();
        inner.ask(req).await
    }

    fn name(&self) -> &str {
        self.label
    }
}

/// Stands in for a decider whose endpoint is unusable.
struct Refuse(String);

#[async_trait]
impl Decider for Refuse {
    async fn ask(&self, _req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
        Err(DecideError::Unavailable(self.0.clone()))
    }

    fn name(&self) -> &str {
        "unavailable"
    }
}

// ---------------------------------------------------------------- OCR

/// How long a recognition waits for the shell's `ocr.result`.
pub const OCR_TIMEOUT: Duration = Duration::from_secs(2);

/// OCR through the shell's Vision framework: the PNG goes to a private temp file (mode 0600),
/// the shell gets `ocr.request` with its path and answers `ocr.result`. The file is removed
/// after the reply, after [`OCR_TIMEOUT`] and on any error.
pub struct ShellOcr {
    link: ShellLink,
    dir: PathBuf,
    next: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Vec<TextBox>>>>,
}

impl ShellOcr {
    /// Writes its files under `$TMPDIR`.
    pub fn new(link: ShellLink) -> ShellOcr {
        ShellOcr::in_dir(link, std::env::temp_dir())
    }

    pub fn in_dir(link: ShellLink, dir: PathBuf) -> ShellOcr {
        ShellOcr {
            link,
            dir,
            next: AtomicU64::new(0),
            pending: Mutex::new(HashMap::new()),
        }
    }

    /// Hands a shell reply to its waiting request. False when nothing waits for it (unknown,
    /// answered already or timed out).
    pub fn deliver(&self, request: u64, boxes: Vec<TextBox>) -> bool {
        let tx = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&request);
        tx.is_some_and(|tx| tx.send(boxes).is_ok())
    }

    fn write_private(path: &std::path::Path, png: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        // A leftover from an earlier run with the same pid would make `create_new` fail.
        let _ = std::fs::remove_file(path);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(png)?;
        f.sync_all()
    }
}

/// Removes the request's PNG and its pending entry however the wait ends (reply, timeout,
/// error or a dropped future).
struct OcrCleanup<'a> {
    ocr: &'a ShellOcr,
    request: u64,
    path: PathBuf,
}

impl Drop for OcrCleanup<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        self.ocr
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.request);
    }
}

#[async_trait]
impl Ocr for ShellOcr {
    async fn recognize(
        &self,
        png: &[u8],
        origin: Rect,
    ) -> std::result::Result<Vec<TextBox>, String> {
        let request = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        // The pid keeps two cores (each serving a shell) out of each other's files.
        let path = self
            .dir
            .join(format!("wingsuit-ocr-{}-{request}.png", std::process::id()));
        let cleanup = OcrCleanup {
            ocr: self,
            request,
            path: path.clone(),
        };
        ShellOcr::write_private(&path, png).map_err(|e| format!("writing the OCR image: {e}"))?;
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request, tx);
        self.link.send(CoreMsg::OcrRequest {
            request,
            png_path: path.to_string_lossy().into_owned(),
            origin,
        });
        let res = match tokio::time::timeout(OCR_TIMEOUT, rx).await {
            Ok(Ok(boxes)) => Ok(boxes),
            Ok(Err(_)) => Err("the OCR request was dropped".to_string()),
            Err(_) => Err("the shell did not answer the OCR request in 2 s".to_string()),
        };
        drop(cleanup);
        res
    }
}

/// A cloud client, usable only while `open` is set (the user's cloud consent).
struct CloudGate {
    inner: Arc<dyn LlmClient>,
    open: Arc<AtomicBool>,
}

impl CloudGate {
    fn check(&self) -> Result<(), LlmError> {
        if self.open.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(LlmError::Blocked("cloud consent is off".into()))
        }
    }
}

#[async_trait]
impl LlmClient for CloudGate {
    async fn models(&self) -> Result<Vec<wingsuit_llm::compat::ListedModel>, LlmError> {
        self.check()?;
        self.inner.models().await
    }

    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.check()?;
        self.inner.complete(model, req).await
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: mpsc::Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        self.check()?;
        self.inner.stream(model, req, tx).await
    }

    fn provider(&self) -> &'static str {
        self.inner.provider()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use wingsuit_ears::{EarsError, ScriptedTurn, ScriptedVad};
    use wingsuit_llm::router::LlmRole;

    const REST: Duration = Duration::from_millis(60);

    /// An ears thread that hears speech in every frame, how often its VAD was loaded, and how
    /// many loads may succeed.
    struct RestingEars {
        thread: EarsThread,
        heard: mpsc::Receiver<Heard>,
        loads: Arc<AtomicUsize>,
        _status: watch::Sender<PilotStatus>,
    }

    impl RestingEars {
        fn new(max_loads: usize) -> Self {
            let loads = Arc::new(AtomicUsize::new(0));
            let n = loads.clone();
            let vad = Resting::load(move || {
                if n.fetch_add(1, Ordering::SeqCst) >= max_loads {
                    return Err(EarsError::ModelMissing("silero_vad.onnx".into()));
                }
                Ok(ScriptedVad::new(vec![0.9]))
            })
            .unwrap();
            let ears = Ears::new(
                Box::new(vad),
                Box::new(ScriptedTurn::new(vec![0.9])),
                TurnConfig::default(),
                Tracer::noop(),
            );
            let (status_tx, status) = watch::channel(PilotStatus::default());
            let (thread, heard, _) =
                EarsThread::spawn(ears, status, VoxtralOpts::default(), REST).unwrap();
            Self {
                thread,
                heard,
                loads,
                _status: status_tx,
            }
        }

        fn loads(&self) -> usize {
            self.loads.load(Ordering::SeqCst)
        }

        /// Ten voiced frames from frame `from`: enough to start an utterance.
        fn talk(&self, from: u64) {
            for i in from..from + 10 {
                let _ = self.thread.tx.send(ToEars::Audio(AudioChunk {
                    t_ns: 1_000_000_000 + i * 32_000_000,
                    samples: vec![1; 512],
                }));
            }
        }

        async fn next(&mut self) -> Option<Vec<EarEvent>> {
            match tokio::time::timeout(Duration::from_secs(5), self.heard.recv()).await {
                Ok(Some(Heard::Events { events, .. })) => Some(events),
                Ok(None) => None,
                other => panic!("no events: {:?}", other.is_ok()),
            }
        }
    }

    #[tokio::test]
    async fn the_speech_models_rest_when_the_mic_is_quiet_and_wake_for_the_talk_key() {
        let mut e = RestingEars::new(usize::MAX);
        e.talk(0);
        assert!(matches!(
            e.next().await.unwrap()[..],
            [EarEvent::SpeechStart { .. }]
        ));
        // The turn is still open, however long the silence between chunks: nothing rests.
        tokio::time::sleep(REST * 3).await;
        e.thread.tx.send(ToEars::EndOfAudio).unwrap();
        assert!(matches!(
            e.next().await.unwrap()[..],
            [EarEvent::TurnEnd { .. }]
        ));
        assert_eq!(e.loads(), 1);

        tokio::time::sleep(REST * 4).await;
        e.thread.tx.send(ToEars::Wake).unwrap();
        e.thread.tx.send(ToEars::Wake).unwrap();
        e.talk(1000);
        assert!(matches!(
            e.next().await.unwrap()[..],
            [EarEvent::SpeechStart { .. }]
        ));
        assert_eq!(e.loads(), 2, "one rest, one wake");
    }

    #[tokio::test]
    async fn audio_alone_wakes_the_speech_models() {
        let mut e = RestingEars::new(usize::MAX);
        tokio::time::sleep(REST * 4).await;
        e.talk(0);
        assert!(matches!(
            e.next().await.unwrap()[..],
            [EarEvent::SpeechStart { .. }]
        ));
        assert_eq!(e.loads(), 2);
    }

    /// The core sees the thread end and falls back to final transcripts (`lose_ears`).
    #[tokio::test]
    async fn speech_models_that_will_not_load_again_end_the_ears() {
        let mut e = RestingEars::new(1);
        tokio::time::sleep(REST * 4).await;
        e.talk(0);
        assert!(e.next().await.is_none());
    }

    fn router_for(cfg: &Config, keys: &[(&'static str, &str)]) -> LlmRouter {
        let keys = keys
            .iter()
            .map(|(p, k)| (p.to_string(), k.to_string()))
            .collect();
        let local: Arc<dyn LlmClient> = Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![]));
        let router = LlmRouter::new(llm_config(cfg), None, local, cloud_allowed(cfg));
        with_providers(router, cfg, &keys, &Arc::new(AtomicBool::new(true)))
    }

    /// A role set to another provider's model runs there when that provider has a key, with
    /// cloud consent; without the key or the consent it runs on this Mac.
    #[test]
    fn a_role_on_another_provider_runs_there_only_with_its_key_and_consent() {
        let mut cfg = Config::default();
        cfg.privacy.cloud_consent = true;
        cfg.privacy.local_only = false;
        cfg.models.llm_reason = "openrouter:google/gemini-3.5-flash".into();
        let r = router_for(&cfg, &[("openrouter", "sk-or-1"), ("xai", "xai-1")]);
        let (client, model) = r.pick(LlmRole::Reason);
        assert_eq!(
            (client.provider(), model.as_str()),
            ("openrouter", "google/gemini-3.5-flash")
        );
        assert!(!router_for(&cfg, &[("xai", "xai-1")]).uses_cloud_for(LlmRole::Reason));
        cfg.privacy.local_only = true;
        assert!(!router_for(&cfg, &[("openrouter", "sk-or-1")]).uses_cloud_for(LlmRole::Reason));
    }

    /// Account prefixes keep Console keys separate from each other and from sign-in.
    #[test]
    fn console_keys_route_by_account_without_enabling_the_claude_login() {
        let mut cfg = Config::default();
        cfg.privacy.cloud_consent = true;
        cfg.privacy.local_only = false;
        cfg.models.llm_plan = "openai:gpt".into();
        cfg.models.llm_reason = "anthropic-api#work:claude-opus-5-5:fast".into();
        cfg.models.llm_deep = "anthropic-api:claude-haiku-5-5".into();
        cfg.set_key("models.claude_enabled", serde_json::json!(false))
            .unwrap();
        assert!(cfg.models.llm_backup.is_empty());
        // Selecting the work key must never fall back to the personal key.
        let keys = [
            ("anthropic-api", "personal"),
            ("anthropic-api#work", "work"),
        ];
        let router = router_for(&cfg, &keys);
        let (client, model) = router.pick(LlmRole::Reason);
        assert_eq!(client.provider(), "anthropic");
        assert_eq!(model, "claude-opus-5-5:fast");
        assert_eq!(router.pick(LlmRole::Deep).1, "claude-haiku-5-5");
        assert_eq!(router.deep_effort(), Some(wingsuit_llm::Effort::Low));
        assert!(!router.uses_cloud_for(LlmRole::Plan));
        assert!(!account_allowed(&cfg, "anthropic"));
        assert!(!router_for(&cfg, &keys[..1]).uses_cloud_for(LlmRole::Reason));
        cfg.privacy.local_only = true;
        assert!(!router_for(&cfg, &keys).uses_cloud());
    }

    #[test]
    fn older_cloud_consent_only_covers_selected_providers() {
        let mut cfg = Config::default();
        cfg.privacy.cloud_consent = true;
        cfg.privacy.local_only = false;
        cfg.models.llm_reason = "openrouter:reason".into();
        assert!(account_allowed(&cfg, "openrouter"));
        assert!(!account_allowed(&cfg, "openrouter#other"));
        assert!(account_allowed(&cfg, "anthropic"));
        assert!(!router_for(&cfg, &[("xai", "key")]).uses_cloud());
        cfg.privacy.connected_provider_consent = true;
        assert!(router_for(&cfg, &[("xai", "key")]).uses_cloud());
        cfg.set_key("privacy.cloud_consent", serde_json::json!(false))
            .unwrap();
        assert!(!cfg.privacy.connected_provider_consent);
        assert!(!router_for(&cfg, &[("xai", "key")]).uses_cloud());
    }

    #[test]
    fn only_the_real_desktop_opens_web_pages() {
        assert!(web_opener(&DriverChoice::Cua).is_some());
        let fake = DriverChoice::Fake(Arc::new(FakeDriver::default()));
        assert!(web_opener(&fake).is_none());
    }

    #[test]
    fn only_the_real_desktop_has_its_folders_reached() {
        assert!(file_finder(&DriverChoice::Cua).is_some());
        let fake = DriverChoice::Fake(Arc::new(FakeDriver::default()));
        assert!(file_finder(&fake).is_none());
    }

    #[tokio::test]
    async fn cloud_gate_refuses_once_consent_is_withdrawn() {
        let fake = Arc::new(wingsuit_llm::fake::FakeLlm::new(vec![]));
        let open = Arc::new(AtomicBool::new(false));
        let gate = CloudGate {
            inner: fake.clone(),
            open: open.clone(),
        };
        let req = LlmRequest {
            system: String::new(),
            messages: Vec::new(),
            max_tokens: 16,
            effort: None,
            json_schema: None,
        };
        assert!(matches!(
            gate.complete("m", &req).await,
            Err(LlmError::Blocked(_))
        ));
        assert!(fake.requests().is_empty(), "nothing reached the client");
    }

    #[test]
    fn only_the_shell_serving_core_uses_the_shared_cua_socket() {
        assert_eq!(cua_socket(true), "cua.sock");
        let own = cua_socket(false);
        assert_ne!(own, "cua.sock");
        assert!(own.contains(&std::process::id().to_string()));
    }

    #[test]
    fn endpoints_checked_only_in_local_only_mode() {
        let mut cfg = Config::default();
        assert!(check_endpoints(&cfg).is_ok());
        cfg.models.quick_endpoint = "http://[::ffff:8.8.8.8]:8080/v1/systemone".into();
        assert!(check_endpoints(&cfg).is_err());
        cfg.privacy.cloud_consent = true;
        cfg.privacy.local_only = false;
        assert!(check_endpoints(&cfg).is_ok());
    }

    /// A loopback API that rejects `Bearer old` as expired and answers anything else.
    async fn api_with_an_expired_token() -> wiremock::MockServer {
        use wiremock::matchers::{header, method};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(header("authorization", "Bearer old"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "content": [{"type": "text", "text": "ok"}],
                "stop_reason": "end_turn"
            })))
            .mount(&server)
            .await;
        server
    }

    /// The router's cloud client, asked once, starting from the expired token.
    async fn ask_with_an_expired_token(
        gate_open: bool,
    ) -> (Result<LlmResponse, LlmError>, usize, usize) {
        let server = api_with_an_expired_token().await;
        let lookups = Arc::new(AtomicUsize::new(0));
        let credentials = CredentialChoice::Counting(
            HashMap::from([("ANTHROPIC_AUTH_TOKEN".to_string(), "new".to_string())]),
            lookups.clone(),
        );
        let client = cloud_client(
            Url::parse(&server.uri()).unwrap(),
            Credential::Bearer("old".into()),
            &credentials,
            &Arc::new(AtomicBool::new(gate_open)),
        );
        let req = LlmRequest {
            system: String::new(),
            messages: vec![wingsuit_llm::LlmMessage {
                role: wingsuit_llm::Role::User,
                parts: vec![wingsuit_llm::Part::Text("hi".into())],
            }],
            max_tokens: 16,
            effort: None,
            json_schema: None,
        };
        let got = client.complete("claude-haiku-5-5", &req).await;
        let requests = server.received_requests().await.unwrap().len();
        (got, lookups.load(Ordering::SeqCst), requests)
    }

    #[tokio::test]
    async fn the_cloud_client_looks_an_expired_token_up_again() {
        let (got, lookups, requests) = ask_with_an_expired_token(true).await;
        assert_eq!(got.unwrap().text, "ok");
        assert_eq!((lookups, requests), (1, 2));
    }

    #[tokio::test]
    async fn an_expired_token_is_not_looked_up_once_the_cloud_is_off() {
        let (got, lookups, requests) = ask_with_an_expired_token(false).await;
        assert!(matches!(got, Err(LlmError::Status(401, _))), "{got:?}");
        assert_eq!((lookups, requests), (0, 1));
    }

    #[test]
    fn a_lookup_that_outlasts_consent_gives_nothing() {
        let open = Arc::new(AtomicBool::new(true));
        let during = open.clone();
        let source = while_open(open.clone(), move || {
            during.store(false, Ordering::SeqCst);
            Some(Credential::Bearer("t".into()))
        });
        assert_eq!(source(), None);
    }

    #[test]
    fn credentials_from_env_never_run_ant() {
        let none = CredentialChoice::Env(HashMap::new());
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        assert_eq!(rt.block_on(none.resolve()), None);
        let some = CredentialChoice::Env(HashMap::from([(
            "ANTHROPIC_API_KEY".to_string(),
            "k".to_string(),
        )]));
        assert_eq!(
            rt.block_on(some.resolve()),
            Some(Credential::ApiKey("k".into()))
        );
    }
}
