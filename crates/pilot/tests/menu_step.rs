//! Simple tasks just work: menu commands as a step's targets, the `menu_name` rule, window
//! buttons that stay out of the way, and no typing without words.
//!
//! The evidence: "open spotify" then "play" failed five times on the user's Mac. Spotify (CEF)
//! shows accessibility only its traffic lights, which reached the picker nameless; Kev picked
//! full screen with action `type`. Its menu bar holds Playback › Play, readable and pressable
//! in the background.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::mpsc;
use wingsuit_decide::{
    Answer, DecideError, FakeDecider, Question, Router, SystemOneRequest, SystemOneResponse,
};
use wingsuit_hands::cua::parse_window_state;
use wingsuit_hands::fake::{DriverCall, FakeDriver};
use wingsuit_hands::{Driver, DriverError};
use wingsuit_pilot::agent::{AgentCtx, AgentInput};
use wingsuit_pilot::commit::Phase;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::step::{Intent, StepOutcome, run_step};
use wingsuit_pilot::ui::{RecordingUi, UiOut};
use wingsuit_proto::messages::{CoreMsg, Mark};
use wingsuit_proto::screen::{
    ActionKind, Element, MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot,
};
use wingsuit_trace::{MemorySink, Span, Tracer, names};

const SPOTIFY: WindowRef = WindowRef {
    pid: 4242,
    window_id: 77,
};

fn row(i: i64, role: &str, subrole: Option<&str>, parent: Option<i64>, frame: [f64; 4]) -> Value {
    let mut r = json!({
        "element_index": i,
        "element_token": format!("s9:{i}"),
        "role": role,
        "depth": if parent.is_some() { 1 } else { 0 },
        "enabled": true,
        "frame": {"x": frame[0], "y": frame[1], "w": frame[2], "h": frame[3]},
    });
    if let Some(p) = parent {
        r["parent_index"] = json!(p);
    }
    if let Some(s) = subrole {
        r["subrole"] = json!(s);
        r["actions"] = json!(["AXPress"]);
    }
    r
}

/// Spotify's window as cua-driver read it on the user's Mac: 13 elements (the window, its
/// three traffic lights with only a subrole, the menu bar and its eight items). The traffic
/// lights are the only actionable ones; the picker saw them as `button ""` ×3.
fn spotify_window() -> WindowSnapshot {
    let win = [100.0, 50.0, 1200.0, 800.0];
    let mut rows = vec![row(0, "AXWindow", Some("AXStandardWindow"), None, win)];
    rows.push(row(
        1,
        "AXButton",
        Some("AXCloseButton"),
        Some(0),
        [108.0, 58.0, 14.0, 14.0],
    ));
    rows.push(row(
        2,
        "AXButton",
        Some("AXFullScreenButton"),
        Some(0),
        [148.0, 58.0, 14.0, 14.0],
    ));
    rows.push(row(
        3,
        "AXButton",
        Some("AXMinimizeButton"),
        Some(0),
        [128.0, 58.0, 14.0, 14.0],
    ));
    // The rest of the 13, as read on the user's Mac: the menu bar and its items, which are
    // no candidates (the menu commands come from `menu_commands`).
    rows[0]["title"] = json!("Spotify Premium");
    let mut bar = row(4, "AXMenuBar", None, None, [0.0, 0.0, 1512.0, 39.0]);
    bar["title"] = json!("_NS:321");
    rows.push(bar);
    let titles = [
        "Apple", "Spotify", "File", "Edit", "View", "Playback", "Window", "Help",
    ];
    for (i, t) in titles.iter().enumerate() {
        let mut item = row(
            5 + i as i64,
            "AXMenuBarItem",
            None,
            Some(4),
            [0.0, 0.0, 40.0, 39.0],
        );
        item["title"] = json!(t);
        rows.push(item);
    }
    let mut snap = parse_window_state(&json!({
        "pid": SPOTIFY.pid,
        "window_id": SPOTIFY.window_id,
        "app_name": "Spotify",
        "window_title": "Spotify Premium",
        "window_bounds": {"x": win[0], "y": win[1], "width": win[2], "height": win[3]},
        "elements": rows,
    }))
    .unwrap();
    snap.info.bundle_id = "com.spotify.client".into();
    assert_eq!(snap.elements.len(), 13);
    snap
}

fn cmd(path: &[&str], enabled: bool) -> MenuCommand {
    MenuCommand {
        path: path.iter().map(|s| s.to_string()).collect(),
        enabled,
        shortcut: None,
    }
}

/// Spotify's menu bar as read on the user's Mac (a part of it).
fn spotify_menus() -> Vec<MenuCommand> {
    vec![
        cmd(&["Spotify", "About Spotify"], true),
        cmd(&["Spotify", "Log Out"], false),
        cmd(&["Spotify", "Quit Spotify"], true),
        cmd(&["Edit", "Undo"], false),
        cmd(&["Edit", "Paste"], true),
        cmd(&["View", "Zoom In"], true),
        cmd(&["Playback", "Play"], true),
        cmd(&["Playback", "Next"], true),
        cmd(&["Playback", "Previous"], true),
        cmd(&["Playback", "Shuffle"], false),
        cmd(&["Playback", "Volume Up"], true),
        cmd(&["Playback", "Volume Down"], true),
        cmd(&["Window", "Close All"], true),
    ]
}

const PLAYBACK_TITLE: Rect = Rect {
    x: 247.0,
    y: 0.0,
    w: 75.0,
    h: 39.0,
};

fn spotify_driver() -> Arc<FakeDriver> {
    let d = Arc::new(FakeDriver::default());
    d.add_window(spotify_window());
    d.set_menus(SPOTIFY.pid, spotify_menus());
    d.set_menu_title_frame(SPOTIFY.pid, "Playback", PLAYBACK_TITLE);
    d
}

// ---------------------------------------------------------------- scripted picker

/// What the fake picker answers: the element whose line holds `label` (or the first), with
/// `action`.
#[derive(Clone)]
struct Script {
    label: Option<String>,
    conf: f32,
    action: &'static str,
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

fn respond(s: &Script, req: &SystemOneRequest) -> Result<SystemOneResponse, DecideError> {
    let mut answers = std::collections::BTreeMap::new();
    for (id, q) in &req.questions {
        let a = match (id.as_str(), q) {
            ("element", Question::Choice { criteria, .. }) => {
                let best = s
                    .label
                    .as_ref()
                    .and_then(|l| {
                        criteria
                            .iter()
                            .find(|(_, line)| line.contains(&format!("\"{l}\"")))
                            .map(|(k, _)| k.clone())
                    })
                    .unwrap_or_else(|| criteria.keys().next().unwrap().clone());
                choice(criteria, &best, s.conf)
            }
            ("action", Question::Choice { criteria, .. }) => choice(criteria, s.action, 0.95),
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
    Ok(SystemOneResponse {
        answers,
        server_ms: None,
    })
}

/// Kev's pick on the user's Mac: the full-screen button, to type into, at 0.27.
fn kev_tonight() -> Script {
    Script {
        label: Some("full screen".into()),
        conf: 0.27,
        action: "type",
    }
}

// ---------------------------------------------------------------- harness

struct H {
    driver: Arc<FakeDriver>,
    decider: Arc<FakeDecider>,
    ui: Arc<RecordingUi>,
    sink: Arc<MemorySink>,
    ctx: Arc<AgentCtx>,
    _tx: mpsc::Sender<AgentInput>,
}

fn harness(driver: Arc<FakeDriver>, s: Script, cfg: PilotConfig) -> H {
    let decider = Arc::new(FakeDecider::new(move |req| respond(&s, req)));
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let router = Arc::new(Router::new(
        decider.clone(),
        decider.clone(),
        tracer.clone(),
    ));
    let ui = Arc::new(RecordingUi::default());
    let (ctx, tx) = AgentCtx::new(
        "A",
        driver.clone() as Arc<dyn Driver>,
        router,
        ui.clone() as Arc<dyn UiOut>,
        tracer,
        Arc::new(cfg),
    );
    H {
        driver,
        decider,
        ui,
        sink,
        ctx: Arc::new(ctx),
        _tx: tx,
    }
}

fn intent(text: &str) -> Intent {
    Intent {
        utterance: 1,
        text: text.into(),
        hint: None,
        dictation: None,
        keys: None,
        phase: Phase::EndOfTurn,
    }
}

fn spotify_info() -> WindowInfo {
    spotify_window().info
}

fn marks(sink: &MemorySink, name: &str) -> Vec<Span> {
    sink.spans()
        .into_iter()
        .filter(|s| s.name == name)
        .collect()
}

fn presses(d: &FakeDriver) -> Vec<Vec<String>> {
    d.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::PressMenu { path, .. } => Some(path),
            _ => None,
        })
        .collect()
}

fn acted(d: &FakeDriver) -> Vec<DriverCall> {
    d.calls()
        .into_iter()
        .filter(|c| {
            matches!(
                c,
                DriverCall::Click { .. }
                    | DriverCall::ClickPoint { .. }
                    | DriverCall::TypeText { .. }
                    | DriverCall::PressKeys { .. }
                    | DriverCall::PressMenu { .. }
            )
        })
        .collect()
}

fn path(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| s.to_string()).collect()
}

// ---------------------------------------------------------------- the evidence

#[tokio::test(start_paused = true)]
async fn play_over_spotifys_window_presses_playback_play_and_never_types() {
    let h = harness(spotify_driver(), kev_tonight(), PilotConfig::default());
    let out = run_step(&h.ctx, &spotify_info(), &intent("play")).await;
    assert_eq!(
        out,
        StepOutcome::Done {
            action: ActionKind::Click,
            label: "Playback › Play".into(),
            n: match out {
                StepOutcome::Done { n, .. } => n,
                _ => 0,
            },
            changed: false,
        }
    );
    assert_eq!(
        acted(&h.driver),
        vec![DriverCall::PressMenu {
            session: h.ctx.session.clone(),
            win: SPOTIFY,
            path: path(&["Playback", "Play"]),
        }]
    );
    // No model call: the rule named it.
    assert!(h.decider.requests().is_empty());
    let rule = marks(&h.sink, names::DECIDE_RULE);
    assert_eq!(rule.len(), 1);
    assert_eq!(rule[0].attrs["rule"], "menu_name");
    assert_eq!(rule[0].attrs["path"], json!(["Playback", "Play"]));
}

#[tokio::test(start_paused = true)]
async fn the_rule_takes_teammate_words() {
    for (said, want) in [
        ("please play", &["Playback", "Play"][..]),
        ("next song", &["Playback", "Next"]),
        ("skip this song", &["Playback", "Next"]),
        ("zoom in", &["View", "Zoom In"]),
    ] {
        let h = harness(spotify_driver(), kev_tonight(), PilotConfig::default());
        run_step(&h.ctx, &spotify_info(), &intent(said)).await;
        assert_eq!(presses(&h.driver), vec![path(want)], "{said}");
        assert!(h.decider.requests().is_empty(), "{said}");
    }
}

// ---------------------------------------------------------------- verified or not

#[tokio::test(start_paused = true)]
async fn a_menu_that_changes_after_the_press_counts_as_verified() {
    let d = spotify_driver();
    d.on_menu_press(&["Playback", "Play"], |menus, _| {
        for m in menus.iter_mut().filter(|m| m.path == ["Playback", "Play"]) {
            m.path[1] = "Pause".into();
        }
    });
    let h = harness(d, kev_tonight(), PilotConfig::default());
    let out = run_step(&h.ctx, &spotify_info(), &intent("play")).await;
    assert!(
        matches!(out, StepOutcome::Done { changed: true, .. }),
        "{out:?}"
    );
    let verify = marks(&h.sink, names::VERIFY);
    assert_eq!(verify.last().unwrap().attrs["passed"], json!(true));
    // And "pause it" now takes Pause.
    run_step(&h.ctx, &spotify_info(), &intent("pause it")).await;
    assert_eq!(
        presses(&h.driver),
        vec![path(&["Playback", "Play"]), path(&["Playback", "Pause"])]
    );
}

#[tokio::test(start_paused = true)]
async fn a_changed_window_counts_as_verified_and_nothing_seen_is_done_unverified() {
    let d = spotify_driver();
    d.on_menu_press(&["Playback", "Next"], |_, win| {
        if let Some(win) = win {
            win.info.title = "Next song".into();
        }
    });
    let h = harness(d, kev_tonight(), PilotConfig::default());
    let out = run_step(&h.ctx, &spotify_info(), &intent("next")).await;
    assert!(
        matches!(out, StepOutcome::Done { changed: true, .. }),
        "{out:?}"
    );
    assert_eq!(
        marks(&h.sink, names::VERIFY).last().unwrap().attrs["passed"],
        json!(true)
    );
    // Volume Up shows nothing: done, unverified, never pressed twice.
    let out = run_step(&h.ctx, &spotify_info(), &intent("volume up")).await;
    assert!(
        matches!(&out, StepOutcome::Done { changed: false, label, .. } if label == "Playback › Volume Up"),
        "{out:?}"
    );
    assert_eq!(
        marks(&h.sink, names::VERIFY).last().unwrap().attrs["passed"],
        Value::Null
    );
    assert_eq!(presses(&h.driver).len(), 2);
}

// ---------------------------------------------------------------- shown like any step

#[tokio::test(start_paused = true)]
async fn the_ghost_cursor_goes_to_the_menu_title_and_says_the_path() {
    let h = harness(spotify_driver(), kev_tonight(), PilotConfig::default());
    run_step(&h.ctx, &spotify_info(), &intent("play")).await;
    let cursor =
        h.ui.msgs()
            .into_iter()
            .find_map(|m| match m {
                CoreMsg::OverlayDraw {
                    mark: Mark::GhostCursor { x, y, label, .. },
                    ..
                } => Some((x, y, label)),
                _ => None,
            })
            .expect("a ghost cursor");
    assert_eq!((cursor.0, cursor.1), PLAYBACK_TITLE.center());
    assert!(cursor.2.contains("Playback › Play"), "{}", cursor.2);
}

#[tokio::test(start_paused = true)]
async fn a_risky_menu_command_counts_down_first() {
    let h = harness(spotify_driver(), kev_tonight(), PilotConfig::default());
    let out = run_step(&h.ctx, &spotify_info(), &intent("quit spotify")).await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    let sent = h.ui.msgs();
    let confirm = sent.iter().position(|m| {
        matches!(
            m,
            CoreMsg::OverlayDraw {
                mark: Mark::Confirm { .. },
                ..
            }
        )
    });
    assert!(confirm.is_some(), "Quit counts down");
    assert_eq!(presses(&h.driver), vec![path(&["Spotify", "Quit Spotify"])]);
    assert!(!marks(&h.sink, names::CONFIRM_START).is_empty());
}

// ---------------------------------------------------------------- the models see menus

#[tokio::test(start_paused = true)]
async fn with_no_rule_the_models_see_menu_commands_and_may_pick_one() {
    let h = harness(
        spotify_driver(),
        Script {
            label: Some("Playback › Previous".into()),
            conf: 0.95,
            action: "click",
        },
        PilotConfig::default(),
    );
    let out = run_step(
        &h.ctx,
        &spotify_info(),
        // Volume words are a rule now (`menu_rule.rs`); "previous" inside a longer sentence is not.
        &intent("play the previous one again"),
    )
    .await;
    assert!(matches!(out, StepOutcome::Done { .. }), "{out:?}");
    let req = h.decider.requests();
    let options: Vec<String> = req
        .iter()
        .flat_map(|r| r.questions.values())
        .filter_map(|q| match q {
            Question::Choice { criteria, .. } => {
                Some(criteria.iter().map(|(_, l)| l.clone()).collect::<Vec<_>>())
            }
            _ => None,
        })
        .flatten()
        .collect();
    assert!(
        options
            .iter()
            .any(|o| o.ends_with("menu \"Playback › Previous\"")),
        "{options:?}"
    );
    // Never a disabled item, never a traffic light it did not name.
    assert!(
        !options.iter().any(|o| o.contains("Shuffle")),
        "{options:?}"
    );
    assert!(
        !options
            .iter()
            .any(|o| o.contains("window\"") || o.contains("full screen"))
    );
    assert_eq!(presses(&h.driver), vec![path(&["Playback", "Previous"])]);
}

// ---------------------------------------------------------------- window buttons

#[tokio::test(start_paused = true)]
async fn closing_a_window_is_never_guessed() {
    let d = Arc::new(FakeDriver::default());
    d.add_window(spotify_window());
    let h = harness(
        d,
        Script {
            label: Some("close window".into()),
            conf: 0.3,
            action: "click",
        },
        // No shell to ask: a question ends the step at once.
        PilotConfig {
            headless: true,
            ..PilotConfig::default()
        },
    );
    let out = run_step(&h.ctx, &spotify_info(), &intent("close the window")).await;
    // Unsure and risky: it asks (or counts down), never clicks on a guess.
    let clicked_close = h
        .driver
        .calls()
        .iter()
        .any(|c| matches!(c, DriverCall::Click { target, .. } if target.token == "s9:1"));
    let confirmed = h.ui.msgs().iter().any(|m| {
        matches!(
            m,
            CoreMsg::OverlayDraw {
                mark: Mark::Confirm { .. },
                ..
            }
        )
    });
    assert!(!clicked_close || confirmed, "{out:?}");
}

// ---------------------------------------------------------------- no typing without words

fn notes() -> WindowSnapshot {
    let el = |idx: u32, role: &str, label: &str, x: f64| Element {
        selected: false,
        idx,
        token: format!("n:{idx}"),
        role: role.into(),
        label: label.into(),
        value: None,
        frame: Rect {
            x,
            y: 100.0,
            w: 80.0,
            h: 24.0,
        },
        enabled: true,
        focused: false,
        path: format!("AXWindow/{role}"),
        secure: false,
    };
    WindowSnapshot {
        info: WindowInfo {
            win: WindowRef {
                pid: 5,
                window_id: 6,
            },
            app_name: "Notes".into(),
            bundle_id: "com.apple.Notes".into(),
            title: "Notes".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            on_screen: true,
            focused: false,
        },
        elements: (0..30)
            .map(|i| {
                el(
                    i,
                    "AXButton",
                    &format!("Tag {i}"),
                    10.0 + f64::from(i) * 2.0,
                )
            })
            .chain([el(30, "AXButton", "Share", 400.0)])
            .collect(),
        t_ns: 1,
    }
}

#[tokio::test(start_paused = true)]
async fn type_with_no_words_is_a_click() {
    let d = Arc::new(FakeDriver::default());
    d.add_window(notes());
    let h = harness(
        d,
        Script {
            label: Some("Share".into()),
            conf: 0.95,
            action: "type",
        },
        PilotConfig::default(),
    );
    let out = run_step(&h.ctx, &notes().info, &intent("share")).await;
    assert!(
        matches!(&out, StepOutcome::Done { action: ActionKind::Click, label, .. } if label == "Share"),
        "{out:?}"
    );
    assert!(
        !h.driver
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::TypeText { .. }))
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_menu_read_leaves_the_step_to_the_window() {
    let d = spotify_driver();
    d.fail_on(
        "menu_commands",
        DriverError::Permission("accessibility".into()),
    );
    let h = harness(
        d,
        Script {
            label: Some("full screen".into()),
            conf: 0.95,
            action: "click",
        },
        PilotConfig::default(),
    );
    let out = run_step(&h.ctx, &spotify_info(), &intent("go full screen")).await;
    assert!(presses(&h.driver).is_empty());
    assert!(!matches!(out, StepOutcome::Failed(_)), "{out:?}");
}
