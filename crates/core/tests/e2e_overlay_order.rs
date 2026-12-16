//! M3, live: every action is visible before it lands.
//!
//! Ten commands from `evals/commands/commands.jsonl`, five in TextEdit and five in Notes, run
//! one at a time through the running Wingsuit.app, each set up and restored by its own row
//! (`evals/commands/state.sh`: the evals' fixture `~/WingsuitTests/letter.rtf` and their own
//! `Wingsuit Tests` Notes folder, nothing of the user's). Then, from `traces.db`, every
//! `driver.action` must follow an `overlay.shown` of its own agent.
//!
//! `#[ignore]`: it drives the real desktop. Run it with `make e2e`.

mod e2e_support;

mod e2e_overlay_order {
    use std::process::Command;
    use std::time::Duration;

    use wingsuit_core::e2e;
    use wingsuit_core::eval::EvalEnv;
    use wingsuit_core::eval::commands::{self, CommandRow};
    use wingsuit_proto::clock::now_ns;
    use wingsuit_proto::messages::TaskOverrides;

    use super::e2e_support::{self as live, Cleanup};

    /// Rows that act without opening a sheet or a share menu.
    const ROWS: [&str; 10] = [
        "textedit-001",
        "textedit-003",
        "textedit-004",
        "textedit-005",
        "textedit-006",
        "notes-001",
        "notes-002",
        "notes-003",
        "notes-004",
        "notes-006",
    ];
    const ROW_LIMIT: Duration = Duration::from_secs(60);

    fn app_name(bundle: &str) -> &str {
        match bundle {
            "com.apple.TextEdit" => "TextEdit",
            "com.apple.Notes" => "Notes",
            other => panic!("row app {other} is not TextEdit or Notes"),
        }
    }

    /// The row's setup, as the eval runner does it: `before`, `open` in the background, `shell`.
    fn set_up(row: &CommandRow, env: &EvalEnv) -> Result<(), String> {
        if let Some(before) = &row.setup.before {
            live::sh(before, env)?;
        }
        if let Some(open) = &row.setup.open {
            let tests = live::tests_dir();
            let path = match open.strip_prefix("~/WingsuitTests/") {
                Some(rest) => tests.join(rest),
                None => return Err(format!("{open} is not under ~/WingsuitTests/")),
            };
            let status = Command::new("open")
                .args(["-g", "-b", &row.app])
                .arg(&path)
                .status()
                .map_err(|e| format!("open: {e}"))?;
            if !status.success() {
                return Err(format!("open -g -b {} {} failed", row.app, path.display()));
            }
        }
        if let Some(shell) = &row.setup.shell {
            live::sh(shell, env)?;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "drives TextEdit and Notes on the live desktop: run with make e2e"]
    async fn every_action_visible_first() {
        live::require_app().await;
        let env = live::eval_env(&live::user_config().evals.mail_test_address);
        let all = commands::load(&env.evals_dir.join("commands/commands.jsonl"))
            .expect("loading the commands");
        let rows: Vec<&CommandRow> = ROWS
            .iter()
            .map(|id| {
                all.iter()
                    .find(|r| r.id == *id)
                    .unwrap_or_else(|| panic!("row {id} is not in commands.jsonl"))
            })
            .collect();
        // The TextEdit rows open the evals' own fixture; put a fresh copy in place.
        let tests = live::tests_dir();
        std::fs::copy(
            env.fixtures_dir().join("letter.rtf"),
            tests.join("letter.rtf"),
        )
        .expect("copying the letter.rtf fixture to ~/WingsuitTests/");

        live::textedit_clear().expect("TextEdit");
        let relay = live::relay().await;
        let mut failures = Vec::new();
        let t0 = now_ns();
        for row in rows {
            if let Err(e) = set_up(row, &env) {
                failures.push(format!("{}: setup failed, row not run: {e}", row.id));
                continue;
            }
            let mut restore = Cleanup::new();
            if let Some(script) = row.restore.as_ref().and_then(|r| r.shell.clone()) {
                let env = env.clone();
                restore.push(&format!("restore {}", row.id), move || {
                    live::sh(&script, &env).map(|_| ())
                });
            }
            let text = format!("{} in {}", row.utterance, app_name(&row.app));
            let ticket = relay
                .submit(&text, TaskOverrides::default())
                .await
                .expect("submitting a command");
            let report = relay.wait_task(&ticket, ROW_LIMIT).await;
            if !report.finished {
                relay.cancel_task(&ticket.id).await;
                let _ = relay.wait_task(&ticket, Duration::from_secs(10)).await;
            }
            eprintln!(
                "{:<14} {:<45} finished={} outcomes={:?}",
                row.id, text, report.finished, report.outcomes
            );
            restore.run();
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        drop(relay);
        let t1 = now_ns();
        // The app's trace writer commits in the background.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let spans = live::spans_between(t0, t1);

        match e2e::visible_first(&spans) {
            Ok(0) => failures.push("no driver.action was traced, so nothing was checked".into()),
            Ok(n) => eprintln!("{n} actions, each shown first"),
            Err(unseen) => failures.extend(unseen),
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
