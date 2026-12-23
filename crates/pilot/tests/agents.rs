//! Many agents: one per app, run in parallel, each with its own session, token, gate, inbox
//! and undo log; window leases; the user taking a window back; borrowing the screen only after
//! a yes; and Stop for one agent or all of them.
//!
//! Every test runs on paused tokio time and touches no real app, mic or network.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use wingsuit_decide::{
    Answer, DecideError, FakeDecider, Question, SystemOneRequest, SystemOneResponse,
};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_pilot::agents::{AgentManager, Leased};
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::copy;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{BarState, HotkeyAction};
use wingsuit_proto::screen::{WindowRef, WindowSnapshot};
use wingsuit_trace::names;

// ---------------------------------------------------------------- fixture

const NUMBERS: WindowRef = WindowRef {
    pid: 5,
    window_id: 50,
};

const SAFARI: WindowRef = WindowRef {
    pid: 9,
    window_id: 90,
};

fn numbers() -> WindowSnapshot {
    WindowSnapshot {
        info: info(NUMBERS, "Numbers", "com.apple.iWork.Numbers", "Q4", false),
        elements: vec![
            el(0, "AXButton", "Update totals", r(100.0, 40.0)),
            el(1, "AXButton", "Totals A", r(200.0, 40.0)),
            el(2, "AXButton", "Totals B", r(300.0, 40.0)),
        ],
        t_ns: 1,
    }
}

fn safari() -> WindowSnapshot {
    WindowSnapshot {
        info: info(SAFARI, "Safari", "com.apple.Safari", "Start", false),
        elements: vec![el(0, "AXButton", "Reload", r(10.0, 10.0))],
        t_ns: 1,
    }
}

const TWO_APPS: &str = "reply to Dana in Mail, then update totals in Numbers";

fn driver() -> Arc<FakeDriver> {
    let d = mail_driver();
    d.add_window(numbers());
    d.add_window(safari());
    d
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

/// `(said, label, conf)`: the first rule whose words the request holds picks `label` to click.
fn brain(rules: &'static [(&'static str, &'static str, f32)]) -> FakeDecider {
    FakeDecider::new(move |req: &SystemOneRequest| {
        let state = req.state.to_lowercase();
        let rule = rules.iter().find(|(s, ..)| state.contains(s));
        let mut answers = BTreeMap::new();
        for (id, q) in &req.questions {
            let a = match (id.as_str(), q) {
                ("element", Question::Choice { criteria, .. }) => {
                    let found = rule.and_then(|(_, label, conf)| {
                        criteria
                            .iter()
                            .find(|(_, line)| line.contains(&format!("\"{label}\"")))
                            .map(|(k, _)| (k.clone(), *conf))
                    });
                    let (best, p) =
                        found.unwrap_or_else(|| (criteria.keys().next().unwrap().clone(), 0.3));
                    choice(criteria, &best, p)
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
        Ok::<_, DecideError>(SystemOneResponse {
            answers,
            server_ms: None,
        })
    })
}

const RULES: &[(&str, &str, f32)] = &[
    ("reply to dana", "Reply", 0.9),
    // Ruling 3b: with no LLM or vision configured, a safe pick is guessed from 0.05 up. Below
    // that every option is out: it asks.
    ("which totals", "Totals A", 0.04),
    ("update totals", "Update totals", 0.9),
    ("click totals a", "Totals A", 0.9),
    ("send it", "Send", 0.9),
    ("click flag", "Flag", 0.9),
    ("reload", "Reload", 0.9),
];

fn clicked_labels(p: &P) -> Vec<String> {
    p.fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { target, .. } => Some(label_of(&p.fake, target.win, &target.token)),
            _ => None,
        })
        .collect()
}

fn label_of(d: &FakeDriver, win: WindowRef, token: &str) -> String {
    d.snapshot_of(win)
        .and_then(|s| s.elements.into_iter().find(|e| e.token == token))
        .map_or_else(|| token.to_string(), |e| e.label)
}

fn bars_of(p: &P) -> Vec<BarState> {
    p.ui.rec.bars()
}

// ---------------------------------------------------------------- assign

// ---------------------------------------------------------------- two agents

// ---------------------------------------------------------------- leases

#[tokio::test(start_paused = true)]
async fn lease_conflict_queues_second() {
    let m = Arc::new(AgentManager::new(4, CancellationToken::new()));
    assert_eq!(
        m.acquire("A", MAIL, &CancellationToken::new(), |_| {})
            .await,
        Leased::Yes
    );
    let waiting = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (m2, w2) = (m.clone(), waiting.clone());
    let b = tokio::spawn(async move {
        m2.acquire("B", MAIL, &CancellationToken::new(), move |holder| {
            w2.lock().unwrap().push(copy::waiting_for(holder));
        })
        .await
    });
    tokio::time::sleep(ms(500)).await;
    assert!(!b.is_finished(), "B queues behind A");
    assert_eq!(
        waiting.lock().unwrap().clone(),
        vec!["Waiting for A.".to_string()]
    );
    assert_eq!(m.holder(MAIL).as_deref(), Some("A"));
    m.release_all("A");
    assert_eq!(b.await.unwrap(), Leased::Yes);
    assert_eq!(m.holder(MAIL).as_deref(), Some("B"));

    // A stop ends the wait without the lease.
    let cancel = CancellationToken::new();
    let (m3, c3) = (m.clone(), cancel.clone());
    let c = tokio::spawn(async move { m3.acquire("C", MAIL, &c3, |_| {}).await });
    tokio::time::sleep(ms(100)).await;
    cancel.cancel();
    assert_eq!(c.await.unwrap(), Leased::Cancelled);
    assert_eq!(m.holder(MAIL).as_deref(), Some("B"));
}

// ---------------------------------------------------------------- takeover

/// Both agents still deciding when the user touches a window.
fn slow_decide() -> P {
    let decider = brain(RULES).with_delay(ms(300));
    pilot_harness(driver(), false, decider, PilotConfig::default(), None)
}

// ---------------------------------------------------------------- stop

#[tokio::test(start_paused = true)]
async fn esc_esc_cancels_all_under_100ms() {
    let p = slow_decide();
    type_in(&p, TWO_APPS).await;
    tokio::time::sleep(ms(100)).await;
    let start = Instant::now();
    send(
        &p,
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| !marks_named(&p.sink, names::STOP_ALL_DONE).is_empty()).await;
    assert!(
        start.elapsed() < ms(100),
        "stopped after {:?}",
        start.elapsed()
    );
    tokio::time::sleep(Duration::from_secs(5)).await;
    idle(&p).await;
    assert!(clicked_labels(&p).is_empty(), "nothing acts after Stopped");
    let last = bars_of(&p).last().cloned().unwrap();
    assert_eq!(last.text, copy::STOPPED);
}

// ---------------------------------------------------------------- borrow

// ---------------------------------------------------------------- undo

// ---------------------------------------------------------------- manager

#[tokio::test(start_paused = true)]
async fn a_barge_in_pause_keeps_the_users_holds() {
    let m = AgentManager::new(4, CancellationToken::new());
    let a = m.register("A", m.root().child_token(), None);
    let b = m.register("B", m.root().child_token(), None);
    m.pause_all();
    // Registered during a barge-in: it starts paused.
    let c = m.register("C", m.root().child_token(), None);
    assert!(c.gate.is_paused());
    assert!(m.hold("B"));
    assert!(!m.hold("B"), "held once");
    m.resume_unheld();
    assert!(!a.gate.is_paused());
    assert!(b.gate.is_paused(), "the user's hold stays");
    assert!(m.any_paused());
    assert!(m.resume("B"));
    assert!(!b.gate.is_paused());
    assert!(!m.any_paused());

    // Stop one: the others' tokens live on. Stop-all: every token, and a fresh root.
    let (ta, tb) = (m.root().child_token(), m.root().child_token());
    m.register("A", ta.clone(), None);
    m.register("B", tb.clone(), None);
    m.stop("B");
    assert!(tb.is_cancelled() && !ta.is_cancelled());
    let old = m.root();
    m.stop_all();
    assert!(old.is_cancelled() && ta.is_cancelled());
    assert!(!m.root().is_cancelled());
    assert!(m.child(&ta).is_none(), "no new agent after a stop-all");
    m.unregister(a.id);
}

/// Keys the person types for their own app can land in the agent's window while it is in front
/// for one click. They reach the pilot a moment later, and are no hand on the agent's window.
#[tokio::test(start_paused = true)]
async fn input_made_during_a_lend_is_told_apart_a_moment_after_it() {
    let m = AgentManager::new(4, CancellationToken::new());
    let cancel = CancellationToken::new();
    assert!(!m.has_screen("A"));
    let lend = m.lend("A", &cancel, |_| {}).await;
    assert!(m.has_screen("A") && !m.has_screen("B"));
    drop(lend);
    assert!(m.has_screen("A"), "still arriving");
    tokio::time::sleep(ms(200)).await;
    assert!(!m.has_screen("A"), "the person's own hand counts again");
}

// ---------------------------------------------------------------- notes 7 and 8

// ---------------------------------------------------------------- review 38: leases

/// Critical 1: waiting on a holder that waits (directly or through others) on the requester
/// would never end. The requester does not wait: it is blocked by that holder, and once it
/// gives its windows back the other one goes on.
#[tokio::test(start_paused = true)]
async fn a_lease_cycle_never_waits() {
    let m = Arc::new(AgentManager::new(4, CancellationToken::new()));
    let never = CancellationToken::new();
    assert_eq!(m.acquire("A", MAIL, &never, |_| {}).await, Leased::Yes);
    assert_eq!(m.acquire("B", NUMBERS, &never, |_| {}).await, Leased::Yes);
    let m2 = m.clone();
    let b = tokio::spawn(async move {
        m2.acquire("B", MAIL, &CancellationToken::new(), |_| {})
            .await
    });
    tokio::time::sleep(ms(100)).await;
    assert!(!b.is_finished(), "B waits for A");
    // A wants B's window: waiting would be a cycle.
    let a = tokio::time::timeout(ms(10), m.acquire("A", NUMBERS, &never, |_| {}))
        .await
        .expect("A never waits in a cycle");
    assert_eq!(a, Leased::Blocked("B".into()));
    // A's step ends stuck and gives its windows back: B finishes.
    m.release_all("A");
    assert_eq!(b.await.unwrap(), Leased::Yes);
    assert_eq!(m.holder(MAIL).as_deref(), Some("B"));
}

/// The same through a third agent: A → B → C → A.
#[tokio::test(start_paused = true)]
async fn a_lease_cycle_through_three_agents_never_waits() {
    let m = Arc::new(AgentManager::new(4, CancellationToken::new()));
    let never = CancellationToken::new();
    for (agent, win) in [("A", MAIL), ("B", NUMBERS), ("C", SAFARI)] {
        assert_eq!(m.acquire(agent, win, &never, |_| {}).await, Leased::Yes);
    }
    let waits = [("B", SAFARI), ("C", MAIL)].map(|(agent, win)| {
        let m = m.clone();
        tokio::spawn(async move {
            m.acquire(agent, win, &CancellationToken::new(), |_| {})
                .await
        })
    });
    tokio::time::sleep(ms(100)).await;
    let a = tokio::time::timeout(ms(10), m.acquire("A", NUMBERS, &never, |_| {}))
        .await
        .expect("A never waits in a cycle");
    assert_eq!(a, Leased::Blocked("B".into()));
    m.release_all("A");
    let [b, c] = waits;
    assert_eq!(c.await.unwrap(), Leased::Yes);
    m.release_all("C");
    assert_eq!(b.await.unwrap(), Leased::Yes);
}

/// Critical 1: a wait for a window ends at once when that agent is stopped.
#[tokio::test(start_paused = true)]
async fn stop_during_an_acquire_wait_ends_it() {
    let m = Arc::new(AgentManager::new(4, CancellationToken::new()));
    assert_eq!(
        m.acquire("A", MAIL, &CancellationToken::new(), |_| {})
            .await,
        Leased::Yes
    );
    let tb = m.root().child_token();
    let _seat = m.register("B", tb.clone(), None);
    let m2 = m.clone();
    let b = tokio::spawn(async move { m2.acquire("B", MAIL, &tb, |_| {}).await });
    tokio::time::sleep(ms(100)).await;
    assert!(!b.is_finished());
    m.stop("B");
    let got = tokio::time::timeout(ms(1), b)
        .await
        .expect("ends at once")
        .unwrap();
    assert_eq!(got, Leased::Cancelled);
    assert_eq!(m.holder(MAIL).as_deref(), Some("A"));
}

// ---------------------------------------------------------------- review 38: where a task runs

// ---------------------------------------------------------------- review 38: borrow

// ---------------------------------------------------------------- review 38: what the bar shows

// ---------------------------------------------------------------- review 38: undo which one

// ---------------------------------------------------------------- review 38: minors

// ------------------------------------------------- borrow with nobody to ask
