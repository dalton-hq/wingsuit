//! Many agents (spec §7): one agent per app, each with its own driver session, cancel token,
//! pause gate, inbox and undo log, sharing one lease table.
//!
//! - [`assign`] splits a request's tasks into one group per app, in the order said. Groups past
//!   `max_agents` queue on the last agent.
//! - [`AgentManager`] is what the controller and the running agents share: who is live, the
//!   window leases (an agent waits for a window another one holds, never in a cycle, and gives
//!   its windows back as soon as its own share ends, or once it is stopped and its last driver
//!   call has returned), Stop for one agent or all,
//!   and pauses (a barge-in pauses every agent; the user's hand in a leased window pauses its
//!   holder only).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use wingsuit_eyes::candidates::app_candidates;
use wingsuit_proto::screen::{WindowInfo, WindowRef};

use crate::agent::{AgentInput, Asks, Countdown};
use crate::copy;
use crate::gate::PauseGate;
use crate::lease::LeaseTable;
use crate::plan::TaskSpec;
use crate::rollback::UndoLog;
use crate::text::words;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------- assign

/// One group of tasks per app, named A, B, … in the order the apps first come up. A task's app
/// is the running app its hint names (else the hint itself, for an app not running yet), else a
/// running app its words name, else the app of the task before it, else the focused app. Groups
/// past `max_agents` (at least 1) all go to the last agent, in order.
///
/// A task grouped by the app of the task before it carries that app as its `app_hint`, so it
/// runs in that app's window like a task that named it, never in the focused window.
pub fn assign(
    tasks: Vec<TaskSpec>,
    windows: &[WindowInfo],
    max_agents: usize,
) -> Vec<(String, Vec<TaskSpec>)> {
    let max = max_agents.max(1);
    let focused = windows
        .iter()
        .find(|w| w.on_screen && w.focused)
        .map(|w| w.app_name.to_lowercase())
        .unwrap_or_default();
    let mut apps: Vec<String> = Vec::new();
    let mut groups: Vec<(String, Vec<TaskSpec>)> = Vec::new();
    // The previous task's app, as named.
    let mut prev: Option<String> = None;
    for mut task in tasks {
        let app = match app_of(&task, windows) {
            Some(app) => app,
            None => match prev.clone() {
                Some(app) => {
                    task.app_hint = Some(app.clone());
                    app
                }
                None => focused.clone(),
            },
        };
        let key = app.to_lowercase();
        if !app.is_empty() {
            prev = Some(app);
        }
        let i = match apps.iter().position(|a| *a == key) {
            Some(i) => i,
            None => {
                apps.push(key);
                apps.len() - 1
            }
        };
        let slot = i.min(max - 1);
        while groups.len() <= slot {
            groups.push((copy::agent_name(groups.len()), Vec::new()));
        }
        groups[slot].1.push(task);
    }
    groups
}

/// The app a task names, as named: through its hint, or a running app named in its words.
fn app_of(task: &TaskSpec, windows: &[WindowInfo]) -> Option<String> {
    if let Some(hint) = task.app_hint.as_deref().filter(|h| !h.trim().is_empty()) {
        return Some(named_app(windows, hint).unwrap_or_else(|| hint.trim().to_string()));
    }
    let said = format!(" {} ", words(&task.text));
    windows
        .iter()
        .filter(|w| w.on_screen && !w.app_name.is_empty())
        .map(|w| &w.app_name)
        .find(|app| said.contains(&format!(" {} ", words(app))))
        .cloned()
}

/// The running app `hint` names, if any. An empty name leads the list, so an app only wins
/// when some word of the hint matches it.
pub(crate) fn named_app(windows: &[WindowInfo], hint: &str) -> Option<String> {
    let mut apps = vec![String::new()];
    for w in windows {
        if !apps.contains(&w.app_name) {
            apps.push(w.app_name.clone());
        }
    }
    let (_, best) = app_candidates(&apps, hint, 1).into_iter().next()?;
    (!best.is_empty()).then_some(best)
}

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
    lent_to: &'a Mutex<Option<String>>,
    _turn: tokio::sync::MutexGuard<'a, ()>,
}

impl Drop for Lend<'_> {
    fn drop(&mut self) {
        // Cleared before the turn is given up (fields drop after this): the next agent's
        // `lend` sets its own name.
        *lock(self.lent_to) = None;
    }
}

/// What a registered agent context gets: its pause gate, its countdown and its undo log.
pub struct Registration {
    pub id: u64,
    pub gate: PauseGate,
    pub countdown: Arc<Countdown>,
    pub undo: Arc<tokio::sync::Mutex<UndoLog>>,
}

/// One live agent context: a turn, a probe or one agent's share of a request.
struct Live {
    id: u64,
    name: String,
    cancel: CancellationToken,
    gate: PauseGate,
    /// `None` for contexts nobody answers (probes).
    inbox: Option<mpsc::Sender<AgentInput>>,
    countdown: Arc<Countdown>,
    /// This user's turn has actually started. Queued seats, tagged tasks and probes stay false.
    user_turn: bool,
    /// Paused by the user's hand in its window, not by a barge-in.
    held: bool,
    /// Cancelled once this context's work is over.
    done: CancellationToken,
}

struct Inner {
    /// Every agent token's parent. Stop-all cancels and replaces it.
    root: CancellationToken,
    live: Vec<Live>,
    undo: HashMap<String, Arc<tokio::sync::Mutex<UndoLog>>>,
    /// A barge-in paused everyone: contexts registered now start paused.
    all_paused: bool,
    seq: u64,
}

pub struct AgentManager {
    max_agents: AtomicUsize,
    leases: Arc<Mutex<LeaseTable>>,
    /// Who waits for which window: the wait-for graph a new wait is checked against. Locked
    /// before `leases` whenever both are.
    waits: Mutex<HashMap<String, WindowRef>>,
    /// Woken whenever a lease is given back.
    released: Notify,
    /// Held while an agent has the screen lent: one foreground lend at a time.
    lend: tokio::sync::Mutex<()>,
    /// The agent the screen is lent to, while it is.
    lent_to: Mutex<Option<String>>,
    inner: Mutex<Inner>,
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
                undo: HashMap::new(),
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

    /// Agent `name`'s undo log, across its requests.
    pub fn undo_log(&self, name: &str) -> Arc<tokio::sync::Mutex<UndoLog>> {
        lock(&self.inner)
            .undo
            .entry(name.to_string())
            .or_default()
            .clone()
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
        let countdown = Arc::new(Countdown::default());
        let undo = inner.undo.entry(name.to_string()).or_default().clone();
        inner.live.push(Live {
            id,
            name: name.to_string(),
            cancel,
            gate: gate.clone(),
            inbox,
            countdown: countdown.clone(),
            user_turn: false,
            held: false,
            done: CancellationToken::new(),
        });
        Registration {
            id,
            gate,
            countdown,
            undo,
        }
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
    /// holds. Queue Skip behind any answer already sent. Never lift a takeover gate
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

    /// Ends a barge-in pause. Agents the user took a window from stay paused.
    pub fn resume_unheld(&self) {
        let mut inner = lock(&self.inner);
        inner.all_paused = false;
        for l in inner.live.iter().filter(|l| !l.held) {
            l.gate.resume();
        }
    }

    /// The user took a window from agent `name`: it pauses until resumed. True when it was
    /// not held already.
    pub fn hold(&self, name: &str) -> bool {
        let mut inner = lock(&self.inner);
        // Later requests may already have seats by this name, but only the
        // current owner of the lease is being interrupted.
        let Some(l) = inner
            .live
            .iter_mut()
            .find(|l| l.name == name && !l.done.is_cancelled() && !l.cancel.is_cancelled())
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
    /// gate (held by the user's hand, or paused by a barge-in) reads the change once resumed:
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

    /// Agent `name` waits at its gate: held by the user's hand, or paused by a barge-in.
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

    /// The user touched `win`: cancels agent `name`'s countdown running in that window, if
    /// it has one. True when one was.
    pub fn touch(&self, name: &str, win: WindowRef) -> bool {
        let mut hit = false;
        for l in lock(&self.inner).live.iter().filter(|l| l.name == name) {
            hit |= l.countdown.touch(win);
        }
        hit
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

    /// Gives back every window `agent` holds.
    pub fn release_all(&self, agent: &str) {
        lock(&self.leases).release_all(agent);
        self.released.notify_waiters();
    }
}
