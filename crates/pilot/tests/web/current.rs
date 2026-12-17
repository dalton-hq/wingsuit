//! An open page is part of the workspace. A request that names it by its
//! title, or says "this tab", goes to the full planner in that window: never
//! a new launch, a guessed site or a cut-down pipeline that asks for labels.
use super::*;

const OPEN: &str = "nyt wordle is open in safari, finish the game";
const ADDRESS: &str = "https://www.nytimes.com/games/wordle/index.html";
const TITLE: &str = "Wordle — The New York Times";
const PICK_BLUE: &str = r#"{"note":"Answering","actions":[{"do":"click","n":1}],"answer":null,"ask":null,"done":false}"#;
const FINISHED: &str =
    r#"{"note":"Finished","actions":[],"answer":"Exercise completed","ask":null,"done":true}"#;

fn current_pilot() -> (P, Arc<FakeOpener>, Arc<FakeLlm>) {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(vec![end_turn(PICK_BLUE), end_turn(FINISHED)]));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(llm_router(llm.clone(), llm.clone(), true)),
    );
    let mut inactive = mail();
    inactive.info.focused = false;
    p.fake.add_window(inactive);
    (p, opener, llm)
}

// Reuse an unrelated two-choice exercise. Only the window metadata changes.
fn current(url: &str, title: &str, phase: u32) -> WindowSnapshot {
    let mut page = stage(url, phase);
    page.info.title = title.into();
    page.info.focused = true;
    page.elements[0].label = title.into();
    page
}

async fn panel(p: &P, request: &str) {
    send(
        p,
        PilotEvent::UserTask {
            text: request.into(),
            t_ns: now_ns(),
        },
    )
    .await;
    idle(p).await;
}

fn observation(llm: &FakeLlm, i: usize) -> String {
    format!("{:?}", llm.requests()[i].1.messages)
}

#[tokio::test(start_paused = true)]
async fn an_open_page_named_by_its_title_or_this_tab_gets_the_planner_in_place() {
    for (text, title, url) in [
        (OPEN, TITLE, ADDRESS),
        (
            "Color Lab is already open in Safari. Can you complete the exercise?",
            "Color Lab · Learning",
            "https://color.example.org/lesson",
        ),
        (
            "Safari is open on Color Lab, please solve this quiz",
            "Color Lab",
            "https://color.example.org/quiz",
        ),
        (
            "Finish the exercise in this tab",
            "Practice",
            "https://learning.example.org/math",
        ),
        (
            "I have Color Lab open in Safari, work out which swatch represents the ocean and use it",
            "Color Lab",
            "https://color.example.org/study",
        ),
    ] {
        let (p, opener, llm) = current_pilot();
        p.fake.add_window(current(url, title, 1));
        p.fake
            .on_click("m:35", move |s| *s = current(url, title, 2));
        panel(&p, text).await;
        assert!(opener.opened().is_empty(), "{text}");
        assert_eq!(clicks(&p.fake), ["m:35"], "{text} {:?}", outcomes(&p));
        assert!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Answered { text }] if text == "Exercise completed"),
            "{text} {:?}",
            outcomes(&p)
        );
        assert_eq!(snapshots_of(&p.fake, MAIL), 0, "{text}");
        assert_eq!(llm.requests().len(), 2, "{text}");
        let system = &llm.requests()[0].1.system;
        assert!(
            system.starts_with("You are the hands of Wingsuit"),
            "{text}"
        );
        let first = observation(&llm, 0);
        assert!(first.contains(text), "{text}: {first}");
        assert!(
            first.contains("Which color is the ocean?"),
            "{text}: {first}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_private_hidden_or_prompting_page_is_never_read_or_clicked() {
    for case in ["private", "hidden", "permission"] {
        let (p, opener, llm) = current_pilot();
        let mut page = current(ADDRESS, TITLE, 1);
        match case {
            "private" => page.info.title += " — Private Browsing",
            "hidden" => page.info.on_screen = false,
            "permission" => {
                page.elements.push(el(90, "AXButton", "Allow", r(10., 10.)));
                page.elements.push(el(
                    91,
                    "AXStaticText",
                    "Would like to access the camera",
                    r(10., 40.),
                ));
            }
            _ => unreachable!(),
        }
        p.fake.add_window(page);
        panel(&p, OPEN).await;
        assert!(opener.opened().is_empty(), "{case}");
        assert!(clicks(&p.fake).is_empty(), "{case}");
        for (_, req) in llm.requests() {
            let input = format!("{:?}", req.messages);
            assert!(
                !input.contains("ocean") && !input.contains("camera"),
                "{case}: {input}"
            );
        }
        assert!(
            matches!(
                outcomes(&p).as_slice(),
                [StepOutcome::Question(_)
                    | StepOutcome::Waiting(_)
                    | StepOutcome::Blocked(_)
                    | StepOutcome::Failed(_)]
            ),
            "{case} {:?}",
            outcomes(&p)
        );
    }
}
