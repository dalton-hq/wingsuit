//! Router: concurrent quick and pick bundles, quick → pick fallback, decide spans.

use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use wingsuit_decide::bundles::state_text;
use wingsuit_decide::decision::{ActionKind, SpeechKind};
use wingsuit_decide::router::{DecideInput, Router};
use wingsuit_decide::{
    Answer, DecideError, FakeDecider, Question, SystemOneRequest, SystemOneResponse,
};
use wingsuit_trace::{MemorySink, Tracer, names};

const SCREEN: &str = "App: Mail — window \"Inbox – 12 unread\"\nFocused: row \"Anna Chen\"";

/// Answers any bundle: `for_me` is `for_me`, other yes/no questions 0.5, every choice its
/// first option at 0.6, every score its lowest level.
fn responder(
    for_me: f32,
) -> impl Fn(&SystemOneRequest) -> Result<SystemOneResponse, DecideError> + Send + Sync + 'static {
    move |req| {
        let answers = req
            .questions
            .iter()
            .map(|(id, q)| {
                let a = match q {
                    Question::Noul { .. } => Answer::Noul {
                        yes: if id == "for_me" { for_me } else { 0.5 },
                    },
                    Question::Choice { criteria, .. } => {
                        let best = criteria.keys().next().unwrap().clone();
                        Answer::Choice {
                            probs: criteria
                                .keys()
                                .map(|k| (k.clone(), if *k == best { 0.6 } else { 0.1 }))
                                .collect(),
                            best,
                        }
                    }
                    Question::Score { criteria, .. } => Answer::Score {
                        best: 0,
                        probs: vec![1.0 / criteria.len() as f32; criteria.len()],
                    },
                };
                (id.clone(), a)
            })
            .collect();
        Ok(SystemOneResponse {
            answers,
            server_ms: None,
        })
    }
}

fn options() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("3".to_string(), "button \"Archive\" · toolbar".to_string()),
        ("4".to_string(), "button \"Delete\" · toolbar".to_string()),
    ])
}

fn input<'a>(titles: &'a [String], options: &'a BTreeMap<String, String>) -> DecideInput<'a> {
    DecideInput {
        transcript: "archive the email from Anna",
        utterance: 7,
        window_titles: titles,
        options,
        screen_text: SCREEN,
    }
}

fn question_keys(req: &SystemOneRequest) -> Vec<&str> {
    req.questions.keys().map(String::as_str).collect()
}

/// Virtual time: the clock only moves when every task is waiting on a timer, so two 100 ms
/// calls that overlap end at 100 ms and two that run one after the other end at 200 ms. No
/// real time passes, so machine load cannot change the result.
#[tokio::test(start_paused = true)]
async fn runs_quick_and_pick_concurrently() {
    let quick = Arc::new(
        FakeDecider::new(responder(0.1))
            .with_delay(Duration::from_millis(100))
            .with_name("quick-model"),
    );
    let pick = Arc::new(
        FakeDecider::new(responder(0.9))
            .with_delay(Duration::from_millis(100))
            .with_name("pick-model"),
    );
    let router = Router::new(quick.clone(), pick.clone(), Tracer::noop());
    let opts = options();

    let t0 = Instant::now();
    let d = router.decide(input(&[], &opts)).await.unwrap();
    let took = t0.elapsed();
    assert!(took >= Duration::from_millis(100), "{took:?}");
    assert!(
        took < Duration::from_millis(150),
        "ran in sequence: {took:?}"
    );

    assert_eq!(d.quick.for_me, 0.1);
    // The fake answers the first option sent, and `kind` goes out in its pinned order.
    assert_eq!(d.quick.kind, SpeechKind::Command);
    assert_eq!(d.quick.risk, 1);
    let p = d.pick.expect("a pick");
    assert_eq!(p.element_n, Some(3));
    assert_eq!(p.action, ActionKind::Click);
    assert!(d.t_ns > 0);

    // The state is the transcript then the screen; the numbered elements are only criteria.
    let q = quick.requests();
    let k = pick.requests();
    assert_eq!(q.len(), 1);
    assert_eq!(k.len(), 1);
    assert_eq!(
        question_keys(&q[0]),
        ["for_me", "kind", "risk", "still_talking"]
    );
    assert_eq!(question_keys(&k[0]), ["action", "element"]);
    let state = state_text("archive the email from Anna", SCREEN);
    assert_eq!(q[0].state, state);
    assert_eq!(k[0].state, state);
    assert!(!state.contains("Delete"));
}

#[tokio::test]
async fn window_question_reaches_the_decision() {
    let quick = Arc::new(FakeDecider::new(responder(0.1)));
    let pick = Arc::new(FakeDecider::new(responder(0.9)));
    let router = Router::new(quick.clone(), pick, Tracer::noop());
    let titles = vec!["Inbox – 12 unread".to_string(), "Re: Q4 totals".to_string()];
    let opts = options();
    let d = router.decide(input(&titles, &opts)).await.unwrap();
    assert_eq!(d.quick.window, Some(("Inbox – 12 unread".to_string(), 0.6)));
    assert!(quick.requests()[0].questions.contains_key("window"));
}

#[tokio::test]
async fn router_quick_falls_back_to_picker() {
    let quick = Arc::new(FakeDecider::new(|_| {
        Err(DecideError::Unavailable("connection refused".into()))
    }));
    let pick = Arc::new(FakeDecider::new(responder(0.9)));
    let router = Router::new(quick.clone(), pick.clone(), Tracer::noop());
    let opts = options();

    let d = router.decide(input(&[], &opts)).await.unwrap();
    assert_eq!(d.quick.for_me, 0.9, "quick answers come from the picker");
    assert!(d.pick.is_some());
    assert_eq!(quick.requests().len(), 1);
    let mut asked: Vec<Vec<&str>> = Vec::new();
    let reqs = pick.requests();
    for r in &reqs {
        asked.push(question_keys(r));
    }
    asked.sort();
    assert_eq!(
        asked,
        vec![
            vec!["action", "element"],
            vec!["for_me", "kind", "risk", "still_talking"]
        ]
    );
}

#[tokio::test]
async fn other_quick_errors_do_not_fall_back() {
    let quick = Arc::new(FakeDecider::new(|_| Err(DecideError::Timeout)));
    let pick = Arc::new(FakeDecider::new(responder(0.9)));
    let router = Router::new(quick, pick.clone(), Tracer::noop());
    let opts = options();
    assert_eq!(
        router.decide(input(&[], &opts)).await,
        Err(DecideError::Timeout)
    );
    assert_eq!(pick.requests().len(), 1, "only the pick bundle");
}

#[tokio::test]
async fn unparsable_pick_is_traced_and_dropped() {
    let sink = Arc::new(MemorySink::new());
    let quick = Arc::new(FakeDecider::new(responder(0.1)));
    // A well-formed response whose `action` names no known action.
    let pick = Arc::new(FakeDecider::new(|_| {
        Ok(SystemOneResponse {
            answers: BTreeMap::from([(
                "action".to_string(),
                Answer::Choice {
                    best: "teleport".into(),
                    probs: BTreeMap::from([("teleport".to_string(), 1.0)]),
                },
            )]),
            server_ms: None,
        })
    }));
    let router = Router::new(quick, pick, Tracer::new("run", sink.clone()));
    let opts = options();
    let d = router.decide(input(&[], &opts)).await.unwrap();
    assert_eq!(d.pick, None);
    let pick_span = sink
        .spans()
        .into_iter()
        .find(|s| s.name == names::DECIDE && s.attrs["role"] == "pick")
        .unwrap();
    assert!(
        pick_span.attrs["error"]
            .as_str()
            .unwrap()
            .contains("teleport"),
        "{:?}",
        pick_span.attrs
    );
}

#[tokio::test]
async fn pick_failure_keeps_quick_answers() {
    let quick = Arc::new(FakeDecider::new(responder(0.1)));
    let pick = Arc::new(FakeDecider::new(|_| {
        Err(DecideError::Status(503, "the server is stopping".into()))
    }));
    let router = Router::new(quick, pick, Tracer::noop());
    let opts = options();
    let d = router.decide(input(&[], &opts)).await.unwrap();
    assert_eq!(d.quick.for_me, 0.1);
    assert_eq!(d.pick, None);
    assert_eq!(
        d.pick_error,
        Some(DecideError::Status(503, "the server is stopping".into())),
        "the pick's error is kept, so the caller can tell slow from not running"
    );
}

#[tokio::test]
async fn records_decide_spans() {
    let sink = Arc::new(MemorySink::new());
    let quick = Arc::new(FakeDecider::new(responder(0.1)).with_name("quick-model"));
    let pick = Arc::new(FakeDecider::new(responder(0.9)).with_name("pick-model"));
    let router = Router::new(quick, pick, Tracer::new("run", sink.clone()));
    let opts = options();
    router.decide(input(&[], &opts)).await.unwrap();

    let mut spans: Vec<_> = sink
        .spans()
        .into_iter()
        .filter(|s| s.name == names::DECIDE)
        .collect();
    assert_eq!(spans.len(), 2);
    spans.sort_by_key(|s| s.attrs["role"].as_str().unwrap().to_string());
    assert_eq!(
        spans[0].attrs,
        json!({"model": "pick-model", "questions": 2, "role": "pick"})
    );
    assert_eq!(
        spans[1].attrs,
        json!({"model": "quick-model", "questions": 4, "role": "quick"})
    );
    for s in &spans {
        assert_eq!(s.utterance, Some(7));
        assert!(s.end_ns >= s.start_ns);
    }
}

#[tokio::test]
async fn fallback_and_failures_are_traced() {
    let sink = Arc::new(MemorySink::new());
    let quick = Arc::new(
        FakeDecider::new(|_| Err(DecideError::Unavailable("connection refused".into())))
            .with_name("quick-model"),
    );
    let pick = Arc::new(FakeDecider::new(responder(0.9)).with_name("pick-model"));
    let router = Router::new(quick, pick, Tracer::new("run", sink.clone()));
    let opts = options();
    router.decide(input(&[], &opts)).await.unwrap();

    let spans: Vec<_> = sink
        .spans()
        .into_iter()
        .filter(|s| s.name == names::DECIDE)
        .collect();
    assert_eq!(spans.len(), 3);
    let failed = spans
        .iter()
        .find(|s| s.attrs["model"] == "quick-model")
        .unwrap();
    assert_eq!(failed.attrs["role"], "quick");
    assert!(
        failed.attrs["error"]
            .as_str()
            .unwrap()
            .contains("connection refused")
    );
    let retried = spans
        .iter()
        .find(|s| s.attrs["role"] == "quick" && s.attrs["model"] == "pick-model")
        .unwrap();
    assert_eq!(retried.attrs["fallback"], true);
}

#[tokio::test]
async fn same_decider_does_not_retry_itself() {
    // No quick server configured: both roles share the picker.
    let both = Arc::new(FakeDecider::new(|_| {
        Err(DecideError::Unavailable("connection refused".into()))
    }));
    let router = Router::new(both.clone(), both.clone(), Tracer::noop());
    let opts = options();
    assert!(matches!(
        router.decide(input(&[], &opts)).await,
        Err(DecideError::Unavailable(_))
    ));
    assert_eq!(both.requests().len(), 2, "one quick, one pick, no retry");
}

#[tokio::test]
async fn window_is_not_asked_over_ten_titles() {
    let quick = Arc::new(FakeDecider::new(responder(0.1)));
    let pick = Arc::new(FakeDecider::new(responder(0.9)));
    let router = Router::new(quick.clone(), pick, Tracer::noop());
    let titles: Vec<String> = (0..11).map(|i| format!("Window {i}")).collect();
    let opts = options();
    let d = router.decide(input(&titles, &opts)).await.unwrap();
    assert_eq!(d.quick.window, None);
    assert!(!quick.requests()[0].questions.contains_key("window"));
}

#[tokio::test(start_paused = true)]
async fn quick_alone_does_not_wait_for_or_send_an_unused_pick() {
    let quick = Arc::new(FakeDecider::new(responder(0.86)));
    let pick = Arc::new(FakeDecider::new(responder(0.3)).with_delay(Duration::from_secs(2)));
    let router = Router::new(quick.clone(), pick.clone(), Tracer::noop());
    let before = Instant::now();
    let q = router
        .quick(input(&["Mail".into(), "Notes".into()], &options()))
        .await
        .unwrap();
    assert_eq!(q.for_me, 0.86);
    assert!(q.window.is_some());
    assert!(pick.requests().is_empty());
    assert!(before.elapsed() < Duration::from_millis(10));
    assert_eq!(quick.requests().len(), 1);
}

#[tokio::test]
async fn only_quick_unavailability_falls_back_and_never_adds_an_action() {
    let down = Arc::new(FakeDecider::new(|_| {
        Err(DecideError::Unavailable("down".into()))
    }));
    let pick = Arc::new(FakeDecider::new(responder(0.78)));
    let router = Router::new(down, pick.clone(), Tracer::noop());
    assert_eq!(
        router.quick(input(&[], &options())).await.unwrap().for_me,
        0.78
    );
    assert_eq!(pick.requests().len(), 1);
    assert_eq!(
        question_keys(&pick.requests()[0]),
        ["for_me", "kind", "risk", "still_talking"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_step_only_needs_a_pick_and_a_risk_score_asked_concurrently() {
    let quick = Arc::new(FakeDecider::new(responder(0.9)).with_delay(Duration::from_millis(90)));
    let pick = Arc::new(FakeDecider::new(responder(0.9)).with_delay(Duration::from_millis(90)));
    let router = Router::new(quick.clone(), pick.clone(), Tracer::noop());
    let before = Instant::now();
    let (target, risk) = router.action(input(&[], &options())).await.unwrap();
    assert_eq!(target.unwrap().element_n, Some(3));
    assert_eq!(risk, 1);
    assert!(before.elapsed() < Duration::from_millis(120));
    assert_eq!(question_keys(&quick.requests()[0]), ["risk"]);
    assert_eq!(question_keys(&pick.requests()[0]), ["action", "element"]);
}

#[tokio::test]
async fn the_short_action_path_never_invents_a_missing_risk_score() {
    let broken = Arc::new(FakeDecider::new(|_| {
        Ok(SystemOneResponse {
            answers: BTreeMap::new(),
            server_ms: None,
        })
    }));
    let pick = Arc::new(FakeDecider::new(responder(0.8)));
    let router = Router::new(broken, pick, Tracer::noop());
    assert!(router.action(input(&[], &options())).await.is_err());
}
