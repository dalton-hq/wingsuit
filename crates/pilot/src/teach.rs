//! Teach mode (M3): a how-to question about the current app is shown, never acted on.
//!
//! 1. [`is_how_to`] spots the question ("how do I add a mask?").
//! 2. [`plan_steps`] finds the targets: the Plan role turns the question and the numbered list
//!    into at most five steps, or, with no LLM, the top candidate is the one step.
//! 3. [`run`] draws the numbered steps, a circle on the current step's element and a note with
//!    its words, then waits for the user's own click inside that element (the pilot forwards
//!    the event tap's mouse-down as [`AgentInput::ShowMe`]). After each click it looks again,
//!    because the click changed the window, and moves on. When every step is done it draws a
//!    "Done" highlight.
//!
//! Teach mode makes no driver call that changes anything: no click, no typing, no keys. Its
//! marks (steps, circle, note, highlight) are not interactive, so the user's click reaches the
//! app. "Just do it" ends the lesson with [`TeachOutcome::JustDoIt`] and the pilot runs the
//! remaining steps through the normal step pipeline. Stop clears every teach mark.
//!
//! It never looks at an app on the blackout list, and nothing from one reaches a model.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::{Instant, sleep};
use wingsuit_eyes::candidates::{CandidateList, actionable};
use wingsuit_llm::router::{LlmRole, LlmRouter};
use wingsuit_llm::{Effort, LlmRequest, Part, StopReason};
use wingsuit_proto::messages::{CoreMsg, Mark, Step};
use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowSnapshot};
use wingsuit_trace::names;

use crate::agent::{AgentCtx, AgentInput};
use crate::copy;
use crate::fallback::{parse_json, system_prompt};
use crate::text::words;
use crate::ui::{bar_problem, bar_waiting};
use crate::vision::user;

/// The words a how-to question starts with (pinned).
const HOW_TO: [&str; 6] = [
    "how do i",
    "how to",
    "how can i",
    "where is",
    "where do i",
    "show me how",
];
/// The most steps a lesson shows (pinned).
pub const MAX_STEPS: usize = 5;
/// How long the next step's element is looked for before its note says "Look for …" (pinned).
pub const FIND_WAIT: Duration = Duration::from_secs(3);
/// How often the window is read again while the current step's element is not in it.
const POLL: Duration = Duration::from_millis(250);
/// Once "Look for …" is up, the window is read again this often.
const SLOW_POLL: Duration = Duration::from_secs(1);
/// The list lines the Plan role sees are cut to this many characters.
const LIST_CHARS: usize = 6000;
const PLAN_MAX_TOKENS: u32 = 1024;
/// Words a step's note starts with before the element's name ("Then click Send").
const NOTE_LEADS: [&str; 16] = [
    "then", "first", "next", "now", "finally", "click", "choose", "select", "open", "press", "tap",
    "pick", "find", "go", "to", "the",
];

/// The Plan role's instructions for a lesson.
pub const TEACH_PROMPT: &str = "You teach a Mac user how to do something themselves. Wingsuit, a voice pilot for the Mac, shows each step on screen with a circle and a short note, and waits for the user's own click before showing the next one. You never act; you only list the steps.

What you receive:
- A question block with the user's how-to question, as speech recognition heard it. Read for intent.
- A screen block with a numbered list of the elements in the window the user is looking at, one per line: number, role, label in quotes, and sometimes the value.
- Sometimes, after these instructions, the user's own standing instructions. Follow them unless they conflict with the rules below.

What you return:
- A JSON object with one field, steps: an array of at most five objects, in the order the user does them.
- Each step has n and note. n is the number of the element in the screen list that the user clicks for this step. When the element only appears after an earlier step (a menu item inside a menu that opens), n is 0.
- note is one short imperative clause that names the element by its label exactly as the list shows it, such as \"Click Export\" or \"Choose PDF\". Keep it under eight words.

Rules:
- Use as few steps as the task needs. Do not add steps the question does not need.
- Never invent numbers that are not in the list. Use 0 for anything that is not on screen yet.
- Return only the JSON object, compact, with no prose and no markdown code fence.";

/// One step of a lesson.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeachStep {
    /// The element's number in the list the lesson was planned from; 0 when it only appears
    /// after an earlier step.
    pub n: u32,
    /// What the note says: "Click Export".
    pub note: String,
    /// The element's label, to find it again after each click.
    pub label: String,
}

/// How a lesson ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeachOutcome {
    /// The user did every step.
    Finished,
    /// "Just do it" at step `i` (0-based): the pilot acts on `steps[i..]`.
    JustDoIt(usize),
    /// Stop.
    Cancelled,
    /// The window is on the blackout list: never looked at. The text is on the bar.
    Blocked(String),
}

/// A how-to question: it starts with "how do i", "how to", "how can i", "where is",
/// "where do i" or "show me how", followed by what it is about.
pub fn is_how_to(text: &str) -> bool {
    let w = words(text);
    HOW_TO
        .iter()
        .any(|p| w.strip_prefix(p).is_some_and(|rest| rest.starts_with(' ')))
}

/// The label a list line shows: `3. button "Export" = "…" · focused` → `Export`.
fn label_in_line(line: &str) -> Option<String> {
    let start = line.find('"')? + 1;
    let rest = &line[start..];
    let end = [rest.find("\" = \""), rest.find("\" · ")]
        .into_iter()
        .flatten()
        .min()
        .or_else(|| rest.ends_with('"').then(|| rest.len() - 1))?;
    let label = rest[..end].trim();
    (!label.is_empty()).then(|| label.to_string())
}

/// The element a note names, when it is not on screen yet: "Then click Export." → "Export".
fn label_in_note(note: &str) -> String {
    let mut ws: Vec<&str> = note.split_whitespace().collect();
    while ws.len() > 1
        && NOTE_LEADS.contains(
            &ws[0]
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
                .as_str(),
        )
    {
        ws.remove(0);
    }
    ws.join(" ")
        .trim_matches(|c: char| c == '"' || c == '\'' || c == '.' || c == ',' || c == '!')
        .trim()
        .to_string()
}

/// `{steps: [{n, note}]}`.
pub fn steps_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "steps": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "n": {"type": "integer"},
                        "note": {"type": "string"}
                    },
                    "required": ["n", "note"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["steps"],
        "additionalProperties": false
    })
}

/// The steps of a lesson: the Plan role's, at most [`MAX_STEPS`], or with no LLM (or no usable
/// answer) one step, the top candidate, with the note "Click {label}". Empty only when the list
/// is.
pub async fn plan_steps(
    llm: Option<&LlmRouter>,
    question: &str,
    list: &CandidateList,
) -> Vec<TeachStep> {
    plan_steps_with(llm, question, list, "").await
}

/// [`plan_steps`] with the user's own instructions after the stable prompt.
pub(crate) async fn plan_steps_with(
    llm: Option<&LlmRouter>,
    question: &str,
    list: &CandidateList,
    custom: &str,
) -> Vec<TeachStep> {
    if let Some(llm) = llm {
        let steps = ask_plan(llm, question, list, custom).await;
        if !steps.is_empty() {
            return steps;
        }
    }
    list.items
        .first()
        .and_then(|c| {
            let label = label_in_line(&c.line)?;
            Some(TeachStep {
                n: c.n,
                note: copy::teach_click(&label),
                label,
            })
        })
        .into_iter()
        .collect()
}

async fn ask_plan(
    llm: &LlmRouter,
    question: &str,
    list: &CandidateList,
    custom: &str,
) -> Vec<TeachStep> {
    let (client, model) = llm.pick(LlmRole::Plan);
    let req = LlmRequest {
        system: system_prompt(TEACH_PROMPT, custom),
        messages: user(vec![Part::Text(format!(
            "<question>{question}</question>\n<screen>\n{}\n</screen>",
            list.render(LIST_CHARS)
        ))]),
        max_tokens: PLAN_MAX_TOKENS,
        effort: Some(Effort::Low),
        json_schema: Some(steps_schema()),
    };
    let Ok(res) = client.complete(&model, &req).await else {
        return Vec::new();
    };
    if res.stop != StopReason::EndTurn {
        return Vec::new();
    }
    let Some(raw) =
        parse_json(&res.text).and_then(|v| v.get("steps").and_then(Value::as_array).cloned())
    else {
        return Vec::new();
    };
    let mut steps = Vec::new();
    for s in raw {
        let note = s
            .get("note")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if note.is_empty() {
            continue;
        }
        let n = s
            .get("n")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        let shown = list.by_n(n).and_then(|c| label_in_line(&c.line));
        let (n, label) = match shown {
            Some(label) => (n, label),
            None => (0, label_in_note(note)),
        };
        if label.is_empty() {
            continue;
        }
        steps.push(TeachStep {
            n,
            note: note.to_string(),
            label,
        });
        if steps.len() == MAX_STEPS {
            break;
        }
    }
    steps
}

// ---------------------------------------------------------------- the lesson

/// The element a step names: by label, an actionable one first, then in any case, then a list
/// label cut short with "…".
fn find<'a>(snap: &'a WindowSnapshot, label: &str) -> Option<&'a Element> {
    let label = label.trim();
    let exact = |e: &&Element| e.label.trim() == label;
    let any_case = |e: &&Element| e.label.trim().eq_ignore_ascii_case(label);
    let stem = label.strip_suffix('…');
    let cut = |e: &&Element| stem.is_some_and(|s| !s.is_empty() && e.label.starts_with(s));
    let all = || snap.elements.iter();
    all()
        .filter(exact)
        .find(|e| actionable(e))
        .or_else(|| all().find(exact))
        .or_else(|| all().find(any_case))
        .or_else(|| all().find(cut))
}

async fn look(ctx: &AgentCtx, win: &WindowInfo) -> Option<WindowSnapshot> {
    let span = ctx.tracer.start(names::DRIVER_SNAPSHOT).agent(&ctx.name);
    let out = ctx.driver.snapshot(&ctx.session, win.win).await;
    match &out {
        Ok(s) => span.attr("elements", json!(s.elements.len())).end(),
        Err(e) => span.attr("error", json!(e.to_string())).end(),
    }
    out.ok()
}

/// The marks a lesson has up.
struct Marks<'a> {
    ctx: &'a AgentCtx,
    steps: Option<u64>,
    circle: Option<u64>,
    note: Option<u64>,
}

impl Marks<'_> {
    fn draw(&self, id: u64, mark: Mark) {
        // Up until the lesson moves on: the user may take a while to find the click.
        self.ctx.ui.send(CoreMsg::OverlayDraw {
            id,
            mark,
            ttl_ms: None,
        });
    }

    fn steps(&mut self, steps: Vec<Step>) {
        let id = *self.steps.get_or_insert_with(|| self.ctx.ids.next());
        self.draw(id, Mark::Steps { steps });
    }

    fn circle(&mut self, rect: Rect) {
        let id = *self.circle.get_or_insert_with(|| self.ctx.ids.next());
        self.draw(id, Mark::Circle { rect });
    }

    fn uncircle(&mut self) {
        if let Some(id) = self.circle.take() {
            self.ctx.ui.send(CoreMsg::OverlayClear { id: Some(id) });
        }
    }

    fn note(&mut self, anchor: Rect, text: &str) {
        let id = *self.note.get_or_insert_with(|| self.ctx.ids.next());
        self.draw(
            id,
            Mark::Note {
                anchor,
                text: text.to_string(),
            },
        );
        self.ctx
            .ui
            .send(CoreMsg::Bar(bar_waiting(&self.ctx.name, text)));
    }

    fn clear(&mut self) {
        for id in [self.steps.take(), self.circle.take(), self.note.take()]
            .into_iter()
            .flatten()
        {
            self.ctx.ui.send(CoreMsg::OverlayClear { id: Some(id) });
        }
    }
}

/// Shows `steps` in `win` and waits for the user to do each one. See the module docs.
pub async fn run(ctx: &AgentCtx, win: &WindowInfo, steps: &[TeachStep]) -> TeachOutcome {
    if !ctx.cfg.blackout_list().allows(&win.bundle_id) {
        let text = copy::cant_look(&win.app_name);
        ctx.ui.send(CoreMsg::Bar(bar_problem(&ctx.name, &text)));
        return TeachOutcome::Blocked(text);
    }
    if steps.is_empty() {
        return TeachOutcome::Finished;
    }
    let mut inbox = ctx.inbox.lock().await;
    // Anything sent before the lesson was shown does not answer it, except "just do it" said
    // while its steps were planned: then it acts on every step, and nothing is shown.
    let mut just_do_it = false;
    while let Ok(input) = inbox.try_recv() {
        just_do_it |= input == AgentInput::JustDoIt;
    }
    if just_do_it {
        return TeachOutcome::JustDoIt(0);
    }
    let mut marks = Marks {
        ctx,
        steps: None,
        circle: None,
        note: None,
    };
    let first = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return TeachOutcome::Cancelled,
        s = look(ctx, win) => s,
    };
    let rect_of = |snap: Option<&WindowSnapshot>, label: &str| {
        snap.and_then(|s| find(s, label)).map(|e| e.frame)
    };
    marks.steps(
        steps
            .iter()
            .enumerate()
            .map(|(i, s)| Step {
                n: i as u32 + 1,
                label: s.label.clone(),
                rect: rect_of(first.as_ref(), &s.label),
            })
            .collect(),
    );
    let mut snap = first;
    let mut last_rect = None;
    for (i, step) in steps.iter().enumerate() {
        let started = Instant::now();
        let mut target = rect_of(snap.as_ref(), &step.label);
        let mut said_look_for = false;
        match target {
            Some(rect) => {
                marks.circle(rect);
                marks.note(rect, &step.note);
            }
            // Not on screen (yet): this step's own words at once, on the window, never the
            // last step's.
            None => {
                marks.uncircle();
                marks.note(win.frame, &step.note);
            }
        }
        loop {
            let poll = if said_look_for { SLOW_POLL } else { POLL };
            let relook = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => {
                    marks.clear();
                    return TeachOutcome::Cancelled;
                }
                msg = inbox.recv() => match msg {
                    Some(AgentInput::ShowMe { x, y }) => match target {
                        Some(rect) if rect.contains(x, y) => break,
                        Some(_) => false,
                        // The click may have brought it up.
                        None => true,
                    },
                    Some(AgentInput::JustDoIt) => {
                        marks.clear();
                        return TeachOutcome::JustDoIt(i);
                    }
                    None => {
                        marks.clear();
                        return TeachOutcome::Cancelled;
                    }
                    Some(_) => false,
                },
                () = sleep(poll), if target.is_none() => true,
            };
            if !relook {
                continue;
            }
            let fresh = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => {
                    marks.clear();
                    return TeachOutcome::Cancelled;
                }
                s = look(ctx, win) => s,
            };
            if let Some(rect) = rect_of(fresh.as_ref(), &step.label) {
                target = Some(rect);
                marks.circle(rect);
                marks.note(rect, &step.note);
            } else if !said_look_for && started.elapsed() >= FIND_WAIT {
                said_look_for = true;
                marks.note(win.frame, &copy::look_for(&step.label));
            }
        }
        last_rect = target;
        if i + 1 < steps.len() {
            // The click changed the window: read it again before the next step.
            snap = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => {
                    marks.clear();
                    return TeachOutcome::Cancelled;
                }
                s = look(ctx, win) => s,
            };
        }
    }
    marks.clear();
    ctx.ui.send(CoreMsg::OverlayDraw {
        id: ctx.ids.next(),
        mark: Mark::Highlight {
            rect: last_rect.unwrap_or(win.frame),
            caption: Some(copy::TEACH_DONE.to_string()),
        },
        ttl_ms: Some(ctx.cfg.mark_ttl_ms),
    });
    TeachOutcome::Finished
}
