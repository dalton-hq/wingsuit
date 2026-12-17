//! Local, single-step wheel commands. No guessing a direction, app or pane.
use super::{AgentCtx, Target, app_names, browser_window, copy, sysprompt, verify};
use crate::{files, text};
use wingsuit_proto::screen::{Element, WindowInfo, WindowSnapshot};

/// Direction alone cannot attribute a movement to a wheel with a lost
/// receipt. Keep the same native view, lease and uninterrupted interval from
/// before sampling the initial position through the final read.
pub(super) struct ReceiptGuard {
    gate: tokio::sync::watch::Receiver<bool>,
    lease: u64,
    revision: u64,
}

impl ReceiptGuard {
    pub(super) fn watch(ctx: &AgentCtx, win: &WindowInfo) -> Option<Self> {
        if browser_window(win) || win.title.is_empty() || !sysprompt::usable(win) {
            return None;
        }
        let gate = ctx.gate.watch();
        if *gate.borrow() {
            return None;
        }
        let leases = ctx.leases.lock().unwrap_or_else(|e| e.into_inner());
        if leases.holder(win.win).as_deref() != Some(ctx.name.as_str()) {
            return None;
        }
        Some(Self {
            gate,
            lease: leases.generation(win.win)?,
            revision: leases.viewport(win.win),
        })
    }

    pub(super) fn intact(&self, ctx: &AgentCtx, win: &WindowInfo) -> bool {
        let leases = ctx.leases.lock().unwrap_or_else(|e| e.into_inner());
        let paused = self.gate.borrow();
        !ctx.cancel.is_cancelled()
            && !*paused
            && !paused.has_changed()
            && leases.holder(win.win).as_deref() == Some(ctx.name.as_str())
            && leases.generation(win.win) == Some(self.lease)
            && leases.viewport(win.win) == self.revision
    }
}

/// A fresh session changes element tokens, and a tall text body can slide
/// vertically when scrolled. Rebind locally without using a token for input.
pub(super) fn same_view(
    win: &WindowInfo,
    before: &WindowSnapshot,
    after: &WindowSnapshot,
    sent: &Target,
) -> bool {
    fn view<'a>(win: &WindowInfo, snap: &'a WindowSnapshot) -> Option<&'a Element> {
        let picked = target(win, snap)?.element?;
        let mut matches = snap.elements.iter().filter(|e| e.token == picked.token);
        let el = matches.next()?;
        (matches.next().is_none()
            && matches!(el.role.as_str(), "AXTextArea" | "AXScrollArea")
            && !el.path.split('/').any(|part| part == "AXWebArea"))
        .then_some(el)
    }
    let (Some(old), Some(new), Some(sent)) =
        (view(win, before), view(win, after), sent.element.as_ref())
    else {
        return false;
    };
    old.token == sent.token
        && before.t_ns < after.t_ns
        && before.info.frame == after.info.frame
        && old.role == new.role
        && old.path == new.path
        && old.label == new.label
        && old.value == new.value
        && old.frame.x == new.frame.x
        && old.frame.w == new.frame.w
        && old.frame.h == new.frame.h
        && (old.role == "AXTextArea" || old.frame.y == new.frame.y)
}

#[derive(Debug, PartialEq)]
pub(crate) struct Request {
    pub(super) up: bool,
    app: Option<String>,
}

fn current(words: &[&str]) -> bool {
    let words = match words {
        ["the" | "this" | "my", rest @ ..] => rest,
        _ => words,
    };
    matches!(
        words,
        ["page" | "window" | "document" | "app" | "tab"]
            | [
                "current" | "active" | "focused",
                "page" | "window" | "document" | "app" | "tab"
            ]
    )
}

fn amount<'a>(words: &'a [&str]) -> &'a [&'a str] {
    match words {
        [rest @ .., "a", "little", "bit", "more"]
        | [rest @ .., "a", "little" | "bit", "more"]
        | [rest @ .., "some", "more"]
        | [rest @ .., "more"]
        | [rest @ .., "a", "little", "bit"]
        | [rest @ .., "a", "little" | "bit" | "notch"]
        | [rest @ .., "slightly"] => rest,
        _ => words,
    }
}

/// Only a single direction and an optional destination. Leave quantities, endpoints,
/// dependent steps, dictation and questions to the normal planner.
pub(crate) fn parse(said: &str) -> Option<Request> {
    if !said.split_whitespace().any(|w| {
        w.trim_matches(|c: char| !c.is_alphanumeric())
            .eq_ignore_ascii_case("scroll")
    }) {
        return None;
    }
    let bare = text::words(&text::unfilled(said));
    let words: Vec<_> = bare.split_whitespace().collect();
    if words.iter().any(|w| {
        matches!(
            *w,
            "and" | "then" | "until" | "to" | "if" | "or" | "not" | "don't" | "never" | "but"
        )
    }) {
        return None;
    }
    let verb = words.iter().position(|w| *w == "scroll")?;
    let before = match &words[..verb] {
        [] | ["just"] => None,
        ["in" | "on" | "inside", app @ ..] if !app.is_empty() => Some(app),
        _ => return None,
    };
    let rest = amount(&words[verb + 1..]);
    let dir = rest.iter().position(|w| {
        matches!(
            *w,
            "up" | "upward" | "upwards" | "down" | "downward" | "downwards"
        )
    })?;
    let object = amount(&rest[..dir]);
    let object = object.strip_suffix(&["back"]).unwrap_or(object);
    let tail = &rest[dir + 1..];
    let before_app = tail
        .iter()
        .position(|w| matches!(*w, "in" | "on" | "inside"))
        .unwrap_or(0);
    if !amount(&tail[..before_app]).is_empty() {
        return None;
    }
    let after = match &tail[before_app..] {
        [] | ["here"] => None,
        ["in" | "on" | "inside", app @ ..] if !app.is_empty() => Some(app),
        _ => return None,
    };
    let named_object = !object.is_empty() && object != ["it"] && !current(object);
    let target = match (before, named_object, after) {
        (None, false, None) => None,
        (Some(app), false, None) | (None, false, Some(app)) => Some(app),
        (None, true, None) => Some(object),
        _ => return None,
    };
    let app = match target {
        Some(name) if !current(name) => {
            if name.len() > 5
                || name.iter().any(|w| {
                    matches!(
                        *w,
                        "scroll" | "up" | "down" | "in" | "on" | "twice" | "through"
                    )
                })
                || matches!(name, [_, .., "lines" | "pages"])
            {
                return None;
            }
            let name = name.strip_prefix(&["the"]).unwrap_or(name);
            let name = match name {
                [rest @ .., "app" | "window"] => rest,
                _ => name,
            };
            if name.is_empty() {
                return None;
            }
            let name = name.join(" ");
            Some(files::known_app(&name).map_or(name, |app| app.to_lowercase()))
        }
        _ => None,
    };
    Some(Request {
        up: rest[dir].starts_with("up"),
        app,
    })
}

impl Request {
    fn matches(&self, win: &WindowInfo) -> bool {
        self.app.as_ref().is_none_or(|name| {
            (win.app_name.eq_ignore_ascii_case(name) || app_names(&win.app_name).contains(name))
                && files::bundle_id(name)
                    .is_none_or(|bundle| bundle.eq_ignore_ascii_case(&win.bundle_id))
        })
    }

    /// Adding the current app's name or polite words at the end of a partial
    /// doesn't request another wheel event.
    pub(crate) fn already_fired(&self, partial: &str, win: &WindowInfo) -> bool {
        self.matches(win) && parse(partial).is_some_and(|earlier| earlier.up == self.up)
    }

    /// A named but missing, minimized or ambiguous app never falls through to another
    /// window. The step checks blackout before it reads the selected window.
    pub(crate) fn window<'a>(&self, windows: &'a [WindowInfo]) -> Result<&'a WindowInfo, String> {
        let visible = || {
            windows
                .iter()
                .filter(|w| self.matches(w) && sysprompt::usable(w))
        };
        if self.app.is_none() && windows.iter().any(|w| w.focused && sysprompt::is_prompt(w)) {
            return Err(copy::MACOS_PROMPT.into());
        }
        let mut focused = visible().filter(|w| w.focused);
        if let Some(w) = focused.next()
            && focused.next().is_none()
        {
            return Ok(w);
        }
        let mut candidates = visible();
        match (candidates.next(), candidates.next()) {
            (Some(w), None) => Ok(w),
            (None, _) => Err(self
                .app
                .as_deref()
                .map_or_else(|| copy::WHICH_WINDOW.into(), copy::no_window)),
            _ => Err(copy::WHICH_WINDOW.into()),
        }
    }
}

/// Scrollable content only. A toolbar, nested web frame or arbitrary button is
/// never a substitute for the document, even if it is the only visible control.
pub(super) fn target(win: &WindowInfo, snap: &WindowSnapshot) -> Option<Target> {
    if win.win != snap.info.win
        || win.bundle_id != snap.info.bundle_id
        || win.title != snap.info.title
        || !sysprompt::usable(&snap.info)
    {
        return None;
    }
    let usable = |el: &&Element| {
        // A long AXTextArea's centre can be many screens away. Only the visible
        // intersection needs room for a preview. The action uses its AX token.
        let f = el.frame;
        let w = snap.info.frame;
        let width = (f.x + f.w).min(w.x + w.w) - f.x.max(w.x);
        let height = (f.y + f.h).min(w.y + w.h) - f.y.max(w.y);
        matches!(
            el.role.as_str(),
            "AXScrollArea" | "AXWebArea" | "AXTextArea" | "AXList" | "AXTable" | "AXOutline"
        ) && el.enabled
            && !verify::is_secure(el)
            && !el.token.is_empty()
            && [f.x, f.y, f.w, f.h].into_iter().all(f64::is_finite)
            && width >= 8.
            && height >= 8.
            && !el
                .path
                .split('/')
                .any(|p| matches!(p, "AXToolbar" | "AXMenuBar"))
            && el.path.split('/').filter(|p| *p == "AXWebArea").count() <= 1
    };
    let mut candidates: Vec<_> = snap.elements.iter().filter(usable).collect();
    // A browser's sidebar may be a scroll area too. Prefer an explicit document
    // and its own controls over unrelated browser chrome.
    if candidates.iter().any(|el| el.role == "AXWebArea") {
        candidates
            .retain(|el| el.role == "AXWebArea" || el.path.split('/').any(|p| p == "AXWebArea"));
    }
    let focused: Vec<_> = candidates.iter().copied().filter(|el| el.focused).collect();
    let areas: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|el| el.role == "AXScrollArea")
        .collect();
    let picked = match (focused.as_slice(), areas.as_slice(), candidates.as_slice()) {
        ([el], _, _) | ([], [el], _) | ([], [], [el]) => *el,
        _ => return None,
    };
    Some(Target::element(0, win.win, picked))
}
