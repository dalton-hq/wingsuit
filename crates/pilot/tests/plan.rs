//! The plan: spans → tasks, the pinned shortcut table, and the keystrokes behind a voice edit.

use wingsuit_pilot::dictation::keystrokes;
use wingsuit_pilot::plan::{Secret, TaskSpec, names_secret, needs_llm_split, shortcut_for, split};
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
        secret: Secret::None,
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

// ---------------------------------------------------------------- secrets said in a command

fn secret(text: &str, dictation: Option<&str>, secret: Secret) -> TaskSpec {
    TaskSpec {
        secret,
        ..task(text, dictation, None)
    }
}

/// Fix round 3, Important 1: a value said for a secret field is taken out of the command's
/// words by rule. It becomes the task's dictation, and the text only names the field, so no
/// model, trace, log or skill sees it. A trailing clause is its own task.
#[test]
fn a_secret_said_in_a_command_is_taken_out_of_its_words() {
    let cases: Vec<(&str, Vec<TaskSpec>)> = vec![
        (
            "set the password to hunter2 before you click continue",
            vec![
                secret(
                    "type into the password field",
                    Some("hunter2"),
                    Secret::Taken,
                ),
                task("click continue", None, None),
            ],
        ),
        (
            "set the password to hunter2 after you click continue",
            vec![
                task("click continue", None, None),
                secret(
                    "type into the password field",
                    Some("hunter2"),
                    Secret::Taken,
                ),
            ],
        ),
        (
            "set my PIN to 4321",
            vec![secret(
                "type into the PIN field",
                Some("4321"),
                Secret::Taken,
            )],
        ),
        (
            "Set my PIN to 4321.",
            vec![secret(
                "type into the PIN field",
                Some("4321"),
                Secret::Taken,
            )],
        ),
        (
            "change your passcode as 9876",
            vec![secret(
                "type into the passcode field",
                Some("9876"),
                Secret::Taken,
            )],
        ),
        (
            "put the password field with open sesame",
            vec![secret(
                "type into the password field",
                Some("open sesame"),
                Secret::Taken,
            )],
        ),
        // No binding word: the words after the field are the value.
        (
            "fill in the security code 123 then click pay",
            vec![
                secret(
                    "type into the security code field",
                    Some("123"),
                    Secret::Taken,
                ),
                task("click pay", None, None),
            ],
        ),
        (
            "enter the CVV 456",
            vec![secret(
                "type into the CVV field",
                Some("456"),
                Secret::Taken,
            )],
        ),
        (
            "type hunter2 into the password field",
            vec![secret(
                "type into the password field",
                Some("hunter2"),
                Secret::Taken,
            )],
        ),
        (
            "enter hunter2 in my passphrase",
            vec![secret(
                "type into the passphrase field",
                Some("hunter2"),
                Secret::Taken,
            )],
        ),
        // Words a marker gives a command that names a secret field are a secret too.
        (
            "write in the password that hunter2",
            vec![TaskSpec {
                app_hint: Some("the password".into()),
                ..secret("write in the password", Some("hunter2"), Secret::Taken)
            }],
        ),
        // Words said with no command before them.
        (
            "my passcode is 4321",
            vec![secret(
                "type into the passcode field",
                Some("4321"),
                Secret::Taken,
            )],
        ),
        (
            "the password is hunter2",
            vec![secret(
                "type into the password field",
                Some("hunter2"),
                Secret::Taken,
            )],
        ),
    ];
    for (said, want) in cases {
        assert_eq!(split(&segment(said)), want, "{said}");
    }
}

/// A command whose words may hold a value for a secret field that no rule takes out never
/// runs: the task is held, and its text only names the field.
#[test]
fn a_secret_no_rule_takes_out_is_held() {
    for said in [
        "use hunter2 as the password, hmm, the other one",
        "click continue with hunter2 as the PIN",
        "set the password field to",
        "set my new password to hunter2",
    ] {
        let tasks = split(&segment(said));
        assert!(
            tasks.iter().any(|t| t.secret == Secret::Held),
            "{said}: {tasks:?}"
        );
        for t in &tasks {
            if t.secret == Secret::Held {
                assert_eq!(t.dictation, None, "{said}");
                assert!(
                    !t.text.contains("hunter2") && !t.text.contains("123"),
                    "{said}: {t:?}"
                );
            }
        }
    }
}

/// Plain references to a secret field, with no value, run as they always did.
#[test]
fn a_secret_field_named_without_a_value_runs_as_said() {
    for said in [
        "click the password field",
        "show password",
        "forgot password",
        "click in the password field",
        "log in with my password",
        "enter the password and continue",
        "enter your PIN",
    ] {
        let tasks = split(&segment(said));
        assert_eq!(tasks.len(), 1, "{said}: {tasks:?}");
        assert_eq!(tasks[0].secret, Secret::None, "{said}");
        assert_eq!(tasks[0].text, said, "{said}");
    }
}

/// Fix round 3, Minor 4: "pin" is a secret field only as the noun: after "the", "my", "your"
/// or "a", or before "code" or "number". "pin this tab" pins a tab.
#[test]
fn pin_is_a_secret_only_as_the_noun() {
    for yes in [
        "set my PIN to 4321",
        "the pin is wrong",
        "enter your pin",
        "type a PIN",
        "pin code please",
        "what is the pin number",
    ] {
        assert!(names_secret(yes), "{yes}");
    }
    for no in [
        "pin this tab",
        "pin this tab, then close the others and open Mail",
        "save the pinned note",
        "unpin it",
    ] {
        assert!(!names_secret(no), "{no}");
    }
    let said = "pin this tab, then close the others and open Mail";
    let tasks = split(&segment(said));
    assert_eq!(tasks.len(), 3, "{tasks:?}");
    assert!(tasks.iter().all(|t| t.secret == Secret::None), "{tasks:?}");
    // A one-task request with "pin" as a verb still goes to the LLM split.
    let said = "save the note and pin this tab before you close the others";
    assert!(needs_llm_split(&[task(said, None, None)], said), "{said}");
}
