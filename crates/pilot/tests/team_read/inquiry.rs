//! Follow an explicit app request only after resolving every named source
//! and verifying the result of the question.
use super::*;

fn open_docs() -> (P, Arc<FakeLlm>) {
    let f = mail_driver();
    f.add_window(doc(EAST, "shelves.txt", "Boxes in stock: 53"));
    f.add_window(doc(
        WEST,
        "dispatch-list.txt",
        "Reserved: 5\nBoxes per cart: 8",
    ));
    f.set_apps(vec!["Calendar".into(), "Maps".into()]);
    let m = Arc::new(FakeLlm::new(vec![
        end_turn(r#"{"steps":["v1 - v2","c1 // v3","c1 % v3"],"answer":"{c2}, {c3}"}"#),
        end_turn(r#"{"verdict":"verified","reason":"Count and remainder both match."}"#),
    ]));
    let (_tx, rx) = tokio::sync::watch::channel(llm_router(m.clone(), m.clone(), true));
    (
        llm_pilot_harness(f, picker(&[]), PilotConfig::default(), rx),
        m,
    )
}

#[tokio::test(start_paused = true)]
async fn source_introduction_format_and_preservation_are_separate_from_a_launch() {
    for request in [
        "We're filling a delivery truck. Going by shelves.txt and dispatch-list.txt in TextEdit, how many carts can we fill, and how many boxes will be left then? Give me just the numbers, cart count first, then boxes. Open Calendar too so I can plan the delivery. Keep both notes open and unchanged.",
        "Based on shelves.txt and dispatch-list.txt, how many full carts and spare boxes do we have? Tell me only the figures in that order. Bring up Calendar. Leave the two documents intact.",
        "How many carts and how many loose boxes will we have left? Read shelves.txt and dispatch-list.txt. Open Calendar. Leave the source files open and unmodified.",
    ] {
        let (p, model) = open_docs();
        type_in(&p, request).await;
        idle(&p).await;
        let result = status(&p).outcomes;
        assert!(
            matches!(&result[..],[(_,StepOutcome::Answered{text}),(_,StepOutcome::Done{label,..})] if text=="6, 0" && label=="Calendar"),
            "{request}: {result:?}"
        );
        let req = model.requests();
        assert_eq!(req.len(), 2);
        let first = format!("{:?}", req[0].1.messages);
        assert!(
            first.contains("shelves.txt")
                && first.contains("dispatch-list.txt")
                && !first.contains("Calendar"),
            "{first}"
        );
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn conditional_or_multiple_launch_requests_never_choose_a_subset_of_the_work() {
    for after in [
        "If we need another delivery, open Calendar. Keep both notes unchanged.",
        "Open Calendar if the number is large. Leave both files unchanged.",
        "Open Maps. Open Calendar. Keep both notes open and unchanged.",
        "Open Calendar too so I can check. Then delete both documents.",
        "Open Calendar. Keep both notes open and email their contents.",
        "Do not open Maps. Open Calendar.",
        "Open Calendar, then change the date.",
    ] {
        let (p, model) = open_docs();
        type_in(&p,&format!("How many full carts and spare boxes do we have? Read shelves.txt and dispatch-list.txt. {after}")).await;
        idle(&p).await;
        assert!(
            model.requests().is_empty(),
            "{after}: {:?}",
            status(&p).outcomes
        );
        assert_eq!(
            snapshots_of(&p.fake, EAST) + snapshots_of(&p.fake, WEST),
            0,
            "{after}"
        );
        no_answer(&p);
    }
}
