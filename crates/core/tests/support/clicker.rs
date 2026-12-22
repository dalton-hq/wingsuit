//! A fake planner for the core's end-to-end tests: on the first turn of a task loop it answers
//! a question it knows ([`ANSWERS`]), opens the app the request names ("open notes" opens
//! Notes), else clicks the control it names ("click flag" clicks Flag), or `target` when it
//! names none; then it says it is done, and the done audit agrees. It answers nothing else.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::mpsc;
use wingsuit_llm::{LlmClient, LlmError, LlmEvent, LlmRequest, LlmResponse, Part, StopReason};

/// The controls the fixtures' windows hold.
const LABELS: [&str; 4] = ["Save draft", "Send", "Reply", "Flag"];

/// The questions it knows the answers to.
const ANSWERS: [(&str, &str); 1] = [("what is 1299 times 3", "1299 × 3 is 3897")];

/// The apps the fixtures can open.
const APPS: [&str; 2] = ["Notes", "Mail"];

pub struct Clicker {
    target: &'static str,
    requests: Mutex<Vec<LlmRequest>>,
    models: Mutex<Vec<String>>,
}

impl Clicker {
    pub fn new(target: &'static str) -> Arc<Self> {
        Arc::new(Self {
            target,
            requests: Mutex::new(Vec::new()),
            models: Mutex::new(Vec::new()),
        })
    }

    /// The model each request named, oldest first.
    pub fn models(&self) -> Vec<String> {
        self.models.lock().unwrap().clone()
    }

    /// The task-loop turns it was asked, oldest first.
    pub fn turns(&self) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| is_loop(r))
            .count()
    }
}

fn is_loop(req: &LlmRequest) -> bool {
    req.system.starts_with("You are the hands of Wingsuit")
        || req.system.starts_with("You operate a Mac")
}

fn text(req: &LlmRequest, i: usize) -> String {
    req.messages
        .get(i)
        .map(|m| {
            m.parts
                .iter()
                .filter_map(|p| match p {
                    Part::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn goal(req: &LlmRequest) -> String {
    let first = text(req, 0);
    let start = first.find("<goal>").map_or(0, |i| i + "<goal>".len());
    let end = first[start..]
        .find("</goal>")
        .map_or(first.len(), |i| i + start);
    first[start..end].to_string()
}

/// The number the observation gives the element labelled `label`.
fn number(seen: &str, label: &str) -> Option<u64> {
    seen.lines()
        .find(|l| l.contains(&format!("\"{label}\"")))
        .and_then(|l| l.split('.').next())
        .and_then(|n| n.trim().parse().ok())
}

fn reply(text: String) -> Result<LlmResponse, LlmError> {
    Ok(LlmResponse {
        text,
        stop: StopReason::EndTurn,
        input_tokens: 10,
        cached_tokens: 0,
        output_tokens: 5,
        answered_by: None,
    })
}

const DONE: &str =
    r#"{"note":"Done","actions":[],"answer":null,"ask":null,"done":true,"show":null}"#;

#[async_trait]
impl LlmClient for Clicker {
    async fn complete(&self, model: &str, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
        self.requests.lock().unwrap().push(req.clone());
        self.models.lock().unwrap().push(model.to_string());
        if req.system.starts_with("You audit") {
            return reply(r#"{"verdict":"achieved","reason":"it shows"}"#.into());
        }
        if !is_loop(req) {
            return Err(LlmError::Http("Clicker: not a task-loop turn".into()));
        }
        // Later turns of the same run say so: the click is made.
        if !text(req, 0).contains("Turn 1 of ") {
            return reply(DONE.into());
        }
        let goal = goal(req);
        let lower = goal.to_lowercase();
        if let Some((_, answer)) = ANSWERS.into_iter().find(|(q, _)| lower == *q) {
            return reply(
                serde_json::json!({"note": "Answering", "actions": [], "answer": answer,
                                   "ask": null, "done": true, "show": null})
                .to_string(),
            );
        }
        if let Some(app) = APPS
            .into_iter()
            .find(|a| lower == format!("open {}", a.to_lowercase()))
        {
            return reply(format!(
                r#"{{"action_app":"{app}","note":"Opening {app}","actions":[{{"do":"open","app":"{app}","front":false}}],"answer":null,"ask":null,"done":false,"show":null,"risky":[]}}"#
            ));
        }
        let label = LABELS
            .into_iter()
            .find(|l| lower.contains(&l.to_lowercase()))
            .unwrap_or(self.target);
        let seen = text(req, req.messages.len() - 1);
        match number(&seen, label) {
            Some(n) => {
                let app = seen
                    .split_once("<window>App: ")
                    .and_then(|(_, rest)| rest.split_once(" — "))
                    .map(|(name, _)| name);
                reply(
                    serde_json::json!({
                        "action_app": app, "note": format!("Clicking {label}"),
                        "actions": [{"do":"click","n":n}], "answer":null, "ask":null,
                        "done":false, "show":null, "risky":[]
                    })
                    .to_string(),
                )
            }
            None => reply(DONE.into()),
        }
    }

    async fn stream(
        &self,
        model: &str,
        req: &LlmRequest,
        tx: mpsc::Sender<LlmEvent>,
    ) -> Result<LlmResponse, LlmError> {
        let out = self.complete(model, req).await?;
        let _ = tx.send(LlmEvent::TextDelta(out.text.clone())).await;
        Ok(out)
    }

    fn provider(&self) -> &'static str {
        "clicker"
    }
}
