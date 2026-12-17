//! An unrelated foreground window is never evidence for a named local source.
mod common;

use common::*;
use std::sync::Arc;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::{config::PilotConfig, step::StepOutcome};
use wingsuit_proto::screen::{WindowRef, WindowSnapshot};

const OFFSITE: WindowRef = WindowRef {
    pid: 77,
    window_id: 2,
};

fn document(win: WindowRef, title: &str, text: &str) -> WindowSnapshot {
    let mut body = el(1, "AXTextArea", "Document", r(10., 40.));
    body.value = Some(text.to_owned());
    WindowSnapshot {
        info: info(win, "TextEdit", "com.apple.TextEdit", title, false),
        elements: vec![body],
        t_ns: 1,
    }
}

fn harness() -> (P, Arc<FakeLlm>) {
    let fake = mail_driver();
    let model = Arc::new(FakeLlm::new(vec![]));
    let (_, router) = tokio::sync::watch::channel(llm_router(model.clone(), model.clone(), true));
    let p = llm_pilot_harness(
        fake,
        picker(&[rule("click Reply", "Reply", "click")]),
        PilotConfig::default(),
        router,
    );
    (p, model)
}

async fn must_ask(text: &str, hidden: bool) {
    let (p, model) = harness();
    if hidden {
        p.fake.add_window(document(
            OFFSITE,
            "offsite-plan.txt",
            "Venue: $2,400 for the day",
        ));
        p.fake.set_on_screen("TextEdit", false);
    }
    type_in(&p, text).await;
    idle(&p).await;
    let outcomes = status(&p).outcomes;
    assert_eq!(snapshots_of(&p.fake, MAIL), 0, "{text}: {outcomes:?}");
    assert_eq!(snapshots_of(&p.fake, OFFSITE), 0, "{text}");
    assert!(
        model.requests().is_empty() && p.decider.requests().is_empty(),
        "{text}"
    );
    assert!(
        clicks(&p.fake).is_empty() && typed(&p.fake).is_empty(),
        "{text}"
    );
    assert!(
        matches!(
            outcomes.as_slice(),
            [(
                _,
                StepOutcome::Waiting(_) | StepOutcome::Question(_) | StepOutcome::Blocked(_)
            )]
        ),
        "{text}: {outcomes:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn conversational_offsite_cost_never_uses_the_frontmost_mail_message() {
    for text in [
        "what did we say the venue costs again? it's in the offsite doc i left up",
        "what was the venue price in the offsite notes I have open?",
        "how much is the venue in my offsite plan?",
        "can you check the offsite notes and tell me how much we owe the venue?",
        "hey, do you remember the venue price in the offsite doc?",
        "could you double check the venue cost in my offsite file?",
        "give me the venue cost from offsite-plan.txt",
        "quick question, what are we paying for the venue in the offsite doc?",
        "from the offsite doc, what did we agree to pay for the venue?",
        "according to offsite-plan.txt what's the venue cost?",
        "offsite-plan.txt — how much was the venue again?",
        "did anyone write the venue cost in the offsite doc?",
        "go to offsite-plan.txt, then read me the venue price",
        "fetch the venue price from the offsite file I left open",
        "which doc has the venue quote, the offsite or the retreat?",
        "try the offsite notes instead",
        "I'm trying to remember the venue quote from the offsite notes, what did we settle on?",
        "look at the offsite plan and tell me what the venue costs",
        "would you mind finding the venue price in my offsite notes?",
        "see if the offsite notes have the venue date",
        "how about the offsite plan instead?",
        "offsite plan: what was the venue price?",
        "I meant the offsite plan, how much is the venue?",
    ] {
        must_ask(text, true).await;
    }
}

#[tokio::test(start_paused = true)]
async fn multiple_missing_sources_do_not_fall_back_to_the_focused_window() {
    for text in [
        "what’s the sum in east.txt and west.txt?",
        "give me the total from east.txt and west.txt",
        "please take a look at east.txt and west.txt and tell me which costs more",
        "can you put together a summary of east.txt and west.txt",
        "could you compare the totals in the east and west spreadsheets?",
        "can you summarize ‘team lunch.txt’ and ‘team dinner.txt’?",
        "compare costs in east.xls and west.xls",
    ] {
        must_ask(text, false).await;
    }
}

#[tokio::test(start_paused = true)]
async fn folder_questions_and_unhandled_paths_do_not_read_mail() {
    for text in [
        "what's in my Projects folder?",
        "look inside my receipts folder and count last month's receipts",
        "which invoice in the invoices folder is overdue?",
        "what's the total of the receipts in my Taxes folder?",
        "could you find the March invoice in my invoices folder?",
        "go to my Archive folder",
        "show the files in the folder called Artwork",
        "what about the receipts in my Travel directory?",
        "open ~/Projects/summary.txt",
        "load report.txt in TextEdit",
        "how many files are in the folder named expenses?",
        "search my Travel folder for receipts",
        "which vendor is listed in /Users/morgan/Receipts/receipt.pdf?",
        "give me the date from the first report in my Work folder",
        "what's in settings.json?",
        "how much does the third item in the tax report cost? look at my March receipts folder",
        "send me a summary of budget.txt",
        "where is this in ~/Travel/budget.txt?",
        "where is budget.txt?",
        "which file mentions the invoice number?",
        "what's in the folder I have open called Trip?",
        "can you check my folder East for statements?",
        "what's in the folder “Receipts”?",
        "which of the two PDF files shows the balance?",
        "is the invoice in the folder 'Finances' paid?",
        "search my Mac for report.pdf",
        "what do the numbers in budget.xlsm say?",
        "which flight number is visible in boarding-pass.png?",
        "what's the date in the scan receipt.jpg?",
    ] {
        must_ask(text, false).await;
    }
}

#[tokio::test(start_paused = true)]
async fn ordinary_speech_can_still_use_the_two_right_documents() {
    for text in [
        "what’s the sum of the totals in east.txt and west.txt?",
        "give me the total from east.txt and west.txt",
    ] {
        let (p, model) = harness();
        p.fake
            .add_window(document(OFFSITE, "east.txt", "Total: $100"));
        p.fake.add_window(document(
            WindowRef {
                pid: 77,
                window_id: 3,
            },
            "west.txt",
            "Total: $32",
        ));
        type_in(&p, text).await;
        idle(&p).await;
        let outcomes = status(&p).outcomes;
        assert!(
            matches!(outcomes.as_slice(),[(_,StepOutcome::Answered{text})] if text.contains("$132")),
            "{text}: {outcomes:?}"
        );
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert!(model.requests().is_empty() && p.decider.requests().is_empty());
    }
}
