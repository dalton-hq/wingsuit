//! cua-driver result mapping, checked against the captured fixtures in
//! `docs/reference/cua-driver-fixtures/`, and the request arguments
//! `CuaMcpDriver` sends, checked against a scripted fake server.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use wingsuit_hands::cua::{self, CuaMcpDriver};
use wingsuit_hands::driver::{Driver, Effect, ElementRef, Press};
use wingsuit_hands::error::DriverError;
use wingsuit_hands::mcp::{McpClient, rpc_result};
use wingsuit_proto::screen::{Rect, WindowRef, WindowSnapshot};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/cua-driver-fixtures")
}

fn fixture(name: &str) -> Value {
    let path = fixtures_dir().join(name);
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

/// The JSON-RPC `result` of a fixture.
fn result(name: &str) -> Value {
    fixture(name)["response"]["result"].clone()
}

fn structured(name: &str) -> Value {
    result(name)["structuredContent"].clone()
}

const TEXTEDIT: WindowRef = WindowRef {
    pid: 58107,
    window_id: 94013,
};

// ---------------------------------------------------------------- parsing

#[test]
fn synthetic_connections_never_read_the_hosts_display_frames() {
    let driver = CuaMcpDriver::with_connector(|| panic!("no connection expected"));
    assert!(driver.display_frames().is_empty());
}

#[test]
fn a_fresh_window_read_reports_a_space_switch_without_trusting_driver_prose() {
    let mut state = structured("get_window_state_elements.json");
    state["off_space_staleness"] = json!("not a visibility flag");
    assert!(cua::parse_window_state(&state).unwrap().info.on_screen);
    state["on_current_space"] = json!(false);
    let info = cua::parse_window_state(&state).unwrap().info;
    assert!(!info.on_screen && info.other_desktop && info.workable());
    state["minimized"] = json!(true);
    assert!(!cua::parse_window_state(&state).unwrap().info.workable());
}

#[test]
fn window_state_fixture_to_snapshot() {
    let snap = cua::parse_window_state(&structured("get_window_state_elements.json")).unwrap();
    assert_eq!(snap.info.win, TEXTEDIT);
    assert_eq!(snap.info.app_name, "TextEdit");
    assert_eq!(snap.info.title, "wingsuit-probe.txt");
    assert_eq!(
        snap.info.frame,
        Rect {
            x: 195.0,
            y: 92.0,
            w: 656.0,
            h: 422.0
        }
    );
    // 15 controls, then the 2 rows the window only displays (its title's icon and text).
    assert_eq!(snap.elements.len(), 17);
    assert!(snap.elements[15..].iter().all(|e| e.token.is_empty()));
    assert_eq!(
        snap.elements[16].value.as_deref(),
        Some("wingsuit-probe.txt")
    );
    for (i, e) in snap.elements.iter().enumerate() {
        assert_eq!(e.idx, i as u32, "idx follows document order");
    }
    let text = &snap.elements[1];
    assert_eq!(text.role, "AXTextArea");
    assert_eq!(text.label, "First Text View");
    assert_eq!(text.token, "s00000003:1");
    assert_eq!(text.path, "AXWindow/AXTextArea");
    assert_eq!(
        text.frame,
        Rect {
            x: 195.0,
            y: 124.0,
            w: 656.0,
            h: 384.0
        }
    );
    assert!(text.enabled, "enabled defaults to true when absent");
    let menu = &snap.elements[5];
    assert_eq!(menu.role, "AXMenuButton");
    assert_eq!(menu.label, "document actions");
    assert!(!menu.enabled);
    // A label falls back to the title.
    let mut no_label = structured("get_window_state_elements.json");
    no_label["elements"][7]
        .as_object_mut()
        .unwrap()
        .remove("label");
    let snap = cua::parse_window_state(&no_label).unwrap();
    assert_eq!(snap.elements[7].label, "Apple");
    assert_eq!(snap.elements[7].path, "AXMenuBar/AXMenuBarItem");
}

/// Text a window only displays comes as `observations`, rows with no token: Calculator's
/// display is one. They are read as elements after the controls, with no token, so a model
/// reads the result and a press that changes only the display shows a change. Breaks if they
/// are dropped: Calculator worked out 1234 × 56 and every digit after the first read as a press
/// that changed nothing, and the answer came from a picture (2026-12-18).
#[test]
fn display_rows_are_read_after_the_controls_with_no_token() {
    let sc = json!({
        "pid": 7, "window_id": 9, "app_name": "Calculator", "window_title": "Calculator",
        "elements": [
            {"element_index": 0, "element_token": "s00000001:0", "role": "AXWindow", "depth": 0,
             "frame": {"x": 400.0, "y": 200.0, "w": 230.0, "h": 400.0}},
            {"element_index": 1, "element_token": "s00000001:1", "role": "AXScrollArea",
             "label": "Edit field", "depth": 1, "parent_index": 0,
             "frame": {"x": 404.0, "y": 260.0, "w": 220.0, "h": 40.0}},
            {"element_index": 2, "element_token": "s00000001:2", "role": "AXButton",
             "label": "7", "depth": 1, "parent_index": 0,
             "frame": {"x": 404.0, "y": 320.0, "w": 48.0, "h": 48.0}}
        ],
        "observations": [
            {"role": "AXStaticText", "depth": 2, "parent_index": 1, "label": "\u{200e}69,104",
             "value": "\u{200e}69,104", "frame": {"x": 504.5, "y": 263.0, "w": 95.5, "h": 36.0}}
        ]
    });
    let snap = cua::parse_window_state(&sc).unwrap();
    assert_eq!(snap.elements.len(), 4);
    let shown = &snap.elements[3];
    assert_eq!(shown.idx, 3);
    assert_eq!(shown.token, "", "a display row can't be acted on");
    assert_eq!(shown.role, "AXStaticText");
    assert_eq!(shown.value.as_deref(), Some("\u{200e}69,104"));
    assert_eq!(shown.path, "AXWindow/AXScrollArea/AXStaticText");
    assert_eq!(
        shown.frame,
        Rect {
            x: 504.5,
            y: 263.0,
            w: 95.5,
            h: 36.0
        }
    );
    let mut before = snap.clone();
    before.elements[3].value = Some("\u{200e}1,234".into());
    assert_ne!(before.digest(), snap.digest(), "the display's change shows");
}

/// The traffic lights carry no name of their own, only a subrole: they get one, so no model
/// ever sees three nameless buttons (Spotify's "play" picked full screen at 0.27).
#[test]
fn window_buttons_are_named_from_their_subrole() {
    let mut sc = structured("get_window_state_elements.json");
    let snap = cua::parse_window_state(&sc).unwrap();
    assert_eq!(snap.elements[2].label, "close window");
    assert_eq!(snap.elements[3].label, "full screen");
    assert_eq!(snap.elements[4].label, "minimize window");
    sc["elements"][3]["subrole"] = json!("AXZoomButton");
    // A label the app gave wins.
    sc["elements"][4]["label"] = json!("Hide");
    let snap = cua::parse_window_state(&sc).unwrap();
    assert_eq!(snap.elements[3].label, "zoom window");
    assert_eq!(snap.elements[4].label, "Hide");
}

/// A password field: macOS says `AXTextField` with subrole `AXSecureTextField`, and cua-driver
/// declares `is_password`. The role stays as sent; the element is marked secure.
#[test]
fn password_rows_are_marked_secure() {
    let mut sc = structured("get_window_state_elements.json");
    sc["elements"][1] = json!({
        "element_index": 1, "element_token": "s00000003:1", "role": "AXTextField",
        "subrole": "AXSecureTextField", "is_password": true, "label": "Password",
        "depth": 1, "parent_index": 0, "frame": {"x": 1.0, "y": 2.0, "w": 3.0, "h": 4.0}
    });
    // Either signal alone is enough.
    sc["elements"][2]["is_password"] = json!(true);
    sc["elements"][3]["subrole"] = json!("AXSecureTextField");
    let snap = cua::parse_window_state(&sc).unwrap();
    let pw = &snap.elements[1];
    assert_eq!(
        pw.role, "AXTextField",
        "the role is kept as the driver sent it"
    );
    assert!(pw.secure);
    assert!(snap.elements[2].secure);
    assert!(snap.elements[3].secure);
    assert!(!snap.elements[4].secure, "an ordinary row is not secure");
}

/// Fix round 4, Important 2 (a): a text field whose label, title, description, placeholder,
/// help or identifier names a secret (a plain CVC or one-time-code box) is treated as a
/// password field, so its value never leaves it. A button that names one is not, nor a text
/// field whose names name none.
#[test]
fn text_rows_named_for_a_secret_are_marked_secure() {
    let row = |idx: i64, role: &str, key: &str, name: &str| {
        let mut r = json!({
            "element_index": idx, "element_token": format!("s00000003:{idx}"), "role": role,
            "label": "", "depth": 1, "parent_index": 0,
            "frame": {"x": 1.0, "y": 2.0, "w": 3.0, "h": 4.0}
        });
        r[key] = json!(name);
        r
    };
    let mut sc = structured("get_window_state_elements.json");
    sc["elements"] = json!([
        sc["elements"][0].clone(),
        row(1, "AXTextField", "label", "Security code"),
        row(2, "AXTextField", "title", "CVC"),
        row(3, "AXTextField", "description", "Your PIN"),
        row(4, "AXTextField", "placeholder", "One-time code"),
        row(5, "AXTextField", "help", "Enter the verification code"),
        row(6, "AXTextField", "automation_id", "otp"),
        row(7, "AXComboBox", "placeholder", "Password"),
        row(8, "AXButton", "label", "Forgot password?"),
        row(9, "AXTextField", "placeholder", "Jane Appleseed"),
    ]);
    let mut desc = row(10, "AXTextField", "label", "Card");
    desc["automation_id"] = json!("card-cvv");
    sc["elements"].as_array_mut().unwrap().push(desc);
    let snap = cua::parse_window_state(&sc).unwrap();
    let secure: Vec<bool> = snap.elements.iter().map(|e| e.secure).collect();
    assert_eq!(
        secure,
        [
            false, true, true, true, true, true, true, true, false, false, true, false, false
        ],
        "{:?}",
        snap.elements
    );
}

#[test]
fn window_state_values_parse() {
    // The `both` read carries the text area's value.
    let mut sc = structured("get_window_state_elements.json");
    sc["elements"][1]["value"] = json!("Hello from the Wingsuit probe.");
    sc["elements"][2]["value"] = json!(3);
    let snap = cua::parse_window_state(&sc).unwrap();
    assert_eq!(
        snap.elements[1].value.as_deref(),
        Some("Hello from the Wingsuit probe.")
    );
    assert_eq!(snap.elements[2].value.as_deref(), Some("3"));
    assert_eq!(snap.elements[3].value, None);
}

#[test]
fn window_list_fixture() {
    let windows = cua::parse_window_list(&structured("list_windows_pid.json")).unwrap();
    assert_eq!(windows.len(), 1);
    let w = &windows[0];
    assert_eq!(w.win, TEXTEDIT);
    assert_eq!(w.app_name, "TextEdit");
    assert_eq!(w.title, "wingsuit-probe.txt");
    assert!(w.on_screen);
    assert_eq!(w.frame.w, 656.0);
}

/// QA 2026-12-16: "the frontmost normal window" needs the list front to back. cua's array
/// order is not z-order (`cua-driver-mcp.md`: higher `z_index` is closer to the front); an
/// unknown `z_index` goes last, and equal ones keep the array order.
#[test]
fn window_list_is_front_to_back() {
    let mut sc = structured("list_windows_pid.json");
    let base = sc["windows"][0].clone();
    let mut list = Vec::new();
    for (id, z) in [
        (1, json!(3)),
        (2, json!(null)),
        (3, json!(10)),
        (4, json!(3)),
    ] {
        let mut w = base.clone();
        w["window_id"] = json!(id);
        w["z_index"] = z;
        list.push(w);
    }
    sc["windows"] = json!(list);
    let ids: Vec<u32> = cua::parse_window_list(&sc)
        .unwrap()
        .iter()
        .map(|w| w.win.window_id)
        .collect();
    assert_eq!(ids, vec![3, 1, 4, 2]);
}

/// QA 2026-12-17 (Dia, LinkedIn Tango): WindowServer orders Dia's empty-titled, transparent
/// 0x0 helper window in front of the real one and reports it on screen. As the app's front
/// window it was read (0 elements), and the loop said "Couldn't read the window". A window with
/// no area is nothing to see or act in: never on screen.
#[test]
fn a_zero_size_helper_window_is_never_on_screen() {
    let mut sc = structured("list_windows_pid.json");
    let base = sc["windows"][0].clone();
    let mut helper = base.clone();
    helper["window_id"] = json!(81932);
    helper["title"] = json!("");
    helper["bounds"] = json!({"x": 1800.0, "y": -124.0, "width": 0.0, "height": 0.0});
    helper["is_on_screen"] = json!(true);
    helper["z_index"] = json!(13);
    let mut real = base;
    real["window_id"] = json!(80650);
    real["title"] = json!("Tango | LinkedIn");
    real["bounds"] = json!({"x": 1800.0, "y": -124.0, "width": 2560.0, "height": 1440.0});
    real["is_on_screen"] = json!(true);
    real["z_index"] = json!(12);
    sc["windows"] = json!([helper, real]);

    let windows = cua::parse_window_list(&sc).unwrap();
    let on_screen: Vec<u32> = windows
        .iter()
        .filter(|w| w.on_screen)
        .map(|w| w.win.window_id)
        .collect();
    assert_eq!(on_screen, vec![80650]);
    assert_eq!(
        cua::pick_main_window(&sc["windows"]).map(|w| w.win.window_id),
        Some(80650)
    );
}

/// A window the driver says is on no desktop that shows is one to work in; a minimised one, a
/// hidden app's and an untitled helper there are not. Live 2026-12-20: a new TextEdit document
/// opened on the desktop behind a full-screen app, and nothing could go to it.
#[test]
fn a_window_on_another_desktop_is_told_from_a_hidden_one() {
    let mut sc = structured("list_windows_pid.json");
    let base = sc["windows"][0].clone();
    let row = |id: u32, title: &str, shown: bool, here: serde_json::Value, z: i64| {
        let mut w = base.clone();
        w["window_id"] = json!(id);
        w["title"] = json!(title);
        w["bounds"] = json!({"x": 2109.0, "y": -21.0, "width": 586.0, "height": 488.0});
        w["is_on_screen"] = json!(shown);
        w["on_current_space"] = here;
        w["z_index"] = json!(z);
        w
    };
    let mut minimised = row(4, "Minimised", false, json!(false), 9);
    minimised["minimized"] = json!(true);
    let elsewhere = row(2, "Untitled 2", false, json!(false), 8);
    sc["windows"] = json!([
        row(1, "Untitled", true, json!(true), 1),
        elsewhere,
        row(3, "A hidden app's", false, json!(null), 7),
        minimised,
        row(5, "", false, json!(false), 6),
    ]);
    let windows = cua::parse_window_list(&sc).unwrap();
    let ids = |keep: fn(&wingsuit_proto::screen::WindowInfo) -> bool| {
        let mut ids: Vec<u32> = windows
            .iter()
            .filter(|w| keep(w))
            .map(|w| w.win.window_id)
            .collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(ids(|w| w.on_screen), [1]);
    assert_eq!(ids(|w| w.other_desktop), [2]);
    assert_eq!(ids(|w| w.workable()), [1, 2]);

    // The window on screen is the app's main one, however far back; with none, the other.
    let main =
        |windows: &serde_json::Value| cua::pick_main_window(windows).map(|w| w.win.window_id);
    assert_eq!(main(&sc["windows"]), Some(1));
    sc["windows"].as_array_mut().unwrap().remove(0);
    assert_eq!(main(&sc["windows"]), Some(2));
}

/// QA 2026-12-17: an app in full screen keeps its title-bar strip as a separate, fully
/// transparent window (T3 Code: 2560x32, alpha 0) ordered in front of its real window, and
/// both cua and WindowServer call it on screen. It has an area, so only WindowServer can tell
/// that nobody sees it. Taken for the app's front window it reads as 0 elements, like Dia's
/// 0x0 helper. A window nobody can see is neither on screen nor the app's focused window, and
/// it never sends a scoped listing back to the slow full one.
#[tokio::test]
async fn a_window_nobody_can_see_is_neither_on_screen_nor_focused() {
    let fake = FakeCua::new(&[]);
    let strip = WindowRef {
        pid: TEXTEDIT.pid,
        window_id: 94015,
    };
    let driver = fake
        .driver()
        .with_unseen(move || Some(HashSet::from([strip])));
    let mut apps = result("list_apps.json");
    apps["structuredContent"]["apps"][1]["pid"] = json!(TEXTEDIT.pid);
    apps["structuredContent"]["apps"][1]["active"] = json!(true);
    fake.set("list_apps", apps);
    let mut view = result("list_windows_pid.json");
    let mut real = view["structuredContent"]["windows"][0].clone();
    real["z_index"] = json!(12);
    let mut helper = real.clone();
    helper["window_id"] = json!(strip.window_id);
    helper["title"] = json!("");
    helper["bounds"] = json!({"x": 1800.0, "y": -156.0, "width": 2560.0, "height": 32.0});
    helper["z_index"] = json!(13);
    view["structuredContent"]["windows"] = json!([helper, real]);
    fake.set("list_windows", view);

    let shown = |windows: &[wingsuit_proto::screen::WindowInfo]| {
        windows
            .iter()
            .map(|w| (w.win.window_id, w.on_screen, w.focused))
            .collect::<Vec<_>>()
    };
    let visible = driver.visible_windows().await.unwrap();
    assert_eq!(shown(&visible), [(TEXTEDIT.window_id, true, true)]);
    let all = driver.list_windows().await.unwrap();
    assert_eq!(
        shown(&all),
        [
            (strip.window_id, false, false),
            (TEXTEDIT.window_id, true, true)
        ]
    );
    let peers = driver
        .windows_including_hidden("com.apple.TextEdit")
        .await
        .unwrap();
    assert_eq!(fake.last_args("list_windows"), json!({"pid": TEXTEDIT.pid}));
    assert_eq!(
        shown(&peers),
        [
            (TEXTEDIT.window_id, true, true),
            (strip.window_id, false, false)
        ]
    );
}

#[test]
fn launch_app_picks_main_window() {
    let sc = structured("launch_app_already_running.json");
    let main = cua::pick_main_window(&sc["windows"]).unwrap();
    assert_eq!(main.win.window_id, 94084);
    assert_eq!(main.title, "Calculator");
    assert!(cua::pick_main_window(&structured("launch_app_cold.json")["windows"]).is_none());
}

#[test]
fn window_id_string_or_number() {
    let mut sc = structured("list_windows_pid.json");
    sc["windows"][0]["window_id"] = json!("94013");
    let windows = cua::parse_window_list(&sc).unwrap();
    assert_eq!(windows[0].win.window_id, 94013);

    let mut st = structured("get_window_state_elements.json");
    st["window_id"] = json!("94013");
    assert_eq!(cua::parse_window_state(&st).unwrap().info.win, TEXTEDIT);

    st["window_id"] = json!("94x13");
    assert!(matches!(
        cua::parse_window_state(&st),
        Err(DriverError::Protocol(_))
    ));
}

#[test]
fn unknown_fields_tolerated() {
    let mut sc = structured("get_window_state_elements.json");
    sc["brand_new_field"] = json!({"nested": [1, 2, 3]});
    sc["elements"][1]["future_thing"] = json!(true);
    sc["elements"][1]["frame"]["z"] = json!(0);
    sc["window_bounds"]["display"] = json!("main");
    assert_eq!(cua::parse_window_state(&sc).unwrap().elements.len(), 17);

    let mut lw = structured("list_windows_pid.json");
    lw["windows"][0]["something_new"] = json!("x");
    lw["windows"].as_array_mut().unwrap().push(
        json!({"kind": "window_sharing_indicator", "window_id": 5, "pid": 1,
                     "app_name": "", "title": "", "bounds": {"x":0,"y":0,"width":1,"height":1},
                     "is_on_screen": true, "z_index": 9}),
    );
    let windows = cua::parse_window_list(&lw).unwrap();
    assert_eq!(windows.len(), 1, "sharing indicators are skipped");

    let mut action = structured("click_axpress_unverifiable.json");
    action["new_field"] = json!(1);
    action["effect"] = json!("some_future_effect");
    let out = cua::parse_action(&action);
    assert!(out.ok);
    assert_eq!(out.effect, Effect::Unknown);
}

#[test]
fn action_results_map() {
    let click = cua::parse_action(&structured("click_axpress_unverifiable.json"));
    assert!(click.ok);
    assert!(click.background);
    assert_eq!(click.effect, Effect::Unverifiable);
    assert!(click.detail.contains("AXPress"));
    assert!(
        !click.detail.contains("Read what changed"),
        "hints are dropped"
    );

    let typed = cua::parse_action(&structured("type_text_confirmed.json"));
    assert_eq!(typed.effect, Effect::Confirmed);

    let mut partial = structured("type_text_confirmed.json");
    partial["effect"] = json!("partial");
    assert_eq!(cua::parse_action(&partial).effect, Effect::Unconfirmed);
    partial["effect"] = json!("suspected_noop");
    assert_eq!(cua::parse_action(&partial).effect, Effect::Unconfirmed);
}

#[test]
fn window_names_dropped_from_detail() {
    for name in [
        "type_text_with_window_noise.json",
        "click_post_action_wait_none.json",
    ] {
        let out = cua::parse_action(&structured(name));
        assert!(!out.detail.contains("Browser"), "{name}: {}", out.detail);
        assert!(!out.detail.contains("Some page"), "{name}: {}", out.detail);
        assert!(!out.detail.contains("window(s)"), "{name}: {}", out.detail);
        assert!(!out.detail.is_empty(), "{name}");
    }
}

#[test]
fn detail_is_only_the_first_paragraph() {
    // Prose after the first blank line (a foreground change, a dialog in
    // another app, a window list) never reaches `detail`, whatever it says.
    let mut sc = structured("click_axpress_unverifiable.json");
    sc["summary"] = json!(
        "Sent, effect not verified: Performed AXPress on [7] AXButton \"\".\n\n\
         Foreground changed: Safari came to the front.\n\n\
         A dialog appeared in Messages: \"Secret chat\"."
    );
    let out = cua::parse_action(&sc);
    assert_eq!(
        out.detail,
        "Sent, effect not verified: Performed AXPress on [7] AXButton \"\"."
    );
    for leak in ["Safari", "Messages", "Secret", "Foreground"] {
        assert!(!out.detail.contains(leak), "{leak}: {}", out.detail);
    }

    // Leading blank lines and CRLF paragraph breaks are handled the same way.
    sc["summary"] = json!("\n  Typed 3 chars.\r\n\r\nSlack: new message from Alice");
    assert_eq!(cua::parse_action(&sc).detail, "Typed 3 chars.");

    // The line filter still applies inside the first paragraph.
    sc["summary"] = json!("Done.\n🪟 Action opened new window(s): Mail.\nSecond line.");
    assert_eq!(cua::parse_action(&sc).detail, "Done.\nSecond line.");
}

// ---------------------------------------------------------------- errors

#[test]
fn stale_error_fixture_maps_stale() {
    assert_eq!(
        cua::check_result(&result("errors/stale_element_token.json")),
        Err(DriverError::StaleElement("stale_element_token".into()))
    );
}

#[test]
fn error_code_extraction_order() {
    use DriverError::*;
    let want: BTreeMap<&str, DriverError> = BTreeMap::from([
        (
            "background_unavailable.json",
            BackgroundUnsupported("background_unavailable".into()),
        ),
        (
            "facility_unavailable_cursor.json",
            Protocol("facility_unavailable".into()),
        ),
        (
            "invalid_arguments.json",
            Protocol("invalid_arguments".into()),
        ),
        (
            "menu_path_unavailable.json",
            NotFound("menu_path_unavailable".into()),
        ),
        (
            "missing_required_field.json",
            // A generic failure keeps the driver's own sentence: the code alone says nothing.
            Protocol("tool_invocation_failed: Missing required string field: text".into()),
        ),
        (
            "permissions_pending.json",
            Permission("permissions_pending".into()),
        ),
        ("session_ended.json", Protocol("session_ended".into())),
        (
            "stale_element_token.json",
            StaleElement("stale_element_token".into()),
        ),
        (
            "stale_element_token_unattributed.json",
            StaleElement("stale_element_token".into()),
        ),
        ("stale_revision.json", StaleElement("stale_revision".into())),
        (
            "unknown_tool_permission_denied.json",
            Protocol("permission_denied".into()),
        ),
        (
            "window_id_not_found.json",
            NotFound("window_id_not_found".into()),
        ),
        (
            "window_target_not_found.json",
            NotFound("window_target_not_found".into()),
        ),
    ]);

    let mut seen = 0;
    for entry in fs::read_dir(fixtures_dir().join("errors")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        let response = fixture(&format!("errors/{name}"))["response"].clone();
        let got = rpc_result(&response).and_then(|r| cua::check_result(&r));
        if name == "jsonrpc_unknown_method.json" {
            // Shape 1: a JSON-RPC error, mapped by the MCP layer.
            assert!(
                matches!(got, Err(DriverError::Protocol(_))),
                "{name}: {got:?}"
            );
        } else {
            let expected = want
                .get(name.as_str())
                .unwrap_or_else(|| panic!("no expectation for errors/{name}"));
            assert_eq!(got.as_ref(), Err(expected), "{name}");
        }
        seen += 1;
    }
    assert_eq!(seen, want.len() + 1, "every error fixture is covered");

    // Precedence: refusal.code, then code, then error.code.
    let all = json!({"refusal": {"code": "a"}, "code": "b", "error": {"code": "c"}});
    assert_eq!(cua::error_code(&all), Some("a"));
    let flat = json!({"code": "b", "error": {"code": "c"}});
    assert_eq!(cua::error_code(&flat), Some("b"));
    let nested = json!({"effect": "refused", "error": {"code": "c", "hint": "go foreground"}});
    assert_eq!(cua::error_code(&nested), Some("c"));
    assert_eq!(cua::error_code(&json!({"effect": "confirmed"})), None);

    // Shape 4: an ActionResult with effect "refused" fails even without isError.
    let shape4 = json!({"content": [], "structuredContent":
        {"effect": "refused", "route": "accessibility",
         "error": {"code": "background_unavailable", "hint": "retry in the foreground"}}});
    assert_eq!(
        cua::check_result(&shape4),
        Err(BackgroundUnsupported("background_unavailable".into()))
    );
    // An error with no code at all is still an error.
    let bare = json!({"isError": true, "content": [{"type": "text", "text": "boom"}]});
    assert!(matches!(cua::check_result(&bare), Err(Protocol(_))));
    // Successful results pass through as structuredContent.
    assert_eq!(
        cua::check_result(&result("click_axpress_unverifiable.json")).unwrap()["effect"],
        "unverifiable"
    );
}

// ---------------------------------------------------------------- keys and launch

#[test]
fn chord_uses_hotkey_mapping() {
    assert_eq!(
        cua::key_call("cmd++").unwrap(),
        ("hotkey", json!({"keys": ["cmd", "+"]}))
    );
    assert!(matches!(
        cua::key_call("cmd+"),
        Err(DriverError::Protocol(_))
    ));
    assert_eq!(
        cua::key_call("cmd+z").unwrap(),
        ("hotkey", json!({"keys": ["cmd", "z"]}))
    );
    assert_eq!(
        cua::key_call(" Cmd + Shift + Z ").unwrap(),
        ("hotkey", json!({"keys": ["cmd", "shift", "z"]}))
    );
    assert_eq!(
        cua::key_call("return").unwrap(),
        ("press_key", json!({"key": "return"}))
    );
    assert!(matches!(
        cua::key_call(" + "),
        Err(DriverError::Protocol(_))
    ));
}

#[test]
fn embedded_daemon_and_proxy_args() {
    let sock = Path::new("/tmp/w/cua.sock");
    let os = |v: &[&str]| v.iter().map(OsString::from).collect::<Vec<_>>();
    assert_eq!(
        cua::daemon_args(sock),
        os(&[
            "serve",
            "--embedded",
            "--no-overlay",
            "--no-automation-prompts",
            "--socket",
            "/tmp/w/cua.sock",
            "--pid-file",
            "/tmp/w/cua.pid"
        ])
    );
    assert_eq!(
        cua::proxy_args(sock),
        os(&["mcp", "--embedded", "--socket", "/tmp/w/cua.sock"])
    );
    assert_eq!(
        cua::EMBEDDED_ENV,
        [
            ("CUA_DRIVER_EMBEDDED", "1"),
            ("CUA_DRIVER_HOST_BUNDLE_ID", "dev.wingsuit.app"),
            ("CUA_DRIVER_RS_TELEMETRY_ENABLED", "0"),
            ("CUA_DRIVER_RS_UPDATE_CHECK", "0"),
        ]
    );
}

/// `CuaMcpDriver::start` builds the daemon's and every proxy's command line
/// through `daemon_args` / `proxy_args`, so the tests of those two helpers
/// check what really runs. Uses a stand-in shell script for the binary: it
/// logs its arguments and environment, "creates" the socket for `serve`, and
/// exits for `mcp`. No cua-driver is started.
#[tokio::test]
async fn start_runs_daemon_and_proxy_with_the_documented_args() {
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!("wsh-start-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let log = dir.join("args.log");
    let bin = dir.join("fake-cua-driver");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\n\
             echo \"$*\" >> '{log}'\n\
             echo \"env $CUA_DRIVER_EMBEDDED $CUA_DRIVER_HOST_BUNDLE_ID $CUA_DRIVER_RS_TELEMETRY_ENABLED\" >> '{log}'\n\
             if [ \"$1\" = serve ]; then\n\
               while [ \"$1\" != --socket ]; do shift; done\n\
               : > \"$2\"\n\
               exec sleep 30\n\
             fi\n",
            log = log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let socket = dir.join("run/cua.sock");

    let d = CuaMcpDriver::start(bin.clone(), socket.clone())
        .await
        .unwrap();
    // The first call opens a proxy; the stand-in exits without speaking MCP.
    assert!(d.permissions().await.is_err());
    drop(d);

    let join = |args: Vec<OsString>| {
        args.iter()
            .map(|a| a.to_str().unwrap())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let logged = fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = logged.lines().collect();
    let daemon = join(cua::daemon_args(&socket));
    let proxy = join(cua::proxy_args(&socket));
    assert!(
        lines.contains(&daemon.as_str()),
        "daemon args {daemon:?} in {lines:?}"
    );
    assert!(
        lines.contains(&proxy.as_str()),
        "proxy args {proxy:?} in {lines:?}"
    );
    // Both processes got the embedded environment.
    assert_eq!(
        lines
            .iter()
            .filter(|l| **l == "env 1 dev.wingsuit.app 0")
            .count(),
        2,
        "{lines:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn decodes_inline_png() {
    let png = cua::image_from_result(&result("get_window_state_capture_inline.json")).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&png[12..16], b"IHDR");
    // The whole stream decoded: it ends with the IEND chunk and its CRC.
    assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    assert!(u32::from_be_bytes(png[16..20].try_into().unwrap()) > 0);
}

// ---------------------------------------------------------------- fake cua server

type Log = Arc<Mutex<Vec<(usize, Value)>>>;

#[derive(Clone)]
struct FakeCua {
    replies: Arc<Mutex<HashMap<String, Value>>>,
    once: Arc<Mutex<HashMap<String, Value>>>,
    /// The `initialize` result; tests change `serverInfo.version`.
    init: Arc<Mutex<Value>>,
    log: Log,
    conns: Arc<AtomicUsize>,
    /// Tools the server takes and never answers.
    silent: Arc<Mutex<HashSet<String>>>,
}

#[tokio::test]
async fn browser_metadata_never_starts_a_session_or_falls_back_to_contents() {
    let server = FakeCua::new(&[]);
    let driver = server.driver();
    let mut win = cua::parse_window_state(&structured("get_window_state_elements.json"))
        .unwrap()
        .info;
    win.focused = true;
    assert!(driver.browser_address(&win).await.is_none());
    win.app_name = "Safari".into();
    win.bundle_id = "com.apple.Safari".into();
    // Never probe an unverified PID, even if the description names a browser.
    assert!(driver.browser_address(&win).await.is_none());
    assert_eq!(server.conns.load(Ordering::SeqCst), 0);
}

impl FakeCua {
    fn new(overrides: &[(&str, &str)]) -> Self {
        let mut replies: HashMap<String, Value> = [
            ("click", "click_axpress_unverifiable.json"),
            ("get_window_state", "get_window_state_elements.json"),
            ("list_windows", "list_windows_pid.json"),
            ("list_apps", "list_apps.json"),
            ("type_text", "type_text_confirmed.json"),
            ("hotkey", "hotkey_cmd_z_routed_to_menu.json"),
            ("press_key", "press_key_return_confirmed.json"),
            ("start_session", "start_session.json"),
            ("end_session", "end_session.json"),
            ("scroll", "scroll_unverifiable.json"),
            ("set_value", "set_value_text_area_not_committed.json"),
            ("get_screen_size", "get_screen_size.json"),
            ("launch_app", "launch_app_already_running.json"),
            ("check_permissions", "check_permissions_embedded.json"),
            ("health_report", "health_report_direct.json"),
        ]
        .into_iter()
        .map(|(tool, file)| (tool.to_string(), result(file)))
        .collect();
        for (tool, file) in overrides {
            replies.insert(tool.to_string(), result(file));
        }
        Self {
            replies: Arc::new(Mutex::new(replies)),
            once: Arc::default(),
            init: Arc::new(Mutex::new(result("initialize.json"))),
            log: Arc::default(),
            conns: Arc::default(),
            silent: Arc::default(),
        }
    }

    /// A driver on a Mac where the fixtures' browser opens web links.
    fn web_driver(&self) -> CuaMcpDriver {
        self.driver()
            .with_web_handlers(Arc::new(|| vec!["com.apple.Safari".into()]))
    }

    fn driver(&self) -> CuaMcpDriver {
        let fake = self.clone();
        CuaMcpDriver::with_connector(move || {
            let fake = fake.clone();
            Box::pin(async move {
                let conn = fake.conns.fetch_add(1, Ordering::SeqCst);
                let (client, server) = tokio::io::duplex(1 << 20);
                tokio::spawn(fake.serve(conn, server));
                let (r, w) = tokio::io::split(client);
                McpClient::connect(r, w).await
            })
        })
    }

    async fn serve(self, conn: usize, io: tokio::io::DuplexStream) {
        let (r, mut w) = tokio::io::split(io);
        let mut lines = BufReader::new(r).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&line).unwrap();
            self.log.lock().unwrap().push((conn, msg.clone()));
            let Some(id) = msg.get("id") else { continue };
            let res = match msg["method"].as_str() {
                Some("initialize") => self.init.lock().unwrap().clone(),
                Some("tools/call")
                    if self
                        .silent
                        .lock()
                        .unwrap()
                        .contains(msg["params"]["name"].as_str().unwrap()) =>
                {
                    continue;
                }
                Some("tools/call") => {
                    let name = msg["params"]["name"].as_str().unwrap();
                    self.once
                        .lock()
                        .unwrap()
                        .remove(name)
                        .or_else(|| self.replies.lock().unwrap().get(name).cloned())
                        .unwrap_or(json!({"content": [], "structuredContent": {}}))
                }
                _ => json!({}),
            };
            let mut out =
                serde_json::to_string(&json!({"jsonrpc": "2.0", "id": id, "result": res})).unwrap();
            out.push('\n');
            if w.write_all(out.as_bytes()).await.is_err() {
                break;
            }
        }
    }

    /// Replaces the `tools/call` result for `tool` from now on.
    fn set(&self, tool: &str, result: Value) {
        self.replies.lock().unwrap().insert(tool.into(), result);
    }

    /// The next `tools/call` for `tool` gets `result`; later ones get the usual reply.
    fn reply_once(&self, tool: &str, result: Value) {
        self.once.lock().unwrap().insert(tool.into(), result);
    }

    fn refuse_once(&self, tool: &str) {
        self.once.lock().unwrap().insert(tool.into(), collision());
    }

    /// Makes the server report `version` in `serverInfo` from now on.
    fn set_server_version(&self, version: &str) {
        self.init.lock().unwrap()["serverInfo"]["version"] = json!(version);
    }

    /// How many tools/call requests for `tool` the server has seen.
    fn count(&self, tool: &str) -> usize {
        self.tool_calls()
            .iter()
            .filter(|(_, t, _)| t == tool)
            .count()
    }

    /// `(connection, tool, arguments)` for every tools/call so far.
    fn tool_calls(&self) -> Vec<(usize, String, Value)> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, m)| m["method"] == "tools/call")
            .map(|(c, m)| {
                (
                    *c,
                    m["params"]["name"].as_str().unwrap().to_string(),
                    m["params"]["arguments"].clone(),
                )
            })
            .collect()
    }

    fn last_args(&self, tool: &str) -> Value {
        self.tool_calls()
            .into_iter()
            .rev()
            .find(|(_, t, _)| t == tool)
            .unwrap_or_else(|| panic!("no {tool} call"))
            .2
    }
}

fn text_area() -> ElementRef {
    ElementRef {
        win: TEXTEDIT,
        token: "s00000003:1".into(),
        frame: Rect {
            x: 195.0,
            y: 124.0,
            w: 656.0,
            h: 384.0,
        },
    }
}

fn assert_background_no_wait(args: &Value, tool: &str) {
    assert_eq!(args["delivery_mode"], "background", "{tool}: {args}");
    assert_eq!(args["post_action_wait"], "none", "{tool}: {args}");
    assert!(args.get("foreground_fallback").is_none(), "{tool}: {args}");
    assert_eq!(args["session"], "A", "{tool}: {args}");
}

#[tokio::test]
async fn action_args_background_and_no_wait() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    let out = d.click("A", &text_area()).await.unwrap();
    assert_eq!(out.effect, Effect::Unverifiable);

    let click = fake.last_args("click");
    assert_background_no_wait(&click, "click");
    assert_eq!(click["element_token"], "s00000003:1");

    d.type_text("A", &text_area(), "hi").await.unwrap();
    let typed = fake.last_args("type_text");
    assert_background_no_wait(&typed, "type_text");
    assert_eq!(typed["text"], "hi");

    d.scroll("A", &text_area(), -5).await.unwrap();
    let scroll = fake.last_args("scroll");
    assert_background_no_wait(&scroll, "scroll");
    assert_eq!(scroll["direction"], "down");
    assert_eq!(scroll["amount"], 5);
    d.scroll("A", &text_area(), 2).await.unwrap();
    assert_eq!(fake.last_args("scroll")["direction"], "up");

    d.press_keys("A", TEXTEDIT, "return").await.unwrap();
    assert_background_no_wait(&fake.last_args("press_key"), "press_key");

    // set_value's schema is closed and has no delivery_mode; it is background-only.
    d.set_value("A", &text_area(), "old text").await.unwrap();
    let set = fake.last_args("set_value");
    assert_eq!(set["post_action_wait"], "none");
    assert_eq!(set["value"], "old text");
    assert!(set.get("delivery_mode").is_none());
    assert!(set.get("foreground_fallback").is_none());

    // Points are converted from screen points to window-screenshot pixels of
    // that window's own capture (2x here), and name that capture.
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1"),
    );
    d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();
    let point = fake.last_args("click");
    assert_background_no_wait(&point, "click_point");
    assert_eq!(point["x"], 20.0);
    assert_eq!(point["y"], 84.0);
    assert_eq!(point["pid"], 58107);
    assert_eq!(point["window_id"], 94013);
    assert_eq!(point["capture_id"], "cap-1");

    for (_, tool, args) in fake.tool_calls() {
        assert!(args.get("foreground_fallback").is_none(), "{tool}");
        assert_ne!(args["delivery_mode"], "foreground", "{tool}");
    }
}

/// `delivery_mode:"foreground"` (`cua-driver-mcp.md` §7) goes out only on the session that was
/// allowed it, only while it is allowed, and always with the window it needs. The switch itself
/// is local: it sends nothing to cua-driver.
#[tokio::test]
async fn foreground_only_on_the_allowed_session_while_allowed() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    d.click("A", &text_area()).await.unwrap();
    let before = fake.tool_calls().len();
    d.set_foreground_allowed("A", true).await.unwrap();
    assert_eq!(
        fake.tool_calls().len(),
        before,
        "no driver call for the switch"
    );

    d.click("A", &text_area()).await.unwrap();
    let click = fake.last_args("click");
    assert_eq!(click["delivery_mode"], "foreground");
    assert_eq!(click["pid"], 58107, "foreground needs the window");
    assert_eq!(click["window_id"], 94013);
    assert!(click.get("foreground_fallback").is_none());
    d.type_text("A", &text_area(), "hi").await.unwrap();
    let typed = fake.last_args("type_text");
    assert_eq!(typed["delivery_mode"], "foreground");
    assert_eq!(typed["window_id"], 94013);
    d.press_keys("A", TEXTEDIT, "return").await.unwrap();
    assert_eq!(fake.last_args("press_key")["delivery_mode"], "foreground");
    // set_value's schema has no delivery_mode: never sent, even now.
    d.set_value("A", &text_area(), "x").await.unwrap();
    assert!(fake.last_args("set_value").get("delivery_mode").is_none());

    // Another agent's session stays in the background.
    d.click("B", &text_area()).await.unwrap();
    assert_background_no_wait_for(&fake.last_args("click"), "B");

    d.set_foreground_allowed("A", false).await.unwrap();
    d.click("A", &text_area()).await.unwrap();
    assert_background_no_wait(&fake.last_args("click"), "click");
    for (_, tool, args) in fake.tool_calls() {
        assert!(args.get("foreground_fallback").is_none(), "{tool}");
    }
}

fn assert_background_no_wait_for(args: &Value, session: &str) {
    assert_eq!(args["delivery_mode"], "background", "{args}");
    assert_eq!(args["post_action_wait"], "none", "{args}");
    assert_eq!(args["session"], session, "{args}");
}

/// Live 2026-12-18: after a shortcut sent to TextEdit in the background, TextEdit drew itself as
/// the front app behind the user's. To make a background window key, cua tells its app it is
/// active, for any key it sends (a chord, a key, typing, a written value), and only its menu
/// route tells the app otherwise afterwards. Every key action in the background ends with its
/// app released; a click (which cua hands back itself) and a key sent in the foreground do not.
#[tokio::test]
async fn every_key_action_in_the_background_releases_its_app() {
    let fake = FakeCua::new(&[]);
    let released = Arc::new(Mutex::new(Vec::new()));
    let seen = released.clone();
    let d = fake
        .driver()
        .with_release(move |win| seen.lock().unwrap().push(win));
    d.click("A", &text_area()).await.unwrap();
    assert!(released.lock().unwrap().is_empty(), "a click is not");

    d.press_keys("A", TEXTEDIT, "cmd+b").await.unwrap();
    d.press_keys("A", TEXTEDIT, "return").await.unwrap();
    d.type_text("A", &text_area(), "hi").await.unwrap();
    d.set_value("A", &text_area(), "x").await.unwrap();
    assert_eq!(*released.lock().unwrap(), vec![TEXTEDIT; 4]);

    d.set_foreground_allowed("A", true).await.unwrap();
    d.press_keys("A", TEXTEDIT, "cmd+b").await.unwrap();
    d.type_text("A", &text_area(), "hi").await.unwrap();
    assert_eq!(
        released.lock().unwrap().len(),
        4,
        "an app brought to the front is the front app"
    );

    // A refused key may have told the app before cua refused it.
    d.set_foreground_allowed("A", false).await.unwrap();
    fake.refuse_once("press_key");
    let _ = d.press_keys("A", TEXTEDIT, "return").await;
    assert_eq!(released.lock().unwrap().len(), 5);
}

/// TextEdit's fixture window: (x, y, width, height) in screen points.
const TEXTEDIT_BOUNDS: (f64, f64, f64, f64) = (195.0, 92.0, 656.0, 422.0);

/// A `get_window_state` capture result for TextEdit: the inline-capture
/// fixture with its pixel width, capture id and window bounds replaced.
fn capture_reply(width: f64, bounds: (f64, f64, f64, f64), capture_id: &str) -> Value {
    let mut r = result("get_window_state_capture_inline.json");
    let sc = &mut r["structuredContent"];
    sc["screenshot_width"] = json!(width);
    sc["capture_id"] = json!(capture_id);
    sc["window_bounds"] =
        json!({"x": bounds.0, "y": bounds.1, "width": bounds.2, "height": bounds.3});
    r
}

/// A `list_windows` result for TextEdit with the given bounds.
fn windows_reply(bounds: (f64, f64, f64, f64)) -> Value {
    let mut r = result("list_windows_pid.json");
    r["structuredContent"]["windows"][0]["bounds"] =
        json!({"x": bounds.0, "y": bounds.1, "width": bounds.2, "height": bounds.3});
    r
}

fn assert_close(got: &Value, want: f64) {
    let got = got
        .as_f64()
        .unwrap_or_else(|| panic!("not a number: {got}"));
    assert!((got - want).abs() < 1e-9, "{got} != {want}");
}

/// Check the button and count without losing the capture's scale or identity.
#[tokio::test]
async fn picture_clicks_keep_their_button_and_count() {
    // Each gesture must take exactly one trip to the driver.
    for press in [Press::Right, Press::Double] {
        let fake = FakeCua::new(&[]);
        fake.set(
            "get_window_state",
            capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-7"),
        );
        fake.driver()
            .click_point_as("A", TEXTEDIT, 205.0, 134.0, Some(press))
            .await
            .unwrap();

        let click = fake.last_args("click");
        assert_eq!(fake.count("click"), 1);
        assert_eq!(click["capture_id"], "cap-7");
        assert_close(&click["x"], 20.0);
        assert_close(&click["y"], 84.0);
        assert_eq!(click["button"] == "right", press == Press::Right);
        assert_eq!(click["count"] == 2, press == Press::Double);
        assert_background_no_wait(&click, "click_point");
    }
}

#[tokio::test]
async fn click_point_scale_is_per_window() {
    // The same screen point lands on different pixels in a 1x window, a 2x
    // window and a downscaled capture, because each capture is its own pixel space.
    for (width, want_x, want_y) in [
        (656.0, 10.0, 42.0),
        (1312.0, 20.0, 84.0),
        (400.0, 10.0 * 400.0 / 656.0, 42.0 * 400.0 / 656.0),
    ] {
        let fake = FakeCua::new(&[]);
        fake.set(
            "get_window_state",
            capture_reply(width, TEXTEDIT_BOUNDS, "cap-7"),
        );
        let d = fake.driver();
        d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();

        let click = fake.last_args("click");
        assert_close(&click["x"], want_x);
        assert_close(&click["y"], want_y);
        assert_eq!(click["capture_id"], "cap-7", "width {width}");
        assert_background_no_wait(&click, "click_point");

        // A click's own capture is only for its id and scale: a small PNG, which the driver
        // takes far faster than a native-size one. (A JPEG capture comes back without a
        // capture_id, read live 2026-12-18.) The point is mapped through the capture's own
        // scale, so it stays exact. The main display's scale is never asked.
        let capture = fake.last_args("get_window_state");
        assert_eq!(capture["max_image_dimension"], 1000, "width {width}");
        assert_eq!(capture["screenshot_format"], "png", "width {width}");
        assert_eq!(capture["include_accessibility_tree"], false);
        assert_eq!(capture["include_screenshot"], true);
        assert_eq!(fake.count("get_screen_size"), 0);
    }
}

/// The next click of a batch, straight after a capture of the same window, takes no capture and
/// reads no window list. cua-driver maps a click's `x,y` without `capture_id` against this
/// session's last screenshot of the window, while the window keeps its size (its guide; seen live
/// on Dia, 2026-12-18, also after a click used that capture's id, and unmoved by another
/// session's capture). So the click goes in that screenshot's own scale. Each spot click on a
/// drawn board paid for a capture (Binairo in Dia: 40 clicks at about 0.5 s each, 0.15 s of it the
/// capture). Once that screenshot is a few seconds old, a click captures again, and a window
/// that moved since refuses it.
#[tokio::test(start_paused = true)]
async fn the_next_click_of_a_batch_takes_no_capture() {
    let fake = FakeCua::new(&[]);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1"),
    );
    let d = fake.driver();
    d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();
    assert_eq!(fake.last_args("click")["capture_id"], "cap-1");
    let (listed, captured) = (fake.count("list_windows"), fake.count("get_window_state"));

    d.click_point("A", TEXTEDIT, 215.0, 144.0).await.unwrap();
    assert_eq!(
        fake.count("list_windows"),
        listed,
        "no list for the next click"
    );
    assert_eq!(
        fake.count("get_window_state"),
        captured,
        "no capture for the next click"
    );
    let click = fake.last_args("click");
    assert!(click.get("capture_id").is_none(), "{click}");
    assert_close(&click["x"], 40.0);
    assert_close(&click["y"], 104.0);

    // Another session has its own screenshots: it captures for its first click.
    d.click_point("B", TEXTEDIT, 205.0, 134.0).await.unwrap();
    assert_eq!(fake.count("get_window_state"), captured + 1);

    // A few seconds on, the next click reads the window list and captures again; a window that
    // moved in between is refused.
    tokio::time::advance(std::time::Duration::from_secs(3)).await;
    fake.set(
        "get_window_state",
        capture_reply(1312., (300., 92., 656., 422.), "moved"),
    );
    let clicks = fake.count("click");
    assert!(matches!(
        d.click_point("A", TEXTEDIT, 225.0, 154.0).await,
        Err(DriverError::StaleElement(_))
    ));
    assert_eq!(fake.count("click"), clicks);
}

/// A click without a capture goes in the scale of the session's last screenshot of the window,
/// whatever kind it was: after a full-size picture, the full size.
#[tokio::test(start_paused = true)]
async fn a_click_without_a_capture_goes_in_the_last_screenshots_scale() {
    let fake = FakeCua::new(&[]);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1"),
    );
    let d = fake.driver();
    d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();
    // A full-size picture of the window: 4 pixels a point.
    fake.set(
        "get_window_state",
        capture_reply(2624.0, TEXTEDIT_BOUNDS, "full"),
    );
    d.capture_png("A", TEXTEDIT).await.unwrap();
    // Its id goes with the next click, then the click after goes in its scale.
    d.click_point("A", TEXTEDIT, 215.0, 144.0).await.unwrap();
    assert_eq!(fake.last_args("click")["capture_id"], "full");
    d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();
    let click = fake.last_args("click");
    assert!(click.get("capture_id").is_none(), "{click}");
    assert_close(&click["x"], 40.0);
    assert_eq!(fake.count("get_window_state"), 2);
}

/// A capture the driver has let go of while the model was thinking (`capture_expired`, or
/// `capture_stale`) is taken again and the click sent once more, as cua-driver's guide says.
#[tokio::test]
async fn click_point_recaptures_an_expired_capture() {
    for code in ["capture_expired", "capture_stale"] {
        let fake = FakeCua::new(&[]);
        fake.set(
            "get_window_state",
            capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-old"),
        );
        let d = fake.driver();
        d.capture_png("A", TEXTEDIT).await.unwrap();
        fake.set(
            "get_window_state",
            capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-new"),
        );
        fake.reply_once(
            "click",
            json!({"isError": true, "content": [{"type": "text", "text": "capture gone"}],
                   "structuredContent": {"code": code}}),
        );
        d.click_point("A", TEXTEDIT, 205.0, 134.0)
            .await
            .unwrap_or_else(|e| panic!("{code}: {e:?}"));
        let clicks: Vec<Value> = fake
            .tool_calls()
            .into_iter()
            .filter(|(_, t, _)| t == "click")
            .map(|(_, _, a)| a)
            .collect();
        assert_eq!(clicks.len(), 2, "{code}");
        assert_eq!(clicks[0]["capture_id"], "cap-old");
        assert_eq!(clicks[1]["capture_id"], "cap-new");
        assert_eq!(clicks[1]["x"], clicks[0]["x"]);
        assert_eq!(clicks[1]["y"], clicks[0]["y"]);
    }
}

#[tokio::test(start_paused = true)]
async fn click_point_consumes_a_cached_capture_png() {
    // capture_png caches the capture; the first click uses it, and no later
    // click reuses its (now consumed) capture_id.
    let fake = FakeCua::new(&[]);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-png"),
    );
    let d = fake.driver();
    d.capture_png("A", TEXTEDIT).await.unwrap();
    d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();
    assert_eq!(fake.count("get_window_state"), 1);
    assert_eq!(fake.last_args("click")["capture_id"], "cap-png");

    d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();
    assert!(fake.last_args("click").get("capture_id").is_none());

    tokio::time::advance(std::time::Duration::from_secs(3)).await;
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-next"),
    );
    d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();
    assert_eq!(
        fake.count("get_window_state"),
        2,
        "the cached capture was consumed"
    );
    assert_eq!(fake.last_args("click")["capture_id"], "cap-next");
}

/// A click without a capture that the driver refuses (its screenshot of the window gone) takes a
/// capture and goes once more with its id, at the same point.
#[tokio::test(start_paused = true)]
async fn a_refused_click_without_a_capture_goes_again_with_one() {
    let fake = FakeCua::new(&[]);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1"),
    );
    let d = fake.driver();
    d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-2"),
    );
    fake.reply_once(
        "click",
        json!({"isError": true, "content": [{"type": "text", "text": "no screenshot"}],
               "structuredContent": {"code": "screenshot_context_missing"}}),
    );
    d.click_point("A", TEXTEDIT, 215.0, 144.0).await.unwrap();
    let clicks: Vec<Value> = fake
        .tool_calls()
        .into_iter()
        .filter(|(_, t, _)| t == "click")
        .map(|(_, _, a)| a)
        .collect();
    assert_eq!(clicks.len(), 3);
    assert!(clicks[1].get("capture_id").is_none());
    assert_eq!(clicks[2]["capture_id"], "cap-2");
    assert_eq!(clicks[2]["x"], clicks[1]["x"]);
    assert_eq!(clicks[2]["y"], clicks[1]["y"]);

    // Any other failure of a click may have sent it: it isn't sent again.
    fake.reply_once(
        "click",
        json!({"isError": true, "content": [{"type": "text", "text": "failed"}],
               "structuredContent": {"code": "internal_error"}}),
    );
    assert!(d.click_point("A", TEXTEDIT, 215.0, 144.0).await.is_err());
    assert_eq!(fake.count("click"), 4);
}

#[tokio::test]
async fn click_point_recaptures_when_the_window_moves() {
    let fake = FakeCua::new(&[]);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1"),
    );
    let d = fake.driver();
    d.capture_png("A", TEXTEDIT).await.unwrap();
    assert_eq!(fake.count("get_window_state"), 1);

    // The window moved and was resized: its bounds changed, so click_point
    // captures again and converts against the new image (now 1x).
    let moved = (300.0, 200.0, 500.0, 400.0);
    fake.set("list_windows", windows_reply(moved));
    fake.set("get_window_state", capture_reply(500.0, moved, "cap-2"));
    d.click_point("A", TEXTEDIT, 310.0, 230.0).await.unwrap();
    assert_eq!(
        fake.count("get_window_state"),
        2,
        "a changed bound re-captures"
    );
    let click = fake.last_args("click");
    assert_eq!(click["capture_id"], "cap-2");
    assert_close(&click["x"], 10.0);
    assert_close(&click["y"], 30.0);

    // Ending the session forgets its captures.
    d.capture_png("A", TEXTEDIT).await.unwrap();
    assert_eq!(fake.count("get_window_state"), 3);
    d.end_session("A").await.unwrap();
    d.click_point("A", TEXTEDIT, 320.0, 240.0).await.unwrap();
    assert_eq!(fake.count("get_window_state"), 4);
}

#[tokio::test]
async fn click_point_uses_the_latest_capture_png() {
    // capture_png pins the native image, and what the vision model saw is
    // what click_point's coordinates are measured against.
    let fake = FakeCua::new(&[]);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-png"),
    );
    let d = fake.driver();
    d.capture_png("A", TEXTEDIT).await.unwrap();
    assert_eq!(fake.last_args("get_window_state")["max_image_dimension"], 0);

    d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();
    assert_eq!(fake.count("get_window_state"), 1, "no second capture");
    assert_eq!(fake.last_args("click")["capture_id"], "cap-png");
    assert_close(&fake.last_args("click")["x"], 20.0);
}

#[tokio::test]
async fn click_point_without_a_usable_capture_does_not_click() {
    // The elements fixture has no capture_id or screenshot size.
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    assert!(matches!(
        d.click_point("A", TEXTEDIT, 205.0, 134.0).await,
        Err(DriverError::Protocol(_))
    ));
    assert_eq!(fake.count("click"), 0);
}

#[tokio::test]
async fn unsupported_driver_version_is_refused() {
    let fake = FakeCua::new(&[]);
    fake.set_server_version("0.77.1");
    let d = fake.driver();
    let want = DriverError::UnsupportedVersion {
        found: "0.77.1".into(),
        expected: "0.76.3".into(),
    };
    // Control and session connections are both checked, before any tool call.
    assert_eq!(d.permissions().await, Err(want.clone()));
    assert_eq!(d.snapshot("A", TEXTEDIT).await, Err(want.clone()));
    assert!(
        fake.tool_calls().is_empty(),
        "no tool is called on a refused version"
    );
    let text = want.to_string();
    assert!(text.contains("0.77.1") && text.contains("0.76.3"), "{text}");

    // A server that reports no version is refused too.
    let fake = FakeCua::new(&[]);
    fake.init.lock().unwrap()["serverInfo"] = json!({"name": "cua-driver"});
    let got = fake.driver().permissions().await;
    assert!(
        matches!(&got, Err(DriverError::UnsupportedVersion { expected, .. }) if expected == "0.76.3"),
        "{got:?}"
    );

    // The pinned version works.
    let fake = FakeCua::new(&[]);
    assert_eq!(
        fake.driver().permissions().await.unwrap()["accessibility"],
        true
    );
}

#[tokio::test]
async fn text_in_front_goes_whole_in_one_call_only_in_the_lent_window() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    assert!(d.type_front_text("A", TEXTEDIT, "m").await.is_err());
    d.set_foreground_allowed("A", true).await.unwrap();
    d.type_front_text("A", TEXTEDIT, "Café 7:30").await.unwrap();
    let args = fake.last_args("type_text");
    assert_eq!(args["delivery_mode"], "foreground");
    assert_eq!(args["window_id"], TEXTEDIT.window_id);
    assert_eq!(args["pid"], TEXTEDIT.pid);
    assert_eq!(args["text"], "Café 7:30");
    assert_eq!(args["literal"], true);
    assert_eq!(args["delay_ms"], 20);
    // A line break would press Return.
    assert!(d.type_front_text("A", TEXTEDIT, "yes\n").await.is_err());
    d.press_keys("A", TEXTEDIT, "k").await.unwrap();
    assert_eq!(fake.last_args("press_key")["key"], "k");
    d.set_foreground_allowed("A", false).await.unwrap();
    assert!(d.type_front_text("A", TEXTEDIT, "k").await.is_err());
    assert_eq!(fake.count("type_text"), 1);
}

/// The driver reads the field after it typed everything: a short read is not a failure, and a real failure is told.
/// Neither is sent again.
#[tokio::test]
async fn text_in_front_is_never_sent_twice() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    d.set_foreground_allowed("A", true).await.unwrap();
    fake.reply_once(
        "type_text",
        json!({
            "isError": true,
            "structuredContent": {
                "code": "type_text_incomplete", "effect": "partial",
                "requested_chars": 5, "delivered_chars": 2
            }
        }),
    );
    let out = d.type_front_text("A", TEXTEDIT, "0730p").await.unwrap();
    assert_eq!(out.effect, Effect::Unconfirmed);
    assert_eq!(fake.count("type_text"), 1);
    fake.reply_once(
        "type_text",
        json!({
            "isError": true,
            "content": [{"type": "text", "text": "the focus moved"}],
            "structuredContent": {"code": "tool_invocation_failed"}
        }),
    );
    assert!(d.type_front_text("A", TEXTEDIT, "0730p").await.is_err());
    assert_eq!(fake.count("type_text"), 2);
}

#[tokio::test]
async fn chord_uses_hotkey() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    let out = d.press_keys("A", TEXTEDIT, "cmd+z").await.unwrap();
    assert_eq!(out.effect, Effect::Unverifiable);
    let hotkey = fake.last_args("hotkey");
    assert_eq!(hotkey["keys"], json!(["cmd", "z"]));
    assert_eq!(hotkey["pid"], 58107);
    assert_eq!(hotkey["window_id"], 94013);
    assert_background_no_wait(&hotkey, "hotkey");
    assert!(
        !fake.tool_calls().iter().any(|(_, t, _)| t == "press_key"),
        "a chord never goes through press_key"
    );

    d.press_keys("A", TEXTEDIT, "return").await.unwrap();
    let key = fake.last_args("press_key");
    assert_eq!(key["key"], "return");
    assert!(key.get("modifiers").is_none());
}

#[tokio::test]
async fn one_connection_per_session() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    d.snapshot("A", TEXTEDIT).await.unwrap();
    d.snapshot("A", TEXTEDIT).await.unwrap();
    d.snapshot("B", TEXTEDIT).await.unwrap();

    let calls = fake.tool_calls();
    let conn_of = |session: &str| -> Vec<usize> {
        let mut v: Vec<usize> = calls
            .iter()
            .filter(|(_, t, a)| t == "get_window_state" && a["session"] == session)
            .map(|(c, _, _)| *c)
            .collect();
        v.dedup();
        v
    };
    let (a, b) = (conn_of("A"), conn_of("B"));
    assert_eq!(a.len(), 1, "session A reuses one connection");
    assert_eq!(b.len(), 1);
    assert_ne!(a, b, "sessions get separate connections");

    // Each session connection opens with start_session for its label.
    for (conn, label) in [(a[0], "A"), (b[0], "B")] {
        let first = calls.iter().find(|(c, _, _)| *c == conn).unwrap();
        assert_eq!(first.1, "start_session");
        assert_eq!(first.2, json!({"session": label}));
    }

    // end_session closes it; the next call opens a fresh connection.
    d.end_session("A").await.unwrap();
    assert_eq!(fake.last_args("end_session"), json!({"session": "A"}));
    d.snapshot("A", TEXTEDIT).await.unwrap();
    let a_after = fake
        .tool_calls()
        .into_iter()
        .rev()
        .find(|(_, t, args)| t == "get_window_state" && args["session"] == "A")
        .unwrap()
        .0;
    assert_ne!(a_after, a[0]);
    // Ending a session that is not open is a no-op.
    d.end_session("never").await.unwrap();
}

#[tokio::test]
async fn snapshot_reads_elements_without_screenshot() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    let snap = d.snapshot("A", TEXTEDIT).await.unwrap();
    assert_eq!(snap.elements.len(), 17);
    assert!(snap.t_ns > 0);
    let args = fake.last_args("get_window_state");
    assert_eq!(args["pid"], 58107);
    assert_eq!(args["window_id"], 94013);
    assert_eq!(args["tree_format"], "elements");
    assert_eq!(args["include_screenshot"], false);
}

#[tokio::test]
async fn discovery_refreshes_focus_and_keeps_unrelated_apps_out_of_hidden_queries() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    let mut apps = result("list_apps.json");
    apps["structuredContent"]["apps"][1]["pid"] = json!(TEXTEDIT.pid);
    apps["structuredContent"]["apps"][1]["active"] = json!(true);
    fake.set("list_apps", apps.clone());
    let mut view = result("list_windows_pid.json");
    let mut top = view["structuredContent"]["windows"][0].clone();
    top["window_id"] = json!(94015);
    top["z_index"] = json!(9);
    let mut hidden = top.clone();
    hidden["window_id"] = json!(94017);
    hidden["is_on_screen"] = json!(false);
    hidden["z_index"] = Value::Null;
    let mut other = hidden.clone();
    other["pid"] = json!(607);
    other["app_name"] = json!("Finder");
    other["window_id"] = json!(94019);
    other["is_on_screen"] = json!(true);
    let mut scoped = view.clone();
    scoped["structuredContent"]["windows"]
        .as_array_mut()
        .unwrap()
        .extend([top.clone(), hidden]);
    view["structuredContent"]["windows"]
        .as_array_mut()
        .unwrap()
        .extend([top, other]);
    fake.set("list_windows", view.clone());

    let visible = driver.visible_windows().await.unwrap();
    assert_eq!(
        fake.last_args("list_windows"),
        json!({"on_screen_only":true})
    );
    assert_eq!(visible.len(), 3);
    assert_eq!(
        visible
            .iter()
            .filter(|w| w.focused)
            .map(|w| w.win.window_id)
            .collect::<Vec<_>>(),
        [94015]
    );
    assert_eq!(fake.count("list_apps"), 1);

    apps["structuredContent"]["apps"][1]["active"] = json!(false);
    apps["structuredContent"]["apps"][0]["active"] = json!(true);
    fake.set("list_apps", apps);
    fake.once
        .lock()
        .unwrap()
        .insert("list_windows".into(), view);
    fake.set("list_windows", scoped);
    let windows = driver
        .windows_including_hidden("com.apple.TextEdit")
        .await
        .unwrap();
    assert_eq!(fake.last_args("list_windows"), json!({"pid":TEXTEDIT.pid}));
    assert_eq!(windows.len(), 4);
    assert_eq!(
        windows
            .iter()
            .filter(|w| w.focused)
            .map(|w| w.win.pid)
            .collect::<Vec<_>>(),
        [607]
    );
    assert_eq!(
        windows
            .iter()
            .filter(|w| !w.on_screen)
            .map(|w| w.win.window_id)
            .collect::<Vec<_>>(),
        [94017]
    );
    assert!(
        !fake
            .tool_calls()
            .iter()
            .any(|(_, tool, args)| tool == "list_windows" && *args == json!({}))
    );
}

#[tokio::test]
async fn scoped_discovery_does_not_mix_observations_across_window_changes() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    let mut apps = result("list_apps.json");
    apps["structuredContent"]["apps"][1]["pid"] = json!(TEXTEDIT.pid);
    fake.set("list_apps", apps);
    let mut changed = result("list_windows_pid.json");
    changed["structuredContent"]["windows"][0]["title"] = json!("New document");
    fake.once
        .lock()
        .unwrap()
        .insert("list_windows".into(), result("list_windows_pid.json"));
    fake.set("list_windows", changed);
    let windows = driver
        .windows_including_hidden("com.apple.TextEdit")
        .await
        .unwrap();
    assert_eq!(fake.count("list_windows"), 3);
    assert_eq!(fake.last_args("list_windows"), json!({}));
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].title, "New document");
}

#[tokio::test]
async fn list_windows_and_apps() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    let windows = d.list_windows().await.unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].win, TEXTEDIT);
    let apps = d.list_apps().await.unwrap();
    assert_eq!(
        apps,
        vec!["Finder", "TextEdit", "Cua Driver", "Calculator", "Notes"]
    );
    assert_eq!(fake.last_args("list_apps"), json!({}));
}

/// The apps with their bundle ids, for what the agent names (a browser to open a page in) to be
/// checked against macOS's own lists. An app the driver lists without a bundle id is left out.
#[tokio::test]
async fn apps_carry_their_bundle_ids() {
    let fake = FakeCua::new(&[]);
    fake.set(
        "list_apps",
        json!({"structuredContent":{"apps":[
            {"name":"Kite","bundle_id":"com.example.Kite","pid":0},
            {"name":"Helper","pid":12},
            {"name":"Kite","bundle_id":"com.example.kite","pid":40}
        ]}}),
    );
    let apps = fake.driver().apps().await.unwrap();
    assert_eq!(
        apps,
        vec![wingsuit_hands::driver::App {
            name: "Kite".into(),
            bundle_id: "com.example.Kite".into()
        }]
    );
}

#[tokio::test]
async fn open_app_never_activates() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    let w = d.open_app("A", "Calculator").await.unwrap();
    assert_eq!(w.win.window_id, 94084);
    assert_eq!(w.bundle_id, "com.apple.calculator");
    let args = fake.last_args("launch_app");
    assert_eq!(args["name"], "Calculator");
    assert_eq!(args["session"], "A");
    let tools: Vec<String> = fake.tool_calls().into_iter().map(|(_, t, _)| t).collect();
    assert!(!tools.iter().any(|t| t == "bring_to_front"));

    d.open_app("A", "com.apple.calculator").await.unwrap();
    assert_eq!(
        fake.last_args("launch_app")["bundle_id"],
        "com.apple.calculator"
    );
}

/// `list_apps` from the fixture, with Calculator running as pid 59129 (the cold launch's pid).
fn apps_with_calculator_running() -> Value {
    let mut apps = result("list_apps.json");
    for app in apps["structuredContent"]["apps"].as_array_mut().unwrap() {
        if app["name"] == "Calculator" {
            app["pid"] = json!(59129);
            app["running"] = json!(true);
        }
    }
    apps
}

fn no_windows() -> Value {
    json!({"content": [], "structuredContent": {"current_space_id": 1, "windows": []}})
}

/// The trace: "open spotify" took 7354 ms and failed with "no window for Spotify", though
/// Spotify had launched. A running app with no window yet is opened: after at most 1.5 s of
/// waiting for its window, `open_app` returns it with no window (`window_id` 0, off screen).
#[tokio::test(start_paused = true)]
async fn open_app_running_without_a_window_is_opened() {
    let fake = FakeCua::new(&[("launch_app", "launch_app_cold.json")]);
    fake.set("list_windows", no_windows());
    fake.set("list_apps", apps_with_calculator_running());
    let d = fake.driver();
    let start = tokio::time::Instant::now();
    let w = d.open_app("A", "Calculator").await.unwrap();
    assert!(
        start.elapsed() <= std::time::Duration::from_millis(1500),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(w.win.pid, 59129);
    assert_eq!(w.win.window_id, 0, "no window yet");
    assert!(!w.on_screen);
    assert_eq!(w.app_name, "Calculator");
    assert_eq!(w.bundle_id, "com.apple.calculator");
    let tools: Vec<String> = fake.tool_calls().into_iter().map(|(_, t, _)| t).collect();
    assert!(!tools.iter().any(|t| t == "bring_to_front"), "{tools:?}");
}

/// Live 2026-12-18: TextEdit was not running, so "in TextEdit, …" opened it. The apps had been
/// listed under 2 s before, so the new pid was not looked up again: the window's first
/// snapshot came back with no bundle id, and the task loop failed "I can no longer verify the
/// requested window". An app `open_app` launched is known at once.
#[tokio::test]
async fn a_window_of_an_app_just_opened_carries_its_bundle_id() {
    let fake = FakeCua::new(&[]);
    // The launched window's own state (the fixture's is TextEdit's window).
    let state = result("get_window_state_elements.json").to_string();
    let state = state.replace("58107", "59129").replace("94013", "94084");
    fake.set("get_window_state", serde_json::from_str(&state).unwrap());
    let d = fake.driver();
    // The apps were just listed: Calculator was not running then.
    d.list_apps().await.unwrap();
    let w = d.open_app("A", "Calculator").await.unwrap();
    assert_eq!(w.win.pid, 59129);
    let snap = d.snapshot("A", w.win).await.unwrap();
    assert_eq!(snap.info.win, w.win);
    assert_eq!(snap.info.bundle_id, "com.apple.calculator");
}

/// Only an app that never started fails, and it says so plainly.
#[tokio::test(start_paused = true)]
async fn open_app_that_never_started_fails() {
    let fake = FakeCua::new(&[("launch_app", "launch_app_cold.json")]);
    fake.set("list_windows", no_windows());
    // The fixture's list_apps has Calculator not running (pid 0).
    let d = fake.driver();
    let err = d.open_app("A", "Calculator").await.unwrap_err();
    assert!(
        matches!(&err, DriverError::NotFound(m) if m == "Calculator didn't start"),
        "{err:?}"
    );
}

#[tokio::test]
async fn capture_png_inline() {
    let fake = FakeCua::new(&[("get_window_state", "get_window_state_capture_inline.json")]);
    let d = fake.driver();
    let png = d.capture_png("A", TEXTEDIT).await.unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let args = fake.last_args("get_window_state");
    assert_eq!(args["include_accessibility_tree"], false);
    assert!(args.get("screenshot_out_file").is_none());
}

#[tokio::test]
async fn driver_maps_tool_errors() {
    let fake = FakeCua::new(&[
        ("click", "errors/stale_element_token.json"),
        ("hotkey", "errors/background_unavailable.json"),
        ("get_window_state", "errors/window_id_not_found.json"),
    ]);
    let d = fake.driver();
    assert_eq!(
        d.click("A", &text_area()).await,
        Err(DriverError::StaleElement("stale_element_token".into()))
    );
    assert_eq!(
        d.press_keys("A", TEXTEDIT, "cmd+shift+z").await,
        Err(DriverError::BackgroundUnsupported(
            "background_unavailable".into()
        ))
    );
    assert!(matches!(
        d.snapshot("A", TEXTEDIT).await,
        Err(DriverError::NotFound(_))
    ));
}

/// cua-driver's `set_value` on a pop-up that has no such item lists the ones it has ("An unknown
/// value lists the options"; its message reads `No option matching '…' in AXPopUpButton […].
/// Available: […]`). The error carries that list, and only that list, so the next turn can pick a
/// real option. Whatever the code: a thrown call (`tool_invocation_failed`) or `option_not_found`.
#[tokio::test]
async fn set_value_on_an_unknown_option_lists_the_choices() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    for code in ["tool_invocation_failed", "option_not_found"] {
        fake.reply_once(
            "set_value",
            json!({
                "isError": true,
                "content": [{"type": "text", "text": "No option matching 'Huge' in AXPopUpButton [4] \"Size\". Available: [Small, Medium, Large]\nTry the foreground."}],
                "structuredContent": {"code": code}
            }),
        );
        let err = d.set_value("A", &text_area(), "Huge").await.unwrap_err();
        let DriverError::NotFound(text) = &err else {
            panic!("{code}: {err:?}");
        };
        assert!(text.contains("Small, Medium, Large"), "{code}: {text}");
        assert!(!text.contains("foreground"), "{code}: {text}");
        assert!(!text.contains("AXPopUpButton"), "{code}: {text}");
    }
    // A refusal for another reason keeps its own code: a covered pop-up still needs the screen.
    fake.reply_once(
        "set_value",
        json!({
            "isError": true,
            "content": [{"type": "text", "text": "popup would raise its window"}],
            "structuredContent": {"code": "background_unavailable"}
        }),
    );
    assert_eq!(
        d.set_value("A", &text_area(), "Huge").await,
        Err(DriverError::BackgroundUnsupported(
            "background_unavailable".into()
        ))
    );
}

/// Safari takes a page's drop-down by script only, and a Mac that never allowed that refuses
/// inside a failed call. The code it names is the reason, so the caller can go another way.
#[tokio::test]
async fn a_refusal_named_inside_a_failed_call_keeps_its_reason() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    fake.reply_once(
        "set_value",
        json!({
            "isError": true,
            "content": [{"type": "text", "text": "set_value failed: automation_consent_required: Automation permission for Safari (com.apple.Safari) is not granted. No scripting action was sent."}],
            "structuredContent": {"code": "tool_invocation_failed"}
        }),
    );
    assert_eq!(
        d.set_value("A", &text_area(), "Evening").await,
        Err(DriverError::Permission(
            "automation_consent_required".into()
        ))
    );
}

/// A control that reads keys one at a time (a page's drop-down, one part of a date) loses all
/// but the first of keys sent at once: they go with a pause between them, in the background.
#[tokio::test]
async fn slow_typing_pauses_between_keys() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    d.type_slowly("A", &text_area(), "2027").await.unwrap();
    let typed = fake.last_args("type_text");
    assert_background_no_wait(&typed, "type_text");
    assert_eq!(typed["text"], "2027");
    assert!(typed["delay_ms"].as_u64().unwrap() >= 40, "{typed}");
    d.type_text("A", &text_area(), "hi").await.unwrap();
    assert!(fake.last_args("type_text").get("delay_ms").is_none());
}

/// A double-click opens an item and a right-click shows its menu: both go by the element's
/// token, in the background, without the new-window wait, never as a plain click. A context
/// menu over a covered window is refused, because it would raise the window.
#[tokio::test]
async fn double_and_right_click_go_by_token_in_the_background() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    for (press, tool) in [
        (Press::Double, "double_click"),
        (Press::Right, "right_click"),
    ] {
        d.press_as("A", &text_area(), press).await.unwrap();
        let args = fake.last_args(tool);
        assert_background_no_wait(&args, tool);
        assert_eq!(args["element_token"], "s00000003:1", "{tool}: {args}");
        assert!(args.get("x").is_none(), "{tool}: {args}");
        assert!(args.get("modifier").is_none(), "{tool}: {args}");
    }
    assert_eq!(fake.count("click"), 0);
    for code in ["context_menu_would_raise_window", "background_unavailable"] {
        fake.reply_once(
            "right_click",
            json!({
                "isError": true,
                "content": [{"type": "text", "text": "a context menu would raise the window"}],
                "structuredContent": {"code": code}
            }),
        );
        assert_eq!(
            d.press_as("A", &text_area(), Press::Right).await,
            Err(DriverError::BackgroundUnsupported(code.into()))
        );
    }
}

/// Live 2026-12-20: a double-click on an item that lists AXOpen and refuses it failed with the
/// driver's own words ("AXOpen returned -25205 for element [55]"), which tell the agent nothing.
/// It is a press the app doesn't take in the background, like any other.
#[tokio::test]
async fn a_double_click_the_app_refuses_is_not_taken_in_the_background() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    fake.reply_once(
        "double_click",
        json!({
            "isError": true,
            "content": [{"type": "text", "text": "double_click failed: AXOpen returned -25205 for element [55]"}],
            "structuredContent": {"code": "tool_invocation_failed"}
        }),
    );
    assert!(matches!(
        d.press_as("A", &text_area(), Press::Double).await,
        Err(DriverError::BackgroundUnsupported(_))
    ));
}

/// A drag goes press, move and release in the window's own capture pixels, in the background,
/// with no new-window wait. It names no capture (cua's drag takes none: it maps the points
/// against the session's last screenshot of the window, which is the drag's own capture), holds
/// no modifier, and never borrows the desktop scope. The next drag of a batch takes no capture.
#[tokio::test(start_paused = true)]
async fn drag_goes_in_window_pixels_in_the_background() {
    let fake = FakeCua::new(&[]);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1"),
    );
    let d = fake.driver();
    d.drag("A", TEXTEDIT, (205.0, 134.0), (305.0, 234.0))
        .await
        .unwrap();
    let args = fake.last_args("drag");
    assert_background_no_wait(&args, "drag");
    assert_eq!(args["pid"], 58107, "{args}");
    assert_eq!(args["window_id"], 94013, "{args}");
    assert_close(&args["from_x"], 20.0);
    assert_close(&args["from_y"], 84.0);
    assert_close(&args["to_x"], 220.0);
    assert_close(&args["to_y"], 284.0);
    for absent in [
        "capture_id",
        "modifier",
        "scope",
        "target",
        "element_token",
        "x",
        "y",
    ] {
        assert!(args.get(absent).is_none(), "{absent}: {args}");
    }
    let capture = fake.last_args("get_window_state");
    assert_eq!(capture["include_accessibility_tree"], false, "{capture}");
    assert_eq!(fake.count("click"), 0);

    let captured = fake.count("get_window_state");
    d.drag("A", TEXTEDIT, (215.0, 144.0), (205.0, 134.0))
        .await
        .unwrap();
    assert_eq!(
        fake.count("get_window_state"),
        captured,
        "no capture for the next drag"
    );
    let args = fake.last_args("drag");
    assert_close(&args["from_x"], 40.0);
    assert_close(&args["to_y"], 84.0);
}

/// A ⌘-click adds an item to a selection and a ⇧-click extends one. cua 0.76.3 refuses a
/// modified click in the background on macOS, by token or by point: its guide says apps "can
/// discard PID-routed modifier state", so it "refuses that background combination", and an AX
/// press carries no modifier at all. So the driver refuses it itself and sends nothing. On a
/// session the user lent the screen it goes by the element's token with the modifier, in front,
/// where cua holds the real modifier keys and puts the pointer back.
#[tokio::test]
async fn cmd_and_shift_clicks_go_by_token_and_only_in_front() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    for press in [Press::Cmd, Press::Shift] {
        assert_eq!(
            d.press_as("A", &text_area(), press).await,
            Err(DriverError::BackgroundUnsupported("modified_click".into()))
        );
    }
    assert!(
        fake.tool_calls().is_empty(),
        "nothing is sent: {:?}",
        fake.tool_calls()
    );

    d.set_foreground_allowed("A", true).await.unwrap();
    for (press, key) in [(Press::Cmd, "cmd"), (Press::Shift, "shift")] {
        d.press_as("A", &text_area(), press).await.unwrap();
        let args = fake.last_args("click");
        assert_eq!(args["element_token"], "s00000003:1", "{args}");
        assert_eq!(args["modifier"], json!([key]), "{args}");
        assert_eq!(args["delivery_mode"], "foreground", "{args}");
        assert_eq!(args["window_id"], 94013, "{args}");
        assert_eq!(args["post_action_wait"], "none", "{args}");
        for absent in ["x", "y", "count", "button", "foreground_fallback"] {
            assert!(args.get(absent).is_none(), "{absent}: {args}");
        }
    }
    assert_eq!(fake.count("click"), 2);
    // Another agent's session stays in the background: refused there.
    assert_eq!(
        d.press_as("B", &text_area(), Press::Cmd).await,
        Err(DriverError::BackgroundUnsupported("modified_click".into()))
    );
    assert_eq!(fake.count("click"), 2);
}

/// A driver with no route for a ⌘- or ⇧-click refuses it, as it does a double or right click.
#[tokio::test]
async fn presses_without_a_route_are_refused_by_name() {
    struct Bare;
    #[async_trait::async_trait]
    impl Driver for Bare {
        async fn list_windows(
            &self,
        ) -> Result<Vec<wingsuit_proto::screen::WindowInfo>, DriverError> {
            Ok(Vec::new())
        }
        async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
            Ok(Vec::new())
        }
        async fn snapshot(
            &self,
            _: &str,
            _: WindowRef,
        ) -> Result<wingsuit_proto::screen::WindowSnapshot, DriverError> {
            Err(DriverError::NotFound("none".into()))
        }
        async fn click(
            &self,
            _: &str,
            _: &ElementRef,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            Err(DriverError::NotFound("none".into()))
        }
        async fn click_point(
            &self,
            _: &str,
            _: WindowRef,
            _: f64,
            _: f64,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            Err(DriverError::NotFound("none".into()))
        }
        async fn type_text(
            &self,
            _: &str,
            _: &ElementRef,
            _: &str,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            Err(DriverError::NotFound("none".into()))
        }
        async fn press_keys(
            &self,
            _: &str,
            _: WindowRef,
            _: &str,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            Err(DriverError::NotFound("none".into()))
        }
        async fn scroll(
            &self,
            _: &str,
            _: &ElementRef,
            _: i32,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            Err(DriverError::NotFound("none".into()))
        }
        async fn set_value(
            &self,
            _: &str,
            _: &ElementRef,
            _: &str,
        ) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
            Err(DriverError::NotFound("none".into()))
        }
        async fn open_app(
            &self,
            _: &str,
            _: &str,
        ) -> Result<wingsuit_proto::screen::WindowInfo, DriverError> {
            Err(DriverError::NotFound("none".into()))
        }
        async fn capture_png(&self, _: &str, _: WindowRef) -> Result<Vec<u8>, DriverError> {
            Err(DriverError::NotFound("none".into()))
        }
        async fn end_session(&self, _: &str) -> Result<(), DriverError> {
            Ok(())
        }
    }
    for (press, name) in [
        (Press::Double, "double_click"),
        (Press::Right, "right_click"),
        (Press::Cmd, "modified_click"),
        (Press::Shift, "modified_click"),
    ] {
        assert_eq!(
            Bare.press_as("A", &text_area(), press).await,
            Err(DriverError::BackgroundUnsupported(name.into()))
        );
    }
}

/// cua makes the window key for a background drag (its guide), as it does for a key: the app is
/// told afterwards it is not active, so it never draws as the front app behind the user's.
#[tokio::test(start_paused = true)]
async fn a_background_drag_releases_its_app() {
    let fake = FakeCua::new(&[]);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1"),
    );
    let released = Arc::new(Mutex::new(Vec::new()));
    let seen = released.clone();
    let d = fake
        .driver()
        .with_release(move |win| seen.lock().unwrap().push(win));
    d.drag("A", TEXTEDIT, (205.0, 134.0), (305.0, 234.0))
        .await
        .unwrap();
    assert_eq!(*released.lock().unwrap(), vec![TEXTEDIT]);
}

/// A drag that starts a drag-and-drop session the app does not drop in the background
/// (`drag_and_drop_session`), or a toolkit that reads the hardware pointer, is refused, never
/// tried again in the foreground. A window that moved since its capture is not dragged at all.
#[tokio::test(start_paused = true)]
async fn a_drag_refused_in_the_background_stays_refused() {
    let fake = FakeCua::new(&[]);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1"),
    );
    let d = fake.driver();
    fake.reply_once(
        "drag",
        json!({
            "isError": true,
            "content": [{"type": "text", "text": "the drop did not land"}],
            "structuredContent": {"code": "background_unavailable", "effect": "refused",
                                  "reason": "drag_and_drop_session",
                                  "escalation": {"recommended": "foreground"}}
        }),
    );
    assert_eq!(
        d.drag("A", TEXTEDIT, (205.0, 134.0), (305.0, 234.0)).await,
        Err(DriverError::BackgroundUnsupported(
            "background_unavailable".into()
        ))
    );
    assert_eq!(fake.count("drag"), 1, "never sent again");
    for (_, tool, args) in fake.tool_calls() {
        assert_ne!(args["delivery_mode"], "foreground", "{tool}: {args}");
    }

    tokio::time::advance(Duration::from_secs(3)).await;
    fake.set(
        "get_window_state",
        capture_reply(1312., (300., 92., 656., 422.), "moved"),
    );
    assert!(matches!(
        d.drag("A", TEXTEDIT, (205.0, 134.0), (305.0, 234.0)).await,
        Err(DriverError::StaleElement(_))
    ));
    assert_eq!(fake.count("drag"), 1);
}

/// The wheel over a point goes in the window's own capture pixels, in the background.
/// A far scroll goes by pages, since cua turns the wheel at most 50 times a call.
/// cua refuses one it has no screenshot of the window for, sending nothing: the window is captured again and the same scroll sent once more.
#[tokio::test(start_paused = true)]
async fn a_scroll_at_a_point_goes_in_window_pixels_in_the_background() {
    let fake = FakeCua::new(&[]);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1"),
    );
    let d = fake.driver();
    // Each case: the lines asked for, and how cua is told them.
    for (lines, by, amount) in [(6, "line", 6), (50, "line", 50), (250, "page", 50)] {
        d.scroll_point("A", TEXTEDIT, (205.0, 134.0), "right", lines)
            .await
            .unwrap();
        let args = fake.last_args("scroll");
        assert_background_no_wait(&args, "scroll");
        assert_eq!(args["pid"], 58107, "{args}");
        assert_eq!(args["window_id"], 94013, "{args}");
        assert_close(&args["x"], 20.0);
        assert_close(&args["y"], 84.0);
        assert_eq!(args["direction"], "right", "{args}");
        assert_eq!(args["by"], by, "{args}");
        assert_eq!(args["amount"], amount, "{args}");
        assert!(args.get("element_token").is_none(), "{args}");
    }

    let sent = fake.count("scroll");
    fake.reply_once(
        "scroll",
        json!({"isError": true, "content": [{"type": "text", "text": "no screenshot"}],
               "structuredContent": {"code": "screenshot_context_missing"}}),
    );
    d.scroll_point("A", TEXTEDIT, (205.0, 134.0), "left", 6)
        .await
        .unwrap();
    assert_eq!(fake.count("scroll"), sent + 2);
}

/// cua refuses a drag it has no screenshot of the window for, sending nothing: the window is
/// captured again and the same drag sent once more, in the new capture's pixels.
#[tokio::test(start_paused = true)]
async fn a_drag_without_a_screenshot_captures_and_goes_once_more() {
    let fake = FakeCua::new(&[]);
    // The first capture is 2 pixels a point, the one after it 1.
    fake.reply_once(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1"),
    );
    fake.set(
        "get_window_state",
        capture_reply(656.0, TEXTEDIT_BOUNDS, "cap-2"),
    );
    fake.reply_once(
        "drag",
        json!({"isError": true, "content": [{"type": "text", "text": "no screenshot"}],
               "structuredContent": {"code": "screenshot_context_missing"}}),
    );
    let d = fake.driver();
    d.drag("A", TEXTEDIT, (205.0, 134.0), (305.0, 234.0))
        .await
        .unwrap();
    assert_eq!(fake.count("drag"), 2);
    assert_eq!(fake.count("get_window_state"), 2);
    let args = fake.last_args("drag");
    assert_close(&args["from_x"], 10.0);
    assert_close(&args["to_y"], 142.0);
}

#[tokio::test]
async fn doctor_calls_are_read_only() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    let perms = d.permissions().await.unwrap();
    assert_eq!(perms["accessibility"], true);
    // Without `prompt: false` the tool raises the dialogs for missing grants.
    assert_eq!(
        fake.last_args("check_permissions"),
        json!({"prompt": false})
    );
    let health = d.health().await.unwrap();
    assert!(health.get("overall").is_some());
}

#[test]
fn find_binary_order() {
    // The fixed install locations are passed in, so this never looks at the real disk layout.
    let dir = std::env::temp_dir().join(format!("wingsuit-find-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let fake_bin = dir.join("cua-driver");
    fs::write(&fake_bin, b"").unwrap();
    let nope = dir.join("nope");
    let other = dir.join("other");
    fs::write(&other, b"").unwrap();

    // $CUA_DRIVER_BINARY wins.
    assert_eq!(
        cua::find_binary_with(
            Some(fake_bin.as_os_str()),
            std::slice::from_ref(&other),
            None
        ),
        Some(fake_bin.clone())
    );
    // Then the fixed candidates, in order, skipping missing ones.
    assert_eq!(
        cua::find_binary_with(Some(nope.as_os_str()), &[nope.clone(), other.clone()], None),
        Some(other.clone())
    );
    // Then PATH.
    assert_eq!(
        cua::find_binary_with(None, std::slice::from_ref(&nope), Some(dir.as_os_str())),
        Some(fake_bin)
    );
    assert_eq!(cua::find_binary_with(None, &[nope], None), None);
    fs::remove_dir_all(&dir).unwrap();
}

// ---------------------------------------------------------------- capture consent and hangs

/// cua-driver 0.76.3 names the macOS consent for direct capture with these two codes.
#[test]
fn an_unconfirmed_direct_capture_is_a_missing_permission() {
    for code in [
        "direct_capture_consent_required",
        "direct_capture_consent_unreadable",
    ] {
        assert_eq!(
            cua::map_error_code(code),
            DriverError::Permission(code.into())
        );
    }
}

/// The driver skips the pixels and says why, with or without calling it an error.
#[tokio::test]
async fn a_skipped_capture_carries_its_consent_code() {
    for reply in [
        json!({"content": [], "isError": true,
               "structuredContent": {"code": "direct_capture_consent_required"}}),
        json!({"content": [], "structuredContent":
               {"degraded": true, "degraded_reason": "direct_capture_consent_required"}}),
    ] {
        let fake = FakeCua::new(&[]);
        fake.set("get_window_state", reply.clone());
        let got = fake.driver().capture_png("s", TEXTEDIT).await;
        assert_eq!(
            got,
            Err(DriverError::Permission(
                "direct_capture_consent_required".into()
            )),
            "{reply}"
        );
    }
}

/// A capture that never returns fails fast, and its connection (which runs one call at a
/// time) is dropped so the next action is not queued behind it.
#[tokio::test(start_paused = true)]
async fn a_capture_that_never_answers_times_out_and_frees_the_session() {
    let fake = FakeCua::new(&[]);
    fake.silent
        .lock()
        .unwrap()
        .insert("get_window_state".into());
    let driver = fake.driver();
    let started = tokio::time::Instant::now();
    assert_eq!(
        driver.capture_png("s", TEXTEDIT).await,
        Err(DriverError::Timeout)
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    driver.press_keys("s", TEXTEDIT, "return").await.unwrap();
    assert_eq!(fake.count("start_session"), 2);
}

#[tokio::test]
async fn browser_reads_include_the_address_bar_after_late_page_content() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    d.snapshot("A", TEXTEDIT).await.unwrap();
    assert!(
        fake.last_args("get_window_state")
            .get("max_elements")
            .is_none()
    );
    d.page_snapshot("A", TEXTEDIT).await.unwrap();
    let args = fake.last_args("get_window_state");
    assert_eq!(args["max_elements"], 768);
    assert_eq!(args["include_screenshot"], false);
    assert_eq!(args["window_id"], TEXTEDIT.window_id);
    assert_eq!(args["session"], "A");
    d.article_snapshot("A", TEXTEDIT).await.unwrap();
    let args = fake.last_args("get_window_state");
    assert_eq!(args["max_elements"], 768);
    assert_eq!(args["include_screenshot"], false);
    assert_eq!(args["window_id"], TEXTEDIT.window_id);
    assert_eq!(args["session"], "A");
}

#[path = "cua_mapping/page_retry.rs"]
mod page_retry;
#[path = "cua_mapping/tables.rs"]
mod tables;

#[tokio::test]
async fn page_reads_use_the_outer_browser_document_and_omit_the_toolbar_draft() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    fake.replies
        .lock()
        .unwrap()
        .get_mut("get_window_state")
        .unwrap()["structuredContent"]["elements"] = json!([
        {"role":"AXWindow","element_index":0},
        {"role":"AXWebArea","element_index":1,"parent_index":0,"url":"https://site.test/asked"},
        {"role":"AXWebArea","element_index":2,"parent_index":1,"url":"https://frame.test/ad"},
        {"role":"AXToolbar","element_index":3,"parent_index":0},
        {"role":"AXTextField","element_index":4,"parent_index":3,"label":"smart search field","value":"private draft"}
    ]);
    let ordinary = driver.snapshot("A", TEXTEDIT).await.unwrap();
    assert_eq!(ordinary.elements[1].value, None);
    let page = driver.page_snapshot("A", TEXTEDIT).await.unwrap();
    assert_eq!(
        page.elements[1].value.as_deref(),
        Some("https://site.test/asked")
    );
    assert_eq!(page.elements[2].value, None);
    assert_eq!(page.elements[4].value, None);
}

fn browser_page(fake: &FakeCua, loaded: &str, shown: &str) {
    fake.replies
        .lock()
        .unwrap()
        .get_mut("get_window_state")
        .unwrap()["structuredContent"]["elements"] = json!([
        {"role":"AXWindow","element_index":0},
        {"role":"AXToolbar","element_index":1,"parent_index":0},
        {"role":"AXTextField","element_index":2,"parent_index":1,"label":"Smart Search Field","value":shown},
        {"role":"AXWebArea","element_index":3,"parent_index":0,"url":loaded},
        {"role":"AXWebArea","element_index":4,"parent_index":3,"url":shown},
        {"role":"AXToolbar","element_index":5,"parent_index":3},
        {"role":"AXTextField","element_index":6,"parent_index":5,"label":"Address bar","value":"https://other.test/"}
    ]);
}

#[tokio::test]
async fn navigation_in_progress_cannot_attest_to_either_address() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    for shown in [
        "https://site.test/another",
        "https://site.test/Asked",
        "https://site.test/asked?different",
        "https://site.test/asked#new",
        "https://site.test:8443/asked",
        "https://site.test.evil/asked",
        "https://site.test@other.test/asked",
        "http://site.test/asked",
        "other.test",
        "SITE.test.evil",
        "other.test/asked",
        "site.test:8443",
        "sub.site.test",
        "ite.test",
    ] {
        browser_page(&fake, "https://site.test/asked#old", shown);
        for page in [
            driver.page_snapshot("A", TEXTEDIT).await.unwrap(),
            driver.article_snapshot("A", TEXTEDIT).await.unwrap(),
        ] {
            assert!(page.elements.iter().all(|e| e.value.is_none()), "{shown}");
        }
    }
}

#[tokio::test]
async fn safari_display_variants_keep_only_the_original_document_url() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    for (loaded, shown) in [
        ("https://site.test/", "https://SITE.test:443"),
        ("https://site.test:443/asked/", "https://site.test/asked"),
        (
            "https://site.test/asked?q=x#one",
            "https://site.test/asked?q=x",
        ),
        ("https://site.test/asked", "site.test"),
        ("https://www.site.test/asked", "SITE.test"),
        ("https://app.site.test/asked", "site.test:443"),
        ("https://app.site.test:8443/asked", "site.test:8443"),
        ("https://site.test/asked", ""),
    ] {
        browser_page(&fake, loaded, shown);
        let page = driver.page_snapshot("A", TEXTEDIT).await.unwrap();
        assert_eq!(page.elements[3].value.as_deref(), Some(loaded), "{shown}");
        for i in [2, 4, 6] {
            assert_eq!(page.elements[i].value, None, "{shown}");
        }
    }
}

/// The address field is the widest text field in the window's toolbar, whatever it is called: a
/// localized browser's field still vetoes a page that is being left, and a narrower search box
/// or find bar beside it says nothing about the address.
#[tokio::test]
async fn the_address_field_is_found_by_structure_not_by_its_label() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    let page = |address: &str, find: &str, focused: &str| {
        fake.replies
            .lock()
            .unwrap()
            .get_mut("get_window_state")
            .unwrap()["structuredContent"]["elements"] = json!([
            {"role":"AXWindow","element_index":0},
            {"role":"AXToolbar","element_index":1,"parent_index":0},
            {"role":"AXTextField","element_index":2,"parent_index":1,"label":"Finden","value":find,
             "focused": focused == "find","frame":{"x":900,"y":10,"w":160,"h":28}},
            {"role":"AXTextField","element_index":3,"parent_index":1,"label":"Adresse und Suche",
             "value":address,"focused": focused == "address",
             "frame":{"x":200,"y":10,"w":600,"h":28}},
            {"role":"AXWebArea","element_index":4,"parent_index":0,"url":"https://site.test/asked"}
        ]);
    };
    let shown = async |address: &str, find: &str, focused: &str| {
        page(address, find, focused);
        let snap = driver.page_snapshot("A", TEXTEDIT).await.unwrap();
        snap.elements[4].value.clone()
    };
    let asked = Some("https://site.test/asked".to_owned());
    assert_eq!(
        shown("https://site.test/asked", "other.test", "").await,
        asked
    );
    assert_eq!(shown("https://site.test/asked", "", "find").await, asked);
    assert_eq!(shown("https://other.test/", "", "").await, None);
    assert_eq!(shown("https://site.test/asked", "", "address").await, None);
}

#[tokio::test]
async fn a_collapsed_toolbar_alone_never_identifies_a_document() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    browser_page(&fake, "", "site.test");
    for page in [
        driver.page_snapshot("A", TEXTEDIT).await.unwrap(),
        driver.article_snapshot("A", TEXTEDIT).await.unwrap(),
    ] {
        assert!(page.elements.iter().all(|e| e.value.is_none()));
    }
}

#[tokio::test]
async fn a_matching_toolbar_cannot_pick_between_two_documents() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    browser_page(&fake, "https://site.test/old", "https://site.test/new");
    fake.replies
        .lock()
        .unwrap()
        .get_mut("get_window_state")
        .unwrap()["structuredContent"]["elements"][4]["parent_index"] = json!(0);
    let page = driver.page_snapshot("A", TEXTEDIT).await.unwrap();
    assert!(page.elements.iter().all(|e| e.value.is_none()));
}

#[tokio::test]
async fn a_detached_frame_cannot_pass_as_the_outer_document() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    browser_page(&fake, "https://site.test/", "https://site.test/");
    fake.replies
        .lock()
        .unwrap()
        .get_mut("get_window_state")
        .unwrap()["structuredContent"]["elements"][3]["parent_index"] = json!(999);
    let page = driver.page_snapshot("A", TEXTEDIT).await.unwrap();
    assert!(page.elements.iter().all(|e| e.value.is_none()));
}

#[tokio::test]
async fn a_driver_without_document_urls_only_keeps_a_committed_browser_url() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    for (shown, focused, expected) in [
        ("https://site.test/", false, Some("https://site.test/")),
        ("https://site.test/", true, None),
        ("private draft", false, None),
    ] {
        browser_page(&fake, "", shown);
        fake.replies
            .lock()
            .unwrap()
            .get_mut("get_window_state")
            .unwrap()["structuredContent"]["elements"][2]["focused"] = json!(focused);
        let page = driver.page_snapshot("A", TEXTEDIT).await.unwrap();
        assert_eq!(page.elements[2].value.as_deref(), expected, "{shown}");
        for i in [3, 4, 6] {
            assert_eq!(page.elements[i].value, None, "{shown}");
        }
    }
}

#[tokio::test]
async fn plain_web_labels_with_press_actions_act_as_exact_controls_only_on_verified_page_reads() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    browser_page(&fake, "https://site.test/tool", "https://site.test/tool");
    {
        let mut replies = fake.replies.lock().unwrap();
        let rows = replies.get_mut("get_window_state").unwrap()["structuredContent"]["elements"]
            .as_array_mut()
            .unwrap();
        rows.push(json!({"element_index":7,"role":"AXLink","parent_index":3}));
        for (index, parent, press, label) in [
            (8, 3, true, "M"),
            (9, 3, false, "N"),
            (10, 4, true, "A"),
            (11, 5, true, "B"),
            (12, 7, true, "C"),
            (13, 3, true, "Run"),
        ] {
            let actions = if press {
                vec!["AXPress", "AXShowMenu"]
            } else {
                vec!["AXShowMenu"]
            };
            rows.push(json!({"role":"AXStaticText","label":label,"element_index":index,"parent_index":parent,"actions":actions,"element_token":format!("bound-{index}"),"in_web_content":true}));
        }
    }
    let page = driver.page_snapshot("A", TEXTEDIT).await.unwrap();
    assert_eq!(page.elements[8].role, "AXButton");
    assert_eq!(page.elements[8].token, "bound-8");
    assert_eq!(page.elements[8].path, "AXWindow/AXWebArea/AXStaticText");
    // The same in a document the page embeds (a form, a dialog).
    for button in [10, 13] {
        assert_eq!(page.elements[button].role, "AXButton");
    }
    for text in [9, 11, 12] {
        assert_eq!(page.elements[text].role, "AXStaticText");
    }
    for snap in [
        driver.snapshot("A", TEXTEDIT).await.unwrap(),
        driver.article_snapshot("A", TEXTEDIT).await.unwrap(),
    ] {
        assert_eq!(snap.elements[8].role, "AXStaticText");
    }
}

#[tokio::test]
async fn a_current_page_hint_uses_exact_loaded_links_only_without_exporting_urls() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    let path = "https://site.test/session";
    for (toolbar, valid) in [(path, true), ("https://site.test/unrelated", false)] {
        browser_page(&fake, path, toolbar);
        {
            let mut replies = fake.replies.lock().unwrap();
            let rows =
                replies.get_mut("get_window_state").unwrap()["structuredContent"]["elements"]
                    .as_array_mut()
                    .unwrap();
            for (parent, url) in [
                (3, path),
                (3, "https://site.test/session?token=secret"),
                (3, "https://site.test/Session"),
                (4, path),
            ] {
                rows.push(json!({"role":"AXLink","parent_index":parent,
                    "element_index":rows.len(),"label":"Current","url":url,"value":"current",
                    "in_web_content":true}));
            }
        }
        let page = driver.page_snapshot("A", TEXTEDIT).await.unwrap();
        assert_eq!(
            page.elements[7].value.as_deref(),
            valid.then_some("current")
        );
        assert!(page.elements[8..].iter().all(|e| e.value.is_none()));
    }
}

/// A page read names the page's own address only: never an embedded document's or a link's,
/// which can hold private queries, whatever language the page is in.
#[tokio::test]
async fn a_page_read_tells_no_embedded_address() {
    let fake = FakeCua::new(&[]);
    let driver = fake.driver();
    let page = "https://site.test/report";
    {
        let mut replies = fake.replies.lock().unwrap();
        let structured = &mut replies.get_mut("get_window_state").unwrap()["structuredContent"];
        structured.as_object_mut().unwrap().remove("window_bounds");
        structured["elements"] = json!([
            {"role":"AXWindow","element_index":0,"frame":{"x":-400,"y":30,"w":1200,"h":800}},
            {"role":"AXWebArea","element_index":1,"parent_index":0,"url":page,"frame":{"x":-400,"y":100,"w":1200,"h":2060}},
            {"role":"AXWebArea","element_index":55,"parent_index":1,"url":"https://site.test/ad?user=7","value":"https://site.test/ad?user=7","frame":{"x":-400,"y":100,"w":1200,"h":730}},
            {"role":"AXButton","element_index":56,"parent_index":55,"description":"Schließen","actions":["AXPress"],"frame":{"x":540,"y":220,"w":50,"h":24}},
            {"role":"AXWebArea","element_index":57,"parent_index":55,"url":"https://thirdparty.test/frame?id=private","frame":{"x":-190,"y":260,"w":780,"h":300}},
            {"role":"AXLink","element_index":58,"parent_index":57,"url":page,"value":"current","in_web_content":true},
            {"role":"AXToolbar","element_index":70,"parent_index":0},
            {"role":"AXTextField","element_index":71,"parent_index":70,"label":"Smart Search Field","value":page}
        ]);
    }
    let snap = driver.page_snapshot("A", TEXTEDIT).await.unwrap();
    assert_eq!(snap.elements[1].value.as_deref(), Some(page));
    for e in &snap.elements[2..] {
        assert!(e.value.is_none(), "{e:?}");
    }
    assert_eq!(snap.elements[3].label, "Schließen");
}

fn collision() -> Value {
    json!({"isError":true,"structuredContent":{"refusal":{"code":"session_owned_by_other_transport"}}})
}

fn recovered_wire(fake: &FakeCua, original: &str) -> String {
    let calls = fake.tool_calls();
    let starts: Vec<_> = calls
        .iter()
        .filter(|(_, tool, _)| tool == "start_session")
        .collect();
    assert_eq!(starts.len(), 2);
    let (first, _, old) = starts[0];
    let (last, _, new) = starts[1];
    assert_ne!(first, last);
    assert_eq!(old["session"], original);
    let wire = new["session"].as_str().unwrap();
    assert!(!wire.is_empty());
    assert_ne!(wire, original);
    for (connection, tool, args) in &calls {
        if connection == last {
            assert_eq!(args["session"], wire, "{tool}");
        } else if connection == first {
            assert_ne!(
                tool, "end_session",
                "never steal or end the previous owner's session"
            );
        }
    }
    wire.to_owned()
}

#[tokio::test(start_paused = true)]
async fn capture_timeout_retires_all_window_captures_and_foreground_access() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    fake.set(
        "get_window_state",
        capture_reply(1312., TEXTEDIT_BOUNDS, "before"),
    );
    d.capture_png("A", TEXTEDIT).await.unwrap();
    d.set_foreground_allowed("A", true).await.unwrap();
    fake.silent
        .lock()
        .unwrap()
        .insert("get_window_state".into());
    let other = WindowRef {
        window_id: TEXTEDIT.window_id + 1,
        ..TEXTEDIT
    };
    assert_eq!(d.capture_png("A", other).await, Err(DriverError::Timeout));
    fake.silent.lock().unwrap().clear();
    fake.set(
        "get_window_state",
        capture_reply(1312., TEXTEDIT_BOUNDS, "after"),
    );
    d.click_point("A", TEXTEDIT, 205., 134.).await.unwrap();
    d.press_keys("A", TEXTEDIT, "return").await.unwrap();
    d.open_app("A", "Calculator").await.unwrap();
    d.end_session("A").await.unwrap();
    let wire = recovered_wire(&fake, "A");
    assert_eq!(fake.count("get_window_state"), 3);
    assert_eq!(fake.last_args("click")["capture_id"], "after");
    for name in ["click", "press_key"] {
        assert_background_no_wait_for(&fake.last_args(name), &wire);
    }
    assert_eq!(fake.last_args("end_session")["session"], wire);
}

#[tokio::test]
async fn a_single_ownership_collision_before_input_can_rebind_then_use_only_fresh_tokens() {
    for conflict in ["start_session", "get_window_state"] {
        let fake = FakeCua::new(&[]);
        let d = fake.driver();
        fake.refuse_once(conflict);
        d.set_foreground_allowed("A", true).await.unwrap();
        let snap = d.page_snapshot("A", TEXTEDIT).await.unwrap();
        let fresh = ElementRef::from_element(TEXTEDIT, &snap.elements[1]);
        let old = text_area();
        // The daemon returns exactly the same raw token on every connection.
        assert_ne!(fresh.token, old.token);
        for reply in [
            d.click("A", &old).await,
            d.scroll("A", &old, 1).await,
            d.type_text("A", &old, "old").await,
            d.set_value("A", &old, "old").await,
        ] {
            assert!(matches!(reply, Err(DriverError::StaleElement(_))));
        }
        for action in ["click", "scroll", "type_text", "set_value"] {
            assert_eq!(fake.count(action), 0);
        }
        d.click("A", &fresh).await.unwrap();
        d.set_foreground_allowed("A", true).await.unwrap();
        d.type_text("A", &fresh, "fresh").await.unwrap();
        d.end_session("A").await.unwrap();
        let wire = recovered_wire(&fake, "A");
        let click = fake.last_args("click");
        assert_eq!(click["element_token"], old.token);
        assert_background_no_wait_for(&click, &wire);
        assert_eq!(fake.last_args("type_text")["delivery_mode"], "foreground");
        assert_eq!(fake.last_args("end_session")["session"], wire);
    }
}

#[tokio::test]
async fn capture_ownership_refusal_retries_only_the_read_before_the_first_click() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    d.snapshot("A", TEXTEDIT).await.unwrap();
    d.set_foreground_allowed("A", true).await.unwrap();
    fake.refuse_once("get_window_state");
    fake.set(
        "get_window_state",
        capture_reply(1312., TEXTEDIT_BOUNDS, "fresh"),
    );
    d.click_point("A", TEXTEDIT, 205., 134.).await.unwrap();
    let wire = recovered_wire(&fake, "A");
    assert_eq!(fake.count("get_window_state"), 3);
    assert_eq!(fake.count("click"), 1);
    let args = fake.last_args("click");
    assert_eq!(args["capture_id"], "fresh");
    assert_background_no_wait_for(&args, &wire);
}

#[tokio::test]
async fn an_action_that_reaches_the_driver_is_never_replayed_on_collision() {
    for action in ["click", "launch_app", "press_key"] {
        let fake = FakeCua::new(&[]);
        let d = fake.driver();
        fake.refuse_once(action);
        d.set_foreground_allowed("A", true).await.unwrap();
        let response = match action {
            "click" => d.click("A", &text_area()).await.map(|_| ()),
            "launch_app" => d.open_app("A", "Calculator").await.map(|_| ()),
            _ => d.press_keys("A", TEXTEDIT, "return").await.map(|_| ()),
        };
        assert_eq!(
            response,
            Err(DriverError::Protocol(
                "session_owned_by_other_transport".into()
            ))
        );
        assert_eq!(fake.count("start_session"), 1);
        assert_eq!(fake.count(action), 1);
        d.snapshot("A", TEXTEDIT).await.unwrap();
        d.press_keys("A", TEXTEDIT, "cmd+z").await.unwrap();
        let wire = recovered_wire(&fake, "A");
        assert_background_no_wait_for(&fake.last_args("hotkey"), &wire);
        assert_eq!(fake.count(action), 1);
    }
}

#[tokio::test]
async fn repeated_or_mixed_collisions_share_one_retry_budget() {
    for conflict in ["start_session", "get_window_state", "both"] {
        let fake = FakeCua::new(&[]);
        let d = fake.driver();
        if conflict == "both" {
            fake.refuse_once("start_session");
            fake.refuse_once("get_window_state");
        } else {
            fake.set(conflict, collision());
        }
        assert_eq!(
            d.snapshot("A", TEXTEDIT).await,
            Err(DriverError::Protocol(
                "session_owned_by_other_transport".into()
            ))
        );
        recovered_wire(&fake, "A");
        assert_eq!(
            fake.count("get_window_state"),
            match conflict {
                "both" => 1,
                "start_session" => 0,
                _ => 2,
            }
        );
        assert_eq!(fake.count("end_session"), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn cancelling_one_transport_does_not_stall_or_revoke_another() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    d.set_foreground_allowed("B", true).await.unwrap();
    d.set_foreground_allowed("A", true).await.unwrap();
    d.press_keys("B", TEXTEDIT, "return").await.unwrap();
    fake.silent
        .lock()
        .unwrap()
        .insert("get_window_state".into());
    let interrupted = tokio::time::timeout(Duration::from_millis(80), d.snapshot("A", TEXTEDIT));
    let other = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        tokio::time::timeout(
            Duration::from_millis(10),
            d.press_keys("B", TEXTEDIT, "return"),
        )
        .await
        .unwrap()
        .unwrap();
    };
    let (cancelled, _) = tokio::join!(interrupted, other);
    assert!(cancelled.is_err());
    assert_eq!(fake.last_args("press_key")["session"], "B");
    assert_eq!(fake.last_args("press_key")["delivery_mode"], "foreground");
    d.press_keys("A", TEXTEDIT, "return").await.unwrap();
    let args = fake.last_args("press_key");
    assert_ne!(args["session"], "A");
    assert_ne!(args["session"], "B");
    assert_eq!(args["delivery_mode"], "background");
    assert_eq!(fake.count("start_session"), 3);
}

#[tokio::test(start_paused = true)]
async fn an_unacknowledged_close_does_not_hold_up_or_close_the_next_transport() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    d.snapshot("A", TEXTEDIT).await.unwrap();
    d.set_foreground_allowed("A", true).await.unwrap();
    fake.silent.lock().unwrap().insert("end_session".into());
    let blocked = tokio::time::timeout(Duration::from_millis(70), d.end_session("A"));
    let replacement = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(fake.count("end_session"), 1);
        tokio::time::timeout(
            Duration::from_millis(20),
            d.press_keys("A", TEXTEDIT, "return"),
        )
        .await
        .unwrap()
        .unwrap();
    };
    let (close, _) = tokio::join!(blocked, replacement);
    assert!(close.is_err());
    d.snapshot("A", TEXTEDIT).await.unwrap();
    let args = fake.last_args("press_key");
    assert_ne!(args["session"], "A");
    assert_eq!(args["delivery_mode"], "background");
    assert_eq!(
        fake.last_args("get_window_state")["session"],
        args["session"]
    );
    assert_eq!(fake.count("start_session"), 2);
}

#[tokio::test(start_paused = true)]
async fn capture_budget_includes_waiting_for_an_occupied_session() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    fake.silent.lock().unwrap().insert("press_key".into());
    let occupied = tokio::time::timeout(
        Duration::from_secs(3),
        d.press_keys("A", TEXTEDIT, "return"),
    );
    let waiting = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let started = tokio::time::Instant::now();
        assert_eq!(
            d.capture_png("A", TEXTEDIT).await,
            Err(DriverError::Timeout)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(fake.count("get_window_state"), 0);
    };
    let (action, _) = tokio::join!(occupied, waiting);
    assert!(action.is_err());
    d.snapshot("A", TEXTEDIT).await.unwrap();
    recovered_wire(&fake, "A");
    assert_eq!(fake.count("press_key"), 1);
}

#[tokio::test]
async fn a_fresh_capture_against_new_geometry_cannot_consume_an_old_point() {
    let fake = FakeCua::new(&[]);
    let d = fake.driver();
    fake.refuse_once("get_window_state");
    fake.set(
        "get_window_state",
        capture_reply(1312., (300., 92., 656., 422.), "moved"),
    );
    assert!(matches!(
        d.click_point("A", TEXTEDIT, 205., 134.).await,
        Err(DriverError::StaleElement(_))
    ));
    recovered_wire(&fake, "A");
    assert_eq!(fake.count("click"), 0);
}

/// cua-driver says which rows, items and tabs are selected: the snapshot keeps it.
#[test]
fn a_selected_row_is_read_as_selected() {
    let mut sc = structured("get_window_state_elements.json");
    sc["elements"][2]["selected"] = json!(true);
    let snap = cua::parse_window_state(&sc).unwrap();
    assert!(snap.elements[2].selected);
    assert!(!snap.elements[3].selected);
}

/// A locked screen is its own error: nothing reaches any app until it is unlocked, so no retry
/// or other way can help. A read that comes back degraded by it says so too, not "no elements".
#[test]
fn a_locked_screen_is_its_own_error() {
    assert_eq!(
        cua::map_error_code("screen_locked"),
        wingsuit_hands::DriverError::ScreenLocked
    );
    let mut sc = structured("get_window_state_elements.json");
    sc["elements"] = json!([]);
    sc["degraded"] = json!(true);
    sc["degraded_reason"] = json!("screen_locked");
    assert_eq!(
        cua::parse_window_state(&sc),
        Err(wingsuit_hands::DriverError::ScreenLocked)
    );
}
