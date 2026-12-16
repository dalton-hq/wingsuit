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
use wingsuit_hands::driver::{Driver, Effect, ElementRef};
use wingsuit_hands::error::DriverError;
use wingsuit_hands::mcp::{McpClient, rpc_result};
use wingsuit_proto::screen::{Rect, WindowRef};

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
    assert_eq!(snap.elements.len(), 15);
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
            false, true, true, true, true, true, true, true, false, false, true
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
    assert_eq!(cua::parse_window_state(&sc).unwrap().elements.len(), 15);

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
            Protocol("tool_invocation_failed".into()),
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
    /// The `initialize` result; tests change `serverInfo.version`.
    init: Arc<Mutex<Value>>,
    log: Log,
    conns: Arc<AtomicUsize>,
    /// Tools the server takes and never answers.
    silent: Arc<Mutex<HashSet<String>>>,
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
            init: Arc::new(Mutex::new(result("initialize.json"))),
            log: Arc::default(),
            conns: Arc::default(),
            silent: Arc::default(),
        }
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
                Some("tools/call") => self
                    .replies
                    .lock()
                    .unwrap()
                    .get(msg["params"]["name"].as_str().unwrap())
                    .cloned()
                    .unwrap_or(json!({"content": [], "structuredContent": {}})),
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

        // The capture is native-size and pixels only; the main display's scale is never asked.
        let capture = fake.last_args("get_window_state");
        assert_eq!(capture["max_image_dimension"], 0, "width {width}");
        assert_eq!(capture["include_accessibility_tree"], false);
        assert_eq!(capture["include_screenshot"], true);
        assert_eq!(fake.count("get_screen_size"), 0);
    }
}

#[tokio::test]
async fn click_point_consumes_the_capture() {
    // A click consumes its capture_id atomically (the click schema), so a
    // capture serves exactly one click and the next click captures again.
    let fake = FakeCua::new(&[]);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1"),
    );
    let d = fake.driver();

    d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();
    assert_eq!(fake.count("get_window_state"), 1);
    fake.set(
        "get_window_state",
        capture_reply(1312.0, TEXTEDIT_BOUNDS, "cap-1b"),
    );
    d.click_point("A", TEXTEDIT, 215.0, 144.0).await.unwrap();
    assert_eq!(
        fake.count("get_window_state"),
        2,
        "the first click used up its capture"
    );
    assert_eq!(fake.last_args("click")["capture_id"], "cap-1b");
    assert_close(&fake.last_args("click")["x"], 40.0);

    // Another session has its own captures.
    d.click_point("B", TEXTEDIT, 205.0, 134.0).await.unwrap();
    assert_eq!(fake.count("get_window_state"), 3);
}

#[tokio::test]
async fn click_point_consumes_a_cached_capture_png() {
    // capture_png caches the capture; the first click uses it, and the second
    // click must not reuse its (now consumed) capture_id.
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
    assert_eq!(snap.elements.len(), 15);
    assert!(snap.t_ns > 0);
    let args = fake.last_args("get_window_state");
    assert_eq!(args["pid"], 58107);
    assert_eq!(args["window_id"], 94013);
    assert_eq!(args["tree_format"], "elements");
    assert_eq!(args["include_screenshot"], false);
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
