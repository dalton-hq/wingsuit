//! Question bundles (pinned copy), state text, and decision parsing.

use serde_json::json;
use std::collections::BTreeMap;
use wingsuit_decide::bundles::{pick_questions, quick_questions, state_text};
use wingsuit_decide::decision::{
    ActionKind, Pick, QuickAnswers, SpeechKind, parse_pick, parse_quick,
};
use wingsuit_decide::{Answer, DecideError, Question, SystemOneResponse};

fn keys(q: &BTreeMap<String, Question>) -> Vec<&str> {
    q.keys().map(String::as_str).collect()
}

fn titles(t: &[&str]) -> Vec<String> {
    t.iter().map(|s| s.to_string()).collect()
}

fn choice(best: &str, probs: &[(&str, f32)]) -> Answer {
    Answer::Choice {
        best: best.into(),
        probs: probs.iter().map(|(k, p)| (k.to_string(), *p)).collect(),
    }
}

fn quick_resp(risk_best: u32) -> SystemOneResponse {
    SystemOneResponse {
        answers: BTreeMap::from([
            ("for_me".to_string(), Answer::Noul { yes: 0.8 }),
            (
                "kind".to_string(),
                choice(
                    "dictation",
                    &[
                        ("chatter", 0.05),
                        ("command", 0.1),
                        ("dictation", 0.7),
                        ("edit", 0.1),
                        ("question", 0.05),
                    ],
                ),
            ),
            ("still_talking".to_string(), Answer::Noul { yes: 0.2 }),
            (
                "risk".to_string(),
                Answer::Score {
                    best: risk_best,
                    probs: vec![0.1, 0.1, 0.1, 0.1, 0.6],
                },
            ),
        ]),
        server_ms: Some(12.0),
    }
}

#[test]
fn quick_has_four_keys_without_windows() {
    // No titles, one title, or the same title twice: there is nothing to choose between.
    for t in [titles(&[]), titles(&["Inbox"]), titles(&["Inbox", "Inbox"])] {
        assert_eq!(
            keys(&quick_questions(&t)),
            ["for_me", "kind", "risk", "still_talking"],
            "{t:?}"
        );
    }
}

#[test]
fn quick_copy_is_pinned() {
    let expected = json!({
        "for_me": {
            "type": "noul",
            "instructions": "Is the user talking to the computer assistant (giving it a command, dictating text, or asking it something), rather than to another person or to themselves?"
        },
        "kind": {
            "type": "choice",
            "instructions": "What kind of speech is this?",
            "criteria": {
                "command": "An instruction to operate the computer",
                "dictation": "Words the user wants typed exactly as said",
                "edit": "A correction to text just dictated, like 'make that a colon' or 'delete that'",
                "question": "A question for the assistant, such as how to do something",
                "chatter": "Talk not meant for the assistant"
            }
        },
        "still_talking": {
            "type": "noul",
            "instructions": "Is the user's sentence unfinished, so more words are likely coming?"
        },
        "risk": {
            "type": "score",
            "instructions": "How bad would it be if this request were carried out by mistake?",
            "criteria": ["Nothing changes", "Easily undone", "Changes something", "Hard to undo",
                         "Sends, deletes, pays or posts"]
        }
    });
    assert_eq!(
        serde_json::to_value(quick_questions(&[])).unwrap(),
        expected
    );
}

#[test]
fn quick_matches_the_local_speech_filter() {
    let speech: serde_json::Value = serde_json::from_str(include_str!(
        "../../../models/speech/weights/questions.json"
    ))
    .unwrap();
    assert_eq!(serde_json::to_value(quick_questions(&[])).unwrap(), speech);
}

#[test]
fn quick_adds_window_with_two_titles() {
    let t = titles(&["Inbox – 12 unread", "Re: Q4 totals"]);
    let q = quick_questions(&t);
    assert_eq!(
        keys(&q),
        ["for_me", "kind", "risk", "still_talking", "window"]
    );
    assert_eq!(
        serde_json::to_value(&q["window"]).unwrap(),
        json!({
            "type": "choice",
            "instructions": "Which window is the user talking about?",
            "criteria": {"Inbox – 12 unread": "Inbox – 12 unread", "Re: Q4 totals": "Re: Q4 totals"}
        })
    );
}

#[test]
fn pick_element_criteria_are_lines() {
    let options = BTreeMap::from([
        ("1".to_string(), "button \"Get Mail\" · toolbar".to_string()),
        (
            "2".to_string(),
            "button \"New Message\" · toolbar".to_string(),
        ),
        (
            "17".to_string(),
            "row \"Anna Chen — Q4 totals draft — 9:41 AM\" · message list".to_string(),
        ),
    ]);
    let q = pick_questions(&options);
    assert_eq!(keys(&q), ["action", "element"]);
    assert_eq!(
        q["element"],
        Question::Choice {
            instructions: "Which numbered on-screen element should be acted on?".into(),
            // 1, 2, 17: numeric order, not the lexicographic 1, 17, 2.
            criteria: vec![
                ("1".to_string(), "button \"Get Mail\" · toolbar".to_string()),
                (
                    "2".to_string(),
                    "button \"New Message\" · toolbar".to_string()
                ),
                (
                    "17".to_string(),
                    "row \"Anna Chen — Q4 totals draft — 9:41 AM\" · message list".to_string(),
                ),
            ]
            .into(),
        }
    );
    assert_eq!(
        serde_json::to_value(&q["action"]).unwrap(),
        json!({
            "type": "choice",
            "instructions": "What should be done with it?",
            "criteria": {
                "click": "Press or click it",
                "type": "Type text into it",
                "scroll": "Scroll it",
                "open": "Open an app, file or window",
                "select": "Select or choose it",
                "drag": "Drag it somewhere",
                "shortcut": "Use a keyboard shortcut"
            }
        })
    );

    // No elements: only the action is asked.
    assert_eq!(keys(&pick_questions(&BTreeMap::new())), ["action"]);
}

#[test]
fn state_text_format_exact() {
    assert_eq!(
        state_text(
            "archive the email from Anna",
            "App: Mail — window \"Inbox – 12 unread\"\nFocused: row \"Anna Chen\""
        ),
        "User said: \"archive the email from Anna\"\nScreen:\nApp: Mail — window \"Inbox – 12 unread\"\nFocused: row \"Anna Chen\""
    );
}

#[test]
fn parse_quick_maps_risk_index_plus_one() {
    assert_eq!(
        parse_quick(&quick_resp(4)).unwrap(),
        QuickAnswers {
            for_me: 0.8,
            kind: SpeechKind::Dictation,
            kind_conf: 0.7,
            still_talking: 0.2,
            risk: 5,
            window: None,
        }
    );
    assert_eq!(parse_quick(&quick_resp(0)).unwrap().risk, 1);

    let mut with_window = quick_resp(2);
    with_window.answers.insert(
        "window".into(),
        choice("Re: Q4 totals", &[("Inbox", 0.25), ("Re: Q4 totals", 0.75)]),
    );
    assert_eq!(
        parse_quick(&with_window).unwrap().window,
        Some(("Re: Q4 totals".to_string(), 0.75))
    );
}

#[test]
fn parse_quick_rejects_bad_answers() {
    let mut missing = quick_resp(1);
    missing.answers.remove("still_talking");
    let mut unknown_kind = quick_resp(1);
    unknown_kind
        .answers
        .insert("kind".into(), choice("chit_chat", &[("chit_chat", 1.0)]));
    let mut wrong_type = quick_resp(1);
    wrong_type
        .answers
        .insert("for_me".into(), choice("yes", &[("yes", 1.0)]));
    for (what, resp) in [
        ("missing", missing),
        ("unknown kind", unknown_kind),
        ("wrong type", wrong_type),
        ("risk out of range", quick_resp(5)),
        ("risk far out of range", quick_resp(u32::MAX)),
    ] {
        match parse_quick(&resp) {
            Err(DecideError::Parse(_)) => {}
            other => panic!("{what}: {other:?}"),
        }
    }
}

#[test]
fn parse_pick_reads_element_and_action() {
    let resp = SystemOneResponse {
        answers: BTreeMap::from([
            (
                "element".to_string(),
                choice("17", &[("1", 0.1), ("17", 0.6), ("2", 0.3)]),
            ),
            (
                "action".to_string(),
                choice("click", &[("click", 0.8), ("open", 0.2)]),
            ),
        ]),
        server_ms: None,
    };
    assert_eq!(
        parse_pick(&resp).unwrap(),
        Pick {
            element_n: Some(17),
            element_conf: 0.6,
            action: ActionKind::Click,
            action_conf: 0.8,
        }
    );

    // No element question was asked (no options).
    let mut no_element = resp.clone();
    no_element.answers.remove("element");
    no_element.answers.insert(
        "action".into(),
        choice("open", &[("click", 0.1), ("open", 0.9)]),
    );
    assert_eq!(
        parse_pick(&no_element).unwrap(),
        Pick {
            element_n: None,
            element_conf: 0.0,
            action: ActionKind::Open,
            action_conf: 0.9,
        }
    );

    // Every action key maps.
    for (key, kind) in [
        ("click", ActionKind::Click),
        ("type", ActionKind::Type),
        ("scroll", ActionKind::Scroll),
        ("open", ActionKind::Open),
        ("select", ActionKind::Select),
        ("drag", ActionKind::Drag),
        ("shortcut", ActionKind::Shortcut),
    ] {
        let mut r = no_element.clone();
        r.answers
            .insert("action".into(), choice(key, &[(key, 1.0)]));
        assert_eq!(parse_pick(&r).unwrap().action, kind);
    }

    let mut bad_element = resp.clone();
    bad_element
        .answers
        .insert("element".into(), choice("Archive", &[("Archive", 1.0)]));
    let mut no_action = resp.clone();
    no_action.answers.remove("action");
    for (what, r) in [
        ("non-numeric element", bad_element),
        ("no action", no_action),
    ] {
        match parse_pick(&r) {
            Err(DecideError::Parse(_)) => {}
            other => panic!("{what}: {other:?}"),
        }
    }
}

/// The serialized `criteria` object only, so a key like `"type"` is not confused with the
/// question's own `type` field.
fn criteria_json(q: &Question) -> String {
    let json = serde_json::to_string(q).unwrap();
    json[json.find("\"criteria\":").unwrap()..].to_string()
}

/// Position of `needle` in `hay`, for asserting on serialized key order.
fn at(hay: &str, needle: &str) -> usize {
    hay.find(needle)
        .unwrap_or_else(|| panic!("`{needle}` not in {hay}"))
}

#[test]
fn element_options_go_out_in_numeric_order() {
    // 12 options: lexicographic order would be 1, 10, 11, 12, 2, 3, ...
    let options: BTreeMap<String, String> = (1..=12)
        .map(|n| (n.to_string(), format!("button {n}")))
        .collect();
    let q = pick_questions(&options);
    // Assert on the string: a parsed `Value` would sort the keys again.
    let json = serde_json::to_string(&q["element"]).unwrap();
    let positions: Vec<usize> = (1..=12).map(|n| at(&json, &format!("\"{n}\":"))).collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "options are not in numeric order: {json}"
    );
}

#[test]
fn non_numeric_element_keys_follow_the_numbers_lexicographically() {
    let options: BTreeMap<String, String> = ["b", "10", "a", "2", "1"]
        .into_iter()
        .map(|k| (k.to_string(), k.to_string()))
        .collect();
    let json = serde_json::to_string(&pick_questions(&options)["element"]).unwrap();
    let order: Vec<usize> = ["1", "2", "10", "a", "b"]
        .iter()
        .map(|k| at(&json, &format!("\"{k}\":")))
        .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{json}");
}

#[test]
fn action_and_kind_keep_their_pinned_order() {
    let q = pick_questions(&BTreeMap::new());
    let json = criteria_json(&q["action"]);
    let order: Vec<usize> = [
        "click", "type", "scroll", "open", "select", "drag", "shortcut",
    ]
    .iter()
    .map(|k| at(&json, &format!("\"{k}\":")))
    .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{json}");

    let json = criteria_json(&quick_questions(&[])["kind"]);
    let order: Vec<usize> = ["command", "dictation", "edit", "question", "chatter"]
        .iter()
        .map(|k| at(&json, &format!("\"{k}\":")))
        .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{json}");
}

#[test]
fn window_question_is_asked_for_two_to_ten_distinct_titles() {
    let many = |n: usize| -> Vec<String> { (0..n).map(|i| format!("Window {i}")).collect() };
    for (n, asked) in [(1, false), (2, true), (10, true), (11, false), (40, false)] {
        let q = quick_questions(&many(n));
        assert_eq!(q.contains_key("window"), asked, "{n} titles");
    }
    // The cap counts distinct titles, not entries.
    let mut dup = many(10);
    dup.extend(many(10));
    assert!(quick_questions(&dup).contains_key("window"));
}
