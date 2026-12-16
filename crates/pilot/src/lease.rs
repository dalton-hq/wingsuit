//! Window leases: at most one agent works in a window at a time.

use std::collections::HashMap;

use wingsuit_proto::messages::ActivityKind;
use wingsuit_proto::screen::WindowRef;

/// How long after its own input lands the event tap's report of it may still arrive.
pub const ECHO_NS: u64 = 1_500_000_000;

#[derive(Debug, Default)]
pub struct LeaseTable {
    holders: HashMap<WindowRef, String>,
    /// Wingsuit's own input per window and kind: until when the event tap's report of it is
    /// an echo, not the user. `u64::MAX` while the input is landing.
    echoes: HashMap<(WindowRef, ActivityKind), u64>,
}

impl LeaseTable {
    /// Wingsuit's own `kind` of input starts landing in `win`.
    pub fn acting(&mut self, win: WindowRef, kind: ActivityKind) {
        self.echoes.insert((win, kind), u64::MAX);
    }

    /// Wingsuit's own `kind` of input in `win` ended at `now_ns`.
    pub fn acted(&mut self, win: WindowRef, kind: ActivityKind, now_ns: u64) {
        self.echoes.retain(|_, until| *until >= now_ns);
        self.echoes
            .insert((win, kind), now_ns.saturating_add(ECHO_NS));
    }

    /// Whether `kind` of input in `win` at `now_ns` is Wingsuit's own, seen by the event tap.
    pub fn is_echo(&self, win: WindowRef, kind: ActivityKind, now_ns: u64) -> bool {
        self.echoes
            .get(&(win, kind))
            .is_some_and(|until| now_ns <= *until)
    }

    /// Takes the lease on `win`. Re-acquiring your own lease is fine. If another agent holds
    /// it, returns that agent's name.
    pub fn acquire(&mut self, agent: &str, win: WindowRef) -> Result<(), String> {
        match self.holders.get(&win) {
            Some(holder) if holder != agent => Err(holder.clone()),
            Some(_) => Ok(()),
            None => {
                self.holders.insert(win, agent.to_string());
                Ok(())
            }
        }
    }

    /// Frees `win`, but only when `agent` is the one holding it.
    pub fn release(&mut self, agent: &str, win: WindowRef) {
        if self.holders.get(&win).is_some_and(|h| h == agent) {
            self.holders.remove(&win);
        }
    }

    pub fn release_all(&mut self, agent: &str) {
        self.holders.retain(|_, holder| holder != agent);
    }

    pub fn holder(&self, win: WindowRef) -> Option<String> {
        self.holders.get(&win).cloned()
    }

    /// The windows `agent` holds, sorted.
    pub fn windows_of(&self, agent: &str) -> Vec<WindowRef> {
        let mut wins: Vec<_> = self
            .holders
            .iter()
            .filter(|(_, h)| *h == agent)
            .map(|(w, _)| *w)
            .collect();
        wins.sort();
        wins
    }

    /// Every leased window, sorted.
    pub fn leased(&self) -> Vec<WindowRef> {
        let mut wins: Vec<_> = self.holders.keys().copied().collect();
        wins.sort();
        wins
    }
}
