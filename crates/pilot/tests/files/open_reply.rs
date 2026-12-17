use super::*;

/// No default search roots. Every listing has to be justified by a reply.
struct OneOff;
#[async_trait]
impl Files for OneOff {
    fn home(&self) -> PathBuf {
        HOME.into()
    }

    async fn list(&self, dir: &Path) -> Vec<Entry> {
        FakeFiles(vec![
            "Work/",
            "Work/deck.pdf",
            "Work/project.txt",
            "Studio Files/",
            "Studio Files/deck.pdf",
            "NorthRecords/",
            "NorthRecords/deck.pdf",
            "Mail/",
            "Mail/deck.pdf",
            "Elsewhere/",
            "Elsewhere/de-ck.pdf",
            "SharedRoom/",
            "SharedRoom/deck.pdf",
            "SharedRoom/de_ck.pdf",
        ])
        .list(dir)
        .await
    }
}

const OPEN: &str = "Open deck.pdf in Preview";

fn setup() -> (P, Arc<FakeOpener>, Arc<FakeLlm>) {
    setup_with(&[])
}

/// [`setup`] with a model that replies `turns` in order.
fn setup_with(turns: &[&str]) -> (P, Arc<FakeOpener>, Arc<FakeLlm>) {
    let opener = Arc::new(FakeOpener::default());
    let model = Arc::new(FakeLlm::new(turns.iter().map(|t| end_turn(t)).collect()));
    let p = with_files(
        opener.clone(),
        PilotConfig::default(),
        Some(llm_router(model.clone(), model.clone(), true)),
        Arc::new(OneOff),
        None,
    );
    (p, opener, model)
}

/// A retired file question leaves nothing behind. A late "Work" opens no
/// file. If it reaches the agent as words of its own, it carries nothing of
/// the earlier request.
fn retired(opener: &FakeOpener, model: &FakeLlm) -> bool {
    opener.files().is_empty()
        && model
            .requests()
            .iter()
            .all(|(_, req)| !format!("{:?}", req.messages).contains("deck"))
}

async fn ask(p: &P, request: &str) {
    send(
        p,
        PilotEvent::UserTask {
            text: request.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    idle(p).await;
}

#[tokio::test(start_paused = true)]
async fn a_visible_folder_answer_opens_one_literal_file_in_the_original_viewer() {
    for (answer, dir) in [
        ("Work", "Work"),
        ("my Work folder", "Work"),
        ("the Studio Files folder", "Studio Files"),
    ] {
        let (p, opener, model) = setup();
        ask(&p, OPEN).await;
        assert!(
            matches!(&outcomes(&p)[..], [StepOutcome::Question(note)] if note.contains("Reply") && note.contains("folder")),
            "{:?}",
            outcomes(&p)
        );
        assert!(opener.files().is_empty());
        ask(&p, answer).await;
        assert_eq!(
            opener.files(),
            [(
                Path::new(HOME).join(dir).join("deck.pdf"),
                Some("Preview".into())
            )],
            "{answer} {:?}",
            outcomes(&p)
        );
        assert_eq!(outcomes(&p), [opened("deck.pdf in Preview")]);
        assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
        ask(&p, "Open project.txt").await;
        assert!(matches!(&outcomes(&p)[..], [StepOutcome::Question(_)]));
        assert_eq!(opener.files().len(), 1, "folder permission leaked");
        assert!(model.requests().is_empty());
        untouched(&p);
    }
}

#[tokio::test(start_paused = true)]
async fn dismissal_stop_session_and_later_requests_retire_file_questions() {
    for change in [
        "dismiss",
        "stop",
        "expiry",
        "shell",
        "new request",
        "earlier",
        "config",
        "cli",
    ] {
        let (p, opener, model) = setup();
        let before = now_ns();
        ask(&p, OPEN).await;
        match change {
            "dismiss" => send(&p, PilotEvent::UserDismiss).await,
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
            "expiry" => tokio::time::advance(Duration::from_secs(31)).await,
            "shell" => {
                send(&p, PilotEvent::Shell { attached: false }).await;
                send(&p, PilotEvent::Shell { attached: true }).await;
            }
            "config" => send(&p, PilotEvent::Config(Arc::new(PilotConfig::default()))).await,
            "new request" => ask(&p, "2+3").await,
            "cli" => {
                type_task(&p, "job", "2+3", None).await;
                idle(&p).await;
            }
            "earlier" => (),
            _ => unreachable!(),
        }
        send(
            &p,
            PilotEvent::UserTask {
                text: "Work".into(),
                t_ns: if change == "earlier" {
                    before
                } else {
                    now_ns()
                },
            },
        )
        .await;
        idle(&p).await;
        assert!(retired(&opener, &model), "{change}");
        assert!(typed(&p.fake).is_empty(), "{change}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_folder_reply_cannot_choose_a_suffix_lookalike_or_unrelated_app() {
    for answer in [
        "Records",
        "SharedRoom",
        "Elsewhere",
        "Mail",
        "my password folder",
    ] {
        let (p, opener, model) = setup();
        ask(&p, OPEN).await;
        ask(&p, answer).await;
        assert!(
            opener.files().is_empty() && model.requests().is_empty(),
            "{answer}"
        );
        assert!(typed(&p.fake).is_empty());
        untouched(&p);
        ask(&p, "Work").await;
        assert!(opener.files().is_empty(), "retried after a bad reply");
    }
}

#[tokio::test(start_paused = true)]
async fn legacy_cli_background_and_follow_ups_do_not_arm_panel_replies() {
    for source in ["legacy", "cli", "background", "follow-up"] {
        let (p, opener, model) = setup();
        match source {
            "legacy" => type_in(&p, OPEN).await,
            "cli" => type_task(&p, "example", OPEN, None).await,
            "background" => ask(&p, "Open deck.pdf in Preview in the background").await,
            "follow-up" => ask(&p, "Open deck.pdf in Preview and scroll down").await,
            _ => unreachable!(),
        }
        idle(&p).await;
        ask(&p, "Work").await;
        assert!(retired(&opener, &model), "{source}");
    }
}

/// A new command replaces the file question. In the Ask panel the agent does
/// it, and nothing of the earlier request goes with it.
#[tokio::test(start_paused = true)]
async fn an_explicit_command_replaces_the_file_question() {
    let (p, opener, model) = setup_with(&[
        r#"{"note":"Replying","actions":[{"do":"click","n":1}],"done":false}"#,
        r#"{"note":"Done","actions":[],"done":true}"#,
    ]);
    ask(&p, OPEN).await;
    ask(&p, "click reply").await;
    assert_eq!(clicks(&p.fake), ["m:2"], "{:?}", outcomes(&p));
    assert!(format!("{:?}", model.requests()[0].1.messages).contains("click reply"));
    ask(&p, "Work").await;
    assert!(retired(&opener, &model));
}
