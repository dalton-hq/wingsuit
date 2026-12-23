//! Speech can be revised after turn end. Nothing reaches the agent before the turn has
//! ended and the final transcript is in; then the agent's goal is the whole final
//! instruction, once. An unrelated T3 window is in front and nothing in it is acted on.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use wingsuit_core::relay::Relay;
use wingsuit_core::runtime::{
    CredentialChoice, DriverChoice, EarsChoice, RunOpts, Runtime, TraceChoice,
};
use wingsuit_core::testing::{FakeBrowser, FakeShell};
use wingsuit_core::{config::Config, convert, sources::TranscriptLine};
use wingsuit_decide::{DecideError, FakeDecider, Router};
use wingsuit_ears::{ScriptedTurn, ScriptedVad};
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_llm::{
    LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, Part, StopReason, router::LlmRouter,
};
use wingsuit_pilot::events::PilotEvent;
use wingsuit_pilot::pilot::{Pilot, PilotDeps};
use wingsuit_pilot::ui::RecordingUi;
use wingsuit_pilot::web::OpenMode;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::{CoreMsg, Mark, ShellMsg, TaskOverrides, UiIntentKind};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, Tracer};

const LONG: &str = "open a way to play wordle unlimited for me and win as much as possible";
const CHESS: &str = "find a site to play chess for me";
const METRONOME: &str = "open an online metronome and set it to 88 beats per minute";
const GOALS: [(&str, &str); 3] = [("puzzle", LONG), ("chess", CHESS), ("tempo", METRONOME)];
const ASK: &str = "Which site would you like to use?";
const NEXT_ASK: &str = "Which exercise should I start?";
const DRAFT: &str = "Unrelated draft 812";
const TIMEOUT: Duration = Duration::from_secs(10);
/// Longer than the agent's check that a page it opened shows.
const PAGE_CHECK: Duration = Duration::from_secs(20);

fn unrelated_window() -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: WindowRef {
                pid: 20,
                window_id: 3,
            },
            app_name: "T3 Code (Beta)".into(),
            bundle_id: "test.t3".into(),
            title: "Unrelated hidden project 42".into(),
            frame: Rect {
                x: 0.,
                y: 0.,
                w: 800.,
                h: 600.,
            },
            on_screen: true,
            other_desktop: false,
            focused: true,
        },
        elements: ["Search", "Open in Finder", "Open project", "Commit"]
            .into_iter()
            .enumerate()
            .map(|(idx, label)| Element {
                selected: false,
                idx: idx as u32,
                token: format!("test:{idx}"),
                role: "AXButton".into(),
                label: label.into(),
                value: None,
                frame: Rect {
                    x: 20.,
                    y: 30. + idx as f64 * 40.,
                    w: 180.,
                    h: 30.,
                },
                enabled: true,
                focused: false,
                path: format!("0/{idx}"),
                secure: false,
            })
            .collect(),
        t_ns: now_ns(),
    }
}

/// The agent: it asks `ASK` about a new goal and `NEXT_ASK` about an answered one (again when
/// its question is held for another look), and opens example.com when the goal names it.
#[derive(Default)]
struct Asker {
    requests: Mutex<Vec<LlmRequest>>,
}

impl Asker {
    fn requests(&self) -> Vec<LlmRequest> {
        self.requests.lock().unwrap().clone()
    }
}

fn is_loop(req: &LlmRequest) -> bool {
    req.system.starts_with("You are the hands of Wingsuit")
        || req.system.starts_with("You operate a Mac")
}

fn first_text(req: &LlmRequest) -> String {
    req.messages
        .first()
        .map(|m| {
            m.parts
                .iter()
                .filter_map(|p| match p {
                    Part::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn goal_of(req: &LlmRequest) -> String {
    let first = first_text(req);
    let start = first.find("<goal>").map_or(0, |i| i + "<goal>".len());
    let end = first[start..]
        .find("</goal>")
        .map_or(first.len(), |i| i + start);
    first[start..end].to_string()
}

fn turn(
    note: &str,
    actions: serde_json::Value,
    done: bool,
    answer: Option<&str>,
    ask: Option<&str>,
) -> String {
    serde_json::json!({
        "note": note, "actions": actions, "done": done,
        "answer": answer, "ask": ask, "show": null
    })
    .to_string()
}

#[async_trait]
impl LlmClient for Asker {
    async fn complete(&self, _model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.requests.lock().unwrap().push(req.clone());
        let text = if req.system.starts_with("You audit") {
            r#"{"verdict":"achieved","reason":"it shows"}"#.to_string()
        } else if !is_loop(req) {
            return Err(LlmError::Http("Asker: not an agent turn".into()));
        } else {
            let goal = goal_of(req);
            let first = first_text(req).contains("Turn 1 of ");
            if goal.contains("example.com") && first {
                let go =
                    serde_json::json!([{"do": "go", "url": "https://example.com", "front": true}]);
                turn("Opening", go, false, None, None)
            } else if goal.contains("example.com") {
                turn("Done", serde_json::json!([]), true, None, None)
            } else if goal.contains("They answered") {
                turn(
                    "Checking",
                    serde_json::json!([]),
                    false,
                    None,
                    Some(NEXT_ASK),
                )
            } else {
                turn("Checking", serde_json::json!([]), false, None, Some(ASK))
            }
        };
        Ok(LlmResponse {
            text,
            stop: StopReason::EndTurn,
            input_tokens: 10,
            cached_tokens: 0,
            output_tokens: 5,
            answered_by: None,
        })
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: tokio::sync::mpsc::Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let out = self.complete(model, req).await?;
        let _ = tx.send(LlmEvent::TextDelta(out.text.clone())).await;
        Ok(out)
    }

    fn provider(&self) -> &'static str {
        "asker"
    }
}

fn planner() -> (Config, Arc<Asker>, Arc<LlmRouter>) {
    let mut cfg = Config::default();
    cfg.privacy.local_only = false;
    cfg.privacy.cloud_consent = true;
    let model = Arc::new(Asker::default());
    let llm = Arc::new(LlmRouter::new(
        convert::llm_config(&cfg),
        Some(model.clone()),
        model.clone(),
        convert::cloud_allowed(&cfg),
    ));
    (cfg, model, llm)
}

/// Whether a driver call only reads (or ends the session): nothing is acted on.
fn reads_only(call: &DriverCall) -> bool {
    matches!(
        call,
        DriverCall::ListWindows
            | DriverCall::ListApps
            | DriverCall::Snapshot { .. }
            | DriverCall::CapturePng { .. }
            | DriverCall::MenuCommands { .. }
            | DriverCall::EndSession { .. }
    )
}

async fn replay(turn_ms: u64, lines: Vec<TranscriptLine>) -> Vec<String> {
    let (cfg, model, llm) = planner();
    let picker = Arc::new(FakeDecider::new(|_| {
        Err(DecideError::Http("unexpected picker request".into()))
    }));
    let tracer = Tracer::new("test", Arc::new(MemorySink::new()));
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(unrelated_window());
    driver.set_apps(vec!["Word".into()]);
    let browser = Arc::new(FakeBrowser::default());
    let ui = Arc::new(RecordingUi::default());
    let pilot = Pilot::spawn_opening(
        PilotDeps {
            driver: driver.clone(),
            router: Arc::new(Router::new(picker.clone(), picker.clone(), tracer.clone())),
            ui: ui.clone(),
            tracer,
            cfg: Arc::new(convert::pilot_config(&cfg)),
            llm: Some(tokio::sync::watch::channel(llm).1),
            ocr: None,
            skills: None,
            facts: None,
        },
        Some(browser.clone()),
    );

    let base = now_ns();
    let end_ns = base + turn_ms * 1_000_000;
    let mut events = vec![(
        end_ns,
        PilotEvent::TurnEnd {
            t_ns: end_ns,
            forced: false,
        },
    )];
    // Use the same whole-utterance revisions and final numbering as file replay.
    let (tx, mut rx) = tokio::sync::mpsc::channel(lines.len().max(1));
    wingsuit_core::sources::play_transcript(lines, base, false, tx).await;
    while let Some(msg) = rx.recv().await {
        events.push(match msg {
            ShellMsg::TranscriptPartial {
                utterance,
                text,
                t_ns,
            } => (
                t_ns,
                PilotEvent::Partial {
                    utterance,
                    text,
                    t_ns,
                },
            ),
            ShellMsg::TranscriptFinal {
                utterance,
                text,
                t_ns,
            } => (
                t_ns,
                PilotEvent::Final {
                    utterance,
                    text,
                    t_ns,
                },
            ),
            _ => unreachable!(),
        });
    }
    events.sort_by_key(|(t, _)| *t);
    let start = tokio::time::Instant::now();
    pilot
        .tx
        .send(PilotEvent::SpeechStart { t_ns: base })
        .await
        .unwrap();
    let mut ended = false;
    let mut finalized = false;
    for (t, event) in events {
        tokio::time::sleep_until(start + Duration::from_nanos(t - base)).await;
        if !ended || !finalized {
            assert!(
                model.requests().is_empty(),
                "sent a hypothesis to the model"
            );
        }
        ended |= matches!(event, PilotEvent::TurnEnd { .. });
        finalized |= matches!(event, PilotEvent::Final { .. });
        pilot.tx.send(event).await.unwrap();
    }
    assert!(pilot.idle(Duration::from_secs(60)).await);
    let calls = driver.calls();
    assert!(calls.iter().all(reads_only), "acted on T3: {calls:?}");
    assert!(browser.opened().is_empty());
    assert!(picker.requests().is_empty());
    assert!(!ui.marks().iter().any(|m| matches!(m, Mark::Badges { .. })));
    goals(&model)
}

/// The goal each agent run worked on, in order. A question the agent drafts is held for one
/// more look before it is shown: that second turn is the same run.
fn goals(model: &Asker) -> Vec<String> {
    let mut goals: Vec<String> = model
        .requests()
        .iter()
        .filter(|r| is_loop(r))
        .map(goal_of)
        .collect();
    goals.dedup();
    goals
}

enum Submission {
    Pill,
    Voice,
    Cli,
    Show,
}

fn asks_about_the_unrelated_desktop(msg: &CoreMsg) -> bool {
    match msg {
        CoreMsg::Bar(bar) => {
            bar.text.starts_with("Which one?") || bar.text.starts_with("Which window?")
        }
        CoreMsg::OverlayDraw {
            mark: Mark::Badges { .. },
            ..
        } => true,
        _ => false,
    }
}

async fn type_in_pill(shell: &mut FakeShell, text: &str) {
    for kind in [UiIntentKind::PanelOpen, UiIntentKind::PanelTyping] {
        shell
            .send(ShellMsg::UiIntent {
                kind,
                t_ns: now_ns(),
            })
            .await
            .unwrap();
    }
    shell
        .send(ShellMsg::UserTyped {
            text: text.into(),
            t_ns: now_ns(),
        })
        .await
        .unwrap();
}

async fn over_socket(source: Submission, goal: &str) {
    socket_flow(source, goal, None).await;
}

/// Exercise the real core, including the settings handshake and warm-up.
/// The test shell and browser only exchange and record messages.
async fn socket_flow(source: Submission, goal: &str, reply: Option<&str>) {
    let home = tempfile::Builder::new()
        .prefix("ws-p-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = home.path().join("core.sock");
    let (cfg, model, llm) = planner();
    let driver = Arc::new(FakeDriver::default());
    let mut foreground = unrelated_window();
    if reply.is_some() {
        let field = &mut foreground.elements[0];
        field.role = "AXTextArea".into();
        field.label = "Editor".into();
        field.focused = true;
        field.value = Some(DRAFT.into());
        driver.set_apps(vec![foreground.info.app_name.clone()]);
    }
    driver.add_window(foreground.clone());
    let picker = Arc::new(FakeDecider::new(|_| {
        Err(DecideError::Http("no picker".into()))
    }));
    let mut vad = vec![0.95; 12];
    vad.resize(64, 0.);
    let opts = RunOpts {
        socket: Some(socket.clone()),
        driver: DriverChoice::Fake(driver.clone()),
        deciders: Some((picker.clone(), picker.clone())),
        llm: Some(llm),
        llm_clients: None,
        trace: TraceChoice::Memory(Arc::new(MemorySink::new())),
        ears: EarsChoice::Scripted(
            Box::new(ScriptedVad::new(vad)),
            Box::new(ScriptedTurn::new(vec![1.])),
        ),
        credentials: CredentialChoice::Env(Default::default()),
        headless: false,
        voxtral: Default::default(),
    };
    let browser = Arc::new(FakeBrowser::default());
    let rt = Runtime::start_with_fake_browser(
        cfg.clone(),
        opts,
        home.path().to_owned(),
        browser.clone(),
    )
    .await
    .unwrap();
    let mut shell = FakeShell::connect(&socket).await.unwrap();
    shell.hello().await.unwrap();
    shell
        .recv_until(|m| matches!(m, CoreMsg::Settings { .. }), TIMEOUT)
        .await
        .unwrap();
    match source {
        Submission::Show => {
            let relay = Relay::connect(&socket).await.unwrap();
            for show in [true, false] {
                let ticket = relay
                    .submit(
                        goal,
                        TaskOverrides {
                            show,
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                // What matters here is how each task had the page opened. The fake browser
                // shows no page: the agent looks for it until its page check runs out.
                let report = relay.wait_task(&ticket, PAGE_CHECK).await;
                assert!(report.finished, "{report:?}");
                assert_eq!(report.outcomes.len(), 1, "{report:?}");
            }
            rt.shutdown().await;
            let runs = model
                .requests()
                .iter()
                .filter(|r| is_loop(r) && first_text(r).contains("Turn 1 of "))
                .count();
            assert_eq!(runs, 2, "{:?}", goals(&model));
            assert_eq!(
                browser.opened(),
                [
                    ("https://example.com".into(), OpenMode::Visible),
                    ("https://example.com".into(), OpenMode::Background)
                ]
            );
            return;
        }
        Submission::Pill => type_in_pill(&mut shell, goal).await,
        Submission::Voice => {
            let t0 = now_ns();
            for k in 0..52 {
                if k == 9 {
                    shell
                        .send(ShellMsg::TranscriptPartial {
                            utterance: 1,
                            text: goal
                                .split_whitespace()
                                .take(5)
                                .collect::<Vec<_>>()
                                .join(" "),
                            t_ns: now_ns(),
                        })
                        .await
                        .unwrap();
                }
                shell
                    .send_audio(AudioChunk {
                        t_ns: t0 + k * 32_000_000,
                        samples: vec![0; 512],
                    })
                    .await
                    .unwrap();
            }
            shell
                .recv_until(|m| matches!(m, CoreMsg::SttFinalize { .. }), TIMEOUT)
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(400)).await;
            assert!(
                model.requests().is_empty(),
                "early model request: {:?}",
                goals(&model)
            );
            assert!(
                !shell
                    .received()
                    .iter()
                    .any(asks_about_the_unrelated_desktop)
            );
            shell
                .send(ShellMsg::TranscriptFinal {
                    utterance: 1,
                    text: goal.into(),
                    t_ns: now_ns(),
                })
                .await
                .unwrap();
        }
        Submission::Cli => {
            let relay = Relay::connect(&socket).await.unwrap();
            let ticket = relay.submit(goal, Default::default()).await.unwrap();
            assert!(relay.wait_task(&ticket, TIMEOUT).await.finished);
        }
    }
    let result = shell
        .recv_until(
            |m| {
                asks_about_the_unrelated_desktop(m)
                    || matches!(m, CoreMsg::Bar(bar) if bar.text == ASK)
            },
            TIMEOUT,
        )
        .await;
    assert!(
        matches!(&result, Some(CoreMsg::Bar(bar)) if bar.text == ASK),
        "{goal}: {result:?} received {:?} requests {:?}",
        shell
            .received()
            .iter()
            .filter(|m| matches!(m, CoreMsg::Bar(_)))
            .collect::<Vec<_>>(),
        model.requests().len()
    );
    assert_planned(&goals(&model), goal);
    if let Some(answer) = reply {
        type_in_pill(&mut shell, answer).await;
        let next = shell
            .recv_until(
                |m| {
                    asks_about_the_unrelated_desktop(m)
                        || matches!(m, CoreMsg::Bar(bar) if bar.text == NEXT_ASK)
                },
                TIMEOUT,
            )
            .await;
        assert!(
            matches!(&next, Some(CoreMsg::Bar(bar)) if bar.text == NEXT_ASK),
            "reply: {next:?}, goals: {:?}, calls: {:?}",
            goals(&model),
            driver.calls()
        );
        let prompts = goals(&model);
        let [first, combined] = prompts.as_slice() else {
            panic!("expected exactly two requests, got {prompts:?}")
        };
        assert_eq!(first, goal);
        assert!(
            combined.starts_with(goal) && combined.contains(ASK) && combined.contains(answer),
            "lost the original goal, question or reply: {combined:?}"
        );
        assert!(rt.pilot().idle(TIMEOUT).await);

        // Stop while the second question is up: "continue" (a word that resumes a pause)
        // then resumes nothing, and the stopped conversation goes nowhere.
        shell
            .send(ShellMsg::UiStop {
                agent: None,
                t_ns: now_ns(),
            })
            .await
            .unwrap();
        shell
            .recv_until(
                |m| matches!(m, CoreMsg::Bar(b) if b.text == wingsuit_pilot::copy::STOPPED),
                TIMEOUT,
            )
            .await
            .expect("stop acknowledgement");
        type_in_pill(&mut shell, "continue").await;
        shell
            .recv_until(
                |m| matches!(m, CoreMsg::Bar(b) if b.text.is_empty()),
                TIMEOUT,
            )
            .await
            .expect("idle after stop");
        assert!(rt.pilot().idle(TIMEOUT).await);
        assert_eq!(goals(&model), prompts, "resumed a stopped task");
        assert!(
            !shell
                .received()
                .iter()
                .any(asks_about_the_unrelated_desktop)
        );
    }
    rt.shutdown().await;
    assert!(browser.opened().is_empty());
    assert_eq!(driver.snapshot_of(foreground.info.win), Some(foreground));
    assert!(
        picker
            .requests()
            .iter()
            .all(|r| r.state == wingsuit_core::sidecars::warm_up_request().state)
    );
    assert!(
        driver.calls().iter().all(reads_only),
        "acted on T3: {:?}",
        driver.calls()
    );
}

#[tokio::test]
async fn the_pill_returns_a_bare_site_name_to_the_question_until_stop() {
    for source in [Submission::Pill, Submission::Voice] {
        socket_flow(
            source,
            "find a site to practice musical intervals and start a lesson",
            Some("Echo Orchard"),
        )
        .await;
    }
}

#[tokio::test]
async fn the_pill_submits_the_whole_instruction() {
    for goal in [
        LONG,
        "win a spelling bee for me",
        "go to the national gallery and find the visiting hours",
        "open CloudMandolin",
    ] {
        over_socket(Submission::Pill, goal).await;
    }
}

#[tokio::test]
async fn voice_never_asks_for_a_window_while_the_final_is_pending() {
    over_socket(
        Submission::Voice,
        "open a way to play the capitals quizz for me and win as much as possible",
    )
    .await;
}

#[tokio::test]
async fn tagged_requests_also_start_from_the_whole_instruction() {
    over_socket(Submission::Cli, "play the capitals quiz and win").await;
}

#[tokio::test]
async fn relayed_show_does_not_change_the_next_task() {
    over_socket(Submission::Show, "open example.com").await;
}

#[tokio::test(start_paused = true)]
async fn installed_app_prefix_can_be_corrected_to_a_public_goal() {
    let goal = "open word puzzles online and solve one for me";
    let calls = replay(
        480,
        vec![
            partial(100, "Open Word"),
            partial(180, "Open Word."),
            partial(300, "Open word puzzles online"),
            finalized(920, goal),
        ],
    )
    .await;
    assert_planned(&calls, goal);
}

fn assert_planned(calls: &[String], final_text: &str) {
    let [input] = calls else {
        panic!("expected one agent run, got {calls:?}")
    };
    assert_eq!(input, final_text);
}

fn partial(t_ms: u64, text: &str) -> TranscriptLine {
    TranscriptLine {
        t_ms,
        text: text.into(),
        r#final: false,
    }
}

fn finalized(t_ms: u64, text: &str) -> TranscriptLine {
    TranscriptLine {
        t_ms,
        text: text.into(),
        r#final: true,
    }
}

#[tokio::test(start_paused = true)]
async fn unfinished_requests_and_expired_finals_cannot_dispatch() {
    let hypothesis = partial(100, METRONOME);
    assert!(replay(200, vec![hypothesis.clone()]).await.is_empty());
    assert!(
        replay(200, vec![hypothesis, finalized(2050, METRONOME)])
            .await
            .is_empty()
    );
}

#[tokio::test(start_paused = true)]
async fn late_corrections_are_included_exactly_once() {
    let goal = LONG;
    let calls = replay(
        300,
        vec![
            partial(100, "Open Wordle"),
            partial(200, "Open Wordle and win it"),
            finalized(750, goal),
        ],
    )
    .await;
    assert_planned(&calls, goal);
}

#[tokio::test(start_paused = true)]
async fn a_final_before_turn_end_waits_for_the_boundary() {
    let calls = replay(
        500,
        vec![
            partial(100, "Open an online metronome"),
            finalized(200, METRONOME),
        ],
    )
    .await;
    assert_planned(&calls, METRONOME);
}

#[tokio::test(start_paused = true)]
async fn repeated_partial_before_the_destination_does_not_probe_the_front_app() {
    for prefix in ["Find", "Find me a", "Search", "Go"] {
        let calls = replay(
            800,
            vec![
                partial(100, prefix),
                partial(200, &format!("{prefix}.")),
                partial(600, "Find a site to play chess"),
                finalized(960, CHESS),
            ],
        )
        .await;
        assert_planned(&calls, CHESS);
    }
}

#[tokio::test(start_paused = true)]
async fn the_destination_can_first_arrive_after_the_turn_ends() {
    let goal = CHESS;
    let calls = replay(
        300,
        vec![
            partial(200, "Find"),
            partial(400, "Find a site to play chess"),
            finalized(750, goal),
        ],
    )
    .await;
    assert_planned(&calls, goal);
}

#[tokio::test(start_paused = true)]
async fn spoken_multi_step_goals_reach_the_agent_in_full() {
    for (_, goal) in GOALS {
        let calls = replay(
            300,
            vec![
                partial(100, goal),
                partial(200, &format!("{goal}.")),
                finalized(370, goal),
            ],
        )
        .await;
        assert_planned(&calls, goal);
    }
}

#[tokio::test(start_paused = true)]
async fn apple_revises_the_destination_and_the_goal_while_speaking() {
    let calls = replay(
        500,
        vec![
            partial(100, "Open a way to play Word"),
            partial(200, "Open a way to play Wordle on"),
            partial(300, "Open a way to play Wordle unlimited for me and when"),
            partial(
                400,
                "Open a way to play Wordle unlimited for me and win as much as much",
            ),
            finalized(570, LONG),
        ],
    )
    .await;
    assert_planned(&calls, LONG);
}

/// Opt in with `cargo test -p wingsuit-core --test voice_planning -- --ignored --nocapture`.
/// Uses the built shell's file-only Apple recognizer. Nothing is played or installed.
#[cfg(target_os = "macos")]
#[tokio::test(start_paused = true)]
#[ignore = "requires the built shell and installed Apple speech, Silero and Smart Turn models"]
async fn apple_synthetic_speech_routes_the_recognized_words() -> anyhow::Result<()> {
    use std::{fs, path::Path, process::Command};
    use wingsuit_core::bench::{gen_audio, run::APP_BINARY};
    use wingsuit_core::sources::read_wav_chunks;
    use wingsuit_ears::{EarEvent, Ears, SileroVad, SmartTurn, TurnConfig, models};
    let app = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(APP_BINARY);
    let dir = tempfile::tempdir()?;
    let spec = dir.path().join("speech.jsonl");
    let mut recordings = Vec::new();
    for (id, text) in GOALS {
        let row = serde_json::json!({
            "id": id, "voice": "Samantha", "category": "planning",
            "segments": [{"text": text, "pause_after_ms": 900}], "turn_ends_after": [0]
        });
        fs::write(&spec, row.to_string())?;
        gen_audio(&spec, dir.path())?;
        let wav = dir.path().join(format!("{id}.wav"));
        // As in Runtime::heard, finalize at the detector's frame, not the last
        // sample of the speech. Finalizing too early can clip the last word.
        let mut ears = Ears::new(
            Box::new(SileroVad::load(&models::silero_path())?),
            Box::new(SmartTurn::load(&models::smart_turn_path())?),
            TurnConfig::default(),
            Tracer::new("test", Arc::new(MemorySink::new())),
        );
        let ends: Vec<_> = read_wav_chunks(&wav, 0)?
            .iter()
            .flat_map(|chunk| ears.push(chunk))
            .filter_map(|event| match event {
                EarEvent::TurnEnd { t_ns, .. } => Some(t_ns / 1_000_000),
                _ => None,
            })
            .collect();
        assert_eq!(ends.len(), 1, "{id}: {ends:?}");
        let turn_ms = ends[0];
        let result = Command::new(&app)
            .arg("--transcribe-file")
            .arg(&wav)
            .args(["--realtime", "--no-install", "--finalize-at"])
            .arg(turn_ms.to_string())
            .output()?;
        anyhow::ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let lines: Vec<TranscriptLine> = serde_json::Deserializer::from_slice(&result.stdout)
            .into_iter()
            .collect::<Result<_, _>>()?;
        assert!(
            lines.iter().any(|l| !l.r#final),
            "{id}: no partial transcript"
        );
        // File-close can flush another transcript in the trailing silence. Feed
        // it too, with the next utterance number and no invented second turn.
        let last = lines.iter().find(|l| l.r#final).expect("missing final");
        eprintln!(
            "{id}: {} partials, turn at {turn_ms} ms, final at {} ms: {}",
            lines.iter().take_while(|l| !l.r#final).count(),
            last.t_ms,
            last.text
        );
        recordings.push((turn_ms, last.text.clone(), lines));
    }
    for (turn_ms, recognized, lines) in recordings {
        let calls = replay(turn_ms, lines).await;
        assert_planned(&calls, &recognized);
    }
    Ok(())
}
