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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::process::{Child, Command};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::screen::{Element, MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_proto::secret::names_secret;

mod tables;

use crate::daemon::{self, ProcessTable, SystemProcesses};
use crate::driver::{ActionOutcome, Driver, Effect, ElementRef, Press};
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

/// Explicit override, Wingsuit's helper, the standalone driver, then PATH.
pub fn find_binary() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    find_binary_with(
        std::env::var_os("CUA_DRIVER_BINARY").as_deref(),
        &install_locations(exe.as_deref(), home.as_deref()),
        std::env::var_os("PATH").as_deref(),
    )
}

/// Prefer the bundled driver with the timestamp fix over standalone installations.
fn install_locations(exe: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut locations = Vec::new();
    // macOS may report the CLI symlink instead of the app it points into.
    if let Some(exe) = exe.and_then(|p| p.canonicalize().ok())
        && let Some(macos) = exe.parent()
        && macos.ends_with("Contents/MacOS")
        && let Some(contents) = macos.parent()
    {
        locations.push(contents.join("Helpers/wingsuit-cua-driver"));
    }
    locations.push(PathBuf::from(APP_BINARY));
    if let Some(home) = home {
        locations.push(home.join(".local/bin/cua-driver"));
    }
    locations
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
        "screen_locked" => DriverError::ScreenLocked,
        _ => DriverError::Protocol(c),
    }
}

/// Checks one `tools/call` result and returns its `structuredContent` (or the
/// whole result when there is none). `isError`, `status:"refused"` and
/// `effect:"refused"` become a [`DriverError`].
pub fn check_result(result: &Value) -> Result<Value, DriverError> {
    check_refusal(result)?;
    Ok(result.get("structuredContent").unwrap_or(result).clone())
}

fn check_refusal(result: &Value) -> Result<(), DriverError> {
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
        let code = structured.and_then(error_code);
        // A value the control does not offer: the options it does, and nothing else the driver
        // said, so the next try can name a real one.
        if matches!(code, None | Some(GENERIC_FAILURE | OPTION_NOT_FOUND))
            && let Some(choices) = offered_choices(result)
        {
            return Err(DriverError::NotFound(format!(
                "no such option; the choices are: {choices}"
            )));
        }
        // A generic failure keeps the driver's own first sentence: the code alone says nothing.
        if code == Some(GENERIC_FAILURE)
            && let Some(text) = result
                .pointer("/content/0/text")
                .and_then(Value::as_str)
                .and_then(|t| t.lines().map(str::trim).find(|l| !l.is_empty()))
        {
            // "set_value failed: automation_consent_required: …": the reason has a code of its
            // own, and the caller can tell it from a call that broke.
            let named = text.split(": ").map(map_error_code);
            if let Some(reason) = named
                .into_iter()
                .find(|e| !matches!(e, DriverError::Protocol(_)))
            {
                return Err(reason);
            }
            let text: String = text.chars().take(300).collect();
            return Err(DriverError::Protocol(format!("{GENERIC_FAILURE}: {text}")));
        }
        return Err(code
            .map(map_error_code)
            .unwrap_or_else(|| DriverError::Protocol("tool error without a code".into())));
    }
    Ok(())
}

/// The pause between keys for a control that reads them one at a time. Measured 2026-12-20 on a
/// local form in Safari and Chromium, in the background: 40 ms landed every key, no pause only
/// the first.
const SLOW_KEY_MS: u64 = 60;

/// The pause between keys typed in front.
/// With none, the driver sends several letters as one key press.
const FRONT_KEY_MS: u64 = 20;

/// cua-driver's code for a call that threw: its text is the only account of why.
const GENERIC_FAILURE: &str = "tool_invocation_failed";

/// A double- or right-click goes by the element's own action (AXOpen, AXShowMenu). One the
/// element lists but the app refuses comes back as a failed tool, in the driver's own words.
/// What the agent has to know is that the press isn't taken in the background.
fn press_refused(e: DriverError) -> DriverError {
    match e {
        DriverError::Protocol(why) if why.starts_with(GENERIC_FAILURE) => {
            DriverError::BackgroundUnsupported(GENERIC_FAILURE.into())
        }
        e => e,
    }
}

/// cua-driver's code for a value a pop-up or menu does not offer.
const OPTION_NOT_FOUND: &str = "option_not_found";

/// The options a refused `set_value` lists: cua-driver ends its message for an unknown pop-up
/// value with `Available: [A, B, C]`. Only the list is kept (at most 400 characters): the rest
/// of the message is driver prose.
fn offered_choices(result: &Value) -> Option<String> {
    fn strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
        match v {
            Value::String(s) => out.push(s),
            Value::Array(items) => items.iter().for_each(|i| strings(i, out)),
            Value::Object(map) => map.values().for_each(|i| strings(i, out)),
            _ => {}
        }
    }
    let mut texts = Vec::new();
    strings(result, &mut texts);
    texts.into_iter().find_map(|text| {
        let start = ["Available: [", "Available options: ["]
            .iter()
            .find_map(|m| text.find(m).map(|at| at + m.len()))?;
        let list = text[start..].split(']').next()?.trim();
        (!list.is_empty() && text[start..].contains(']')).then(|| list.chars().take(400).collect())
    })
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

/// A scoped query is safe only when the live app and PID identify each other uniquely.
fn unique_process(apps: &[Value], bundle: &str) -> Option<i32> {
    if bundle.is_empty() {
        return None;
    }
    let mut matching = apps.iter().filter(|app| app["bundle_id"] == bundle);
    let app = matching.next()?;
    let pid = i32::try_from(app.get("pid")?.as_i64()?).ok()?;
    (pid > 0
        && app["running"] == true
        && matching.next().is_none()
        && !apps
            .iter()
            .any(|other| other["pid"] == pid && other["bundle_id"] != bundle))
    .then_some(pid)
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
            let frame = bounds(w.get("bounds"));
            let has_area = frame.w > 0.0 && frame.h > 0.0;
            let flag = |key: &str| w.get(key).and_then(Value::as_bool);
            let title = s(w, "title");
            Ok(RawWindow {
                info: WindowInfo {
                    win: ids(w, "pid", "window_id")?,
                    app_name: s(w, "app_name"),
                    bundle_id: String::new(),
                    // A minimised window and a hidden app's are on no other desktop: the driver
                    // says so only of a window that a desktop not showing holds. An untitled one
                    // there is a helper, never a window to work in.
                    other_desktop: flag("is_on_screen") == Some(false)
                        && flag("on_current_space") == Some(false)
                        && flag("minimized") != Some(true)
                        && has_area
                        && !title.trim().is_empty(),
                    title,
                    // A window with no area (Dia keeps a 0x0 helper beside the real one) is
                    // nothing to see or act in, whatever `is_on_screen` says. Bounds the driver
                    // did not send say nothing about size.
                    on_screen: (w.get("bounds").is_none() || has_area)
                        && flag("is_on_screen") == Some(true),
                    frame,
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

/// The app's main window from a `windows` array: on screen, titled if possible, frontmost by
/// `z_index`; with none on screen, one on a desktop that isn't showing. Never by array position.
pub fn pick_main_window(windows: &Value) -> Option<WindowInfo> {
    raw_windows(windows)
        .ok()?
        .into_iter()
        .filter(|w| w.info.workable())
        .max_by_key(|w| {
            (
                w.info.on_screen,
                !w.info.title.is_empty(),
                w.z.unwrap_or(i64::MIN),
            )
        })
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
/// elements and are left out, and so is what a table's columns say again ([`tables`]). Unknown fields are ignored.
pub fn parse_window_state(structured: &Value) -> Result<WindowSnapshot, DriverError> {
    let win = ids(structured, "pid", "window_id")?;
    // A locked screen reads as an empty window: it is the lock, not the window.
    if structured.get("degraded_reason").and_then(Value::as_str) == Some("screen_locked") {
        return Err(DriverError::ScreenLocked);
    }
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

    // Text a native window only displays (Calculator's result) comes as `observations`: rows
    // with no token, read after the controls. Nothing acts on them; they are read and compared.
    // A web page keeps to its controls, as its address checks read them.
    let native = !raw
        .iter()
        .any(|e| e.get("role").and_then(Value::as_str) == Some("AXWebArea"));
    let shown = structured
        .get("observations")
        .and_then(Value::as_array)
        .filter(|_| native)
        .unwrap_or(&empty);
    let tables::Told { repeats, mut names } = tables::told(raw);
    let elements = raw
        .iter()
        .chain(shown)
        .enumerate()
        .filter(|(i, _)| !repeats.contains(i))
        .map(|(i, e)| Element {
            idx: i as u32,
            token: s(e, "element_token"),
            role: s(e, "role"),
            label: names.remove(&i).unwrap_or_else(|| element_label(e)),
            value: element_value(e.get("value")),
            frame: frame(e.get("frame")),
            enabled: e.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            focused: e.get("focused").and_then(Value::as_bool).unwrap_or(false),
            path: path_of(e),
            secure: is_password(e) || named_secret(e),
            selected: e.get("selected").and_then(Value::as_bool) == Some(true),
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

    // get_window_state omits on_current_space on the current desktop.
    // Elsewhere the AX tree can still be current while the pixels are stale.
    let elsewhere = structured["on_current_space"] == false;
    let minimized = structured["minimized"] == true;
    let title = s(structured, "window_title");
    Ok(WindowSnapshot {
        info: WindowInfo {
            win,
            app_name: s(structured, "app_name"),
            bundle_id: String::new(),
            on_screen: !minimized && !elsewhere && structured["is_on_screen"] != false,
            other_desktop: elsewhere
                && !minimized
                && !title.trim().is_empty()
                && window_frame.w > 0.
                && window_frame.h > 0.,
            title,
            frame: window_frame,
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
    // In a chord like ⌘+ the last + is the key itself. Never silently
    // turn a broken chord into a different, shorter shortcut.
    let keys = keys.trim();
    let plus = keys.strip_suffix("++");
    let mut parts: Vec<String> = plus
        .unwrap_or(keys)
        .split('+')
        .map(|k| k.trim().to_lowercase())
        .collect();
    if parts.iter().any(String::is_empty) {
        return Err(DriverError::Protocol(format!("missing key in {keys:?}")));
    }
    if plus.is_some() {
        parts.push("+".into());
    }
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
/// What a window capture is for.
#[derive(Debug, Clone, Copy)]
enum Shot {
    /// The window's pixels, native size: what a model or the OCR reads.
    Pixels,
    /// Only an id and a scale for one click: a small PNG is many times faster to take. Not a
    /// JPEG: the driver mints no capture_id for one (read live 2026-12-18).
    ForClick,
}

/// The longest side of a click's own capture, in pixels. A click's point is mapped through the
/// capture's scale and sent with fractions, so it stays exact; were the driver to round to whole
/// pixels, the error is still under a point on a window up to 1800 points wide.
const CLICK_CAPTURE_MAX: u32 = 1000;

/// How long the session's last screenshot of a window stands for the next click, with no capture
/// and no window list: the spots of one batch go out about a third of a second apart.
const RECENT_FRAME: Duration = Duration::from_secs(2);

/// What cua-driver answers, sending nothing, to a click that names no capture when it has no
/// screenshot of the window for this session, or none it can still map onto the window.
const PIXELS_REFUSED: [&str; 3] = [
    "screenshot_context_missing",
    "px_frame_mismatch",
    "px_capture_unavailable",
];

/// The session's last screenshot of a window: cua-driver maps a click's `x,y` that names no
/// `capture_id` against its pixels, while the window keeps its size.
#[derive(Clone, Copy)]
struct Frame {
    /// The window's bounds (screen points) when it was captured.
    bounds: Rect,
    /// Pixels per point of that screenshot.
    scale: f64,
    at: tokio::time::Instant,
}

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

/// A logical agent keeps one slot. Its transport owns *all* server-issued
/// references and any permission to use foreground input. While an RPC is in
/// flight it owns the transport, leaving None here. Cancelling the future
/// thus drops that transport and the next request uses a new wire label.
type Session = tokio::sync::Mutex<Option<Transport>>;

struct Transport {
    wire: String,
    token_prefix: String,
    client: Option<McpClient>,
    captures: HashMap<WindowRef, Capture>,
    /// Each window's bounds as its latest capture saw them, and when.
    frames: HashMap<WindowRef, Frame>,
    foreground: bool,
}

const RECOVERED_TOKEN: &str = "@ws:";

impl Transport {
    fn first(label: &str) -> Self {
        Self {
            wire: label.to_owned(),
            token_prefix: String::new(),
            client: None,
            captures: HashMap::new(),
            frames: HashMap::new(),
            foreground: false,
        }
    }

    fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("ws-{:x}-{id:x}-{:x}", std::process::id(), now_ns());
        // The daemon may issue exactly the same raw element_token in the
        // replacement session. Expose an opaque revision only to our caller.
        Self {
            token_prefix: format!("{RECOVERED_TOKEN}{name}:"),
            ..Self::first(&name)
        }
    }

    fn bind(&self, args: &mut Value, action: Option<WindowRef>) -> Result<(), DriverError> {
        args["session"] = json!(self.wire);
        if let Some(token) = args.get("element_token").and_then(Value::as_str) {
            let raw = token
                .strip_prefix(&self.token_prefix)
                .filter(|raw| !raw.is_empty() && !raw.starts_with(RECOVERED_TOKEN))
                .ok_or_else(|| DriverError::StaleElement("stale_element_token".into()))?;
            args["element_token"] = json!(raw);
        }
        if let Some(win) = action {
            args[DELIVERY_MODE] = json!(if self.foreground {
                FOREGROUND
            } else {
                BACKGROUND
            });
            if self.foreground {
                args["pid"] = json!(win.pid);
                args["window_id"] = json!(win.window_id);
            }
        }
        Ok(())
    }
}

/// cua-driver over MCP. One connection per session plus one for
/// session-less calls (window and app lists, permissions, health).
pub struct CuaMcpDriver {
    connector: Connector,
    daemon: Option<Daemon>,
    control: tokio::sync::Mutex<Option<Arc<McpClient>>>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    apps: Mutex<Apps>,
    /// Each app's last menu read (`menu_commands`).
    menus: Mutex<MenuCache>,
    /// When each app last took a menu shortcut through cua's priming.
    primed: Mutex<crate::menu::PrimedMenus>,
    /// The windows on screen that nobody can see ([`Unseen`]).
    unseen: Unseen,
    /// Every window an app has, on any desktop ([`AppWindows`]).
    app_windows: AppWindows,
    /// Tells a background app it is not active after a key action ([`Release`]).
    release: Release,
    /// Which apps open web links ([`Driver::opens_web`]).
    web_apps: crate::web_apps::WebApps,
    /// Only real desktop connections may consult local displays and AX focus.
    #[cfg(target_os = "macos")]
    desktop: bool,
    /// Pages whose pieces were laid out ([`Driver::page_text`]).
    #[cfg(target_os = "macos")]
    laid_out: Arc<crate::ax::LaidOut>,
}

/// Which on-screen windows nobody can see: fully transparent, or with no area. Apps keep such
/// helpers in front of their real window, and cua calls them on screen. `None` when it cannot
/// tell. WindowServer in the app; nothing unless a test says so.
type Unseen = Arc<dyn Fn() -> Option<HashSet<WindowRef>> + Send + Sync>;

/// The ids of all the windows an app has, shown or not, at no cost to the app. `None` when it
/// cannot tell. WindowServer in the app; nothing unless a test says so.
type AppWindows = Arc<dyn Fn(i32) -> Option<HashSet<u32>> + Send + Sync>;

/// [`AppWindows`] as WindowServer reports it.
fn window_server_windows(pid: i32) -> Option<HashSet<u32>> {
    #[cfg(target_os = "macos")]
    {
        crate::ax::app_windows(pid)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        None
    }
}

/// Tells the app of a window in the background that it is not active. To make a background
/// window key, cua tells its app it is active, for any key it sends, and only its menu route
/// takes that back: the app would draw and route input as the front app behind the user's own.
/// Nothing when the app is in front. WindowServer in the app; nothing unless a test says so.
type Release = Arc<dyn Fn(WindowRef) + Send + Sync>;

/// [`Release`] through WindowServer.
fn window_server_release(win: WindowRef) {
    #[cfg(target_os = "macos")]
    crate::ax::activation::release(win);
    #[cfg(not(target_os = "macos"))]
    let _ = win;
}

/// The cua tools that may tell a background app it is active: each makes the window key first
/// (a drag too, by cua's guide).
fn makes_window_key(tool: &str) -> bool {
    matches!(
        tool,
        "type_text" | "press_key" | "hotkey" | "set_value" | "drag"
    )
}

/// [`Unseen`] as WindowServer reports it.
fn window_server_unseen() -> Option<HashSet<WindowRef>> {
    #[cfg(target_os = "macos")]
    {
        crate::ax::unseen_windows()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// The apps that open web links, as LaunchServices lists them ([`Driver::opens_web`]).
fn launch_services_web_handlers() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        crate::ax::web_handlers()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum SnapshotKind {
    Window,
    Page,
    Article,
}

const PAGE_NODES: u32 = 768;
/// A second, larger read of a page and how long it may take: for controls or an address field
/// the first didn't reach, and for a page scrolled past everything the first reached.
const PAGE_AGAIN: (u32, u64) = (PAGE_NODES * 2, 1000);
const PAGE_FURTHER: (u32, u64) = (PAGE_NODES * 8, 2000);

/// Taken only from the loaded outer document, never from a toolbar draft,
/// the window title or a child frame.
struct LoadedPage<'a> {
    url: &'a str,
    toolbar: bool,
}

impl LoadedPage<'_> {
    /// How much more of the page to read, when the first read was cut too early.
    fn needs_more(&self, structured: &Value, snap: &WindowSnapshot) -> Option<(u32, u64)> {
        // elements_complete can be false on a tiny, untruncated tree. A
        // higher node cap won't fix a timed-out or degraded accessibility walk.
        let reason = &structured["truncation_reason"];
        if structured["truncated"] != true
            || structured["degraded"] == true
            || (!reason.is_null() && reason != "max_elements")
        {
            return None;
        }
        if scrolled_past(snap) {
            return Some(PAGE_FURTHER);
        }
        // Disabled and private controls count as present. The caller
        // still decides which controls may be offered.
        let control = snap.elements.iter().any(|e| {
            matches!(
                e.role.as_str(),
                "AXButton"
                    | "AXLink"
                    | "AXTextField"
                    | "AXTextArea"
                    | "AXSearchField"
                    | "AXPopUpButton"
                    | "AXCheckBox"
                    | "AXRadioButton"
            ) && e.path.starts_with("AXWindow/")
                && own_page(e)
        });
        (!self.toolbar || !control).then_some(PAGE_AGAIN)
    }
}

/// In the window's outer web document, not one it embeds.
fn own_page(e: &Element) -> bool {
    e.path.split('/').filter(|p| *p == "AXWebArea").count() == 1
}

/// Whether the window shows a part of its page after everything in `snap`: most of it lies
/// above the part that shows, and none below. A tree is read from the page's start, so one cut
/// short can end before the part on screen. Safari gives what doesn't show its place beyond the
/// window; Chromium puts it on the edge it is past, a point high.
fn scrolled_past(snap: &WindowSnapshot) -> bool {
    const EDGE: f64 = 2.0;
    let window = snap.info.frame;
    let Some(page) = snap
        .elements
        .iter()
        .find(|e| e.role == "AXWebArea" && own_page(e))
    else {
        return false;
    };
    let top = window.y.max(page.frame.y);
    let bottom = (window.y + window.h).min(page.frame.y + page.frame.h);
    let read: Vec<Rect> = snap
        .elements
        .iter()
        .filter(|e| e.role != "AXWebArea" && own_page(e) && e.frame.area() > 0.0)
        .map(|e| e.frame)
        .collect();
    let above = read.iter().filter(|f| f.y + f.h <= top + EDGE).count();
    bottom > top && above * 2 > read.len() && !read.iter().any(|f| f.y >= bottom - EDGE)
}

/// A collapsed toolbar can veto a stale document. It cannot supply a URL.
/// Safari may omit leading labels of the loaded host. Compare whole DNS
/// labels and keep any explicit port. Ignore drafts and placeholders.
pub fn toolbar_host_conflicts(loaded: &str, shown: &str) -> bool {
    fn authority(s: &str) -> &str {
        s.split(['/', '?', '#']).next().unwrap_or_default()
    }
    let Some((rest, usual_port)) = loaded
        .strip_prefix("https://")
        .map(|rest| (rest, "443"))
        .or_else(|| loaded.strip_prefix("http://").map(|rest| (rest, "80")))
    else {
        return false;
    };
    let shown = authority(shown.trim());
    let (host, port) = shown.split_once(':').unwrap_or((shown, ""));
    let host = host.strip_suffix('.').unwrap_or(host);
    if !host.contains('.')
        || !host.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return false;
    }
    let loaded = authority(rest);
    let (actual, actual_port) = loaded.split_once(':').unwrap_or((loaded, usual_port));
    let mut labels = actual.strip_suffix('.').unwrap_or(actual).rsplit('.');
    (!port.is_empty() && port != actual_port)
        || host.rsplit('.').any(|label| {
            !labels
                .next()
                .is_some_and(|part| part.eq_ignore_ascii_case(label))
        })
}

/// Compare a browser's full address with the loaded URL before discarding the
/// toolbar value. This only vetoes a snapshot. The caller still checks the
/// original document URL against the requested destination.
fn toolbar_agrees(loaded: &str, shown: &str) -> bool {
    fn parts(url: &str) -> Option<(String, &str, &str, &str, &str)> {
        let (scheme, rest) = url.split_once("://")?;
        let scheme = scheme.to_ascii_lowercase();
        let (host, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        // Only a page with no server behind it (a file) has no host.
        let web = matches!(scheme.as_str(), "https" | "http");
        if (web && host.is_empty()) || host.contains(['@', '\\']) {
            return None;
        }
        let port = if scheme == "http" { ":80" } else { ":443" };
        let host = host.strip_suffix(port).unwrap_or(host);
        let (resource, fragment) = tail.split_once('#').unwrap_or((tail, ""));
        let (path, query) = resource.split_at(resource.find('?').unwrap_or(resource.len()));
        Some((
            scheme,
            host,
            path.strip_suffix('/').unwrap_or(path),
            query,
            fragment,
        ))
    }
    let (Some((scheme, host, path, query, fragment)), Some((by, other, target, search, anchor))) =
        (parts(loaded), parts(shown))
    else {
        return false;
    };
    // Safari may omit the fragment. Never fold path case, decode escapes,
    // discard query parameters or accept an explicitly different fragment.
    scheme == by
        && host.eq_ignore_ascii_case(other)
        && path == target
        && query == search
        && (anchor.is_empty() || fragment == anchor)
}

/// WebKit can expose scripted controls as pressable text. Normalize the
/// actionable role only for page operations. Keep the original AX
/// path and token so an ordinary replacement label cannot receive a click.
fn page_buttons(elements: &mut [Element], rows: &[Value]) {
    for (el, row) in elements.iter_mut().zip(rows) {
        if el.role != "AXStaticText"
            || !el.enabled
            || el.secure
            || el.token.is_empty()
            || el.label.trim().is_empty()
            || row.get("in_web_content").and_then(Value::as_bool) != Some(true)
            || !row
                .get("actions")
                .and_then(Value::as_array)
                .is_some_and(|actions| actions.iter().any(|a| a.as_str() == Some("AXPress")))
            || !el.path.starts_with("AXWindow/")
            || !el.path.split('/').any(|p| p == "AXWebArea")
            || el.path.split('/').any(|p| {
                matches!(
                    p,
                    "AXButton"
                        | "AXLink"
                        | "AXCheckBox"
                        | "AXRadioButton"
                        | "AXToolbar"
                        | "AXTextArea"
                        | "AXComboBox"
                        | "AXMenu"
                        | "AXMenuItem"
                ) || p.ends_with("Field")
            })
        {
            continue;
        }
        el.role = "AXButton".into();
    }
}

/// Read provenance from the same AX observation as the controls. An old
/// document can still be live after the toolbar has started navigating.
/// During that interval expose neither URL, including the toolbar fallback.
fn page_addresses<'a>(elements: &mut [Element], rows: &'a [Value]) -> Option<LoadedPage<'a>> {
    let fields = crate::driver::address_fields(elements);
    let mut root = None;
    let mut bar = None;
    let mut invalid = false;
    for (i, e) in elements.iter_mut().enumerate() {
        if e.role == "AXLink" {
            // Never trust a page-supplied value as a current-location hint.
            e.value = None;
        } else if e.role == "AXWebArea" {
            e.value = None;
            if e.path.split('/').filter(|p| *p == "AXWebArea").count() == 1 {
                invalid |= !e.path.starts_with("AXWindow/") || root.replace(i).is_some();
            }
        } else if e.role == "AXTextField" && e.path.split('/').any(|p| p == "AXToolbar") {
            let value = e.value.take();
            if fields.contains(&i) {
                invalid |= !e.path.starts_with("AXWindow/") || e.focused || e.secure || !e.enabled;
                invalid |= bar.replace((i, value)).is_some();
            }
        }
    }
    let root = root.filter(|_| !invalid)?;
    if let Some(loaded) = rows[root]
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if let Some((_, Some(shown))) = &bar
            && (toolbar_host_conflicts(loaded, shown)
                || (shown.contains("://") && !toolbar_agrees(loaded, shown)))
        {
            return None;
        }
        elements[root].value = Some(loaded.to_owned());
        // The link to the page itself is marked: pressing it goes nowhere. No link's
        // address is told.
        if crate::driver::browser_url(loaded) {
            for (el, row) in elements.iter_mut().zip(rows) {
                if el.role == "AXLink"
                    && !el.secure
                    && el.path.starts_with("AXWindow/")
                    && el
                        .path
                        .split('/')
                        .filter(|part| *part == "AXWebArea")
                        .count()
                        == 1
                    && row.get("in_web_content").and_then(Value::as_bool) == Some(true)
                    && row.get("url").and_then(Value::as_str) == Some(loaded)
                {
                    el.value = Some("current".into());
                }
            }
            return Some(LoadedPage {
                url: loaded,
                toolbar: bar.is_some(),
            });
        }
    } else if let Some((i, Some(shown))) = bar
        && shown.starts_with("https://")
    {
        // Some driver versions omit AXWebArea.url. Never return a draft.
        elements[i].value = Some(shown);
    }
    None
}

fn map_snapshot(
    structured: &Value,
    kind: SnapshotKind,
) -> Result<(WindowSnapshot, Option<LoadedPage<'_>>), DriverError> {
    let mut snap = parse_window_state(structured)?;
    let mut origin = None;
    if kind != SnapshotKind::Window
        && let Some(rows) = structured.get("elements").and_then(Value::as_array)
    {
        origin = page_addresses(&mut snap.elements, rows);
        if kind == SnapshotKind::Page {
            page_buttons(&mut snap.elements, rows);
        }
    }
    Ok((snap, origin))
}

impl CuaMcpDriver {
    async fn read_snapshot(
        &self,
        session: &str,
        win: WindowRef,
        kind: SnapshotKind,
    ) -> Result<WindowSnapshot, DriverError> {
        let arguments = || {
            json!({
                "pid": win.pid,
                "window_id": win.window_id,
                "tree_format": "elements",
                "include_screenshot": false,
            })
        };
        let mut args = arguments();
        if kind != SnapshotKind::Window {
            // Browser chrome follows the web content in Safari. Stop too
            // early and a late-loading frame can hide the address field.
            // The driver counts hidden ancestors too. A 512-node query can
            // stop before the 380th returned element in a Safari infobox.
            args["max_elements"] = json!(PAGE_NODES);
        }
        let channel = self.session(session);
        let mut slot = channel.lock().await;
        let result = self
            .request(&mut slot, "get_window_state", args, None)
            .await?;
        let structured = result.get("structuredContent").unwrap_or(&result);
        let (mut snap, loaded) = map_snapshot(structured, kind)?;
        #[cfg(target_os = "macos")]
        let mut complete = structured["degraded"] != true && structured["truncated"] != true;
        let retry = loaded
            .as_ref()
            .filter(|_| kind == SnapshotKind::Page && snap.info.win == win)
            .and_then(|page| Some((page, page.needs_more(structured, &snap)?)));
        if let Some((first, (nodes, ms))) = retry {
            self.fill_app(&mut snap.info).await;
            if crate::driver::web_window(&snap.info) && self.opens_web(&snap.info.bundle_id) {
                // One additional read in the same session. It invalidates every
                // earlier token, so never splice observations or fall back.
                let mut args = arguments();
                args["max_elements"] = json!(nodes);
                args["timeout_ms"] = json!(ms);
                let result = tokio::time::timeout(
                    Duration::from_millis(ms + 350),
                    self.request(&mut slot, "get_window_state", args, None),
                )
                .await
                .map_err(|_| DriverError::Timeout)??;
                let structured = result.get("structuredContent").unwrap_or(&result);
                let (mut next, loaded) = map_snapshot(structured, kind)?;
                let stale = || DriverError::StaleElement("browser document".into());
                if structured["degraded"] == true
                    || next.info.win != win
                    || next.info.app_name != snap.info.app_name
                    || next.info.title != snap.info.title
                    || !loaded.is_some_and(|p| p.toolbar && p.url == first.url)
                {
                    return Err(stale());
                }
                self.fill_app(&mut next.info).await;
                if next.info.bundle_id != snap.info.bundle_id {
                    return Err(stale());
                }
                #[cfg(target_os = "macos")]
                {
                    complete = structured["truncated"] != true;
                }
                snap = next;
            }
        }
        // Only consult AX for the surviving observation, never a discarded
        // page or a synthetic connection.
        #[cfg(target_os = "macos")]
        if self.desktop && complete {
            crate::ax::focus::restore(&mut snap, win).await;
        }
        let prefix = &slot.as_ref().expect("successful observation").token_prefix;
        if !prefix.is_empty() {
            for element in snap.elements.iter_mut().filter(|e| !e.token.is_empty()) {
                element.token.insert_str(0, prefix);
            }
        }
        drop(slot);
        if retry.is_none() {
            self.fill_app(&mut snap.info).await;
        }
        Ok(snap)
    }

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
        })
        .with_desktop();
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
        .with_desktop()
    }

    fn with_desktop(mut self) -> Self {
        #[cfg(target_os = "macos")]
        {
            self.desktop = true;
        }
        self.unseen = Arc::new(window_server_unseen);
        self.with_app_windows(window_server_windows)
            .with_release(window_server_release)
            .with_web_handlers(Arc::new(launch_services_web_handlers))
    }

    /// Use `connector` to open every MCP connection (tests pass in-memory ones).
    pub fn with_connector(connector: impl Fn() -> ConnectFuture + Send + Sync + 'static) -> Self {
        Self {
            connector: Arc::new(connector),
            daemon: None,
            control: tokio::sync::Mutex::new(None),
            sessions: Mutex::new(HashMap::new()),
            apps: Mutex::new(Apps::default()),
            menus: Mutex::new(MenuCache::new(MENU_TTL)),
            primed: Mutex::new(crate::menu::PrimedMenus::default()),
            unseen: Arc::new(|| None),
            app_windows: Arc::new(|_| None),
            release: Arc::new(|_| {}),
            web_apps: crate::web_apps::WebApps::new(Arc::new(Vec::new)),
            #[cfg(target_os = "macos")]
            desktop: false,
            #[cfg(target_os = "macos")]
            laid_out: Arc::default(),
        }
    }

    /// Use `read` to list the apps that open web links ([`Driver::opens_web`]). LaunchServices in
    /// the app; no app unless a test says so.
    pub fn with_web_handlers(mut self, read: crate::web_apps::ReadHandlers) -> Self {
        self.web_apps = crate::web_apps::WebApps::new(read);
        self
    }

    /// Use `release` to tell a background app it is not active after a key action ([`Release`]).
    pub fn with_release(mut self, release: impl Fn(WindowRef) + Send + Sync + 'static) -> Self {
        self.release = Arc::new(release);
        self
    }

    /// Use `read` to list every window an app has ([`AppWindows`]).
    pub fn with_app_windows(
        mut self,
        read: impl Fn(i32) -> Option<HashSet<u32>> + Send + Sync + 'static,
    ) -> Self {
        self.app_windows = Arc::new(read);
        self
    }

    /// Use `unseen` to tell which on-screen windows nobody can see ([`Unseen`]).
    pub fn with_unseen(
        mut self,
        unseen: impl Fn() -> Option<HashSet<WindowRef>> + Send + Sync + 'static,
    ) -> Self {
        self.unseen = Arc::new(unseen);
        self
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
        self.sessions
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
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

    /// A blocked transport must not hold up a different agent.
    fn session(&self, label: &str) -> Arc<Session> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(label.to_owned())
            .or_insert_with(|| Arc::new(Session::new(Some(Transport::first(label)))))
            .clone()
    }

    /// The daemon can keep a disconnected proxy's session lease until it
    /// notices the disconnect. Never request ownership of that label again.
    /// Allow one fresh start or one fresh observation, never replay an action.
    async fn request(
        &self,
        slot: &mut Option<Transport>,
        tool: &str,
        mut args: Value,
        action: Option<WindowRef>,
    ) -> Result<Value, DriverError> {
        let collision = |e: &DriverError| matches!(e, DriverError::Protocol(code) if code == "session_owned_by_other_transport");
        let mut retried = false;
        loop {
            let mut transport = slot.take().unwrap_or_else(Transport::fresh);
            if transport.client.is_none() {
                let client = self.connect().await?;
                let start = client
                    .call_tool("start_session", json!({"session": transport.wire}))
                    .await?;
                if let Err(err) = check_refusal(&start) {
                    if !retried && collision(&err) {
                        retried = true;
                        continue;
                    }
                    return Err(err);
                }
                transport.client = Some(client);
            }
            if let Err(err) = transport.bind(&mut args, action) {
                *slot = Some(transport);
                return Err(err);
            }
            let client = transport.client.as_ref().expect("opened session");
            let retryable = !retried && tool == "get_window_state";
            let payload = if retryable { args.clone() } else { args.take() };
            let response = client.call_tool(tool, payload).await?;
            let status = check_refusal(&response);
            if status.as_ref().is_err_and(collision) {
                if retryable {
                    retried = true;
                    continue;
                }
            } else {
                *slot = Some(transport);
            }
            status?;
            return Ok(response);
        }
    }

    async fn call(
        &self,
        session: Option<&str>,
        tool: &str,
        args: Value,
    ) -> Result<Value, DriverError> {
        if let Some(label) = session {
            let channel = self.session(label);
            let mut slot = channel.lock().await;
            let result = self.request(&mut slot, tool, args, None).await?;
            return Ok(result.get("structuredContent").unwrap_or(&result).clone());
        }
        let client = self.control().await?;
        let result = client.call_tool(tool, args).await;
        if matches!(result, Err(DriverError::Io(_) | DriverError::Timeout)) {
            let mut slot = self.control.lock().await;
            if slot.as_ref().is_some_and(|c| Arc::ptr_eq(c, &client)) {
                *slot = None;
            }
        }
        check_result(&result?)
    }

    async fn act(
        &self,
        session: &str,
        win: WindowRef,
        tool: &str,
        args: Value,
    ) -> Result<ActionOutcome, DriverError> {
        let channel = self.session(session);
        let mut slot = channel.lock().await;
        self.act_on(&mut slot, win, tool, args).await
    }

    async fn act_on(
        &self,
        slot: &mut Option<Transport>,
        win: WindowRef,
        tool: &str,
        mut args: Value,
    ) -> Result<ActionOutcome, DriverError> {
        args["post_action_wait"] = json!("none");
        self.forget_menus(win.pid);
        // set_value has a closed schema and never takes delivery_mode.
        let mode = (tool != "set_value").then_some(win);
        let foreground = mode.is_some() && slot.as_ref().is_some_and(|t| t.foreground);
        let result = self.request(slot, tool, args, mode).await;
        // Also after a refusal: cua may have told the app before it refused.
        if makes_window_key(tool) && !foreground {
            let release = self.release.clone();
            let _ = tokio::task::spawn_blocking(move || release(win)).await;
        }
        let result = result?;
        Ok(parse_action(
            result.get("structuredContent").unwrap_or(&result),
        ))
    }

    /// Soon after cua primed a menu shortcut to `pid` in the background, the menu item of `keys`
    /// may still read enabled, and cua would press it as it is, to no effect: wait until it
    /// reads disabled again, so cua primes the app once more.
    async fn settle_menus(&self, pid: i32, keys: &str) {
        let until = self
            .primed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settle_until(pid, Instant::now());
        let Some(until) = until else {
            return;
        };
        let Ok(read) = self.menu_read(pid).await else {
            return;
        };
        let Some(item) = read.commands.iter().find(|c| {
            c.shortcut
                .as_deref()
                .is_some_and(|k| crate::menu::same_chord(k, keys))
        }) else {
            return;
        };
        // The read may be from before the priming: only its path is used, and the item is read
        // live.
        #[cfg(target_os = "macos")]
        {
            let path = item.path.clone();
            let _ = tokio::task::spawn_blocking(move || {
                crate::ax::wait_menu_disabled(pid, &path, MENU_AX_TIMEOUT, until)
            })
            .await;
            self.forget_menus(pid);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = until;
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

    /// An app this driver just launched is known at once, though the apps were listed moments
    /// before it started (the cache is not read again within [`APPS_REFRESH_MIN`]). It opened in
    /// the background, so it is not the active app.
    fn remember_launched(&self, pid: i32, bundle_id: &str) {
        if pid <= 0 || bundle_id.is_empty() {
            return;
        }
        let mut cache = self.apps.lock().unwrap_or_else(|e| e.into_inner());
        cache.by_pid.entry(pid).or_insert_with(|| AppEntry {
            bundle_id: bundle_id.to_string(),
            active: false,
        });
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

    /// Captures are scoped to the same transport as their eventual click.
    /// A capture of its own for one click: taken now, and out of the cache, because the click
    /// consumes its id.
    /// The capture a point in `win` is mapped against, in its pixels. A capture taken earlier
    /// is checked against the window list, read now, and its id can go with a click. The next
    /// point of a batch, straight after a capture of this window, goes in that screenshot's
    /// pixels with no id: the driver maps it against the session's last screenshot of the
    /// window. No capture, no list. A window that moved since its capture is refused.
    async fn point_capture(
        &self,
        slot: &mut Option<Transport>,
        win: WindowRef,
    ) -> Result<Capture, DriverError> {
        let cached = slot.as_mut().and_then(|t| t.captures.remove(&win));
        let recent = slot
            .as_ref()
            .and_then(|t| t.frames.get(&win))
            .filter(|frame| frame.at.elapsed() < RECENT_FRAME)
            .copied();
        match (cached, recent) {
            (None, Some(frame)) => Ok(Capture {
                id: String::new(),
                bounds: frame.bounds,
                scale: frame.scale,
            }),
            (cached, _) => {
                let expected = self.window_on(slot, win).await?.frame;
                let capture = match cached {
                    Some(c) if c.bounds == expected => c,
                    _ => self.click_capture(slot, win).await?,
                };
                // A window that moved since would put the point on something else.
                if capture.bounds != expected {
                    return Err(DriverError::StaleElement("capture_bounds".into()));
                }
                Ok(capture)
            }
        }
    }

    async fn click_capture(
        &self,
        slot: &mut Option<Transport>,
        win: WindowRef,
    ) -> Result<Capture, DriverError> {
        self.take_capture(
            slot,
            win,
            tokio::time::Instant::now() + CAPTURE_TIMEOUT,
            Shot::ForClick,
        )
        .await?;
        slot.as_mut()
            .and_then(|t| t.captures.remove(&win))
            .ok_or_else(|| {
                DriverError::Protocol(
                    "capture without capture_id, screenshot_width or window_bounds".into(),
                )
            })
    }

    async fn take_capture(
        &self,
        slot: &mut Option<Transport>,
        win: WindowRef,
        deadline: tokio::time::Instant,
        shot: Shot,
    ) -> Result<Value, DriverError> {
        if let Some(t) = slot {
            t.captures.remove(&win);
        }
        let (format, max) = match shot {
            Shot::Pixels => ("png", 0),
            Shot::ForClick => ("png", CLICK_CAPTURE_MAX),
        };
        let call = self.request(
            slot,
            "get_window_state",
            json!({
                "pid": win.pid,
                "window_id": win.window_id,
                "include_accessibility_tree": false,
                "include_screenshot": true,
                "screenshot_format": format,
                "max_image_dimension": max,
            }),
            None,
        );
        let result = tokio::time::timeout_at(deadline, call)
            .await
            .map_err(|_| DriverError::Timeout)??;
        if let Some(capture) = parse_capture(result.get("structuredContent").unwrap_or(&result)) {
            let t = slot.as_mut().expect("successful capture");
            t.frames.insert(
                win,
                Frame {
                    bounds: capture.bounds,
                    scale: capture.scale,
                    at: tokio::time::Instant::now(),
                },
            );
            t.captures.insert(win, capture);
        }
        Ok(result)
    }

    async fn discover(&self, args: Value) -> Result<(Vec<WindowInfo>, Vec<Value>), DriverError> {
        let on_screen_only = args.get("on_screen_only").and_then(Value::as_bool) == Some(true);
        let structured = self.call(None, "list_windows", args).await?;
        let mut windows = raw_windows(structured.get("windows").unwrap_or(&Value::Null))?;
        // A window nobody can see is not on screen, so it is never an app's front window.
        if windows.iter().any(|w| w.info.on_screen) {
            let unseen = self.unseen.clone();
            if let Ok(Some(unseen)) = tokio::task::spawn_blocking(move || unseen()).await {
                for w in &mut windows {
                    w.info.on_screen &= !unseen.contains(&w.info.win);
                }
            }
        }
        if on_screen_only {
            windows.retain(|w| w.info.on_screen);
        }
        let apps = self.refresh_apps().await?;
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
        Ok((windows.into_iter().map(|w| w.info).collect(), apps))
    }

    async fn window_on(
        &self,
        slot: &mut Option<Transport>,
        win: WindowRef,
    ) -> Result<WindowInfo, DriverError> {
        let result = self
            .request(slot, "list_windows", json!({"pid": win.pid}), None)
            .await?;
        parse_window_list(result.get("structuredContent").unwrap_or(&result))?
            .into_iter()
            .find(|w| w.win == win)
            .ok_or_else(|| DriverError::NotFound(format!("window {}:{}", win.pid, win.window_id)))
    }
}

#[async_trait]
impl Driver for CuaMcpDriver {
    #[cfg(target_os = "macos")]
    fn display_frames(&self) -> Vec<Rect> {
        if self.desktop {
            crate::ax::display_frames()
        } else {
            Vec::new()
        }
    }

    async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        self.discover(json!({})).await.map(|(windows, _)| windows)
    }

    async fn visible_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
        let (mut windows, _) = self.discover(json!({"on_screen_only":true})).await?;
        windows.retain(|w| w.on_screen);
        Ok(windows)
    }

    async fn window_ids(&self, pid: i32) -> Option<HashSet<u32>> {
        let read = self.app_windows.clone();
        tokio::task::spawn_blocking(move || read(pid)).await.ok()?
    }

    async fn windows_including_hidden(&self, bundle: &str) -> Result<Vec<WindowInfo>, DriverError> {
        // The unfiltered query asks every process about every Space. Read
        // only the current Space and the one app whose hidden peers matter.
        // Never combine lists if the process or its visible windows changed.
        let (mut visible, apps) = self.discover(json!({"on_screen_only":true})).await?;
        let Some(pid) = unique_process(&apps, bundle) else {
            return self.list_windows().await;
        };
        let (scoped, now) = self.discover(json!({"pid":pid})).await?;
        if unique_process(&now, bundle) != Some(pid)
            || visible
                .iter()
                .any(|w| !w.on_screen || (w.bundle_id == bundle && w.win.pid != pid))
            || scoped
                .iter()
                .any(|w| w.win.pid != pid || w.win.window_id == 0 || w.bundle_id != bundle)
            || !scoped
                .iter()
                .filter(|w| w.on_screen)
                .eq(visible.iter().filter(|w| w.win.pid == pid))
        {
            return self.list_windows().await;
        }
        visible.extend(scoped.into_iter().filter(|w| !w.on_screen));
        Ok(visible)
    }

    async fn apps(&self) -> Result<Vec<crate::driver::App>, DriverError> {
        let mut apps: Vec<crate::driver::App> = Vec::new();
        for row in self.refresh_apps().await? {
            let (name, bundle_id) = (s(&row, "name"), s(&row, "bundle_id"));
            if !name.is_empty()
                && !bundle_id.is_empty()
                && !apps
                    .iter()
                    .any(|a| a.bundle_id.eq_ignore_ascii_case(&bundle_id))
            {
                apps.push(crate::driver::App { name, bundle_id });
            }
        }
        Ok(apps)
    }

    fn opens_web(&self, bundle: &str) -> bool {
        self.web_apps.opens(bundle)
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
        self.read_snapshot(session, win, SnapshotKind::Window).await
    }

    #[cfg(target_os = "macos")]
    async fn take_open_menu(&self, win: WindowRef, wait: Duration) -> Vec<String> {
        let read = tokio::task::spawn_blocking(move || {
            crate::ax::open_menu::take(win.pid, wait, MENU_AX_TIMEOUT)
        });
        read.await.unwrap_or_default()
    }

    /// See [`Driver::secure_focus`].
    #[cfg(target_os = "macos")]
    async fn secure_focus(&self, win: WindowRef) -> Option<bool> {
        // A test connection never reads the real desktop's focus.
        if !self.desktop {
            return None;
        }
        let budget = crate::ax::viewport::BUDGET;
        // One deadline covers the read and the wait for it.
        let deadline = Instant::now() + budget;
        let read = tokio::task::spawn_blocking(move || crate::ax::focus::secure(win, deadline));
        tokio::time::timeout(budget, read).await.ok()?.ok()?
    }

    async fn browser_address(&self, win: &WindowInfo) -> Option<String> {
        // list_windows must have just identified this browser. A forged
        // description or stale PID must not initiate an accessibility read.
        let (Some(app), true) = self.cached_app(win.win.pid) else {
            return None;
        };
        if !app.active
            || app.bundle_id != win.bundle_id
            || !crate::driver::browser_window(win)
            || !self.opens_web(&win.bundle_id)
        {
            return None;
        }
        let win = win.clone();
        let budget = crate::ax::viewport::BUDGET;
        let deadline = Instant::now() + budget;
        let read = tokio::task::spawn_blocking(move || crate::ax::browser_address(&win, deadline));
        tokio::time::timeout(budget, read).await.ok()?.ok()?
    }

    async fn page_snapshot(
        &self,
        session: &str,
        win: WindowRef,
    ) -> Result<WindowSnapshot, DriverError> {
        self.read_snapshot(session, win, SnapshotKind::Page).await
    }

    async fn article_snapshot(
        &self,
        session: &str,
        win: WindowRef,
    ) -> Result<WindowSnapshot, DriverError> {
        self.read_snapshot(session, win, SnapshotKind::Article)
            .await
    }

    #[cfg(target_os = "macos")]
    async fn select_text(
        &self,
        win: &WindowInfo,
        el: &Element,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        if el.secure {
            return Err(DriverError::NotFound("text field".into()));
        }
        let (win, role, frame, text) = (win.clone(), el.role.clone(), el.frame, text.to_string());
        tokio::task::spawn_blocking(move || {
            crate::ax::text_range::select(&win, &role, frame, &text)
        })
        .await
        .map_err(|e| DriverError::Io(e.to_string()))?
    }

    #[cfg(target_os = "macos")]
    async fn caret_at(
        &self,
        win: &WindowInfo,
        el: &Element,
        text: &str,
        after: bool,
    ) -> Result<ActionOutcome, DriverError> {
        if el.secure {
            return Err(DriverError::NotFound("text field".into()));
        }
        let (win, role, frame, text) = (win.clone(), el.role.clone(), el.frame, text.to_string());
        tokio::task::spawn_blocking(move || {
            crate::ax::text_range::caret_at(&win, &role, frame, &text, after)
        })
        .await
        .map_err(|e| DriverError::Io(e.to_string()))?
    }

    #[cfg(target_os = "macos")]
    async fn caret_to_end(&self, win: &WindowInfo, el: &Element) -> Result<bool, DriverError> {
        if el.secure {
            return Ok(false);
        }
        let (win, role, frame) = (win.clone(), el.role.clone(), el.frame);
        tokio::task::spawn_blocking(move || crate::ax::text_range::caret_to_end(&win, &role, frame))
            .await
            .map_err(|e| DriverError::Io(e.to_string()))?
    }

    #[cfg(target_os = "macos")]
    async fn text_styles(
        &self,
        win: &WindowInfo,
        el: &Element,
    ) -> Option<Vec<crate::driver::StyledRun>> {
        if el.secure || el.role != "AXTextArea" {
            return None;
        }
        let (win, role, frame) = (win.clone(), el.role.clone(), el.frame);
        tokio::task::spawn_blocking(move || crate::ax::text_range::styles(&win, &role, frame))
            .await
            .ok()?
    }

    #[cfg(target_os = "macos")]
    async fn page_text(&self, win: WindowRef, url: &str) -> Option<String> {
        let url = url.to_owned();
        let laid = self.laid_out.clone();
        tokio::task::spawn_blocking(move || crate::ax::page_text(win, &url, &laid))
            .await
            .ok()?
    }

    #[cfg(target_os = "macos")]
    async fn field_stands(&self, win: &WindowInfo, el: &Element) -> bool {
        let (win, role, frame) = (win.clone(), el.role.clone(), el.frame);
        tokio::task::spawn_blocking(move || crate::ax::text_range::stands(&win, &role, frame))
            .await
            .unwrap_or(false)
    }

    #[cfg(target_os = "macos")]
    async fn page_controls(&self, win: WindowRef, url: &str) -> Option<Vec<Element>> {
        let url = url.to_owned();
        tokio::task::spawn_blocking(move || crate::ax::page_controls(win, &url))
            .await
            .ok()?
    }

    #[cfg(target_os = "macos")]
    async fn text_caret(&self, win: &WindowInfo, el: &Element) -> Option<(usize, usize)> {
        if el.secure {
            return None;
        }
        let (win, role, frame) = (win.clone(), el.role.clone(), el.frame);
        tokio::task::spawn_blocking(move || crate::ax::text_range::caret(&win, &role, frame))
            .await
            .ok()?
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

    /// macOS's own word for this login session, read in microseconds with no permission.
    async fn screen_locked(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            crate::ax::screen_locked()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// `double_click` performs AXOpen and `right_click` AXShowMenu, by the element's token, so
    /// neither moves the pointer. A context menu over a covered window is refused
    /// (`context_menu_would_raise_window`), never retried in the foreground.
    ///
    /// A ⌘- or ⇧-click has no background route in cua-driver 0.76.3 on macOS: an AX press
    /// carries no modifier, and cua refuses a modified click in the background, by token or by
    /// point, because apps can drop modifier state posted to their process (its guide). So it is
    /// refused here, with nothing sent. Only on a session the user lent the screen does it go,
    /// by the element's token with `modifier`, in front: cua holds the real modifier keys and
    /// puts the pointer back.
    async fn press_as(
        &self,
        session: &str,
        target: &ElementRef,
        press: Press,
    ) -> Result<ActionOutcome, DriverError> {
        let mut args = json!({"element_token": target.token});
        let tool = match press {
            Press::Double => "double_click",
            Press::Right => "right_click",
            Press::Cmd | Press::Shift => {
                args["modifier"] = json!([press.modifier()]);
                "click"
            }
        };
        let channel = self.session(session);
        let mut slot = channel.lock().await;
        let lent = slot.as_ref().is_some_and(|t| t.foreground);
        if press.modifier().is_some() && !lent {
            return Err(DriverError::BackgroundUnsupported("modified_click".into()));
        }
        self.act_on(&mut slot, target.win, tool, args)
            .await
            .map_err(press_refused)
    }

    /// Send a single left click at a screen point.
    async fn click_point(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
    ) -> Result<ActionOutcome, DriverError> {
        self.click_point_as(session, win, x, y, None).await
    }

    /// Apply the gesture to the same screen point as a plain click.
    async fn click_point_as(
        &self,
        session: &str,
        win: WindowRef,
        x: f64,
        y: f64,
        press: Option<Press>,
    ) -> Result<ActionOutcome, DriverError> {
        // cua-driver takes pixels of a window capture: origin at the window's
        // top-left, in that capture's own scale. The scale is per capture
        // (the window's display, the image size), never the main display's.
        // Use this window's last capture if its bounds are unchanged; otherwise
        // take a fresh one, and name it in the click so the driver maps the
        // point against the same image. A click consumes its capture_id
        // atomically (click schema), so the capture is taken out of the cache:
        // its id serves exactly one click. Its pixels serve the clicks right
        // after it, which name no id.
        // Modified clicks require a different input path.
        if press.and_then(Press::modifier).is_some() {
            return Err(DriverError::BackgroundUnsupported("modified_click".into()));
        }
        let channel = self.session(session);
        let mut slot = channel.lock().await;
        let capture = self.point_capture(&mut slot, win).await?;
        let bounds = capture.bounds;
        // A click in front moves the user's real pointer (lent on their yes): it goes back.
        #[cfg(target_os = "macos")]
        let lent = slot
            .as_ref()
            .is_some_and(|t| t.foreground)
            .then(crate::ax::pointer)
            .flatten();
        let args = |c: &Capture| {
            let mut args = json!({
                "pid": win.pid,
                "window_id": win.window_id,
                "x": (x - c.bounds.x) * c.scale,
                "y": (y - c.bounds.y) * c.scale,
            });
            // A stale capture retry must keep the original gesture.
            if press == Some(Press::Right) {
                args["button"] = json!("right");
            }
            // Let the driver send both presses as one double-click.
            else if press == Some(Press::Double) {
                args["count"] = json!(2);
            }
            // Bind the gesture to the exact capture when the driver supplies an ID.
            if !c.id.is_empty() {
                args["capture_id"] = json!(c.id);
            }
            args
        };
        let mut done = self.act_on(&mut slot, win, "click", args(&capture)).await;
        // The driver let the capture go while the model thought (it keeps them a short while), or
        // refused a click without one: take a fresh capture of the same window and click the same
        // point once more, with its id. A refusal sent nothing.
        let refused = |code: &str| {
            matches!(code, "capture_expired" | "capture_stale")
                || (capture.id.is_empty() && PIXELS_REFUSED.contains(&code))
        };
        if matches!(&done, Err(DriverError::Protocol(code)) if refused(code)) {
            let fresh = self.click_capture(&mut slot, win).await?;
            // The point was measured against the first capture's window: one that moved since
            // would put it on something else.
            if fresh.bounds != bounds {
                return Err(DriverError::StaleElement("capture_bounds".into()));
            }
            done = self.act_on(&mut slot, win, "click", args(&fresh)).await;
        }
        #[cfg(target_os = "macos")]
        if let Some(home) = lent {
            crate::ax::give_pointer_back(home, (x, y));
        }
        done
    }

    /// cua's `drag` takes window-capture pixels, as a click's point does, but no capture id: it
    /// maps them against the session's last screenshot of the window, which the capture used
    /// here is. Background only, as every action: a drop that needs the real pointer is refused
    /// (`background_unavailable`, reason `drag_and_drop_session`), never retried in front. A
    /// refusal for want of a screenshot sent nothing: the window is captured again and the drag
    /// goes once more.
    async fn drag(
        &self,
        session: &str,
        win: WindowRef,
        from: (f64, f64),
        to: (f64, f64),
    ) -> Result<ActionOutcome, DriverError> {
        let channel = self.session(session);
        let mut slot = channel.lock().await;
        let capture = self.point_capture(&mut slot, win).await?;
        let bounds = capture.bounds;
        // A drag in front moves the user's real pointer (lent on their yes): it goes back.
        #[cfg(target_os = "macos")]
        let lent = slot
            .as_ref()
            .is_some_and(|t| t.foreground)
            .then(crate::ax::pointer)
            .flatten();
        let args = |c: &Capture| {
            let px = |(x, y): (f64, f64)| ((x - c.bounds.x) * c.scale, (y - c.bounds.y) * c.scale);
            let ((from_x, from_y), (to_x, to_y)) = (px(from), px(to));
            json!({
                "pid": win.pid,
                "window_id": win.window_id,
                "from_x": from_x,
                "from_y": from_y,
                "to_x": to_x,
                "to_y": to_y,
            })
        };
        let mut done = self.act_on(&mut slot, win, "drag", args(&capture)).await;
        if matches!(&done, Err(DriverError::Protocol(code)) if PIXELS_REFUSED.contains(&code.as_str()))
        {
            let fresh = self.click_capture(&mut slot, win).await?;
            if fresh.bounds != bounds {
                return Err(DriverError::StaleElement("capture_bounds".into()));
            }
            done = self.act_on(&mut slot, win, "drag", args(&fresh)).await;
        }
        #[cfg(target_os = "macos")]
        if let Some(home) = lent {
            crate::ax::give_pointer_back(home, to);
        }
        done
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

    async fn type_slowly(
        &self,
        session: &str,
        target: &ElementRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        let args = json!({
            "element_token": target.token,
            "text": text,
            "delay_ms": SLOW_KEY_MS,
        });
        self.act(session, target.win, "type_text", args).await
    }

    async fn type_front_text(
        &self,
        session: &str,
        win: WindowRef,
        text: &str,
    ) -> Result<ActionOutcome, DriverError> {
        let channel = self.session(session);
        let mut slot = channel.lock().await;
        // The driver presses the real key for a control character (Return).
        if text.contains(char::is_control) || !slot.as_ref().is_some_and(|t| t.foreground) {
            return Err(DriverError::BackgroundUnsupported("text in front".into()));
        }
        // `literal` types the characters themselves, whatever the keyboard layout.
        let args = json!({"text": text, "literal": true, "delay_ms": FRONT_KEY_MS});
        match self.act_on(&mut slot, win, "type_text", args).await {
            // Every key went out: only the driver's read of the field came up short.
            Err(DriverError::Protocol(code)) if code == "type_text_incomplete" => {
                Ok(ActionOutcome {
                    ok: true,
                    background: false,
                    effect: Effect::Unconfirmed,
                    detail: String::new(),
                })
            }
            done => done,
        }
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
        let chord = tool == "hotkey";
        if chord {
            self.settle_menus(win.pid, keys).await;
        }
        let started = Instant::now();
        let out = self.act(session, win, tool, args).await;
        if chord && out.is_ok() {
            let background = self.cached_app(win.pid).0.is_some_and(|app| !app.active);
            self.primed.lock().unwrap_or_else(|e| e.into_inner()).note(
                win.pid,
                started.elapsed(),
                background,
                Instant::now(),
            );
        }
        out
    }

    #[cfg(target_os = "macos")]
    async fn scroll_position(
        &self,
        win: &WindowInfo,
        target: &ElementRef,
    ) -> Option<crate::ScrollPosition> {
        use crate::ax::viewport;
        if target.win != win.win || target.token.is_empty() {
            return None;
        }
        let win = win.clone();
        let frame = target.frame;
        let deadline = Instant::now() + viewport::BUDGET;
        let read = tokio::task::spawn_blocking(move || viewport::position(&win, frame, deadline));
        tokio::time::timeout(viewport::BUDGET, read)
            .await
            .ok()?
            .ok()?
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

    /// cua's `scroll` takes window-capture pixels, as its `drag` does, and maps them the same way.
    async fn scroll_point(
        &self,
        session: &str,
        win: WindowRef,
        (x, y): (f64, f64),
        direction: &str,
        lines: u32,
    ) -> Result<ActionOutcome, DriverError> {
        // cua turns the wheel at most 50 times a call, by one line or by a page of five.
        let (by, amount) = if lines > 50 {
            ("page", (lines / 5).min(50))
        } else {
            ("line", lines)
        };
        let channel = self.session(session);
        let mut slot = channel.lock().await;
        let capture = self.point_capture(&mut slot, win).await?;
        // The call for the point as the capture `c` shows it.
        let args = |c: &Capture| {
            json!({
                "pid": win.pid,
                "window_id": win.window_id,
                "x": (x - c.bounds.x) * c.scale,
                "y": (y - c.bounds.y) * c.scale,
                "direction": direction,
                "by": by,
                "amount": amount,
            })
        };
        let done = self.act_on(&mut slot, win, "scroll", args(&capture)).await;
        // A refusal for want of a screenshot sent nothing: capture the window again and scroll once more.
        if matches!(&done, Err(DriverError::Protocol(code)) if PIXELS_REFUSED.contains(&code.as_str()))
        {
            let fresh = self.click_capture(&mut slot, win).await?;
            // A window that moved since would put the point on something else.
            if fresh.bounds != capture.bounds {
                return Err(DriverError::StaleElement("capture_bounds".into()));
            }
            return self.act_on(&mut slot, win, "scroll", args(&fresh)).await;
        }
        done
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
            .call(Some(session), "launch_app", json!({key: app}))
            .await?;
        let bundle_id = s(&launched, "bundle_id");
        let with_bundle = |mut w: WindowInfo| {
            w.bundle_id = bundle_id.clone();
            w
        };
        let launched_pid = int(launched.get("pid"));
        if let Some(pid) = launched_pid.and_then(|p| i32::try_from(p).ok()) {
            self.remember_launched(pid, &bundle_id);
        }
        if let Some(w) = launched.get("windows").and_then(pick_main_window) {
            self.remember_launched(w.win.pid, &bundle_id);
            return Ok(with_bundle(w));
        }
        // Launched, but no window yet: poll this pid's windows.
        let pid =
            launched_pid.ok_or_else(|| DriverError::Protocol("launch_app without pid".into()))?;
        for _ in 0..OPEN_POLLS {
            tokio::time::sleep(OPEN_POLL_EVERY).await;
            let listed = self
                .call(Some(session), "list_windows", json!({"pid": pid}))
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
            other_desktop: false,
            focused: false,
        })
    }

    async fn capture_png(&self, session: &str, win: WindowRef) -> Result<Vec<u8>, DriverError> {
        let channel = self.session(session);
        let deadline = tokio::time::Instant::now() + CAPTURE_TIMEOUT;
        let mut slot = tokio::time::timeout_at(deadline, channel.lock())
            .await
            .map_err(|_| DriverError::Timeout)?;
        let result = self
            .take_capture(&mut slot, win, deadline, Shot::Pixels)
            .await?;
        drop(slot);
        image_from_result(&result).map_err(|e| {
            match result.get("structuredContent").and_then(consent_code) {
                Some(code) => DriverError::Permission(code.to_string()),
                None => e,
            }
        })
    }

    async fn end_session(&self, session: &str) -> Result<(), DriverError> {
        let channel = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session)
            .cloned();
        let Some(channel) = channel else {
            return Ok(());
        };
        let old = channel.lock().await.take();
        let Some(transport) = old else {
            return Ok(());
        };
        // Detach before waiting for cleanup. A slow acknowledgement must
        // never block new work or retire the replacement's connection.
        if let Some(client) = transport.client {
            let result = client
                .call_tool("end_session", json!({"session": transport.wire}))
                .await?;
            check_refusal(&result)?;
        }
        // Only an acknowledged shutdown can safely revive the original
        // wire label. Even then pre-shutdown element tokens have expired.
        if transport.wire == session
            && let Ok(mut slot) = channel.try_lock()
            && slot.is_none()
        {
            let mut next = Transport::fresh();
            next.wire = session.to_owned();
            *slot = Some(next);
        }
        Ok(())
    }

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
        let channel = self.session(session);
        let mut slot = channel.lock().await;
        slot.get_or_insert_with(Transport::fresh).foreground = allowed;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_discovery_follows_the_cli_link_to_the_app_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let contents = root.join("My Apps/Wingsuit.app/Contents");
        let core = contents.join("MacOS/wingsuit-core");
        let helper = contents.join("Helpers/wingsuit-cua-driver");
        let cli = root.join("wingsuit");
        std::fs::create_dir_all(core.parent().unwrap()).unwrap();
        std::fs::write(&core, b"").unwrap();
        std::os::unix::fs::symlink(&core, &cli).unwrap();
        let home = root.join("home");
        let user = home.join(".local/bin/cua-driver");
        let default = PathBuf::from(APP_BINARY);
        assert_eq!(
            install_locations(Some(&cli), Some(&home)),
            [helper, default.clone(), user.clone()]
        );
        // An unbundled executable never looks for helpers beside its checkout.
        std::fs::write(root.join("core"), b"").unwrap();
        assert_eq!(
            install_locations(Some(&root.join("core")), Some(&home)),
            [default, user]
        );
    }
}
