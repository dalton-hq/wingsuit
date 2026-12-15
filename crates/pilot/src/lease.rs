//! Window leases: at most one agent works in a window at a time.

use std::collections::HashMap;

use wingsuit_proto::screen::WindowRef;

#[derive(Debug, Default)]
pub struct LeaseTable {
    holders: HashMap<WindowRef, String>,
}

impl LeaseTable {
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
