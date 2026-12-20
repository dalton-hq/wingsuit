//! What counts down before it lands. The model marks the actions of its turn that send, delete,
//! pay, post or can't be undone, in any language; the rule floor (risky words and chords) still
//! counts down what it misses, and nothing is refused for words the person did not say.

use wingsuit_pilot::drive::{TurnAnswer, parse_turn};
use wingsuit_pilot::risk::RiskCategory;
use wingsuit_trace::names;

use super::*;

/// `turn`, with actions marked as risky: (the action's place in the turn, its kind).
fn marked(note: &str, actions: Vec<serde_json::Value>, risky: &[(i64, &str)]) -> serde_json::Value {
    let mut t = turn(note, actions, false);
    t["risky"] = risky
        .iter()
        .map(|(action, kind)| json!({"action": action, "kind": kind}))
        .collect();
    t
}

fn done() -> Turn {
    says(turn("Done", vec![], true))
}

/// The countdowns that started, as their categories.
fn countdowns(h: &Harness) -> Vec<String> {
    marks_named(&h.s.sink, names::CONFIRM_START)
        .iter()
        .map(|s| s.attrs["category"].as_str().unwrap().to_string())
        .collect()
}

/// Mail with one more button, named in another language.
fn mail_with_button(h: &Harness, label: &str) {
    let mut w = mail();
    w.elements.push(el(6, "AXButton", label, r(500.0, 20.0)));
    h.s.fake.add_window(w);
}

/// A turn that clicks the control labelled `label`, marked or not.
fn click_on(label: &'static str, risky: &'static [(i64, &'static str)]) -> Turn {
    Box::new(move |seen: &str| {
        let n = n_of(seen, label);
        marked("Clicking", vec![act(json!({"do": "click", "n": n}))], risky).to_string()
    })
}

async fn run(h: &Harness, win: &WindowInfo, said: &str) -> DriveEnd {
    drive(&h.s.ctx, win, &goal(said), h.host.as_ref()).await.end
}

/// Closing, quitting and undoing count down, whatever the person's words: never refused for a
/// word they did not say, in any language.
#[tokio::test(start_paused = true)]
async fn close_quit_and_undo_keys_count_down_and_are_never_refused() {
    for said in ["get back to Dana about lunch", "mach das Fenster zu"] {
        for keys in ["cmd+w", "cmd+q", "cmd+z", "⌘W", "cmd+shift+w", "command+q"] {
            let llm = ScriptLlm::new(vec![
                says(turn(
                    "Pressing",
                    vec![act(json!({"do": "key", "keys": keys}))],
                    false,
                )),
                done(),
            ]);
            let h = harness(PilotConfig::default(), llm, vec![]);
            run(&h, &notes_win(), said).await;
            assert_eq!(pressed(&h.s.fake), [keys], "{said}");
            assert_eq!(countdowns(&h), ["other"], "{said}: {keys}");
        }
    }
}

/// A stop during that countdown keeps the window open.
#[tokio::test(start_paused = true)]
async fn a_stop_in_the_countdown_keeps_the_window_open() {
    let llm = ScriptLlm::new(vec![says(turn(
        "Closing",
        vec![act(json!({"do": "key", "keys": "cmd+w"}))],
        false,
    ))]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    let (ctx, host) = (h.s.ctx.clone(), h.host.clone());
    let run =
        tokio::spawn(
            async move { drive(&ctx, &notes_win(), &goal("close it"), host.as_ref()).await },
        );
    until(|| confirms(&h.s.ui) == 1).await;
    h.s.ctx.cancel.cancel();
    assert_eq!(run.await.unwrap().end, DriveEnd::Cancelled);
    assert!(pressed(&h.s.fake).is_empty());
}

/// Keys are judged by the menu command they stand for in this app: a chord the floor does not
/// know counts down when its command is risky, and ⌘K that only adds a link does not.
#[tokio::test(start_paused = true)]
async fn a_chord_is_judged_by_its_menu_command() {
    for (path, shortcut, keys, counts) in [
        (
            ["Mailbox", "Erase Deleted Items…"],
            "⇧⌘K",
            "cmd+shift+k",
            vec!["delete"],
        ),
        (["Format", "Add Link…"], "⌘K", "cmd+k", vec![]),
        (
            ["Ablage", "In den Papierkorb legen"],
            "⌘⌫",
            "cmd+backspace",
            vec!["delete"],
        ),
    ] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Pressing",
                vec![act(json!({"do": "key", "keys": keys}))],
                false,
            )),
            done(),
        ]);
        let h = harness(
            PilotConfig::default(),
            llm,
            vec![menu(&path, Some(shortcut))],
        );
        run(&h, &mail_win(), "which macos am i on").await;
        assert_eq!(pressed(&h.s.fake), [keys]);
        assert_eq!(countdowns(&h), counts, "{path:?}");
    }
}

/// A menu command is judged by its own shortcut too: titles in another language say nothing to
/// a word list, and ⌘Q quits in all of them.
#[tokio::test(start_paused = true)]
async fn a_menu_command_is_judged_by_its_shortcut_too() {
    for (path, shortcut, counts) in [
        (["Notizen", "Notizen beenden"], Some("⌘Q"), vec!["other"]),
        (
            ["Ablage", "In den Papierkorb legen"],
            Some("⌘⌫"),
            vec!["delete"],
        ),
        (["Ablage", "Neue Notiz"], Some("⌘N"), vec![]),
        (["File", "Close All"], None, vec!["other"]),
    ] {
        let llm = ScriptLlm::new(vec![
            says(turn(
                "Pressing",
                vec![act(json!({"do": "menu", "path": path}))],
                false,
            )),
            done(),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![menu(&path, shortcut)]);
        run(&h, &notes_win(), "räum auf").await;
        assert_eq!(h.menus.pressed.lock().unwrap().len(), 1, "{path:?}");
        assert_eq!(countdowns(&h), counts, "{path:?}");
    }
}

/// A button no word list knows counts down once the model marks it, as the kind it says, so the
/// person's own choice of what to confirm holds in every language.
#[tokio::test(start_paused = true)]
async fn an_action_the_model_marks_counts_down_whatever_its_label() {
    let cfg = |kinds: &[RiskCategory]| PilotConfig {
        confirm: kinds.iter().copied().collect(),
        ..PilotConfig::default()
    };
    let all = &RiskCategory::ALL[..];
    let no_send = &[RiskCategory::Delete, RiskCategory::Pay, RiskCategory::Post][..];
    for (risky, confirm, counts) in [
        (&[(1, "send")][..], all, vec!["send"]),
        (&[][..], all, vec![]),
        // Sends need no countdown in this person's settings.
        (&[(1, "send")][..], no_send, vec![]),
        (&[(1, "other")][..], no_send, vec!["other"]),
        // A kind Wingsuit does not know is still a mark.
        (&[(1, "irreversible")][..], no_send, vec!["other"]),
    ] {
        let llm = ScriptLlm::new(vec![click_on("Absenden", risky), done()]);
        let h = harness(cfg(confirm), llm, vec![]);
        mail_with_button(&h, "Absenden");
        run(&h, &mail_win(), "schick es ab").await;
        assert_eq!(clicks(&h.s.fake).len(), 1, "{risky:?}");
        assert_eq!(countdowns(&h), counts, "{risky:?}");
    }
}

/// The model's marks only add: "Send" counts down with no mark, and a mark of another kind
/// keeps the countdown where the settings skip sends.
#[tokio::test(start_paused = true)]
async fn a_mark_never_lowers_the_floor() {
    for (risky, confirm, counts) in [
        (&[][..], &RiskCategory::ALL[..], vec!["send"]),
        (&[(1, "send")][..], &[][..], vec![]),
        (&[(1, "pay")][..], &[][..], vec!["other"]),
    ] {
        let llm = ScriptLlm::new(vec![click_on("Send", risky), done()]);
        let cfg = PilotConfig {
            confirm: confirm.iter().copied().collect(),
            ..PilotConfig::default()
        };
        let h = harness(cfg, llm, vec![]);
        run(&h, &mail_win(), "send it").await;
        assert_eq!(clicks(&h.s.fake).len(), 1, "{risky:?}");
        assert_eq!(countdowns(&h), counts, "{risky:?}");
    }
}

/// The mark is the action's place in the turn, and only that action waits.
#[tokio::test(start_paused = true)]
async fn only_the_marked_action_of_a_batch_counts_down() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let click = |label| act(json!({"do": "click", "n": n_of(seen, label)}));
            marked(
                "Filing it",
                vec![click("Flag"), click("Ablegen"), click("Save")],
                &[(2, "other")],
            )
            .to_string()
        }),
        done(),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    mail_with_button(&h, "Ablegen");
    run(&h, &mail_win(), "leg es ab").await;
    assert_eq!(clicks(&h.s.fake).len(), 3);
    let marks = marks_named(&h.s.sink, names::CONFIRM_START);
    assert_eq!(marks.len(), 1);
    assert_eq!(marks[0].attrs["label"], "Ablegen");
}

/// A mark that names no action of its turn (counted from 0, or an element's number) is never
/// lost: every action of the turn counts down.
#[tokio::test(start_paused = true)]
async fn a_mark_that_names_no_action_covers_the_whole_turn() {
    for stray in [0, 14] {
        let llm = ScriptLlm::new(vec![
            Box::new(move |seen: &str| {
                let n = n_of(seen, "Absenden");
                marked(
                    "Sending",
                    vec![act(json!({"do": "click", "n": n}))],
                    &[(stray, "send")],
                )
                .to_string()
            }),
            done(),
        ]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        mail_with_button(&h, "Absenden");
        run(&h, &mail_win(), "schick es ab").await;
        assert_eq!(countdowns(&h), ["send"], "{stray}");
    }
}

/// A spot in the picture has no label to judge: marked, it counts down before the click, and a
/// stop keeps it from landing.
#[tokio::test(start_paused = true)]
async fn a_marked_click_at_a_spot_counts_down() {
    let spot = |risky: &[(i64, &str)]| {
        says(marked(
            "Clicking the drawn button",
            vec![act(json!({"do": "click", "at": [20, 20]}))],
            risky,
        ))
    };
    for (risky, counts) in [(&[(1, "pay")][..], vec!["pay"]), (&[][..], vec![])] {
        let h = mouse_harness_on(ScriptLlm::new(vec![look(), spot(risky), done()]));
        run(&h, &mail_win(), "buy the blue one").await;
        assert_eq!(mouse_clicks(&h.s.fake).len(), 1, "{risky:?}");
        assert_eq!(countdowns(&h), counts, "{risky:?}");
    }
    let h = mouse_harness_on(ScriptLlm::new(vec![look(), spot(&[(1, "pay")])]));
    let (ctx, host) = (h.s.ctx.clone(), h.host.clone());
    let run = tokio::spawn(async move {
        drive(&ctx, &mail_win(), &goal("buy the blue one"), host.as_ref()).await
    });
    until(|| !countdowns(&h).is_empty()).await;
    h.s.ctx.cancel.cancel();
    assert_eq!(run.await.unwrap().end, DriveEnd::Cancelled);
    assert!(mouse_clicks(&h.s.fake).is_empty());
}

/// A risky control that answers only a real mouse counts down before the lent mouse clicks it,
/// marked by the model or known to the floor. A stop then keeps the mouse where it is.
#[tokio::test(start_paused = true)]
async fn a_risky_click_with_the_mouse_counts_down_first() {
    let by_mouse = |label: &'static str, risky: &'static [(i64, &'static str)]| -> Turn {
        Box::new(move |seen: &str| {
            let n = n_of(seen, label);
            let click = act(json!({"do": "click", "n": n, "how": "mouse"}));
            marked("Clicking", vec![click], risky).to_string()
        })
    };
    for (label, risky, counts) in [
        ("Flag", &[(1, "post")][..], vec!["post"]),
        ("Send", &[][..], vec!["send"]),
        ("Flag", &[][..], vec![]),
    ] {
        let h = mouse_harness_on(ScriptLlm::new(vec![look(), by_mouse(label, risky), done()]));
        run(&h, &mail_win(), "do it").await;
        assert_eq!(mouse_clicks(&h.s.fake).len(), 1, "{label} {risky:?}");
        assert_eq!(countdowns(&h), counts, "{label} {risky:?}");
    }
    let h = mouse_harness_on(ScriptLlm::new(vec![look(), by_mouse("Send", &[])]));
    let (ctx, host) = (h.s.ctx.clone(), h.host.clone());
    let run =
        tokio::spawn(
            async move { drive(&ctx, &mail_win(), &goal("send it"), host.as_ref()).await },
        );
    until(|| !countdowns(&h).is_empty()).await;
    h.s.ctx.cancel.cancel();
    assert_eq!(run.await.unwrap().end, DriveEnd::Cancelled);
    assert!(mouse_clicks(&h.s.fake).is_empty());
}

/// Opening an address can itself do something ("unsubscribe", "confirm"): marked, the page
/// waits for the countdown.
#[tokio::test(start_paused = true)]
async fn a_marked_address_counts_down_before_it_opens() {
    let open = json!({"do": "go", "url": "https://example.com/unsubscribe", "front": false});
    let llm = ScriptLlm::new(vec![
        says(marked("Unsubscribing", vec![act(open)], &[(1, "other")])),
        done(),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    run(&h, &mail_win(), "get me off this list").await;
    assert_eq!(countdowns(&h), ["other"]);
    let bar = bars_of(&h)
        .into_iter()
        .find(|b| b.countdown_ms.is_some())
        .unwrap();
    assert!(bar.text.contains("example.com/unsubscribe"), "{}", bar.text);
}

/// Wingsuit's own confirm line names the action and its target as the app writes it.
#[tokio::test(start_paused = true)]
async fn the_countdown_says_what_lands() {
    for (label, risky, says_so) in [
        ("Absenden", &[(1, "send")][..], "Clicking Absenden in 3 s"),
        ("Send", &[][..], "Sending in 3 s"),
    ] {
        let h = harness(
            PilotConfig::default(),
            ScriptLlm::new(vec![click_on(label, risky), done()]),
            vec![],
        );
        if label != "Send" {
            mail_with_button(&h, label);
        }
        run(&h, &mail_win(), "go").await;
        let bar = bars_of(&h)
            .into_iter()
            .find(|b| b.countdown_ms.is_some())
            .unwrap();
        assert_eq!(bar.text, says_so);
    }
    let h = harness(
        PilotConfig::default(),
        ScriptLlm::new(vec![
            says(turn(
                "Closing",
                vec![act(json!({"do": "key", "keys": "cmd+w"}))],
                false,
            )),
            done(),
        ]),
        vec![menu(&["Ablage", "Fenster schließen"], Some("cmd+w"))],
    );
    run(&h, &notes_win(), "go").await;
    let bar = bars_of(&h)
        .into_iter()
        .find(|b| b.countdown_ms.is_some())
        .unwrap();
    assert!(bar.text.contains("Fenster schließen"), "{}", bar.text);
}

// ---------------------------------------------------------------- the answer's shape

fn risky_of(v: serde_json::Value) -> Vec<(u32, RiskCategory)> {
    let mut t = turn("x", vec![act(json!({"do": "wait"}))], false);
    t["risky"] = v;
    let TurnAnswer { risky, .. } = parse_turn(&t.to_string()).unwrap();
    risky.iter().map(|r| (r.action, r.kind)).collect()
}

/// Marks are read leniently, and never dropped: a model that writes bare numbers still marked
/// those actions, as risky in a way that always counts down.
#[test]
fn marks_are_read_leniently() {
    assert_eq!(
        risky_of(json!([{"action": 2, "kind": "Pay"}])),
        [(2, RiskCategory::Pay)]
    );
    assert_eq!(
        risky_of(json!([1, "3"])),
        [(1, RiskCategory::Other), (3, RiskCategory::Other)]
    );
    assert_eq!(
        risky_of(json!([{"action": 1, "kind": null}])),
        [(1, RiskCategory::Other)]
    );
    // Unreadable: 0 names no action, so the whole turn counts down.
    assert_eq!(
        risky_of(json!([{"kind": "send"}])),
        [(0, RiskCategory::Send)]
    );
    assert!(risky_of(json!(null)).is_empty());
    assert!(risky_of(json!([])).is_empty());
}

/// Both schemas ask for the marks on every turn, with the kinds the settings know.
#[test]
fn both_schemas_ask_for_the_marks() {
    let local: serde_json::Value =
        serde_json::from_str(include_str!("../../src/prompts/drive-local.json")).unwrap();
    for (name, schema) in [
        ("cloud", wingsuit_pilot::drive::drive_schema()),
        ("local", local),
    ] {
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("risky")),
            "{name}"
        );
        let kinds = &schema["properties"]["risky"]["items"]["properties"]["kind"]["enum"];
        assert_eq!(
            kinds,
            &json!(["send", "delete", "pay", "post", "other"]),
            "{name}"
        );
    }
}

/// Both prompts say what to mark.
#[test]
fn both_prompts_teach_the_marks() {
    use wingsuit_pilot::drive::{DRIVE_PROMPT, LOCAL_DRIVE_PROMPT};
    for prompt in [DRIVE_PROMPT, LOCAL_DRIVE_PROMPT] {
        assert!(prompt.contains("risky"), "{prompt}");
        assert!(!prompt.contains("are refused unless"), "{prompt}");
    }
}
