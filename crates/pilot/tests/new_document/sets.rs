use super::*;

const NAMES: &str = "Compare early.txt with late.txt. Put everyone who worked both shifts in a new file called shared.txt in my tests folder. One full name per line, no repeats or headings. Keep the two rosters intact.";
const LEFT: &str = "Morning assignments\nHelp desk - Ren Park\nFloor - Lia Jones\nSales - Ana Silva\nCover - Ren Park\n";
const RIGHT: &str = "Night team\nFull name | Location\nRen Ford | Help desk\nAya Jones | Floor\nAna Silva | Sales\nLia Jones | Desk\nLia Jones | Floor\n";

fn document(i: u32, text: &str) -> WindowSnapshot {
    let mut snap = original(text);
    snap.info.win.window_id += i;
    snap.info.title = if i == 1 { "early.txt" } else { "late.txt" }.into();
    snap
}

#[tokio::test]
async fn a_named_pair_supplies_distinct_whole_fields_to_a_reviewed_visible_file() {
    for (request, left, right, expected) in [
        (NAMES, LEFT, RIGHT, "Lia Jones\nAna Silva"),
        (
            "Save the IDs in common between early.txt and late.txt in a new document named shared.txt in tests",
            "ID,Product\nZ-9,Chair\nA-3,Book\nA-4,Desk",
            "Product\tID\nChair\tA-4\nBook\tZ-9\nDesk\tZ-9",
            "Z-9\nA-4",
        ),
        (
            "Put the shared entries from early.txt and late.txt into a new text file called shared.txt in tests",
            "Tea\nRed apple\nTea\nOrange\n",
            "ORANGE\nMango\nred  APPLE\n",
            "Red apple\nOrange",
        ),
    ] {
        let (root, p, opener) = setup(cfg());
        let output = root.path().join("WingsuitTests/shared.txt");
        let sources = [document(1, left), document(2, right)];
        for snap in &sources {
            p.fake.add_window(snap.clone());
        }
        type_in(&p, request).await;
        review(&p).await;
        assert!(!output.exists());
        idle(&p).await;
        assert_eq!(fs::read_to_string(&output).unwrap().trim(), expected);
        assert_eq!(opener.files(), [(output, Some("TextEdit".into()))]);
        assert_eq!(*opener.modes.lock().unwrap(), [OpenMode::Visible]);
        for snap in sources {
            let win = snap.info.win;
            assert_eq!(p.fake.snapshot_of(win).unwrap().elements, snap.elements);
            assert!(p.pilot.agents().holder(win).is_none());
        }
        assert_eq!(snapshots_of(&p.fake, MAIL) + snapshots_of(&p.fake, DOC), 0);
        assert!(p.decider.requests().is_empty());
        assert!(!format!("{:?}", p.sink.spans()).contains("Lia Jones"));
    }
}

#[tokio::test]
async fn either_original_changing_during_review_prevents_publication() {
    for changed in [1, 2, 3] {
        let (root, p, opener) = setup(cfg());
        p.fake.add_window(document(1, LEFT));
        p.fake.add_window(document(2, RIGHT));
        type_task(&p, "compare", NAMES, None).await;
        review(&p).await;
        // Window 3 has the same title as 2, but a different window ID. A
        // previously unique title must be checked again, even if the body matches.
        p.fake.add_window(document(
            changed,
            if changed == 3 { RIGHT } else { "replacement" },
        ));
        idle(&p).await;
        assert!(!root.path().join("WingsuitTests/shared.txt").exists());
        assert!(opener.files().is_empty());
        assert!(matches!(
            &task_outcomes(&p, "compare")[..],
            [(_, StepOutcome::Blocked(_))]
        ));
    }
}

#[tokio::test]
async fn touching_either_source_cancels_the_comparison_but_scrolling_does_not() {
    use wingsuit_proto::messages::ActivityKind::{MouseDown, Scroll};
    for (i, kind) in [(1, MouseDown), (2, MouseDown), (1, Scroll)] {
        let (root, p, _) = setup(cfg());
        p.fake.add_window(document(1, LEFT));
        p.fake.add_window(document(2, RIGHT));
        type_task(&p, "compare", NAMES, None).await;
        review(&p).await;
        send(
            &p,
            PilotEvent::Activity {
                win: document(i, "").info.win,
                kind,
                x: 8.,
                y: 9.,
                t_ns: now_ns(),
            },
        )
        .await;
        idle(&p).await;
        assert_eq!(
            root.path().join("WingsuitTests/shared.txt").exists(),
            kind == Scroll
        );
    }
}

#[tokio::test]
async fn do_not_start_an_unverified_or_ambiguous_comparison_or_save_empty_results() {
    for case in [
        "missing",
        "duplicate",
        "ambiguous field",
        "no match",
        "dry",
        "private",
    ] {
        let (root, p, opener) = setup(PilotConfig {
            dry_run: case == "dry",
            ..cfg()
        });
        let left = match case {
            "ambiguous field" => "Lia Jones | Ren Ford\nAna Silva | Aya Jones",
            "no match" => "Evan Silva\nLia Hall",
            "private" => "API key: mocksecret\nAna Silva",
            _ => LEFT,
        };
        p.fake.add_window(document(1, left));
        if case != "missing" {
            p.fake.add_window(document(2, RIGHT));
        }
        if case == "duplicate" {
            p.fake.add_window(document(3, RIGHT));
        }
        type_in(&p, NAMES).await;
        idle(&p).await;
        assert_eq!(
            fs::read_dir(root.path().join("WingsuitTests"))
                .unwrap()
                .count(),
            0,
            "{case}"
        );
        assert!(opener.files().is_empty());
        assert_eq!(snapshots_of(&p.fake, MAIL) + snapshots_of(&p.fake, DOC), 0);
        if matches!(case, "missing" | "duplicate") {
            assert_eq!(snapshots_of(&p.fake, document(1, left).info.win), 0);
        }
        assert!(p.decider.requests().is_empty());
    }
}
