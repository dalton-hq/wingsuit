//! End-to-end local copies using real temporary files and fake AX windows.
use super::*;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
};
use wingsuit_pilot::files::MacFiles;

const BRIEF: WindowRef = WindowRef {
    pid: 111,
    window_id: 11,
};
const FOLDER: WindowRef = WindowRef {
    pid: 112,
    window_id: 12,
};
const CREATED: WindowRef = WindowRef {
    pid: 112,
    window_id: 13,
};
const REQUEST: &str = "Read catalog.txt in TextEdit. In my Projects folder create a new folder named Showcase alongside Samples and copy the selected files into it. Show Showcase in Finder.";
const BODY: &str = "Use the latest selection.\nApproved: one.txt.";
const PICK: &str = r#"{"copy":[1],"omit":[2],"evidence":[2]}"#;
const OTHER: &str = r#"{"copy":[2],"omit":[1],"evidence":[1]}"#;
const DATA: &str = "Original document payload";

struct Setup {
    _home: tempfile::TempDir,
    parent: PathBuf,
    p: P,
    opener: Arc<FakeOpener>,
    model: Arc<FakeLlm>,
}

fn brief(body: &str) -> WindowSnapshot {
    let mut area = el(1, "AXTextArea", "Document", r(10., 40.));
    area.value = Some(body.to_owned());
    WindowSnapshot {
        info: info(
            BRIEF,
            "TextEdit",
            "com.apple.TextEdit",
            "catalog.txt",
            false,
        ),
        elements: vec![area],
        t_ns: 9,
    }
}

fn folder(win: WindowRef, name: &str) -> WindowSnapshot {
    WindowSnapshot {
        info: info(win, "Finder", "com.apple.finder", name, win == CREATED),
        elements: vec![],
        t_ns: 12,
    }
}

fn urls(path: &Path) -> Vec<Option<String>> {
    vec![Some(url::Url::from_directory_path(path).unwrap().to_string()); 5]
}

fn setup(audit: &str) -> Setup {
    setup_with(audit, r#"{"copy":[],"omit":[],"evidence":[]}"#)
}

fn setup_with(audit: &str, recheck: &str) -> Setup {
    let home = tempfile::tempdir().unwrap();
    fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let parent = home.path().join("Projects");
    let source = parent.join("Samples");
    fs::create_dir_all(&source).unwrap();
    fs::write(parent.join("catalog.txt"), BODY).unwrap();
    fs::write(source.join("one.txt"), DATA).unwrap();
    fs::write(source.join("two.txt"), "unselected payload").unwrap();
    let opener = Arc::new(FakeOpener::default());
    let model = Arc::new(FakeLlm::new(vec![
        end_turn(FILES_TURN),
        end_turn(PICK),
        end_turn(audit),
        end_turn(recheck),
    ]));
    let p = with_files(
        opener.clone(),
        PilotConfig {
            countdown_ms: 120,
            ..Default::default()
        },
        Some(llm_router(model.clone(), model.clone(), true)),
        Arc::new(MacFiles::at(home.path().to_owned())),
        None,
    );
    p.fake.add_window(brief(BODY));
    p.fake.set_document_url(
        BRIEF,
        url::Url::from_file_path(parent.join("catalog.txt"))
            .unwrap()
            .as_str(),
    );
    p.fake.add_window(folder(FOLDER, "Samples"));
    p.fake.set_finder_documents(FOLDER, urls(&source));
    *opener.on_file.lock().unwrap() = Some((p.fake.clone(), folder(CREATED, "Showcase")));
    p.fake
        .set_finder_documents(CREATED, urls(&parent.join("Showcase")));
    Setup {
        _home: home,
        parent,
        p,
        opener,
        model,
    }
}

#[tokio::test]
async fn a_reviewed_subset_is_a_real_copy_and_both_window_bindings_are_released() {
    let s = setup(PICK);
    type_in(&s.p, REQUEST).await;
    idle(&s.p).await;
    let dest = s.parent.join("Showcase");
    let reply = outcomes(&s.p);
    assert!(
        matches!(&reply[..], [StepOutcome::Answered{text}] if text.contains("Showcase")),
        "{reply:?}"
    );
    assert_eq!(
        s.opener.files(),
        vec![(dest.clone(), Some("Finder".into()))]
    );
    assert_eq!(*s.opener.modes.lock().unwrap(), [OpenMode::Visible]);
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(dest.join("one.txt")).unwrap(), DATA);
    assert_ne!(
        fs::metadata(dest.join("one.txt")).unwrap().ino(),
        fs::metadata(s.parent.join("Samples/one.txt"))
            .unwrap()
            .ino()
    );
    // The task loop's turn that handed the request over, then the tool's two reads.
    assert_eq!(s.model.requests().len(), 3);
    let data = format!("{:?}", &s.model.requests()[1..]);
    assert!(data.contains("one.txt") && data.contains("two.txt"));
    assert!(!data.contains("payload") && !data.contains(s.parent.to_str().unwrap()));
    assert!(!format!("{:?}", s.p.sink.spans()).contains("one.txt"));
    for win in [BRIEF, FOLDER] {
        assert!(s.p.pilot.agents().holder(win).is_none());
    }
    assert_eq!(snapshots_of(&s.p.fake, MAIL), 0);
    assert_eq!(captures(&s.p.fake), 0);
}

#[tokio::test]
async fn an_unresolved_disagreement_or_incomplete_inventory_never_authorizes_a_copy() {
    for audit in [
        OTHER,
        r#"{"copy":[1],"omit":[],"evidence":[2]}"#,
        r#"{"copy":[1],"omit":[2],"evidence":[9]}"#,
    ] {
        let s = setup(audit);
        type_in(&s.p, REQUEST).await;
        idle(&s.p).await;
        assert_eq!(s.model.requests().len(), 4);
        assert!(matches!(&outcomes(&s.p)[..], [StepOutcome::Question(_)]));
        assert!(s.opener.files().is_empty());
        assert!(!s.parent.join("Showcase").exists());
    }
}

#[tokio::test]
async fn an_independent_read_must_reproduce_a_whole_existing_partition() {
    let s = setup_with(OTHER, PICK);
    type_in(&s.p, REQUEST).await;
    idle(&s.p).await;
    // The handoff turn first, then the tool's pick, audit and independent re-read.
    let requests = s.model.requests()[1..].to_vec();
    assert_eq!(requests.len(), 3);
    let (_, last) = &requests[2];
    assert_eq!(
        format!("{:?}", last.messages),
        format!("{:?}", requests[0].1.messages)
    );
    assert_ne!(last.system, requests[0].1.system);
    assert_eq!(
        fs::read_to_string(s.parent.join("Showcase/one.txt")).unwrap(),
        DATA
    );
    assert!(!s.parent.join("Showcase/two.txt").exists());

    let s = setup_with(OTHER, r#"{"copy":[1,2],"omit":[],"evidence":[2]}"#);
    type_in(&s.p, REQUEST).await;
    idle(&s.p).await;
    assert!(matches!(&outcomes(&s.p)[..], [StepOutcome::Question(_)]));
    assert!(!s.parent.join("Showcase").exists());
}

#[tokio::test]
async fn review_expires_if_either_window_changes_or_the_user_cancels() {
    for change in ["brief", "folder", "stop"] {
        let s = setup(PICK);
        type_in(&s.p, REQUEST).await;
        until(|| {
            bars(&s.p.ui)
                .iter()
                .any(|b| b.kind == wingsuit_proto::messages::BarKind::Confirm)
                || !outcomes(&s.p).is_empty()
        })
        .await;
        assert!(outcomes(&s.p).is_empty(), "{:?}", outcomes(&s.p));
        assert!(!s.parent.join("Showcase").exists());
        match change {
            "brief" => s.p.fake.add_window(brief("Correction: two.txt only.")),
            "folder" => {
                s.p.fake
                    .set_finder_documents(FOLDER, urls(&s.parent.join("Other/Samples")))
            }
            _ => {
                send(
                    &s.p,
                    PilotEvent::Stop {
                        agent: None,
                        t_ns: now_ns(),
                    },
                )
                .await
            }
        }
        idle(&s.p).await;
        assert!(!s.parent.join("Showcase").exists(), "{change}");
        assert!(s.opener.files().is_empty(), "{change}");
        assert!(
            outcomes(&s.p)
                .iter()
                .all(|o| !matches!(o, StepOutcome::Answered { .. }))
        );
    }
}

#[tokio::test]
async fn same_title_elsewhere_does_not_prove_a_successful_reveal() {
    let s = setup(PICK);
    s.p.fake
        .set_finder_documents(CREATED, urls(&s.parent.join("Other/Showcase")));
    type_in(&s.p, REQUEST).await;
    idle(&s.p).await;
    let reply = outcomes(&s.p);
    assert!(
        matches!(&reply[..],[StepOutcome::Failed(msg)] if msg.contains("Copied") && msg.contains("Finder")),
        "{reply:?}"
    );
    assert_eq!(
        fs::read_to_string(s.parent.join("Showcase/one.txt")).unwrap(),
        DATA
    );
}
