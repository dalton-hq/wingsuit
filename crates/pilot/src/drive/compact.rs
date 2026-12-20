//! Extra grounding for the local 2B and 4B planners. A document check consumes the same
//! retry and observation ticket as a malformed plan. No action runs during the check.

use super::{
    Act, LlmRequest, Observed, TurnAnswer, Verb, element, is_document_body, system_prompt,
};
use crate::{commit, secrets, verify};
use serde_json::json;
use wingsuit_llm::ollama::{COMPACT_MODEL, SMALL_MODEL};

/// Use the tested preset tags only. A custom tag can have different weights or instructions.
pub(super) fn supports(model: &str) -> bool {
    matches!(model, COMPACT_MODEL | SMALL_MODEL)
}

pub(super) const PROMPT: &str = concat!(
    include_str!("../prompts/drive-local.md"),
    "\n",
    include_str!("../prompts/drive-compact.md"),
);

/// A similar control in the current window can distract the 4B from the app
/// requested. Keep short goals beside the decision without duplicating long dictation.
pub(super) fn remind_app(text: &mut String, goal: &str) {
    if goal.len() <= 512 {
        let reminder = include_str!("../prompts/drive-app-check.md").trim();
        text.push_str(&format!("\n{reminder}\n<goal>{goal}</goal>"));
    }
}

#[derive(Clone, Copy)]
pub(super) struct Occupied<'a> {
    obs: &'a Observed,
    n: u32,
    implicit: bool,
}

/// A single native document body, possibly alongside a search or title field.
/// Never infer emptiness from a missing value or echo any of the field's contents.
pub(super) fn document<'a>(obs: &'a Observed, text: &mut String) -> Option<Occupied<'a>> {
    if obs.theirs || obs.page || obs.unread {
        return None;
    }
    let fields = obs.list.items.iter().filter_map(|c| {
        let e = element(obs, c.n)?;
        commit::is_text_role(&e.role).then_some((c, e))
    });
    let mut bodies = fields
        .clone()
        .filter(|(_, e)| is_document_body(&obs.snap.info, e));
    let (candidate, el) = bodies.next()?;
    if bodies.next().is_some()
        || candidate.line.contains(wingsuit_eyes::candidates::HIDDEN)
        || verify::is_secure(el)
        || secrets::names_secret(&el.label)
    {
        return None;
    }
    let n = candidate.n;
    let only_field = fields.count() == 1;
    if el.value.as_ref()?.is_empty() {
        if only_field {
            text.push_str(&format!("\nThe document body is empty. Its number is {n}. This field accepts multiple lines in a single action."));
        }
        None
    } else {
        Some(Occupied {
            obs,
            n,
            implicit: only_field || el.focused,
        })
    }
}

pub(super) struct Review<'a> {
    obs: &'a Observed,
    standalone: Option<Act>,
}

impl<'a> Occupied<'a> {
    pub(super) fn proposed_write(self, turn: &TurnAnswer) -> Option<Review<'a>> {
        // Within a batch an unnumbered type goes to the last field targeted,
        // even when a different field was focused in the observation.
        let mut implicit = self.implicit;
        let write = turn.actions.iter().find(|a| {
            if matches!(a.verb, Verb::Click | Verb::Select | Verb::Type | Verb::Set)
                && let Some(n) = a.n
                && element(self.obs, n).is_some_and(|e| commit::is_text_role(&e.role))
            {
                implicit = n == self.n;
            }
            matches!(a.verb, Verb::Type | Verb::Set) && a.n.map_or(implicit, |n| n == self.n)
        })?;
        // A write after New or Select cannot safely be run without its prerequisites.
        Some(Review {
            obs: self.obs,
            standalone: (turn.actions.len() == 1).then(|| write.clone()),
        })
    }
}

pub(super) fn reconsider(req: &mut LlmRequest, instructions: &str) {
    const CHECK: &str = "First choose action_kind from the goal. For create_new_document, including taking a note or preparing a new list, start a separate blank item using its listed New button or New menu before writing. For edit_current_document, only edit the current content if the goal asks. If a document is already blank, use it. For answer_question or task_complete, finish without actions if the answer or result is visible.";
    req.system = system_prompt(&format!("{PROMPT}{CHECK}"), instructions);
    let schema = req.json_schema.as_mut().expect("local planner schema");
    schema["properties"]["action_kind"] = json!({
        "type":"string", "enum":["answer_question","task_complete","switch_app",
                                 "create_new_document","edit_current_document","other"]
    });
    schema["required"]
        .as_array_mut()
        .expect("required planner fields")
        .insert(0, json!("action_kind"));
    schema["properties"]["actions"]["maxItems"] = json!(1);
    // Ollama emits fields in schema order. Decide intent before generating actions.
    schema["properties"].as_object_mut().unwrap().sort_keys();
}

/// A create decision can only open a new item. Editing requires the two proposals
/// to agree on the write, including the target, operation and exact text.
pub(super) fn confirmed(Review { obs, standalone }: Review<'_>, turn: &TurnAnswer) -> bool {
    let new = |s: &str| s == "New" || s.starts_with("New ");
    match (turn.action_kind.as_deref(), turn.actions.as_slice()) {
        (_, []) if turn.ask.is_some() => true,
        (Some("answer_question" | "task_complete"), []) => turn.done && turn.answer.is_some(),
        (Some("edit_current_document"), [act]) => standalone.as_ref() == Some(act),
        (Some("create_new_document"), [act]) => match act.verb {
            Verb::Menu => obs.menus.iter().any(|m| {
                m.enabled
                    && act.path.as_ref() == Some(&m.path)
                    && (m.shortcut.as_deref() == Some("cmd+n")
                        || m.path.last().is_some_and(|s| new(s)))
            }),
            Verb::Key => {
                act.keys.as_deref() == Some("cmd+n")
                    && obs
                        .menus
                        .iter()
                        .any(|m| m.enabled && m.shortcut == act.keys)
            }
            Verb::Click if act.at.is_none() && act.how.is_none() => act
                .n
                .and_then(|n| element(obs, n))
                .is_some_and(|e| e.role == "AXButton" && new(&e.label)),
            _ => false,
        },
        _ => false,
    }
}
