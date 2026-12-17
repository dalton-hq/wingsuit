//! The LLM as a fallback for the picker: an unsure pick, and deep think before the Stuck card.
//!
//! - **Unsure pick.** When the picker's confidence is in `[0.2, ask)`, the Plan role sees the
//!   same numbered list and answers `{n}`. The answer counts only when `n` is among the top 3
//!   candidates by score; the step then takes it at 0.75. Anything else, and the step asks.
//! - **Deep think on Stuck.** Before the Stuck card goes up, one Deep-role call with the
//!   window's screenshot (when it may be taken) and the numbered list answers `{n | point}`.
//!
//! Requests carry no reasoning fields (they trigger `reasoning_extraction` refusals, which no
//! fallback retries), each role's prompt is a stable prefix with the user's own instructions
//! after it, and every call is a single turn.

use serde_json::{Value, json};
use wingsuit_eyes::candidates::{Candidate, CandidateList};
use wingsuit_llm::router::{LlmRole, LlmRouter};
use wingsuit_llm::{Effort, LlmRequest, Part, StopReason};
use wingsuit_proto::screen::Rect;

use crate::agent::AgentCtx;
use crate::vision::{DEEP_PROMPT, claude_point, fit_for_claude, holo_point, holo_schema, user};

/// The pick role's stable instructions (≥ 512 tokens, so the prompt cache applies).
pub const PICK_PROMPT: &str = include_str!("prompts/pick.md");

/// The lowest picker confidence worth a second opinion (pinned). Below it the step asks.
pub const LLM_PICK_MIN: f32 = 0.2;
/// The confidence an accepted LLM pick is taken at (pinned).
pub const LLM_PICK_CONF: f32 = 0.75;
/// Only an answer among this many best-scored candidates counts.
const TOP: usize = 3;
const PICK_MAX_TOKENS: u32 = 1024;
const DEEP_MAX_TOKENS: u32 = 16000;
const HOLO_MAX_TOKENS: u32 = 400;

/// A role's system prompt: the stable instructions first, then the user's own, if any.
/// Nothing variable goes here, so the prefix stays byte-stable for the prompt cache.
pub fn system_prompt(stable: &str, custom: &str) -> String {
    let custom = custom.trim();
    if custom.is_empty() {
        stable.to_string()
    } else {
        format!("{stable}\n\nThe user's own instructions:\n{custom}")
    }
}

/// A model's JSON answer. Tolerates whitespace and a trailing `;`.
pub(crate) fn parse_json(text: &str) -> Option<Value> {
    serde_json::from_str(text.trim().trim_end_matches(';').trim()).ok()
}

/// `{n: integer | null}`.
pub fn pick_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"n": {"anyOf": [{"type": "integer"}, {"type": "null"}]}},
        "required": ["n"],
        "additionalProperties": false
    })
}

/// The numbers of the `TOP` best-scored candidates (ties keep the list's order).
fn top_by_score(list: &CandidateList) -> Vec<u32> {
    let mut items: Vec<&Candidate> = list.items.iter().collect();
    items.sort_by(|a, b| b.score.total_cmp(&a.score));
    items.iter().take(TOP).map(|c| c.n).collect()
}

/// The Plan role's pick from `list` for `transcript`, accepted only when it is among the
/// picker's top 3 by score. `None` for no answer, a failed call, or an answer outside the top 3.
pub async fn llm_pick(llm: &LlmRouter, transcript: &str, list: &CandidateList) -> Option<u32> {
    llm_pick_with(llm, transcript, list, "").await
}

/// [`llm_pick`] with the user's own instructions after the stable prompt.
pub(crate) async fn llm_pick_with(
    llm: &LlmRouter,
    transcript: &str,
    list: &CandidateList,
    custom: &str,
) -> Option<u32> {
    if list.items.is_empty() {
        return None;
    }
    let lines: Vec<&str> = list.items.iter().map(|c| c.line.as_str()).collect();
    let (client, model) = llm.pick(LlmRole::Plan);
    let req = LlmRequest {
        system: system_prompt(PICK_PROMPT, custom),
        messages: user(vec![Part::Text(format!(
            "<transcript>{transcript}</transcript>\n<elements>\n{}\n</elements>",
            lines.join("\n")
        ))]),
        max_tokens: PICK_MAX_TOKENS,
        effort: Some(Effort::Low),
        json_schema: Some(pick_schema()),
    };
    let res = client.complete(&model, &req).await.ok()?;
    if res.stop != StopReason::EndTurn {
        return None;
    }
    let n = u32::try_from(parse_json(&res.text)?.get("n")?.as_u64()?).ok()?;
    top_by_score(list).contains(&n).then_some(n)
}

// ---------------------------------------------------------------- deep think on stuck

/// What deep think points at.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DeepAnswer {
    /// A number from the list it was shown.
    Element(u32),
    /// A point in global screen points.
    Point(f64, f64),
}

/// `{n, x, y}`, each an integer or null.
fn stuck_schema() -> Value {
    let int_or_null = json!({"anyOf": [{"type": "integer"}, {"type": "null"}]});
    json!({
        "type": "object",
        "properties": {"n": int_or_null, "x": int_or_null, "y": int_or_null},
        "required": ["n", "x", "y"],
        "additionalProperties": false
    })
}

/// One Deep-role call before the Stuck card: the goal, what was tried, the numbered list and
/// (when it may be taken) the window's screenshot. Claude answers a number or a pixel point;
/// Holo, which needs the screenshot, answers a point. `frame` is the window `png` shows.
pub(crate) async fn deep_on_stuck(
    ctx: &AgentCtx,
    llm: &LlmRouter,
    frame: Rect,
    goal: &str,
    tried: &str,
    lines: &[String],
    png: Option<Vec<u8>>,
) -> Option<DeepAnswer> {
    let (client, model) = llm.pick(LlmRole::Deep);
    let system = system_prompt(DEEP_PROMPT, &ctx.cfg.instructions);
    let text = format!(
        "<goal>{goal}</goal>\n<tried>{tried}</tried>\n<elements>\n{}\n</elements>",
        lines.join("\n")
    );
    if let Some(effort) = llm.deep_effort() {
        let image = png.as_deref().and_then(fit_for_claude);
        let mut parts = Vec::new();
        let text = match &image {
            Some((png, (w, h))) => {
                parts.push(Part::ImagePng(png.clone()));
                format!("{text}\n<image_size>{w}x{h} px</image_size>")
            }
            None => text,
        };
        parts.push(Part::Text(text));
        let req = LlmRequest {
            system,
            messages: user(parts),
            max_tokens: DEEP_MAX_TOKENS,
            effort: Some(effort),
            json_schema: Some(stuck_schema()),
        };
        let res = client.complete(&model, &req).await.ok()?;
        if res.stop != StopReason::EndTurn {
            return None;
        }
        let v = parse_json(&res.text)?;
        if let Some(n) = v.get("n").and_then(Value::as_u64) {
            return u32::try_from(n).ok().map(DeepAnswer::Element);
        }
        let (_, size) = image?;
        let (x, y) = (v.get("x")?.as_f64()?, v.get("y")?.as_f64()?);
        let (x, y) = claude_point((x, y), size, frame);
        Some(DeepAnswer::Point(x, y))
    } else {
        // Holo grounds on pixels: without a screenshot there is nothing to ask it.
        let png = png?;
        let req = LlmRequest {
            system,
            messages: user(vec![
                Part::ImagePng(png),
                Part::Text(format!(
                    "{text}\nGive the click point as point_2d, 0-1000 on each axis."
                )),
            ]),
            max_tokens: HOLO_MAX_TOKENS,
            effort: None,
            json_schema: Some(holo_schema()),
        };
        let res = client.complete(&model, &req).await.ok()?;
        let (x, y) = holo_point(&res.text, frame)?;
        Some(DeepAnswer::Point(x, y))
    }
}
