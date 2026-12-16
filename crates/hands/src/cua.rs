//! [`Driver`] on top of cua-driver 0.76.3 over MCP.
//!
//! See `docs/reference/cua-driver-mcp.md`. The rules that shape this file:
//! - The driver runs embedded (`serve --embedded --no-overlay`) so it inherits
//!   Wingsuit.app's permission grants and never prompts on its own.
//! - One MCP connection (`mcp --embedded --socket`) per agent session, because
//!   a connection runs its calls one at a time.
//! - Every action is background (`delivery_mode:"background"`) with
//!   `post_action_wait:"none"`; `foreground_fallback` is never sent.
//! - The driver's `hint`, `escalation` and `instructions` text is never passed
//!   on, and window names it attaches to action results are dropped.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Map, Value, json};
use tokio::process::{Child, Command};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::{Element, MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_proto::secret::names_secret;

use crate::daemon::{self, ProcessTable, SystemProcesses};
use crate::driver::{ActionOutcome, Driver, Effect, ElementRef};
use crate::error::DriverError;
use crate::mcp::McpClient;
use crate::menu::{MenuCache, MenuRead};

/// The cua-driver version Wingsuit is built and tested against.
pub const PINNED_VERSION: &str = "0.76.3";
/// Where the installer puts the binary.
pub const APP_BINARY: &str = "/Applications/CuaDriver.app/Contents/MacOS/cua-driver";
/// Environment for the embedded daemon, its proxies and `stop`. Telemetry and the GitHub
/// update check are both on by default, and local-only mode lets nothing leave the Mac
/// (`cua-driver-mcp.md` §7).
pub const EMBEDDED_ENV: [(&str, &str); 4] = [
    ("CUA_DRIVER_EMBEDDED", "1"),
    ("CUA_DRIVER_HOST_BUNDLE_ID", "dev.wingsuit.app"),
    ("CUA_DRIVER_RS_TELEMETRY_ENABLED", "0"),
    ("CUA_DRIVER_RS_UPDATE_CHECK", "0"),
];
/// The same two switches for `mcp --direct`.
pub const DIRECT_ENV: [(&str, &str); 2] = [
    ("CUA_DRIVER_RS_TELEMETRY_ENABLED", "0"),
    ("CUA_DRIVER_RS_UPDATE_CHECK", "0"),
];
/// `sun_path` is 104 bytes on macOS, including the NUL.
const MAX_SOCKET_PATH: usize = 103;
/// The action argument that picks the delivery route (`cua-driver-mcp.md` §7).
const DELIVERY_MODE: &str = "delivery_mode";
/// The default route: never raises or activates the target.
const BACKGROUND: &str = "background";
/// Fronts the window, acts and restores the previous app; it needs `window_id`. Sent only on a
/// session the user lent the screen to.
const FOREGROUND: &str = "foreground";
const SOCKET_WAIT: Duration = Duration::from_secs(10);
/// After a launch, how long `open_app` waits for the app's window: 6 × 250 ms = 1.5 s. A running
/// app with no window by then is opened all the same (Electron apps often show theirs late, or
/// on another Space).
const OPEN_POLLS: u32 = 6;
const OPEN_POLL_EVERY: Duration = Duration::from_millis(250);
const APPS_REFRESH_MIN: Duration = Duration::from_secs(2);
/// Each AX message of a menu read or press waits at most this long (pinned).
pub const MENU_AX_TIMEOUT: Duration = Duration::from_millis(250);
/// A whole menu read stops after this long and keeps what it has (pinned).
pub const MENU_BUDGET: Duration = Duration::from_millis(600);
/// How long an app's menu read is reused (pinned). Any action on the app drops it.
pub const MENU_TTL: Duration = Duration::from_secs(3);
/// A window capture that has not answered by now never will in time for its step. Shorter than
/// the pilot's own deadline, so it is the driver that drops the stuck connection.
pub const CAPTURE_TIMEOUT: Duration = Duration::from_millis(1800);
/// The codes with which cua-driver skips a capture because macOS has not confirmed that this
/// app may record the screen without its window picker.
pub const CAPTURE_CONSENT_CODES: [&str; 2] = [
    "direct_capture_consent_required",
    "direct_capture_consent_unreadable",
];

pub type ConnectFuture = Pin<Box<dyn Future<Output = Result<McpClient, DriverError>> + Send>>;
type Connector = Arc<dyn Fn() -> ConnectFuture + Send + Sync>;

// ------------------------------------------------------------------ binary and process args

/// `$CUA_DRIVER_BINARY`, then the app bundle, then `~/.local/bin/cua-driver`, then `PATH`.
pub fn find_binary() -> Option<PathBuf> {
    let mut fixed = vec![PathBuf::from(APP_BINARY)];
    if let Some(home) = std::env::var_os("HOME") {
        fixed.push(PathBuf::from(home).join(".local/bin/cua-driver"));
    }
    find_binary_with(
        std::env::var_os("CUA_DRIVER_BINARY").as_deref(),
        &fixed,
        std::env::var_os("PATH").as_deref(),
    )
}

/// [`find_binary`] with its inputs passed in.
pub fn find_binary_with(
    env: Option<&OsStr>,
    fixed: &[PathBuf],
    path: Option<&OsStr>,
) -> Option<PathBuf> {
    env.map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| fixed.iter().find(|p| p.is_file()).cloned())
        .or_else(|| {
            path.and_then(|p| {
                std::env::split_paths(p)
                    .map(|dir| dir.join("cua-driver"))
                    .find(|p| p.is_file())
            })
        })
}

/// `serve --embedded --no-overlay --no-automation-prompts --socket <socket> --pid-file
/// <pid file>`. Without `--no-automation-prompts` some background actions raise a macOS
/// Automation prompt; with it they are refused (`automation_consent_required`).
pub fn daemon_args(socket: &Path) -> Vec<OsString> {
    let mut v: Vec<OsString> = [
        "serve",
        "--embedded",
        "--no-overlay",
        "--no-automation-prompts",
        "--socket",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    v.push(socket.as_os_str().to_owned());
    v.push("--pid-file".into());
    v.push(daemon::pid_file(socket).into_os_string());
    v
}

/// `mcp --embedded --socket <socket>`: one per session.
pub fn proxy_args(socket: &Path) -> Vec<OsString> {
    let mut v: Vec<OsString> = ["mcp", "--embedded", "--socket"]
        .into_iter()
        .map(OsString::from)
        .collect();
    v.push(socket.as_os_str().to_owned());
    v
}

// ------------------------------------------------------------------ result parsing

/// A tool error's code: `refusal.code`, else `code`, else `error.code`.
pub fn error_code(structured: &Value) -> Option<&str> {
    structured
        .pointer("/refusal/code")
        .and_then(Value::as_str)
        .or_else(|| structured.get("code").and_then(Value::as_str))
        .or_else(|| structured.pointer("/error/code").and_then(Value::as_str))
}

/// Maps a cua-driver error code to a [`DriverError`] carrying only the code.
pub fn map_error_code(code: &str) -> DriverError {
    let c = code.to_string();
    match code {
        "stale_element_token" | "stale_revision" => DriverError::StaleElement(c),
        "permissions_pending" | "permission_required" | "automation_consent_required" => {
            DriverError::Permission(c)
        }
        consent if CAPTURE_CONSENT_CODES.contains(&consent) => DriverError::Permission(c),
        "background_unavailable"
        | "popup_menu_would_raise_window"
        | "context_menu_would_raise_window"
        | "select_menu_would_raise_window" => DriverError::BackgroundUnsupported(c),
        "window_id_not_found" | "window_target_not_found" | "menu_path_unavailable" => {
            DriverError::NotFound(c)
        }
        _ => DriverError::Protocol(c),
    }
}

/// Checks one `tools/call` result and returns its `structuredContent` (or the
/// whole result when there is none). `isError`, `status:"refused"` and
/// `effect:"refused"` become a [`DriverError`].
pub fn check_result(result: &Value) -> Result<Value, DriverError> {
    let structured = result.get("structuredContent");
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let refused = structured.is_some_and(|s| {
        s.get("effect").and_then(Value::as_str) == Some("refused")
            || s.get("status").and_then(Value::as_str) == Some("refused")
    });
    if is_error || refused {
        return Err(structured
            .and_then(error_code)
            .map(map_error_code)
            .unwrap_or_else(|| DriverError::Protocol("tool error without a code".into())));
    }
    Ok(structured.cloned().unwrap_or_else(|| result.clone()))
}

/// The action's own sentence. Only the first paragraph of the summary is kept
/// (the text before the first blank line): everything the driver appends about
/// windows, foreground changes or dialogs in other apps comes after a blank
/// line, and its wording changes between releases, so it is dropped by
/// position and not by matching text. Inside that paragraph, lines that name
/// windows (🪟, ⏭, "window(s)") are still dropped.
fn clean_detail(summary: &str) -> String {
    summary
        .lines()
        .map(str::trim)
        .skip_while(|l| l.is_empty())
        .take_while(|l| !l.is_empty())
        .filter(|l| !l.starts_with('🪟') && !l.starts_with('⏭') && !l.contains("window(s)"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `serverInfo.version` must be exactly [`PINNED_VERSION`].
fn check_version(server_info: &Value) -> Result<(), DriverError> {
    let found = server_info
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("");
    if found == PINNED_VERSION {
        return Ok(());
    }
    Err(DriverError::UnsupportedVersion {
        found: found.to_string(),
        expected: PINNED_VERSION.to_string(),
    })
}

/// An ActionResult's `structuredContent` as an [`ActionOutcome`]. Only
/// `effect`, `delivery.mode` and `summary` are read; `hint`, `escalation` and
/// `next_call` are ignored on purpose.
pub fn parse_action(structured: &Value) -> ActionOutcome {
    let effect = structured.get("effect").and_then(Value::as_str);
    ActionOutcome {
        ok: effect != Some("refused"),
        background: structured.pointer("/delivery/mode").and_then(Value::as_str)
            != Some("foreground"),
        effect: match effect {
            Some("confirmed") => Effect::Confirmed,
            Some("unverifiable") => Effect::Unverifiable,
            Some("partial" | "suspected_noop") => Effect::Unconfirmed,
            _ => Effect::Unknown,
        },
        detail: clean_detail(
            structured
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or(""),
        ),
    }
}

/// `window_id` and `pid` may be a number or a digit string.
fn int(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse().ok()
        }
        _ => None,
    }
}

fn ids(v: &Value, pid_key: &str, win_key: &str) -> Result<WindowRef, DriverError> {
    let pid = int(v.get(pid_key)).and_then(|p| i32::try_from(p).ok());
    let window_id = int(v.get(win_key)).and_then(|w| u32::try_from(w).ok());
    match (pid, window_id) {
        (Some(pid), Some(window_id)) => Ok(WindowRef { pid, window_id }),
        _ => Err(DriverError::Protocol(format!(
            "bad {pid_key}/{win_key}: {:?}/{:?}",
            v.get(pid_key),
            v.get(win_key)
        ))),
    }
}

fn f(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// `{x, y, width, height}` (window bounds).
fn bounds(v: Option<&Value>) -> Rect {
    v.map(|b| Rect {
        x: f(b, "x"),
        y: f(b, "y"),
        w: f(b, "width"),
        h: f(b, "height"),
    })
    .unwrap_or_default()
}

/// `{x, y, w, h}` (element frames).
fn frame(v: Option<&Value>) -> Rect {
    v.map(|b| Rect {
        x: f(b, "x"),
        y: f(b, "y"),
        w: f(b, "w"),
        h: f(b, "h"),
    })
    .unwrap_or_default()
}

struct RawWindow {
    info: WindowInfo,
    z: Option<i64>,
}

/// The windows front to back: by `z_index`, highest first (the array order is not z-order,
/// `cua-driver-mcp.md` §3); an unknown `z_index` last, equal ones in array order.
fn raw_windows(windows: &Value) -> Result<Vec<RawWindow>, DriverError> {
    let mut list = raw_windows_unordered(windows)?;
    list.sort_by_key(|w| std::cmp::Reverse(w.z.unwrap_or(i64::MIN)));
    Ok(list)
}

fn raw_windows_unordered(windows: &Value) -> Result<Vec<RawWindow>, DriverError> {
    let Some(list) = windows.as_array() else {
        return Ok(Vec::new());
    };
    list.iter()
        .filter(|w| w.get("kind").and_then(Value::as_str) != Some("window_sharing_indicator"))
        .map(|w| {
            Ok(RawWindow {
                info: WindowInfo {
                    win: ids(w, "pid", "window_id")?,
                    app_name: s(w, "app_name"),
                    bundle_id: String::new(),
                    title: s(w, "title"),
                    frame: bounds(w.get("bounds")),
                    on_screen: w
                        .get("is_on_screen")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    focused: false,
                },
                z: w.get("z_index").and_then(Value::as_i64),
            })
        })
        .collect()
}

/// `list_windows`' `structuredContent` as windows. `bundle_id` is empty and
/// `focused` false: the driver fills them from `list_apps`.
pub fn parse_window_list(structured: &Value) -> Result<Vec<WindowInfo>, DriverError> {
    Ok(
        raw_windows(structured.get("windows").unwrap_or(&Value::Null))?
            .into_iter()
            .map(|w| w.info)
            .collect(),
    )
}

/// The app's main window from a `windows` array: on screen, titled if
/// possible, frontmost by `z_index`. Never by array position.
pub fn pick_main_window(windows: &Value) -> Option<WindowInfo> {
    raw_windows(windows)
        .ok()?
        .into_iter()
        .filter(|w| w.info.on_screen)
        .max_by_key(|w| (!w.info.title.is_empty(), w.z.unwrap_or(i64::MIN)))
        .map(|w| w.info)
}

fn element_value(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// The names given to a window's own buttons, which carry only a subrole (pinned).
pub const WINDOW_BUTTONS: [(&str, &str); 4] = [
    ("AXCloseButton", "close window"),
    ("AXMinimizeButton", "minimize window"),
    ("AXFullScreenButton", "full screen"),
    ("AXZoomButton", "zoom window"),
];

fn element_label(e: &Value) -> String {
    let own = ["label", "title", "description"]
        .iter()
        .filter_map(|k| e.get(*k).and_then(Value::as_str))
        .find(|s| !s.is_empty());
    if let Some(own) = own {
        return own.to_string();
    }
    // A traffic light: named for what it does, so no model sees a nameless button.
    let subrole = e.get("subrole").and_then(Value::as_str).unwrap_or("");
    WINDOW_BUTTONS
        .iter()
        .find(|(s, _)| *s == subrole)
        .map_or("", |(_, name)| name)
        .to_string()
}

/// A password field: the driver's declared `is_password`, or the undeclared subrole
/// `AXSecureTextField` (macOS reports such a field with the role `AXTextField`).
fn is_password(e: &Value) -> bool {
    e.get("is_password").and_then(Value::as_bool) == Some(true)
        || e.get("subrole").and_then(Value::as_str) == Some("AXSecureTextField")
}

/// Rows that take typed text.
const TEXT_ROLES: [&str; 3] = ["AXTextField", "AXTextArea", "AXComboBox"];
/// Every name a row may carry: the label, title, description, placeholder, help and
/// identifier.
const NAME_KEYS: [&str; 8] = [
    "label",
    "title",
    "description",
    "placeholder",
    "placeholder_value",
    "help",
    "automation_id",
    "identifier",
];

/// A name as words: an identifier's `-`, `_`, `.` and camelCase split ("card-cvv", "otpInput").
fn spaced(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut lower = false;
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            out.push(' ');
        } else {
            if lower && c.is_uppercase() {
                out.push(' ');
            }
            out.push(c);
        }
        lower = c.is_lowercase();
    }
    out
}

/// A text row any of whose names names a secret (`wingsuit_proto::secret`): a plain CVC, PIN or
/// one-time-code box. It is treated as a password field, so its value never leaves it.
fn named_secret(e: &Value) -> bool {
    let role = e.get("role").and_then(Value::as_str).unwrap_or("");
    TEXT_ROLES.contains(&role)
        && NAME_KEYS
            .iter()
            .filter_map(|k| e.get(*k).and_then(Value::as_str))
            .any(|name| names_secret(&spaced(name)))
}

/// `get_window_state`'s `structuredContent` (elements format) as a snapshot.
/// `idx` is the document order. Observations (rows without a token) are not
/// elements and are left out. Unknown fields are ignored.
pub fn parse_window_state(structured: &Value) -> Result<WindowSnapshot, DriverError> {
    let win = ids(structured, "pid", "window_id")?;
    let empty = Vec::new();
    let raw = structured
        .get("elements")
        .and_then(Value::as_array)
        .unwrap_or(&empty);

    // element_index -> (role, parent_index), to build role paths.
    let tree: HashMap<i64, (&str, Option<i64>)> = raw
        .iter()
        .filter_map(|e| {
            Some((
                e.get("element_index")?.as_i64()?,
                (
                    e.get("role").and_then(Value::as_str).unwrap_or(""),
                    e.get("parent_index").and_then(Value::as_i64),
                ),
            ))
        })
        .collect();
    let path_of = |e: &Value| {
        let mut roles = vec![e.get("role").and_then(Value::as_str).unwrap_or("")];
        let mut parent = e.get("parent_index").and_then(Value::as_i64);
        while let Some(p) = parent {
            // Guard against cycles in a malformed tree.
            let Some((role, next)) = tree.get(&p).filter(|_| roles.len() < 64) else {
                break;
            };
            roles.push(role);
            parent = *next;
        }
        roles.reverse();
        roles.join("/")
    };

    let elements = raw
        .iter()
        .enumerate()
        .map(|(i, e)| Element {
            idx: i as u32,
            token: s(e, "element_token"),
            role: s(e, "role"),
            label: element_label(e),
            value: element_value(e.get("value")),
            frame: frame(e.get("frame")),
            enabled: e.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            focused: e.get("focused").and_then(Value::as_bool).unwrap_or(false),
            path: path_of(e),
            secure: is_password(e) || named_secret(e),
        })
        .collect();

    // Elements-only reads carry no `window_bounds`; the AXWindow row has them.
    let window_frame = match structured.get("window_bounds") {
        Some(b) => bounds(Some(b)),
        None => raw
            .iter()
            .find(|e| e.get("role").and_then(Value::as_str) == Some("AXWindow"))
            .map(|e| frame(e.get("frame")))
            .unwrap_or_default(),
    };

    Ok(WindowSnapshot {
        info: WindowInfo {
            win,
            app_name: s(structured, "app_name"),
            bundle_id: String::new(),
            title: s(structured, "window_title"),
            frame: window_frame,
            on_screen: true,
            focused: false,
        },
        elements,
        t_ns: now_ns(),
    })
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The first inline image of a `tools/call` result, decoded.
pub fn image_from_result(result: &Value) -> Result<Vec<u8>, DriverError> {
    let data = result
        .get("content")
        .and_then(Value::as_array)
        .and_then(|blocks| {
            blocks
                .iter()
                .find(|b| b.get("type").and_then(Value::as_str) == Some("image"))
        })
        .and_then(|b| b.get("data"))
        .and_then(Value::as_str)
        .ok_or_else(|| DriverError::Protocol("no image in capture result".into()))?;
    base64_decode(data).ok_or_else(|| DriverError::Protocol("bad base64 image".into()))
}

/// A consent code anywhere in a capture's structured result: the driver can answer without an
/// image and without calling it an error.
fn consent_code(value: &Value) -> Option<&str> {
    match value {
        Value::String(s) => CAPTURE_CONSENT_CODES.contains(&s.as_str()).then_some(s),
        Value::Array(a) => a.iter().find_map(consent_code),
        Value::Object(m) => m.values().find_map(consent_code),
        _ => None,
    }
}

/// `"cmd+z"` -> `hotkey {keys:["cmd","z"]}`; `"return"` -> `press_key {key:"return"}`.
/// Chords go through `hotkey`, which resolves menu key-equivalents correctly
/// in the background; `press_key` with modifiers does not.
pub fn key_call(keys: &str) -> Result<(&'static str, Value), DriverError> {
    let parts: Vec<String> = keys
        .split('+')
        .map(|k| k.trim().to_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    match parts.len() {
        0 => Err(DriverError::Protocol(format!("no keys in {keys:?}"))),
        1 => Ok(("press_key", json!({"key": parts[0]}))),
        _ => Ok(("hotkey", json!({"keys": parts}))),
    }
}

fn looks_like_bundle_id(app: &str) -> bool {
    let parts: Vec<&str> = app.split('.').collect();
    parts.len() >= 2
        && !app.ends_with(".app")
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

// ------------------------------------------------------------------ the driver

/// The most recent capture of one window in one session: the image the
/// driver maps `click` pixels against.
#[derive(Clone)]
struct Capture {
    id: String,
    /// The window's bounds (screen points) when it was captured.
    bounds: Rect,
    /// Pixels per point: `screenshot_width / bounds.w`. It is per capture, because it
    /// depends on the window's display and on `max_image_dimension`.
    scale: f64,
}

/// A `get_window_state` result's capture: its id, bounds and pixel ratio.
/// `None` when the result carries no screenshot.
fn parse_capture(structured: &Value) -> Option<Capture> {
    let id = structured
        .get("capture_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    let width = structured
        .get("screenshot_width")
        .and_then(Value::as_f64)
        .filter(|w| *w > 0.0)?;
    let bounds = bounds(Some(structured.get("window_bounds")?));
    (bounds.w > 0.0).then(|| Capture {
        id: id.to_string(),
        bounds,
        scale: width / bounds.w,
    })
}

struct Daemon {
    child: Child,
    binary: PathBuf,
    socket: PathBuf,
}

#[derive(Clone)]
struct AppEntry {
    bundle_id: String,
    active: bool,
}

#[derive(Default)]
struct Apps {
    by_pid: HashMap<i32, AppEntry>,
    refreshed: Option<Instant>,
}

/// cua-driver over MCP. One connection per session plus one for
/// session-less calls (window and app lists, permissions, health).
pub struct CuaMcpDriver {
    connector: Connector,
    daemon: Option<Daemon>,
    control: tokio::sync::Mutex<Option<Arc<McpClient>>>,
    sessions: tokio::sync::Mutex<HashMap<String, Arc<McpClient>>>,
    apps: Mutex<Apps>,
    captures: Mutex<HashMap<(String, WindowRef), Capture>>,
    /// Sessions the user lent the screen to (`set_foreground_allowed`).
    foreground: Mutex<HashSet<String>>,
    /// Each app's last menu read (`menu_commands`).
    menus: Mutex<MenuCache>,
}

impl CuaMcpDriver {
    /// Spawn the embedded daemon on `socket` and connect proxies to it.
    pub async fn start(binary: PathBuf, socket: PathBuf) -> Result<Self, DriverError> {
        Self::start_with(binary, socket, &SystemProcesses).await
    }

    /// [`CuaMcpDriver::start`], looking for a stale daemon in `procs` (tests pass a fake).
    pub async fn start_with(
        binary: PathBuf,
        socket: PathBuf,
        procs: &dyn ProcessTable,
    ) -> Result<Self, DriverError> {
        let socket_len = socket
            .to_str()
            .ok_or_else(|| DriverError::Io("socket path is not UTF-8".into()))?
            .len();
        if socket_len > MAX_SOCKET_PATH {
            return Err(DriverError::Io(format!(
                "socket path is {socket_len} bytes; the limit is {MAX_SOCKET_PATH}"
            )));
        }
        if let Some(dir) = socket.parent() {
            std::fs::create_dir_all(dir).map_err(|e| DriverError::Io(e.to_string()))?;
        }
        // A daemon or a socket file left by a core that did not shut down cleanly.
        daemon::stop_stale(procs, &binary, &socket).await;
        if socket.exists() {
            std::fs::remove_file(&socket).map_err(|e| DriverError::Io(e.to_string()))?;
        }
        let mut child = Command::new(&binary)
            .args(daemon_args(&socket))
            .envs(EMBEDDED_ENV)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| DriverError::Io(format!("spawn {}: {e}", binary.display())))?;

        let deadline = Instant::now() + SOCKET_WAIT;
        while !socket.exists() {
            if let Some(status) = child
                .try_wait()
                .map_err(|e| DriverError::Io(e.to_string()))?
            {
                return Err(DriverError::Io(format!(
                    "cua-driver daemon exited: {status}"
                )));
            }
            if Instant::now() >= deadline {
                let _ = child.start_kill();
                return Err(DriverError::Timeout);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // cua-driver writes its own pid file; if it did not, the next start still needs one.
        let pid_file = daemon::pid_file(&socket);
        if !pid_file.exists()
            && let Some(pid) = child.id()
        {
            let _ = std::fs::write(&pid_file, pid.to_string());
        }

        let proxy_binary = binary.clone();
        let proxy_socket = socket.clone();
        let mut driver = Self::with_connector(move || {
            let binary = proxy_binary.clone();
            let args = proxy_args(&proxy_socket);
            Box::pin(async move { McpClient::spawn(&binary, args, &EMBEDDED_ENV).await })
        });
        driver.daemon = Some(Daemon {
            child,
            binary,
            socket,
        });
        Ok(driver)
    }

    /// One `mcp --direct` process per connection: no daemon, no overlay. For
    /// live tests and headless runs.
    pub fn direct(binary: PathBuf) -> Self {
        Self::with_connector(move || {
            let binary = binary.clone();
            Box::pin(
                async move { McpClient::spawn(&binary, &["mcp", "--direct"], &DIRECT_ENV).await },
            )
        })
    }

    /// Use `connector` to open every MCP connection (tests pass in-memory ones).
    pub fn with_connector(connector: impl Fn() -> ConnectFuture + Send + Sync + 'static) -> Self {
        Self {
            connector: Arc::new(connector),
            daemon: None,
            control: tokio::sync::Mutex::new(None),
            sessions: tokio::sync::Mutex::new(HashMap::new()),
            apps: Mutex::new(Apps::default()),
            captures: Mutex::new(HashMap::new()),
            foreground: Mutex::new(HashSet::new()),
            menus: Mutex::new(MenuCache::new(MENU_TTL)),
        }
    }

    /// `check_permissions {prompt: false}`: read-only. Without it the tool raises the dialogs
    /// for missing grants (embedded mode ignores it, and never raises any).
    pub async fn permissions(&self) -> Result<Value, DriverError> {
        self.call(None, "check_permissions", json!({"prompt": false}))
            .await
    }

    /// `health_report {}`.
    pub async fn health(&self) -> Result<Value, DriverError> {
        self.call(None, "health_report", json!({})).await
    }

    /// Close every connection and stop the embedded daemon, if any.
    pub async fn shutdown(mut self) {
        self.sessions.get_mut().clear();
        *self.control.get_mut() = None;
        let Some(mut daemon) = self.daemon.take() else {
            return;
        };
        SystemProcesses.stop(&daemon.binary, &daemon.socket).await;
        if tokio::time::timeout(Duration::from_secs(3), daemon.child.wait())
            .await
            .is_err()
        {
            let _ = daemon.child.start_kill();
        }
        let _ = std::fs::remove_file(daemon::pid_file(&daemon.socket));
        let _ = std::fs::remove_file(&daemon.socket);
    }

    /// Opens a connection and refuses it unless the server is cua-driver
    /// [`PINNED_VERSION`]: other releases can change closed schemas and
    /// coordinate rules. Nothing is sent over a refused connection.
    async fn connect(&self) -> Result<McpClient, DriverError> {
        let client = (self.connector)().await?;
        check_version(client.server_info())?;
        Ok(client)
    }

    async fn control(&self) -> Result<Arc<McpClient>, DriverError> {
        let mut slot = self.control.lock().await;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        let c = Arc::new(self.connect().await?);
        *slot = Some(c.clone());
        Ok(c)
    }

    /// The session's own connection, opened with `start_session` on first use.
    async fn session(&self, label: &str) -> Result<Arc<McpClient>, DriverError> {
        let mut map = self.sessions.lock().await;
        if let Some(c) = map.get(label) {
            return Ok(c.clone());
        }
        let c = Arc::new(self.connect().await?);
        check_result(
            &c.call_tool("start_session", json!({"session": label}))
                .await?,
        )?;
        map.insert(label.to_string(), c.clone());
        Ok(c)
    }

    /// Drops a connection that failed with an I/O error so the next call reopens it.
    async fn forget(&self, session: Option<&str>, client: &Arc<McpClient>) {
        match session {
            Some(label) => {
                // Captures belong to the dropped connection; their ids are gone too.
                self.captures
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|(s, _), _| s != label);
                let mut map = self.sessions.lock().await;
                if map.get(label).is_some_and(|c| Arc::ptr_eq(c, client)) {
                    map.remove(label);
                }
            }
            None => {
                let mut slot = self.control.lock().await;
                if slot.as_ref().is_some_and(|c| Arc::ptr_eq(c, client)) {
                    *slot = None;
                }
            }
        }
    }

    /// Closes the session's connection, which runs one call at a time: a call stuck on it would
    /// hold up every later one. The next call opens a fresh connection.
    async fn drop_session(&self, label: &str) {
        self.captures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(s, _), _| s != label);
        self.sessions.lock().await.remove(label);
    }

    /// The raw `tools/call` result on the session's (or the control) connection.
    async fn raw(
        &self,
        session: Option<&str>,
        tool: &str,
        args: Value,
    ) -> Result<Value, DriverError> {
        let client = match session {
            Some(label) => self.session(label).await?,
            None => self.control().await?,
        };
        let result = client.call_tool(tool, args).await;
        if matches!(result, Err(DriverError::Io(_))) {
            self.forget(session, &client).await;
        }
        result
    }

    async fn call(
        &self,
        session: Option<&str>,
        tool: &str,
        args: Value,
    ) -> Result<Value, DriverError> {
        check_result(&self.raw(session, tool, args).await?)
    }

    /// An action on the session's connection: background, unless the user lent this session
    /// the screen (`set_foreground_allowed`); never waits for new windows. `set_value` takes no
    /// `delivery_mode` (closed schema). The foreground needs the window (`win`), so its pid
    /// and window id go along.
    async fn act(
        &self,
        session: &str,
        win: WindowRef,
        tool: &str,
        args: Value,
    ) -> Result<ActionOutcome, DriverError> {
        let mut args: Map<String, Value> = match args {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        if tool != "set_value" {
            let lent = self
                .foreground
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(session);
            let mode = if lent { FOREGROUND } else { BACKGROUND };
            args.insert(DELIVERY_MODE.into(), json!(mode));
            if lent {
                args.entry("pid").or_insert(json!(win.pid));
                args.entry("window_id").or_insert(json!(win.window_id));
            }
        }
        args.insert("post_action_wait".into(), json!("none"));
        args.insert("session".into(), json!(session));
        // Whatever this does may change what the app's menus say.
        self.forget_menus(win.pid);
        let structured = self.call(Some(session), tool, Value::Object(args)).await?;
        Ok(parse_action(&structured))
    }

    fn forget_menus(&self, pid: i32) {
        self.menus
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget(pid);
    }

    /// App `pid`'s menu bar: the cached read, or a fresh one (on a blocking thread). Only a
    /// complete read is cached.
    async fn menu_read(&self, pid: i32) -> Result<MenuRead, DriverError> {
        if let Some(read) = self
            .menus
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(pid, Instant::now())
        {
            return Ok(read);
        }
        let read = read_menus_blocking(pid).await?;
        // A read cut short by the budget (the app was busy) is used once, not kept: the next
        // step reads again.
        if read.complete {
            self.menus.lock().unwrap_or_else(|e| e.into_inner()).put(
                pid,
                read.clone(),
                Instant::now(),
            );
        }
        Ok(read)
    }

    /// `list_apps` on the control connection; refreshes the pid cache.
    async fn refresh_apps(&self) -> Result<Vec<Value>, DriverError> {
        let structured = self.call(None, "list_apps", json!({})).await?;
        let apps = structured
            .get("apps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut cache = self.apps.lock().unwrap_or_else(|e| e.into_inner());
        cache.by_pid.clear();
        for app in &apps {
            let pid = app.get("pid").and_then(Value::as_i64).unwrap_or(0);
            if let Ok(pid) = i32::try_from(pid)
                && pid > 0
            {
                cache.by_pid.insert(
                    pid,
                    AppEntry {
                        bundle_id: s(app, "bundle_id"),
                        active: app.get("active").and_then(Value::as_bool).unwrap_or(false),
                    },
                );
            }
        }
        cache.refreshed = Some(Instant::now());
        Ok(apps)
    }

    fn cached_app(&self, pid: i32) -> (Option<AppEntry>, bool) {
        let cache = self.apps.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = cache
            .refreshed
            .is_some_and(|t| t.elapsed() < APPS_REFRESH_MIN);
        (cache.by_pid.get(&pid).cloned(), fresh)
    }

    /// Fills `bundle_id` and `focused` (app active) from the app cache,
    /// refreshing it once when the pid is unknown.
    async fn fill_app(&self, info: &mut WindowInfo) {
        let (mut entry, fresh) = self.cached_app(info.win.pid);
        if entry.is_none() && !fresh && self.refresh_apps().await.is_ok() {
            entry = self.cached_app(info.win.pid).0;
        }
        if let Some(app) = entry {
            info.bundle_id = app.bundle_id;
            info.focused = app.active;
        }
    }

    /// A native-size, pixels-only capture of the window (`max_image_dimension: 0`,
    /// so the image the vision model sees and the space `click` pixels are
    /// measured in agree; tokens from the last tree read stay valid). Remembers
    /// the capture for [`Self::click_point`], or forgets the old one when the
    /// result carries no usable capture.
    async fn take_capture(
        &self,
        session: &str,
        win: WindowRef,
    ) -> Result<(Value, Option<Capture>), DriverError> {
        let call = self.raw(
            Some(session),
            "get_window_state",
            json!({
                "pid": win.pid,
                "window_id": win.window_id,
                "include_accessibility_tree": false,
                "include_screenshot": true,
                "screenshot_format": "png",
                "max_image_dimension": 0,
                "session": session,
            }),
        );
        let result = match tokio::time::timeout(CAPTURE_TIMEOUT, call).await {
            Ok(result) => result?,
            Err(_) => {
                self.drop_session(session).await;
                return Err(DriverError::Timeout);
            }
        };
        let structured = check_result(&result)?;
        let capture = parse_capture(&structured);
        let mut captures = self.captures.lock().unwrap_or_else(|e| e.into_inner());
        match &capture {
            Some(c) => captures.insert((session.to_string(), win), c.clone()),
            None => captures.remove(&(session.to_string(), win)),
        };
        Ok((result, capture))
    }

    async fn window_on(&self, session: &str, win: WindowRef) -> Result<WindowInfo, DriverError> {
        let structured = self
            .call(
                Some(session),
                "list_windows",
                json!({"pid": win.pid, "session": session}),
            )
            .await?;
        parse_window_list(&structured)?
            .into_iter()
            .find(|w| w.win == win)
            .ok_or_else(|| DriverError::NotFound(format!("window {}:{}", win.pid, win.window_id)))
    }
}

#[async_trait]
impl Driver for CuaMcpDriver {
    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        let structured = self.call(None, "list_windows", json!({})).await?;
        let mut windows = raw_windows(structured.get("windows").unwrap_or(&Value::Null))?;
        self.refresh_apps().await?;
        // The frontmost on-screen window of each pid, by z_index.
        let mut front: HashMap<i32, (i64, u32)> = HashMap::new();
        for w in windows.iter().filter(|w| w.info.on_screen) {
            let z = w.z.unwrap_or(i64::MIN);
            let e = front
                .entry(w.info.win.pid)
                .or_insert((z, w.info.win.window_id));
            if z > e.0 {
                *e = (z, w.info.win.window_id);
            }
        }
        let cache = self.apps.lock().unwrap_or_else(|e| e.into_inner());
        for w in &mut windows {
            if let Some(app) = cache.by_pid.get(&w.info.win.pid) {
                w.info.bundle_id = app.bundle_id.clone();
                w.info.focused = app.active
                    && front.get(&w.info.win.pid).map(|f| f.1) == Some(w.info.win.window_id);
            }
        }
        Ok(windows.into_iter().map(|w| w.info).collect())
    }

    async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
        let mut names: Vec<String> = Vec::new();
        for app in self.refresh_apps().await? {
            let name = s(&app, "name");
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
        Ok(names)
    }

    async fn snapshot(&self, session: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
        let structured = self
            .call(
                Some(session),
                "get_window_state",
                json!({
                    "pid": win.pid,
                    "window_id": win.window_id,
                    "tree_format": "elements",
                    "include_screenshot": false,
                    "session": session,
                }),
            )
            .await?;
        let mut snap = parse_window_state(&structured)?;
        self.fill_app(&mut snap.info).await;
        Ok(snap)
    }

    async fn click(
        &self,
        session: &str,
        target: &ElementRef,
    ) -> Result<ActionOutcome, DriverError> {
        self.act(
            session,
            target.win,
            "click",
            json!({"element_token": target.token}),
        )
        .await
    }

    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError> {
        // cua-driver takes pixels of a window capture: origin at the window's
        // top-left, in that capture's own scale. The scale is per capture
        // (the window's display, the image size), never the main display's.
        // Use this window's last capture if its bounds are unchanged; otherwise
        // take a fresh one, and name it in the click so the driver maps the
        // point against the same image. A click consumes its capture_id
        // atomically (click schema), so the capture is taken out of the cache:
        // it serves exactly one click.
        let window = self.window_on(session, win).await?;
        let known = self
            .captures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(session.to_string(), win))
            .filter(|c| c.bounds == window.frame);
        let capture = match known {
            Some(c) => c,
            None => {
                let fresh = self.take_capture(session, win).await?.1;
                // take_capture caches it; this click consumes it.
                self.captures
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&(session.to_string(), win));
                fresh.ok_or_else(|| {
                    DriverError::Protocol(
                        "capture without capture_id, screenshot_width or window_bounds".into(),
                    )
                })?
            }
        };
        self.act(
            session,
            win,
            "click",
            json!({
                "pid": win.pid,
                "window_id": win.window_id,
                "x": (x - capture.bounds.x) * capture.scale,
                "y": (y - capture.bounds.y) * capture.scale,
                "capture_id": capture.id,
            }),
        )
        .await
    }

    async fn type_text(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.act(
            session,
            target.win,
            "type_text",
            json!({"element_token": target.token, "text": text}),
        )
        .await
    }

    async fn press_keys(
        &self,
        session: &str,
        win: WindowRef,
        keys: &str,
    ) -> Result<ActionOutcome, DriverError> {
        let (tool, mut args) = key_call(keys)?;
        args["pid"] = json!(win.pid);
        args["window_id"] = json!(win.window_id);
        self.act(session, win, tool, args).await
    }

    async fn scroll(
        &self,
        session: &str,
        target: &ElementRef,
        dy: i32,
    ) -> Result<ActionOutcome, DriverError> {
        if dy == 0 {
            return Ok(ActionOutcome {
                ok: true,
                background: true,
                effect: Effect::Unknown,
                detail: "nothing to scroll".into(),
            });
        }
        let direction = if dy < 0 { "down" } else { "up" };
        self.act(
            session,
            target.win,
            "scroll",
            json!({
                "element_token": target.token,
                "direction": direction,
                "amount": dy.unsigned_abs(),
                "by": "line",
            }),
        )
        .await
    }

    async fn set_value(
        &self,
        session: &str,
        target: &ElementRef,
        value: &str,
    ) -> Result<ActionOutcome, DriverError> {
        self.act(
            session,
            target.win,
            "set_value",
            json!({"element_token": target.token, "value": value}),
        )
        .await
    }

    async fn open_app(&self, session: &str, app: &str) -> Result<WindowInfo, DriverError> {
        let key = if looks_like_bundle_id(app) {
            "bundle_id"
        } else {
            "name"
        };
        let launched = self
            .call(
                Some(session),
                "launch_app",
                json!({key: app, "session": session}),
            )
            .await?;
        let bundle_id = s(&launched, "bundle_id");
        let with_bundle = |mut w: WindowInfo| {
            w.bundle_id = bundle_id.clone();
            w
        };
        if let Some(w) = launched.get("windows").and_then(pick_main_window) {
            return Ok(with_bundle(w));
        }
        // Launched, but no window yet: poll this pid's windows.
        let pid = int(launched.get("pid"))
            .ok_or_else(|| DriverError::Protocol("launch_app without pid".into()))?;
        for _ in 0..OPEN_POLLS {
            tokio::time::sleep(OPEN_POLL_EVERY).await;
            let listed = self
                .call(
                    Some(session),
                    "list_windows",
                    json!({"pid": pid, "session": session}),
                )
                .await?;
            if let Some(w) = listed.get("windows").and_then(pick_main_window) {
                return Ok(with_bundle(w));
            }
        }
        // Still no window. The app is opened if it runs (its window may come late, or on
        // another Space): it comes back with no window (`window_id` 0, off screen). Only an app
        // that never started fails. Nothing here raises or activates it.
        let name = match s(&launched, "name") {
            n if n.is_empty() => app.to_string(),
            n => n,
        };
        let running = match self.refresh_apps().await {
            Ok(apps) => apps.iter().find_map(|a| {
                let up = a.get("running").and_then(Value::as_bool).unwrap_or(false);
                let a_pid = int(a.get("pid")).unwrap_or(0);
                let same = a_pid == pid
                    || (!bundle_id.is_empty() && s(a, "bundle_id") == bundle_id)
                    || s(a, "name").eq_ignore_ascii_case(&name);
                (up && same && a_pid > 0).then_some(a_pid)
            }),
            // The app list cannot be read: launch_app's own word decides.
            Err(_) => launched
                .get("launch_state")
                .and_then(|l| l.get("process_running"))
                .and_then(Value::as_bool)
                .unwrap_or(true)
                .then_some(pid),
        };
        let Some(pid) = running.and_then(|p| i32::try_from(p).ok()) else {
            return Err(DriverError::NotFound(format!("{name} didn't start")));
        };
        Ok(WindowInfo {
            win: WindowRef { pid, window_id: 0 },
            app_name: name,
            bundle_id,
            title: String::new(),
            frame: Rect::default(),
            on_screen: false,
            focused: false,
        })
    }

    async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError> {
        let (result, _) = self.take_capture(session, win).await?;
        image_from_result(&result).map_err(|e| {
            match result.get("structuredContent").and_then(consent_code) {
                Some(code) => DriverError::Permission(code.to_string()),
                None => e,
            }
        })
    }

    async fn end_session(&self, session: &str) -> Result<(), DriverError> {
        self.captures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(s, _), _| s != session);
        self.foreground
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session);
        let Some(client) = self.sessions.lock().await.remove(session) else {
            return Ok(());
        };
        let result = client
            .call_tool("end_session", json!({"session": session}))
            .await?;
        check_result(&result).map(|_| ())
    }

    /// Local: the session's later actions carry `delivery_mode:"foreground"` while allowed.
    /// Nothing is sent to cua-driver, and `foreground_fallback` is never used.
    async fn menu_commands(&self, win: WindowRef) -> Result<Vec<MenuCommand>, DriverError> {
        Ok(self.menu_read(win.pid).await?.commands)
    }

    async fn press_menu(
        &self,
        session: &str,
        win: WindowRef,
        path: &[String],
    ) -> Result<ActionOutcome, DriverError> {
        let _ = session;
        self.forget_menus(win.pid);
        let out = press_menu_blocking(win.pid, path.to_vec()).await;
        self.forget_menus(win.pid);
        out
    }

    async fn menu_title_frame(&self, win: WindowRef, title: &str) -> Option<Rect> {
        let read = self.menu_read(win.pid).await.ok()?;
        read.titles
            .into_iter()
            .find(|(t, _)| t == title)
            .map(|(_, frame)| frame)
    }

    async fn set_foreground_allowed(
        &self,
        session: &str,
        allowed: bool,
    ) -> Result<(), DriverError> {
        let mut lent = self.foreground.lock().unwrap_or_else(|e| e.into_inner());
        if allowed {
            lent.insert(session.to_string());
        } else {
            lent.remove(session);
        }
        Ok(())
    }
}

impl Drop for CuaMcpDriver {
    fn drop(&mut self) {
        // The daemon child is killed on drop; remove its pid file and socket so the next
        // start does not mistake it for a live daemon.
        if let Some(d) = &self.daemon {
            let _ = std::fs::remove_file(daemon::pid_file(&d.socket));
            let _ = std::fs::remove_file(&d.socket);
        }
    }
}

#[cfg(target_os = "macos")]
async fn read_menus_blocking(pid: i32) -> Result<MenuRead, DriverError> {
    tokio::task::spawn_blocking(move || crate::ax::read_menus(pid, MENU_AX_TIMEOUT, MENU_BUDGET))
        .await
        .map_err(|e| DriverError::Io(e.to_string()))?
}

#[cfg(target_os = "macos")]
async fn press_menu_blocking(pid: i32, path: Vec<String>) -> Result<ActionOutcome, DriverError> {
    tokio::task::spawn_blocking(move || crate::ax::press_menu(pid, &path, MENU_AX_TIMEOUT))
        .await
        .map_err(|e| DriverError::Io(e.to_string()))?
}

#[cfg(not(target_os = "macos"))]
async fn read_menus_blocking(_pid: i32) -> Result<MenuRead, DriverError> {
    Ok(MenuRead::default())
}

#[cfg(not(target_os = "macos"))]
async fn press_menu_blocking(_pid: i32, _path: Vec<String>) -> Result<ActionOutcome, DriverError> {
    Err(DriverError::BackgroundUnsupported("menus".into()))
}
