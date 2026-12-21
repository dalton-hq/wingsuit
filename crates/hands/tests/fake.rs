use std::time::{Duration, Instant};

use wingsuit_hands::ScrollPosition;
use wingsuit_hands::driver::{Driver, Effect, ElementRef};
use wingsuit_hands::error::DriverError;
use wingsuit_hands::fake::{DriverCall, FakeDriver, OnOpen};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef, WindowSnapshot};

const WIN: WindowRef = WindowRef {
    pid: 42,
    window_id: 7,
};

fn element(idx: u32, token: &str, role: &str, label: &str, value: Option<&str>) -> Element {
    Element {
        selected: false,
        idx,
        token: token.into(),
        role: role.into(),
        label: label.into(),
        value: value.map(Into::into),
        frame: Rect {
            x: 10.0,
            y: 10.0 + f64::from(idx) * 20.0,
            w: 100.0,
            h: 20.0,
        },
        enabled: true,
        focused: false,
        path: format!("AXWindow/{role}"),
        secure: false,
    }
}

fn notes_window() -> WindowSnapshot {
    WindowSnapshot {
        info: WindowInfo {
            win: WIN,
            app_name: "Notes".into(),
            bundle_id: "com.apple.Notes".into(),
            title: "Groceries".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 300.0,
            },
            on_screen: true,
            other_desktop: false,
            focused: false,
        },
        elements: vec![
            element(0, "s1:0", "AXTextArea", "Body", Some("milk")),
            element(1, "s1:1", "AXButton", "Done", None),
        ],
        t_ns: 0,
    }
}

fn eref(snap: &WindowSnapshot, idx: usize) -> ElementRef {
    ElementRef::from_element(snap.info.win, &snap.elements[idx])
}

fn fake_with_notes() -> (FakeDriver, WindowSnapshot) {
    let fake = FakeDriver::default();
    let snap = notes_window();
    fake.add_window(snap.clone());
    (fake, snap)
}

#[test]
fn display_frames_follow_the_current_layout_without_capturing() {
    let fake = FakeDriver::default();
    assert!(fake.display_frames().is_empty());
    let main = Rect {
        x: 0.,
        y: 0.,
        w: 1800.,
        h: 1169.,
    };
    let left = Rect {
        x: -2560.,
        y: -124.,
        w: 2560.,
        h: 1440.,
    };
    fake.set_display_frames(vec![
        main,
        left,
        main,
        Rect::default(),
        Rect { w: -1., ..main },
        Rect {
            y: f64::NAN,
            ..main
        },
        Rect {
            h: f64::INFINITY,
            ..main
        },
    ]);
    assert_eq!(fake.display_frames(), [main, left]);
    fake.set_display_frames(vec![main]);
    assert_eq!(fake.display_frames(), [main]);
    assert!(fake.calls().is_empty());
}

/// A driver on a Mac where one app, a browser no list knows, opens web links.
fn web_fake() -> FakeDriver {
    let fake = FakeDriver::default();
    fake.set_web_apps(&[("Kite", "com.example.Kite")]);
    fake
}

fn browser_window() -> WindowSnapshot {
    let mut page = notes_window();
    page.info.app_name = "Kite".into();
    page.info.bundle_id = "com.example.Kite".into();
    page.info.focused = true;
    page.elements = vec![
        element(
            2,
            "doc",
            "AXWebArea",
            "Groceries",
            Some("https://example.com/guide"),
        ),
        element(3, "ad", "AXWebArea", "Ad", Some("https://other.example/")),
    ];
    page.elements[1].path = "AXWindow/AXWebArea/AXWebArea".into();
    page
}

/// A page is a page by what the app is (LaunchServices says it opens web links) and by its tree,
/// whatever the browser is called: LaunchServices may list its bundle id in another case.
#[tokio::test]
async fn page_detected_in_unknown_browser_bundle() {
    let fake = web_fake();
    let mut page = browser_window();
    page.info.bundle_id = "com.example.kite".into();
    fake.add_window(page.clone());
    assert!(fake.opens_web("com.example.kite"));
    assert_eq!(
        fake.browser_address(&page.info).await.as_deref(),
        Some("https://example.com/guide")
    );
}

/// An app that shows web content in its own window (a chat app, a mail message) but does not
/// open web links is no browser: its document's address is never a page's.
#[tokio::test]
async fn app_web_view_without_https_handler_is_not_a_page() {
    let fake = web_fake();
    let mut page = browser_window();
    page.info.app_name = "Chat".into();
    page.info.bundle_id = "com.example.Chat".into();
    fake.add_window(page.clone());
    assert!(!fake.opens_web("com.example.Chat"));
    assert_eq!(fake.browser_address(&page.info).await, None);
}

#[tokio::test]
async fn browser_address_reads_only_the_current_top_level_document() {
    let fake = web_fake();
    let mut page = browser_window();
    assert_eq!(fake.browser_address(&page.info).await, None);
    fake.add_window(page.clone());
    assert_eq!(
        fake.browser_address(&page.info).await.as_deref(),
        Some("https://example.com/guide")
    );
    page.elements[0].value = Some("https://example.com/new/path?view=one#details".into());
    fake.add_window(page.clone());
    assert_eq!(
        fake.browser_address(&page.info).await.as_deref(),
        Some("https://example.com/new/path?view=one#details")
    );
    let original = page.info.clone();
    page.info.title = "Different tab".into();
    fake.add_window(page);
    assert_eq!(fake.browser_address(&original).await, None);
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn browser_address_rejects_unsupported_windows_and_ambiguous_or_missing_document_metadata() {
    for case in [
        "bundle",
        "private",
        "incognito",
        "blank",
        "minimized",
        "unfocused",
        "unbound",
        "two roots",
        "no root",
        "toolbar",
        "secure",
        "foreign tree",
        "file",
        "userinfo",
        "malformed",
    ] {
        let mut page = browser_window();
        match case {
            "bundle" => page.info.bundle_id = "com.example.Kite.untrusted".into(),
            "private" => page.info.title.push_str(" — Private Browsing"),
            "incognito" => page.info.title.push_str(" - Incognito"),
            "blank" => page.info.title.clear(),
            "minimized" => page.info.on_screen = false,
            "unfocused" => page.info.focused = false,
            "unbound" => page.info.win.window_id = 0,
            "two roots" => page.elements[1].path = "AXWindow/AXWebArea".into(),
            "no root" => {
                page.elements.remove(0);
            }
            "toolbar" => {
                page.elements[0].value = None;
                let mut draft = element(
                    4,
                    "url",
                    "AXTextField",
                    "smart search field",
                    Some("https://example.com/"),
                );
                draft.path = "AXWindow/AXToolbar/AXTextField".into();
                page.elements.push(draft);
            }
            "secure" => page.elements[0].secure = true,
            "foreign tree" => page.elements[0].path = "AXMenu/AXWebArea".into(),
            "file" => page.elements[0].value = Some("file:///private".into()),
            "userinfo" => {
                page.elements[0].value = Some("https://example.com@other.example/".into())
            }
            "malformed" => page.elements[0].value = Some("https:///example.com".into()),
            _ => unreachable!(),
        }
        let fake = web_fake();
        fake.add_window(page.clone());
        assert!(fake.browser_address(&page.info).await.is_none(), "{case}");
        assert!(fake.calls().is_empty());
    }
}

#[test]
fn scroll_proof_needs_a_shared_metric_moving_in_the_requested_direction() {
    let pos = |start, bar| ScrollPosition { start, bar };
    let top = pos(Some(0), Some(0.0));
    let middle = pos(Some(8), Some(0.5));
    assert!(top.moved(&middle, -1));
    assert!(middle.moved(&top, 1));
    assert!(!top.moved(&middle, 1));
    assert!(!middle.moved(&middle, 1));
    assert!(!top.moved(&middle, 0));
    assert!(top.moved(&pos(None, Some(1.0)), -4));
    assert!(top.moved(&pos(Some(2), None), -4));
    assert!(middle.moved(&pos(Some(8), Some(0.75)), -4));
    assert!(!middle.moved(&pos(Some(0), Some(0.75)), -4));
    assert!(!pos(Some(0), None).moved(&pos(None, Some(0.5)), -1));
    for invalid in [f64::NAN, f64::INFINITY, -0.2, 1.1] {
        assert!(!top.moved(&pos(None, Some(invalid)), -1));
    }
}

#[tokio::test]
async fn scroll_samples_require_the_bound_window_and_never_generate_input() {
    let (fake, snap) = fake_with_notes();
    let body = eref(&snap, 0);
    let before = ScrollPosition {
        start: Some(50),
        bar: None,
    };
    fake.set_scroll_positions(WIN, vec![Some(before), None]);
    let mut wrong = body.clone();
    wrong.win.window_id += 1;
    assert_eq!(fake.scroll_position(&snap.info, &wrong).await, None);
    wrong = body.clone();
    wrong.token.clear();
    assert_eq!(fake.scroll_position(&snap.info, &wrong).await, None);
    let mut renamed = snap.info.clone();
    renamed.title.push('!');
    assert_eq!(fake.scroll_position(&renamed, &body).await, None);
    fake.set_on_screen("Notes", false);
    assert_eq!(fake.scroll_position(&snap.info, &body).await, None);
    fake.set_on_screen("Notes", true);
    assert_eq!(fake.scroll_position(&snap.info, &body).await, Some(before));
    assert_eq!(fake.scroll_position(&snap.info, &body).await, None);
    assert_eq!(fake.scroll_position(&snap.info, &body).await, None);
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn records_calls_in_order() {
    let (fake, snap) = fake_with_notes();
    let body = eref(&snap, 0);
    fake.snapshot("A", WIN).await.unwrap();
    fake.click("A", &body).await.unwrap();
    fake.type_text("A", &body, " and eggs").await.unwrap();
    fake.press_keys("A", WIN, "cmd+z").await.unwrap();
    fake.end_session("A").await.unwrap();

    assert_eq!(
        fake.calls(),
        vec![
            DriverCall::Snapshot {
                session: "A".into(),
                win: WIN
            },
            DriverCall::Click {
                session: "A".into(),
                target: body.clone()
            },
            DriverCall::TypeText {
                session: "A".into(),
                target: body.clone(),
                text: " and eggs".into()
            },
            DriverCall::PressKeys {
                session: "A".into(),
                win: WIN,
                keys: "cmd+z".into()
            },
            DriverCall::EndSession {
                session: "A".into()
            },
        ]
    );
}

#[tokio::test]
async fn type_text_appends_value() {
    let (fake, snap) = fake_with_notes();
    let body = eref(&snap, 0);
    let out = fake.type_text("A", &body, " and eggs").await.unwrap();
    assert!(out.ok);
    assert!(out.background);
    assert_eq!(out.effect, Effect::Confirmed);
    let after = fake.snapshot("A", WIN).await.unwrap();
    assert_eq!(after.elements[0].value.as_deref(), Some("milk and eggs"));

    // An element without a value starts from empty.
    let done = eref(&snap, 1);
    fake.type_text("A", &done, "x").await.unwrap();
    assert_eq!(
        fake.snapshot_of(WIN).unwrap().elements[1].value.as_deref(),
        Some("x")
    );

    // set_value replaces instead of appending.
    fake.set_value("A", &body, "milk").await.unwrap();
    assert_eq!(
        fake.snapshot_of(WIN).unwrap().elements[0].value.as_deref(),
        Some("milk")
    );
}

#[tokio::test]
async fn click_effect_mutates_snapshot() {
    let (fake, snap) = fake_with_notes();
    fake.on_click("s1:1", |s: &mut WindowSnapshot| {
        s.info.title = "Groceries (done)".into();
        s.elements.pop();
    });
    let out = fake.click("A", &eref(&snap, 1)).await.unwrap();
    assert!(out.ok);
    let after = fake.snapshot_of(WIN).unwrap();
    assert_eq!(after.info.title, "Groceries (done)");
    assert_eq!(after.elements.len(), 1);

    // Clicking an element with no registered effect leaves the window alone.
    fake.click("A", &eref(&snap, 0)).await.unwrap();
    assert_eq!(fake.snapshot_of(WIN).unwrap(), after);
}

/// A key with an effect changes its window, like a click's: Return in a field can add the
/// item. Other keys, and the same key in another window, change nothing.
#[tokio::test]
async fn key_effect_mutates_snapshot() {
    let (fake, _) = fake_with_notes();
    fake.on_keys(WIN, "return", |s: &mut WindowSnapshot| {
        s.info.title = "Groceries (added)".into();
    });
    let out = fake.press_keys("A", WIN, "return").await.unwrap();
    assert!(out.ok);
    assert_eq!(out.effect, Effect::Confirmed);
    assert_eq!(
        fake.snapshot_of(WIN).unwrap().info.title,
        "Groceries (added)"
    );

    fake.on_keys(WIN, "return", |s: &mut WindowSnapshot| {
        s.info.title = "Again".into();
    });
    fake.press_keys("A", WIN, "tab").await.unwrap();
    assert_eq!(
        fake.snapshot_of(WIN).unwrap().info.title,
        "Groceries (added)"
    );
}

#[tokio::test]
async fn click_unknown_token_is_stale() {
    let (fake, snap) = fake_with_notes();
    let mut gone = eref(&snap, 1);
    gone.token = "s0:99".into();
    assert!(matches!(
        fake.click("A", &gone).await,
        Err(DriverError::StaleElement(_))
    ));
}

#[tokio::test]
async fn fail_next_once() {
    let (fake, _) = fake_with_notes();
    fake.fail_next(DriverError::Timeout);
    assert_eq!(fake.list_windows().await, Err(DriverError::Timeout));
    assert_eq!(fake.list_windows().await.unwrap().len(), 1);
    // The failed call is still recorded.
    assert_eq!(
        fake.calls(),
        vec![DriverCall::ListWindows, DriverCall::ListWindows]
    );
}

#[tokio::test]
async fn fail_on_targets_method_only() {
    let (fake, snap) = fake_with_notes();
    let done = eref(&snap, 1);
    fake.fail_on("click", DriverError::StaleElement("s1:1".into()));
    fake.fail_on("click", DriverError::BackgroundUnsupported("x".into()));

    // Snapshot calls are not affected by a queued click failure.
    assert!(fake.snapshot("A", WIN).await.is_ok());
    assert!(fake.snapshot("A", WIN).await.is_ok());

    assert_eq!(
        fake.click("A", &done).await,
        Err(DriverError::StaleElement("s1:1".into()))
    );
    assert_eq!(
        fake.click("A", &done).await,
        Err(DriverError::BackgroundUnsupported("x".into()))
    );
    assert!(fake.click("A", &done).await.is_ok());
}

#[tokio::test]
async fn unknown_window_not_found() {
    let fake = FakeDriver::default();
    let other = WindowRef {
        pid: 1,
        window_id: 2,
    };
    assert!(matches!(
        fake.snapshot("A", other).await,
        Err(DriverError::NotFound(_))
    ));
    assert!(matches!(
        fake.press_keys("A", other, "return").await,
        Err(DriverError::NotFound(_))
    ));
    assert!(matches!(
        fake.capture_png("A", other).await,
        Err(DriverError::NotFound(_))
    ));
    assert!(fake.snapshot_of(other).is_none());
}

#[tokio::test]
async fn latency_applied() {
    let (fake, _) = fake_with_notes();
    fake.set_latency(Duration::from_millis(60));
    let t0 = Instant::now();
    fake.snapshot("A", WIN).await.unwrap();
    assert!(t0.elapsed() >= Duration::from_millis(60));
}

#[tokio::test]
async fn open_app_creates_window() {
    let (fake, _) = fake_with_notes();
    let info = fake.open_app("A", "TextEdit").await.unwrap();
    assert_eq!(info.app_name, "TextEdit");
    assert_ne!(info.win, WIN);
    let snap = fake.snapshot("A", info.win).await.unwrap();
    assert!(snap.elements.is_empty());
    assert_eq!(fake.list_windows().await.unwrap().len(), 2);

    // A second open returns the existing window instead of making another.
    let again = fake.open_app("A", "TextEdit").await.unwrap();
    assert_eq!(again.win, info.win);
    let notes = fake.open_app("A", "Notes").await.unwrap();
    assert_eq!(notes.win, WIN);
    assert_eq!(fake.list_windows().await.unwrap().len(), 2);
}

#[tokio::test]
async fn apps_and_capture() {
    let (fake, _) = fake_with_notes();
    fake.set_apps(vec!["Notes".into(), "Mail".into()]);
    assert_eq!(fake.list_apps().await.unwrap(), vec!["Notes", "Mail"]);
    let png = fake.capture_png("A", WIN).await.unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
}

#[tokio::test]
async fn usable_as_trait_object() {
    let (fake, snap) = fake_with_notes();
    let d: std::sync::Arc<dyn Driver> = std::sync::Arc::new(fake);
    let out = d.scroll("A", &eref(&snap, 0), -5).await.unwrap();
    assert!(out.ok);
    let out = d.click_point("A", WIN, 50.0, 50.0).await.unwrap();
    assert!(out.ok);
}

/// A click effect that calls back into the fake (here: opening a sheet as a
/// second window) must not deadlock. The click runs on its own thread so a
/// regression fails the test after a timeout instead of hanging the suite.
#[test]
fn click_effect_may_call_back_into_the_fake() {
    const SHEET: WindowRef = WindowRef {
        pid: 42,
        window_id: 8,
    };
    let (fake, snap) = fake_with_notes();
    let fake = std::sync::Arc::new(fake);
    let inner = fake.clone();
    fake.on_click("s1:1", move |s: &mut WindowSnapshot| {
        s.info.title = "Groceries (sheet open)".into();
        let mut sheet = notes_window();
        sheet.info.win = SHEET;
        sheet.info.title = "Sheet".into();
        inner.add_window(sheet);
        // Reading the fake from inside the effect works too.
        assert_eq!(inner.calls().len(), 1);
    });

    let (tx, rx) = std::sync::mpsc::channel();
    let driver = fake.clone();
    let target = eref(&snap, 1);
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _ = tx.send(rt.block_on(driver.click("A", &target)));
    });
    let out = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("click deadlocked: the on_click effect ran while the fake's lock was held");
    assert!(out.unwrap().ok);
    assert_eq!(
        fake.snapshot_of(WIN).unwrap().info.title,
        "Groceries (sheet open)"
    );
    assert_eq!(fake.snapshot_of(SHEET).unwrap().info.title, "Sheet");
}

#[tokio::test]
async fn open_app_window_can_show_up_late() {
    let (fake, _) = fake_with_notes();
    let mut mail = notes_window();
    mail.info.win = WindowRef {
        pid: 50,
        window_id: 9,
    };
    mail.info.app_name = "Mail".into();
    fake.on_open(
        "Mail",
        OnOpen::Later {
            snapshot: mail.clone(),
            after: Duration::from_millis(40),
        },
    );
    // A cold launch returns before the app's first window exists.
    let info = fake.open_app("A", "Mail").await.unwrap();
    assert_eq!(info.app_name, "Mail");
    assert!(!info.on_screen);
    let apps = |ws: Vec<WindowInfo>| ws.into_iter().map(|w| w.app_name).collect::<Vec<_>>();
    assert_eq!(apps(fake.list_windows().await.unwrap()), vec!["Notes"]);
    // Opening it again does not make a second one.
    fake.open_app("A", "Mail").await.unwrap();

    tokio::time::sleep(Duration::from_millis(60)).await;
    let mut listed = apps(fake.list_windows().await.unwrap());
    listed.sort();
    assert_eq!(listed, vec!["Mail", "Notes"]);
    assert_eq!(fake.snapshot_of(mail.info.win), Some(mail));
}

#[tokio::test]
async fn open_app_window_can_never_show_up() {
    let (fake, _) = fake_with_notes();
    fake.on_open("Mail", OnOpen::Never);
    let info = fake.open_app("A", "Mail").await.unwrap();
    assert_eq!(info.app_name, "Mail");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(fake.list_windows().await.unwrap().len(), 1);
}

#[tokio::test]
async fn refuse_nth_is_not_delivered_once() {
    let (fake, snap) = fake_with_notes();
    fake.refuse_nth("press_keys", 2);
    assert!(fake.press_keys("A", WIN, "delete").await.unwrap().ok);
    // Clicks do not count toward the press_keys refusal.
    assert!(fake.click("A", &eref(&snap, 1)).await.unwrap().ok);
    let refused = fake.press_keys("A", WIN, "delete").await.unwrap();
    assert!(!refused.ok);
    assert!(fake.press_keys("A", WIN, "delete").await.unwrap().ok);

    // A refused type_text leaves the field as it was.
    fake.refuse_nth("type_text", 1);
    let body = eref(&snap, 0);
    assert!(!fake.type_text("A", &body, " and eggs").await.unwrap().ok);
    assert_eq!(
        fake.snapshot_of(WIN).unwrap().elements[0].value.as_deref(),
        Some("milk")
    );
}

#[tokio::test]
async fn set_foreground_allowed_is_recorded_per_session() {
    let (d, _) = fake_with_notes();
    assert!(!d.foreground_allowed("A"), "background only by default");
    d.set_foreground_allowed("A", true).await.unwrap();
    assert!(d.foreground_allowed("A"));
    assert!(!d.foreground_allowed("B"), "per session");
    d.set_foreground_allowed("A", false).await.unwrap();
    assert!(!d.foreground_allowed("A"));
    let fg: Vec<DriverCall> = d
        .calls()
        .into_iter()
        .filter(|c| matches!(c, DriverCall::SetForegroundAllowed { .. }))
        .collect();
    assert_eq!(
        fg,
        vec![
            DriverCall::SetForegroundAllowed {
                session: "A".into(),
                allowed: true
            },
            DriverCall::SetForegroundAllowed {
                session: "A".into(),
                allowed: false
            },
        ]
    );
    assert_eq!(fg[0].method(), "set_foreground_allowed");
}

#[tokio::test]
async fn an_app_that_refuses_background_input_takes_it_only_in_the_foreground() {
    let (d, snap) = fake_with_notes();
    d.needs_foreground("click");
    let done = eref(&snap, 1);
    assert!(matches!(
        d.click("A", &done).await,
        Err(DriverError::BackgroundUnsupported(_))
    ));
    d.set_foreground_allowed("A", true).await.unwrap();
    assert!(d.click("A", &done).await.unwrap().ok);
    // Another session is still background only.
    assert!(matches!(
        d.click("B", &done).await,
        Err(DriverError::BackgroundUnsupported(_))
    ));
    // Other methods are unaffected.
    assert!(d.type_text("B", &eref(&snap, 0), " eggs").await.is_ok());
}

/// A drag is recorded with its window and both ends in screen points, runs the window's drag
/// effect, and is refused like any other call of an app that takes input only in front.
#[tokio::test]
async fn a_drag_is_recorded_with_both_ends_and_runs_its_effect() {
    let (d, _) = fake_with_notes();
    d.on_drag(WIN, |snap| snap.elements.retain(|e| e.label != "Done"));
    let out = d
        .drag("A", WIN, (60.0, 40.0), (200.0, 250.0))
        .await
        .unwrap();
    assert!(out.ok);
    assert_eq!(out.effect, Effect::Unverifiable, "a drag is never verified");
    assert_eq!(
        d.calls(),
        vec![DriverCall::Drag {
            session: "A".into(),
            win: WIN,
            from: (60.0, 40.0),
            to: (200.0, 250.0),
        }]
    );
    assert_eq!(d.calls()[0].method(), "drag");
    assert!(
        d.snapshot_of(WIN)
            .unwrap()
            .elements
            .iter()
            .all(|e| e.label != "Done")
    );
    // A window that is not there is not dragged in.
    let gone = WindowRef {
        pid: 1,
        window_id: 1,
    };
    assert!(matches!(
        d.drag("A", gone, (1.0, 1.0), (2.0, 2.0)).await,
        Err(DriverError::NotFound(_))
    ));
    d.needs_foreground("drag");
    assert!(matches!(
        d.drag("A", WIN, (60.0, 40.0), (200.0, 250.0)).await,
        Err(DriverError::BackgroundUnsupported(_))
    ));
}

/// A driver with no route for a drag refuses it, as it does any background action it cannot do.
#[tokio::test]
async fn a_driver_without_a_drag_route_refuses_it() {
    struct NoDrag(FakeDriver);
    #[async_trait::async_trait]
    impl Driver for NoDrag {
        async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
            self.0.list_windows().await
        }
        async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
            self.0.list_apps().await
        }
        async fn snapshot(&self, s: &str, w: WindowRef) -> Result<WindowSnapshot, DriverError> {
            self.0.snapshot(s, w).await
        }
        async fn click(
            &self,
            s: &str,
            t: &ElementRef,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            self.0.click(s, t).await
        }
        async fn click_point(
            &self,
            s: &str,
            w: WindowRef,
            x: f64,
            y: f64,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            self.0.click_point(s, w, x, y).await
        }
        async fn type_text(
            &self,
            s: &str,
            t: &ElementRef,
            text: &str,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            self.0.type_text(s, t, text).await
        }
        async fn press_keys(
            &self,
            s: &str,
            w: WindowRef,
            keys: &str,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            self.0.press_keys(s, w, keys).await
        }
        async fn scroll(
            &self,
            s: &str,
            t: &ElementRef,
            dy: i32,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            self.0.scroll(s, t, dy).await
        }
        async fn set_value(
            &self,
            s: &str,
            t: &ElementRef,
            v: &str,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            self.0.set_value(s, t, v).await
        }
        async fn open_app(&self, s: &str, app: &str) -> Result<WindowInfo, DriverError> {
            self.0.open_app(s, app).await
        }
        async fn capture_png(&self, s: &str, w: WindowRef) -> Result<Vec<u8>, DriverError> {
            self.0.capture_png(s, w).await
        }
        async fn end_session(&self, s: &str) -> Result<(), DriverError> {
            self.0.end_session(s).await
        }
    }
    let (fake, _) = fake_with_notes();
    let d = NoDrag(fake);
    assert_eq!(
        d.drag("A", WIN, (60.0, 40.0), (200.0, 250.0)).await,
        Err(DriverError::BackgroundUnsupported("drag".into()))
    );
    assert!(d.0.calls().is_empty());
}

// ---------------------------------------------------------------- menus

fn menu(path: &[&str], enabled: bool) -> wingsuit_proto::screen::MenuCommand {
    wingsuit_proto::screen::MenuCommand {
        path: path.iter().map(|s| s.to_string()).collect(),
        enabled,
        shortcut: None,
    }
}

fn strings(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| s.to_string()).collect()
}

#[tokio::test]
async fn scripted_menus_are_read_and_pressed() {
    let d = FakeDriver::default();
    d.add_window(notes_window());
    assert!(
        d.menu_commands(WIN).await.unwrap().is_empty(),
        "none scripted"
    );
    d.set_menus(
        WIN.pid,
        vec![
            menu(&["Playback", "Play"], true),
            menu(&["Playback", "Next"], false),
        ],
    );
    let title = Rect {
        x: 240.0,
        y: 0.0,
        w: 70.0,
        h: 24.0,
    };
    d.set_menu_title_frame(WIN.pid, "Playback", title);
    assert_eq!(d.menu_commands(WIN).await.unwrap().len(), 2);
    assert_eq!(d.menu_title_frame(WIN, "Playback").await, Some(title));
    assert_eq!(d.menu_title_frame(WIN, "File").await, None);

    // Play becomes Pause, as Spotify's does.
    d.on_menu_press(&["Playback", "Play"], |menus, _win| {
        for m in menus.iter_mut() {
            if m.path == ["Playback", "Play"] {
                m.path[1] = "Pause".into();
            }
        }
    });
    let out = d
        .press_menu("s", WIN, &strings(&["Playback", "Play"]))
        .await
        .unwrap();
    assert!(out.ok && out.background);
    assert_eq!(out.effect, Effect::Unverifiable);
    let now = d.menu_commands(WIN).await.unwrap();
    assert!(now.iter().any(|m| m.path == ["Playback", "Pause"]));
    assert!(d.calls().contains(&DriverCall::PressMenu {
        session: "s".into(),
        win: WIN,
        path: strings(&["Playback", "Play"]),
    }));
    assert!(d.calls().contains(&DriverCall::MenuCommands { win: WIN }));

    // Disabled or missing: refused as not found.
    for p in [&["Playback", "Next"][..], &["Playback", "Stop"]] {
        assert!(matches!(
            d.press_menu("s", WIN, &strings(p)).await,
            Err(DriverError::NotFound(_))
        ));
    }
}

#[tokio::test]
async fn a_menu_press_can_change_the_window_and_fail_like_any_call() {
    let d = FakeDriver::default();
    d.add_window(notes_window());
    d.set_menus(WIN.pid, vec![menu(&["File", "New Note"], true)]);
    d.on_menu_press(&["File", "New Note"], |_menus, win| {
        if let Some(win) = win {
            win.info.title = "New Note".into();
        }
    });
    d.press_menu("s", WIN, &strings(&["File", "New Note"]))
        .await
        .unwrap();
    assert_eq!(d.snapshot_of(WIN).unwrap().info.title, "New Note");
    d.fail_on(
        "press_menu",
        DriverError::Permission("accessibility".into()),
    );
    assert!(matches!(
        d.press_menu("s", WIN, &strings(&["File", "New Note"]))
            .await,
        Err(DriverError::Permission(_))
    ));
    d.fail_on("menu_commands", DriverError::Timeout);
    assert!(matches!(
        d.menu_commands(WIN).await,
        Err(DriverError::Timeout)
    ));
}

/// A page that answers only the real mouse (LinkedIn Tango): an accessibility press and a
/// background point click are delivered and change nothing. A point click in a session allowed
/// the foreground lands on the element under the pointer and runs its effect.
#[tokio::test]
async fn a_pointer_only_window_answers_only_a_foreground_point_click() {
    let (fake, snap) = fake_with_notes();
    fake.pointer_only(WIN);
    fake.on_click("s1:1", |s: &mut WindowSnapshot| {
        s.info.title = "Groceries (done)".into();
    });
    let out = fake.click("A", &eref(&snap, 1)).await.unwrap();
    assert!(out.ok);
    assert_eq!(out.effect, Effect::Unverifiable);
    let f = snap.elements[1].frame;
    let (x, y) = (f.x + f.w / 2.0, f.y + f.h / 2.0);
    fake.click_point("A", WIN, x, y).await.unwrap();
    assert_eq!(fake.snapshot_of(WIN).unwrap(), snap);

    fake.set_foreground_allowed("A", true).await.unwrap();
    // Nothing under the point: nothing changes.
    fake.click_point("A", WIN, 9_000.0, 9_000.0).await.unwrap();
    assert_eq!(fake.snapshot_of(WIN).unwrap(), snap);
    fake.click_point("A", WIN, x, y).await.unwrap();
    assert_eq!(
        fake.snapshot_of(WIN).unwrap().info.title,
        "Groceries (done)"
    );
}

/// The caret goes right before or right after the first occurrence of the words, selecting
/// nothing, counted in UTF-16 units as AppKit counts them; words the field does not hold, or a
/// password field, put no caret.
#[tokio::test]
async fn the_caret_goes_before_or_after_the_words_and_selects_nothing() {
    let (fake, mut snap) = fake_with_notes();
    snap.elements[0].value = Some("Café list\nThe dog runs".into());
    fake.add_window(snap.clone());
    let field = snap.elements[0].clone();

    let out = fake
        .caret_at(&snap.info, &field, "runs", true)
        .await
        .unwrap();
    assert!(out.ok);
    assert_eq!(fake.text_caret(&snap.info, &field).await, Some((22, 0)));
    fake.caret_at(&snap.info, &field, "dog", false)
        .await
        .unwrap();
    assert_eq!(fake.text_caret(&snap.info, &field).await, Some((14, 0)));
    assert!(fake.calls().contains(&DriverCall::CaretAt {
        win: WIN,
        token: "s1:0".into(),
        text: "dog".into(),
        after: false,
    }));

    assert_eq!(
        fake.caret_at(&snap.info, &field, "cat", true).await,
        Err(DriverError::NotFound("that text".into()))
    );
    let mut secret = field.clone();
    snap.elements[0].secure = true;
    secret.secure = true;
    fake.add_window(snap.clone());
    assert!(
        fake.caret_at(&snap.info, &secret, "dog", true)
            .await
            .is_err()
    );
}
