//! How one request is shared among agents: the agent's own call, made on its first turn.
//!
//! The task loop's first turn may answer `agents` instead of acting
//! ([`crate::drive::TurnAnswer::agents`]): each share is one agent's whole goal, and that agent
//! runs the task loop in its own app at the same time as the others. A share that needs another
//! share's result stays inside that share's goal. No word list or rule decides it: a request the
//! model does not share is the one agent's to do.

use serde::Deserialize;

/// One agent's whole job. `app` is null when the share names no app of its own.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Share {
    #[serde(default)]
    pub app: Option<String>,
    pub goal: String,
    /// The other shares whose result this one needs, by their place in the list (1 is the
    /// first).
    #[serde(default)]
    pub needs: Vec<u32>,
}

/// The shares worth starting agents for: each with a goal, its app trimmed (a blank app is
/// none). `None` unless at least two are left, none of which needs another's result: agents
/// work side by side, so work that hangs together is one agent's own.
pub fn usable(shares: &[Share]) -> Option<Vec<Share>> {
    let shares: Vec<Share> = shares
        .iter()
        .filter(|s| !s.goal.trim().is_empty())
        .map(|s| Share {
            app: s
                .app
                .as_deref()
                .map(str::trim)
                .filter(|a| !a.is_empty())
                .map(str::to_owned),
            goal: s.goal.trim().to_owned(),
            needs: s.needs.clone(),
        })
        .collect();
    (shares.len() > 1 && shares.iter().all(|s| s.needs.is_empty())).then_some(shares)
}

/// What each of `shares` is, for the agents that don't do it.
pub fn parts(shares: &[Share]) -> Vec<String> {
    let part = |s: &Share| match &s.app {
        Some(app) => format!("{} (in {app})", s.goal),
        None => s.goal.clone(),
    };
    shares.iter().map(part).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share(app: Option<&str>, goal: &str) -> Share {
        Share {
            app: app.map(str::to_owned),
            goal: goal.to_owned(),
            needs: Vec::new(),
        }
    }

    #[test]
    fn two_shares_with_goals_are_a_split_and_one_is_not() {
        let two = [share(Some(" Notes "), " a "), share(Some(""), "b")];
        assert_eq!(
            usable(&two),
            Some(vec![share(Some("Notes"), "a"), share(None, "b")])
        );
        assert_eq!(usable(&[share(Some("Notes"), "a")]), None);
        assert_eq!(
            usable(&[share(Some("Notes"), "a"), share(None, "  ")]),
            None
        );
        assert_eq!(usable(&[]), None);
        let waits = Share {
            needs: vec![1],
            ..share(Some("Safari"), "b")
        };
        assert_eq!(usable(&[share(Some("Notes"), "a"), waits]), None);
    }
}
