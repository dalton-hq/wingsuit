use wingsuit_pilot::dictation::{EditOp, apply, parse_edit};

#[test]
fn replace_last_punct_replaces_trailing() {
    assert_eq!(
        apply("Dear Dana,", &EditOp::ReplaceLastPunct(':')),
        "Dear Dana:"
    );
}

#[test]
fn replace_last_punct_appends_when_none() {
    assert_eq!(
        apply("Dear Dana", &EditOp::ReplaceLastPunct(':')),
        "Dear Dana:"
    );
    assert_eq!(apply("Really", &EditOp::ReplaceLastPunct('?')), "Really?");
}

#[test]
fn insert_punct_appends() {
    assert_eq!(apply("Dear Dana", &EditOp::InsertPunct(',')), "Dear Dana,");
    assert_eq!(apply("Dear Dana ", &EditOp::InsertPunct(',')), "Dear Dana,");
}

#[test]
fn delete_last_sentence_keeps_earlier_terminator() {
    assert_eq!(
        apply("I'm late. Sorry", &EditOp::DeleteLastSentence),
        "I'm late."
    );
    assert_eq!(
        apply("I'm late. Sorry.", &EditOp::DeleteLastSentence),
        "I'm late."
    );
    assert_eq!(
        apply("Hi! I'm late? Sorry", &EditOp::DeleteLastSentence),
        "Hi! I'm late?"
    );
}

#[test]
fn delete_last_sentence_with_one_sentence_empties() {
    assert_eq!(apply("see you Thursday", &EditOp::DeleteLastSentence), "");
    assert_eq!(apply("see you Thursday.", &EditOp::DeleteLastSentence), "");
    assert_eq!(apply("", &EditOp::DeleteLastSentence), "");
}

#[test]
fn delete_last_sentence_ignores_decimal_points() {
    assert_eq!(
        apply("It costs 3.5 dollars", &EditOp::DeleteLastSentence),
        ""
    );
}

#[test]
fn delete_last_word() {
    assert_eq!(
        apply("see you Thursday", &EditOp::DeleteLastWord),
        "see you"
    );
    assert_eq!(
        apply("see you Thursday.", &EditOp::DeleteLastWord),
        "see you"
    );
    assert_eq!(apply("Thursday", &EditOp::DeleteLastWord), "");
    assert_eq!(apply("", &EditOp::DeleteLastWord), "");
}

#[test]
fn new_line_and_paragraph() {
    assert_eq!(apply("hello", &EditOp::NewLine), "hello\n");
    assert_eq!(apply("hello", &EditOp::NewParagraph), "hello\n\n");
    assert_eq!(apply("hello ", &EditOp::NewLine), "hello\n");
}

#[test]
fn capitalize_last_word() {
    assert_eq!(
        apply("hello dana", &EditOp::CapitalizeLastWord),
        "hello Dana"
    );
    assert_eq!(
        apply("hello dana.", &EditOp::CapitalizeLastWord),
        "hello Dana."
    );
    assert_eq!(apply("", &EditOp::CapitalizeLastWord), "");
}

#[test]
fn replace_last_word_keeps_trailing_punct() {
    assert_eq!(
        apply(
            "see you thurday",
            &EditOp::ReplaceLastWord("Thursday".into())
        ),
        "see you Thursday"
    );
    assert_eq!(
        apply(
            "see you thurday.",
            &EditOp::ReplaceLastWord("Thursday".into())
        ),
        "see you Thursday."
    );
    assert_eq!(apply("", &EditOp::ReplaceLastWord("x".into())), "");
}

#[test]
fn parse_make_that() {
    assert_eq!(
        parse_edit("make that a colon"),
        Some(EditOp::ReplaceLastPunct(':'))
    );
    assert_eq!(
        parse_edit("make that a comma"),
        Some(EditOp::ReplaceLastPunct(','))
    );
    assert_eq!(
        parse_edit("make that a period"),
        Some(EditOp::ReplaceLastPunct('.'))
    );
    assert_eq!(
        parse_edit("Make that a question mark"),
        Some(EditOp::ReplaceLastPunct('?'))
    );
}

#[test]
fn parse_add_a() {
    assert_eq!(parse_edit("add a colon"), Some(EditOp::InsertPunct(':')));
    assert_eq!(parse_edit("add a comma"), Some(EditOp::InsertPunct(',')));
    assert_eq!(parse_edit("add a period"), Some(EditOp::InsertPunct('.')));
    assert_eq!(
        parse_edit("add a question mark"),
        Some(EditOp::InsertPunct('?'))
    );
}

#[test]
fn parse_deletes() {
    assert_eq!(parse_edit("delete that"), Some(EditOp::DeleteLastSentence));
    assert_eq!(parse_edit("scratch that"), Some(EditOp::DeleteLastSentence));
    assert_eq!(
        parse_edit("delete the last word"),
        Some(EditOp::DeleteLastWord)
    );
}

#[test]
fn parse_layout_and_case() {
    assert_eq!(parse_edit("new line"), Some(EditOp::NewLine));
    assert_eq!(parse_edit("new paragraph"), Some(EditOp::NewParagraph));
    assert_eq!(
        parse_edit("capitalize that"),
        Some(EditOp::CapitalizeLastWord)
    );
}

#[test]
fn parse_change_x_to_y() {
    assert_eq!(
        parse_edit("change thurday to Thursday"),
        Some(EditOp::ReplaceLastWord("Thursday".into()))
    );
    assert_eq!(
        parse_edit("Change teh to the."),
        Some(EditOp::ReplaceLastWord("the".into()))
    );
}

#[test]
fn parse_tolerates_case_spacing_and_trailing_punct() {
    assert_eq!(parse_edit("  New   Line. "), Some(EditOp::NewLine));
    assert_eq!(
        parse_edit("Scratch that!"),
        Some(EditOp::DeleteLastSentence)
    );
}

#[test]
fn parse_rejects_non_edits() {
    assert_eq!(parse_edit("open mail"), None);
    assert_eq!(parse_edit(""), None);
    assert_eq!(parse_edit("make that a sandwich"), None);
    assert_eq!(parse_edit("delete that file"), None);
    assert_eq!(parse_edit("new line of products"), None);
    // A multi-word X cannot be "the last word": that is a command, not an edit.
    assert_eq!(parse_edit("change the subject to urgent"), None);
    assert_eq!(parse_edit("change thurday to"), None);
}
