//! The application and its document metadata are fake. Only the local
//! image codec runs, operating on private bytes in a temporary directory.
use super::*;
use std::fs;
use wingsuit_pilot::files::MacFiles;

const SOURCE: WindowRef = WindowRef {
    pid: 122,
    window_id: 513,
};
const PNG: &[u8] = include_bytes!("../../../../evals/tasks/fixtures/swatch.png");
const REQUEST: &str = "The press kit requires JPEGs. In Preview, export accent.png as cover.jpg beside the original in my Studio folder. Keep the dimensions and leave the PNG alone.";

fn show(p: &P, name: &str, path: &Path) {
    p.fake.add_window(WindowSnapshot {
        info: info(SOURCE, "Preview", "com.apple.Preview", name, false),
        elements: vec![],
        t_ns: 1,
    });
    p.fake
        .set_document_url(SOURCE, url::Url::from_file_path(path).unwrap().as_str());
}

fn setup(cfg: PilotConfig) -> (tempfile::TempDir, P, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("Studio");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("accent.png"), PNG).unwrap();
    let p = with_files(
        Arc::new(FakeOpener::default()),
        cfg,
        None,
        Arc::new(MacFiles::at(home.path().to_path_buf())),
        None,
    );
    show(&p, "accent.png", &dir.join("accent.png"));
    (home, p, dir)
}

#[tokio::test]
async fn saved_png_becomes_a_new_jpeg_then_round_trips_without_changing_the_original() {
    let (_root, p, dir) = setup(PilotConfig::default());
    type_task(&p, "export", REQUEST, None).await;
    idle(&p).await;
    let reply = task_outcomes(&p, "export");
    assert!(
        matches!(&reply[..], [(_, StepOutcome::Answered {text})] if text.contains("Studio/cover.jpg") && text.contains("locally")),
        "{reply:?}"
    );
    assert!(
        bars(&p.ui).iter().any(|b| b.text.contains("cover.jpg")
            && b.text.contains("local")
            && b.button.is_some())
    );
    assert_eq!(fs::read(dir.join("accent.png")).unwrap(), PNG);
    let jpg = fs::read(dir.join("cover.jpg")).unwrap();
    assert!(jpg.starts_with(&[0xff, 0xd8]) && jpg.ends_with(&[0xff, 0xd9]));
    assert!(p.pilot.agents().holder(SOURCE).is_none());
    show(&p, "cover.jpg", &dir.join("cover.jpg"));
    type_in(&p, "Convert cover.jpg to proof.png next to the original.").await;
    idle(&p).await;
    assert!(dir.join("proof.png").exists(), "{:?}", outcomes(&p));
    assert_eq!(fs::read(dir.join("cover.jpg")).unwrap(), jpg);
    let png = fs::read(dir.join("proof.png")).unwrap();
    assert_eq!(&png[..24], &PNG[..24]);
    assert!(p.decider.requests().is_empty());
    // Each request's handoff turn looks at the window in front once.
    assert!(snapshots_of(&p.fake, MAIL) <= 2);
    assert_eq!(captures(&p.fake), 0);
    assert_eq!(confirms(&p.ui), 0);
    assert!(!format!("{:?}", p.sink.spans()).contains("accent.png"));
}

#[tokio::test]
async fn a_closed_preview_row_is_ignored_only_if_ax_proves_it_is_gone() {
    for case in ["closed", "hidden", "edited", "different pid", "unverified"] {
        let (_home, p, dir) = setup(PilotConfig::default());
        let mut old = p.fake.snapshot_of(SOURCE).unwrap();
        old.info.win.window_id -= 1;
        old.info.on_screen = false;
        match case {
            "hidden" | "edited" => {
                if case == "edited" {
                    old.info.title.push_str(" — Edited");
                }
                p.fake.add_window(old);
            }
            "different pid" => {
                old.info.win.pid += 1;
                p.fake.add_window_server_row(old.info);
            }
            "unverified" => {
                old.info.win.window_id = 0;
                p.fake.add_window_server_row(old.info);
            }
            _ => p.fake.add_window_server_row(old.info),
        }
        type_task(&p, "export", REQUEST, None).await;
        idle(&p).await;
        let reply = task_outcomes(&p, "export");
        assert_eq!(
            dir.join("cover.jpg").exists(),
            case == "closed",
            "{case} {reply:?}"
        );
        assert_eq!(PNG, fs::read(dir.join("accent.png")).unwrap());
        assert!(snapshots_of(&p.fake, MAIL) <= 1);
    }
}

#[tokio::test]
async fn a_missing_source_collision_or_unsupported_conversion_never_writes() {
    use std::os::unix::fs::symlink;
    for bad in [
        "other folder",
        "no document",
        "ambiguous",
        "symlink",
        "hardlink",
        "malformed",
        "wrong format",
        "transparent",
        "existing",
        "destination symlink",
        "destination alias",
        "dry run",
        "blocked",
        "budget",
        "edited",
    ] {
        let mut cfg = PilotConfig::default();
        if bad == "dry run" {
            cfg.dry_run = true;
        }
        if bad == "blocked" {
            cfg.blackout.push("com.apple.Preview".into());
        }
        if bad == "budget" {
            cfg.drive.max_actions = 0;
        }
        let (root, p, dir) = setup(cfg);
        let src = dir.join("accent.png");
        let target = dir.join("cover.jpg");
        let other = root.path().join("other.png");
        fs::write(&other, PNG).unwrap();
        match bad {
            "existing" => fs::write(&target, "mine").unwrap(),
            "destination symlink" => symlink(&other, &target).unwrap(),
            "destination alias" => fs::hard_link(&other, &target).unwrap(),
            "other folder" => show(&p, "accent.png", &root.path().join("Elsewhere/accent.png")),
            "no document" => p.fake.set_document_url(SOURCE, ""),
            "edited" => show(&p, "accent.png — Edited", &src),
            "ambiguous" => {
                let mut second = p.fake.snapshot_of(SOURCE).unwrap();
                second.info.win.window_id += 1;
                p.fake.add_window(second);
            }
            "symlink" | "hardlink" => {
                fs::remove_file(&src).unwrap();
                if bad == "symlink" {
                    symlink(&other, &src).unwrap()
                } else {
                    fs::hard_link(&other, &src).unwrap()
                }
            }
            "malformed" => fs::write(&src, b"no image").unwrap(),
            "wrong format" => fs::write(&src, b"GIF89a").unwrap(),
            "transparent" => {
                let mut encoder = png::Encoder::new(fs::File::create(&src).unwrap(), 1, 1);
                encoder.set_color(png::ColorType::Rgba);
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(&[1, 2, 3, 0])
                    .unwrap();
            }
            _ => (),
        }
        let before = fs::read(&src).unwrap();
        let existing = fs::read(&target).ok();
        type_task(&p, "export", REQUEST, None).await;
        idle(&p).await;
        let reply = task_outcomes(&p, "export");
        assert!(
            !matches!(
                &reply[..],
                [(_, StepOutcome::Done { .. } | StepOutcome::Answered { .. })]
            ),
            "{bad} {reply:?}"
        );
        assert_eq!(before, fs::read(&src).unwrap());
        assert_eq!(existing, fs::read(&target).ok(), "{bad}");
        assert_eq!(PNG, fs::read(&other).unwrap());
        assert!(p.decider.requests().is_empty());
        assert!(snapshots_of(&p.fake, MAIL) <= 1);
    }
}

#[tokio::test]
async fn a_named_role_fixture_exports_to_the_requested_folder_with_a_receipt() {
    let request = include_str!("../../../../evals/teammate/r09-palette-export.toml")
        .lines()
        .find_map(|l| l.strip_prefix("instruction = "))
        .unwrap();
    let request = serde_json::from_str::<String>(request).unwrap();
    let (home, p, _) = setup(PilotConfig::default());
    let dir = home.path().join("WingsuitTests");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("palette.png"), PNG).unwrap();
    show(&p, "palette.png", &dir.join("palette.png"));
    type_task(&p, "export", &request, None).await;
    idle(&p).await;
    let reply = task_outcomes(&p, "export");
    assert!(
        matches!(&reply[..], [(_, StepOutcome::Answered {text})] if text.contains("WingsuitTests/palette.jpg") && text.contains("locally")),
        "{reply:?}"
    );
    assert!(
        fs::read(dir.join("palette.jpg"))
            .unwrap()
            .starts_with(&[0xff, 0xd8])
    );
    assert_eq!(fs::read(dir.join("palette.png")).unwrap(), PNG);
}

#[tokio::test]
async fn a_stop_or_change_during_the_export_preview_cannot_publish() {
    for race in [
        "stop",
        "disconnect",
        "source",
        "same bytes",
        "destination",
        "url",
        "hidden peer",
        "folder",
    ] {
        let (root, p, dir) = setup(PilotConfig::default());
        let src = dir.join("accent.png");
        let dst = dir.join("cover.jpg");
        type_in(&p, REQUEST).await;
        until(|| {
            bars(&p.ui).iter().any(|b| b.text.contains("cover.jpg")) || !outcomes(&p).is_empty()
        })
        .await;
        assert!(
            bars(&p.ui).iter().any(|b| b.text.contains("cover.jpg")),
            "{race}: {:?}",
            outcomes(&p)
        );
        assert!(!dst.exists());
        match race {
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
            "disconnect" => send(&p, PilotEvent::Shell { attached: false }).await,
            "source" => fs::write(&src, b"changed").unwrap(),
            "same bytes" => {
                fs::rename(&src, dir.join("old.png")).unwrap();
                fs::write(&src, PNG).unwrap();
            }
            "destination" => fs::write(&dst, b"another app").unwrap(),
            "url" => p.fake.set_document_url(SOURCE, "file:///other/accent.png"),
            "hidden peer" => {
                let mut other = p.fake.snapshot_of(SOURCE).unwrap();
                other.info.win.window_id += 1;
                other.info.on_screen = false;
                p.fake.add_window(other);
            }
            "folder" => {
                fs::rename(&dir, root.path().join("Before")).unwrap();
                fs::create_dir(&dir).unwrap();
                fs::write(&src, PNG).unwrap();
            }
            _ => unreachable!(),
        }
        idle(&p).await;
        assert_eq!(
            fs::read(&dst).ok(),
            (race == "destination").then(|| b"another app".to_vec()),
            "{race}"
        );
        assert!(!root.path().join("Before/cover.jpg").exists());
        assert!(p.pilot.agents().holder(SOURCE).is_none());
    }
}
