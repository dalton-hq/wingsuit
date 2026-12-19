//! Deterministic edits for a single, saved TextEdit plain-text document. A model can
//! neither request this action nor supply its output. A display string is never enough
//! to rewrite a field. We need the exact AX value before, at commit and on read-back.

use super::{
    AgentCtx, Aim, Deadline, DriveEnd, DriveHost, Goal, Intent, Phase, StepOutcome, copy, step,
    sysprompt,
};
use crate::{plan, risk::RiskCategory, verify};
use serde_json::json;
use wingsuit_hands::DriverError;
use wingsuit_proto::screen::{ActionKind, Element, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::names;

pub(crate) mod save;

pub(crate) const BODY: &str = "document text";
pub(crate) const CHANGED: &str = "The document changed. I stopped before the next step.";

pub(crate) fn plain(win: &WindowInfo) -> bool {
    win.bundle_id == "com.apple.TextEdit" && win.title.to_ascii_lowercase().ends_with(".txt")
}

/// Require the only text area, not a search box or a field on a sheet.
fn body(snap: &WindowSnapshot) -> Option<&Element> {
    if !plain(&snap.info)
        || !sysprompt::usable(&snap.info)
        || sysprompt::asks_to_allow(snap)
        || snap
            .elements
            .iter()
            .any(|e| matches!(e.role.as_str(), "AXSheet" | "AXDialog"))
    {
        return None;
    }
    let mut docs = snap.elements.iter().filter(|e| e.role == "AXTextArea");
    let el = docs.next()?;
    (docs.next().is_none()
        && el.enabled
        && !verify::is_secure(el)
        && !plan::names_secret(&el.label)
        && !el.token.is_empty()
        && el.frame.intersects(&snap.info.frame))
    .then_some(el)
}

pub(crate) async fn read(ctx: &AgentCtx, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
    checked_read(ctx, win, None).await
}

/// Read a named source in the background without relaxing the main-window
/// requirement on edit, revalidation, rollback or save.
pub(crate) async fn read_source(
    ctx: &AgentCtx,
    expected: &WindowInfo,
) -> Result<WindowSnapshot, DriverError> {
    checked_read(ctx, expected.win, Some(expected)).await
}

/// A Save receipt or verified disk bytes still need the exact leased editor.
/// Its main window can change. Never accept a different same-named file or
/// authorize more input. Only a transient refusal gets one more read.
pub(crate) async fn saved(
    ctx: &AgentCtx,
    before: &WindowSnapshot,
    original_url: Option<&str>,
) -> Option<WindowSnapshot> {
    use std::time::Duration;
    let expected = body(before)?.value.as_deref()?;
    let held = save::guard(ctx, before.info.win)?;
    let read = async {
        for attempt in 0..2 {
            if !held() {
                return None;
            }
            match read_source(ctx, &before.info).await {
                Ok(after) => {
                    let text = body(&after)?.value.as_deref()?;
                    if text != expected || !held() {
                        return None;
                    }
                    // A transient metadata refusal can only lead to another
                    // complete editor read. A conflicting URL ends the proof.
                    match original_url {
                        None => return held().then_some(after),
                        Some(url) => match ctx.driver.document_url(&after.info).await {
                            Some(current) if current == url => return held().then_some(after),
                            None if attempt == 0 => {}
                            _ => return None,
                        },
                    }
                }
                Err(DriverError::NotFound(_) | DriverError::Timeout) if attempt == 0 => {}
                Err(_) => return None,
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
        None
    };
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => None,
        result = tokio::time::timeout(Duration::from_millis(650), read) => result.ok().flatten(),
    }
}

async fn checked_read(
    ctx: &AgentCtx,
    win: WindowRef,
    source: Option<&WindowInfo>,
) -> Result<WindowSnapshot, DriverError> {
    let mut snap = ctx.driver.snapshot(&ctx.session, win).await?;
    let unavailable = || DriverError::NotFound("complete document".into());
    // A different or unsafe source must not be mistaken for a transient AX refusal.
    let lost = || match source {
        Some(_) => DriverError::StaleElement(BODY.into()),
        None => unavailable(),
    };
    if snap.info.win != win || !ctx.cfg.blackout_list().allows(&snap.info.bundle_id) {
        return Err(lost());
    }
    let el = body(&snap).ok_or_else(lost)?;
    let exact = if let Some(source) = source {
        if source.title != snap.info.title || source.bundle_id != snap.info.bundle_id {
            return Err(lost());
        }
        ctx.driver.read_only_document(&snap.info).await
    } else {
        ctx.driver.document_text(&snap.info).await
    }
    .ok_or_else(unavailable)?;
    if exact.trim().is_empty()
        || exact.encode_utf16().count() > 4096
        || plan::names_secret(&exact)
        || exact.contains(['\0', '\u{fffc}'])
        || exact.trim_end().ends_with('…')
        || el.value.as_deref().map(str::trim) != Some(exact.trim())
        || ctx.typed_secrets().iter().any(|s| exact.contains(s))
    {
        return Err(lost());
    }
    let idx = el.idx;
    let el = snap
        .elements
        .iter_mut()
        .find(|e| e.idx == idx)
        .ok_or_else(lost)?;
    // TextEdit can use the text itself as the AX label. Never display it on the
    // cursor or log it, and keep a stable selector across this edit and undo.
    el.label = BODY.into();
    el.value = Some(exact);
    Ok(snap)
}

pub(crate) struct Document {
    pub title: String,
    pub expected: String,
    pub(crate) handoff: Option<std::sync::Arc<super::append::Handoff>>,
}

impl Document {
    pub(crate) fn field<'a>(&self, snap: &'a WindowSnapshot) -> Option<&'a Element> {
        let el = body(snap)?;
        (self.title == snap.info.title
            && el.label == BODY
            && el.value.as_ref() == Some(&self.expected))
        .then_some(el)
    }
}

pub(super) fn append_line(before: &str, item: &str) -> String {
    let end = if before.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if before.ends_with('\n') {
        format!("{before}{item}{end}")
    } else {
        format!("{before}{end}{item}")
    }
}

pub(crate) fn leased(ctx: &AgentCtx, win: WindowRef) -> bool {
    ctx.leases
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .holder(win)
        .as_deref()
        == Some(&ctx.name)
}

pub(super) struct Step {
    pub title: &'static str,
    pub aim: Aim,
    pub keys: Option<&'static str>,
    pub text: Option<String>,
    pub count: usize,
    pub risk: Option<RiskCategory>,
}

/// Keep native formatting and plain-text changes on the same guarded action
/// path. A failed check ends the sequence before the next shortcut.
pub(super) async fn execute(
    ctx: &AgentCtx,
    win: &WindowInfo,
    goal: &Goal,
    host: &dyn DriveHost,
    actions: &mut super::ActionLog,
    ends: &Deadline<'_>,
    steps: Vec<Step>,
) -> DriveEnd {
    if ctx.cfg.drive.max_actions.saturating_sub(actions.attempts) < steps.len() {
        return DriveEnd::Stopped(copy::DRIVE_BUDGET.into());
    }
    for Step {
        title,
        aim,
        keys,
        text,
        count,
        risk,
    } in steps
    {
        if ctx.cancel.is_cancelled() {
            return DriveEnd::Cancelled;
        }
        if ends.passed() {
            return DriveEnd::Stopped(copy::DRIVE_TOO_LONG.into());
        }
        let line = host.line(title);
        // A format command is a shortcut even when no key does it (an exact size).
        let shortcut = keys.is_some() || matches!(aim, Aim::Format(_));
        let span = ctx
            .tracer
            .start(names::DRIVE_ACTION)
            .utterance(goal.utterance)
            .agent(&ctx.name)
            .attr("do", json!(if shortcut { "key" } else { "edit" }));
        actions.attempts += 1;
        let intent = Intent {
            utterance: goal.utterance,
            phase: Phase::EndOfTurn,
            text: if keys.is_none()
                && let Aim::Document(doc) = &aim
                && let Some(transfer) = &doc.handoff
            {
                transfer.preview.clone()
            } else if count == 0
                && risk == Some(RiskCategory::Delete)
                && let (Aim::Document(doc), Some(new)) = (&aim, &text)
            {
                format!(
                    "{} lines with {} selected rows",
                    doc.expected.lines().count(),
                    new.lines().count()
                )
            } else if count > 1 {
                format!("{count} matches")
            } else {
                title.into()
            },
            dictation: text,
            hint: None,
            keys: keys.map(str::to_owned),
        };
        let kind = if shortcut {
            ActionKind::Shortcut
        } else {
            ActionKind::Type
        };
        // A native menu may expose no diff for font or orientation. We can
        // proceed to Save on delivery, but only a verified Save finishes.
        let intermediate = matches!(aim, Aim::Format(_)) && keys != Some("cmd+s");
        let mut result = step::drive_action(ctx, win, &intent, kind, aim, risk).await;
        // Keep the document selector stable through readback. A new AX
        // snapshot may issue a fresh token for the very same field.
        if keys == Some("cmd+s")
            && let StepOutcome::Done { label, .. } | StepOutcome::WouldDo { label, .. } =
                &mut result.stepped.out
        {
            *label = title.into();
        }
        actions.record(&result.stepped.out);
        let failed = match result.stepped.out {
            StepOutcome::Done { .. } if result.stepped.verified || intermediate => None,
            StepOutcome::WouldDo { .. } => None,
            StepOutcome::Cancelled => Some(DriveEnd::Cancelled),
            StepOutcome::Failed(reason) => Some(DriveEnd::Stopped(reason)),
            StepOutcome::Done { .. } => Some(DriveEnd::Stopped(
                "I couldn't verify the change. Please check the document.".into(),
            )),
            _ if result.lost => Some(DriveEnd::Stopped(CHANGED.into())),
            other => Some(DriveEnd::Ended(other)),
        };
        host.line_end(line, failed.is_none());
        span.attr(
            "outcome",
            json!(if failed.is_none() { "done" } else { "stopped" }),
        )
        .end();
        if let Some(end) = failed {
            return end;
        }
    }
    DriveEnd::Done { answer: None }
}
