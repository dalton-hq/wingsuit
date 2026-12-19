//! The person's own mouse, lent to Wingsuit window by window on their yes.
//!
//! A yes lends it for that window to every agent working there, and to the requests after the
//! one it was asked for, until a Stop or [`LEND_IDLE`] without a click. A no answers the agents
//! that asked about the same window at the same moment, for [`NO_HOLDS`]; a later request asks
//! again. Nothing here ever takes the mouse: it only remembers the person's answers.

use std::collections::HashMap;

use tokio::time::{Duration, Instant};
use wingsuit_proto::screen::WindowRef;

/// A lend with no click for this long is over: the person has moved on from the job.
pub const LEND_IDLE: Duration = Duration::from_secs(10 * 60);
/// How long a no answers other agents' asks about the same window.
pub const NO_HOLDS: Duration = Duration::from_secs(30);

/// The person's answers about their mouse, by window.
#[derive(Debug, Default)]
pub struct Lends {
    /// Lent windows, with when the mouse was last used or lent there.
    lent: HashMap<WindowRef, Instant>,
    /// Windows the person kept it for, with when they said no.
    kept: HashMap<WindowRef, Instant>,
}

impl Lends {
    /// Whether the mouse is lent for `win` at `now`. A use keeps the lend going.
    pub fn lent(&mut self, win: WindowRef, now: Instant) -> bool {
        match self.lent.get_mut(&win) {
            Some(at) if now.saturating_duration_since(*at) < LEND_IDLE => {
                *at = now;
                true
            }
            Some(_) => {
                self.lent.remove(&win);
                false
            }
            None => false,
        }
    }

    /// Whether the person said no about `win` a moment ago.
    pub fn kept_lately(&self, win: WindowRef, now: Instant) -> bool {
        self.kept
            .get(&win)
            .is_some_and(|at| now.saturating_duration_since(*at) < NO_HOLDS)
    }

    /// The person's answer about `win`.
    pub fn answer(&mut self, win: WindowRef, yes: bool, now: Instant) {
        if yes {
            self.lent.insert(win, now);
            self.kept.remove(&win);
        } else {
            self.lent.remove(&win);
            self.kept.insert(win, now);
        }
    }

    /// A Stop: the mouse is the person's again everywhere, and the next need asks afresh.
    pub fn clear(&mut self) {
        self.lent.clear();
        self.kept.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIA: WindowRef = WindowRef {
        pid: 9,
        window_id: 90,
    };
    const MAIL: WindowRef = WindowRef {
        pid: 1,
        window_id: 2,
    };

    #[test]
    fn a_yes_lends_that_window_only() {
        let now = Instant::now();
        let mut lends = Lends::default();
        assert!(!lends.lent(DIA, now));
        lends.answer(DIA, true, now);
        assert!(lends.lent(DIA, now));
        assert!(!lends.lent(MAIL, now));
    }

    #[test]
    fn a_lend_ends_after_a_while_without_a_click_and_each_use_keeps_it() {
        let start = Instant::now();
        let mut lends = Lends::default();
        lends.answer(DIA, true, start);
        let later = start + LEND_IDLE - Duration::from_secs(1);
        assert!(lends.lent(DIA, later), "used before it lapsed");
        assert!(lends.lent(DIA, later + LEND_IDLE - Duration::from_secs(1)));
        assert!(!lends.lent(DIA, later + LEND_IDLE * 3));
        assert!(!lends.lent(DIA, later), "a lapsed lend never comes back");
    }

    #[test]
    fn a_no_answers_the_asks_of_that_moment_only() {
        let now = Instant::now();
        let mut lends = Lends::default();
        lends.answer(DIA, false, now);
        assert!(!lends.lent(DIA, now));
        assert!(lends.kept_lately(DIA, now + NO_HOLDS / 2));
        assert!(!lends.kept_lately(DIA, now + NO_HOLDS));
        assert!(!lends.kept_lately(MAIL, now));
    }

    #[test]
    fn a_no_after_a_yes_takes_the_mouse_back_and_a_yes_after_a_no_lends_it() {
        let now = Instant::now();
        let mut lends = Lends::default();
        lends.answer(DIA, true, now);
        lends.answer(DIA, false, now);
        assert!(!lends.lent(DIA, now));
        lends.answer(DIA, true, now);
        assert!(lends.lent(DIA, now));
        assert!(!lends.kept_lately(DIA, now));
    }

    #[test]
    fn a_stop_forgets_every_answer() {
        let now = Instant::now();
        let mut lends = Lends::default();
        lends.answer(DIA, true, now);
        lends.answer(MAIL, false, now);
        lends.clear();
        assert!(!lends.lent(DIA, now));
        assert!(!lends.kept_lately(MAIL, now));
    }
}
