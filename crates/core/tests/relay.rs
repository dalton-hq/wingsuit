//! Task 39 fix 1: while Wingsuit.app's core runs, `wingsuit mcp` goes through it as an agent
//! client, so the user's overlay shows its tasks and the user's Stop stops them.
//!
//! Hermetic: an in-process core on a real Unix socket in a short `/tmp` dir, a `FakeShell`, a
//! `FakeDriver` and a `FakeDecider`. `WINGSUIT_HOME` is process-wide, so every test holds
//! [`ENV`].

#[path = "support/clicker.rs"]
mod clicker;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use wingsuit_core::config::Config;
use wingsuit_core::relay::{self as relay_mod, Relay, RelayError};
use wingsuit_core::runtime::{
    CredentialChoice, DriverChoice, EarsChoice, LlmClients, RunOpts, Runtime, TraceChoice,
};
use wingsuit_core::testing::FakeShell;
use wingsuit_decide::{
    Answer, DecideError, Decider, FakeDecider, Question, SystemOneRequest, SystemOneResponse,
};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_pilot::copy;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{CoreMsg, Mark, NoFields, ShellMsg, TaskOverrides, TaskState};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, names};

/// The fake planner on this Mac ([`clicker::Clicker`]); the cloud client refuses, so no path
/// may reach a real model.
fn no_llm() -> Option<LlmClients> {
    Some(LlmClients {
        anthropic: Arc::new(wingsuit_llm::fake::FakeLlm::new(Vec::new())),
        ollama: clicker::Clicker::new("Reply"),
    })
}

const T: Duration = Duration::from_secs(10);

static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ---------------------------------------------------------------- fixture

const MAIL: WindowRef = WindowRef {
    pid: 1,
    window_id: 2,
};

fn el(idx: u32, label: &str, x: f64) -> Element {
    Element {
        selected: false,
        idx,
        token: format!("s1:{idx}"),
        role: "AXButton".into(),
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

/// Run options for a core on `driver`, recording spans in `sink`.
fn opts(
    socket: Option<PathBuf>,
    driver: &Arc<FakeDriver>,
    sink: &Arc<MemorySink>,
    headless: bool,
) -> RunOpts {
    let decider = Arc::new(FakeDecider::new(respond)) as Arc<dyn Decider>;
    RunOpts {
        socket,
        driver: DriverChoice::Fake(driver.clone()),
        deciders: Some((decider.clone(), decider)),
        llm: None,
        llm_clients: no_llm(),
        trace: TraceChoice::Memory(sink.clone()),
        ears: EarsChoice::Off,
        credentials: CredentialChoice::Env(HashMap::new()),
        headless,
        voxtral: Default::default(),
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
        elements: vec![el(0, "Send", 200.0), el(1, "Reply", 300.0)],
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

/// Clicks "Send" when the user said "send", "Reply" otherwise.
fn respond(req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
    let said = req.state.lines().next().unwrap_or_default().to_lowercase();
    let target = if said.contains("send") {
        "\"Send\""
    } else {
        "\"Reply\""
    };
    let mut answers = BTreeMap::new();
    for (id, q) in &req.questions {
        let a = match (id.as_str(), q) {
            ("element", Question::Choice { criteria, .. }) => {
                let best = criteria
                    .iter()
                    .find(|(_, line)| line.contains(target))
                    .map(|(k, _)| k.clone())
                    .unwrap_or_else(|| criteria.keys().next().unwrap().clone());
                choice(criteria, &best, 0.95)
            }
            ("action", Question::Choice { criteria, .. }) => choice(criteria, "click", 0.95),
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

/// The app's core: serving a socket, on fakes.
struct App {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    home: tempfile::TempDir,
    driver: Arc<FakeDriver>,
    sink: Arc<MemorySink>,
    rt: Runtime,
}

impl App {
    fn stop_alls(&self) -> usize {
        self.sink
            .spans()
            .iter()
            .filter(|s| s.name == names::STOP_ALL_REQUESTED)
            .count()
    }

    fn socket(&self) -> PathBuf {
        self.home.path().join("core.sock")
    }
}

async fn app() -> App {
    app_with(Config::default()).await
}

/// [`app`] on `cfg`.
async fn app_with(cfg: Config) -> App {
    let guard = ENV.lock().await;
    let home = tempfile::Builder::new()
        .prefix("wsrl-")
        .tempdir_in("/tmp")
        .unwrap();
    // SAFETY: every test holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let driver = fake_driver();
    let sink = Arc::new(MemorySink::new());
    let rt = Runtime::start(
        cfg,
        opts(Some(home.path().join("core.sock")), &driver, &sink, false),
    )
    .await
    .unwrap();
    App {
        _guard: guard,
        home,
        driver,
        sink,
        rt,
    }
}

fn fake_driver() -> Arc<FakeDriver> {
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(mail());
    driver.set_apps(vec!["Mail".into()]);
    driver
}

/// A shell the core has taken: its settings snapshot came, so the core knows it is attached.
async fn shell(app: &App) -> FakeShell {
    let mut shell = FakeShell::connect(app.socket()).await.unwrap();
    shell.hello().await.unwrap();
    assert!(
        shell
            .recv_until(|m| matches!(m, CoreMsg::Settings { .. }), T)
            .await
            .is_some(),
        "the core took the shell"
    );
    shell
}

fn is_confirm(m: &CoreMsg) -> bool {
    is_mark(m, |k| matches!(k, Mark::Confirm { .. }))
}

fn is_mark(m: &CoreMsg, pred: impl Fn(&Mark) -> bool) -> bool {
    matches!(m, CoreMsg::OverlayDraw { mark, .. } if pred(mark))
}

// ---------------------------------------------------------------- tests

/// The user sees an agent's task, and the user's Stop stops it.
#[tokio::test]
async fn an_agents_task_shows_on_the_shell_and_the_shells_stop_stops_it() {
    let app = app().await;
    let mut shell = shell(&app).await;
    let relay = Relay::connect(&app.socket()).await.unwrap();

    let ticket = relay
        .submit("click send", TaskOverrides::default())
        .await
        .unwrap();
    let ghost = shell
        .recv_until(
            |m| {
                is_mark(
                    m,
                    |k| matches!(k, Mark::GhostCursor { label, .. } if label.contains("Send")),
                )
            },
            T,
        )
        .await;
    assert!(ghost.is_some(), "the ghost cursor is on the user's overlay");
    // Sending is risky: the countdown is on the user's screen too.
    assert!(
        shell
            .recv_until(|m| is_mark(m, |k| matches!(k, Mark::Confirm { .. })), T)
            .await
            .is_some()
    );

    shell
        .send(ShellMsg::UiStop {
            agent: None,
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    let report = relay.wait_task(&ticket, T).await;
    assert!(report.finished, "{report:?}");
    assert_eq!(report.outcomes.len(), 1, "{report:?}");
    assert_eq!(report.outcomes[0].outcome, "cancelled");
    // Done means its turn returned: nothing of it can land any more.
    assert!(clicks(&app.driver).is_empty(), "{:?}", app.driver.calls());
    drop(relay);
    app.rt.shutdown().await;
}

/// Each task carries its own settings and gets its own outcomes, even back to back.
#[tokio::test]
async fn an_agents_tasks_carry_their_own_settings_and_outcomes() {
    let app = app().await;
    let relay = Relay::connect(&app.socket()).await.unwrap();
    let dry = TaskOverrides {
        dry_run: Some(true),
        ..Default::default()
    };
    let first = relay.submit("click send", dry).await.unwrap();
    let second = relay
        .submit("click reply", TaskOverrides::default())
        .await
        .unwrap();
    assert_ne!(first.id, second.id);
    let a = relay.wait_task(&first, T).await;
    let b = relay.wait_task(&second, T).await;
    assert!(a.finished && b.finished, "{a:?} {b:?}");
    assert_eq!(a.outcomes.len(), 1, "{a:?}");
    assert_eq!(a.outcomes[0].outcome, "would_do");
    assert_eq!(a.outcomes[0].label.as_deref(), Some("Send"));
    assert_eq!(b.outcomes.len(), 1, "{b:?}");
    assert_eq!(b.outcomes[0].outcome, "done");
    assert_eq!(b.outcomes[0].label.as_deref(), Some("Reply"));
    assert!(!b.agents.is_empty());
    assert_eq!(clicks(&app.driver), ["Reply"], "the dry run sent nothing");
    drop(relay);
    app.rt.shutdown().await;
}

/// An agent client that hangs up has its task cancelled: nothing it asked for lands after.
#[tokio::test]
async fn an_agent_that_hangs_up_has_its_task_cancelled() {
    let app = app().await;
    let mut shell = shell(&app).await;
    let relay = Relay::connect(&app.socket()).await.unwrap();
    relay
        .submit("click send", TaskOverrides::default())
        .await
        .unwrap();
    assert!(
        shell
            .recv_until(|m| is_mark(m, |k| matches!(k, Mark::Confirm { .. })), T)
            .await
            .is_some()
    );
    drop(relay);
    // Idle means its turn returned: nothing of it can land any more.
    assert!(app.rt.pilot().idle(T).await);
    assert!(clicks(&app.driver).is_empty(), "{:?}", app.driver.calls());
    app.rt.shutdown().await;
}

/// Status and Stop go through the core too.
#[tokio::test]
async fn status_and_stop_through_the_relay() {
    let app = app().await;
    let _shell = shell(&app).await;
    let relay = Relay::connect(&app.socket()).await.unwrap();
    let before = relay.status().await.unwrap();
    assert!(!before.busy);
    let ticket = relay
        .submit("click send", TaskOverrides::default())
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let s = relay.status().await.unwrap();
        if s.busy && !s.agents.is_empty() {
            assert_eq!(s.tasks.len(), 1, "{s:?}");
            assert_eq!(s.tasks[0].task, ticket.id);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{s:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    relay.stop(None).await;
    let report = relay.wait_task(&ticket, T).await;
    assert!(report.finished);
    assert_eq!(report.outcomes[0].outcome, "cancelled");
    assert!(clicks(&app.driver).is_empty());
    drop(relay);
    app.rt.shutdown().await;
}

/// Cancelling a task through the relay ends it with nothing clicked. (What else it leaves
/// running is `cancelling_one_agents_running_task_leaves_everyone_elses_work`.)
#[tokio::test]
async fn cancelling_a_task_through_the_relay() {
    let app = app().await;
    let _shell = shell(&app).await;
    let relay = Relay::connect(&app.socket()).await.unwrap();
    let ticket = relay
        .submit("click send", TaskOverrides::default())
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + T;
    while !relay.status().await.unwrap().busy {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    relay.cancel_task(&ticket.id).await;
    let report = relay.wait_task(&ticket, T).await;
    assert!(report.finished, "{report:?}");
    assert_eq!(report.outcomes[0].outcome, "cancelled", "{report:?}");
    assert!(clicks(&app.driver).is_empty());
    drop(relay);
    app.rt.shutdown().await;
}

#[tokio::test]
async fn no_core_no_relay() {
    let dir = tempfile::Builder::new()
        .prefix("wsrl-")
        .tempdir_in("/tmp")
        .unwrap();
    let err = Relay::connect(&dir.path().join("core.sock"))
        .await
        .err()
        .expect("nothing serves there");
    assert!(matches!(err, RelayError::Io(_)), "{err:?}");
}

// ---------------------------------------------------------------- fix round 2

/// Re-review Important 1, relay version: one agent's cancel stops only its own running task.
/// Another client's queued task runs, the utterance the user is speaking still gets its turn,
/// and it is not a stop-all.
#[tokio::test]
async fn cancelling_one_agents_running_task_leaves_everyone_elses_work() {
    let app = app().await;
    let mut shell = shell(&app).await;
    let a = Relay::connect(&app.socket()).await.unwrap();
    let b = Relay::connect(&app.socket()).await.unwrap();
    let send = a
        .submit("click send", TaskOverrides::default())
        .await
        .unwrap();
    assert!(shell.recv_until(is_confirm, T).await.is_some());
    let reply = b
        .submit("click reply", TaskOverrides::default())
        .await
        .unwrap();
    // The user is talking.
    shell
        .send(ShellMsg::TranscriptPartial {
            utterance: 1,
            text: "click reply".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();

    a.cancel_task(&send.id).await;
    let cancelled = a.wait_task(&send, T).await;
    assert!(cancelled.finished, "{cancelled:?}");
    assert_eq!(cancelled.outcomes[0].outcome, "cancelled");
    let other = b.wait_task(&reply, T).await;
    assert!(other.finished, "{other:?}");
    assert_eq!(other.outcomes.len(), 1, "{other:?}");
    assert_eq!(other.outcomes[0].outcome, "done", "{other:?}");
    assert_eq!(clicks(&app.driver), ["Reply"]);
    assert_eq!(app.stop_alls(), 0, "a task cancel is not a stop-all");

    // The user's turn still ends and runs.
    shell
        .send(ShellMsg::TranscriptFinal {
            utterance: 1,
            text: "click reply".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + T;
    while clicks(&app.driver).len() < 2 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(app.rt.pilot().idle(T).await);
    assert_eq!(clicks(&app.driver), ["Reply", "Reply"]);
    assert!(
        !shell
            .received()
            .iter()
            .any(|m| matches!(m, CoreMsg::Bar(b) if b.text == copy::STOPPED)),
        "the user's bar never said Stopped"
    );
    assert_eq!(app.stop_alls(), 0);
    drop((a, b));
    app.rt.shutdown().await;
}

/// An agent that hangs up has only its own tasks cancelled: another client's queued task
/// still runs, and it is not a stop-all.
#[tokio::test]
async fn a_hang_up_cancels_only_that_clients_tasks() {
    let app = app().await;
    let mut shell = shell(&app).await;
    let a = Relay::connect(&app.socket()).await.unwrap();
    let b = Relay::connect(&app.socket()).await.unwrap();
    a.submit("click send", TaskOverrides::default())
        .await
        .unwrap();
    assert!(shell.recv_until(is_confirm, T).await.is_some());
    let reply = b
        .submit("click reply", TaskOverrides::default())
        .await
        .unwrap();
    drop(a);
    let other = b.wait_task(&reply, T).await;
    assert!(other.finished, "{other:?}");
    assert_eq!(other.outcomes[0].outcome, "done", "{other:?}");
    assert!(app.rt.pilot().idle(T).await);
    assert_eq!(
        clicks(&app.driver),
        ["Reply"],
        "the hung-up send never landed"
    );
    assert_eq!(app.stop_alls(), 0);
    drop(b);
    app.rt.shutdown().await;
}

/// Re-review Important 3: a core with no shell attached (the app crashed, or a core started
/// from a terminal) refuses a relayed risky step. Once a shell connects, the same task counts
/// down on it.
#[tokio::test]
async fn with_no_shell_a_relayed_send_is_refused_until_a_shell_connects() {
    let app = app().await;
    let relay = Relay::connect(&app.socket()).await.unwrap();
    let ticket = relay
        .submit("click send", TaskOverrides::default())
        .await
        .unwrap();
    let report = relay.wait_task(&ticket, T).await;
    assert!(report.finished, "{report:?}");
    assert_eq!(report.outcomes.len(), 1, "{report:?}");
    assert_eq!(report.outcomes[0].outcome, "blocked");
    assert_eq!(
        report.outcomes[0].reason.as_deref(),
        Some(copy::HEADLESS_RISKY)
    );
    assert!(clicks(&app.driver).is_empty());

    let mut shell = shell(&app).await;
    let ticket = relay
        .submit("click send", TaskOverrides::default())
        .await
        .unwrap();
    assert!(
        shell.recv_until(is_confirm, T).await.is_some(),
        "it counts down on the user's screen"
    );
    relay.cancel_task(&ticket.id).await;
    let report = relay.wait_task(&ticket, T).await;
    assert_eq!(report.outcomes[0].outcome, "cancelled", "{report:?}");

    // The shell goes: refused again.
    drop(shell);
    let deadline = tokio::time::Instant::now() + T;
    while app.rt.link().is_connected() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let ticket = relay
        .submit("click send", TaskOverrides::default())
        .await
        .unwrap();
    let report = relay.wait_task(&ticket, T).await;
    assert_eq!(report.outcomes[0].outcome, "blocked", "{report:?}");
    assert!(clicks(&app.driver).is_empty());
    drop(relay);
    app.rt.shutdown().await;
}

/// Re-review Important 4: over the relay, `status` and task updates show only this client's
/// own work. Never what the user said or dictated, never window titles.
#[tokio::test]
async fn status_over_the_relay_shows_only_this_clients_work() {
    let app = app().await;
    let mut shell = shell(&app).await;
    shell
        .send(ShellMsg::UserTyped {
            text: "click reply".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + T;
    while clicks(&app.driver).is_empty() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(app.rt.pilot().idle(T).await);

    let relay = Relay::connect(&app.socket()).await.unwrap();
    let other = Relay::connect(&app.socket()).await.unwrap();
    let theirs = other
        .submit(
            "click send",
            TaskOverrides {
                dry_run: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    other.wait_task(&theirs, T).await;
    let ticket = relay
        .submit(
            "send it now",
            TaskOverrides {
                dry_run: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let report = relay.wait_task(&ticket, T).await;
    assert!(report.finished);
    let update = format!("{report:?}");
    assert!(!update.contains("Re: Thursday"), "{update}");

    let s = relay.status().await.unwrap();
    let text = serde_json::to_string(&s).unwrap();
    for private in ["click reply", "Re: Thursday", "Clicked Reply", "click send"] {
        assert!(!text.contains(private), "{private:?} leaked: {text}");
    }
    assert_eq!(s.you_said, "");
    assert!(s.outcomes.is_empty(), "{s:?}");
    assert_eq!(s.tasks.len(), 1, "only this client's own task: {s:?}");
    assert_eq!(s.tasks[0].task, ticket.id);
    assert_eq!(s.tasks[0].state, TaskState::Done);
    assert_eq!(s.tasks[0].outcomes[0].task, "send it now");
    assert_eq!(s.tasks[0].outcomes[0].outcome, "would_do");
    assert!(!s.agents.is_empty(), "each agent's state word: {s:?}");
    drop((relay, other, shell));
    app.rt.shutdown().await;
}

/// Ruling 5: `wingsuit do` with no app running is headless: a risky step is refused.
#[tokio::test]
async fn do_without_the_app_is_headless() {
    let _guard = ENV.lock().await;
    let home = tempfile::Builder::new()
        .prefix("wsrl-")
        .tempdir_in("/tmp")
        .unwrap();
    // SAFETY: we hold `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let driver = fake_driver();
    let sink = Arc::new(MemorySink::new());
    let report = relay_mod::do_text(
        Some(&home.path().join("core.sock")),
        "click send",
        TaskOverrides::default(),
        T,
        Config::default(),
        opts(None, &driver, &sink, false),
    )
    .await
    .unwrap();
    assert!(report.finished, "{report:?}");
    assert_eq!(report.outcomes.len(), 1, "{report:?}");
    assert_eq!(report.outcomes[0].outcome, "blocked");
    assert_eq!(
        report.outcomes[0].reason.as_deref(),
        Some(copy::HEADLESS_RISKY)
    );
    assert!(clicks(&driver).is_empty());
}

/// Ruling 5: with the app running, `wingsuit do` goes through its core, where the user sees
/// it. Its own driver is never used.
#[tokio::test]
async fn do_with_the_app_relays_through_it() {
    let app = app().await;
    let mut shell = shell(&app).await;
    let own = fake_driver();
    let sink = Arc::new(MemorySink::new());
    let report = relay_mod::do_text(
        Some(&app.socket()),
        "click reply",
        TaskOverrides::default(),
        T,
        Config::default(),
        opts(None, &own, &sink, false),
    )
    .await
    .unwrap();
    assert!(report.finished, "{report:?}");
    assert_eq!(report.outcomes[0].outcome, "done", "{report:?}");
    assert_eq!(clicks(&app.driver), ["Reply"]);
    assert!(own.calls().is_empty(), "{:?}", own.calls());
    assert!(
        shell
            .recv_until(|m| is_mark(m, |k| matches!(k, Mark::GhostCursor { .. })), T)
            .await
            .is_some(),
        "on the user's overlay"
    );
    app.rt.shutdown().await;
}

// ---------------------------------------------------------------- doctor

/// `wingsuit doctor` waits this long for the app's doctor (cua-driver alone may take 25 s).
const DOCTOR_T: Duration = Duration::from_secs(30);

/// `CUA_DRIVER_BINARY` for one test, cleared when dropped. The caller holds `ENV` (an [`App`]
/// does).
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
        // SAFETY: the caller still holds `ENV` (the app outlives this value).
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

/// A stand-in cua-driver that never serves: it notes each start in `<dir>/log` (and `overlap`
/// when another copy is still running), waits `secs`, and exits.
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

fn cua_runs(dir: &std::path::Path) -> String {
    std::fs::read_to_string(dir.join("log")).unwrap_or_default()
}

fn is_doctor(m: &CoreMsg) -> bool {
    matches!(m, CoreMsg::Doctor { .. })
}

/// `wingsuit doctor` asks the running app's core for its checks, so the grants it reports
/// are Wingsuit.app's and not the terminal's. The answer carries the app's own cua-driver and
/// permissions checks, and goes to the asking agent only: the shell gets no report it did not
/// ask for.
#[tokio::test]
async fn an_agent_gets_the_running_cores_doctor_checks() {
    let app = app_with(unreachable_models()).await;
    let _cua = CuaBinary::set(std::path::Path::new("/nonexistent"));
    let mut shell = shell(&app).await;
    let relay = Relay::connect(&app.socket()).await.unwrap();

    let checks = relay.doctor(DOCTOR_T).await.unwrap();
    let by = |id: &str| {
        checks
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("no `{id}` check in {checks:?}"))
    };
    let driver = by("cua_driver");
    assert!(!driver.ok, "{driver:?}");
    assert!(
        driver
            .fix
            .as_deref()
            .is_some_and(|f| f.contains("install.sh")),
        "{driver:?}"
    );
    assert!(!by("cua_permissions").ok);
    assert!(relay.is_idle(), "the answer was matched to its request");
    assert!(
        shell
            .recv_until(is_doctor, Duration::from_millis(500))
            .await
            .is_none(),
        "the agent's answer went to the shell too: {:?}",
        shell.received()
    );
    drop(relay);
    app.rt.shutdown().await;
}

/// Two agents asking at once share one doctor run: cua-driver never starts twice at once,
/// and each gets its own answer.
#[tokio::test]
async fn agents_asking_at_once_share_one_doctor_run() {
    let app = app_with(unreachable_models()).await;
    let fake = tempfile::tempdir().unwrap();
    let _cua = CuaBinary::set(&slow_fake_cua(fake.path(), "1"));
    let a = Relay::connect(&app.socket()).await.unwrap();
    let b = Relay::connect(&app.socket()).await.unwrap();

    let (ra, rb) = tokio::join!(a.doctor(DOCTOR_T), b.doctor(DOCTOR_T));
    let (ra, rb) = (ra.unwrap(), rb.unwrap());
    assert_eq!(ra, rb);
    assert!(ra.iter().any(|c| c.id == "cua_permissions"), "{ra:?}");
    let log = cua_runs(fake.path());
    assert_eq!(log.lines().filter(|l| *l == "run").count(), 1, "{log:?}");
    drop((a, b));
    app.rt.shutdown().await;
}

/// The shell's and an agent's requests share the same runs: an agent asking while the
/// shell's run is going gets that run's answer, and the two never start two cua-drivers.
#[tokio::test]
async fn an_agent_joins_the_shells_doctor_run() {
    let app = app_with(unreachable_models()).await;
    let fake = tempfile::tempdir().unwrap();
    let _cua = CuaBinary::set(&slow_fake_cua(fake.path(), "1"));
    let mut shell = shell(&app).await;
    let relay = Relay::connect(&app.socket()).await.unwrap();

    shell
        .send(ShellMsg::DoctorRequest(NoFields {}))
        .await
        .unwrap();
    // Let the core start the shell's run before the agent asks.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let checks = relay.doctor(DOCTOR_T).await.unwrap();
    assert!(checks.iter().any(|c| c.id == "cua_driver"), "{checks:?}");
    assert!(shell.recv_until(is_doctor, DOCTOR_T).await.is_some());
    assert!(
        shell
            .recv_until(is_doctor, Duration::from_millis(1500))
            .await
            .is_none(),
        "one request, one report: {:?}",
        shell.received()
    );
    let log = cua_runs(fake.path());
    assert_eq!(log.lines().filter(|l| *l == "run").count(), 1, "{log:?}");
    assert!(!log.contains("overlap"), "{log:?}");
    drop(relay);
    app.rt.shutdown().await;
}

/// A core that never answers the doctor request: the wait ends at its limit.
#[tokio::test]
async fn a_doctor_wait_ends_at_its_limit() {
    let app = app_with(unreachable_models()).await;
    let fake = tempfile::tempdir().unwrap();
    let _cua = CuaBinary::set(&slow_fake_cua(fake.path(), "5"));
    let relay = Relay::connect(&app.socket()).await.unwrap();
    let err = relay
        .doctor(Duration::from_millis(300))
        .await
        .expect_err("the run takes 5 s");
    assert!(matches!(err, RelayError::Timeout), "{err:?}");
    assert!(relay.is_idle());
    drop(relay);
    app.rt.shutdown().await;
}

#[tokio::test]
async fn show_requires_the_interactive_app_even_if_a_headless_socket_answers() {
    let _guard = ENV.lock().await;
    let home = tempfile::Builder::new()
        .prefix("wsrl-")
        .tempdir_in("/tmp")
        .unwrap();
    // SAFETY: we hold `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let socket = home.path().join("core.sock");
    let driver = fake_driver();
    let sink = Arc::new(MemorySink::new());
    let submit = || {
        relay_mod::do_text(
            Some(&socket),
            "open example.com",
            TaskOverrides {
                show: true,
                ..Default::default()
            },
            T,
            Config::default(),
            opts(None, &driver, &sink, false),
        )
    };
    let error = submit().await.unwrap_err();
    assert!(error.to_string().contains("--show"));
    assert!(driver.calls().is_empty());

    let rt = Runtime::start(
        Config::default(),
        opts(Some(socket.clone()), &driver, &sink, true),
    )
    .await
    .unwrap();
    let report = submit().await.unwrap();
    assert!(report.finished, "{report:?}");
    assert_eq!(report.outcomes.len(), 1, "{report:?}");
    assert_eq!(report.outcomes[0].outcome, "blocked");
    assert!(
        report.outcomes[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("--show")
    );
    assert!(clicks(&driver).is_empty());
    rt.shutdown().await;
}

#[tokio::test]
async fn show_is_never_sent_to_an_older_core_that_would_ignore_it() {
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixListener;
    use wingsuit_proto::messages::{PROTOCOL_VERSION, encode_msg};
    let home = tempfile::Builder::new()
        .prefix("wsrl-")
        .tempdir_in("/tmp")
        .unwrap();
    let path = home.path().join("core.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let (relay, _peer) = tokio::join!(Relay::connect(&path), async {
        let (mut peer, _) = listener.accept().await.unwrap();
        let hello = CoreMsg::Hello {
            protocol: PROTOCOL_VERSION,
            core_version: "old".into(),
        };
        peer.write_all(&encode_msg(&hello)).await.unwrap();
        peer.write_all(&encode_msg(
            &serde_json::json!({"type":"agent.ready","client":3}),
        ))
        .await
        .unwrap();
        peer
    });
    let relay = relay.unwrap();
    let show = TaskOverrides {
        show: true,
        ..Default::default()
    };
    let error = relay.submit("open example.com", show).await.unwrap_err();
    assert!(error.to_string().contains("--show"));
    assert!(
        relay
            .submit("open example.com", TaskOverrides::default())
            .await
            .is_ok()
    );
}
