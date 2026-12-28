//! Many agents (spec §7): one agent per app, each with its own driver session, cancel token,
//! pause gate and inbox, sharing one lease table.
//!
//! - The agent's model decides whether a request is shared ([`crate::crew`]): each share is
//!   one agent's whole goal, up to `max_agents`.
//! - [`AgentManager`] is what the controller and the running agents share: who is live, the
//!   window leases (an agent waits for a window another one holds, never in a cycle, and gives
//!   its windows back as soon as its own share ends, or once it is stopped and its last driver
//!   call has returned), Stop for one agent or all,
//!   and pauses (a barge-in pauses every agent; the panel's Pause holds one).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use wingsuit_proto::screen::WindowRef;

use crate::agent::{AgentInput, Asks};
use crate::gate::PauseGate;
use crate::lease::LeaseTable;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------- assign

// ---------------------------------------------------------------- the manager

/// Whether `from` waits, directly or through other waiting agents, on a window `on` holds.
/// The graph has at most one edge per agent, so the walk ends within `waits.len()` steps.
fn waits_on(waits: &HashMap<String, WindowRef>, leases: &LeaseTable, from: &str, on: &str) -> bool {
    let mut cur = from.to_string();
    for _ in 0..=waits.len() {
        if cur == on {
            return true;
        }
        let Some(next) = waits.get(&cur).and_then(|w| leases.holder(*w)) else {
            return false;
        };
        cur = next;
    }
    false
}

/// An agent's entry in the wait-for graph, removed however its wait ends.
struct Waiting<'a> {
    waits: &'a Mutex<HashMap<String, WindowRef>>,
    agent: &'a str,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        lock(self.waits).remove(self.agent);
    }
}

/// How [`AgentManager::acquire`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Leased {
    /// The window is this agent's.
    Yes,
    /// Stopped or cancelled while it waited.
    Cancelled,
    /// The holder (named) waits, directly or through others, on a window this agent holds:
    /// waiting would never end, so it does not wait.
    Blocked(String),
}

/// One agent's turn with the screen lent ([`AgentManager::lend`]), until dropped.
pub struct Lend<'a> {
    lent_to: &'a Mutex<Option<String>>, // name of the agent that has the screen, cleared on drop
    _turn: tokio::sync::MutexGuard<'a, ()>, // the one foreground turn, given up on drop
}

impl Drop for Lend<'_> {
    fn drop(&mut self) {
        // Cleared before the turn is given up (fields drop after this): the next agent's
        // `lend` sets its own name.
        lock(self.lent_to).take();
    }
}

/// What a registered agent context gets: its id and pause gate.
pub struct Registration {
    pub id: u64,
    pub gate: PauseGate,
}

/// One live agent context: a turn, a probe or one agent's share of a request.
struct Live {
    id: u64,                   // context id, unique per registration
    name: String,              // agent letter: A, B, …
    cancel: CancellationToken, // stops this context
    gate: PauseGate,           // where it waits while paused
    /// `None` for contexts nobody answers (probes).
    inbox: Option<mpsc::Sender<AgentInput>>,
    /// This user's turn has actually started. Queued seats, tagged tasks and probes stay false.
    user_turn: bool,
    /// Paused by the user's Pause, not by a barge-in.
    held: bool,
    /// Cancelled once this context's work is over.
    done: CancellationToken,
}

impl Live {
    /// Neither over nor stopped.
    fn at_work(&self) -> bool {
        !self.done.is_cancelled() && !self.cancel.is_cancelled()
    }
}

struct Inner {
    /// Every agent token's parent. Stop-all cancels and replaces it.
    root: CancellationToken,
    live: Vec<Live>,
    /// A barge-in paused everyone: contexts registered now start paused.
    all_paused: bool,
    seq: u64,
}

pub struct AgentManager {
    max_agents: AtomicUsize,        // most agents that work side by side
    leases: Arc<Mutex<LeaseTable>>, // which agent holds which window
    /// Who waits for which window: the wait-for graph a new wait is checked against. Locked
    /// before `leases` whenever both are.
    waits: Mutex<HashMap<String, WindowRef>>,
    /// Woken whenever a lease is given back.
    released: Notify,
    /// Held while an agent has the screen lent: one foreground lend at a time.
    lend: tokio::sync::Mutex<()>,
    /// The agent the screen is lent to, while it is.
    lent_to: Mutex<Option<String>>,
    inner: Mutex<Inner>, // live contexts and the pause that covers them all
}

impl AgentManager {
    pub fn new(max_agents: usize, root: CancellationToken) -> Self {
        Self {
            max_agents: AtomicUsize::new(max_agents.max(1)),
            leases: Arc::default(),
            waits: Mutex::new(HashMap::new()),
            released: Notify::new(),
            lend: tokio::sync::Mutex::new(()),
            lent_to: Mutex::new(None),
            inner: Mutex::new(Inner {
                root,
                live: Vec::new(),
                all_paused: false,
                seq: 0,
            }),
        }
    }

    pub fn max_agents(&self) -> usize {
        self.max_agents.load(Ordering::SeqCst)
    }

    pub fn set_max_agents(&self, n: usize) {
        self.max_agents.store(n.max(1), Ordering::SeqCst);
    }

    /// The lease table every agent context shares.
    pub fn leases(&self) -> Arc<Mutex<LeaseTable>> {
        self.leases.clone()
    }

    /// The current root token.
    pub fn root(&self) -> CancellationToken {
        lock(&self.inner).root.clone()
    }

    /// A new token under the root, unless `alive` (the asking agent's token) is already
    /// cancelled: a stop-all between the two never leaves a new agent running.
    pub fn child(&self, alive: &CancellationToken) -> Option<CancellationToken> {
        let inner = lock(&self.inner);
        (!alive.is_cancelled()).then(|| inner.root.child_token())
    }

    /// Registers a context of agent `name`. Its gate starts paused while a barge-in holds
    /// everyone. Pair with [`AgentManager::unregister`].
    pub fn register(
        &self,
        name: &str,
        cancel: CancellationToken,
        inbox: Option<mpsc::Sender<AgentInput>>,
    ) -> Registration {
        let mut inner = lock(&self.inner);
        inner.seq += 1;
        let id = inner.seq;
        let gate = PauseGate::new();
        if inner.all_paused {
            gate.pause();
        }
        inner.live.push(Live {
            id,
            name: name.to_string(),
            cancel,
            gate: gate.clone(),
            inbox,
            user_turn: false,
            held: false,
            done: CancellationToken::new(),
        });
        Registration { id, gate }
    }

    pub fn unregister(&self, id: u64) {
        self.finished(id);
        lock(&self.inner).live.retain(|l| l.id != id);
    }

    pub(crate) fn start_user_turn(&self, id: u64) {
        if let Some(l) = lock(&self.inner).live.iter_mut().find(|l| l.id == id) {
            l.user_turn = true;
        }
    }

    /// A new typed request supersedes only the user's unanswered badges and manual
    /// holds. Queue Skip behind any answer already sent. Never lift a held gate
    /// to let an old action through, or cancel productive agents sharing the turn.
    pub(crate) fn supersede_waits(&self, asks: &Asks) -> Vec<String> {
        let inner = lock(&self.inner);
        let mut stopped = Vec::new();
        for l in &inner.live {
            if !l.user_turn || l.done.is_cancelled() || l.cancel.is_cancelled() {
                continue;
            }
            if l.held {
                l.cancel.cancel();
                stopped.push(l.name.clone());
            }
            asks.dismiss(&l.name, || {
                l.held
                    || l.inbox
                        .as_ref()
                        .is_some_and(|tx| tx.try_send(AgentInput::Skip).is_ok())
            });
        }
        stopped
    }

    /// Context `id`'s work is over, though it stays registered (a turn whose other agents
    /// still work).
    pub fn finished(&self, id: u64) {
        for l in lock(&self.inner).live.iter().filter(|l| l.id == id) {
            l.done.cancel();
        }
    }

    /// The names of the agents with a live context, in the order they first registered.
    pub fn live(&self) -> Vec<String> {
        let inner = lock(&self.inner);
        let mut names: Vec<String> = Vec::new();
        for l in inner.live.iter().filter(|l| !l.cancel.is_cancelled()) {
            if !names.contains(&l.name) {
                names.push(l.name.clone());
            }
        }
        names
    }

    pub fn is_live(&self, name: &str) -> bool {
        self.live().iter().any(|n| n == name)
    }

    /// Input for agent `name`'s oldest live context that listens. A full inbox means it is not
    /// listening; the input is dropped.
    pub fn send(&self, name: &str, input: AgentInput) {
        let inner = lock(&self.inner);
        if let Some(tx) = inner
            .live
            .iter()
            .filter(|l| l.name == name && !l.cancel.is_cancelled())
            .find_map(|l| l.inbox.as_ref())
        {
            let _ = tx.try_send(input);
        }
    }

    /// Stops agent `name` only: every context of it. Returns tokens cancelled once each of
    /// those contexts' work is over.
    pub fn stop(&self, name: &str) -> Vec<CancellationToken> {
        let inner = lock(&self.inner);
        let mut done = Vec::new();
        for l in inner.live.iter().filter(|l| l.name == name) {
            l.cancel.cancel();
            done.push(l.done.clone());
        }
        done
    }

    /// Stops every agent: the root is cancelled and replaced, and every pause is lifted (a
    /// stopped agent must not sit at its gate).
    pub fn stop_all(&self) {
        let mut inner = lock(&self.inner);
        inner.root.cancel();
        inner.root = CancellationToken::new();
        inner.all_paused = false;
        for l in &mut inner.live {
            l.held = false;
            l.gate.resume();
        }
    }

    /// A barge-in: every agent waits at its gate, and so does any context registered before
    /// [`AgentManager::resume_all`].
    pub fn pause_all(&self) {
        let mut inner = lock(&self.inner);
        inner.all_paused = true;
        for l in &inner.live {
            l.gate.pause();
        }
    }

    /// Lifts every pause, the user's holds too.
    pub fn resume_all(&self) {
        let mut inner = lock(&self.inner);
        inner.all_paused = false;
        for l in &mut inner.live {
            l.held = false;
            l.gate.resume();
        }
    }

    /// Ends a barge-in pause. Agents the user paused stay paused.
    pub fn resume_unheld(&self) {
        let mut inner = lock(&self.inner);
        inner.all_paused = false;
        for l in inner.live.iter().filter(|l| !l.held) {
            l.gate.resume();
        }
    }

    /// The context at work as agent `name`, which its card stands for: its id, and whether the
    /// user holds it.
    pub(crate) fn at_work(&self, name: &str) -> Option<(u64, bool)> {
        // Later requests may already have seats by this name: the first one is at work.
        lock(&self.inner)
            .live
            .iter()
            .find(|l| l.name == name && l.at_work())
            .map(|l| (l.id, l.held))
    }

    /// The user paused agent `name` in context `id`: it waits until resumed. True when it was not
    /// held already. A context that is over by now is left alone, and so is one that came after it.
    pub fn hold(&self, name: &str, id: u64) -> bool {
        let mut inner = lock(&self.inner);
        let Some(l) = inner
            .live
            .iter_mut()
            .find(|l| l.id == id && l.name == name && l.at_work())
        else {
            return false;
        };
        if l.held {
            return false;
        }
        l.held = true;
        l.gate.pause();
        true
    }

    pub(crate) fn retry_model(&self, name: &str) {
        for seat in lock(&self.inner)
            .live
            .iter()
            .filter(|l| l.name == name && !l.gate.is_paused())
        {
            seat.gate.retry_model.notify_waiters();
        }
    }

    /// Resumes agent `name` alone. True when it was held.
    pub fn resume(&self, name: &str) -> bool {
        let mut inner = lock(&self.inner);
        let all_paused = inner.all_paused;
        let mut was = false;
        for l in inner.live.iter_mut().filter(|l| l.name == name) {
            was |= l.held || l.gate.is_paused();
            l.held = false;
            if !all_paused {
                l.gate.resume();
            }
        }
        was
    }

    /// The user changed the goal of context `id` while it works: a plan it is making without the
    /// change is dropped, and it looks again, as after a pause. A context that waits at its
    /// gate (held by the user, or paused by a barge-in) reads the change once resumed:
    /// this never resumes it.
    pub fn nudge(&self, id: u64) {
        // Under the lock, so no hold can land between the pause and the resume.
        let inner = lock(&self.inner);
        for l in inner
            .live
            .iter()
            .filter(|l| l.id == id && !l.gate.is_paused())
        {
            l.gate.pause();
            l.gate.resume();
        }
    }

    /// Agent `name` waits at its gate: held by the user, or paused by a barge-in.
    pub fn is_paused(&self, name: &str) -> bool {
        lock(&self.inner)
            .live
            .iter()
            .any(|l| l.name == name && !l.cancel.is_cancelled() && (l.held || l.gate.is_paused()))
    }

    pub fn is_held(&self, name: &str) -> bool {
        lock(&self.inner)
            .live
            .iter()
            .any(|l| l.name == name && l.held)
    }

    /// A barge-in or a hold has some agent waiting.
    pub fn any_paused(&self) -> bool {
        let inner = lock(&self.inner);
        inner.all_paused || inner.live.iter().any(|l| l.gate.is_paused())
    }

    /// Who holds `win`.
    pub fn holder(&self, win: WindowRef) -> Option<String> {
        lock(&self.leases).holder(win)
    }

    /// Takes the lease on `win` for `agent`, waiting while another agent holds it. `waiting`
    /// hears the holder's name each time a new one makes `agent` wait. Never waits in a cycle:
    /// when the holder waits, directly or through others, on a window `agent` holds, it returns
    /// [`Leased::Blocked`] at once. A stop or cancel of `cancel` ends the wait at once.
    pub async fn acquire(
        &self,
        agent: &str,
        win: WindowRef,
        cancel: &CancellationToken,
        mut waiting: impl FnMut(&str),
    ) -> Leased {
        let _wait = Waiting {
            waits: &self.waits,
            agent,
        };
        let mut last: Option<String> = None;
        loop {
            let released = self.released.notified();
            tokio::pin!(released);
            // Registered before the table is read, so a release in between is not lost.
            released.as_mut().enable();
            if cancel.is_cancelled() {
                return Leased::Cancelled;
            }
            let holder = {
                // One lock over the check and the new wait: two agents can never both find no
                // cycle and then wait on each other.
                let mut waits = lock(&self.waits);
                let mut leases = lock(&self.leases);
                match leases.acquire(agent, win) {
                    Ok(()) => return Leased::Yes,
                    Err(holder) => {
                        if waits_on(&waits, &leases, &holder, agent) {
                            return Leased::Blocked(holder);
                        }
                        waits.insert(agent.to_string(), win);
                        holder
                    }
                }
            };
            if last.as_deref() != Some(holder.as_str()) {
                waiting(&holder);
                last = Some(holder);
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Leased::Cancelled,
                () = &mut released => {}
            }
        }
    }

    /// The screen's turn: one agent at a time may have it lent. `agent` waits for the agent
    /// before it to give it back, and `waiting` hears that agent's name when it has to; `None`
    /// when `cancel` fires first. The turn is over when the returned [`Lend`] is dropped.
    pub async fn lend(
        &self,
        agent: &str,
        cancel: &CancellationToken,
        waiting: impl FnOnce(&str),
    ) -> Option<Lend<'_>> {
        let turn = match self.lend.try_lock() {
            Ok(turn) => turn,
            Err(_) => {
                if let Some(holder) = lock(&self.lent_to).clone() {
                    waiting(&holder);
                }
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return None,
                    turn = self.lend.lock() => turn,
                }
            }
        };
        *lock(&self.lent_to) = Some(agent.to_string());
        Some(Lend {
            lent_to: &self.lent_to,
            _turn: turn,
        })
    }

    /// Gives back the windows `agent` left when it moved on to `win`.
    pub fn keep_only(&self, agent: &str, win: WindowRef) {
        lock(&self.leases).keep_only(agent, win);
        self.released.notify_waiters();
    }

    /// Gives back every window `agent` holds.
    pub fn release_all(&self, agent: &str) {
        lock(&self.leases).release_all(agent);
        self.released.notify_waiters();
    }
}
