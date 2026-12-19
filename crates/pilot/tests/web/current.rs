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
    pilot_with(
        vec![end_turn(PICK_BLUE), end_turn(FINISHED)],
        PilotConfig::default(),
    )
}

/// With an unfocused Mail window behind the page the test adds.
fn pilot_with(
    script: Vec<Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError>>,
    cfg: PilotConfig,
) -> (P, Arc<FakeOpener>, Arc<FakeLlm>) {
    let opener = Arc::new(FakeOpener::default());
    let llm = Arc::new(FakeLlm::new(script));
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        cfg,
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
        assert_eq!(turns(&llm).len(), 2, "{text}");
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

/// The site planner's answer when the user's words point at what is already in front of them.
const HERE: &str = r#"{"kind":"here","target":"","service":"Color Lab","success":"The game is finished","intent":"act","count":1}"#;

/// Dia shows accessibility no address bar: its window holds only the page, whose own address the
/// browser reports. QA 2026-12-17 (LinkedIn Tango, open in Dia): with the game's window read, the
/// task loop still stopped with "I couldn't verify the requested page", because a page counted as
/// verified only beside a Safari or Chrome style address bar. Asked through the planner or
/// straight to the task loop, the game is played where it is.
#[tokio::test(start_paused = true)]
async fn a_game_in_a_browser_without_an_address_bar_is_played_where_it_is() {
    const GAME: &str = "https://color.example.org/game";
    fn dia(phase: u32) -> WindowSnapshot {
        let mut page = current(GAME, "Tango | LinkedIn", phase);
        page.elements.retain(|e| !e.path.contains("AXToolbar"));
        page.info.app_name = "Dia".into();
        page.info.bundle_id = "company.thebrowser.dia".into();
        page
    }
    for (text, script) in [
        (
            "play the game on the screen",
            vec![end_turn(HERE), end_turn(PICK_BLUE), end_turn(FINISHED)],
        ),
        (
            "finish the game in this tab",
            vec![end_turn(PICK_BLUE), end_turn(FINISHED)],
        ),
    ] {
        let (p, opener, llm) = pilot_with(script, PilotConfig::default());
        p.fake.add_window(dia(1));
        p.fake.on_click("m:35", |s| *s = dia(2));
        panel(&p, text).await;
        assert!(opener.opened().is_empty(), "{text}");
        assert_eq!(clicks(&p.fake), ["m:35"], "{text} {:?}", outcomes(&p));
        assert!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Answered { text }] if text == "Exercise completed"),
            "{text} {:?}",
            outcomes(&p)
        );
        assert_eq!(snapshots_of(&p.fake, MAIL), 0, "{text}");
        let looked = llm
            .requests()
            .iter()
            .position(|(_, r)| r.system.starts_with("You are the hands of Wingsuit"))
            .unwrap_or_else(|| panic!("{text}: the task loop never ran"));
        assert!(observation(&llm, looked).contains("Dia"), "{text}");
    }
}

/// Prints each answer from the production model, so a live run shows why it routed as it did.
struct Printed(Arc<dyn wingsuit_llm::LlmClient>);
#[async_trait]
impl wingsuit_llm::LlmClient for Printed {
    async fn complete(
        &self,
        m: &str,
        q: &wingsuit_llm::LlmRequest,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        let answer = self.0.complete(m, q).await?;
        println!("  {m}: {}", answer.text);
        Ok(answer)
    }
    async fn stream(
        &self,
        m: &str,
        q: &wingsuit_llm::LlmRequest,
        tx: tokio::sync::mpsc::Sender<wingsuit_llm::LlmEvent>,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        self.0.stream(m, q, tx).await
    }
    fn provider(&self) -> &'static str {
        self.0.provider()
    }
}

/// The production models behind the pilot, with `front` in front of an unfocused Mail window.
async fn cloud_pilot_facing(front: WindowSnapshot) -> (P, Arc<FakeOpener>) {
    use wingsuit_llm::{anthropic::AnthropicClient, credentials, router::LlmConfig};
    let credential = tokio::task::spawn_blocking(credentials::resolve)
        .await
        .unwrap()
        .expect("Anthropic credential");
    let cloud = Arc::new(AnthropicClient::new(
        url::Url::parse("https://api.anthropic.com").unwrap(),
        credential,
        false,
    ));
    let router = Arc::new(LlmRouter::new(
        LlmConfig::default(),
        Some(Arc::new(Printed(cloud))),
        Arc::new(FakeLlm::new(vec![])),
        true,
    ));
    let opener = Arc::new(FakeOpener::default());
    let p = web_pilot_with(
        opener.clone(),
        picker(&[]),
        PilotConfig::default(),
        Some(router),
    );
    let mut inactive = mail();
    inactive.info.focused = false;
    p.fake.add_window(inactive);
    p.fake.add_window(front);
    (p, opener)
}

/// The production planner and task loop, on synthetic windows only. When the user's words point
/// at a game already in front of them, however casually, it is played where it is; a request
/// that names another game or a site still gets a site, and never the unrelated window in front.
/// Run explicitly with --ignored. The provider may charge for this test.
#[tokio::test]
#[ignore = "makes paid Anthropic calls with synthetic text and the configured credential"]
async fn cloud_planner_plays_the_game_in_front_and_looks_up_one_it_names() {
    const GAME: &str = "https://color.example.org/game";
    const TITLE: &str = "Color Match · Daily Game";
    let mut wrong = Vec::new();
    for text in [
        "play the game in the screen",
        "yo play the game thats up",
        "solve the puzzle on screen",
    ] {
        println!("{text}");
        let (p, opener) = cloud_pilot_facing(current(GAME, TITLE, 1)).await;
        p.fake.on_click("m:35", |s| *s = current(GAME, TITLE, 2));
        p.fake.on_click("m:38", |s| *s = current(GAME, TITLE, 1));
        type_in(&p, text).await;
        idle(&p).await;
        // A reviewer may want another round ("Again"); the game is still played where it is.
        if !opener.opened().is_empty()
            || clicks(&p.fake).first().map(String::as_str) != Some("m:35")
            || snapshots_of(&p.fake, MAIL) > 0
        {
            wrong.push(format!(
                "{text}: opened {:?}, clicked {:?}, {:?}",
                opener.opened(),
                clicks(&p.fake),
                outcomes(&p)
            ));
        }
    }
    let notes = wingsuit_proto::screen::WindowRef {
        pid: 4242,
        window_id: 4243,
    };
    for text in [
        "Try to play the capitals quiz and win",
        "Compare the visitor passes on the museum website and tell me which is cheaper",
    ] {
        println!("{text}");
        let mut unrelated = mail();
        unrelated.info = info(notes, "Notes", "com.apple.Notes", "Unrelated note", true);
        let (p, opener) = cloud_pilot_facing(unrelated).await;
        type_in(&p, text).await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        let here = marks_named(&p.sink, names::DECIDE_RULE)
            .iter()
            .any(|s| s.attrs["rule"] == "web.here");
        if here || snapshots_of(&p.fake, notes) > 0 || !clicks(&p.fake).is_empty() {
            wrong.push(format!(
                "{text}: worked in Notes, {:?} {:?}",
                opener.opened(),
                outcomes(&p)
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
