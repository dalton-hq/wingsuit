//! How one request is shared among agents.
//!
//! The rule splitter handles an obvious "reply in Mail, then update Numbers". Everything else
//! that might be more than one piece of work is one question to the Plan role ([`shares`]):
//! each answer is one agent's whole goal, and that agent runs the task loop in its own app.
//! A share that needs another share's result stays as one goal. An answer that fails to parse
//! leaves the request on the road it was already going to take.

use serde_json::{Value, json};
use wingsuit_llm::router::{LlmRole, LlmRouter};
use wingsuit_llm::{Effort, LlmRequest, Part, StopReason};

use crate::fallback::{parse_json, system_prompt};
use crate::plan::TaskSpec;
use crate::vision::user;

/// The Plan role's stable instructions for sharing a request (≥ 512 tokens, so the prompt
/// cache applies).
pub const CREW_PROMPT: &str = include_str!("prompts/crew.md");

const CREW_MAX_TOKENS: u32 = 2048;

/// One agent's whole job. `app` is null when the share names no app of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub app: Option<String>,
    pub goal: String,
}

/// `{agents: [{app: string | null, goal: string}]}`, with no reasoning fields.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "agents": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "app": {"anyOf": [{"type": "string"}, {"type": "null"}]},
                        "goal": {"type": "string"}
                    },
                    "required": ["app", "goal"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["agents"],
        "additionalProperties": false
    })
}

fn words_of(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

fn crew_words(text: &str) -> bool {
    let lower = text.to_lowercase();
    let words = words_of(&lower);
    if words.iter().any(|w| {
        matches!(
            w.as_str(),
            "agent" | "agents" | "meanwhile" | "plus" | "also"
        )
    }) {
        return true;
    }
    [
        "at the same time",
        "in parallel",
        "while you",
        "and also",
        "the other",
        "another one",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

/// A task the rules heard as words only, with no command of its own.
fn bare(task: &TaskSpec) -> bool {
    task.dictation
        .as_deref()
        .is_some_and(|d| d.trim() == task.text.trim())
}

/// Whether a request is worth one planner question about sharing it. True for two apps, for
/// words that ask for agents or for work at the same time, and for a clause the rules could
/// not parse sitting beside a real command. False for one task, for a single app's commands,
/// and for dictated sentences. A value said for a secret field is refused before this is asked.
pub fn may_share(text: &str, tasks: &[TaskSpec], to_loop: bool) -> bool {
    if text.trim().is_empty() || tasks.is_empty() {
        return false;
    }
    // Words inside quotes are text to type, never a second job.
    let said = crate::spans::command_shape(text);
    if crew_words(&said) || joins_two_actions(&said) {
        return true;
    }
    // "message Sam on Slack … and add lunch on Friday": the first clause stayed dictation.
    // "rotate the map and save" is one job ending in its save, not a second agent.
    if to_loop
        && tasks.len() >= 2
        && tasks.iter().any(bare)
        && tasks.iter().any(|t| !bare(t))
        && !save_of_the_same_work(text)
    {
        return true;
    }
    false
}

/// "… and save", "… and save it": the save belongs to the work before it.
fn save_of_the_same_work(text: &str) -> bool {
    let words = words_of(text);
    let Some(i) = words
        .iter()
        .rposition(|word| word == "and" || word == "then")
    else {
        return false;
    };
    matches!(
        words[i + 1..]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice(),
        ["save"] | ["save", "it"] | ["save", "this"] | ["save", "that"]
    )
}

/// The action that follows a join. "in Notes" is where, not the action, so "and in Notes
/// write" still sees "write". "and in Mail" with nothing after it is not a second job.
fn second_action(
    words: &[String],
    action: impl Fn(&str) -> bool,
    lead: impl Fn(&str) -> bool,
) -> bool {
    let mut i = 0;
    while i < words.len() {
        if lead(&words[i]) {
            i += 1;
            continue;
        }
        if matches!(words[i].as_str(), "in" | "on") {
            i += 1;
            if i < words.len() && !action(&words[i]) {
                i += 1;
            }
            continue;
        }
        // "and new times" is the adjective. "and new note" is a command.
        if words[i].as_str() == "new" {
            return matches!(
                words.get(i + 1).map(String::as_str),
                None | Some(
                    "note" | "document" | "doc" | "file" | "window" | "tab" | "message" | "mail"
                )
            );
        }
        return action(&words[i]);
    }
    false
}

/// "and" or "then" with an action on each side. The word right after the join, skipping "the"
/// and "my", is the second action: "and put it", not "and the totals".
fn joins_two_actions(text: &str) -> bool {
    const EXTRA: &[&str] = &[
        "put", "make", "get", "check", "look", "jot", "draft", "book", "start", "bring", "message",
    ];
    let action = |word: &str| crate::spans::COMMAND_VERBS.contains(&word) || EXTRA.contains(&word);
    let lead = |word: &str| {
        matches!(
            word,
            "the" | "a" | "an" | "my" | "your" | "to" | "it" | "that" | "me"
        )
    };
    let words = words_of(text);
    words.iter().enumerate().any(|(i, word)| {
        // "and save" belongs to the work before it, not a second agent.
        if !matches!(word.as_str(), "and" | "then")
            || words.get(i + 1).is_some_and(|next| next == "save")
        {
            return false;
        }
        // "and in Notes write …" is a second job. "and in Mail" with nothing after it is
        // one action named in two apps.
        second_action(&words[i + 1..], action, lead) && words[..i].iter().any(|word| action(word))
    })
}

/// The Plan role's shares of `text`. Empty when the call fails or the answer is not the
/// schema: the caller then leaves the request on its existing road. A blank goal is dropped.
/// An app that is only spaces is no app. One item that is missing its goal rejects the
/// whole answer.
pub async fn shares(llm: &LlmRouter, text: &str, apps: &[String], custom: &str) -> Vec<Share> {
    let (client, model) = llm.pick(LlmRole::Plan);
    let req = LlmRequest {
        system: system_prompt(CREW_PROMPT, custom),
        messages: user(vec![Part::Text(format!(
            "<transcript>{text}</transcript>\n<apps>{}</apps>",
            apps.join(", ")
        ))]),
        max_tokens: CREW_MAX_TOKENS,
        effort: Some(Effort::Low),
        json_schema: Some(schema()),
    };
    let Ok(res) = client.complete(&model, &req).await else {
        return Vec::new();
    };
    if res.stop != StopReason::EndTurn {
        return Vec::new();
    }
    parse_shares(&res.text).unwrap_or_default()
}

fn parse_shares(text: &str) -> Option<Vec<Share>> {
    let agents = parse_json(text)?.get("agents")?.as_array()?.clone();
    let mut shares = Vec::new();
    for agent in agents {
        let goal = agent.get("goal")?.as_str()?.trim();
        if goal.is_empty() {
            continue;
        }
        let app = agent
            .get("app")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|app| !app.is_empty())
            .map(str::to_string);
        shares.push(Share {
            app,
            goal: goal.to_string(),
        });
    }
    Some(shares)
}
