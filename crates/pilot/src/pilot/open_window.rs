//! A request about a window that is already open goes to the planner in that
//! window. The windows on screen decide it, never a list of phrasings: a
//! request names a window by the core of its title ("nyt wordle" names
//! "Wordle — The New York Times"), or points at the front browser tab
//! ("this tab"). Exact commands keep their fast paths, and a window Wingsuit
//! may not use is never read.
use super::*;

/// Why the window a request names may not be used.
enum Unusable {
    /// More than one window fits and none of them is in front.
    Ambiguous,
    Blocked(String),
}

impl Turn {
    /// Runs the planner in the open window the request names. False when it
    /// names none, so the request takes its usual path.
    pub(super) async fn open_window_goal(&self) -> bool {
        if self.ctx.llm.is_none() || exact_command(&self.text) {
            return false;
        }
        let windows = match list_windows(&self.shared, self.cancel()).await {
            Ok(windows) => windows,
            Err(None) => return true,
            Err(Some(_)) => return false,
        };
        let Some(found) = named_window(&self.text, &windows, &self.cfg) else {
            return false;
        };
        // A request that also names another app is split or launched on the
        // usual path: one window's planner never takes the others' work.
        let mut apps = tokio::select! {
            biased;
            () = self.cancel().cancelled() => return true,
            apps = self.ctx.driver.list_apps() => apps.unwrap_or_default(),
        };
        apps.extend(windows.iter().map(|w| w.app_name.clone()));
        if let Ok(win) = &found
            && names_other_app(&self.text, &apps, win)
        {
            return false;
        }
        if self.gated && !self.addressed_by_voice(&[]).await {
            return true;
        }
        self.ctx.tracer.mark(
            names::DECIDE_RULE,
            Some(self.utterance),
            Some(self.name()),
            json!({"rule": "open_window"}),
        );
        let out = match found {
            Ok(win) => self.drive_goal(self.text.clone(), Some(win)).await,
            Err(Unusable::Ambiguous) => self.drive_goal(self.text.clone(), None).await,
            Err(Unusable::Blocked(why)) => self.drive_blocked(why),
        };
        self.finish(Some(&out));
        true
    }
}

/// Words with a path of their own: a page to open, a named file or document
/// (read and verified on its own path), a scroll, a how-to question, or words
/// to type.
fn exact_command(text: &str) -> bool {
    let said = wingsuit_eyes::text::words(text);
    let first = said
        .iter()
        .map(String::as_str)
        .find(|w| !matches!(*w, "please" | "can" | "could" | "you" | "just" | "now"));
    web::parse(text).is_some()
        || names_source(text)
        || drive::web_target(text).is_some()
        || step::scroll::parse(text).is_some()
        || crate::teach::is_how_to(text)
        || plan::names_secret(text)
        || matches!(
            first,
            Some("type" | "write" | "dictate" | "paste" | "say" | "insert")
        )
}

/// The on-screen window the request names by its title, or the front browser
/// tab it points at. The focused window wins a tie.
fn named_window(
    text: &str,
    windows: &[WindowInfo],
    cfg: &PilotConfig,
) -> Option<Result<WindowInfo, Unusable>> {
    use wingsuit_eyes::text::words as tokens;
    let said = tokens(text);
    // An edit followed by a launch is checked and run on its own path.
    if native_launch::after_edit(text).is_some() {
        return None;
    }
    // A plain launch of a running app keeps the launch path.
    if let Some(app) = native_launch::request(text)
        && drive::joined_clauses(text).is_none()
        && windows
            .iter()
            .any(|w| w.app_name.eq_ignore_ascii_case(&app))
    {
        return None;
    }
    let on_screen = || windows.iter().filter(|w| w.on_screen);
    // A title that is only the app's name ("Notes") is a mention of the app,
    // which the usual routing handles.
    let mut named: Vec<&WindowInfo> = on_screen()
        .filter(|w| tokens(title_core(&w.title)) != tokens(&w.app_name))
        .filter(|w| titled(&w.title, &said))
        .collect();
    if named.is_empty() {
        let tab = said.windows(2).any(|pair| {
            matches!(pair[0].as_str(), "this" | "current" | "active")
                && matches!(pair[1].as_str(), "tab" | "page" | "site" | "website")
        });
        let front = on_screen()
            .filter(|w| w.focused && web::Browser::from_bundle_id(&w.bundle_id).is_some());
        if tab {
            named.extend(front);
        }
    }
    let win = match named.as_slice() {
        [] => return None,
        [one] => *one,
        many => match many.iter().find(|w| w.focused) {
            Some(front) => *front,
            None => return Some(Err(Unusable::Ambiguous)),
        },
    };
    if task_input::eligible(win, cfg) {
        return Some(Ok(win.clone()));
    }
    let why = if !cfg.blackout_list().allows(&win.bundle_id) {
        copy::blackout(&win.app_name)
    } else if sysprompt::is_prompt(win) {
        copy::MACOS_PROMPT.to_string()
    } else {
        "I don't work in private windows or on private pages.".to_string()
    };
    Some(Err(Unusable::Blocked(why)))
}

/// Whether the request names an app other than the one `win` belongs to.
fn names_other_app(text: &str, apps: &[String], win: &WindowInfo) -> bool {
    let request = crate::spans::command_shape(text);
    apps.iter()
        .filter(|app| !app.trim().is_empty() && !app.eq_ignore_ascii_case(&win.app_name))
        .any(|app| step::app_named_in(std::slice::from_ref(app), &request).is_some())
}

/// A window title without the site or app name after a separator, and without a count of
/// unread items in front: "(36) Tango | LinkedIn" is "Tango".
fn title_core(title: &str) -> &str {
    let core = [" — ", " – ", " - ", " · ", " | "]
        .iter()
        .fold(title, |t, sep| t.split(sep).next().unwrap_or(t));
    core.strip_prefix('(')
        .and_then(|rest| rest.split_once(") "))
        .filter(|(count, _)| {
            let digits = count.strip_suffix('+').unwrap_or(count);
            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        })
        .map_or(core, |(_, name)| name)
}

/// Whether the request's words contain the core of a window title: the part
/// before the site or app name, without a file extension.
pub(super) fn titled(title: &str, said: &[String]) -> bool {
    use wingsuit_eyes::text::words as tokens;
    let core = title_core(title);
    let stem = match core.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && (1..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            stem
        }
        _ => core,
    };
    let t = tokens(stem);
    !t.is_empty()
        && t.iter().map(String::len).sum::<usize>() >= TITLE_MIN_CHARS
        && said.windows(t.len()).any(|s| s == t.as_slice())
}
