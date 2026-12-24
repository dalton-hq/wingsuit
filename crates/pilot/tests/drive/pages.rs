//! The browser tab the loop works in: which pages it can work in, what it does when the tab
//! shows another page, and that a tab it cannot read never ends a goal that does not need it.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};

use wingsuit_pilot::files::MacFiles;

use super::*;

const NEWS: &str = "https://news.example/today";
const SHOP: &str = "https://shop.example/checkout?cart=77";

/// A browser window on `url` that says `words` and has one link, with `tabs` tabs of which the
/// one at `front` is selected.
fn tab(url: &str, words: &str, link: &str, tabs: usize, front: usize) -> WindowSnapshot {
    let mut page = browser_page(url);
    page.info.win = SAFARI;
    page.info.title = words.into();
    page.elements[1].value = Some(url.into());
    page.elements[2].role = "AXLink".into();
    page.elements[2].path = "AXWindow/AXWebArea/AXLink".into();
    page.elements[2].label = link.into();
    let mut said = el(3, "AXStaticText", words, r(35., 240.));
    said.path = "AXWindow/AXWebArea/AXStaticText".into();
    page.elements.push(said);
    for i in 0..tabs {
        let mut button = el(
            20 + i as u32,
            "AXRadioButton",
            "a tab",
            r(20. + 60. * i as f64, 10.),
        );
        button.path = "AXWindow/AXTabGroup/AXRadioButton".into();
        button.selected = i == front;
        page.elements.push(button);
    }
    page
}

/// Clicks the page's link: the only control the page has.
fn clicks_the_link(link: &'static str) -> Turn {
    Box::new(move |seen: &str| {
        let n = number_of(seen, link);
        turn(
            "Opening it",
            vec![act(json!({"do": "click", "n": n}))],
            false,
        )
        .to_string()
    })
}

/// The number the elements list gives the control named `label`.
fn number_of(seen: &str, label: &str) -> u32 {
    seen.lines()
        .find(|l| l.contains(&format!("\"{label}\"")) && l.contains(". link"))
        .and_then(|l| l.split('.').next()?.trim().parse().ok())
        .unwrap_or_else(|| panic!("no {label} in {seen}"))
}

/// A harness whose agent works in the browser window `page`, with a model in the cloud.
pub(super) fn on_page(llm: &Arc<ScriptLlm>, page: &WindowSnapshot) -> Harness {
    let h = cloud_harness(llm.clone());
    h.s.fake.add_window(page.clone());
    h.s.ctx
        .leases
        .lock()
        .unwrap()
        .acquire(&h.s.ctx.name, page.info.win)
        .unwrap();
    h
}

pub(super) async fn run(h: &Harness, front: &WindowSnapshot, text: &str) -> DriveEnd {
    drive(&h.s.ctx, &front.info, &goal(text), h.host.as_ref())
        .await
        .end
}

/// Live 2026-12-20: "list who is an admin in my team file" ended in five seconds with "I
/// couldn't verify the requested page", because a tab that could not be read was in front. The
/// goal had nothing to do with it.
#[tokio::test(start_paused = true)]
async fn a_tab_that_cannot_be_read_does_not_stop_a_goal_about_a_file() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Reading the file",
            vec![act(
                json!({"do": "file", "op": "read", "name": "Work/team.csv"}),
            )],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(seen.contains("Robin,admin"), "{seen}");
            assert!(!seen.contains("Favorites"), "{seen}");
            answer_turn("Robin is the admin.").to_string()
        }),
    ]);
    let h = cloud_harness(llm.clone());
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join("Work")).unwrap();
    fs::write(
        home.path().join("Work/team.csv"),
        "name,role\nRobin,admin\n",
    )
    .unwrap();
    *h.host.files.lock().unwrap() = Some(Arc::new(MacFiles::at(home.path().to_owned())));
    h.s.fake.add_window(safari_start());
    assert_eq!(
        run(&h, &safari_start(), "who is an admin in my team file").await,
        DriveEnd::Done {
            answer: Some("Robin is the admin.".into())
        }
    );
}

/// A step in the hidden tab is refused and said, so the agent goes another way.
#[tokio::test(start_paused = true)]
async fn a_step_in_a_hidden_tab_is_refused_and_the_agent_goes_on() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "Pressing it",
            vec![act(json!({"do": "key", "keys": "return"}))],
            false,
        )),
        Box::new(|seen: &str| {
            assert!(
                seen.contains("RETURN → failed: the tab is hidden"),
                "{seen}"
            );
            turn(
                "To the note",
                vec![act(json!({"do": "open", "app": "Notes"}))],
                false,
            )
            .to_string()
        }),
        says(answer_turn("The note says hello.")),
        // The refused step failed, so the first "done" is checked once more.
        says(answer_turn("The note says hello.")),
    ]);
    let h = cloud_harness(llm.clone());
    h.s.fake.add_window(safari_start());
    assert_eq!(
        run(&h, &safari_start(), "what does my note say").await,
        DriveEnd::Done {
            answer: Some("The note says hello.".into())
        }
    );
    assert!(
        !h.s.fake.calls().iter().any(|c| c.method() == "press_keys"),
        "a key went to a hidden tab"
    );
}

/// An agent that only tries the hidden tab, turn after turn, stops and says why.
#[tokio::test(start_paused = true)]
async fn an_agent_that_stays_in_a_hidden_tab_stops() {
    let wait = || says(turn("Looking", vec![act(json!({"do":"wait"}))], false));
    let llm = ScriptLlm::new((0..12).map(|_| wait()).collect());
    let h = harness(PilotConfig::default(), llm.clone(), vec![]);
    h.s.fake.add_window(safari_start());
    assert_eq!(
        run(&h, &safari_start(), "click reply").await,
        DriveEnd::Stopped("I couldn't verify the requested page, so I stopped.".into())
    );
    assert!(llm.requests().len() <= 4, "{}", llm.requests().len());
}

/// A page still loading, or one whose title changed since the windows were listed, is read
/// again before it is taken for one that cannot be read.
#[tokio::test(start_paused = true)]
async fn a_page_still_loading_is_looked_at_again_before_it_is_hidden() {
    let llm = ScriptLlm::new(vec![Box::new(|seen: &str| {
        assert!(seen.contains("Rain by noon"), "{seen}");
        answer_turn("Rain by noon.").to_string()
    })]);
    let page = tab(NEWS, "Rain by noon", "More", 1, 0);
    let h = on_page(&llm, &page);
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    h.s.fake.on_read(page.info.win, move |s| {
        // The first read finds the old document gone and the new one not there yet.
        let first = reads.fetch_add(1, Ordering::SeqCst) == 0;
        s.elements[1].value = (!first).then(|| NEWS.to_string());
        s.elements[0].value = (!first).then(|| NEWS.to_string());
    });
    let mut listed = page.clone();
    listed.info.title = "Loading…".into();
    assert_eq!(
        run(&h, &listed, "what's the weather on this page").await,
        DriveEnd::Done {
            answer: Some("Rain by noon.".into())
        }
    );
    assert_eq!(llm.requests().len(), 1);
}

/// A page on this Mac, one served over plain http and a file open in the browser are worked in
/// like any other: their controls are listed and pressed.
#[tokio::test(start_paused = true)]
async fn a_local_page_a_plain_http_page_and_a_file_are_worked_like_any_page() {
    for url in [
        "http://localhost:3000/signup",
        "http://192.168.1.20/status",
        "http://plain.example/",
        "file:///Users/sam/Reports/index.html",
    ] {
        let llm = ScriptLlm::new(vec![
            clicks_the_link("Continue"),
            Box::new(|seen: &str| {
                assert!(seen.contains("Step two"), "{seen}");
                answer_turn("On step two.").to_string()
            }),
        ]);
        let page = tab(url, "Step one", "Continue", 1, 0);
        let h = on_page(&llm, &page);
        h.s.fake
            .on_click("m:2", |s| s.elements[3].label = "Step two".into());
        assert_eq!(
            run(&h, &page, "go to the next step").await,
            DriveEnd::Done {
                answer: Some("On step two.".into())
            },
            "{url}"
        );
    }
}

/// A link or a button that takes the tab to another site (a search result, a checkout, a
/// sign-in) is followed: the agent is told where it is and works there.
#[tokio::test(start_paused = true)]
async fn a_link_to_another_site_is_followed() {
    let llm = ScriptLlm::new(vec![
        clicks_the_link("Buy"),
        Box::new(|seen: &str| {
            assert!(seen.contains("Your cart"), "{seen}");
            assert!(seen.contains("now on shop.example"), "{seen}");
            assert!(!seen.contains("new tab"), "{seen}");
            turn(
                "Paying",
                vec![act(json!({"do": "click", "n": number_of(seen, "Next")}))],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            assert!(seen.contains("All set"), "{seen}");
            answer_turn("It is ordered.").to_string()
        }),
    ]);
    let page = tab(NEWS, "Today", "Buy", 2, 0);
    let h = on_page(&llm, &page);
    let there = AtomicBool::new(false);
    h.s.fake.on_click("m:2", move |s| {
        let next = if there.swap(true, Ordering::SeqCst) {
            tab(SHOP, "All set", "Home", 2, 0)
        } else {
            tab(SHOP, "Your cart", "Next", 2, 0)
        };
        (s.info.title, s.elements) = (next.info.title, next.elements);
    });
    assert_eq!(
        run(&h, &page, "buy today's special").await,
        DriveEnd::Done {
            answer: Some("It is ordered.".into())
        }
    );
}

/// What a page said stays with the agent when the same window goes on to another page: facts
/// looked up on three sites in a row are all there when it writes them down.
#[tokio::test(start_paused = true)]
async fn what_a_page_said_is_kept_when_the_window_goes_on_to_the_next() {
    let llm = ScriptLlm::new(vec![
        clicks_the_link("More"),
        Box::new(|seen: &str| {
            let left = read_before(seen);
            assert!(left.contains("The museum opens at nine"), "{seen}");
            assert!(!left.contains("The cafe closes at six"), "{seen}");
            turn(
                "Going back",
                vec![act(json!({"do": "click", "n": number_of(seen, "Back")}))],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            let left = read_before(seen);
            assert!(left.contains("The cafe closes at six"), "{seen}");
            // It is on this page again: shown once, as the page it is.
            assert!(!left.contains("The museum opens at nine"), "{seen}");
            answer_turn("Museum at nine, cafe until six.").to_string()
        }),
    ]);
    let page = tab(NEWS, "The museum opens at nine", "More", 1, 0);
    let h = on_page(&llm, &page);
    let there = AtomicBool::new(false);
    h.s.fake.on_click("m:2", move |s| {
        let next = if there.swap(true, Ordering::SeqCst) {
            tab(NEWS, "The museum opens at nine", "More", 1, 0)
        } else {
            tab(
                "https://news.example/cafe",
                "The cafe closes at six",
                "Back",
                1,
                0,
            )
        };
        (s.info.title, s.elements) = (next.info.title, next.elements);
    });
    assert_eq!(
        run(&h, &page, "when do the museum and the cafe open").await,
        DriveEnd::Done {
            answer: Some("Museum at nine, cafe until six.".into())
        }
    );
}

/// The `<read_before>` block of a turn, empty when there is none.
fn read_before(seen: &str) -> &str {
    seen.split_once("<read_before>")
        .and_then(|(_, rest)| rest.split_once("</read_before>"))
        .map_or("", |(block, _)| block)
}

/// The same when it opens a tab of its own, in front: the agent is told, and can close it with
/// the browser's own key to go back. Nothing is closed for it.
#[tokio::test(start_paused = true)]
async fn a_link_that_opens_a_new_tab_is_followed_and_the_agent_can_go_back() {
    let llm = ScriptLlm::new(vec![
        clicks_the_link("Watch"),
        Box::new(|seen: &str| {
            assert!(seen.contains("Now playing"), "{seen}");
            assert!(seen.contains("new tab"), "{seen}");
            assert!(seen.contains("cmd+w"), "{seen}");
            turn(
                "Going back",
                vec![act(json!({"do": "key", "keys": "cmd+w"}))],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            assert!(
                seen.contains("\"Today\"") || seen.contains("Today"),
                "{seen}"
            );
            assert!(seen.contains("now on news.example"), "{seen}");
            answer_turn("Watched it.").to_string()
        }),
    ]);
    let page = tab(NEWS, "Today", "Watch", 1, 0);
    let h = on_page(&llm, &page);
    h.s.fake.on_click("m:2", |s| {
        let next = tab("https://video.example/1", "Now playing", "Pause", 2, 1);
        (s.info.title, s.elements) = (next.info.title, next.elements);
    });
    h.s.fake.on_keys(page.info.win, "cmd+w", |s| {
        let back = tab(NEWS, "Today", "Watch", 1, 0);
        (s.info.title, s.elements) = (back.info.title, back.elements);
    });
    assert_eq!(
        run(&h, &page, "watch the video and come back").await,
        DriveEnd::Done {
            answer: Some("Watched it.".into())
        }
    );
}

/// A page that sends the tab on by itself a moment after a step (a sign-in that answers late)
/// is followed too: the same tab is still the one in front.
#[tokio::test(start_paused = true)]
async fn a_tab_that_moves_on_a_moment_after_a_step_is_followed() {
    let late = Arc::new(AtomicBool::new(false));
    let moves = Arc::clone(&late);
    let llm = ScriptLlm::new(vec![
        clicks_the_link("Sign in"),
        Box::new(move |_: &str| {
            moves.store(true, Ordering::SeqCst);
            turn("Waiting for it", vec![act(json!({"do": "wait"}))], false).to_string()
        }),
        Box::new(|seen: &str| {
            assert!(seen.contains("Choose an account"), "{seen}");
            answer_turn("It asks for an account.").to_string()
        }),
    ]);
    let page = tab(NEWS, "Today", "Sign in", 3, 1);
    let h = on_page(&llm, &page);
    h.s.fake
        .on_click("m:2", |s| s.elements[3].label = "One moment".into());
    h.s.fake.on_read(page.info.win, move |s| {
        if late.load(Ordering::SeqCst) {
            let next = tab("https://id.example/pick", "Choose an account", "Use", 3, 1);
            (s.info.title, s.elements) = (next.info.title, next.elements);
        }
    });
    assert_eq!(
        run(&h, &page, "sign in").await,
        DriveEnd::Done {
            answer: Some("It asks for an account.".into())
        }
    );
}

/// The person picks another of their tabs while the agent works: what is in it is theirs, so it
/// is never shown. The agent is told, and opens its own page again.
#[tokio::test(start_paused = true)]
async fn a_tab_the_person_switched_to_is_never_shown_and_the_agent_opens_its_page_again() {
    let switched = Arc::new(AtomicBool::new(false));
    let switch = Arc::clone(&switched);
    let llm = ScriptLlm::new(vec![
        Box::new(move |_: &str| {
            switch.store(true, Ordering::SeqCst);
            turn("Reading down", vec![act(json!({"do": "wait"}))], false).to_string()
        }),
        Box::new(|seen: &str| {
            assert!(!seen.contains("Bank balance"), "{seen}");
            assert!(seen.contains("another tab"), "{seen}");
            assert!(seen.contains(NEWS), "{seen}");
            turn(
                "Opening my page again",
                vec![act(json!({"do": "go", "url": NEWS}))],
                false,
            )
            .to_string()
        }),
        Box::new(|seen: &str| {
            assert!(seen.contains("Rain by noon"), "{seen}");
            answer_turn("Rain by noon.").to_string()
        }),
    ]);
    let page = tab(NEWS, "Rain by noon", "More", 3, 0);
    let h = on_page(&llm, &page);
    let off = Arc::clone(&switched);
    h.s.fake.on_read(page.info.win, move |s| {
        if off.load(Ordering::SeqCst) {
            let next = tab("https://bank.example/", "Bank balance", "Pay", 3, 2);
            (s.info.title, s.elements) = (next.info.title, next.elements);
        }
    });
    // The page the agent opens again comes up in a window of its own.
    let mut again = page.clone();
    again.info.win = WindowRef {
        pid: SAFARI.pid,
        window_id: 901,
    };
    h.s.fake.add_window(again.clone());
    *h.host.loads.lock().unwrap() = Some((again.info.clone(), NEWS.into()));
    assert_eq!(
        run(&h, &page, "what's the weather on this page").await,
        DriveEnd::Done {
            answer: Some("Rain by noon.".into())
        }
    );
    assert_eq!(*h.host.went.lock().unwrap(), [NEWS]);
}

/// A tab that crashed under a step (its bars, and no document) is loaded again, and the agent is
/// told to check whether its step took effect.
#[tokio::test(start_paused = true)]
async fn a_tab_that_crashed_under_a_step_is_loaded_again() {
    let llm = ScriptLlm::new(vec![
        clicks_the_link("More"),
        Box::new(|seen: &str| {
            assert!(seen.contains("Rain by noon"), "{seen}");
            assert!(seen.contains("reloaded"), "{seen}");
            answer_turn("Rain by noon.").to_string()
        }),
        // The press that met the crash failed, so the first "done" is checked once more.
        says(answer_turn("Rain by noon.")),
    ]);
    let page = tab(NEWS, "Rain by noon", "More", 1, 0);
    let h = on_page(&llm, &page);
    h.s.fake.on_click("m:2", |s| {
        s.elements
            .retain(|e| !e.path.split('/').any(|p| p == "AXWebArea"));
    });
    h.s.fake.on_keys(page.info.win, "cmd+r", |s| {
        s.elements = tab(NEWS, "Rain by noon", "More", 1, 0).elements;
    });
    assert_eq!(
        run(&h, &page, "what's the weather on this page").await,
        DriveEnd::Done {
            answer: Some("Rain by noon.".into())
        }
    );
}

/// The agent opens a page on this Mac or its network only when the person's words name it:
/// nothing on screen can send it to a router or a server of their own.
#[tokio::test(start_paused = true)]
async fn a_local_address_is_opened_only_when_the_person_named_it() {
    const APP: &str = "http://localhost:3000/signup";
    let open = || {
        says(turn(
            "Opening the app",
            vec![act(json!({"do": "go", "url": APP}))],
            false,
        ))
    };
    let app = tab(APP, "Create your account", "Continue", 1, 0);

    let llm = ScriptLlm::new(vec![open(), says(answer_turn("It is open."))]);
    let h = go_harness(&llm, true, &app);
    let out = drive(
        &h.s.ctx,
        &notes_win(),
        &goal("open localhost:3000/signup and tell me what it shows"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(*h.host.went.lock().unwrap(), [APP], "{out:?}");

    let llm = ScriptLlm::new(vec![open(), says(answer_turn("I could not."))]);
    let h = go_harness(&llm, true, &app);
    drive(
        &h.s.ctx,
        &notes_win(),
        &goal("check the sign-up page"),
        h.host.as_ref(),
    )
    .await;
    assert!(h.host.went.lock().unwrap().is_empty());
    assert!(llm.seen(1).contains("only when"), "{}", llm.seen(1));
}

/// A sign-up form with a drop-down, a date in three parts and a name field.
fn form() -> WindowSnapshot {
    let mut page = tab("http://localhost:8123/", "Sign up", "Help", 1, 0);
    let mut part = |idx: u32, role: &str, label: &str, value: Option<&str>| {
        let mut e = el(idx, role, label, r(20. + 40. * f64::from(idx), 300.));
        e.path = format!("AXWindow/AXWebArea/{role}/{idx}");
        e.value = value.map(str::to_owned);
        page.elements.push(e);
    };
    part(5, "AXPopUpButton", "Session", Some("Choose"));
    part(6, "AXDateTimeArea", "Date", None);
    part(7, "AXIncrementor", "day", Some("0"));
    part(8, "AXIncrementor", "month", Some("0"));
    part(9, "AXIncrementor", "year", Some("0"));
    part(10, "AXTextField", "Full name", Some(""));
    part(11, "AXTextField", "Email", Some(""));
    page
}

fn typed_slowly(fake: &FakeDriver) -> Vec<(String, String)> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            DriverCall::TypeSlowly { target, text, .. } => {
                let token = target.token.split('@').next().unwrap_or_default();
                Some((token.to_string(), text))
            }
            _ => None,
        })
        .collect()
}

/// Live 2026-12-20: a sign-up form in Safari took 103 s and the person's mouse, because the
/// drop-down and the date had no way in from the background. Both take keys there, sent one at
/// a time: the option's name into the closed drop-down, the number into each part of the date.
#[tokio::test(start_paused = true)]
async fn a_page_s_drop_down_and_date_are_filled_in_the_background() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let set = |label: &str, text: &str| {
                act(json!({"do": "set", "n": n_of(seen, label), "text": text}))
            };
            turn(
                "Filling the form",
                vec![
                    set("Session", "Evening"),
                    set("day", "14"),
                    set("month", "01"),
                    set("year", "2027"),
                ],
                false,
            )
            .to_string()
        }),
        says(answer_turn("Filled in.")),
    ]);
    let page = form();
    let h = on_page(&llm, &page);
    h.s.fake.fail_on(
        "set_value",
        wingsuit_hands::DriverError::Permission("automation_consent_required".into()),
    );
    let end = run(
        &h,
        &page,
        "sign me up for the evening session on 14 January 2027",
    )
    .await;
    assert!(matches!(end, DriveEnd::Done { .. }), "{end:?}");
    let second = llm.seen(1);
    assert_eq!(second.matches("→ done").count(), 4, "{second}");
    assert_eq!(
        typed_slowly(&h.s.fake),
        [
            ("m:5", "Evening"),
            ("m:7", "14"),
            ("m:8", "01"),
            ("m:9", "2027")
        ]
        .map(|(t, v)| (t.to_string(), v.to_string()))
    );
    assert!(!second.contains("nothing visibly changed"), "{second}");
    // A part of a date takes no value from outside: none is tried first.
    assert_eq!(sets(&h.s.fake).len(), 1, "{:?}", sets(&h.s.fake));
    let prompt = wingsuit_pilot::drive::DRIVE_PROMPT;
    assert!(prompt.contains("Set each part"), "{prompt}");
    assert!(
        !prompt.contains("take no background click or typing"),
        "{prompt}"
    );
}

/// Live 2026-12-20: a long article was still loading when the model asked to scroll it, so what
/// scrolls was no longer where it was read: "that control changed or moved before the click". The
/// page is scrolled as it is now. And a scroll that did fail is no reason to doubt a goal that
/// later steps reached: it cost a turn at the end.
#[tokio::test(start_paused = true)]
async fn a_page_still_loading_scrolls_as_it_is_now() {
    let scroll = || act(json!({"do": "scroll_down"}));
    let fake: Arc<Mutex<Option<Arc<FakeDriver>>>> = Arc::default();
    let loading = fake.clone();
    let llm = ScriptLlm::new(vec![
        Box::new(move |_: &str| {
            let fake = loading.lock().unwrap().clone().unwrap();
            let mut page = fake.snapshot_of(SAFARI).unwrap();
            let area = page.elements.iter_mut().find(|e| e.role == "AXWebArea");
            area.unwrap().label = "Octopus, loaded".into();
            fake.add_window(page);
            turn("Looking further down", vec![scroll()], false).to_string()
        }),
        says(answer_turn("Read it.")),
        says(answer_turn("Read it.")),
    ]);
    let page = form();
    let h = on_page(&llm, &page);
    *fake.lock().unwrap() = Some(h.s.fake.clone());
    run(&h, &page, "what does the article end with?").await;
    let scrolled = h.s.fake.calls().into_iter();
    let scrolled = scrolled.filter(|c| matches!(c, DriverCall::Scroll { .. }));
    assert_eq!(scrolled.count(), 1, "{}", llm.seen(1));
    assert!(!llm.seen(1).contains("failed"), "{}", llm.seen(1));
}

/// Live 2026-12-20: Safari gives a page its whole length, so the middle of a long article is far
/// below the window, and the scroll was refused three times over as "that control changed or
/// moved". What scrolls needs only to show.
#[tokio::test(start_paused = true)]
async fn a_page_much_longer_than_the_window_scrolls() {
    let llm = ScriptLlm::new(vec![
        Box::new(|_: &str| {
            let down = act(json!({"do": "scroll_down"}));
            turn("Looking further down", vec![down], false).to_string()
        }),
        says(answer_turn("Read it.")),
        says(answer_turn("Read it.")),
    ]);
    let mut page = form();
    let area = page.elements.iter_mut().find(|e| e.role == "AXWebArea");
    area.unwrap().frame.h = 18_856.;
    let h = on_page(&llm, &page);
    run(&h, &page, "what does the article end with?").await;
    let scrolled = h.s.fake.calls().into_iter();
    let scrolled = scrolled.filter(|c| matches!(c, DriverCall::Scroll { .. }));
    assert_eq!(scrolled.count(), 1, "{}", llm.seen(1));
    assert!(!llm.seen(1).contains("failed"), "{}", llm.seen(1));
}

/// Live 2026-12-20: setting the last name of a form in Safari also replaced the first name, the
/// field set before it: the page puts a value set from outside into the field that has the focus
/// too. The field is pressed first, so that is the one meant.
#[tokio::test(start_paused = true)]
async fn setting_one_field_of_a_page_leaves_the_last_one_alone() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let set = |label: &str, text: &str| {
                act(json!({"do": "set", "n": n_of(seen, label), "text": text}))
            };
            let fields = vec![
                set("Full name", "Robin Vale"),
                set("Email", "robin@example.com"),
            ];
            turn("Filling the form", fields, false).to_string()
        }),
        says(answer_turn("Filled in.")),
        says(answer_turn("Filled in.")),
    ]);
    let page = form();
    let h = on_page(&llm, &page);
    h.s.fake.set_spills(SAFARI);
    run(&h, &page, "my name is Robin Vale, robin@example.com").await;
    let second = llm.seen(1);
    let holds = "field \"Full name\" = \"Robin Vale\"";
    assert!(second.contains(holds), "{second}");
    assert_eq!(second.matches("→ done").count(), 2, "{second}");
}

/// Live 2026-12-20: a closed drop-down told only the option it showed (Chromium) or nothing at all
/// (Safari), so the option's name is typed into it. One that isn't there picks nothing, and the
/// model is told so: told only "nothing visibly changed", it tried 7 more turns and sent the form
/// without the session.
#[tokio::test(start_paused = true)]
async fn a_drop_down_that_hides_its_options_takes_the_name_typed() {
    let choices = "no such option; the choices are: \"Choose\"";
    for refused in [
        wingsuit_hands::DriverError::NotFound(choices.into()),
        wingsuit_hands::DriverError::Permission("automation_consent_required".into()),
    ] {
        for there in [true, false] {
            let llm = ScriptLlm::new(vec![
                Box::new(|seen: &str| {
                    let n = n_of(seen, "Session");
                    turn(
                        "Picking the session",
                        vec![act(json!({"do": "set", "n": n, "text": "Evening"}))],
                        false,
                    )
                    .to_string()
                }),
                says(answer_turn("Picked.")),
                says(answer_turn("Picked.")),
            ]);
            let page = form();
            let h = on_page(&llm, &page);
            h.s.fake.fail_on("set_value", refused.clone());
            h.s.fake.fresh_tokens(SAFARI);
            if !there {
                h.s.fake.drops_text(SAFARI);
            }
            run(&h, &page, "sign me up for the evening session").await;
            assert_eq!(
                typed_slowly(&h.s.fake),
                [("m:5".to_string(), "Evening".to_string())]
            );
            let second = llm.seen(1);
            assert_eq!(second.contains("→ done"), there, "{second}");
            let nothing = "no option starts with \"Evening\"";
            assert_eq!(second.contains(nothing), !there, "{second}");
            let listed = !there && matches!(refused, wingsuit_hands::DriverError::NotFound(_));
            assert_eq!(second.contains(choices), listed, "{second}");
        }
    }
}

/// Live 2026-12-20: asked which sessions a page's drop-down offers, the loop opened it with the
/// person's mouse three times and never saw the options: the menu is no part of the window, and it
/// closed as the screen was given back. Its titles are read while it is open. The first click, in
/// the background, says how to get there, and needs no picture: none shows a closed menu.
#[tokio::test(start_paused = true)]
async fn a_drop_down_opened_with_the_mouse_tells_its_options() {
    let press = |how: &'static str| -> Box<dyn Fn(&str) -> String + Send + Sync> {
        Box::new(move |seen: &str| {
            let n = n_of(seen, "Session");
            turn(
                "Opening the sessions",
                vec![
                    act(json!({"do": how, "n": n})),
                    act(json!({"do": "key", "keys": "down"})),
                ],
                false,
            )
            .to_string()
        })
    };
    let llm = ScriptLlm::new(vec![
        press("click"),
        press("mouse_click"),
        says(answer_turn("Morning and Evening.")),
        says(answer_turn("Morning and Evening.")),
    ]);
    let page = form();
    let h = on_page(&llm, &page);
    h.s.fake.needs_foreground("click");
    h.s.fake
        .opens_menu(SAFARI, &["Choose", "Morning", "Evening"]);
    *h.host.mouse.lock().unwrap() = Some(h.s.fake.clone());
    let end = run(&h, &page, "which sessions can I pick?").await;
    assert!(matches!(end, DriveEnd::Done { .. }), "{end:?}");
    let second = llm.seen(1);
    assert!(second.contains("mouse_click it"), "{second}");
    assert_eq!(h.host.mouse_asks.load(Ordering::SeqCst), 1);
    let third = llm.seen(2);
    assert!(
        third.contains("\"Choose\", \"Morning\", \"Evening\""),
        "{third}"
    );
    // What was planned before the options were known waits for a turn that knows them.
    let mut calls = h.s.fake.calls().into_iter();
    assert!(
        !calls.any(|c| matches!(c, DriverCall::PressKeys { .. })),
        "{third}"
    );
}

/// A page shows typed text a moment after the keys went out. A check that read too soon said
/// "nothing visibly changed" of a name that was there, and the next turn doubted it.
#[tokio::test(start_paused = true)]
async fn text_a_page_shows_a_moment_later_is_seen() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            turn(
                "Typing the name",
                vec![act(
                    json!({"do": "type", "n": n_of(seen, "Full name"), "text": "Dana Ruiz"}),
                )],
                false,
            )
            .to_string()
        }),
        says(answer_turn("Typed.")),
    ]);
    let page = form();
    let h = on_page(&llm, &page);
    h.s.fake.drops_text(page.info.win);
    let fake = h.s.fake.clone();
    let (end, ()) = tokio::join!(run(&h, &page, "sign up Dana Ruiz"), async move {
        let sent = |c: &DriverCall| matches!(c, DriverCall::TypeText { .. });
        while !fake.calls().iter().any(sent) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let mut now = fake.snapshot_of(SAFARI).unwrap();
        let field = now.elements.iter_mut().find(|e| e.label == "Full name");
        field.unwrap().value = Some("Dana Ruiz".into());
        fake.add_window(now);
    });
    assert!(matches!(end, DriveEnd::Done { .. }), "{end:?}");
    let second = llm.seen(1);
    assert!(second.contains("→ done"), "{second}");
    assert!(!second.contains("nothing visibly changed"), "{second}");
}

/// The sign-up form's shirt size: a box the page draws itself, whose text never says which one
/// is picked.
fn with_sizes() -> WindowSnapshot {
    let mut page = form();
    for (i, size) in ["Small", "Large"].iter().enumerate() {
        let mut button = el(11 + i as u32, "AXButton", size, size_at(i));
        button.path = "AXWindow/AXWebArea/AXButton".into();
        page.elements.push(button);
    }
    page
}

fn size_at(i: usize) -> Rect {
    r(100. + 100. * i as f64, 400.)
}

/// A picture of `page`'s window, white but for `dark` (both in screen points).
fn shot(page: &WindowSnapshot, dark: Option<Rect>) -> Vec<u8> {
    let frame = page.info.frame;
    let (w, h) = (frame.w as usize, frame.h as usize);
    let mut pixels = vec![255u8; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            if dark.is_some_and(|d| d.contains(frame.x + x as f64 + 0.5, frame.y + y as f64 + 0.5))
            {
                pixels[(y * w + x) * 3..][..3].fill(40);
            }
        }
    }
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    png
}

/// Types the name, picks the large size, then the session, in one turn.
fn picks_large() -> Turn {
    Box::new(|seen: &str| {
        turn(
            "Picking the size",
            vec![
                act(json!({"do": "type", "n": n_of(seen, "Full name"), "text": "Ari Cohen"})),
                act(json!({"do": "click", "n": n_of(seen, "Large")})),
                act(json!({"do": "set", "n": n_of(seen, "Session"), "text": "Evening"})),
            ],
            false,
        )
        .to_string()
    })
}

/// The presses of the large size and the clicks at any point.
fn presses(fake: &FakeDriver) -> (usize, usize) {
    let calls = fake.calls();
    let pressed =
        |c: &&DriverCall| matches!(c, DriverCall::Click { target, .. } if target.token == "m:12");
    let pointed = |c: &&DriverCall| matches!(c, DriverCall::ClickPoint { .. });
    (
        calls.iter().filter(pressed).count(),
        calls.iter().filter(pointed).count(),
    )
}

/// Live 2026-12-20: a form's "L" turned blue and nothing in the page's text said so. The check
/// took it for a press that did nothing, pressed it again (which turns a switch off again), then
/// waited a minute for the person's mouse. What a press changes in the window's pixels counts,
/// at once or a moment later.
#[tokio::test(start_paused = true)]
async fn a_button_that_only_changes_how_it_looks_is_pressed_once() {
    for late in [0, 300] {
        let llm = ScriptLlm::new(vec![picks_large(), says(answer_turn("Picked."))]);
        let page = with_sizes();
        let h = on_page(&llm, &page);
        h.s.fake.set_capture(SAFARI, shot(&page, None));
        let (fake, filled) = (h.s.fake.clone(), shot(&page, Some(size_at(1))));
        h.s.fake.on_click("m:12", move |_| {
            let (fake, filled) = (fake.clone(), filled.clone());
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(late)).await;
                fake.set_capture(SAFARI, filled);
            });
        });
        let end = run(&h, &page, "pick the large shirt for Ari Cohen").await;
        assert!(matches!(end, DriveEnd::Done { .. }), "{late}: {end:?}");
        assert_eq!(presses(&h.s.fake), (1, 0), "{late}");
        assert_eq!(h.host.mouse_asks.load(Ordering::SeqCst), 0, "{late}");
        let second = llm.seen(1);
        assert!(second.contains("looks different now"), "{late}: {second}");
        // The batch went on.
        assert!(
            second.contains("set 2 \"Evening\"") || second.contains("Evening"),
            "{second}"
        );
        // Nothing in the text says which size is picked, so the last check sees a picture. Live,
        // one that read only the text said it was M, and the form was sent a second time.
        let audit = &llm.audits()[0];
        let sees = |p: &Part| matches!(p, Part::ImagePng(_));
        assert!(
            audit.messages.iter().any(|m| m.parts.iter().any(sees)),
            "{late}"
        );
    }
}

/// The same on a page that ignores presses and takes a click at the point: the click shows only
/// in the pixels, and nobody is asked for the mouse.
#[tokio::test(start_paused = true)]
async fn a_click_at_the_point_that_only_changes_how_it_looks_is_seen() {
    let llm = ScriptLlm::new(vec![picks_large(), says(answer_turn("Picked."))]);
    let page = with_sizes();
    let h = on_page(&llm, &page);
    h.s.fake.pointer_only(SAFARI);
    h.s.fake.points_land(SAFARI);
    h.s.fake.set_capture(SAFARI, shot(&page, None));
    let (fake, filled) = (h.s.fake.clone(), shot(&page, Some(size_at(1))));
    h.s.fake
        .on_click("m:12", move |_| fake.set_capture(SAFARI, filled.clone()));
    let end = run(&h, &page, "pick the large shirt for Ari Cohen").await;
    assert!(matches!(end, DriveEnd::Done { .. }), "{end:?}");
    assert_eq!(presses(&h.s.fake), (1, 1));
    assert_background_cursors(&h);
    assert_eq!(h.host.mouse_asks.load(Ordering::SeqCst), 0);
    let second = llm.seen(1);
    assert!(second.contains("looks different now"), "{second}");
}

/// Safari gives an empty field no value at all. Text that shows in one is typed, not "nothing
/// visibly changed".
#[tokio::test(start_paused = true)]
async fn text_typed_into_a_field_with_no_value_is_seen() {
    let llm = ScriptLlm::new(vec![
        Box::new(|seen: &str| {
            let name = n_of(seen, "Full name");
            turn(
                "Typing the name",
                vec![act(json!({"do": "type", "n": name, "text": "Dana Ruiz"}))],
                false,
            )
            .to_string()
        }),
        says(answer_turn("Typed.")),
    ]);
    let mut page = form();
    let field = page.elements.iter_mut().find(|e| e.label == "Full name");
    field.unwrap().value = None;
    let h = on_page(&llm, &page);
    h.s.fake.drops_text(SAFARI);
    let fake = h.s.fake.clone();
    let (end, ()) = tokio::join!(run(&h, &page, "sign up Dana Ruiz"), async move {
        let sent = |c: &DriverCall| matches!(c, DriverCall::TypeText { .. });
        while !fake.calls().iter().any(sent) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
        let mut now = fake.snapshot_of(SAFARI).unwrap();
        let field = now.elements.iter_mut().find(|e| e.label == "Full name");
        field.unwrap().value = Some("Dana Ruiz".into());
        fake.add_window(now);
    });
    assert!(matches!(end, DriveEnd::Done { .. }), "{end:?}");
    let second = llm.seen(1);
    assert!(second.contains("→ done"), "{second}");
    assert!(!second.contains("nothing visibly changed"), "{second}");
}
