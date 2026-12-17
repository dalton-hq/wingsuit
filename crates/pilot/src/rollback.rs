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
//! between restores, and nothing is restored after Stop. A restore never guesses: it reads the
//! field first (and again after a pause, when the user may have edited it), finds a stale
//! element again only when exactly one element matches its (role, label, path), and writes
//! only while the field still holds what the agent left there (a "before" that could not be
//! read was never recorded as a change at all). An app on the
//! blackout list gets no driver call of any kind, and a dry run only says what it would put
//! back.

use std::time::Duration;

use serde_json::json;
use tokio::time::sleep;
use wingsuit_hands::ElementRef;
use wingsuit_proto::messages::{AgentState, CoreMsg, Mark};
use wingsuit_proto::screen::{Rect, WindowRef};
use wingsuit_trace::names;

use crate::agent::AgentCtx;
use crate::copy;
use crate::drive::edit;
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
        /// What the agent left in the field. A restore happens only while the field still
        /// holds it: anything else is the user's own edit since.
        after: String,
    },
    /// Exact TextEdit contents. A reused window must still show this document.
    DocumentChange {
        title: String,
        before: String,
        after: String,
    },
    /// Something that cannot be put back, by its label ("Send").
    Irreversible(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct UndoEntry {
    pub win: WindowRef,
    /// The window's app, checked against the blackout list before any driver call.
    pub bundle_id: String,
    pub kind: UndoKind,
}

impl UndoEntry {
    fn label(&self) -> &str {
        match &self.kind {
            UndoKind::ValueChange { sel, .. } => &sel.label,
            UndoKind::DocumentChange { .. } => edit::BODY,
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
    /// Labels of the fields put back, newest first.
    pub restored: Vec<String>,
    /// Labels of what could not be put back, newest first.
    pub not_undone: Vec<String>,
    /// Dry run: labels of the fields a rollback would put back, newest first. Nothing was
    /// touched and the log keeps them.
    pub would_undo: Vec<String>,
}

/// A file created without a window is still a change. Undo must never
/// jump past it to edit a different document or silently delete a file.
#[derive(Debug)]
enum Change {
    Window(Box<UndoEntry>),
    NewFile,
}

impl Change {
    fn label(&self) -> &str {
        match self {
            Self::Window(entry) => entry.label(),
            Self::NewFile => "creating the new file",
        }
    }
}

/// One agent's log of changes, grouped by task and step.
#[derive(Debug, Default)]
pub struct UndoLog {
    /// `(task, step, entry)`, oldest first.
    entries: Vec<(u64, u64, Change)>,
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
        self.entries
            .push((self.task, self.step, Change::Window(Box::new(entry))));
    }

    pub(crate) fn record_new_file(&mut self) {
        self.begin_step();
        self.entries.push((self.task, self.step, Change::NewFile));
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
        let same = |(t, s, _): &(u64, u64, Change)| match scope {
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
    /// pause gate and stop). What a stop leaves unrestored stays in the log. In a dry run
    /// (`ctx.cfg.dry_run`, a task's own override included) nothing is called or changed: the
    /// report lists what would be put back, and the log keeps it all.
    pub async fn rollback(&mut self, ctx: &AgentCtx, scope: Scope) -> RollbackReport {
        let mut report = RollbackReport::default();
        let Some(bound) = self.bound(scope) else {
            return report;
        };
        if ctx.cfg.dry_run {
            let blackout = ctx.cfg.blackout_list();
            for (_, _, change) in self.entries[bound..].iter().rev() {
                let Change::Window(entry) = change else {
                    report.not_undone.push(change.label().to_owned());
                    continue;
                };
                match &entry.kind {
                    UndoKind::ValueChange { .. } | UndoKind::DocumentChange { .. }
                        if blackout.allows(&entry.bundle_id) =>
                    {
                        report.would_undo.push(entry.label().to_string());
                    }
                    _ => report.not_undone.push(entry.label().to_string()),
                }
            }
            return report;
        }
        while self.entries.len() > bound {
            if !checkpoint(ctx).await {
                break;
            }
            let (task, step, entry) = self.entries.pop().expect("above the bound");
            let restored = match &entry {
                Change::Window(entry) => restore(ctx, entry).await,
                Change::NewFile => Restored::Not,
            };
            ctx.tracer.mark(
                ROLLBACK_MARK,
                None,
                Some(&ctx.name),
                json!({"label": entry.label(), "restored": restored.as_str()}),
            );
            match restored {
                Restored::Done => {
                    report.undone += 1;
                    report.restored.push(entry.label().to_string());
                }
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
    // An app on the blackout list: no driver call of any kind.
    if !ctx.cfg.blackout_list().allows(&entry.bundle_id) {
        return Restored::Not;
    }
    let (before, after) = match &entry.kind {
        UndoKind::ValueChange { before, after, .. }
        | UndoKind::DocumentChange { before, after, .. } => (before, after),
        UndoKind::Irreversible(_) => return Restored::Not,
    };
    let document = matches!(&entry.kind, UndoKind::DocumentChange { .. });
    // Read the field first, before anything is shown: the recorded element, or its one match
    // when it went stale, and what it holds now.
    let read = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Restored::Stopped,
        read = field_now(ctx, entry) => read,
    };
    let Some((mut field, now)) = read else {
        return Restored::Not;
    };
    // The user changed it since (or it cannot be read): their edit is never overwritten.
    if now.as_deref() != Some(after.as_str()) {
        return Restored::Not;
    }
    // Show it before it lands: the cursor at the field, then the glide.
    let id = ctx.ids.next();
    draw_cursor(ctx, id, field.frame, entry.label());
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => {
            clear(ctx, id);
            return Restored::Stopped;
        }
        () = sleep(Duration::from_millis(glide_ms(ctx.cfg.cursor_speed_ms))) => {}
    }
    // Stop and the gate get their say. A pause means the user may have edited the field
    // meanwhile: read it again, still before the commit point, and leave their edit alone;
    // that read is itself followed by another say. Before a whole-document write,
    // always check the title and exact text again after the glide.
    let mut recheck = document;
    loop {
        let held = ctx.gate.is_paused();
        if !checkpoint(ctx).await {
            clear(ctx, id);
            return Restored::Stopped;
        }
        if !held && !recheck {
            break;
        }
        recheck = false;
        let read = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => {
                clear(ctx, id);
                return Restored::Stopped;
            }
            read = field_now(ctx, entry) => read,
        };
        match read {
            Some((fresh, now)) if now.as_deref() == Some(after.as_str()) => field = fresh,
            _ => {
                clear(ctx, id);
                return Restored::Not;
            }
        }
        // The cursor's TTL may have run out. Redraw it in place.
        if held {
            draw_cursor(ctx, id, field.frame, entry.label());
        }
    }
    // The commit point: from here the restore is sent and allowed to finish.
    let out = ctx
        .driver
        .set_value(ctx.session.as_str(), &field, before)
        .await
        .is_ok_and(|o| o.ok);
    let out = out
        && (!document
            || field_now(ctx, entry)
                .await
                .is_some_and(|(_, now)| now.as_ref() == Some(before)));
    clear(ctx, id);
    if out { Restored::Done } else { Restored::Not }
}

/// The field in a fresh snapshot and its value (`None` when it cannot be read): the recorded
/// element when it is still there, else the one element that matches its (role, label, path).
/// `None` when neither is there, when more than one matches, or when the window's app is on
/// the blackout list.
async fn field_now(ctx: &AgentCtx, entry: &UndoEntry) -> Option<(ElementRef, Option<String>)> {
    let (target, sel) = match &entry.kind {
        UndoKind::DocumentChange { title, .. } => {
            let snap = edit::read(ctx, entry.win).await.ok()?;
            if snap.info.title != *title {
                return None;
            }
            // edit::read has validated and labelled the single editable text area.
            let el = snap
                .elements
                .iter()
                .find(|e| e.role == "AXTextArea" && e.label == edit::BODY)?;
            return Some((ElementRef::from_element(entry.win, el), el.value.clone()));
        }
        UndoKind::ValueChange { target, sel, .. } => (target, sel),
        UndoKind::Irreversible(_) => return None,
    };
    let snap = ctx.driver.snapshot(&ctx.session, entry.win).await.ok()?;
    if !ctx.cfg.blackout_list().allows(&snap.info.bundle_id) {
        return None;
    }
    let el = snap
        .elements
        .iter()
        .find(|e| e.token == target.token && sel.matches(e))
        .or_else(|| sel.find_unique(&snap))?;
    Some((
        ElementRef::from_element(snap.info.win, el),
        el.value.clone(),
    ))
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
