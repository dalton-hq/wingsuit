//! A launch followed by a goal must resolve the named app before any observation.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use wingsuit_decide::Router;
use wingsuit_hands::fake::{DriverCall, FakeDriver, OnOpen};
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::pilot::{Pilot, PilotDeps};
use wingsuit_pilot::step::StepOutcome;
use wingsuit_pilot::web::{Browser, OpenMode, Opener};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::{WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, Tracer};

const REQUEST: &str = "open Mail and organize my inbox";
const OTHER: WindowRef = WindowRef {
    pid: 8,
    window_id: 81,
};

#[derive(Default)]
struct Shows(Mutex<Vec<String>>, Mutex<Vec<WindowRef>>);

#[async_trait]
impl Opener for Shows {
    async fn show_app(&self, app: &str) -> Result<(), String> {
        self.0.lock().unwrap().push(app.to_owned());
        Ok(())
    }

    async fn show_window(&self, win: &wingsuit_proto::screen::WindowInfo) -> Result<(), String> {
        self.0.lock().unwrap().push(win.app_name.clone());
        self.1.lock().unwrap().push(win.win);
        Ok(())
    }

    async fn open(&self, _: &str, _: Option<Browser>, _: OpenMode) -> Result<(), String> {
        panic!("a native app is not a web destination")
    }

    async fn default_browser(&self) -> Option<Browser> {
        None
    }
}

fn harness(cfg: PilotConfig, windows: Vec<WindowSnapshot>) -> (P, Arc<Shows>, Arc<FakeLlm>) {
    let fake = Arc::new(FakeDriver::default());
    fake.set_apps(vec!["Mail".into(), "Notes".into(), "Passwords".into()]);
    for w in windows {
        fake.add_window(w);
    }
    let opener = Arc::new(Shows::default());
    // The agent's first question is held once; asked again, it goes out.
    let ask =
        r#"{"actions":[],"note":"Checking","done":false,"ask":"Which folder?","answer":null}"#;
    let llm = Arc::new(FakeLlm::new(vec![end_turn(ask), end_turn(ask)]));
    let decider = Arc::new(picker(&[]));
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let ui = Arc::new(OrderUi::new(fake.clone()));
    let pilot = Pilot::spawn_opening(
        PilotDeps {
            driver: fake.clone(),
            router,
            ui: ui.clone(),
            tracer,
            cfg: Arc::new(cfg),
            llm: Some(tokio::sync::watch::channel(llm_router(llm.clone(), llm.clone(), true)).1),
            ocr: None,
            skills: None,
            facts: None,
        },
        Some(opener.clone()),
    );
    (
        P {
            fake,
            decider,
            ui,
            sink,
            pilot,
            skills: None,
        },
        opener,
        llm,
    )
}

fn unrelated() -> WindowSnapshot {
    let mut w = mail();
    w.info = info(OTHER, "Notes", "com.apple.Notes", "Unrelated note", true);
    w
}

fn launches(p: &P) -> Vec<String> {
    p.fake
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            DriverCall::OpenApp { app, .. } => Some(app),
            _ => None,
        })
        .collect()
}

fn editing() -> (P, Arc<Shows>, Arc<FakeLlm>) {
    let mut field = el(1, "AXTextArea", "First Text View", r(50., 100.));
    field.value = Some("Weekend\nshoes\nwater bottle\n".into());
    let doc = WindowSnapshot {
        info: info(MAIL, "TextEdit", "com.apple.TextEdit", "packing.txt", false),
        elements: vec![field],
        t_ns: 1,
    };
    let (p, opener, llm) = harness(PilotConfig::default(), vec![unrelated(), doc]);
    p.fake
        .set_apps(vec!["Calculator".into(), "Mail".into(), "Passwords".into()]);
    p.fake
        .set_key_effect(MAIL, "cmd+s", wingsuit_hands::Effect::Confirmed);
    (p, opener, llm)
}

#[tokio::test(start_paused = true)]
async fn a_launch_after_a_named_edit_waits_for_verified_save_and_reports_both() {
    use wingsuit_proto::screen::ActionKind;

    for (request, item, app, tagged, visible) in [
        (
            "Add sunscreen to the bottom of my packing doc and save it, then open Calculator.",
            "sunscreen",
            "Calculator",
            true,
            false,
        ),
        (
            "Append Boots to the packing list then save and launch Mail",
            "Boots",
            "Mail",
            false,
            true,
        ),
        (
            "Append Socks to the packing list and save, then open Mail in the background",
            "Socks",
            "Mail",
            false,
            false,
        ),
        (
            "Could you append Maps to my packing list and save it, and then open Mail, please?",
            "Maps",
            "Mail",
            true,
            false,
        ),
    ] {
        let (p, opener, model) = editing();
        if tagged {
            type_task(&p, "edit", request, None).await;
        } else {
            type_in(&p, request).await;
        }
        idle(&p).await;
        let results = if tagged {
            task_outcomes(&p, "edit")
        } else {
            status(&p).outcomes
        };
        assert_eq!(
            set_values(&p.fake),
            [(
                "m:1".into(),
                format!("Weekend\nshoes\nwater bottle\n{item}\n")
            )],
            "{request}: {results:?}"
        );
        assert_eq!(pressed(&p.fake), ["cmd+s"]);
        assert_eq!(launches(&p), [app]);
        let order = p
            .fake
            .calls()
            .into_iter()
            .map(|call| call.method())
            .filter(|m| matches!(*m, "set_value" | "press_keys" | "open_app"))
            .collect::<Vec<_>>();
        assert_eq!(order, ["set_value", "press_keys", "open_app"]);
        assert!(
            matches!(results.as_slice(), [
            (edit, StepOutcome::Done { action: ActionKind::Shortcut, .. }),
            (open, StepOutcome::Done { action: ActionKind::Open, label, .. }),
        ] if label == app && edit.contains("save") && !edit.contains(app) && open.contains(app)),
            "{results:?}"
        );
        let expected: Vec<_> = if visible { vec![app] } else { vec![] };
        assert_eq!(*opener.0.lock().unwrap(), expected);
        assert!(model.requests().is_empty());
        assert_eq!(snapshots_of(&p.fake, OTHER), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn a_launch_after_a_named_edit_cannot_hide_a_save_failure() {
    let (p, opener, model) = editing();
    p.fake
        .fail_on("press_keys", wingsuit_hands::DriverError::Timeout);
    type_task(
        &p,
        "edit",
        "Append Boots to my packing list and save, then open Mail",
        None,
    )
    .await;
    idle(&p).await;
    let results = task_outcomes(&p, "edit");
    assert_eq!(set_values(&p.fake).len(), 1, "{results:?}");
    assert!(
        matches!(
            results.as_slice(),
            [(_, StepOutcome::Failed(_) | StepOutcome::Blocked(_))]
        ),
        "{results:?}"
    );
    assert!(launches(&p).is_empty());
    assert!(opener.0.lock().unwrap().is_empty());
    assert!(model.requests().is_empty());
}

#[tokio::test(start_paused = true)]
async fn edit_then_open_aborts_on_missing_ambiguous_and_private_targets() {
    for (doc, app, duplicate) in [
        ("other", "Mail", false),
        ("packing", "Mail", true),
        ("packing", "1Password", false),
    ] {
        let (p, opener, model) = editing();
        if duplicate {
            let mut copy = p.fake.snapshot_of(MAIL).unwrap();
            copy.info.win = VAULT;
            copy.info.title = "packing-spares.txt".into();
            p.fake.add_window(copy);
        }
        let task = format!("Append Socks to my {doc} list and save, then open {app}");
        type_task(&p, "edit", &task, None).await;
        idle(&p).await;
        let results = task_outcomes(&p, "edit");
        assert!(
            matches!(
                results.as_slice(),
                [(
                    _,
                    StepOutcome::Waiting(_) | StepOutcome::Blocked(_) | StepOutcome::Question(_)
                )]
            ),
            "{task}: {results:?}"
        );
        assert!(set_values(&p.fake).is_empty());
        assert!(pressed(&p.fake).is_empty());
        assert!(launches(&p).is_empty());
        assert!(opener.0.lock().unwrap().is_empty());
        no_observation(&p, &model);
    }
}

#[tokio::test(start_paused = true)]
async fn edit_then_open_keeps_dry_run_and_partial_failure_results_distinct() {
    for dry in [true, false] {
        let (p, opener, model) = editing();
        p.fake
            .fail_on("open_app", wingsuit_hands::DriverError::Timeout);
        type_task(
            &p,
            "edit",
            "Append Socks to my packing list and save, then launch Mail",
            Some(dry),
        )
        .await;
        idle(&p).await;
        let results = task_outcomes(&p, "edit");
        if dry {
            assert!(
                matches!(
                    results.as_slice(),
                    [
                        (_, StepOutcome::WouldDo { .. }),
                        (_, StepOutcome::WouldDo { .. })
                    ]
                ),
                "{results:?}"
            );
            assert!(set_values(&p.fake).is_empty());
            assert!(pressed(&p.fake).is_empty());
            assert!(launches(&p).is_empty());
        } else {
            assert!(
                matches!(
                    results.as_slice(),
                    [(_, StepOutcome::Done { .. }), (_, StepOutcome::Failed(_))]
                ),
                "{results:?}"
            );
            assert_eq!(set_values(&p.fake).len(), 1);
            assert_eq!(pressed(&p.fake), ["cmd+s"]);
        }
        assert!(opener.0.lock().unwrap().is_empty());
        assert!(model.requests().is_empty());
    }
}

fn no_observation(p: &P, llm: &FakeLlm) {
    assert!(
        !p.fake.calls().iter().any(|c| matches!(
            c,
            DriverCall::Snapshot { .. } | DriverCall::CapturePng { .. }
        )),
        "{:?}",
        p.fake.calls()
    );
    assert!(llm.requests().is_empty());
    assert!(clicks(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_warm_native_goal_previews_the_exact_window_before_raising_or_planning() {
    use wingsuit_trace::names;
    for case in ["show", "stop", "changed"] {
        let mut target = mail();
        target.info.focused = false;
        let (p, opener, model) = harness(PilotConfig::default(), vec![unrelated(), target.clone()]);
        type_in(&p, REQUEST).await;
        until(|| {
            !opener.0.lock().unwrap().is_empty()
                || !marks_named(&p.sink, names::OVERLAY_SHOWN).is_empty()
        })
        .await;
        assert!(opener.0.lock().unwrap().is_empty() && model.requests().is_empty());
        assert!(
            bars(&p.ui)
                .iter()
                .any(|bar| bar.text == "Opening Mail" && bar.button.is_some())
        );
        if case == "stop" {
            send(
                &p,
                PilotEvent::Stop {
                    agent: None,
                    t_ns: now_ns(),
                },
            )
            .await;
        } else if case == "changed" {
            target.info.title = "Another tab".into();
            p.fake.add_window(target);
        }
        idle(&p).await;
        if case == "show" {
            assert_eq!(*opener.1.lock().unwrap(), [MAIL]);
            assert_eq!(opener.0.lock().unwrap().len(), 1);
            assert_eq!(models_of(&model), ASKED);
            let actions = marks_named(&p.sink, names::DRIVER_ACTION);
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].attrs["reused"], true);
        } else {
            assert!(opener.0.lock().unwrap().is_empty(), "{case}");
            no_observation(&p, &model);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn launch_and_plan_only_observes_the_named_app() {
    for (request, tagged, running, visible) in [
        (REQUEST, false, true, true),
        (REQUEST, false, false, true),
        (REQUEST, true, false, false),
        (
            "open Mail in the background and organize my inbox",
            false,
            false,
            false,
        ),
    ] {
        let mut m = mail();
        m.info.focused = false;
        let (p, opener, llm) = harness(PilotConfig::default(), vec![unrelated()]);
        if running {
            p.fake.add_window(m);
        } else {
            p.fake.on_open(
                "Mail",
                OnOpen::Later {
                    snapshot: m,
                    after: Duration::from_millis(400),
                },
            );
        }
        if tagged {
            type_task(&p, "task", request, None).await;
        } else {
            type_in(&p, request).await;
        }
        idle(&p).await;
        assert_eq!(snapshots_of(&p.fake, OTHER), 0, "{:?}", p.fake.calls());
        assert!(snapshots_of(&p.fake, MAIL) > 0, "{:?}", p.fake.calls());
        assert_eq!(launches(&p).len(), usize::from(!running));
        assert_eq!(models_of(&llm), ASKED);
        assert_eq!(opener.0.lock().unwrap().len(), usize::from(visible));
    }
}

#[tokio::test(start_paused = true)]
async fn a_missing_or_minimized_app_cannot_send_the_front_app_to_plan() {
    for missing in [true, false] {
        let (p, opener, llm) = harness(PilotConfig::default(), vec![unrelated()]);
        if missing {
            p.fake.set_apps(vec!["Notes".into()]);
        } else {
            let mut m = mail();
            m.info.focused = false;
            m.info.on_screen = false;
            p.fake.add_window(m);
        }
        type_in(&p, REQUEST).await;
        idle(&p).await;
        no_observation(&p, &llm);
        assert!(matches!(
            &status(&p).outcomes.last().unwrap().1,
            StepOutcome::Waiting(_) | StepOutcome::Failed(_)
        ));
        if missing {
            assert!(launches(&p).is_empty());
            assert!(opener.0.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn cold_launch_waits_once_even_after_a_voice_probe() {
    let (p, opener, llm) = harness(PilotConfig::default(), vec![unrelated()]);
    p.fake.on_open("Mail", OnOpen::Never);
    for _ in 0..2 {
        send(
            &p,
            PilotEvent::Partial {
                utterance: 1,
                text: "open Mail".into(),
                t_ns: now_ns(),
            },
        )
        .await;
        tokio::task::yield_now().await;
    }
    until(|| !launches(&p).is_empty()).await;
    send(
        &p,
        PilotEvent::Final {
            utterance: 1,
            text: REQUEST.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    send(
        &p,
        PilotEvent::TurnEnd {
            t_ns: now_ns(),
            forced: false,
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(launches(&p), ["Mail"]);
    no_observation(&p, &llm);
    assert!(opener.0.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn blocked_app_names_are_checked_before_launch_even_when_closed() {
    for request in ["open Passwords", "open Passwords and organize my items"] {
        let (p, opener, llm) = harness(PilotConfig::default(), vec![unrelated()]);
        type_in(&p, request).await;
        idle(&p).await;
        assert!(launches(&p).is_empty(), "{request}");
        no_observation(&p, &llm);
        assert!(opener.0.lock().unwrap().is_empty());
        assert!(matches!(
            &status(&p).outcomes.last().unwrap().1,
            StepOutcome::Blocked(_)
        ));
    }
    let cfg = PilotConfig {
        blackout: vec![],
        ..PilotConfig::default()
    };
    let (p, opener, _) = harness(cfg, vec![unrelated()]);
    type_in(&p, "open Passwords").await;
    idle(&p).await;
    assert_eq!(launches(&p), ["Passwords"]);
    assert_eq!(*opener.0.lock().unwrap(), ["Passwords"]);
}

#[tokio::test(start_paused = true)]
async fn launch_with_no_front_window_needs_no_sacrificial_app() {
    for request in ["open Mail", REQUEST] {
        let (p, opener, _) = harness(PilotConfig::default(), vec![]);
        type_in(&p, request).await;
        idle(&p).await;
        assert_eq!(launches(&p), ["Mail"], "{request}");
        assert_eq!(*opener.0.lock().unwrap(), ["Mail"]);
    }
}

#[tokio::test(start_paused = true)]
async fn dry_run_of_a_closed_app_does_not_observe_a_substitute() {
    let cfg = PilotConfig {
        dry_run: true,
        ..PilotConfig::default()
    };
    let (p, opener, llm) = harness(cfg, vec![unrelated()]);
    type_in(&p, REQUEST).await;
    idle(&p).await;
    assert!(launches(&p).is_empty());
    assert!(opener.0.lock().unwrap().is_empty());
    no_observation(&p, &llm);
    assert!(matches!(
        &status(&p).outcomes.last().unwrap().1,
        StepOutcome::WouldDo { .. }
    ));
}

#[tokio::test(start_paused = true)]
async fn the_probe_cannot_launch_an_app_on_the_blackout_list() {
    let (p, opener, llm) = harness(PilotConfig::default(), vec![unrelated()]);
    for _ in 0..2 {
        send(
            &p,
            PilotEvent::Partial {
                utterance: 1,
                text: "open Passwords".into(),
                t_ns: now_ns(),
            },
        )
        .await;
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(launches(&p).is_empty());
    assert!(opener.0.lock().unwrap().is_empty());
    no_observation(&p, &llm);
}

#[tokio::test(start_paused = true)]
async fn a_voice_probe_must_not_reuse_a_closed_or_reassigned_window() {
    use wingsuit_hands::Driver;
    let (p, opener, llm) = harness(PilotConfig::default(), vec![unrelated()]);
    for _ in 0..2 {
        send(
            &p,
            PilotEvent::Partial {
                utterance: 1,
                text: "open Mail".into(),
                t_ns: now_ns(),
            },
        )
        .await;
        tokio::task::yield_now().await;
    }
    until(|| !launches(&p).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let w = p
        .fake
        .list_windows()
        .await
        .unwrap()
        .into_iter()
        .find(|w| w.app_name == "Mail")
        .unwrap();
    let mut another = unrelated();
    another.info.win = w.win;
    p.fake.add_window(another);
    send(
        &p,
        PilotEvent::Final {
            utterance: 1,
            text: REQUEST.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    send(
        &p,
        PilotEvent::TurnEnd {
            t_ns: now_ns(),
            forced: false,
        },
    )
    .await;
    idle(&p).await;
    assert_eq!(launches(&p), ["Mail"]);
    no_observation(&p, &llm);
    assert!(opener.0.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_new_window_is_checked_against_the_users_custom_blackout_list() {
    let cfg = PilotConfig {
        blackout: vec!["com.apple.mail".into()],
        ..PilotConfig::default()
    };
    let (p, opener, llm) = harness(cfg, vec![unrelated()]);
    p.fake.on_open(
        "Mail",
        OnOpen::Later {
            snapshot: mail(),
            after: Duration::from_millis(80),
        },
    );
    type_in(&p, REQUEST).await;
    idle(&p).await;
    assert!(opener.0.lock().unwrap().is_empty());
    no_observation(&p, &llm);
    assert!(matches!(
        &status(&p).outcomes.last().unwrap().1,
        StepOutcome::Blocked(_)
    ));
}

#[tokio::test(start_paused = true)]
async fn a_casual_open_has_one_rule_one_preview_and_one_outcome() {
    use wingsuit_proto::screen::ActionKind;
    use wingsuit_trace::names;
    for (request, tagged, visible) in [
        ("open up the calculator for me real quick", true, false),
        ("open up the calculator for me real quick", false, true),
        ("please launch Calculator for me", false, true),
        ("switch to Calculator real quick", false, true),
        ("open up Calculator in the background", false, false),
    ] {
        let (p, opener, model) = harness(PilotConfig::default(), vec![unrelated()]);
        p.fake.set_apps(vec!["Notes".into(), "Calculator".into()]);
        if tagged {
            type_task(&p, "cli", request, None).await;
        } else {
            type_in(&p, request).await;
        }
        idle(&p).await;
        let results = if tagged {
            task_outcomes(&p, "cli")
        } else {
            status(&p).outcomes
        };
        assert!(
            matches!(results.as_slice(), [(_, StepOutcome::Done { action: ActionKind::Open, label, .. })] if label == "Calculator"),
            "{request} {tagged}: {results:?}"
        );
        let picks = marks_named(&p.sink, names::DECIDE_RULE)
            .into_iter()
            .filter(|s| s.attrs["rule"] == "app_name")
            .count();
        assert_eq!(picks, 1, "{request} {tagged}");
        assert_eq!(cursors(&p.ui).len(), 1, "{request} {tagged}");
        let actions = marks_named(&p.sink, names::DRIVER_ACTION);
        assert_eq!(actions.len(), 1, "{request} {tagged}");
        assert_ne!(actions[0].attrs["already_running"], true);
        assert_eq!(launches(&p), ["Calculator"]);
        let want = if visible { vec!["Calculator"] } else { vec![] };
        assert_eq!(*opener.0.lock().unwrap(), want, "{request} {tagged}");
        no_observation(&p, &model);
    }
}

#[tokio::test(start_paused = true)]
async fn a_second_explicit_open_survives_launch_normalization() {
    use wingsuit_proto::messages::{AgentState, Mark};
    use wingsuit_proto::screen::ActionKind;
    let (p, opener, model) = harness(PilotConfig::default(), vec![unrelated()]);
    p.fake
        .set_apps(vec!["Notes".into(), "Calculator".into(), "Mail".into()]);
    type_task(&p, "cli", "open up the calculator then open Mail", None).await;
    idle(&p).await;
    let results = task_outcomes(&p, "cli");
    let mut labels: Vec<_> = results
        .iter()
        .filter_map(|(_, outcome)| match outcome {
            StepOutcome::Done {
                action: ActionKind::Open,
                label,
                ..
            } => Some(label.as_str()),
            _ => None,
        })
        .collect();
    labels.sort_unstable();
    assert_eq!(labels, ["Calculator", "Mail"], "{results:?}");
    // Parallel agents retag their previews as done. Only count active glides.
    let working = cursors(&p.ui)
        .into_iter()
        .filter(|m| {
            matches!(
                m,
                Mark::GhostCursor {
                    state: AgentState::Working,
                    ..
                }
            )
        })
        .count();
    assert_eq!(working, 2);
    assert_eq!(
        marks_named(&p.sink, wingsuit_trace::names::DRIVER_ACTION).len(),
        2
    );
    assert_eq!(launches(&p).len(), 2);
    assert!(opener.0.lock().unwrap().is_empty());
    no_observation(&p, &model);
}

#[tokio::test(start_paused = true)]
async fn polite_words_added_after_a_voice_launch_do_not_repeat_the_action() {
    use wingsuit_trace::names;
    for (final_text, requested, count) in [
        ("open up the calculator for me real quick", "Calculator", 1),
        ("open Mail for me", "Mail", 2),
    ] {
        let (p, opener, model) = harness(PilotConfig::default(), vec![unrelated()]);
        p.fake
            .set_apps(vec!["Notes".into(), "Calculator".into(), "Mail".into()]);
        for _ in 0..2 {
            send(
                &p,
                PilotEvent::Partial {
                    utterance: 1,
                    text: "open up the calculator".into(),
                    t_ns: now_ns(),
                },
            )
            .await;
            tokio::task::yield_now().await;
        }
        until(|| !launches(&p).is_empty()).await;
        assert!(opener.0.lock().unwrap().is_empty());
        send(
            &p,
            PilotEvent::Final {
                utterance: 1,
                text: final_text.into(),
                t_ns: now_ns(),
            },
        )
        .await;
        send(
            &p,
            PilotEvent::TurnEnd {
                t_ns: now_ns(),
                forced: false,
            },
        )
        .await;
        idle(&p).await;
        assert_eq!(
            marks_named(&p.sink, names::DRIVER_ACTION).len(),
            count,
            "{final_text}"
        );
        assert_eq!(launches(&p).len(), count);
        assert_eq!(*opener.0.lock().unwrap(), [requested]);
        no_observation(&p, &model);
    }
}

#[tokio::test(start_paused = true)]
async fn public_activity_intent_is_resolved_before_selecting_a_window() {
    let mut missed = Vec::new();
    for said in [
        "win a spelling bee for me",
        "play the capitals quiz and win",
        "open a way to play the capitals quizz for me and win as much as possible",
        "could you win the geography quiz for me",
        "I want you to play the capitals quiz and win",
        "open the museum website and click opening hours",
        "go to an online metronome then set it to 122",
        "open a crossword and solve",
        "finish a vocabulary quiz for me",
        "go to the national gallery and find the visiting hours",
    ] {
        let (p, _, model) = harness(PilotConfig::default(), vec![]);
        type_in(&p, said).await;
        idle(&p).await;
        let requests = model.requests();
        if !requests
            .iter()
            .any(|(_, request)| request.system == include_str!("../src/prompts/destination.md"))
        {
            missed.push((said, format!("{:?}", status(&p).outcomes)));
        }
        assert!(clicks(&p.fake).is_empty(), "{said}");
    }
    assert!(missed.is_empty(), "{missed:#?}");
}

#[tokio::test(start_paused = true)]
async fn natural_public_requests_go_to_the_planner_with_the_users_words_alone() {
    let mut missed = Vec::new();
    for said in [
        "Compare the visitor passes on the museum website and tell me which is cheaper",
        "How much is admission on the national gallery website?",
        "Could you check the concert dates on the festival site?",
        "Could you rank the visitor passes on the museum website?",
        "Rank the visitor passes on the museum website and tell me which is best",
        "Try to play the capitals quiz and win",
        "Finish the geography quiz for me",
        "In Safari, compare the membership options on the museum website",
    ] {
        for windows in [vec![], vec![unrelated()]] {
            let (p, _, model) = harness(PilotConfig::default(), windows);
            type_in(&p, said).await;
            idle(&p).await;
            let requests = model.requests();
            let calls = p.fake.calls();
            if !matches!(requests.as_slice(), [(_, req)]
                if req.system == include_str!("../src/prompts/destination.md")
                    && req.messages.len() == 1
                    && matches!(req.messages[0].parts.as_slice(),
                        [wingsuit_llm::Part::Text(words)] if words == said))
                || calls.iter().any(|c| {
                    !matches!(
                        c,
                        DriverCall::ListWindows
                            | DriverCall::ListApps
                            | DriverCall::EndSession { .. }
                            | DriverCall::SetForegroundAllowed { .. }
                    )
                })
            {
                missed.push((said, calls, status(&p).outcomes));
            }
        }
    }
    assert!(missed.is_empty(), "{missed:#?}");
}

#[tokio::test(start_paused = true)]
async fn mentions_of_a_website_in_local_tasks_or_dictation_stay_out_of_destination_planning() {
    for said in [
        "Click the museum website button",
        "Type compare the prices on the museum website",
        "Could you write that the museum website changed?",
        "I compared the tickets on the museum website",
        "“Compare the prices on the museum website”",
        "Could you copy the text from the museum website?",
        "Please don't compare the prices on the museum website",
        "Could you tell Dana the gallery website is back?",
        "Could you tap the website button?",
        "Can you dictate the festival website is back?",
        "Can you dictate the instructions on the festival website?",
        "Could you email the contact on the museum website?",
        "Could you insert the link from the museum website?",
        "Could you insert the museum website name?",
        "Read the phrase “compare visitor passes on the museum website”",
        "Draft a caption about the museum website",
        "The new concert dates are online",
        "Can you send me the festival website?",
        "Compare the prices on this website",
        "Summarize the selected text on the festival site",
        "Finish the draft for me",
        "Try to open Notes and type the website is online",
        "Compare the values on the private website with my password",
    ] {
        let (p, _, model) = harness(PilotConfig::default(), vec![]);
        type_in(&p, said).await;
        idle(&p).await;
        assert!(
            model
                .requests()
                .iter()
                .all(|(_, req)| req.system != include_str!("../src/prompts/destination.md")),
            "{said}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_unresolved_name_is_not_an_instruction_to_read_the_front_window() {
    for request in [
        "open Atlas Garden",
        "go to Atlas Garden",
        "open Atlas Garden and find the visitor hours",
        "open Atlas Garden and click the visitor hours",
        "open Atlas Garden and try again",
    ] {
        let (p, _, llm) = harness(PilotConfig::default(), vec![unrelated()]);
        type_in(&p, request).await;
        idle(&p).await;
        assert_eq!(
            snapshots_of(&p.fake, OTHER),
            0,
            "{request} {:?}",
            p.fake.calls()
        );
        assert_eq!(
            llm.requests().len(),
            1,
            "{request} {:?}",
            status(&p).outcomes
        );
        assert_eq!(
            llm.requests()[0].1.system,
            include_str!("../src/prompts/destination.md")
        );
        assert!(clicks(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_running_private_app_missing_from_the_catalog_is_still_local() {
    for request in [
        "open Atlas Garden",
        "open Atlas Garden and finish the round",
    ] {
        let mut target = unrelated();
        target.info.app_name = "Atlas Garden".into();
        target.info.bundle_id = "org.example.private".into();
        let cfg = PilotConfig {
            blackout: vec![target.info.bundle_id.clone()],
            ..Default::default()
        };
        let (p, _, llm) = harness(cfg, vec![target]);
        type_in(&p, request).await;
        idle(&p).await;
        no_observation(&p, &llm);
        assert!(matches!(
            status(&p).outcomes.as_slice(),
            [(_, StepOutcome::Blocked(_))]
        ));
    }
}
