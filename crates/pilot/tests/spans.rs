use wingsuit_pilot::spans::{COMMAND_VERBS, QUOTE_MARKERS, Span, SpanLabel, segment};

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
    assert_eq!(COMMAND_VERBS.len(), 40);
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
