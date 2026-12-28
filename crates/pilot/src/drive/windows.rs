//! Choose what to observe across displays. This never launches an app or performs a
//! requested action. Only the leased window gets an AX read or a picture.
use super::*;
use crate::text::words;
use wingsuit_eyes::blackout::Blackout;
mod location;
use location::{Place, focused, label, location, number, screen, wanted_screen};

/// Literal text to enter is never an app hint. Apostrophes inside words are
/// ordinary letters, including in a dictated “it’s in Dia”.
pub(crate) fn request_words(text: &str) -> String {
    let mut visible = String::new();
    let mut close = None;
    for ch in text.chars() {
        if let Some(end) = close {
            if ch == end {
                close = None;
            }
            continue;
        }
        close = match ch {
            '“' => Some('”'),
            '‘' => Some('’'),
            '\'' if !visible.ends_with(char::is_alphanumeric) => Some(ch),
            '"' | '`' => Some(ch),
            _ => None,
        };
        visible.push(if close.is_some() { ' ' } else { ch });
    }
    // A negated name or the destination of a move cannot identify its
    // source. Apply this to title scoring as well as app and location cues.
    let mut moving = false;
    words(&visible)
        .split_whitespace()
        .take_while(|word| {
            moving |= matches!(*word, "move" | "copy" | "drag" | "transfer");
            !(matches!(*word, "not" | "don't" | "don’t" | "never") || (moving && *word == "to"))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A complete app name in the user's own words. Ignore quoted text to enter and
/// incidental mentions ("read my mail"). Leave ambiguous requests to the planner.
fn directed(request: &str, app: &str) -> bool {
    let name = words(app.split_once(" (").map_or(app, |(base, _)| base));
    if name.is_empty() {
        return false;
    }
    let phrase = format!(" {name} ");
    let padded = format!(" {request} ");
    padded.match_indices(&phrase).any(|(i, _)| {
        let before = &padded[..i];
        if before.is_empty() {
            return true;
        }
        let mut prefix = before.split_whitespace().rev();
        let mut cue = prefix.next();
        // “Use the Dia app” gives the same location as “use Dia”. Require
        // the suffix so ordinary phrases such as “in the mail” stay neutral.
        if cue == Some("the") && padded[i + phrase.len()..].starts_with("app ") {
            cue = prefix.next();
        }
        // “To my Reminders list” names the app that holds the list. “To my mail” may be any app.
        let mine = cue == Some("my") && !padded[i + phrase.len()..].trim().is_empty();
        if mine {
            cue = prefix.next();
        }
        let named = match cue {
            Some("in" | "on" | "use" | "using") => true,
            Some("to") if mine => true,
            Some("to") => prefix.next() == Some("switch"),
            _ => false,
        };
        named && !matches!(prefix.next(), Some("not" | "don't" | "don’t" | "never"))
    })
}

fn terms(text: &str) -> HashSet<String> {
    const COMMON: &[&str] = &[
        "this",
        "that",
        "with",
        "from",
        "have",
        "your",
        "what",
        "window",
        "screen",
        "monitor",
        "display",
        "desktop",
        "other",
        "another",
        "main",
        "left",
        "right",
        "upper",
        "lower",
        "second",
        "first",
        "third",
        "read",
        "open",
        "type",
        "using",
        "please",
        "summarize",
    ];
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.chars().count() >= 4)
        .map(str::to_lowercase)
        .filter(|s| !COMMON.contains(&s.as_str()))
        .collect()
}

/// A correction can supply the app while the initial request supplies the
/// document. Don't take title hints from a planner's question.
fn topic(goal: &str) -> HashSet<String> {
    goal.split(ADDITION)
        .flat_map(|part| part.split("\nThey answered: "))
        .flat_map(|part| {
            let user = part
                .split_once("\nYou asked: ")
                .map_or(part, |(user, _)| user);
            terms(&request_words(user))
        })
        .collect()
}

fn relevance(w: &WindowInfo, goal: &HashSet<String>) -> usize {
    terms(&w.title).intersection(goal).count()
}

/// A clarification is local to the controller's short-lived reply slot. Nothing
/// from a title or app name becomes part of the question (or the user's words).
#[derive(Clone, Default, PartialEq)]
pub struct WindowQuestion {
    choices: Vec<Target>,
}

impl std::fmt::Debug for WindowQuestion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowQuestion")
            .field("count", &self.choices.len())
            .finish()
    }
}

impl WindowQuestion {
    pub(crate) fn prompt(&self) -> &'static str {
        if self.choices.is_empty() {
            "I can’t locate that window. Which app and screen should I use?"
        } else {
            "Which window? Say the app, screen number, or part of its title."
        }
    }

    pub(crate) fn answer(
        &self,
        ctx: &AgentCtx,
        windows: &[WindowInfo],
        answer: &str,
    ) -> Result<Target, Self> {
        let mut request = request_words(answer);
        if self.choices.is_empty() {
            // With no verified alternatives, “screen 2” alone must not
            // silently substitute a different app for the missing one.
            if !windows.iter().any(|w| directed(&request, &w.app_name)) {
                return Err(Self::default());
            }
            return requested(ctx, windows, answer, answer)?.ok_or_else(Self::default);
        }
        // Resolve against the original alternatives. A closure or a change of
        // focus while the question is up must never break a tie on its own.
        let frames = ctx.driver.display_frames();
        if number(&request).is_some() {
            request = format!("screen {request}");
        }
        let source = request.split_whitespace().collect::<Vec<_>>();
        let place = location(&frames, &source, windows).map_err(|_| self.clone())?;
        let mut topic = terms(&request);
        let named = |w: &WindowInfo| directed(&request, &w.app_name);
        let by_app = windows.iter().any(named) || self.choices.iter().any(|t| named(&t.window));
        for t in &self.choices {
            if named(&t.window) {
                for word in terms(&t.window.app_name) {
                    topic.remove(&word);
                }
            }
        }
        let mut best = Best::default();
        for t in &self.choices {
            if (!by_app || named(&t.window)) && place.is_none_or(|p| t.was_at(p)) {
                best.consider(t.window.win, (false, relevance(&t.window, &topic)));
            }
        }
        let Some(target) = self
            .choices
            .iter()
            .find(|t| Some(t.window.win) == best.unique)
        else {
            return Err(self.clone());
        };
        // A new equally good match also makes the answer ambiguous. Don't
        // silently transfer it to a replacement, even with an identical title.
        let blackout = ctx.cfg.blackout_list();
        let required = relevance(&target.window, &topic);
        let mut live = windows.iter().filter(|w| {
            eligible(&blackout, w)
                && w.app_name == target.window.app_name
                && w.on_screen == target.window.on_screen
                && place.is_none_or(|p| p.matches(w, &frames))
                && relevance(w, &topic) >= required
        });
        let chosen = live.next().filter(|w| target.matches(w, &frames));
        if live.next().is_some() {
            return Err(Self::default());
        }
        chosen
            .map(|w| Target::new(&frames, w))
            .ok_or_else(Self::default)
    }
}

fn eligible(blackout: &Blackout, w: &WindowInfo) -> bool {
    sysprompt::usable(w)
        && !w.bundle_id.is_empty()
        && blackout.allows(&w.bundle_id)
        && !web::private_browser_window(w)
}

pub(crate) fn same_window(w: &WindowInfo, live: &WindowInfo) -> bool {
    live.win == w.win
        && live.app_name == w.app_name
        && live.bundle_id == w.bundle_id
        && live.title == w.title
}

/// No cue leaves the ordinary front-window planner in charge. A specific but
/// unresolved reference must never drop through to that default.
pub(crate) fn requested(
    ctx: &AgentCtx,
    windows: &[WindowInfo],
    latest: &str,
    goal: &str,
) -> Result<Option<Target>, WindowQuestion> {
    let request = request_words(latest);
    let source = request.split_whitespace().collect::<Vec<_>>();
    let frames = ctx.driver.display_frames();
    let place = location(&frames, &source, windows)?;
    let padded = format!(" {request} ");
    let names_window = |prefix: &str, w: &WindowInfo| {
        padded.contains(&format!(" {prefix} {} window ", words(&w.app_name)))
    };
    let mut names = windows.iter().filter(|w| {
        (place.is_some() || w.on_screen)
            && (directed(&request, &w.app_name)
                || names_window("the", w)
                || names_window("other", w))
    });
    let app = names.next();
    if let Some(first) = app
        && names.any(|w| w.app_name != first.app_name)
    {
        // A multi-app task needs the full planner.
        return Ok(None);
    }
    let other = padded.contains(" other window ") || app.is_some_and(|w| names_window("other", w));
    let blackout = ctx.cfg.blackout_list();
    if app.is_none()
        && place.is_none()
        && (padded.contains(" this window ") || padded.contains(" current window "))
    {
        return focused(windows)
            .filter(|w| eligible(&blackout, w))
            .map(|w| Some(Target::new(&frames, w)))
            .ok_or_else(WindowQuestion::default);
    }
    // Only an explicit document reference (“the budget window”) can
    // redirect an otherwise unscoped request by title alone.
    let document = source.windows(3).find_map(|triple| match triple {
        ["the", name, "window"]
            if !matches!(
                *name,
                "other" | "current" | "active" | "front" | "focused" | "same" | "first" | "new"
            ) && app.is_none_or(|w| words(&w.app_name) != *name) =>
        {
            Some(*name)
        }
        _ => None,
    });
    if app.is_none() && place.is_none() && !other && document.is_none() {
        return Ok(None);
    }
    if app.is_none()
        && source.windows(2).any(|pair| {
            matches!(pair[0], "in" | "use" | "using")
                && !matches!(pair[1], "the" | "this" | "that" | "my" | "a" | "your")
        })
    {
        // “Use Safari on screen 2” when only Mail is there.
        return Err(WindowQuestion::default());
    }
    let anchor = if other {
        Some(
            focused(windows)
                .filter(|w| eligible(&blackout, w))
                .ok_or_else(WindowQuestion::default)?,
        )
    } else {
        None
    };
    let app = app.or(anchor);
    let mut topic = topic(goal);
    if let Some(app) = app {
        for word in terms(&app.app_name) {
            topic.remove(&word);
        }
    }
    let mut candidates = Vec::new();
    for w in windows {
        if !eligible(&blackout, w)
            || document.is_some_and(|name| !terms(&w.title).contains(name))
            || app.is_some_and(|a| a.app_name != w.app_name)
            || anchor.is_some_and(|a| a.win == w.win || a.bundle_id != w.bundle_id)
            || !place.map_or(w.on_screen, |p| p.matches(w, &frames))
        {
            continue;
        }
        let hits = relevance(w, &topic);
        candidates.push((w, (hits, hits == 0 && w.focused && w.on_screen)));
    }
    let Some(best) = candidates.iter().map(|(_, rank)| *rank).max() else {
        return Err(WindowQuestion::default());
    };
    candidates.retain(|(_, rank)| *rank == best);
    if let [(win, _)] = candidates.as_slice() {
        return Ok(Some(if place.is_some() || other {
            Target::new(&frames, win)
        } else {
            Target::document((*win).clone())
        }));
    }
    let mut question = WindowQuestion::default();
    // Never make a tie look unique by truncating it. For a very crowded
    // desktop ask for a new explicit reference instead of retaining the list.
    if candidates.len() <= MAX_WINDOWS {
        question.choices = candidates
            .into_iter()
            .map(|(w, _)| Target::new(&frames, w))
            .collect();
    }
    Err(question)
}

/// The identity selected before waiting for a lease. Only a location-based
/// selection or a listed choice pins position. An app's document can move
/// between Spaces while the pilot waits for access.
#[derive(Clone, PartialEq)]
pub(crate) struct Target {
    pub(crate) window: WindowInfo,
    position: Option<Place>,
}

impl Target {
    pub(crate) fn document(window: WindowInfo) -> Self {
        Self {
            window,
            position: None,
        }
    }

    fn new(frames: &[Rect], w: &WindowInfo) -> Self {
        let position = if w.other_desktop {
            Place::OtherDesktop
        } else {
            screen(frames, w).map_or(Place::CurrentDesktop, |i| Place::Screen(i, frames[i]))
        };
        Self {
            window: w.clone(),
            position: Some(position),
        }
    }

    fn was_at(&self, place: Place) -> bool {
        match place {
            Place::Screen(..) => self.position == Some(place),
            Place::CurrentDesktop => self.window.on_screen,
            Place::OtherDesktop => self.window.other_desktop,
        }
    }

    pub(super) fn matches(&self, live: &WindowInfo, frames: &[Rect]) -> bool {
        same_window(&self.window, live) && self.position.is_none_or(|p| p.matches(live, frames))
    }
}

/// Keep the best evidence even on ties. A weaker match cannot break a tie.
#[derive(Default)]
struct Best {
    rank: Option<(bool, usize)>,
    unique: Option<WindowRef>,
}

impl Best {
    fn consider(&mut self, win: WindowRef, rank: (bool, usize)) {
        if Some(rank) > self.rank {
            self.rank = Some(rank);
            self.unique = Some(win);
        } else if Some(rank) == self.rank {
            self.unique = None;
        }
    }
}

/// The keys are exactly what the planner can copy into an open action. Keep the
/// identities local so reordering or closing windows cannot redirect that action.
pub(super) struct Choices {
    pub(super) here: Option<(usize, String)>,
    pub(super) lines: Vec<String>,
    targets: HashMap<String, Target>,
    best: HashMap<String, Best>,
    current: WindowRef,
    request: String,
    topic: HashSet<String>,
}

impl Choices {
    pub(super) fn new(
        ctx: &AgentCtx,
        current: &WindowInfo,
        windows: &[WindowInfo],
        goal: &str,
        typed: &[String],
        page: bool,
    ) -> Self {
        let frames = ctx.driver.display_frames();
        let here = screen(&frames, current).filter(|_| frames.len() > 1);
        let blackout = ctx.cfg.blackout_list();
        let latest = goal
            .rsplit_once(ADDITION)
            .map_or(goal, |(_, latest)| latest);
        let request = request_words(
            latest
                .rsplit_once("\nThey answered: ")
                .map_or(latest, |(_, answer)| answer),
        );
        let wanted = wanted_screen(&frames, &request, windows);
        let mut choices = Self {
            here: here.map(|i| (i + 1, label(&frames, i))),
            lines: Vec::new(),
            targets: HashMap::new(),
            best: HashMap::new(),
            current: current.win,
            request,
            topic: topic(goal),
        };
        let mut counts = HashMap::new();
        let mut rows = Vec::new();
        for w in windows {
            if w.win == current.win
                || !w.workable()
                || !blackout.allows(&w.bundle_id)
                || sysprompt::is_chrome(w)
                || web::private_browser_window(w)
            {
                continue;
            }
            if sysprompt::is_prompt(w) {
                if !page {
                    rows.push(((false, false, 0), None, w, false));
                }
                continue;
            }
            let screen = screen(&frames, w).filter(|_| frames.len() > 1);
            let named = directed(&choices.request, &w.app_name);
            let located = screen.is_some() && wanted == screen;
            let hits = relevance(w, &choices.topic);
            let browser = ctx.driver.opens_web(&w.bundle_id);
            // Compute uniqueness before limiting the prompt to MAX_WINDOWS.
            // Only a visible, individually listed choice can win an app-only open.
            if w.on_screen && (located || hits > 0) && (page || browser || frames.len() > 1) {
                choices
                    .best
                    .entry(w.app_name.to_lowercase())
                    .or_default()
                    .consider(w.win, (located, hits));
            }
            let same_browser = browser && w.bundle_id == current.bundle_id;
            // Page observations contain no other document text or titles. On a
            // single display omit unrelated apps as well.
            if page
                && !same_browser
                && !named
                && !located
                && hits == 0
                && (screen.is_none() || screen == here)
            {
                continue;
            }
            *counts.entry(&w.app_name).or_insert(0) += 1;
            rows.push(((named, located, hits), screen, w, browser));
        }
        // A screen full of documents in front must not crowd another display
        // out of the bounded list. Keep the best match on every display first.
        rows.sort_by_key(|r| std::cmp::Reverse(r.0));
        let mut seen = HashSet::new();
        let (first, rest): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .partition(|r| r.1.is_some_and(|i| seen.insert(i)));
        for ((_, _, hits), index, w, browser) in first.into_iter().chain(rest) {
            let mut line = other_window(w, typed, browser || page);
            let multiple =
                w.app_name == current.app_name || counts.get(&w.app_name).is_some_and(|n| *n > 1);
            // A shortened document title cannot identify the original window by itself.
            let shortened = !browser && w.title.trim().chars().count() > WINDOW_TITLE_CHARS;
            if index.is_some() || page || shortened || (browser && (hits > 0 || multiple)) {
                let mut hint = format!("window {}", choices.targets.len() + 1);
                if let Some(i) = index {
                    hint.push_str(&format!(", {}", label(&frames, i)));
                }
                if hits > 0 && (browser || page) {
                    hint.push_str(", title matches goal");
                }
                line.push_str(&format!(" — [{hint}]"));
                choices
                    .targets
                    .insert(line.to_lowercase(), Target::new(&frames, w));
            }
            if !choices.lines.contains(&line) {
                choices.lines.push(line);
            }
            if choices.lines.len() == MAX_WINDOWS {
                break;
            }
        }
        choices
    }

    pub(super) async fn resolve(
        &self,
        ctx: &AgentCtx,
        said: &str,
    ) -> Result<Option<WindowInfo>, &'static str> {
        const STALE: &str =
            "That window choice changed. Check the new windows list before switching.";
        let text = said.trim().to_lowercase();
        let exact = text.contains("[window ");
        let target = if exact {
            self.targets.get(&text).ok_or(STALE)?
        } else if let Some(best) = self.best.get(&text) {
            self.targets
                .values()
                .find(|t| Some(t.window.win) == best.unique)
                .ok_or("The app name alone is ambiguous. Use the exact listed window or ask which document.")?
        } else {
            return Ok(listed_window(ctx, Some(self.current), said).await);
        };
        let windows = ctx.driver.workable_windows().await.map_err(|_| STALE)?;
        let frames = ctx.driver.display_frames();
        let blackout = ctx.cfg.blackout_list();
        let allowed = |v: &WindowInfo| eligible(&blackout, v);
        if !exact {
            // A new or renamed peer can invalidate the inference even if the
            // original target is still there. Never switch to its replacement.
            let wanted = wanted_screen(&frames, &self.request, &windows);
            let mut best = Best::default();
            for w in &windows {
                if w.win != self.current
                    && w.on_screen
                    && w.app_name.to_lowercase() == text
                    && allowed(w)
                {
                    let located = wanted.is_some() && screen(&frames, w) == wanted;
                    best.consider(w.win, (located, relevance(w, &self.topic)));
                }
            }
            if best.unique != Some(target.window.win) {
                return Err(STALE);
            }
        }
        windows
            .into_iter()
            .find(|v| target.matches(v, &frames) && allowed(v))
            .map(Some)
            .ok_or(STALE)
    }
}

#[cfg(test)]
mod tests {
    use super::directed;

    #[test]
    fn a_request_names_its_app_and_an_incidental_mention_does_not() {
        for (request, app) in [
            ("add milk to my reminders list", "Reminders"),
            ("find the invoice in my mail folder", "Mail"),
            ("switch to mail", "Mail"),
            ("use the mail app", "Mail"),
        ] {
            assert!(directed(request, app), "{request}");
        }
        for (request, app) in [
            ("read my mail", "Mail"),
            ("send it to my mail", "Mail"),
            ("add milk to reminders", "Reminders"),
        ] {
            assert!(!directed(request, app), "{request}");
        }
    }
}
