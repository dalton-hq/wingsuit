//! The same intent gets the same route with or without a greeting. Phrases
//! inside a supplied text value are never extra instructions for the planner.
mod common;

use common::*;
use std::sync::Arc;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::{
    config::PilotConfig,
    drive::wants_loop,
    plan::{needs_llm_split, split},
    spans::segment,
    step::StepOutcome,
};

fn route(said: &str) -> bool {
    wants_loop(said, &split(&segment(said)))
}

fn expect_goals(commands: &[&str]) {
    let missed: Vec<_> = commands.iter().filter(|s| !route(s)).collect();
    assert_eq!(missed, Vec::<&&str>::new());
}

#[test]
fn destination_edits_need_the_whole_goal_even_without_a_greeting() {
    for prefix in [
        "",
        "please ",
        "yo ",
        "could you ",
        "hey can you please ",
        "uhh ",
        "um, just ",
        "hey Wingsuit, ",
    ] {
        assert!(route(&format!("{prefix}add eggs to my list")), "{prefix:?}");
    }
    expect_goals(&[
        "add eggs and milk to the shopping list",
        "ADD BREAD TO GROCERIES.",
        "append oats to the grocery list",
        "insert the status above the table",
        "put the total into the last row",
        "remove bananas from my list",
        "copy the address into the invoice",
        "move receipt.pdf to the tax folder",
        "replace Monday with Friday in the agenda",
        "swap lunch for dinner in the schedule",
        "update the due date to Friday",
    ]);
}

#[test]
fn reading_transforming_and_organizing_are_goals_in_their_own_right() {
    expect_goals(&[
        "compare the last two invoices",
        "extract the dates from this email",
        "analyze this report",
        "explain this error",
        "proofread the selected text",
        "rewrite the first paragraph",
        "zip up the photos folder",
        "combine the selected PDFs",
        "merge the last two rows",
        "resize this picture",
        "calculate the average of these prices",
        "list overdue tasks",
        "read this thread and pull out the decisions",
        "look up the invoice and copy its due date into the form",
    ]);
}

#[test]
fn quoted_tasks_casual_speech_and_single_controls_stay_fast() {
    for said in [
        "click Add",
        "add a table",
        "add a photo",
        "add an attachment",
        "remove filter",
        "open Mail and open Notes",
        "move the cursor to the end of the line",
        "click Add to list",
        "select all",
        "click add in Notes",
        "type add eggs to my list",
        "reply to Dana saying add oats to the list",
        "write to Dana that I'll add eggs to the list",
        "type compare the invoices",
        "type tell me how much was due",
        "I'll add the eggs to my list",
        "we will compare the two reports after lunch",
        "did you add eggs to your list?",
        "hi Dana, can you add eggs to the list?",
        "look at me",
        "can you pick up eggs?",
        "see you at five",
        "I need to rest",
        "make sure you move the table after lunch",
        "put in a good word for me",
        "drop me a line in the morning",
        "stick together in a crowd",
        "put milk in the fridge",
        "put a pin in that",
        "merge onto the highway",
        "zip up my coat",
        "combine flour and sugar",
        "compare notes when you have a minute",
        "set my PIN to 1234",
        "how do I add eggs to my list",
        "how do I compare two documents",
    ] {
        assert!(!route(said), "{said}");
    }
}

#[test]
fn words_inside_dictation_do_not_make_a_second_command_for_a_splitter() {
    for said in [
        "type please add eggs to my list",
        "type I should open the report before I close the tab",
        "write to Dana that I should send the file after I open it",
        "reply to Dana saying you can click the button to open it",
        "I'll open the room before I send the schedule",
    ] {
        let tasks = split(&segment(said));
        assert_eq!(tasks.len(), 1, "{said}");
        assert!(tasks[0].dictation.is_some(), "{said}");
        assert!(!needs_llm_split(&tasks, said), "{said}");
    }
    let said = "save the draft before you send it";
    assert!(needs_llm_split(&split(&segment(said)), said));
}

#[tokio::test(start_paused = true)]
async fn a_list_request_can_ask_which_one_before_any_picker_action() {
    for said in [
        "add eggs to my list",
        "yo add eggs to my list",
        "append eggs to my list",
    ] {
        // The agent's first question is held once; asked again, it goes out.
        let ask = r#"{"note":"Checking","actions":[],"done":false,"answer":null,"ask":"Groceries or chores?"}"#;
        let model = Arc::new(FakeLlm::new(vec![end_turn(ask), end_turn(ask)]));
        let (_tx, rx) = tokio::sync::watch::channel(llm_router(model.clone(), model.clone(), true));
        let p = llm_pilot_harness(mail_driver(), picker(&[]), PilotConfig::default(), rx);
        type_in(&p, said).await;
        idle(&p).await;
        assert_eq!(models_of(&model), ASKED, "{said}");
        assert!(
            matches!(status(&p).outcomes.as_slice(), [(_,StepOutcome::Question(q))] if q == "Groceries or chores?"),
            "{said} {:?}",
            status(&p).outcomes
        );
        assert!(typed(&p.fake).is_empty(), "{said}");
        assert_eq!(
            p.ui.rec.bars().last().unwrap().text,
            "Groceries or chores?",
            "{said}"
        );
    }
}

#[test]
fn quoted_values_keep_command_words_edits_and_the_target_out_of_each_other() {
    for (said, command, value, app) in [
        (
            r#"write "fix the typo, then send it" in Notes"#,
            "write in Notes",
            "fix the typo, then send it",
            Some("Notes"),
        ),
        (
            "type “milk; open Mail and send it”",
            "type",
            "milk; open Mail and send it",
            None,
        ),
        (
            "please type ‘I’m late, then open Mail’",
            "type",
            "I’m late, then open Mail",
            None,
        ),
        (
            "type 'don't wait, then open Notes'",
            "type",
            "don't wait, then open Notes",
            None,
        ),
        (
            "type “hello that is great, and click Send” into the body",
            "type into the body",
            "hello that is great, and click Send",
            None,
        ),
        (
            r#"type "A  new line  B, then delete that""#,
            "type",
            "A  new line  B, then delete that",
            None,
        ),
        (
            "reply to Dana saying “first, open Mail and send it”",
            "reply to Dana",
            "first, open Mail and send it",
            None,
        ),
        (
            "write to Dana that I said “first open Mail, then send it” yesterday",
            "write to Dana",
            "I said “first open Mail, then send it” yesterday",
            None,
        ),
        (
            "reply to Dana that she wrote ‘one new line two’ and “click Send, then save”",
            "reply to Dana",
            "she wrote ‘one new line two’ and “click Send, then save”",
            None,
        ),
    ] {
        let spans = segment(said);
        let tasks = split(&spans);
        assert_eq!(tasks.len(), 1, "{said} {spans:?}");
        assert_eq!(
            tasks[0].dictation.as_deref(),
            Some(value),
            "{said} {spans:?}"
        );
        assert_eq!(tasks[0].text, command, "{said}");
        assert_eq!(tasks[0].app_hint.as_deref(), app, "{said}");
        assert!(!route(said), "{said}");
        assert!(!needs_llm_split(&tasks, said), "{said}");
    }
}

#[test]
fn only_commands_outside_a_quote_are_run() {
    for said in [
        "type “I'm late, then send it” then click Save",
        "type 'don't change that, then send' and click Save",
        r#"type "don't open the file; click Send" and then click Save"#,
    ] {
        let tasks = split(&segment(said));
        assert_eq!(tasks.len(), 2, "{said} {tasks:?}");
        assert_eq!(tasks[0].text, "type", "{said}");
        assert_eq!(tasks[1].text, "click Save", "{said}");
    }
    for said in [
        "type “hello, then open Mail",
        "type 'don't run and send it",
        "reply to Dana that I said “hello, then send it",
        r#"type "I said \"wait, then send it\" again""#,
    ] {
        let tasks = split(&segment(said));
        assert_eq!(tasks.len(), 1, "{said} {tasks:?}");
        assert!(tasks[0].dictation.is_some(), "{said}");
        assert!(!route(said), "{said}");
        assert!(!needs_llm_split(&tasks, said), "{said}");
    }
    // Ordinary apostrophes never swallow the user's next command.
    let tasks = split(&segment("write to Dana that I'm home, then send it"));
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[1].text, "send it");
}

#[tokio::test(start_paused = true)]
async fn quoted_instructions_only_type_even_with_a_picker_willing_to_send() {
    use wingsuit_hands::fake::DriverCall;
    for (said, value) in [
        ("type “wait, then click Send”", "wait, then click Send"),
        (
            r#"write "fix the typo, then send it" in Mail"#,
            "fix the typo, then send it",
        ),
        ("type ‘let’s go and open Notes’", "let’s go and open Notes"),
        (
            "write to Dana that she said “buy milk and send it”",
            "she said “buy milk and send it”",
        ),
    ] {
        let model = Arc::new(FakeLlm::new(vec![]));
        let (_tx, rx) = tokio::sync::watch::channel(llm_router(model.clone(), model.clone(), true));
        let p = llm_pilot_harness(
            mail_driver(),
            picker(&[
                rule("send", "Send", "click"),
                rule("write", "Body", "type"),
                rule("type", "Body", "type"),
            ]),
            PilotConfig::default(),
            rx,
        );
        type_in(&p, said).await;
        idle(&p).await;
        assert!(model.requests().is_empty(), "{said}");
        assert!(
            !p.fake.calls().iter().any(|c| matches!(
                c,
                DriverCall::Click { .. }
                    | DriverCall::PressKeys { .. }
                    | DriverCall::OpenApp { .. }
            )),
            "{said}"
        );
        assert_eq!(
            typed(&p.fake)
                .iter()
                .map(|(_, v)| v.as_str())
                .collect::<Vec<_>>(),
            vec![value],
            "{said} {:?}",
            status(&p).outcomes
        );
    }
}

#[test]
fn commands_inside_a_control_label_are_not_separate_tasks() {
    for said in [
        "click “Review and Send”",
        "click 'Open and Save'",
        "select “Tell me more”",
        "click “Open then paste”",
        "click “Save and quit”",
    ] {
        let tasks = split(&segment(said));
        assert_eq!(tasks.len(), 1, "{said} {tasks:?}");
        assert_eq!(tasks[0].text, said);
        assert!(!route(said), "{said}");
        assert!(!needs_llm_split(&tasks, said), "{said}");
    }
}

#[test]
fn dictation_after_open_keeps_its_payload_on_the_literal_path() {
    for said in [
        "open Notes then type “add eggs to my list and open Safari”",
        "open Mail and type “first click Reply, then click Send”",
        "open Notes and write that “tell me how this works and open Mail”",
        "open Notes then write ‘fix the typo, then send it’",
        "open Notes, and then write “open Safari and click Send”",
    ] {
        let tasks = split(&segment(said));
        assert_eq!(tasks.len(), 2, "{said} {tasks:?}");
        assert!(tasks[1].dictation.is_some(), "{said}");
        assert!(!route(said), "{said}");
    }
    assert!(route("open Notes and write a paragraph about “lost time”"));
}

#[test]
fn quotation_boundaries_apply_to_secrets_and_app_names_too() {
    for said in [
        "type “enter a password before you open Safari”",
        "type 'enter a password after you send it'",
    ] {
        let tasks = split(&segment(said));
        assert_eq!(tasks.len(), 1, "{said}");
        assert!(!route(said) && !needs_llm_split(&tasks, said), "{said}");
    }
    for (said, app) in [
        ("click “Review in Finder”", None),
        ("click “Details on delivery” in Safari", Some("Safari")),
        (
            "click “Go on vacation” in System Settings",
            Some("System Settings"),
        ),
    ] {
        let tasks = split(&segment(said));
        assert_eq!(tasks.len(), 1, "{said}");
        assert_eq!(tasks[0].app_hint.as_deref(), app, "{said}");
    }
}
