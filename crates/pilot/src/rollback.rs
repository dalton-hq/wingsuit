//! Best-effort rollback of what an agent changed.
//!
//! Every `type_text` and `set_value` records the field's value from before the action; a
//! rollback puts it back with a background `set_value`, newest first. ⌘Z is never used: text
//! typed through Accessibility leaves nothing on the app's undo stack (`cua-driver-mcp.md` §0,
//! finding 4). Anything that cannot be put back (a click that sent, deleted or posted) is
//! reported, never hidden.
//!
//! A rollback is the user's explicit instruction ("undo that", "undo everything", "roll
//! back"), so there is no countdown, but it is as visible and stoppable as any step: the ghost
//! cursor glides to each field before it is restored, the pause gate and Stop get their say
//! between restores, and nothing is restored after Stop. A restore never guesses: a stale
//! element is found again only when exactly one element matches its (role, label, path).

use std::time::Duration;

use serde_json::json;
use tokio::time::sleep;
use wingsuit_hands::{DriverError, ElementRef};
use wingsuit_proto::messages::{AgentState, CoreMsg, Mark};
use wingsuit_proto::screen::{Rect, WindowRef};
use wingsuit_trace::names;

use crate::agent::AgentCtx;
use crate::copy;
use crate::skills::Selector;
use crate::step::glide_ms;

/// Traced once per entry a rollback handled.
pub const ROLLBACK_MARK: &str = "rollback.entry";

/// The phrases that roll back, caught before anything is routed or decided.
const LAST_STEP: [&str; 1] = ["undo that"];
const WHOLE_TASK: [&str; 3] = ["undo everything", "roll back", "rollback"];

#[derive(Debug, Clone, PartialEq)]
pub enum UndoKind {
    /// A field whose value the agent changed, and the value it had before.
    ValueChange {
        target: ElementRef,
        sel: Selector,
        before: String,
    },
    /// Something that cannot be put back, by its label ("Send").
    Irreversible(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct UndoEntry {
    pub win: WindowRef,
    pub kind: UndoKind,
}

impl UndoEntry {
    fn label(&self) -> &str {
        match &self.kind {
            UndoKind::ValueChange { sel, .. } => &sel.label,
            UndoKind::Irreversible(label) => label,
        }
    }
}

/// How far back a rollback goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The last step that changed anything ("undo that").
    LastStep,
    /// Everything of the last task (request) that changed anything ("undo everything").
    Task,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RollbackReport {
    /// Fields put back.
    pub undone: usize,
    /// Labels of what could not be put back, newest first.
    pub not_undone: Vec<String>,
}

/// One agent's log of changes, grouped by task and step.
#[derive(Debug, Default)]
pub struct UndoLog {
    /// `(task, step, entry)`, oldest first.
    entries: Vec<(u64, u64, UndoEntry)>,
    task: u64,
    step: u64,
}

impl UndoLog {
    /// A new task (request) starts: entries pushed from now on belong to it. Returns its id.
    pub fn begin_task(&mut self) -> u64 {
        self.task += 1;
        self.task
    }

    /// A new step starts.
    pub fn begin_step(&mut self) {
        self.step += 1;
    }

    /// The current task's id.
    pub fn task(&self) -> u64 {
        self.task
    }

    pub fn push(&mut self, entry: UndoEntry) {
        self.entries.push((self.task, self.step, entry));
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The task the newest entry belongs to.
    pub fn last_task(&self) -> Option<u64> {
        self.entries.last().map(|(t, _, _)| *t)
    }

    /// The index of the oldest entry `scope` covers.
    fn bound(&self, scope: Scope) -> Option<usize> {
        let (task, step) = self.entries.last().map(|(t, s, _)| (*t, *s))?;
        let same = |(t, s, _): &(u64, u64, UndoEntry)| match scope {
            Scope::LastStep => *t == task && *s == step,
            Scope::Task => *t == task,
        };
        Some(
            self.entries
                .iter()
                .rposition(|e| !same(e))
                .map_or(0, |i| i + 1),
        )
    }

    /// Puts back what `scope` covers, newest first, through `ctx` (its driver session, cursor,
    /// pause gate and stop). What a stop leaves unrestored stays in the log.
    pub async fn rollback(&mut self, ctx: &AgentCtx, scope: Scope) -> RollbackReport {
        let mut report = RollbackReport::default();
        let Some(bound) = self.bound(scope) else {
            return report;
        };
        while self.entries.len() > bound {
            if !checkpoint(ctx).await {
                break;
            }
            let (task, step, entry) = self.entries.pop().expect("above the bound");
            let restored = restore(ctx, &entry).await;
            ctx.tracer.mark(
                ROLLBACK_MARK,
                None,
                Some(&ctx.name),
                json!({"label": entry.label(), "restored": restored.as_str()}),
            );
            match restored {
                Restored::Done => report.undone += 1,
                Restored::Not => report.not_undone.push(entry.label().to_string()),
                Restored::Stopped => {
                    self.entries.push((task, step, entry));
                    break;
                }
            }
        }
        report
    }
}

/// Which rollback the words ask for, if they are one of the rollback phrases.
pub fn undo_scope(text: &str) -> Option<Scope> {
    let said = text
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if LAST_STEP.contains(&said.as_str()) {
        Some(Scope::LastStep)
    } else if WHOLE_TASK.contains(&said.as_str()) {
        Some(Scope::Task)
    } else {
        None
    }
}

enum Restored {
    Done,
    Not,
    /// Stopped before the restore's commit point: nothing was sent.
    Stopped,
}

impl Restored {
    fn as_str(&self) -> &'static str {
        match self {
            Restored::Done => "done",
            Restored::Not => "not",
            Restored::Stopped => "stopped",
        }
    }
}

/// Stop and the pause gate get their say. False when stopped.
async fn checkpoint(ctx: &AgentCtx) -> bool {
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return false,
        () = ctx.gate.wait() => {}
    }
    !ctx.cancel.is_cancelled()
}

async fn restore(ctx: &AgentCtx, entry: &UndoEntry) -> Restored {
    let UndoKind::ValueChange {
        target,
        sel,
        before,
    } = &entry.kind
    else {
        return Restored::Not;
    };
    // Show it before it lands: the cursor at the field, then the glide.
    let id = ctx.ids.next();
    draw_cursor(ctx, id, target.frame, &sel.label);
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => {
            clear(ctx, id);
            return Restored::Stopped;
        }
        () = sleep(Duration::from_millis(glide_ms(ctx.cfg.cursor_speed_ms))) => {}
    }
    let held = ctx.gate.is_paused();
    if !checkpoint(ctx).await {
        clear(ctx, id);
        return Restored::Stopped;
    }
    if held {
        // Held by a pause: the cursor's TTL may have run out. Redraw it in place.
        draw_cursor(ctx, id, target.frame, &sel.label);
    }
    // The commit point: from here the restore is sent and allowed to finish.
    let s = ctx.session.as_str();
    let out = match ctx.driver.set_value(s, target, before).await {
        Ok(o) => o.ok,
        Err(DriverError::StaleElement(_)) => match refind(ctx, entry.win, sel).await {
            Some(fresh) => {
                if fresh.frame != target.frame {
                    draw_cursor(ctx, id, fresh.frame, &sel.label);
                }
                ctx.driver
                    .set_value(s, &fresh, before)
                    .await
                    .is_ok_and(|o| o.ok)
            }
            None => false,
        },
        Err(_) => false,
    };
    clear(ctx, id);
    if out { Restored::Done } else { Restored::Not }
}

/// The recorded element in a fresh snapshot, only when exactly one element matches it, and
/// never in an app on the blackout list.
async fn refind(ctx: &AgentCtx, win: WindowRef, sel: &Selector) -> Option<ElementRef> {
    let snap = ctx.driver.snapshot(&ctx.session, win).await.ok()?;
    if !ctx.cfg.blackout_list().allows(&snap.info.bundle_id) {
        return None;
    }
    let el = sel.find_unique(&snap)?;
    Some(ElementRef::from_element(snap.info.win, el))
}

fn draw_cursor(ctx: &AgentCtx, id: u64, frame: Rect, label: &str) {
    let (x, y) = frame.center();
    ctx.ui.send(CoreMsg::OverlayDraw {
        id,
        mark: Mark::GhostCursor {
            agent: ctx.name.clone(),
            x,
            y,
            label: format!("{} · {}", ctx.name, copy::undoing(label)),
            state: AgentState::Working,
        },
        ttl_ms: Some(ctx.cfg.mark_ttl_ms),
    });
    ctx.tracer.mark(
        names::OVERLAY_SHOWN,
        None,
        Some(&ctx.name),
        json!({"mark": "ghost_cursor", "action": "undo", "label": label}),
    );
}

fn clear(ctx: &AgentCtx, id: u64) {
    ctx.ui.send(CoreMsg::OverlayClear { id: Some(id) });
}
