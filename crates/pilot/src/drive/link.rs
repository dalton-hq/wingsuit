//! An explicit link on a named HTTPS site. A title only narrows the windows we may inspect.
//! The browser's own address field must prove the site again at the commit point.
use super::{
    AgentCtx, Aim, DriveEnd, Goal, Intent, Phase, StepOutcome, copy, edit, step, sysprompt,
};
use crate::{
    config::PilotConfig,
    plan,
    skills::Selector,
    text,
    web::{Browser, WebRequest},
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::OnceLock,
};
use wingsuit_proto::screen::{ActionKind, Element, Rect, WindowInfo, WindowSnapshot};

pub(crate) const UNVERIFIED: &str = "I couldn't verify the page and target, so I didn't click.";

/// The top-level document and its controls only. A nested web area may
/// point at another origin even when the address in the toolbar matches.
pub(super) fn in_document(e: &Element) -> bool {
    e.path
        .split('/')
        .filter(|part| *part == "AXWebArea")
        .count()
        == 1
}

pub(super) fn current_link(el: &Element) -> bool {
    el.role == "AXLink" && el.value.as_deref() == Some("current")
}

/// The document can switch workspaces without changing its address. Keep
/// visible headings, active choices and short labels stable through a
/// preview, independent of button order, reflow, focus and token churn.
pub(super) fn active_context(snap: &WindowSnapshot) -> u64 {
    let mut markers = super::interactive::visible(snap)
        .filter(|e| {
            current_link(e)
                || e.role == "AXHeading"
                || (matches!(e.role.as_str(), "AXButton" | "AXRadioButton" | "AXCheckBox")
                    && matches!(e.value.as_deref(), Some("1" | "true")))
                || (e.role == "AXPopUpButton" && e.value.is_some())
        })
        .map(|e| (&e.role, &e.path, &e.label, &e.value))
        .collect::<Vec<_>>();
    markers.sort_unstable();
    let mut hash = DefaultHasher::new();
    markers.hash(&mut hash);
    super::workspace::text_context(snap).hash(&mut hash);
    hash.finish()
}

/// Retain the role the user asked for and pin the document seen before the
/// glide. Even a second valid redirect must not replace it under the cursor.
pub(crate) struct Control {
    label: String,
    role: Option<&'static str>,
    shown: OnceLock<Shown>,
}

struct Shown {
    address: String,
    role: String,
    path: String,
    frame: Rect,
}

fn usable(el: &Element, win: &WindowInfo) -> bool {
    let (x, y) = el.frame.center();
    in_document(el)
        && el.enabled
        && !el.secure
        && !el.token.is_empty()
        && el.frame.w > 0.
        && el.frame.h > 0.
        && win.frame.contains(x, y)
}

const CLICK: &[&str] = &["hit", "click", "follow", "press", "tap"];

impl Control {
    fn parse(words: &[&str], launching: bool) -> Option<Self> {
        let mut tail = words;
        while let ["and" | "then" | "please" | "just", rest @ ..] = tail {
            tail = rest;
        }
        let (verb, tail) = tail.split_first()?;
        if !CLICK.contains(verb) {
            return None;
        }
        let tail = tail.strip_prefix(&["on"]).unwrap_or(tail);
        let tail = tail.strip_prefix(&["the"]).unwrap_or(tail);
        let (name, role) = match tail {
            [name @ .., "link"] | [name @ .., "link", "thingy"] => (name, Some("AXLink")),
            [name @ .., "button"] => (name, Some("AXButton")),
            _ => (tail, None),
        };
        let name = name.join(" ");
        let quoted = [('"', '"'), ('“', '”'), ('‘', '’'), ('\'', '\'')]
            .into_iter()
            .find_map(|(left, right)| name.strip_prefix(left)?.strip_suffix(right));
        let label = quoted.unwrap_or(&name);
        if label.is_empty() || label.len() > 120 || plan::names_secret(label) {
            return None;
        }
        // Never drop a second instruction or finish an open-ended task
        // after its first click. An explicitly quoted label may contain "and".
        if quoted.is_none() && super::joined_clauses(label).is_some() {
            return None;
        }
        // A named link/button or quoted label is explicit. For a bare label
        // keep the shortcut to common navigation, leaving open-ended actions
        // such as "click Reply" with the planner.
        if launching
            && quoted.is_none()
            && role.is_none()
            && !matches!(
                label,
                "about"
                    | "about us"
                    | "blog"
                    | "contact"
                    | "contact us"
                    | "docs"
                    | "documentation"
                    | "features"
                    | "help"
                    | "home"
                    | "learn more"
                    | "more information"
                    | "pricing"
                    | "read more"
                    | "references"
                    | "support"
                    | "tutorials"
            )
        {
            return None;
        }
        Some(Self {
            label: label.into(),
            role,
            shown: OnceLock::new(),
        })
    }

    fn candidate<'a>(&self, snap: &'a WindowSnapshot) -> Result<Option<&'a Element>, &'static str> {
        let mut matches = snap.elements.iter().filter(|el| {
            matches!(el.role.as_str(), "AXLink" | "AXButton")
                && self.role.is_none_or(|r| r == el.role)
                && in_document(el)
                && el
                    .label
                    .split_whitespace()
                    .map(str::to_lowercase)
                    .eq(self.label.split_whitespace())
        });
        let only = matches.next();
        if matches.next().is_some() {
            return Err("I found more than one match on that page, so I didn't click.");
        }
        Ok(only)
    }

    fn target<'a>(&self, snap: &'a WindowSnapshot, address: &str) -> Option<&'a Element> {
        let el = self.candidate(snap).ok()??;
        // Tokens are reissued on snapshot. Bind the visible control instead
        // so a replacement or a layout shift can't move the click unseen.
        let shown = self.shown.get_or_init(|| Shown {
            address: address.into(),
            role: el.role.clone(),
            path: el.path.clone(),
            frame: el.frame,
        });
        (shown.address == address
            && shown.role == el.role
            && shown.path == el.path
            && shown.frame == el.frame)
            .then_some(el)
    }
}

/// Track the whole matching set, so even a control that moved into a
/// different copy's former position is rejected after the cursor preview.
pub(super) fn positions(snap: &WindowSnapshot, selector: &Selector) -> Vec<Rect> {
    snap.elements
        .iter()
        .filter(|el| selector.matches(el))
        .map(|el| el.frame)
        .collect()
}

pub(crate) enum Request {
    Named {
        host: String,
        control: Control,
    },
    Launch {
        page: WebRequest,
        control: Control,
    },
    /// The model selected a particular control on an explicitly requested
    /// page. Check both again after the cursor glide or countdown.
    Bound {
        page: WebRequest,
        selector: Selector,
        siblings: Vec<Rect>,
        frame: Rect,
        state: u64,
        correction: bool,
    },
    OnPage {
        page: WebRequest,
        selector: Selector,
    },
}

impl Request {
    pub(crate) fn parse(said: &str) -> Option<Self> {
        if !said
            .split_whitespace()
            .any(|w| CLICK.iter().any(|verb| w.eq_ignore_ascii_case(verb)))
            || plan::names_secret(said)
            || crate::teach::is_how_to(said)
        {
            return None;
        }
        if let Some(super::Launch {
            page: Some(page),
            follow_up,
            ..
        }) = super::launch_follow_up(said)
        {
            let follow_up = follow_up.to_lowercase();
            let words: Vec<_> = follow_up
                .trim_end_matches(['.', '?', '!'])
                .split_whitespace()
                .collect();
            return Some(Self::Launch {
                page,
                control: Control::parse(&words, true)?,
            });
        }
        let said = text::unfilled(said).to_lowercase();
        let words: Vec<_> = said
            .trim_end_matches(['.', '?', '!'])
            .split_whitespace()
            .collect();
        let words = words.strip_prefix(&["on"])?;
        let words = match words {
            ["the" | "this" | "that", rest @ ..] => rest,
            _ => words,
        };
        let click = words.iter().position(|w| CLICK.contains(w))?;
        let mut site = &words[..click];
        if let [rest @ .., "please" | "just"] = site {
            site = rest;
        }
        let site = site.join(" ");
        let site = site.trim_end_matches(',');
        let page = crate::web::parse(&format!("go to {site}"))?;
        let (host, "") = crate::web::https_parts(&page.url)? else {
            return None;
        };
        Some(Self::Named {
            host: host.into(),
            control: Control::parse(&words[click..], false)?,
        })
    }

    pub(crate) fn window(&self, windows: &[WindowInfo], cfg: &PilotConfig) -> Option<WindowInfo> {
        let Self::Named { host, .. } = self else {
            return None;
        };
        if !host
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        {
            return None;
        }
        let name = host
            .strip_prefix("www.")
            .unwrap_or(host)
            .split('.')
            .next()?;
        let allowed = cfg.blackout_list();
        let mut found = windows.iter().filter(|w| {
            w.on_screen
                && sysprompt::usable(w)
                && allowed.allows(&w.bundle_id)
                && Browser::from_bundle_id(&w.bundle_id).is_some()
                && w.title
                    .split(|c: char| !c.is_alphanumeric() && c != '-')
                    .any(|part| part.eq_ignore_ascii_case(name))
        });
        let first = found.next()?;
        found.next().is_none().then(|| first.clone())
    }

    /// After the URL is verified, a JS-rendered control can arrive later
    /// than the document. Never wait for ambiguity to go away on its own.
    pub(crate) fn waiting_for(&self, snap: &WindowSnapshot) -> Result<Option<&str>, &'static str> {
        let Self::Launch { control, .. } = self else {
            return Ok(None);
        };
        let ready = control
            .candidate(snap)?
            .is_some_and(|el| usable(el, &snap.info));
        Ok((!ready).then_some(control.label.as_str()))
    }

    pub(crate) fn target<'a>(
        &self,
        snap: &'a WindowSnapshot,
        win: &WindowInfo,
    ) -> Option<&'a Element> {
        // A cover can arrive during inference or the preview. Underlying
        // controls may still be enabled and clickable through Accessibility.
        // Only a separately verified dismissal can act on a covered page.
        if super::dismiss::obstructed(snap) {
            return None;
        }
        let el = match self {
            Self::Bound {
                page,
                selector,
                siblings,
                frame,
                state,
                ..
            } => {
                if !page.matches_exactly(snap, win)
                    || positions(snap, selector) != *siblings
                    || siblings.iter().filter(|r| r.intersects(frame)).count() != 1
                {
                    return None;
                }
                let el = snap
                    .elements
                    .iter()
                    .find(|el| selector.matches(el) && el.frame == *frame)?;
                // The planner never offers a reload. Check again here, even
                // if another identical link retained the old active marker.
                (!current_link(el)
                    && super::interactive::exposed(snap, el)
                    && super::interactive::target_state(snap, el) == *state)
                    .then_some(el)?
            }
            Self::OnPage { page, selector } => {
                if !page.matches_exactly(snap, win) {
                    return None;
                }
                selector.find_unique(snap)?
            }
            Self::Launch { page, control } => {
                control.target(snap, page.loaded_address(snap, win)?)?
            }
            Self::Named { host, control } => {
                // A link named only by label has no selector. Preserve the
                // stricter single-area requirement for that path.
                if snap
                    .elements
                    .iter()
                    .filter(|e| e.role == "AXWebArea")
                    .count()
                    != 1
                {
                    return None;
                }
                let address = crate::web::https_address(snap, win)?;
                if !crate::web::https_parts(address)?
                    .0
                    .eq_ignore_ascii_case(host)
                {
                    return None;
                }
                control.target(snap, address)?
            }
        };
        usable(el, win).then_some(el)
    }

    pub(super) async fn run(
        self,
        ctx: &AgentCtx,
        win: &WindowInfo,
        goal: &Goal,
        actions: &mut usize,
    ) -> DriveEnd {
        if ctx.cfg.drive.max_actions == 0 {
            return DriveEnd::Stopped(copy::DRIVE_BUDGET.into());
        }
        let (Self::Named { control, .. } | Self::Launch { control, .. }) = &self else {
            return DriveEnd::Stopped(UNVERIFIED.into());
        };
        if !edit::leased(ctx, win.win)
            || (matches!(self, Self::Named { .. })
                && self.window(std::slice::from_ref(win), &ctx.cfg).is_none())
        {
            return DriveEnd::Stopped(UNVERIFIED.into());
        }
        let intent = Intent {
            utterance: goal.utterance,
            text: control.label.clone(),
            phase: Phase::EndOfTurn,
            hint: Some(ActionKind::Click),
            dictation: None,
            keys: None,
        };
        let acted =
            step::drive_action(ctx, win, &intent, ActionKind::Click, Aim::Link(self), None).await;
        if acted.lost || acted.looped {
            return DriveEnd::Stopped(UNVERIFIED.into());
        }
        *actions += 1;
        match acted.stepped.out {
            StepOutcome::Done { .. } if !acted.stepped.verified => {
                DriveEnd::Stopped("I clicked but couldn't verify the change.".into())
            }
            out => DriveEnd::Ended(out),
        }
    }
}
