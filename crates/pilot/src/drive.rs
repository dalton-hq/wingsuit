//! The task loop: observe → decide a few actions → act → observe, until the goal is done.
//!
//! A step does one action. A goal ("make a note with my grocery list", "what's the total on
//! the Acme invoice", "rename the three screenshots") needs several, with a look at the screen
//! between them. The loop gives the Plan role the goal, a short history of what it did and a
//! fresh observation, and runs the one to five actions it answers, until it says the goal is
//! reached.
//!
//! **Observe.** Structure before pixels: the window's numbered candidates (the step's builder,
//! with typed secrets hidden), the other text it shows, the app's menu-bar commands
//! (`Driver::menu_commands`), the other windows on screen (by app name only), and the OCR's text
//! when the tree is thin. Pixels go to the Deep role only when the model asks to `look`.
//!
//! **Act.** Every action goes through the step's own pipeline ([`step::drive_action`]): the
//! blackout check, the commit rules with their risk floor and countdown, the ghost cursor,
//! background delivery, the check after it and the undo log. Nothing here borrows the screen: an
//! action the app refuses in the background is a failed action the model must route around.
//!
//! **Stop.** The model says `done` (or asks), the user stops or barges in (the cancel token and
//! the pause gate), the same action meets the same screen once too often (`LoopDetector`), or a
//! limit is reached ([`DriveLimits`](crate::config::DriveLimits): turns, actions, a deadline
//! per model call, and one for the whole goal, which does not run while the user holds the
//! agent: a pause, or a countdown). Every stop says what happened in plain words.
//!
//! Local-only mode reaches only Ollama: the router's `pick` never returns the cloud client
//! without consent.

use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout};
use wingsuit_eyes::candidates::{self, CandidateList};
use wingsuit_eyes::sparse;
use wingsuit_llm::router::{LlmRole, LlmRouter};
use wingsuit_llm::{Effort, LlmMessage, LlmRequest, Part, Role, StopReason};
use wingsuit_proto::messages::CoreMsg;
use wingsuit_proto::screen::{ActionKind, Element, MenuCommand, WindowInfo, WindowSnapshot};
use wingsuit_trace::names;

use crate::agent::AgentCtx;
use crate::commit::{self, Phase};
use crate::copy;
use crate::fallback::{parse_json, system_prompt};
use crate::gate::PauseGate;
use crate::risk::RiskCategory;
use crate::skills::Selector;
use crate::step::{self, Aim, Intent, StepOutcome};
use crate::sysprompt;
use crate::ui::{bar_driving, bar_waiting};
use crate::verify;

/// The loop's stable instructions (byte-stable, so the prompt cache applies).
pub const DRIVE_PROMPT: &str = include_str!("prompts/drive.md");
/// The most actions one model turn may ask for.
pub const MAX_BATCH: usize = 5;
/// The most window elements offered in one observation.
const MAX_ELEMENTS: usize = 60;
/// The most lines of other window text.
const MAX_TEXT_LINES: usize = 40;
/// The most menu commands offered.
const MAX_MENUS: usize = 80;
/// For a question: the answer is read, rarely pressed, so fewer elements and menus.
const QUESTION_ELEMENTS: usize = 30;
const QUESTION_MENUS: usize = 20;
/// The most other windows listed.
const MAX_WINDOWS: usize = 12;
/// The most OCR lines in one observation.
const MAX_OCR_LINES: usize = 60;
/// Characters of one text line.
const MAX_LINE_CHARS: usize = 120;
/// How long a `wait` waits.
pub const WAIT: Duration = Duration::from_millis(800);
/// How long an opened app gets to show its first window.
const OPEN_WAIT: Duration = Duration::from_secs(5);
const OPEN_POLL: Duration = Duration::from_millis(250);
/// Output budget of one turn.
const TURN_MAX_TOKENS: u32 = 2048;
/// Output budget of a `look` description.
const LOOK_MAX_TOKENS: u32 = 1024;
/// The last words of every turn: small models follow what they read last.
const TURN_TAIL: &str = "If what you see shows the goal reached, or answers the question, finish now: done true, no actions. Otherwise the next actions, using only numbers and menus listed above.";
/// The Deep role's instructions for `look`: describe, never point.
const LOOK_PROMPT: &str = "You describe a screenshot of one Mac window for an assistant that cannot see it. List the text, values, buttons and state that matter for the goal, top to bottom, in short plain lines. Quote text exactly. Do not suggest actions. Never repeat passwords or codes.";

/// What the loop is asked to get done.
#[derive(Debug, Clone, PartialEq)]
pub struct Goal {
    pub utterance: u64,
    /// The request, as said or typed.
    pub text: String,
}

/// Where the loop's work shows beyond the bar: the panel's lines, and the window leases.
#[async_trait]
pub trait DriveHost: Send + Sync {
    /// The loop is about to work in `win`: whether it may (it holds the window's lease).
    async fn enter(&self, win: &WindowInfo) -> bool;
    /// A new line for one action, shown as working. Returns its index for [`Self::line_end`].
    fn line(&self, text: &str) -> usize;
    /// The action of line `i` is over.
    fn line_end(&self, i: usize, ok: bool);
}

/// Shows nothing beyond the bar, and takes every window's lease in the agent's own table.
#[derive(Debug, Default)]
pub struct NoHost;

#[async_trait]
impl DriveHost for NoHost {
    async fn enter(&self, _win: &WindowInfo) -> bool {
        true
    }
    fn line(&self, _text: &str) -> usize {
        0
    }
    fn line_end(&self, _i: usize, _ok: bool) {}
}

/// How the loop ended.
#[derive(Debug, Clone, PartialEq)]
pub enum DriveEnd {
    /// The model saw the goal reached. `answer` is what to tell the user, for a question.
    Done {
        answer: Option<String>,
    },
    /// The model asked the user this.
    Asked(String),
    /// The loop stopped itself (a limit, a loop, the model); the text says why.
    Stopped(String),
    Cancelled,
    /// An action ended the loop with this outcome (a blackout window, a refused risky action).
    Ended(StepOutcome),
}

/// What the loop did.
#[derive(Debug, Clone, PartialEq)]
pub struct Driven {
    pub end: DriveEnd,
    /// Model turns taken.
    pub turns: usize,
    /// Actions run.
    pub actions: usize,
    /// The window the loop ended in.
    pub win: WindowInfo,
    /// A risky or confirmed action whose check could not tell whether it landed.
    pub cant_tell: Option<String>,
}

impl Driven {
    /// The request's outcome, as a step's: `Answered` with the answer to a question, `Done`
    /// (labelled with the goal), `Asked`, `Failed` with the stop's words, `Cancelled`, or the
    /// ending action's own.
    pub fn outcome(&self, goal: &Goal) -> StepOutcome {
        match &self.end {
            DriveEnd::Done { answer: Some(text) } => StepOutcome::Answered { text: text.clone() },
            DriveEnd::Done { answer: None } => StepOutcome::Done {
                action: ActionKind::Click,
                label: goal.text.clone(),
                n: 0,
                changed: self.actions > 0,
            },
            DriveEnd::Asked(_) => StepOutcome::Asked { answered: false },
            DriveEnd::Stopped(text) => StepOutcome::Failed(text.clone()),
            DriveEnd::Cancelled => StepOutcome::Cancelled,
            DriveEnd::Ended(out) => out.clone(),
        }
    }
}

// ---------------------------------------------------------------- the model's answer

/// One action, as the model writes it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Act {
    #[serde(rename = "do")]
    pub verb: Verb,
    #[serde(default)]
    pub n: Option<u32>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub keys: Option<String>,
    #[serde(default)]
    pub path: Option<Vec<String>>,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub dir: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verb {
    Click,
    Type,
    Key,
    Menu,
    Scroll,
    Open,
    Select,
    Wait,
    Look,
}

impl Verb {
    fn as_str(self) -> &'static str {
        match self {
            Verb::Click => "click",
            Verb::Type => "type",
            Verb::Key => "key",
            Verb::Menu => "menu",
            Verb::Scroll => "scroll",
            Verb::Open => "open",
            Verb::Select => "select",
            Verb::Wait => "wait",
            Verb::Look => "look",
        }
    }
}

/// One model turn.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TurnAnswer {
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub actions: Vec<Act>,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default)]
    pub ask: Option<String>,
}

/// Parses one model turn: the JSON object, with whitespace or a code fence around it
/// tolerated. Empty answers and asks count as none.
pub fn parse_turn(text: &str) -> Result<TurnAnswer, String> {
    let t = text.trim();
    let t = t
        .strip_prefix("```json")
        .or_else(|| t.strip_prefix("```"))
        .map_or(t, |rest| rest.trim_end().trim_end_matches("```"));
    let v = parse_json(t).ok_or_else(|| "it is not one JSON object".to_string())?;
    let mut turn: TurnAnswer = serde_json::from_value(v).map_err(|e| e.to_string())?;
    let blank = |s: &Option<String>| s.as_deref().is_none_or(|s| s.trim().is_empty());
    if blank(&turn.answer) {
        turn.answer = None;
    }
    if blank(&turn.ask) {
        turn.ask = None;
    }
    if turn.actions.is_empty() && !turn.done && turn.ask.is_none() {
        return Err("actions is empty, and done is false with no ask".into());
    }
    turn.actions.truncate(MAX_BATCH);
    // Numbers start at 1: a small model's 0 means "no number".
    for a in &mut turn.actions {
        if a.n == Some(0) {
            a.n = None;
        }
    }
    Ok(turn)
}

/// The turn's JSON schema: every field present, `null` where unused.
pub fn drive_schema() -> Value {
    let str_or_null = json!({"anyOf": [{"type": "string"}, {"type": "null"}]});
    let int_or_null = json!({"anyOf": [{"type": "integer"}, {"type": "null"}]});
    let path = json!({"anyOf": [{"type": "array", "items": {"type": "string"}}, {"type": "null"}]});
    json!({
        "type": "object",
        "properties": {
            "note": {"type": "string"},
            "actions": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "do": {"type": "string", "enum": [
                            "click", "type", "key", "menu", "scroll", "open", "select", "wait", "look"
                        ]},
                        "n": int_or_null,
                        "text": str_or_null,
                        "keys": str_or_null,
                        "path": path,
                        "app": str_or_null,
                        "dir": {"anyOf": [{"type": "string", "enum": ["up", "down"]}, {"type": "null"}]}
                    },
                    "required": ["do", "n", "text", "keys", "path", "app", "dir"],
                    "additionalProperties": false
                }
            },
            "done": {"type": "boolean"},
            "answer": str_or_null,
            "ask": str_or_null
        },
        "required": ["note", "actions", "done", "answer", "ask"],
        "additionalProperties": false
    })
}

// ---------------------------------------------------------------- observe

/// What the loop saw this turn.
struct Observed {
    snap: WindowSnapshot,
    list: CandidateList,
    menus: Vec<MenuCommand>,
    /// The observation as the model reads it.
    text: String,
}

fn clip(s: &str, max: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > max {
        let cut: String = one.chars().take(max - 1).collect();
        format!("{cut}…")
    } else {
        one
    }
}

/// Text the window shows that no candidate offers: static text, values of what is not
/// actionable. Never a secure element's value.
fn other_text(snap: &WindowSnapshot, list: &CandidateList, typed: &[String]) -> Vec<String> {
    let offered: Vec<u32> = list.items.iter().map(|c| c.element_idx).collect();
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for el in &snap.elements {
        if offered.contains(&el.idx) || el.secure {
            continue;
        }
        let mut s = el.label.trim().to_string();
        if let Some(v) = el.value.as_deref().map(str::trim).filter(|v| !v.is_empty())
            && !crate::plan::names_secret(&el.label)
            && v != s
        {
            if s.is_empty() {
                s = v.to_string();
            } else {
                s = format!("{s}: {v}");
            }
        }
        if s.is_empty() || seen.contains(&s) {
            continue;
        }
        seen.push(s.clone());
        out.push(candidates::hide(&clip(&s, MAX_LINE_CHARS), typed));
        if out.len() >= MAX_TEXT_LINES {
            break;
        }
    }
    out
}

/// Menu commands worth offering: enabled ones, those sharing a word with the goal first, in
/// the app's order otherwise; at most `max`.
fn offered_menus(all: Vec<MenuCommand>, goal: &str, max: usize) -> Vec<MenuCommand> {
    let said: Vec<String> = crate::text::words(goal)
        .split(' ')
        .filter(|w| w.len() > 2)
        .map(str::to_string)
        .collect();
    let hits = |m: &MenuCommand| {
        m.path.iter().any(|p| {
            crate::text::words(p)
                .split(' ')
                .any(|w| said.iter().any(|s| s == w))
        })
    };
    let enabled: Vec<MenuCommand> = all.into_iter().filter(|m| m.enabled).collect();
    let (mut first, rest): (Vec<_>, Vec<_>) = enabled.into_iter().partition(hits);
    first.extend(rest);
    first.truncate(max);
    first
}

fn menu_line(m: &MenuCommand) -> String {
    let label = copy::menu_label(&m.path);
    match m.shortcut.as_deref() {
        Some(k) if !k.trim().is_empty() => format!("{label} [{k}]"),
        _ => label,
    }
}

async fn observe(
    ctx: &AgentCtx,
    win: &WindowInfo,
    goal: &Goal,
    look: Option<String>,
) -> Result<Observed, wingsuit_hands::DriverError> {
    let span = ctx
        .tracer
        .start(names::DRIVER_SNAPSHOT)
        .utterance(goal.utterance)
        .agent(&ctx.name);
    let snap = match ctx.driver.snapshot(&ctx.session, win.win).await {
        Ok(s) => {
            span.attr("elements", json!(s.elements.len())).end();
            s
        }
        Err(e) => {
            span.attr("error", json!(e.to_string())).end();
            return Err(e);
        }
    };
    let typed = ctx.typed_secrets();
    let question = is_question(&said_words(&goal.text));
    let (max_elements, max_menus) = if question {
        (QUESTION_ELEMENTS, QUESTION_MENUS)
    } else {
        (MAX_ELEMENTS, MAX_MENUS)
    };
    let list = candidates::build_hiding(&snap, &goal.text, None, max_elements, &typed);
    let menus = offered_menus(
        ctx.driver.menu_commands(win.win).await.unwrap_or_default(),
        &goal.text,
        max_menus,
    );
    let blackout = ctx.cfg.blackout_list();
    let others: Vec<String> = ctx
        .driver
        .list_windows()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.on_screen && w.win != win.win && blackout.allows(&w.bundle_id))
        .map(|w| sysprompt::mention(&w))
        .fold(Vec::new(), |mut v, app| {
            if !v.contains(&app) {
                v.push(app);
            }
            v
        })
        .into_iter()
        .take(MAX_WINDOWS)
        .collect();

    let info = &snap.info;
    let mut text = format!(
        "<window>App: {} — window \"{}\"",
        info.app_name,
        candidates::hide(&clip(&info.title, MAX_LINE_CHARS), &typed)
    );
    if let Some(f) = snap.elements.iter().find(|e| e.focused) {
        text.push_str(&format!(
            "\nFocused: {} \"{}\"",
            wingsuit_eyes::roles::short_role(&f.role),
            candidates::hide(&clip(&f.label, 60), &typed)
        ));
    }
    text.push_str("</window>\n");
    // What the window says first: a small model answers from what it reads first.
    let other = other_text(&snap, &list, &typed);
    if !other.is_empty() {
        text.push_str(&format!("<text>\n{}\n</text>\n", other.join("\n")));
    }
    text.push_str("<elements>\n");
    for c in &list.items {
        text.push_str(&c.line);
        text.push('\n');
    }
    text.push_str("</elements>\n");
    if !menus.is_empty() {
        let lines: Vec<String> = menus.iter().map(menu_line).collect();
        text.push_str(&format!("<menus>\n{}\n</menus>\n", lines.join("\n")));
    }
    if !others.is_empty() {
        text.push_str(&format!("<windows>\n{}\n</windows>\n", others.join("\n")));
    }
    // What this Mac is: a question about it ends in one turn.
    if let Some(facts) = &ctx.facts {
        text.push_str(&facts.read().await.block(&goal.text));
    }
    // A thin tree: the pixels' words join it, read on this Mac.
    let thin = sparse::actionable_count(&snap) < 3 || sparse::is_sparse(&snap);
    if thin
        && look.is_none()
        && let Some(words) = ocr_text(ctx, win).await
    {
        text.push_str(&format!("<screen_text>\n{words}\n</screen_text>\n"));
    }
    if let Some(look) = look {
        text.push_str(&format!("<look>\n{look}\n</look>\n"));
    }
    Ok(Observed {
        snap,
        list,
        menus,
        text,
    })
}

/// The OCR's words for `win`, when this agent may take its pixels and has OCR.
async fn ocr_text(ctx: &AgentCtx, win: &WindowInfo) -> Option<String> {
    let engine = ctx.ocr.clone()?;
    let png = verify::capture(ctx, win).await?;
    let boxes = engine.recognize(&png, win.frame).await.ok()?;
    let lines: Vec<String> = boxes
        .iter()
        .map(|b| clip(&b.text, MAX_LINE_CHARS))
        .filter(|t| !t.is_empty())
        .take(MAX_OCR_LINES)
        .collect();
    (!lines.is_empty()).then(|| candidates::hide(&lines.join("\n"), &ctx.typed_secrets()))
}

/// What the window's pixels show, as text: the OCR's words, and in the cloud the Deep role's
/// description. Never for a window this agent may not capture.
async fn look(ctx: &AgentCtx, llm: &LlmRouter, win: &WindowInfo, goal: &Goal) -> String {
    if !verify::may_capture(ctx, win) {
        return "(I may not look at this window.)".into();
    }
    let mut out = Vec::new();
    if let Some(words) = ocr_text(ctx, win).await {
        out.push(words);
    }
    if llm.uses_cloud()
        && let Some(png) = verify::capture(ctx, win).await
        && let Some((png, _)) = crate::vision::fit_for_claude(&png)
    {
        let (client, model) = llm.pick(LlmRole::Deep);
        let req = LlmRequest {
            system: system_prompt(LOOK_PROMPT, &ctx.cfg.instructions),
            messages: crate::vision::user(vec![
                Part::ImagePng(png),
                Part::Text(format!("<goal>{}</goal>", goal.text)),
            ]),
            max_tokens: LOOK_MAX_TOKENS,
            effort: Some(Effort::Low),
            json_schema: None,
        };
        let deadline = Duration::from_millis(u64::from(ctx.cfg.drive.cloud_ms));
        if let Ok(Ok(res)) = timeout(deadline, client.complete(&model, &req)).await
            && res.stop == StopReason::EndTurn
        {
            out.push(candidates::hide(res.text.trim(), &ctx.typed_secrets()));
        }
    }
    if out.is_empty() {
        "(Nothing could be read from the pixels.)".into()
    } else {
        out.join("\n")
    }
}

// ---------------------------------------------------------------- decide

/// Why a turn got no plan.
enum NoPlan {
    Stop(String),
    Cancelled,
}

/// How long one model call may take. A goal's first local call has room to load the model.
fn deadline(ctx: &AgentCtx, llm: &LlmRouter, first: bool) -> Duration {
    let limits = &ctx.cfg.drive;
    let ms = if llm.uses_cloud() {
        limits.cloud_ms
    } else if first {
        limits.local_first_ms.max(limits.local_ms)
    } else {
        limits.local_ms
    };
    Duration::from_millis(u64::from(ms))
}

/// The turn's user message: the goal, the history, the observation, and where the budget is.
fn turn_text(goal: &Goal, history: &[String], obs: &Observed, turn: usize, max: usize) -> String {
    let history = if history.is_empty() {
        "(nothing yet)".to_string()
    } else {
        history.join("\n")
    };
    format!(
        "<goal>{}</goal>\n<history>\n{history}\n</history>\n{}Turn {turn} of {max}. {TURN_TAIL}",
        goal.text, obs.text
    )
}

/// One model turn, with one retry when the answer does not parse.
async fn decide(
    ctx: &AgentCtx,
    llm: &LlmRouter,
    text: String,
    first: bool,
) -> (Result<TurnAnswer, NoPlan>, String, u64) {
    let (client, model) = llm.pick(LlmRole::Plan);
    let started = Instant::now();
    let mut messages = vec![LlmMessage {
        role: Role::User,
        parts: vec![Part::Text(text)],
    }];
    let limit = deadline(ctx, llm, first);
    for attempt in 0..2 {
        let req = LlmRequest {
            system: system_prompt(DRIVE_PROMPT, &ctx.cfg.instructions),
            messages: messages.clone(),
            max_tokens: TURN_MAX_TOKENS,
            effort: Some(Effort::Low),
            json_schema: Some(drive_schema()),
        };
        let res = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => {
                return (Err(NoPlan::Cancelled), model, ms_since(started));
            }
            r = timeout(limit, client.complete(&model, &req)) => r,
        };
        let res = match res {
            Err(_) => {
                return (
                    Err(NoPlan::Stop(copy::DRIVE_SLOW.into())),
                    model,
                    ms_since(started),
                );
            }
            Ok(Err(_)) => {
                return (
                    Err(NoPlan::Stop(copy::DRIVE_NO_MODEL.into())),
                    model,
                    ms_since(started),
                );
            }
            Ok(Ok(res)) => res,
        };
        let parsed = match res.stop {
            StopReason::EndTurn => parse_turn(&res.text),
            StopReason::MaxTokens => Err("the answer was cut off: keep it shorter".into()),
            _ => Err("no answer".into()),
        };
        match parsed {
            Ok(turn) => return (Ok(turn), model, ms_since(started)),
            Err(why) if attempt == 0 => {
                messages.push(LlmMessage {
                    role: Role::Assistant,
                    parts: vec![Part::Text(res.text)],
                });
                messages.push(LlmMessage {
                    role: Role::User,
                    parts: vec![Part::Text(format!(
                        "That answer does not work: {why}. Answer again with only the JSON object."
                    ))],
                });
            }
            Err(_) => break,
        }
    }
    (
        Err(NoPlan::Stop(copy::DRIVE_CONFUSED.into())),
        model,
        ms_since(started),
    )
}

fn ms_since(t: Instant) -> u64 {
    u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX)
}

// ---------------------------------------------------------------- act

/// What to do after one action.
enum Flow {
    /// The next action of the batch.
    Next,
    /// The rest of the batch waits for the next observation.
    Look,
    /// The loop is over.
    End(DriveEnd),
}

/// One action's result, for the history and the panel.
struct Did {
    ok: bool,
    /// "done", "failed: …".
    said: String,
    flow: Flow,
}

impl Did {
    fn ok(said: impl Into<String>) -> Self {
        Self {
            ok: true,
            said: said.into(),
            flow: Flow::Next,
        }
    }
    fn failed(why: impl AsRef<str>) -> Self {
        Self {
            ok: false,
            said: format!("failed: {}", why.as_ref()),
            flow: Flow::Next,
        }
    }
    fn end(ok: bool, said: impl Into<String>, end: DriveEnd) -> Self {
        Self {
            ok,
            said: said.into(),
            flow: Flow::End(end),
        }
    }
}

/// What a batch carries from one action to the next.
#[derive(Default)]
struct Scratch {
    /// What a `look` saw, for the next observation.
    looked: Option<String>,
    /// A risky or confirmed action whose check could not tell.
    cant_tell: Option<String>,
    /// The text field this batch last clicked or typed into: where a `type` with no number goes.
    field: Option<u32>,
}

/// Words that ask to close, quit or undo something: only then may the loop do it.
const CLOSE_WORDS: [&str; 7] = ["close", "quit", "shut", "dismiss", "undo", "redo", "revert"];
/// Phrases that ask the same with words that alone mean something else ("get back to Dana",
/// "the exit survey").
const CLOSE_PHRASES: [&str; 5] = [
    "go back",
    "exit out",
    "exit the app",
    "exit this",
    "take it back",
];

/// Whether `keys` closes a window, quits an app or undoes (⌘W, ⌘Q, ⌘Z, and their variants).
fn closes_keys(keys: &str) -> bool {
    let parts: Vec<String> = keys
        .to_lowercase()
        .replace('⌘', "cmd+")
        .split('+')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let cmd = parts
        .iter()
        .any(|p| matches!(p.as_str(), "cmd" | "command"));
    cmd && parts.iter().any(|p| p == "w" || p == "q" || p == "z")
}

/// Whether a menu command closes, quits or undoes.
fn closes_menu(path: &[String]) -> bool {
    path.last().is_some_and(|item| {
        said_words(item)
            .iter()
            .any(|w| matches!(w.as_str(), "close" | "quit" | "undo" | "redo"))
    })
}

/// Whether the user's words ask to close, quit or undo something.
fn says_close(goal: &Goal) -> bool {
    let words = said_words(&goal.text);
    words.iter().any(|w| CLOSE_WORDS.contains(&w.as_str()))
        || CLOSE_PHRASES.iter().any(|p| holds(&words, p))
}

/// Apps where Return in a multi-line text area starts a new line and never sends: documents,
/// notes and code.
const DOCUMENT_APPS: [&str; 14] = [
    "com.apple.TextEdit",
    "com.apple.iWork.Pages",
    "com.apple.Notes",
    "com.apple.Stickies",
    "com.microsoft.Word",
    "com.barebones.bbedit",
    "com.apple.dt.Xcode",
    "com.microsoft.VSCode",
    "com.sublimetext.4",
    "md.obsidian",
    "net.shinyfrog.bear",
    "com.ulyssesapp.mac",
    "pro.writer.mac",
    "com.apple.ScriptEditor2",
];

/// Whether `keys` is a Return or Enter with no modifier.
fn is_bare_return(keys: &str) -> bool {
    matches!(
        keys.trim().to_lowercase().as_str(),
        "return" | "enter" | "↩" | "⏎" | "⌤" | "kp_enter" | "keypad_enter"
    )
}

/// Whether a Return the loop chose (a key, or a new line in typed text) may send what is in
/// `field`: anywhere but a multi-line text area of a document app. In a chat or compose field
/// Return sends, so it counts down like a Send.
fn return_may_send(win: &WindowInfo, field: Option<&Element>) -> bool {
    let multi_line = field.is_some_and(|e| {
        let role: String = e
            .role
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase();
        role == "axtextarea" || role == "textarea"
    });
    !(multi_line && DOCUMENT_APPS.contains(&win.bundle_id.as_str()))
}

/// Apps the loop never acts in, or opens, unless the words name them (pinned).
const SENSITIVE_APPS: [&str; 6] = [
    "System Settings",
    "System Preferences",
    "Keychain Access",
    "Passwords",
    "Terminal",
    "Activity Monitor",
];
/// Words that ask to connect to a server (⌘K, Go › Connect to Server) (pinned).
const CONNECT_WORDS: [&str; 4] = ["connect", "server", "link", "smb"];
/// Words that ask to delete (⌘⌫, File › Move to Trash) (pinned).
const DELETE_WORDS: [&str; 6] = ["delete", "remove", "trash", "erase", "clear", "bin"];

/// A key or menu command the loop needs asking for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unasked {
    Connect,
    Delete,
}

impl Unasked {
    fn asked(self, goal: &Goal) -> bool {
        let words = match self {
            Unasked::Connect => &CONNECT_WORDS[..],
            Unasked::Delete => &DELETE_WORDS[..],
        };
        said_words(&goal.text)
            .iter()
            .any(|w| words.contains(&w.as_str()))
    }
}

/// ⌘K is Connect; ⌘⌫ (⌘Delete, ⌘Backspace) is Delete.
fn keys_kind(keys: &str) -> Option<Unasked> {
    let parts: Vec<String> = keys
        .to_lowercase()
        .replace('⌘', "cmd+")
        .replace('⌫', "+backspace")
        .replace('⌦', "+delete")
        .split('+')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let cmd = parts
        .iter()
        .any(|p| matches!(p.as_str(), "cmd" | "command"));
    if !cmd {
        return None;
    }
    if parts.iter().any(|p| p == "k") {
        Some(Unasked::Connect)
    } else if parts
        .iter()
        .any(|p| matches!(p.as_str(), "backspace" | "delete" | "del" | "forwarddelete"))
    {
        Some(Unasked::Delete)
    } else {
        None
    }
}

/// A menu command that connects to a server or moves to the trash, by its title or its
/// shortcut.
fn menu_kind(m: &MenuCommand) -> Option<Unasked> {
    let item = m.path.last().map(|i| said_words(i)).unwrap_or_default();
    if item.iter().any(|w| w == "connect") {
        return Some(Unasked::Connect);
    }
    if item
        .iter()
        .any(|w| matches!(w.as_str(), "trash" | "delete"))
    {
        return Some(Unasked::Delete);
    }
    m.shortcut.as_deref().and_then(keys_kind)
}

/// Whether the goal's words name `app` (its name, short name or alias), anywhere.
fn names(goal: &Goal, app: &str) -> bool {
    step::mentions_app(app, &goal.text)
}

fn sensitive(app: &str) -> Option<&'static str> {
    SENSITIVE_APPS
        .iter()
        .find(|a| a.eq_ignore_ascii_case(app.trim()))
        .copied()
}

/// Why an action the words did not ask for is refused: any action in a sensitive app the
/// words do not name, opening one, or opening any app the words do not name without a why in
/// the note.
fn unasked(goal: &Goal, win: &WindowInfo, act: &Act, note: &str) -> Option<String> {
    match act.verb {
        Verb::Wait | Verb::Look => None,
        Verb::Open => {
            let app = act.app.as_deref().unwrap_or("").trim();
            if app.is_empty() || names(goal, app) {
                return None;
            }
            if let Some(s) = sensitive(app) {
                return Some(copy::drive_sensitive(s));
            }
            note.trim()
                .is_empty()
                .then(|| copy::DRIVE_SAY_WHY.to_string())
        }
        _ => sensitive(&win.app_name)
            .filter(|s| !names(goal, s))
            .map(copy::drive_sensitive),
    }
}

/// The loop ends at a macOS prompt: it is the user's to answer.
fn prompt_end(ctx: &AgentCtx) -> DriveEnd {
    ctx.ui
        .send(CoreMsg::Bar(bar_waiting(&ctx.name, copy::MACOS_PROMPT)));
    DriveEnd::Ended(StepOutcome::Blocked(copy::MACOS_PROMPT.to_string()))
}

/// The element candidate `n` stands for.
fn element(obs: &Observed, n: u32) -> Option<&Element> {
    let c = obs.list.by_n(n)?;
    obs.snap.elements.iter().find(|e| e.idx == c.element_idx)
}

/// What a panel line and the history call an action.
fn describe(act: &Act, obs: &Observed) -> (String, String) {
    let label = |n: Option<u32>| {
        n.and_then(|n| element(obs, n))
            .map(|e| clip(&e.label, 40))
            .filter(|l| !l.is_empty())
    };
    let typed = act.text.as_deref().map(copy::quoted).unwrap_or_default();
    let what = match act.verb {
        Verb::Click | Verb::Select => label(act.n).unwrap_or_default(),
        Verb::Type => typed.clone(),
        Verb::Key => act
            .keys
            .as_deref()
            .map(copy::keys_label)
            .unwrap_or_default(),
        Verb::Menu => act
            .path
            .as_deref()
            .map(copy::menu_label)
            .unwrap_or_default(),
        Verb::Scroll => act.dir.clone().unwrap_or_else(|| "down".into()),
        Verb::Open => act.app.clone().unwrap_or_default(),
        Verb::Wait | Verb::Look => String::new(),
    };
    let verb = match act.verb {
        Verb::Key => "press",
        Verb::Menu => "choose",
        v => v.as_str(),
    };
    let line = copy::drive_line(verb, &what);
    let mut hist = act.verb.as_str().to_string();
    if let Some(n) = act.n {
        hist.push_str(&format!(" {n}"));
    }
    match act.verb {
        Verb::Click | Verb::Select | Verb::Scroll => {
            if let Some(l) = label(act.n) {
                hist.push_str(&format!(" \"{l}\""));
            }
        }
        _ if !what.is_empty() => hist.push_str(&format!(" {what}")),
        _ => {}
    }
    (line, hist)
}

/// The window of `app` on screen: its focused one, else the first. Waits up to
/// [`OPEN_WAIT`] for a just-opened app's first window.
async fn app_window(ctx: &AgentCtx, app: &str, opened: Option<WindowInfo>) -> Option<WindowInfo> {
    if let Some(w) = opened.filter(|w| w.on_screen) {
        return Some(w);
    }
    let until = Instant::now() + OPEN_WAIT;
    loop {
        let ws = ctx.driver.list_windows().await.unwrap_or_default();
        let mine: Vec<&WindowInfo> = ws
            .iter()
            .filter(|w| w.on_screen && w.app_name.eq_ignore_ascii_case(app))
            .collect();
        if let Some(w) = mine.iter().find(|w| w.focused).or(mine.first()) {
            return Some((*w).clone());
        }
        if Instant::now() >= until || ctx.cancel.is_cancelled() {
            return None;
        }
        sleep(OPEN_POLL).await;
    }
}

/// The apps of the built-in blackout list by name, for an app that is not running yet.
const PRIVATE_APPS: [(&str, &str); 6] = [
    ("1password", "com.1password.1password"),
    ("1password 7", "com.agilebits.onepassword7"),
    ("bitwarden", "com.bitwarden.desktop"),
    ("keychain access", "com.apple.keychainaccess"),
    ("keychain", "com.apple.keychainaccess"),
    ("passwords", "com.apple.Passwords"),
];

/// Whether `app` is on the blackout list: by a running window's bundle id, else by the
/// built-in list's names.
async fn private_app(ctx: &AgentCtx, app: &str) -> bool {
    let blackout = ctx.cfg.blackout_list();
    let name = app.trim();
    let running = ctx.driver.list_windows().await.unwrap_or_default();
    if let Some(w) = running
        .iter()
        .find(|w| w.app_name.eq_ignore_ascii_case(name))
    {
        return !blackout.allows(&w.bundle_id);
    }
    PRIVATE_APPS
        .iter()
        .any(|(n, id)| n.eq_ignore_ascii_case(name) && !blackout.allows(id))
}

/// Runs one action through the step's pipeline. `win` moves when the action opened (or
/// switched to) another app.
#[allow(clippy::too_many_arguments)]
async fn act_one(
    ctx: &AgentCtx,
    llm: &LlmRouter,
    win: &mut WindowInfo,
    goal: &Goal,
    obs: &Observed,
    act: &Act,
    note: &str,
    host: &dyn DriveHost,
    scratch: &mut Scratch,
) -> Did {
    if let Some(no) = unasked(goal, win, act, note) {
        return Did::failed(no);
    }
    let intent = |text: String| Intent {
        utterance: goal.utterance,
        text,
        hint: None,
        dictation: None,
        keys: None,
        phase: Phase::EndOfTurn,
    };
    let by_n = |n: Option<u32>| -> Result<&Element, Did> {
        let Some(n) = n else {
            return Err(Did::failed("it needs the number of an element"));
        };
        element(obs, n).ok_or_else(|| Did::failed(format!("{n} is not in the list")))
    };
    // A Return the loop chose that may send: it counts down like a Send.
    let mut risk = None;
    let (action, aim, intent) = match act.verb {
        Verb::Wait => {
            tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => {
                    return Did::end(false, "stopped", DriveEnd::Cancelled);
                }
                () = sleep(WAIT) => {}
            }
            return Did::ok("done");
        }
        Verb::Look => {
            let seen = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => {
                    return Did::end(false, "stopped", DriveEnd::Cancelled);
                }
                s = look(ctx, llm, win, goal) => s,
            };
            scratch.looked = Some(seen);
            return Did {
                ok: true,
                said: "done: the next turn shows what the pixels say".into(),
                flow: Flow::Look,
            };
        }
        Verb::Click | Verb::Select => {
            let el = match by_n(act.n) {
                Ok(el) => el,
                Err(did) => return did,
            };
            let kind = if act.verb == Verb::Click {
                ActionKind::Click
            } else {
                ActionKind::Select
            };
            if commit::is_text_role(&el.role) {
                scratch.field = act.n;
            }
            (
                kind,
                Aim::Element(Selector::of(el)),
                intent(el.label.clone()),
            )
        }
        Verb::Type => {
            let Some(text) = act.text.clone().filter(|t| !t.is_empty()) else {
                return Did::failed("it needs the text to type");
            };
            let el = match act.n {
                Some(_) => match by_n(act.n) {
                    Ok(el) => el,
                    Err(did) => return did,
                },
                // The field this batch just clicked or typed into; else the one that had the
                // focus when observed; else the only one.
                None => {
                    let fields: Vec<&Element> = obs
                        .list
                        .items
                        .iter()
                        .filter_map(|c| element(obs, c.n))
                        .filter(|e| commit::is_text_role(&e.role))
                        .collect();
                    let found = scratch
                        .field
                        .and_then(|n| element(obs, n))
                        .or_else(|| {
                            obs.snap
                                .elements
                                .iter()
                                .find(|e| e.focused && commit::is_text_role(&e.role))
                        })
                        .or_else(|| (fields.len() == 1).then(|| fields[0]));
                    match found {
                        Some(el) => el,
                        None => return Did::failed("no text field has focus: give its number"),
                    }
                }
            };
            if verify::is_secure(el) || crate::plan::names_secret(&el.label) {
                return Did::failed(copy::DRIVE_NO_PASSWORDS);
            }
            scratch.field = obs
                .list
                .items
                .iter()
                .find(|c| c.element_idx == el.idx)
                .map(|c| c.n);
            // A new line is a Return: in a chat it sends.
            if text.contains(['\n', '\r']) && return_may_send(win, Some(el)) {
                risk = Some(RiskCategory::Send);
            }
            let mut i = intent(if risk.is_some() {
                "it".to_string()
            } else {
                el.label.clone()
            });
            i.dictation = Some(text);
            (ActionKind::Type, Aim::Element(Selector::of(el)), i)
        }
        Verb::Key => {
            let Some(keys) = act.keys.clone().filter(|k| !k.trim().is_empty()) else {
                return Did::failed("it needs the keys to press");
            };
            if closes_keys(&keys) && !says_close(goal) {
                return Did::failed(copy::DRIVE_NO_CLOSE);
            }
            if keys_kind(&keys).is_some_and(|k| !k.asked(goal)) {
                return Did::failed(copy::DRIVE_NOT_ASKED);
            }
            // Where the Return lands: the field this batch moved to, else the one that had
            // the focus when the window was observed.
            let field = scratch
                .field
                .and_then(|n| element(obs, n))
                .or_else(|| obs.snap.elements.iter().find(|e| e.focused));
            if is_bare_return(&keys) && return_may_send(win, field) {
                risk = Some(RiskCategory::Send);
            }
            let mut i = intent(if risk.is_some() {
                "it".to_string()
            } else {
                copy::keys_label(&keys)
            });
            i.keys = Some(keys);
            (ActionKind::Shortcut, Aim::Keys, i)
        }
        Verb::Menu => {
            let asked = act.path.clone().unwrap_or_default();
            let same = |m: &MenuCommand| {
                m.path.len() == asked.len()
                    && m.path
                        .iter()
                        .zip(&asked)
                        .all(|(a, b)| a.trim().eq_ignore_ascii_case(b.trim()))
            };
            let Some(m) = obs.menus.iter().find(|m| same(m)) else {
                return Did::failed("that menu command is not in the list");
            };
            if closes_menu(&m.path) && !says_close(goal) {
                return Did::failed(copy::DRIVE_NO_CLOSE);
            }
            if menu_kind(m).is_some_and(|k| !k.asked(goal)) {
                return Did::failed(copy::DRIVE_NOT_ASKED);
            }
            (
                ActionKind::Click,
                Aim::Menu(m.path.clone()),
                intent(copy::menu_label(&m.path)),
            )
        }
        Verb::Scroll => {
            let el = match act.n {
                Some(_) => match by_n(act.n) {
                    Ok(el) => el,
                    Err(did) => return did,
                },
                None => match obs
                    .snap
                    .elements
                    .iter()
                    .find(|e| e.role.to_lowercase().contains("scroll"))
                    .or_else(|| obs.list.items.first().and_then(|c| element(obs, c.n)))
                {
                    Some(el) => el,
                    None => return Did::failed("nothing here scrolls"),
                },
            };
            let dir = match act.dir.as_deref() {
                Some(d) if d.eq_ignore_ascii_case("up") => "up",
                _ => "down",
            };
            (
                ActionKind::Scroll,
                Aim::Element(Selector::of(el)),
                intent(format!("scroll {dir}")),
            )
        }
        Verb::Open => {
            let Some(app) = act.app.clone().filter(|a| !a.trim().is_empty()) else {
                return Did::failed("it needs the app's name");
            };
            // A private app is never launched on the model's say-so, let alone looked at.
            if private_app(ctx, &app).await {
                return Did::end(
                    false,
                    "stopped: that app is private",
                    DriveEnd::Ended(StepOutcome::Blocked(copy::drive_blackout(&app))),
                );
            }
            let i = Intent {
                hint: Some(ActionKind::Open),
                ..intent(format!("open {app}"))
            };
            (ActionKind::Open, Aim::App(app), i)
        }
    };
    let acted = step::drive_action(ctx, win, &intent, action, aim, risk).await;
    if acted.looped {
        return Did::end(
            false,
            "stopped: the same action on the same screen again",
            DriveEnd::Stopped(copy::DRIVE_LOOPED.into()),
        );
    }
    if acted.lost {
        return Did::failed(copy::DRIVE_NOT_THERE);
    }
    if let Some(t) = acted.stepped.cant_tell.clone() {
        scratch.cant_tell = Some(t);
    }
    match acted.stepped.out {
        StepOutcome::Done { changed, .. } => {
            if act.verb == Verb::Open {
                let app = act.app.clone().unwrap_or_default();
                let Some(next) = app_window(ctx, &app, acted.stepped.opened).await else {
                    return Did::failed(copy::opened_no_window(&app));
                };
                if !ctx.cfg.blackout_list().allows(&next.bundle_id) {
                    let text = copy::drive_blackout(&next.app_name);
                    return Did::end(
                        false,
                        "stopped: that app is private",
                        DriveEnd::Ended(StepOutcome::Blocked(text)),
                    );
                }
                if !host.enter(&next).await {
                    return Did::end(false, "stopped", DriveEnd::Cancelled);
                }
                *win = next;
                return Did::ok(format!("done: now in {}", win.app_name));
            }
            if changed {
                Did::ok("done")
            } else {
                Did::ok("done, but nothing visibly changed")
            }
        }
        StepOutcome::WouldDo { .. } => Did::ok("done (dry run: nothing was really done)"),
        StepOutcome::Cancelled => Did::end(false, "stopped", DriveEnd::Cancelled),
        StepOutcome::Blocked(text) => Did::end(
            false,
            format!("stopped: {text}"),
            DriveEnd::Ended(StepOutcome::Blocked(text)),
        ),
        StepOutcome::NeedsForeground(_) => Did::failed(if act.verb == Verb::Menu {
            copy::DRIVE_NO_MENUS
        } else {
            "the app doesn't take that in the background"
        }),
        StepOutcome::Failed(why) => Did::failed(why),
        other => Did::failed(other.kind()),
    }
}

// ---------------------------------------------------------------- the loop

/// Runs the loop for `goal`, starting in `start`. See the module docs.
pub async fn drive(
    ctx: &AgentCtx,
    start: &WindowInfo,
    goal: &Goal,
    host: &dyn DriveHost,
) -> Driven {
    drive_seeded(ctx, start, goal, host, Vec::new()).await
}

/// [`drive`], with the history starting at `seed`: what a step that handed off already did.
pub async fn drive_seeded(
    ctx: &AgentCtx,
    start: &WindowInfo,
    goal: &Goal,
    host: &dyn DriveHost,
    seed: Vec<String>,
) -> Driven {
    let limits = ctx.cfg.drive;
    let mut win = start.clone();
    let mut turns = 0;
    let mut actions = 0;
    let mut cant_tell = None;
    let end = run(
        ctx,
        &mut win,
        goal,
        host,
        &mut turns,
        &mut actions,
        &mut cant_tell,
        limits,
        seed,
    )
    .await;
    show_end(ctx, &end);
    Driven {
        end,
        turns,
        actions,
        win,
        cant_tell,
    }
}

/// The bar (and speech) at the end: an answer or a question stays up, and so does why the
/// loop stopped.
fn show_end(ctx: &AgentCtx, end: &DriveEnd) {
    let show = |text: &str| ctx.ui.send(CoreMsg::Bar(bar_waiting(&ctx.name, text)));
    match end {
        DriveEnd::Done {
            answer: Some(answer),
        } => {
            show(answer);
            if ctx.cfg.speak_confirms {
                ctx.ui.send(CoreMsg::Speak {
                    text: answer.clone(),
                });
            }
        }
        DriveEnd::Asked(q) => show(q),
        DriveEnd::Stopped(text) => show(text),
        DriveEnd::Done { answer: None } | DriveEnd::Cancelled | DriveEnd::Ended(_) => {}
    }
}

/// When a goal's time is up. The time the user holds the agent (a pause, a countdown:
/// [`PauseGate::held_for`]) is not the goal's, and moves the end back by as much.
struct Deadline<'a> {
    gate: &'a PauseGate,
    /// The end with nothing held.
    ends: Instant,
    /// What the gate had held before the goal.
    before: Duration,
}

impl<'a> Deadline<'a> {
    fn new(gate: &'a PauseGate, total: Duration) -> Self {
        Self {
            gate,
            ends: Instant::now() + total,
            before: gate.held_for(),
        }
    }

    fn at(&self) -> Instant {
        self.ends + self.gate.held_for().saturating_sub(self.before)
    }

    fn passed(&self) -> bool {
        Instant::now() >= self.at()
    }

    /// Returns once the time is up.
    async fn wait(&self) {
        while !self.passed() {
            tokio::time::sleep_until(self.at()).await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    ctx: &AgentCtx,
    win: &mut WindowInfo,
    goal: &Goal,
    host: &dyn DriveHost,
    turns: &mut usize,
    actions: &mut usize,
    cant_tell: &mut Option<String>,
    limits: crate::config::DriveLimits,
    seed: Vec<String>,
) -> DriveEnd {
    let Some(llm) = ctx.llm.clone() else {
        return DriveEnd::Stopped(copy::DRIVE_NO_MODEL.into());
    };
    ctx.ui
        .send(CoreMsg::Bar(bar_driving(&ctx.name, copy::DRIVE_START)));
    if !host.enter(win).await {
        return DriveEnd::Cancelled;
    }
    let mut history: Vec<String> = seed;
    let mut scratch = Scratch::default();
    // The whole goal's time, turns and actions together. Checked between actions, never in
    // the middle of one: an action is never cut off on its way to the app.
    let total = if llm.uses_cloud() {
        limits.cloud_total_ms
    } else {
        limits.local_total_ms
    };
    let ends = Deadline::new(&ctx.gate, Duration::from_millis(u64::from(total)));
    let too_long = || DriveEnd::Stopped(copy::DRIVE_TOO_LONG.into());
    loop {
        if *turns >= limits.max_turns {
            return DriveEnd::Stopped(copy::DRIVE_BUDGET.into());
        }
        if ends.passed() {
            return too_long();
        }
        // A pause (barge-in, or the user taking the window back) holds the loop here; Stop
        // ends it.
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return DriveEnd::Cancelled,
            () = ctx.gate.wait() => {}
        }
        // Blackout: never observed, never acted on. A macOS prompt is the user's to answer:
        // never observed either.
        if !ctx.cfg.blackout_list().allows(&win.bundle_id) {
            let text = copy::blackout(&win.app_name);
            ctx.ui.send(CoreMsg::Bar(bar_waiting(&ctx.name, &text)));
            return DriveEnd::Ended(StepOutcome::Blocked(text));
        }
        if sysprompt::is_prompt(win) {
            return prompt_end(ctx);
        }
        *turns += 1;
        let turn = *turns;
        let obs = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return DriveEnd::Cancelled,
            o = observe(ctx, win, goal, scratch.looked.take()) => o,
        };
        let obs = match obs {
            Ok(o) => o,
            Err(e) => return DriveEnd::Ended(StepOutcome::Failed(e.to_string())),
        };
        // A window that asks to Allow access is a macOS prompt, whatever app shows it: never
        // listed to the model, never clicked.
        if sysprompt::asks_to_allow(&obs.snap) {
            return prompt_end(ctx);
        }
        let keep = limits.history.max(1);
        let recent = &history[history.len().saturating_sub(keep)..];
        let text = turn_text(goal, recent, &obs, turn, limits.max_turns);
        let span = ctx
            .tracer
            .start(names::DRIVE_TURN)
            .utterance(goal.utterance)
            .agent(&ctx.name)
            .attr("turn", json!(turn));
        let (plan, model, ms) = tokio::select! {
            biased;
            d = decide(ctx, &llm, text, turn == 1) => d,
            () = ends.wait() => {
                span.attr("outcome", json!("too long")).end();
                return too_long();
            }
        };
        let span = span.attr("model", json!(model)).attr("ms", json!(ms));
        let plan = match plan {
            Ok(p) => p,
            Err(NoPlan::Cancelled) => {
                span.attr("outcome", json!("cancelled")).end();
                return DriveEnd::Cancelled;
            }
            Err(NoPlan::Stop(why)) => {
                span.attr("outcome", json!("stopped")).end();
                return DriveEnd::Stopped(why);
            }
        };
        span.attr("actions", json!(plan.actions.len()))
            .attr("done", json!(plan.done))
            .end();
        if ctx.cancel.is_cancelled() {
            return DriveEnd::Cancelled;
        }
        let note = clip(&plan.note, 60);
        if !note.is_empty() {
            ctx.ui.send(CoreMsg::Bar(bar_driving(&ctx.name, &note)));
        }
        if let Some(q) = plan.ask {
            return DriveEnd::Asked(clip(&q, 200));
        }
        // Done means the observation shows the goal reached: with actions still to run, they
        // run and the next turn checks.
        if plan.done && plan.actions.is_empty() {
            return DriveEnd::Done {
                answer: plan.answer.map(|a| clip(&a, 300)),
            };
        }
        scratch.field = None;
        for act in &plan.actions {
            if *actions >= limits.max_actions {
                return DriveEnd::Stopped(copy::DRIVE_BUDGET.into());
            }
            if ends.passed() {
                return too_long();
            }
            *actions += 1;
            let (line_text, hist) = describe(act, &obs);
            let line = host.line(&line_text);
            let span = ctx
                .tracer
                .start(names::DRIVE_ACTION)
                .utterance(goal.utterance)
                .agent(&ctx.name)
                .attr("do", json!(act.verb.as_str()));
            let was = win.win;
            let did = act_one(
                ctx,
                &llm,
                win,
                goal,
                &obs,
                act,
                &plan.note,
                host,
                &mut scratch,
            )
            .await;
            // Another window now: the rest of the batch was planned on the old one's
            // observation. The next turn looks at the new one first.
            let did = if win.win != was && matches!(did.flow, Flow::Next) {
                Did {
                    flow: Flow::Look,
                    ..did
                }
            } else {
                did
            };
            if let Some(t) = scratch.cant_tell.take() {
                *cant_tell = Some(t);
            }
            span.attr("outcome", json!(did.said)).end();
            host.line_end(line, did.ok);
            history.push(format!("{hist} → {}", did.said));
            match did.flow {
                Flow::Next if did.ok => {}
                // A failed action: the rest of the batch was planned on it.
                Flow::Next | Flow::Look => break,
                Flow::End(end) => return end,
            }
        }
        // A dry run lands nothing: the next look would show the same screen. One batch shows
        // what the loop would do.
        if ctx.cfg.dry_run {
            return DriveEnd::Done {
                answer: plan.answer.map(|a| clip(&a, 300)),
            };
        }
    }
}

// ---------------------------------------------------------------- routing

/// Words a request to a teammate opens with: "can you …", "yo …", "help me …" (pinned).
const LEADS: [&str; 21] = [
    "can you",
    "could you",
    "would you",
    "will you",
    "can u",
    "could u",
    "pls",
    "yo",
    "hey",
    "let's",
    "lets",
    "i need you to",
    "i want you to",
    "go ahead and",
    "help me",
    "i need to",
    "i want to",
    "i'd like to",
    "id like to",
    "i'd like you to",
    "do me a favor",
];
/// Filler before a request that does not change it.
const FILLERS: [&str; 3] = ["please", "ok", "okay"];
/// Words that ask to be told something: the goal is an answer.
const TELL_ME: [&str; 5] = [
    "tell me",
    "let me know",
    "show me how many",
    "find out",
    "what is",
];
/// Question words a request for an answer opens with (pinned). A question with "you" in it is
/// one the user is dictating to someone else.
const QUESTIONS: [&str; 21] = [
    "what", "what's", "whats", "when", "where", "which", "who", "whose", "why", "how many",
    "how much", "how long", "how's", "hows", "how is", "how are", "is", "are", "did i", "do i",
    "have i",
];
/// Words for many things at once.
const QUANTIFIERS: [&str; 17] = [
    "all",
    "every",
    "each",
    "both",
    "everything",
    "anything",
    "everyone",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "few",
];
/// Verbs that open a request no rule knows, said with no command verb the rules know (the
/// rules then hear the words as dictation). Pinned.
const GOAL_VERBS: [&str; 34] = [
    "jot",
    "bump",
    "nudge",
    "crank",
    "rename",
    "sort",
    "tidy",
    "clean",
    "organize",
    "organise",
    "increase",
    "decrease",
    "mark",
    "label",
    "schedule",
    "book",
    "draft",
    "duplicate",
    "convert",
    "format",
    "empty",
    "fix",
    "edit",
    "summarize",
    "summarise",
    "translate",
    "attach",
    "share",
    "download",
    "install",
    "enable",
    "disable",
    "bookmark",
    "figure",
];
/// Verbs that open a request only when an object follows ("get rid of", "make a note"), not as
/// dictation ("get well soon", "make sure you call").
const OBJECT_VERBS: [&str; 10] = [
    "get", "make", "take", "start", "check", "look", "read", "list", "put", "grab",
];
/// What may follow an [`OBJECT_VERBS`] verb for it to be a request.
const OBJECT_STARTS: [&str; 18] = [
    "the", "a", "an", "my", "that", "this", "these", "those", "it", "them", "rid", "me", "up",
    "down", "out", "all", "every", "through",
];
/// Pronouns that make a later task depend on an earlier one: "… and save *it* as notes.txt".
const PRONOUNS: [&str; 5] = ["it", "them", "that", "this", "those"];
/// Words that carry no content, for the length rule.
const STOP_WORDS: [&str; 40] = [
    "the", "a", "an", "to", "of", "and", "or", "in", "on", "at", "for", "with", "from", "by", "my",
    "me", "i", "it", "this", "that", "these", "those", "is", "are", "be", "so", "up", "down",
    "out", "please", "just", "then", "now", "into", "onto", "your", "you", "its", "our", "we",
];
/// Content words that make a command a goal on their own.
const LONG: usize = 9;
/// Verbs that, opening a later clause ("the intro reads weird, swap the first two lines"), ask
/// for a change to what is up, on top of [`GOAL_VERBS`].
const CHANGE_VERBS: [&str; 14] = [
    "fix", "swap", "replace", "change", "add", "write", "insert", "remove", "stick", "put", "move",
    "fill", "update", "correct",
];
/// Words that join a clause to the one before ("… n save", "…, then save").
const JOINS: [&str; 6] = ["and", "n", "&", "then", "also", "so"];
/// Words after a closing "save" that change nothing ("save it pls").
const SAVE_TAIL: [&str; 6] = ["it", "pls", "please", "thx", "thanks", "that"];
/// The speaker saying what they will do: dictation, whatever verb follows.
const OWN_PLANS: [&str; 3] = ["i'll", "we'll", "ill"];

/// "… and save", "… n save it pls", "…, then save": a change, then a save, is one goal.
fn ends_in_save(words: &[String]) -> bool {
    let mut w = words;
    while let [rest @ .., last] = w
        && SAVE_TAIL.contains(&last.as_str())
    {
        w = rest;
    }
    let [rest @ .., save] = w else {
        return false;
    };
    let rest = match rest {
        [r @ .., join] if JOINS.contains(&join.as_str()) => r,
        _ => rest,
    };
    save == "save" && rest.len() >= 3 && !plans_own(rest) && !says_you(rest)
}

/// Whether the words say what the speaker will do ("I'll fix it tonight").
fn plans_own(words: &[String]) -> bool {
    words.iter().any(|w| OWN_PLANS.contains(&w.as_str()))
        || words
            .windows(2)
            .any(|w| (w[0] == "i" || w[0] == "we") && w[1] == "will")
}

/// A clause after the first that asks for a change ("oh and butter, stick it at the bottom").
fn later_clause_asks(text: &str) -> bool {
    let text = text.replace("...", "…");
    text.split([',', ';', '…']).skip(1).any(|clause| {
        let words = said_words(clause);
        let mut w = unfilled(&words);
        while w.first().is_some_and(|x| JOINS.contains(&x.as_str())) {
            w = unfilled(&w[1..]);
        }
        w.first().is_some_and(|first| {
            GOAL_VERBS.contains(&first.as_str()) || CHANGE_VERBS.contains(&first.as_str())
        }) && !says_you(w)
            && !plans_own(w)
    })
}

/// Lower-case words, apostrophes made straight.
fn said_words(text: &str) -> Vec<String> {
    crate::text::words(&text.replace(['’', '‘'], "'"))
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn starts_with(words: &[String], phrase: &str) -> bool {
    let p: Vec<&str> = phrase.split(' ').collect();
    words.len() >= p.len() && words.iter().zip(&p).all(|(w, p)| w == p)
}

fn holds(words: &[String], phrase: &str) -> bool {
    (0..words.len()).any(|i| starts_with(&words[i..], phrase))
}

/// The words without leading fillers ("please", "ok").
fn unfilled(mut words: &[String]) -> &[String] {
    while words.first().is_some_and(|w| FILLERS.contains(&w.as_str())) {
        words = &words[1..];
    }
    words
}

/// Words said with no command the rules know that still ask for something: a goal verb, or a
/// verb that takes an object with one after it.
fn asks_for_something(words: &[String]) -> bool {
    let w = unfilled(words);
    match w {
        [first, ..] if GOAL_VERBS.contains(&first.as_str()) => true,
        [first, next, ..] if OBJECT_VERBS.contains(&first.as_str()) => {
            OBJECT_STARTS.contains(&next.as_str())
        }
        _ => false,
    }
}

/// Whether the words speak to "you": dictated to someone, not asked of the pilot.
fn says_you(words: &[String]) -> bool {
    words
        .iter()
        .any(|x| matches!(x.as_str(), "you" | "your" | "u" | "you're" | "ya"))
}

/// A question for an answer on screen, not one dictated to someone ("are you free?").
fn is_question(words: &[String]) -> bool {
    let w = unfilled(words);
    // "remind me what's on the list": the question after it is the question. "remind me to
    // call mom" asks nothing.
    let w = match w {
        [remind, me, rest @ ..] if remind == "remind" && (me == "me" || me == "us") => rest,
        _ => w,
    };
    QUESTIONS.iter().any(|q| starts_with(w, q)) && !says_you(w)
}

/// The words after any leads and fillers ("yo can you please …", "do me a favor and …").
fn unled(mut words: &[String]) -> &[String] {
    loop {
        let w = unfilled(words);
        let w = match w.first().map(String::as_str) {
            Some("and") => &w[1..],
            _ => w,
        };
        let lead = LEADS
            .iter()
            .filter(|l| starts_with(w, l))
            .map(|l| l.split(' ').count())
            .max();
        match lead {
            Some(n) => words = &w[n..],
            None => return w,
        }
    }
}

/// Verbs that, with "me" or "us" after them, ask someone else to send the speaker something
/// ("can you send me the deck"): dictation, not a request to the pilot.
const TO_ME_VERBS: [&str; 5] = ["send", "forward", "email", "text", "call"];

/// Whether the words after a lead ask the pilot for something: a command verb the rules know,
/// a goal verb, or a verb that takes an object with one after it.
fn is_request(words: &[String]) -> bool {
    let w = unfilled(words);
    let Some(first) = w.first() else {
        return false;
    };
    if TO_ME_VERBS.contains(&first.as_str())
        && w.get(1).is_some_and(|x| matches!(x.as_str(), "me" | "us"))
    {
        return false;
    }
    crate::spans::COMMAND_VERBS.contains(&first.as_str()) || asks_for_something(w)
}

/// Whether a request goes to the task loop instead of the fast path (rules, shortcuts, skills,
/// the picker). A goal is: a request to a teammate ("can you …", "yo …"), a question for an
/// answer ("what's the total …", "tell me …"), commands that depend on each other ("… and save
/// it as notes.txt"), many things at once ("all",
/// "every", "three"), words that ask for something no command verb names ("bump the font up",
/// "get rid of that draft"), or a long command no rule matches. Never a request that names a
/// secret field, and never a how-to question (teach mode shows those). Words dictated with no
/// command stay dictation ("see you at five"). Two commands the rules could not split ("save
/// the draft before you send it") are not a goal: the Plan role splits them into fast steps,
/// and any of those that would ask hands off to the loop.
pub fn wants_loop(text: &str, tasks: &[crate::plan::TaskSpec]) -> bool {
    use crate::plan::{self, Secret};
    if tasks.is_empty()
        || plan::names_secret(text)
        || tasks.iter().any(|t| t.secret != Secret::None)
        || crate::teach::is_how_to(text)
    {
        return false;
    }
    let all = said_words(text);
    let all = unfilled(&all);
    let rest = unled(all);
    let led = rest.len() < all.len();
    // Words the rules heard as dictation only: a lead or a "tell me" sends them to the loop
    // only when a request follows ("can you jot…"), not words dictated to someone ("can you
    // pick up milk", "let me know when you land").
    let dictated = tasks.iter().all(|t| {
        t.dictation
            .as_deref()
            .is_some_and(|d| d.trim() == t.text.trim())
    });
    let tell_me = if dictated {
        TELL_ME.iter().any(|p| starts_with(rest, p)) && !says_you(rest)
    } else {
        TELL_ME.iter().any(|p| holds(all, p))
    };
    if tell_me || is_question(rest) || (led && (!dictated || is_request(rest))) {
        return true;
    }
    // A change and a save, or a change asked in a clause the rules heard as dictation, in one
    // app: one goal. Two apps named go to agents side by side instead.
    let mut apps: Vec<String> = tasks
        .iter()
        .filter_map(|t| t.app_hint.as_deref().map(str::to_lowercase))
        .collect();
    apps.sort();
    apps.dedup();
    if apps.len() <= 1 && !plans_own(all) {
        let dictated_change = tasks.iter().any(|t| {
            t.dictation
                .as_deref()
                .is_some_and(|d| d.trim() == t.text.trim())
                && later_clause_asks(&t.text)
        });
        if dictated_change || ends_in_save(all) {
            return true;
        }
    }
    for t in tasks {
        let words = said_words(&t.text);
        let dictation_only = t
            .dictation
            .as_deref()
            .is_some_and(|d| d.trim() == t.text.trim());
        if dictation_only {
            if asks_for_something(&words) {
                return true;
            }
            continue;
        }
        if plan::shortcut_for(&t.text).is_some() && words.len() <= 3 {
            continue;
        }
        if asks_for_something(&words) || words.iter().any(|w| QUANTIFIERS.contains(&w.as_str())) {
            return true;
        }
        let content = words
            .iter()
            .filter(|w| !STOP_WORDS.contains(&w.as_str()))
            .count();
        if content >= LONG {
            return true;
        }
    }
    // A later task that works on what an earlier one made: one goal, not two steps.
    tasks.len() > 1
        && tasks[1..].iter().any(|t| {
            let w = said_words(&t.text);
            w.get(1).is_some_and(|x| PRONOUNS.contains(&x.as_str()))
        })
}
