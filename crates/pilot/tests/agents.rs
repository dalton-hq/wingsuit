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
use wingsuit_pilot::agents::{self, AgentManager, Leased};
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::copy;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::plan::TaskSpec;
use wingsuit_pilot::step::StepOutcome;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{
    ActivityKind, AgentState, BarKind, BarState, HotkeyAction, Mark, StepStatus,
};
use wingsuit_proto::screen::{WindowInfo, WindowRef, WindowSnapshot};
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

fn fast() -> PilotConfig {
    PilotConfig {
        // The fastest cursor: a 50 ms flash.
        cursor_speed_ms: 0,
        ..PilotConfig::default()
    }
}

fn harness_cfg(fake: Arc<FakeDriver>, cfg: PilotConfig) -> P {
    pilot_harness(fake, false, brain(RULES), cfg, None)
}

fn harness() -> P {
    harness_cfg(driver(), fast())
}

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

fn sessions_of_clicks(p: &P) -> Vec<(String, String)> {
    p.fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { session, target } => {
                Some((session, label_of(&p.fake, target.win, &target.token)))
            }
            _ => None,
        })
        .collect()
}

fn agent_state(p: &P, name: &str) -> Option<AgentState> {
    status(p)
        .agents
        .into_iter()
        .find(|a| a.name == name)
        .map(|a| a.state)
}

fn bars_of(p: &P) -> Vec<BarState> {
    p.ui.rec.bars()
}

async fn activity(p: &P, win: WindowRef, kind: ActivityKind) {
    send(
        p,
        PilotEvent::Activity {
            win,
            kind,
            x: 1.0,
            y: 1.0,
            t_ns: now_ns(),
        },
    )
    .await;
}

fn task(text: &str, app: Option<&str>) -> TaskSpec {
    TaskSpec {
        text: text.into(),
        dictation: None,
        app_hint: app.map(str::to_string),
        ..TaskSpec::default()
    }
}

fn windows() -> Vec<WindowInfo> {
    vec![mail().info, numbers().info, safari().info]
}

// ---------------------------------------------------------------- assign

#[test]
fn assign_groups_tasks_by_app() {
    let tasks = vec![
        task("reply to Dana in Mail", Some("Mail")),
        task("update totals in Numbers", Some("Numbers")),
        // No app of its own: it goes on where the task before it was.
        task("click Totals A", None),
        task("click flag in Mail", Some("Mail")),
    ];
    let got = agents::assign(tasks.clone(), &windows(), 4);
    let names: Vec<(&str, Vec<&str>)> = got
        .iter()
        .map(|(n, ts)| (n.as_str(), ts.iter().map(|t| t.text.as_str()).collect()))
        .collect();
    assert_eq!(
        names,
        vec![
            ("A", vec!["reply to Dana in Mail", "click flag in Mail"]),
            ("B", vec!["update totals in Numbers", "click Totals A"]),
        ]
    );
    // The first task without an app runs in the focused one.
    let got = agents::assign(vec![task("reply to Dana", None)], &windows(), 4);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, "A");
    // An app named in the words counts like a hint.
    let got = agents::assign(
        vec![task("reply to Dana", None), task("reload Safari", None)],
        &windows(),
        4,
    );
    assert_eq!(got.len(), 2);
    assert_eq!(got[1].0, "B");
}

/// Review 37-38 N4: an app named in quotes groups with that app.
#[test]
fn assign_groups_an_app_named_in_quotes() {
    for text in ["click Totals A in 'Numbers'", "click Totals A in “Numbers”"] {
        // Not the app of the task before it: the app its words name.
        let tasks = vec![
            task("reply to Dana in Mail", Some("Mail")),
            task(text, None),
        ];
        let groups = agents::assign(tasks, &windows(), 4);
        let names: Vec<(String, Vec<String>)> = groups
            .into_iter()
            .map(|(n, ts)| (n, ts.into_iter().map(|t| t.text).collect()))
            .collect();
        assert_eq!(
            names,
            vec![
                ("A".to_string(), vec!["reply to Dana in Mail".to_string()]),
                ("B".to_string(), vec![text.to_string()]),
            ],
            "{text}"
        );
    }
}

#[test]
fn assign_queues_the_rest_on_the_last_agent() {
    let tasks = vec![
        task("reply in Mail", Some("Mail")),
        task("update in Numbers", Some("Numbers")),
        task("reload in Safari", Some("Safari")),
    ];
    let got = agents::assign(tasks.clone(), &windows(), 2);
    let names: Vec<(&str, usize)> = got.iter().map(|(n, ts)| (n.as_str(), ts.len())).collect();
    assert_eq!(names, vec![("A", 1), ("B", 2)]);
    assert_eq!(got[1].1[1].text, "reload in Safari");
    // One agent: everything is A's, in order.
    let got = agents::assign(tasks, &windows(), 1);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].1.len(), 3);
}

// ---------------------------------------------------------------- two agents

#[tokio::test(start_paused = true)]
async fn two_apps_two_agents() {
    let p = harness();
    type_in(&p, TWO_APPS).await;
    idle(&p).await;
    let st = status(&p);
    let cards: Vec<(String, String, Option<WindowRef>)> = st
        .agents
        .iter()
        .map(|a| (a.name.clone(), a.app.clone(), a.win))
        .collect();
    assert_eq!(
        cards,
        vec![
            ("A".to_string(), "Mail".to_string(), Some(MAIL)),
            ("B".to_string(), "Numbers".to_string(), Some(NUMBERS)),
        ]
    );
    let mut by_session = sessions_of_clicks(&p);
    by_session.sort();
    assert_eq!(
        by_session,
        vec![
            ("wingsuit-A".to_string(), "Reply".to_string()),
            ("wingsuit-B".to_string(), "Update totals".to_string()),
        ],
        "each agent in its own session"
    );
    assert!(
        st.agents.iter().all(|a| a.state == AgentState::Done),
        "{:?}",
        st.agents
    );
    assert_eq!(st.outcomes.len(), 2);
    // Every lease was given back: a later request can capture nothing it does not hold.
    let last = bars_of(&p).last().cloned().unwrap();
    assert_eq!(last.kind, BarKind::Idle, "{last:?}");
}

#[tokio::test(start_paused = true)]
async fn one_task_is_still_agent_a() {
    let p = harness();
    type_in(&p, "reply to Dana").await;
    idle(&p).await;
    let st = status(&p);
    assert_eq!(st.agents.len(), 1);
    assert_eq!(st.agents[0].name, "A");
    assert!(bars_of(&p).iter().all(|b| b.kind != BarKind::Agents));
    assert_eq!(clicked_labels(&p), vec!["Reply"]);
}

#[tokio::test(start_paused = true)]
async fn agents_run_in_parallel() {
    let fake = driver();
    fake.set_latency_for("click", ms(200));
    let p = harness_cfg(fake, fast());
    let start = Instant::now();
    type_in(&p, TWO_APPS).await;
    idle(&p).await;
    assert_eq!(clicked_labels(&p).len(), 2);
    let took = start.elapsed();
    assert!(took < ms(350), "both finished after {took:?}");
}

#[tokio::test(start_paused = true)]
async fn bar_shows_agents_summary() {
    let fake = driver();
    fake.set_latency_for("click", ms(500));
    let p = harness_cfg(fake, fast());
    type_in(&p, TWO_APPS).await;
    until(|| {
        bars_of(&p).iter().any(|b| {
            b.kind == BarKind::Agents && b.text == "A clicking reply · B clicking update totals"
        })
    })
    .await;
    let bar = bars_of(&p)
        .into_iter()
        .rfind(|b| b.kind == BarKind::Agents)
        .unwrap();
    let dots: Vec<&str> = bar.agents.iter().map(|d| d.agent.as_str()).collect();
    assert_eq!(dots, vec!["A", "B"], "one dot per agent");
    idle(&p).await;
}

#[tokio::test(start_paused = true)]
async fn ghost_cursor_per_agent_labels() {
    let p = harness();
    type_in(&p, TWO_APPS).await;
    idle(&p).await;
    let labels: Vec<(String, String, AgentState)> = cursors(&p.ui)
        .into_iter()
        .filter_map(|m| match m {
            Mark::GhostCursor {
                agent,
                label,
                state,
                ..
            } => Some((agent, label, state)),
            _ => None,
        })
        .collect();
    for (agent, working) in [
        ("A", "A · Clicking Reply"),
        ("B", "B · Clicking Update totals"),
    ] {
        let mine: Vec<&(String, String, AgentState)> =
            labels.iter().filter(|(a, ..)| a == agent).collect();
        assert!(
            mine.iter()
                .any(|(_, l, s)| l == working && *s == AgentState::Working),
            "{labels:?}"
        );
        let last = mine.last().unwrap();
        assert_eq!(
            (last.1.as_str(), last.2),
            (format!("{agent} · done").as_str(), AgentState::Done),
            "{labels:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_question_shows_waiting_for_you_and_its_answer_reaches_that_agent() {
    let p = harness();
    type_in(
        &p,
        "reply to Dana in Mail, then update which totals in Numbers",
    )
    .await;
    until(|| {
        p.ui.rec
            .marks()
            .iter()
            .any(|m| matches!(m, Mark::Badges { agent, .. } if agent == "B"))
    })
    .await;
    until(|| {
        cursors(&p.ui).iter().any(|m| {
            matches!(m, Mark::GhostCursor { label, state, .. }
                if label == "B · waiting for you" && *state == AgentState::Waiting)
        })
    })
    .await;
    send(
        &p,
        PilotEvent::Answer {
            agent: "B".into(),
            question: 1,
            choice: 2,
        },
    )
    .await;
    idle(&p).await;
    let clicks = sessions_of_clicks(&p);
    assert!(
        clicks.contains(&("wingsuit-B".to_string(), "Totals A".to_string()))
            || clicks
                .iter()
                .any(|(s, l)| s == "wingsuit-B" && l.starts_with("Totals")),
        "{clicks:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_new_typed_command_skips_unanswered_badges_but_keeps_other_work() {
    let p = slow_decide();
    type_in(
        &p,
        "reply to Dana in Mail, then update which totals in Numbers",
    )
    .await;
    until(|| agent_state(&p, "B") == Some(AgentState::Waiting)).await;
    type_in(&p, "click flag").await;
    idle(&p).await;
    assert_eq!(clicked_labels(&p), vec!["Reply", "Flag"]);
    assert!(marks_named(&p.sink, names::STOP_ALL_REQUESTED).is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_answer_already_sent_to_the_badges_wins_over_the_next_request() {
    let p = harness();
    type_in(&p, "update which totals in Numbers").await;
    until(|| agent_state(&p, "A") == Some(AgentState::Waiting)).await;
    type_in(&p, "2").await;
    type_in(&p, "click flag").await;
    idle(&p).await;
    let clicks = clicked_labels(&p);
    assert_eq!(clicks.len(), 2, "{clicks:?}");
    assert_eq!(clicks[1], "Flag");
}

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

#[tokio::test(start_paused = true)]
async fn leases_are_held_while_working_and_given_back() {
    let fake = driver();
    fake.set_latency_for("click", ms(1000));
    let p = harness_cfg(fake, fast());
    type_in(&p, TWO_APPS).await;
    // While they work, each captures only its own leased window.
    until(|| captures(&p.fake) >= 2).await;
    let caps: Vec<(String, WindowRef)> = p
        .fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::CapturePng { session, win } => Some((session, win)),
            _ => None,
        })
        .collect();
    assert!(caps.contains(&("wingsuit-A".into(), MAIL)), "{caps:?}");
    assert!(caps.contains(&("wingsuit-B".into(), NUMBERS)), "{caps:?}");
    assert!(
        caps.iter()
            .all(|(s, w)| (s == "wingsuit-A") == (*w == MAIL))
    );
    idle(&p).await;
    // Given back: activity in either window now does nothing.
    let before = bars_of(&p).len();
    activity(&p, MAIL, ActivityKind::MouseDown).await;
    idle(&p).await;
    assert_eq!(bars_of(&p).len(), before);
}

// ---------------------------------------------------------------- takeover

/// Trackpad and wheel activity moves the viewport without taking over the window.
#[tokio::test(start_paused = true)]
async fn scrolling_during_an_agent_scroll_never_pauses_or_replays_it() {
    let fake = driver();
    fake.set_latency_for("scroll", ms(1000));
    let p = pilot_harness(
        fake,
        false,
        picker(&[rule("scroll down", "Body", "scroll")]),
        fast(),
        None,
    );
    type_in(&p, "scroll down").await;
    until(|| {
        p.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::Scroll { .. }))
    })
    .await;
    activity(&p, MAIL, ActivityKind::Scroll).await;
    tokio::time::sleep(ms(10)).await;
    assert_ne!(agent_state(&p, "A"), Some(AgentState::Paused));
    idle(&p).await;
    assert!(marks_named(&p.sink, names::TAKEOVER).is_empty());
    assert_eq!(
        p.fake
            .calls()
            .iter()
            .filter(|c| matches!(c, DriverCall::Scroll { .. }))
            .count(),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn wheel_during_planning_follows_the_moved_target_without_touching_the_other_window() {
    let p = slow_decide();
    type_in(&p, TWO_APPS).await;
    tokio::time::sleep(ms(100)).await;
    let mut fresh = numbers();
    fresh.elements[0].frame.y += 145.;
    fresh.elements[0].token = "fresh-totals".into();
    fresh.elements[1].token = "old-position".into();
    fresh.elements[1].frame.y = 40.;
    p.fake.add_window(fresh);
    for _ in 0..3 {
        activity(&p, NUMBERS, ActivityKind::Scroll).await;
        tokio::time::sleep(ms(35)).await;
    }
    assert_ne!(agent_state(&p, "B"), Some(AgentState::Paused));
    idle(&p).await;
    let mut labels = clicked_labels(&p);
    labels.sort();
    assert_eq!(labels, ["Reply", "Update totals"]);
    assert!(bars_of(&p).iter().all(|b| b.kind != BarKind::Paused));
    assert!(marks_named(&p.sink, names::TAKEOVER).is_empty());
}

#[tokio::test(start_paused = true)]
async fn wheel_during_glide_never_clicks_an_unrelated_replacement() {
    let p = harness();
    type_in(&p, "update totals in Numbers").await;
    until(|| captures(&p.fake) > 0).await;
    let mut fresh = numbers();
    fresh.elements[0].label = "Publish".into();
    p.fake.add_window(fresh);
    activity(&p, NUMBERS, ActivityKind::Scroll).await;
    tokio::time::sleep(ms(100)).await;
    assert_ne!(agent_state(&p, "A"), Some(AgentState::Paused));
    idle(&p).await;
    assert!(clicked_labels(&p).is_empty());
}

/// Both agents still deciding when the user touches a window.
fn slow_decide() -> P {
    let decider = brain(RULES).with_delay(ms(300));
    pilot_harness(driver(), false, decider, fast(), None)
}

#[tokio::test(start_paused = true)]
async fn activity_pauses_only_owner() {
    let p = slow_decide();
    type_in(&p, TWO_APPS).await;
    tokio::time::sleep(ms(100)).await;
    activity(&p, NUMBERS, ActivityKind::KeyDown).await;
    until(|| agent_state(&p, "B") == Some(AgentState::Paused)).await;
    let paused = bars_of(&p)
        .into_iter()
        .rfind(|b| b.kind == BarKind::Paused)
        .expect("a paused bar");
    assert_eq!(paused.text, copy::paused("B", "Numbers"));
    assert_eq!(paused.text, "Agent B paused in Numbers");
    // A goes on; B holds.
    tokio::time::sleep(ms(3000)).await;
    assert_eq!(clicked_labels(&p), vec!["Reply"]);
    assert_eq!(agent_state(&p, "B"), Some(AgentState::Paused));
    assert_ne!(agent_state(&p, "A"), Some(AgentState::Paused));
    // Clean up.
    send(&p, PilotEvent::Resume { agent: "B".into() }).await;
    idle(&p).await;
}

#[tokio::test(start_paused = true)]
async fn a_new_typed_command_retires_only_the_agent_held_by_takeover() {
    let p = slow_decide();
    type_in(&p, TWO_APPS).await;
    tokio::time::sleep(ms(100)).await;
    activity(&p, NUMBERS, ActivityKind::MouseDown).await;
    until(|| agent_state(&p, "B") == Some(AgentState::Paused)).await;
    type_in(&p, "click flag").await;
    idle(&p).await;
    assert_eq!(clicked_labels(&p), vec!["Reply", "Flag"]);
    assert_ne!(agent_state(&p, "B"), Some(AgentState::Paused));
    assert!(marks_named(&p.sink, names::STOP_ALL_REQUESTED).is_empty());
}

#[tokio::test(start_paused = true)]
async fn takeover_does_not_hold_or_cancel_the_next_queued_turn_of_the_same_agent() {
    let p = slow_decide();
    type_in(&p, "reply to Dana in Mail").await;
    type_in(&p, "update totals in Numbers").await;
    tokio::time::sleep(ms(100)).await;
    activity(&p, MAIL, ActivityKind::MouseDown).await;
    until(|| agent_state(&p, "A") == Some(AgentState::Paused)).await;
    type_in(&p, "click flag").await;
    idle(&p).await;
    assert_eq!(clicked_labels(&p), vec!["Update totals", "Flag"]);
}

#[tokio::test(start_paused = true)]
async fn a_new_typed_command_keeps_a_tagged_task_paused_until_resume() {
    let p = slow_decide();
    type_task(&p, "task", "reply to Dana in Mail", None).await;
    tokio::time::sleep(ms(100)).await;
    activity(&p, MAIL, ActivityKind::MouseDown).await;
    until(|| agent_state(&p, "A") == Some(AgentState::Paused)).await;
    type_in(&p, "click flag").await;
    tokio::time::sleep(ms(2000)).await;
    assert!(clicked_labels(&p).is_empty());
    type_in(&p, "keep going").await;
    idle(&p).await;
    assert_eq!(clicked_labels(&p), vec!["Reply", "Flag"]);
}

#[tokio::test(start_paused = true)]
async fn a_spoken_request_leaves_the_users_manual_hold_in_place() {
    let p = slow_decide();
    type_in(&p, "reply to Dana in Mail").await;
    tokio::time::sleep(ms(100)).await;
    activity(&p, MAIL, ActivityKind::MouseDown).await;
    until(|| agent_state(&p, "A") == Some(AgentState::Paused)).await;
    say(&p, 1, "click flag").await;
    tokio::time::sleep(ms(2000)).await;
    assert!(clicked_labels(&p).is_empty());
    type_in(&p, "keep going").await;
    idle(&p).await;
    assert_eq!(clicked_labels(&p), vec!["Reply", "Flag"]);
}

#[tokio::test(start_paused = true)]
async fn activity_in_an_unleased_window_does_nothing() {
    let p = slow_decide();
    type_in(&p, TWO_APPS).await;
    tokio::time::sleep(ms(100)).await;
    activity(&p, SAFARI, ActivityKind::MouseDown).await;
    idle(&p).await;
    assert!(bars_of(&p).iter().all(|b| b.kind != BarKind::Paused));
    assert_eq!(clicked_labels(&p).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn resume_continues() {
    let p = slow_decide();
    type_in(&p, TWO_APPS).await;
    tokio::time::sleep(ms(100)).await;
    activity(&p, NUMBERS, ActivityKind::MouseDown).await;
    until(|| agent_state(&p, "B") == Some(AgentState::Paused)).await;
    tokio::time::sleep(ms(2000)).await;
    assert_eq!(clicked_labels(&p), vec!["Reply"]);
    send(&p, PilotEvent::Resume { agent: "B".into() }).await;
    idle(&p).await;
    let mut got = clicked_labels(&p);
    got.sort();
    assert_eq!(got, vec!["Reply", "Update totals"]);

    // A resume word does the same.
    let p = slow_decide();
    type_in(&p, TWO_APPS).await;
    tokio::time::sleep(ms(100)).await;
    activity(&p, NUMBERS, ActivityKind::MouseDown).await;
    until(|| agent_state(&p, "B") == Some(AgentState::Paused)).await;
    type_in(&p, "keep going").await;
    idle(&p).await;
    assert_eq!(clicked_labels(&p).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn touching_window_cancels_countdown() {
    let p = harness();
    type_in(&p, "send it").await;
    until(|| confirms(&p.ui) == 1).await;
    activity(&p, MAIL, ActivityKind::MouseDown).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    idle(&p).await;
    assert!(clicked_labels(&p).is_empty(), "the send never landed");
    assert!(
        status(&p)
            .outcomes
            .iter()
            .any(|(t, o)| t == "send it" && *o == StepOutcome::Cancelled),
        "{:?}",
        status(&p).outcomes
    );
    // Cancelled, not paused.
    assert!(bars_of(&p).iter().all(|b| b.kind != BarKind::Paused));
}

// ---------------------------------------------------------------- stop

#[tokio::test(start_paused = true)]
async fn stop_one_leaves_other_running() {
    let p = slow_decide();
    type_in(&p, TWO_APPS).await;
    tokio::time::sleep(ms(100)).await;
    send(
        &p,
        PilotEvent::Stop {
            agent: Some("B".into()),
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(clicked_labels(&p), vec!["Reply"], "only A acted");
    assert!(
        bars_of(&p).iter().all(|b| b.text != copy::STOPPED),
        "not a stop-all"
    );
    assert_eq!(agent_state(&p, "A"), Some(AgentState::Done));
}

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

fn foreground_calls(d: &FakeDriver) -> Vec<bool> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::SetForegroundAllowed { allowed, .. } => Some(allowed),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn borrow_waits_for_yes_and_never_auto_foregrounds() {
    let fake = driver();
    fake.needs_foreground("click");
    let p = harness_cfg(fake, fast());
    type_in(&p, "click flag").await;
    let text = copy::borrow("Mail");
    until(|| bars_of(&p).iter().any(|b| b.text == text)).await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(foreground_calls(&p.fake).is_empty(), "never without a yes");
    assert!(
        clicked_labels(&p).len() == 1,
        "only the refused background try"
    );

    type_in(&p, "yes").await;
    idle(&p).await;
    assert_eq!(foreground_calls(&p.fake), vec![true, false]);
    // The retry ran between the two, in the foreground.
    let calls = p.fake.calls();
    let on = calls
        .iter()
        .position(|c| matches!(c, DriverCall::SetForegroundAllowed { allowed: true, .. }))
        .unwrap();
    let off = calls
        .iter()
        .position(|c| matches!(c, DriverCall::SetForegroundAllowed { allowed: false, .. }))
        .unwrap();
    assert!(
        calls[on..off]
            .iter()
            .any(|c| matches!(c, DriverCall::Click { .. }))
    );
    assert_eq!(clicked_labels(&p), vec!["Flag", "Flag"]);
    assert!(
        status(&p)
            .outcomes
            .iter()
            .any(|(_, o)| matches!(o, StepOutcome::Done { label, .. } if label == "Flag")),
        "{:?}",
        status(&p).outcomes
    );
}

#[tokio::test(start_paused = true)]
async fn only_tapping_allow_on_the_matching_request_is_a_yes() {
    let fake = driver();
    fake.needs_foreground("click");
    let p = harness_cfg(fake, fast());
    type_in(&p, "click flag").await;
    let text = copy::borrow("Mail");
    until(|| bars_of(&p).iter().any(|b| b.text == text)).await;
    let id = borrow_id(&p);
    send(&p, PilotEvent::Resume { agent: "A".into() }).await;
    send(
        &p,
        PilotEvent::AllowForeground {
            agent: "B".into(),
            borrow_id: id,
        },
    )
    .await;
    send(
        &p,
        PilotEvent::AllowForeground {
            agent: "A".into(),
            borrow_id: id + 1,
        },
    )
    .await;
    tokio::time::sleep(ms(200)).await;
    assert!(foreground_calls(&p.fake).is_empty());
    send(
        &p,
        PilotEvent::AllowForeground {
            agent: "A".into(),
            borrow_id: id,
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(foreground_calls(&p.fake), vec![true, false]);
}

#[tokio::test(start_paused = true)]
async fn stop_during_the_borrowed_retry_still_gives_the_screen_back() {
    let fake = driver();
    fake.needs_foreground("click");
    let p = harness_cfg(fake, fast());
    type_in(&p, "click flag").await;
    let text = copy::borrow("Mail");
    until(|| bars_of(&p).iter().any(|b| b.text == text)).await;
    // The retry is slow to decide: Stop lands during it.
    p.fake.set_latency_for("snapshot", ms(500));
    type_in(&p, "yes").await;
    until(|| foreground_calls(&p.fake) == vec![true]).await;
    send(
        &p,
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(foreground_calls(&p.fake), vec![true, false]);
    assert_eq!(clicked_labels(&p).len(), 1, "the retry never acted");
}

#[tokio::test(start_paused = true)]
async fn a_new_request_declines_the_borrow() {
    let fake = driver();
    fake.needs_foreground("click");
    let p = harness_cfg(fake, fast());
    type_in(&p, "click flag").await;
    let text = copy::borrow("Mail");
    until(|| bars_of(&p).iter().any(|b| b.text == text)).await;
    type_in(&p, "reload in Safari").await;
    // The first borrow is declined, and the new request runs.
    until(|| {
        bars_of(&p)
            .iter()
            .any(|b| b.kind == BarKind::Acting && b.text == "reload in Safari")
    })
    .await;
    assert!(foreground_calls(&p.fake).is_empty());
    assert!(
        status(&p)
            .outcomes
            .iter()
            .any(|(t, o)| t == "click flag" && matches!(o, StepOutcome::NeedsForeground(_))),
        "{:?}",
        status(&p).outcomes
    );
    send(
        &p,
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    assert!(foreground_calls(&p.fake).is_empty());
}

// ---------------------------------------------------------------- undo

#[tokio::test(start_paused = true)]
async fn undo_after_two_agents_asks_which_one() {
    let p = harness();
    type_in(&p, TWO_APPS).await;
    idle(&p).await;
    type_in(&p, "undo that").await;
    idle(&p).await;
    let text = copy::undo_which(&["A".to_string(), "B".to_string()]);
    assert_eq!(text, "Undo which one, A or B?");
    assert!(
        bars_of(&p).iter().any(|b| b.text == text),
        "{:?}",
        bars_of(&p)
    );
    assert!(set_values(&p.fake).is_empty(), "nothing was undone");
}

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

// ---------------------------------------------------------------- notes 7 and 8

#[tokio::test(start_paused = true)]
async fn undo_goes_to_the_agent_the_user_last_looked_at() {
    let p = harness();
    type_in(&p, TWO_APPS).await;
    idle(&p).await;
    // The user's hand in B's window: B is the one they mean.
    activity(&p, NUMBERS, ActivityKind::MouseDown).await;
    type_in(&p, "undo that").await;
    idle(&p).await;
    let which = copy::undo_which(&["A".to_string(), "B".to_string()]);
    assert!(bars_of(&p).iter().all(|b| b.text != which));
    // B's click cannot be put back, and it says so: B's log, not A's.
    let want = StepOutcome::Failed(copy::couldnt_undo("Update totals"));
    assert!(
        status(&p).outcomes.iter().any(|(_, o)| *o == want),
        "{:?}",
        status(&p).outcomes
    );
}

/// The sessions `set_value` went out in, in order.
fn set_value_sessions(d: &FakeDriver) -> Vec<String> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::SetValue { session, .. } => Some(session),
            _ => None,
        })
        .collect()
}

/// Re-review N5 (Minor 10): "undo that" for agent B runs under B's own session and token,
/// never A's. B typed twice in Mail; the user turned to B. B's undo goes out in B's session,
/// and Stop for B during it ends B's undo alone: its next put-back never goes out, and the
/// turn (agent A) is not stopped.
#[tokio::test(start_paused = true)]
async fn undo_for_b_runs_under_bs_own_session_and_token() {
    let decider = picker(&[
        rule("update totals", "Update totals", "click"),
        rule("reply", "Reply", "click"),
        rule("write", "Body", "type"),
    ]);
    let p = pilot_harness(driver(), false, decider, fast(), None);
    let m = p.pilot.agents().clone();
    type_in(
        &p,
        "update totals in Numbers, then click reply in Mail, then write that see you, then write that soon",
    )
    .await;
    idle(&p).await;
    let typed_by: Vec<String> = p
        .fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::TypeText { session, .. } => Some(session),
            _ => None,
        })
        .collect();
    assert_eq!(typed_by, vec!["wingsuit-B", "wingsuit-B"], "B typed twice");
    assert!(set_value_sessions(&p.fake).is_empty());
    // The user turns to B, then undoes; each put-back is slow.
    activity(&p, MAIL, ActivityKind::MouseDown).await;
    p.fake.set_latency_for("set_value", ms(1000));
    type_in(&p, "undo that").await;
    until(|| set_value_sessions(&p.fake).len() == 1).await;
    assert_eq!(
        set_value_sessions(&p.fake),
        vec!["wingsuit-B"],
        "B's session"
    );
    assert_eq!(m.live(), vec!["A".to_string(), "B".to_string()]);
    send(
        &p,
        PilotEvent::Stop {
            agent: Some("B".into()),
            t_ns: now_ns(),
        },
    )
    .await;
    tokio::time::sleep(ms(1)).await;
    // Only B's token: the turn goes on.
    assert_eq!(m.live(), vec!["A".to_string()]);
    idle(&p).await;
    assert_eq!(
        set_value_sessions(&p.fake),
        vec!["wingsuit-B"],
        "the second put-back never went out, and nothing went out as A"
    );
    assert!(bars_of(&p).iter().all(|b| b.text != copy::STOPPED));
}

fn tagged(text: &str, id: &str) -> PilotEvent {
    PilotEvent::Typed {
        text: text.into(),
        t_ns: now_ns(),
        task: Some(wingsuit_pilot::events::TaskTag {
            id: id.into(),
            overrides: Default::default(),
        }),
    }
}

#[tokio::test(start_paused = true)]
async fn an_agent_task_across_apps_runs_on_two_agents_and_cancels_as_one() {
    let p = harness();
    send(&p, PilotEvent::Shell { attached: true }).await;
    send(&p, tagged(TWO_APPS, "t1")).await;
    idle(&p).await;
    let mut by_session = sessions_of_clicks(&p);
    by_session.sort();
    assert_eq!(
        by_session,
        vec![
            ("wingsuit-A".to_string(), "Reply".to_string()),
            ("wingsuit-B".to_string(), "Update totals".to_string()),
        ]
    );
    assert_eq!(
        task_outcomes(&p, "t1").len(),
        2,
        "both agents' steps are the task's"
    );

    // Cancelling the task stops every agent it runs on.
    let p = slow_decide();
    send(&p, PilotEvent::Shell { attached: true }).await;
    send(&p, tagged(TWO_APPS, "t2")).await;
    tokio::time::sleep(ms(100)).await;
    send(
        &p,
        PilotEvent::CancelTask {
            task: "t2".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    assert!(clicked_labels(&p).is_empty(), "{:?}", clicked_labels(&p));
}

// ---------------------------------------------------------------- review 38: leases

/// Critical 1, the review's probe, and re-review N2: a later agent that needs a window A used
/// is not deadlocked. Agents are grouped by app, so no agent of the request steps into A's
/// window any more; the later agent here is one the test runs, waiting for Mail while A works
/// there. A gives Mail back when its own share ends, while B (held by the user's hand) keeps the
/// request open: the waiter gets Mail then, not when the whole request ends.
#[tokio::test(start_paused = true)]
async fn a_later_agent_in_a_window_a_used_is_not_deadlocked() {
    let p = slow_decide();
    let m = p.pilot.agents().clone();
    type_in(&p, TWO_APPS).await;
    until(|| m.holder(MAIL).as_deref() == Some("A")).await;
    activity(&p, NUMBERS, ActivityKind::MouseDown).await;
    until(|| agent_state(&p, "B") == Some(AgentState::Paused)).await;
    let waits = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (m2, w2) = (m.clone(), waits.clone());
    let c = tokio::spawn(async move {
        m2.acquire("C", MAIL, &CancellationToken::new(), move |holder| {
            w2.lock().unwrap().push(holder.to_string())
        })
        .await
    });
    tokio::time::sleep(ms(1)).await;
    assert!(!c.is_finished(), "C waits for A");
    assert_eq!(waits.lock().unwrap().clone(), vec!["A".to_string()]);
    until(|| agent_state(&p, "A") == Some(AgentState::Done)).await;
    // A's share is over and B still holds the request open: C has Mail.
    tokio::time::timeout(ms(10), c)
        .await
        .expect("C got Mail when A's share ended")
        .unwrap();
    assert_eq!(m.holder(MAIL).as_deref(), Some("C"));
    assert_eq!(agent_state(&p, "B"), Some(AgentState::Paused));
    m.release_all("C");
    send(&p, PilotEvent::Resume { agent: "B".into() }).await;
    idle(&p).await;
    let mut got = clicked_labels(&p);
    got.sort();
    assert_eq!(got, vec!["Reply", "Update totals"]);
}

/// Re-review N2 and N3: the pilot-level end of a lease cycle. A holds Mail from its first
/// step; agent B holds Numbers and waits for Mail. A's next step needs Numbers: waiting would
/// never end, so the step ends Blocked by B. A gives its windows back (B gets Mail), and A's
/// later tasks never run: its windows were just released. One path: B's hold and wait are
/// made by the test, outside the request, while A's first click is in flight.
#[tokio::test(start_paused = true)]
async fn a_lease_cycle_through_the_pilot_ends_blocked_and_stops_the_agent() {
    let fake = driver();
    fake.set_latency_for("click", ms(500));
    let cfg = PilotConfig {
        max_agents: 1,
        ..fast()
    };
    let p = harness_cfg(fake, cfg);
    let m = p.pilot.agents().clone();
    let never = CancellationToken::new();
    assert_eq!(m.acquire("B", NUMBERS, &never, |_| {}).await, Leased::Yes);
    type_in(
        &p,
        "click flag in Mail, then update totals in Numbers, then reload in Safari",
    )
    .await;
    until(|| m.holder(MAIL).as_deref() == Some("A")).await;
    let (m2, n2) = (m.clone(), never.clone());
    let b = tokio::spawn(async move { m2.acquire("B", MAIL, &n2, |_| {}).await });
    tokio::time::sleep(ms(1)).await;
    assert!(!b.is_finished(), "B waits for A's Mail");
    idle(&p).await;

    let text = copy::blocked_by("B");
    assert_eq!(text, "Blocked by agent B, so I stopped.");
    let outcomes = status(&p).outcomes;
    assert_eq!(
        outcomes,
        vec![
            ("click flag in Mail".to_string(), outcomes[0].1.clone()),
            (
                "update totals in Numbers".to_string(),
                StepOutcome::Blocked(text.clone())
            ),
        ],
        "Blocked, not Stuck: the agent's later tasks never run"
    );
    assert!(
        matches!(outcomes[0].1, StepOutcome::Done { .. }),
        "{outcomes:?}"
    );
    assert_eq!(clicked_labels(&p), vec!["Flag"]);
    // Its windows went back: B got Mail.
    assert_eq!(b.await.unwrap(), Leased::Yes);
    assert_eq!(m.holder(MAIL).as_deref(), Some("B"));
    // The bar and the line say so.
    let last = bars_of(&p).last().cloned().unwrap();
    assert_eq!(
        (last.kind, last.text.as_str()),
        (BarKind::Waiting, text.as_str())
    );
    let line = status(&p)
        .agents
        .iter()
        .flat_map(|a| a.steps.clone())
        .find(|l| l.text == text)
        .expect("the blocked line");
    assert_eq!(line.status, StepStatus::Failed);
}

/// Critical 1: an agent's leases go back as soon as its own share ends, not when the whole
/// request does. A is done while B is held: the user's hand in Mail is no longer A's business.
#[tokio::test(start_paused = true)]
async fn an_agent_gives_its_windows_back_when_its_share_ends() {
    let p = slow_decide();
    type_in(&p, TWO_APPS).await;
    tokio::time::sleep(ms(100)).await;
    activity(&p, NUMBERS, ActivityKind::MouseDown).await;
    until(|| agent_state(&p, "B") == Some(AgentState::Paused)).await;
    until(|| agent_state(&p, "A") == Some(AgentState::Done)).await;
    activity(&p, MAIL, ActivityKind::MouseDown).await;
    tokio::time::sleep(ms(100)).await;
    let a_paused = copy::paused("A", "Mail");
    assert!(
        bars_of(&p).iter().all(|b| b.text != a_paused),
        "A still held Mail: {:?}",
        bars_of(&p)
    );
    assert_eq!(agent_state(&p, "A"), Some(AgentState::Done));
    send(&p, PilotEvent::Resume { agent: "B".into() }).await;
    idle(&p).await;
}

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

fn clicks_in(p: &P) -> Vec<(WindowRef, String)> {
    p.fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::Click { target, .. } => {
                Some((target.win, label_of(&p.fake, target.win, &target.token)))
            }
            _ => None,
        })
        .collect()
}

/// Important 2: a task with no app of its own, grouped with the task before it, carries that
/// app, so it runs where it was grouped.
#[test]
fn assign_carries_the_previous_tasks_app() {
    let tasks = vec![
        task("update totals in Numbers", Some("Numbers")),
        task("click Totals A", None),
    ];
    let got = agents::assign(tasks, &windows(), 4);
    assert_eq!(got.len(), 1);
    let hints: Vec<Option<&str>> = got[0].1.iter().map(|t| t.app_hint.as_deref()).collect();
    assert_eq!(hints, vec![Some("Numbers"), Some("Numbers")]);
    // The first task's focused-app fallback is not a hint: it runs as it always did.
    let got = agents::assign(vec![task("reply to Dana", None)], &windows(), 4);
    assert_eq!(got[0].1[0].app_hint, None);
}

/// Important 2: with Mail in front, "update totals in Numbers, then click Totals A" clicks
/// Totals A in Numbers.
#[tokio::test(start_paused = true)]
async fn a_task_runs_in_the_app_it_was_grouped_by() {
    let p = harness();
    type_in(&p, "update totals in Numbers, then click Totals A").await;
    idle(&p).await;
    assert_eq!(
        clicks_in(&p),
        vec![
            (NUMBERS, "Update totals".to_string()),
            (NUMBERS, "Totals A".to_string())
        ]
    );
    assert!(p.fake.calls().iter().all(|c| !matches!(
        c,
        DriverCall::Snapshot { win, .. } if *win == MAIL
    )));
}

/// The same across agents: B's "click Totals A" runs in Numbers, in B's session.
#[tokio::test(start_paused = true)]
async fn a_grouped_task_of_another_agent_runs_in_its_app() {
    let p = harness();
    type_in(
        &p,
        "reply to Dana in Mail, then update totals in Numbers, then click Totals A",
    )
    .await;
    idle(&p).await;
    let mut got = sessions_of_clicks(&p);
    got.sort();
    assert_eq!(
        got,
        vec![
            ("wingsuit-A".to_string(), "Reply".to_string()),
            ("wingsuit-B".to_string(), "Totals A".to_string()),
            ("wingsuit-B".to_string(), "Update totals".to_string()),
        ]
    );
    assert!(clicks_in(&p).contains(&(NUMBERS, "Totals A".to_string())));
    let b = status(&p)
        .agents
        .into_iter()
        .find(|a| a.name == "B")
        .unwrap();
    assert_eq!(b.app, "Numbers");
}

// ---------------------------------------------------------------- review 38: borrow

fn borrow_id(p: &P) -> u64 {
    bars_of(p)
        .iter()
        .rev()
        .find_map(|b| b.borrow_id)
        .expect("an explicit foreground request")
}

fn ask_shown(p: &P, app: &str) -> usize {
    let text = copy::borrow(app);
    bars_of(p).iter().filter(|b| b.text == text).count()
}

/// Critical 2, the takeover case: the user's hand in A's window while A's background click is
/// in flight pauses A. The ask is not shown while A is paused, and the Resume tap on the
/// paused bar only resumes A. Only a yes to the ask, once shown, lends the screen.
#[tokio::test(start_paused = true)]
async fn a_resume_for_a_takeover_pause_is_never_a_borrow_yes() {
    let fake = driver();
    fake.needs_foreground("click");
    fake.set_latency_for("click", ms(500));
    let p = harness_cfg(fake, fast());
    type_in(&p, "click flag").await;
    until(|| clicked_labels(&p).len() == 1).await;
    activity(&p, MAIL, ActivityKind::MouseDown).await;
    until(|| agent_state(&p, "A") == Some(AgentState::Paused)).await;
    tokio::time::sleep(ms(1000)).await;
    assert_eq!(ask_shown(&p, "Mail"), 0, "never asked while paused");
    send(&p, PilotEvent::Resume { agent: "A".into() }).await;
    until(|| ask_shown(&p, "Mail") == 1).await;
    tokio::time::sleep(ms(1000)).await;
    assert!(
        foreground_calls(&p.fake).is_empty(),
        "the Resume was for the pause, not a yes"
    );
    // A delayed second tap from the previous, paused bar must not lend the screen.
    send(&p, PilotEvent::Resume { agent: "A".into() }).await;
    tokio::time::sleep(ms(500)).await;
    assert!(foreground_calls(&p.fake).is_empty());
    // Now a tap on the shown ask is the yes.
    send(
        &p,
        PilotEvent::AllowForeground {
            agent: "A".into(),
            borrow_id: borrow_id(&p),
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(foreground_calls(&p.fake), vec![true, false]);
}

/// Critical 2, the barge-in case: the user talks over A while its click is in flight, then
/// says "keep going". That lifts the pause as usual; it is not a yes to an ask never shown.
#[tokio::test(start_paused = true)]
async fn keep_going_after_a_barge_in_is_never_a_borrow_yes() {
    let fake = driver();
    fake.needs_foreground("click");
    fake.set_latency_for("click", ms(500));
    let p = harness_cfg(fake, fast());
    type_in(&p, "click flag").await;
    until(|| clicked_labels(&p).len() == 1).await;
    send(&p, PilotEvent::BargeIn { t_ns: now_ns() }).await;
    tokio::time::sleep(ms(1000)).await;
    assert_eq!(ask_shown(&p, "Mail"), 0);
    type_in(&p, "keep going").await;
    until(|| ask_shown(&p, "Mail") == 1).await;
    tokio::time::sleep(ms(1000)).await;
    assert!(foreground_calls(&p.fake).is_empty());
    assert_ne!(
        agent_state(&p, "A"),
        Some(AgentState::Paused),
        "the pause lifted"
    );
    type_in(&p, "yes").await;
    idle(&p).await;
    assert_eq!(foreground_calls(&p.fake), vec![true, false]);
}

/// Minor 2: a double yes (a tap and a "yes") approves one borrow, never the next one.
#[tokio::test(start_paused = true)]
async fn a_double_yes_does_not_approve_the_next_borrow() {
    let fake = driver();
    fake.needs_foreground("click");
    let p = harness_cfg(fake, fast());
    type_in(&p, "click flag, then reply to dana").await;
    until(|| ask_shown(&p, "Mail") == 1).await;
    let first = borrow_id(&p);
    send(
        &p,
        PilotEvent::AllowForeground {
            agent: "A".into(),
            borrow_id: first,
        },
    )
    .await;
    type_in(&p, "yes").await;
    until(|| ask_shown(&p, "Mail") == 2).await;
    assert_ne!(first, borrow_id(&p));
    send(
        &p,
        PilotEvent::AllowForeground {
            agent: "A".into(),
            borrow_id: first,
        },
    )
    .await;
    tokio::time::sleep(ms(2000)).await;
    assert_eq!(
        foreground_calls(&p.fake),
        vec![true, false],
        "the second ask waits for its own yes"
    );
    assert_eq!(clicked_labels(&p), vec!["Flag", "Flag", "Reply"]);
    send(
        &p,
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(foreground_calls(&p.fake), vec![true, false]);
}

/// Minor 4: a borrowed retry the app refuses again ends plainly, and the agent is not left
/// listed as asking: a later "keep going" is not swallowed.
#[tokio::test(start_paused = true)]
async fn a_refused_retry_leaves_no_ask_behind() {
    let fake = driver();
    let refused = || wingsuit_hands::DriverError::BackgroundUnsupported("click".into());
    fake.fail_on("click", refused());
    fake.fail_on("click", refused());
    let p = harness_cfg(fake, fast());
    type_in(&p, "click flag").await;
    until(|| ask_shown(&p, "Mail") == 1).await;
    type_in(&p, "yes").await;
    idle(&p).await;
    assert_eq!(foreground_calls(&p.fake), vec![true, false]);
    assert_eq!(ask_shown(&p, "Mail"), 1, "asked once, never again unasked");
    let want = StepOutcome::Failed(copy::still_refused("Mail"));
    assert_eq!(
        copy::still_refused("Mail"),
        "Mail didn't take it, even in front."
    );
    assert!(
        status(&p).outcomes.iter().any(|(_, o)| *o == want),
        "{:?}",
        status(&p).outcomes
    );
    let before = bars_of(&p).len();
    type_in(&p, "keep going").await;
    idle(&p).await;
    let after = bars_of(&p);
    assert!(after.len() > before, "the words were not swallowed");
    assert_eq!(after.last().unwrap().kind, BarKind::Idle);
}

/// Minor 8: the ask is a bar the shell draws with a Resume button: the paused shape, with the
/// ask's own words and the asking agent's dot.
#[tokio::test(start_paused = true)]
async fn the_borrow_ask_has_a_resume_button() {
    let fake = driver();
    fake.needs_foreground("click");
    let p = harness_cfg(fake, fast());
    type_in(&p, "click flag").await;
    until(|| ask_shown(&p, "Mail") == 1).await;
    let ask = bars_of(&p)
        .into_iter()
        .find(|b| b.text == copy::borrow("Mail"))
        .unwrap();
    assert_eq!(ask.kind, BarKind::Paused);
    assert_eq!(
        ask.button,
        Some(wingsuit_proto::messages::BarButton::Resume)
    );
    let dots: Vec<(&str, AgentState)> = ask
        .agents
        .iter()
        .map(|d| (d.agent.as_str(), d.state))
        .collect();
    assert_eq!(dots, vec![("A", AgentState::Paused)]);
    send(
        &p,
        PilotEvent::AllowForeground {
            agent: "A".into(),
            borrow_id: ask.borrow_id.unwrap(),
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(foreground_calls(&p.fake), vec![true, false]);
}

fn lends(d: &FakeDriver) -> Vec<(String, bool)> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::SetForegroundAllowed { session, allowed } => Some((session, allowed)),
            _ => None,
        })
        .collect()
}

/// The agent whose ask to borrow the screen is on the bar now, if any.
fn ask_on_bar(p: &P) -> Option<String> {
    bars_of(p)
        .last()
        .filter(|b| copy::is_borrow(&b.text))
        .and_then(|b| b.agents.first())
        .map(|d| d.agent.clone())
}

/// Says yes to the ask on the bar, then waits until the other agent's ask is up.
async fn yes_to_first_then_wait_for_second(p: &P) {
    until(|| ask_on_bar(p).is_some()).await;
    tokio::time::sleep(ms(50)).await;
    let first = ask_on_bar(p).unwrap();
    type_in(p, "yes").await;
    until(|| foreground_calls(&p.fake) == vec![true]).await;
    until(|| ask_on_bar(p).is_some_and(|a| a != first)).await;
}

/// Out of scope 3 of the re-review: a declined borrow ask never comes back on the bar once no
/// borrow is running. Both agents ask; the user declines both (Skip). The request's end shows
/// no "…Say yes or tap Allow" that nothing would answer.
#[tokio::test(start_paused = true)]
async fn a_declined_borrow_ask_never_comes_back() {
    let fake = driver();
    fake.needs_foreground("click");
    let p = harness_cfg(fake, fast());
    type_in(&p, TWO_APPS).await;
    for _ in 0..2 {
        until(|| ask_on_bar(&p).is_some()).await;
        let agent = ask_on_bar(&p).unwrap();
        send(
            &p,
            PilotEvent::Stuck {
                agent: agent.clone(),
                reply: wingsuit_proto::messages::StuckReply::Skip,
            },
        )
        .await;
        until(|| ask_on_bar(&p).is_none_or(|a| a != agent)).await;
    }
    idle(&p).await;
    assert!(foreground_calls(&p.fake).is_empty(), "never lent");
    let last = bars_of(&p).last().cloned().unwrap();
    assert!(!copy::is_borrow(&last.text), "{last:?}");
}

/// Minor 3: two agents both lent the screen take turns: the second one's foreground retry
/// waits until the first one's has given the screen back. That wait ends on Stop.
#[tokio::test(start_paused = true)]
async fn one_foreground_lend_at_a_time() {
    let fake = driver();
    fake.needs_foreground("click");
    fake.set_latency_for("click", ms(300));
    let p = harness_cfg(fake, fast());
    type_in(&p, TWO_APPS).await;
    yes_to_first_then_wait_for_second(&p).await;
    type_in(&p, "yes").await;
    idle(&p).await;
    let got = lends(&p.fake);
    assert_eq!(got.len(), 4, "{got:?}");
    for pair in got.chunks(2) {
        assert_eq!(
            (pair[0].1, pair[1].1, &pair[0].0),
            (true, false, &pair[1].0),
            "never two lends at once: {got:?}"
        );
    }
    assert_ne!(got[0].0, got[2].0, "both agents had a turn: {got:?}");
    assert_eq!(clicked_labels(&p).len(), 4);

    // Stop while the second waits for its turn: it never gets the screen.
    let fake = driver();
    fake.needs_foreground("click");
    fake.set_latency_for("click", ms(300));
    let p = harness_cfg(fake, fast());
    type_in(&p, TWO_APPS).await;
    yes_to_first_then_wait_for_second(&p).await;
    type_in(&p, "yes").await;
    tokio::time::sleep(ms(50)).await;
    send(
        &p,
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(foreground_calls(&p.fake), vec![true, false]);
}

/// Out of scope 2 of the re-review: an agent whose yes was given, waiting for its turn behind
/// another agent's foreground step, says so on its line: "Waiting for A." Its line goes back
/// to its step once it has the screen.
#[tokio::test(start_paused = true)]
async fn a_yes_waiting_for_the_lend_says_whom_it_waits_for() {
    let fake = driver();
    fake.needs_foreground("click");
    fake.set_latency_for("click", ms(300));
    let p = harness_cfg(fake, fast());
    type_in(&p, TWO_APPS).await;
    yes_to_first_then_wait_for_second(&p).await;
    let first = lends(&p.fake)[0]
        .0
        .trim_start_matches("wingsuit-")
        .to_string();
    let second = ask_on_bar(&p).unwrap();
    type_in(&p, "yes").await;
    let text = copy::waiting_for(&first);
    assert_eq!(text, format!("Waiting for {first}."));
    let line_of = |p: &P| {
        status(p)
            .agents
            .into_iter()
            .find(|a| a.name == second)
            .and_then(|a| a.steps.last().cloned())
    };
    until(|| line_of(&p).is_some_and(|l| l.text == text && l.status == StepStatus::Active)).await;
    assert_eq!(lends(&p.fake).len(), 1, "still the first's turn");
    idle(&p).await;
    assert_ne!(line_of(&p).map(|l| l.text), Some(text));
    assert_eq!(lends(&p.fake).len(), 4);
}

// ---------------------------------------------------------------- review 38: what the bar shows

/// Important 1: B is paused by the user's hand while A keeps working. The bar keeps saying
/// "Agent B paused in Numbers" with Resume, and the summary never says B is acting.
#[tokio::test(start_paused = true)]
async fn the_paused_bar_outranks_the_summary() {
    let p = slow_decide();
    type_in(&p, TWO_APPS).await;
    tokio::time::sleep(ms(100)).await;
    activity(&p, NUMBERS, ActivityKind::MouseDown).await;
    until(|| agent_state(&p, "B") == Some(AgentState::Paused)).await;
    let held_at = bars_of(&p).len();
    until(|| agent_state(&p, "A") == Some(AgentState::Done)).await;
    tokio::time::sleep(ms(500)).await;
    let since: Vec<BarState> = bars_of(&p)[held_at - 1..].to_vec();
    assert!(since.len() > 1, "A kept sending updates");
    for b in &since {
        assert!(
            !(b.kind == BarKind::Agents && b.text.contains("B clicking")),
            "the summary says the paused B is acting: {b:?}"
        );
    }
    let last = bars_of(&p).last().cloned().unwrap();
    assert_eq!(
        (last.kind, last.text.as_str(), last.button),
        (
            BarKind::Paused,
            "Agent B paused in Numbers",
            Some(wingsuit_proto::messages::BarButton::Resume)
        ),
        "{since:?}"
    );
    send(&p, PilotEvent::Resume { agent: "B".into() }).await;
    idle(&p).await;
    assert_eq!(clicked_labels(&p).len(), 2);
}

/// Important 1: a question outranks both the summary and a paused agent.
#[tokio::test(start_paused = true)]
async fn a_question_outranks_the_summary() {
    let fake = driver();
    fake.set_latency_for("click", ms(1000));
    let p = harness_cfg(fake, fast());
    type_in(
        &p,
        "reply to Dana in Mail, then update which totals in Numbers",
    )
    .await;
    until(|| {
        p.ui.rec
            .marks()
            .iter()
            .any(|m| matches!(m, Mark::Badges { agent, .. } if agent == "B"))
    })
    .await;
    until(|| agent_state(&p, "A") == Some(AgentState::Done)).await;
    tokio::time::sleep(ms(100)).await;
    let last = bars_of(&p).last().cloned().unwrap();
    assert_eq!(last.kind, BarKind::Waiting, "{:?}", bars_of(&p));
    assert!(last.agents.iter().any(|d| d.agent == "B"), "{last:?}");
    send(
        &p,
        PilotEvent::Answer {
            agent: "B".into(),
            question: 1,
            choice: 1,
        },
    )
    .await;
    idle(&p).await;
}

/// Re-review N1: an ask that comes up after the user's hand paused the agent never replaces
/// its paused bar or its Paused dot. B is held while it decides, then asks: the bar still says
/// B is paused, and B's ask shows once it is resumed.
#[tokio::test(start_paused = true)]
async fn an_ask_after_a_hold_keeps_the_paused_bar() {
    let p = slow_decide();
    type_in(
        &p,
        "reply to Dana in Mail, then update which totals in Numbers",
    )
    .await;
    tokio::time::sleep(ms(100)).await;
    activity(&p, NUMBERS, ActivityKind::MouseDown).await;
    until(|| agent_state(&p, "B") == Some(AgentState::Paused)).await;
    // B's question comes up while it is held.
    until(|| {
        p.ui.rec
            .marks()
            .iter()
            .any(|m| matches!(m, Mark::Badges { agent, .. } if agent == "B"))
    })
    .await;
    until(|| agent_state(&p, "A") == Some(AgentState::Done)).await;
    tokio::time::sleep(ms(100)).await;
    let last = bars_of(&p).last().cloned().unwrap();
    assert_eq!(
        (last.kind, last.text.as_str()),
        (BarKind::Paused, "Agent B paused in Numbers"),
        "{:?}",
        bars_of(&p)
    );
    assert!(
        last.agents
            .iter()
            .any(|d| d.agent == "B" && d.state == AgentState::Paused),
        "{last:?}"
    );
    assert_eq!(agent_state(&p, "B"), Some(AgentState::Paused));
    // Resumed: its question takes the bar.
    send(&p, PilotEvent::Resume { agent: "B".into() }).await;
    until(|| {
        bars_of(&p)
            .last()
            .is_some_and(|b| b.kind == BarKind::Waiting && b.agents.iter().any(|d| d.agent == "B"))
    })
    .await;
    send(
        &p,
        PilotEvent::Answer {
            agent: "B".into(),
            question: 1,
            choice: 1,
        },
    )
    .await;
    idle(&p).await;
}

/// Important 1: with two agents asking to borrow the screen, the bar shows one ask at a time,
/// and a yes goes to the agent whose ask is on the bar.
#[tokio::test(start_paused = true)]
async fn a_yes_goes_to_the_ask_on_the_bar() {
    let fake = driver();
    fake.needs_foreground("click");
    let p = harness_cfg(fake, fast());
    type_in(&p, TWO_APPS).await;
    until(|| ask_on_bar(&p).is_some()).await;
    tokio::time::sleep(ms(50)).await;
    // One ask at a time: both agents wait, one ask is up.
    assert!(
        ask_shown(&p, "Mail") == 0 || ask_shown(&p, "Numbers") == 0,
        "{:?}",
        bars_of(&p)
    );
    let first = ask_on_bar(&p).unwrap();
    type_in(&p, "yes").await;
    until(|| !lends(&p.fake).is_empty()).await;
    assert_eq!(lends(&p.fake)[0], (format!("wingsuit-{first}"), true));
    // The other's ask takes the bar, and its own yes goes to it.
    until(|| ask_on_bar(&p).is_some_and(|a| a != first)).await;
    let second = ask_on_bar(&p).unwrap();
    type_in(&p, "yes").await;
    idle(&p).await;
    let got = lends(&p.fake);
    assert_eq!(got.len(), 4, "{got:?}");
    assert_eq!(got[2], (format!("wingsuit-{second}"), true));
}

// ---------------------------------------------------------------- review 38: undo which one

/// Important 3: "Undo which one, A or B?" takes a bare answer: the agent's letter, "agent B",
/// or the app it worked in. The answer undoes that agent's changes and never runs as a command.
#[tokio::test(start_paused = true)]
async fn undo_which_one_takes_a_bare_name() {
    for answer in ["B", "agent B", "the Numbers one", "'B'", "“B”"] {
        let p = harness();
        type_in(&p, TWO_APPS).await;
        idle(&p).await;
        type_in(&p, "undo that").await;
        idle(&p).await;
        let which = copy::undo_which(&["A".to_string(), "B".to_string()]);
        assert!(bars_of(&p).iter().any(|b| b.text == which));
        let before = p.fake.calls().len();
        type_in(&p, answer).await;
        idle(&p).await;
        let after = p.fake.calls()[before..].to_vec();
        assert!(
            after.iter().all(|c| !matches!(
                c,
                DriverCall::ListWindows | DriverCall::Snapshot { .. } | DriverCall::Click { .. }
            )),
            "{answer:?} ran as a command: {after:?}"
        );
        assert!(
            bars_of(&p)
                .iter()
                .all(|b| !(b.kind == BarKind::Acting && b.text == answer)),
            "{answer:?}"
        );
        // B's click cannot be put back, and it says so: B's log was undone.
        let want = StepOutcome::Failed(copy::couldnt_undo("Update totals"));
        assert!(
            status(&p).outcomes.iter().any(|(_, o)| *o == want),
            "{answer:?}: {:?}",
            status(&p).outcomes
        );
    }
}

/// Re-review N7: the answer to "Undo which one?" never goes through the ack: no Thinking bar
/// for it, no `ack.shown`, and no new request titled with it. The panel stays the undo's.
#[tokio::test(start_paused = true)]
async fn the_undo_answer_skips_the_ack() {
    let p = harness();
    type_in(&p, TWO_APPS).await;
    idle(&p).await;
    type_in(&p, "undo that").await;
    idle(&p).await;
    let acks = marks_named(&p.sink, names::ACK_SHOWN).len();
    let bars = bars_of(&p).len();
    type_in(&p, "B").await;
    idle(&p).await;
    assert_eq!(marks_named(&p.sink, names::ACK_SHOWN).len(), acks, "no ack");
    assert!(
        bars_of(&p)[bars..]
            .iter()
            .all(|b| b.kind != BarKind::Thinking),
        "{:?}",
        &bars_of(&p)[bars..]
    );
    assert_eq!(status(&p).you_said, "undo that", "no request titled B");
    let want = StepOutcome::Failed(copy::couldnt_undo("Update totals"));
    assert!(
        status(&p).outcomes.iter().any(|(_, o)| *o == want),
        "{:?}",
        status(&p).outcomes
    );
}

/// Important 3: anything else cancels the question and runs as usual.
#[tokio::test(start_paused = true)]
async fn anything_else_cancels_the_undo_question() {
    let p = harness();
    type_in(&p, TWO_APPS).await;
    idle(&p).await;
    type_in(&p, "undo that").await;
    idle(&p).await;
    type_in(&p, "click flag").await;
    idle(&p).await;
    assert_eq!(clicked_labels(&p).last().map(String::as_str), Some("Flag"));
    // The question is gone: "B" now runs as a request like any words, never as an undo.
    type_in(&p, "B").await;
    tokio::time::sleep(ms(2000)).await;
    let undone = StepOutcome::Failed(copy::couldnt_undo("Update totals"));
    assert!(status(&p).outcomes.iter().all(|(_, o)| *o != undone));
    send(
        &p,
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
}

// ---------------------------------------------------------------- review 38: minors

/// Minor 1: only the user's hand in the window being counted down cancels the countdown. A
/// touch in another window the agent holds pauses it instead, and the send lands on Resume.
#[tokio::test(start_paused = true)]
async fn only_the_countdowns_own_window_cancels_it() {
    let cfg = PilotConfig {
        max_agents: 1,
        ..fast()
    };
    let p = harness_cfg(driver(), cfg);
    type_in(&p, "update totals in Numbers, then send it in Mail").await;
    until(|| confirms(&p.ui) == 1).await;
    activity(&p, NUMBERS, ActivityKind::MouseDown).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(
        status(&p)
            .outcomes
            .iter()
            .all(|(_, o)| *o != StepOutcome::Cancelled),
        "{:?}",
        status(&p).outcomes
    );
    assert_eq!(agent_state(&p, "A"), Some(AgentState::Paused));
    send(&p, PilotEvent::Resume { agent: "A".into() }).await;
    idle(&p).await;
    assert_eq!(clicked_labels(&p), vec!["Update totals", "Send"]);
}

/// Re-review N9: Stop for one agent frees its windows only once its in-flight driver call has
/// returned. Until then another agent's acquire of that window waits: two sessions never act
/// in one window at once.
#[tokio::test(start_paused = true)]
async fn stop_one_frees_its_windows_after_its_in_flight_call() {
    let fake = driver();
    fake.set_latency_for("click", ms(1000));
    let p = harness_cfg(fake, fast());
    let m = p.pilot.agents().clone();
    type_in(&p, TWO_APPS).await;
    // B's click is on its way to the app.
    until(|| {
        sessions_of_clicks(&p)
            .iter()
            .any(|(s, _)| s == "wingsuit-B")
    })
    .await;
    let sent = Instant::now();
    send(
        &p,
        PilotEvent::Stop {
            agent: Some("B".into()),
            t_ns: now_ns(),
        },
    )
    .await;
    let m2 = m.clone();
    let c = tokio::spawn(async move {
        let got = m2
            .acquire("C", NUMBERS, &CancellationToken::new(), |_| {})
            .await;
        (got, Instant::now())
    });
    tokio::time::sleep(ms(500)).await;
    assert!(
        !c.is_finished(),
        "C took Numbers while B's click was landing"
    );
    let (got, at) = c.await.unwrap();
    assert_eq!(got, Leased::Yes);
    assert!(at >= sent + ms(900), "{:?}", at - sent);
    m.release_all("C");
    idle(&p).await;
}

/// Minor 5: Stop for one agent traces its own requested/done pair, tagged with that agent, so
/// the stop-latency metric pairs it; its card never says Done.
#[tokio::test(start_paused = true)]
async fn stop_one_traces_its_own_pair_and_never_shows_done() {
    let p = slow_decide();
    type_in(&p, TWO_APPS).await;
    tokio::time::sleep(ms(100)).await;
    send(
        &p,
        PilotEvent::Stop {
            agent: Some("B".into()),
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    until(|| !marks_named(&p.sink, names::STOP_ALL_DONE).is_empty()).await;
    let req = marks_named(&p.sink, names::STOP_ALL_REQUESTED);
    let done = marks_named(&p.sink, names::STOP_ALL_DONE);
    assert_eq!((req.len(), done.len()), (1, 1));
    assert_eq!(req[0].agent.as_deref(), Some("B"));
    assert_eq!(done[0].agent.as_deref(), Some("B"));
    assert!(done[0].start_ns >= req[0].start_ns);
    let rows = wingsuit_trace::metrics::compute(&p.sink.spans());
    let stop = rows
        .iter()
        .find(|r| r.metric == "stop_all")
        .expect("paired");
    assert_eq!(stop.n, 1);
    assert_ne!(agent_state(&p, "B"), Some(AgentState::Done));
    assert_eq!(agent_state(&p, "A"), Some(AgentState::Done));
}

fn cards(p: &P) -> Vec<(String, AgentState)> {
    status(p)
        .agents
        .into_iter()
        .map(|a| (a.name, a.state))
        .collect()
}

/// Minor 6, and re-review N6: cancelling an agent's task updates every card of it, not only
/// A's, and a stopped card says it did not finish (Failed, as Stop for one agent does), never
/// Done.
#[tokio::test(start_paused = true)]
async fn cancel_task_updates_every_card_of_it() {
    let p = slow_decide();
    send(&p, PilotEvent::Shell { attached: true }).await;
    send(&p, tagged(TWO_APPS, "t1")).await;
    until(|| status(&p).agents.len() == 2).await;
    tokio::time::sleep(ms(100)).await;
    send(
        &p,
        PilotEvent::CancelTask {
            task: "t1".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(
        cards(&p),
        vec![
            ("A".to_string(), AgentState::Failed),
            ("B".to_string(), AgentState::Failed)
        ]
    );
}

/// Re-review N6: the cards are set while the user is talking too. Only the bar waits for them.
#[tokio::test(start_paused = true)]
async fn cancel_task_sets_the_cards_while_the_user_talks() {
    let p = slow_decide();
    send(&p, PilotEvent::Shell { attached: true }).await;
    send(&p, tagged(TWO_APPS, "t1")).await;
    until(|| status(&p).agents.len() == 2).await;
    tokio::time::sleep(ms(100)).await;
    // The user starts talking: an utterance is open.
    send(&p, PilotEvent::SpeechStart { t_ns: now_ns() }).await;
    send(
        &p,
        PilotEvent::Partial {
            utterance: 7,
            text: "hmm".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    let before = bars_of(&p).len();
    send(
        &p,
        PilotEvent::CancelTask {
            task: "t1".into(),
            t_ns: now_ns(),
        },
    )
    .await;
    until(|| cards(&p).iter().all(|(_, s)| *s == AgentState::Failed)).await;
    assert_eq!(
        cards(&p),
        vec![
            ("A".to_string(), AgentState::Failed),
            ("B".to_string(), AgentState::Failed)
        ]
    );
    // The bar is the user's while they talk: no rest bar over their words.
    assert!(
        bars_of(&p)[before..]
            .iter()
            .all(|b| b.kind != BarKind::Idle),
        "{:?}",
        &bars_of(&p)[before..]
    );
    send(
        &p,
        PilotEvent::Hotkey {
            action: HotkeyAction::EscEsc,
            t_ns: now_ns(),
        },
    )
    .await;
    idle(&p).await;
}

// ------------------------------------------------- borrow with nobody to ask

/// The outcome of the last step, whoever ran it.
fn last_outcome(p: &P) -> Option<StepOutcome> {
    status(p).outcomes.last().map(|(_, o)| o.clone())
}

/// Pilot re-review Important 3: headless (`wingsuit mcp` or `wingsuit do` without the app),
/// nobody can say yes, so the borrow never waits: the step is blocked on the user, and the
/// screen is never lent.
#[tokio::test(start_paused = true)]
async fn a_headless_borrow_returns_at_once() {
    let fake = driver();
    fake.needs_foreground("click");
    let p = harness_cfg(
        fake,
        PilotConfig {
            headless: true,
            ..fast()
        },
    );
    type_in(&p, "click flag").await;
    tokio::time::timeout(Duration::from_secs(1), idle(&p))
        .await
        .expect("never waits for a yes nobody can give");
    assert!(foreground_calls(&p.fake).is_empty(), "never lent");
    let text = copy::borrow_headless("Mail");
    assert_eq!(last_outcome(&p), Some(StepOutcome::Blocked(text.clone())));
    assert!(
        !bars_of(&p).iter().any(|b| b.text == copy::borrow("Mail")),
        "no ask nobody can see"
    );
    assert_eq!(bars_of(&p).last().map(|b| b.text.clone()), Some(text));
}

/// The shell leaves while the borrow ask is up: the ask ends at once, as a no.
#[tokio::test(start_paused = true)]
async fn a_detach_during_the_borrow_ask_ends_it() {
    let fake = driver();
    fake.needs_foreground("click");
    let p = harness_cfg(fake, fast());
    type_in(&p, "click flag").await;
    let ask = copy::borrow("Mail");
    until(|| bars_of(&p).iter().any(|b| b.text == ask)).await;
    send(&p, PilotEvent::Shell { attached: false }).await;
    tokio::time::timeout(Duration::from_secs(1), idle(&p))
        .await
        .expect("the ask ended");
    assert!(foreground_calls(&p.fake).is_empty(), "never lent");
    assert_eq!(
        last_outcome(&p),
        Some(StepOutcome::Blocked(copy::borrow_headless("Mail")))
    );
}

/// The shell left before the background try was refused: the ask is never shown, and
/// nothing waits for a change that already happened.
#[tokio::test(start_paused = true)]
async fn a_borrow_after_the_shell_left_returns_at_once() {
    let fake = driver();
    fake.needs_foreground("click");
    let p = harness_cfg(fake, fast());
    send(&p, PilotEvent::Shell { attached: false }).await;
    type_in(&p, "click flag").await;
    tokio::time::timeout(Duration::from_secs(1), idle(&p))
        .await
        .expect("never waits for a yes nobody can give");
    assert!(foreground_calls(&p.fake).is_empty(), "never lent");
    assert_eq!(
        last_outcome(&p),
        Some(StepOutcome::Blocked(copy::borrow_headless("Mail")))
    );
    assert!(!bars_of(&p).iter().any(|b| b.text == copy::borrow("Mail")));
}

#[tokio::test(start_paused = true)]
async fn progress_identifies_interactive_windows_without_repeating_titles_or_payloads() {
    let p = harness();
    type_in(&p, TWO_APPS).await;
    idle(&p).await;
    let panel = status(&p).progress_panel();
    assert_eq!(panel.agents.len(), 2);
    assert!(
        panel
            .agents
            .iter()
            .any(|a| a.app == "Mail" && a.win == Some(MAIL))
    );
    assert!(
        panel
            .agents
            .iter()
            .any(|a| a.app == "Numbers" && a.win == Some(NUMBERS))
    );
    assert!(panel.you_said.is_empty());
    assert!(
        panel
            .agents
            .iter()
            .all(|a| a.title.is_empty() && a.steps.iter().all(|s| s.text == "Clicking"))
    );
    send(&p, tagged(TWO_APPS, "t1")).await;
    idle(&p).await;
    let panel = status(&p).progress_panel();
    assert!(!panel.agents.is_empty());
    assert!(
        panel
            .agents
            .iter()
            .all(|a| a.app.is_empty() && a.win.is_none() && a.title.is_empty())
    );
}

#[tokio::test(start_paused = true)]
async fn progress_is_bounded_to_three_generated_action_labels() {
    let p = harness();
    type_in(&p, "click flag").await;
    idle(&p).await;
    let mut state = status(&p);
    let step = state.agents[0].steps[0].clone();
    state.agents[0].steps = vec![step; 4];
    let panel = state.progress_panel();
    assert_eq!(panel.agents[0].steps.len(), 3);
    assert!(
        panel.agents[0]
            .steps
            .iter()
            .all(|s| s.text == "Clicking" && s.status == StepStatus::Done)
    );
}
