//! Clicking a link on a named site requires proof from the browser itself.
mod common;
use common::*;
use std::sync::Arc;
use wingsuit_llm::fake::FakeLlm;
use wingsuit_pilot::config::PilotConfig;
use wingsuit_proto::screen::{WindowRef, WindowSnapshot};

const PAGE: WindowRef = WindowRef {
    pid: 44,
    window_id: 48,
};
const REQUEST: &str = "ok so on that meadow.org page, hit the spring guide link thingy";

fn page() -> WindowSnapshot {
    let mut area = el(8, "AXWebArea", "Meadow Guides", r(25., 110.));
    area.path = "AXWindow/AXWebArea".into();
    let mut link = el(9, "AXLink", "Spring guide", r(40., 160.));
    link.path = "AXWindow/AXWebArea/AXLink".into();
    let mut bar = el(10, "AXTextField", "smart search field", r(90., 48.));
    bar.path = "AXWindow/AXToolbar/AXGroup/AXTextField".into();
    bar.value = Some("https://meadow.org/guides".into());
    WindowSnapshot {
        info: info(PAGE, "Safari", "com.apple.Safari", "Meadow Guides", false),
        elements: vec![area, link, bar],
        t_ns: 1,
    }
}

fn pilot(snap: WindowSnapshot) -> (P, Arc<FakeLlm>) {
    let fake = mail_driver();
    fake.add_window(snap);
    fake.on_click("m:9", |s| s.info.title = "Spring".into());
    let llm = Arc::new(FakeLlm::new(vec![]));
    let (_, rx) = tokio::sync::watch::channel(llm_router(llm.clone(), llm.clone(), false));
    let p = llm_pilot_harness(
        fake,
        picker(&[rule("hit", "Reply", "click")]),
        PilotConfig::default(),
        rx,
    );
    (p, llm)
}

#[tokio::test(start_paused = true)]
async fn exact_link_in_the_named_background_browser_uses_no_model() {
    for request in [
        REQUEST,
        "on meadow.org page, click the Spring guide link",
        "On meadow.org, click the “Spring guide” link.",
        "On the meadow dot org page, please click on the Spring guide link",
        "On meadow.org tap ‘Spring guide’",
    ] {
        let (p, llm) = pilot(page());
        type_in(&p, request).await;
        idle(&p).await;
        assert_eq!(
            clicks(&p.fake),
            ["m:9"],
            "{request} {:?}",
            status(&p).outcomes
        );
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert_eq!(picks(&p.decider), 0);
        assert!(llm.requests().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn launch_and_click_rechecks_the_path_during_the_glide() {
    let (p, llm) = pilot(page());
    type_task(
        &p,
        "guide",
        "open meadow.org/guides and follow the Spring guide link",
        None,
    )
    .await;
    until(|| !p.ui.actions_at_cursor.lock().unwrap().is_empty() || !status(&p).outcomes.is_empty())
        .await;
    assert!(
        !p.ui.actions_at_cursor.lock().unwrap().is_empty(),
        "{:?}",
        status(&p).outcomes
    );
    let mut other = page();
    other.elements[2].value = Some("https://meadow.org/unrelated".into());
    p.fake.add_window(other);
    idle(&p).await;
    assert!(clicks(&p.fake).is_empty());
    assert!(llm.requests().is_empty());
}

#[tokio::test(start_paused = true)]
async fn task_with_terminal_punctuation_works_without_a_model_configured() {
    let fake = mail_driver();
    fake.add_window(page());
    fake.on_click("m:9", |s| s.info.title = "Spring".into());
    let p = pilot_harness(fake, false, picker(&[]), PilotConfig::default(), None);
    type_task(&p, "guide", &format!("{REQUEST}."), None).await;
    idle(&p).await;
    assert_eq!(clicks(&p.fake), ["m:9"], "{:?}", status(&p).outcomes);
    assert_eq!(picks(&p.decider), 0);
}

#[tokio::test(start_paused = true)]
async fn risky_link_still_needs_the_usual_confirmation() {
    let mut s = page();
    s.elements[1].label = "Delete".into();
    let (p, _) = pilot(s);
    type_in(&p, "on meadow.org page, click the delete link").await;
    idle(&p).await;
    assert_eq!(confirms(&p.ui), 1, "{:?}", status(&p).outcomes);
}

#[tokio::test(start_paused = true)]
async fn a_title_is_not_proof_of_the_origin_and_page_content_cannot_impersonate_the_toolbar() {
    let mut cases = Vec::new();
    for address in [
        "https://meadow.org.evil.test",
        "https://meadow.org@other.org",
        "http://meadow.org",
        "https://meadow.org:9999",
        "https://other.org/meadow.org",
    ] {
        let mut s = page();
        s.elements[2].value = Some(address.into());
        cases.push(s);
    }
    let mut spoof = page();
    spoof.elements[2].path = "AXWindow/AXWebArea/AXToolbar/AXTextField".into();
    cases.push(spoof);
    let mut editing = page();
    editing.elements[2].focused = true;
    cases.push(editing);
    let mut duplicate = page();
    duplicate.elements.push(duplicate.elements[1].clone());
    cases.push(duplicate);
    let mut partial = page();
    partial.elements[1].label.push_str(" pricing");
    cases.push(partial);
    let mut fake_app = page();
    fake_app.info.bundle_id = "test.app".into();
    cases.push(fake_app);
    for snap in cases {
        let (p, llm) = pilot(snap);
        type_in(&p, REQUEST).await;
        idle(&p).await;
        assert!(clicks(&p.fake).is_empty());
        assert_eq!(snapshots_of(&p.fake, MAIL), 0);
        assert!(llm.requests().is_empty());
        assert_eq!(picks(&p.decider), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn duplicate_titles_never_pick_a_window() {
    let (p, _) = pilot(page());
    let mut other = page();
    other.info.win.window_id += 1;
    p.fake.add_window(other);
    type_in(&p, REQUEST).await;
    idle(&p).await;
    assert!(clicks(&p.fake).is_empty());
    assert_eq!(snapshots_of(&p.fake, MAIL), 0);
    assert_eq!(snapshots_of(&p.fake, PAGE), 0);
}

#[tokio::test(start_paused = true)]
async fn changing_sites_during_the_cursor_glide_cancels_the_click() {
    let (p, _) = pilot(page());
    type_in(&p, REQUEST).await;
    until(|| !p.ui.actions_at_cursor.lock().unwrap().is_empty()).await;
    let mut other = page();
    other.elements[2].value = Some("https://another.org".into());
    p.fake.add_window(other);
    idle(&p).await;
    assert!(clicks(&p.fake).is_empty());
}

#[tokio::test(start_paused = true)]
async fn delayed_link_navigation_waits_for_the_page_without_a_second_click() {
    let (p, llm) = pilot(page());
    p.fake.on_click("m:9", |s| s.elements[1].focused = true);
    type_in(&p, REQUEST).await;
    until(|| !cursors(&p.ui).is_empty()).await;
    assert!(
        bars(&p.ui)
            .iter()
            .any(|bar| bar.text == "Clicking in Safari")
    );
    assert!(clicks(&p.fake).is_empty());
    until(|| !clicks(&p.fake).is_empty()).await;
    tokio::time::sleep(ms(350)).await;
    assert!(status(&p).busy, "focus is not proof that a link opened");
    let mut next = page();
    next.info.title = "Spring".into();
    next.elements[2].value = Some("https://meadow.org/spring".into());
    p.fake.add_window(next);
    idle(&p).await;
    assert_eq!(status(&p).outcomes.last().unwrap().1.kind(), "done");
    assert_eq!(clicks(&p.fake), ["m:9"]);
    assert!(llm.requests().is_empty());
}

#[tokio::test(start_paused = true)]
async fn delayed_link_that_never_opens_is_bounded_and_cannot_claim_success() {
    let (p, llm) = pilot(page());
    p.fake.on_click("m:9", |_| {});
    type_in(&p, REQUEST).await;
    until(|| !clicks(&p.fake).is_empty()).await;
    let now = tokio::time::Instant::now();
    idle(&p).await;
    assert!(now.elapsed() < ms(2200));
    assert_eq!(status(&p).outcomes.last().unwrap().1.kind(), "failed");
    assert_eq!(clicks(&p.fake), ["m:9"]);
    assert!(llm.requests().is_empty());
}
