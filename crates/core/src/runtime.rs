//! The running core: the shell socket, the ears, the decide router, the LLM router, the driver
//! and the pilot, wired together.
//!
//! One loop owns everything that changes: the config, the ears and the shell's utterance
//! numbers. It reads what the shell (or a headless source, through [`Runtime::push_shell`])
//! sends, maps it to pilot events, and answers settings and consent itself.
//!
//! **Privacy.** In local-only mode a non-loopback picker or quick endpoint refuses to start,
//! and the LLM router gets no Anthropic client. The Anthropic client exists only with cloud
//! consent and credentials, and it sits behind a gate that closes the moment consent is
//! withdrawn, so a router built earlier can never reach the cloud afterwards.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinHandle};
use url::Url;
use wingsuit_decide::{
    DecideError, Decider, HttpDecider, Router, SystemOneRequest, SystemOneResponse,
};
use wingsuit_ears::models::{silero_path, smart_turn_path};
use wingsuit_ears::{EarEvent, Ears, SileroVad, SmartTurn, TurnConfig, TurnModel, Vad};
use wingsuit_hands::Driver;
use wingsuit_hands::cua::{CuaMcpDriver, find_binary};
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::anthropic::AnthropicClient;
use wingsuit_llm::credentials::{self, Credential};
use wingsuit_llm::ollama::OllamaClient;
use wingsuit_llm::router::LlmRouter;
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, policy};
use wingsuit_pilot::copy;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::pilot::{Pilot, PilotDeps, PilotHandle};
use wingsuit_pilot::status::PilotStatus;
use wingsuit_pilot::ui::UiOut;
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::{BarKind, BarState, CoreMsg, ShellMsg};
use wingsuit_trace::{MemorySink, SqliteSink, Tracer, names};

use crate::config::{Config, ConfigError, is_loopback_url};
use crate::convert::{cloud_allowed, llm_config, pilot_config};
use crate::link::{Inbound, ShellLink};
use crate::{doctor, paths, server};

/// The bar when Silero or Smart Turn can't be loaded.
pub const SPEECH_MODELS_MISSING: &str = "Speech models are missing. Run wingsuit models fetch.";
/// The bar when the user consents to the cloud with no credentials.
pub const SIGN_IN_FIRST: &str = "Sign in first: run ant auth login.";
/// The Anthropic API origin.
pub const ANTHROPIC_API: &str = "https://api.anthropic.com";
/// The embedded cua-driver daemon's socket, in the core's home.
pub const CUA_SOCKET: &str = "cua.sock";
/// Headless events buffered before [`Runtime::push_shell`] waits.
const PUSH_CAPACITY: usize = 1024;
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
    /// Like `Env`, and counts the full lookups ([`CredentialChoice::resolve`]) (tests).
    Counting(HashMap<String, String>, Arc<AtomicUsize>),
}

impl CredentialChoice {
    /// The credential, if any. `Resolve` may run `ant` for up to 10 s, off the async threads.
    pub async fn resolve(&self) -> Option<Credential> {
        match self {
            CredentialChoice::Resolve => tokio::task::spawn_blocking(credentials::resolve)
                .await
                .ok()
                .flatten(),
            CredentialChoice::Env(vars) => {
                credentials::resolve_with(|k| vars.get(k).cloned(), |_, _| None)
            }
            CredentialChoice::Counting(vars, n) => {
                n.fetch_add(1, Ordering::SeqCst);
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
        }
    }

    /// The full lookup only when the cloud is allowed; otherwise nothing, so nothing can
    /// leave loopback before consent.
    pub async fn resolve_if_allowed(&self, cfg: &Config) -> Option<Credential> {
        if cloud_allowed(cfg) {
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
    /// `None` builds the router from the config and the credentials.
    pub llm: Option<Arc<LlmRouter>>,
    pub trace: TraceChoice,
    pub ears: EarsChoice,
    pub credentials: CredentialChoice,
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
            trace: TraceChoice::Sqlite,
            ears: EarsChoice::Models,
            credentials: CredentialChoice::Resolve,
        }
    }
}

// ---------------------------------------------------------------- runtime

pub struct Runtime {
    pilot: PilotHandle,
    link: ShellLink,
    push: mpsc::Sender<Inbound>,
    core: JoinHandle<()>,
    server: Option<JoinHandle<()>>,
    cua: Option<Arc<CuaMcpDriver>>,
    tracer: Tracer,
    llm: Arc<RwLock<Arc<LlmRouter>>>,
}

impl Runtime {
    /// Starts everything. Refuses a non-loopback picker or quick endpoint in local-only mode
    /// before anything is built.
    pub async fn start(cfg: Config, opts: RunOpts) -> Result<Runtime> {
        check_endpoints(&cfg)?;
        cfg.validate().context("config")?;
        let home = paths::home();
        paths::ensure_dirs_in(&home).context("creating the Wingsuit directory")?;

        let tracer = match opts.trace {
            TraceChoice::Sqlite => {
                let sink = SqliteSink::open(&home.join("traces.db")).context("traces.db")?;
                Tracer::new(run_id(), Arc::new(sink))
            }
            TraceChoice::Memory(sink) => Tracer::new(run_id(), sink),
        };

        // Before consent, only an offline look: `ant` can refresh a token over the network.
        let cred = opts.credentials.resolve_if_allowed(&cfg).await;
        let cred_present = cred.is_some() || opts.credentials.present();
        let gate = Arc::new(AtomicBool::new(cloud_allowed(&cfg)));
        let llm = match opts.llm {
            Some(llm) => llm,
            None => build_llm(&cfg, cred.clone(), &gate)?,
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

        let (driver, cua): (Arc<dyn Driver>, _) = match opts.driver {
            DriverChoice::Fake(d) => (d, None),
            DriverChoice::Cua => {
                let binary = find_binary()
                    .context("cua-driver is not installed. Run ./install.sh to install 0.76.3")?;
                let d = Arc::new(
                    CuaMcpDriver::start(binary, home.join(cua_socket(opts.socket.is_some())))
                        .await
                        .context("starting the embedded cua-driver daemon")?,
                );
                (d.clone() as Arc<dyn Driver>, Some(d))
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

        let router = Arc::new(Router::new(quick, pick, tracer.clone()));
        let pilot = Pilot::spawn(PilotDeps {
            driver,
            router,
            ui: Arc::new(link.clone()) as Arc<dyn UiOut>,
            tracer: tracer.clone(),
            cfg: Arc::new(pilot_config(&cfg)),
            llm: Some(llm.clone()),
        });

        let llm = Arc::new(RwLock::new(llm));
        let (push, push_rx) = mpsc::channel(PUSH_CAPACITY);
        let core = Core {
            cfg,
            config_path: home.join("config.toml"),
            link: link.clone(),
            pilot: pilot.tx.clone(),
            status: pilot.status.clone(),
            tracer: tracer.clone(),
            ears,
            ears_missing,
            missing_shown: false,
            credentials: opts.credentials,
            cred,
            cred_present,
            gate,
            llm: llm.clone(),
            swaps,
            seen: BTreeSet::new(),
            shell_utterance: None,
            doctor: Arc::new(Mutex::new(DoctorRuns::default())),
            doctor_task: None,
        };
        let core = tokio::spawn(core.run(inbound, push_rx));

        Ok(Runtime {
            pilot,
            link,
            push,
            core,
            server,
            cua,
            tracer,
            llm,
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

    /// The LLM router as of the latest settings. The pilot keeps the one it started with,
    /// whose cloud client closes when consent is withdrawn.
    pub fn llm(&self) -> Arc<LlmRouter> {
        self.llm.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Hands the core an event as if the shell had sent it (headless sources: files, `do`).
    pub async fn push_shell(&self, ev: Inbound) {
        let _ = self.push.send(ev).await;
    }

    /// Stops the pilot, the shell socket and the cua-driver daemon, and flushes the traces.
    pub async fn shutdown(self) {
        let Runtime {
            pilot,
            core,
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

/// In local-only mode the picker and quick endpoints must be loopback, by the config's own
/// rule and the LLM crate's policy, both on the raw config string as `url` parses it.
fn check_endpoints(cfg: &Config) -> Result<()> {
    if !cfg.privacy.local_only {
        return Ok(());
    }
    for (key, raw) in [
        ("models.picker_endpoint", &cfg.models.picker_endpoint),
        ("models.quick_endpoint", &cfg.models.quick_endpoint),
    ] {
        let loopback = is_loopback_url(raw)
            && Url::parse(raw).is_ok_and(|u| policy::check_url(&u, true).is_ok());
        if !loopback {
            return Err(ConfigError::NotLoopback { key: key.into() }.into());
        }
    }
    Ok(())
}

/// `(quick, pick)` HTTP deciders for the config's endpoints. One decider serves both when
/// they are the same server and model.
fn http_deciders(cfg: &Config) -> Result<(Arc<dyn Decider>, Arc<dyn Decider>)> {
    check_endpoints(cfg)?;
    let m = &cfg.models;
    let timeout = Duration::from_millis(u64::from(m.decide_timeout_ms) * 2);
    let key = std::env::var("KEV_API_KEY").ok().filter(|k| !k.is_empty());
    let make = |what: &str, raw: &str, model: &str| -> Result<Arc<dyn Decider>> {
        let url =
            Url::parse(raw).with_context(|| format!("models.{what}_endpoint is not a URL"))?;
        Ok(Arc::new(HttpDecider::new(
            url,
            model.to_string(),
            timeout,
            key.clone(),
        )))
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
    gate: &Arc<AtomicBool>,
) -> Result<Arc<LlmRouter>> {
    let ollama_url =
        Url::parse(&cfg.models.ollama_url).context("models.ollama_url is not a URL")?;
    let ollama: Arc<dyn LlmClient> = Arc::new(OllamaClient::new(ollama_url, None));
    let use_cloud = cloud_allowed(cfg);
    let anthropic = match cred {
        Some(cred) if use_cloud => {
            let base = Url::parse(ANTHROPIC_API).expect("constant URL");
            Some(Arc::new(CloudGate {
                inner: Arc::new(AnthropicClient::new(base, cred, false)),
                open: gate.clone(),
            }) as Arc<dyn LlmClient>)
        }
        _ => None,
    };
    Ok(Arc::new(LlmRouter::new(
        llm_config(cfg),
        anthropic,
        ollama,
        use_cloud,
    )))
}

async fn load_ears(tracer: Tracer) -> Result<Ears> {
    tokio::task::spawn_blocking(move || -> Result<Ears> {
        let vad = SileroVad::load(&silero_path())?;
        let turn = SmartTurn::load(&smart_turn_path())?;
        Ok(Ears::new(
            Box::new(vad),
            Box::new(turn),
            TurnConfig::default(),
            tracer,
        ))
    })
    .await?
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
    })
}

// ---------------------------------------------------------------- the loop

struct Core {
    cfg: Config,
    config_path: PathBuf,
    link: ShellLink,
    pilot: mpsc::Sender<PilotEvent>,
    status: tokio::sync::watch::Receiver<PilotStatus>,
    tracer: Tracer,
    ears: Option<Ears>,
    /// `EarsChoice::Models` and the models did not load.
    ears_missing: bool,
    /// The missing-models bar was shown for audio already.
    missing_shown: bool,
    credentials: CredentialChoice,
    /// Resolved only once the cloud is allowed (see [`CredentialChoice::resolve_if_allowed`]).
    cred: Option<Credential>,
    /// Credentials look present (found offline): ask for consent on connect.
    cred_present: bool,
    /// Open while the cloud is allowed.
    gate: Arc<AtomicBool>,
    llm: Arc<RwLock<Arc<LlmRouter>>>,
    /// The config-built deciders, swapped when their settings change.
    swaps: Option<(Arc<SwapDecider>, Arc<SwapDecider>)>,
    /// Utterances that had their first partial.
    seen: BTreeSet<u64>,
    /// The utterance the shell is transcribing, from its latest transcript.
    shell_utterance: Option<u64>,
    /// `doctor.request` runs (see [`Core::doctor`]).
    doctor: Arc<Mutex<DoctorRuns>>,
    /// The running doctor task, stopped when the loop stops.
    doctor_task: Option<AbortOnDrop>,
}

/// The doctor's runs for `doctor.request`: one at a time, off the loop.
#[derive(Default)]
struct DoctorRuns {
    running: bool,
    /// Requested while a run was going: one more run, with the config as of that request.
    again: Option<Config>,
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
        }
    }
}

async fn recv(rx: &mut Option<mpsc::Receiver<Inbound>>) -> Option<Inbound> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

impl Core {
    async fn run(
        mut self,
        mut inbound: Option<mpsc::Receiver<Inbound>>,
        push: mpsc::Receiver<Inbound>,
    ) {
        let mut push = Some(push);
        // Runs until both sources are gone (or the task is aborted by `shutdown`).
        while inbound.is_some() || push.is_some() {
            let ev = tokio::select! {
                ev = recv(&mut inbound) => match ev {
                    Some(ev) => ev,
                    None => {
                        inbound = None;
                        continue;
                    }
                },
                ev = recv(&mut push) => match ev {
                    Some(ev) => ev,
                    None => {
                        push = None;
                        continue;
                    }
                },
            };
            self.handle(ev).await;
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
                self.snapshot();
                let privacy = &self.cfg.privacy;
                if self.cred_present && !privacy.cloud_consent && !privacy.cloud_consent_asked {
                    self.link.send(CoreMsg::ConsentRequest {
                        text: copy::CONSENT.to_string(),
                    });
                }
                if self.ears_missing {
                    self.link.send(system_bar(SPEECH_MODELS_MISSING));
                }
            }
            Inbound::Disconnected => {}
            Inbound::Audio(chunk) => self.audio(&chunk).await,
            Inbound::Msg(msg) => self.msg(msg).await,
        }
    }

    async fn audio(&mut self, chunk: &AudioChunk) {
        let Some(ears) = self.ears.as_mut() else {
            if self.ears_missing && !self.missing_shown {
                self.missing_shown = true;
                self.link.send(system_bar(SPEECH_MODELS_MISSING));
            }
            return;
        };
        ears.set_busy(self.status.borrow().busy);
        let events = ears.push(chunk);
        let ears_utterance = ears.utterance();
        for ev in events {
            match ev {
                EarEvent::SpeechStart { t_ns } => {
                    self.tell_pilot(PilotEvent::SpeechStart { t_ns }).await;
                }
                EarEvent::TurnEnd { t_ns, forced, .. } => {
                    self.tell_pilot(PilotEvent::TurnEnd { t_ns, forced }).await;
                    self.link.send(CoreMsg::SttFinalize {
                        utterance: self.shell_utterance.unwrap_or(ears_utterance),
                        through_ns: t_ns,
                    });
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

    async fn msg(&mut self, msg: ShellMsg) {
        let ev = match msg {
            ShellMsg::TranscriptPartial {
                utterance,
                text,
                t_ns,
            } => {
                self.shell_utterance = Some(utterance);
                if self.seen.insert(utterance) {
                    if self.seen.len() > SEEN_UTTERANCES {
                        self.seen.pop_first();
                    }
                    self.mark(names::STT_FIRST_PARTIAL, t_ns, utterance);
                }
                self.mark(names::STT_PARTIAL, t_ns, utterance);
                PilotEvent::Partial {
                    utterance,
                    text,
                    t_ns,
                }
            }
            ShellMsg::TranscriptFinal {
                utterance,
                text,
                t_ns,
            } => {
                self.shell_utterance = Some(utterance);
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
                return;
            }
            ShellMsg::UserTyped { text, t_ns } => PilotEvent::Typed { text, t_ns },
            ShellMsg::Hotkey { action, t_ns } => PilotEvent::Hotkey { action, t_ns },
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
            ShellMsg::UiResume { agent } => PilotEvent::Resume { agent },
            ShellMsg::UiStuck { agent, reply } => PilotEvent::Stuck { agent, reply },
            ShellMsg::UiConsent { cloud } => return self.consent(cloud).await,
            ShellMsg::SettingsSet { key, value } => return self.set(&key, value).await,
            // The server answers hello; OCR results have no reader yet.
            ShellMsg::Hello { .. } | ShellMsg::OcrResult { .. } => return,
            ShellMsg::DoctorRequest {} => return self.doctor(),
        };
        self.tell_pilot(ev).await;
    }

    /// Answers `doctor.request` with a `doctor.report`, off this loop: the checks can take
    /// seconds (cua-driver up to 25 s). Requests coalesce: while a run is going, any number of
    /// requests make exactly one more run after it, so cua-driver is never started twice at once.
    fn doctor(&mut self) {
        {
            let mut runs = self.doctor.lock().unwrap_or_else(|e| e.into_inner());
            if runs.running {
                runs.again = Some(self.cfg.clone());
                return;
            }
            runs.running = true;
        }
        let runs = self.doctor.clone();
        let link = self.link.clone();
        let creds = self.credentials.clone();
        let mut cfg = self.cfg.clone();
        let task = tokio::spawn(async move {
            let _reset = DoctorReset(runs.clone());
            loop {
                let report = doctor::run_with(&cfg, &creds).await;
                link.send(CoreMsg::Doctor {
                    checks: report.checks.iter().map(Into::into).collect(),
                });
                let mut state = runs.lock().unwrap_or_else(|e| e.into_inner());
                match state.again.take() {
                    Some(next) => cfg = next,
                    None => {
                        state.running = false;
                        return;
                    }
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
        let mut next = self.cfg.clone();
        let applied = next.set_key(key, value).and_then(|()| {
            // The General checkbox answers the consent question too.
            if key == "privacy.cloud_consent" {
                next.privacy.cloud_consent_asked = true;
            }
            next.save(&self.config_path)
        });
        match applied {
            Ok(()) => self.apply(next).await,
            Err(e) => {
                self.snapshot();
                self.link.send(system_bar(&e.to_string()));
            }
        }
    }

    async fn consent(&mut self, cloud: bool) {
        let mut next = self.cfg.clone();
        if cloud {
            self.cred = self.credentials.resolve().await;
            if self.cred.is_none() {
                self.link.send(system_bar(SIGN_IN_FIRST));
                return;
            }
            next.privacy.cloud_consent = true;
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
        // The cloud just became allowed without a consent message (a settings change): look the
        // credentials up now, never earlier.
        if cloud_allowed(cfg) && self.cred.is_none() {
            self.cred = self.credentials.resolve().await;
        }
        let cfg = &self.cfg;
        if prev.models != cfg.models || prev.privacy != cfg.privacy {
            match build_llm(cfg, self.cred.clone(), &self.gate) {
                Ok(llm) => *self.llm.write().unwrap_or_else(|e| e.into_inner()) = llm,
                Err(e) => tracing::warn!("keeping the previous LLM router: {e:#}"),
            }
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
        let pilot_cfg = Arc::new(pilot_config(&self.cfg));
        self.tell_pilot(PilotEvent::Config(pilot_cfg)).await;
        self.snapshot();
    }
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

/// The Anthropic client, usable only while `open` is set (the user's cloud consent).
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
