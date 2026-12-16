//! Task 36: the core's OCR. A request writes the PNG to a private temp file, sends
//! `ocr.request` to the shell and waits up to 2 s for `ocr.result`; the file is gone after the
//! reply, the timeout or an error.
//!
//! Hermetic: a `FakeShell` on a real Unix socket in a short `/tmp` dir and a `FakeDriver`.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use wingsuit_core::config::Config;
use wingsuit_core::link::ShellLink;
use wingsuit_core::runtime::{
    CredentialChoice, DriverChoice, EarsChoice, LlmClients, RunOpts, Runtime, ShellOcr, TraceChoice,
};
use wingsuit_core::testing::FakeShell;
use wingsuit_decide::{DecideError, Decider, FakeDecider};
use wingsuit_hands::fake::FakeDriver;
use wingsuit_pilot::vision::Ocr;
use wingsuit_proto::messages::{CoreMsg, ShellMsg, TextBox};
use wingsuit_proto::screen::Rect;
use wingsuit_trace::MemorySink;

/// Refusing LLM clients: no fallback path may reach a real Ollama on loopback.
fn no_llm() -> Option<LlmClients> {
    let refuse = || Arc::new(wingsuit_llm::fake::FakeLlm::new(Vec::new()));
    Some(LlmClients {
        anthropic: refuse(),
        ollama: refuse(),
    })
}

const T: Duration = Duration::from_secs(5);
const PNG: &[u8] = b"\x89PNG not really";

fn origin() -> Rect {
    Rect {
        x: 10.0,
        y: 20.0,
        w: 800.0,
        h: 600.0,
    }
}

#[tokio::test]
async fn ocr_roundtrip_via_fake_shell() {
    let home = tempfile::Builder::new()
        .prefix("wsocr-")
        .tempdir_in("/tmp")
        .unwrap();
    // SAFETY: this test binary has one test that touches the environment.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let socket = home.path().join("core.sock");
    let decider = Arc::new(FakeDecider::new(|_| Err(DecideError::Timeout))) as Arc<dyn Decider>;
    let rt = Runtime::start(
        Config::default(),
        RunOpts {
            socket: Some(socket.clone()),
            driver: DriverChoice::Fake(Arc::new(FakeDriver::default())),
            deciders: Some((decider.clone(), decider)),
            llm: None,
            llm_clients: no_llm(),
            trace: TraceChoice::Memory(Arc::new(MemorySink::new())),
            ears: EarsChoice::Off,
            credentials: CredentialChoice::Env(HashMap::new()),
            headless: false,
            voxtral: Default::default(),
        },
    )
    .await
    .unwrap();
    let mut shell = FakeShell::connect(&socket).await.unwrap();
    shell.hello().await.unwrap();
    shell
        .recv_until(|m| matches!(m, CoreMsg::Settings { .. }), T)
        .await
        .unwrap();

    let ocr = rt.ocr().expect("a core serving a shell has OCR");
    let job = tokio::spawn(async move { ocr.recognize(PNG, origin()).await });

    let Some(CoreMsg::OcrRequest {
        request,
        png_path,
        origin: sent,
    }) = shell
        .recv_until(|m| matches!(m, CoreMsg::OcrRequest { .. }), T)
        .await
    else {
        panic!("no ocr.request");
    };
    assert_eq!(sent, origin());
    let path = std::path::PathBuf::from(&png_path);
    let name = path.file_name().unwrap().to_string_lossy().to_string();
    // The pid keeps two cores serving shells from deleting each other's images.
    assert_eq!(
        name,
        format!("wingsuit-ocr-{}-{request}.png", std::process::id())
    );
    assert_eq!(path.parent().unwrap(), std::env::temp_dir().as_path());
    assert_eq!(std::fs::read(&path).unwrap(), PNG);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "only the user may read the screenshot");

    let boxes = vec![TextBox {
        text: "Archive".into(),
        frame: Rect {
            x: 20.0,
            y: 140.0,
            w: 70.0,
            h: 20.0,
        },
        confidence: 0.9,
    }];
    shell
        .send(ShellMsg::OcrResult {
            request,
            boxes: boxes.clone(),
        })
        .await
        .unwrap();
    assert_eq!(job.await.unwrap(), Ok(boxes));
    assert!(!path.exists(), "the PNG is deleted after the reply");
    rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn ocr_times_out_after_2s() {
    let dir = tempfile::tempdir().unwrap();
    // No shell is connected: the request goes nowhere and no result ever comes.
    let ocr = Arc::new(ShellOcr::in_dir(
        ShellLink::default(),
        dir.path().to_path_buf(),
    ));
    let start = tokio::time::Instant::now();
    let o = ocr.clone();
    let job = tokio::spawn(async move { o.recognize(PNG, origin()).await });

    tokio::time::sleep(Duration::from_millis(1990)).await;
    assert!(!job.is_finished(), "still waiting before 2 s");
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        1,
        "the PNG is there while the request is out"
    );
    let res = job.await.unwrap();
    assert!(res.is_err(), "{res:?}");
    let waited = start.elapsed();
    assert!(
        waited >= Duration::from_secs(2) && waited < Duration::from_millis(2100),
        "{waited:?}"
    );
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "the PNG is deleted after the timeout"
    );
    // A late result for a timed-out request is dropped.
    assert!(!ocr.deliver(1, Vec::new()));
}

#[tokio::test]
async fn ocr_write_error_leaves_nothing_behind() {
    // A directory the core may read but not write: the image can't be written.
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
    let ocr = ShellOcr::in_dir(ShellLink::default(), dir.path().to_path_buf());
    let res = ocr.recognize(PNG, origin()).await;
    let left = std::fs::read_dir(dir.path()).unwrap().count();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let err = res.expect_err("the write fails");
    assert!(err.contains("writing the OCR image"), "{err}");
    assert_eq!(left, 0, "nothing is left in the directory");
}
