//! The picker warm-up on intent: at most one in flight, none within 20 s of any decide or
//! warm-up, never waited on, and a failure is only a `picker.warm` mark. A planner on this Mac
//! loads after the picker, and a cloud one is never contacted.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use wingsuit_core::config::Config;
use wingsuit_core::sidecars::warm_up_request;
use wingsuit_core::warm::{MODEL_WARM, PICKER_WARM, WARM_QUIET, Warmer, warm_allowed};
use wingsuit_decide::{DecideError, Decider, FakeDecider, SystemOneResponse};
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::router::{LlmConfig, LlmRouter};
use wingsuit_trace::{MemorySink, Tracer};

fn ok_decider(delay: Duration) -> Arc<FakeDecider> {
    Arc::new(
        FakeDecider::new(|_| {
            Ok(SystemOneResponse {
                answers: Default::default(),
                server_ms: None,
            })
        })
        .with_delay(delay),
    )
}

struct Rig {
    picker: Arc<FakeDecider>,
    sink: Arc<MemorySink>,
    warmer: Arc<Warmer>,
    quick: Arc<dyn Decider>,
    pick: Arc<dyn Decider>,
    cloud: Arc<FakeLlm>,
    ollama: Arc<FakeLlm>,
}

/// The planner is in the cloud, so only the picker is warmed.
fn rig(picker: Arc<FakeDecider>) -> Rig {
    rig_with(picker, true)
}

fn rig_with(picker: Arc<FakeDecider>, use_cloud: bool) -> Rig {
    let cloud = Arc::new(FakeLlm::new(Vec::new()));
    let ollama = Arc::new(FakeLlm::new(Vec::new()));
    let llm = Arc::new(LlmRouter::new(
        LlmConfig::default(),
        Some(cloud.clone()),
        ollama.clone(),
        use_cloud,
    ));
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let (warmer, quick, pick) = Warmer::wrap(
        picker.clone() as Arc<dyn Decider>,
        picker.clone() as Arc<dyn Decider>,
        tokio::sync::watch::channel(llm).1,
        tracer,
    );
    Rig {
        picker,
        sink,
        warmer,
        quick,
        pick,
        cloud,
        ollama,
    }
}

fn warm_marks(sink: &MemorySink) -> Vec<serde_json::Value> {
    marks(sink, PICKER_WARM)
}

fn marks(sink: &MemorySink, name: &str) -> Vec<serde_json::Value> {
    sink.spans()
        .into_iter()
        .filter(|s| s.name == name)
        .map(|s| s.attrs)
        .collect()
}

/// Lets spawned tasks run (paused time, so no wall clock passes).
async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn one_intent_sends_one_warm_up_without_waiting() {
    let r = rig(ok_decider(Duration::from_secs(7)));
    let start = tokio::time::Instant::now();
    assert!(r.warmer.warm("hotkey"));
    assert_eq!(
        start.elapsed(),
        Duration::ZERO,
        "never waits on the warm-up"
    );
    settle().await;
    assert_eq!(r.picker.requests(), vec![warm_up_request()]);
    tokio::time::sleep(Duration::from_secs(8)).await;
    let marks = warm_marks(&r.sink);
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert_eq!(marks[0]["ok"], json!(true));
    assert_eq!(marks[0]["ms"], json!(7000));
    assert_eq!(marks[0]["cause"], json!("hotkey"));
}

#[tokio::test(start_paused = true)]
async fn two_intents_within_the_quiet_window_send_one() {
    let r = rig(ok_decider(Duration::from_millis(300)));
    assert!(r.warmer.warm("hotkey"));
    settle().await;
    // Still in flight.
    assert!(!r.warmer.warm("panel_open"));
    tokio::time::sleep(Duration::from_secs(1)).await;
    // Finished, but within 20 s.
    assert!(!r.warmer.warm("panel_typing"));
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!r.warmer.warm("hotkey"));
    assert_eq!(r.picker.requests().len(), 1);
    // Past the quiet window, a new intent warms again.
    tokio::time::sleep(WARM_QUIET).await;
    assert!(r.warmer.warm("hotkey"));
    settle().await;
    assert_eq!(r.picker.requests().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_recent_decide_suppresses_it() {
    let r = rig(ok_decider(Duration::from_millis(200)));
    let req = warm_up_request();
    r.pick.ask(&req).await.unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(!r.warmer.warm("hotkey"), "a pick 5 s ago");
    assert_eq!(r.picker.requests().len(), 1);

    tokio::time::sleep(WARM_QUIET).await;
    r.quick.ask(&req).await.unwrap();
    assert!(!r.warmer.warm("hotkey"), "a quick bundle just now");

    // A decide still running counts too: it warms the picker itself.
    tokio::time::sleep(WARM_QUIET).await;
    let pick = r.pick.clone();
    let running = tokio::spawn(async move { pick.ask(&warm_up_request()).await });
    settle().await;
    assert!(!r.warmer.warm("hotkey"), "a decide in flight");
    running.await.unwrap().unwrap();
    assert_eq!(r.picker.requests().len(), 3, "no warm-up was sent");
    assert!(warm_marks(&r.sink).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_dropped_decide_still_counts_as_finished() {
    let r = rig(ok_decider(Duration::from_secs(10)));
    let pick = r.pick.clone();
    // A decide the step abandoned at its timeout.
    let _ = tokio::time::timeout(Duration::from_millis(1500), async move {
        pick.ask(&warm_up_request()).await
    })
    .await;
    assert!(!r.warmer.warm("hotkey"));
    tokio::time::sleep(WARM_QUIET).await;
    assert!(r.warmer.warm("hotkey"), "nothing in flight any more");
}

#[tokio::test(start_paused = true)]
async fn a_refused_connection_only_marks() {
    let picker = Arc::new(FakeDecider::new(|_| {
        Err(DecideError::Unavailable("connection refused".into()))
    }));
    let r = rig(picker);
    assert!(r.warmer.warm("hotkey"));
    settle().await;
    let marks = warm_marks(&r.sink);
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert_eq!(marks[0]["ok"], json!(false));
    assert!(marks[0]["ms"].is_u64());
    // A failed warm-up counts for the quiet window too: a down Kev is not hammered.
    assert!(!r.warmer.warm("hotkey"));
    assert_eq!(r.picker.requests().len(), 1);
}

#[test]
fn never_to_a_remote_picker_in_local_only_mode() {
    let mut cfg = Config::default();
    assert!(cfg.privacy.local_only);
    assert!(warm_allowed(&cfg));
    cfg.models.picker_endpoint = "http://10.1.2.3:8080/v1/systemone".into();
    assert!(!warm_allowed(&cfg));
    cfg.privacy.local_only = false;
    assert!(warm_allowed(&cfg));
}

/// The router asks the quick bundle again on the picker only when they are different
/// deciders: wrapping one decider must keep it one.
#[test]
fn one_decider_stays_one_after_wrapping() {
    let r = rig(ok_decider(Duration::ZERO));
    assert!(Arc::ptr_eq(&r.quick, &r.pick));
    let other = ok_decider(Duration::ZERO) as Arc<dyn Decider>;
    let tracer = Tracer::new("test", Arc::new(MemorySink::new()));
    let llm = LlmRouter::new(LlmConfig::default(), None, r.ollama.clone(), false);
    let (_, quick, pick) = Warmer::wrap(
        other,
        r.picker.clone() as Arc<dyn Decider>,
        tokio::sync::watch::channel(Arc::new(llm)).1,
        tracer,
    );
    assert!(!Arc::ptr_eq(&quick, &pick));
}

#[tokio::test(start_paused = true)]
async fn a_planner_on_this_mac_loads_after_the_picker() {
    let r = rig_with(ok_decider(Duration::from_millis(300)), false);
    assert!(r.warmer.warm("speech"));
    settle().await;
    assert!(r.ollama.preloads().is_empty(), "one warm-up at a time");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(r.ollama.preloads(), ["qwen3.5:9b"]);
    let loads = marks(&r.sink, MODEL_WARM);
    assert_eq!(loads.len(), 1, "{loads:?}");
    assert_eq!(loads[0]["ok"], json!(true));
    assert_eq!(loads[0]["loaded"], json!(true));
    assert_eq!(loads[0]["model"], json!("qwen3.5:9b"));
    assert_eq!(loads[0]["cause"], json!("speech"));
    assert!(loads[0]["ms"].is_u64());

    assert!(!r.warmer.warm("hotkey"), "both are warm");
    tokio::time::sleep(WARM_QUIET).await;
    assert!(r.warmer.warm("hotkey"));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(r.ollama.preloads().len(), 2);
    // Loading asks for nothing and writes nothing.
    assert!(r.ollama.requests().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_busy_picker_does_not_hold_the_planner_back() {
    let r = rig_with(ok_decider(Duration::from_millis(200)), false);
    r.pick.ask(&warm_up_request()).await.unwrap();
    assert!(r.warmer.warm("hotkey"));
    settle().await;
    assert_eq!(r.picker.requests().len(), 1, "the picker is warm already");
    assert_eq!(r.ollama.preloads().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_cloud_planner_is_never_contacted() {
    let r = rig(ok_decider(Duration::ZERO));
    assert!(r.warmer.warm("hotkey"));
    settle().await;
    assert_eq!(warm_marks(&r.sink).len(), 1);
    assert!(marks(&r.sink, MODEL_WARM).is_empty());
    for llm in [&r.cloud, &r.ollama] {
        assert!(llm.preloads().is_empty());
        assert!(llm.requests().is_empty());
    }
}
