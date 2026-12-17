//! Local changes to short plain text documents. No desktop, filesystem fixture or model.
mod common;
#[path = "document_edits/lists.rs"]
mod lists;

use common::*;
use std::sync::{Arc, Mutex};
use wingsuit_hands::fake::FakeDriver;
use wingsuit_hands::{DriverError, Effect};
use wingsuit_llm::fake::FakeLlm;
use wingsuit_llm::{LlmError, LlmResponse, Part};
use wingsuit_pilot::config::PilotConfig;
use wingsuit_pilot::drive::{DriveEnd, DriveHost, Goal, NoHost, drive};
use wingsuit_pilot::rollback::Scope;
use wingsuit_proto::messages::Mark;
use wingsuit_proto::screen::{WindowInfo, WindowSnapshot};

fn doc(title: &str, body: &str) -> WindowSnapshot {
    let mut text = el(1, "AXTextArea", "First Text View", r(50., 100.));
    text.value = Some(body.into());
    WindowSnapshot {
        info: info(MAIL, "TextEdit", "com.apple.TextEdit", title, false),
        elements: vec![text],
        t_ns: 1,
    }
}

fn harness(snap: WindowSnapshot, cfg: PilotConfig) -> (S, WindowInfo, Arc<FakeLlm>) {
    replying(snap, cfg, vec![])
}

/// The harness, with a model that gives `replies` in turn.
fn replying(
    snap: WindowSnapshot,
    cfg: PilotConfig,
    replies: Vec<Result<LlmResponse, LlmError>>,
) -> (S, WindowInfo, Arc<FakeLlm>) {
    let fake = Arc::new(FakeDriver::default());
    let llm = Arc::new(FakeLlm::new(replies));
    let win = snap.info.clone();
    fake.add_window(snap);
    fake.set_key_effect(win.win, "cmd+s", Effect::Confirmed);
    let router = llm_router(llm.clone(), llm.clone(), false);
    let h = llm_step_harness(fake, picker(&[]), cfg, Some(router), None);
    h.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.ctx.name, win.win)
        .unwrap();
    (h, win, llm)
}

fn goal(text: &str) -> Goal {
    Goal {
        utterance: 1,
        text: text.into(),
    }
}

const TOTAL: &str = "add up the numbers in the expenses doc and write Total: whatever it comes to at the bottom, then save";

#[tokio::test(start_paused = true)]
async fn expenses_uses_only_the_visible_named_document_without_a_model() {
    let fake = mail_driver();
    let before = "Taxi 42.50\nLunch 118.00\nCables 23.75\n";
    let mut visible = doc("expenses.txt", before);
    visible.info.win = VAULT;
    fake.add_window(visible.clone());
    let mut hidden = visible;
    hidden.info.win.window_id += 1;
    hidden.info.on_screen = false;
    hidden.info.title = "expenses-old.txt".into();
    fake.add_window(hidden.clone());
    fake.set_key_effect(VAULT, "cmd+s", Effect::Confirmed);
    let p = pilot_harness(fake, false, picker(&[]), PilotConfig::default(), None);
    type_task(&p, "expenses", TOTAL, None).await;
    idle(&p).await;
    assert_eq!(
        set_values(&p.fake),
        [("m:1".into(), format!("{before}Total: 184.25\n"))]
    );
    assert_eq!(pressed(&p.fake), ["cmd+s"]);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert_eq!(snapshots_of(&p.fake, hidden.info.win), 0);
    assert_eq!(picks(&p.decider), 0);
}

#[tokio::test(start_paused = true)]
async fn totals_preserve_the_body_line_endings_and_money_precision_and_can_be_undone() {
    for (task, title, before, suffix) in [
        (
            TOTAL,
            "expenses.txt",
            "Taxi 0.10\nCoffee 0.20",
            "\nTotal: 0.30",
        ),
        (
            "sum the amounts in my travel expenses document and append the total, then save it",
            "travel-expenses.txt",
            "Parking: $1,000.25\r\nTrain ticket: $ 3.75\r\n",
            "Total: $1,004.00\r\n",
        ),
        (
            "please add up the expenses in the trip file and put the total at the end and save",
            "trip-2026.txt",
            "Hotel USD 99\n\nBus USD 1.5  \n",
            "Total: USD 100.50\n",
        ),
        (
            "total the numbers in the costs list and write the sum at the bottom and save",
            "costs.txt",
            "€12.34\n€0.01\n",
            "Total: €12.35\n",
        ),
        (
            "sum the numbers in the supplies doc then append the total and save it please",
            "supplies.txt",
            "Pencils 17\nPads 4\n",
            "Total: 21\n",
        ),
    ] {
        let (s, win, llm) = harness(doc(title, before), PilotConfig::default());
        let out = drive(&s.ctx, &win, &goal(task), &NoHost).await;
        assert_eq!(out.end, DriveEnd::Done { answer: None }, "{task}");
        assert_eq!(out.actions, 2);
        assert!(llm.requests().is_empty());
        assert_eq!(
            set_values(&s.fake),
            [("m:1".into(), format!("{before}{suffix}"))]
        );
        assert_eq!(pressed(&s.fake), ["cmd+s"]);
        assert_eq!(*s.ui.actions_at_cursor.lock().unwrap(), [0, 1]);
        let report = s.ctx.undo.lock().await.rollback(&s.ctx, Scope::Task).await;
        assert_eq!(report.undone, 1);
        assert_eq!(
            value_of(&s.fake, "First Text View").as_deref(),
            Some(before)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn ambiguous_or_overflowing_expenses_are_never_partially_summed() {
    for before in [
        "Taxi $12.50\nLunch €8",
        "Taxi $12.50\nLunch 8",
        "Taxi $12.50\nLunch CAD 8",
        "Taxi CAD 12.50\nLunch CAD 8",
        "Taxi $12.50\nLunch $8\nTotal: $20.50",
        "Taxi 12.50\nLunch 8\nSubtotal 20.50",
        "Taxi 12.50\nLunch 8\nSum 20.50",
        "Taxi 12.50\nOrder ID 302",
        "Taxi 12.50\nLunch cad 8",
        "Taxi 12.50\nRebate 8",
        "Taxi 12.50\nRefund 2.65",
        "Taxi 12.50\nLunch -2.65",
        "Taxi 12.50\nLunch 2.655",
        "Taxi 12.50\nLunch 8 and tip 3",
        "Taxi 12.50\nLunch (8)",
        "Taxi 12.50\nLunch .65",
        "Taxi 12.50\nLunch 1,00.65",
        "Taxi 12.50\nLunch 10%",
        "Taxi 12.50\nLunch TBD\nCoffee 2",
        "Taxi 12.50\n2026-12-16",
        "Taxi 12.50\nTrip 2 items 8",
        "Big 184467440737095516.15\nPenny 0.01",
        "Big 184467440737095516.16\nPenny 0.01",
    ] {
        let (s, win, llm) = harness(doc("expenses.txt", before), PilotConfig::default());
        let out = drive(&s.ctx, &win, &goal(TOTAL), &NoHost).await;
        assert!(
            matches!(out.end, DriveEnd::Asked(_) | DriveEnd::Stopped(_)),
            "{before}: {out:?}"
        );
        assert!(llm.requests().is_empty(), "{before}");
        assert!(set_values(&s.fake).is_empty() && pressed(&s.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_document_hidden_during_the_preview_is_never_written() {
    let (s, win, llm) = harness(
        doc("expenses.txt", "Taxi 10\nBus 2"),
        PilotConfig::default(),
    );
    let task = goal(TOTAL);
    let hide = async {
        until(|| !cursors(&s.ui).is_empty()).await;
        s.fake.set_on_screen("TextEdit", false);
    };
    let (out, ()) = tokio::join!(drive(&s.ctx, &win, &task, &NoHost), hide);
    assert!(!matches!(out.end, DriveEnd::Done { .. }));
    assert!(set_values(&s.fake).is_empty() && pressed(&s.fake).is_empty());
    assert!(llm.requests().is_empty());
}

#[tokio::test(start_paused = true)]
async fn recomputing_never_appends_a_second_total_or_overwrites_a_users_edit() {
    for change in [true, false] {
        let initial = "Taxi 12.50\nLunch 11.50";
        let (s, win, llm) = harness(doc("expenses.txt", initial), PilotConfig::default());
        let task = goal(TOTAL);
        let user = async {
            if change {
                until(|| !cursors(&s.ui).is_empty()).await;
                s.fake
                    .add_window(doc("expenses.txt", "Taxi 25.50\nLunch 11.50"));
            }
        };
        let (first, ()) = tokio::join!(drive(&s.ctx, &win, &task, &NoHost), user);
        if change {
            assert!(!matches!(first.end, DriveEnd::Done { .. }));
            assert!(set_values(&s.fake).is_empty() && pressed(&s.fake).is_empty());
        } else {
            assert!(matches!(first.end, DriveEnd::Done { .. }));
            let second = drive(&s.ctx, &win, &task, &NoHost).await;
            assert!(!matches!(second.end, DriveEnd::Done { .. }));
            assert_eq!(set_values(&s.fake).len(), 1);
            assert_eq!(pressed(&s.fake), ["cmd+s"]);
        }
        assert!(llm.requests().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn exact_swap_obeys_word_boundaries_case_countdown_and_undo() {
    let before = "Check Redwood. Red, red!\n\n";
    let (s, win, llm) = harness(doc("color-chart.txt", before), PilotConfig::default());
    let task = goal("in that color doc swap red for blue and save it");
    let out = drive(&s.ctx, &win, &task, &NoHost).await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(out.actions, 2);
    assert!(llm.requests().is_empty());
    assert_eq!(
        set_values(&s.fake),
        [("m:1".into(), "Check Redwood. Blue, blue!\n\n".into())]
    );
    assert_eq!(pressed(&s.fake), ["cmd+s"]);
    assert_eq!(confirms(&s.ui), 1);
    assert!(
        s.ui.rec
            .marks()
            .iter()
            .any(|m| matches!(m, Mark::Confirm {title,..} if title.contains("Replacing")))
    );
    // The countdown can outlast the cursor, causing one redraw before the write.
    assert_eq!(*s.ui.actions_at_cursor.lock().unwrap(), [0, 0, 1]);
    let report = s.ctx.undo.lock().await.rollback(&s.ctx, Scope::Task).await;
    assert_eq!(report.undone, 1);
    assert!(report.not_undone.is_empty(), "{report:?}");
    assert_eq!(
        value_of(&s.fake, "First Text View").as_deref(),
        Some(before)
    );
}

#[tokio::test(start_paused = true)]
async fn an_unchanged_text_area_does_not_prove_a_save() {
    for effect in [Effect::Unverifiable, Effect::Unconfirmed, Effect::Unknown] {
        let (s, win, llm) = harness(doc("colors.txt", "red"), PilotConfig::default());
        s.fake.set_key_effect(win.win, "cmd+s", effect);
        let out = drive(
            &s.ctx,
            &win,
            &goal("replace red with blue and save"),
            &NoHost,
        )
        .await;
        assert_eq!(pressed(&s.fake), ["cmd+s"]);
        assert_eq!(
            value_of(&s.fake, "First Text View").as_deref(),
            Some("blue")
        );
        assert!(matches!(out.end, DriveEnd::Stopped(_)), "{out:?}");
        assert!(llm.requests().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn even_a_confirmed_save_requires_the_exact_document() {
    let mut wrong_app = doc("colors.txt", "blue");
    wrong_app.info.bundle_id = "com.example.Other".into();
    let mut wrong_field = doc("colors.txt", "different");
    wrong_field.elements[0].token = "new-token".into();
    wrong_field.elements[0].path = "new/path".into();
    let mut stale = el(2, "AXTextField", "Search", r(120., 30.));
    stale.token = "m:1".into();
    stale.value = Some("blue".into());
    wrong_field.elements.push(stale);
    for changed in [
        doc("other.txt", "blue"),
        doc("colors.txt", "blue "),
        wrong_app,
        wrong_field,
    ] {
        let (s, win, llm) = harness(doc("colors.txt", "red"), PilotConfig::default());
        s.fake
            .set_latency_for("press_keys", std::time::Duration::from_millis(20));
        let task = goal("replace red with blue and save");
        let change = async {
            until(|| !pressed(&s.fake).is_empty()).await;
            s.fake.add_window(changed);
            snapshots_of(&s.fake, MAIL)
        };
        let (out, prior) = tokio::join!(drive(&s.ctx, &win, &task, &NoHost), change);
        assert!(matches!(out.end, DriveEnd::Stopped(_)), "{out:?}");
        assert_eq!(
            snapshots_of(&s.fake, MAIL) - prior,
            1,
            "never retry a mismatch"
        );
        assert_eq!(pressed(&s.fake), ["cmd+s"]);
        assert!(llm.requests().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_confirmed_save_can_be_proved_after_textedit_changes_its_main_window() {
    for transient in [false, true] {
        let (s, win, llm) = harness(
            doc("expenses.txt", "Taxi 28\nBus 14\n"),
            PilotConfig::default(),
        );
        s.fake.set_latency_for("press_keys", ms(20));
        let task = goal(TOTAL);
        let change = async {
            until(|| !pressed(&s.fake).is_empty()).await;
            // Main-window proof disappears as Save lands. Only a read of the
            // exact already-saved window can succeed.
            for n in 1..=3 {
                s.fake.refuse_nth("document_text", n);
            }
            if transient {
                s.fake.refuse_nth("read_only_document", 1);
            }
            snapshots_of(&s.fake, MAIL)
        };
        let (out, prior) = tokio::join!(drive(&s.ctx, &win, &task, &NoHost), change);
        assert_eq!(out.end, DriveEnd::Done { answer: None });
        assert_eq!(
            snapshots_of(&s.fake, MAIL) - prior,
            1 + usize::from(transient)
        );
        assert_eq!(
            set_values(&s.fake),
            [("m:1".into(), "Taxi 28\nBus 14\nTotal: 42\n".into())]
        );
        assert_eq!(pressed(&s.fake), ["cmd+s"]);
        assert!(llm.requests().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_lost_lease_or_unavailable_save_proof_must_stop_without_more_actions() {
    for failure in [
        "lease",
        "released-during-read",
        "reacquired",
        "pause-resume",
        "unavailable",
        "timeout",
    ] {
        let (s, win, llm) = harness(doc("colors.txt", "red"), PilotConfig::default());
        s.fake.set_latency_for("press_keys", ms(20));
        let task = goal("replace red with blue and save");
        let change = async {
            until(|| !pressed(&s.fake).is_empty()).await;
            match failure {
                "lease" => s.ctx.leases.lock().unwrap().release_all(&s.ctx.name),
                "released-during-read" | "reacquired" | "pause-resume" => {
                    let prior = snapshots_of(&s.fake, MAIL);
                    s.fake.set_latency_for("snapshot", ms(40));
                    until(|| snapshots_of(&s.fake, MAIL) > prior).await;
                    if failure == "pause-resume" {
                        s.ctx.gate.pause();
                        s.ctx.gate.resume();
                    } else {
                        let mut leases = s.ctx.leases.lock().unwrap();
                        leases.release_all(&s.ctx.name);
                        if failure == "reacquired" {
                            leases.acquire(&s.ctx.name, win.win).unwrap();
                        }
                    }
                }
                "unavailable" => {
                    s.fake.refuse_nth("read_only_document", 1);
                    s.fake.refuse_nth("read_only_document", 2);
                }
                _ => s.fake.set_latency_for("snapshot", ms(60_000)),
            }
            tokio::time::Instant::now()
        };
        let (out, start) = tokio::join!(drive(&s.ctx, &win, &task, &NoHost), change);
        assert!(
            matches!(&out.end, DriveEnd::Stopped(text) if text.contains("check the document")),
            "{failure}: {out:?}"
        );
        assert!(start.elapsed() < ms(1000), "{failure}");
        assert_eq!(pressed(&s.fake), ["cmd+s"]);
        assert_eq!(set_values(&s.fake).len(), 1);
        assert!(llm.requests().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn missing_main_document_before_a_write_or_save_gives_a_useful_note() {
    for attempt in [2, 5] {
        let (s, win, llm) = harness(doc("colors.txt", "red"), PilotConfig::default());
        s.fake.refuse_nth("document_text", attempt);
        let out = drive(
            &s.ctx,
            &win,
            &goal("replace red with blue and save"),
            &NoHost,
        )
        .await;
        assert!(
            matches!(&out.end, DriveEnd::Stopped(text) if text.contains("front") && !text.contains("not found")),
            "{attempt}: {out:?}"
        );
        assert_eq!(set_values(&s.fake).len(), usize::from(attempt == 5));
        assert!(pressed(&s.fake).is_empty());
        assert!(llm.requests().is_empty());
    }
}

async fn edited() -> S {
    let (s, win, _) = harness(doc("colors.txt", "red"), PilotConfig::default());
    let out = drive(
        &s.ctx,
        &win,
        &goal("replace red with blue and save"),
        &NoHost,
    )
    .await;
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    s
}

#[tokio::test(start_paused = true)]
async fn undo_that_restores_the_edit_even_after_a_save() {
    let s = edited().await;
    let mut log = s.ctx.undo.lock().await;
    let report = log.rollback(&s.ctx, Scope::LastStep).await;
    assert_eq!(report.undone, 1);
    assert!(report.not_undone.is_empty() && log.is_empty());
    assert_eq!(value_of(&s.fake, "First Text View").as_deref(), Some("red"));
}

#[tokio::test(start_paused = true)]
async fn undo_rechecks_the_document_and_value_after_the_glide() {
    for changed in [doc("other.txt", "blue"), doc("colors.txt", "my new text")] {
        let s = edited().await;
        let n = s.ui.actions_at_cursor.lock().unwrap().len();
        let change = async {
            until(|| s.ui.actions_at_cursor.lock().unwrap().len() > n).await;
            s.fake.add_window(changed);
        };
        let mut log = s.ctx.undo.lock().await;
        let (report, _) = tokio::join!(log.rollback(&s.ctx, Scope::Task), change);
        assert_eq!(set_values(&s.fake).len(), 1, "only the original edit");
        assert_eq!(report.undone, 0);
        assert_eq!(report.not_undone, ["document text"]);
    }
}

#[tokio::test(start_paused = true)]
async fn undo_needs_a_verified_readback() {
    let s = edited().await;
    s.fake
        .set_latency_for("set_value", std::time::Duration::from_millis(20));
    let lose_readback = async {
        until(|| set_values(&s.fake).len() == 2).await;
        s.fake
            .fail_on("snapshot", DriverError::NotFound("document".into()));
    };
    let mut log = s.ctx.undo.lock().await;
    let (report, _) = tokio::join!(log.rollback(&s.ctx, Scope::Task), lose_readback);
    assert_eq!(report.undone, 0);
    assert_eq!(report.not_undone, ["document text"]);
}

#[tokio::test(start_paused = true)]
async fn add_one_line_preserves_spacing_and_trailing_newline() {
    for (request, before, after) in [
        (
            "oh and pears, stick it at the bottom of that fruit doc n save",
            "apple\nplum\n",
            "apple\nplum\npears\n",
        ),
        (
            "add Ginger to the bottom of the fruit list and save",
            "bread  ",
            "bread  \nGinger",
        ),
    ] {
        let (s, win, llm) = harness(doc("fruit-list.txt", before), PilotConfig::default());
        let out = drive(&s.ctx, &win, &goal(request), &NoHost).await;
        assert_eq!(out.end, DriveEnd::Done { answer: None });
        assert!(llm.requests().is_empty());
        assert_eq!(value_of(&s.fake, "First Text View").as_deref(), Some(after));
        assert_eq!(pressed(&s.fake), ["cmd+s"]);
        assert_eq!(confirms(&s.ui), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn changing_the_text_during_the_countdown_cancels_the_write_and_save() {
    let (s, win, _) = harness(doc("colors.txt", "red red"), PilotConfig::default());
    let task = goal("replace red with green and save");
    let change = async {
        until(|| confirms(&s.ui) > 0).await;
        s.fake.add_window(doc("colors.txt", "my newer text"));
    };
    let (out, _) = tokio::join!(drive(&s.ctx, &win, &task, &NoHost), change);
    assert!(!matches!(out.end, DriveEnd::Done { .. }));
    assert!(set_values(&s.fake).is_empty());
    assert!(pressed(&s.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn no_save_after_a_refused_edit_and_no_model_retry() {
    let (s, win, llm) = harness(doc("colors.txt", "red"), PilotConfig::default());
    s.fake.refuse_nth("set_value", 1);
    let out = drive(&s.ctx, &win, &goal("change red to blue and save"), &NoHost).await;
    assert!(!matches!(out.end, DriveEnd::Done { .. }));
    assert_eq!(set_values(&s.fake).len(), 1);
    assert!(pressed(&s.fake).is_empty());
    assert!(llm.requests().is_empty());
}

#[tokio::test(start_paused = true)]
async fn never_replace_rich_text_secrets_ambiguous_targets_or_mismatched_documents() {
    let mut secure = doc("colors.txt", "red");
    secure.elements[0].secure = true;
    let mut two = doc("colors.txt", "red");
    two.elements
        .push(el(2, "AXTextArea", "Another", r(90., 90.)));
    for snap in [
        secure,
        two,
        doc("colors.rtf", "red"),
        doc("other.txt", "red"),
        doc("colors.txt", "red…"),
    ] {
        let (s, win, _) = harness(snap, PilotConfig::default());
        let task = goal("in the colors doc replace red with blue and save");
        let out = drive(&s.ctx, &win, &task, &NoHost).await;
        assert!(!matches!(out.end, DriveEnd::Done { .. }));
        assert!(set_values(&s.fake).is_empty());
        assert!(pressed(&s.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn unleased_ambiguous_and_sensitive_edits_stop_without_a_model_call() {
    for case in ["unleased", "ambiguous", "secret request", "secret doc"] {
        let before = if case == "secret doc" {
            "password: red"
        } else {
            "red"
        };
        let (s, win, llm) = harness(doc("colors.txt", before), PilotConfig::default());
        if case == "unleased" {
            s.ctx.leases.lock().unwrap().release(&s.ctx.name, win.win);
        }
        if case == "ambiguous" {
            let mut other = doc("colors-palette.txt", "red");
            other.info.win.window_id += 1;
            s.fake.add_window(other);
        }
        let task = if case == "secret request" {
            goal("change password to hunter2 and save")
        } else {
            goal("in the colors doc replace red with blue and save")
        };
        let out = drive(&s.ctx, &win, &task, &NoHost).await;
        assert!(!matches!(out.end, DriveEnd::Done { .. }), "{case}");
        assert!(llm.requests().is_empty(), "{case}");
        assert!(set_values(&s.fake).is_empty(), "{case}");
        assert!(pressed(&s.fake).is_empty(), "{case}");
    }
}

#[tokio::test(start_paused = true)]
async fn textedit_label_is_content_and_never_traced_or_displayed() {
    let mut snap = doc("colors.txt", "  confidential entry red  ");
    snap.elements[0].label = "confidential entry red".into();
    let (s, win, llm) = harness(snap, PilotConfig::default());
    let task = goal("replace red with blue and save");
    let out = drive(&s.ctx, &win, &task, &NoHost).await;
    assert!(matches!(out.end, DriveEnd::Done { .. }));
    assert!(llm.requests().is_empty());
    assert!(!format!("{:?}{:?}", s.sink.spans(), s.ui.rec.marks()).contains("confidential"));
    assert_eq!(set_values(&s.fake)[0].1, "  confidential entry blue  ");
}

#[tokio::test(start_paused = true)]
async fn limits_dry_run_and_headless_countdown_never_commit_an_edit_or_save() {
    for mode in ["limit", "dry run", "headless"] {
        let mut cfg = PilotConfig::default();
        match mode {
            "limit" => cfg.drive.max_actions = 1,
            "dry run" => cfg.dry_run = true,
            _ => cfg.headless = true,
        }
        let (s, win, llm) = harness(doc("colors.txt", "red red"), cfg);
        let out = drive(
            &s.ctx,
            &win,
            &goal("replace red with blue and save"),
            &NoHost,
        )
        .await;
        assert_eq!(matches!(out.end, DriveEnd::Done { .. }), mode == "dry run");
        assert!(llm.requests().is_empty());
        assert!(set_values(&s.fake).is_empty());
        assert!(pressed(&s.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn unsupported_literals_do_not_lose_punctuation_or_trigger_a_model_edit() {
    for command in [
        "replace .NET with Java and save",
        "replace NET with '.NET' and save",
        "swap “NET!” for Java and save",
        "change 'NET to Java and save",
        "append .NET to the tools list and save",
    ] {
        let (s, win, llm) = harness(doc("tools.txt", "NET and .NET"), PilotConfig::default());
        let out = drive(&s.ctx, &win, &goal(command), &NoHost).await;
        assert!(matches!(out.end, DriveEnd::Asked(_)), "{command}: {out:?}");
        assert!(set_values(&s.fake).is_empty(), "{command}");
        assert!(pressed(&s.fake).is_empty(), "{command}");
        assert!(llm.requests().is_empty(), "{command}");
    }
}

#[tokio::test(start_paused = true)]
async fn replace_whole_words_without_touching_dotted_terms_or_contractions() {
    for (command, before, after) in [
        (
            "replace 'net' with “web” and save.",
            "Net, .NET, example.net, net.io",
            "Web, .NET, example.net, net.io",
        ),
        (
            "replace can with could and save",
            "I can. I can't. We can’t.",
            "I could. I can't. We can’t.",
        ),
        (
            "replace phone with iPhone and save",
            "Phone, case",
            "iPhone, case",
        ),
    ] {
        let (s, win, llm) = harness(doc("tools.txt", before), PilotConfig::default());
        let out = drive(&s.ctx, &win, &goal(command), &NoHost).await;
        assert!(
            matches!(out.end, DriveEnd::Done { .. }),
            "{command}: {out:?}"
        );
        assert_eq!(value_of(&s.fake, "First Text View").as_deref(), Some(after));
        assert!(llm.requests().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_supported_document_request_works_even_if_no_model_is_configured() {
    let fake = mail_driver();
    let mut snap = doc("packing-list.txt", "Socks\n");
    snap.info.win = VAULT;
    fake.add_window(snap);
    fake.set_key_effect(VAULT, "cmd+s", Effect::Confirmed);
    let p = pilot_harness(fake, false, picker(&[]), PilotConfig::default(), None);
    type_task(
        &p,
        "packing",
        "append shoes to the packing list and save",
        None,
    )
    .await;
    idle(&p).await;
    assert_eq!(pressed(&p.fake), ["cmd+s"], "{:?}", status(&p).outcomes);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert_eq!(picks(&p.decider), 0);
}

#[tokio::test(start_paused = true)]
async fn action_progress_precedes_each_change_and_names_only_interactive_apps() {
    use wingsuit_proto::messages::BarButton;
    for interactive in [true, false] {
        let fake = mail_driver();
        let mut visible = doc("expenses.txt", "Taxi 42.50\nLunch 118.00\n");
        visible.info.win = VAULT;
        fake.add_window(visible);
        fake.set_key_effect(VAULT, "cmd+s", Effect::Confirmed);
        let p = pilot_harness(fake, false, picker(&[]), PilotConfig::default(), None);
        if interactive {
            type_in(&p, TOTAL).await;
        } else {
            type_task(&p, "expenses", TOTAL, None).await;
        }
        let suffix = if interactive { " in TextEdit" } else { "" };
        for (i, label) in ["Adding the total", "Saving"].iter().enumerate() {
            let expected = format!("{label}{suffix}");
            until(|| {
                bars(&p.ui).iter().any(|b| b.text == expected) || !status(&p).outcomes.is_empty()
            })
            .await;
            assert!(
                bars(&p.ui)
                    .iter()
                    .any(|b| b.text == expected && b.button == Some(BarButton::Stop)),
                "{:?}",
                bars(&p.ui)
            );
            assert_eq!(set_values(&p.fake).len(), i);
            assert!(pressed(&p.fake).is_empty());
        }
        idle(&p).await;
        assert_eq!(pressed(&p.fake), ["cmd+s"]);
        let last = status(&p).outcomes.pop().unwrap().1;
        assert!(
            matches!(&last, wingsuit_pilot::step::StepOutcome::Done {label, ..} if label == "Save the document"),
            "{last:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn verified_save_allows_new_driver_tokens_for_the_same_exact_document() {
    let (s, win, _) = harness(doc("colors.txt", "red"), PilotConfig::default());
    s.fake.set_latency_for("press_keys", ms(20));
    let task = goal("replace red with blue and save");
    let change = async {
        until(|| !pressed(&s.fake).is_empty()).await;
        let mut changed = doc("colors.txt", "blue");
        changed.elements[0].token = "new-token".into();
        s.fake.add_window(changed);
    };
    let (out, _) = tokio::join!(drive(&s.ctx, &win, &task, &NoHost), change);
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(pressed(&s.fake), ["cmd+s"]);
}

#[tokio::test(start_paused = true)]
async fn a_spoken_handoff_updates_only_the_named_document_without_a_model() {
    let fake = mail_driver();
    let mut note = doc(
        "handoff.txt",
        "Handoff\nOwner: Dana\nAsk Dana about the staging keys.\nDana signs off the release.\nDeadline stays Friday.\n",
    );
    note.info.win = VAULT;
    fake.add_window(note);
    fake.set_key_effect(VAULT, "cmd+s", Effect::Confirmed);
    let p = pilot_harness(fake, false, picker(&[]), PilotConfig::default(), None);
    type_task(
        &p,
        "handoff",
        "priya's taking over from dana on the handoff doc… swap the name everywhere, leave the rest, save",
        None,
    ).await;
    idle(&p).await;
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert_eq!(
        set_values(&p.fake),
        [("m:1".into(), "Handoff\nOwner: Priya\nAsk Priya about the staging keys.\nPriya signs off the release.\nDeadline stays Friday.\n".into())]
    );
    assert_eq!(pressed(&p.fake), ["cmd+s"]);
    assert_eq!(picks(&p.decider), 0);
    assert_eq!(confirms(&p.ui), 1);
}

#[tokio::test(start_paused = true)]
async fn handoffs_respect_direction_boundaries_and_formatting() {
    let before = "Owner: Lee\r\nAsk LEE, Lee’s assistant and Lee's peer.\r\nLeena Lee2 Lee-Anne O’Lee lee@corp.test @lee Lee.Co lee_ops lee+ops@example.com\r\nTaylor stays.\r\n";
    let after = "Owner: Noor\r\nAsk NOOR, Noor’s assistant and Noor's peer.\r\nLeena Lee2 Lee-Anne O’Lee lee@corp.test @lee Lee.Co lee_ops lee+ops@example.com\r\nTaylor stays.\r\n";
    for request in [
        "noor is taking over from Lee in the shift plan document, change the name everywhere and save it",
        "Noor takes over from Lee in the shift plan document, change the name everywhere and save it",
        "Lee’s handing over to noor on my shift plan doc. swap the name everywhere, then save",
        "noor took over from Lee in shift-plan.txt, update the name throughout and save",
        "in the shift plan file, Lee is being replaced by noor, replace the name everywhere and save",
    ] {
        let (s, win, llm) = harness(doc("shift-plan.txt", before), PilotConfig::default());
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
        let report = s.ctx.undo.lock().await.rollback(&s.ctx, Scope::Task).await;
        assert_eq!(report.undone, 1);
        assert_eq!(
            value_of(&s.fake, "First Text View").as_deref(),
            Some(before)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn incomplete_or_ambiguous_handoffs_never_delegate_an_edit() {
    for request in [
        "Noor takes over from Lee on the shift doc, change the name everywhere",
        "Noor takes over from Lee on the shift doc, replace Lee with Noor",
        "Noor takes over from Lee, change the name everywhere and save",
        "Noor takes over from Lee in the doc, change the name everywhere and save",
        "Noor takes over from Lee in the shift doc, save",
        "Noor takes over from Lee on the shift doc, update only the first name and save",
        "Noor takes over from Lee and Bo on the shift doc, change the name everywhere and save",
        "Noor takes over from Lee on the shift doc, change the name everywhere except in the intro, save",
        "Noor takes over from Lee on the shift doc, change the name everywhere but don't save",
        "Noor takes over from Lee on the shift doc, change the name everywhere and send it then save",
        "If Noor takes over from Lee on the shift doc, swap the name everywhere then save",
        "Noor or Bo takes over from Lee in the shift doc, change the name everywhere and save",
        "she takes over from Lee in the shift doc, change the name everywhere then save",
        "Lee is taking over from Lee in the shift doc, change the name everywhere then save",
        "Noor takes over from Mo on the shift doc, change the name everywhere and save",
        "Noor takes over from Lee in the shift doc, swap the name everywhere and save as final.txt",
        "Noor takes over from Lee in the shifts doc, swap the name everywhere and save",
    ] {
        let (s, win, llm) = harness(
            doc("shift.txt", "Owner: Lee. Ask Alex."),
            PilotConfig::default(),
        );
        let out = drive(&s.ctx, &win, &goal(request), &NoHost).await;
        assert!(
            matches!(out.end, DriveEnd::Asked(_) | DriveEnd::Stopped(_)),
            "{request}: {out:?}"
        );
        assert!(set_values(&s.fake).is_empty(), "{request}");
        assert!(pressed(&s.fake).is_empty(), "{request}");
        assert!(llm.requests().is_empty(), "{request}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_wrong_file_and_a_prefix_of_a_filename_do_not_authorize_a_handoff() {
    for title in ["shift-old.txt", "shift-a.txt", "shift.rtf", "unrelated.txt"] {
        let (s, win, llm) = harness(doc(title, "Owner: Lee"), PilotConfig::default());
        let task =
            goal("Noor takes over from Lee in the shift doc, swap the name everywhere and save");
        let out = drive(&s.ctx, &win, &task, &NoHost).await;
        assert!(!matches!(out.end, DriveEnd::Done { .. }), "{title}");
        assert!(llm.requests().is_empty(), "{title}");
        assert!(set_values(&s.fake).is_empty());
        assert!(pressed(&s.fake).is_empty());
    }
}

/// Hands the loop what the user typed the first time it looks for their words, and keeps
/// what it hands back unread.
#[derive(Default)]
struct Correcting {
    said: Mutex<Vec<String>>,
    unheard: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl DriveHost for Correcting {
    async fn enter(&self, _win: &WindowInfo) -> bool {
        true
    }
    fn line(&self, _text: &str) -> usize {
        0
    }
    fn line_end(&self, _i: usize, _ok: bool) {}
    fn steer(&self) -> Vec<String> {
        std::mem::take(&mut *self.said.lock().unwrap())
    }
    fn unheard(&self, words: &[String]) {
        self.unheard.lock().unwrap().extend(words.iter().cloned());
    }
}

/// Breaks if a task the edit shortcut finished ends with the user's words unread: they would
/// run as a request of their own, out of context. The loop goes on with them instead.
#[tokio::test(start_paused = true)]
async fn words_typed_while_the_shortcut_edits_make_the_loop_go_on() {
    let done = r#"{"note":"Done","actions":[],"done":true,"answer":null,"ask":null}"#;
    let (s, win, llm) = replying(
        doc("grocery-run.txt", "milk\neggs\nbread\n"),
        PilotConfig::default(),
        vec![end_turn(done)],
    );
    // The words come in while the shortcut adds the line and saves.
    let host = Correcting {
        said: Mutex::new(vec!["and honey too".into()]),
        ..Correcting::default()
    };
    let task = goal("oh and butter, stick it at the bottom of that grocery doc n save");
    let out = drive(&s.ctx, &win, &task, &host).await;

    assert_eq!(
        value_of(&s.fake, "First Text View").as_deref(),
        Some("milk\neggs\nbread\nbutter\n")
    );
    assert_eq!(pressed(&s.fake), ["cmd+s"]);
    let asked = llm.requests();
    assert_eq!(asked.len(), 1, "a plan read the words: {out:?}");
    let text: String = asked[0].1.messages[0]
        .parts
        .iter()
        .filter_map(|p| match p {
            Part::Text(t) => Some(t.as_str()),
            Part::ImagePng(_) => None,
        })
        .collect();
    assert!(text.contains("They added: and honey too"), "{text}");
    // The plan knows the shortcut did the goal as first said, so it adds only the honey.
    assert!(
        text.contains("The goal as it read before the user added to it is done."),
        "{text}"
    );
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert!(host.unheard.lock().unwrap().is_empty());
}

/// Breaks if, with no model to plan with, a task the shortcut did reads as stopped because
/// words came in: it is done, and the loop leaves the words to run as a request of their own.
#[tokio::test(start_paused = true)]
async fn with_no_model_words_typed_while_the_shortcut_edits_are_left_and_the_task_is_done() {
    let fake = Arc::new(FakeDriver::default());
    let snap = doc("grocery-run.txt", "milk\neggs\nbread\n");
    let win = snap.info.clone();
    fake.add_window(snap);
    fake.set_key_effect(win.win, "cmd+s", Effect::Confirmed);
    let s = llm_step_harness(fake, picker(&[]), PilotConfig::default(), None, None);
    s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&s.ctx.name, win.win)
        .unwrap();
    let host = Correcting {
        said: Mutex::new(vec!["and honey too".into()]),
        ..Correcting::default()
    };
    let task = goal("oh and butter, stick it at the bottom of that grocery doc n save");
    let out = drive(&s.ctx, &win, &task, &host).await;

    assert_eq!(
        value_of(&s.fake, "First Text View").as_deref(),
        Some("milk\neggs\nbread\nbutter\n")
    );
    assert_eq!(out.end, DriveEnd::Done { answer: None });
    assert_eq!(
        *host.said.lock().unwrap(),
        ["and honey too"],
        "left for the pilot"
    );
    assert!(host.unheard.lock().unwrap().is_empty());
}
