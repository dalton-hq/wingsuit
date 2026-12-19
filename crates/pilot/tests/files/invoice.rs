//! A Finder title alone is never permission to read a directory.
use super::*;
use std::fs;
use wingsuit_pilot::files::MacFiles;

const QUESTION: &str =
    "somewhere in the invoices folder there’s the Meridian one… what’s the damage?";
const TARGET: &str = "Balance due: €74.25\nInvoice\nVendor: Meridian\n";
const OTHER: &str = "Invoice\nFrom: Meridian Books\nTotal due: $912.31\n";

fn finder() -> WindowSnapshot {
    WindowSnapshot {
        info: info(
            WindowRef {
                pid: 71,
                window_id: 832,
            },
            "Finder",
            "com.apple.finder",
            "Invoices",
            false,
        ),
        elements: vec![],
        t_ns: 1,
    }
}

fn harness(cfg: PilotConfig) -> (P, Arc<FakeOpener>, Arc<FakeLlm>, tempfile::TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    std::fs::set_permissions(
        home.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let path = home.path().join("Company Records").join("Invoices");
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("north.txt"), TARGET).unwrap();
    fs::write(path.join("south.txt"), OTHER).unwrap();
    let opener = Arc::new(FakeOpener::default());
    let model = Arc::new(FakeLlm::new(vec![end_turn(FILES_TURN)]));
    let p = with_files(
        opener.clone(),
        cfg,
        Some(llm_router(model.clone(), model.clone(), true)),
        Arc::new(MacFiles::at(home.path().to_path_buf())),
        None,
    );
    p.fake.add_window(finder());
    (p, opener, model, home, path)
}

/// Nothing was opened, clicked or captured, and nothing private reached a trace. A model may
/// have read the request: the task loop's one turn, which handed it to the invoice tool.
fn local_only(p: &P, opener: &FakeOpener, model: &FakeLlm) {
    assert!(
        !p.fake
            .calls()
            .iter()
            .any(|c| matches!(c, DriverCall::OpenApp { .. } | DriverCall::Click { .. })),
        "the desktop was touched: {:?}",
        p.fake.calls()
    );
    assert_eq!(captures(&p.fake), 0);
    assert!(model.requests().len() <= 1, "at most the handoff turn");
    assert!(opener.files().is_empty() && opener.shown.lock().unwrap().is_empty());
    let trace = format!("{:?}", p.sink.spans()).to_ascii_lowercase();
    for private in [
        "meridian",
        "north.txt",
        "company records",
        "74.25",
        "912.31",
    ] {
        assert!(!trace.contains(private), "sensitive trace: {trace}");
    }
}

#[tokio::test]
async fn existing_invoice_files_without_a_verified_window_url_stay_private() {
    let (p, opener, model, _home, _path) = harness(PilotConfig::default());
    type_in(&p, QUESTION).await;
    idle(&p).await;
    local_only(&p, &opener, &model);
    assert!(matches!(
        &outcomes(&p)[..],
        [StepOutcome::Waiting(_) | StepOutcome::Question(_)]
    ));
}

fn url(path: &Path) -> String {
    url::Url::from_directory_path(path).unwrap().to_string()
}

fn cfg() -> PilotConfig {
    PilotConfig {
        countdown_ms: 100,
        ..Default::default()
    }
}

#[tokio::test]
async fn the_exact_visible_folder_is_read_only_after_review_without_a_model() {
    for (request, tagged) in [
        (QUESTION, false),
        (
            "what is the amount due for Meridian in my invoices folder?",
            true,
        ),
        ("in my invoices folder how much do I owe Meridian?", false),
    ] {
        let (p, opener, model, _home, path) = harness(cfg());
        p.fake
            .set_finder_documents(finder().info.win, vec![Some(url(&path)); 3]);
        if tagged {
            type_task(&p, "caller", request, None).await;
        } else {
            say(&p, 1, request).await;
        }
        idle(&p).await;
        local_only(&p, &opener, &model);
        let out = outcomes(&p);
        assert!(
            matches!(&out[..],[StepOutcome::Answered{text}] if text.contains("€74.25") && !text.contains("Meridian")),
            "{request}: {out:?}"
        );
        assert_eq!(marks_named(&p.sink, names::OVERLAY_SHOWN).len(), 1);
        assert_eq!(marks_named(&p.sink, names::CONFIRM_START).len(), 1);
        assert_eq!(
            marks_named(&p.sink, names::DRIVER_ACTION)[0].attrs,
            serde_json::json!({"action":"read_local","ok":true})
        );
        assert_eq!(
            marks_named(&p.sink, names::VERIFY)[0].attrs,
            serde_json::json!({"changed":false,"passed":true})
        );
        let bars = bars(&p.ui);
        assert!(bars.iter().any(|b| b.kind == wingsuit_proto::messages::BarKind::Confirm && b.button.is_some()));
        assert_eq!(bars.iter().any(|b| b.text.contains("74.25")), !tagged);
        if tagged {
            assert!(
                bars.iter()
                    .all(|b| !b.text.to_ascii_lowercase().contains("meridian"))
            );
            assert!(
                !status(&p)
                    .you_said
                    .to_ascii_lowercase()
                    .contains("meridian")
            );
        }
        assert_eq!(fs::read_to_string(path.join("north.txt")).unwrap(), TARGET);
        assert_eq!(fs::read_dir(path).unwrap().count(), 2);
    }
}

#[tokio::test]
async fn an_ambiguous_changed_or_unsafe_directory_or_invoice_never_yields_an_amount() {
    for case in [
        "changed",
        "after",
        "duplicate",
        "spoof",
        "offscreen",
        "unknown",
        "outside",
        "hidden",
        "symlink",
        "hardlink",
        "many",
        "oversize",
        "conflict",
        "bad currency",
        "partial",
        "extra",
        "traversal",
        "headless",
        "private",
        "dry",
    ] {
        let mut config = cfg();
        config.dry_run = case == "dry";
        config.headless = case == "headless";
        if case == "private" {
            config.blackout.push("com.apple.finder".into());
        }
        let (p, opener, model, home, path) = harness(config);
        let mut urls = vec![Some(url(&path)); 3];
        let mut win = finder();
        let mut request = QUESTION.to_string();
        match case {
            "changed" => urls[1] = Some(url(&home.path().join("Other/Invoices"))),
            "after" => urls[2] = None,
            "duplicate" => {
                win.info.win.window_id += 1;
                p.fake.add_window(win);
            }
            "spoof" => {
                win.info.bundle_id = "example.finder".into();
                p.fake.add_window(win);
            }
            "offscreen" => p.fake.set_on_screen("Finder", false),
            "unknown" => urls[0] = Some("file://server/some/Invoices/".into()),
            "outside" => urls[0] = Some(url(&home.path().join("../Invoices"))),
            "hidden" => urls[0] = Some(url(&home.path().join(".hidden/Invoices"))),
            "symlink" => {
                std::os::unix::fs::symlink(path.join("south.txt"), path.join("link.txt")).unwrap()
            }
            "hardlink" => {
                fs::hard_link(path.join("north.txt"), home.path().join("copy.txt")).unwrap()
            }
            "many" => {
                for n in 0..40 {
                    fs::write(path.join(format!("record{n}.txt")), OTHER).unwrap();
                }
            }
            "oversize" => fs::write(
                path.join("north.txt"),
                format!("{TARGET}{}", "a".repeat(70_000)),
            )
            .unwrap(),
            "conflict" => fs::write(path.join("south.txt"), TARGET).unwrap(),
            "bad currency" => {
                fs::write(path.join("north.txt"), TARGET.replace("74.25", "7,4.25")).unwrap()
            }
            "partial" => request = QUESTION.replace("Meridian", "Merid"),
            "extra" => request.push_str(" Then pay it."),
            "traversal" => request = QUESTION.replace("invoices", "../../Invoices"),
            _ => {}
        }
        p.fake.set_finder_documents(finder().info.win, urls);
        type_in(&p, &request).await;
        idle(&p).await;
        local_only(&p, &opener, &model);
        let out = outcomes(&p);
        if case == "duplicate" {
            // Two windows of one folder: no tool takes the request, which goes the usual road,
            // and no amount comes of it.
            assert!(
                !out.iter()
                    .any(|o| matches!(o, StepOutcome::Answered { .. })),
                "{case} {out:?}"
            );
            continue;
        }
        assert!(
            matches!(
                &out[..],
                [StepOutcome::Waiting(_) | StepOutcome::Blocked(_) | StepOutcome::Question(_)]
            ),
            "{case} {out:?}"
        );
    }
}

#[tokio::test]
async fn losing_a_queued_review_stops_the_read_without_disconnecting() {
    use super::new_document::{Delivery, ReviewQueue};
    let (_, opener, model, home, path) = harness(cfg());
    let p = with_file_ui(
        opener.clone(),
        cfg(),
        None,
        Arc::new(MacFiles::at(home.path().to_path_buf())),
        None,
        |ui| {
            Arc::new(ReviewQueue {
                ui,
                epoch: Arc::new(Mutex::new(Some(1))),
                delivery: Delivery::Dropped,
            })
        },
    );
    p.fake.add_window(finder());
    p.fake
        .set_finder_documents(finder().info.win, vec![Some(url(&path)); 3]);
    type_in(&p, QUESTION).await;
    idle(&p).await;
    local_only(&p, &opener, &model);
    assert!(marks_named(&p.sink, names::DRIVER_ACTION).is_empty());
    assert!(matches!(outcomes(&p).as_slice(), [StepOutcome::Blocked(_)]));
}

#[tokio::test]
async fn losing_the_shell_during_review_stops_the_read() {
    let (p, opener, model, _home, path) = harness(PilotConfig::default());
    p.fake
        .set_finder_documents(finder().info.win, vec![Some(url(&path)); 3]);
    type_in(&p, QUESTION).await;
    until(|| {
        bars(&p.ui)
            .iter()
            .any(|b| b.kind == wingsuit_proto::messages::BarKind::Confirm)
            || !outcomes(&p).is_empty()
    })
    .await;
    send(&p, PilotEvent::Shell { attached: false }).await;
    idle(&p).await;
    local_only(&p, &opener, &model);
    assert!(marks_named(&p.sink, names::DRIVER_ACTION).is_empty());
    assert!(marks_named(&p.sink, names::VERIFY).is_empty());
    assert!(matches!(
        &outcomes(&p)[..],
        [StepOutcome::Blocked(_) | StepOutcome::Cancelled]
    ));
}

#[tokio::test(start_paused = true)]
async fn display_only_can_reuse_one_exact_folder_and_reject_a_mismatched_url() {
    for case in ["reuse", "wrong", "changed", "new wrong", "background"] {
        let opener = Arc::new(FakeOpener::default());
        let p = with_files(
            opener.clone(),
            cfg(),
            None,
            Arc::new(FakeFiles(vec!["Invoices/"])),
            None,
        );
        let mut win = finder();
        win.info.focused = case != "background";
        let good = Some(url(&Path::new(HOME).join("Invoices")));
        let bad = Some(url(&Path::new(HOME).join("Elsewhere/Invoices")));
        let mut urls = vec![good; 3];
        match case {
            "wrong" | "new wrong" => urls[0] = bad,
            "changed" => urls[1] = bad,
            _ => {}
        }
        p.fake.set_finder_documents(win.info.win, urls);
        if case == "new wrong" {
            *opener.on_file.lock().unwrap() = Some((p.fake.clone(), win));
        } else {
            p.fake.add_window(win);
        }
        type_in(
            &p,
            if case == "background" {
                "show my Invoices folder in the background"
            } else {
                "show my Invoices folder"
            },
        )
        .await;
        idle(&p).await;
        let out = outcomes(&p);
        assert_eq!(
            matches!(&out[..], [StepOutcome::Done { .. }]),
            matches!(case, "reuse" | "background"),
            "{case}: {out:?}"
        );
        assert_eq!(opener.files().len(), usize::from(case == "new wrong"));
        if case == "background" || case == "wrong" || case == "changed" {
            assert!(opener.shown.lock().unwrap().is_empty());
        }
        untouched(&p);
    }
}

#[tokio::test]
async fn replacement_during_review_and_directory_symlinks_do_not_transfer_authority() {
    for race in ["rename", "symlink", "touched", "stop"] {
        let (p, opener, model, home, path) = harness(cfg());
        let old = home.path().join("Old");
        if race == "symlink" {
            fs::rename(&path, &old).unwrap();
            std::os::unix::fs::symlink(&old, &path).unwrap();
        }
        p.fake
            .set_finder_documents(finder().info.win, vec![Some(url(&path)); 3]);
        type_in(&p, QUESTION).await;
        until(|| {
            bars(&p.ui)
                .iter()
                .any(|b| b.kind == wingsuit_proto::messages::BarKind::Confirm)
                || !outcomes(&p).is_empty()
        })
        .await;
        match race {
            "rename" => {
                fs::rename(&path, &old).unwrap();
                fs::create_dir(&path).unwrap();
                fs::write(path.join("new.txt"), TARGET).unwrap();
            }
            "touched" => {
                send(
                    &p,
                    PilotEvent::Activity {
                        win: finder().info.win,
                        kind: wingsuit_proto::messages::ActivityKind::MouseDown,
                        x: 5.,
                        y: 5.,
                        t_ns: now_ns(),
                    },
                )
                .await
            }
            "stop" => {
                send(
                    &p,
                    PilotEvent::Stop {
                        agent: None,
                        t_ns: now_ns(),
                    },
                )
                .await
            }
            _ => {}
        }
        idle(&p).await;
        assert!(
            outcomes(&p)
                .iter()
                .all(|o| !matches!(o, StepOutcome::Answered { .. })),
            "{race}"
        );
        local_only(&p, &opener, &model);
    }
}

#[tokio::test(start_paused = true)]
async fn only_an_explicit_visible_open_reveals_the_verified_window() {
    let opener = Arc::new(FakeOpener::default());
    let p = with_files(
        opener.clone(),
        cfg(),
        None,
        Arc::new(FakeFiles(vec!["Invoices/"])),
        None,
    );
    let mut win = finder();
    let expected = win.info.win;
    p.fake.add_window(win.clone());
    win.info.focused = true;
    *opener.replace_on_show.lock().unwrap() = Some((p.fake.clone(), win));
    p.fake.set_finder_documents(
        expected,
        vec![Some(url(&Path::new(HOME).join("Invoices"))); 3],
    );
    type_in(&p, "show my Invoices folder").await;
    idle(&p).await;
    assert!(matches!(&outcomes(&p)[..], [StepOutcome::Done { .. }]));
    assert_eq!(*opener.shown.lock().unwrap(), [expected]);
    assert!(opener.files().is_empty());
    untouched(&p);
}

#[tokio::test]
async fn an_unresolved_overheard_invoice_question_does_not_reach_the_address_gate() {
    let (p, opener, model, _home, _path) = harness(PilotConfig {
        listen_mode: wingsuit_pilot::config::ListenMode::Always,
        ..cfg()
    });
    say(
        &p,
        1,
        "What's the amount for the password in the invoices folder?",
    )
    .await;
    idle(&p).await;
    local_only(&p, &opener, &model);
    assert!(outcomes(&p).is_empty(), "{:?}", outcomes(&p));
}

fn visible(path: &Path, name: &str) -> wingsuit_hands::driver::FinderFile {
    wingsuit_hands::driver::FinderFile {
        filename: name.into(),
        url: url::Url::from_file_path(path.join(name))
            .unwrap()
            .to_string(),
    }
}

#[tokio::test]
async fn a_verified_list_grants_only_the_exact_file_urls_on_display() {
    for case in [
        "visible",
        "wrong name",
        "mixed",
        "same twice",
        "empty",
        "missing",
        "changed",
        "after",
        "bad url",
        "large",
        "changed directory proof",
    ] {
        let (p, opener, model, home, path) = harness(cfg());
        // These siblings intentionally make directory-wide reads ambiguous.
        fs::write(path.join("not-visible.txt"), TARGET).unwrap();
        fs::write(path.join("unseen.bin"), b"private").unwrap();
        let records = vec![visible(&path, "north.txt"), visible(&path, "south.txt")];
        let mut observations = vec![records; 3];
        match case {
            "wrong name" => observations[0][0].filename = "south.txt".into(),
            "mixed" => observations[0][1] = visible(&home.path().join("Invoices"), "south.txt"),
            "same twice" => observations[0][1] = visible(&path, "north.txt"),
            "empty" => observations[0].clear(),
            "missing" => observations[0][1] = visible(&path, "gone.txt"),
            "changed" => {
                observations[1].pop();
            }
            "after" => observations[2].reverse(),
            "bad url" => observations[0][0].url = "file://server/share/Invoices/north.txt".into(),
            "large" => observations[0] = vec![visible(&path, "north.txt"); 13],
            "changed directory proof" => p
                .fake
                .set_finder_documents(finder().info.win, vec![None, Some(url(&path))]),
            _ => {}
        }
        p.fake
            .set_finder_visible_files(finder().info.win, observations);
        type_task(&p, "caller", QUESTION, None).await;
        idle(&p).await;
        local_only(&p, &opener, &model);
        let out = outcomes(&p);
        let reads = matches!(case, "visible" | "after");
        assert_eq!(
            marks_named(&p.sink, names::DRIVER_ACTION).len(),
            usize::from(reads)
        );
        let checks = marks_named(&p.sink, names::VERIFY);
        assert_eq!(checks.len(), usize::from(reads));
        if reads {
            assert_eq!(
                checks[0].attrs,
                serde_json::json!({"changed":false,"passed":case=="visible"})
            );
        }
        if case == "visible" {
            assert!(
                matches!(&out[..],[StepOutcome::Answered{text}] if text.contains("€74.25") && text.contains("visible")),
                "{case}: {out:?}"
            );
            assert!(
                bars(&p.ui)
                    .iter()
                    .any(|b| b.kind == wingsuit_proto::messages::BarKind::Confirm
                        && b.text.contains("2 visible"))
            );
            assert!(bars(&p.ui).iter().all(|b| !b.text.contains("74.25")));
        } else {
            assert!(
                matches!(&out[..], [StepOutcome::Waiting(_)]),
                "{case}: {out:?}"
            );
        }
    }
}

#[tokio::test]
async fn editing_a_visible_file_in_place_during_review_invalidates_the_answer() {
    let (p, opener, model, _home, path) = harness(cfg());
    p.fake.set_finder_visible_files(
        finder().info.win,
        vec![vec![visible(&path, "north.txt"), visible(&path, "south.txt")]; 3],
    );
    type_in(&p, QUESTION).await;
    until(|| {
        bars(&p.ui)
            .iter()
            .any(|b| b.kind == wingsuit_proto::messages::BarKind::Confirm)
            || !outcomes(&p).is_empty()
    })
    .await;
    assert!(
        bars(&p.ui).iter().any(|b| b.text.contains("2 visible")),
        "{:?} {:?}",
        bars(&p.ui),
        outcomes(&p)
    );
    fs::write(path.join("north.txt"), TARGET.replace("74.25", "35.19")).unwrap();
    idle(&p).await;
    local_only(&p, &opener, &model);
    assert!(matches!(&outcomes(&p)[..], [StepOutcome::Waiting(_)]));
}
