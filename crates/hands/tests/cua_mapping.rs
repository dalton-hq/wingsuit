//! cua-driver result mapping, checked against the captured fixtures in
//! `docs/reference/cua-driver-fixtures/`, and the request arguments
//! `CuaMcpDriver` sends, checked against a scripted fake server.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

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
            "--socket",
            "/tmp/w/cua.sock"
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
        ]
    );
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
    replies: Arc<HashMap<String, Value>>,
    log: Log,
    conns: Arc<AtomicUsize>,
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
            replies: Arc::new(replies),
            log: Arc::default(),
            conns: Arc::default(),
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
        let init = result("initialize.json");
        while let Ok(Some(line)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&line).unwrap();
            self.log.lock().unwrap().push((conn, msg.clone()));
            let Some(id) = msg.get("id") else { continue };
            let res = match msg["method"].as_str() {
                Some("initialize") => init.clone(),
                Some("tools/call") => self
                    .replies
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

    // Points are converted from screen points to window-screenshot pixels (2x).
    d.click_point("A", TEXTEDIT, 205.0, 134.0).await.unwrap();
    let point = fake.last_args("click");
    assert_background_no_wait(&point, "click_point");
    assert_eq!(point["x"], 20.0);
    assert_eq!(point["y"], 84.0);
    assert_eq!(point["pid"], 58107);
    assert_eq!(point["window_id"], 94013);

    for (_, tool, args) in fake.tool_calls() {
        assert!(args.get("foreground_fallback").is_none(), "{tool}");
        assert_ne!(args["delivery_mode"], "foreground", "{tool}");
    }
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
    assert_eq!(fake.last_args("check_permissions"), json!({}));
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
