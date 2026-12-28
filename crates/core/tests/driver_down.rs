//! A core that can't drive other apps stays up and says why, on the bar and in each task's
//! outcome, instead of exiting with no reason.
//!
//! Hermetic: `CUA_DRIVER_BINARY` points at a shell script (or at nothing), so no real driver is
//! ever started; a `FakeShell` on a socket in a short `/tmp` dir; model servers never asked.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use wingsuit_core::config::Config;
use wingsuit_core::runtime::{
    CredentialChoice, DriverChoice, EarsChoice, LlmClients, RunOpts, Runtime, TraceChoice,
};
use wingsuit_core::testing::FakeShell;
use wingsuit_decide::{DecideError, Decider, FakeDecider};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{BarKind, CoreMsg, NoFields, ShellMsg, TaskOverrides};
use wingsuit_trace::MemorySink;

const T: Duration = Duration::from_secs(20);

// What the person loses and where the fix is: the Setup window's Background control row. No
// Terminal command, no driver name.
const MISSING: &str = "Wingsuit can't use your apps: its background control is missing. Open Setup from the menu bar icon to fix it.";
const DID_NOT_START: &str = "Wingsuit can't use your apps: its background control didn't start. Open Setup from the menu bar icon to fix it.";
const WRONG_VERSION: &str = "Wingsuit can't use your apps: its background control is the wrong version. Open Setup from the menu bar icon to fix it.";

/// Serializes the tests: they set process-wide environment variables.
static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Env {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    home: tempfile::TempDir,
}

async fn env(binary: impl FnOnce(&Path) -> PathBuf) -> Env {
    let guard = ENV.lock().await;
    let home = tempfile::Builder::new()
        .prefix("wsdd-")
        .tempdir_in("/tmp")
        .unwrap();
    let binary = binary(home.path());
    // SAFETY: every test that touches the environment holds `ENV`.
    unsafe {
        std::env::set_var("WINGSUIT_HOME", home.path());
        std::env::set_var("CUA_DRIVER_BINARY", binary);
        // As the app's core gets it from launchd: no `wingsuit` on it.
        std::env::set_var("PATH", "/usr/bin:/bin");
    }
    Env {
        _guard: guard,
        home,
    }
}

fn script(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("cua-driver");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// The daemon exits before it serves.
fn dies(dir: &Path) -> PathBuf {
    script(dir, "exit 1")
}

/// A daemon that serves, and a proxy that says it is cua-driver 0.73.7 (the vendor's "published"
/// release, which a reinstall or `brew upgrade` can bring).
fn old_version(dir: &Path) -> PathBuf {
    let d = dir.display();
    let init = r#"{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"cua-driver","version":"0.73.7"}}}"#;
    script(
        dir,
        &format!(
            "case \"$1\" in\n\
             serve) echo $$ > '{d}/pid'; while [ \"$1\" != --socket ]; do shift; done; : > \"$2\"; exec sleep 30 ;;\n\
             mcp) read -r line\n\
               id=$(printf '%s' \"$line\" | sed 's/.*\"id\":\\([0-9]*\\).*/\\1/')\n\
               printf '{init}\\n' \"$id\"; cat > /dev/null ;;\n\
             stop) kill \"$(cat '{d}/pid')\" ;;\n\
             esac"
        ),
    )
}

/// The default config with every model server where nothing listens.
fn config() -> Config {
    let mut cfg = Config::default();
    // The mode that needs the picker, so the doctor has a fix to give for it.
    cfg.general.listen_mode = wingsuit_core::config::ListenMode::Always;
    cfg.models.picker_endpoint = "http://127.0.0.1:1/v1/systemone".into();
    cfg.models.quick_endpoint = "http://127.0.0.1:1/v1/systemone".into();
    cfg.models.ollama_url = "http://127.0.0.1:1".into();
    cfg
}

fn opts(socket: Option<PathBuf>) -> RunOpts {
    let decider = Arc::new(FakeDecider::new(|_| {
        Err(DecideError::Unavailable("unused".into()))
    })) as Arc<dyn Decider>;
    let refuse = || Arc::new(wingsuit_llm::fake::FakeLlm::new(Vec::new()));
    RunOpts {
        socket,
        driver: DriverChoice::Cua,
        deciders: Some((decider.clone(), decider)),
        llm: None,
        llm_clients: Some(LlmClients {
            anthropic: refuse(),
            ollama: refuse(),
        }),
        trace: TraceChoice::Memory(Arc::new(MemorySink::new())),
        ears: EarsChoice::Off,
        credentials: CredentialChoice::Env(HashMap::new()),
        headless: false,
        voxtral: Default::default(),
    }
}

fn says(text: &'static str) -> impl Fn(&CoreMsg) -> bool {
    move |m| matches!(m, CoreMsg::Bar(bar) if bar.text == text)
}

/// The core is up with the shell connected, the bar says `why`, and a typed command gets `why`
/// again as a waiting bar.
async fn stays_up_and_says(env: &Env, why: &'static str) -> (Runtime, FakeShell) {
    let socket = env.home.path().join("core.sock");
    let rt = Runtime::start(config(), opts(Some(socket.clone())))
        .await
        .expect("the core stays up");
    let mut shell = FakeShell::connect(&socket).await.unwrap();
    shell.hello().await.unwrap();
    let bar = shell.recv_until(says(why), T).await;
    assert!(
        matches!(&bar, Some(CoreMsg::Bar(b)) if b.kind == BarKind::Waiting),
        "a waiting bar says {why:?} on connect: {:?}",
        shell.received()
    );

    shell
        .send(ShellMsg::UserTyped {
            text: "click reply".into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();
    assert!(
        shell.recv_until(says(why), T).await.is_some(),
        "a typed command gets the reason: {:?}",
        shell.received()
    );
    (rt, shell)
}

#[tokio::test]
async fn a_missing_cua_driver_is_said() {
    let env = env(|dir| dir.join("nothing-here")).await;
    let (rt, _shell) = stays_up_and_says(&env, MISSING).await;
    rt.shutdown().await;
}

#[tokio::test]
async fn a_cua_driver_that_does_not_start_is_said_and_the_doctor_still_answers() {
    let env = env(dies).await;
    let (rt, mut shell) = stays_up_and_says(&env, DID_NOT_START).await;
    shell
        .send(ShellMsg::DoctorRequest(NoFields {}))
        .await
        .unwrap();
    let Some(CoreMsg::Doctor { checks }) = shell
        .recv_until(|m| matches!(m, CoreMsg::Doctor { .. }), T * 2)
        .await
    else {
        panic!("no doctor report: {:?}", shell.received());
    };
    let cua = checks.iter().find(|c| c.id == "cua_driver").unwrap();
    assert!(!cua.ok && cua.detail.contains("did not start"), "{cua:?}");
    let picker = checks.iter().find(|c| c.id == "picker").unwrap();
    let me = std::env::current_exe().unwrap();
    assert_eq!(
        picker.fix.as_deref(),
        Some(format!("Run {} models up to start Kev.", me.display()).as_str()),
        "the app's core has no wingsuit on PATH: {picker:?}"
    );
    rt.shutdown().await;
}

#[tokio::test]
async fn a_cua_driver_of_another_version_is_said() {
    let env = env(old_version).await;
    let (rt, _shell) = stays_up_and_says(&env, WRONG_VERSION).await;
    rt.shutdown().await;
}

/// `wingsuit do` and `wingsuit mcp` run a core with no shell: the task ends with the reason.
#[tokio::test]
async fn a_headless_task_fails_with_the_reason() {
    let _env = env(dies).await;
    let rt = Runtime::start(config(), opts(None))
        .await
        .expect("the core stays up");
    let report = rt.run_task("open Notes", TaskOverrides::default(), T).await;
    assert!(report.finished, "{report:?}");
    assert_eq!(
        report.outcomes.last().map(|(_, out)| out),
        Some(&StepOutcome::Failed(DID_NOT_START.into())),
        "{report:?}"
    );
    rt.shutdown().await;
}
