//! Choose what to observe across displays. This never launches an app or performs a
//! requested action. Only the leased window gets an AX read or a picture.
use super::*;
use crate::text::words;

/// Literal text to enter is never an app hint. Apostrophes inside words are
/// ordinary letters, including in a dictated “it’s in Dia”.
fn request_words(text: &str) -> String {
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
    words(&visible)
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
        let named = match cue {
            Some("in" | "on" | "use" | "using") => true,
            Some("to") => prefix.next() == Some("switch"),
            _ => false,
        };
        named && !matches!(prefix.next(), Some("not" | "don't" | "don’t" | "never"))
    })
}

fn terms(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.chars().count() >= 4)
        .map(str::to_lowercase)
        .filter(|s| {
            !matches!(
                s.as_str(),
                "this" | "that" | "with" | "from" | "have" | "your" | "what" | "window" | "screen"
            )
        })
        .collect()
}

fn relevance(w: &WindowInfo, goal: &HashSet<String>) -> usize {
    terms(&w.title).intersection(goal).count()
}

/// A first look, or a correction to the current look. The latest user words choose
/// the app. The whole task can distinguish documents in it ("the campaign" … "use Dia").
pub(crate) fn requested(
    ctx: &AgentCtx,
    windows: &[WindowInfo],
    latest: &str,
    goal: &str,
) -> Option<WindowInfo> {
    let request = request_words(latest);
    let frames = ctx.driver.display_frames();
    let wanted = wanted_screen(&frames, &request, windows);
    let blackout = ctx.cfg.blackout_list();
    let mut candidates = windows
        .iter()
        .filter(|w| w.on_screen && sysprompt::usable(w) && directed(&request, &w.app_name))
        .peekable();
    let first = candidates.peek().copied()?;
    let mut best = None;
    let mut score = None;
    let topic = terms(goal);
    for w in candidates {
        if w.bundle_id != first.bundle_id
            || w.app_name != first.app_name
            || !blackout.allows(&w.bundle_id)
        {
            return None;
        }
        if web::private_browser_window(w) {
            continue;
        }
        let rank = (
            wanted.is_some() && screen(&frames, w) == wanted,
            relevance(w, &topic),
            !w.title.trim().is_empty(),
            w.focused,
        );
        if score.is_none_or(|s| rank > s) {
            best = Some(w);
            score = Some(rank);
        }
    }
    best.cloned()
}

/// A straddling window belongs to the display showing most of it, in global points.
/// A desktop that isn't visible cannot be located on a physical display.
fn screen(frames: &[Rect], w: &WindowInfo) -> Option<usize> {
    if !w.on_screen || frames.len() < 2 {
        return None;
    }
    let r = w.frame;
    let mut area = 0.;
    let mut best = None;
    for (i, f) in frames.iter().enumerate() {
        let width = (r.x + r.w).min(f.x + f.w) - r.x.max(f.x);
        let height = (r.y + r.h).min(f.y + f.h) - r.y.max(f.y);
        if width > 0. && height > 0. && width * height > area {
            area = width * height;
            best = Some(i);
        }
    }
    best
}

fn label(frames: &[Rect], i: usize) -> String {
    if i == 0 {
        return "screen 1 (main)".into();
    }
    let (x, y) = frames[i].center();
    let (mx, my) = frames[0].center();
    let side = if (x - mx).abs() >= (y - my).abs() {
        if x < mx { "left of" } else { "right of" }
    } else if y < my {
        "above"
    } else {
        "below"
    };
    format!("screen {} ({side} main)", i + 1)
}

/// Directions refer to the physical arrangement, independent of which display
/// carries the menu bar. Only choose when one display fits the reference.
fn wanted_screen(frames: &[Rect], request: &str, windows: &[WindowInfo]) -> Option<usize> {
    if frames.len() < 2 {
        return None;
    }
    let request = format!(
        " {} ",
        request
            .replace("monitor", "screen")
            .replace("display", "screen")
    );
    let focused = windows
        .iter()
        .find(|w| w.focused)
        .and_then(|w| screen(frames, w));
    let mut matched = (0..frames.len()).filter(|&i| {
        let r = frames[i];
        request.contains(&format!(" screen {} ", i + 1))
            || (i == 0 && request.contains(" main screen "))
            || (i == 1 && request.contains(" second screen "))
            || (focused.is_some_and(|f| f != i) && request.contains(" other screen "))
            || (request.contains(" left screen ") && frames.iter().all(|f| r.x <= f.x))
            || (request.contains(" right screen ") && frames.iter().all(|f| r.x >= f.x))
    });
    let one = matched.next()?;
    matched.next().is_none().then_some(one)
}

struct Target {
    window: WindowInfo,
    screen: Option<usize>,
    rank: (bool, usize),
}

impl Target {
    fn matches(&self, live: &WindowInfo, frames: &[Rect]) -> bool {
        let w = &self.window;
        live.win == w.win
            && live.app_name == w.app_name
            && live.bundle_id == w.bundle_id
            && live.title == w.title
            && live.on_screen == w.on_screen
            && screen(frames, live) == self.screen
    }
}

/// The keys are exactly what the planner can copy into an open action. Keep the
/// identities local so reordering or closing windows cannot redirect that action.
#[derive(Default)]
pub(super) struct Choices {
    pub(super) here: Option<(usize, String)>,
    pub(super) lines: Vec<String>,
    targets: HashMap<String, Target>,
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
        let here = screen(&frames, current);
        let mut choices = Self {
            here: here.map(|i| (i + 1, label(&frames, i))),
            ..Self::default()
        };
        let blackout = ctx.cfg.blackout_list();
        let topic = terms(goal);
        let request = request_words(
            goal.rsplit_once(ADDITION)
                .map_or(goal, |(_, latest)| latest),
        );
        let wanted = wanted_screen(&frames, &request, windows);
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
            let screen = screen(&frames, w);
            let named = directed(&request, &w.app_name);
            let located = screen.is_some() && wanted == screen;
            let hits = relevance(w, &topic);
            let browser = ctx.driver.opens_web(&w.bundle_id);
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
        for ((_, located, hits), index, w, browser) in first.into_iter().chain(rest) {
            let mut line = other_window(w, typed, browser || page);
            let multiple =
                w.app_name == current.app_name || counts.get(&w.app_name).is_some_and(|n| *n > 1);
            if index.is_some() || page || (browser && (hits > 0 || multiple)) {
                let mut hint = format!("window {}", choices.targets.len() + 1);
                if let Some(i) = index {
                    hint.push_str(&format!(", {}", label(&frames, i)));
                }
                if hits > 0 && (browser || page) {
                    hint.push_str(", title matches goal");
                }
                line.push_str(&format!(" — [{hint}]"));
                choices.targets.insert(
                    line.to_lowercase(),
                    Target {
                        window: w.clone(),
                        screen: index,
                        rank: (located, hits),
                    },
                );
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

    /// An open by app name (including the compact models' app-only decision) can
    /// still identify a specific document. Preserve normal app opening on ties.
    fn preferred(&self, name: &str) -> Option<&Target> {
        let matches = self
            .targets
            .values()
            .filter(|t| t.window.on_screen && t.window.app_name.eq_ignore_ascii_case(name));
        let best = matches.clone().max_by_key(|t| t.rank)?;
        (best.rank != (false, 0) && matches.filter(|t| t.rank == best.rank).count() == 1)
            .then_some(best)
    }

    pub(super) async fn resolve(
        &self,
        ctx: &AgentCtx,
        said: &str,
    ) -> Result<Option<WindowInfo>, &'static str> {
        const STALE: &str =
            "That window choice changed. Check the new windows list before switching.";
        let text = said.trim().to_lowercase();
        let target = if text.contains("[window ") {
            self.targets.get(&text).ok_or(STALE)?
        } else if let Some(t) = self.preferred(&text) {
            t
        } else {
            return Ok(None);
        };
        let windows = ctx.driver.workable_windows().await.map_err(|_| STALE)?;
        let frames = ctx.driver.display_frames();
        windows
            .into_iter()
            .find(|v| {
                target.matches(v, &frames)
                    && sysprompt::usable(v)
                    && ctx.cfg.blackout_list().allows(&v.bundle_id)
                    && !web::private_browser_window(v)
            })
            .map(Some)
            .ok_or(STALE)
    }
}
