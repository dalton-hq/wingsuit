//! Task 32: the runtime wires the shell socket, ears, the decide router, the pilot and the
//! driver together.
//!
//! Hermetic: a `FakeShell` on a real Unix socket in a short `/tmp` dir, a `FakeDriver`, a
//! `FakeDecider` and scripted ears. No cua-driver, no model servers, no network, no mic.
//! `WINGSUIT_HOME` (and `WINGSUIT_MODELS_DIR`) are process-wide, so every test holds [`ENV`].

#[path = "support/clicker.rs"]
mod clicker;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use wingsuit_core::config::Config;
use wingsuit_core::link::Inbound;
use wingsuit_core::runtime::{
    CredentialChoice, DriverChoice, EarsChoice, LlmClients, RunOpts, Runtime, TraceChoice,
};
use wingsuit_core::testing::FakeShell;
use wingsuit_decide::{
    Answer, DecideError, Decider, FakeDecider, Question, SystemOneRequest, SystemOneResponse,
};
use wingsuit_ears::{ScriptedTurn, ScriptedVad};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_pilot::copy;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::{
    BarKind, ClaudeState, CoreMsg, HotkeyAction, Mark, ModelsReport, NoFields, OllamaModel,
    ProviderState, Secret, ShellMsg, TaskOverrides, UiIntentKind,
};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::MemorySink;

/// Models that cannot be reached: every request fails.
fn unreachable_llm() -> Option<LlmClients> {
    Some(LlmClients {
        anthropic: Arc::new(wingsuit_llm::fake::FakeLlm::new(Vec::new())),
        ollama: Arc::new(wingsuit_llm::fake::FakeLlm::new(Vec::new())),
    })
}

/// The fake planner on this Mac ([`clicker::Clicker`]); the cloud client refuses, so no path
/// may reach a real model.
fn no_llm() -> Option<LlmClients> {
    Some(LlmClients {
        anthropic: Arc::new(wingsuit_llm::fake::FakeLlm::new(Vec::new())),
        ollama: clicker::Clicker::new("Reply"),
    })
}

const T: Duration = Duration::from_secs(5);

/// Serializes the tests: they set process-wide environment variables.
static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ---------------------------------------------------------------- fixture

const MAIL: WindowRef = WindowRef {
    pid: 1,
    window_id: 2,
};

fn el(idx: u32, role: &str, label: &str, x: f64) -> Element {
    Element {
        selected: false,
        idx,
        token: format!("s1:{idx}"),
        role: role.into(),
        label: label.into(),
        value: None,
        frame: Rect {
            x,
            y: 20.0,
            w: 80.0,
            h: 24.0,
        },
        enabled: true,
        focused: false,
        path: format!("0/{idx}"),
        secure: false,
    }
}

fn mail() -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: MAIL,
            app_name: "Mail".into(),
            bundle_id: "com.apple.mail".into(),
            title: "Re: Thursday".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            other_desktop: false,
            focused: true,
        },
        elements: vec![
            el(0, "AXButton", "Save draft", 100.0),
            el(1, "AXButton", "Send", 200.0),
            el(2, "AXButton", "Reply", 300.0),
            el(3, "AXButton", "Flag", 400.0),
        ],
        t_ns: 1,
    }
}

fn label_of(token: &str) -> String {
    mail()
        .elements
        .into_iter()
        .find(|e| e.token == token)
        .map(|e| e.label)
        .unwrap_or_else(|| token.to_string())
}

fn choice(criteria: &wingsuit_decide::wire::Criteria, best: &str, p: f32) -> Answer {
    let rest = if criteria.len() > 1 {
        (1.0 - p) / (criteria.len() - 1) as f32
    } else {
        0.0
    };
    Answer::Choice {
        best: best.to_string(),
        probs: criteria
            .keys()
            .map(|k| (k.clone(), if k == best { p } else { rest.min(p - 0.01) }))
            .collect(),
    }
}

/// A picker that understands one request: "click reply".
fn respond(req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
    let mut answers = BTreeMap::new();
    for (id, q) in &req.questions {
        let a = match (id.as_str(), q) {
            ("element", Question::Choice { criteria, .. }) => {
                let best = criteria
                    .iter()
                    .find(|(_, line)| line.contains("\"Reply\""))
                    .map(|(k, _)| k.clone())
                    .unwrap_or_else(|| criteria.keys().next().unwrap().clone());
                choice(criteria, &best, 0.95)
            }
            ("action", Question::Choice { criteria, .. }) => choice(criteria, "click", 0.95),
            ("kind", Question::Choice { criteria, .. }) => choice(criteria, "command", 0.9),
            (_, Question::Choice { criteria, .. }) => {
                choice(criteria, &criteria.keys().next().unwrap().clone(), 0.9)
            }
            ("for_me", Question::Noul { .. }) => Answer::Noul { yes: 0.9 },
            (_, Question::Noul { .. }) => Answer::Noul { yes: 0.1 },
            (_, Question::Score { criteria, .. }) => Answer::Score {
                best: 1,
                probs: (0..criteria.len())
                    .map(|i| if i == 1 { 0.8 } else { 0.05 })
                    .collect(),
            },
        };
        answers.insert(id.clone(), a);
    }
    Ok(SystemOneResponse {
        answers,
        server_ms: None,
    })
}

struct Env {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    home: tempfile::TempDir,
}

impl Env {
    fn socket(&self) -> PathBuf {
        self.home.path().join("core.sock")
    }
    fn config_path(&self) -> PathBuf {
        self.home.path().join("config.toml")
    }
}

/// Takes the env lock and points `WINGSUIT_HOME` at a fresh short dir.
async fn env() -> Env {
    let guard = ENV.lock().await;
    let home = tempfile::Builder::new()
        .prefix("wsrt-")
        .tempdir_in("/tmp")
        .unwrap();
    // SAFETY: every test that touches the environment holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    Env {
        _guard: guard,
        home,
    }
}

struct Rig {
    driver: Arc<FakeDriver>,
    sink: Arc<MemorySink>,
    opts: RunOpts,
}

fn rig(socket: Option<PathBuf>, ears: EarsChoice) -> Rig {
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(mail());
    driver.set_apps(vec!["Mail".into()]);
    let decider = Arc::new(FakeDecider::new(respond)) as Arc<dyn Decider>;
    let sink = Arc::new(MemorySink::new());
    let opts = RunOpts {
        socket,
        driver: DriverChoice::Fake(driver.clone()),
        deciders: Some((decider.clone(), decider)),
        llm: None,
        llm_clients: no_llm(),
        trace: TraceChoice::Memory(sink.clone()),
        ears,
        credentials: CredentialChoice::Env(HashMap::new()),
        headless: false,
        voxtral: Default::default(),
    };
    Rig { driver, sink, opts }
}

fn clicks(driver: &FakeDriver) -> Vec<String> {
    driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { target, .. } => Some(label_of(&target.token)),
            _ => None,
        })
        .collect()
}

async fn until(cond: impl Fn() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + T;
    while tokio::time::Instant::now() < deadline {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    cond()
}

async fn connect(env: &Env) -> FakeShell {
    let mut shell = FakeShell::connect(env.socket()).await.unwrap();
    shell.hello().await.unwrap();
    shell
}

fn is_settings(m: &CoreMsg) -> bool {
    matches!(m, CoreMsg::Settings { .. })
}

fn countdown_of(m: &CoreMsg) -> Option<u64> {
    match m {
        CoreMsg::Settings { settings } => settings["safety"]["countdown_ms"].as_u64(),
        _ => None,
    }
}

// ---------------------------------------------------------------- tests

/// Ask-field words are a goal for the agent, never text for the focused
/// field. When the model cannot be reached, the agent says so and stops.
#[tokio::test]
async fn the_ask_field_preserves_task_intent_over_the_shell_socket() {
    let env = env().await;
    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    r.opts.llm_clients = unreachable_llm();
    let mut inbox = mail();
    let mut editor = el(7, "AXTextArea", "Draft", 500.);
    editor.focused = true;
    editor.value = Some("Unsent draft".into());
    inbox.elements.push(editor);
    // Nothing is in front. The agent would start in the first usable window; with no model
    // it says so and stops.
    let mut behind = inbox.clone();
    behind.info.focused = false;
    r.driver.add_window(behind);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    shell
        .send(ShellMsg::UserTask {
            text: "Resequence the illustrations".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    let refused = shell
        .recv_until(
            |msg| matches!(msg, CoreMsg::Bar(b) if b.kind == BarKind::Waiting && b.text == copy::DRIVE_NO_MODEL),
            T,
        )
        .await;
    assert!(refused.is_some());
    assert!(rt.pilot().idle(T).await);
    shell
        .send(ShellMsg::UserDismiss { t_ns: now_ns() })
        .await
        .unwrap();
    shell.recv_until(
        |msg| matches!(msg, CoreMsg::Bar(b) if matches!(b.kind, BarKind::Idle | BarKind::Listening)),
        T,
    ).await.expect("dismissal retires the refusal");
    // The agent may read the window; the words are never typed into the draft.
    assert!(
        !r.driver.calls().iter().any(|call| matches!(
            call,
            DriverCall::TypeText { .. } | DriverCall::Click { .. } | DriverCall::PressKeys { .. }
        )),
        "{:?}",
        r.driver.calls()
    );
    // The person brings Mail to the front and gives a command.
    r.driver.add_window(inbox);
    // A plain command is the agent's too: with the model unreachable it is refused the
    // same way, never run by a guess.
    shell
        .send(ShellMsg::UserTask {
            text: "click reply".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    let refused = shell
        .recv_until(
            |msg| matches!(msg, CoreMsg::Bar(b) if b.kind == BarKind::Waiting && b.text == copy::DRIVE_NO_MODEL),
            T,
        )
        .await;
    assert!(refused.is_some());
    assert!(rt.pilot().idle(T).await);
    assert!(
        !r.driver.calls().iter().any(|call| matches!(
            call,
            DriverCall::TypeText { .. } | DriverCall::Click { .. } | DriverCall::PressKeys { .. }
        )),
        "{:?}",
        r.driver.calls()
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn typed_click_reply_end_to_end() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    assert!(
        shell.recv_until(is_settings, T).await.is_some(),
        "settings.snapshot is sent on connect"
    );

    shell
        .send(ShellMsg::UserTyped {
            text: "click reply".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();

    let ghost = shell
        .recv_until(
            |m| {
                matches!(
                    m,
                    CoreMsg::OverlayDraw {
                        mark: Mark::GhostCursor { .. },
                        ..
                    }
                )
            },
            T,
        )
        .await;
    assert!(ghost.is_some(), "overlay.draw ghost_cursor");
    // Everything the shell saw after the settings snapshot, in order.
    let seen = shell.received();
    let at = |pred: &dyn Fn(&CoreMsg) -> bool| seen.iter().position(pred);
    let thinking = at(&|m| matches!(m, CoreMsg::Bar(b) if b.kind == BarKind::Thinking));
    let acting = at(&|m| matches!(m, CoreMsg::Bar(b) if b.kind == BarKind::Acting));
    let ghost = at(&|m| {
        matches!(
            m,
            CoreMsg::OverlayDraw {
                mark: Mark::GhostCursor { .. },
                ..
            }
        )
    });
    let (Some(thinking), Some(acting), Some(ghost)) = (thinking, acting, ghost) else {
        panic!("thinking, acting and the ghost cursor: {seen:#?}");
    };
    assert!(thinking < acting && thinking < ghost, "{seen:#?}");
    assert!(
        until(|| clicks(&r.driver) == ["Reply"]).await,
        "the driver clicks Reply: {:?}",
        r.driver.calls()
    );
    rt.shutdown().await;
}

/// A router the caller hands in (the bench, eval rigs) is the caller's choice: a settings
/// change never swaps it for one built from the config, which could reach a real Ollama.
#[tokio::test]
async fn an_injected_llm_router_survives_a_settings_change() {
    let env = env().await;
    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    let cfg = Config::default();
    let injected = Arc::new(wingsuit_llm::router::LlmRouter::new(
        wingsuit_core::convert::llm_config(&cfg),
        None,
        Arc::new(wingsuit_llm::fake::FakeLlm::new(Vec::new())),
        false,
    ));
    r.opts.llm = Some(injected.clone());
    r.opts.llm_clients = None;
    let rt = Runtime::start(cfg, r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();

    shell
        .send(ShellMsg::SettingsSet {
            key: "models.local_plan".into(),
            value: serde_json::json!("qwen3:4b"),
        })
        .await
        .unwrap();
    shell.recv_until(is_settings, T).await.unwrap();
    assert!(
        Arc::ptr_eq(&rt.llm(), &injected),
        "the injected router is still the one in use"
    );
    rt.shutdown().await;
}

/// A turn model that says it started, then holds until the test lets it go (at most 3 s).
struct GatedTurn {
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

impl wingsuit_ears::TurnModel for GatedTurn {
    fn end_prob(&mut self, _audio: &[f32]) -> Result<f32, wingsuit_ears::EarsError> {
        let _ = self.entered.send(());
        // Never longer than this, so a core that waits on it is late rather than stuck.
        let _ = self.release.recv_timeout(Duration::from_secs(3));
        Ok(0.9)
    }
}

/// Turn-end inference (15–60 ms of Smart Turn per pause) runs off the core loop: while it is
/// still going, the core answers the shell.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_inference_never_holds_up_the_core() {
    let env = env().await;
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let mut script = vec![0.9; 12];
    script.push(0.0);
    let ears = EarsChoice::Scripted(
        Box::new(ScriptedVad::new(script)),
        Box::new(GatedTurn {
            entered: entered_tx,
            release: release_rx,
        }),
    );
    let r = rig(Some(env.socket()), ears);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();

    let t0 = now_ns();
    for k in 0..30u64 {
        shell
            .send_audio(AudioChunk {
                t_ns: t0 + k * 32_000_000,
                samples: vec![0; 512],
            })
            .await
            .unwrap();
    }
    let started = tokio::task::spawn_blocking(move || entered.recv_timeout(T))
        .await
        .unwrap();
    assert!(started.is_ok(), "the pause reached the turn model");

    let asked = std::time::Instant::now();
    shell
        .send(ShellMsg::SettingsSet {
            key: "safety.countdown_ms".into(),
            value: serde_json::json!(5000),
        })
        .await
        .unwrap();
    let echo = shell.recv_until(is_settings, T).await;
    let waited = asked.elapsed();
    let _ = release.send(());
    assert_eq!(echo.as_ref().and_then(countdown_of), Some(5000));
    assert!(
        waited < Duration::from_millis(1500),
        "the core answered while the turn model was still running, not {waited:?} later"
    );
    assert!(
        shell
            .recv_until(|m| matches!(m, CoreMsg::SttFinalize { .. }), T)
            .await
            .is_some(),
        "the turn end still arrives once the model answers"
    );
    rt.shutdown().await;
}

/// A turn model that takes `0` to answer "done".
struct SlowTurn(Duration);

impl wingsuit_ears::TurnModel for SlowTurn {
    fn end_prob(&mut self, _audio: &[f32]) -> Result<f32, wingsuit_ears::EarsError> {
        std::thread::sleep(self.0);
        Ok(0.9)
    }
}

/// Replays push audio faster than the ears hear it: `ears_settled` returns only once every
/// pushed chunk was heard and what the ears heard was handled.
#[tokio::test]
async fn ears_settled_waits_for_every_pushed_chunk() {
    let _env = env().await;
    let mut script = vec![0.9; 12];
    script.push(0.0);
    let ears = EarsChoice::Scripted(
        Box::new(ScriptedVad::new(script)),
        Box::new(SlowTurn(Duration::from_millis(300))),
    );
    let r = rig(None, ears);
    let sink = r.sink.clone();
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let t0 = now_ns();
    for k in 0..30u64 {
        rt.push_shell(Inbound::Audio(AudioChunk {
            t_ns: t0 + k * 32_000_000,
            samples: vec![0; 512],
        }))
        .await;
    }
    rt.ears_settled().await;
    let names: Vec<String> = sink.spans().into_iter().map(|s| s.name).collect();
    assert!(names.iter().any(|n| n == "turn.end"), "{names:?}");
    rt.shutdown().await;
}

/// The ears thread is done by the time `shutdown` returns: nothing it hears later can write
/// spans after the tracer was flushed.
#[tokio::test]
async fn the_ears_stop_before_shutdown_returns() {
    let _env = env().await;
    // Every chunk is voiced and then silent in turn, so the turn model runs again and again.
    let script: Vec<f32> = (0..400)
        .map(|k| if k % 20 < 12 { 0.9 } else { 0.0 })
        .collect();
    let ears = EarsChoice::Scripted(
        Box::new(ScriptedVad::new(script)),
        Box::new(SlowTurn(Duration::from_millis(50))),
    );
    let r = rig(None, ears);
    let sink = r.sink.clone();
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let t0 = now_ns();
    for k in 0..400u64 {
        rt.push_shell(Inbound::Audio(AudioChunk {
            t_ns: t0 + k * 32_000_000,
            samples: vec![0; 512],
        }))
        .await;
    }
    rt.shutdown().await;
    let at_shutdown = sink.spans().len();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        sink.spans().len(),
        at_shutdown,
        "no span is written after shutdown returned"
    );
}

/// A turn model that says it started, then panics (a bug in the ears).
struct PanickingTurn(std::sync::mpsc::Sender<()>);

impl wingsuit_ears::TurnModel for PanickingTurn {
    fn end_prob(&mut self, _audio: &[f32]) -> Result<f32, wingsuit_ears::EarsError> {
        let _ = self.0.send(());
        panic!("a bug in the turn model (expected by this test)");
    }
}

/// If the ears thread dies, the core falls back to what it does with no ears: the final
/// transcript ends the turn, so voice requests still run.
#[tokio::test]
async fn a_dead_ears_thread_falls_back_to_final_transcripts() {
    let env = env().await;
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let mut script = vec![0.9; 12];
    script.push(0.0);
    let ears = EarsChoice::Scripted(
        Box::new(ScriptedVad::new(script)),
        Box::new(PanickingTurn(entered_tx)),
    );
    let r = rig(Some(env.socket()), ears);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();

    let t0 = now_ns();
    let chunk = |k: u64| AudioChunk {
        t_ns: t0 + k * 32_000_000,
        samples: vec![0; 512],
    };
    for k in 0..30u64 {
        shell.send_audio(chunk(k)).await.unwrap();
    }
    let started = tokio::task::spawn_blocking(move || entered.recv_timeout(T))
        .await
        .unwrap();
    assert!(started.is_ok(), "the pause reached the turn model");
    // The loop notices the thread is gone without any more audio, and says so in the trace.
    let lost = || r.sink.spans().iter().any(|s| s.name == "ears.lost");
    assert!(until(lost).await, "the trace marks the ears as lost");
    shell
        .send(ShellMsg::TranscriptFinal {
            utterance: 3,
            text: "click reply".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    assert!(
        until(|| clicks(&r.driver) == ["Reply"]).await,
        "the final transcript ended the turn: {:?}",
        r.driver.calls()
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn audio_turn_end_drives_pilot() {
    let env = env().await;
    // 12 voiced frames (384 ms), then silence; the turn model says "done" at the first pause.
    let mut script = vec![0.9; 12];
    script.push(0.0);
    let ears = EarsChoice::Scripted(
        Box::new(ScriptedVad::new(script)),
        Box::new(ScriptedTurn::new(vec![1.0])),
    );
    let r = rig(Some(env.socket()), ears);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();

    let t0 = now_ns();
    shell
        .send(ShellMsg::TranscriptFinal {
            utterance: 7,
            text: "click reply".into(),
            t_ns: t0,
        })
        .await
        .unwrap();
    for k in 0..30u64 {
        shell
            .send_audio(AudioChunk {
                t_ns: t0 + k * 32_000_000,
                samples: vec![0; 512],
            })
            .await
            .unwrap();
    }

    let finalize = shell
        .recv_until(|m| matches!(m, CoreMsg::SttFinalize { .. }), T)
        .await;
    let Some(CoreMsg::SttFinalize {
        utterance,
        through_ns,
    }) = finalize
    else {
        panic!("no stt.finalize: {finalize:?}");
    };
    assert_eq!(
        utterance, 7,
        "the shell is asked to finalize the utterance it is transcribing"
    );
    assert!(
        until(|| clicks(&r.driver) == ["Reply"]).await,
        "the turn end drives the pilot: {:?}",
        r.driver.calls()
    );
    let names: Vec<String> = r.sink.spans().into_iter().map(|s| s.name).collect();
    assert!(names.iter().any(|n| n == "turn.end"), "{names:?}");
    assert!(names.iter().any(|n| n == "vad.speech_start"), "{names:?}");
    assert!(names.iter().any(|n| n == "stt.final"), "{names:?}");
    let turn_end = r
        .sink
        .spans()
        .into_iter()
        .find(|s| s.name == "turn.end")
        .unwrap();
    assert_eq!(
        Some(through_ns),
        turn_end.attrs["audio_t_ns"].as_u64(),
        "stt.finalize carries the turn end's audio time"
    );
    assert!(through_ns > t0, "an audio time, not zero");
    rt.shutdown().await;
}

#[tokio::test]
async fn partials_are_traced_first_and_every() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    for (i, text) in ["flag", "flag it"].iter().enumerate() {
        shell
            .send(ShellMsg::TranscriptPartial {
                utterance: 3,
                text: text.to_string(),
                t_ns: 1_000 + i as u64,
            })
            .await
            .unwrap();
    }
    let sink = r.sink.clone();
    let count = move |name: &str| {
        sink.spans()
            .into_iter()
            .filter(|s| s.name == name)
            .collect::<Vec<_>>()
    };
    assert!(until(|| count("stt.partial").len() == 2).await);
    let first = count("stt.first_partial");
    assert_eq!(first.len(), 1, "one first partial per utterance");
    assert_eq!(first[0].start_ns, 1_000, "at the message's t_ns");
    assert_eq!(first[0].utterance, Some(3));
    rt.shutdown().await;
}

#[tokio::test]
async fn settings_set_persists_and_echoes() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();

    shell
        .send(ShellMsg::SettingsSet {
            key: "safety.countdown_ms".into(),
            value: serde_json::json!(5000),
        })
        .await
        .unwrap();
    let echo = shell.recv_until(is_settings, T).await.unwrap();
    assert_eq!(countdown_of(&echo), Some(5000));
    let saved = Config::load_or(&env.config_path(), Config::default()).unwrap();
    assert_eq!(saved.safety.countdown_ms, 5000, "saved to config.toml");
    rt.shutdown().await;
}

const COMPACT: &str = "qwen3.5:2b-q4_K_M";
const SMALL: &str = "qwen3.5:4b";
const LARGE: &str = "qwen3.5:9b";

fn one_local_model(name: &str) -> Config {
    let mut cfg = Config::default();
    cfg.models.local_plan = name.into();
    cfg.models.local_deep = name.into();
    cfg
}

async fn choose_local_model(shell: &mut FakeShell, current: &str, model: &str) -> CoreMsg {
    shell
        .send(ShellMsg::ModelsUseLocal {
            current: current.into(),
            model: model.into(),
        })
        .await
        .unwrap();
    shell.recv_until(is_settings, T).await.unwrap()
}

#[tokio::test]
async fn use_local_model_saves_and_echoes_both_roles_together() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(one_local_model(SMALL), r.opts)
        .await
        .unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();

    for (current, model) in [(SMALL, COMPACT), (COMPACT, LARGE), (LARGE, SMALL)] {
        let expected = one_local_model(model);
        assert_eq!(
            choose_local_model(&mut shell, current, model).await,
            CoreMsg::Settings {
                settings: expected.to_json()
            }
        );
        let saved = Config::load_or(&env.config_path(), Config::default()).unwrap();
        assert_eq!(saved, expected);
    }
    rt.shutdown().await;
}

#[tokio::test]
async fn use_local_model_rejects_stale_or_custom_settings() {
    let mut cloud = one_local_model(SMALL);
    cloud.privacy.local_only = false;
    cloud.privacy.cloud_consent = true;
    let mut custom = one_local_model(SMALL);
    custom.models.ollama_url = NO_OLLAMA.into();
    let mut plan = one_local_model(SMALL);
    plan.models.local_plan = LARGE.into();
    let mut deep = one_local_model(SMALL);
    deep.models.local_deep = LARGE.into();

    for (cfg, current, model) in [
        (cloud, SMALL, COMPACT),
        (custom, SMALL, COMPACT),
        (plan, SMALL, COMPACT),
        (deep, SMALL, COMPACT),
        (one_local_model(LARGE), SMALL, COMPACT),
        (one_local_model("custom"), "custom", COMPACT),
        (one_local_model(SMALL), SMALL, "custom"),
    ] {
        let env = env().await;
        let r = rig(Some(env.socket()), EarsChoice::Off);
        let rt = Runtime::start(cfg, r.opts).await.unwrap();
        let mut shell = connect(&env).await;
        let before = shell.recv_until(is_settings, T).await.unwrap();
        assert_eq!(choose_local_model(&mut shell, current, model).await, before);
        assert!(!env.config_path().exists());
        rt.shutdown().await;
    }
}

#[tokio::test]
async fn use_local_model_keeps_both_roles_if_saving_fails() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(one_local_model(SMALL), r.opts)
        .await
        .unwrap();
    let mut shell = connect(&env).await;
    let before = shell.recv_until(is_settings, T).await.unwrap();
    std::fs::create_dir(env.config_path()).unwrap(); // The atomic rename will fail.
    assert_eq!(choose_local_model(&mut shell, SMALL, COMPACT).await, before);
    shell
        .recv_until(
            |m| matches!(m, CoreMsg::Bar(b) if b.kind == BarKind::Waiting && b.text.contains("config file")),
            T,
        )
        .await
        .unwrap();
    rt.shutdown().await;
}

#[tokio::test]
async fn invalid_setting_rejected_with_message() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();

    shell
        .send(ShellMsg::SettingsSet {
            key: "safety.countdown_ms".into(),
            value: serde_json::json!(1234),
        })
        .await
        .unwrap();
    let echo = shell.recv_until(is_settings, T).await.unwrap();
    assert_eq!(countdown_of(&echo), Some(3000), "the old snapshot");
    let bar = shell
        .recv_until(
            |m| matches!(m, CoreMsg::Bar(b) if b.kind == BarKind::Waiting),
            T,
        )
        .await;
    match bar {
        Some(CoreMsg::Bar(b)) => assert!(
            b.text.contains("countdown_ms"),
            "the bar names the setting: {}",
            b.text
        ),
        other => panic!("no waiting bar: {other:?}"),
    }
    assert!(!env.config_path().exists(), "nothing was saved");
    rt.shutdown().await;
}

#[tokio::test]
async fn local_only_rejects_remote_picker() {
    let _env = env().await;
    let mut cfg = Config::default();
    assert!(cfg.privacy.local_only);
    cfg.models.picker_endpoint = "http://10.1.2.3:8080/v1/systemone".into();
    let mut r = rig(None, EarsChoice::Off);
    r.opts.deciders = None;
    let err = Runtime::start(cfg, r.opts)
        .await
        .err()
        .expect("a remote picker is refused in local-only mode");
    let text = format!("{err:#}");
    assert!(text.contains("picker"), "{text}");
    assert!(
        !text.contains("10.1.2.3/"),
        "no URL path in the error: {text}"
    );
    assert!(r.driver.calls().is_empty());

    // The quick endpoint too, even when deciders are supplied.
    let mut cfg = Config::default();
    cfg.models.quick_endpoint = "https://example.com/v1/systemone".into();
    let r = rig(None, EarsChoice::Off);
    let err = Runtime::start(cfg, r.opts).await.err().expect("refused");
    assert!(format!("{err:#}").contains("quick"), "{err:#}");
}

#[tokio::test]
async fn consent_requested_when_credentials_and_no_consent() {
    let env = env().await;
    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    r.opts.credentials = CredentialChoice::Env(HashMap::from([(
        "ANTHROPIC_API_KEY".to_string(),
        "sk-test-not-real".to_string(),
    )]));
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    let consent = shell
        .recv_until(|m| matches!(m, CoreMsg::ConsentRequest { .. }), T)
        .await;
    assert_eq!(
        consent,
        Some(CoreMsg::ConsentRequest {
            text: copy::CONSENT.into()
        })
    );

    // Consenting turns the cloud on, saves it and echoes the snapshot.
    shell
        .send(ShellMsg::UiConsent { cloud: true })
        .await
        .unwrap();
    let echo = shell.recv_until(is_settings, T).await.unwrap();
    let CoreMsg::Settings { settings } = echo else {
        unreachable!()
    };
    assert_eq!(settings["privacy"]["cloud_consent"], true);
    assert_eq!(settings["privacy"]["local_only"], false);
    let saved = Config::load_or(&env.config_path(), Config::default()).unwrap();
    assert!(saved.privacy.cloud_consent && !saved.privacy.local_only);
    assert!(saved.privacy.connected_provider_consent);
    rt.shutdown().await;
}

/// Before consent, credentials are only looked for offline (env vars, the `ant` profile
/// folder): `ant auth print-credentials` can refresh a token over the network, and nothing may
/// leave loopback before the user consents. The full lookup runs on consent.
#[tokio::test]
async fn no_credential_lookup_before_consent() {
    let env = env().await;
    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    let lookups = Arc::new(AtomicUsize::new(0));
    r.opts.credentials = CredentialChoice::Counting(
        HashMap::from([(
            "ANTHROPIC_API_KEY".to_string(),
            "sk-test-not-real".to_string(),
        )]),
        lookups.clone(),
    );
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    assert!(
        shell
            .recv_until(|m| matches!(m, CoreMsg::ConsentRequest { .. }), T)
            .await
            .is_some(),
        "credentials found offline still ask for consent"
    );
    assert_eq!(
        lookups.load(Ordering::SeqCst),
        0,
        "no full lookup before consent"
    );

    shell
        .send(ShellMsg::UiConsent { cloud: true })
        .await
        .unwrap();
    shell.recv_until(is_settings, T).await.unwrap();
    assert_eq!(
        lookups.load(Ordering::SeqCst),
        1,
        "consent does the full lookup"
    );
    rt.shutdown().await;
}

/// The settings path follows the same rule as the consent message: no full credential lookup
/// while the cloud is off, exactly one when a settings change turns it on, and none after.
#[tokio::test]
async fn settings_look_credentials_up_only_once_the_cloud_is_allowed() {
    let env = env().await;
    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    let lookups = Arc::new(AtomicUsize::new(0));
    r.opts.credentials = CredentialChoice::Counting(
        HashMap::from([(
            "ANTHROPIC_API_KEY".to_string(),
            "sk-test-not-real".to_string(),
        )]),
        lookups.clone(),
    );
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    let set = |key: &str, value: serde_json::Value| ShellMsg::SettingsSet {
        key: key.into(),
        value,
    };

    shell
        .send(set("safety.countdown_ms", serde_json::json!(5000)))
        .await
        .unwrap();
    shell.recv_until(is_settings, T).await.unwrap();
    shell
        .send(set("privacy.cloud_consent", serde_json::json!(true)))
        .await
        .unwrap();
    shell.recv_until(is_settings, T).await.unwrap();
    assert_eq!(
        lookups.load(Ordering::SeqCst),
        0,
        "consent with local-only still on looks nothing up"
    );

    shell
        .send(set("privacy.local_only", serde_json::json!(false)))
        .await
        .unwrap();
    shell.recv_until(is_settings, T).await.unwrap();
    assert_eq!(
        lookups.load(Ordering::SeqCst),
        1,
        "the change that allows the cloud looks up once"
    );

    shell
        .send(set("safety.countdown_ms", serde_json::json!(3000)))
        .await
        .unwrap();
    shell.recv_until(is_settings, T).await.unwrap();
    assert_eq!(lookups.load(Ordering::SeqCst), 1, "and keeps what it found");
    rt.shutdown().await;
}

/// "Stay local" is remembered: the core asks once, and a decline holds across a reconnect and
/// a relaunch (the config keeps `privacy.cloud_consent_asked`).
#[tokio::test]
async fn no_consent_request_after_a_decline() {
    let env = env().await;
    let creds = || {
        CredentialChoice::Env(HashMap::from([(
            "ANTHROPIC_API_KEY".to_string(),
            "sk-test-not-real".to_string(),
        )]))
    };
    let is_consent = |m: &CoreMsg| matches!(m, CoreMsg::ConsentRequest { .. });
    let quiet = Duration::from_millis(300);

    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    r.opts.credentials = creds();
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    let first = shell.recv_until(is_settings, T).await.unwrap();
    let CoreMsg::Settings { settings } = first else {
        unreachable!()
    };
    assert_eq!(settings["privacy"]["cloud_consent_asked"], false);
    assert!(shell.recv_until(is_consent, T).await.is_some());

    shell
        .send(ShellMsg::UiConsent { cloud: false })
        .await
        .unwrap();
    let echo = shell.recv_until(is_settings, T).await.unwrap();
    let CoreMsg::Settings { settings } = echo else {
        unreachable!()
    };
    assert_eq!(settings["privacy"]["cloud_consent"], false);
    assert_eq!(settings["privacy"]["cloud_consent_asked"], true);
    let saved = Config::load_or(&env.config_path(), Config::default()).unwrap();
    assert!(saved.privacy.cloud_consent_asked && !saved.privacy.cloud_consent);

    // A reconnect: no new request.
    drop(shell);
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    assert!(
        shell.recv_until(is_consent, quiet).await.is_none(),
        "a decline is not asked again on reconnect"
    );
    drop(shell);
    rt.shutdown().await;

    // A relaunch with the saved config: still no request.
    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    r.opts.credentials = creds();
    let rt = Runtime::start(saved, r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    assert!(
        shell.recv_until(is_consent, quiet).await.is_none(),
        "a decline is not asked again after a relaunch"
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn no_consent_request_without_credentials() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    assert!(
        shell
            .recv_until(
                |m| matches!(m, CoreMsg::ConsentRequest { .. }),
                Duration::from_millis(300)
            )
            .await
            .is_none()
    );

    // Consent without credentials asks the user to sign in first, and changes nothing.
    shell
        .send(ShellMsg::UiConsent { cloud: true })
        .await
        .unwrap();
    let bar = shell
        .recv_until(
            |m| matches!(m, CoreMsg::Bar(b) if b.kind == BarKind::Waiting),
            T,
        )
        .await;
    match bar {
        // A provider key is enough, so the bar names both ways in.
        Some(CoreMsg::Bar(b)) => assert_eq!(
            b.text,
            "To use cloud models, connect a provider in Settings › Models."
        ),
        other => panic!("no waiting bar: {other:?}"),
    }
    assert!(!env.config_path().exists());
    rt.shutdown().await;
}

// ---------------------------------------------------------------- models.request

/// A loopback port nothing listens on: no test may reach a real Ollama.
const NO_OLLAMA: &str = "http://127.0.0.1:1";

fn ollama_at(url: &str) -> Config {
    let mut cfg = Config::default();
    cfg.models.ollama_url = url.into();
    cfg
}

/// Asks for a `models.report` and waits for the answer to this `id`.
async fn models_report(shell: &mut FakeShell, id: u64) -> ModelsReport {
    shell.send(ShellMsg::ModelsRequest { id }).await.unwrap();
    match shell
        .recv_until(|m| matches!(m, CoreMsg::ModelsReport(r) if r.id == id), T)
        .await
    {
        Some(CoreMsg::ModelsReport(report)) => report,
        other => panic!("no models.report {id}: {other:?}"),
    }
}

/// The settings page lists what the local Ollama has, with each model's vision flag, and the
/// answer carries the question's `id`.
#[tokio::test]
async fn models_report_lists_installed_ollama_models() {
    use wingsuit_core::ollama_tags::memory_report;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let env = env().await;
    let ollama = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"models": [
                {"name": "qwen3.5:9b", "capabilities": ["completion", "tools"]},
                {"name": "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M",
                 "capabilities": ["completion", "vision"]}
            ]})),
        )
        .mount(&ollama)
        .await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(ollama_at(&ollama.uri()), r.opts)
        .await
        .unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    let report = models_report(&mut shell, 7).await;
    let ram = wingsuit_core::sysinfo::total_ram_bytes();
    let holo = "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M";
    assert!(
        report
            .providers
            .iter()
            .all(|p| p.state == ProviderState::NoKey)
    );
    assert_eq!(
        report,
        ModelsReport {
            providers: report.providers.clone(),
            id: 7,
            claude: ClaudeState::SignedOut,
            ollama_running: true,
            ollama_models: vec![
                OllamaModel {
                    name: "qwen3.5:9b".into(),
                    vision: false,
                    memory: memory_report("qwen3.5:9b", ram),
                },
                OllamaModel {
                    name: holo.into(),
                    vision: true,
                    memory: memory_report(holo, ram),
                },
            ],
        }
    );
    rt.shutdown().await;
}

/// A key typed in Settings is kept in `keys.toml`, readable only by its owner, and the report
/// says the provider has one without ever sending it back. Before cloud consent nothing asks
/// the provider. A null key removes it.
#[tokio::test]
async fn a_provider_key_typed_in_settings_is_kept_privately() {
    use std::os::unix::fs::PermissionsExt;
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(ollama_at(NO_OLLAMA), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    shell
        .send(ShellMsg::KeysSet {
            label: None,
            provider: "openrouter".into(),
            key: Some(Secret(" sk-or-test \n".into())),
        })
        .await
        .unwrap();
    let report = models_report(&mut shell, 1).await;
    let state =
        |r: &ModelsReport, name: &str| r.providers.iter().find(|p| p.name == name).map(|p| p.state);
    assert_eq!(state(&report, "openrouter"), Some(ProviderState::Unchecked));
    assert_eq!(state(&report, "xai"), Some(ProviderState::NoKey));
    assert!(!format!("{report:?}").contains("sk-or-test"));
    let keys = env.config_path().parent().unwrap().join("keys.toml");
    assert_eq!(
        std::fs::read_to_string(&keys).unwrap(),
        "openrouter = \"sk-or-test\"\n"
    );
    assert_eq!(
        std::fs::metadata(&keys).unwrap().permissions().mode() & 0o777,
        0o600
    );
    shell
        .send(ShellMsg::KeysSet {
            label: None,
            provider: "openrouter".into(),
            key: None,
        })
        .await
        .unwrap();
    let report = models_report(&mut shell, 2).await;
    assert_eq!(state(&report, "openrouter"), Some(ProviderState::NoKey));
    assert!(!std::fs::read_to_string(&keys).unwrap().contains("sk-or"));
    rt.shutdown().await;
}

/// Disconnecting a saved key clears only jobs that reference that account.
#[tokio::test]
async fn removing_a_console_key_preserves_the_login_and_other_models() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let mut cfg = ollama_at(NO_OLLAMA);
    cfg.models.claude_enabled = true;
    cfg.models.llm_plan = "openai:gpt".into();
    cfg.models.llm_reason = "claude-opus-5-5".into();
    cfg.models.llm_backup = "anthropic-api:claude-haiku-5-5".into();
    let rt = Runtime::start(cfg, r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    shell
        .send(ShellMsg::KeysSet {
            provider: "anthropic-api".into(),
            label: Some("Work".into()),
            key: Some(Secret("fake-console-key".into())),
        })
        .await
        .unwrap();
    let report = models_report(&mut shell, 1).await;
    let api = report
        .providers
        .iter()
        .find(|p| p.name == "anthropic-api")
        .unwrap();
    // Saving a key while local must neither contact Claude nor echo the secret.
    assert_eq!(api.state, ProviderState::Unchecked);
    assert_eq!(api.account.as_deref(), Some("Work"));
    assert!(!format!("{report:?}").contains("fake-console-key"));
    shell
        .send(ShellMsg::KeysSet {
            provider: "anthropic-api".into(),
            label: None,
            key: None,
        })
        .await
        .unwrap();
    shell.recv_until(is_settings, T).await.unwrap();
    let saved = Config::load_or_default(&env.config_path()).unwrap();
    assert!(saved.models.claude_enabled);
    assert_eq!(saved.models.llm_plan, "openai:gpt");
    assert_eq!(saved.models.llm_reason, "claude-opus-5-5");
    assert!(saved.models.llm_backup.is_empty());
    let keys = env.config_path().parent().unwrap().join("keys.toml");
    let contents = std::fs::read_to_string(keys).unwrap();
    assert!(!contents.contains("anthropic-api"));
    assert!(!contents.contains("fake-console-key"));
    rt.shutdown().await;
}

/// Each saved account gets its own row without sending either secret to the shell.
#[tokio::test]
async fn account_reports_keep_independent_keys_private() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    // The primary account and its sibling may use the same model.
    let mut cfg = ollama_at(NO_OLLAMA);
    cfg.models.llm_plan = "openai:gpt".into();
    cfg.models.llm_reason = "openai#abc:gpt".into();
    cfg.models.llm_backup = "openai:gpt".into();
    let rt = Runtime::start(cfg, r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    // Use two accounts of the same provider without cloud consent.
    for (id, label) in [("openai", "Personal"), ("openai#abc", "Work")] {
        shell
            .send(ShellMsg::KeysSet {
                provider: id.into(),
                label: Some(label.into()),
                key: Some(Secret(format!("secret-{label}"))),
            })
            .await
            .unwrap();
    }
    let report = models_report(&mut shell, 1).await;
    let accounts: Vec<_> = report
        .providers
        .iter()
        .filter(|p| p.state == ProviderState::Unchecked)
        .map(|p| (p.name.as_str(), p.account.as_deref()))
        .collect();
    assert_eq!(
        accounts,
        [("openai", Some("Personal")), ("openai#abc", Some("Work"))]
    );
    assert!(!format!("{report:?}").contains("secret-"));

    // Renaming a primary account must leave its credential intact.
    shell
        .send(ShellMsg::KeysRename {
            provider: "openai".into(),
            label: "Home".into(),
        })
        .await
        .unwrap();
    let renamed = models_report(&mut shell, 2).await;
    let home = renamed
        .providers
        .iter()
        .find(|p| p.name == "openai")
        .unwrap();
    assert_eq!(home.account.as_deref(), Some("Home"));
    assert_eq!(home.state, ProviderState::Unchecked);

    // Removal clears the exact account in one snapshot, even without UI slot edits.
    shell
        .send(ShellMsg::KeysSet {
            provider: "openai".into(),
            key: None,
            label: None,
        })
        .await
        .unwrap();
    shell.recv_until(is_settings, T).await.unwrap();
    let saved = Config::load_or_default(&env.config_path()).unwrap();
    assert!(saved.models.llm_plan.is_empty());
    assert!(saved.models.llm_backup.is_empty());
    assert_eq!(saved.models.llm_reason, "openai#abc:gpt");
    rt.shutdown().await;
}

/// A failed account removal leaves the original model choices on disk.
#[tokio::test]
async fn failed_removal_preserves_model_choices() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let mut cfg = ollama_at(NO_OLLAMA);
    cfg.models.llm_plan = "groq:llama".into();
    cfg.save(&env.config_path()).unwrap();
    let rt = Runtime::start(cfg, r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    // A broken file must leave both the key and its assignment untouched.
    let file = env.home.path().join("keys.toml");
    std::fs::write(&file, "groq = ").unwrap();
    shell
        .send(ShellMsg::KeysSet {
            provider: "groq".into(),
            key: None,
            label: None,
        })
        .await
        .unwrap();
    models_report(&mut shell, 1).await;
    let saved = Config::load_or_default(&env.config_path()).unwrap();
    assert_eq!(saved.models.llm_plan, "groq:llama");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "groq = ");
    rt.shutdown().await;
}

/// A provider key is enough for cloud consent: no Claude sign-in needed.
#[tokio::test]
async fn consent_with_only_a_provider_key_is_taken() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(ollama_at(NO_OLLAMA), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    shell
        .send(ShellMsg::KeysSet {
            label: None,
            provider: "groq".into(),
            key: Some(Secret("gsk-test".into())),
        })
        .await
        .unwrap();
    shell
        .send(ShellMsg::UiConsent { cloud: true })
        .await
        .unwrap();
    let on = shell
        .recv_until(
            |m| matches!(m, CoreMsg::Settings { settings } if settings["privacy"]["local_only"] == serde_json::json!(false)),
            T,
        )
        .await;
    assert!(on.is_some(), "consent was refused");
    rt.shutdown().await;
}

/// Ollama not answering, or an address off this Mac (never contacted), reads as not running.
#[tokio::test]
async fn models_report_with_ollama_down() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(ollama_at(NO_OLLAMA), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    let down = models_report(&mut shell, 1).await;
    assert!(!down.ollama_running);
    assert_eq!(down.ollama_models, []);
    drop(shell);
    rt.shutdown().await;

    // Only allowed with local-only off: an Ollama address on another machine.
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let mut cfg = ollama_at("http://192.0.2.1:11434");
    cfg.privacy.cloud_consent = true;
    cfg.privacy.cloud_consent_asked = true;
    cfg.privacy.local_only = false;
    let rt = Runtime::start(cfg, r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    let remote = models_report(&mut shell, 2).await;
    assert!(!remote.ollama_running);
    assert_eq!(remote.ollama_models, []);
    rt.shutdown().await;
}

/// `claude` says what the router can use: nothing in sight, a sign-in seen offline (and never
/// looked up before consent), or a credential the core holds.
#[tokio::test]
async fn models_report_claude_state_follows_credentials() {
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(ollama_at(NO_OLLAMA), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    assert_eq!(
        models_report(&mut shell, 1).await.claude,
        ClaudeState::SignedOut
    );
    drop(shell);
    rt.shutdown().await;

    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    let lookups = Arc::new(AtomicUsize::new(0));
    r.opts.credentials = CredentialChoice::Counting(
        HashMap::from([(
            "ANTHROPIC_API_KEY".to_string(),
            "sk-test-not-real".to_string(),
        )]),
        lookups.clone(),
    );
    let rt = Runtime::start(ollama_at(NO_OLLAMA), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    assert_eq!(
        models_report(&mut shell, 2).await.claude,
        ClaudeState::Found
    );
    assert_eq!(
        lookups.load(Ordering::SeqCst),
        0,
        "no full lookup before consent"
    );

    shell
        .send(ShellMsg::UiConsent { cloud: true })
        .await
        .unwrap();
    shell.recv_until(is_settings, T).await.unwrap();
    assert_eq!(
        models_report(&mut shell, 3).await.claude,
        ClaudeState::Ready
    );
    assert_eq!(
        lookups.load(Ordering::SeqCst),
        1,
        "a held credential is not looked up again"
    );
    rt.shutdown().await;
}

/// After consent with no working sign-in, "Check again" looks the credentials up again, and
/// once that works the router uses Claude with no settings change.
#[tokio::test]
async fn check_again_after_consent_finds_a_new_sign_in() {
    let env = env().await;
    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    let vars = Arc::new(std::sync::Mutex::new(HashMap::new()));
    r.opts.credentials = CredentialChoice::Shared(vars.clone());
    let mut cfg = ollama_at(NO_OLLAMA);
    cfg.privacy.cloud_consent = true;
    cfg.privacy.cloud_consent_asked = true;
    cfg.privacy.local_only = false;
    let rt = Runtime::start(cfg, r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    assert_eq!(
        models_report(&mut shell, 1).await.claude,
        ClaudeState::SignedOut
    );
    assert!(!rt.llm().uses_cloud());

    // The user signs in (here: a key appears) and presses Check again.
    vars.lock().unwrap().insert(
        "ANTHROPIC_API_KEY".to_string(),
        "sk-test-not-real".to_string(),
    );
    assert_eq!(
        models_report(&mut shell, 2).await.claude,
        ClaudeState::Ready
    );
    assert!(rt.llm().uses_cloud());

    // A refresh must not bring back a disconnected login, even if the token still exists.
    shell
        .send(ShellMsg::SettingsSet {
            key: "models.claude_enabled".into(),
            value: serde_json::json!(false),
        })
        .await
        .unwrap();
    shell.recv_until(is_settings, T).await.unwrap();
    assert_eq!(
        models_report(&mut shell, 3).await.claude,
        ClaudeState::SignedOut
    );
    assert!(!rt.llm().uses_cloud());
    let saved = Config::load_or_default(&env.config_path()).unwrap();
    assert!(!saved.models.claude_enabled);
    assert!(saved.models.llm_plan.is_empty() && saved.models.llm_backup.is_empty());
    rt.shutdown().await;
}

/// A sign-in lookup that takes its time (`ant` refreshing a token, up to 10 s) runs off the core
/// loop: the core keeps answering while it waits. Here the user flips Provider to On this Mac
/// meanwhile, so the credential the lookup brings back is not put to use.
#[tokio::test]
async fn a_slow_sign_in_lookup_does_not_hold_up_the_core() {
    let env = env().await;
    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    let vars = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let gate = Arc::new(tokio::sync::Mutex::new(()));
    r.opts.credentials = CredentialChoice::Gated(vars.clone(), gate.clone());
    let mut cfg = ollama_at(NO_OLLAMA);
    cfg.privacy.cloud_consent = true;
    cfg.privacy.cloud_consent_asked = true;
    cfg.privacy.local_only = false;
    let rt = Runtime::start(cfg, r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();

    // The user has signed in and presses Check again, and the lookup is slow. Meanwhile they
    // flip Provider to On this Mac.
    vars.lock().unwrap().insert(
        "ANTHROPIC_API_KEY".to_string(),
        "sk-test-not-real".to_string(),
    );
    let slow = gate.lock().await;
    shell.send(ShellMsg::ModelsRequest { id: 1 }).await.unwrap();
    shell
        .send(ShellMsg::SettingsSet {
            key: "privacy.local_only".into(),
            value: serde_json::json!(true),
        })
        .await
        .unwrap();
    match shell.recv_until(is_settings, T).await {
        Some(CoreMsg::Settings { settings }) => {
            assert_eq!(settings["privacy"]["local_only"], serde_json::json!(true));
        }
        other => panic!("the core answers while the lookup waits: {other:?}"),
    }

    drop(slow);
    match shell
        .recv_until(|m| matches!(m, CoreMsg::ModelsReport(r) if r.id == 1), T)
        .await
    {
        Some(CoreMsg::ModelsReport(report)) => assert_eq!(report.claude, ClaudeState::Found),
        other => panic!("no models.report 1: {other:?}"),
    }
    assert!(
        !rt.llm().uses_cloud(),
        "a lookup that ends after the switch to this Mac puts nothing in the cloud"
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn missing_ears_models_falls_back_to_final() {
    let env = env().await;
    let models = tempfile::tempdir().unwrap();
    // SAFETY: the test holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_MODELS_DIR", models.path()) };
    let r = rig(Some(env.socket()), EarsChoice::Models);
    let started = Runtime::start(Config::default(), r.opts).await;
    // SAFETY: as above.
    unsafe { std::env::remove_var("WINGSUIT_MODELS_DIR") };
    let rt = started.unwrap();

    let mut shell = connect(&env).await;
    let bar = shell
        .recv_until(
            |m| matches!(m, CoreMsg::Bar(b) if b.kind == BarKind::Waiting),
            T,
        )
        .await;
    match bar {
        Some(CoreMsg::Bar(b)) => assert_eq!(
            b.text,
            "Wingsuit can't hear you: its speech models are missing. Reinstall Wingsuit, or type your request in the panel."
        ),
        other => panic!("no waiting bar: {other:?}"),
    }

    shell
        .send(ShellMsg::TranscriptFinal {
            utterance: 1,
            text: "click reply".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    assert!(
        until(|| clicks(&r.driver) == ["Reply"]).await,
        "the final stands in for the turn end: {:?}",
        r.driver.calls()
    );
    let sink = r.sink.clone();
    assert!(
        until(move || sink.spans().iter().any(|s| s.name == "ack.shown")).await,
        "the pilot handled a turn end"
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn headless_push_shell_drives_pilot() {
    let _env = env().await;
    let r = rig(None, EarsChoice::Off);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    rt.push_shell(Inbound::Msg(ShellMsg::UserTyped {
        text: "click reply".into(),
        t_ns: now_ns(),
    }))
    .await;
    assert!(until(|| clicks(&r.driver) == ["Reply"]).await);
    assert!(rt.pilot().idle(T).await);
    let outcomes = rt.pilot().status.borrow().outcomes.clone();
    assert_eq!(outcomes.len(), 1, "{outcomes:?}");
    assert_eq!(outcomes[0].1.kind(), "done");
    rt.shutdown().await;
}

// ---------------------------------------------------------------- doctor (Task 43)

/// The doctor's checks can take a while (cua-driver has 25 s); a hermetic run is quick.
const DOCTOR_T: Duration = Duration::from_secs(20);

/// Points `CUA_DRIVER_BINARY` at `path` until dropped. Hold [`ENV`] (through [`env`]) first.
struct CuaBinary;

impl CuaBinary {
    fn set(path: &std::path::Path) -> Self {
        // SAFETY: the caller holds `ENV`.
        unsafe { std::env::set_var("CUA_DRIVER_BINARY", path) };
        CuaBinary
    }
}

impl Drop for CuaBinary {
    fn drop(&mut self) {
        // SAFETY: the caller still holds `ENV` (the guard outlives this value).
        unsafe { std::env::remove_var("CUA_DRIVER_BINARY") };
    }
}

/// Every model server at 127.0.0.1:1, where nothing listens, so the doctor contacts nothing.
fn unreachable_models() -> Config {
    let mut cfg = Config::default();
    cfg.models.picker_endpoint = "http://127.0.0.1:1/v1/systemone".into();
    cfg.models.quick_endpoint = "http://127.0.0.1:1/v1/systemone".into();
    cfg.models.ollama_url = "http://127.0.0.1:1".into();
    cfg
}

fn is_doctor(m: &CoreMsg) -> bool {
    matches!(m, CoreMsg::Doctor { .. })
}

#[tokio::test]
async fn doctor_request_gets_report() {
    let env = env().await;
    let _cua = CuaBinary::set(std::path::Path::new("/nonexistent"));
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(unreachable_models(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();

    shell
        .send(ShellMsg::DoctorRequest(NoFields {}))
        .await
        .unwrap();
    let Some(CoreMsg::Doctor { checks }) = shell.recv_until(is_doctor, DOCTOR_T).await else {
        panic!("no doctor.report: {:?}", shell.received());
    };
    let ids: Vec<&str> = checks.iter().map(|c| c.id.as_str()).collect();
    for id in [
        "cua_driver",
        "cua_permissions",
        "picker",
        "quick",
        "ollama",
        "onnxruntime",
        "ears_models",
        "anthropic",
        "app_location",
    ] {
        assert!(ids.contains(&id), "no `{id}` check in {ids:?}");
    }
    let by = |id: &str| checks.iter().find(|c| c.id == id).unwrap();
    let cua = by("cua_driver");
    assert!(!cua.ok, "{cua:?}");
    assert!(cua.required, "{cua:?}");
    assert!(
        cua.fix.as_deref().is_some_and(|f| f.contains("install.sh")),
        "{cua:?}"
    );
    assert!(!by("cua_permissions").ok);
    let anthropic = by("anthropic");
    assert!(!anthropic.required, "{anthropic:?}");
    // No credentials is a warning: `ok: true` plus a fix (the setup window reads it as signed out).
    assert!(
        anthropic.ok && anthropic.fix.is_some(),
        "no credentials is a warning: {anthropic:?}"
    );
    rt.shutdown().await;
}

/// A stand-in cua-driver that never serves: it notes each start in `<dir>/log` (and `overlap`
/// when another copy is still running), waits `secs`, and exits, so the doctor's driver check
/// fails after that long. Nothing else runs.
fn slow_fake_cua(dir: &std::path::Path, secs: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("fake-cua-driver");
    let lock = dir.join("running");
    let log = dir.join("log");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nif mkdir '{lock}' 2>/dev/null; then :; else echo overlap >> '{log}'; fi\n\
             echo run >> '{log}'\nsleep {secs}\nrmdir '{lock}' 2>/dev/null\nexit 1\n",
            lock = lock.display(),
            log = log.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

/// The doctor runs off the core loop (settings still answer while it runs), and requests that
/// arrive during a run coalesce into one more run: never two at once, never a pile-up.
#[tokio::test]
async fn doctor_requests_coalesce_off_the_core_loop() {
    let env = env().await;
    let fake = tempfile::tempdir().unwrap();
    let _cua = CuaBinary::set(&slow_fake_cua(fake.path(), "1"));
    let r = rig(Some(env.socket()), EarsChoice::Off);
    let rt = Runtime::start(unreachable_models(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();

    for _ in 0..3 {
        shell
            .send(ShellMsg::DoctorRequest(NoFields {}))
            .await
            .unwrap();
    }
    shell
        .send(ShellMsg::SettingsSet {
            key: "safety.countdown_ms".into(),
            value: 5000.into(),
        })
        .await
        .unwrap();
    let first = shell
        .recv_until(|m| is_settings(m) || is_doctor(m), T)
        .await;
    assert!(
        first.as_ref().is_some_and(is_settings),
        "the settings echo comes while the doctor is still running: {first:?}"
    );

    assert!(shell.recv_until(is_doctor, DOCTOR_T).await.is_some());
    assert!(
        shell.recv_until(is_doctor, DOCTOR_T).await.is_some(),
        "the requests sent during the first run get one more run"
    );
    assert!(
        shell
            .recv_until(is_doctor, Duration::from_millis(2500))
            .await
            .is_none(),
        "three requests, two runs: {:?}",
        shell.received()
    );
    let log = std::fs::read_to_string(fake.path().join("log")).unwrap_or_default();
    assert_eq!(
        log.lines().filter(|l| *l == "run").count(),
        2,
        "cua-driver ran once per report: {log:?}"
    );
    assert!(
        !log.contains("overlap"),
        "two doctor runs overlapped: {log:?}"
    );
    rt.shutdown().await;
}

// ---------------------------------------------------------------- tasks (`do`, `mcp`)

/// Submit-then-wait, as `wingsuit do` and `wingsuit mcp` share it: a task's dry run travels
/// with it, and each task gets back only its own outcomes.
#[tokio::test]
async fn run_task_carries_its_own_settings_and_returns_its_own_outcomes() {
    let _env = env().await;
    let r = rig(None, EarsChoice::Off);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let dry = rt
        .submit(
            "click reply",
            TaskOverrides {
                dry_run: Some(true),
                ..Default::default()
            },
        )
        .await;
    let real = rt
        .run_task("click reply", TaskOverrides::default(), T)
        .await;
    assert!(real.finished, "{real:?}");
    assert_eq!(real.outcomes.len(), 1, "{real:?}");
    assert_eq!(real.outcomes[0].1.kind(), "done");
    let dry = rt.wait_task(&dry, T).await;
    assert!(dry.finished, "{dry:?}");
    assert_eq!(dry.outcomes.len(), 1, "{dry:?}");
    assert_eq!(dry.outcomes[0].1.kind(), "would_do");
    assert_eq!(clicks(&r.driver), ["Reply"]);

    // An id the pilot never got: the wait runs out with nothing.
    let none = rt.wait_task("local-999", Duration::from_millis(50)).await;
    assert!(!none.finished);
    assert!(none.outcomes.is_empty());
    rt.shutdown().await;
}

#[tokio::test]
async fn persistent_run_keeps_skills_in_home() {
    let env = env().await;
    let mut r = rig(None, EarsChoice::Off);
    r.opts.trace = TraceChoice::Sqlite;
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    assert!(env.home.path().join("skills.db").exists());
    rt.shutdown().await;
}

/// Breaks if "Forget all" in Settings leaves a saved note behind.
#[tokio::test]
async fn forgetting_deletes_every_app_note() {
    use wingsuit_pilot::notes::Evidence;
    use wingsuit_pilot::skills::SkillStore;

    let env = env().await;
    let store = SkillStore::open(&env.home.path().join("skills.db")).unwrap();
    let evidence = Evidence {
        key: 1,
        worked: None,
    };
    store.save_note("app ", evidence, "A note.").unwrap();
    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    r.opts.trace = TraceChoice::Sqlite;
    let rt = Runtime::start(ollama_at(NO_OLLAMA), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    shell
        .send(ShellMsg::MemoryForget(NoFields {}))
        .await
        .unwrap();
    // The core reads messages in order: once this one is answered, the notes are gone.
    models_report(&mut shell, 1).await;
    assert!(store.notes().unwrap().is_empty());
    rt.shutdown().await;
}

#[tokio::test]
async fn in_memory_run_keeps_no_skills() {
    let env = env().await;
    let r = rig(None, EarsChoice::Off);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    assert!(!env.home.path().join("skills.db").exists());
    rt.shutdown().await;
}

// ---------------------------------------------------------------- the LLM router (Task 36)

const NOTES: WindowRef = WindowRef {
    pid: 5,
    window_id: 50,
};

/// A notes window: one text area, focused.
fn notes() -> WindowSnapshot {
    let mut body = el(0, "AXTextArea", "Body", 20.0);
    body.focused = true;
    body.value = Some(String::new());
    WindowSnapshot {
        info: WindowInfo {
            win: NOTES,
            app_name: "Notes".into(),
            bundle_id: "com.apple.Notes".into(),
            title: "Lunch".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            other_desktop: false,
            focused: true,
        },
        elements: vec![body],
        t_ns: 1,
    }
}

/// Consent, its withdrawal and local-only mode reach the agent's next request without a
/// restart: the core publishes a new router and the pilot takes it for the next request.
#[tokio::test]
async fn llm_router_swaps_while_running() {
    let _env = env().await;
    let mut r = rig(None, EarsChoice::Off);
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(notes());
    r.opts.driver = DriverChoice::Fake(driver.clone());
    r.opts.credentials = CredentialChoice::Env(HashMap::from([(
        "ANTHROPIC_API_KEY".to_string(),
        "sk-test-not-real".to_string(),
    )]));
    let cloud = clicker::Clicker::new("Reply");
    let local = clicker::Clicker::new("Reply");
    r.opts.llm_clients = Some(LlmClients {
        anthropic: cloud.clone(),
        ollama: local.clone(),
    });
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    // Each request, and which model client its turns went to: (cloud, local) counts after it.
    let write = || async {
        rt.push_shell(Inbound::Msg(ShellMsg::UserTyped {
            text: "write a note about lunch".into(),
            t_ns: now_ns(),
        }))
        .await;
        assert!(rt.pilot().idle(T).await);
        (cloud.models().len(), local.models().len())
    };
    let say = |msg: ShellMsg| async { rt.push_shell(Inbound::Msg(msg)).await };

    // Local-only by default, with the stock (small-Mac) 4B model.
    let (c1, l1) = write().await;
    assert_eq!(c1, 0);
    assert!(l1 > 0);
    assert!(
        local.models().iter().all(|m| m == "qwen3.5:4b"),
        "{:?}",
        local.models()
    );

    // Consent while running: the next request is Claude's, with no restart.
    say(ShellMsg::UiConsent { cloud: true }).await;
    let (c2, l2) = write().await;
    assert!(c2 > c1);
    assert_eq!(l2, l1);
    assert!(
        cloud.models().iter().all(|m| m.starts_with("claude-")),
        "{:?}",
        cloud.models()
    );

    // Withdrawn: local again.
    say(ShellMsg::UiConsent { cloud: false }).await;
    let (c3, l3) = write().await;
    assert_eq!(c3, c2);
    assert!(l3 > l2);

    // Consent again, then local-only mode: local again.
    say(ShellMsg::UiConsent { cloud: true }).await;
    let (c4, l4) = write().await;
    assert!(c4 > c3);
    assert_eq!(l4, l3);
    say(ShellMsg::SettingsSet {
        key: "privacy.local_only".into(),
        value: serde_json::json!(true),
    })
    .await;
    let (c5, l5) = write().await;
    assert_eq!(c5, c4);
    assert!(l5 > l4);
    rt.shutdown().await;
}

// ---------------------------------------------------------------- picker warm-up on intent

/// The warm-up bundles a decider was asked (the state of `sidecars::warm_up_request`).
fn warm_ups(d: &FakeDecider) -> usize {
    d.requests()
        .iter()
        .filter(|r| r.state == wingsuit_core::sidecars::warm_up_request().state)
        .count()
}

fn warm_marks(sink: &MemorySink) -> Vec<serde_json::Value> {
    sink.spans()
        .into_iter()
        .filter(|s| s.name == wingsuit_core::warm::PICKER_WARM)
        .map(|s| s.attrs)
        .collect()
}

/// A rig whose one decider (quick and pick) the test can count.
fn counted_rig() -> (Rig, Arc<FakeDecider>) {
    let mut r = rig(None, EarsChoice::Off);
    let d = Arc::new(FakeDecider::new(respond));
    r.opts.deciders = Some((d.clone() as Arc<dyn Decider>, d.clone() as Arc<dyn Decider>));
    (r, d)
}

/// Always listening is the one mode that asks the picker.
fn always() -> Config {
    let mut cfg = Config::default();
    cfg.general.listen_mode = wingsuit_core::config::ListenMode::Always;
    cfg
}

async fn push(rt: &Runtime, msg: ShellMsg) {
    rt.push_shell(Inbound::Msg(msg)).await;
}

/// In Hold and Tap nothing will ask the picker, so nothing wakes it.
#[tokio::test]
async fn hold_and_tap_leave_the_picker_asleep() {
    let _env = env().await;
    let (r, d) = counted_rig();
    let sink = r.sink.clone();
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    for msg in [
        ShellMsg::Hotkey {
            action: HotkeyAction::PttDown,
            t_ns: now_ns(),
        },
        ShellMsg::UiIntent {
            kind: UiIntentKind::PanelOpen,
            t_ns: now_ns(),
        },
    ] {
        push(&rt, msg).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!((warm_ups(&d), warm_marks(&sink).len()), (0, 0));
    rt.shutdown().await;
}

#[tokio::test]
async fn the_talk_hotkey_going_down_warms_the_picker_once() {
    let _env = env().await;
    let (r, d) = counted_rig();
    let sink = r.sink.clone();
    let rt = Runtime::start(always(), r.opts).await.unwrap();
    push(
        &rt,
        ShellMsg::Hotkey {
            action: HotkeyAction::PttDown,
            t_ns: now_ns(),
        },
    )
    .await;
    assert!(
        until(|| warm_marks(&sink).len() == 1).await,
        "a picker.warm mark"
    );
    assert_eq!(warm_ups(&d), 1);
    assert_eq!(warm_marks(&sink)[0]["ok"], serde_json::json!(true));
    // Letting go of the hotkey is no new intent, and a second press within 20 s sends none.
    for action in [HotkeyAction::PttUp, HotkeyAction::PttDown] {
        push(
            &rt,
            ShellMsg::Hotkey {
                action,
                t_ns: now_ns(),
            },
        )
        .await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(warm_ups(&d), 1);
    rt.shutdown().await;
}

#[tokio::test]
async fn the_panel_opening_and_typing_within_20_s_warm_once() {
    let _env = env().await;
    let (r, d) = counted_rig();
    let sink = r.sink.clone();
    let rt = Runtime::start(always(), r.opts).await.unwrap();
    for kind in [UiIntentKind::PanelOpen, UiIntentKind::PanelTyping] {
        push(
            &rt,
            ShellMsg::UiIntent {
                kind,
                t_ns: now_ns(),
            },
        )
        .await;
    }
    assert!(until(|| !warm_marks(&sink).is_empty()).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(warm_ups(&d), 1);
    assert_eq!(warm_marks(&sink).len(), 1);
    // Nothing else follows from an intent: no step, no driver call.
    assert!(r.driver.calls().is_empty(), "{:?}", r.driver.calls());
    rt.shutdown().await;
}

/// Through the real HTTP decider, at a loopback port nothing listens on.
#[tokio::test]
async fn a_refused_warm_up_only_marks() {
    let env = env().await;
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut cfg = always();
    cfg.models.picker_endpoint = format!("http://127.0.0.1:{port}/v1/systemone");
    cfg.models.quick_endpoint = cfg.models.picker_endpoint.clone();
    let mut r = rig(Some(env.socket()), EarsChoice::Off);
    r.opts.deciders = None;
    let sink = r.sink.clone();
    let rt = Runtime::start(cfg, r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    let before = shell.received().len();
    shell
        .send(ShellMsg::Hotkey {
            action: HotkeyAction::PttDown,
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    assert!(
        until(|| warm_marks(&sink).len() == 1).await,
        "a picker.warm mark"
    );
    let mark = &warm_marks(&sink)[0];
    assert_eq!(mark["ok"], serde_json::json!(false));
    assert!(mark["ms"].is_u64(), "{mark}");
    // Nothing reaches the bar: a failed warm-up is only a mark.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let _ = shell.recv_until(|_| false, Duration::from_millis(50)).await;
    let after: Vec<CoreMsg> = shell.received()[before..].to_vec();
    assert!(
        !after
            .iter()
            .any(|m| matches!(m, CoreMsg::Bar(b) if b.kind == BarKind::Waiting)),
        "{after:?}"
    );
    rt.shutdown().await;
}

// ---------------------------------------------------------------- the talk key let go

/// A picker that opens Notes: it picks the candidate that names Notes.
fn respond_open_notes(req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
    let mut res = respond(req)?;
    for (id, q) in &req.questions {
        if let Question::Choice { criteria, .. } = q
            && let Some((best, _)) = criteria.iter().find(|(_, line)| line.contains("Notes"))
        {
            res.answers.insert(id.clone(), choice(criteria, best, 0.95));
        }
    }
    Ok(res)
}

/// Scripted ears with a VAD whose last value sticks and a turn model that must not decide.
fn release_rig(vad: Vec<f32>, turn: Vec<f32>) -> Rig {
    let mut r = rig(
        None,
        EarsChoice::Scripted(
            Box::new(ScriptedVad::new(vad)),
            Box::new(ScriptedTurn::new(turn)),
        ),
    );
    r.driver.set_apps(vec!["Mail".into(), "Notes".into()]);
    let decider = Arc::new(FakeDecider::new(respond_open_notes)) as Arc<dyn Decider>;
    r.opts.deciders = Some((decider.clone(), decider));
    r
}

/// The `k`-th 32 ms chunk after `t0`.
fn chunk_at(t0: u64, k: u64) -> AudioChunk {
    AudioChunk {
        t_ns: t0 + k * 32_000_000,
        samples: vec![0; 512],
    }
}

async fn hotkey(rt: &Runtime, action: HotkeyAction) {
    rt.push_shell(Inbound::Msg(ShellMsg::Hotkey {
        action,
        t_ns: now_ns(),
    }))
    .await;
}

fn turn_end_spans(sink: &MemorySink) -> Vec<wingsuit_trace::Span> {
    sink.spans()
        .into_iter()
        .filter(|s| s.name == "turn.end")
        .collect()
}

fn opens(driver: &FakeDriver) -> Vec<String> {
    driver
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::OpenApp { app, .. } => Some(app),
            _ => None,
        })
        .collect()
}

/// Hold-to-talk: "open notes" right up to the release, no silence after it. The shell sends
/// `ptt_up`, then the mic's flushed tail, then `mic.closed`. The turn ends once, after the
/// tail, and the command runs once.
#[tokio::test]
async fn releasing_the_talk_key_runs_the_command_spoken_right_before_it() {
    let _env = env().await;
    // Voiced throughout; a turn model that would say "not done" if it were asked.
    let r = release_rig(vec![0.9], vec![0.0]);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let t0 = now_ns();
    hotkey(&rt, HotkeyAction::PttDown).await;
    for k in 0..20 {
        rt.push_shell(Inbound::Audio(chunk_at(t0, k))).await;
    }
    hotkey(&rt, HotkeyAction::PttUp).await;
    // The mic's tail comes after ptt_up: the turn must not end on ptt_up alone.
    rt.push_shell(Inbound::Audio(chunk_at(t0, 20))).await;
    rt.ears_settled().await;
    assert!(
        turn_end_spans(&r.sink).is_empty(),
        "ptt_up alone ends nothing"
    );

    rt.push_shell(Inbound::Msg(ShellMsg::MicClosed { t_ns: now_ns() }))
        .await;
    rt.push_shell(Inbound::Msg(ShellMsg::TranscriptFinal {
        utterance: 1,
        text: "open notes".into(),
        t_ns: now_ns(),
    }))
    .await;
    rt.ears_settled().await;
    assert!(
        until(|| opens(&r.driver) == ["Notes"]).await,
        "the command runs: {:?}",
        r.driver.calls()
    );
    assert!(rt.pilot().idle(T).await);
    assert_eq!(opens(&r.driver), ["Notes"], "exactly once");
    let ends = turn_end_spans(&r.sink);
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(
        ends[0].attrs["audio_t_ns"].as_u64(),
        Some(t0 + 21 * 32_000_000),
        "the turn ends after the tail chunk"
    );
    assert_eq!(ends[0].attrs["released"], true);
    rt.shutdown().await;
}

/// The turn already ended on silence before the release: the mic closing adds no second end.
#[tokio::test]
async fn the_mic_closing_after_the_turn_ended_adds_no_second_end() {
    let _env = env().await;
    let mut vad = vec![0.9; 12];
    vad.push(0.0);
    let r = release_rig(vad, vec![1.0]);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let t0 = now_ns();
    for k in 0..30 {
        rt.push_shell(Inbound::Audio(chunk_at(t0, k))).await;
    }
    rt.ears_settled().await;
    assert_eq!(turn_end_spans(&r.sink).len(), 1, "ended on silence");
    hotkey(&rt, HotkeyAction::PttUp).await;
    rt.push_shell(Inbound::Msg(ShellMsg::MicClosed { t_ns: now_ns() }))
        .await;
    rt.ears_settled().await;
    assert_eq!(turn_end_spans(&r.sink).len(), 1, "one end per turn");
    rt.shutdown().await;
}

/// A press with nothing said: the mic closing ends nothing.
#[tokio::test]
async fn the_mic_closing_with_no_speech_ends_nothing() {
    let _env = env().await;
    let r = release_rig(vec![0.0], vec![1.0]);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let t0 = now_ns();
    hotkey(&rt, HotkeyAction::PttDown).await;
    for k in 0..10 {
        rt.push_shell(Inbound::Audio(chunk_at(t0, k))).await;
    }
    hotkey(&rt, HotkeyAction::PttUp).await;
    rt.push_shell(Inbound::Msg(ShellMsg::MicClosed { t_ns: now_ns() }))
        .await;
    rt.ears_settled().await;
    assert!(turn_end_spans(&r.sink).is_empty());
    assert!(rt.pilot().idle(T).await);
    assert!(r.driver.calls().is_empty(), "{:?}", r.driver.calls());
    rt.shutdown().await;
}

/// Always on: the release sends `ptt_up` but the mic stays open, so no `mic.closed` comes.
/// The ears end the turn on silence, as before.
#[tokio::test]
async fn always_on_still_ends_the_turn_on_silence() {
    let _env = env().await;
    let mut vad = vec![0.9; 20];
    vad.push(0.0);
    let r = release_rig(vad, vec![1.0]);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let t0 = now_ns();
    hotkey(&rt, HotkeyAction::PttDown).await;
    for k in 0..20 {
        rt.push_shell(Inbound::Audio(chunk_at(t0, k))).await;
    }
    hotkey(&rt, HotkeyAction::PttUp).await;
    rt.ears_settled().await;
    assert!(turn_end_spans(&r.sink).is_empty(), "still open");
    for k in 20..40 {
        rt.push_shell(Inbound::Audio(chunk_at(t0, k))).await;
    }
    rt.ears_settled().await;
    let ends = turn_end_spans(&r.sink);
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(ends[0].attrs.get("released"), None, "{:?}", ends[0].attrs);
    rt.shutdown().await;
}

/// Over the socket: `mic.closed` after the tail makes one `stt.finalize`, through the tail.
#[tokio::test]
async fn mic_closed_over_the_socket_finalizes_through_the_tail() {
    let env = env().await;
    let mut r = release_rig(vec![0.9], vec![0.0]);
    r.opts.socket = Some(env.socket());
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell.recv_until(is_settings, T).await.unwrap();
    let t0 = now_ns();
    for k in 0..20 {
        shell.send_audio(chunk_at(t0, k)).await.unwrap();
    }
    shell
        .send(ShellMsg::Hotkey {
            action: HotkeyAction::PttUp,
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    shell.send_audio(chunk_at(t0, 20)).await.unwrap();
    shell
        .send(ShellMsg::MicClosed { t_ns: now_ns() })
        .await
        .unwrap();
    let finalize = shell
        .recv_until(|m| matches!(m, CoreMsg::SttFinalize { .. }), T)
        .await;
    let Some(CoreMsg::SttFinalize { through_ns, .. }) = finalize else {
        panic!("no stt.finalize: {finalize:?}");
    };
    assert_eq!(through_ns, t0 + 21 * 32_000_000);
    let _ = shell
        .recv_until(|_| false, Duration::from_millis(200))
        .await;
    let finals = shell
        .received()
        .iter()
        .filter(|m| matches!(m, CoreMsg::SttFinalize { .. }))
        .count();
    assert_eq!(finals, 1);
    rt.shutdown().await;
}

#[tokio::test]
async fn first_partial_trace_survives_a_wordless_voice_segment() {
    let _env = env().await;
    let r = release_rig(vec![0.9], vec![0.0]);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let t0 = now_ns();
    for k in 0..12 {
        rt.push_shell(Inbound::Audio(chunk_at(t0, k))).await;
    }
    rt.push_shell(Inbound::Msg(ShellMsg::MicClosed {
        t_ns: t0 + 384_000_000,
    }))
    .await;
    rt.ears_settled().await;
    // VAD counted a turn. The shell still uses 1 because no words came through.
    let next = t0 + 5_000_000_000;
    for k in 0..12 {
        rt.push_shell(Inbound::Audio(chunk_at(next, k))).await;
    }
    rt.ears_settled().await;
    for (offset, word) in [(200_000_000, ""), (300_000_000, "open")] {
        rt.push_shell(Inbound::Msg(ShellMsg::TranscriptPartial {
            utterance: 1,
            text: word.into(),
            t_ns: next + offset,
        }))
        .await;
    }
    rt.ears_settled().await;
    let spans = r.sink.spans();
    let first = spans
        .iter()
        .find(|s| s.name == "stt.first_partial")
        .unwrap();
    assert_eq!(first.utterance, Some(1));
    assert_eq!(first.attrs["vad_at_receipt"], 2);
    let latency = wingsuit_trace::metrics::compute(&spans);
    let row = latency
        .iter()
        .find(|r| r.metric == "first_partial")
        .unwrap();
    assert_eq!(row.p50_ms, 300.0);
    rt.shutdown().await;
}

#[tokio::test]
async fn first_partial_faster_than_vad_confirmation_uses_the_backdated_onset() {
    let _env = env().await;
    let r = release_rig(vec![0.9], vec![0.0]);
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let t0 = now_ns();
    for k in 0..4 {
        rt.push_shell(Inbound::Audio(chunk_at(t0, k))).await;
    }
    rt.ears_settled().await;
    rt.push_shell(Inbound::Msg(ShellMsg::TranscriptPartial {
        utterance: 1,
        text: "open".into(),
        t_ns: t0 + 128_000_000,
    }))
    .await;
    rt.ears_settled().await;
    // Only now do we have enough audio to confirm speech.
    for k in 4..12 {
        rt.push_shell(Inbound::Audio(chunk_at(t0, k))).await;
    }
    rt.ears_settled().await;
    let latency = wingsuit_trace::metrics::compute(&r.sink.spans());
    let row = latency
        .iter()
        .find(|r| r.metric == "first_partial")
        .expect("early word");
    assert_eq!(row.p50_ms, 128.0);
    rt.shutdown().await;
}

#[tokio::test]
async fn panel_follows_a_tagged_task_without_exposing_its_contents_and_resyncs() {
    use wingsuit_proto::messages::{AgentState, StepStatus};
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    r.driver
        .set_latency_for("click", Duration::from_millis(250));
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    let panel = |m: &CoreMsg| matches!(m, CoreMsg::Panel(_));
    assert!(matches!(
        shell.recv_until(panel, T).await, Some(CoreMsg::Panel(p)) if p.agents.is_empty()
    ));
    let id = rt.submit("click reply", TaskOverrides::default()).await;
    let working = |m: &CoreMsg| {
        let CoreMsg::Panel(p) = m else { return false };
        p.agents.iter().any(|a| {
            a.state == AgentState::Working
                && a.goal.as_deref() == Some("Click a control")
                && a.steps
                    .iter()
                    .any(|s| s.status == StepStatus::Active && s.text == "Clicking")
        })
    };
    shell
        .recv_until(working, T)
        .await
        .expect("a live progress card");
    assert!(rt.wait_task(&id, T).await.finished);
    let done = |m: &CoreMsg| matches!(m, CoreMsg::Panel(p) if p.agents.iter().any(|a| a.state == AgentState::Done));
    let finished = shell.recv_until(done, T).await.expect("task finished");
    let seen = shell.received();
    let ack = seen
        .iter()
        .position(|m| matches!(m, CoreMsg::Bar(bar) if bar.kind == BarKind::Thinking))
        .unwrap();
    assert!(ack < seen.iter().position(working).unwrap());
    let panels: Vec<_> = seen.iter().filter(|m| panel(m)).collect();
    assert!(panels.windows(2).all(|w| w[0] != w[1]));
    let fixture = mail();
    let mut private: Vec<String> = fixture.elements.iter().map(|e| e.label.clone()).collect();
    private.extend([fixture.info.title.clone(), fixture.info.app_name.clone()]);
    for m in panels {
        let CoreMsg::Panel(p) = m else { unreachable!() };
        assert!(p.you_said.is_empty() && p.footer.is_empty());
        for a in &p.agents {
            assert_eq!(a.agent, "A");
            if a.state == AgentState::Done {
                assert_eq!(a.goal, None);
            }
            assert!(
                a.title.is_empty() && a.app.is_empty() && a.win.is_none() && a.question.is_none()
            );
            // Steps say what kind of work runs, never what the window holds.
            for step in &a.steps {
                assert!(
                    !private.iter().any(|w| step.text.contains(w.as_str())),
                    "{:?}",
                    step.text
                );
            }
        }
    }
    drop(shell);
    let mut shell = connect(&env).await;
    assert_eq!(shell.recv_until(panel, T).await, Some(finished));
    rt.shutdown().await;
}

#[tokio::test]
async fn panel_drops_stopped_work_and_never_supersedes_the_stop_bar() {
    use wingsuit_proto::messages::AgentState;
    let env = env().await;
    let r = rig(Some(env.socket()), EarsChoice::Off);
    r.driver
        .set_latency_for("snapshot", Duration::from_millis(600));
    let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
    let mut shell = connect(&env).await;
    shell
        .send(ShellMsg::UserTyped {
            text: "click reply".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    let running = |m: &CoreMsg| matches!(m, CoreMsg::Panel(p) if p.agents.iter().any(|a| a.state == AgentState::Working));
    shell.recv_until(running, T).await.expect("running");
    shell
        .send(ShellMsg::UiStop {
            agent: None,
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    shell
        .recv_until(
            |m| matches!(m, CoreMsg::Bar(b) if b.text == copy::STOPPED),
            T,
        )
        .await
        .expect("stopped");
    let idle = |m: &CoreMsg| {
        let CoreMsg::Panel(p) = m else { return false };
        p.agents
            .iter()
            .all(|a| matches!(a.state, AgentState::Done | AgentState::Failed))
    };
    shell.recv_until(idle, T).await.expect("no live cards");
    assert!(clicks(&r.driver).is_empty());
    rt.shutdown().await;
}

#[tokio::test]
async fn a_fresh_complete_partial_can_shorten_the_opening_grace() {
    let _env = env().await;
    for (partial, delay_ms, early) in [
        ("Go back", 350, true),
        ("Open music", 200, true),
        ("Open music and", 200, false),
        ("Open", 200, false),
        ("Ouvrir le calendrier", 200, false),
        ("Go back", -350, false),
        ("", 200, false),
    ] {
        let mut vad = vec![0.9; 22];
        vad.push(0.0);
        let r = release_rig(vad, vec![0.96]);
        let rt = Runtime::start(Config::default(), r.opts).await.unwrap();
        let t0 = now_ns();
        // The audio thread is independent from the incoming STT messages.
        let partial_ns = (22_i64 * 32 + delay_ms) as u64 * 1_000_000;
        let mut sent = false;
        for k in 0..37 {
            if !sent && k * 32_000_000 >= partial_ns {
                rt.ears_settled().await;
                rt.push_shell(Inbound::Msg(ShellMsg::TranscriptPartial {
                    utterance: 7,
                    text: partial.into(),
                    t_ns: t0 + partial_ns,
                }))
                .await;
                sent = true;
            }
            rt.push_shell(Inbound::Audio(chunk_at(t0, k))).await;
        }
        rt.ears_settled().await;
        assert_eq!(!turn_end_spans(&r.sink).is_empty(), early, "{partial}");
        rt.shutdown().await;
    }
}
