use wingsuit_pilot::spans::{COMMAND_VERBS, QUOTE_MARKERS, Span, SpanLabel, segment, segment_in};

fn cmd(t: &str) -> Span {
    Span {
        label: SpanLabel::Command,
        text: t.into(),
    }
}
fn dict(t: &str) -> Span {
    Span {
        label: SpanLabel::Dictation,
        text: t.into(),
    }
}
fn edit(t: &str) -> Span {
    Span {
        label: SpanLabel::Edit,
        text: t.into(),
    }
}

#[test]
fn pinned_lists() {
    assert_eq!(COMMAND_VERBS.len(), 42);
    assert!(COMMAND_VERBS.contains(&"archive") && COMMAND_VERBS.contains(&"forward"));
    assert!(COMMAND_VERBS.contains(&"turn") && COMMAND_VERBS.contains(&"open"));
    assert_eq!(
        QUOTE_MARKERS,
        &[
            "that",
            "saying",
            "to say",
            "the message",
            "the text",
            "with the text"
        ]
    );
}

#[test]
fn write_that_and_then_send() {
    assert_eq!(
        segment("Write to Dana that I'm late, and then send it"),
        vec![cmd("Write to Dana"), dict("I'm late"), cmd("send it")]
    );
}

#[test]
fn reply_that_and_send_then_update() {
    assert_eq!(
        segment("reply to Dana that I'm in and send it, then update the Q4 totals"),
        vec![
            cmd("reply to Dana"),
            dict("I'm in"),
            cmd("send it"),
            cmd("update the Q4 totals")
        ]
    );
}

#[test]
fn plain_command() {
    assert_eq!(segment("open the Q4 sheet"), vec![cmd("open the Q4 sheet")]);
}

#[test]
fn plain_dictation() {
    assert_eq!(segment("see you Thursday"), vec![dict("see you Thursday")]);
}

#[test]
fn edit_phrase_is_edit() {
    assert_eq!(
        segment("make that a colon"),
        vec![edit("make that a colon")]
    );
    assert_eq!(segment("delete that"), vec![edit("delete that")]);
    assert_eq!(segment("scratch that"), vec![edit("scratch that")]);
    assert_eq!(segment("new line"), vec![edit("new line")]);
}

#[test]
fn empty_and_blank_input() {
    assert!(segment("").is_empty());
    assert!(segment("   ").is_empty());
}

#[test]
fn connectors_are_case_insensitive_and_dropped() {
    assert_eq!(
        segment("open Mail Then open Notes"),
        vec![cmd("open Mail"), cmd("open Notes")]
    );
    assert_eq!(
        segment("open Mail; open Notes"),
        vec![cmd("open Mail"), cmd("open Notes")]
    );
    assert_eq!(
        segment("open Mail and then open Notes"),
        vec![cmd("open Mail"), cmd("open Notes")]
    );
}

#[test]
fn and_or_comma_splits_only_before_a_command_verb() {
    assert_eq!(
        segment("go to Mail and open the Q4 sheet"),
        vec![cmd("go to Mail"), cmd("open the Q4 sheet")]
    );
    assert_eq!(
        segment("go to Mail, open the Q4 sheet"),
        vec![cmd("go to Mail"), cmd("open the Q4 sheet")]
    );
    assert_eq!(segment("Dana and Kev"), vec![dict("Dana and Kev")]);
    assert_eq!(
        segment("lunch, then Thursday"),
        vec![dict("lunch"), dict("Thursday")]
    );
}

#[test]
fn trailing_comma_before_split_is_trimmed() {
    assert_eq!(
        segment("write to Dana that I'm late, and send it"),
        vec![cmd("write to Dana"), dict("I'm late"), cmd("send it")]
    );
}

#[test]
fn every_quote_marker_splits() {
    assert_eq!(
        segment("type saying hello there"),
        vec![cmd("type"), dict("hello there")]
    );
    assert_eq!(segment("tell nobody"), vec![dict("tell nobody")]);
    assert_eq!(
        segment("write the message see you soon"),
        vec![cmd("write"), dict("see you soon")]
    );
    assert_eq!(
        segment("type the text hello"),
        vec![cmd("type"), dict("hello")]
    );
    assert_eq!(
        segment("write with the text hello"),
        vec![cmd("write"), dict("hello")]
    );
    assert_eq!(
        segment("reply to Dana to say I'm late"),
        vec![cmd("reply to Dana"), dict("I'm late")]
    );
}

#[test]
fn marker_needs_a_word_after_it() {
    assert_eq!(
        segment("write to Dana that"),
        vec![cmd("write to Dana that")]
    );
}

#[test]
fn marker_only_splits_command_clauses() {
    assert_eq!(
        segment("I told her that I'm late"),
        vec![dict("I told her that I'm late")]
    );
}

#[test]
fn marker_must_be_a_whole_word() {
    assert_eq!(
        segment("open the thatcher file"),
        vec![cmd("open the thatcher file")]
    );
}

#[test]
fn edits_inside_a_chain() {
    assert_eq!(
        segment("write to Dana that hello, then new line"),
        vec![cmd("write to Dana"), dict("hello"), edit("new line")]
    );
}

#[test]
fn demonstrative_after_verb_stays_in_the_command() {
    assert_eq!(segment("delete that file"), vec![cmd("delete that file")]);
    assert_eq!(segment("send that to Dana"), vec![cmd("send that to Dana")]);
    assert_eq!(
        segment("delete the message from Dana"),
        vec![cmd("delete the message from Dana")]
    );
    assert_eq!(
        segment("copy the text into Notes"),
        vec![cmd("copy the text into Notes")]
    );
}

#[test]
fn later_marker_still_splits_after_a_demonstrative() {
    assert_eq!(
        segment("send that to Dana saying hi"),
        vec![cmd("send that to Dana"), dict("hi")]
    );
}

#[test]
fn dictation_introducing_verbs_still_split_on_that() {
    assert_eq!(
        segment("write that I'm late"),
        vec![cmd("write"), dict("I'm late")]
    );
    assert_eq!(
        segment("type that hello there"),
        vec![cmd("type"), dict("hello there")]
    );
    assert_eq!(
        segment("write the message I'm late"),
        vec![cmd("write"), dict("I'm late")]
    );
}

#[test]
fn archive_and_forward_are_commands() {
    assert_eq!(
        segment("reply to Priya saying see you Thursday, and then archive this email"),
        vec![
            cmd("reply to Priya"),
            dict("see you Thursday"),
            cmd("archive this email")
        ]
    );
    assert_eq!(segment("forward it to Sam"), vec![cmd("forward it to Sam")]);
}

#[test]
fn an_edit_at_the_end_of_dictation_splits_off() {
    assert_eq!(
        segment("thanks for dinner scratch that"),
        vec![dict("thanks for dinner"), edit("scratch that")]
    );
    assert_eq!(
        segment("hi Dana make that a comma"),
        vec![dict("hi Dana"), edit("make that a comma")]
    );
    assert_eq!(
        segment("we ship on the first capitalize that"),
        vec![dict("we ship on the first"), edit("capitalize that")]
    );
    assert_eq!(
        segment("thanks again for the help delete that"),
        vec![dict("thanks again for the help"), edit("delete that")]
    );
    assert_eq!(
        segment("see you there delete the last word"),
        vec![dict("see you there"), edit("delete the last word")]
    );
}

#[test]
fn layout_and_punctuation_edits_split_inside_dictation() {
    assert_eq!(
        segment("I'm running late new line please start without me"),
        vec![
            dict("I'm running late"),
            edit("new line"),
            dict("please start without me")
        ]
    );
    assert_eq!(
        segment("see you Friday new paragraph next week we plan the launch"),
        vec![
            dict("see you Friday"),
            edit("new paragraph"),
            dict("next week we plan the launch")
        ]
    );
    assert_eq!(
        segment("dear Sam add a colon the plan is ready"),
        vec![
            dict("dear Sam"),
            edit("add a colon"),
            dict("the plan is ready")
        ]
    );
}

#[test]
fn change_x_to_y_inside_dictation_needs_x_to_be_the_last_word() {
    assert_eq!(
        segment("the call is on Tuesday change Tuesday to Thursday"),
        vec![
            dict("the call is on Tuesday"),
            edit("change Tuesday to Thursday")
        ]
    );
    assert_eq!(
        segment("we may change plans to Friday"),
        vec![dict("we may change plans to Friday")]
    );
}

#[test]
fn an_edit_after_a_quote_marker_splits_too() {
    assert_eq!(
        segment("write to Dana that I'm late scratch that"),
        vec![cmd("write to Dana"), dict("I'm late"), edit("scratch that")]
    );
}

#[test]
fn edit_words_that_are_part_of_the_sentence_stay_dictation() {
    for text in [
        "you should delete that",
        "I told her to scratch that",
        "we need a new line of products",
        "the new paragraph reads well",
        "please don't capitalize that",
        "I can make that a habit",
    ] {
        assert_eq!(segment(text), vec![dict(text)], "{text}");
    }
}

#[test]
fn the_spans_eval_rows_match() {
    // A regression floor for `evals/spans/spans.jsonl`. New rows that fail mean: tune
    // `segment`, or lower this floor with a ruling in the build ledger.
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../evals/spans/spans.jsonl");
    let text = std::fs::read_to_string(path).unwrap();
    let key = |l: SpanLabel| match l {
        SpanLabel::Command => "command",
        SpanLabel::Dictation => "dictation",
        SpanLabel::Edit => "edit",
    };
    let (mut n, mut ok, mut misses) = (0, 0, Vec::new());
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let want: Vec<(String, String)> = row["spans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                (
                    s["label"].as_str().unwrap().to_string(),
                    s["text"].as_str().unwrap().trim().to_lowercase(),
                )
            })
            .collect();
        let utterance = row["text"].as_str().unwrap();
        let got: Vec<(String, String)> = segment(utterance)
            .into_iter()
            .map(|s| (key(s.label).to_string(), s.text.trim().to_lowercase()))
            .collect();
        n += 1;
        if want == got {
            ok += 1;
        } else {
            misses.push(utterance.to_string());
        }
    }
    assert!(ok * 100 >= n * 95, "{ok}/{n} match; misses: {misses:#?}");
}

/// The apps running in these tests.
fn running(clause: &str) -> bool {
    let clause = clause.to_lowercase();
    ["spotify", "slack"].iter().any(|app| clause.contains(app))
}

/// QA 2026-12-16 (s12): a reason said before a command, naming a running app, is that
/// command's context: one command, so the app and the words both reach the step.
#[test]
fn a_reason_naming_an_app_joins_the_command_after_it() {
    for said in [
        "spotify's kinda loud, knock it down a notch",
        "spotify's too quiet, bump it up",
        "ugh, spotify is so loud, turn it down",
        "spotify's kinda loud, can you knock it down a notch",
        "slack is being noisy, quit it",
    ] {
        assert_eq!(segment_in(said, running), vec![cmd(said)], "{said}");
    }
    assert_eq!(
        segment_in("spotify's loud, turn it down and then open Notes", running),
        vec![cmd("spotify's loud, turn it down"), cmd("open Notes")]
    );
}

/// Live 2026-12-18: "in TextEdit, change milk to oat milk in the list" left "in TextEdit" as
/// dictation, typed into the document over its title. A change said for a named, running app is
/// a command in that app, never an edit of the last dictation with the app's name typed first.
#[test]
fn a_change_said_for_a_named_app_is_one_command_in_it() {
    for said in [
        "in slack, change hi to hello in the message",
        "in spotify, change jazz to rock in the search",
    ] {
        assert_eq!(segment_in(said, running), vec![cmd(said)], "{said}");
    }
    // With no app named, a change is still an edit of what was said.
    assert_eq!(
        segment_in("change hi to hello", running),
        vec![edit("change hi to hello")]
    );
}

/// The rule is narrow: no app named, a verb in the clause, no command after it, or a long
/// sentence, and the words are split as before.
#[test]
fn only_a_short_reason_naming_an_app_joins() {
    for said in [
        "the meeting's kinda long, see you at five",
        "see you at five",
        "spotify's kinda loud",
        "spotify's kinda loud, see you at five",
        "the playlist is loud, open Notes",
        "open spotify, turn it down",
        "I was on spotify all night with the new record on repeat, send it",
    ] {
        assert_eq!(segment_in(said, running), segment(said), "{said}");
    }
}

#[test]
fn a_period_only_joins_a_volume_preamble_to_a_volume_order() {
    let said = "spotify's kinda loud. Knock it down a notch.";
    assert_eq!(segment_in(said, running), vec![cmd(said)]);
    assert_eq!(segment(said), vec![dict(said)]);
    for said in [
        "spotify's kinda loud. Tell me what you think.",
        "spotify's kinda loud. Delete this file.",
        "spotify's kinda loud. Turn it down when you get home.",
        "I was on spotify. Open Notes.",
        "I need more time. Knock it down a notch.",
        "write to Dana that spotify's kinda loud. Knock it down.",
    ] {
        assert_eq!(segment_in(said, running), segment(said), "{said}");
    }
}

#[test]
fn only_an_explicit_reversal_of_a_named_apps_volume_becomes_a_second_command() {
    let said = "turn spotify down a notch… nah wait, put it back up";
    assert_eq!(
        segment_in(said, running),
        vec![cmd("turn spotify down a notch"), cmd("Volume Up")]
    );
    assert_eq!(segment(said), vec![cmd(said)]);
    for said in [
        "put it back up",
        "turn spotify down a notch… nah wait, put it back down",
        "turn spotify down a notch… nah wait, don't put it back up",
        "turn the font down a notch… nah wait, put it back up",
        "write to Dana that turn spotify down a notch… nah wait, put it back up",
    ] {
        assert_eq!(segment_in(said, running), segment(said), "{said}");
    }
}

#[test]
fn volume_and_switch_orders_are_commands() {
    for said in [
        "knock it down a notch",
        "bump it up",
        "bump the volume up",
        "crank it",
        "lower it",
        "make spotify quieter",
        "make it a bit louder",
        "make the music softer",
        "flip shuffle on spotify will ya",
        "toggle shuffle",
    ] {
        assert_eq!(segment(said), vec![cmd(said)], "{said}");
    }
}

/// Words that only look like those orders stay dictation.
#[test]
fn look_alikes_stay_dictation() {
    for said in [
        "knock on wood",
        "bump into Dana at five",
        "lower your expectations",
        "make sure you speak louder",
        "make me a sandwich",
        "flip side of the coin",
    ] {
        assert_eq!(segment(said), vec![dict(said)], "{said}");
    }
}
