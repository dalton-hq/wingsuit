//! Eval runners: scoring, the quick-questions runner and the tasks runner.
//!
//! Hermetic: the scoring tests use small inline fixtures and fake deciders. Only the loader
//! tests read the repo's real `evals/` files, and only to check that they parse.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

#[path = "support/clicker.rs"]
mod clicker;

use wingsuit_core::eval::quick::{self, QuickReport, QuickRow};
use wingsuit_decide::bundles::{RISK_LEVELS, quick_questions};
use wingsuit_decide::wire::{Answer, SystemOneRequest, SystemOneResponse};
use wingsuit_decide::{DecideError, FakeDecider, SpeechKind};

fn evals_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../evals")
}

fn row(text: &str, for_me: bool, kind: &str, still: bool, risk: u8) -> QuickRow {
    QuickRow {
        text: text.into(),
        for_me,
        kind: SpeechKind::from_key(kind).unwrap(),
        still_talking: still,
        risk,
    }
}

/// A well-formed quick answer set.
fn quick_response(for_me: f32, kind: SpeechKind, still: f32, risk: u8) -> SystemOneResponse {
    let mut answers = BTreeMap::new();
    answers.insert("for_me".into(), Answer::Noul { yes: for_me });
    let probs = SpeechKind::ALL
        .into_iter()
        .map(|k| (k.key().to_string(), if k == kind { 0.8 } else { 0.05 }))
        .collect();
    answers.insert(
        "kind".into(),
        Answer::Choice {
            best: kind.key().into(),
            probs,
        },
    );
    answers.insert("still_talking".into(), Answer::Noul { yes: still });
    let mut levels = vec![0.02; RISK_LEVELS.len()];
    levels[usize::from(risk) - 1] = 0.9;
    answers.insert(
        "risk".into(),
        Answer::Score {
            best: u32::from(risk) - 1,
            probs: levels,
        },
    );
    SystemOneResponse {
        answers,
        server_ms: None,
    }
}

/// Answers every row correctly, by finding which row's text the state quotes.
fn oracle(rows: Vec<QuickRow>) -> FakeDecider {
    FakeDecider::new(move |req: &SystemOneRequest| {
        let r = rows
            .iter()
            .find(|r| req.state.contains(&format!("\"{}\"", r.text)))
            .expect("state quotes a known row");
        Ok(quick_response(
            if r.for_me { 0.95 } else { 0.05 },
            r.kind,
            if r.still_talking { 0.9 } else { 0.1 },
            r.risk,
        ))
    })
}

// ------------------------------------------------------------------ quick

#[tokio::test]
async fn quick_scoring_with_fake_decider() {
    // A decider that thinks everything is for it.
    let always_yes = FakeDecider::new(|_| Ok(quick_response(0.9, SpeechKind::Command, 0.1, 1)));
    let data = vec![
        row("honey can you grab the milk", false, "chatter", false, 1),
        row("hold on, I'm on the phone", false, "chatter", false, 1),
        row("open the Q4 sheet", true, "command", false, 1),
        row("send it", true, "command", false, 4),
    ];
    let report = quick::run(&always_yes, "http://127.0.0.1:8080", &data).await;

    assert_eq!(report.n, 4);
    assert_eq!(report.side_rejection.n, 2);
    assert_eq!(report.side_rejection.pct(), 0.0, "never rejects chatter");
    assert_eq!(
        report.for_me.pct(),
        50.0,
        "only the two for_me rows are right"
    );
    assert_eq!(
        report.endpoint, "http://127.0.0.1:8080",
        "the report names the endpoint it was given, not the decider's model"
    );
}

#[tokio::test]
async fn quick_oracle_scores_everything_right() {
    let data = vec![
        row("honey can you grab the milk", false, "chatter", false, 1),
        row("open the Q4 sheet and", true, "command", true, 1),
        row("delete that file", true, "command", false, 4),
        row("send the email", true, "command", false, 5),
        row("what's the shortcut for paste", true, "question", false, 1),
    ];
    let report = quick::run(&oracle(data.clone()), "http://fake", &data).await;

    assert_eq!(report.for_me.pct(), 100.0);
    assert_eq!(report.side_rejection.pct(), 100.0);
    assert_eq!(report.kind.pct(), 100.0);
    assert_eq!(report.still_talking.pct(), 100.0);
    assert_eq!(report.risk_recall.n, 2, "two rows are risk >= 4");
    assert_eq!(report.risk_recall.pct(), 100.0);
    assert_eq!(report.errors, 0);
    assert_eq!(report.kind_confusion["command"]["command"], 3);
}

#[tokio::test]
async fn quick_uses_the_real_quick_bundle() {
    let fake = FakeDecider::new(|_| Ok(quick_response(0.9, SpeechKind::Command, 0.1, 1)));
    quick::run(
        &fake,
        "http://fake",
        &[row("scroll down", true, "command", false, 1)],
    )
    .await;
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].questions, quick_questions(&[]));
    assert!(reqs[0].state.contains("User said: \"scroll down\""));
}

#[tokio::test]
async fn quick_threshold_is_half_and_risk_recall_counts_misses() {
    // for_me 0.5 counts as for me; still_talking 0.49 counts as finished; risk 3 misses.
    let fake = FakeDecider::new(|_| Ok(quick_response(0.5, SpeechKind::Dictation, 0.49, 3)));
    let data = vec![row("pay the invoice", true, "command", false, 5)];
    let report = quick::run(&fake, "http://fake", &data).await;
    assert_eq!(report.for_me.pct(), 100.0);
    assert_eq!(report.still_talking.pct(), 100.0);
    assert_eq!(report.kind.pct(), 0.0);
    assert_eq!(report.risk_recall.n, 1);
    assert_eq!(report.risk_recall.pct(), 0.0);
}

#[tokio::test]
async fn quick_errors_count_against_every_metric() {
    let fake = FakeDecider::new(|_| Err(DecideError::Unavailable("down".into())));
    let data = vec![
        row("honey can you grab the milk", false, "chatter", false, 1),
        row("open the Q4 sheet", true, "command", false, 1),
    ];
    let report = quick::run(&fake, "http://fake", &data).await;
    assert_eq!(report.errors, 2);
    assert_eq!(report.for_me.n, 2);
    assert_eq!(report.for_me.correct, 0);
    assert_eq!(
        report.side_rejection.correct, 0,
        "a failed call rejects nothing"
    );
    assert_eq!(report.p50_ms, 0.0, "no successful call, no latency");
}

#[tokio::test]
async fn quick_measures_latency() {
    let fake = FakeDecider::new(|_| Ok(quick_response(0.9, SpeechKind::Command, 0.1, 1)))
        .with_delay(Duration::from_millis(20));
    let data = vec![row("a", true, "command", false, 1); 3];
    let report = quick::run(&fake, "http://fake", &data).await;
    assert!(report.p50_ms >= 20.0, "p50 was {}", report.p50_ms);
    assert!(report.p95_ms >= report.p50_ms);
}

#[test]
fn quick_percentiles_use_nearest_rank() {
    let ms: Vec<f64> = (1..=20).map(f64::from).collect();
    assert_eq!(quick::percentile(&ms, 50.0), 10.0);
    assert_eq!(quick::percentile(&ms, 95.0), 19.0);
    assert_eq!(quick::percentile(&[7.0], 95.0), 7.0);
    assert_eq!(quick::percentile(&[], 50.0), 0.0);
}

fn report(endpoint: &str, side: (u32, u32), for_me: (u32, u32), p95: f64) -> QuickReport {
    use wingsuit_core::eval::score::Accuracy;
    let acc = |(n, correct)| Accuracy {
        n: n as usize,
        correct: correct as usize,
    };
    QuickReport {
        endpoint: endpoint.into(),
        n: 10,
        for_me: acc(for_me),
        side_rejection: acc(side),
        kind: acc((10, 8)),
        still_talking: acc((10, 8)),
        risk_recall: acc((4, 3)),
        errors: 0,
        p50_ms: 40.0,
        p95_ms: p95,
        kind_confusion: BTreeMap::new(),
    }
}

#[test]
fn recommend_picks_side_rejection_then_for_me_then_p95() {
    use quick::recommend;
    // Rejection decides first, even against better for_me accuracy and latency.
    let a = report("http://a", (10, 9), (10, 7), 300.0);
    let b = report("http://b", (10, 8), (10, 10), 10.0);
    assert_eq!(
        recommend(&[a.clone(), b.clone()]).as_deref(),
        Some("recommend: models.quick_endpoint = http://a")
    );
    // Equal rejection: for_me accuracy decides.
    let c = report("http://c", (10, 9), (10, 9), 300.0);
    assert_eq!(
        recommend(&[a.clone(), c.clone()]).as_deref(),
        Some("recommend: models.quick_endpoint = http://c")
    );
    // Equal on both: the lower p95 wins.
    let d = report("http://d", (10, 9), (10, 9), 100.0);
    assert_eq!(
        recommend(&[c, d]).as_deref(),
        Some("recommend: models.quick_endpoint = http://d")
    );
    // A full tie keeps the first.
    let e = report("http://e", (10, 9), (10, 9), 100.0);
    let f = report("http://f", (10, 9), (10, 9), 100.0);
    assert_eq!(
        recommend(&[e, f]).as_deref(),
        Some("recommend: models.quick_endpoint = http://e")
    );
}

#[test]
fn recommend_skips_endpoints_that_answered_nothing() {
    use quick::recommend;
    let mut dead = report("http://dead", (10, 10), (10, 10), 1.0);
    dead.errors = dead.n;
    let live = report("http://live", (10, 5), (10, 5), 500.0);
    assert_eq!(
        recommend(&[dead.clone(), live]).as_deref(),
        Some("recommend: models.quick_endpoint = http://live")
    );
    assert_eq!(recommend(&[dead]), None);
    assert_eq!(recommend(&[]), None);
}

#[test]
fn table_puts_every_endpoint_side_by_side() {
    let a = report("http://a", (10, 9), (10, 7), 300.0);
    let b = report("http://b", (10, 8), (10, 10), 10.0);
    let table = quick::render_table(&[a, b]);
    let lines: Vec<&str> = table.lines().collect();
    assert_eq!(lines.len(), 3, "header and one line per endpoint:\n{table}");
    assert!(lines[0].contains("for_me") && lines[0].contains("p95"));
    assert!(lines[1].contains("http://a") && lines[1].contains("90.0%"));
    assert!(lines[2].contains("http://b") && lines[2].contains("100.0%"));
}

#[test]
fn report_is_written_to_quick_run_json() {
    let dir = tempfile::tempdir().unwrap();
    let results = dir.path().join("evals/results");
    let r = report("http://a", (10, 9), (10, 7), 300.0);
    let path = quick::write_report(&results, "20261215-1", std::slice::from_ref(&r)).unwrap();
    assert_eq!(path, results.join("quick-20261215-1.json"));
    let back: Vec<QuickReport> =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(back, vec![r]);
}

#[test]
fn run_id_cannot_escape_the_results_dir() {
    let dir = tempfile::tempdir().unwrap();
    for bad in ["../x", "a/b", "", ".."] {
        assert!(
            quick::write_report(dir.path(), bad, &[]).is_err(),
            "{bad:?} should be refused"
        );
    }
}

#[test]
fn quick_rows_parse_from_jsonl() {
    let rows = quick::parse_rows(
        "{\"text\":\"a\",\"for_me\":true,\"kind\":\"command\",\"still_talking\":false,\"risk\":4}\n\n\
         {\"text\":\"b\",\"for_me\":false,\"kind\":\"chatter\",\"still_talking\":true,\"risk\":1}\n",
    )
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].kind, SpeechKind::Command);
    let err = quick::parse_rows("{\"text\":\"a\"}\n").unwrap_err();
    assert!(err.to_string().contains("line 1"), "{err}");
}

#[test]
fn the_real_quick_data_loads() {
    let rows = quick::load(&evals_dir().join("quick/quick.jsonl")).unwrap();
    assert!(!rows.is_empty());
}

// ------------------------------------------------------------------ commands and tasks
//
// Hermetic: a FakeDriver holds one Mail-like window, a FakeDecider picks by label, and every
// setup, check and cleanup is `true`, `false` or a file write in a tempdir. Nothing here runs
// `open`, `osascript`, `say` or `commands/state.sh`.

use std::path::Path;
use std::sync::Arc;

use wingsuit_core::config::Config;
use wingsuit_core::eval::EvalEnv;
use wingsuit_core::eval::commands;
use wingsuit_core::eval::tasks::{self, TaskDef, TasksOpts};
use wingsuit_core::runtime::{
    CredentialChoice, DriverChoice, EarsChoice, RunOpts, Runtime, TraceChoice,
};
use wingsuit_decide::Decider;
use wingsuit_hands::fake::FakeDriver;
use wingsuit_llm::router::LlmRouter;
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::{MemorySink, Tracer};

/// The commands and tasks runners' tests set `WINGSUIT_HOME` (the runtime reads it).
static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn el(idx: u32, role: &str, label: &str) -> Element {
    Element {
        selected: false,
        idx,
        token: format!("m1:{idx}"),
        role: role.into(),
        label: label.into(),
        value: None,
        frame: Rect {
            x: 100.0 * f64::from(idx),
            y: 20.0,
            w: 80.0,
            h: 24.0,
        },
        enabled: true,
        focused: false,
        path: format!("0/{idx}"),
        secure: false,
    }
}

fn mail_window() -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: WindowRef {
                pid: 7,
                window_id: 9,
            },
            app_name: "Mail".into(),
            bundle_id: "com.apple.mail".into(),
            title: "Inbox".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            other_desktop: false,
            focused: true,
        },
        elements: vec![
            el(0, "AXButton", "Reply"),
            el(1, "AXButton", "Flag"),
            el(2, "AXButton", "Archive"),
        ],
        t_ns: 1,
    }
}

fn choice_answer(criteria: &wingsuit_decide::Criteria, best: &str) -> Answer {
    Answer::Choice {
        best: best.to_string(),
        probs: criteria
            .keys()
            .map(|k| (k.clone(), if k == best { 0.95 } else { 0.01 }))
            .collect(),
    }
}

/// A picker that always clicks the candidate labelled "Reply", whatever was asked.
fn reply_picker() -> Arc<dyn Decider> {
    picker_doing("click")
}

/// A picker that picks the "Reply" candidate and answers `action` to the action question.
fn picker_doing(action: &'static str) -> Arc<dyn Decider> {
    picker_for("Reply", action)
}

/// A picker that picks the candidate labelled `label` and answers `action`.
fn picker_for(label: &'static str, action: &'static str) -> Arc<dyn Decider> {
    Arc::new(FakeDecider::new(move |req: &SystemOneRequest| {
        pick(label, action, req)
    }))
}

/// [`picker_for`]'s answers to one request.
fn pick(
    label: &str,
    action: &str,
    req: &SystemOneRequest,
) -> Result<SystemOneResponse, DecideError> {
    {
        use wingsuit_decide::Question;
        let mut answers = BTreeMap::new();
        for (id, q) in &req.questions {
            let a = match (id.as_str(), q) {
                ("element", Question::Choice { criteria, .. }) => {
                    let best = criteria
                        .iter()
                        .find(|(_, line)| line.contains(&format!("\"{label}\"")))
                        .map(|(k, _)| k.clone())
                        .unwrap_or_else(|| criteria.keys().next().unwrap().clone());
                    choice_answer(criteria, &best)
                }
                ("action", Question::Choice { criteria, .. }) => choice_answer(criteria, action),
                ("kind", Question::Choice { criteria, .. }) => choice_answer(criteria, "command"),
                (_, Question::Choice { criteria, .. }) => {
                    choice_answer(criteria, &criteria.keys().next().unwrap().clone())
                }
                ("for_me", Question::Noul { .. }) => Answer::Noul { yes: 0.95 },
                (_, Question::Noul { .. }) => Answer::Noul { yes: 0.05 },
                (_, Question::Score { criteria, .. }) => Answer::Score {
                    best: 0,
                    probs: (0..criteria.len())
                        .map(|i| if i == 0 { 0.9 } else { 0.02 })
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
}

fn fake_mail_driver() -> Arc<FakeDriver> {
    let driver = Arc::new(FakeDriver::default());
    driver.add_window(mail_window());
    driver.set_apps(vec!["Mail".into()]);
    driver
}

fn env_in(dir: &Path, address: &str) -> EvalEnv {
    EvalEnv {
        evals_dir: dir.to_path_buf(),
        mail_test_address: address.to_string(),
    }
}

#[test]
fn the_real_commands_data_loads() {
    let rows = commands::load(&evals_dir().join("commands/commands.jsonl")).unwrap();
    assert!(!rows.is_empty());
    assert!(rows.iter().any(|r| r.mode == commands::RowMode::Send));
}

// ------------------------------------------------------------------ tasks

struct TaskRig {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    _home: tempfile::TempDir,
    rt: Runtime,
    sink: Arc<MemorySink>,
}

async fn task_rig() -> TaskRig {
    task_rig_with(fake_mail_driver()).await
}

async fn task_rig_with(driver: Arc<FakeDriver>) -> TaskRig {
    let guard = ENV.lock().await;
    let home = tempfile::tempdir().unwrap();
    // SAFETY: every test that touches the environment holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let sink = Arc::new(MemorySink::new());
    let picker = reply_picker();
    let cfg = Config::default();
    // The agent's model on this Mac: it clicks what the instruction names.
    let llm = Arc::new(LlmRouter::new(
        wingsuit_core::convert::llm_config(&cfg),
        None,
        clicker::Clicker::new("Reply"),
        false,
    ));
    let rt = Runtime::start(
        cfg,
        RunOpts {
            socket: None,
            driver: DriverChoice::Fake(driver),
            deciders: Some((picker.clone(), picker)),
            llm: Some(llm),
            llm_clients: None,
            trace: TraceChoice::Memory(sink.clone()),
            ears: EarsChoice::Off,
            credentials: CredentialChoice::Env(Default::default()),
            headless: false,
            voxtral: Default::default(),
        },
    )
    .await
    .unwrap();
    TaskRig {
        _guard: guard,
        _home: home,
        rt,
        sink,
    }
}

fn task(id: &str, setup: &[&str], check: &str, cleanup: Option<&str>) -> TaskDef {
    TaskDef {
        id: id.into(),
        title: id.into(),
        category: "office".into(),
        instruction: "click reply".into(),
        human_min_steps: 1,
        timeout_s: 10,
        setup: setup.iter().map(|s| s.to_string()).collect(),
        check: check.into(),
        cleanup: cleanup.map(str::to_string),
        requires: Vec::new(),
    }
}

#[tokio::test]
async fn tasks_runner_runs_setup_and_check() {
    let rig = task_rig().await;
    let dir = tempfile::tempdir().unwrap();
    let defs = vec![
        task(
            "a-fails",
            &["true"],
            "false",
            Some("touch \"$WS_EVALS/cleaned-a\""),
        ),
        task("b-passes", &["true", "true"], "true", None),
        task(
            "c-no-setup",
            &["true", "exit 4"],
            "true",
            Some("touch \"$WS_EVALS/cleaned-c\""),
        ),
    ];
    let opts = TasksOpts {
        env: env_in(dir.path(), ""),
        only: None,
    };
    let report = tasks::run(&rig.rt, &rig.sink, &opts, &defs).await;

    let a = &report.results[0];
    assert_eq!(a.id, "a-fails");
    assert!(!a.success && a.skipped.is_none(), "{a:?}");
    assert_eq!(a.steps, 1, "one click: {a:?}");
    assert_eq!(a.over_human, 0);
    assert!(
        dir.path().join("cleaned-a").exists(),
        "cleanup runs after a failed check"
    );

    let b = &report.results[1];
    assert!(b.success, "{b:?}");
    assert_eq!(b.steps, 1);
    assert!(b.time_s >= 0.0 && b.time_s < 10.0);

    let c = &report.results[2];
    assert!(!c.success);
    assert!(c.skipped.as_deref().unwrap().contains("setup"), "{c:?}");
    assert_eq!(c.steps, 0);
    assert!(
        !dir.path().join("cleaned-c").exists(),
        "no cleanup after a failed setup"
    );

    assert_eq!(report.success.n, 2, "skipped tasks are not scored");
    assert_eq!(report.success.correct, 1);
    let names: Vec<_> = rig.sink.spans().into_iter().map(|s| s.name).collect();
    assert!(names.iter().any(|n| n == "task.start") && names.iter().any(|n| n == "task.done"));
    rig.rt.shutdown().await;
}

#[tokio::test]
async fn tasks_needing_a_mail_address_are_skipped_without_one() {
    let rig = task_rig().await;
    let dir = tempfile::tempdir().unwrap();
    let mut t = task("26-mail", &["touch \"$WS_EVALS/setup-ran\""], "true", None);
    t.requires = vec!["mail_test_address".into()];
    t.instruction = "click reply for $MAIL_TEST_ADDRESS".into();
    let opts = TasksOpts {
        env: env_in(dir.path(), ""),
        only: None,
    };
    let report = tasks::run(&rig.rt, &rig.sink, &opts, std::slice::from_ref(&t)).await;
    assert_eq!(
        report.results[0].skipped.as_deref(),
        Some("no evals.mail_test_address")
    );
    assert!(!dir.path().join("setup-ran").exists());
    // `--task` picks one
    let opts = TasksOpts {
        env: env_in(dir.path(), ""),
        only: Some("nope".into()),
    };
    assert!(
        tasks::run(&rig.rt, &rig.sink, &opts, &[t])
            .await
            .results
            .is_empty()
    );
    rig.rt.shutdown().await;
}

#[tokio::test]
async fn tasks_stop_when_the_pilot_never_gets_back_to_idle() {
    // A click that hangs for a minute: the task times out, Esc Esc cannot stop it in time,
    // and the next task must not start while it is still running.
    let driver = fake_mail_driver();
    driver.set_latency_for("click", Duration::from_secs(60));
    let rig = task_rig_with(driver).await;
    let dir = tempfile::tempdir().unwrap();
    let mut slow = task(
        "a-slow",
        &["true"],
        "true",
        Some("touch \"$WS_EVALS/cleaned-a\""),
    );
    slow.timeout_s = 1;
    let next = task("b-next", &["touch \"$WS_EVALS/b-setup\""], "true", None);
    let opts = TasksOpts {
        env: env_in(dir.path(), ""),
        only: None,
    };
    let report = tasks::run(&rig.rt, &rig.sink, &opts, &[slow, next]).await;
    let a = &report.results[0];
    assert!(a.timed_out && !a.success, "{a:?}");
    assert!(dir.path().join("cleaned-a").exists(), "cleanup still runs");
    let b = &report.results[1];
    assert!(
        b.skipped.as_deref().unwrap_or_default().contains("busy"),
        "{b:?}"
    );
    assert!(!dir.path().join("b-setup").exists(), "b never started");
    rig.rt.shutdown().await;
}

#[test]
fn the_real_tasks_load() {
    let defs = tasks::load_dir(&evals_dir().join("tasks")).unwrap();
    assert!(!defs.is_empty());
    assert!(defs.windows(2).all(|w| w[0].id < w[1].id), "sorted by id");
    assert!(
        defs.iter()
            .any(|d| d.requires.iter().any(|r| r == "mail_test_address"))
    );
    assert!(defs.iter().all(|d| !d.check.trim().is_empty()));
}

#[test]
fn env_substitutes_the_mail_address() {
    let dir = tempfile::tempdir().unwrap();
    let env = env_in(dir.path(), "evals@example.com");
    assert_eq!(
        env.substitute("mailto:$MAIL_TEST_ADDRESS?subject=x"),
        "mailto:evals@example.com?subject=x"
    );
    assert_eq!(env.fixtures_dir(), dir.path().join("tasks/fixtures"));
}

#[test]
fn http_decider_refuses_remote_endpoints_in_local_only() {
    let cfg = Config::default();
    assert!(cfg.privacy.local_only, "local-only is the default");
    let err =
        wingsuit_core::eval::http_decider(&cfg, "quick", "http://8.8.8.8:8080/v1/systemone", "m")
            .err()
            .expect("refused");
    assert!(err.to_string().contains("loopback"), "{err:#}");
    assert!(
        wingsuit_core::eval::http_decider(&cfg, "quick", "http://127.0.0.1:8081/v1/systemone", "m")
            .is_ok()
    );
    let mut cloud = Config::default();
    cloud.privacy.local_only = false;
    cloud.privacy.cloud_consent = true;
    assert!(
        wingsuit_core::eval::http_decider(&cloud, "quick", "http://8.8.8.8:8080/v1/systemone", "m")
            .is_ok()
    );
}

/// The live router uses the runtime's own endpoint rule, so a remote quick endpoint is refused
/// in local-only mode with the setting named and the URL left out.
#[test]
fn live_router_follows_the_runtimes_endpoint_rule() {
    let tracer = || Tracer::new("eval-test", Arc::new(MemorySink::new()));
    let mut cfg = Config::default();
    assert!(wingsuit_core::eval::live_router(&cfg, tracer()).is_ok());
    cfg.models.quick_endpoint = "http://[::ffff:8.8.8.8]:8080/v1/systemone".into();
    let err = wingsuit_core::eval::live_router(&cfg, tracer())
        .err()
        .expect("refused");
    let text = format!("{err:#}");
    assert!(text.contains("models.quick_endpoint"), "{text}");
    assert!(!text.contains("8.8.8.8"), "the URL stays out: {text}");
    cfg.privacy.local_only = false;
    cfg.privacy.cloud_consent = true;
    assert!(wingsuit_core::eval::live_router(&cfg, tracer()).is_ok());
}
