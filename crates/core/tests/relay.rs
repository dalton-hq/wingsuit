//! Task 39 fix 1: while Wingsuit.app's core runs, `wingsuit mcp` goes through it as an agent
//! client, so the user's overlay shows its tasks and the user's Stop stops them.
//!
//! Hermetic: an in-process core on a real Unix socket in a short `/tmp` dir, a `FakeShell`, a
//! `FakeDriver` and a `FakeDecider`. `WINGSUIT_HOME` is process-wide, so every test holds
//! [`ENV`].

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use wingsuit_core::config::Config;
use wingsuit_core::relay::{Relay, RelayError};
use wingsuit_core::runtime::{
    CredentialChoice, DriverChoice, EarsChoice, LlmClients, RunOpts, Runtime, TraceChoice,
};
use wingsuit_core::testing::FakeShell;
use wingsuit_decide::{
    Answer, DecideError, Decider, FakeDecider, Question, SystemOneRequest, SystemOneResponse,
};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{CoreMsg, Mark, ShellMsg, TaskOverrides};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::MemorySink;

/// Refusing LLM clients: no fallback path may reach a real Ollama on loopback.
fn no_llm() -> Option<LlmClients> {
    let refuse = || Arc::new(wingsuit_llm::fake::FakeLlm::new(Vec::new()));
    Some(LlmClients {
        anthropic: refuse(),
        ollama: refuse(),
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
    rt: Runtime,
}

impl App {
    fn socket(&self) -> PathBuf {
        self.home.path().join("core.sock")
    }
}

async fn app() -> App {
    let guard = ENV.lock().await;
    let home = tempfile::Builder::new()
        .prefix("wsrl-")
        .tempdir_in("/tmp")
        .unwrap();
    // SAFETY: every test holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(mail());
    driver.set_apps(vec!["Mail".into()]);
    let decider = Arc::new(FakeDecider::new(respond)) as Arc<dyn Decider>;
    let rt = Runtime::start(
        Config::default(),
        RunOpts {
            socket: Some(home.path().join("core.sock")),
            driver: DriverChoice::Fake(driver.clone()),
            deciders: Some((decider.clone(), decider)),
            llm: None,
            llm_clients: no_llm(),
            trace: TraceChoice::Memory(Arc::new(MemorySink::new())),
            ears: EarsChoice::Off,
            credentials: CredentialChoice::Env(HashMap::new()),
            headless: false,
        },
    )
    .await
    .unwrap();
    App {
        _guard: guard,
        home,
        driver,
        rt,
    }
}

async fn shell(app: &App) -> FakeShell {
    let mut shell = FakeShell::connect(app.socket()).await.unwrap();
    shell.hello().await.unwrap();
    shell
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
    tokio::time::sleep(Duration::from_millis(3500)).await;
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
    assert!(app.rt.pilot().idle(T).await);
    tokio::time::sleep(Duration::from_millis(3500)).await;
    assert!(clicks(&app.driver).is_empty(), "{:?}", app.driver.calls());
    app.rt.shutdown().await;
}

/// Status and Stop go through the core too.
#[tokio::test]
async fn status_and_stop_through_the_relay() {
    let app = app().await;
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
            assert_eq!(s.you_said, "click send");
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

/// Cancelling one task leaves the user's other work alone when it is only queued.
#[tokio::test]
async fn cancelling_a_task_through_the_relay() {
    let app = app().await;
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
    tokio::time::sleep(Duration::from_millis(3500)).await;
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
