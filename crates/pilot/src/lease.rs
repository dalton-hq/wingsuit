//! Window leases: at most one agent works in a window at a time.

use std::collections::HashMap;

use wingsuit_proto::screen::WindowRef;

#[derive(Debug, Default)]
pub struct LeaseTable {
    holders: HashMap<WindowRef, Holder>,
    serial: u64,
}

#[derive(Debug)]
struct Holder {
    agent: String,   // agent letter: A, B, …
    generation: u64, // lease serial, a different one per acquire
    viewport: u64,   // counts the person's input in the window since then
}

impl LeaseTable {
    /// Takes the lease on `win`. Re-acquiring your own lease is fine. If another agent holds
    /// it, returns that agent's name.
    pub fn acquire(&mut self, agent: &str, win: WindowRef) -> Result<(), String> {
        match self.holders.get(&win) {
            Some(holder) if holder.agent != agent => Err(holder.agent.clone()),
            Some(_) => Ok(()),
            None => {
                self.serial = self.serial.wrapping_add(1);
                self.holders.insert(
                    win,
                    Holder {
                        agent: agent.to_owned(),
                        generation: self.serial,
                        viewport: 0,
                    },
                );
                Ok(())
            }
        }
    }

    /// Frees `win`, but only when `agent` is the one holding it.
    pub fn release(&mut self, agent: &str, win: WindowRef) {
        if self.holders.get(&win).is_some_and(|h| h.agent == agent) {
            self.holders.remove(&win);
        }
    }

    pub fn release_all(&mut self, agent: &str) {
        self.holders.retain(|_, holder| holder.agent != agent);
    }

    /// Frees every window `agent` holds but `win`.
    pub fn keep_only(&mut self, agent: &str, win: WindowRef) {
        self.holders
            .retain(|held, holder| holder.agent != agent || *held == win);
    }

    /// The person scrolled, clicked or typed in `win`: its holder reads it again before acting.
    pub(crate) fn touched(&mut self, win: WindowRef) {
        if let Some(holder) = self.holders.get_mut(&win) {
            holder.viewport = holder.viewport.wrapping_add(1);
        }
    }

    pub(crate) fn viewport(&self, win: WindowRef) -> u64 {
        self.holders.get(&win).map_or(0, |h| h.viewport)
    }

    /// Scrolls and repeated checks keep the same lease. A release followed by
    /// acquisition by another task in the same agent slot breaks continuity.
    pub(crate) fn generation(&self, win: WindowRef) -> Option<u64> {
        self.holders.get(&win).map(|h| h.generation)
    }

    pub fn holder(&self, win: WindowRef) -> Option<String> {
        self.holders.get(&win).map(|h| h.agent.clone())
    }

    /// The windows `agent` holds, sorted.
    pub fn windows_of(&self, agent: &str) -> Vec<WindowRef> {
        let mut wins: Vec<_> = self
            .holders
            .iter()
            .filter(|(_, h)| h.agent == agent)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_slot_and_viewport_are_not_proof_of_a_continuous_lease() {
        let mut leases = LeaseTable::default();
        let window = WindowRef {
            pid: 21,
            window_id: 14,
        };
        leases.acquire("A", window).unwrap();
        let first = leases.generation(window).unwrap();
        leases.touched(window);
        leases.release("B", window);
        leases.acquire("A", window).unwrap();
        assert_eq!(leases.generation(window), Some(first));
        assert_eq!(leases.viewport(window), 1);
        leases.release_all("A");
        assert_eq!(leases.generation(window), None);
        leases.acquire("A", window).unwrap();
        assert_ne!(leases.generation(window), Some(first));
        assert_eq!(leases.viewport(window), 0);
    }
}
