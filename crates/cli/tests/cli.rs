//! Task 32: the `wingsuit` command line.
//!
//! Parsing is checked in process; `config` runs the real binary with `WINGSUIT_HOME` in a
//! tempdir. Nothing here starts the core, a sidecar or the driver.

use std::path::Path;
use std::process::{Command, Output};

use clap::Parser;
use wingsuit::{Cli, Cmd, ConfigCmd, ModelsCmd, TracesCmd};

fn parse(args: &[&str]) -> Cli {
    let mut argv = vec!["wingsuit"];
    argv.extend_from_slice(args);
    Cli::try_parse_from(argv).unwrap_or_else(|e| panic!("{args:?}: {e}"))
}

#[test]
fn cli_parses_every_subcommand() {
    match parse(&[
        "run",
        "--socket",
        "/tmp/x.sock",
        "--audio",
        "a.wav",
        "--transcript",
        "t.jsonl",
        "--realtime",
    ])
    .cmd
    {
        Cmd::Run(r) => {
            assert_eq!(r.socket.as_deref(), Some(Path::new("/tmp/x.sock")));
            assert!(!r.headless);
            assert_eq!(r.audio.as_deref(), Some(Path::new("a.wav")));
            assert_eq!(r.transcript.as_deref(), Some(Path::new("t.jsonl")));
            assert!(r.realtime);
        }
        other => panic!("{other:?}"),
    }
    match parse(&["run", "--headless"]).cmd {
        Cmd::Run(r) => assert!(r.headless && r.socket.is_none() && !r.realtime),
        other => panic!("{other:?}"),
    }
    match parse(&[
        "do",
        "click reply",
        "--dry-run",
        "--json",
        "--timeout-s",
        "30",
    ])
    .cmd
    {
        Cmd::Do(d) => {
            assert_eq!(d.text, "click reply");
            assert!(d.dry_run && d.json);
            assert_eq!(d.timeout_s, 30);
        }
        other => panic!("{other:?}"),
    }
    match parse(&["do", "open notes"]).cmd {
        Cmd::Do(d) => assert!(!d.show && !d.dry_run && !d.json && d.timeout_s == 120),
        other => panic!("{other:?}"),
    }
    match parse(&["doctor", "--json"]).cmd {
        Cmd::Doctor(d) => assert!(d.json),
        other => panic!("{other:?}"),
    }
    for (arg, want) in [
        ("up", ModelsCmd::Up),
        ("down", ModelsCmd::Down),
        ("status", ModelsCmd::Status),
        ("fetch", ModelsCmd::Fetch),
        ("install", ModelsCmd::Install { dry_run: false }),
    ] {
        match parse(&["models", arg]).cmd {
            Cmd::Models { cmd } => assert_eq!(cmd, want),
            other => panic!("{other:?}"),
        }
    }
    assert!(matches!(
        parse(&["models", "install", "--dry-run"]).cmd,
        Cmd::Models {
            cmd: ModelsCmd::Install { dry_run: true }
        }
    ));
    match parse(&["config", "path"]).cmd {
        Cmd::Config { cmd } => assert_eq!(cmd, ConfigCmd::Path),
        other => panic!("{other:?}"),
    }
    match parse(&["config", "get", "safety.countdown_ms"]).cmd {
        Cmd::Config { cmd } => assert_eq!(
            cmd,
            ConfigCmd::Get {
                key: "safety.countdown_ms".into()
            }
        ),
        other => panic!("{other:?}"),
    }
    match parse(&["config", "set", "general.listen_mode", "tap"]).cmd {
        Cmd::Config { cmd } => assert_eq!(
            cmd,
            ConfigCmd::Set {
                key: "general.listen_mode".into(),
                value: "tap".into()
            }
        ),
        other => panic!("{other:?}"),
    }
    match parse(&["traces", "runs"]).cmd {
        Cmd::Traces { cmd } => assert_eq!(cmd, TracesCmd::Runs),
        other => panic!("{other:?}"),
    }
    match parse(&[
        "traces", "report", "--run", "r1", "--json", "--html", "out.html",
    ])
    .cmd
    {
        Cmd::Traces {
            cmd: TracesCmd::Report { run, json, html },
        } => {
            assert_eq!(run.as_deref(), Some("r1"));
            assert!(json);
            assert_eq!(html.as_deref(), Some(Path::new("out.html")));
        }
        other => panic!("{other:?}"),
    }

    // Wrong shapes are refused.
    for bad in [
        &["do"][..],
        &["models", "sideways"],
        &["config", "set", "only.key"],
        &["run", "--headless", "--socket", "/tmp/x"],
        &["nope"],
    ] {
        let mut argv = vec!["wingsuit"];
        argv.extend_from_slice(bad);
        assert!(
            Cli::try_parse_from(argv).is_err(),
            "{bad:?} should not parse"
        );
    }
}

fn wingsuit(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wingsuit"))
        .args(args)
        .env("WINGSUIT_HOME", home)
        .env_remove("ANTHROPIC_API_KEY")
        .output()
        .expect("run wingsuit")
}

fn stdout(o: &Output) -> String {
    assert!(
        o.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status,
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

#[test]
fn core_disables_onnx_telemetry_even_if_the_launcher_enabled_it() {
    // Read the child's environment through a stub helper. No downloads or
    // process-wide changes to the test runner's environment.
    let home = tempfile::tempdir().unwrap();
    let scripts = home.path().join("scripts");
    std::fs::create_dir(&scripts).unwrap();
    std::fs::write(
        scripts.join("fetch-models.sh"),
        r#"test "$ORT_DISABLE_TELEMETRY" = 1"#,
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_wingsuit"))
        .args(["models", "fetch"])
        .env("WINGSUIT_HOME", home.path())
        .env("WINGSUIT_REPO", home.path())
        .env("ORT_DISABLE_TELEMETRY", "0")
        .output()
        .unwrap();
    stdout(&result);
}

#[test]
fn local_model_setup_uses_the_app_in_downloads_and_the_script_in_source_builds() {
    for extra in [None, Some("--dry-run")] {
        let home = tempfile::tempdir().unwrap();
        let scripts = home.path().join("scripts");
        std::fs::create_dir(&scripts).unwrap();
        std::fs::write(
            scripts.join("install-local.sh"),
            r#"printf '%s' "$*" > "$WINGSUIT_HOME/called""#,
        )
        .unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_wingsuit"))
            .args(["models", "install"])
            .args(extra)
            .env("WINGSUIT_HOME", home.path())
            .env("WINGSUIT_REPO", home.path())
            .output()
            .unwrap();
        let output = stdout(&result);
        let called = home.path().join("called");
        if option_env!("WINGSUIT_PACKAGED") == Some("1") {
            assert!(!called.exists(), "download ran the installer");
            assert!(
                output.contains("Settings") && output.contains("Models"),
                "{output}"
            );
            assert_eq!(output.contains("dry run"), extra.is_some());
        } else {
            assert_eq!(
                std::fs::read_to_string(called).unwrap(),
                extra.unwrap_or("")
            );
        }
    }
}

#[test]
fn config_set_get_roundtrip() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();

    assert_eq!(
        stdout(&wingsuit(h, &["config", "path"])),
        h.join("config.toml").display().to_string()
    );
    assert_eq!(
        stdout(&wingsuit(h, &["config", "get", "safety.countdown_ms"])),
        "3000"
    );

    stdout(&wingsuit(
        h,
        &["config", "set", "safety.countdown_ms", "5000"],
    ));
    assert_eq!(
        stdout(&wingsuit(h, &["config", "get", "safety.countdown_ms"])),
        "5000"
    );
    // Strings need no JSON quotes, and come back bare.
    stdout(&wingsuit(
        h,
        &["config", "set", "general.listen_mode", "tap"],
    ));
    assert_eq!(
        stdout(&wingsuit(h, &["config", "get", "general.listen_mode"])),
        "tap"
    );
    // A string that looks like a number is still a string where one is expected.
    stdout(&wingsuit(
        h,
        &["config", "set", "evals.mail_test_address", "123"],
    ));
    assert_eq!(
        stdout(&wingsuit(h, &["config", "get", "evals.mail_test_address"])),
        "123"
    );
    assert!(h.join("config.toml").is_file());

    // Bad keys and values fail, say why, and change nothing.
    let bad = wingsuit(h, &["config", "set", "safety.countdown_ms", "1234"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("countdown_ms"));
    let unknown = wingsuit(h, &["config", "get", "nope.nothing"]);
    assert!(!unknown.status.success());
    assert_eq!(
        stdout(&wingsuit(h, &["config", "get", "safety.countdown_ms"])),
        "5000"
    );
}

#[test]
fn saved_notes_can_be_read_and_deleted() {
    use wingsuit_pilot::notes::Evidence;
    use wingsuit_pilot::skills::SkillStore;

    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let store = SkillStore::open(&h.join("skills.db")).unwrap();
    for text in ["The first way works.", "The second way works."] {
        let evidence = Evidence {
            key: Evidence::digest(text),
            worked: Some(true),
        };
        store.save_note("com.example.app ", evidence, text).unwrap();
    }
    let first = store.notes().unwrap()[0].id.to_string();

    let listed = stdout(&wingsuit(h, &["memory", "list"]));
    assert_eq!(listed.lines().count(), 2, "{listed}");
    assert!(listed.contains("com.example.app\tThe first way works."));

    stdout(&wingsuit(h, &["memory", "forget", &first]));
    assert!(!wingsuit(h, &["memory", "forget", &first]).status.success());
    assert_eq!(store.notes().unwrap().len(), 1);
    assert_eq!(stdout(&wingsuit(h, &["memory", "forget"])), "1 deleted");
    assert!(store.notes().unwrap().is_empty());
}

/// Task 39: `wingsuit mcp` takes no arguments (it serves on stdin and stdout).
#[test]
fn mcp_subcommand_parses() {
    assert!(matches!(parse(&["mcp"]).cmd, Cmd::Mcp));
    assert!(Cli::try_parse_from(["wingsuit", "mcp", "--extra"]).is_err());
}

#[test]
fn show_is_a_task_option() {
    let Cmd::Do(d) = parse(&["do", "--show", "--json", "open example.com"]).cmd else {
        panic!()
    };
    assert!(d.show && d.json && !d.dry_run);
}

/// The test binary submits a tracked task, even for a visible open.
#[tokio::test]
async fn show_travels_from_the_binary_to_the_agent_socket() {
    use std::time::Duration;
    use wingsuit_core::{convert, link::Inbound, server};
    use wingsuit_pilot::step::StepOutcome;
    use wingsuit_proto::messages::{AgentMsg, AgentUpdate, TaskState};

    let home = tempfile::Builder::new()
        .prefix("wscli-")
        .tempdir_in("/tmp")
        .unwrap();
    let (link, mut inbound, server) = server::serve(&home.path().join("core.sock")).await.unwrap();
    let path = home.path().to_owned();
    let cli = tokio::task::spawn_blocking(move || {
        wingsuit(
            &path,
            &["do", "--show", "--timeout-s", "3", "open example.com"],
        )
    });
    let submitted = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Inbound::Agent {
                client,
                msg:
                    AgentMsg::TaskSubmit {
                        task,
                        text,
                        overrides,
                        ..
                    },
            } = inbound
                .recv()
                .await
                .expect("server ended before submission")
            {
                break (client, task, text, overrides);
            }
        }
    })
    .await
    .unwrap();
    let (client, task, text, overrides) = submitted;
    assert!(overrides.show);
    assert_eq!(overrides.dry_run, Some(false));
    assert_eq!(text, "open example.com");
    let reply = StepOutcome::Answered {
        text: "recorded".into(),
    };
    assert!(link.send_agent(
        client,
        AgentUpdate::TaskUpdate {
            task,
            state: TaskState::Done,
            outcomes: convert::outcome_lines(&[(text, reply)]),
            agents: vec![]
        }
    ));
    assert!(stdout(&cli.await.unwrap()).contains("recorded"));
    drop(inbound);
    server.await.unwrap();
}
