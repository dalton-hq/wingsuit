//! Composed text: "write a note about lunch" streams the Compose role's words into a field.
//!
//! - **Text fields only.** Never a button, and never a password field.
//! - **Visible.** The ghost cursor shows at the field, labelled "Writing", before the first
//!   word goes in.
//! - **Whole words.** Deltas are buffered until whitespace, and each run of whole words is one
//!   `type_text`, so a stop never leaves half a word.
//! - **Undoable.** Once the words are in, the field's value from before and the value they
//!   left are logged for "undo that", which puts the old value back.
//! - **Failures put the field back.** A stop reason other than `end_turn`, an empty reply, or
//!   an error restores the field (`set_value`) and retries once on another model. Haiku has no
//!   server-side fallback, so the client falls back itself: to the Plan role's cloud model
//!   (Opus 5.5 by default) in cloud mode, or to `local_compose` again otherwise. Local-only
//!   mode never reaches the cloud, retry included. A second failure shows "I couldn't write
//!   that."
//! - **No retry when it cannot help.** A refusal is never retried. Neither is a failure after
//!   words went into a field that could not be put back (its value could not be read, or
//!   `set_value` failed): the bar says text was left, and the undo log records the step.
//! - **Stop stops at once.** The stream is dropped and nothing more is typed, and the step
//!   ends as cancelled. The field is left as it is: a restore is an action, and nothing acts
//!   after Stop. "undo that" can restore it.

use serde_json::json;
use tokio::sync::mpsc;
use wingsuit_hands::ElementRef;
use wingsuit_llm::router::{LlmRole, LlmRouter};
use wingsuit_llm::{Effort, LlmClient, LlmError, LlmEvent, LlmRequest, Part, StopReason};
use wingsuit_proto::messages::{AgentState, CoreMsg, Mark};
use wingsuit_proto::screen::Rect;
use wingsuit_trace::names;

use crate::agent::AgentCtx;
use crate::commit::is_text_role;
use crate::copy;
use crate::fallback::system_prompt;
use crate::rollback::{UndoEntry, UndoKind};
use crate::skills::Selector;
use crate::spans::QUOTE_MARKERS;
use crate::ui::bar_problem;
use crate::verify;
use crate::vision::user;

/// The Compose role's stable instructions (≥ 512 tokens, so the prompt cache applies).
pub const PROMPT: &str = include_str!("prompts/compose.md");
/// The ghost cursor's label while words go in.
pub const WRITING: &str = "Writing";
/// On the bar when composing failed twice.
pub const COMPOSE_FAILED: &str = "I couldn't write that. Say it yourself or try again.";
/// Phrases that ask for composed text (pinned), as whole words. "an" reads as "a", so "write a"
/// is in "write an email" and "draft a" in "draft an answer". "write" may also have one word
/// before its "a" ("write me a", "write Sam an email"): see [`is_compose`].
const PHRASES: [&str; 7] = [
    "write a",
    "draft a",
    "compose",
    "reply with",
    "something about",
    "a reply",
    "a note about",
];
/// What "draft [the|my] …" composes: "draft the email to Sam", "draft reply to Dana".
const DRAFT_FIELDS: [&str; 4] = ["email", "reply", "note", "message"];
/// What may come before the verb "draft": nothing, "please" or "can you" ("*please* draft
/// the email to Sam"). After anything else it is the noun: "delete draft email", "send the
/// draft".
const DRAFT_LEADS: [&[&str]; 4] = [&[], &["please"], &["can", "you"], &["can", "you", "please"]];
/// Output budget: room for adaptive thinking before the text.
const MAX_TOKENS: u32 = 2048;
/// Deltas that may queue before the model waits for the typing.
const DELTAS: usize = 64;

/// Whether a command asks for composed text: it contains one of the compose phrases, "write"
/// with one word between it and "a" ("write her a note"), or the verb "draft" before [the|my]
/// and a field noun ("draft the email to Sam", "draft reply to Dana"; the verb only at the
/// start, or after "please" or "can you"), and no quote marker
/// (with a marker, the user's own words follow and are typed as said). All are matched as
/// whole words, with "an" read as "a": "write an apology" contains "write a", but "click
/// Drafts" and "delete the draft" do not contain "draft a".
pub fn is_compose(command: &str) -> bool {
    let words: Vec<String> = command
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    let padded = format!(" {} ", words.join(" "));
    let has = |phrase: &&str| padded.contains(&format!(" {phrase} "));
    // "an" is "a" for the phrases ("write an email"); the markers are matched as said.
    let articles: Vec<&str> = words
        .iter()
        .map(|w| if w == "an" { "a" } else { w.as_str() })
        .collect();
    let plain = format!(" {} ", articles.join(" "));
    let contains = |phrase: &&str| plain.contains(&format!(" {phrase} "));
    let write_x_a = articles.windows(3).any(|w| w[0] == "write" && w[2] == "a");
    // "draft [the|my] email": the verb, not "the draft" or "delete draft email".
    let draft_field = articles.iter().enumerate().any(|(i, w)| {
        let verb = *w == "draft" && DRAFT_LEADS.iter().any(|lead| articles[..i] == **lead);
        let rest = &articles[i + 1..];
        let rest = match rest {
            [det, rest @ ..] if ["the", "my"].contains(det) => rest,
            rest => rest,
        };
        verb && rest.first().is_some_and(|n| DRAFT_FIELDS.contains(n))
    });
    (PHRASES.iter().any(contains) || write_x_a || draft_field) && !QUOTE_MARKERS.iter().any(has)
}

/// Whether composed text may go into an element: a text field, area or search field, never a
/// password field.
pub(crate) fn takes_text(role: &str, secure: bool) -> bool {
    is_text_role(role) && !secure
}

/// The field composed text goes into, as read before the first word.
pub(crate) struct Field {
    pub target: ElementRef,
    pub sel: Selector,
    pub frame: Rect,
    /// The value it had: what a failure or "undo that" puts back. `None` when it could not be
    /// read: nothing is then put back, and "undo that" says it cannot.
    pub before: Option<String>,
    /// The window's app, for the undo log's blackout check.
    pub bundle_id: String,
}

/// Streams the Compose role's text for `instruction` (with `context`: where it goes) into
/// `target`. Returns the characters typed. On a stop it returns what was typed so far; on a
/// failure the field is back to its value from before and the error comes back. A target that
/// takes no text (a button, a password field) is refused before any model is asked.
pub async fn compose_into(
    ctx: &AgentCtx,
    target: &ElementRef,
    instruction: &str,
    context: &str,
) -> Result<usize, LlmError> {
    let snap = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Ok(0),
        snap = ctx.driver.snapshot(&ctx.session, target.win) => {
            snap.map_err(|e| LlmError::Http(e.to_string()))?
        }
    };
    // Nothing from a blackout app goes to any model.
    if !ctx.cfg.blackout_list().allows(&snap.info.bundle_id) {
        let text = copy::blackout(&snap.info.app_name);
        ctx.ui.send(CoreMsg::Bar(bar_problem(&ctx.name, &text)));
        return Err(LlmError::Blocked(text));
    }
    let el = snap
        .elements
        .iter()
        .find(|e| e.token == target.token)
        .ok_or_else(|| LlmError::Parse("the field is gone".into()))?;
    if !takes_text(&el.role, verify::is_secure(el)) {
        return Err(LlmError::Parse(format!(
            "composed text goes only into a text field, not {}",
            el.role
        )));
    }
    let field = Field {
        target: ElementRef::from_element(snap.info.win, el),
        sel: Selector::of(el),
        frame: el.frame,
        before: el.value.clone(),
        bundle_id: snap.info.bundle_id.clone(),
    };
    compose_with(ctx, &field, instruction, context, ctx.ids.next())
        .await
        .map(|c| c.typed)
        .map_err(|f| f.err)
}

/// What composing typed.
pub(crate) struct Composed {
    /// Characters typed.
    pub typed: usize,
    /// Stop ended it: nothing more was typed after it.
    pub stopped: bool,
}

/// Why composing failed, and what the bar says about it.
pub(crate) struct ComposeFailed {
    pub err: LlmError,
    /// The bar's text ([`COMPOSE_FAILED`], or [`copy::COMPOSE_PARTIAL`]).
    pub shown: &'static str,
}

/// How one streamed attempt ended.
enum Streamed {
    /// The model finished (`end_turn`) and every word is in.
    Done(usize),
    /// Stop: nothing more was typed.
    Stopped(usize),
    /// The model failed; `typed` characters had gone in. Worth the one retry.
    Failed { err: LlmError, typed: usize },
    /// The app did not take the words, or the model refused: another model would not help, and
    /// a refusal is never retried (a `reasoning_extraction` refusal must not be, and a refusal
    /// carries no category to tell it apart).
    Refused { err: LlmError, typed: usize },
}

/// [`compose_into`] for a field already read, with the ghost cursor under mark `cursor` (the
/// step's own cursor, redrawn in place).
pub(crate) async fn compose_with(
    ctx: &AgentCtx,
    field: &Field,
    instruction: &str,
    context: &str,
    cursor: u64,
) -> Result<Composed, ComposeFailed> {
    let failed = |err| ComposeFailed {
        err,
        shown: COMPOSE_FAILED,
    };
    let Some(llm) = ctx.llm.clone() else {
        return Err(failed(LlmError::Blocked(
            "no language model is set up".into(),
        )));
    };
    draw_cursor(ctx, cursor, field);
    let req = LlmRequest {
        system: system_prompt(PROMPT, &ctx.cfg.instructions),
        messages: user(vec![Part::Text(format!(
            "<context>{context}</context>\n<request>{instruction}</request>"
        ))]),
        max_tokens: MAX_TOKENS,
        effort: Some(Effort::Low),
        json_schema: None,
    };
    let mut logged = false;
    let mut last = LlmError::Http("not tried".into());
    for (client, model) in [llm.pick(LlmRole::Compose), retry_model(&llm)] {
        if ctx.cancel.is_cancelled() {
            return Ok(Composed {
                typed: 0,
                stopped: true,
            });
        }
        let (err, typed, retry) =
            match stream_into(ctx, client.as_ref(), &model, &req, field, &mut logged).await {
                Streamed::Done(n) | Streamed::Stopped(n) => {
                    if logged {
                        log_undo(ctx, field).await;
                    }
                    return Ok(Composed {
                        typed: n,
                        stopped: ctx.cancel.is_cancelled(),
                    });
                }
                Streamed::Failed { err, typed } => (err, typed, true),
                Streamed::Refused { err, typed } => (err, typed, false),
            };
        // A model too big for this Mac would be refused again: never retried.
        let retry = retry && !matches!(err, LlmError::NotEnoughMemory(_));
        ctx.tracer.mark(
            "compose.failed",
            None,
            Some(&ctx.name),
            json!({"model": model, "error": err.to_string()}),
        );
        // Stop wins over the restore: nothing acts after Stop.
        if ctx.cancel.is_cancelled() {
            return Err(failed(err));
        }
        // Words went into a field whose value could not be read, or could not be put back:
        // another model's words would only go in after them. Say so, and log it for "undo
        // that".
        if typed > 0 && !restore(ctx, field).await {
            log_undo(ctx, field).await;
            ctx.ui.send(CoreMsg::OverlayClear { id: Some(cursor) });
            ctx.ui
                .send(CoreMsg::Bar(bar_problem(&ctx.name, copy::COMPOSE_PARTIAL)));
            return Err(ComposeFailed {
                err,
                shown: copy::COMPOSE_PARTIAL,
            });
        }
        last = err;
        if !retry {
            break;
        }
    }
    ctx.ui.send(CoreMsg::OverlayClear { id: Some(cursor) });
    // A model too big for this Mac: the bar says which, and what to pick instead.
    let shown = match &last {
        LlmError::NotEnoughMemory(msg) => msg.as_str(),
        _ => COMPOSE_FAILED,
    };
    ctx.ui.send(CoreMsg::Bar(bar_problem(&ctx.name, shown)));
    Err(failed(last))
}

/// The one retry: the Plan role's cloud model in cloud mode, else `local_compose` again.
fn retry_model(llm: &LlmRouter) -> (std::sync::Arc<dyn LlmClient>, String) {
    if llm.uses_cloud() {
        llm.pick(LlmRole::Plan)
    } else {
        llm.pick(LlmRole::Compose)
    }
}

/// Where the last whole word of `buf` ends: just past its last whitespace.
fn whole_words_end(buf: &str) -> Option<usize> {
    let (i, c) = buf.char_indices().rev().find(|(_, c)| c.is_whitespace())?;
    Some(i + c.len_utf8())
}

/// One attempt: streams `req` and types each run of whole words as it completes. Stop is
/// checked before every run. The stream's own answer is read before buffered deltas, so text
/// that streamed before an error or a refusal is discarded, never typed.
async fn stream_into(
    ctx: &AgentCtx,
    client: &dyn LlmClient,
    model: &str,
    req: &LlmRequest,
    field: &Field,
    logged: &mut bool,
) -> Streamed {
    let (tx, mut rx) = mpsc::channel(DELTAS);
    let stream = client.stream(model, req, tx);
    tokio::pin!(stream);
    let mut finished = false;
    let mut buf = String::new();
    let mut typed = 0usize;
    loop {
        let delta = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return Streamed::Stopped(typed),
            res = &mut stream, if !finished => {
                match res {
                    Ok(r) if matches!(r.stop, StopReason::Refusal(_)) => {
                        let err = LlmError::Refused(None);
                        return Streamed::Refused { err, typed };
                    }
                    Err(err @ LlmError::Refused(_)) => return Streamed::Refused { err, typed },
                    Ok(r) if r.stop != StopReason::EndTurn => {
                        let err = LlmError::Parse(format!("stopped early: {:?}", r.stop));
                        return Streamed::Failed { err, typed };
                    }
                    Ok(r) if r.text.trim().is_empty() => {
                        let err = LlmError::Parse("empty reply".into());
                        return Streamed::Failed { err, typed };
                    }
                    Ok(_) => finished = true,
                    Err(err) => return Streamed::Failed { err, typed },
                }
                continue;
            }
            d = rx.recv() => d,
        };
        let run = match delta {
            Some(LlmEvent::TextDelta(d)) => {
                buf.push_str(&d);
                match whole_words_end(&buf) {
                    Some(cut) if !buf[..cut].trim().is_empty() => buf.drain(..cut).collect(),
                    _ => continue,
                }
            }
            // A thinking model has nothing to type yet.
            Some(LlmEvent::Working) => continue,
            // The channel closes once the stream has answered: the last word goes in.
            None if finished => std::mem::take(&mut buf),
            None => continue,
        };
        if !run.trim().is_empty() {
            match type_run(ctx, field, &run, logged).await {
                Ok(n) => typed += n,
                Err(err) => return Streamed::Refused { err, typed },
            }
        }
        if delta_done(finished, &rx, &buf) {
            return Streamed::Done(typed);
        }
    }
}

/// The stream answered, its channel is drained, and nothing is left to type.
fn delta_done(finished: bool, rx: &mpsc::Receiver<LlmEvent>, buf: &str) -> bool {
    finished && rx.is_closed() && rx.is_empty() && buf.is_empty()
}

/// Types one run of whole words. `logged` is set once any run lands.
async fn type_run(
    ctx: &AgentCtx,
    field: &Field,
    run: &str,
    logged: &mut bool,
) -> Result<usize, LlmError> {
    match ctx.driver.type_text(&ctx.session, &field.target, run).await {
        Ok(o) if o.ok => {
            *logged = true;
            Ok(run.chars().count())
        }
        Ok(o) => Err(LlmError::Http(format!("not typed: {}", o.detail))),
        Err(e) => Err(LlmError::Http(e.to_string())),
    }
}

/// Puts the field back to its value from before, and says whether it landed. A value that
/// could not be read is never guessed: that is a restore that did not land. An error and an
/// outcome that is not `ok` both mean it did not.
async fn restore(ctx: &AgentCtx, field: &Field) -> bool {
    let Some(before) = &field.before else {
        return false;
    };
    ctx.driver
        .set_value(&ctx.session, &field.target, before)
        .await
        .is_ok_and(|o| o.ok)
}

/// Logs the composed text for "undo that", once it is in: the value from before and the one
/// the words left, read back. Either one unreadable makes it a step that cannot be put back.
async fn log_undo(ctx: &AgentCtx, field: &Field) {
    let after = ctx
        .driver
        .snapshot(&ctx.session, field.target.win)
        .await
        .ok()
        .and_then(|snap| {
            snap.elements
                .iter()
                .find(|e| e.token == field.target.token)
                .or_else(|| field.sel.find_unique(&snap))
                .and_then(|e| e.value.clone())
        });
    let kind = match (field.before.clone(), after) {
        (Some(before), Some(after)) => UndoKind::ValueChange {
            target: field.target.clone(),
            sel: field.sel.clone(),
            before,
            after,
        },
        _ => UndoKind::Irreversible(field.sel.label.clone()),
    };
    ctx.undo.lock().await.push(UndoEntry {
        win: field.target.win,
        bundle_id: field.bundle_id.clone(),
        kind,
    });
}

/// The ghost cursor at the field, labelled "Writing", with a fresh TTL.
fn draw_cursor(ctx: &AgentCtx, id: u64, field: &Field) {
    let (x, y) = field.frame.center();
    ctx.ui.send(CoreMsg::OverlayDraw {
        id,
        mark: Mark::GhostCursor {
            agent: ctx.name.clone(),
            x,
            y,
            label: format!("{} · {WRITING}", ctx.name),
            state: AgentState::Working,
        },
        ttl_ms: Some(ctx.cfg.mark_ttl_ms),
    });
    ctx.tracer.mark(
        names::OVERLAY_SHOWN,
        None,
        Some(&ctx.name),
        json!({"mark": "ghost_cursor", "action": "compose", "label": field.sel.label}),
    );
}
