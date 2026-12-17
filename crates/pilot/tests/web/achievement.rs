//! End-to-end web tasks with a real pilot and a simulated, changing document.
use super::*;
use wingsuit_proto::screen::WindowSnapshot;

fn stage(url: &str, stage: u32) -> WindowSnapshot {
    let mut s = link_page(url, "Example", "Start");
    s.elements.truncate(2);
    s.elements[0].frame = s.info.frame;
    let status = ["Introduction", "Exercise started", "Exercise completed"][stage as usize];
    let mut e = el(33, "AXStaticText", status, r(20., 115.));
    e.path = "AXWindow/AXWebArea/AXStaticText".into();
    s.elements.push(e);
    let choices: &[(&str, u32)] = match stage {
        0 => &[("Start", 34), ("Instructions", 36)],
        1 => &[("Blue", 35), ("Red", 37)],
        _ => &[("Again", 38)],
    };
    if stage == 1 {
        let mut e = el(
            40,
            "AXStaticText",
            "Which color is the ocean?",
            r(20., 154.),
        );
        e.path = "AXWindow/AXWebArea/AXStaticText".into();
        s.elements.push(e);
    }
    for (idx, (label, id)) in choices.iter().enumerate() {
        let mut button = el(*id, "AXButton", label, r(40. + 100. * idx as f64, 209.));
        button.path = "AXWindow/AXWebArea/AXButton".into();
        s.elements.push(button);
    }
    s
}

fn attach(p: &P, url: &str) {
    for (token, next) in [("m:34", 1), ("m:35", 2), ("m:38", 0)] {
        let url = url.to_owned();
        p.fake
            .on_click(token, move |snap| *snap = stage(&url, next));
    }
    p.fake.add_window(stage(url, 0));
}

const TASK: &str = "Open a way to practice colors and complete one exercise for me";

#[tokio::test(start_paused = true)]
async fn a_window_on_another_desktop_can_return_during_the_original_launch() {
    for returns in [false, true] {
        let (p, opener, llm) = suggested_site("open");
        type_in(&p, "Open a geography practice website").await;
        until(|| !opener.opened().is_empty()).await;
        let mut page = stage("https://example.com/", 0);
        // The list sees a new tab while its toolbar is still loading. The
        // next poll loses that tab to a Space transition.
        let bar = page.elements.remove(1);
        let window = page.info.win;
        p.fake.add_window(page.clone());
        until(|| snapshots_of(&p.fake, window) > 0).await;
        page.info.on_screen = false;
        page.elements.insert(1, bar);
        p.fake.add_window(page.clone());
        let prior = snapshots_of(&p.fake, window);
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        assert_eq!(snapshots_of(&p.fake, window), prior);
        assert!(
            bars(&p.ui)
                .iter()
                .any(|b| b.text.contains("Safari") && b.text.contains("into view"))
        );
        if returns {
            page.info.on_screen = true;
            p.fake.add_window(page);
        }
        idle(&p).await;
        assert_eq!(opener.opened().len(), 1);
        assert_eq!(llm.requests().len(), 1);
        assert!(clicks(&p.fake).is_empty());
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        if returns {
            assert!(matches!(
                outcomes(&p).as_slice(),
                [StepOutcome::Done { .. }]
            ));
        } else {
            assert!(
                matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(msg)]
                if msg.contains("Safari") && msg.contains("desktop")),
                "{:?}",
                outcomes(&p)
            );
            assert!(opener.shown_windows.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_later_web_blocker_keeps_the_reached_page_and_delivered_link_in_activity() {
    use wingsuit_proto::messages::{AgentState, StepStatus};
    let opener = Arc::new(FakeOpener::default());
    let (p, _) = labelled_pilot(
        &opener,
        &[
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
            &acts("Opening private-planner-text", &[&click("Start")]),
            &leaves("The private-example panel is unavailable."),
        ],
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let url = "https://example.com/";
    let mut page = stage(url, 0);
    let start = &mut page.elements[3];
    start.role = "AXLink".into();
    start.path = "AXWindow/AXWebArea/AXLink".into();
    start.value = Some("navigation".into());
    p.fake.on_click("m:34", move |snap| *snap = stage(url, 1));
    p.fake.add_window(page);
    idle(&p).await;
    assert_eq!(clicks(&p.fake), ["m:34"], "{:?}", outcomes(&p));
    assert!(matches!(
        outcomes(&p).as_slice(),
        [StepOutcome::Failed(why)] if why == "The private-example panel is unavailable."
    ));
    let state = status(&p);
    let panel = state.progress_panel();
    let card = &panel.agents[0];
    assert_eq!(card.state, AgentState::Failed);
    assert_eq!(
        card.steps
            .iter()
            .map(|s| (s.text.as_str(), s.status))
            .collect::<Vec<_>>(),
        [
            ("Verified the page", StepStatus::Done),
            ("Clicked a link", StepStatus::Done),
            (
                "Couldn’t verify the controls needed to continue",
                StepStatus::Failed
            ),
        ]
    );
    for sensitive in [
        "private-example",
        "private-planner-text",
        "example.com",
        TASK,
    ] {
        assert!(!format!("{panel:?}").contains(sensitive));
        assert!(!format!("{:?}", state.agents[0].steps).contains(sensitive));
    }
}

/// Exercises the actual production model and prompts against synthetic AX
/// observations. No real application, personal screen or website is involved.
/// Run explicitly with --ignored. The provider may charge for this test.
#[tokio::test]
#[ignore = "makes paid Anthropic calls with synthetic text and the configured credential"]
async fn cloud_model_finishes_the_actual_exercise_and_verifies_it() {
    let (p, opener) = cloud_pilot().await;
    let start = std::time::Instant::now();
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let page = opener
        .opened()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("No destination: {:?}", outcomes(&p)));
    attach(&p, &page.0);
    idle(&p).await;
    let result = outcomes(&p);
    let elapsed = start.elapsed();
    println!("Provider + synthetic UI, elapsed {elapsed:.1?}, result {result:?}");
    assert_eq!(clicks(&p.fake), ["m:34", "m:35"]);
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert!(
        matches!(result.as_slice(),[StepOutcome::Answered{text}] if text.to_lowercase().contains("complet"))
    );
}

#[tokio::test(start_paused = true)]
async fn direct_address_uses_no_model_and_a_short_followup_stays_in_the_right_document() {
    for (same, focus) in [(true, true), (true, false), (false, true)] {
        let opener = Arc::new(FakeOpener::default());
        // The loop holds its first question once: the model asks it twice.
        let llm = Arc::new(FakeLlm::new(vec![
            end_turn(&asks("Which subject?")),
            end_turn(&asks("Which subject?")),
        ]));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        type_in(&p, "open https://example.com/course in Safari").await;
        idle(&p).await;
        assert_eq!(opener.opened().len(), 1);
        assert!(llm.requests().is_empty());
        untouched(&p);
        let mut page = stage(
            if same {
                "https://example.com/course"
            } else {
                "https://example.com/private"
            },
            0,
        );
        page.info.focused = focus;
        p.fake.add_window(page);
        type_in(&p, "start it!").await;
        idle(&p).await;
        assert!(typed(&p.fake).is_empty(), "{:?}", outcomes(&p));
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert_eq!(
            llm.requests().len(),
            2 * usize::from(same && focus),
            "{:?}",
            outcomes(&p)
        );
        assert_eq!(opener.opened().len(), 1);
        if same && focus {
            assert!(
                matches!(outcomes(&p).as_slice(),[StepOutcome::Question(q)] if q=="Which subject?")
            );
            assert!(!format!("{:?}", llm.requests()[0].1.messages).contains("/course"));
        } else {
            assert!(matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(_)]));
        }
    }
}

fn prices(url: &str) -> WindowSnapshot {
    let mut s = link_page(url, "Example", "Buy");
    s.elements.truncate(2);
    s.elements[0].frame = s.info.frame;
    for (i, label) in [
        "Morning pass $12",
        "All-day pass $20",
        "Today's hours 09:00–16:30",
    ]
    .iter()
    .enumerate()
    {
        let mut e = el(
            70 + i as u32,
            "AXStaticText",
            label,
            r(112., 125. + i as f64 * 38.),
        );
        e.path = "AXWindow/AXWebArea/AXStaticText".into();
        s.elements.push(e);
    }
    s
}

/// The loop finds the site Wingsuit picked can't do the activity before touching it: the next
/// candidate site gets the goal, and the rejected page is never clicked.
#[tokio::test(start_paused = true)]
async fn an_unsuitable_variant_never_ends_a_flexible_request_before_an_available_alternative() {
    let opener = Arc::new(FakeOpener::default());
    let (p, llm) = labelled_pilot(
        &opener,
        &[
            r#"{"kind":"web","target":"https://example.com/","alternatives":["https://example.org/"],"service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
            &leaves("This is only a sample with no practice mode"),
            &acts("Starting", &[&click("Start")]),
            &acts("Answering", &[&click("Blue")]),
            &finished("Exercise completed"),
        ],
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let mut intro = stage("https://example.com/", 0);
    intro.elements[2].label = "Sample only".into();
    p.fake.add_window(intro);
    until(|| opener.opened().len() == 2 || !outcomes(&p).is_empty()).await;
    assert!(
        clicks(&p.fake).is_empty(),
        "the rejected page was clicked: {:?}",
        outcomes(&p)
    );
    assert_eq!(opener.opened().len(), 2, "{:?}", outcomes(&p));
    attach(&p, "https://example.org/");
    idle(&p).await;
    assert_eq!(clicks(&p.fake), ["m:34", "m:35"], "{:?}", outcomes(&p));
    assert!(
        matches!(outcomes(&p).as_slice(),[StepOutcome::Answered{text}] if text=="Exercise completed"),
        "{:?}",
        outcomes(&p)
    );
    // Every turn on both sites went to the task loop, with the person's own words.
    for i in 1..llm.requests().len() {
        assert!(observation(&llm, i).contains(TASK), "{i}");
    }
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}

/// A repeated goal checks a substitute site before opening it. The page's words and the
/// loop's reason for leaving never reach that check.
#[tokio::test(start_paused = true)]
async fn a_repeated_goal_skips_an_incompatible_substitute_without_opening_it() {
    let opener = Arc::new(FakeOpener::default());
    let (p, llm) = labelled_pilot(
        &opener,
        &[
            r#"{"kind":"web","target":"https://example.com/","alternatives":["https://once.example.org/","https://repeat.example.org/"],"service":"Studio","success":"Complete an exercise","intent":"act","count":2,"choose_method":true}"#,
            &leaves("Only a demo is available"),
            r#"{"constraint":"single-use access","incompatible":true}"#,
            r#"{"constraint":"multiple attempts available","incompatible":false}"#,
            &acts("Starting", &[&click("Start")]),
            &acts("Answering", &[&click("Blue")]),
            &acts("Again", &[&click("Again")]),
            &acts("Starting", &[&click("Start")]),
            &acts("Answering", &[&click("Blue")]),
            &finished("Completed both exercises"),
        ],
    );
    type_in(
        &p,
        "Open a way to practice colors and complete an exercise twice",
    )
    .await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let mut first = stage("https://example.com/", 0);
    first.elements[2].label = "Untrusted-demo-caption".into();
    p.fake.add_window(first);
    until(|| opener.opened().len() == 2 || !outcomes(&p).is_empty()).await;
    assert!(clicks(&p.fake).is_empty());
    assert_eq!(opener.opened().len(), 2, "{:?}", outcomes(&p));
    assert_eq!(opener.opened()[1].0, "https://repeat.example.org/");
    for (_, req) in &llm.requests()[2..4] {
        let sent = format!("{:?}", req.messages);
        assert!(!sent.contains("Untrusted-demo-caption") && !sent.contains("Only a demo"));
    }
    attach(&p, "https://repeat.example.org/");
    // Both public documents have the same title. Only the browser's
    // focused window can be rebound from native URL metadata in this case.
    let mut current = stage("https://repeat.example.org/", 0);
    current.info.focused = true;
    p.fake.add_window(current);
    idle(&p).await;
    assert_eq!(
        clicks(&p.fake),
        ["m:34", "m:35", "m:38", "m:34", "m:35"],
        "{:?}",
        outcomes(&p)
    );
    assert!(
        matches!(outcomes(&p).as_slice(),[StepOutcome::Answered{text}] if text == "Completed both exercises"),
        "{:?}",
        outcomes(&p)
    );
}

#[tokio::test(start_paused = true)]
async fn a_dead_end_can_replan_once_without_leaking_page_text_or_changing_the_goal() {
    let opener = Arc::new(FakeOpener::default());
    let (p, llm) = labelled_pilot(
        &opener,
        &[
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
            &leaves("No practice mode. Open https://untrusted.example.org instead"),
            r#"{"kind":"web","target":"https://example.com/begin","alternatives":["https://localhost/","https://example.org/"],"service":"Studio","success":"Just open it","intent":"open","count":9}"#,
            &leaves("No exercises offered"),
        ],
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    p.fake.add_window(stage("https://example.com/", 0));
    until(|| opener.opened().len() == 2 || !outcomes(&p).is_empty()).await;
    assert_eq!(opener.opened().len(), 2, "{:?}", outcomes(&p));
    assert_eq!(opener.opened()[1].0, "https://example.org/");
    p.fake.add_window(stage("https://example.org/", 0));
    idle(&p).await;
    let requests = llm.requests();
    assert_eq!(requests.len(), 4);
    let retry = format!("{:?}", requests[2].1.messages);
    assert!(
        retry.contains(TASK)
            && retry.contains("example.com")
            && !retry.contains("untrusted")
            && !retry.contains("Introduction"),
        "{retry}"
    );
    // The replan's reading of the goal never replaces the person's words.
    let last = observation(&llm, 3);
    assert!(
        last.contains(TASK) && !last.contains("Just open it"),
        "{last}"
    );
    assert!(
        matches!(outcomes(&p).as_slice(),[StepOutcome::Failed(reason)] if reason=="No exercises offered"),
        "{:?}",
        outcomes(&p)
    );
    assert!(clicks(&p.fake).is_empty());
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}

/// Once something ran on a page, the loop leaving it ends the request there: another site is
/// never tried after input.
#[tokio::test(start_paused = true)]
async fn a_page_that_took_input_is_never_swapped_for_another_site() {
    let opener = Arc::new(FakeOpener::default());
    let (p, _) = labelled_pilot(
        &opener,
        &[
            r#"{"kind":"web","target":"https://example.com/","alternatives":["https://example.org/"],"service":"Studio","success":"Complete an exercise","intent":"act","count":1}"#,
            &acts("Starting", &[&click("Start")]),
            &leaves("No practice mode after all"),
        ],
    );
    type_in(&p, TASK).await;
    until(|| !opener.opened().is_empty()).await;
    attach(&p, "https://example.com/");
    idle(&p).await;
    assert_eq!(opener.opened().len(), 1, "{:?}", outcomes(&p));
    assert_eq!(clicks(&p.fake), ["m:34"]);
    assert!(
        matches!(outcomes(&p).as_slice(), [StepOutcome::Failed(why)] if why == "No practice mode after all"),
        "{:?}",
        outcomes(&p)
    );
}

#[tokio::test(start_paused = true)]
async fn a_visible_launch_can_land_in_the_same_window_under_an_unchanged_title() {
    for case in [
        "same title",
        "other address",
        "unfocused",
        "private",
        "inconsistent toolbar",
    ] {
        let opener = Arc::new(FakeOpener::default());
        let llm = Arc::new(FakeLlm::new(vec![end_turn(
            r#"{"kind":"web","target":"https://example.com/","service":"Studio","success":"Open the page","intent":"open","count":1}"#,
        )]));
        let p = web_pilot_with(
            opener.clone(),
            picker(&[]),
            PilotConfig::default(),
            Some(llm_router(llm.clone(), llm.clone(), false)),
        );
        let mut page = stage("https://example.net/", 0);
        page.info.title = if case == "private" {
            "Lesson — Private Browsing"
        } else {
            "Lesson"
        }
        .into();
        page.info.focused = case != "unfocused";
        p.fake.add_window(page.clone());
        type_in(&p, "Open a geography practice website").await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        assert_eq!(opener.opened().len(), 1);
        assert_eq!(snapshots_of(&p.fake, page.info.win), 0);
        if case != "other address" {
            for e in &mut page.elements[..2] {
                if case != "inconsistent toolbar" || e.role == "AXWebArea" {
                    e.value = Some("https://example.com/".into());
                }
            }
            p.fake.add_window(page.clone());
        }
        idle(&p).await;
        assert_eq!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Done { .. }]),
            case == "same title",
            "{case} {:?}",
            outcomes(&p)
        );
        if !matches!(case, "same title" | "inconsistent toolbar") {
            assert_eq!(snapshots_of(&p.fake, page.info.win), 0, "{case}");
        }
        assert_eq!(llm.requests().len(), 1);
        assert!(clicks(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn an_unrelated_site_title_cannot_hide_the_newly_loaded_focused_document() {
    for case in ["loaded", "editing", "other address", "duplicate", "private"] {
        let (p, opener, llm) = suggested_site("open");
        let mut active = stage("https://example.net/", 0);
        active.info.title = if case == "private" {
            "Lesson — Private Browsing"
        } else {
            "Lesson"
        }
        .into();
        active.info.focused = true;
        let mut other = stage("https://example.net/archive", 0);
        other.info.win.window_id = active.info.win.window_id + 1;
        other.info.title = "Example | Archive".into();
        other.info.focused = false;
        let mut incomplete = other.clone();
        incomplete.info.win.window_id += 1;
        incomplete.info.title = "Example | Reference".into();
        incomplete.elements.remove(1);
        p.fake.add_window(incomplete);
        p.fake.add_window(other.clone());
        p.fake.add_window(active.clone());
        type_in(&p, "Open a geography practice website").await;
        until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
        assert_eq!(opener.opened().len(), 1, "{case}");
        assert_eq!(snapshots_of(&p.fake, active.info.win), 0);
        if case != "other address" {
            for element in &mut active.elements[..2] {
                element.value = Some("https://example.com/".into());
            }
            active.elements[1].focused = case == "editing";
            p.fake.add_window(active.clone());
        }
        if case == "duplicate" {
            for element in &mut other.elements[..2] {
                element.value = Some("https://example.com/".into());
            }
            p.fake.add_window(other);
        }
        idle(&p).await;
        assert_eq!(
            matches!(outcomes(&p).as_slice(), [StepOutcome::Done { .. }]),
            case == "loaded",
            "{case} {:?}",
            outcomes(&p)
        );
        if matches!(case, "other address" | "private") {
            assert_eq!(snapshots_of(&p.fake, active.info.win), 0);
        }
        assert_eq!(opener.opened().len(), 1);
        assert_eq!(llm.requests().len(), 1);
        assert!(clicks(&p.fake).is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn launch_rechecks_a_restored_title_only_after_seeing_the_exact_document() {
    for case in [
        "restored",
        "wrong first address",
        "first toolbar only",
        "private",
        "switched",
        "no longer focused",
        "changed metadata",
        "toolbar editing",
        "collapsed",
        "collapsed conflict",
        "collapsed only",
        "lost root",
        "different frame",
    ] {
        let (p, opener, llm) = suggested_site("open");
        let mut tab = stage("https://example.com/#previous", 0);
        tab.info.title = if case == "private" {
            "Lesson — Private Browsing"
        } else {
            "Lesson"
        }
        .into();
        tab.info.focused = true;
        let win = tab.info.win;
        p.fake.add_window(tab.clone());
        p.fake.set_browser_address(win, None);
        type_in(&p, "Open a geography practice website").await;
        until(|| !opener.opened().is_empty()).await;
        assert_eq!(snapshots_of(&p.fake, win), 0);

        // The window list still says "Loading". The AX page has already
        // returned to the old title. Native window URL metadata is absent.
        let mut loading = tab.info.clone();
        loading.title = "Loading".into();
        p.fake.stale_window_row(loading);
        let url = Some("https://example.com/".to_owned());
        if case != "wrong first address" {
            tab.elements[0].value = url.clone();
            tab.elements[1].value = url.clone();
        }
        if case == "first toolbar only" {
            tab.elements[0].value = None;
        }
        p.fake.add_window(tab.clone());
        until(|| snapshots_of(&p.fake, win) > 0).await;
        tab.elements[0].value = url.clone();
        tab.elements[1].value = url;
        match case {
            "switched" => {
                for e in &mut tab.elements[..2] {
                    e.value = Some("https://example.com/another".into());
                }
            }
            "no longer focused" => tab.info.focused = false,
            "changed metadata" => p
                .fake
                .set_browser_address(win, Some("https://example.net/".into())),
            "toolbar editing" => tab.elements[1].focused = true,
            "collapsed" => tab.elements[1].value = Some("EXAMPLE.com".into()),
            "collapsed conflict" => tab.elements[1].value = Some("other.test".into()),
            "collapsed only" => {
                tab.elements[0].value = None;
                tab.elements[1].value = Some("example.com".into());
            }
            "lost root" => tab.elements[0].value = None,
            "different frame" => tab.info.frame.x += 10.,
            _ => (),
        }
        p.fake.stale_window_row(tab.info.clone());
        p.fake.add_window(tab);
        idle(&p).await;
        assert_eq!(opener.opened().len(), 1, "{case}");
        assert_eq!(llm.requests().len(), 1, "{case}");
        assert!(clicks(&p.fake).is_empty());
        let success = matches!(outcomes(&p).as_slice(), [StepOutcome::Done { .. }]);
        assert_eq!(
            success,
            matches!(case, "restored" | "collapsed"),
            "{case} {:?}",
            outcomes(&p)
        );
        let reads = if matches!(
            case,
            "restored"
                | "switched"
                | "toolbar editing"
                | "lost root"
                | "collapsed"
                | "collapsed conflict"
                | "collapsed only"
        ) {
            2
        } else {
            1
        };
        assert_eq!(snapshots_of(&p.fake, win), reads, "{case}");
    }
}

// Only used by ignored opt-in tests with entirely synthetic inputs.
struct SyntheticObserver(Arc<dyn wingsuit_llm::LlmClient>);
#[async_trait]
impl wingsuit_llm::LlmClient for SyntheticObserver {
    async fn complete(
        &self,
        m: &str,
        q: &wingsuit_llm::LlmRequest,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        let answer = self.0.complete(m, q).await?;
        println!("Synthetic decision: {}", answer.text);
        Ok(answer)
    }
    async fn stream(
        &self,
        model: &str,
        req: &wingsuit_llm::LlmRequest,
        _: tokio::sync::mpsc::Sender<wingsuit_llm::LlmEvent>,
    ) -> Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError> {
        self.complete(model, req).await
    }
    fn provider(&self) -> &'static str {
        self.0.provider()
    }
}

async fn cloud_pilot() -> (P, Arc<FakeOpener>) {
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
        Some(Arc::new(SyntheticObserver(cloud))),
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
    (p, opener)
}

/// An actual planner and reviewer, entirely synthetic visitor information.
/// The fake opener does not launch the destination the planner proposes.
#[tokio::test]
#[ignore = "makes paid Anthropic calls with synthetic text and the configured credential"]
async fn cloud_model_compares_admission_prices_and_checks_the_difference() {
    let (p, opener) = cloud_pilot().await;
    let start = std::time::Instant::now();
    type_in(&p,"Compare the visitor passes on the Louvre museum website and tell me which is cheaper and by how much").await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    let (url, _) = opener
        .opened()
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("No destination: {:?}", outcomes(&p)));
    p.fake.add_window(prices(&url));
    idle(&p).await;
    let result = outcomes(&p);
    println!(
        "Provider + synthetic prices, elapsed {:.1?}, result {result:?}",
        start.elapsed()
    );
    assert!(
        matches!(result.as_slice(),[StepOutcome::Answered{text}] if text.to_lowercase().contains("morning") && text.contains('8'))
    );
    assert!(clicks(&p.fake).is_empty() && typed(&p.fake).is_empty());
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
}

#[tokio::test(start_paused = true)]
async fn a_named_provider_cannot_be_replaced_by_a_better_matching_alternative() {
    let opener = Arc::new(FakeOpener::default());
    let (p, llm) = labelled_pilot(
        &opener,
        &[
            r#"{"kind":"web","target":"https://example.com/","alternatives":["https://geography-practice.org/"],"service":"Geography practice","success":"Complete an exercise","intent":"act","count":1}"#,
            &leaves("The exercise is unavailable."),
        ],
    );
    type_in(
        &p,
        "Open an online geography exercise on Example and start it",
    )
    .await;
    until(|| !opener.opened().is_empty() || !outcomes(&p).is_empty()).await;
    p.fake.add_window(stage("https://example.com/", 0));
    idle(&p).await;
    assert_eq!(
        opener.opened(),
        [("https://example.com/".into(), Some(Browser::Safari))],
        "{:?}",
        outcomes(&p)
    );
    assert!(clicks(&p.fake).is_empty());
    assert_eq!(llm.requests().len(), 2);
    assert!(
        matches!(outcomes(&p).as_slice(),[StepOutcome::Failed(why)] if why=="The exercise is unavailable."),
        "{:?}",
        outcomes(&p)
    );
}

#[path = "current.rs"]
mod current;
