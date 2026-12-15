//! The plan: spans → tasks, the pinned shortcut table, and the keystrokes behind a voice edit.

use wingsuit_pilot::dictation::keystrokes;
use wingsuit_pilot::plan::{TaskSpec, shortcut_for, split};
use wingsuit_pilot::spans::{Span, SpanLabel, segment};

fn span(label: SpanLabel, text: &str) -> Span {
    Span {
        label,
        text: text.into(),
    }
}

fn task(text: &str, dictation: Option<&str>, app_hint: Option<&str>) -> TaskSpec {
    TaskSpec {
        text: text.into(),
        dictation: dictation.map(str::to_string),
        app_hint: app_hint.map(str::to_string),
    }
}

// ---------------------------------------------------------------- split

#[test]
fn split_attaches_dictation_to_command() {
    let spans = vec![
        span(SpanLabel::Command, "write to Dana"),
        span(SpanLabel::Dictation, "I'm late"),
    ];
    assert_eq!(
        split(&spans),
        vec![task("write to Dana", Some("I'm late"), None)]
    );
    // Straight from the segmenter.
    assert_eq!(
        split(&segment("write to Dana that I'm late")),
        vec![task("write to Dana", Some("I'm late"), None)]
    );
    // Only the dictation right after a command belongs to it.
    let spans = vec![
        span(SpanLabel::Command, "click reply"),
        span(SpanLabel::Command, "type"),
        span(SpanLabel::Dictation, "see you"),
    ];
    assert_eq!(
        split(&spans),
        vec![
            task("click reply", None, None),
            task("type", Some("see you"), None),
        ]
    );
}

#[test]
fn edits_are_not_tasks() {
    let spans = vec![
        span(SpanLabel::Command, "click reply"),
        span(SpanLabel::Edit, "make that a colon"),
        span(SpanLabel::Command, "click flag"),
    ];
    assert_eq!(
        split(&spans),
        vec![
            task("click reply", None, None),
            task("click flag", None, None)
        ]
    );
    assert!(split(&[span(SpanLabel::Edit, "scratch that")]).is_empty());
}

#[test]
fn lone_dictation_is_typed_where_you_are() {
    assert_eq!(
        split(&segment("Dear Dana,")),
        vec![task("Dear Dana,", Some("Dear Dana,"), None)]
    );
}

#[test]
fn then_steps_split_in_order() {
    assert_eq!(
        split(&segment("click reply then click flag")),
        vec![
            task("click reply", None, None),
            task("click flag", None, None)
        ]
    );
}

#[test]
fn dangling_connector_is_not_part_of_the_command() {
    assert_eq!(
        split(&segment("open notes and")),
        vec![task("open notes", None, Some("notes"))]
    );
    assert_eq!(
        split(&segment("open notes then")),
        vec![task("open notes", None, Some("notes"))]
    );
}

#[test]
fn app_hint_names_the_app() {
    assert_eq!(
        split(&segment("open notes"))[0].app_hint.as_deref(),
        Some("notes")
    );
    assert_eq!(
        split(&[span(SpanLabel::Command, "launch Safari")])[0]
            .app_hint
            .as_deref(),
        Some("Safari")
    );
    assert_eq!(
        split(&segment("switch to Mail"))[0].app_hint.as_deref(),
        Some("Mail")
    );
    assert_eq!(
        split(&segment("click reply in Mail"))[0]
            .app_hint
            .as_deref(),
        Some("Mail")
    );
    assert_eq!(split(&segment("click reply"))[0].app_hint, None);
    // "open" whose object says where it is: the app is what follows the last "in" or "on".
    assert_eq!(
        split(&segment("open the File menu in Numbers"))[0]
            .app_hint
            .as_deref(),
        Some("Numbers")
    );
    assert_eq!(
        split(&segment("switch to the Q4 tab in Safari"))[0]
            .app_hint
            .as_deref(),
        Some("Safari")
    );
}

// ---------------------------------------------------------------- shortcuts

#[test]
fn shortcut_table_is_pinned() {
    let table = [
        ("save", "cmd+s"),
        ("copy", "cmd+c"),
        ("paste", "cmd+v"),
        ("cut", "cmd+x"),
        ("select all", "cmd+a"),
        ("undo", "cmd+z"),
        ("redo", "cmd+shift+z"),
        ("find", "cmd+f"),
        ("print", "cmd+p"),
        ("new tab", "cmd+t"),
        ("close tab", "cmd+w"),
        ("new window", "cmd+n"),
        ("bold", "cmd+b"),
        ("italic", "cmd+i"),
        ("underline", "cmd+u"),
        ("zoom in", "cmd+="),
        ("zoom out", "cmd+-"),
        ("minimize", "cmd+m"),
        ("full screen", "ctrl+cmd+f"),
        ("reload", "cmd+r"),
        ("refresh", "cmd+r"),
    ];
    for (said, keys) in table {
        assert_eq!(shortcut_for(said), Some(keys), "{said}");
    }
}

#[test]
fn shortcut_matches_the_verb_phrase() {
    assert_eq!(shortcut_for("Save the file."), Some("cmd+s"));
    assert_eq!(shortcut_for("press save"), Some("cmd+s"));
    assert_eq!(shortcut_for("undo that"), Some("cmd+z"));
    assert_eq!(shortcut_for("new tab please"), Some("cmd+t"));
    assert_eq!(shortcut_for("select all the text"), Some("cmd+a"));
    assert_eq!(shortcut_for("finder"), None, "whole words only");
    assert_eq!(shortcut_for("click reply"), None);
    assert_eq!(shortcut_for(""), None);
}

// ---------------------------------------------------------------- keystrokes

#[test]
fn keystrokes_back_up_to_the_common_prefix() {
    assert_eq!(keystrokes("Dear Dana,", "Dear Dana:"), (1, ":".to_string()));
    assert_eq!(keystrokes("hello world", "hello"), (6, String::new()));
    assert_eq!(
        keystrokes("hello", "hello there"),
        (0, " there".to_string())
    );
    assert_eq!(keystrokes("same", "same"), (0, String::new()));
    assert_eq!(keystrokes("I'm late.", ""), (9, String::new()));
    assert_eq!(keystrokes("", "Hi"), (0, "Hi".to_string()));
}

#[test]
fn keystrokes_count_characters_not_bytes() {
    assert_eq!(keystrokes("café", "cafe"), (1, "e".to_string()));
    assert_eq!(keystrokes("naïve 👍", "naïve"), (2, String::new()));
}

#[test]
fn command_key_normalises() {
    use wingsuit_pilot::plan::command_key;
    assert_eq!(command_key("Open Notes."), "open notes");
    assert_eq!(command_key("open  notes"), "open notes");
    assert_eq!(command_key("Scroll down!"), "scroll down");
    assert_eq!(command_key("open notes and"), "open notes");
    assert_eq!(command_key("open notes, then"), "open notes");
    for p in ['.', '?', '!', ',', ';', ':'] {
        assert_eq!(command_key(&format!("Open Notes{p}")), "open notes", "{p}");
    }
}

#[test]
fn type_with_its_words_types_them() {
    let got = |s: &str| {
        let tasks = split(&segment(s));
        assert_eq!(tasks.len(), 1, "{s}: {tasks:?}");
        (tasks[0].text.clone(), tasks[0].dictation.clone())
    };
    let want = |t: &str, d: Option<&str>| (t.to_string(), d.map(str::to_string));
    assert_eq!(got("type hello world"), want("type", Some("hello world")));
    // A field named at the end stays with the command, so the step finds it.
    assert_eq!(
        got("type Dana in the name box"),
        want("type in the name box", Some("Dana"))
    );
    assert_eq!(
        got("type thanks for the update in the body"),
        want("type in the body", Some("thanks for the update"))
    );
    assert_eq!(
        got("type shopping list in the note"),
        want("type in the note", Some("shopping list"))
    );
    // A place that is not a field is part of the words.
    assert_eq!(
        got("type see you in the morning"),
        want("type", Some("see you in the morning"))
    );
    // No words: nothing to type. A marker still works as before.
    assert_eq!(got("type"), want("type", None));
    assert_eq!(
        got("type in the name box"),
        want("type in the name box", None)
    );
    assert_eq!(got("type the message thanks"), want("type", Some("thanks")));
    // Other verbs are unchanged: "write to Dana" names who, not what.
    assert_eq!(got("write to Dana"), want("write to Dana", None));
}
