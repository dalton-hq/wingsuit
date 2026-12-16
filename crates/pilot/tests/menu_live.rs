//! "play" against the real Spotify window, as a dry run: the real cua-driver snapshot and the
//! real menu read, nothing pressed, and no model call. `#[ignore]`: run by hand with
//! `cargo test -p wingsuit-pilot --test menu_live -- --ignored --nocapture`.

use std::sync::Arc;

use wingsuit_decide::{DecideError, FakeDecider, Router};
use wingsuit_hands::Driver;
use wingsuit_hands::cua::{CuaMcpDriver, find_binary};
use wingsuit_pilot::agent::AgentCtx;
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_pilot::ui::{RecordingUi, UiOut};
use wingsuit_trace::{MemorySink, Tracer, names};

#[tokio::test]
#[ignore = "reads the real Spotify window and menus (dry run)"]
async fn play_in_real_spotify_would_press_playback_play() {
    let Some(binary) = find_binary() else {
        println!("cua-driver not installed: skipped");
        return;
    };
    let driver = Arc::new(CuaMcpDriver::direct(binary));
    let windows = driver.list_windows().await.expect("list_windows");
    let Some(win) = windows
        .into_iter()
        .find(|w| w.app_name == "Spotify" && w.on_screen)
    else {
        println!("Spotify has no window: skipped");
        return;
    };
    let decider = Arc::new(FakeDecider::new(|_| {
        Err(DecideError::Unavailable("no model in this check".into()))
    }));
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("live", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let (ctx, _tx) = AgentCtx::new(
        "A",
        driver.clone() as Arc<dyn Driver>,
        router,
        Arc::new(RecordingUi::default()) as Arc<dyn UiOut>,
        tracer,
        Arc::new(PilotConfig {
            dry_run: true,
            headless: true,
            ..PilotConfig::default()
        }),
    );
    let snap = driver
        .snapshot(&ctx.session, win.win)
        .await
        .expect("snapshot");
    println!("Spotify window: {} elements", snap.elements.len());
    for e in &snap.elements {
        println!("  {} {:?}", e.role, e.label);
    }
    let out = run_step(
        &ctx,
        &win,
        &Intent {
            utterance: 1,
            text: "play".into(),
            hint: None,
            dictation: None,
            keys: None,
            phase: Phase::EndOfTurn,
        },
    )
    .await;
    println!("outcome: {out:?}");
    for s in sink.spans().iter().filter(|s| s.name == names::DECIDE_RULE) {
        println!("decide.rule {}", s.attrs);
    }
    assert!(decider.requests().is_empty(), "no model call");
    match out {
        StepOutcome::WouldDo { label, .. } => {
            assert!(label.starts_with("Playback › "), "{label}");
        }
        other => panic!("{other:?}"),
    }
}
