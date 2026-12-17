//! A named source, a structured transformation and an explicit in-place save.
use super::*;

const REQUEST: &str = "Clean up the guestlist doc for the door team. Keep confirmed guests only, once each, sorted by last name. Save over that doc with just the full names, one per line.";
const INPUT: &str = "Studio night RSVPs\nConfirmed - Amir Silva\nWaitlist - June Park\nConfirmed - Lena Ortiz\nCancelled - Eva Reed\nConfirmed - Ravi Chen\nConfirmed - Lena Ortiz\nUnconfirmed - Sam Burke\nConfirmed - Holly Diaz\n";
const OUTPUT: &str = "Ravi Chen\nHolly Diaz\nLena Ortiz\nAmir Silva\n";

#[tokio::test(start_paused = true)]
async fn one_named_document_is_transformed_in_place_without_observing_the_foreground() {
    let fake = mail_driver();
    let mut note = doc("guestlist.txt", INPUT);
    note.info.win = VAULT;
    fake.add_window(note);
    fake.set_key_effect(VAULT, "cmd+s", Effect::Confirmed);
    let p = pilot_harness(fake, false, picker(&[]), PilotConfig::default(), None);
    type_task(&p, "list", REQUEST, None).await;
    idle(&p).await;
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert_eq!(
        set_values(&p.fake),
        [("m:1".into(), OUTPUT.into())],
        "{:?}",
        status(&p).outcomes
    );
    assert_eq!(pressed(&p.fake), ["cmd+s"]);
    assert_eq!(picks(&p.decider), 0);
    assert_eq!(confirms(&p.ui), 1);
    assert!(p.ui.rec.marks().iter().any(|mark| {
        matches!(mark, Mark::Confirm { title, .. } if title.contains("9 lines") && title.contains("4 selected") && !title.contains("Silva"))
    }));
}

#[tokio::test(start_paused = true)]
async fn two_matching_documents_never_fall_back_to_the_front_application() {
    let fake = mail_driver();
    for (id, title) in ["guestlist.txt", "guestlist-old.txt"]
        .into_iter()
        .enumerate()
    {
        let mut source = doc(title, INPUT);
        source.info.win = VAULT;
        source.info.win.window_id += id as u32;
        fake.add_window(source);
    }
    let p = pilot_harness(fake, false, picker(&[]), PilotConfig::default(), None);
    type_in(&p, REQUEST).await;
    idle(&p).await;
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert_eq!(snapshots_of(&p.fake, VAULT), 0);
    assert!(set_values(&p.fake).is_empty());
    assert!(pressed(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn filters_use_the_requested_label_column_projection_and_sort() {
    for (title, request, before, after) in [
        (
            "assignments.txt",
            "In the assignments document keep only active members. Sort by first name and output just the names one per line, then save it.",
            "Active: Zoe Lin\r\nInactive: Haru Fox\r\nActive: Ana Ruiz\r\nActive: Ana Ruiz\r\n",
            "Ana Ruiz\r\nAna Ruiz\r\nZoe Lin\r\n",
        ),
        (
            "warehouse.txt",
            "Filter warehouse.txt. Keep rows where zone is west. Output the product column only, one per line. Remove duplicates, sort alphabetically and save in place.",
            "Sku|Product|Zone\n341|Wax|West\n445|Pear|East\n112|Beet|West\n373|Wax|West",
            "Beet\nWax",
        ),
        (
            "delivery-matrix.txt",
            "Clean up the delivery matrix file. Keep rows where priority is urgent. Sort by city. Keep just the order column, one per line and save.",
            "Priority\tOrder\tCity\nUrgent\tA13\tToronto\nNormal\tA10\tAnkara\nUrgent\tB28\tHanoi\n",
            "B28\nA13\n",
        ),
        (
            "pool.txt",
            "Organize my pool doc. Keep pending entries only, once each, sorted by surname. Save it with only the names one per line.",
            "Pending – Sol O’Neil\nAccepted – Lila Grant\nPending – Renée Díaz-Lara\n",
            "Renée Díaz-Lara\nSol O’Neil\n",
        ),
        (
            "updates.txt",
            "Filter updates.txt. Keep rows where state is current. Sort by city, remove duplicates. Output the patch column one per line and save.",
            "City,State,Patch\nRome,Current,A\nLondon,Legacy,C\nBoston,Current,B\nAthens,Current,A\n",
            "A\nB\n",
        ),
    ] {
        let (s, win, llm) = harness(doc(title, before), PilotConfig::default());
        let out = drive(&s.ctx, &win, &goal(request), &NoHost).await;
        assert_eq!(
            out.end,
            DriveEnd::Done { answer: None },
            "{request}: {out:?}"
        );
        assert_eq!(
            set_values(&s.fake),
            [("m:1".into(), after.into())],
            "{request}"
        );
        assert_eq!(pressed(&s.fake), ["cmd+s"]);
        assert_eq!(confirms(&s.ui), 1);
        assert!(llm.requests().is_empty());
        let undo = s.ctx.undo.lock().await.rollback(&s.ctx, Scope::Task).await;
        assert_eq!(undo.undone, 1);
        assert_eq!(
            value_of(&s.fake, "First Text View").as_deref(),
            Some(before)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_incomplete_or_ambiguous_table_never_triggers_a_partial_overwrite() {
    for (title, before) in [
        ("guestlist-old.txt", INPUT),
        (
            "guestlist.txt",
            "Unconfirmed - Lee Jones\nWaitlist - Alex Diaz\n",
        ),
        ("guestlist.txt", "Confirmed - Lee Jones\nConfirmed - \n"),
        (
            "guestlist.txt",
            "Confirmed - Lee Jones\nConfirmed Alex Kim\n",
        ),
        (
            "guestlist.txt",
            "Confirmed Alex Kim\nConfirmed - Lee Jones\n",
        ),
        (
            "guestlist.txt",
            "Confirmed - Lee Jones\nCancelled - Lee Jones\n",
        ),
        (
            "guestlist.txt",
            "Confirmed - Ana Reed\nnot a record\nConfirmed - Lee Jones",
        ),
        (
            "guestlist.txt",
            "Confirmed - Ana Reed - Pat King\nConfirmed - Lee Jones",
        ),
        (
            "guestlist.txt",
            "Confirmed - Ana Reed\nConfirmed - company@example.org\n",
        ),
        ("guestlist.txt", "Confirmed - Ana Reed\nConfirmed - LEE\n"),
        (
            "guestlist.txt",
            "Confirmed - Ana Reed\nConfirmed - Lee Jones and Alex Kim\n",
        ),
    ] {
        let (s, win, llm) = harness(doc(title, before), PilotConfig::default());
        let out = drive(&s.ctx, &win, &goal(REQUEST), &NoHost).await;
        assert!(
            matches!(out.end, DriveEnd::Asked(_) | DriveEnd::Stopped(_)),
            "{before}: {out:?}"
        );
        assert!(set_values(&s.fake).is_empty(), "{before}");
        assert!(pressed(&s.fake).is_empty(), "{before}");
        assert!(llm.requests().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_new_revision_or_stop_during_review_prevents_both_write_and_save() {
    for cancel in [true, false] {
        let (s, win, llm) = harness(doc("guestlist.txt", INPUT), PilotConfig::default());
        let task = goal(REQUEST);
        let interrupt = async {
            until(|| confirms(&s.ui) > 0).await;
            if cancel {
                s.ctx.cancel.cancel();
            } else {
                s.fake.add_window(doc("guestlist.txt", "my new draft"));
            }
        };
        let (out, _) = tokio::join!(drive(&s.ctx, &win, &task, &NoHost), interrupt);
        assert!(!matches!(out.end, DriveEnd::Done { .. }));
        assert!(set_values(&s.fake).is_empty());
        assert!(pressed(&s.fake).is_empty());
        assert!(llm.requests().is_empty());
    }
}
