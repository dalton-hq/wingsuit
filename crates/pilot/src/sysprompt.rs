//! Windows that are never a place to work: macOS prompts (they are the user's to answer) and
//! the system's own chrome (the Dock, Control Center, Wingsuit itself).
//!
//! A macOS prompt is treated like a blackout app for actions: never a target, never a start
//! window for the task loop, never listed to a model by its title, never clicked. It can still
//! be mentioned as "a macOS prompt".

use wingsuit_proto::screen::{WindowInfo, WindowSnapshot};

/// Apps whose windows are macOS prompts: permission alerts, password sheets, Touch ID (pinned,
/// compared in any case).
pub const PROMPT_APPS: [&str; 5] = [
    "UserNotificationCenter",
    "SecurityAgent",
    "universalAccessAuthWarn",
    "CoreServicesUIAgent",
    "coreautha",
];
/// The same apps by bundle id, for a window whose name the driver left empty (pinned).
pub const PROMPT_BUNDLES: [&str; 5] = [
    "com.apple.UserNotificationCenter",
    "com.apple.SecurityAgent",
    "com.apple.accessibility.universalAccessAuthWarn",
    "com.apple.coreservices.uiagent",
    "com.apple.LocalAuthentication.UIAgent",
];
/// Apps whose windows are the system's own chrome or Wingsuit's, never an app window to act in
/// (pinned, any case).
pub const CHROME_APPS: [&str; 9] = [
    "Wingsuit",
    "Dock",
    "Control Center",
    "Notification Center",
    "SystemUIServer",
    "Window Server",
    "Spotlight",
    "TextInputMenuAgent",
    "WindowManager",
];
/// Wingsuit's own bundle id.
pub const OWN_BUNDLE: &str = "dev.wingsuit.app";
/// Buttons a prompt asking for access shows (pinned, any case).
const ALLOW_BUTTONS: [&str; 5] = [
    "allow",
    "don't allow",
    "always allow",
    "allow once",
    "allow while using app",
];
/// How a window refers to a macOS prompt when another window is listed to a model.
pub const PROMPT_MENTION: &str = "a macOS prompt";

/// Whether `w` is a macOS prompt: by its app or its bundle id.
pub fn is_prompt(w: &WindowInfo) -> bool {
    PROMPT_APPS
        .iter()
        .any(|a| a.eq_ignore_ascii_case(&w.app_name))
        || PROMPT_BUNDLES
            .iter()
            .any(|b| b.eq_ignore_ascii_case(&w.bundle_id))
}

/// Whether the window's text asks to "Allow" access: an Allow button and words about access.
/// Any app's window can be such a prompt (a browser's camera sheet), so it is read from what
/// the window shows, not who owns it.
pub fn asks_to_allow(snap: &WindowSnapshot) -> bool {
    let norm = |s: &str| s.trim().replace('’', "'").to_lowercase();
    let button = snap.elements.iter().any(|e| {
        e.role.to_lowercase().contains("button") && ALLOW_BUTTONS.contains(&norm(&e.label).as_str())
    });
    let about_access = std::iter::once(snap.info.title.as_str())
        .chain(
            snap.elements
                .iter()
                .flat_map(|e| std::iter::once(e.label.as_str()).chain(e.value.as_deref())),
        )
        .any(|t| {
            let t = norm(t);
            t.contains("access") || t.contains("would like to") || t.contains("requesting")
        });
    button && about_access
}

/// Whether `w` is the system's chrome or Wingsuit's own.
pub fn is_chrome(w: &WindowInfo) -> bool {
    w.bundle_id.eq_ignore_ascii_case(OWN_BUNDLE)
        || CHROME_APPS
            .iter()
            .any(|a| a.eq_ignore_ascii_case(&w.app_name))
}

/// A window to work in: on screen, neither a macOS prompt nor chrome. (Blackout is the
/// caller's: it depends on the user's list.)
pub fn usable(w: &WindowInfo) -> bool {
    w.on_screen && !is_prompt(w) && !is_chrome(w)
}

/// How a window's app is named to a model: a macOS prompt only as [`PROMPT_MENTION`].
pub fn mention(w: &WindowInfo) -> String {
    if is_prompt(w) {
        PROMPT_MENTION.to_string()
    } else {
        w.app_name.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_proto::screen::{Element, Rect, WindowRef};

    fn win(app: &str, bundle: &str) -> WindowInfo {
        WindowInfo {
            win: WindowRef {
                pid: 1,
                window_id: 1,
            },
            app_name: app.into(),
            bundle_id: bundle.into(),
            title: String::new(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 200.0,
            },
            on_screen: true,
            focused: true,
        }
    }

    fn el(role: &str, label: &str) -> Element {
        Element {
            selected: false,
            idx: 0,
            token: label.into(),
            role: role.into(),
            label: label.into(),
            value: None,
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
            },
            enabled: true,
            focused: false,
            path: String::new(),
            secure: false,
        }
    }

    #[test]
    fn every_prompt_app_is_a_prompt_in_any_case() {
        for app in PROMPT_APPS {
            assert!(is_prompt(&win(app, "")), "{app}");
            assert!(is_prompt(&win(&app.to_uppercase(), "")), "{app}");
            assert!(!usable(&win(app, "")), "{app}");
        }
        for bundle in PROMPT_BUNDLES {
            assert!(is_prompt(&win("", bundle)), "{bundle}");
        }
        assert!(!is_prompt(&win("Spotify", "com.spotify.client")));
        assert!(usable(&win("Spotify", "com.spotify.client")));
    }

    #[test]
    fn chrome_and_wingsuit_are_not_usable() {
        for app in CHROME_APPS {
            assert!(!usable(&win(app, "")), "{app}");
        }
        assert!(!usable(&win("Wingsuit Dev", OWN_BUNDLE)));
        let mut off = win("Notes", "com.apple.Notes");
        off.on_screen = false;
        assert!(!usable(&off));
    }

    /// The alert on screen during QA (2026-12-16): five elements, "Allow" and "Open System
    /// Settings", text about access to the screen.
    #[test]
    fn a_window_asking_to_allow_access_is_a_prompt() {
        let mut snap = WindowSnapshot {
            info: win("Safari", "com.apple.Safari"),
            elements: vec![
                el(
                    "AXStaticText",
                    "“Wingsuit” is requesting to bypass the system private window picker and directly access your screen and audio.",
                ),
                el("AXButton", "Allow"),
                el("AXButton", "Open System Settings"),
            ],
            t_ns: 0,
        };
        assert!(asks_to_allow(&snap));
        // An "Allow" button alone (a settings toggle row) is not a prompt.
        snap.elements.remove(0);
        assert!(!asks_to_allow(&snap));
        // Words about access with no Allow button are not either.
        let doc = WindowSnapshot {
            info: win("TextEdit", "com.apple.TextEdit"),
            elements: vec![el("AXStaticText", "Grant access to the shared folder")],
            t_ns: 0,
        };
        assert!(!asks_to_allow(&doc));
    }

    #[test]
    fn a_prompt_is_mentioned_but_never_by_name() {
        assert_eq!(mention(&win("UserNotificationCenter", "")), PROMPT_MENTION);
        assert_eq!(mention(&win("Spotify", "")), "Spotify");
    }
}
