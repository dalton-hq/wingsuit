use super::*;

const CALC: &str = "Our shipment needs padding. Use size.txt and cartons.txt to work out how many unopened cartons are needed. Save one line in a new file called result.txt in my tests folder using the format N cartons, M g extra. Keep the originals unchanged.";
fn task(replies: &[&str]) -> (tempfile::TempDir, P, Arc<FakeOpener>, Arc<FakeLlm>) {
    with_inputs(
        replies,
        &[
            ("size.txt", "We need 1.82 kg."),
            ("cartons.txt", "A carton holds 450 g."),
        ],
    )
}

fn with_inputs(
    replies: &[&str],
    inputs: &[(&str, &str)],
) -> (tempfile::TempDir, P, Arc<FakeOpener>, Arc<FakeLlm>) {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir(home.path().join("WingsuitTests")).unwrap();
    let opener = Arc::new(FakeOpener::default());
    // The task loop's turn that hands the request to the file tools, then the tool's own.
    let m = Arc::new(FakeLlm::new(
        std::iter::once(FILES_TURN)
            .chain(replies.iter().copied())
            .map(end_turn)
            .collect(),
    ));
    let p = with_file_ui(
        opener.clone(),
        cfg(),
        Some(llm_router(m.clone(), m.clone(), true)),
        Arc::new(MacFiles::at(home.path().to_owned())),
        None,
        |ui| ui,
    );
    for (i, (name, body)) in inputs.iter().enumerate() {
        let mut doc = original(body);
        doc.info.title = name.to_string();
        doc.info.win.window_id += 50 + i as u32;
        p.fake.add_window(doc);
    }
    (home, p, opener, m)
}

#[tokio::test]
async fn a_separate_write_keeps_three_ordered_inputs_and_rechecks_each_after_review() {
    const INPUTS: [(&str, &str); 3] = [
        ("catalog.txt", "11 Allium\n12 Ginkgo\n13 Willow\n14 Maple"),
        ("initial.txt", "X: 11 12\nY: 13 14"),
        ("revisions.txt", "Exchange 12 and 13"),
    ];
    const ASK: &str = "Could you make me a seating plan? Use catalog.txt, initial.txt and revisions.txt in TextEdit to work out the latest labels. Save a new plain text file called Result.txt in my tests folder. Full names on each line, Y first and X second. No headings or identifiers. Keep my three documents open and unchanged.";
    const SELECTION: &str = r#"{"unique":false,"parts":[{"row":2,"text":"Ginkgo","before":"line"},{"row":4,"text":"Maple","before":"space"},{"row":1,"text":"Allium","before":"line"},{"row":3,"text":"Willow","before":"space"}],"omit":[5,6,7]}"#;
    for change in [None, Some(0usize), Some(1), Some(2)] {
        let (root, p, opener, model) = with_inputs(&[SELECTION, SELECTION], &INPUTS);
        let path = root.path().join("WingsuitTests/Result.txt");
        type_in(&p, ASK).await;
        review(&p).await;
        assert!(!path.exists());
        if let Some(i) = change {
            let mut changed = original("Updated");
            changed.info.title = INPUTS[i].0.into();
            changed.info.win.window_id += 50 + i as u32;
            p.fake.add_window(changed);
        }
        idle(&p).await;
        let sent = model.requests();
        // The task loop's turn read the request and handed it over; the tool's own two never
        // carry where the result goes.
        assert_eq!(sent.len(), 3);
        for (_, req) in sent.iter().skip(1) {
            let input = format!("{:?}", req.messages);
            assert!(!input.contains("Result.txt") && !input.contains("WingsuitTests"));
            assert!(input.contains("Y first") && input.contains("latest labels"));
        }
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        if change.is_some() {
            assert!(!path.exists() && opener.files().is_empty());
        } else {
            assert_eq!(
                fs::read_to_string(&path).unwrap().trim(),
                "Ginkgo Maple\nAllium Willow"
            );
            assert_eq!(opener.files(), [(path, Some("TextEdit".into()))]);
        }
    }
}
#[tokio::test]
async fn a_document_computation_is_reviewed_before_creating_a_file() {
    let (home, p, opener, m) = task(&[
        r#"{"steps":["v2 ceildiv v3","c1 * v3","c2 - v2"],"answer":"{c1} cartons, {c3} g extra"}"#,
        r#"{"verdict":"verified","reason":"Smallest sufficient quantity."}"#,
    ]);
    let path = home.path().join("WingsuitTests/result.txt");
    type_in(&p, CALC).await;
    review(&p).await;
    assert!(!path.exists());
    idle(&p).await;
    assert_eq!(
        fs::read_to_string(&path).unwrap().trim(),
        "5 cartons, 430 g extra"
    );
    assert_eq!(
        m.requests().len(),
        3,
        "the handoff turn, then the tool's two"
    );
    assert_eq!(opener.files(), [(path, Some("TextEdit".into()))]);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}
#[tokio::test]
async fn ambiguous_or_unresolved_sources_and_side_effects_do_not_publish_or_call_a_model() {
    for request in [
        CALC.replace("size.txt", "missing.txt"),
        CALC.replace("size.txt", "../size.txt"),
        CALC.replace("and cartons.txt", "or cartons.txt"),
        CALC.replace("Save one", "Do not save one"),
        CALC.replace("Keep the originals unchanged.", "Then send it to the team."),
        CALC.replace("result.txt", "cartons.txt"),
    ] {
        let (home, p, opener, m) = task(&[]);
        type_in(&p, &request).await;
        idle(&p).await;
        assert!(
            m.requests().len() <= 1,
            "at most the handoff turn: {request}"
        );
        assert_eq!(
            fs::read_dir(home.path().join("WingsuitTests"))
                .unwrap()
                .count(),
            0
        );
        assert!(opener.files().is_empty());
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    }
}
