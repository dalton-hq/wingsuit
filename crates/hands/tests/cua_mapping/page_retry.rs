use super::*;

const WIN: WindowRef = WindowRef {
    pid: 77,
    window_id: 401,
};
const URL: &str = "https://site.test/tools?a=1#view";

fn page() -> Value {
    json!({
        "pid": WIN.pid,
        "window_id": WIN.window_id,
        "app_name": "Safari",
        "window_title": "Tools",
        "truncated": true,
        "elements_complete": false,
        "elements": [
            {"role":"AXWindow","element_index":0},
            {"role":"AXWebArea","element_index":1,"parent_index":0,"url":URL},
            {"role":"AXWebArea","element_index":2,"parent_index":1,"url":"https://frame.test/"},
            {"role":"AXLink","element_index":3,"parent_index":2,"url":URL,"value":"current"},
            {"role":"AXButton","element_index":4,"parent_index":1,"label":"Next","element_token":"new:4","enabled":false},
            {"role":"AXToolbar","element_index":5,"parent_index":0},
            {"role":"AXTextField","element_index":6,"parent_index":5,"label":"Smart Search Field","value":"unsubmitted draft"}
        ]
    })
}

fn no_toolbar() -> Value {
    let mut state = page();
    state["elements"].as_array_mut().unwrap().truncate(5);
    state["elements"][4]["element_token"] = json!("old:4");
    state["elements"][4]["enabled"] = json!(true);
    state
}

fn browser(first: Value, second: Value) -> FakeCua {
    let fake = FakeCua::new(&[]);
    fake.set(
        "list_apps",
        json!({"structuredContent":{"apps":[
            {"pid":WIN.pid,"bundle_id":"com.apple.Safari"}
        ]}}),
    );
    fake.once.lock().unwrap().insert(
        "get_window_state".into(),
        json!({"structuredContent":first}),
    );
    fake.set("get_window_state", json!({"structuredContent":second}));
    fake
}

#[tokio::test]
async fn late_browser_toolbar_replaces_the_entire_snapshot_once() {
    let fake = browser(no_toolbar(), page());
    let snap = fake.web_driver().page_snapshot("A", WIN).await.unwrap();
    assert_eq!(snap.info.win, WIN);
    assert_eq!(snap.elements.len(), 7);
    assert_eq!(snap.elements[1].value.as_deref(), Some(URL));
    assert_eq!(snap.elements[4].token, "new:4");
    assert!(!snap.elements[4].enabled);
    for i in [2, 3, 6] {
        assert!(snap.elements[i].value.is_none());
    }
    let calls = fake.tool_calls();
    assert!(calls.iter().all(|(_, name, _)| matches!(
        name.as_str(),
        "start_session" | "list_apps" | "get_window_state"
    )));
    let reads = calls
        .iter()
        .filter(|(_, name, _)| name == "get_window_state")
        .collect::<Vec<_>>();
    assert_eq!(reads.len(), 2);
    assert_eq!(reads[0].0, reads[1].0);
    let mut expected = json!({
        "pid":WIN.pid, "window_id":WIN.window_id, "session":"A",
        "tree_format":"elements", "include_screenshot":false, "max_elements":768
    });
    assert_eq!(reads[0].2, expected);
    expected["max_elements"] = json!(1536);
    expected["timeout_ms"] = json!(1000);
    assert_eq!(reads[1].2, expected);
}

#[tokio::test]
async fn a_truncated_page_with_only_nested_controls_gets_one_more_read() {
    let mut first = page();
    first["truncation_reason"] = json!("max_elements");
    first["elements"].as_array_mut().unwrap().remove(4);
    let mut next = page();
    next["elements"][4]["enabled"] = json!(true);
    let fake = browser(first.clone(), next);
    let latest = fake.web_driver().page_snapshot("A", WIN).await.unwrap();
    assert_eq!(latest.elements[4].token, "new:4");
    assert!(latest.elements[4].enabled);
    assert_eq!(fake.count("get_window_state"), 2);

    // A second truncated result never starts a third read.
    let fake = browser(first.clone(), first);
    fake.web_driver().page_snapshot("A", WIN).await.unwrap();
    assert_eq!(fake.count("get_window_state"), 2);
}

/// The page with its button and one line of text at `y`s, in a window 800 tall at 40.
fn scrolled(button: f64, line: f64) -> Value {
    let mut state = page();
    state["truncation_reason"] = json!("max_elements");
    let at = |y: f64, h: f64| json!({"x": 0.0, "y": y, "w": 900.0, "h": h});
    let elements = state["elements"].as_array_mut().unwrap();
    elements[0]["frame"] = at(40.0, 800.0);
    elements[1]["frame"] = at(120.0, 720.0);
    elements[4]["frame"] = at(button, 24.0);
    elements.push(json!({
        "role":"AXStaticText","element_index":7,"parent_index":1,"label":"Chapter one",
        "frame": at(line, if line > 800.0 { 1.0 } else { 18.0 })
    }));
    state
}

#[tokio::test]
async fn a_page_scrolled_past_what_was_read_is_read_further() {
    // Everything read lies above what the window shows: the part on screen was never reached.
    let fake = browser(scrolled(-4000.0, -600.0), scrolled(300.0, 400.0));
    let snap = fake.web_driver().page_snapshot("A", WIN).await.unwrap();
    assert_eq!(snap.elements[4].frame.y, 300.0);
    let calls = fake.tool_calls();
    let further = calls
        .iter()
        .filter(|(_, name, _)| name == "get_window_state")
        .nth(1)
        .expect("a second read");
    assert_eq!(further.2["max_elements"], 6144);
    assert_eq!(further.2["timeout_ms"], 2000);

    // A line below the window (Chromium puts it on the window's lower edge): what shows was
    // read, however long the page goes on.
    for below in [839.0, 5000.0] {
        let fake = browser(scrolled(300.0, below), page());
        fake.web_driver().page_snapshot("A", WIN).await.unwrap();
        assert_eq!(fake.count("get_window_state"), 1, "{below}");
    }
}

#[tokio::test]
async fn incomplete_or_untrusted_pages_do_not_trigger_a_larger_walk() {
    let mut cases = vec![page()];
    let mut absent = no_toolbar();
    absent.as_object_mut().unwrap().remove("truncated");
    cases.push(absent);
    let mut ambiguous = no_toolbar();
    ambiguous["elements"][2]["parent_index"] = json!(0);
    cases.push(ambiguous);
    for (key, value) in [
        ("truncated", json!(false)),
        ("truncation_reason", json!("timeout")),
        ("truncation_reason", json!("max_depth")),
        ("degraded", json!(true)),
        ("window_title", json!("Private Browsing")),
        ("window_id", json!(999)),
    ] {
        let mut first = no_toolbar();
        first[key] = value;
        cases.push(first);
    }
    for url in ["", "https://user@site.test/tools", "file:///tools"] {
        let mut first = no_toolbar();
        first["elements"][1]["url"] = json!(url);
        cases.push(first);
    }
    for (key, value) in [
        ("enabled", json!(false)),
        ("focused", json!(true)),
        ("is_password", json!(true)),
        ("value", json!("https://different.test/")),
    ] {
        let mut first = page();
        first["elements"][6][key] = value;
        first["elements"].as_array_mut().unwrap().remove(4);
        cases.push(first);
    }
    for (i, first) in cases.into_iter().enumerate() {
        let fake = browser(first, page());
        fake.web_driver().page_snapshot("A", WIN).await.unwrap();
        assert_eq!(fake.count("get_window_state"), 1, "case {i}");
    }
    let fake = browser(no_toolbar(), page());
    fake.set("list_apps", json!({"structuredContent":{"apps":[]}}));
    fake.web_driver().page_snapshot("A", WIN).await.unwrap();
    assert_eq!(fake.count("get_window_state"), 1);
    // An app that shows a web document but does not open web links is no browser.
    let fake = browser(no_toolbar(), page());
    fake.driver().page_snapshot("A", WIN).await.unwrap();
    assert_eq!(fake.count("get_window_state"), 1);

    let fake = browser(no_toolbar(), no_toolbar());
    let driver = fake.web_driver();
    driver.snapshot("A", WIN).await.unwrap();
    driver.article_snapshot("A", WIN).await.unwrap();
    assert_eq!(fake.count("get_window_state"), 2);
}

#[tokio::test]
async fn a_changed_or_unverified_second_document_cannot_supply_tokens() {
    let mut cases = vec![no_toolbar()];
    for (key, value) in [
        ("window_title", json!("Another page")),
        ("window_id", json!(76)),
        ("pid", json!(100)),
        ("app_name", json!("Other")),
        ("degraded", json!(true)),
    ] {
        let mut second = page();
        second[key] = value;
        cases.push(second);
    }
    let mut changed = page();
    changed["elements"][1]["url"] = json!("https://site.test/tools?a=2#view");
    cases.push(changed);
    let mut editing = page();
    editing["elements"][6]["focused"] = json!(true);
    cases.push(editing);
    let mut navigating = page();
    navigating["elements"][6]["value"] = json!("https://site.test/next");
    cases.push(navigating);
    for (i, second) in cases.into_iter().enumerate() {
        let fake = browser(no_toolbar(), second);
        let result = fake.web_driver().page_snapshot("A", WIN).await;
        assert!(
            matches!(result, Err(DriverError::StaleElement(_))),
            "case {i}"
        );
        assert_eq!(fake.count("get_window_state"), 2);
    }
}

#[tokio::test]
async fn a_failed_second_walk_never_falls_back_to_the_first_tokens() {
    let fake = browser(no_toolbar(), page());
    fake.set("get_window_state", json!({"isError":true}));
    let result = fake.web_driver().page_snapshot("A", WIN).await;
    assert!(matches!(result, Err(DriverError::Protocol(_))));
    assert_eq!(fake.count("get_window_state"), 2);
}
