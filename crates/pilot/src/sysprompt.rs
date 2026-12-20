//! Windows that are never a place to work: macOS prompts (they are the user's to answer) and
//! the system's own chrome (the Dock, Control Center, Wingsuit itself).
//!
//! A macOS prompt is treated like a blackout app for actions: never a target, never a start
//! window for the task loop, never listed to a model by its title, never clicked. It can still
//! be mentioned as "a macOS prompt".

use wingsuit_proto::screen::WindowInfo;

/// Apps whose windows are macOS prompts: permission alerts, password sheets, Touch ID (pinned,
/// compared in any case).
pub const PROMPT_APPS: [&str; 6] = [
    "UserNotificationCenter",
    "CoreLocationAgent",
    "SecurityAgent",
    "universalAccessAuthWarn",
    "CoreServicesUIAgent",
    "coreautha",
];
/// The same apps by bundle id, for a window whose name the driver left empty (pinned).
pub const PROMPT_BUNDLES: [&str; 6] = [
    "com.apple.UserNotificationCenter",
    "com.apple.CoreLocationAgent",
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
/// The system's chrome by bundle id: macOS shows these names in the person's language.
pub const CHROME_BUNDLES: [&str; 8] = [
    "com.apple.dock",
    "com.apple.controlcenter",
    "com.apple.notificationcenterui",
    "com.apple.systemuiserver",
    "com.apple.Spotlight",
    "com.apple.TextInputMenuAgent",
    "com.apple.WindowManager",
    "com.apple.wallpaper.agent",
];
/// Wingsuit's own bundle id.
pub const OWN_BUNDLE: &str = "dev.wingsuit.app";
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

/// Whether `w` is the system's chrome or Wingsuit's own.
pub fn is_chrome(w: &WindowInfo) -> bool {
    w.bundle_id.eq_ignore_ascii_case(OWN_BUNDLE)
        || CHROME_BUNDLES
            .iter()
            .any(|b| b.eq_ignore_ascii_case(&w.bundle_id))
        || CHROME_APPS
            .iter()
            .any(|a| a.eq_ignore_ascii_case(&w.app_name))
}

/// A window to work in: one an agent can reach, neither a macOS prompt nor chrome. (Blackout is the
/// caller's: it depends on the user's list.)
pub fn usable(w: &WindowInfo) -> bool {
    w.workable() && !is_prompt(w) && !is_chrome(w)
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
    use wingsuit_proto::screen::{Rect, WindowRef};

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
            other_desktop: false,
            focused: true,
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

    /// The system's own parts are named in the person's language, so their bundle ids count too.
    #[test]
    fn chrome_is_known_by_bundle_id_in_any_language() {
        for (name, bundle) in [
            ("Kontrollzentrum", "com.apple.controlcenter"),
            ("Mitteilungszentrale", "com.apple.notificationcenterui"),
            ("Dock", "com.apple.dock"),
        ] {
            assert!(is_chrome(&win(name, bundle)), "{name}");
        }
        assert!(!is_chrome(&win("Finder", "com.apple.finder")));
    }

    #[test]
    fn a_prompt_is_mentioned_but_never_by_name() {
        assert_eq!(mention(&win("UserNotificationCenter", "")), PROMPT_MENTION);
        assert_eq!(mention(&win("Spotify", "")), "Spotify");
    }
}
