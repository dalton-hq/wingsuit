//! The browser tab the loop works in, looked at before every turn. The agent works on whatever
//! page its own steps lead to, on any site. What the person puts in front of it is theirs: it is
//! never shown. A tab that can't be read ends no goal: the agent is told why, and goes on
//! elsewhere (another app, a file, an address).
use std::time::Duration;

use serde_json::json;
use tokio::time::sleep;
use wingsuit_proto::screen::{WindowInfo, WindowSnapshot};
use wingsuit_trace::names;

use super::{AgentCtx, DriveEnd, Goal, Observed, Scope, Verb, observation, observe};
use crate::copy;
use crate::web::{self, WebRequest};

/// How many more times a tab whose page can't be read is looked at, and how long it is given
/// each time: a page still loading shows no address yet, or the one before.
const LOOKS: u32 = 2;
const LOOK_WAIT: Duration = Duration::from_millis(500);
/// How many times the agent's own tab is reloaded when it shows no document, and how long the
/// page is given each time.
const RELOADS: u32 = 2;
const RELOAD_WAIT: Duration = Duration::from_millis(3000);
/// For how many turns after a step a page that changes is that step's doing: a sign-in that
/// answers late, a page that sends the tab on.
const FOLLOW: u8 = 3;

/// The browser's own tab buttons in a window: radio buttons outside any page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Tabs {
    count: usize,
    /// Which one is in front, when the browser tells it.
    front: Option<usize>,
}

impl Tabs {
    fn of(snap: &WindowSnapshot) -> Self {
        let buttons: Vec<bool> = snap
            .elements
            .iter()
            .filter(|e| e.role == "AXRadioButton" && !e.path.split('/').any(|p| p == "AXWebArea"))
            .map(|e| e.selected || e.value.as_deref() == Some("1"))
            .collect();
        let mut on = buttons.iter().enumerate().filter(|(_, on)| **on);
        let front = on.next().map(|(i, _)| i).filter(|_| on.next().is_none());
        Self {
            count: buttons.len(),
            front,
        }
    }
}

/// What the agent's own steps can have done to its tab since the last look.
#[derive(Debug, Default)]
pub(super) struct Moves {
    /// Turns left in which a page that changes is the agent's doing: [`FOLLOW`] right after a
    /// step.
    left: u8,
    /// The last batch pressed keys, which can pick another tab.
    keys: bool,
    /// The tabs as the last turn saw them.
    tabs: Option<Tabs>,
}

impl Moves {
    /// A new batch starts.
    pub(super) fn batch(&mut self) {
        self.left = self.left.saturating_sub(1);
        self.keys = false;
    }

    /// A step that can move the page ran.
    pub(super) fn step(&mut self, verb: Verb) {
        if !matches!(
            verb,
            Verb::Wait | Verb::Look | Verb::Find | Verb::Think | Verb::Scroll | Verb::File
        ) {
            self.left = FOLLOW;
            self.keys |= verb == Verb::Key;
        }
    }

    /// The person took the window for a while: a page that changed since is not a step's doing.
    pub(super) fn held(&mut self) {
        self.left = 0;
    }

    /// The loop is in another window.
    pub(super) fn window(&mut self) {
        self.tabs = None;
    }

    /// Whether the last step opened a tab: one more than before.
    fn opened_tab(&self, tabs: Tabs) -> bool {
        self.left == FOLLOW && self.tabs.is_some_and(|before| tabs.count > before.count)
    }

    /// Whether a tab that showed `was` and shows `now` is still the agent's: its own step took it
    /// there, or the page moved on by itself. A tab the person picked is theirs.
    fn ours(&self, was: &str, now: &str, tabs: Tabs) -> bool {
        let same_site = web::same_site(was, now);
        let grew = self.tabs.is_some_and(|before| before.count != tabs.count);
        let same_tab = self
            .tabs
            .filter(|before| before.count == tabs.count)
            .and_then(|before| Some(before.front? == tabs.front?));
        match (self.left, same_tab) {
            // A click picks no other tab: the person did. The agent's keys can.
            (FOLLOW, Some(false)) => self.keys,
            (FOLLOW, _) => true,
            (_, Some(false)) => false,
            (left, Some(true)) => left > 0 || same_site,
            (_, None) => same_site && !grew,
        }
    }
}

/// How the loop looks at the window this turn.
#[derive(Clone)]
pub(super) struct Looking {
    /// What the last `look` action saw, as text.
    pub(super) look: Option<String>,
    /// Whether the turn lists more of the window, after a setback.
    pub(super) wide: bool,
    /// Whether the screen's words are read even when the tree is full.
    pub(super) read_screen: bool,
    /// Whether the planner sees a thin window's picture instead of its words.
    pub(super) pictured: bool,
    /// Whether a page that can't be read is given time. Not again on the turns right after one.
    pub(super) patient: bool,
}

/// What this turn may work on.
pub(super) enum Sight {
    /// The page at this address. `note` tells the agent how its tab got there.
    Page {
        address: String,
        note: Option<String>,
    },
    /// Nothing of the tab: why, for the agent.
    Hidden(String),
}

/// Whether `win` itself, on screen, shows no page at all: its bars but no document. The title is
/// not asked: a crashed tab can take the browser's own.
pub(super) fn lost_document(snap: &WindowSnapshot, win: &WindowInfo) -> bool {
    web::checked_address(snap, &titled(win, snap)) == Err("document_missing")
}

/// `win` with the title it has now. A page's title changes as it loads, or with its own news
/// ("(1) Inbox"): its address says which page it is.
fn titled(win: &WindowInfo, snap: &WindowSnapshot) -> WindowInfo {
    let mut now = win.clone();
    if snap.info.win == win.win {
        now.title.clone_from(&snap.info.title);
    }
    now
}

/// What the browser window `win` shows the agent this turn. `pinned` is the page it worked on
/// last. `obs` is the turn's look at the window, replaced when it takes another one. `None` when
/// the person took the window over meanwhile: the loop starts the turn again.
///
/// A tab can lose its page under a step (Dia's "This tab needs to reload" after a page changed its
/// route in the background). Nothing on such a page can be lost, so it gets a moment, then the
/// browser's reload key, in the background, a bounded number of times.
#[allow(clippy::too_many_arguments)]
pub(super) async fn sight(
    ctx: &AgentCtx,
    ticket: &observation::Ticket,
    win: &mut WindowInfo,
    goal: &Goal,
    pinned: Option<&WebRequest>,
    obs: &mut Observed,
    looking: Looking,
    moves: &mut Moves,
) -> Result<Option<Sight>, DriveEnd> {
    let (mut looks, mut reloads) = (0, 0);
    loop {
        let now = titled(win, &obs.snap);
        let tabs = Tabs::of(&obs.snap);
        if let Some(address) = web::page_address(&obs.snap, &now).map(str::to_owned) {
            let note = match pinned {
                Some(page) if web::matches_destination(&page.url, &address) => None,
                Some(page) if moves.ours(&page.url, &address, tabs) => {
                    let place = web::place_name(&address);
                    if moves.opened_tab(tabs) {
                        Some(copy::drive_new_tab(&place))
                    } else {
                        (!web::same_site(&page.url, &address))
                            .then(|| copy::drive_tab_moved(&place))
                    }
                }
                Some(page) => {
                    return Ok(Some(Sight::Hidden(copy::drive_tab_switched(
                        web::plain_address(&page.url),
                    ))));
                }
                None => None,
            };
            moves.tabs = Some(tabs);
            *win = now;
            let note = match (reloads, note) {
                (0, note) => note,
                (_, None) => Some(copy::DRIVE_PAGE_RELOADED.to_owned()),
                (_, note) => note,
            };
            return Ok(Some(Sight::Page { address, note }));
        }
        let blank = lost_document(&obs.snap, win);
        // A tab with no page that is not the agent's own (a new one the person opened).
        let other = moves
            .tabs
            .is_some_and(|before| before != tabs && moves.left != FOLLOW);
        let wait = if !looking.patient || super::windowless(win) {
            None
        } else if looks < LOOKS {
            looks += 1;
            Some(LOOK_WAIT)
        } else if pinned.is_some() && blank && !other && reloads < RELOADS {
            reloads += 1;
            if !ticket.current(ctx)? {
                return Ok(None);
            }
            // A key that failed shows on the next look as a page still gone.
            let _ = ctx.driver.press_keys(&ctx.session, win.win, "cmd+r").await;
            Some(RELOAD_WAIT)
        } else {
            None
        };
        let Some(wait) = wait else {
            let why = match pinned {
                Some(page) if other => copy::drive_tab_switched(web::plain_address(&page.url)),
                Some(page) if blank => copy::drive_page_lost(web::plain_address(&page.url)),
                _ => copy::DRIVE_TAB_HIDDEN.to_owned(),
            };
            return Ok(Some(Sight::Hidden(why)));
        };
        sleep(wait).await;
        let read = observe(
            ctx,
            win,
            goal,
            looking.look.clone(),
            Scope::Page,
            looking.wide,
            looking.read_screen,
            looking.pictured,
            None,
        );
        match ticket.read_only(ctx, read).await? {
            Some(Ok(fresh)) => *obs = fresh,
            Some(Err(_)) => return Ok(Some(Sight::Hidden(copy::DRIVE_TAB_HIDDEN.to_owned()))),
            None => return Ok(None),
        }
        if reloads > 0 {
            ctx.tracer.mark(
                names::DRIVE_PAGE_RECOVER,
                Some(goal.utterance),
                Some(&ctx.name),
                json!({
                    "attempt": reloads,
                    "back": web::page_address(&obs.snap, &titled(win, &obs.snap)).is_some(),
                }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEWS: &str = "https://news.example/today";
    const NEWS_TWO: &str = "https://news.example/sport";
    const SHOP: &str = "https://shop.example/";

    fn tabs(count: usize, front: impl Into<Option<usize>>) -> Tabs {
        Tabs {
            count,
            front: front.into(),
        }
    }

    /// `turns` turns after `step` ran in a window whose tabs were `before`.
    fn after(step: Verb, turns: u32, before: impl Into<Option<Tabs>>) -> Moves {
        let mut moves = Moves {
            tabs: before.into(),
            ..Moves::default()
        };
        moves.step(step);
        for _ in 1..turns {
            moves.batch();
        }
        moves
    }

    #[test]
    fn the_agents_own_step_takes_its_tab_to_any_site() {
        for now in [tabs(2, 0), tabs(3, 2), tabs(2, None)] {
            assert!(after(Verb::Click, 1, tabs(2, 0)).ours(NEWS, SHOP, now));
        }
        // A browser that tells nothing of its tabs.
        assert!(after(Verb::Click, 1, None).ours(NEWS, SHOP, tabs(0, None)));
    }

    #[test]
    fn a_page_that_moves_on_a_little_later_is_still_the_agents() {
        assert!(after(Verb::Click, 3, tabs(2, 0)).ours(NEWS, SHOP, tabs(2, 0)));
        assert!(!after(Verb::Click, 9, tabs(2, 0)).ours(NEWS, SHOP, tabs(2, 0)));
        // Where the tabs can't be told apart, only another page of the same site is.
        assert!(!after(Verb::Click, 3, None).ours(NEWS, SHOP, tabs(0, None)));
        assert!(after(Verb::Click, 9, None).ours(NEWS, NEWS_TWO, tabs(0, None)));
    }

    #[test]
    fn a_tab_the_person_picked_is_theirs() {
        for turns in [1, 2, 9] {
            for to in [SHOP, NEWS_TWO] {
                assert!(!after(Verb::Click, turns, tabs(3, 0)).ours(NEWS, to, tabs(3, 2)));
            }
        }
        assert!(!after(Verb::Wait, 1, tabs(3, 0)).ours(NEWS, SHOP, tabs(4, 3)));
        // The agent's own keys can pick another tab.
        assert!(after(Verb::Key, 1, tabs(3, 0)).ours(NEWS, SHOP, tabs(3, 1)));
        assert!(!after(Verb::Key, 2, tabs(3, 0)).ours(NEWS, SHOP, tabs(3, 1)));
    }
}
