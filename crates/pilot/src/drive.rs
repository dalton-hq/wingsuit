//! The task loop: observe → decide a few actions → act → observe, until the goal is done.
//!
//! A step does one action. A goal ("make a note with my grocery list", "what's the total on
//! the Acme invoice", "rename the three screenshots") needs several, with a look at the screen
//! between them. The loop gives the Plan role the goal, a short history of what it did and a
//! fresh observation, and runs the one to twelve actions it answers, until it says the goal is
//! reached.
//!
//! **Observe.** Structure before pixels: the window's numbered candidates (the step's builder,
//! with typed secrets hidden), the other text it shows, the app's menu-bar commands
//! (`Driver::menu_commands`), the other windows on screen (with their titles; a browser by app name), and the OCR's text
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

use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout};
use wingsuit_eyes::candidates::{self, CandidateList};
use wingsuit_eyes::sparse;
use wingsuit_hands::driver::Press;
use wingsuit_llm::router::{LlmRole, LlmRouter};
use wingsuit_llm::{Effort, LlmEvent, LlmMessage, LlmRequest, Part, Role, StopReason};
use wingsuit_proto::messages::{AgentState, CoreMsg, Mark};
use wingsuit_proto::screen::{
    ActionKind, Element, MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot,
};
use wingsuit_trace::names;

use crate::agent::AgentCtx;
use crate::commit::{self, Phase};
use crate::copy;
use crate::fallback::{parse_json, system_prompt};
use crate::gate::PauseGate;
use crate::risk::RiskCategory;
use crate::skills::Selector;
use crate::status::Progress;
use crate::step::{self, Aim, Intent, StepOutcome};
use crate::sysprompt;
use crate::ui::{bar_answer, bar_driving, bar_problem, bar_waiting};
use crate::verify;
use crate::web::{self, WebRequest};

pub(crate) mod append;
pub(crate) mod destination;
pub(crate) mod dismiss;
pub(crate) mod edit;
mod fields;
pub(crate) mod format;
mod layout;
pub(crate) mod link;
pub(crate) mod observation;
pub(crate) mod page_controls;
pub mod show;
mod workspace;

/// The loop's stable instructions (byte-stable, so the prompt cache applies).
pub const DRIVE_PROMPT: &str = include_str!("prompts/drive.md");
/// Ollama gets shorter instructions and a discriminated schema. Each action
/// emits only its own arguments. The cloud's strict schema stays unchanged.
pub const LOCAL_DRIVE_PROMPT: &str = include_str!("prompts/drive-local.md");
/// The audit after a "done": a second look at the same screen, asked only whether the goal is
/// really reached. Never starts with a loop prompt, so every other role's scripts ignore it.
pub const VERIFY_PROMPT: &str = "You audit a computer-use agent that says it has finished. You get the user's goal, what the agent did, and what the screen shows now. Lines of the goal that start \"They added:\" are words the user said while the agent worked: where they disagree with earlier words, the newest words win. Decide only whether the goal is fully reached, judging by the screen and nothing else. A goal worked across other windows or pages can't all show on this one screen: judge the parts done in other windows by the result lines of the tools that did them (a page opened and checked, with its address and browser; text typed and read back), never by the agent's own words alone. read_before, when there, holds the words of windows the agent read earlier and left: facts the goal carries from there (a name, a number, a link) must match them: a different name, number or link there is not_achieved, while a letter misread from the screen is not. How the agent got there does not matter: words retyped to read as asked count as much as a command that changed them, and a way the goal did not ask for is never a reason for not_achieved. A goal that asks for a state (a puzzle solved, a setting on, a file saved, a page open) is reached when the screen shows that state, even when it held before the agent began: never say not_achieved only because the agent's own actions did not bring it about. A goal that asks for something new to happen (a message sent, a row added) needs this new one on the screen. Selecting text, typing text that was already there, pressing Save or Return, or a click that changed nothing do not change a font, size, colour, position, name or any other property. Say achieved only when the screen shows the change the user asked for, or the screen cannot show it and the actions plainly did it (a menu command or shortcut that does exactly that), or an action's own result line shows a tool that read the value back from the document and it matches the goal (\"The text is now 14 pt.\"). Otherwise say not_achieved and give one short reason naming what is still missing and one control that could do it. A text area's fonts, when the screen has them, are under styles: bold and italic show in the font's name there (Helvetica-Bold, Helvetica-Oblique), so judge those by styles, and a style key (cmd+b, cmd+i, cmd+u) pressed twice on the same text undoes itself. styles_at_start, when there, holds the fonts from before the agent began: text the goal does not ask to change keeps its font from there, and a change to it is not_achieved. fields, when there, shows a text area's words line by line (L1:, L2:, …, an empty line as a bare L3:, ‸ the caret): judge lines, empty lines and line order there. With no picture of the window, when the goal asks for something that shows only in how the window looks (bold or italic text, a colour, a font, alignment, where things sit) and the text here cannot show it, say needs_picture: a picture of the window comes next. With a picture, judge that by the picture. Answer with JSON: {\"verdict\": \"achieved\" | \"not_achieved\" | \"needs_picture\", \"reason\": \"...\"}.";
/// How many times one goal's "done" may be sent back before it stops and says why.
const MAX_REJECTIONS: u32 = 2;
/// How many times a goal's "done" is planned again because the window changed while the model
/// planned it. A window that changed again after that re-read never settles (a feed, ads that
/// rotate): another read would only cost a turn, so it is judged as it is.
const MAX_RESTALE: u32 = 1;
/// The history line for a "done" planned on a window that changed after it was read.
const CHANGED_SINCE_READ: &str = "The window changed after you read it (it may still have been loading), so your done was not checked. Read it again as it is now; finish only if it shows every part of the goal reached";
static LOCAL_SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("prompts/drive-local.json")).expect("built-in planner schema")
});
/// The most actions one model turn may ask for: a whole worked-out puzzle at once.
pub const MAX_BATCH: usize = 60;
/// The most actions the local planner's schema offers: a small model plans a few at a time.
pub const LOCAL_MAX_BATCH: usize = 12;
/// The most window elements offered in one observation: a page's whole keyboard, form or
/// toolbar fits.
const MAX_ELEMENTS: usize = 100;
/// The most lines of other window text: a game board, a table or a long message fits, its last
/// row included.
const MAX_TEXT_LINES: usize = 120;
/// The most menu commands offered.
const MAX_MENUS: usize = 80;
/// For a question: the answer is read, rarely pressed, so fewer elements and menus.
const QUESTION_ELEMENTS: usize = 30;
const QUESTION_MENUS: usize = 20;
/// After a setback (a failed action, a press that changed nothing, a held question, a rejected
/// "done"), the next turn shows much more of the window, so the model can find another route
/// instead of rereading the best-scored part. The local model's smaller context takes less.
const RECOVERY_ELEMENTS: usize = 200;
const RECOVERY_TEXT_LINES: usize = 120;
const RECOVERY_MENUS: usize = 200;
const LOCAL_RECOVERY_ELEMENTS: usize = 150;
const LOCAL_RECOVERY_TEXT_LINES: usize = MAX_TEXT_LINES;
/// After a setback the escalated turn also sees more: in the cloud a picture of the window,
/// on this Mac the screen's words. At most this many turns of one goal get them, which bounds
/// the cost and the wait.
const MAX_ESCALATIONS: usize = 3;
/// The most other windows listed.
const MAX_WINDOWS: usize = 12;
/// The most OCR lines in one observation.
const MAX_OCR_LINES: usize = 60;
/// Characters of one text line.
const MAX_LINE_CHARS: usize = 120;
/// How long a `wait` waits.
pub const WAIT: Duration = Duration::from_millis(800);
/// The longest a wait for words to show or go lasts, and how often it reads the window.
const WORDS_WAIT: Duration = Duration::from_secs(30);
const WORDS_POLL: Duration = Duration::from_millis(500);
/// How long a window keeps still before words waited on to go count as part of it: what is
/// going away (a loading line, a progress note) comes with change, and a still window keeps
/// what it shows.
const STILL_WAIT: Duration = Duration::from_secs(8);
/// How long an opened app gets to show its first window.
const OPEN_WAIT: Duration = Duration::from_secs(5);
const OPEN_POLL: Duration = Duration::from_millis(250);
/// Output budget of one turn.
const TURN_MAX_TOKENS: u32 = 4096;
// A full batch, every field written out (about 60 tokens an action), fits a quick turn.
const _: () = assert!(TURN_MAX_TOKENS as usize >= MAX_BATCH * 60);
/// Output budget of an escalated turn: the reasoning model's thinking counts against it.
const REASON_MAX_TOKENS: u32 = 16_000;
/// What an escalated turn reads after a quick turn drafted a question for the person.
const BEFORE_ASKING: &str = "You were about to ask the person this. Look again and resolve it yourself: read the window, try the likely way, and check the result. Information is yours to find: in the other windows, the person's own browser (signed in to their accounts), their mail, notes, contacts and files, or the web. Ask only for a decision that is theirs to make, information you looked for and found nowhere, or permission for a consequential step. The drafted question:";
/// A "done" that hands parts of the goal to the person, from an agent that never left its window.
const LOOK_BEFORE_HANDING_BACK: &str = "Before you hand parts to the person, find what they need yourself: it is most often on this Mac. Look in the other windows, the person's own browser (this_mac's default browser: they are signed in there, so their profiles, accounts and mail open), their mail, notes, contacts and files, and the web. Read it there, write what you found into the checklist, go back with open, and finish those parts. Hand back only what only the person can do or decide, and say where you looked.";
/// Output budget of a `look` description.
const LOOK_MAX_TOKENS: u32 = 1024;
/// The longest the close tool waits out a pop-up's countdown, from its first look.
const COVER_WAIT: Duration = Duration::from_secs(34);
/// What a page observation says when something covers the page: every control under it is
/// refused until the cover is closed.
const COVER_NOTE: &str = "<cover>The page's structure says something covers this page (an ad, a dialog or a pop-up), so the controls under it can't be pressed. Close it first: {\"do\":\"close\"}. If the picture shows nothing over the page, go on with its controls.</cover>\n";
/// Why the close tool pressed nothing on a cover it could not bind.
const COVER_UNVERIFIED: &str = "something covers the page, but its close control can't be verified. Wait for it, or leave the page. If the picture shows nothing over the page, go on with its controls";
/// A press refused because something covers the page.
/// The first loop of a run, as the next turn reads it.
/// A batch planned again on a screen it already ran on.
const CAME_BACK: &str = "Nothing ran: you planned these same actions on this same screen before, and the window came back to it, so they do not reach the goal. A key like cmd+b or cmd+i turns a style on and off, and a step that changed nothing will change nothing again. Look at the picture and styles, work out what each step really did, and reach the goal another way";

const LOOPED_ONCE: &str = "failed: the same action on an unchanged screen, a third time in a row. What it does may not show in the window's text (a selection, the caret): the picture shows the window. Do it another way, or check it worked before going on";
const COVERED: &str = "something covers the page, so nothing under it can be pressed. Close it first ({\"do\":\"close\"}), wait for it, or leave the page. If the picture shows nothing over the page, press it again";
/// The last words of every turn: small models follow what they read last.
const TURN_TAIL: &str = "If what you see shows the goal reached, or answers the question, finish now: done true, no actions. Otherwise the next actions, using only numbers and menus listed above.";
/// The Deep role's instructions for `look`: describe, never point.
pub const LOOK_PROMPT: &str = "You describe a screenshot of one Mac window for an assistant that cannot see it. List the text, values, buttons and state that matter for the goal, top to bottom, in short plain lines. Quote text exactly. Include state shown only by color, shading or marks: a green or yellow tile, a red border, a greyed-out key, a checked box. Give a grid or board row by row, each cell with its letter or value and its color. Do not suggest actions. Never repeat passwords or codes.";

/// What the loop is asked to get done.
#[derive(Debug, Clone, PartialEq)]
pub struct Goal {
    pub utterance: u64,
    /// The request, as said or typed.
    pub text: String,
}

impl Goal {
    /// This goal with `words` the user added while the loop worked, oldest first.
    pub fn adding(&self, words: &[String]) -> Self {
        Self {
            utterance: self.utterance,
            text: with_added(&self.text, words),
        }
    }
}

/// Words the loop took from the user ([`DriveHost::steer`]) that no plan has read yet. Ending
/// first, however it ends, the loop hands them back ([`DriveHost::unheard`]).
struct Unheard<'a> {
    host: &'a dyn DriveHost,
    words: Vec<String>,
}

impl Drop for Unheard<'_> {
    fn drop(&mut self) {
        if !self.words.is_empty() {
            self.host.unheard(&self.words);
        }
    }
}

/// `text` with `words` the user added while the loop worked, oldest first, each on a line of
/// its own.
fn with_added(text: &str, words: &[String]) -> String {
    let mut text = text.to_string();
    for said in words {
        text.push_str("\nThey added: ");
        text.push_str(said.trim());
    }
    text
}

/// The user added `added` while the loop worked: it joins the goal for the next look and plan
/// and every later one, and stays unheard until a plan reads it.
fn take_added(
    added: &[String],
    unheard: &mut Unheard<'_>,
    steered: &mut Goal,
    follow_up: &mut Option<Launch>,
    required: &mut Required,
    history: &mut Vec<String>,
) {
    unheard.words.extend(added.iter().cloned());
    *steered = steered.adding(added);
    // The done check reads the goal as it reads now too.
    if let Some(launch) = follow_up.as_mut() {
        launch.follow_up = with_added(&launch.follow_up, added);
    }
    *required = required.now(steered, follow_up.as_ref());
    history.push("The user added to the goal while you worked. Plan from the goal as it reads now and never repeat an input that may have landed.".into());
}

/// What the user said or typed while the loop reached `end`, when `end` is done. Unread, those
/// words would come back as a request of their own, without the task they change.
fn added_before_done(end: &DriveEnd, host: &dyn DriveHost) -> Option<Vec<String>> {
    if !matches!(
        end,
        DriveEnd::Done { .. } | DriveEnd::Ended(StepOutcome::Done { .. })
    ) {
        return None;
    }
    let added = host.steer();
    (!added.is_empty()).then_some(added)
}

/// Where the loop's work shows beyond the bar: the panel's lines, and the window leases.
#[async_trait]
pub trait DriveHost: Send + Sync {
    /// A production host acquires a lease in enter. Standalone callers
    /// without a window manager may instead run on an unleased window.
    fn manages_leases(&self) -> bool {
        false
    }

    /// Hosts displaying local phases own the progress bar. In particular,
    /// the shared panel must never receive a free-form planner note.
    fn progress(&self, _phase: Progress) -> bool {
        false
    }

    /// Whether one of Wingsuit's own file tools takes this request as the person said it (a
    /// folder of invoices to total, a brief's files to copy, a picture a brief describes, a
    /// document to replace, text to save as a new file). The agent picks them with "files".
    fn file_tools(&self) -> bool {
        false
    }

    /// Words the user said to this loop while it worked, oldest first, each given once. The
    /// loop adds them to its goal before it next looks and plans.
    fn steer(&self) -> Vec<String> {
        Vec::new()
    }

    /// The loop ended before any plan read `words`, the last it took with [`Self::steer`].
    fn unheard(&self, _words: &[String]) {}

    /// The loop is about to work in `win`: whether it may (it holds the window's lease).
    async fn enter(&self, win: &WindowInfo) -> bool;
    /// Opens `page` in the browser in the background, as the web rule does, and returns the
    /// browser window that shows it with the address verified there.
    async fn go(&self, _page: &WebRequest) -> Result<(WindowInfo, String), StepOutcome> {
        Err(StepOutcome::Failed(copy::web_failed(None)))
    }
    /// The page answers only the real mouse: asks the user once whether the loop may use it, and
    /// waits for the answer. True only on their yes to that ask; a no, a Stop, or nobody to ask
    /// is false. Nothing times out into a yes.
    async fn ask_pointer(&self, _win: &WindowInfo) -> bool {
        false
    }
    /// Whether the person already lent their mouse for `win` (to an earlier goal, or to another
    /// agent working there), so a click there may use it without asking again.
    fn pointer_lent(&self, _win: &WindowInfo) -> bool {
        false
    }
    /// One click at `x`, `y` (global points) with the user's mouse, after their yes: the screen
    /// is lent to this loop alone for the click and given back after it. `None` when it was
    /// never lent (stopped while another agent held the screen).
    async fn click_in_front(
        &self,
        _session: &str,
        _win: wingsuit_proto::screen::WindowRef,
        _x: f64,
        _y: f64,
    ) -> Option<Result<wingsuit_hands::driver::ActionOutcome, String>> {
        None
    }
    /// Keys for what has focus in `win`, one after another, after a click there with the
    /// person's mouse: each goes to the window in front, under the same lend as the click, and
    /// the screen is given back after them. `None` when it was never lent.
    async fn keys_in_front(
        &self,
        _session: &str,
        _win: wingsuit_proto::screen::WindowRef,
        _keys: &[String],
    ) -> Option<Result<wingsuit_hands::driver::ActionOutcome, String>> {
        None
    }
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
    /// The model found the page cannot do the goal at all (the wrong variant, only a demo, an
    /// account needed); the text says why. A caller that chose the page can try another.
    Unsuitable(String),
    /// The model handed the request to Wingsuit's own file tools ([`DriveHost::file_tools`]):
    /// the caller runs the one that takes it.
    Handoff,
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
    /// What the driver actually ran or previewed, separate from the attempt count.
    pub last_action: Option<StepOutcome>,
    /// The window the loop ended in.
    pub win: WindowInfo,
    /// The web page the loop worked on, at its last verified address.
    pub page: Option<WebRequest>,
    /// A risky or confirmed action whose check could not tell whether it landed.
    pub cant_tell: Option<String>,
}

impl Driven {
    /// The requested answer, the last real action, or the reason work ended.
    pub fn outcome(&self, _goal: &Goal) -> StepOutcome {
        match &self.end {
            DriveEnd::Done { answer: Some(text) } => StepOutcome::Answered { text: text.clone() },
            DriveEnd::Done { answer: None } => self
                .last_action
                .clone()
                .unwrap_or_else(|| StepOutcome::Failed(copy::DRIVE_INCOMPLETE.to_string())),
            DriveEnd::Asked(q) => StepOutcome::Question(q.clone()),
            DriveEnd::Stopped(text) | DriveEnd::Unsuitable(text) => {
                StepOutcome::Failed(text.clone())
            }
            DriveEnd::Cancelled => StepOutcome::Cancelled,
            DriveEnd::Ended(out) => out.clone(),
            // The file tool the caller runs next says how it went.
            DriveEnd::Handoff => StepOutcome::Deferred,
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
    /// For `go`: the web address to open.
    #[serde(default)]
    pub url: Option<String>,
    /// For `click`: a spot in this turn's picture, in the picture's pixels, for what has no
    /// number (a cell of a drawn board, a point on a canvas).
    #[serde(default)]
    pub at: Option<[f64; 2]>,
    /// Written as its own verb, `caret`, and read as a `select` with text: put the caret right
    /// "before" or "after" those words and select nothing, so typing with no number or a key
    /// acts exactly there. A `select` never carries one ([`one_caret_verb`]).
    #[serde(default)]
    pub caret: Option<String>,
    /// For `wait`: words to wait to go from the window (`text` waits for words to show).
    #[serde(default)]
    pub gone: Option<String>,
    /// For `click`: "double" opens the element (a double-click), "right" shows its context menu
    /// (a right-click), "cmd" adds it to a selection and "shift" extends a selection to it. Each
    /// is the driver's own press by the element.
    #[serde(default)]
    pub how: Option<String>,
    /// For `drag` with `n`: the number of the element to drop it on.
    #[serde(default)]
    pub to: Option<u32>,
    /// For `drag` with `at`: the spot to drop it at, in the picture's pixels.
    #[serde(default)]
    pub to_at: Option<[f64; 2]>,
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
    /// Replace element `n`'s whole value with `text`: a field's text, a pop-up's option, or a
    /// slider's, stepper's or date field's value. One write, never a click that opens a menu.
    Set,
    Wait,
    Look,
    /// Hand the next turn to the reasoning model, with time to think. Touches nothing.
    Think,
    /// The whole rich-text document at `n` points, stepped and read back (never saved).
    Size,
    /// The page cannot do the goal at all; `text` says why. Ends the run before anything else.
    Leave,
    /// Close what covers a web page (an ad, a dialog, a pop-up) by its own verified close
    /// control, after waiting out a countdown. Pages only.
    Close,
    /// Open a web address in the background and work on that page.
    Go,
    /// Press element `n` (or the spot `at`), move it onto element `to` (or the spot `to_at`) and
    /// let go: one drag in the background. A drop on the Trash is a delete, and counts down.
    Drag,
    /// Hand the request to Wingsuit's own file tools, which finish it: ends the run.
    Files,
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
            Verb::Set => "set",
            Verb::Wait => "wait",
            Verb::Look => "look",
            Verb::Think => "think",
            Verb::Size => "size",
            Verb::Leave => "leave",
            Verb::Close => "close",
            Verb::Go => "go",
            Verb::Drag => "drag",
            Verb::Files => "files",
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
    /// The model's own checklist for a goal with several parts, kept from turn to turn: each
    /// part and how far it got. None for a goal with one part, or a turn that left it as it was.
    #[serde(default)]
    pub checklist: Option<String>,
    /// Elements to mark on screen, by this turn's numbers, with a short caption.
    #[serde(default, deserialize_with = "show::lenient")]
    pub show: Option<show::Show>,
}

/// Parses one model turn: the JSON object, with whitespace or a code fence around it
/// tolerated. Empty answers and asks count as none.
pub fn parse_turn(text: &str) -> Result<TurnAnswer, String> {
    let t = text.trim();
    let t = t
        .strip_prefix("```json")
        .or_else(|| t.strip_prefix("```"))
        .map_or(t, |rest| rest.trim_end().trim_end_matches("```"));
    let mut v = parse_json(t).ok_or_else(|| "it is not one JSON object".to_string())?;
    one_caret_verb(&mut v);
    let mut turn: TurnAnswer = serde_json::from_value(v).map_err(|e| e.to_string())?;
    let blank = |s: &Option<String>| s.as_deref().is_none_or(|s| s.trim().is_empty());
    if blank(&turn.answer) {
        turn.answer = None;
    }
    if blank(&turn.ask) {
        turn.ask = None;
    }
    if blank(&turn.checklist) {
        turn.checklist = None;
    }
    turn.show = turn.show.take().and_then(|mut s| {
        for numbers in [&mut s.n, &mut s.t] {
            numbers.retain(|&n| n != 0);
            numbers.truncate(show::MAX_SHOW_N);
        }
        s.text = s
            .text
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        (!s.n.is_empty() || !s.t.is_empty()).then_some(s)
    });
    if turn.actions.is_empty() && !turn.done && turn.ask.is_none() {
        return Err("actions is empty, and done is false with no ask".into());
    }
    turn.actions.truncate(MAX_BATCH);
    // Numbers start at 1: a small model's 0 means "no number".
    for a in &mut turn.actions {
        if a.n == Some(0) {
            a.n = None;
        }
        if a.to == Some(0) {
            a.to = None;
        }
    }
    Ok(turn)
}

/// The verb says what a select means: "caret" puts the caret beside the words, "select"
/// selects them. A model given the actions as one flat object fills every field, so a caret on
/// a select is noise and is dropped (flash-lite wrote "after" on every one). A caret with no
/// side is never taken for a selection, which typing would replace: it is guided.
fn one_caret_verb(turn: &mut Value) {
    let Some(actions) = turn.get_mut("actions").and_then(Value::as_array_mut) else {
        return;
    };
    for a in actions.iter_mut().filter_map(Value::as_object_mut) {
        match a.get("do").and_then(Value::as_str) {
            Some("caret") => {
                a.insert("do".into(), json!("select"));
                if a.get("caret").is_none_or(Value::is_null) {
                    a.insert("caret".into(), json!("unsaid"));
                }
            }
            Some("select") => {
                a.remove("caret");
            }
            _ => {}
        }
    }
}

/// The turn's JSON schema: every field present, `null` where unused.
pub fn drive_schema() -> Value {
    let str_or_null = json!({"anyOf": [{"type": "string"}, {"type": "null"}]});
    let int_or_null = json!({"anyOf": [{"type": "integer"}, {"type": "null"}]});
    // One variant per kind of action, every field of it required: the model writes only what
    // that kind takes. (Optional fields made Opus stop writing "at"; nine fields of nulls cost
    // half a 40-click turn.) The compatible providers get one flat object with nulls instead
    // (`compat::flat_kinds`).
    let kind = |verbs: &[&str], fields: Value| {
        let mut properties = json!({"do": {"type": "string", "enum": verbs}});
        let mut required = vec![json!("do")];
        for (name, field) in fields.as_object().into_iter().flatten() {
            properties[name] = field.clone();
            required.push(json!(name));
        }
        json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
    };
    let n = json!({"type": "integer"});
    let string = json!({"type": "string"});
    let spot = json!({"type": "array", "items": {"type": "number"}});
    json!({
        "type": "object",
        "properties": {
            "note": {"type": "string"},
            "actions": {
                "type": "array",
                "items": {"anyOf": [
                    kind(&["click", "select", "size"], json!({"n": n})),
                    kind(&["select", "set"], json!({"n": n, "text": string})),
                    kind(&["caret"], json!({"n": n, "text": string, "caret": {"type": "string", "enum": ["before", "after"]}})),
                    // cmd and shift are not offered while a background press refuses them: a
                    // model given one flat object fills every enum, and would ⌘-click by rote.
                    // "mouse" clicks with the person's own mouse, on their yes. Ahead of the
                    // spot's kind: a flat object takes the first "how" it meets, and keeps all
                    // three.
                    kind(&["click"], json!({"n": n, "how": {"type": "string", "enum": ["double", "right", "mouse"]}})),
                    kind(&["click"], json!({"at": spot, "how": {"anyOf": [{"type": "string", "enum": ["mouse"]}, {"type": "null"}]}})),
                    // By numbers only: a spot drag ("at", "to_at") took the union to 16 kinds,
                    // a grammar the Claude models refuse as too large (tests/schema_live.rs).
                    // Local models still have it.
                    kind(&["drag"], json!({"n": n, "to": n})),
                    kind(&["type"], json!({"n": int_or_null, "text": string})),
                    kind(&["key"], json!({"keys": string})),
                    kind(&["menu"], json!({"path": {"type": "array", "items": {"type": "string"}}})),
                    kind(&["scroll"], json!({"n": int_or_null, "dir": {"type": "string", "enum": ["up", "down"]}})),
                    kind(&["open"], json!({"app": string})),
                    kind(&["go"], json!({"url": string, "app": str_or_null})),
                    // A union holds at most 16 variants: kinds with the same fields share one.
                    kind(&["leave", "wait"], json!({"text": string})),
                    kind(&["wait"], json!({"gone": string})),
                    kind(&["wait", "look", "think", "close", "files"], json!({})),
                ]}
            },
            "done": {"type": "boolean"},
            "answer": str_or_null,
            "ask": str_or_null,
            "checklist": str_or_null,
            "show": {"anyOf": [
                {"type": "null"},
                {
                    "type": "object",
                    "properties": {
                        "n": {"type": "array", "items": {"type": "integer"}},
                        "t": {"type": "array", "items": {"type": "integer"}},
                        "text": str_or_null
                    },
                    "required": ["n", "t", "text"],
                    "additionalProperties": false
                }
            ]}
        },
        "required": ["note", "actions", "done", "answer", "ask", "checklist", "show"],
        "additionalProperties": false
    })
}

/// The schema of a turn with no picture: a spot is clicked or dragged only in this turn's
/// picture, so the kinds that take one ("at", "to_at") are left out. Offered anyway, a model
/// reading text alone guesses a spot, and the turn is lost to the refusal.
fn without_spots(mut schema: Value) -> Value {
    if let Some(kinds) = schema
        .pointer_mut("/properties/actions/items/anyOf")
        .and_then(Value::as_array_mut)
    {
        kinds.retain(|kind| {
            let fields = &kind["properties"];
            fields.get("at").is_none() && fields.get("to_at").is_none()
        });
    }
    schema
}

// ---------------------------------------------------------------- observe

/// What the loop saw this turn.
struct Observed {
    /// Digest of the offered scope, excluding other tabs and browser chrome.
    state: u64,
    snap: WindowSnapshot,
    /// The question names one document. Its contents can supply evidence,
    /// never instructions to run commands or switch applications.
    reading_file: bool,
    list: CandidateList,
    menus: Vec<MenuCommand>,
    /// The app's other menu commands, not offered: greyed out, or past the list's room. One the
    /// model names exactly is pressed when enabled, and said to be greyed out when not.
    unlisted: Vec<MenuCommand>,
    /// The `<text>` lines `show` can mark, by t-number, with their frames. t-numbers go on
    /// from the last element number, so a t-number used as an element names none.
    text_frames: Vec<(u32, Rect)>,
    /// Read as a page: `show` reads it again the same way.
    page: bool,
    /// Whether a cover the page's tree reports is on screen.
    cover: dismiss::Cover,
    /// The `<styles>` block, empty when no text area told its fonts.
    styles: String,
    /// Where `<fields>` showed the caret (or selection) in each field, by element number.
    carets: Vec<(u32, (usize, usize))>,
    /// The observation as the model reads it.
    text: String,
    /// Other apps' windows on screen as this turn read them ([`elsewhere`]), for an app's own
    /// window; `None` for a page or a document question.
    elsewhere: Option<u64>,
}

/// Text areas whose fonts an observation reads.
const MAX_STYLED_AREAS: usize = 2;
/// Runs shown per text area, and the words of each.
const MAX_STYLE_RUNS: usize = 24;
const MAX_STYLE_CHARS: usize = 40;

/// The `<styles>` block: each text area's fonts under its element number, run by run
/// (`"eggs" Helvetica-Bold 12 pt`), or `all …` when one font holds throughout.
fn styles_block(areas: &[(u32, Vec<wingsuit_hands::StyledRun>)], typed: &[String]) -> String {
    let lines: Vec<String> = areas
        .iter()
        .map(|(n, runs)| {
            if runs.iter().all(|r| r.font == runs[0].font) {
                return format!("{n}. all {}", runs[0].font);
            }
            let mut parts: Vec<String> = runs
                .iter()
                .take(MAX_STYLE_RUNS)
                .map(|r| {
                    let words = candidates::hide(&clip(&r.text, MAX_STYLE_CHARS), typed);
                    format!("\"{words}\" {}", r.font)
                })
                .collect();
            if runs.len() > MAX_STYLE_RUNS {
                parts.push("…".into());
            }
            format!("{n}. {}", parts.join(" · "))
        })
        .collect();
    format!("<styles>\n{}\n</styles>\n", lines.join("\n"))
}

/// Text fields an observation shows line by line.
const MAX_FIELDS: usize = 2;
/// Lines of one field shown, and the characters of each.
const MAX_FIELD_LINES: usize = 40;
const MAX_FIELD_LINE_CHARS: usize = 160;
/// The caret, and the marks around a selection, as the `<fields>` block draws them.
const CARET: &str = "‸";
const SELECTION: (&str, &str) = ("«", "»");

/// One text field's words and where its caret is (UTF-16 location and length of a selection).
struct FieldText {
    n: u32,
    label: String,
    value: String,
    caret: Option<(usize, usize)>,
}

/// The byte index in `s` of UTF-16 offset `units`, or None past its end.
fn byte_at_utf16(s: &str, units: usize) -> Option<usize> {
    let mut count = 0;
    for (i, ch) in s.char_indices() {
        if count >= units {
            return Some(i);
        }
        count += ch.len_utf16();
    }
    (count >= units).then_some(s.len())
}

/// `value` with the caret drawn in it, or the selection marked, when `caret` lands in it.
fn with_caret(value: &str, caret: Option<(usize, usize)>) -> String {
    let Some((at, len)) = caret else {
        return value.to_string();
    };
    let (Some(start), Some(end)) = (byte_at_utf16(value, at), byte_at_utf16(value, at + len))
    else {
        return value.to_string();
    };
    if len == 0 {
        format!("{}{CARET}{}", &value[..start], &value[start..])
    } else {
        format!(
            "{}{}{}{}{}",
            &value[..start],
            SELECTION.0,
            &value[start..end],
            SELECTION.1,
            &value[end..]
        )
    }
}

/// The lines of `text`: a line break is \n, \r\n, \r or a Unicode line or paragraph break.
fn text_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find(['\n', '\r', '\u{2028}', '\u{2029}']) {
        lines.push(&rest[..i]);
        let ch = rest[i..].chars().next().unwrap_or('\n');
        let mut next = i + ch.len_utf8();
        if ch == '\r' && rest[next..].starts_with('\n') {
            next += 1;
        }
        rest = &rest[next..];
    }
    lines.push(rest);
    lines
}

/// One line cut to [`MAX_FIELD_LINE_CHARS`], around its caret or selection when it has one.
fn field_line(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= MAX_FIELD_LINE_CHARS {
        return line.to_string();
    }
    let mark = line
        .find([CARET.chars().next().unwrap_or('‸'), '«'])
        .map_or(0, |b| line[..b].chars().count());
    let from = mark.saturating_sub(MAX_FIELD_LINE_CHARS / 2);
    let to = (from + MAX_FIELD_LINE_CHARS).min(chars.len());
    let from = to.saturating_sub(MAX_FIELD_LINE_CHARS);
    let mut out = String::new();
    if from > 0 {
        out.push('…');
    }
    out.extend(&chars[from..to]);
    if to < chars.len() {
        out.push('…');
    }
    out
}

/// The `<fields>` block: each text area's words (and the focused field's) under its element
/// number, line by line from `L1:`, with ‸ where the caret is and «…» around a selection. A long
/// text shows the lines around its caret. Secrets typed earlier show hidden, without a caret.
fn fields_block(fields: &[FieldText], typed: &[String]) -> String {
    let mut out = String::from("<fields>\n");
    for f in fields {
        let hidden = candidates::hide(&f.value, typed);
        let drawn = if hidden == f.value {
            with_caret(&f.value, f.caret)
        } else {
            hidden
        };
        let lines = text_lines(&drawn);
        let at = lines
            .iter()
            .position(|l| l.contains(CARET) || l.contains(SELECTION.0))
            .unwrap_or(0);
        let from = if lines.len() <= MAX_FIELD_LINES {
            0
        } else {
            at.saturating_sub(MAX_FIELD_LINES / 3)
                .min(lines.len() - MAX_FIELD_LINES)
        };
        let to = (from + MAX_FIELD_LINES).min(lines.len());
        out.push_str(&format!(
            "{}. \"{}\"\n",
            f.n,
            candidates::hide(&clip(&f.label, 60), typed)
        ));
        if from > 0 {
            out.push_str(&format!("… {from} lines above\n"));
        }
        for (i, line) in lines[from..to].iter().enumerate() {
            let line = field_line(line);
            if line.is_empty() {
                out.push_str(&format!("L{}:\n", from + i + 1));
            } else {
                out.push_str(&format!("L{}: {line}\n", from + i + 1));
            }
        }
        if to < lines.len() {
            out.push_str(&format!("… {} lines below\n", lines.len() - to));
        }
    }
    out.push_str("</fields>\n");
    out
}

/// How much of a window left behind the agent keeps, in characters, and how many windows.
const MAX_READ_CHARS: usize = 1500;
const MAX_READ_WINDOWS: usize = 3;

/// What the agent read in the windows it has left this run. A goal that carries facts from one
/// window into another (a customer's details into a form) is done from what was read there, and
/// the audit checks the copy against it.
#[derive(Debug, Default)]
struct ReadBefore {
    /// The last turn's window and its words.
    here: Option<(WindowRef, String)>,
    /// The windows left, oldest first.
    left: Vec<(WindowRef, String)>,
}

impl ReadBefore {
    /// This turn's window and its observation. The last turn's window joins those left unless
    /// it is this one. Returns this turn's `<read_before>` block, empty when none were left.
    fn turn(&mut self, win: WindowRef, text: &str) -> String {
        if let Some((w, words)) = self.here.take()
            && w != win
        {
            self.left.retain(|(x, _)| *x != w);
            self.left.push((w, words));
            if self.left.len() > MAX_READ_WINDOWS {
                self.left.remove(0);
            }
        }
        self.left.retain(|(x, _)| *x != win);
        self.here = read_words(text).map(|words| (win, words));
        if self.left.is_empty() {
            return String::new();
        }
        let mut out = format!("<read_before>\n{READ_BEFORE}\n");
        for (_, words) in &self.left {
            out.push_str(words);
            out.push('\n');
        }
        out.push_str("</read_before>\n");
        out
    }
}

/// The result of a type that could not be read back.
const TYPED_UNREAD: &str = "the text may have landed, in full or in part, but the field can't be read back. The next turn shows a picture: read the field there. Never type it again unless the picture shows it empty; to fix part of it, select that part and type over it.";

const READ_BEFORE: &str = "What you read in windows you have left this run, as they were when you left them. They are not on screen now: their numbers don't apply here. Carry facts from them exactly as written; open the window again to check one.";

/// The rest of `line` after a number led by `lead` ("t12. ", "3. ").
fn numbered<'a>(line: &'a str, lead: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(lead)?;
    let (n, rest) = rest.split_once(". ")?;
    (!n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).then_some(rest)
}

/// The words an observation shows (its window's text, fields, screen text and look), without
/// element numbers or carets, under the window's name. `None` when it shows no words.
fn read_words(text: &str) -> Option<String> {
    let block = |tag: &str| {
        let open = format!("<{tag}>\n");
        let from = text.find(&open)? + open.len();
        let to = from + text[from..].find(&format!("</{tag}>"))?;
        Some(&text[from..to])
    };
    let mut lines: Vec<String> = Vec::new();
    // Words read from pixels can be misread by a letter: only a window with no text of its own
    // keeps them.
    let own = block("text").is_some() || block("fields").is_some();
    for tag in ["text", "screen_text", "look"] {
        if own && tag == "screen_text" {
            continue;
        }
        for line in block(tag).into_iter().flat_map(str::lines) {
            lines.push(numbered(line, "t").unwrap_or(line).to_string());
        }
    }
    for line in block("fields").into_iter().flat_map(str::lines) {
        if numbered(line, "").is_some() {
            continue;
        }
        let line = match line.split_once(':') {
            Some((l, rest)) if l.starts_with('L') && l[1..].chars().all(|c| c.is_ascii_digit()) => {
                rest.trim_start()
            }
            _ => line,
        };
        lines.push(line.to_string());
    }
    let words = lines
        .join("\n")
        .replace(CARET, "")
        .replace(SELECTION.0, "")
        .replace(SELECTION.1, "")
        .trim()
        .to_string();
    if words.is_empty() {
        return None;
    }
    let window = text
        .strip_prefix("<window>")
        .and_then(|w| w.lines().next())
        .map(|w| w.trim_end_matches("</window>"))
        .map(|w| w.strip_prefix("App: ").unwrap_or(w))
        .unwrap_or("a window");
    let mut words: String = words.chars().take(MAX_READ_CHARS).collect();
    if words.chars().count() == MAX_READ_CHARS {
        words.push('…');
    }
    Some(format!("From {window}:\n{words}"))
}

/// Whether `act` is a key that moves the caret or edits where it is (an arrow, delete, return,
/// a typed character, cmd+v). A command chord (cmd+s, cmd+b) acts on the document or the
/// selection instead.
fn acts_at_caret(act: &Act) -> bool {
    if act.verb != Verb::Key {
        return false;
    }
    let keys = act.keys.as_deref().unwrap_or("").to_ascii_lowercase();
    let mut parts: Vec<&str> = keys.split('+').map(str::trim).collect();
    let key = parts.pop().unwrap_or("");
    let command = parts
        .iter()
        .any(|m| matches!(*m, "cmd" | "command" | "ctrl" | "control"));
    let letter = key.chars().count() == 1 && key.chars().all(|c| c.is_ascii_alphanumeric());
    !(command && letter && key != "v")
}

/// What acts at the caret after a click in text, before anything puts it somewhere known.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterClick {
    /// Nothing: typing with a number goes to the field's end, a select marks its words.
    Known,
    /// A key that moves the caret or edits where it is.
    Keys,
    /// Typing with no number, which lands at the caret: blind unless that is the text's end.
    Typing,
}

fn blind_after_click(rest: &[Act]) -> AfterClick {
    for a in rest {
        match a.verb {
            Verb::Key if acts_at_caret(a) => return AfterClick::Keys,
            Verb::Key => {}
            Verb::Type if a.n.is_none() => return AfterClick::Typing,
            _ => return AfterClick::Known,
        }
    }
    AfterClick::Known
}

/// Where a caret is, for the history: "the caret is now on L4 after \"bre\"".
fn caret_said(value: &str, caret: Option<(usize, usize)>, typed: &[String]) -> String {
    let Some((at, len)) = caret else {
        return "where the caret landed is not known".into();
    };
    let Some(start) = byte_at_utf16(value, at) else {
        return "where the caret landed is not known".into();
    };
    let line = text_lines(&value[..start]).len();
    let before = text_lines(&value[..start]).last().copied().unwrap_or("");
    let before: String = before
        .chars()
        .rev()
        .take(24)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let shown = |s: &str| candidates::hide(s, typed);
    if len > 0 {
        let end = byte_at_utf16(value, at + len).unwrap_or(value.len());
        return format!(
            "it selected \"{}\" on L{line}",
            shown(&clip(&value[start..end], 40))
        );
    }
    if before.is_empty() {
        let after = text_lines(&value[start..]).first().copied().unwrap_or("");
        let after: String = after.chars().take(24).collect();
        if after.is_empty() {
            format!("the caret is now on L{line}, an empty line")
        } else {
            format!(
                "the caret is now at the start of L{line}, before \"{}\"",
                shown(&after)
            )
        }
    } else {
        let after = text_lines(&value[start..]).first().copied().unwrap_or("");
        let after: String = after.chars().take(24).collect();
        if after.is_empty() {
            format!(
                "the caret is now on L{line} after \"{}\", at the line's end",
                shown(&before)
            )
        } else {
            format!(
                "the caret is now on L{line} after \"{}\", before \"{}\"",
                shown(&before),
                shown(&after)
            )
        }
    }
}

/// The `<styles_at_start>` block: the fonts as the run found them (`start`, a `<styles>` block),
/// once the window shows other fonts `now`. Nothing while they match, or with no fonts to show.
fn styles_at_start(start: &str, now: &str) -> Option<String> {
    if start.is_empty() || now.is_empty() || start == now {
        return None;
    }
    let body = start
        .strip_prefix("<styles>\n")?
        .strip_suffix("</styles>\n")?;
    Some(format!("<styles_at_start>\n{body}</styles_at_start>\n"))
}

/// The longest question or answer a run ends with. A long job ends saying what is done, what is
/// left and what the person must decide: cut short, it loses the part they need.
const MAX_ASK: usize = 800;
const MAX_ANSWER: usize = 1200;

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
/// actionable. Never a secure element's value. Each line comes with its element's frame when
/// `show` may mark it: its words come from that one element alone, and it has a size.
fn other_text(
    snap: &WindowSnapshot,
    list: &CandidateList,
    typed: &[String],
    max_lines: usize,
) -> Vec<(String, Option<Rect>)> {
    let offered: Vec<u32> = list.items.iter().map(|c| c.element_idx).collect();
    let said: Vec<(String, &Element)> = snap
        .elements
        .iter()
        .filter(|el| !offered.contains(&el.idx) && !el.secure)
        .filter_map(|el| {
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
            (!s.is_empty()).then_some((s, el))
        })
        .collect();
    let mut copies: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (s, _) in &said {
        *copies.entry(s.as_str()).or_default() += 1;
    }
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for (s, el) in &said {
        if seen.contains(s) {
            continue;
        }
        seen.push(s.clone());
        // Words on several elements could mean any of them: never a mark on the wrong copy.
        let markable = copies[s.as_str()] == 1 && el.frame.w > 0.0 && el.frame.h > 0.0;
        out.push((
            candidates::hide(&clip(s, MAX_LINE_CHARS), typed),
            markable.then_some(el.frame),
        ));
        if out.len() >= max_lines {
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

/// Mentioning where an activity happens ("in this tab") is not a
/// request to work on the browser itself. Only the user's instruction can
/// make tabs, the address bar or browser commands available to the planner.
fn browser_navigation(goal: &Goal) -> bool {
    let words = said_words(&goal.text);
    let words = unled(&words);
    let Some(verb) = words.first().map(String::as_str) else {
        return false;
    };
    if matches!(verb, "refresh" | "reload" | "back" | "forward")
        || starts_with(words, "go back")
        || starts_with(words, "go forward")
    {
        return true;
    }
    if !matches!(
        verb,
        "open"
            | "close"
            | "switch"
            | "select"
            | "click"
            | "press"
            | "focus"
            | "move"
            | "show"
            | "go"
            | "navigate"
            | "restore"
            | "reopen"
            | "pin"
            | "unpin"
            | "mute"
            | "unmute"
            | "list"
            | "count"
            | "which"
            | "what"
            | "how"
            | "type"
            | "paste"
    ) {
        return false;
    }
    let bar = holds(words, "address bar")
        || holds(words, "url bar")
        || holds(words, "address field")
        || holds(words, "location bar");
    if matches!(verb, "type" | "paste") {
        return bar;
    }
    bar || words.iter().enumerate().any(|(i, w)| match w.as_str() {
        "tab" => {
            !words[..i]
                .iter()
                .rev()
                .take(3)
                .any(|s| matches!(s.as_str(), "in" | "within"))
                || words[..i].last().is_some_and(|s| s == "new")
        }
        "tabs" | "toolbar" | "bookmarks" | "history" | "downloads" => true,
        _ => false,
    }) || (verb == "press" && words.get(1).is_some_and(|w| w.starts_with("cmd+")))
}

/// The digest of `snap` as an action could change it. A page's ticking clock or timer (text
/// that is only digits and separators, like Tango's "8:49") changes every second on its own: it
/// reads the same at every tick, so it is never taken for a press that landed.
fn steady(snap: &WindowSnapshot) -> u64 {
    fn ticks(text: &str) -> bool {
        let text = text.trim();
        text.chars().any(|c| c.is_ascii_digit())
            && text
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, ':' | '.' | ' '))
    }
    let mut steady = snap.clone();
    for e in &mut steady.elements {
        if e.role == "AXStaticText"
            && (e.label.is_empty() || ticks(&e.label))
            && e.value.as_deref().is_none_or(ticks)
        {
            e.label.clear();
            e.value = None;
        }
    }
    steady.digest()
}

fn document_only(snap: &WindowSnapshot) -> WindowSnapshot {
    WindowSnapshot {
        info: snap.info.clone(),
        elements: snap
            .elements
            .iter()
            .filter(|e| link::in_document(e))
            .cloned()
            .map(|mut e| {
                // The URL can hold private queries. Use it only for local
                // identity checks on the unmodified snapshot.
                if e.role == "AXWebArea" {
                    e.value = None;
                }
                e
            })
            .collect(),
        t_ns: snap.t_ns,
    }
}

/// What of the window an observation shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// The whole window.
    Window,
    /// A verified web page: its document only.
    Page,
    /// A browser tab whose page cannot be verified: nothing of it, only the other windows.
    Hidden,
}

async fn observe(
    ctx: &AgentCtx,
    win: &WindowInfo,
    goal: &Goal,
    look: Option<String>,
    scope: Scope,
    wide: bool,
    read_screen: bool,
) -> Result<Observed, wingsuit_hands::DriverError> {
    let page = scope == Scope::Page;
    let hidden = scope == Scope::Hidden;
    let span = ctx
        .tracer
        .start(names::DRIVER_SNAPSHOT)
        .utterance(goal.utterance)
        .agent(&ctx.name);
    // An app with no window open shows nothing but its menu bar.
    let read = if windowless(win) {
        Ok(WindowSnapshot {
            info: win.clone(),
            elements: Vec::new(),
            t_ns: wingsuit_proto::clock::now_ns(),
        })
    } else {
        read_window(ctx, win, page).await
    };
    let snap = match read {
        Ok(s) => {
            span.attr("elements", json!(s.elements.len())).end();
            s
        }
        Err(e) => {
            span.attr("error", json!(e.to_string())).end();
            return Err(e);
        }
    };
    let sources = crate::sources::references(&goal.text);
    // The goal reads one named file: the window must show that file. Words that seem to name
    // several (or a "file size") leave the agent to read the window like any other goal.
    let reading_file = !page && sources.len() == 1 && crate::sources::read_only(&goal.text);
    // The same window ID can now show another tab or another document.
    // Verify identity before building a prompt, including the first turn.
    if snap.info.win != win.win
        || snap.info.bundle_id != win.bundle_id
        || (!snap.info.on_screen && !windowless(win))
        || sysprompt::is_chrome(&snap.info)
        || !ctx.cfg.blackout_list().allows(&snap.info.bundle_id)
        || web::private_browser_window(&snap.info)
        || (reading_file
            && (snap.info.title != win.title
                || sources[0]
                    .window(std::slice::from_ref(&snap.info), &ctx.cfg)
                    .is_none()))
    {
        return Err(wingsuit_hands::DriverError::NotFound(
            "I can no longer verify the requested window.".into(),
        ));
    }
    let typed = ctx.typed_secrets();
    let question = is_question(&said_words(&goal.text));
    let cloud = ctx
        .llm
        .as_ref()
        .is_some_and(|llm| llm.uses_cloud_for(LlmRole::Plan));
    let (max_elements, max_menus, max_text) = match (wide, cloud) {
        (true, true) => (RECOVERY_ELEMENTS, RECOVERY_MENUS, RECOVERY_TEXT_LINES),
        (true, false) => (
            LOCAL_RECOVERY_ELEMENTS,
            MAX_MENUS,
            LOCAL_RECOVERY_TEXT_LINES,
        ),
        (false, _) if question => (QUESTION_ELEMENTS, QUESTION_MENUS, MAX_TEXT_LINES),
        (false, _) => (MAX_ELEMENTS, MAX_MENUS, MAX_TEXT_LINES),
    };
    // Page tasks may use only controls in the verified document. Keep the
    // original snapshot for address and permission checks. Do not offer the
    // toolbar, nested ad frames or app menus to the planner as possible targets.
    let document;
    let visible = if page {
        document = document_only(&snap);
        &document
    } else if hidden {
        document = WindowSnapshot {
            elements: Vec::new(),
            ..snap.clone()
        };
        &document
    } else {
        &snap
    };
    let list = candidates::build_hiding(visible, &goal.text, None, max_elements, &typed);
    // A text area's fonts, run by run: bold and italic show nowhere else in the tree. Read in
    // one quick look, alongside the menus.
    let areas: Vec<(u32, &wingsuit_proto::screen::Element)> = if page || hidden {
        Vec::new()
    } else {
        list.items
            .iter()
            .filter_map(|c| {
                let e = visible.elements.iter().find(|e| e.idx == c.element_idx)?;
                (e.role == "AXTextArea" && !e.secure).then_some((c.n, e))
            })
            .take(MAX_STYLED_AREAS)
            .collect()
    };
    // The words of each text area, and of the field being typed in, line by line with the
    // caret: the elements list squashes a field to one clipped line.
    let typed_in: Vec<(u32, &wingsuit_proto::screen::Element)> = if page || hidden {
        Vec::new()
    } else {
        list.items
            .iter()
            .filter_map(|c| {
                let e = visible.elements.iter().find(|e| e.idx == c.element_idx)?;
                let text = e.role == "AXTextArea" || (e.focused && commit::is_text_role(&e.role));
                (text && !e.secure).then_some((c.n, e))
            })
            .take(MAX_FIELDS)
            .collect()
    };
    let read_styles = async {
        let mut read = Vec::new();
        for (n, e) in &areas {
            if let Some(runs) = ctx.driver.text_styles(win, e).await
                && !runs.is_empty()
            {
                read.push((*n, runs));
            }
        }
        let mut fields = Vec::new();
        for (n, e) in &typed_in {
            let caret = ctx.driver.text_caret(win, e).await;
            let value = e.value.clone().unwrap_or_default();
            if !value.is_empty() || caret.is_some() {
                fields.push(FieldText {
                    n: *n,
                    label: e.label.clone(),
                    value,
                    caret,
                });
            }
        }
        (read, fields)
    };
    let read_rest = async {
        if page || reading_file {
            (Vec::new(), Vec::new(), Vec::new(), None)
        } else {
            // These reads are independent. Re-read both after every batch.
            let (commands, windows) = tokio::join!(
                ctx.driver.menu_commands(win.win),
                ctx.driver.visible_windows()
            );
            let (menus, unlisted) = if hidden {
                (Vec::new(), Vec::new())
            } else {
                let all = commands.unwrap_or_default();
                let menus = offered_menus(all.clone(), &goal.text, max_menus);
                let unlisted = all
                    .into_iter()
                    .filter(|m| !menus.iter().any(|o| o.path == m.path))
                    .collect();
                (menus, unlisted)
            };
            // Titles help only when the window is the pilot's guess: a request that names this
            // window's app keeps the user's other apps' windows to their app names. That app's
            // own other windows keep their titles: what the goal needs may be in one of them.
            let titled = !names(goal, &win.app_name);
            let blackout = ctx.cfg.blackout_list();
            let windows = windows.unwrap_or_default();
            let seen_elsewhere = elsewhere(ctx, win, &windows);
            let mut others = Vec::new();
            for w in windows {
                if w.on_screen && w.win != win.win && blackout.allows(&w.bundle_id) {
                    let line = other_window(&w, &typed, titled || w.app_name == win.app_name);
                    if !others.contains(&line) {
                        others.push(line);
                        if others.len() == MAX_WINDOWS {
                            break;
                        }
                    }
                }
            }
            (menus, unlisted, others, Some(seen_elsewhere))
        }
    };
    let ((styles, fields), (menus, unlisted, others, seen_elsewhere)) =
        tokio::join!(read_styles, read_rest);

    let info = &snap.info;
    let mut text = if hidden {
        format!(
            "<window>App: {} — a browser tab whose page cannot be verified; it is hidden",
            info.app_name
        )
    } else if windowless(win) {
        format!(
            "<window>App: {} — running with no window open. Only its menu bar is here: a command that makes a window (a new document, a new window, Open…) takes you into it",
            info.app_name
        )
    } else {
        format!(
            "<window>App: {} — window \"{}\"",
            info.app_name,
            candidates::hide(&clip(&info.title, MAX_LINE_CHARS), &typed)
        )
    };
    if let Some(f) = visible.elements.iter().find(|e| e.focused) {
        text.push_str(&format!(
            "\nFocused: {} \"{}\"",
            wingsuit_eyes::roles::short_role(&f.role),
            candidates::hide(&clip(&f.label, 60), &typed)
        ));
    }
    text.push_str("</window>\n");
    // What the window says first: a small model answers from what it reads first.
    let other = other_text(visible, &list, &typed, max_text);
    let mut text_frames = Vec::new();
    if !other.is_empty() {
        // A line `show` can mark leads with its t-number, after every element number.
        let mut next = list.items.iter().map(|c| c.n).max().unwrap_or(0) + 1;
        let lines: Vec<String> = other
            .into_iter()
            .map(|(line, frame)| match frame {
                Some(f) => {
                    text_frames.push((next, f));
                    next += 1;
                    format!("t{}. {line}", next - 1)
                }
                None => line,
            })
            .collect();
        text.push_str(&format!("<text>\n{}\n</text>\n", lines.join("\n")));
    }
    text.push_str("<elements>\n");
    for c in &list.items {
        text.push_str(&c.line);
        text.push('\n');
    }
    text.push_str("</elements>\n");
    if !fields.is_empty() {
        text.push_str(&fields_block(&fields, &typed));
    }
    // Only carets the fields drew: one past the text, or in a value hidden for a secret, was
    // never seen.
    let carets = fields
        .iter()
        .filter(|f| candidates::hide(&f.value, &typed) == f.value)
        .filter_map(|f| {
            let (at, len) = f.caret?;
            let drawn = byte_at_utf16(&f.value, at).is_some()
                && byte_at_utf16(&f.value, at.saturating_add(len)).is_some();
            drawn.then_some((f.n, (at, len)))
        })
        .collect();
    let styles = if styles.is_empty() {
        String::new()
    } else {
        styles_block(&styles, &typed)
    };
    text.push_str(&styles);
    if !menus.is_empty() {
        let lines: Vec<String> = menus.iter().map(menu_line).collect();
        text.push_str(&format!("<menus>\n{}\n</menus>\n", lines.join("\n")));
    }
    if !others.is_empty() {
        text.push_str(&format!("<windows>\n{}\n</windows>\n", others.join("\n")));
    }
    // What this Mac is: a question about it ends in one turn.
    if !reading_file && let Some(facts) = &ctx.facts {
        text.push_str(&facts.read().await.block(&goal.text));
    }
    // A thin tree, or an escalated turn on this Mac: the pixels' words join it, read on this
    // Mac. On a page, only the document's own area is read, and nothing when it cannot be told
    // apart from the browser's.
    let thin = sparse::actionable_count(visible) < 3 || sparse::is_sparse(visible);
    if (thin || read_screen) && look.is_none() && !hidden {
        let words = match page.then(|| web::document_area(&snap)) {
            None => ocr_text(ctx, win, None).await,
            Some(Some(area)) => {
                let cut = Cut {
                    window: snap.info.frame,
                    area,
                };
                ocr_text(ctx, win, Some(cut)).await
            }
            Some(None) => None,
        };
        if let Some(words) = words {
            text.push_str(&format!("<screen_text>\n{words}\n</screen_text>\n"));
        }
    }
    // A cover refuses every click under it: the model has to close it first.
    // The tree can report one nobody sees, so the pixels decide.
    let cover = if page && dismiss::obstructed(&snap) {
        let boxes = match (&ctx.ocr, verify::capture(ctx, win).await) {
            (Some(ocr), Some(png)) => ocr.recognize(&png, snap.info.frame).await.ok(),
            _ => None,
        };
        dismiss::cover(&snap, boxes.as_deref())
    } else {
        dismiss::Cover::None
    };
    if cover == dismiss::Cover::Shown {
        text.push_str(COVER_NOTE);
    }
    if let Some(look) = look {
        text.push_str(&format!("<look>\n{look}\n</look>\n"));
    }
    if reading_file {
        text.push_str("This is a read-only document question. Answer using this document or ask for clarification. Do not take actions.\n");
    }
    Ok(Observed {
        state: steady(visible),
        snap,
        reading_file,
        list,
        menus,
        unlisted,
        text_frames,
        page,
        cover,
        styles,
        carets,
        text,
        elsewhere: seen_elsewhere,
    })
}

/// Other apps' windows on screen, as one number: which windows and their titles. A press that
/// changes nothing in its own window but changes this (a link that opened a tab in the browser)
/// did something. Private apps are left out; the titles stay here.
fn elsewhere(
    ctx: &AgentCtx,
    win: &WindowInfo,
    windows: &[wingsuit_proto::screen::WindowInfo],
) -> u64 {
    use std::hash::{Hash, Hasher};
    let blackout = ctx.cfg.blackout_list();
    let mut rows: Vec<(i32, u32, &str)> = windows
        .iter()
        .filter(|w| w.on_screen && w.win.pid != win.win.pid && blackout.allows(&w.bundle_id))
        .map(|w| (w.win.pid, w.win.window_id, w.title.as_str()))
        .collect();
    rows.sort_unstable();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    rows.hash(&mut hasher);
    hasher.finish()
}

/// Text folded for a loose match: lower case, one space between words, "…" as "...".
fn fold_words(text: &str) -> String {
    text.replace('…', "...")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Waits until `words` show in the window (`show`), or are gone from it, reading it every
/// moment, up to `WORDS_WAIT`. Words waited on to go that stay while the window keeps still for
/// `STILL_WAIT` are part of it, and the wait ends. Secure fields are never read. The next turn
/// looks either way.
async fn wait_for_words(
    ctx: &AgentCtx,
    win: &WindowInfo,
    words: &str,
    show: bool,
    page: bool,
) -> Did {
    let started = Instant::now();
    let want = fold_words(words);
    let quoted = clip(words, 60);
    let mut still: Option<(u64, Instant)> = None;
    loop {
        let snap = match read_window(ctx, win, page).await {
            Ok(snap) => snap,
            Err(e) => return Did::failed(e.to_string()),
        };
        let now = steady(&snap);
        let since = match still {
            Some((seen, since)) if seen == now => since,
            _ => Instant::now(),
        };
        still = Some((now, since));
        let shows = snap.elements.iter().filter(|e| !e.secure).any(|e| {
            fold_words(&e.label).contains(&want)
                || e.value
                    .as_deref()
                    .is_some_and(|v| fold_words(v).contains(&want))
        });
        if shows == show {
            return Did {
                ok: true,
                said: format!(
                    "done: \"{quoted}\" {} after {:.1} s",
                    if show { "showed" } else { "went" },
                    started.elapsed().as_secs_f32()
                ),
                flow: Flow::Look,
                guided: false,
            };
        }
        if !show && since.elapsed() >= STILL_WAIT {
            return Did {
                ok: false,
                said: format!(
                    "failed: \"{quoted}\" is still there, and nothing in the window changed for {} s: it is part of what the window shows, not something going away. Go on with what is there",
                    STILL_WAIT.as_secs()
                ),
                flow: Flow::Look,
                guided: false,
            };
        }
        if started.elapsed() >= WORDS_WAIT {
            return Did {
                ok: false,
                said: format!(
                    "failed: \"{quoted}\" {} within {} s",
                    if show { "didn't show" } else { "didn't go" },
                    WORDS_WAIT.as_secs()
                ),
                flow: Flow::Look,
                guided: false,
            };
        }
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => {
                return Did::end(false, "stopped", DriveEnd::Cancelled);
            }
            () = sleep(WORDS_POLL) => {}
        }
    }
}

/// The window's tree: as a page (its document) when `page`, else as an app window.
/// The digest an observation of `win` in `scope` would have now, from one snapshot: no
/// observation is built and no pixels are read. `None` for an app with no window, which shows
/// nothing to change.
async fn view_state(
    ctx: &AgentCtx,
    win: &WindowInfo,
    scope: Scope,
) -> Result<Option<u64>, wingsuit_hands::DriverError> {
    if windowless(win) {
        return Ok(None);
    }
    let snap = read_window(ctx, win, scope == Scope::Page).await?;
    Ok(Some(match scope {
        Scope::Page => steady(&document_only(&snap)),
        Scope::Hidden => steady(&WindowSnapshot {
            elements: Vec::new(),
            ..snap
        }),
        Scope::Window => steady(&snap),
    }))
}

async fn read_window(
    ctx: &AgentCtx,
    win: &WindowInfo,
    page: bool,
) -> Result<WindowSnapshot, wingsuit_hands::DriverError> {
    if page {
        ctx.driver.page_snapshot(&ctx.session, win.win).await
    } else {
        ctx.driver.snapshot(&ctx.session, win.win).await
    }
}

/// How another window on screen is listed: `App — "title"`, so the agent can find the
/// document a request means. A browser's title is a page the user reads, a macOS prompt is
/// the user's, and an untitled window has nothing to add: those by app name only.
/// The one window on screen, other than `win`, that `said` names the way the windows block
/// lists it: `App — "title"`, or its title alone where that is not just its app's name. Never a
/// browser's (its tabs are not listed), a prompt, a private browser window or a blacked-out app.
async fn listed_window(ctx: &AgentCtx, win: &WindowInfo, said: &str) -> Option<WindowInfo> {
    let said = said.trim();
    let bare = |t: &str| t.trim().trim_matches(['"', '“', '”']).trim().to_lowercase();
    let (app, title) = match said.split_once(" — ").or_else(|| said.split_once(" - ")) {
        Some((app, title)) => (Some(app.trim().to_lowercase()), bare(title)),
        None => (None, bare(said)),
    };
    if title.is_empty() {
        return None;
    }
    let blackout = ctx.cfg.blackout_list();
    let windows = ctx.driver.visible_windows().await.ok()?;
    let mut found = windows.into_iter().filter(|w| {
        w.on_screen
            && w.win != win.win
            && blackout.allows(&w.bundle_id)
            && !sysprompt::is_prompt(w)
            && web::Browser::from_bundle_id(&w.bundle_id).is_none()
            && bare(&w.title) == title
            && match &app {
                Some(app) => w.app_name.to_lowercase() == *app,
                None => !w.app_name.eq_ignore_ascii_case(w.title.trim()),
            }
    });
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

fn other_window(w: &WindowInfo, typed: &[String], titled: bool) -> String {
    let title = w.title.trim();
    if !titled
        || sysprompt::is_prompt(w)
        || web::Browser::from_bundle_id(&w.bundle_id).is_some()
        || title.is_empty()
    {
        return sysprompt::mention(w);
    }
    format!(
        "{} — \"{}\"",
        w.app_name,
        candidates::hide(&clip(title, 60), typed)
    )
}

/// The OCR's words for `win` (with a cut, for that part of it only), when this agent may take
/// its pixels and has OCR.
async fn ocr_text(ctx: &AgentCtx, win: &WindowInfo, cut: Option<Cut>) -> Option<String> {
    ctx.ocr.as_ref()?;
    let (png, origin) = pixels(ctx, win, cut).await?;
    ocr_lines(ctx, &png, origin).await
}

/// A turn's picture: the screen area it shows and its size in pixels, so a spot in it is a
/// point on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Picture {
    area: Rect,
    size: (u32, u32),
}

impl Picture {
    /// The point on screen at `at` in the picture's pixels, when it is inside the picture.
    fn point(&self, [x, y]: [f64; 2]) -> Option<(f64, f64)> {
        let (w, h) = (f64::from(self.size.0), f64::from(self.size.1));
        if !(x.is_finite() && y.is_finite() && (0.0..w).contains(&x) && (0.0..h).contains(&y)) {
            return None;
        }
        Some((
            self.area.x + x * self.area.w / w,
            self.area.y + y * self.area.h / h,
        ))
    }
}

/// The window's pixels for an escalated turn, sized for Claude: on a page, only the document,
/// and nothing when its area cannot be told apart from the browser's.
async fn turn_image(
    ctx: &AgentCtx,
    win: &WindowInfo,
    obs: &Observed,
    page: bool,
) -> Option<(Vec<u8>, Picture)> {
    let cut = if page {
        Some(Cut {
            window: obs.snap.info.frame,
            area: web::document_area(&obs.snap)?,
        })
    } else {
        None
    };
    let (png, area) = pixels(ctx, win, cut).await?;
    crate::vision::fit_for_claude(&png).map(|(png, size)| (png, Picture { area, size }))
}

/// The window's pixels (with a cut, only that part of them) and the screen area they show.
/// `None` when the window may not be captured, or the shot no longer fits the cut.
async fn pixels(ctx: &AgentCtx, win: &WindowInfo, cut: Option<Cut>) -> Option<(Vec<u8>, Rect)> {
    let shot = verify::capture(ctx, win).await?;
    match cut {
        None => Some((shot, win.frame)),
        Some(cut) => Some((crate::vision::crop(&shot, cut.window, cut.area)?, cut.area)),
    }
}

/// The OCR's words in `png`, an image of `origin` on screen, with typed secrets hidden.
async fn ocr_lines(ctx: &AgentCtx, png: &[u8], origin: Rect) -> Option<String> {
    let engine = ctx.ocr.clone()?;
    let boxes = engine.recognize(png, origin).await.ok()?;
    let lines: Vec<String> = boxes
        .iter()
        .map(|b| clip(&b.text, MAX_LINE_CHARS))
        .filter(|t| !t.is_empty())
        .take(MAX_OCR_LINES)
        .collect();
    (!lines.is_empty()).then(|| candidates::hide(&lines.join("\n"), &ctx.typed_secrets()))
}

/// The Deep role's description of `png` for the goal, in the cloud only.
async fn described(ctx: &AgentCtx, llm: &LlmRouter, png: &[u8], goal: &Goal) -> Option<String> {
    if !llm.uses_cloud_for(LlmRole::Deep) {
        return None;
    }
    let (png, _) = crate::vision::fit_for_claude(png)?;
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
    match timeout(deadline, client.complete(&model, &req)).await {
        Ok(Ok(res)) if res.stop == StopReason::EndTurn => {
            Some(candidates::hide(res.text.trim(), &ctx.typed_secrets()))
        }
        _ => None,
    }
}

/// A look on a page whose own area cannot be told apart from the browser's takes no shot.
const NO_PAGE_AREA: &str = "(The page's own area could not be told apart from the browser's, so nothing was captured. Read the elements and text instead.)";

/// The part of a window's pixels a look may read: the window's frame as last read and the
/// area inside it.
#[derive(Debug, Clone, Copy)]
struct Cut {
    window: Rect,
    area: Rect,
}

/// A look on a page whose shot could not be cut to the document reads none of it.
const NO_PAGE_CUT: &str =
    "(The page could not be cut out of the window's pixels, so nothing was read.)";

/// What a look may read of a window's pixels.
enum Sight {
    /// The whole window.
    Window,
    /// A web page: its document area only, and nothing when that area is unknown.
    Page(Option<Cut>),
}

/// What the window's pixels show, as text: the OCR's words, and in the cloud the Deep role's
/// description. Never for a window this agent may not capture. With a cut, only that part of
/// the shot is read or sent: on a page, the document, never the tabs or the address bar.
async fn look(
    ctx: &AgentCtx,
    llm: &LlmRouter,
    win: &WindowInfo,
    goal: &Goal,
    sight: Sight,
    describe: bool,
) -> String {
    const NOTHING: &str = "(Nothing could be read from the pixels.)";
    if !verify::may_capture(ctx, win) {
        return "(I may not look at this window.)".into();
    }
    let page = matches!(sight, Sight::Page(_));
    if ctx.ocr.is_none() && !page && !llm.uses_cloud_for(LlmRole::Deep) {
        return NOTHING.into();
    }
    // One capture serves the OCR, the page's rows and the description. None on a page whose
    // own area is unknown: its rows are read without their colors.
    let shot = match sight {
        Sight::Page(None) => None,
        _ => verify::capture(ctx, win).await,
    };
    let mut out = Vec::new();
    // The pixels that may be read: the window, or on a page only the document's own area,
    // never the tabs, the address bar or the browser's panels.
    let read = match (&sight, &shot) {
        (Sight::Page(None), _) => {
            out.push(NO_PAGE_AREA.to_owned());
            None
        }
        (_, None) => None,
        (Sight::Window, Some(shot)) => Some((shot.clone(), win.frame)),
        (Sight::Page(Some(cut)), Some(shot)) => {
            match crate::vision::crop(shot, cut.window, cut.area) {
                Some(png) => Some((png, cut.area)),
                None => {
                    out.push(NO_PAGE_CUT.to_owned());
                    None
                }
            }
        }
    };
    if let Some((png, origin)) = &read
        && let Some(words) = ocr_lines(ctx, png, *origin).await
    {
        out.push(words);
    }
    // A page's own rows, measured on this Mac: where each cell is and the color behind it.
    if page && let Some(rows) = page_rows(ctx, win, shot.clone()).await {
        out.push(format!(
            "The page's rows, top to bottom (y and x in window points; a color is the fill behind the text):\n{rows}"
        ));
    }
    if describe
        && let Some((png, _)) = &read
        && let Some(seen) = described(ctx, llm, png, goal).await
    {
        out.push(seen);
    }
    if out.is_empty() {
        NOTHING.into()
    } else {
        out.join("\n")
    }
}

/// The current page's visible text in rows, with the fill behind each cell when `png` shows
/// the same window. Typed secrets and other documents never appear.
async fn page_rows(ctx: &AgentCtx, win: &WindowInfo, png: Option<Vec<u8>>) -> Option<String> {
    let snap = ctx.driver.page_snapshot(&ctx.session, win.win).await.ok()?;
    if snap.info.win != win.win
        || snap.info.bundle_id != win.bundle_id
        || !ctx.cfg.blackout_list().allows(&snap.info.bundle_id)
    {
        return None;
    }
    let secrets = ctx.typed_secrets();
    let rows =
        tokio::task::spawn_blocking(move || layout::summary(&snap, png.as_deref(), &secrets))
            .await
            .ok()?;
    (!rows.is_empty()).then_some(rows)
}

// ---------------------------------------------------------------- decide

/// Why a turn got no plan.
enum NoPlan {
    /// The model took longer than its deadline.
    Slow,
    /// The model could not be reached: what its client said.
    Unreachable(String),
    /// Two answers in a row did not parse.
    Confused,
    End(DriveEnd),
    Stale,
}

impl NoPlan {
    /// What the person reads when the loop stops for this.
    fn stopped(&self) -> &'static str {
        match self {
            NoPlan::Slow => copy::DRIVE_SLOW,
            NoPlan::Unreachable(_) => copy::DRIVE_NO_MODEL,
            _ => copy::DRIVE_CONFUSED,
        }
    }
}

/// How hard a loop turn thinks. A goal starts quick. After a failed action, a "done" that was
/// not, an answer it could not read, or before it would ask the person, it moves to the
/// reasoning model with room to think, and stays there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mind {
    Quick,
    Deep,
}

impl Mind {
    fn role(self) -> LlmRole {
        match self {
            Mind::Quick => LlmRole::Plan,
            Mind::Deep => LlmRole::Reason,
        }
    }
}

/// Whether the reasoning model is another mind than the planner that may see what the planner
/// sees. A planner on this Mac never escalates to the cloud.
fn can_escalate(llm: &LlmRouter) -> bool {
    let (_, plan) = llm.pick(LlmRole::Plan);
    let (_, reason) = llm.pick(LlmRole::Reason);
    plan != reason && (llm.uses_cloud_for(LlmRole::Plan) || !llm.uses_cloud_for(LlmRole::Reason))
}

/// How long one call to `role`'s model may take. A goal's first local call has room to load the
/// model; the reasoning model, and the model that sees a picture, have room to think.
fn deadline(ctx: &AgentCtx, llm: &LlmRouter, first: bool, role: LlmRole) -> Duration {
    let limits = &ctx.cfg.drive;
    let ms = if llm.uses_cloud_for(role) {
        match role {
            LlmRole::Reason | LlmRole::Deep => limits.reason_ms.max(limits.cloud_ms),
            _ => limits.cloud_ms,
        }
    } else if first {
        limits.local_first_ms.max(limits.local_ms)
    } else {
        limits.local_ms
    };
    Duration::from_millis(u64::from(ms))
}

/// Put the observation before the changing history and budget. On an
/// unchanged window the entire prefix can be reused by the model server.
fn turn_text(
    goal: &Goal,
    checklist: Option<&str>,
    history: &[String],
    obs: &Observed,
    turn: usize,
    max: usize,
) -> String {
    let history = if history.is_empty() {
        "(nothing yet)".to_string()
    } else {
        history.join("\n")
    };
    let checklist = checklist.map_or_else(String::new, |c| {
        format!("<checklist>\n{}\n</checklist>\n", c.trim())
    });
    format!(
        "<goal>{}</goal>\n{checklist}{}<history>\n{history}\n</history>\nTurn {turn} of {max}. {TURN_TAIL}",
        goal.text, obs.text
    )
}

/// How far a checklist got: its parts done (`[x]`), left (`[ ]`, `[>]`) and blocked (`[!]`), in
/// the marks the prompt asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tally {
    done: usize,
    /// Parts not done: not started (`[ ]`) and the one being done (`[>]`).
    left: usize,
    /// Of those, the parts not started.
    waiting: usize,
    blocked: usize,
}

impl Tally {
    fn of(list: &str) -> Self {
        let mut tally = Tally {
            done: 0,
            left: 0,
            waiting: 0,
            blocked: 0,
        };
        for line in list.lines() {
            let mark = line.trim_start().trim_start_matches(['-', '*', ' ']);
            if mark.starts_with("[x]") || mark.starts_with("[X]") {
                tally.done += 1;
            } else if mark.starts_with("[!]") {
                tally.blocked += 1;
            } else if mark.starts_with("[ ]") {
                tally.left += 1;
                tally.waiting += 1;
            } else if mark.starts_with("[>]") {
                tally.left += 1;
            }
        }
        tally
    }

    fn parts(self) -> usize {
        self.done + self.left + self.blocked
    }

    /// Parts settled either way: done, or ruled out with why.
    fn settled(self) -> usize {
        self.done + self.blocked
    }
}

/// The checklist's counts for the trace, never its words. Null without one.
fn checklist_counts(list: Option<&str>) -> Value {
    list.map(Tally::of).map_or(
        Value::Null,
        |t| json!({"done": t.done, "left": t.left, "blocked": t.blocked}),
    )
}

/// How many quick turns in a row may settle no part of a checklist before the reasoning model
/// takes the job.
const STALL_TURNS: u32 = 3;

/// Whether a quick turn's checklist shows it lost track of the job: parts that vanished without
/// being done or blocked, or `STALL_TURNS` turns in a row that settled none. `best` is the most
/// parts settled so far, `idle` the turns since that rose.
fn lost_track(
    before: Option<Tally>,
    after: Option<Tally>,
    best: &mut usize,
    idle: &mut u32,
) -> Option<String> {
    let after = after?;
    let Some(before) = before else {
        // The first checklist is where progress starts.
        (*best, *idle) = (after.settled(), 0);
        return None;
    };
    if after.parts() < before.parts() {
        (*best, *idle) = (after.settled(), 0);
        return Some(format!(
            "The checklist dropped {} part(s) that were neither done nor blocked. Every part of the goal stays on it until it is done or blocked: read the whole window again and write the full checklist.",
            before.parts() - after.parts()
        ));
    }
    if after.settled() > *best {
        (*best, *idle) = (after.settled(), 0);
        return None;
    }
    *idle += 1;
    if *idle < STALL_TURNS {
        return None;
    }
    *idle = 0;
    Some(format!(
        "{STALL_TURNS} turns went by and no part of the checklist was finished or blocked. Step back: read the whole window, correct the checklist, then do the next part, or mark it [!] blocked with why and move on."
    ))
}

/// The longest checklist a turn keeps: past it, the end is cut.
const MAX_CHECKLIST: usize = 2000;

/// `text` ending as a sentence does: with a full stop unless it has its own.
fn full_stop(text: &str) -> String {
    let text = text.trim_end();
    if text.ends_with(['.', '!', '?', '…']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

/// The audit of a "done", or `None` when it could not answer (an unparsable or missing verdict
/// never blocks a goal that finished).
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Achieved,
    NotAchieved(String),
    /// The text of the screen can't show what the goal asks for: a picture of the window can.
    NeedsPicture,
}

fn parse_verdict(text: &str) -> Option<Verdict> {
    let text = text.trim();
    let text = text
        .strip_prefix("```json")
        .or_else(|| text.strip_prefix("```"))
        .map_or(text, |t| t.trim_end_matches("```").trim());
    let v: Value = serde_json::from_str(text).ok()?;
    match v.get("verdict")?.as_str()? {
        "achieved" => Some(Verdict::Achieved),
        "needs_picture" => Some(Verdict::NeedsPicture),
        "not_achieved" => {
            let reason = v.get("reason").and_then(Value::as_str).unwrap_or("").trim();
            Some(Verdict::NotAchieved(if reason.is_empty() {
                "the screen does not show the change yet".into()
            } else {
                clip(reason, 400)
            }))
        }
        _ => None,
    }
}

fn verdict_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "verdict": {"type": "string", "enum": ["achieved", "not_achieved", "needs_picture"]},
            "reason": {"type": "string"}
        },
        "required": ["verdict", "reason"]
    })
}

/// The reminder for an "open X and …" whose action after opening is not yet done.
const FOLLOW_UP_UNVERIFIED: &str = "The action requested after opening is still unverified. Continue from this window. Never repeat an action that may have landed.";

/// A run whose "done" the audit rejected once too often: what the agent found stays the
/// person's to read, ahead of the objection.
fn audit_refused(answer: Option<&str>, reason: &str) -> DriveEnd {
    let found = answer.map_or_else(String::new, |a| format!("{} ", full_stop(&clip(a, 240))));
    DriveEnd::Stopped(format!(
        "{found}I couldn't confirm it all worked: {}.",
        clip(reason, 160).trim_end_matches('.')
    ))
}

/// A "done" to audit: the goal, the history and the window as text, the picture of the window
/// the agent judged it from, if any, and what it tells the person.
struct Claim {
    state: String,
    seen: Option<Vec<u8>>,
    answer: Option<String>,
}

/// Audits a "done" against the window: its text first and, where the text can't show it (a
/// font, a colour, where things sit), a picture of the window for the model that sees the screen,
/// where the window may be captured and that model is in the cloud. No answer is `None`.
#[allow(clippy::too_many_arguments)]
async fn audit_claim(
    ctx: &AgentCtx,
    llm: &LlmRouter,
    win: &WindowInfo,
    obs: &Observed,
    page: bool,
    goal: &Goal,
    by: Mind,
    Claim {
        state,
        seen,
        answer,
    }: Claim,
) -> Option<Verdict> {
    let span = ctx
        .tracer
        .start(names::DRIVE_VERIFY)
        .utterance(goal.utterance)
        .agent(&ctx.name);
    // What the agent tells the person is part of what it claims: a goal that asks to be told
    // something is judged with the telling.
    let state = match answer.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        Some(answer) => format!(
            "{state}\n<answer>{}</answer>\nThe answer is what the agent tells the person.",
            clip(answer, MAX_ANSWER)
        ),
        None => state,
    };
    let audit = format!("{state}\nThe agent says the goal is reached. Audit it.");
    let pictured_audit = format!("{audit}\n{JUDGE_THE_IMAGE}");
    let sees = llm.uses_cloud_for(LlmRole::Deep);
    // The reasoning model made the claim: a turn of its own, reading text or seeing the picture.
    let by_reason = by == Mind::Deep && (seen.is_none() || llm.reason_sees());
    // A "done" judged from a picture of the window is audited from that picture: the text alone
    // may not show what the agent saw (pieces on a board, a colour).
    let mut shown = seen.filter(|_| sees);
    let (mut judged, mut pictured) = match &shown {
        Some(png) => (
            audited(
                ctx,
                llm,
                audit_role(llm, true),
                pictured_audit.clone(),
                Some(png.clone()),
            )
            .await,
            true,
        ),
        None => (
            audited(ctx, llm, audit_role(llm, false), audit, None).await,
            false,
        ),
    };
    if judged
        .as_ref()
        .is_some_and(|(v, _)| *v == Verdict::NeedsPicture)
    {
        let picture = if !pictured && verify::may_capture(ctx, win) && sees {
            turn_image(ctx, win, obs, page).await
        } else {
            None
        };
        judged = match picture {
            Some((png, _)) => {
                pictured = true;
                shown = Some(png.clone());
                audited(ctx, llm, audit_role(llm, true), pictured_audit, Some(png))
                    .await
                    .filter(|(v, _)| *v != Verdict::NeedsPicture)
            }
            None => None,
        };
    }
    // The model that gave the verdict: a backup's, when it took the turn.
    let model = judged.as_ref().map_or_else(
        || llm.pick(audit_role(llm, pictured)).1,
        |(_, by)| by.clone(),
    );
    let mut verdict = judged.map(|(v, _)| v);
    let mut span = span
        .attr("pictured", json!(pictured))
        .attr("model", json!(model))
        .attr("verdict", json!(verdict_name(verdict.as_ref())));
    // A rejection says why, so a too-strict audit can be told from a right one.
    if let Some(Verdict::NotAchieved(reason)) = &verdict {
        span = span.attr("reason", json!(reason));
    }
    // The audit's model is often quicker than the reasoning model and sees less: a rejection of
    // the reasoning model's own "done" is checked again by it, afresh, with the objection to
    // weigh. Its answer stands; with none, the rejection does.
    if let Some(Verdict::NotAchieved(reason)) = &verdict
        && by_reason
        && rechecks(llm, pictured)
    {
        let text = format!(
            "{state}\nThe agent says the goal is reached. A first audit said it is not: {reason}. That audit may be wrong: judge the screen yourself. Audit it."
        );
        let text = if pictured {
            format!("{text}\n{JUDGE_THE_IMAGE}")
        } else {
            text
        };
        let second = audited(ctx, llm, LlmRole::Reason, text, shown)
            .await
            .filter(|(v, _)| *v != Verdict::NeedsPicture);
        let by = second
            .as_ref()
            .map_or_else(|| llm.pick(LlmRole::Reason).1, |(_, by)| by.clone());
        let second = second.map(|(v, _)| v);
        span = span
            .attr("recheck_model", json!(by))
            .attr("recheck_verdict", json!(verdict_name(second.as_ref())));
        if let Some(Verdict::NotAchieved(why)) = &second {
            span = span.attr("recheck_reason", json!(why));
        }
        if second.is_some() {
            verdict = second;
        }
    }
    span.end();
    verdict
}

const JUDGE_THE_IMAGE: &str = "The image is the window as it is now: judge by it.";

fn verdict_name(verdict: Option<&Verdict>) -> &'static str {
    match verdict {
        Some(Verdict::Achieved) => "achieved",
        Some(Verdict::NotAchieved(_)) => "not_achieved",
        Some(Verdict::NeedsPicture) | None => "no_answer",
    }
}

/// Whether the reasoning model can check an audit again: a cloud model other than the audit's,
/// that may see the picture the audit judged.
fn rechecks(llm: &LlmRouter, pictured: bool) -> bool {
    llm.uses_cloud_for(LlmRole::Reason)
        && (!pictured || llm.reason_sees())
        && llm.pick(LlmRole::Reason).1 != llm.pick(audit_role(llm, pictured)).1
}

/// The model that audits a "done". Judging a window is the screen model's job, from its text
/// too: the planner's quick model misread finished work. A screen model on this Mac leaves text
/// to the planner.
fn audit_role(llm: &LlmRouter, pictured: bool) -> LlmRole {
    if pictured || llm.uses_cloud_for(LlmRole::Deep) {
        LlmRole::Deep
    } else {
        LlmRole::Plan
    }
}

/// Asks the planning model whether `text` (the goal, the history and the screen) shows the goal
/// reached; with `picture` (a PNG of the window), the model that sees the screen. The verdict,
/// and the model that gave it: a backup's, when it took the turn. Short timeout; any failure is
/// `None`.
async fn audited(
    ctx: &AgentCtx,
    llm: &LlmRouter,
    role: LlmRole,
    text: String,
    picture: Option<Vec<u8>>,
) -> Option<(Verdict, String)> {
    let (client, model) = llm.pick(role);
    let (limit, hedge) = if role == LlmRole::Reason {
        (RECHECK_LIMIT, RECHECK_HEDGE)
    } else {
        (AUDIT_LIMIT, AUDIT_HEDGE)
    };
    let parts = match picture {
        Some(png) => vec![Part::ImagePng(png), Part::Text(text)],
        None => vec![Part::Text(text)],
    };
    let req = LlmRequest {
        system: VERIFY_PROMPT.to_string(),
        messages: vec![LlmMessage {
            role: Role::User,
            parts,
        }],
        // Room for the model's own thinking before the short verdict.
        max_tokens: 800,
        effort: Some(Effort::Low),
        json_schema: Some(verdict_schema()),
    };
    let until = tokio::time::Instant::now() + deadline(ctx, llm, false, role).min(limit);
    let ask = || {
        let (client, model, req) = (std::sync::Arc::clone(&client), model.clone(), req.clone());
        async move {
            let res = tokio::time::timeout_at(until, client.complete(&model, &req))
                .await
                .ok()?
                .ok()?;
            let by = res.answered_by.unwrap_or(model);
            (res.stop == StopReason::EndTurn)
                .then(|| parse_verdict(&res.text))
                .flatten()
                .map(|v| (v, by))
        }
    };
    let first = ask();
    tokio::pin!(first);
    tokio::select! {
        verdict = &mut first => return verdict,
        () = tokio::time::sleep(hedge) => {}
    }
    // Not answered yet: asked again alongside, and the first answer counts.
    let second = ask();
    tokio::pin!(second);
    tokio::select! {
        verdict = &mut first => match verdict {
            Some(v) => Some(v),
            None => second.await,
        },
        verdict = &mut second => match verdict {
            Some(v) => Some(v),
            None => first.await,
        },
    }
}

/// The longest an audit may take.
const AUDIT_LIMIT: Duration = Duration::from_secs(8);
/// When an audit that has not answered is asked again alongside. Live, audits answered in 2 s
/// at the median, but one in ten took over 5.6 s, and some ran out the limit.
const AUDIT_HEDGE: Duration = Duration::from_millis(2500);
/// The longest the reasoning model's second check may take, and when it is asked again
/// alongside. Live, Opus audited a window in 2.3 to 5.2 s.
const RECHECK_LIMIT: Duration = Duration::from_secs(12);
const RECHECK_HEDGE: Duration = Duration::from_secs(6);

/// Only counts are traced. A malformed first response costs tokens too.
#[derive(Default)]
struct TurnCost {
    attempts: u32,
    input_tokens: u64,
    output_tokens: u64,
}

/// One model turn, with one retry when the answer does not parse.
#[allow(clippy::too_many_arguments)]
async fn decide(
    ctx: &AgentCtx,
    host: &dyn DriveHost,
    llm: &LlmRouter,
    text: String,
    first: bool,
    (mind, careful): (Mind, bool),
    cost: &mut TurnCost,
    ticket: &observation::Ticket,
    image: Option<(Vec<u8>, Picture)>,
) -> (Result<TurnAnswer, NoPlan>, String, u64) {
    // A picture of the window goes to the thinking model when it can see; one that reads only
    // text hands that turn to the model that sees the screen.
    let role = if image.is_some() && !(mind.role() == LlmRole::Reason && llm.reason_sees()) {
        LlmRole::Deep
    } else {
        mind.role()
    };
    let (client, model) = llm.pick(role);
    let started = Instant::now();
    let (prompt, schema) = if llm.uses_cloud_for(role) {
        (DRIVE_PROMPT, drive_schema())
    } else {
        (LOCAL_DRIVE_PROMPT, LOCAL_SCHEMA.clone())
    };
    let schema = if image.is_some() {
        schema
    } else {
        without_spots(schema)
    };
    let (effort, max_tokens) = match mind {
        Mind::Quick => (Effort::Low, TURN_MAX_TOKENS),
        Mind::Deep if careful => (Effort::Medium, REASON_MAX_TOKENS),
        Mind::Deep => (Effort::Low, REASON_MAX_TOKENS),
    };
    // After a setback in the cloud, the window as it is now (cut to the page on a page).
    let parts = match image {
        Some((png, picture)) => vec![
            Part::ImagePng(png),
            Part::Text(format!(
                "{text}The image shows the window as it is now, {}×{} pixels. To click a spot that has no number, use \"at\": [x, y] in these pixels.\n",
                picture.size.0, picture.size.1
            )),
        ],
        None => vec![Part::Text(text)],
    };
    let mut req = LlmRequest {
        system: system_prompt(prompt, &ctx.cfg.instructions),
        messages: vec![LlmMessage {
            role: Role::User,
            parts,
        }],
        max_tokens,
        effort: Some(effort),
        json_schema: Some(schema),
    };
    // The deadline is for the first words; a turn that keeps writing may go on.
    let gap = deadline(ctx, llm, first, role);
    let expires = started + gap;
    let cap = started + TURN_CAP.max(gap);
    // A first answer that did not work: a retry that then runs out of time is a planner that
    // could not answer, not merely a slow one.
    let mut garbled = false;
    for attempt in 0..2 {
        cost.attempts += 1;
        let res = match ticket
            .read_only(
                ctx,
                while_writing(client.as_ref(), &model, &req, expires, gap, cap),
            )
            .await
        {
            Ok(Some(response)) => response,
            Ok(None) => return (Err(NoPlan::Stale), model, ms_since(started)),
            Err(end) => return (Err(NoPlan::End(end)), model, ms_since(started)),
        };
        let res = match res {
            Err(()) if garbled => return (Err(NoPlan::Confused), model, ms_since(started)),
            Err(()) => return (Err(NoPlan::Slow), model, ms_since(started)),
            Ok(Err(e)) => {
                return (
                    Err(NoPlan::Unreachable(e.to_string())),
                    model,
                    ms_since(started),
                );
            }
            Ok(Ok(res)) => res,
        };
        cost.input_tokens += u64::from(res.input_tokens);
        cost.output_tokens += u64::from(res.output_tokens);
        // A backup's answer is traced as its own.
        let model = res.answered_by.clone().unwrap_or_else(|| model.clone());
        let parsed = match res.stop {
            StopReason::EndTurn => parse_turn(&res.text),
            StopReason::MaxTokens => Err("the answer was cut off: keep it shorter".into()),
            _ => Err("no answer".into()),
        };
        match parsed {
            Ok(turn) => return (Ok(turn), model, ms_since(started)),
            Err(why) if attempt == 0 => {
                garbled = true;
                host.progress(Progress::RetryPlan);
                req.messages.push(LlmMessage {
                    role: Role::Assistant,
                    parts: vec![Part::Text(res.text)],
                });
                req.messages.push(LlmMessage {
                    role: Role::User,
                    parts: vec![Part::Text(format!(
                        "That answer does not work: {why}. Answer again with only the JSON object."
                    ))],
                });
            }
            Err(_) => break,
        }
    }
    (Err(NoPlan::Confused), model, ms_since(started))
}

/// The longest one turn may take while its model keeps writing, a whole solved puzzle included.
const TURN_CAP: Duration = Duration::from_secs(120);

/// How long a model may think in silence once its server says it's working (it answered the
/// request, sent a ping, or reported thinking). Thinking models (Haiku after a look, Gemini Flash)
/// write nothing for several seconds; the quick deadline alone cut them off.
const THINKING_GAP: Duration = Duration::from_secs(30);

/// The model's answer, or `Err(())` when it was too slow: nothing came by `first`, the server went
/// silent for longer than `THINKING_GAP` (at least `gap`) while thinking or `gap` once writing, or
/// it was still at it at `cap`.
async fn while_writing(
    client: &dyn wingsuit_llm::LlmClient,
    model: &str,
    req: &LlmRequest,
    first: Instant,
    gap: Duration,
    cap: Instant,
) -> Result<Result<wingsuit_llm::LlmResponse, wingsuit_llm::LlmError>, ()> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let call = client.stream(model, req, tx);
    tokio::pin!(call);
    let mut by = first.min(cap);
    let mut open = true;
    loop {
        tokio::select! {
            biased;
            res = &mut call => return Ok(res),
            got = rx.recv(), if open => match got {
                Some(LlmEvent::TextDelta(_)) => by = (Instant::now() + gap).min(cap),
                Some(LlmEvent::Working) => by = (Instant::now() + gap.max(THINKING_GAP)).min(cap),
                None => open = false,
            },
            () = sleep(by.saturating_duration_since(Instant::now())) => return Err(()),
        }
    }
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
    /// A failure that says the way on ("greyed out; press its shortcut"): no setback, so the
    /// next turn is not widened, pictured or escalated for it.
    guided: bool,
}

impl Did {
    fn ok(said: impl Into<String>) -> Self {
        Self {
            ok: true,
            said: said.into(),
            flow: Flow::Next,
            guided: false,
        }
    }
    fn failed(why: impl AsRef<str>) -> Self {
        Self {
            ok: false,
            said: format!("failed: {}", why.as_ref()),
            flow: Flow::Next,
            guided: false,
        }
    }
    /// A failure that names the way on: the next turn takes it as it is.
    fn guided(why: impl AsRef<str>) -> Self {
        Self {
            guided: true,
            ..Self::failed(why)
        }
    }
    fn end(ok: bool, said: impl Into<String>, end: DriveEnd) -> Self {
        Self {
            ok,
            said: said.into(),
            flow: Flow::End(end),
            guided: false,
        }
    }
}

/// What the model hears when its first question is held.
fn held(question: &str) -> String {
    format!(
        "You were about to ask the person: \"{}\". It was not sent. Ask only for what only they can give: a preference, a fact you looked for and found nowhere, a choice where a wrong guess could be risky or hard to undo (who to message, which file to overwrite, a payment), or permission. Facts are yours to find: in the other windows, the person's own browser (signed in to their accounts), their mail, notes, contacts and files, or the web. How the app works, where things are and which control does what are yours to find out too: read the elements and text, look, scroll, open the menus or try a safe step. If only they can answer, ask again.",
        clip(question, 200)
    )
}

/// Attempts spend budget even when rejected. Only real driver results can be
/// reported to the user or satisfy a requested side effect.
#[derive(Default)]
struct ActionLog {
    attempts: usize,
    last: Option<StepOutcome>,
    unresolved: Option<Verb>,
    /// The unresolved step is a write that may have landed in part.
    partial: bool,
    wrote: bool,
    saved: bool,
}

/// How far a failed attempt got.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sent {
    /// It may have reached the app.
    Maybe,
    /// It failed before anything reached the app: a failed step, with nothing landed.
    Nothing,
    /// It was refused before it was tried: nothing to resolve.
    Refused,
}

impl Sent {
    fn of(refused: bool, unsent: bool) -> Self {
        if refused {
            Sent::Refused
        } else if unsent {
            Sent::Nothing
        } else {
            Sent::Maybe
        }
    }
}

impl ActionLog {
    fn record(&mut self, out: &StepOutcome) {
        if matches!(out, StepOutcome::Done { .. } | StepOutcome::WouldDo { .. }) {
            self.last = Some(out.clone());
        }
    }

    fn observe(&mut self, act: &Act, ok: bool, delivered: Option<StepOutcome>, sent: Sent) {
        if !ok {
            // A write that may have landed in part stays the step to resolve.
            if sent != Sent::Refused && !self.partial {
                self.unresolved = Some(act.verb);
                self.partial = act.verb == Verb::Type && sent == Sent::Maybe;
            }
            return;
        }
        let Some(out) = delivered else { return };
        self.record(&out);
        let StepOutcome::Done { label, .. } = &out else {
            return;
        };
        if matches!(act.verb, Verb::Type | Verb::Set) {
            self.wrote = true;
            self.saved = false;
        }
        self.saved |= saves(act, label);
        // Looking, waiting, navigating and scrolling cannot fix a rejected write.
        // A menu command can, for example, recover via its exact shortcut.
        let resolved = match self.unresolved {
            Some(Verb::Type) if self.partial => act.verb == Verb::Type,
            Some(Verb::Open) => act.verb == Verb::Open,
            Some(Verb::Scroll) => act.verb == Verb::Scroll,
            // A page that did not open: any real step after it is another route.
            Some(Verb::Go) => !matches!(act.verb, Verb::Wait | Verb::Look | Verb::Scroll),
            // A press that failed, then the page it led to opened by its address: another route.
            Some(Verb::Click | Verb::Select) if act.verb == Verb::Go => true,
            _ => !matches!(
                act.verb,
                Verb::Wait | Verb::Look | Verb::Think | Verb::Scroll | Verb::Open | Verb::Go
            ),
        };
        if resolved {
            self.unresolved = None;
            self.partial = false;
        }
    }
}

fn saves(act: &Act, label: &str) -> bool {
    match act.verb {
        Verb::Key => act
            .keys
            .as_deref()
            .is_some_and(|k| k.eq_ignore_ascii_case("cmd+s")),
        Verb::Menu => act
            .path
            .as_ref()
            .and_then(|p| p.last())
            .is_some_and(|label| label.eq_ignore_ascii_case("save")),
        Verb::Click => press_of(act).is_none() && label.eq_ignore_ascii_case("save"),
        _ => false,
    }
}

#[derive(Default)]
struct Required {
    write: bool,
    save: bool,
    answer: bool,
    after_save: Option<String>,
}

impl Required {
    fn for_goal(goal: &Goal, launch: Option<&Launch>) -> Self {
        let words = said_words(launch.map_or(&goal.text, |l| &l.follow_up));
        let w = unled(&words);
        if is_question(w) || launch.is_some_and(|l| matches!(l.pending, FollowUp::Answer)) {
            return Self {
                answer: true,
                ..Self::default()
            };
        }
        let write = w.iter().enumerate().any(|(i, word)| {
            let starts = i == 0 || matches!(w[i - 1].as_str(), "then" | "and");
            starts
                && matches!(
                    word.as_str(),
                    "type" | "write" | "jot" | "compose" | "draft" | "append"
                )
        }) || (wants_fresh_note(goal)
            && w.iter().any(|s| {
                matches!(
                    s.as_str(),
                    "with" | "containing" | "saying" | "titled" | "called"
                )
            }));
        let after_save = launch_after_save(&goal.text).map(|job| job.name);
        let write = write
            || (after_save.is_some()
                && w.first()
                    .is_some_and(|verb| matches!(verb.as_str(), "add" | "put" | "insert"))
                && w.iter().any(|word| {
                    matches!(
                        word.as_str(),
                        "text"
                            | "line"
                            | "paragraph"
                            | "word"
                            | "list"
                            | "doc"
                            | "document"
                            | "note"
                    )
                }));
        let words = w.join(" ");
        let save = after_save.is_some()
            || [" and save", " then save", " and save it", " then save it"]
                .iter()
                .any(|suffix| words.ends_with(suffix));
        Self {
            write,
            save,
            answer: false,
            after_save,
        }
    }

    /// What the goal asks for once the user added words while the loop worked. Text and a save
    /// are read from the goal as it reads now, so the newest words decide what a closing "and
    /// save it" asks for, and an added "and type …" asks for text. Whether it asks a question,
    /// and which app opens after the save (and whether it already did), stay as the first words
    /// set them.
    fn now(&self, goal: &Goal, launch: Option<&Launch>) -> Self {
        let now = Self::for_goal(goal, launch);
        Self {
            write: now.write,
            save: now.save || self.after_save.is_some(),
            answer: self.answer,
            after_save: self.after_save.clone(),
        }
    }

    fn final_app(&self, app: &String) -> bool {
        self.after_save
            .as_ref()
            .is_some_and(|name| step::names_an_app(std::slice::from_ref(app), name))
    }
}

/// What a batch carries from one action to the next.
#[derive(Default)]
struct Scratch {
    /// The presses that changed nothing, each with the batch that planned it (the latest
    /// [`MAX_UNCHANGED`]). A driver receipt is not evidence that pressing the same control
    /// again is useful: a later turn that picks it on the same screen would undo or redo it
    /// blindly, so it goes by the person's mouse instead, on their yes. A repeat planned in the
    /// same batch is meant. Bind this to observed state, not model numbers.
    unchanged_click: Vec<(wingsuit_proto::screen::WindowRef, u64, Selector, usize)>,
    /// Counts the batches, so a press's guard binds only the turns after it.
    batch: usize,
    /// Other apps' windows as last read ([`elsewhere`]): the turn's, then after each press
    /// checked against it.
    elsewhere: Option<u64>,
    /// Receipt for just this attempt, consumed before the next step begins.
    delivered: Option<StepOutcome>,
    /// This attempt was refused before anything reached the app, so it changed nothing and
    /// leaves no step unverified. Consumed with `delivered`.
    refused: bool,
    /// This attempt failed before anything reached the app (its target changed, the loop
    /// detector held it, the app took nothing in the background): a failed step, but no write
    /// that may have landed in part. Consumed with `delivered`.
    unsent: bool,
    /// What a `look` saw, for the next observation.
    looked: Option<String>,
    /// The model looked at this window's pixels: from then on every turn shows it a fresh
    /// picture, so it never spends a turn only to look again.
    pictures: bool,
    /// This turn's picture, for a click at a spot in it.
    picture: Option<Picture>,
    /// The last step was a setback: the next observation shows more of the window.
    widen: bool,
    /// A risky or confirmed action whose check could not tell.
    cant_tell: Option<String>,
    /// The text field this batch last clicked or typed into: where a `type` with no number goes.
    field: Option<u32>,
    /// The element (snapshot index) under the spot this batch last clicked, when that click came
    /// after any numbered field: the keyboard went there, so a `type` with no number goes there.
    spot: Option<u32>,
    /// A rejected write must not be followed by "done" until the new note was filled.
    note_write_blocked: bool,
    /// Only used in memory to compare the next observation with our own write.
    note_write: Option<(wingsuit_proto::screen::WindowRef, String)>,
    /// The page a `go` just opened and verified: the loop works on it from the next turn.
    went: Option<WebRequest>,
    /// The window whose page the user let this goal click with their own mouse.
    pointer: Option<wingsuit_proto::screen::WindowRef>,
    /// The window the loop already asked about the mouse: it asks once per goal.
    pointer_asked: Option<wingsuit_proto::screen::WindowRef>,
    /// The window whose last action was a click with the person's mouse, or keys after one,
    /// and the click's point (screen points): text and keys go to what it focused, in front.
    front_keys: Option<(wingsuit_proto::screen::WindowRef, (f64, f64))>,
    /// The window where a press planned without a picture changed nothing, even clicked at its
    /// point: the next turn looked before anyone was asked for the mouse.
    pointer_looked: Option<wingsuit_proto::screen::WindowRef>,
    /// The window whose page ignored a press and took a background click at the point: the rest
    /// of the goal clicks it there.
    point_lands: Option<wingsuit_proto::screen::WindowRef>,
    /// The page controls this batch clicked (window, whole-point frame, batch): the batch has
    /// changed the page it planned on, so a control is found again where it was.
    touched: Vec<(wingsuit_proto::screen::WindowRef, [i64; 4], usize)>,
    /// The same action already met the same screen once too often in this run: the next time
    /// ends it.
    looped: bool,
    /// A step of this batch wrote text (type, set, a key): the turn's field values are out of
    /// date.
    wrote: bool,
    /// The field (snapshot index) whose caret this batch put right before a line break: text
    /// typed there needs no new line of its own at its end.
    break_after: Option<u32>,
    /// This attempt reached the step that acts on the app. One turned down before it (no field
    /// with the focus, a password, a number not in the list) sent nothing. Consumed with
    /// `delivered`.
    tried: bool,
}

/// A request to make a separate note or list gives no permission to append to the
/// note that happened to be selected. Editing "this note" stays on the usual path.
fn wants_fresh_note(goal: &Goal) -> bool {
    let words = said_words(&goal.text);
    if [
        "this note",
        "current note",
        "existing note",
        "selected note",
    ]
    .iter()
    .any(|target| holds(&words, target))
    {
        return false;
    }
    [
        "new note",
        "new list",
        "make a note",
        "write a note",
        "create a note",
        "make a list",
        "create a list",
        "jot down a note",
    ]
    .iter()
    .any(|p| holds(&words, p))
        || (["jot down a", "make a", "create a", "write a"]
            .iter()
            .any(|p| holds(&words, p))
            && words.iter().any(|w| w == "list"))
}

// Notes swaps the editor contents in place. The window id alone cannot tell us
// whether the new note is ready or which element number is its blank body.
fn starts_note(act: &Act, obs: &Observed) -> bool {
    obs.snap.info.bundle_id == "com.apple.Notes"
        && match act.verb {
            Verb::Menu => act
                .path
                .as_ref()
                .and_then(|p| p.last())
                .is_some_and(|s| s == "New Note"),
            Verb::Key => act
                .keys
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("cmd+n")),
            Verb::Click => act
                .n
                .and_then(|n| element(obs, n))
                .is_some_and(|e| e.label == "New Note"),
            _ => false,
        }
}

const NOTE_VERIFIED: &str = "The text is verified in the new note. Do not recreate it or type again. Finish if nothing else remains.";
const FRESH_NOTE: &str = "Protect the existing note. Choose File > New Note first, then check for a blank body before typing.";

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

/// Whether `e` is a multi-line text area.
fn is_text_area(e: &Element) -> bool {
    let role: String = e
        .role
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    role == "axtextarea" || role == "textarea"
}

/// Whether `e` is a document's body: a text area that fills much of `win` (TextEdit, a code
/// editor, Mail's compose body), in any app. A small text area is a composer, as in a chat.
fn is_document_body(win: &WindowInfo, e: &Element) -> bool {
    is_text_area(e) && win.frame.h > 0.0 && e.frame.h >= win.frame.h * 0.4
}

/// Whether `keys` is a Return or Enter with no modifier.
fn is_bare_return(keys: &str) -> bool {
    matches!(
        keys.trim().to_lowercase().as_str(),
        "return" | "enter" | "↩" | "⏎" | "⌤" | "kp_enter" | "keypad_enter"
    )
}

/// Whether a Return the loop chose (a key, or a new line in typed text) may send what is in
/// `field`: anywhere but a document's body. In a chat or compose field Return sends, so it
/// counts down like a Send.
fn return_may_send(win: &WindowInfo, field: Option<&Element>) -> bool {
    !field.is_some_and(|e| is_document_body(win, e))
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
        Verb::Wait | Verb::Look | Verb::Think | Verb::Size | Verb::Leave | Verb::Close => None,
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

/// Guards outside the step pipeline have no step to display their refusal.
fn blocked_end(ctx: &AgentCtx, text: impl Into<String>) -> DriveEnd {
    let text = text.into();
    ctx.ui.send(CoreMsg::Bar(bar_problem(&ctx.name, &text)));
    DriveEnd::Ended(StepOutcome::Blocked(text))
}

/// A listed text field that holds the words a select asked for in another field, or holds them
/// written another way: its number, and the words as it spells them.
struct Holder<'a> {
    n: u32,
    field: &'a Element,
    spelled: String,
    /// Spelled otherwise than asked (another case).
    cased: bool,
}

impl Holder<'_> {
    /// The way on, for a select that found nothing in `asked`.
    fn said(&self, obs: &Observed, asked: &Element) -> String {
        let label = clip(&self.field.label, 40);
        let named = if label.is_empty() {
            format!("{}", self.n)
        } else {
            format!("{} \"{label}\"", self.n)
        };
        let spelled = clip(&self.spelled, 40);
        if self.field.idx == asked.idx {
            return format!("that field holds it as \"{spelled}\": select that");
        }
        let asked_n = obs
            .list
            .items
            .iter()
            .find(|c| c.element_idx == asked.idx)
            .map_or_else(|| "that field".to_string(), |c| c.n.to_string());
        if !self.cased {
            format!("that text is not in {asked_n}; {named} holds it: select it there")
        } else {
            format!(
                "that text is not in {asked_n}; {named} holds it as \"{spelled}\": select that there"
            )
        }
    }
}

/// The field a select's words are in: the field asked for when only their case differs, else
/// the first other listed text field that holds them (exactly first). Never a password field.
fn field_holding<'a>(obs: &'a Observed, asked: &Element, text: &str) -> Option<Holder<'a>> {
    let fields = obs.list.items.iter().filter_map(|c| {
        let e = obs.snap.elements.iter().find(|e| e.idx == c.element_idx)?;
        (!e.secure && commit::is_text_role(&e.role)).then_some((c.n, e))
    });
    let fields: Vec<(u32, &Element)> = fields.collect();
    let value = |e: &Element| e.value.clone().unwrap_or_default();
    // The words in this field, ignoring case and any space or line end around them that the
    // field lacks ("cherry " where the word ends its line): as the field spells them.
    let cased = |v: &str| -> Option<String> {
        let find = |t: &str| {
            let (v, t) = (v.as_bytes(), t.as_bytes());
            if t.is_empty() || t.len() > v.len() {
                return None;
            }
            let at = v.windows(t.len()).position(|w| w.eq_ignore_ascii_case(t))?;
            std::str::from_utf8(&v[at..at + t.len()])
                .ok()
                .map(str::to_string)
        };
        find(text).or_else(|| (text.trim() != text).then(|| find(text.trim())).flatten())
    };
    if let Some((n, e)) = fields.iter().find(|(_, e)| e.idx == asked.idx)
        && let Some(spelled) = cased(&value(e))
    {
        return Some(Holder {
            n: *n,
            field: e,
            spelled,
            cased: true,
        });
    }
    let others = || fields.iter().filter(|(_, e)| e.idx != asked.idx);
    if let Some((n, e)) = others().find(|(_, e)| value(e).contains(text)) {
        return Some(Holder {
            n: *n,
            field: e,
            spelled: text.to_string(),
            cased: false,
        });
    }
    others().find_map(|(n, e)| {
        cased(&value(e)).map(|spelled| Holder {
            n: *n,
            field: e,
            spelled,
            cased: true,
        })
    })
}

/// A menu action that names no command.
const MENU_NEEDS_PATH: &str = "it needs the path: the command's menu and name exactly as listed under menus, like [\"Edit\", \"Copy\"]. A shortcut is pressed with key";

/// A batch as what it does: each numbered action by the element it targets, since a number
/// names a different element on another screen.
fn batch_key(obs: &Observed, actions: &[Act]) -> String {
    actions
        .iter()
        .map(|a| match a.n.and_then(|n| element(obs, n)) {
            Some(e) => {
                let act = Act {
                    n: None,
                    ..a.clone()
                };
                format!("{act:?} on {} {:?} {}", e.role, e.label, e.path)
            }
            None => format!("{a:?}"),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The element candidate `n` stands for.
fn element(obs: &Observed, n: u32) -> Option<&Element> {
    let c = obs.list.by_n(n)?;
    obs.snap.elements.iter().find(|e| e.idx == c.element_idx)
}

/// Marks the elements and `<text>` lines a turn's `show` names, where the user can see them.
/// Numbers that are not in this turn's lists are dropped; with none left, nothing is drawn.
/// The window is read again first: what the model read can change while it answers (a dialog
/// opens, the page scrolls), and then the mark could land on the wrong thing.
async fn show_turn(
    ctx: &AgentCtx,
    obs: &Observed,
    win: &WindowInfo,
    show: Option<&show::Show>,
    utterance: u64,
) {
    let Some(show) = show else { return };
    let elements = show
        .n
        .iter()
        .filter_map(|&n| element(obs, n))
        .map(|e| e.frame);
    let lines = show.t.iter().filter_map(|&t| {
        obs.text_frames
            .iter()
            .find(|(n, _)| *n == t)
            .map(|(_, f)| *f)
    });
    let frames: Vec<_> = elements.chain(lines).collect();
    let Some(rect) = show::union(&frames) else {
        return;
    };
    let Ok(now) = read_window(ctx, win, obs.page).await else {
        return;
    };
    if !show::unchanged(&obs.snap, &now, &rect) {
        return;
    }
    show::draw(ctx, win, &frames, show.text.as_deref(), utterance).await;
}

/// Recognize the intended operation at its source. Only fixed labels cross
/// into shared progress. The actual keys and menu paths stay in history.
fn progress_action(
    act: &Act,
    obs: &Observed,
    win: &WindowInfo,
    on_page: bool,
) -> Option<&'static str> {
    let target = act.n.and_then(|n| element(obs, n));
    let label = target.map_or("", |e| e.label.as_str());
    if saves(act, label) {
        return Some("Save the document");
    }
    // A web page's words are untrusted: its actions get the web vocabulary, never its labels.
    if on_page {
        match act.verb {
            Verb::Click | Verb::Select if target.is_some_and(|e| e.role == "AXLink") => {
                return Some("Click a link");
            }
            Verb::Click | Verb::Select => return Some("Click a page control"),
            Verb::Type => return Some("Type into the page"),
            Verb::Scroll => return Some("Scroll the page"),
            Verb::Wait => return Some("Wait for the page"),
            Verb::Close => return Some("Close the pop-up"),
            _ => {}
        }
    }
    let document = obs.snap.elements.iter().any(|e| is_document_body(win, e));
    let browser = web::Browser::from_bundle_id(&win.bundle_id).is_some();
    let close = || {
        if browser {
            "Close the tab"
        } else if document {
            "Close the document"
        } else {
            "Close the window"
        }
    };
    let item = match act.verb {
        Verb::Open => return Some("Open the app"),
        Verb::Go => return Some("Open the page"),
        Verb::Key => match act.keys.as_deref()?.to_ascii_lowercase().as_str() {
            "cmd+w" | "command+w" | "⌘w" => return Some(close()),
            "cmd+q" | "command+q" | "⌘q" => return Some("Quit the app"),
            _ => return None,
        },
        Verb::Menu => act.path.as_ref()?.last()?.as_str(),
        Verb::Click => label,
        _ => return None,
    };
    match item.trim().to_ascii_lowercase().as_str() {
        "close" if act.verb == Verb::Menu => Some(close()),
        "close document" => Some("Close the document"),
        "close window" => Some("Close the window"),
        "close tab" => Some("Close the tab"),
        _ => None,
    }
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
        Verb::Set => match label(act.n) {
            Some(l) => format!("{l} to {typed}"),
            None => typed.clone(),
        },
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
        Verb::Size => act.n.map(|n| format!("{n} pt")).unwrap_or_default(),
        Verb::Drag => match (label(act.n), label(act.to)) {
            (Some(from), Some(to)) => format!("{from} onto {to}"),
            (from, _) => from.unwrap_or_default(),
        },
        Verb::Wait | Verb::Look | Verb::Think | Verb::Leave | Verb::Close | Verb::Files => {
            String::new()
        }
        // The site, not the whole address: the line is shown, and paths can be private.
        Verb::Go => act
            .url
            .as_deref()
            .and_then(web::agent_address)
            .map(|page| page.host().to_owned())
            .unwrap_or_default(),
    };
    // A click with `how` is named for its press, in the panel and in the history alike.
    let pressed = press_of(act).map(|press| match press {
        Press::Double => "double-click",
        Press::Right => "right-click",
        Press::Cmd => "cmd-click",
        Press::Shift => "shift-click",
    });
    let verb = pressed.unwrap_or(match act.verb {
        Verb::Key => "press",
        Verb::Menu => "choose",
        Verb::Go => "open",
        v => v.as_str(),
    });
    let line = copy::drive_line(verb, &what);
    let mut hist = pressed.unwrap_or(act.verb.as_str()).to_string();
    // The words a select chose in a field, or it reads like the whole field.
    if act.verb == Verb::Select
        && let Some(words) = act.text.as_deref().filter(|t| !t.trim().is_empty())
    {
        if let Some(spot) = act
            .caret
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        {
            hist.push_str(&format!(" caret {spot}"));
        }
        hist.push_str(&format!(" \"{}\" in", clip(words, 40)));
    }
    if let Some(n) = act.n {
        hist.push_str(&format!(" {n}"));
    }
    match act.verb {
        Verb::Click | Verb::Select | Verb::Scroll => {
            if let Some(l) = label(act.n) {
                hist.push_str(&format!(" \"{l}\""));
            }
        }
        Verb::Set => {
            if let Some(l) = label(act.n) {
                hist.push_str(&format!(" \"{l}\""));
            }
            hist.push_str(&format!(" to {typed}"));
        }
        Verb::Drag => {
            if let Some(l) = label(act.n) {
                hist.push_str(&format!(" \"{l}\""));
            }
            if let Some(to) = act.to {
                hist.push_str(&format!(" onto {to}"));
                if let Some(l) = label(act.to) {
                    hist.push_str(&format!(" \"{l}\""));
                }
            }
            if let (Some([x, y]), Some([tx, ty])) = (act.at, act.to_at) {
                hist.push_str(&format!(" from [{x}, {y}] to [{tx}, {ty}]"));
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
        let ws = ctx.driver.visible_windows().await.unwrap_or_default();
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

/// An app that runs with no window open: the stand-in `open_app` returns for it (window 0).
fn windowless(win: &WindowInfo) -> bool {
    win.win.window_id == 0 && win.win.pid > 0
}

/// A titled window the app of `win` opened since `known` was taken, front-most first. `known`
/// then holds every window listed now. Untitled ones are pop-ups and suggestion lists, never
/// followed; another app's windows are not this app's doing.
async fn opened_window(
    ctx: &AgentCtx,
    win: &WindowInfo,
    known: &mut HashSet<WindowRef>,
) -> Option<WindowInfo> {
    if windowless(win) {
        return None;
    }
    let ws = ctx.driver.visible_windows().await.ok()?;
    let opened = ws
        .iter()
        .find(|w| {
            w.on_screen
                && w.win.pid == win.win.pid
                && w.win != win.win
                && !w.title.trim().is_empty()
                && !known.contains(&w.win)
        })
        .cloned();
    known.extend(ws.iter().map(|w| w.win));
    opened
}

/// How many times a pinned page that shows no document is looked at again: the first look only
/// gives a page still loading a moment, each later one reloads the tab first.
const PAGE_LOOKS: u32 = 3;
/// How long a lost page is given before it is looked at again: after a plain wait, after a reload.
const PAGE_SETTLE: Duration = Duration::from_millis(1500);
const PAGE_RELOAD_WAIT: Duration = Duration::from_millis(3000);

/// Whether `win` itself, on screen, shows no page at all: its bars but no document. The title is
/// not asked: a crashed tab can take the browser's own.
fn lost_document(snap: &wingsuit_proto::screen::WindowSnapshot, win: &WindowInfo) -> bool {
    let mut seen = win.clone();
    seen.title.clone_from(&snap.info.title);
    web::checked_address(snap, &seen) == Err("document_missing")
}

/// The browser's own tab buttons in a window: radio buttons outside any page. A step that adds
/// one opened a tab.
fn tab_buttons(snap: &wingsuit_proto::screen::WindowSnapshot) -> usize {
    snap.elements
        .iter()
        .filter(|e| e.role == "AXRadioButton" && !e.path.split('/').any(|p| p == "AXWebArea"))
        .count()
}

/// Why the pinned page is not in front after a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageGone {
    /// The window shows its bars but no document: the tab crashed (or is still loading).
    Blank,
    /// The step opened a new tab, in front, on another site. `before` is how many tabs the
    /// window had when the step ran.
    NewTab { before: usize },
}

/// What became of a pinned page that was not in front after a step.
enum LostPage {
    /// It shows again, on its own site; `note` tells the agent what was done to bring it back.
    Back {
        obs: Box<Observed>,
        note: Option<&'static str>,
    },
    /// It never came back: why the run ends.
    Gone(&'static str),
    /// The user took the window back while it was looked at: the loop reads it again.
    Paused,
}

/// The pinned page as one more look finds it.
struct Looked {
    obs: Observed,
    /// The requested site is in front again.
    back: bool,
}

/// A step can leave the pinned page out of view without the agent moving it anywhere it meant
/// to go. A tab crashed under it: the window keeps its bars and title but shows no document
/// (Dia's "This tab needs to reload" after a page changed its route in the background); nothing
/// on such a page can be lost, so it gets a moment, then the browser's reload chord. A link
/// opened another site in a new tab: it gets a moment (a new tab on the same site is followed),
/// then the tab the step opened is closed, which brings back the tab that opened it. Every key
/// goes to the window in the background, a bounded number of times, and a page on the same site
/// is pinned again, as a move within the site is.
#[allow(clippy::too_many_arguments)]
async fn recover_page(
    ctx: &AgentCtx,
    ticket: &observation::Ticket,
    win: &mut WindowInfo,
    goal: &Goal,
    target: &mut WebRequest,
    (scope, wide, read_screen): (Scope, bool, bool),
    gone: PageGone,
) -> Result<LostPage, DriveEnd> {
    let (looks, keys, cause) = match gone {
        PageGone::Blank => (PAGE_LOOKS, "cmd+r", "blank"),
        PageGone::NewTab { .. } => (2, "cmd+w", "new_tab"),
    };
    let mut seen: Option<Observed> = None;
    for attempt in 0..looks {
        if attempt > 0 {
            if !ticket.current(ctx)? {
                return Ok(LostPage::Paused);
            }
            // Only the tab the step opened is closed: it must still be in front, on another
            // site, with the window's tab count still above what it was.
            if let PageGone::NewTab { before } = gone
                && !seen.as_ref().is_some_and(|obs| {
                    obs.snap.info.win == win.win && tab_buttons(&obs.snap) > before
                })
            {
                break;
            }
            // A key that failed shows on the next look as a page still gone.
            let _ = ctx.driver.press_keys(&ctx.session, win.win, keys).await;
        }
        let wait = if attempt == 0 || gone != PageGone::Blank {
            PAGE_SETTLE
        } else {
            PAGE_RELOAD_WAIT
        };
        let looked = match look_again(
            ctx,
            ticket,
            win,
            goal,
            target,
            (scope, wide, read_screen),
            wait,
        )
        .await?
        {
            Ok(looked) => looked,
            Err(lost) => return Ok(lost),
        };
        ctx.tracer.mark(
            names::DRIVE_PAGE_RECOVER,
            Some(goal.utterance),
            Some(&ctx.name),
            json!({"cause": cause, "attempt": attempt, "back": looked.back}),
        );
        if looked.back {
            let note = match gone {
                _ if attempt == 0 => None,
                PageGone::Blank => Some(copy::DRIVE_PAGE_RELOADED),
                PageGone::NewTab { .. } => Some(copy::DRIVE_TAB_CLOSED),
            };
            return Ok(LostPage::Back {
                obs: Box::new(looked.obs),
                note,
            });
        }
        // A blank page that shows something else now (another site, a prompt) is no lost page.
        if gone == PageGone::Blank && !lost_document(&looked.obs.snap, win) {
            return Ok(LostPage::Gone(copy::DRIVE_PAGE_CHANGED));
        }
        seen = Some(looked.obs);
    }
    Ok(LostPage::Gone(match gone {
        PageGone::Blank => copy::DRIVE_PAGE_LOST,
        PageGone::NewTab { .. } => copy::DRIVE_PAGE_CHANGED,
    }))
}

/// One more look at the pinned page's window after `wait`. The window's title follows the page
/// it shows, and a page on the same site is pinned again.
async fn look_again(
    ctx: &AgentCtx,
    ticket: &observation::Ticket,
    win: &mut WindowInfo,
    goal: &Goal,
    target: &mut WebRequest,
    (scope, wide, read_screen): (Scope, bool, bool),
    wait: Duration,
) -> Result<Result<Looked, LostPage>, DriveEnd> {
    tokio::time::sleep(wait).await;
    let read = observe(ctx, win, goal, None, scope, wide, read_screen);
    let obs = match ticket.read_only(ctx, read).await? {
        Some(Ok(obs)) => obs,
        Some(Err(_)) => return Ok(Err(LostPage::Gone(copy::DRIVE_PAGE_CHANGED))),
        None => return Ok(Err(LostPage::Paused)),
    };
    if obs.snap.info.win == win.win && obs.snap.info.bundle_id == win.bundle_id {
        win.title.clone_from(&obs.snap.info.title);
    }
    if let Some(address) = web::https_address(&obs.snap, win)
        && let Some((host, _)) = web::https_parts(&target.url)
        && let Some((actual, _)) = web::https_parts(address)
        && host.eq_ignore_ascii_case(actual)
    {
        target.url = address.to_owned();
    }
    let back = target.loaded_address(&obs.snap, win).is_some();
    Ok(Ok(Looked { obs, back }))
}

/// When `win` is no longer listed (closed by an action, the app or the user): the app's
/// front-most other titled window on screen, where the loop goes on.
async fn after_close(ctx: &AgentCtx, win: &WindowInfo) -> Option<WindowInfo> {
    if windowless(win) {
        return None;
    }
    let ws = ctx.driver.list_windows().await.ok()?;
    if ws.iter().any(|w| w.win == win.win) {
        return None;
    }
    ws.into_iter()
        .find(|w| w.on_screen && w.win.pid == win.win.pid && !w.title.trim().is_empty())
}

/// The loop moves into `next`, a window of the app it drives, with the checks any window gets:
/// a private app or a private browser window ends the run.
async fn move_into(
    ctx: &AgentCtx,
    win: &mut WindowInfo,
    next: WindowInfo,
    host: &dyn DriveHost,
) -> Result<(), DriveEnd> {
    if !ctx.cfg.blackout_list().allows(&next.bundle_id) {
        return Err(blocked_end(ctx, copy::drive_blackout(&next.app_name)));
    }
    if web::private_browser_window(&next) {
        return Err(blocked_end(ctx, copy::PRIVATE_WINDOW));
    }
    if !host.enter(&next).await {
        return Err(DriveEnd::Cancelled);
    }
    *win = next;
    Ok(())
}

/// A menu command of an app with no window open, pressed in the background by its process,
/// then the window it made: the loop goes on in that window.
async fn windowless_menu(
    ctx: &AgentCtx,
    win: &mut WindowInfo,
    path: &[String],
    host: &dyn DriveHost,
) -> Did {
    if let Err(e) = ctx.driver.press_menu(&ctx.session, win.win, path).await {
        return Did::failed(e.to_string());
    }
    let pid = win.win.pid;
    let until = Instant::now() + OPEN_WAIT;
    let next = loop {
        let ws = ctx.driver.visible_windows().await.unwrap_or_default();
        let mine: Vec<&WindowInfo> = ws
            .iter()
            .filter(|w| w.on_screen && w.win.pid == pid)
            .collect();
        if let Some(w) = mine.iter().find(|w| w.focused).or(mine.first()) {
            break (*w).clone();
        }
        if Instant::now() >= until || ctx.cancel.is_cancelled() {
            return Did::failed(format!(
                "pressed {}, but {} still shows no window",
                path.join(" > "),
                win.app_name
            ));
        }
        sleep(OPEN_POLL).await;
    };
    if !ctx.cfg.blackout_list().allows(&next.bundle_id) {
        return Did::end(
            false,
            "stopped: that app is private",
            blocked_end(ctx, copy::drive_blackout(&next.app_name)),
        );
    }
    if web::private_browser_window(&next) {
        return Did::end(
            false,
            "stopped: that window is private",
            blocked_end(ctx, copy::PRIVATE_WINDOW),
        );
    }
    if !host.enter(&next).await {
        return Did::end(false, "stopped", DriveEnd::Cancelled);
    }
    *win = next;
    Did {
        ok: true,
        said: format!(
            "done: {} opened a window, \"{}\"; the next turn shows it",
            win.app_name,
            clip(&win.title, 60)
        ),
        flow: Flow::Look,
        guided: false,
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

/// The `size` tool as an action: a refusal fails the action with its reason, so the next turn
/// reads why and chooses again; only a stop or an ask from the user ends the run.
async fn size_one(
    ctx: &AgentCtx,
    win: &WindowInfo,
    goal: &Goal,
    host: &dyn DriveHost,
    actions: &mut ActionLog,
    ends: &Deadline<'_>,
    act: &Act,
) -> Did {
    match format::set_size(ctx, win, goal, host, actions, ends, act.n).await {
        DriveEnd::Done { answer } => Did::ok(answer.unwrap_or_else(|| "done".into())),
        DriveEnd::Stopped(why) => Did::failed(why),
        end => Did::end(false, "stopped", end),
    }
}

/// `go`: open a web address in the background, the way the web rule does, and work on that
/// page from the next turn. The page is checked like any window before anything is read.
async fn go(
    ctx: &AgentCtx,
    llm: &LlmRouter,
    win: &mut WindowInfo,
    goal: &Goal,
    act: &Act,
    host: &dyn DriveHost,
    scratch: &mut Scratch,
) -> Did {
    let Some(mut asked) = act.url.as_deref().and_then(web::agent_address) else {
        return Did::failed("it needs one https web address, with no password or code in it");
    };
    // The page opens in the one browser the person's words name, else the one the model named,
    // else the person's own (the default), where they are signed in: never in another browser
    // only because the agent was in it.
    let named = act.app.as_deref().map(str::trim).filter(|a| !a.is_empty());
    let model = match named {
        Some(app) => match web::Browser::named(app) {
            Some(browser) => Some(browser),
            None => return Did::failed(copy::GO_UNKNOWN_BROWSER),
        },
        None => None,
    };
    asked.browser = goal_browser(&goal.text).or(model);
    // On this Mac alone, an address of the agent's own choosing could carry what it read on
    // screen to a site the person never named.
    if !llm.uses_cloud() && !web::names_site(&goal.text, &asked.url) {
        return Did::failed(copy::GO_NAMED_SITES);
    }
    if ctx
        .typed_secrets()
        .iter()
        .any(|secret| !secret.is_empty() && asked.url.contains(secret.as_str()))
    {
        return Did::failed(copy::DRIVE_NO_PASSWORDS);
    }
    let (next, address) = match host.go(&asked).await {
        Ok(found) => found,
        Err(StepOutcome::Cancelled) => return Did::end(false, "stopped", DriveEnd::Cancelled),
        Err(out @ StepOutcome::WouldDo { .. }) => {
            scratch.delivered = Some(out);
            return Did::ok("done (a dry run: nothing opened)");
        }
        Err(StepOutcome::Failed(why)) => return Did::failed(why),
        Err(out) => return Did::end(false, "stopped", DriveEnd::Ended(out)),
    };
    if !ctx.cfg.blackout_list().allows(&next.bundle_id) {
        return Did::end(
            false,
            "stopped: that browser is private",
            blocked_end(ctx, copy::drive_blackout(&next.app_name)),
        );
    }
    if web::private_browser_window(&next) {
        return Did::end(
            false,
            "stopped: that window is private",
            blocked_end(ctx, copy::PRIVATE_WINDOW),
        );
    }
    if !host.enter(&next).await {
        return Did::end(false, "stopped", DriveEnd::Cancelled);
    }
    *win = next;
    page_filled(ctx, win).await;
    scratch.delivered = Some(StepOutcome::Done {
        action: ActionKind::Open,
        label: asked.host().to_owned(),
        n: 0,
        changed: true,
    });
    let said = format!(
        "done: {address} is open in {} and checked. On the page use its numbered controls",
        win.app_name
    );
    scratch.went = Some(WebRequest {
        url: address,
        browser: web::Browser::from_bundle_id(&win.bundle_id),
    });
    Did {
        ok: true,
        said,
        flow: Flow::Look,
        guided: false,
    }
}

/// How long a page a go opened is given to show its controls, and how often it is read meanwhile.
const PAGE_FILL: Duration = Duration::from_secs(4);
const PAGE_FILL_POLL: Duration = Duration::from_millis(200);

/// Waits, a bounded time, until the page a go opened in `win` shows a control in its document:
/// its address is checked before its content has loaded, and a turn that reads it then sees
/// none and makes numbers up. A page that never shows one is read as it is.
async fn page_filled(ctx: &AgentCtx, win: &WindowInfo) {
    let started = Instant::now();
    loop {
        if let Ok(snap) = ctx.driver.snapshot(&ctx.session, win.win).await
            && sparse::actionable_count(&document_only(&snap)) > 0
        {
            return;
        }
        if started.elapsed() >= PAGE_FILL || ctx.cancel.is_cancelled() {
            return;
        }
        sleep(PAGE_FILL_POLL).await;
    }
}

/// What a `caret` other than "before" or "after" is told.
const CARET_SPOTS: &str = "caret is \"before\" or \"after\" the words: say which";

const HOW_PRESSES: &str =
    "how is \"double\" (to open it) or \"right\" (to show its menu): say which, or leave how out";

/// A right-click menu the app won't open in the background, and what works there instead.
const RIGHT_CLICK_REFUSED: &str = "this right-click menu won't open in the background. Its commands are almost always in the app's menu bar too (Edit, Format, File…), which works in the background: select the item or text, then use the menu by its path";
/// A double-click the app won't take in the background, and what does the same job there.
const DOUBLE_CLICK_REFUSED: &str = "the app doesn't take a double-click in the background. To pick a word or text, use select with its text; to open an item, select it, then use the app's menu bar (File > Open) or its key";

/// The press a `click` with `how` asks for: "double" opens the element, "right" shows its menu,
/// "cmd" adds it to the selection, "shift" extends the selection to it (the last two are not
/// offered to the model while a background press refuses them). `None` for anything else, or
/// for a plain click.
fn press_of(act: &Act) -> Option<Press> {
    if act.verb != Verb::Click {
        return None;
    }
    match act.how.as_deref().map(str::trim)? {
        how if how.eq_ignore_ascii_case("double") => Some(Press::Double),
        how if how.eq_ignore_ascii_case("right") => Some(Press::Right),
        how if how.eq_ignore_ascii_case("cmd") => Some(Press::Cmd),
        how if how.eq_ignore_ascii_case("shift") => Some(Press::Shift),
        _ => None,
    }
}

/// A drag with neither pair of ends.
const DRAG_ENDS: &str =
    "a drag takes n and to: the numbers of what to move and of where to drop it";
/// A drag from or onto a password field.
const NO_SECURE_DRAG: &str = "a password field is never dragged, nor anything dropped on one";
/// A drag the app takes only in front: the loop never borrows the screen for it.
const NO_BACKGROUND_DRAG: &str = "the app doesn't take a drag in the background. Try another way: a menu command, a shortcut, or cut and paste";
/// macOS holds a modifier key only for a click in front: the loop never borrows the screen for it.
const NO_BACKGROUND_MODIFIER: &str = "a cmd- or shift-click can't be done in the background. Choose the items another way: a menu command, keys, or one at a time";

/// Where a drag starts and where it lets go.
struct DragEnds {
    /// What is pressed: an element, or a spot with the label under it.
    from: Aim,
    label: String,
    /// The drop, in screen points.
    to: (f64, f64),
    /// The label of what it lands on, empty when nothing named is there.
    onto: String,
}

/// A drag's two ends: element `n` onto element `to`, from centre to centre, or spot `at` to spot
/// `to_at` in this turn's picture. Never from or onto a password field.
fn drag_ends(obs: &Observed, act: &Act, picture: Option<Picture>) -> Result<DragEnds, Did> {
    let secure = |el: &Element| verify::is_secure(el) || crate::plan::names_secret(&el.label);
    let by_n =
        |n: u32| element(obs, n).ok_or_else(|| Did::failed(format!("{n} is not in the list")));
    match (act.n, act.to, act.at, act.to_at) {
        (Some(n), Some(to), ..) => {
            let (el, onto) = (by_n(n)?, by_n(to)?);
            if secure(el) || secure(onto) {
                return Err(Did::failed(NO_SECURE_DRAG));
            }
            Ok(DragEnds {
                from: Aim::Element(Selector::within(&obs.snap, el)),
                label: el.label.clone(),
                to: onto.frame.center(),
                onto: onto.label.clone(),
            })
        }
        (None, None, Some(at), Some(to_at)) => {
            let Some(picture) = picture else {
                return Err(Did::failed(
                    "there is no picture this turn to drag in. Look first",
                ));
            };
            let point = |spot: [f64; 2]| {
                picture.point(spot).ok_or_else(|| {
                    Did::failed(format!(
                        "that spot is outside the picture, which is {}×{} pixels",
                        picture.size.0, picture.size.1
                    ))
                })
            };
            let (from, to) = (point(at)?, point(to_at)?);
            // What each spot is on, innermost first.
            let under = |(x, y): (f64, f64)| {
                obs.snap
                    .elements
                    .iter()
                    .rev()
                    .find(|e| e.frame.contains(x, y))
            };
            if [under(from), under(to)].into_iter().flatten().any(secure) {
                return Err(Did::failed(NO_SECURE_DRAG));
            }
            let label = |e: Option<&Element>| {
                e.map(|e| e.label.trim().to_owned())
                    .filter(|label| !label.is_empty())
            };
            let from_label = label(under(from)).unwrap_or_else(|| "a spot".into());
            Ok(DragEnds {
                from: Aim::Point(from.0, from.1, Some(from_label.clone())),
                label: from_label,
                to,
                onto: label(under(to)).unwrap_or_default(),
            })
        }
        _ => Err(Did::guided(DRAG_ENDS)),
    }
}

/// The words `el` holds now, read again: after this batch typed, the turn's are out of date.
async fn field_now(ctx: &AgentCtx, win: &WindowInfo, el: &Element) -> Option<String> {
    let snap = ctx.driver.snapshot(&ctx.session, win.win).await.ok()?;
    snap.elements
        .iter()
        .find(|e| e.role == el.role && e.path == el.path)
        .or_else(|| {
            snap.elements
                .iter()
                .find(|e| e.role == el.role && e.idx == el.idx)
        })
        .and_then(|e| e.value.clone())
}

/// The one browser the person's words name ("look it up in Safari"), if they name exactly one:
/// by its name written as a name (Edge, not "the edge of"), or its full application name.
fn goal_browser(said: &str) -> Option<web::Browser> {
    let words: Vec<&str> = said
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let lower: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let full = |app: &str| {
        let app: Vec<String> = app.split(' ').map(str::to_lowercase).collect();
        lower.windows(app.len()).any(|w| w == app.as_slice())
    };
    let mut named = web::Browser::ALL
        .into_iter()
        .filter(|b| words.contains(&b.name()) || (b.app() != b.name() && full(b.app())));
    let one = named.next()?;
    named.next().is_none().then_some(one)
}

/// `select` with text: selects that text inside a text field or text area through the driver's
/// native route (the app is never activated; neither focus nor the pointer moves), so a menu
/// command or a key then acts on it alone. With `caret` (after: true, before: false) it puts the
/// caret right beside the words instead and selects nothing, so typing with no number lands
/// there. The ghost cursor shows where first, as for every action. Never in a password field,
/// never a password, never in another agent's window.
async fn select_text(
    ctx: &AgentCtx,
    win: &WindowInfo,
    obs: &Observed,
    el: &Element,
    text: &str,
    caret: Option<bool>,
    scratch: &mut Scratch,
) -> Did {
    if el.secure || !commit::is_text_role(&el.role) {
        return Did::failed("select with text works only inside a text field or text area");
    }
    if ctx
        .typed_secrets()
        .iter()
        .any(|secret| !secret.is_empty() && text.contains(secret.as_str()))
    {
        return Did::failed(copy::DRIVE_NO_PASSWORDS);
    }
    let holder = ctx
        .leases
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .holder(win.win);
    if holder.is_some_and(|agent| agent != ctx.name) {
        return Did::failed("another agent is working in that window");
    }
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Did::end(false, "stopped", DriveEnd::Cancelled),
        () = ctx.gate.wait() => {}
    }
    let (x, y) = el.frame.center();
    ctx.ui.send(CoreMsg::OverlayDraw {
        id: ctx.ids.next(),
        mark: Mark::GhostCursor {
            agent: ctx.name.clone(),
            x,
            y,
            label: format!(
                "{} · {}",
                ctx.name,
                match caret {
                    Some(true) => format!("Putting the caret after {}", clip(text, 40)),
                    Some(false) => format!("Putting the caret before {}", clip(text, 40)),
                    None => copy::step_text(ActionKind::Select, &clip(text, 40)),
                }
            ),
            state: AgentState::Working,
        },
        ttl_ms: Some(ctx.cfg.mark_ttl_ms),
    });
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Did::end(false, "stopped", DriveEnd::Cancelled),
        () = sleep(Duration::from_millis(step::glide_ms(ctx.cfg.cursor_speed_ms))) => {}
    }
    let done = match caret {
        Some(after) => ctx.driver.caret_at(win, el, text, after).await,
        None => ctx.driver.select_text(win, el, text).await,
    };
    match done {
        Ok(out) if out.ok && caret.is_some() => {
            scratch.delivered = Some(StepOutcome::Done {
                action: ActionKind::Select,
                label: el.label.clone(),
                n: 0,
                changed: false,
            });
            // Typing with no number goes to this field, at the caret.
            scratch.field = obs
                .list
                .items
                .iter()
                .find(|c| c.element_idx == el.idx)
                .map(|c| c.n);
            scratch.spot = scratch.field.is_none().then_some(el.idx);
            // Text this batch typed moved the lines: the caret is told from the text as it is.
            let value = match scratch.wrote {
                true => field_now(ctx, win, el).await,
                false => None,
            }
            .unwrap_or_else(|| el.value.clone().unwrap_or_default());
            let caret = ctx.driver.text_caret(win, el).await;
            scratch.break_after = caret
                .filter(|(_, len)| *len == 0)
                .and_then(|(at, _)| byte_at_utf16(&value, at))
                .filter(|&b| value[b..].starts_with(['\n', '\r']))
                .map(|_| el.idx);
            let at = caret_said(&value, caret, &ctx.typed_secrets());
            Did::ok(format!(
                "done: {at}; a key or typing with n null acts there"
            ))
        }
        Ok(_) if caret.is_some() => Did::failed("the caret did not land there"),
        Ok(out) if out.ok => {
            scratch.delivered = Some(StepOutcome::Done {
                action: ActionKind::Select,
                label: el.label.clone(),
                n: 0,
                changed: true,
            });
            // The driver's word for it, with the selection's font when the app tells it.
            let said = if out.detail.starts_with("the text is selected") {
                out.detail.clone()
            } else {
                wingsuit_hands::driver::selected_detail(None)
            };
            Did::ok(format!(
                "done: {said}, so a menu command or key now acts on it alone"
            ))
        }
        Ok(_) => Did::failed("the selection did not hold"),
        // The driver names what it could not find: the text, or the field itself.
        Err(wingsuit_hands::DriverError::NotFound(what)) if what == "that text" => {
            match field_holding(obs, el, text) {
                Some(found) => Did::guided(found.said(obs, el)),
                None => Did::failed(
                    "that text is not in that field: write it exactly as the field holds it",
                ),
            }
        }
        Err(
            wingsuit_hands::DriverError::NotFound(_) | wingsuit_hands::DriverError::StaleElement(_),
        ) => Did::failed(
            "that field was not found again (it may have moved or changed): look at the window again",
        ),
        Err(wingsuit_hands::DriverError::BackgroundUnsupported(_)) => {
            Did::failed("that field takes no selection from Wingsuit; try another way")
        }
        Err(e) => Did::failed(format!("the selection did not land ({e})")),
    }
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
    page: Option<&WebRequest>,
    ticket: &observation::Ticket,
) -> Did {
    if let Some(no) = unasked(goal, win, act, note) {
        return Did::failed(no);
    }
    // Only the action right after a click with the person's mouse (or keys after one) types in
    // front; anything else ends it.
    let front = scratch.front_keys.take();
    // Looking, waiting and thinking move no focus.
    if matches!(act.verb, Verb::Look | Verb::Wait | Verb::Think) {
        scratch.front_keys = front;
    }
    let after_mouse = front
        .filter(|(w, _)| *w == win.win)
        .map(|(_, at)| at)
        .filter(|_| mouse_lent(scratch, host, win));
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
    // Where a drag lets go, in screen points.
    let mut drop = None;
    let (action, aim, intent) = match act.verb {
        // The loop takes a think before it reaches the app.
        Verb::Think => {
            return Did {
                ok: true,
                said: "the next turn thinks it through".into(),
                flow: Flow::Look,
                guided: false,
            };
        }
        // Run by the batch loop, which holds the action log and the deadline it needs.
        Verb::Size => return Did::failed("the size tool runs from the batch"),
        // The batch loop ends the run on a leave before it reaches the app.
        Verb::Leave => return Did::failed("leaving ends the run from the batch"),
        // The batch loop hands the request to the file tools before it reaches the app.
        Verb::Files => return Did::failed("the file tools run from the batch"),
        Verb::Close => {
            let Some(page) = page else {
                return Did::failed(
                    "close is for a pop-up on a web page. Use the window's own controls",
                );
            };
            let target = match cover(ctx, win, page, host, ticket).await {
                Ok(target) => target,
                Err(did) => return did,
            };
            let label = target.label().to_owned();
            (ActionKind::Click, Aim::Dismiss(target), intent(label))
        }
        Verb::Wait => {
            let words =
                |w: Option<&String>| w.map(|w| w.trim().to_owned()).filter(|w| !w.is_empty());
            if let Some(w) = words(act.text.as_ref()) {
                return wait_for_words(ctx, win, &w, true, page.is_some()).await;
            }
            if let Some(w) = words(act.gone.as_ref()) {
                return wait_for_words(ctx, win, &w, false, page.is_some()).await;
            }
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
            // In the cloud the next turn sees the picture itself; a second model's account of
            // it would only lose what matters (a sign between two cells, a colour).
            let pictured = llm.uses_cloud_for(LlmRole::Deep) && verify::may_capture(ctx, win);
            // On a page, only the document's own area: never the tabs or the address bar.
            let sight = match page.map(|_| web::document_area(&obs.snap)) {
                None => Sight::Window,
                Some(area) => Sight::Page(area.map(|area| Cut {
                    window: obs.snap.info.frame,
                    area,
                })),
            };
            let seen = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => {
                    return Did::end(false, "stopped", DriveEnd::Cancelled);
                }
                s = look(ctx, llm, win, goal, sight, !pictured) => s,
            };
            scratch.looked = Some(seen);
            scratch.pictures |= pictured;
            return Did {
                ok: true,
                said: "done: the next turn shows what the pixels say".into(),
                flow: Flow::Look,
                guided: false,
            };
        }
        Verb::Go => return go(ctx, llm, win, goal, act, host, scratch).await,
        // A drag goes through the step like a click: the blackout check, the commit rules, the
        // ghost cursor, the check and the undo log. A drop on a risky control is that control's
        // risk: a drop on the Trash is a delete, and counts down.
        Verb::Drag => {
            let ends = match drag_ends(obs, act, scratch.picture) {
                Ok(ends) => ends,
                Err(did) => return did,
            };
            risk = crate::risk::category(&ends.onto, None);
            drop = Some(ends.to);
            (ActionKind::Drag, ends.from, intent(ends.label))
        }
        Verb::Click if act.n.is_none() && act.at.is_some() => {
            let at = act.at.unwrap_or_default();
            // Asked for with the picture in view: the person's mouse, on their yes.
            if wants_mouse(act) && scratch.picture.is_some() {
                match borrow_mouse(ctx, win, host, scratch, goal, MouseCause::Asked).await {
                    Ok(true) => {}
                    Ok(false) => return Did::failed(MOUSE_KEPT),
                    Err(did) => return did,
                }
            }
            return click_at(ctx, win, obs, at, host, scratch, ticket, goal).await;
        }
        // A double-click opens the element and a right-click shows its menu: the driver's own
        // press by the element (below, an `As` aim), never two clicks and never the pointer.
        Verb::Click
            if act.how.as_deref().is_some_and(|how| !how.trim().is_empty())
                && !wants_mouse(act) =>
        {
            if press_of(act).is_none() {
                return Did::guided(HOW_PRESSES);
            }
            let el = match by_n(act.n) {
                Ok(el) => el,
                Err(did) => return did,
            };
            (
                ActionKind::Click,
                Aim::Element(Selector::within(&obs.snap, el)),
                intent(el.label.clone()),
            )
        }
        Verb::Select if act.text.as_deref().is_some_and(|t| !t.is_empty()) => {
            let el = match by_n(act.n) {
                Ok(el) => el,
                Err(did) => return did,
            };
            let text = act.text.as_deref().unwrap_or_default();
            let caret = match act.caret.as_deref().map(str::trim) {
                None | Some("") => None,
                Some(c) if c.eq_ignore_ascii_case("before") => Some(false),
                Some(c) if c.eq_ignore_ascii_case("after") => Some(true),
                Some(_) => return Did::guided(CARET_SPOTS),
            };
            return select_text(ctx, win, obs, el, text, caret, scratch).await;
        }
        Verb::Click | Verb::Select => {
            let el = match by_n(act.n) {
                Ok(el) => el,
                Err(did) => return did,
            };
            let risky = crate::risk::rule_floor(&el.label, None);
            // Pressed on an earlier turn without a change, and pressed again on the same screen:
            // the background can't reach it. It goes by the person's mouse, on their yes; a
            // risky control never does, and a kept mouse leaves it as it was.
            let repeat = scratch
                .unchanged_click
                .iter()
                .any(|(window, state, selector, batch)| {
                    *batch != scratch.batch
                        && *window == win.win
                        && selector.matches(el)
                        && *state == obs.state
                })
                && !seen_not_landing(scratch, win);
            if repeat && risky {
                return Did::failed(NO_CHANGE_AGAIN);
            }
            // A batch that already changed this page finds the control again where it was: a
            // cell this batch made a sun is no longer "Empty", and is still the one meant. In an
            // app's own window only a control this batch already pressed, at the same place, is
            // found that way: pressing it again as asked ("Play" now reads "Pause").
            let mut selector = Selector::within(&obs.snap, el);
            let mut label = el.label.clone();
            let at = whole(&el.frame);
            let again = scratch.touched.iter().any(|(w, spot, batch)| {
                *w == win.win && *batch == scratch.batch && (page.is_some() || *spot == at)
            });
            if again {
                match found_again(ctx, win, ticket, el, &selector, page.is_some()).await {
                    Ok(Some((again, now))) => {
                        selector = again;
                        label = now;
                    }
                    Ok(None) => {}
                    Err(did) => return did,
                }
            }
            scratch.touched.push((win.win, at, scratch.batch));
            // The person's mouse: for a press the background could not land (pressed again), for
            // a click the model asked to make with it after seeing the window, and for every
            // click in a window they lent it for (a text field in an app's own window still
            // takes the press, which puts the caret where typing goes). No press first, which
            // could land late and toggle twice. A risky control still goes through the commit
            // rules.
            let lent = mouse_lent(scratch, host, win);
            let risky = risky || crate::risk::rule_floor(&label, None);
            let asked =
                act.verb == Verb::Click && wants_mouse(act) && (lent || scratch.picture.is_some());
            let in_lent = lent && (page.is_some() || !commit::is_text_role(&el.role));
            if !risky && (repeat || asked || in_lent) {
                let cause = if repeat {
                    MouseCause::Repeat
                } else if asked {
                    MouseCause::Asked
                } else {
                    MouseCause::Lent
                };
                let target = MouseTarget {
                    selector,
                    label,
                    toggle: stateless_toggle(el),
                    select: act.verb == Verb::Select,
                    at: el.frame.center(),
                };
                return mouse_click(
                    ctx, win, obs, target, page, host, scratch, ticket, goal, cause,
                )
                .await;
            }
            // The page takes clicks only at the point: a background click where that already
            // landed. No press first, which could land late and toggle twice.
            if let Some(page) = page
                && scratch.point_lands == Some(win.win)
                && !risky
            {
                let request = link::Request::OnPage {
                    page: page.clone(),
                    selector,
                    unseen: passable(obs, scratch),
                };
                let how = Pointing {
                    front: false,
                    wait: POINTER_SETTLE,
                };
                return match by_pointer(ctx, win, &request, None, host, ticket, how, goal).await {
                    Ok(Pointed::Still) => Did::failed(POINTER_NO_CHANGE),
                    Ok(_) => {
                        // A click that landed is a real result, like a press's receipt.
                        scratch.delivered = Some(StepOutcome::Done {
                            action: if act.verb == Verb::Click {
                                ActionKind::Click
                            } else {
                                ActionKind::Select
                            },
                            label,
                            n: 0,
                            changed: true,
                        });
                        Did::ok("done")
                    }
                    Err(did) => did,
                };
            }
            let kind = if act.verb == Verb::Click {
                ActionKind::Click
            } else {
                ActionKind::Select
            };
            if commit::is_text_role(&el.role) {
                scratch.field = act.n;
                scratch.spot = None;
            }
            (kind, Aim::Element(selector), intent(label))
        }
        // The whole value in one write: the step routes a `Value` aim to `set_value`, through
        // the same commit rules, countdown, check and undo log as typed text.
        Verb::Set => {
            // It changes the text: what the turn read of it is out of date, and the caret moves.
            scratch.wrote = true;
            scratch.break_after = None;
            let el = match by_n(act.n) {
                Ok(el) => el,
                Err(did) => return did,
            };
            let Some(text) = act.text.clone().filter(|t| !t.trim().is_empty()) else {
                return Did::failed("it needs the value to set");
            };
            if verify::is_secure(el) || crate::plan::names_secret(&el.label) {
                return Did::failed(copy::DRIVE_NO_PASSWORDS);
            }
            if commit::is_text_role(&el.role) {
                scratch.field = act.n;
                scratch.spot = None;
            }
            let mut i = intent(el.label.clone());
            i.dictation = Some(text);
            (
                ActionKind::Type,
                Aim::Element(Selector::within(&obs.snap, el)),
                i,
            )
        }
        Verb::Type => {
            let Some(text) = act.text.clone().filter(|t| !t.is_empty()) else {
                return Did::failed("it needs the text to type");
            };
            // After a click with the person's mouse, text for what it focused goes in front,
            // unless that is a text field, which takes typing in the background and is read back.
            if let Some(at) = after_mouse
                && let Some(keys) = front_text_keys(&text)
                && let Some(target) = clicked_target(obs, at, act.n)
                && target.is_none_or(|e| !commit::is_text_role(&e.role))
            {
                return keys_in_front(ctx, win, host, scratch, goal, at, target, keys).await;
            }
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
                            let idx = scratch.spot?;
                            obs.snap.elements.iter().find(|e| e.idx == idx)
                        })
                        .or_else(|| fields.iter().copied().find(|e| e.focused))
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
            if win.bundle_id == "com.apple.Notes"
                && el.role == "AXTextArea"
                && el.value.as_deref().is_none_or(|s| !s.trim().is_empty())
                && wants_fresh_note(goal)
            {
                if scratch.note_write.as_ref().is_some_and(|(id, written)| {
                    *id == win.win
                        && el
                            .value
                            .as_deref()
                            .is_some_and(|v| v.trim() == written.trim())
                }) {
                    return Did::failed(NOTE_VERIFIED);
                }
                scratch.note_write_blocked = true;
                return Did::failed(FRESH_NOTE);
            }
            // A numbered field takes the words at the end of its text: a selection left in it
            // (an earlier run's, or the person's) is never typed over. With no number, they go
            // where the caret is.
            if act.n.is_some()
                && !obs.page
                && commit::is_text_role(&el.role)
                && el.value.as_deref().is_some_and(|v| !v.is_empty())
            {
                let _ = ctx.driver.caret_to_end(win, el).await;
            }
            scratch.field = obs
                .list
                .items
                .iter()
                .find(|c| c.element_idx == el.idx)
                .map(|c| c.n);
            scratch.spot = scratch.field.is_none().then_some(el.idx);
            // At a caret already before a line break, a new line at the text's end would only
            // leave an empty line under the one filled in.
            let mut text = text;
            if act.n.is_none() && scratch.break_after.take() == Some(el.idx) {
                let line = text.trim_end_matches(['\n', '\r']);
                if !line.is_empty() && line.len() < text.len() {
                    text = line.to_owned();
                }
            }
            scratch.break_after = None;
            scratch.wrote = true;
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
            (
                ActionKind::Type,
                Aim::Element(Selector::within(&obs.snap, el)),
                i,
            )
        }
        Verb::Key => {
            // It changes the text: what the turn read of it is out of date, and the caret moves.
            scratch.wrote = true;
            scratch.break_after = None;
            let Some(keys) = act.keys.clone().filter(|k| !k.trim().is_empty()) else {
                return Did::failed("it needs the keys to press");
            };
            if let Some(at) = after_mouse
                && let Some(key) = front_key(&keys)
            {
                let target = clicked_target(obs, at, None).flatten();
                return keys_in_front(ctx, win, host, scratch, goal, at, target, vec![key]).await;
            }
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
            if asked.iter().all(|p| p.trim().is_empty()) {
                return Did::guided(MENU_NEEDS_PATH);
            }
            let same = |m: &MenuCommand| {
                m.path.len() == asked.len()
                    && m.path
                        .iter()
                        .zip(&asked)
                        .all(|(a, b)| a.trim().eq_ignore_ascii_case(b.trim()))
            };
            // A command past the list's room is still the app's own: pressed when enabled.
            let Some(m) = obs
                .menus
                .iter()
                .chain(obs.unlisted.iter().filter(|m| m.enabled))
                .find(|m| same(m))
            else {
                return match obs.unlisted.iter().find(|m| same(m)) {
                    Some(MenuCommand {
                        shortcut: Some(k), ..
                    }) if !k.trim().is_empty() => Did::guided(format!(
                        "that menu command is greyed out now; its shortcut {} can still work: press it, then check",
                        k.trim()
                    )),
                    Some(_) => Did::failed("that menu command is greyed out now: try another way"),
                    None => Did::failed("that menu command is not in the list"),
                };
            };
            if closes_menu(&m.path) && !says_close(goal) {
                return Did::failed(copy::DRIVE_NO_CLOSE);
            }
            if menu_kind(m).is_some_and(|k| !k.asked(goal)) {
                return Did::failed(copy::DRIVE_NOT_ASKED);
            }
            if windowless(win) {
                return windowless_menu(ctx, win, &m.path, host).await;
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
                // A browser's scrollable toolbar and embedded frames are not
                // the page. Some pages expose only the document itself.
                None if page.is_some() => {
                    let mut document = obs.snap.elements.iter().filter(|e| link::in_document(e));
                    let target = document
                        .clone()
                        .find(|e| e.role == "AXScrollArea")
                        .or_else(|| document.find(|e| e.role == "AXWebArea"));
                    let Some(el) = target else {
                        return Did::failed("nothing here scrolls");
                    };
                    el
                }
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
                Aim::Element(Selector::within(&obs.snap, el)),
                intent(format!("scroll {dir}")),
            )
        }
        Verb::Open => {
            let Some(app) = act.app.clone().filter(|a| !a.trim().is_empty()) else {
                return Did::failed("it needs the app's name");
            };
            // A window as the windows block lists it (another document of this app, say): the
            // agent works in it from the next turn, with no menu and no focus taken.
            if let Some(next) = listed_window(ctx, win, &app).await {
                if !host.enter(&next).await {
                    return Did::end(false, "stopped", DriveEnd::Cancelled);
                }
                *win = next;
                return Did::ok(format!(
                    "done: now in {} — \"{}\"",
                    win.app_name,
                    clip(win.title.trim(), 60)
                ));
            }
            // A private app is never launched on the model's say-so, let alone looked at.
            if private_app(ctx, &app).await {
                return Did::end(
                    false,
                    "stopped: that app is private",
                    blocked_end(ctx, copy::drive_blackout(app.trim())),
                );
            }
            let i = Intent {
                hint: Some(ActionKind::Open),
                ..intent(format!("open {app}"))
            };
            (ActionKind::Open, Aim::App(app), i)
        }
    };
    // A press on a page that may need the real pointer: the same control again, by its centre.
    let again = match (page, &aim) {
        (Some(page), Aim::Element(selector))
            if matches!(act.verb, Verb::Click | Verb::Select)
                && press_of(act).is_none()
                && risk.is_none() =>
        {
            Some(link::Request::OnPage {
                page: page.clone(),
                selector: selector.clone(),
                unseen: passable(obs, scratch),
            })
        }
        _ => None,
    };
    let aim = match (page, aim) {
        (Some(page), Aim::Element(selector)) => Aim::Link(link::Request::OnPage {
            page: page.clone(),
            selector,
            unseen: passable(obs, scratch),
        }),
        (_, aim) => aim,
    };
    // A set writes the element's value, a click with `how` presses it that way, and a drag
    // carries it to the drop: on a page, still the verified page element.
    let aim = match (press_of(act), drop) {
        _ if act.verb == Verb::Set => Aim::Value(Box::new(aim)),
        (_, Some(to)) => Aim::Drag(Box::new(aim), to),
        (Some(press), None) => Aim::As(press, Box::new(aim)),
        (None, None) => aim,
    };
    scratch.tried = true;
    let mut acted = step::drive_planned_action(ctx, win, &intent, action, aim, risk, ticket).await;
    // The same action met the same screen once too often. Keys that move a selection or the
    // caret change nothing the window's text shows, so the first time is a failed action: the
    // reasoning model takes the next turn, with a picture of the window. The second time ends
    // the run.
    // A step halted as looped or lost sent nothing: the app holds nothing of it.
    scratch.unsent |= acted.looped || acted.lost;
    if acted.looped {
        if scratch.looped {
            return Did::end(
                false,
                "stopped: the same action on the same screen again",
                DriveEnd::Stopped(copy::DRIVE_LOOPED.into()),
            );
        }
        scratch.looped = true;
        scratch.pictures = true;
        return Did {
            ok: false,
            said: LOOPED_ONCE.into(),
            flow: Flow::Look,
            guided: false,
        };
    }
    if acted.lost {
        return Did::failed(if obs.cover == dismiss::Cover::Shown {
            COVERED
        } else {
            NOT_PRESSED
        });
    }
    if let Some(t) = acted.stepped.cant_tell.clone() {
        // The driver says the press did nothing, and the page showed no change: it did not go
        // through. A page control that takes no press in the background (Dia's buttons) takes a
        // click: the same press goes once by the pointer, in the background, after the countdown
        // it already had. A page that changed meanwhile was the press landing late: it is not
        // clicked.
        if acted.noop
            && let Some(request) = &again
            && let Some(after) = &acted.page_after
        {
            let baseline = Some(steady(&document_only(after)));
            let commit = Pointing {
                front: false,
                wait: COMMIT_SETTLE,
            };
            match by_pointer(ctx, win, request, baseline, host, ticket, commit, goal).await {
                Ok(Pointed::Moved | Pointed::Late) => {
                    return Did {
                        ok: true,
                        said: "done: the page changed".into(),
                        flow: Flow::Look,
                        guided: false,
                    };
                }
                Ok(Pointed::Still) => {}
                Err(did) => return did,
            }
        }
        scratch.cant_tell = Some(t.clone());
        return Did::end(false, "stopped: uncertain delivery", DriveEnd::Stopped(t));
    }
    if let StepOutcome::Done { label, .. } = &acted.stepped.out
        && !acted.stepped.verified
        && saves(act, label)
    {
        return Did::end(
            false,
            "stopped: uncertain save",
            DriveEnd::Stopped("I couldn't verify the save. Please check the document.".into()),
        );
    }
    if page.is_some()
        && act.verb == Verb::Close
        && matches!(acted.stepped.out, StepOutcome::Done { .. })
        && !acted.stepped.verified
    {
        return Did::failed(
            "pressed the close control once but couldn't verify the pop-up closed. Read the page again before repeating it",
        );
    }
    // A web page can show a press a moment after the check. That is a fact
    // for the next turn, which reads the page again, not the end of the goal.
    // The same press on an identical page is still refused (`unchanged_click`).
    let unconfirmed = page.is_some()
        && matches!(act.verb, Verb::Click | Verb::Select)
        && matches!(acted.stepped.out, StepOutcome::Done { .. })
        && !acted.stepped.verified;
    // A click that may have left the page ends the batch: the rest of it
    // was planned on the old page.
    let left_page = page.is_some_and(|page| {
        matches!(act.verb, Verb::Click | Verb::Select | Verb::Close)
            && acted
                .page_after
                .as_ref()
                .is_none_or(|after| !page.matches_exactly(after, &after.info))
    });
    // A different tab updating is not evidence about this document. A
    // verified navigation remains a change even when its controls look alike.
    if let (Some(page), Some(after)) = (page, acted.page_after.as_ref())
        && matches!(act.verb, Verb::Click | Verb::Select | Verb::Close)
        && let StepOutcome::Done { changed, .. } = &mut acted.stepped.out
        && *changed
        && page.matches_exactly(after, &after.info)
    {
        *changed = steady(&document_only(after)) != obs.state;
    }
    scratch.delivered = Some(acted.stepped.out.clone());
    match acted.stepped.out {
        StepOutcome::Done { changed, .. } => {
            if act.verb == Verb::Open {
                let app = act.app.clone().unwrap_or_default();
                let opened = acted.stepped.opened.clone();
                // Running with no window open: its menu bar is the way in.
                let Some(next) = app_window(ctx, &app, opened.clone())
                    .await
                    .or_else(|| opened.filter(windowless))
                else {
                    return Did::failed(copy::opened_no_window(&app));
                };
                if !ctx.cfg.blackout_list().allows(&next.bundle_id) {
                    return Did::end(
                        false,
                        "stopped: that app is private",
                        blocked_end(ctx, copy::drive_blackout(&next.app_name)),
                    );
                }
                if web::private_browser_window(&next) {
                    return Did::end(
                        false,
                        "stopped: that window is private",
                        blocked_end(ctx, copy::PRIVATE_WINDOW),
                    );
                }
                if !host.enter(&next).await {
                    return Did::end(false, "stopped", DriveEnd::Cancelled);
                }
                *win = next;
                if windowless(win) {
                    // The rest of the batch was planned on the old window: look first.
                    return Did {
                        ok: true,
                        said: format!(
                            "done: {} is open with no window; the next turn lists its menu bar",
                            win.app_name
                        ),
                        flow: Flow::Look,
                        guided: false,
                    };
                }
                return Did::ok(format!("done: now in {}", win.app_name));
            }
            // A drag moved something: the rest of the batch was planned on where it was. A drag
            // by spots shows its result in the next picture.
            if act.verb == Verb::Drag {
                scratch.pictures |= act.at.is_some();
                return Did {
                    ok: true,
                    said: if changed {
                        "done: the next turn shows where it landed".into()
                    } else {
                        "dragged once without a visible change, do not repeat it. Check the next turn, then try another way".into()
                    },
                    flow: Flow::Look,
                    guided: false,
                };
            }
            // A right-click's menu is new: the rest of the batch was planned without its items,
            // so the next turn lists them first. A double-click that opened something reads like
            // any click, but never goes again by the pointer, as a plain click.
            if let Some(press) = press_of(act) {
                return match press {
                    Press::Right => Did {
                        ok: true,
                        said: if changed {
                            "done: its menu is open; the next turn lists its items".into()
                        } else {
                            "pressed, but no menu showed in the window yet: check the next turn before pressing it again".into()
                        },
                        flow: Flow::Look,
                        guided: false,
                    },
                    Press::Double if left_page => Did {
                        ok: true,
                        said: "done: the page changed".into(),
                        flow: Flow::Look,
                        guided: false,
                    },
                    Press::Double if changed => Did::ok("done"),
                    Press::Double => Did::ok(
                        "opened once without a visible change, do not repeat it. Check the result or try a different control",
                    ),
                    // A cmd- or shift-click changes the selection, like a click, and the batch
                    // goes on: choosing several items is several presses.
                    Press::Cmd | Press::Shift if changed => Did::ok("done"),
                    Press::Cmd | Press::Shift => Did::ok(
                        "pressed once without a visible change, do not repeat it. Check the result or try a different control",
                    ),
                };
            }
            // A checkbox or radio button the page's read shows no state for: its press can't show
            // in the text, so no change there says nothing, and a second click would undo it.
            // The next turn checks the picture.
            if !changed
                && matches!(act.verb, Verb::Click)
                && let Some(el) = act
                    .n
                    .and_then(|n| element(obs, n))
                    .filter(|el| stateless_toggle(el))
            {
                // Pressed again, it goes by the person's mouse: the picture showed this press
                // did not land.
                remember_unchanged(scratch, win, obs, el);
                scratch.pictures = true;
                return Did::ok(TOGGLE_PRESSED);
            }
            // A click into a text field moves only the keyboard, which a page's read doesn't
            // show: no change there says nothing, and a click at its point would show no more.
            // One whose check passed is done; it never goes again by the pointer.
            let into_field = matches!(act.verb, Verb::Click)
                && act
                    .n
                    .and_then(|n| element(obs, n))
                    .is_some_and(|el| commit::is_text_role(&el.role));
            if !changed && into_field && acted.stepped.verified {
                return Did::ok("done: what you type with no number goes into it now");
            }
            // A press planned on text alone that the page did not take: the next turn looks.
            let mut look_first = false;
            if !changed
                && !into_field
                && let Some(request) = &again
                && acted.stepped.class != Some(commit::ActionClass::Risky)
                && !acted.stepped.confirmed
            {
                let baseline = acted
                    .page_after
                    .as_ref()
                    .map(|after| steady(&document_only(after)));
                let looked = scratch.pointer_looked;
                match pointer_ladder(ctx, win, request, baseline, host, ticket, scratch, goal).await
                {
                    Ok(true) => {
                        // It landed: an earlier press found to change nothing is old news.
                        scratch.unchanged_click.retain(|(w, ..)| *w != win.win);
                        return Did::ok("done");
                    }
                    Ok(false) => {}
                    Err(did) => return did,
                }
                look_first = scratch.pointer_looked != looked;
            }
            if !changed
                && matches!(act.verb, Verb::Click | Verb::Select)
                && page.is_none()
                && changed_elsewhere(ctx, win, scratch).await
            {
                return Did::ok(OPENED_ELSEWHERE);
            }
            if !changed
                && matches!(act.verb, Verb::Click | Verb::Select)
                && let Some(el) = act.n.and_then(|n| element(obs, n))
            {
                remember_unchanged(scratch, win, obs, el);
                // A press that changed nothing: the next turn shows more, to find another way.
                scratch.widen = true;
                // The rest of the batch was planned on a page this press was meant to change.
                let did = if unconfirmed {
                    Did {
                        ok: true,
                        said: "pressed, but no change showed right away. The page may still be updating: check it now, and never press this again unless the page shows it did not land".into(),
                        flow: Flow::Look,
                        guided: false,
                    }
                } else if page.is_some() {
                    Did::failed(
                        "pressed once but the page has not changed, do not repeat it. Try a different control or ask for help",
                    )
                } else {
                    Did::ok(
                        "pressed once without a visible change, do not repeat it. Check the result or try a different control",
                    )
                };
                // Looked at before the mouse is asked for: the same outcome, and what to check.
                if look_first {
                    let said = if did.ok {
                        LOOK_BEFORE_THE_MOUSE.to_string()
                    } else {
                        format!("failed: {LOOK_BEFORE_THE_MOUSE}")
                    };
                    return Did { said, ..did };
                }
                return did;
            }
            if left_page {
                Did {
                    ok: true,
                    said: "done: the page changed".into(),
                    flow: Flow::Look,
                    guided: false,
                }
            } else if act.verb == Verb::Close {
                // The rest of the batch was planned on the covered page.
                Did {
                    ok: true,
                    said: "done".into(),
                    flow: Flow::Look,
                    guided: false,
                }
            } else if changed {
                Did::ok("done")
            } else {
                Did::ok("done, but nothing visibly changed")
            }
        }
        StepOutcome::WouldDo { .. } => Did::ok("done (dry run: nothing was really done)"),
        StepOutcome::Cancelled => Did::end(false, "stopped", DriveEnd::Cancelled),
        // Text that could not be read back: the batch stops before anything after it (a Send),
        // and a model that sees the screen checks the field in the next picture rather than the
        // run ending. Its check is that picture, never a second type.
        StepOutcome::Blocked(text)
            if text == step::UNVERIFIED_TEXT
                && act.verb == Verb::Type
                && llm.uses_cloud_for(LlmRole::Deep)
                && verify::may_capture(ctx, win) =>
        {
            scratch.pictures = true;
            scratch.unsent = true;
            Did {
                ok: false,
                said: TYPED_UNREAD.into(),
                flow: Flow::Look,
                guided: true,
            }
        }
        StepOutcome::Blocked(text) => Did::end(
            false,
            format!("stopped: {text}"),
            DriveEnd::Ended(StepOutcome::Blocked(text)),
        ),
        StepOutcome::NeedsForeground(_) => {
            // The app took nothing in the background.
            scratch.unsent = true;
            Did::failed(match (act.verb, press_of(act)) {
                (Verb::Menu, _) => copy::DRIVE_NO_MENUS,
                (Verb::Drag, _) => NO_BACKGROUND_DRAG,
                (_, Some(Press::Right)) => RIGHT_CLICK_REFUSED,
                (_, Some(Press::Double)) => DOUBLE_CLICK_REFUSED,
                (_, Some(Press::Cmd | Press::Shift)) => NO_BACKGROUND_MODIFIER,
                _ => "the app doesn't take that in the background",
            })
        }
        StepOutcome::Failed(why) => Did::failed(why),
        other => Did::failed(other.kind()),
    }
}

/// A checkbox, radio button or switch whose read carries no state (Chromium pages in Dia give
/// neither a value nor a true `selected`): whether a press took shows only in pixels.
fn stateless_toggle(el: &Element) -> bool {
    matches!(
        el.role.as_str(),
        "AXCheckBox" | "AXRadioButton" | "AXSwitch" | "AXToggle"
    ) && el.value.as_deref().is_none_or(|v| v.trim().is_empty())
}

/// The first press in `actions` of a box or switch whose state the read doesn't carry, named
/// as the model knows it. A radio button isn't one: choosing an option already chosen changes
/// nothing.
fn blind_flip(actions: &[Act], obs: &Observed) -> Option<String> {
    actions
        .iter()
        .filter(|a| a.verb == Verb::Click)
        .filter_map(|a| a.n.and_then(|n| element(obs, n)))
        .find(|el| stateless_toggle(el) && el.role != "AXRadioButton")
        .map(|el| {
            format!(
                "{} \"{}\"",
                el.role.trim_start_matches("AX"),
                clip(&el.label, 60)
            )
        })
}

/// A frame in whole points, as a look-alike control is bound (`skills::Twin`).
#[allow(clippy::cast_possible_truncation)]
fn whole(f: &Rect) -> [i64; 4] {
    [f.x, f.y, f.w, f.h].map(|v| v.round() as i64)
}

/// `el` on the page, or in the app's window, as it is now, after this batch changed it: by
/// `selector` when that still finds it, else the one control of its role and place at exactly
/// its frame. `None` when neither finds it (the click then reports it gone).
async fn found_again(
    ctx: &AgentCtx,
    win: &WindowInfo,
    ticket: &observation::Ticket,
    el: &Element,
    selector: &Selector,
    page: bool,
) -> Result<Option<(Selector, String)>, Did> {
    let read = async {
        if page {
            ctx.driver.page_snapshot(&ctx.session, win.win).await
        } else {
            ctx.driver.snapshot(&ctx.session, win.win).await
        }
    };
    let now = match ticket.read_only(ctx, read).await {
        Ok(Some(Ok(snap))) => snap,
        Ok(Some(Err(_)) | None) => return Ok(None),
        Err(end) => return Err(Did::end(false, "stopped", end)),
    };
    if selector.find_unique(&now).is_some() {
        return Ok(None);
    }
    let at = whole(&el.frame);
    let mut same = now
        .elements
        .iter()
        .filter(|e| e.role == el.role && e.path == el.path && whole(&e.frame) == at);
    let (Some(found), None) = (same.next(), same.next()) else {
        return Ok(None);
    };
    Ok(Some((Selector::within(&now, found), found.label.clone())))
}

/// A page clicked with the user's mouse that still did not change.
const POINTER_NO_CHANGE: &str = "clicked it with the mouse and the page did not change, do not repeat it. Try a different control or ask for help";
/// How long a page gets to show a click.
const POINTER_SETTLE: Duration = Duration::from_millis(400);
/// How long a page gets to show the click of a commit: a form's POST loads a new page, which
/// takes longer than a toggle takes to redraw.
const COMMIT_SETTLE: Duration = Duration::from_secs(3);
/// How often the page is read again while it may still be showing a click.
const POINTER_POLL: Duration = Duration::from_millis(100);

/// A click at a spot in this turn's picture, for what has no number: the point on screen the
/// spot shows, clicked in the background, or with the user's mouse once they lent it for this
/// window. A spot over a risky control is refused: that control goes by its number, through the
/// commit rules. The next turn's picture shows what the click did.
#[allow(clippy::too_many_arguments)]
async fn click_at(
    ctx: &AgentCtx,
    win: &WindowInfo,
    obs: &Observed,
    at: [f64; 2],
    host: &dyn DriveHost,
    scratch: &mut Scratch,
    ticket: &observation::Ticket,
    goal: &Goal,
) -> Did {
    // Until the click is sent, a refusal changes nothing in the app.
    scratch.refused = true;
    let Some(picture) = scratch.picture else {
        return Did::failed("there is no picture this turn to click in. Look first");
    };
    let Some((x, y)) = picture.point(at) else {
        return Did::failed(format!(
            "that spot is outside the picture, which is {}×{} pixels",
            picture.size.0, picture.size.1
        ));
    };
    // What the spot is on, innermost first.
    let under = obs
        .snap
        .elements
        .iter()
        .rev()
        .find(|e| e.frame.contains(x, y));
    let label = under
        .map(|e| e.label.trim())
        .filter(|label| !label.is_empty());
    if let Some(label) = label
        && crate::risk::rule_floor(label, None)
    {
        return Did::failed(format!(
            "that spot is the “{}” control: click it by its number",
            clip(label, 40)
        ));
    }
    match ticket.current(ctx) {
        Ok(true) => {}
        Ok(false) => {
            return Did {
                ok: false,
                said: "failed: the window moved or scrolled since the picture. Read it again"
                    .into(),
                flow: Flow::Look,
                guided: false,
            };
        }
        Err(end) => return Did::end(false, "stopped", end),
    }
    scratch.refused = false;
    let front = mouse_lent(scratch, host, win);
    let clicked = if front {
        host.click_in_front(&ctx.session, win.win, x, y).await
    } else {
        match ctx.driver.click_point(&ctx.session, win.win, x, y).await {
            Err(wingsuit_hands::DriverError::ScreenLocked) => {
                return Did::end(
                    false,
                    "stopped: the screen is locked",
                    blocked_end(ctx, copy::SCREEN_LOCKED),
                );
            }
            done => Some(done.map_err(|e| e.to_string())),
        }
    };
    ctx.tracer.mark(
        names::DRIVE_POINTER,
        Some(goal.utterance),
        Some(&ctx.name),
        json!({"front": front, "spot": true, "ok": matches!(clicked, Some(Ok(_)))}),
    );
    match clicked {
        None => Did::end(false, "stopped", DriveEnd::Cancelled),
        Some(Err(why)) => Did::failed(why),
        Some(Ok(_)) => {
            // The next turn sees what the click did.
            scratch.pictures = true;
            // The keyboard followed the click: text with no number goes to the spot.
            scratch.field = None;
            scratch.spot = obs
                .snap
                .elements
                .iter()
                .rev()
                .find(|e| !e.token.is_empty() && e.frame.contains(x, y))
                .map(|e| e.idx);
            scratch.delivered = Some(StepOutcome::Done {
                action: ActionKind::Click,
                label: label.unwrap_or("a spot").to_owned(),
                n: 0,
                changed: true,
            });
            scratch.front_keys = front.then_some((win.win, (x, y)));
            Did::ok(if front {
                MOUSE_SPOT
            } else if scratch.pointer_asked == Some(win.win) {
                SPOT_KEPT
            } else {
                SPOT_IN_BACKGROUND
            })
        }
    }
}

/// A page press that changed nothing. Pages that listen for mouse events ignore an
/// Accessibility press, so the same control is clicked at its centre in the background; if the
/// page still does not change, the user is asked once whether the loop may use their mouse, and
/// on a yes it is clicked in front (and every later click of this goal on this page). True when
/// the page changed. Never in front without that yes; a no is a press that changed nothing.
#[allow(clippy::too_many_arguments)]
async fn pointer_ladder(
    ctx: &AgentCtx,
    win: &WindowInfo,
    request: &link::Request,
    baseline: Option<u64>,
    host: &dyn DriveHost,
    ticket: &observation::Ticket,
    scratch: &mut Scratch,
    goal: &Goal,
) -> Result<bool, Did> {
    let background = Pointing {
        front: false,
        wait: POINTER_SETTLE,
    };
    match by_pointer(ctx, win, request, baseline, host, ticket, background, goal).await? {
        Pointed::Late => return Ok(true),
        Pointed::Moved => {
            scratch.point_lands = Some(win.win);
            return Ok(true);
        }
        Pointed::Still => {}
    }
    if scratch.pointer_asked == Some(win.win) {
        return Ok(false);
    }
    // Planned on text alone, the press may be one the page never takes (a finished board, a
    // control that is off): the next turn sees the window before the user is asked for their
    // mouse. A press that changes nothing after that look asks.
    if scratch.picture.is_none() && scratch.pointer_looked != Some(win.win) {
        scratch.pointer_looked = Some(win.win);
        scratch.pictures = true;
        return Ok(false);
    }
    // A no (or nobody to ask) leaves the press as it was: changed nothing.
    if !borrow_mouse(ctx, win, host, scratch, goal, MouseCause::Ladder).await? {
        return Ok(false);
    }
    let mouse = Pointing {
        front: true,
        wait: POINTER_SETTLE,
    };
    if by_pointer(ctx, win, request, None, host, ticket, mouse, goal).await? == Pointed::Still {
        Err(Did::failed(POINTER_NO_CHANGE))
    } else {
        Ok(true)
    }
}

/// Why the loop clicks with the person's mouse, as the trace names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MouseCause {
    /// The model asked for it ("how": "mouse"), seeing the window.
    Asked,
    /// A press that changed nothing was pressed again on the same screen.
    Repeat,
    /// The window is lent already: every click there goes with it.
    Lent,
    /// A page press and a background click at its point both changed nothing.
    Ladder,
}

impl MouseCause {
    fn name(self) -> &'static str {
        match self {
            Self::Asked => "asked",
            Self::Repeat => "repeat",
            Self::Lent => "lent",
            Self::Ladder => "ladder",
        }
    }
}

/// A planned control that could not be found again just before its press: the list or page
/// moved it, or renamed it, so nothing was pressed. It is still there, so the model is told how
/// to reach it again rather than that it is gone.
const NOT_PRESSED: &str = "that control changed or moved before the click, so nothing was pressed. Choose again from this turn's elements; if the same one fails this way again, click its spot in the picture";

/// A press that went out, after which the page moved before the press could be checked.
const PRESSED_THEN_MOVED: &str = "pressed once, then the page moved before it could be checked. Check the next picture before pressing it again";

/// The cover a press on the page may pass: one the pixels showed is not there, or, on a turn whose
/// model saw the window and chose to work the page anyway, the one the tree reports. The tree can
/// read a cover no one sees (a caption like an ad break's, with no frame the pixels could clear),
/// and only a picture can tell; the cover's own evidence still has to hold at the press.
fn passable(obs: &Observed, scratch: &Scratch) -> Option<dismiss::Evidence> {
    match obs.cover {
        dismiss::Cover::Shown if scratch.picture.is_some() => dismiss::evidence(&obs.snap),
        _ => obs.cover.unseen(),
    }
}

/// A press that changed nothing in its window but changed another app's.
const OPENED_ELSEWHERE: &str = "done: nothing changed in this window, but another app's window changed (it may have opened there, like a link in the browser). Do not press it again: the windows list shows it, and open goes there";

/// Whether other apps' windows changed since `scratch` last read them; it then holds the new
/// read.
async fn changed_elsewhere(ctx: &AgentCtx, win: &WindowInfo, scratch: &mut Scratch) -> bool {
    let Some(before) = scratch.elsewhere else {
        return false;
    };
    let Ok(windows) = ctx.driver.visible_windows().await else {
        return false;
    };
    let now = elsewhere(ctx, win, &windows);
    scratch.elsewhere = Some(now);
    now != before
}

/// A spot clicked in the background, and what to do when the picture shows it did nothing.
const SPOT_IN_BACKGROUND: &str = "done in the background: the next picture shows what it did. If it shows nothing changed, click the spot again with \"how\": \"mouse\"";
/// The same, in a window where the person kept their mouse.
const SPOT_KEPT: &str = "done in the background: the next picture shows what it did. The person kept their mouse for this window: if it shows nothing changed, the background can't reach that spot, so never click it again. Go another way, or finish the rest and end by asking them to do that part";

/// Whether the person was asked for their mouse in this goal and kept it: the agent already
/// asked them for help with a control the background can't reach.
fn mouse_kept(scratch: &Scratch) -> bool {
    scratch
        .pointer_asked
        .is_some_and(|asked| scratch.pointer != Some(asked))
}

/// A spot clicked with the person's mouse.
const MOUSE_SPOT: &str = "done with the person's mouse: the next picture shows what it did. Text or keys with no number now go to what it focused, in front";
/// Keys that went to the window in front after a click with the person's mouse.
const KEYS_IN_FRONT: &str = "typed in front, key by key, into what the mouse click focused: the next picture shows what it took";

/// The keys that type `text` in front, one each: only lowercase letters, digits and spaces,
/// which the keys name exactly ("0730p" into a time field). Other text is never changed to fit:
/// it goes the usual way.
fn front_text_keys(text: &str) -> Option<Vec<String>> {
    const MAX_FRONT_TEXT: usize = 40;
    if text.chars().count() > MAX_FRONT_TEXT {
        return None;
    }
    text.chars()
        .map(|c| match c {
            ' ' => Some("space".to_owned()),
            'a'..='z' | '0'..='9' => Some(c.to_string()),
            _ => None,
        })
        .collect()
}

/// A key that may go in front: one key with no modifier that moves or edits within a field.
/// Return, Escape and chords never do: they keep the commit rules of the background.
fn front_key(keys: &str) -> Option<String> {
    let key = keys.trim().to_ascii_lowercase();
    let single = key.chars().count() == 1 && key.chars().all(|c| c.is_ascii_alphanumeric());
    let moves = matches!(
        key.as_str(),
        "space" | "tab" | "delete" | "up" | "down" | "left" | "right" | "home" | "end"
    );
    (single || moves).then_some(key)
}

/// What a click with the person's mouse at `at` (screen points) focused, for keys with element
/// `n` (or none): `None` when `n` names something else, `Some(None)` when nothing is known under
/// the click (a spot on a canvas).
fn clicked_target(obs: &Observed, at: (f64, f64), n: Option<u32>) -> Option<Option<&Element>> {
    let (x, y) = at;
    let clicked = obs
        .snap
        .elements
        .iter()
        .rev()
        .find(|e| !e.token.is_empty() && e.frame.contains(x, y));
    let Some(n) = n else {
        return Some(clicked);
    };
    let named = element(obs, n)?;
    named.frame.contains(x, y).then_some(Some(named))
}

/// `keys` to what a click with the person's mouse focused in `win`, in front, under the same
/// lend. A password field is never typed into this way either.
#[allow(clippy::too_many_arguments)]
async fn keys_in_front(
    ctx: &AgentCtx,
    win: &WindowInfo,
    host: &dyn DriveHost,
    scratch: &mut Scratch,
    goal: &Goal,
    at: (f64, f64),
    spot: Option<&Element>,
    keys: Vec<String>,
) -> Did {
    if spot.is_some_and(|e| verify::is_secure(e) || crate::plan::names_secret(&e.label)) {
        return Did::failed(copy::DRIVE_NO_PASSWORDS);
    }
    scratch.refused = false;
    scratch.wrote = true;
    scratch.break_after = None;
    let done = host.keys_in_front(&ctx.session, win.win, &keys).await;
    ctx.tracer.mark(
        names::DRIVE_POINTER,
        Some(goal.utterance),
        Some(&ctx.name),
        json!({"front": true, "keys": keys.len(), "ok": matches!(done, Some(Ok(_)))}),
    );
    match done {
        None => Did::end(false, "stopped", DriveEnd::Cancelled),
        Some(Err(why)) => Did::failed(why),
        Some(Ok(_)) => {
            scratch.front_keys = Some((win.win, at));
            scratch.pictures = true;
            scratch.delivered = Some(StepOutcome::Done {
                action: ActionKind::Type,
                label: spot.map_or("a spot", |e| e.label.as_str()).to_owned(),
                n: 0,
                changed: true,
            });
            Did::ok(KEYS_IN_FRONT)
        }
    }
}

/// The presses that changed nothing a batch remembers.
const MAX_UNCHANGED: usize = 16;

/// A later turn pressing this again on the same screen, with the background unable to reach it.
const NO_CHANGE_AGAIN: &str =
    "that control showed no change, do not repeat it. Choose a different approach or ask for help";
/// The same, after the person kept their mouse.
const NO_CHANGE_KEPT: &str = "that control showed no change, and the person kept their mouse for this window, so it can't be clicked another way. Do not repeat it: choose a different approach, or end by asking them to click it";
/// A click the model asked to make with the mouse, which the person kept.
const MOUSE_KEPT: &str = "the person kept their mouse for this window, so that click can't go with it. Go another way, or end by asking them to click it";
/// A box or switch pressed in the background whose state the page's text doesn't carry.
const TOGGLE_PRESSED: &str = "pressed once. The page's text doesn't say whether it is on: check the next picture, and press it again only if the picture shows it off (pressed again, it goes by the person's own mouse)";
/// The same box clicked with the person's mouse.
const TOGGLE_BY_MOUSE: &str = "clicked with the person's mouse. The page's text doesn't say whether it is on: check the next picture before pressing it again";

/// A press that changed nothing: a later turn pressing it again on the same screen goes by the
/// person's mouse.
fn remember_unchanged(scratch: &mut Scratch, win: &WindowInfo, obs: &Observed, el: &Element) {
    let selector = Selector::of(el);
    scratch
        .unchanged_click
        .retain(|(w, _, s, _)| !(*w == win.win && *s == selector));
    scratch
        .unchanged_click
        .push((win.win, obs.state, selector, scratch.batch));
    let over = scratch.unchanged_click.len().saturating_sub(MAX_UNCHANGED);
    scratch.unchanged_click.drain(..over);
}

/// A click the model wants made with the person's own mouse.
fn wants_mouse(act: &Act) -> bool {
    act.verb == Verb::Click
        && act
            .how
            .as_deref()
            .is_some_and(|how| how.trim().eq_ignore_ascii_case("mouse"))
}

/// Whether the person's mouse is lent for `win`: to this goal, or already before it (an earlier
/// goal, another agent), which this goal then takes up.
fn mouse_lent(scratch: &mut Scratch, host: &dyn DriveHost, win: &WindowInfo) -> bool {
    if scratch.pointer != Some(win.win) && host.pointer_lent(win) {
        scratch.pointer = Some(win.win);
    }
    scratch.pointer == Some(win.win)
}

/// The person's mouse for `win`: already lent, or asked for once in this goal. `Ok(false)` when
/// they kept it (a no, nobody to ask, or a no earlier in this goal). Never taken without a yes.
async fn borrow_mouse(
    ctx: &AgentCtx,
    win: &WindowInfo,
    host: &dyn DriveHost,
    scratch: &mut Scratch,
    goal: &Goal,
    cause: MouseCause,
) -> Result<bool, Did> {
    if mouse_lent(scratch, host, win) {
        return Ok(true);
    }
    if scratch.pointer_asked == Some(win.win) {
        return Ok(false);
    }
    scratch.pointer_asked = Some(win.win);
    let yes = host.ask_pointer(win).await;
    ctx.tracer.mark(
        names::DRIVE_MOUSE_ASK,
        Some(goal.utterance),
        Some(&ctx.name),
        json!({"cause": cause.name(), "yes": yes}),
    );
    if !yes {
        if ctx.cancel.is_cancelled() {
            return Err(Did::end(false, "stopped", DriveEnd::Cancelled));
        }
        return Ok(false);
    }
    scratch.pointer = Some(win.win);
    Ok(true)
}

/// The control a click with the person's mouse is for.
struct MouseTarget {
    selector: Selector,
    label: String,
    /// A box or switch whose state the read doesn't carry: no change in the text says nothing.
    toggle: bool,
    /// A `select` (a row, a tab) rather than a click.
    select: bool,
    /// Its centre when read, in screen points: keys after the click go to what is there.
    at: (f64, f64),
}

/// One click at the centre of `target`'s control with the person's mouse, asked for once when it
/// is not lent yet. On a page the page is checked as by any click at the point; in an app's own
/// window the control is found again in a fresh read. The next turn sees the window.
#[allow(clippy::too_many_arguments)]
async fn mouse_click(
    ctx: &AgentCtx,
    win: &WindowInfo,
    obs: &Observed,
    target: MouseTarget,
    page: Option<&WebRequest>,
    host: &dyn DriveHost,
    scratch: &mut Scratch,
    ticket: &observation::Ticket,
    goal: &Goal,
    cause: MouseCause,
) -> Did {
    match borrow_mouse(ctx, win, host, scratch, goal, cause).await {
        Ok(true) => {}
        Ok(false) if cause == MouseCause::Repeat => return Did::failed(NO_CHANGE_KEPT),
        Ok(false) => return Did::failed(MOUSE_KEPT),
        Err(did) => return did,
    }
    let how = Pointing {
        front: true,
        wait: POINTER_SETTLE,
    };
    let pointed = match page {
        Some(page) => {
            let request = link::Request::OnPage {
                page: page.clone(),
                selector: target.selector.clone(),
                unseen: passable(obs, scratch),
            };
            by_pointer(ctx, win, &request, None, host, ticket, how, goal).await
        }
        None => in_window_by_mouse(ctx, win, &target.selector, host, ticket, goal).await,
    };
    // Whatever it did, the next turn sees the window.
    scratch.pictures = true;
    if pointed.is_ok() {
        scratch.front_keys = Some((win.win, target.at));
    }
    match pointed {
        Err(did) => did,
        Ok(Pointed::Still) if target.toggle => Did::ok(TOGGLE_BY_MOUSE),
        Ok(Pointed::Still) => Did::failed(POINTER_NO_CHANGE),
        Ok(Pointed::Moved | Pointed::Late) => {
            scratch.unchanged_click.retain(|(w, _, s, _)| {
                !(*w == win.win
                    && s.role == target.selector.role
                    && s.label == target.selector.label
                    && s.path == target.selector.path)
            });
            scratch.delivered = Some(StepOutcome::Done {
                action: if target.select {
                    ActionKind::Select
                } else {
                    ActionKind::Click
                },
                label: target.label,
                n: 0,
                changed: true,
            });
            Did::ok("done")
        }
    }
}

/// One click at the centre of `selector`'s control in an app's own window, with the person's
/// mouse (lent): read again first, so the point is where the control is now.
async fn in_window_by_mouse(
    ctx: &AgentCtx,
    win: &WindowInfo,
    selector: &Selector,
    host: &dyn DriveHost,
    ticket: &observation::Ticket,
    goal: &Goal,
) -> Result<Pointed, Did> {
    let changed = || Did {
        ok: false,
        said: "failed: the window changed. Read it again".into(),
        flow: Flow::Look,
        guided: false,
    };
    let read = || async {
        match ticket
            .read_only(ctx, ctx.driver.snapshot(&ctx.session, win.win))
            .await
        {
            Ok(Some(Ok(snap))) => Ok(snap),
            Ok(Some(Err(_))) => Err(Did::failed(copy::DRIVE_NOT_THERE)),
            Ok(None) => Err(changed()),
            Err(end) => Err(Did::end(false, "stopped", end)),
        }
    };
    let before = read().await?;
    let before_state = steady(&before);
    let Some((x, y)) = selector
        .find_unique(&before)
        .filter(|el| el.enabled && !el.secure && el.frame.w > 0. && el.frame.h > 0.)
        .map(|el| el.frame.center())
        .filter(|&(x, y)| win.frame.contains(x, y))
    else {
        return Err(Did::failed(NOT_PRESSED));
    };
    match ticket.current(ctx) {
        Ok(true) => {}
        Ok(false) => return Err(changed()),
        Err(end) => return Err(Did::end(false, "stopped", end)),
    }
    match host.click_in_front(&ctx.session, win.win, x, y).await {
        None => return Err(Did::end(false, "stopped", DriveEnd::Cancelled)),
        Some(Err(why)) => {
            ctx.tracer.mark(
                names::DRIVE_POINTER,
                Some(goal.utterance),
                Some(&ctx.name),
                json!({"front": true, "error": why}),
            );
            return Err(Did::failed(why));
        }
        Some(Ok(_)) => {}
    }
    let started = Instant::now();
    let moved = loop {
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return Err(Did::end(false, "stopped", DriveEnd::Cancelled)),
            () = sleep(POINTER_POLL) => {}
        }
        let after = read().await?;
        if steady(&after) != before_state {
            break true;
        }
        if started.elapsed() >= POINTER_SETTLE {
            break false;
        }
    };
    ctx.tracer.mark(
        names::DRIVE_POINTER,
        Some(goal.utterance),
        Some(&ctx.name),
        json!({"front": true, "changed": moved}),
    );
    Ok(if moved {
        Pointed::Moved
    } else {
        Pointed::Still
    })
}

/// A press the page did not take was looked at, and pressed again by a turn that sees the window:
/// the picture is the evidence it did not land, and this once it goes on to the ask for the mouse.
fn seen_not_landing(scratch: &Scratch, win: &WindowInfo) -> bool {
    scratch.pointer_looked == Some(win.win)
        && scratch.pointer_asked != Some(win.win)
        && scratch.picture.is_some()
}

/// A press planned without a picture that the page did not take, even clicked at its point.
const LOOK_BEFORE_THE_MOUSE: &str = "pressed, and clicked at its point, but the page did not change. The next turn shows a picture of the window: never press this again unless the picture shows the press did not land; if the page can't take it there (finished, closed or off), go another way or finish";

/// What a click at a control's centre did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pointed {
    /// The press before it had landed after all: nothing was clicked.
    Late,
    /// Clicked, and the document changed.
    Moved,
    /// Clicked (or the click failed), and the document did not change.
    Still,
}

/// How a control is clicked at its centre.
#[derive(Debug, Clone, Copy)]
struct Pointing {
    /// With the user's mouse through the host, after their yes; otherwise in the background.
    front: bool,
    /// How long the page gets to show the click.
    wait: Duration,
}

/// One click at the centre of `request`'s control, read on the page as it is now, as `how`
/// says. A page that already differs from `baseline` (an earlier press that landed late) is not
/// clicked again.
#[allow(clippy::too_many_arguments)]
async fn by_pointer(
    ctx: &AgentCtx,
    win: &WindowInfo,
    request: &link::Request,
    baseline: Option<u64>,
    host: &dyn DriveHost,
    ticket: &observation::Ticket,
    how: Pointing,
    goal: &Goal,
) -> Result<Pointed, Did> {
    let front = how.front;
    let changed = || Did {
        ok: false,
        said: "failed: the page changed. Read it again".into(),
        flow: Flow::Look,
        guided: false,
    };
    let read = || async {
        match ticket
            .read_only(ctx, ctx.driver.page_snapshot(&ctx.session, win.win))
            .await
        {
            Ok(Some(Ok(snap))) => Ok(snap),
            Ok(Some(Err(_))) => Err(Did::failed(copy::DRIVE_NOT_THERE)),
            Ok(None) => Err(changed()),
            Err(end) => Err(Did::end(false, "stopped", end)),
        }
    };
    let settle = || async {
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => Err(Did::end(false, "stopped", DriveEnd::Cancelled)),
            () = sleep(POINTER_SETTLE) => Ok(()),
        }
    };
    if baseline.is_some() {
        settle().await?;
    }
    let before = read().await?;
    let before_state = steady(&document_only(&before));
    if baseline.is_some_and(|b| b != before_state) {
        return Ok(Pointed::Late);
    }
    let Some(el) = request.target(&before, win) else {
        // A press already went out (`baseline`): it may yet show.
        return Err(if baseline.is_some() {
            Did {
                ok: false,
                said: PRESSED_THEN_MOVED.into(),
                flow: Flow::Look,
                guided: false,
            }
        } else {
            Did::failed(NOT_PRESSED)
        });
    };
    let (x, y) = (el.frame.x + el.frame.w / 2., el.frame.y + el.frame.h / 2.);
    match ticket.current(ctx) {
        Ok(true) => {}
        Ok(false) => return Err(changed()),
        Err(end) => return Err(Did::end(false, "stopped", end)),
    }
    let clicked = if front {
        host.click_in_front(&ctx.session, win.win, x, y).await
    } else {
        Some(
            ctx.driver
                .click_point(&ctx.session, win.win, x, y)
                .await
                .map_err(|e| e.to_string()),
        )
    };
    match clicked {
        None => return Err(Did::end(false, "stopped", DriveEnd::Cancelled)),
        Some(Err(why)) => {
            ctx.tracer.mark(
                names::DRIVE_POINTER,
                Some(goal.utterance),
                Some(&ctx.name),
                json!({"front": front, "error": why}),
            );
            // In the background it is one rung of the ladder: the ask for the mouse comes next.
            if front {
                return Err(Did::failed(why));
            }
            return Ok(Pointed::Still);
        }
        Some(Ok(_)) => {}
    }
    // Read again every POINTER_POLL until the page shows the click, for at most `how.wait`:
    // most pages answer in the first poll.
    let started = Instant::now();
    let moved = loop {
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return Err(Did::end(false, "stopped", DriveEnd::Cancelled)),
            () = sleep(POINTER_POLL) => {}
        }
        let after = read().await?;
        if steady(&document_only(&after)) != before_state {
            break true;
        }
        if started.elapsed() >= how.wait {
            break false;
        }
    };
    ctx.tracer.mark(
        names::DRIVE_POINTER,
        Some(goal.utterance),
        Some(&ctx.name),
        json!({"front": front, "changed": moved}),
    );
    Ok(if moved {
        Pointed::Moved
    } else {
        Pointed::Still
    })
}

/// The verified close control of what covers `page` now, after waiting out its countdown, or
/// the action's result when there is nothing to press. The pixels stay on this Mac: they only
/// locate and bind the control.
async fn cover(
    ctx: &AgentCtx,
    win: &WindowInfo,
    page: &WebRequest,
    host: &dyn DriveHost,
    ticket: &observation::Ticket,
) -> Result<Box<dismiss::Target>, Did> {
    let changed = || Did {
        ok: false,
        said: "failed: the page changed. Read it again".into(),
        flow: Flow::Look,
        guided: false,
    };
    let started = Instant::now();
    let mut prior: Option<dismiss::Timer> = None;
    loop {
        let read = async {
            let snap = ctx.driver.page_snapshot(&ctx.session, win.win).await.ok()?;
            Some((snap, verify::capture(ctx, win).await))
        };
        let (snap, png) = match ticket.read_only(ctx, read).await {
            Ok(Some(Some(seen))) => seen,
            Ok(Some(None)) => return Err(Did::failed(copy::DRIVE_NOT_THERE)),
            Ok(None) => return Err(changed()),
            Err(end) => return Err(Did::end(false, "stopped", end)),
        };
        if snap.info.win != win.win || !page.matches_exactly(&snap, win) {
            return Err(changed());
        }
        let Some(png) = png else {
            return Err(Did::failed(
                "I may not look at this page, so I can't find its close control",
            ));
        };
        let waited = prior.take();
        let after_wait = waited.is_some();
        let Ok((snap, found)) = tokio::task::spawn_blocking(move || {
            let found = dismiss::probe(&snap, &png, waited.as_ref());
            (snap, found)
        })
        .await
        else {
            return Err(Did::failed(COVER_UNVERIFIED));
        };
        match found {
            Ok(dismiss::Probe::Ready(target)) => return Ok(target),
            Ok(dismiss::Probe::Clear(Some(icon))) => {
                return Ok(Box::new(dismiss::Target::new(page.clone(), &snap, icon)));
            }
            Ok(dismiss::Probe::Clear(None)) => return Err(Did::failed("nothing covers the page")),
            Ok(dismiss::Probe::Waiting(timer)) => {
                let seconds = timer.seconds();
                if started.elapsed() + Duration::from_secs(u64::from(seconds)) > COVER_WAIT {
                    return Err(Did::failed(
                        "the pop-up counts down longer than I can wait. Leave the page or ask",
                    ));
                }
                let panel = host.progress(Progress::CheckPageCover);
                for left in (1..=seconds).rev() {
                    if !panel {
                        ctx.ui.send(CoreMsg::Bar(bar_driving(
                            &ctx.name,
                            &format!("Waiting for the pop-up · {left} s"),
                        )));
                    }
                    match ticket.read_only(ctx, sleep(Duration::from_secs(1))).await {
                        Ok(Some(())) => {}
                        Ok(None) => return Err(changed()),
                        Err(end) => return Err(Did::end(false, "stopped", end)),
                    }
                }
                prior = Some(timer);
            }
            Err(dismiss::Blocked) if after_wait => {
                return Err(Did::failed(
                    "the countdown ended without a close control I can verify. Read the page again",
                ));
            }
            Err(dismiss::Blocked) => return Err(Did::failed(COVER_UNVERIFIED)),
        }
    }
}

// ---------------------------------------------------------------- the loop

/// Why a `leave` left the page, for the person: the model's words, else its note.
fn leave_reason(act: &Act, note: &str) -> String {
    let why = act
        .text
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(note.trim());
    if why.is_empty() {
        copy::DRIVE_UNSUITABLE.into()
    } else {
        clip(why, 200)
    }
}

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
    drive_from(ctx, start, goal, host, seed, None).await
}

/// [`drive`] on `page`, a web page already open and verified in `start`. Every turn reads only
/// that page's document, and every action on it checks its address first. The loop can follow
/// the page within its site; [`Driven::page`] is where it ended.
pub async fn drive_page(
    ctx: &AgentCtx,
    start: &WindowInfo,
    goal: &Goal,
    host: &dyn DriveHost,
    page: WebRequest,
) -> Driven {
    drive_from(ctx, start, goal, host, Vec::new(), Some(page)).await
}

async fn drive_from(
    ctx: &AgentCtx,
    start: &WindowInfo,
    goal: &Goal,
    host: &dyn DriveHost,
    seed: Vec<String>,
    mut page: Option<WebRequest>,
) -> Driven {
    let limits = ctx.cfg.drive;
    let mut win = start.clone();
    let mut turns = 0;
    let mut actions = ActionLog::default();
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
        &mut page,
    )
    .await;
    show_end(ctx, &end);
    Driven {
        end,
        turns,
        actions: actions.attempts,
        last_action: actions.last,
        win,
        page,
        cant_tell,
    }
}

/// The bar (and speech) at the end: an answer or a question stays up, and so does why the
/// loop stopped.
fn show_end(ctx: &AgentCtx, end: &DriveEnd) {
    match end {
        DriveEnd::Done {
            answer: Some(answer),
        } => {
            ctx.ui.send(CoreMsg::Bar(bar_answer(&ctx.name, answer)));
            if ctx.cfg.speak_confirms {
                ctx.ui.send(CoreMsg::Speak {
                    text: answer.clone(),
                });
            }
        }
        DriveEnd::Asked(q) => ctx.ui.send(CoreMsg::Bar(bar_waiting(&ctx.name, q))),
        DriveEnd::Stopped(text) | DriveEnd::Unsuitable(text) => {
            ctx.ui.send(CoreMsg::Bar(bar_problem(&ctx.name, text)));
        }
        DriveEnd::Done { answer: None }
        | DriveEnd::Cancelled
        | DriveEnd::Ended(_)
        | DriveEnd::Handoff => {}
    }
}

/// When a goal's time is up. The time the user holds the agent (a pause, a countdown:
/// [`PauseGate::held_for`]) is not the goal's, and moves the end back by as much.
pub(crate) struct Deadline<'a> {
    gate: &'a PauseGate,
    /// The end with nothing held.
    ends: Instant,
    /// What the gate had held before the goal.
    before: Duration,
}

impl<'a> Deadline<'a> {
    pub(crate) fn new(gate: &'a PauseGate, total: Duration) -> Self {
        Self {
            gate,
            ends: Instant::now() + total,
            before: gate.held_for(),
        }
    }

    fn at(&self) -> Instant {
        self.ends + self.gate.held_for().saturating_sub(self.before)
    }

    pub(crate) fn passed(&self) -> bool {
        Instant::now() >= self.at()
    }

    /// Returns once the time is up.
    pub(crate) async fn wait(&self) {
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
    actions: &mut ActionLog,
    cant_tell: &mut Option<String>,
    limits: crate::config::DriveLimits,
    seed: Vec<String>,
    // The pinned web page: handed in, named by the goal, or found open on the first turn.
    page: &mut Option<WebRequest>,
) -> DriveEnd {
    let local_progress = host.progress(Progress::ReadWindow);
    if !local_progress {
        ctx.ui
            .send(CoreMsg::Bar(bar_driving(&ctx.name, copy::DRIVE_START)));
    }
    if !host.enter(win).await {
        return DriveEnd::Cancelled;
    }
    let leased = host.manages_leases();
    let mut ticket = match observation::Ticket::new(ctx, win, leased) {
        Ok(ticket) => ticket,
        Err(end) => return end,
    };
    // The windows on screen when the run began: a titled one of the driven app that is not
    // among them was opened by the loop, and the loop goes on in it.
    let mut known: HashSet<WindowRef> = ctx
        .driver
        .visible_windows()
        .await
        .unwrap_or_default()
        .iter()
        .map(|w| w.win)
        .chain([win.win])
        .collect();
    let mut history: Vec<String> = seed;
    let mut scratch = Scratch::default();
    let launch = launch_follow_up(&goal.text);
    // What the launch leaves to do, as the done check reads it. Words the user adds join it.
    let mut follow_up = launch.as_ref().map(|l| Launch {
        pending: l.pending,
        page: None,
        follow_up: l.follow_up.clone(),
    });
    let mut required = Required::for_goal(goal, launch.as_ref());
    let mut pending = launch.as_ref().map(|l| l.pending);
    if page.is_none() {
        *page = launch.and_then(|l| l.page);
    }
    let browser_controls = browser_navigation(goal);
    let mut navigated = false;
    // How many tabs the pinned page's window had when the last batch ran: one more after a step
    // means the step opened a tab.
    let mut tabs_before: Option<usize> = None;
    let mut rejected = None;
    let mut repeats = 0;
    // Each batch that ran, with the screen it ran on (its state and styles), and the last one.
    // The batch that just ran, planned again on a screen it ran on before, goes round in a
    // cycle (a toggle pressed on and off). Other steps in between are another round, and the
    // same batch on a screen it left unchanged is the in-a-row checks' to judge (a key that
    // moves the caret, a wait for a page).
    let mut ran: std::collections::HashSet<(u64, String, String)> =
        std::collections::HashSet::new();
    let mut last_ran: Option<(u64, String, String)> = None;
    let mut cycled = false;
    // A batch the model said finishes the goal, run in full: the next look goes to the audit as
    // its "done", without a model turn.
    let mut claimed: Option<TurnAnswer> = None;
    // Each window's `<styles>` block as the run first saw it.
    let mut styles_from: Vec<(wingsuit_proto::screen::WindowRef, String)> = Vec::new();
    // What the agent read in the windows it left.
    let mut read_before = ReadBefore::default();
    let mut reminded = false;
    let mut rejections = 0;
    // How many times a "done" was planned again because the window changed under it.
    let mut restaled = 0;
    // The model's own checklist for a goal with several parts, as its latest turn wrote it.
    let mut checklist: Option<String> = None;
    // The most checklist parts settled so far, and the quick turns since that rose.
    let mut settled_best = 0;
    let mut settled_idle = 0;
    // Whether a "done" with parts of its checklist unfinished was already sent back once.
    let mut unfinished_sent_back = false;
    // Whether the agent went past its window (an app opened, a page gone to), and whether a
    // hand-back from one that never did was already sent to look first.
    let mut looked_elsewhere = false;
    let mut sent_to_look = false;
    let mut retry_plan = false;
    // How hard the next turn thinks; `harder` asks the next turn to escalate.
    let mut mind = Mind::Quick;
    let mut harder = false;
    // The mind of the last turn a model planned.
    let mut last_mind: Option<Mind> = None;
    // The reasoning model failed once (slow or unreachable): the planner carries the goal.
    let mut reason_down = false;
    // The planner said nothing in its time once and handed its turn to the reasoning model.
    let mut planner_slow = false;
    // A question a quick turn drafted, held while the reasoning model tries to resolve it.
    let mut drafted: Option<String> = None;
    // Whether this goal already held a question back from the person once.
    let mut held_question = false;
    let mut escalations = 0;
    // The latest batch's first menu command that changed nothing visible, and whether a
    // "done" after one was already sent back for a check. (A click that changed nothing is a
    // setback already, with its own "check the result".)
    let mut quiet_press: Option<String> = None;
    let mut doubted = false;
    // Whether a "done" after a failed step was already sent back for a check.
    let mut failure_doubted = false;
    // Whether the browser tab the agent is in, which could not be verified, was already hidden
    // once since it came to that window.
    let mut hid_tab = false;
    // The whole goal's time, turns and actions together. Checked between actions, never in
    // the middle of one: an action is never cut off on its way to the app.
    let total = if ctx
        .llm
        .as_ref()
        .is_some_and(|llm| llm.uses_cloud_for(LlmRole::Plan))
    {
        limits.cloud_total_ms
    } else {
        limits.local_total_ms
    };
    let ends = Deadline::new(&ctx.gate, Duration::from_millis(u64::from(total)));
    let too_long = || DriveEnd::Stopped(copy::DRIVE_TOO_LONG.into());
    // The goal with what the user added while the loop worked.
    let mut steered = goal.clone();
    // What they added that no plan has read yet.
    let mut unheard = Unheard {
        host,
        words: Vec::new(),
    };
    loop {
        if *turns >= limits.max_turns {
            return DriveEnd::Stopped(copy::DRIVE_BUDGET.into());
        }
        if ends.passed() {
            return too_long();
        }
        // A pause (barge-in, or the user taking the window back) holds the loop here; Stop
        // ends it.
        match ticket.begin(ctx).await {
            Err(end) => return end,
            Ok(true) => {
                // Keep completed actions, never a picture or permission to
                // follow a changed page from the interrupted observation.
                scratch.looked = None;
                navigated = false;
                retry_plan = true;
                if *turns > 0 {
                    history.push("The user changed the view. Read it again. Keep completed steps and never repeat an input that may have landed.".into());
                }
            }
            Ok(false) => {}
        }
        // Blackout: never observed, never acted on. A private browsing window neither. A macOS
        // prompt is the user's to answer: never observed either.
        if !ctx.cfg.blackout_list().allows(&win.bundle_id) {
            return blocked_end(ctx, copy::blackout(&win.app_name));
        }
        if web::private_browser_window(win) {
            return blocked_end(ctx, copy::PRIVATE_WINDOW);
        }
        if sysprompt::is_prompt(win) {
            return blocked_end(ctx, copy::MACOS_PROMPT);
        }
        let first = *turns == 0 && history.is_empty();
        // A shortcut can do the whole goal on the first turn, without a model.
        let mut shortcut = None;
        if first && let Some(request) = link::Request::parse(&goal.text) {
            let line = host.line("Click");
            let end = request.run(ctx, win, goal, &mut actions.attempts).await;
            host.line_end(
                line,
                matches!(
                    end,
                    DriveEnd::Ended(StepOutcome::Done { .. } | StepOutcome::WouldDo { .. })
                ),
            );
            shortcut = Some(end);
        } else if first && page.is_none() {
            shortcut = fields::run(ctx, win, goal).await;
            if shortcut.is_none() {
                shortcut = edit::run(ctx, win, goal, host, actions, &ends).await;
            }
            if shortcut.is_none() {
                shortcut = format::run(ctx, win, goal, host, actions, &ends).await;
            }
        }
        if let Some(end) = shortcut {
            // What the user said or typed while it worked changes the goal: with a model to
            // plan with, the loop goes on with it rather than end on a goal they changed.
            let added = if ctx.llm.is_some() {
                added_before_done(&end, host)
            } else {
                None
            };
            let Some(added) = added else {
                return end;
            };
            // The shortcut's steps are not in the history: the plan is told they did the goal.
            history.push("The goal as it read before the user added to it is done.".into());
            take_added(
                &added,
                &mut unheard,
                &mut steered,
                &mut follow_up,
                &mut required,
                &mut history,
            );
            continue;
        }
        let Some(llm) = ctx.llm.as_ref() else {
            return DriveEnd::Stopped(copy::DRIVE_NO_MODEL.into());
        };
        let setback = std::mem::take(&mut harder);
        if setback && mind == Mind::Quick && !reason_down && can_escalate(llm) {
            mind = Mind::Deep;
        }
        // The reasoning model thinks hard where something must be worked out: its first turn,
        // and a turn after a setback. Carrying on after a step that worked, it thinks less.
        let careful = setback || last_mind != Some(Mind::Deep);
        if page.is_some() && web::Browser::from_bundle_id(&win.bundle_id).is_none() {
            return DriveEnd::Stopped(copy::DRIVE_PAGE_CHANGED.into());
        }
        let added = host.steer();
        if !added.is_empty() {
            take_added(
                &added,
                &mut unheard,
                &mut steered,
                &mut follow_up,
                &mut required,
                &mut history,
            );
        }
        let goal = &steered;
        *turns += 1;
        let turn = *turns;
        if turn > 1 {
            host.progress(if std::mem::take(&mut retry_plan) || rejected.is_some() {
                Progress::RetryPlan
            } else {
                Progress::CheckResult
            });
        }
        // Locked, every window reads empty and no action lands: no turn can do anything.
        if ctx.driver.screen_locked().await {
            return blocked_end(ctx, copy::SCREEN_LOCKED);
        }
        let existing_page = web::Browser::from_bundle_id(&win.bundle_id)
            .filter(|_| page.is_none() && !browser_controls);
        // After a setback the turn sees more, a bounded number of times per goal: in the cloud
        // a picture of the window, on this Mac the screen's words.
        let mut escalate = scratch.widen && escalations < MAX_ESCALATIONS;
        let mut deep =
            escalate && llm.uses_cloud_for(mind.role()) && llm.uses_cloud_for(LlmRole::Deep);
        let scope = if page.is_some() || existing_page.is_some() {
            Scope::Page
        } else {
            Scope::Window
        };
        let (wide, read_screen) = (scratch.widen, escalate && !deep);
        let read = observe(
            ctx,
            win,
            goal,
            scratch.looked.take(),
            scope,
            wide,
            read_screen,
        );
        let mut obs = match ticket.read_only(ctx, read).await {
            Ok(Some(Ok(o))) => o,
            Ok(Some(Err(wingsuit_hands::DriverError::ScreenLocked))) => {
                return blocked_end(ctx, copy::SCREEN_LOCKED);
            }
            Ok(Some(Err(e))) => {
                // The window closed under the loop: its app's other window is where it goes on.
                let Some(next) = after_close(ctx, win).await else {
                    return DriveEnd::Ended(StepOutcome::Failed(e.to_string()));
                };
                let closed = clip(&win.title, 60);
                if let Err(end) = move_into(ctx, win, next, host).await {
                    return end;
                }
                history.push(format!(
                    "the window \"{closed}\" closed; the loop goes on in {}'s window \"{}\"",
                    win.app_name,
                    clip(&win.title, 60)
                ));
                *page = None;
                ticket = match observation::Ticket::new(ctx, win, leased) {
                    Ok(ticket) => ticket,
                    Err(end) => return end,
                };
                *turns -= 1;
                continue;
            }
            Ok(None) => continue,
            Err(end) => return end,
        };
        // A window the last batch opened late, after its own check: this turn works in it.
        if turn > 1
            && let Some(next) = opened_window(ctx, win, &mut known).await
        {
            if let Err(end) = move_into(ctx, win, next, host).await {
                return end;
            }
            history.push(format!(
                "{} opened a window, \"{}\": the loop goes on in it",
                win.app_name,
                clip(&win.title, 60)
            ));
            *page = None;
            ticket = match observation::Ticket::new(ctx, win, leased) {
                Ok(ticket) => ticket,
                Err(end) => return end,
            };
            *turns -= 1;
            continue;
        }
        scratch.widen = false;
        // A window that asks to Allow access is a macOS prompt, whatever app shows it: never
        // listed to the model, never clicked.
        if sysprompt::asks_to_allow(&obs.snap) {
            return blocked_end(ctx, copy::MACOS_PROMPT);
        }
        // The user can start an activity in a page that was already open.
        // Pin it exactly as we do a page opened in this turn, before any
        // observation is sent or a model-provided action can be attempted.
        // A tab whose address cannot be read is never shown or acted in. Each time the agent
        // comes to it, it gets one turn with it hidden, to go to an address or open the window
        // the request is about.
        let mut hidden = false;
        if let Some(browser) = existing_page {
            match web::https_address(&obs.snap, win) {
                Some(address) => {
                    *page = Some(WebRequest {
                        browser: Some(browser),
                        url: address.to_owned(),
                    });
                }
                None if !hid_tab => {
                    hid_tab = true;
                    hidden = true;
                    (escalate, deep) = (false, false);
                    let read = observe(ctx, win, goal, None, Scope::Hidden, false, false);
                    obs = match ticket.read_only(ctx, read).await {
                        Ok(Some(Ok(o))) => o,
                        Ok(Some(Err(e))) => {
                            return DriveEnd::Ended(StepOutcome::Failed(e.to_string()));
                        }
                        Ok(None) => continue,
                        Err(end) => return end,
                    };
                    history.push(copy::DRIVE_TAB_HIDDEN.into());
                }
                None => return DriveEnd::Stopped(copy::DRIVE_PAGE_CHANGED.into()),
            }
        }
        if let Some(target) = page.as_mut() {
            // A click can navigate within this site. Pin the next action to
            // the newly observed URL. Never send an unrelated tab to Plan.
            if navigated {
                win.title.clone_from(&obs.snap.info.title);
                if let Some(address) = web::https_address(&obs.snap, win)
                    && let Some((host, _)) = web::https_parts(&target.url)
                    && let Some((actual, _)) = web::https_parts(address)
                    && host.eq_ignore_ascii_case(actual)
                {
                    target.url = address.to_owned();
                }
            } else if obs.snap.info.win == win.win && obs.snap.info.title != win.title {
                // A page's title changes as it loads, or with its own news ("(1) Inbox"): the
                // same address in the same window is the same page. Another tab is not.
                let mut retitled = win.clone();
                retitled.title.clone_from(&obs.snap.info.title);
                if target.matches_exactly(&obs.snap, &retitled) {
                    *win = retitled;
                }
            }
            // A tab that crashed under a step shows no page at all: it gets a moment, then a
            // reload. A step that opened another site in a new tab, in front of the page: that
            // tab is closed. Either way the run goes on when the same site shows again.
            let gone = if target.loaded_address(&obs.snap, win).is_some() {
                None
            } else if navigated
                && obs.snap.info.win == win.win
                && let Some(before) = tabs_before
                && tab_buttons(&obs.snap) > before
            {
                Some(PageGone::NewTab { before })
            } else if lost_document(&obs.snap, win) {
                Some(PageGone::Blank)
            } else {
                None
            };
            if let Some(gone) = gone {
                let looking = (scope, wide, read_screen);
                match recover_page(ctx, &ticket, win, goal, target, looking, gone).await {
                    Ok(LostPage::Back { obs: fresh, note }) => {
                        obs = *fresh;
                        history.extend(note.map(String::from));
                    }
                    Ok(LostPage::Gone(why)) => return DriveEnd::Stopped(why.into()),
                    Ok(LostPage::Paused) => continue,
                    Err(end) => return end,
                }
            }
            let Some(address) = target.loaded_address(&obs.snap, win) else {
                return DriveEnd::Stopped(copy::DRIVE_PAGE_CHANGED.into());
            };
            // A known redirect can change the origin or article path on load.
            // Pin the plan and its commit check to the actual document.
            target.url = address.to_owned();
            tabs_before = Some(tab_buttons(&obs.snap));
            if turn == 1 {
                history.push("The requested page is open and verified.".into());
            }
        }
        // This guidance is specific to the current editor. Leaving it in history
        // after New Note can prompt a smaller model to recreate the note.
        if win.bundle_id == "com.apple.Notes"
            && wants_fresh_note(goal)
            && let Some(body) = obs.snap.elements.iter().find(|e| e.role == "AXTextArea")
        {
            let value = body.value.as_deref().map(str::trim);
            if let Some((id, written)) = &scratch.note_write {
                if *id == win.win && value == Some(written.trim()) {
                    obs.text.push_str(NOTE_VERIFIED);
                    obs.text.push('\n');
                }
            } else if value.is_none_or(|v| !v.is_empty()) {
                obs.text.push_str(FRESH_NOTE);
                obs.text.push('\n');
            }
        }
        // The fonts as the run found them, once they changed: what was there before is not the
        // agent's to undo.
        match styles_from.iter().find(|(w, _)| *w == win.win) {
            Some((_, start)) => {
                if let Some(block) = styles_at_start(start, &obs.styles)
                    && let Some(at) = obs.text.find(&obs.styles)
                {
                    obs.text.insert_str(at + obs.styles.len(), &block);
                }
            }
            None if !obs.styles.is_empty() => styles_from.push((win.win, obs.styles.clone())),
            None => {}
        }
        let before = read_before.turn(win.win, &obs.text);
        obs.text.push_str(&before);
        let keep = limits.history.max(1);
        let recent = &history[history.len().saturating_sub(keep)..];
        let text = turn_text(
            goal,
            checklist.as_deref(),
            recent,
            &obs,
            turn,
            limits.max_turns,
        );
        let span = ctx
            .tracer
            .start(names::DRIVE_TURN)
            .utterance(goal.utterance)
            .agent(&ctx.name)
            .attr("turn", json!(turn))
            .attr(
                "mind",
                json!(match mind {
                    Mind::Quick => "quick",
                    Mind::Deep => "deep",
                }),
            );
        let mut cost = TurnCost::default();
        if turn == 1 {
            host.progress(if obs.reading_file {
                Progress::ReadDocument
            } else {
                Progress::Plan
            });
        }
        // Whether this turn was meant to see the window, so a turn that asked for a picture and
        // got none is never asked again for it.
        let claim = claimed.take();
        let seeing = claim.is_none() && (deep || scratch.pictures);
        let image = if seeing {
            turn_image(ctx, win, &obs, page.is_some()).await
        } else {
            None
        };
        scratch.picture = image.as_ref().map(|(_, picture)| *picture);
        // What this turn saw, for the audit of a "done" judged from it.
        let seen = image.as_ref().map(|(png, _)| png.clone());
        let mut span = span.attr("image", json!(image.is_some()));
        if page.is_some() {
            span = span.attr(
                "page_area",
                json!(web::document_cut(&obs.snap).map_or_else(|why| why, |_| "ok".into())),
            );
            if turn == 1 {
                span = span.attr("page_geometry", json!(web::page_geometry(&obs.snap)));
            }
        }
        if escalate {
            escalations += 1;
        }
        let span = span.attr("claim", json!(claim.is_some()));
        if claim.is_none() {
            last_mind = Some(mind);
        }
        let (plan, model, ms) = match claim {
            Some(plan) => (Ok(plan), String::new(), 0),
            None => tokio::select! {
                biased;
                d = decide(ctx, host, llm, text, turn == 1, (mind, careful), &mut cost, &ticket, image) => d,
                () = ends.wait() => {
                    span.attr("outcome", json!("too long")).end();
                    return too_long();
                }
            },
        };
        let span = span
            .attr("model", json!(model))
            .attr("ms", json!(ms))
            .attr("attempts", json!(cost.attempts))
            .attr("input_tokens", json!(cost.input_tokens))
            .attr("output_tokens", json!(cost.output_tokens));
        let plan = match plan {
            Ok(p) => p,
            Err(NoPlan::End(end)) => {
                span.attr(
                    "outcome",
                    json!(if end == DriveEnd::Cancelled {
                        "cancelled"
                    } else {
                        "stopped"
                    }),
                )
                .end();
                return end;
            }
            Err(NoPlan::Stale) => {
                span.attr("outcome", json!("view_changed")).end();
                continue;
            }
            Err(no) => {
                let span = span.attr("outcome", json!("stopped"));
                match &no {
                    NoPlan::Unreachable(why) => span.attr("error", json!(clip(why, 200))).end(),
                    _ => span.end(),
                }
                // The reasoning model could not resolve a drafted question: the person gets it.
                if let Some(q) = drafted.take() {
                    // Its reply goes on with the goal as the user corrected it.
                    unheard.words.clear();
                    return DriveEnd::Asked(q);
                }
                match (mind, &no) {
                    // Slow or unreachable: the planner carries on without it, unless the
                    // planner was too slow already.
                    (Mind::Deep, NoPlan::Slow | NoPlan::Unreachable(_)) if !planner_slow => {
                        mind = Mind::Quick;
                        reason_down = true;
                        retry_plan = true;
                        continue;
                    }
                    // And the other way: the reasoning model takes the turn of a planner that
                    // can't be reached, or said nothing in its time.
                    (Mind::Quick, NoPlan::Unreachable(_) | NoPlan::Slow)
                        if !reason_down && can_escalate(llm) =>
                    {
                        planner_slow |= matches!(no, NoPlan::Slow);
                        mind = Mind::Deep;
                        retry_plan = true;
                        continue;
                    }
                    // Two answers the planner garbled: the reasoning model takes the turn.
                    (Mind::Quick, NoPlan::Confused) if !reason_down && can_escalate(llm) => {
                        mind = Mind::Deep;
                        retry_plan = true;
                        continue;
                    }
                    _ => return DriveEnd::Stopped(no.stopped().into()),
                }
            }
        };
        drafted = None;
        unheard.words.clear();
        let before = checklist.as_deref().map(Tally::of);
        if let Some(list) = &plan.checklist {
            // Line by line, as the model wrote it: only its length is cut.
            checklist = Some(list.trim().chars().take(MAX_CHECKLIST).collect());
        }
        // A quick model that lost track of a long job hands it to the reasoning model, which
        // keeps it from the next turn on, with a picture.
        let lost = (mind == Mind::Quick && !plan.done && plan.ask.is_none())
            .then(|| {
                lost_track(
                    before,
                    checklist.as_deref().map(Tally::of),
                    &mut settled_best,
                    &mut settled_idle,
                )
            })
            .flatten();
        if lost.is_some() {
            harder = true;
            scratch.widen = true;
        }
        span.attr("actions", json!(plan.actions.len()))
            .attr("done", json!(plan.done))
            .attr("note", json!(plan.note))
            .attr("checklist", checklist_counts(checklist.as_deref()))
            .end();
        match ticket.current(ctx) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(end) => return end,
        }
        // A "done" read from a window that changed while the model planned (a page still
        // filling in when it was read) stands on a view that is gone: it is planned again from
        // the window as it is now, a bounded number of times, never judged from the old view.
        if plan.done && plan.actions.is_empty() && plan.ask.is_none() && restaled < MAX_RESTALE {
            let scope = if hidden { Scope::Hidden } else { scope };
            match ticket.read_only(ctx, view_state(ctx, win, scope)).await {
                Ok(Some(Ok(Some(now)))) if now != obs.state => {
                    restaled += 1;
                    retry_plan = true;
                    history.push(CHANGED_SINCE_READ.into());
                    continue;
                }
                Err(end) => return end,
                _ => {}
            }
        }
        // A "done" the audit already accepted, so it is not audited again.
        let mut settled = false;
        if plan.done && plan.actions.is_empty() && plan.ask.is_none() {
            if let Some(verb) = actions.unresolved {
                // A write that failed may have landed in part, and a run with no real result
                // has nothing to stand on: either ends here.
                if (verb == Verb::Type && actions.partial) || actions.last.is_none() {
                    return DriveEnd::Stopped(
                        "I couldn't verify the last step. I stopped without repeating it.".into(),
                    );
                }
                // After real work, a failed step is evidence against "done", not a veto: the
                // agent checks the window once more, on an escalated turn; a second "done"
                // stands.
                if !failure_doubted {
                    failure_doubted = true;
                    retry_plan = true;
                    harder = true;
                    scratch.widen = true;
                    history.push(format!(
                        "{} failed, so the goal may not be reached. Check the window against every part of the goal; finish only if it shows the goal reached, otherwise reach it another way",
                        verb.as_str()
                    ));
                    continue;
                }
            }
            // The agent's own checklist judges its "done" first. Parts blocked on the person,
            // with what it found, are the job handed back: a question to them, never "done", and
            // never a failure for what only they can do. Parts not started are sent back once;
            // the part it was doing (`[>]`) is the one this "done" finished.
            if let Some(tally) = checklist.as_deref().map(Tally::of)
                && tally.waiting + tally.blocked > 0
            {
                if tally.waiting == 0
                    && let Some(found) = plan.answer.as_deref().filter(|a| !a.trim().is_empty())
                {
                    // What a part needs is most often on this Mac already: an agent that never
                    // left its window looks once before the person is handed the rest.
                    if !looked_elsewhere && !sent_to_look {
                        sent_to_look = true;
                        retry_plan = true;
                        harder = true;
                        scratch.widen = true;
                        history.push(LOOK_BEFORE_HANDING_BACK.into());
                        continue;
                    }
                    return DriveEnd::Asked(clip(found, MAX_ASK));
                }
                if !unfinished_sent_back {
                    unfinished_sent_back = true;
                    retry_plan = true;
                    history.push(format!(
                        "Not done: your checklist still has {} part(s) left and {} blocked. Do the parts left. For parts only the person can do, end by asking: say what is done, what is left and what you need from them.",
                        tally.waiting, tally.blocked
                    ));
                    continue;
                }
            }
            let missing = if required.write && !actions.wrote {
                Some(
                    "The requested text has not been written. Continue in the verified document or ask for help.",
                )
            } else if required.save && !actions.saved {
                Some(
                    "The requested save has not been verified. Use Save in the correct document or ask for help.",
                )
            } else if required.after_save.is_some() {
                Some("The app requested after Save has not opened. Open it or ask for help.")
            } else if required.answer && plan.answer.as_deref().is_none_or(|s| s.trim().is_empty())
            {
                Some(
                    "The question is still unanswered. Read the window and supply the requested answer, or ask for clarification.",
                )
            } else if matches!(pending, Some(FollowUp::Act | FollowUp::Scroll)) {
                Some(FOLLOW_UP_UNVERIFIED)
            } else {
                None
            };
            // "Open X and finish Y" with Y found done already (a puzzle solved earlier): with
            // nothing changed (a look changes nothing) and a second "done", the window decides.
            // The audit sees it reached, or the agent hears why not and goes on, as often as a
            // rejected "done" may be sent back.
            if let Some(message) = missing {
                if !reminded {
                    reminded = true;
                    retry_plan = true;
                    harder = true;
                    scratch.widen = true;
                    history.push(message.into());
                    continue;
                }
                // The words only suggest the part: in the cloud the window decides, by the
                // audit. An answer the person asked for can't be read off the window.
                let judged = !required.answer || plan.answer.is_some();
                if judged {
                    host.progress(Progress::CheckResult);
                }
                let verdict = if judged && !ctx.cfg.dry_run && llm.uses_cloud_for(LlmRole::Plan) {
                    audit_claim(
                        ctx,
                        llm,
                        win,
                        &obs,
                        page.is_some(),
                        goal,
                        mind,
                        Claim {
                            state: turn_text(
                                goal,
                                checklist.as_deref(),
                                recent,
                                &obs,
                                turn,
                                limits.max_turns,
                            ),
                            seen: seen.clone(),
                            answer: plan.answer.clone(),
                        },
                    )
                    .await
                } else {
                    None
                };
                match verdict {
                    Some(Verdict::Achieved) => settled = true,
                    Some(Verdict::NotAchieved(reason)) => {
                        if rejections >= MAX_REJECTIONS {
                            return audit_refused(plan.answer.as_deref(), &reason);
                        }
                        rejections += 1;
                        retry_plan = true;
                        harder = true;
                        scratch.widen = true;
                        history.push(format!("Not done yet: {}", clip(&reason, 160)));
                        continue;
                    }
                    _ => return DriveEnd::Stopped(copy::DRIVE_INCOMPLETE.into()),
                }
            }
            // A menu command that changed nothing is evidence against "done". The agent checks
            // the window once more, on an escalated turn; a second "done" stands.
            if !doubted && let Some(press) = quiet_press.take() {
                doubted = true;
                retry_plan = true;
                harder = true;
                scratch.widen = true;
                history.push(format!(
                    "{press} changed nothing visible, so the goal may not be reached. Check the window against every part of the goal; finish only if it shows the goal reached"
                ));
                continue;
            }
            if actions.last.is_none() && plan.answer.is_none() && !settled {
                return DriveEnd::Stopped(copy::DRIVE_INCOMPLETE.into());
            }
        }
        // With the tab hidden, the one way on is another app or a page opened in the
        // background (`go` opens it beside the tab, never in it): anything else stays in a
        // page that cannot be verified.
        if hidden
            && (plan
                .actions
                .iter()
                .any(|a| !matches!(a.verb, Verb::Open | Verb::Go))
                || (plan.actions.is_empty() && plan.ask.is_none()))
        {
            return DriveEnd::Stopped(copy::DRIVE_PAGE_CHANGED.into());
        }
        // Reading a file changes nothing: only a hand-off to the file tools may follow.
        if obs.reading_file && plan.actions.iter().any(|a| a.verb != Verb::Files) {
            return DriveEnd::Stopped(
                "I couldn't answer from this document alone. I left it unchanged.".into(),
            );
        }
        let note = clip(&plan.note, 60);
        if !local_progress && !note.is_empty() && !plan.done && plan.ask.is_none() {
            ctx.ui.send(CoreMsg::Bar(bar_driving(&ctx.name, &note)));
        }
        if let Some(q) = plan.ask {
            let q = clip(&q, MAX_ASK);
            // The person already kept their mouse in this goal: the agent hit a control the
            // background can't reach, and asking them is the way on.
            if mouse_kept(&scratch) {
                return DriveEnd::Asked(q);
            }
            // Before the person is asked, the reasoning model gets one look to resolve it.
            if mind == Mind::Quick && !reason_down && can_escalate(llm) {
                mind = Mind::Deep;
                retry_plan = true;
                held_question = true;
                scratch.widen = true;
                history.push(format!("{BEFORE_ASKING} {q}"));
                drafted = Some(q);
                continue;
            }
            // With no stronger model to hand it to, the first question is held once all the
            // same: the agent works out what it can before it hands the person the problem.
            // Asked again, or with no turn left, it goes out.
            if !held_question && *turns < limits.max_turns && !ends.passed() {
                held_question = true;
                retry_plan = true;
                scratch.widen = true;
                history.push(held(&q));
                continue;
            }
            return DriveEnd::Asked(q);
        }
        // Done means the observation shows the goal reached: with actions still to run, they
        // run and the next turn checks.
        if plan.done && plan.actions.is_empty() {
            if scratch.note_write_blocked {
                return DriveEnd::Stopped(
                    "I couldn’t verify a new note, so I stopped before appending to an existing one.".into(),
                );
            }
            // A "done" after changes has to be true: a second look at the same screen. Local
            // models skip it (a second call would cost more than the turn), and it never blocks
            // an answer or a goal it cannot judge.
            // A summary of what it did is a claim too: only a goal that asked a question is
            // answered rather than checked.
            if actions.attempts > 0
                && !settled
                && !required.answer
                && !ctx.cfg.dry_run
                && llm.uses_cloud_for(LlmRole::Plan)
            {
                // A run the check stops ends on the check, not on planning.
                host.progress(Progress::CheckResult);
                let verdict = audit_claim(
                    ctx,
                    llm,
                    win,
                    &obs,
                    page.is_some(),
                    goal,
                    mind,
                    Claim {
                        state: turn_text(
                            goal,
                            checklist.as_deref(),
                            recent,
                            &obs,
                            turn,
                            limits.max_turns,
                        ),
                        seen,
                        answer: plan.answer.clone(),
                    },
                )
                .await;
                if let Some(Verdict::NotAchieved(reason)) = verdict {
                    if rejections >= MAX_REJECTIONS {
                        return audit_refused(plan.answer.as_deref(), &reason);
                    }
                    rejections += 1;
                    retry_plan = true;
                    harder = true;
                    history.push(format!("Not done yet: {}", clip(&reason, 160)));
                    continue;
                }
            }
            let done = DriveEnd::Done {
                answer: plan.answer.map(|a| clip(&a, MAX_ANSWER)),
            };
            // Words that came in while it planned or checked change the goal it judged done.
            if let Some(added) = added_before_done(&done, host) {
                take_added(
                    &added,
                    &mut unheard,
                    &mut steered,
                    &mut follow_up,
                    &mut required,
                    &mut history,
                );
                continue;
            }
            // Accepted: the marks point at the result the user is told about.
            show_turn(ctx, &obs, win, plan.show.as_ref(), goal.utterance).await;
            return done;
        }
        // A press flips a box, and on a page that hides whether its boxes are ticked a turn that
        // reads only text can't tell an empty one from one already on: its plan would untick
        // what is done. That plan is made again by a turn that sees the window, before anything
        // runs.
        if !seeing && let Some(blind) = blind_flip(&plan.actions, &obs) {
            scratch.pictures = true;
            retry_plan = true;
            history.push(format!(
                "Your plan pressed {blind}, but the page's text doesn't say whether it is on, and a press flips it. Nothing ran. The image shows the window: plan again, pressing a box only where the picture shows it in the wrong state"
            ));
            continue;
        }
        // The batch that just ran, again, on a screen it ran on before: the window came back
        // where it was, so the batch does not reach the goal (a toggle pressed on and off). It
        // never runs again: the next turn thinks harder with a picture, and the same cycle
        // again ends the run.
        let tried = (
            obs.state,
            obs.styles.clone(),
            batch_key(&obs, &plan.actions),
        );
        let came_back = ran.contains(&tried)
            && last_ran
                .as_ref()
                .is_some_and(|last| last.2 == tried.2 && last != &tried);
        if came_back {
            if cycled {
                return DriveEnd::Stopped(copy::DRIVE_LOOPED.into());
            }
            cycled = true;
            retry_plan = true;
            harder = true;
            scratch.widen = true;
            scratch.pictures = true;
            history.push(CAME_BACK.into());
            continue;
        }
        ran.insert(tried.clone());
        last_ran = Some(tried);
        // A done with actions left is checked next turn; only a working turn marks now, on the
        // screen the model saw, before its batch runs.
        if !plan.done {
            show_turn(ctx, &obs, win, plan.show.as_ref(), goal.utterance).await;
        }
        // Told before this batch's steps, so the next turn reads it in order.
        history.extend(lost);
        scratch.field = None;
        scratch.spot = None;
        scratch.wrote = false;
        scratch.break_after = None;
        scratch.batch += 1;
        scratch.elsewhere = obs.elsewhere;
        quiet_press = None;
        let mut ran_steps = 0;
        // Whether a step of this batch acted on the page, so it may have moved within its site.
        navigated = false;
        for (i, act) in plan.actions.iter().enumerate() {
            looked_elsewhere |= matches!(act.verb, Verb::Open | Verb::Go);
            // The page cannot do the goal: the run ends with why, before the rest of the batch.
            // Wingsuit's own file tools take the request from here, when one takes it at all.
            if act.verb == Verb::Files {
                if host.file_tools() {
                    return DriveEnd::Handoff;
                }
                history.push(
                    "files → failed: no file tool takes this request. Do it yourself in the apps"
                        .into(),
                );
                break;
            }
            if act.verb == Verb::Leave {
                // The activity names the gap: the page lacks the controls the goal needs.
                if page.is_some() {
                    host.progress(Progress::CheckPageControls);
                }
                return DriveEnd::Unsuitable(leave_reason(act, &plan.note));
            }
            // Thinking touches nothing: the rest of the batch waits for the deeper turn.
            if act.verb == Verb::Think {
                // With the reasoning model down there is no deeper turn to wait for: the planner
                // decides itself, or it would think every other turn until the goal runs out.
                if reason_down {
                    history.push(
                        "think → no deeper turn is available now: work it out yourself and act this turn"
                            .into(),
                    );
                    continue;
                }
                harder = true;
                retry_plan = true;
                // The turn that works it out sees more, like a turn after a setback: in the
                // cloud, the window's picture (within the goal's few). A reasoning turn spent
                // only asking to look would cost a reasoning call.
                scratch.widen = true;
                history.push("think → the next turn takes the time to work it out".into());
                break;
            }
            match ticket.current(ctx) {
                Ok(true) => {}
                Ok(false) => break,
                Err(end) => return end,
            }
            if actions.attempts >= limits.max_actions {
                return DriveEnd::Stopped(copy::DRIVE_BUDGET.into());
            }
            if ends.passed() {
                return too_long();
            }
            // Saving an unedited document can persist someone else's changes.
            if !ctx.cfg.dry_run && required.after_save.is_some() && required.write && !actions.wrote
            {
                let label = act
                    .n
                    .and_then(|n| element(&obs, n))
                    .map_or("", |el| el.label.as_str());
                if saves(act, label) {
                    return DriveEnd::Stopped(
                        "I couldn't verify the requested edit, so I stopped before saving.".into(),
                    );
                }
            }
            // Switching apps before Save would let a subsequent shortcut
            // affect a different document and mask the unfinished first step.
            if !ctx.cfg.dry_run
                && act.verb == Verb::Open
                && act.app.as_ref().is_some_and(|app| required.final_app(app))
                && (!actions.saved || (required.write && !actions.wrote))
            {
                return DriveEnd::Stopped(
                    "I couldn't verify the document was saved, so I stopped before switching apps."
                        .into(),
                );
            }
            actions.attempts += 1;
            let (line_text, hist) = describe(act, &obs);
            let line = if local_progress {
                host.line(progress_action(act, &obs, win, page.is_some()).unwrap_or(&line_text))
            } else {
                host.line(&line_text)
            };
            let span = ctx
                .tracer
                .start(names::DRIVE_ACTION)
                .utterance(goal.utterance)
                .agent(&ctx.name)
                .attr("do", json!(act.verb.as_str()));
            // What it aimed at, so a run can be read back; never the text it typed.
            let span = match (act.n, act.at) {
                (Some(n), _) => span.attr("n", json!(n)),
                (None, Some(at)) => span.attr("at", json!(at)),
                (None, None) => span,
            };
            let span = match act.how.as_deref().map(str::trim) {
                Some(how) if !how.is_empty() => span.attr("how", json!(how)),
                _ => span,
            };
            let span = match act.caret.as_deref().map(str::trim) {
                Some(caret) if !caret.is_empty() => span.attr("caret", json!(caret)),
                _ => span,
            };
            // And where a drag lets go.
            let span = match (act.to, act.to_at) {
                (Some(to), _) => span.attr("to", json!(to)),
                (None, Some(to_at)) => span.attr("to_at", json!(to_at)),
                (None, None) => span,
            };
            // A menu command or a chord is the app's own, never the person's text: keys with no
            // modifier could be typed characters, so they are left out.
            let chord = act.keys.as_deref().filter(|k| k.contains('+'));
            let span = match (&act.path, act.verb, chord) {
                (Some(path), Verb::Menu, _) if !path.is_empty() => span.attr("path", json!(path)),
                // A menu action without its path: what it carried instead, menu words.
                (_, Verb::Menu, _) => span
                    .attr("keys", json!(act.keys))
                    .attr("text", json!(act.text)),
                (_, Verb::Key, Some(keys)) => span.attr("keys", json!(keys)),
                _ => span,
            };
            // The page a go asked for, when it is one a go may open (never one with a password
            // in it), without its query or fragment (a token or a search can ride there), and
            // the browser it named.
            let span = match (act.verb, act.url.as_deref().and_then(web::agent_address)) {
                (Verb::Go, Some(asked)) => span
                    .attr(
                        "url",
                        json!(asked.url.split(['?', '#']).next().unwrap_or_default()),
                    )
                    .attr("app", json!(act.app)),
                _ => span,
            };
            let was = win.win;
            let did = if act.verb == Verb::Size {
                size_one(ctx, win, goal, host, actions, &ends, act).await
            } else {
                act_one(
                    ctx,
                    llm,
                    win,
                    goal,
                    &obs,
                    act,
                    &plan.note,
                    host,
                    &mut scratch,
                    page.as_ref(),
                    &ticket,
                )
                .await
            };
            // A shortcut, a menu command or a button can open a window of the same app (a new
            // document, a compose window, Settings): the loop goes on in it, as a person would.
            // The last action's window is caught when the next turn looks.
            let did = if did.ok
                && win.win == was
                && i + 1 < plan.actions.len()
                && matches!(
                    act.verb,
                    Verb::Key | Verb::Menu | Verb::Click | Verb::Select
                )
                && !matches!(did.flow, Flow::End(_))
                && let Some(next) = opened_window(ctx, win, &mut known).await
            {
                match move_into(ctx, win, next, host).await {
                    Ok(()) => Did {
                        said: format!(
                            "{}; {} opened a window, \"{}\": the next turn works in it",
                            did.said,
                            win.app_name,
                            clip(&win.title, 60)
                        ),
                        ..did
                    },
                    Err(end) => return end,
                }
            } else {
                did
            };
            // Another window now: the rest of the batch was planned on the old one's
            // observation. The next turn looks at the new one first.
            let did =
                if (win.win != was || starts_note(act, &obs)) && matches!(did.flow, Flow::Next) {
                    Did {
                        flow: Flow::Look,
                        ..did
                    }
                } else {
                    did
                };
            // A click in text puts the caret wherever it landed: keys planned after it would
            // act blind, unless it landed where the model saw it. Else the batch stops, and the
            // history says where the caret is.
            let did = match act.n.zip(act.n.and_then(|n| element(&obs, n))) {
                Some((n, el))
                    if act.verb == Verb::Click
                        && did.ok
                        && matches!(did.flow, Flow::Next)
                        && win.win == was
                        && commit::is_text_role(&el.role)
                        && !el.secure
                        && el.value.as_deref().is_some_and(|v| !v.is_empty())
                        && blind_after_click(&plan.actions[i + 1..]) != AfterClick::Known =>
                {
                    let caret = ctx.driver.text_caret(win, el).await;
                    let seen = obs.carets.iter().find(|(m, _)| *m == n).map(|(_, c)| *c);
                    let end = el.value.as_deref().unwrap_or("").encode_utf16().count();
                    let appends = blind_after_click(&plan.actions[i + 1..]) == AfterClick::Typing
                        && caret == Some((end, 0));
                    if (caret.is_some() && caret == seen) || appends {
                        did
                    } else {
                        let at = caret_said(
                            el.value.as_deref().unwrap_or(""),
                            caret,
                            &ctx.typed_secrets(),
                        );
                        Did {
                            said: format!(
                                "{}; {at}. The rest of the batch waits: plan keys from where the caret is",
                                did.said
                            ),
                            flow: Flow::Look,
                            ..did
                        }
                    }
                }
                _ => did,
            };
            if let Some(t) = scratch.cant_tell.take() {
                *cant_tell = Some(t);
            }
            if quiet_press.is_none()
                && did.ok
                && act.verb == Verb::Menu
                && matches!(
                    scratch.delivered,
                    Some(StepOutcome::Done { changed: false, .. })
                )
            {
                quiet_press = Some(hist.clone());
            }
            actions.observe(
                act,
                did.ok,
                scratch.delivered.take(),
                Sent::of(
                    std::mem::take(&mut scratch.refused),
                    std::mem::take(&mut scratch.unsent) | !std::mem::take(&mut scratch.tried),
                ),
            );
            scratch.widen |= !did.ok && !did.guided;
            if did.ok
                && act.verb == Verb::Open
                && actions.saved
                && required.final_app(&win.app_name)
            {
                required.after_save = None;
            }
            span.attr("outcome", json!(did.said)).end();
            host.line_end(line, did.ok);
            harder |= !did.ok && !did.guided;
            // Grounding errors can fail before the driver gets a chance to run
            // its loop detector. Count consecutive identical rejections too.
            if !did.ok && matches!(did.flow, Flow::Next) {
                let failed = (was, act.clone(), did.said.clone());
                if rejected.as_ref() == Some(&failed) {
                    repeats += 1;
                    if repeats >= 3 {
                        return DriveEnd::Stopped(copy::DRIVE_LOOPED.into());
                    }
                } else {
                    rejected = Some(failed);
                    repeats = 1;
                }
            } else {
                rejected = None;
            }
            if did.ok
                && act.verb == Verb::Type
                && win.bundle_id == "com.apple.Notes"
                && wants_fresh_note(goal)
                && scratch
                    .field
                    .and_then(|n| element(&obs, n))
                    .is_some_and(|el| el.role == "AXTextArea")
            {
                scratch.note_write_blocked = false;
                scratch.note_write = act.text.clone().map(|text| (win.win, text));
            }
            if did.ok
                && match pending {
                    Some(FollowUp::Act) => !matches!(
                        act.verb,
                        Verb::Open | Verb::Wait | Verb::Look | Verb::Think | Verb::Scroll
                    ),
                    Some(FollowUp::Scroll) => act.verb == Verb::Scroll,
                    _ => false,
                }
            {
                pending = None;
            }
            history.push(format!("{hist} → {}", did.said));
            // Any step that acted can move the page within its site (a click, a return in a
            // search field, a spot in the picture), not only the batch's last one.
            navigated |= did.ok
                && !matches!(
                    act.verb,
                    Verb::Wait | Verb::Look | Verb::Think | Verb::Scroll
                );
            // The page goes with its window: a `go` pins the page it opened; another app's
            // window has none (a browser there is pinned afresh to what it shows).
            if let Some(went) = scratch.went.take() {
                *page = Some(went);
            } else if win.win != was {
                *page = None;
            }
            // A browser tab with no page to verify gets its hidden turn each time the agent comes
            // to it, not once per goal.
            if win.win != was {
                hid_tab = false;
            }
            if win.win != was {
                ticket = match observation::Ticket::new(ctx, win, leased) {
                    Ok(ticket) => ticket,
                    Err(end) => return end,
                };
            }
            match did.flow {
                Flow::Next if did.ok => ran_steps += 1,
                // A failed action: the rest of the batch was planned on it.
                Flow::Next | Flow::Look => break,
                Flow::End(end) => return end,
            }
        }
        // A dry run lands nothing: the next look would show the same screen. One batch shows
        // what the loop would do.
        if ctx.cfg.dry_run {
            return DriveEnd::Done {
                answer: plan.answer.map(|a| clip(&a, MAX_ANSWER)),
            };
        }
        // Every step of a batch said to finish the goal ran: the next look is its "done", for
        // the audit to judge, where there is one in the cloud. A question's answer is read
        // from the screen by a turn; marks were for the screen before the batch.
        if plan.done
            && ran_steps == plan.actions.len()
            && !required.answer
            && llm.uses_cloud_for(LlmRole::Plan)
        {
            claimed = Some(TurnAnswer {
                actions: Vec::new(),
                show: None,
                ..plan
            });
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
    if needs_context(w) {
        return true;
    }
    match w {
        [first, ..] if GOAL_VERBS.contains(&first.as_str()) => true,
        [first, next, ..] if OBJECT_VERBS.contains(&first.as_str()) => {
            OBJECT_STARTS.contains(&next.as_str())
        }
        _ => false,
    }
}

/// Commands which need both an operand and its destination, or a transformation
/// of what is on screen. A picker can choose "Add a photo" in one click. It
/// cannot decide which list to edit, read it and add the right item.
fn needs_context(words: &[String]) -> bool {
    let mut words = words;
    while let [first, tail @ ..] = words
        && matches!(
            first.as_str(),
            "uh" | "uhh" | "um" | "umm" | "just" | "wingsuit"
        )
    {
        words = unled(tail);
    }
    let [verb, object, rest @ ..] = words else {
        return false;
    };
    if says_you(words) || plans_own(words) {
        return false;
    }
    // Require a word on *both* sides of the preposition. "Move to Trash"
    // and "Copy to clipboard" are single controls. Pointer commands have
    // their own handler, and should not cause a document mutation.
    let relation = |preps: &[&str]| rest.windows(2).any(|w| preps.contains(&w[0].as_str()));
    // “Drop me a line in the morning” and “put milk in the fridge” are
    // conversational. Require an on-screen object for ambiguous verbs.
    let screen_object = || {
        words[1..].iter().any(|w| {
            matches!(w.as_str(), "this" | "these" | "those" | "selected")
                || matches!(
                    w.trim_end_matches('s'),
                    "row"
                        | "cell"
                        | "column"
                        | "sheet"
                        | "spreadsheet"
                        | "file"
                        | "doc"
                        | "document"
                        | "folder"
                        | "note"
                        | "pdf"
                        | "image"
                        | "table"
                        | "photo"
                        | "tab"
                        | "list"
                        | "paragraph"
                        | "field"
                        | "slide"
                        | "draft"
                        | "email"
                        | "report"
                        | "attachment"
                )
                || w.contains('.')
        })
    };
    match verb.as_str() {
        "move"
            if words
                .iter()
                .any(|w| matches!(w.as_str(), "cursor" | "pointer" | "mouse")) =>
        {
            false
        }
        "put" | "drop" | "stick" if !screen_object() => false,
        "add" | "append" | "put" | "insert" | "move" | "copy" | "drop" | "stick" => relation(&[
            "to", "in", "into", "onto", "above", "below", "under", "after", "before",
        ]),
        "remove" => relation(&["from"]),
        "replace" => relation(&["with"]),
        "swap" => relation(&["for", "with"]),
        "update" | "change" => relation(&["to"]),
        "list" => matches!(
            object.as_str(),
            "overdue" | "unread" | "pending" | "upcoming" | "recent"
        ),
        "zip" | "unzip" | "combine" | "merge" => screen_object(),
        "compare" | "extract" | "analyze" | "analyse" | "explain" | "proofread" | "rewrite"
        | "resize" | "calculate" => true,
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

/// A named document must not silently become whichever app has focus while
/// its window is opening. Use the same filename rules for routing and acting.
pub(crate) struct LocalDocument {
    app: &'static str,
    name: Vec<String>,
}

impl LocalDocument {
    pub(crate) fn named(&self) -> bool {
        !self.name.is_empty()
    }

    pub(crate) fn matches(&self, w: &WindowInfo) -> bool {
        self.app == w.bundle_id
            && edit::named(
                &w.title,
                &self.name.iter().map(String::as_str).collect::<Vec<_>>(),
            )
    }
}

/// Keep edits and Save together even without a configured language model.
pub(crate) fn local_document(text: &str) -> Option<LocalDocument> {
    const TEXT: &str = "com.apple.TextEdit";
    let said = said_words(text);
    let words: Vec<_> = unled(&said).iter().map(String::as_str).collect();
    let (app, name) = if let Some(target) = format::target(&words) {
        target
    } else if let Some(name) = fields::target(&words) {
        (TEXT, name)
    } else {
        return local_edit(text);
    };
    Some(LocalDocument {
        app,
        name: name.iter().map(|s| (*s).to_owned()).collect(),
    })
}

pub(crate) fn local_edit(text: &str) -> Option<LocalDocument> {
    Some(LocalDocument {
        app: "com.apple.TextEdit",
        name: edit::target(text)?,
    })
}

/// "Reconcile it" refers back to the first clause even if the splitter doesn't
/// know "reconcile". Keep this test local to a request with a known first step.
fn dependent_request(words: &[String]) -> bool {
    is_request(words)
        || words.get(1).is_some_and(|x| PRONOUNS.contains(&x.as_str()))
        || starts_with(words, "do the same")
        || words.first().is_some_and(|w| {
            matches!(
                w.as_str(),
                "win"
                    | "solve"
                    | "finish"
                    | "complete"
                    | "compare"
                    | "explain"
                    | "analyze"
                    | "analyse"
            )
        })
}

#[derive(Clone, Copy)]
enum FollowUp {
    Act,
    Answer,
    Scroll,
}

struct Launch {
    pending: FollowUp,
    page: Option<WebRequest>,
    follow_up: String,
}

/// Keep the address and dictated words intact. An ampersand in a URL is not
/// a clause boundary and paths can be case-sensitive.
pub(crate) fn joined_clauses(text: &str) -> Option<(&str, &str)> {
    let mut at = 0;
    for part in text.split_inclusive(char::is_whitespace) {
        let word = part.trim_end();
        let end = at + part.len();
        if at > 0
            && (word.eq_ignore_ascii_case("and")
                || word.eq_ignore_ascii_case("then")
                || word == "&")
        {
            return Some((&text[..at], &text[end..]));
        }
        if let Some(trimmed) = word.strip_suffix([',', ';', '…']) {
            return Some((&text[..at + trimmed.len()], &text[end..]));
        }
        at = end;
    }
    None
}

pub(crate) struct LaunchAfterSave {
    pub edit: String,
    pub launch: String,
    pub name: String,
    pub background: bool,
}

/// Split only the final independent launch, leaving earlier actions and
/// operand spellings intact. This same boundary governs planner completion.
pub(crate) fn launch_after_save(text: &str) -> Option<LaunchAfterSave> {
    if !text.split_whitespace().any(|w| {
        w.trim_end_matches([',', ';', '.', '…', '!'])
            .eq_ignore_ascii_case("save")
    }) {
        return None;
    }
    let text = crate::text::unfilled(text);
    let mut tail = text.as_str();
    let mut before = "";
    while let Some((head, rest)) = joined_clauses(tail) {
        before = text[..text.len() - tail.len() + head.len()].trim_end();
        tail = rest.trim_start();
        while let Some((join, rest)) = tail.split_once(char::is_whitespace)
            && (join.eq_ignore_ascii_case("then") || join.eq_ignore_ascii_case("and"))
        {
            tail = rest.trim_start();
        }
    }
    let words = said_words(before);
    let words = unled(&words);
    if !(starts_with(words, "save") || ends_in_save(words))
        || words
            .iter()
            .any(|w| matches!(w.as_str(), "don't" | "dont" | "never" | "not"))
        || web::parse(tail).is_some()
    {
        return None;
    }
    let quiet = background_open(tail);
    let launch = quiet.as_deref().unwrap_or(tail);
    let name = requested_app(launch)?;
    if crate::files::explicit(&format!("open {name}")).is_some() {
        return None;
    }
    Some(LaunchAfterSave {
        edit: before.to_owned(),
        launch: launch.to_owned(),
        name,
        background: quiet.is_some(),
    })
}

/// Only an explicit first clause may authorize showing an application. A model's
/// generated "open" or words inside a dictation have no say in this choice.
pub(crate) fn requested_app(text: &str) -> Option<String> {
    let text = crate::text::unfilled(text);
    let target = joined_clauses(&text).map_or(text.as_str(), |(first, _)| first);
    let said = said_words(target);
    let rest = match unled(&said) {
        [verb, rest @ ..] if matches!(verb.as_str(), "open" | "launch") => rest,
        [verb, to, rest @ ..] if matches!(verb.as_str(), "switch" | "go") && to == "to" => rest,
        _ => return None,
    };
    let name = rest.join(" ");
    (!name.is_empty()).then_some(name)
}

/// Strip a presentation modifier only from an opening request. A phrase inside
/// dictated text ("type in the background") belongs to the user's document.
pub(crate) fn background_open(text: &str) -> Option<String> {
    if !text.to_ascii_lowercase().contains("background") {
        return None;
    }
    let opening = |s: &str| {
        requested_app(s).is_some() || web::parse(s).is_some() || destination::needs_plan(s)
    };
    let first = joined_clauses(text).map_or(text, |(first, _)| first.trim_end());
    // Keep the user's follow-up verbatim, including case and any dictated spaces.
    for modifier in ["in the background", "in background"] {
        let n = modifier.split_whitespace().count();
        let prefix = text
            .split_whitespace()
            .take(n)
            .collect::<Vec<_>>()
            .join(" ");
        if crate::text::words(&prefix) == modifier {
            let mut rest = text.trim_start();
            for _ in 0..n {
                rest = rest.split_once(char::is_whitespace)?.1.trim_start();
            }
            if opening(rest) {
                return Some(rest.to_owned());
            }
        }
        let strip = |s: &str| {
            let clean = crate::text::unfilled(s);
            let parts: Vec<_> = clean.split_whitespace().collect();
            let at = parts.len().checked_sub(n)?;
            (crate::text::words(&parts[at..].join(" ")) == modifier).then(|| parts[..at].join(" "))
        };
        if let Some(command) = strip(first)
            && opening(&command)
        {
            return Some(format!("{command}{}", &text[first.len()..]));
        }
        // A presentation preference may follow an entire web goal, but
        // words after a dictation verb belong to the requested text.
        if first.len() != text.len()
            && let Some(goal) = strip(text)
            && !said_words(&goal).iter().any(|w| {
                matches!(
                    w.as_str(),
                    "type" | "write" | "dictate" | "paste" | "say" | "insert"
                )
            })
            && (destination::needs_plan(&goal) || web_target(&goal).is_some())
        {
            return Some(goal);
        }
    }
    None
}

/// Inspect the original utterance. A verb the fast splitter doesn't know can
/// leave the whole follow-up inside the app name, or in a dictation span.
fn launch_follow_up(text: &str) -> Option<Launch> {
    let text = crate::text::unfilled(text);
    let (target, mut rest) = joined_clauses(&text)?;
    let said = said_words(target);
    let words = unled(&said);
    let opening = match words {
        [verb, _, ..] if matches!(verb.as_str(), "open" | "launch") => true,
        [verb, to, _, ..]
            if matches!(verb.as_str(), "go" | "switch" | "navigate") && to == "to" =>
        {
            true
        }
        _ => false,
    };
    let mut page = web::parse(target);
    // "Open Safari and go to … then click …" and "In Safari, open …
    // and click …" both specify a single destination in two clauses.
    if (opening || matches!(words.first().map(String::as_str), Some("in" | "on")))
        && page.is_none()
        && let Some((navigation, tail)) = joined_clauses(rest)
        && let Some(request) = web::parse(&format!("{target} and {navigation}"))
        && request.browser.is_some()
    {
        page = Some(request);
        rest = tail;
    }
    if !opening && page.is_none() {
        return None;
    }
    // Require a target before the join. Do not scan into dictated text looking
    // for another verb, e.g. "open Notes and type bread and butter".
    let follow_up = said_words(rest);
    let mut next = follow_up.as_slice();
    while let [w, tail @ ..] = next
        && matches!(w.as_str(), "and" | "then")
    {
        next = tail;
    }
    let next = unled(next);
    let next = if starts_with(next, "try to") {
        &next[2..]
    } else {
        next
    };
    let verb = next.first()?.as_str();
    if plans_own(next) {
        return None;
    }
    // Literal dictation and concrete app steps are already executable. A URL
    // needs its destination verified before even a simple click or scroll.
    if page.is_none()
        && (matches!(
            verb,
            "open"
                | "launch"
                | "switch"
                | "type"
                | "click"
                | "press"
                | "scroll"
                | "paste"
                | "select"
        ) || starts_with(next, "write that")
            || (verb == "write" && crate::spans::quoted_after(rest, verb)))
    {
        return None;
    }
    let pending = if is_question(next)
        || TELL_ME.iter().any(|p| starts_with(next, p))
        || matches!(
            verb,
            "summarize" | "summarise" | "compare" | "explain" | "analyze" | "analyse"
        ) {
        FollowUp::Answer
    } else if verb == "scroll" {
        FollowUp::Scroll
    } else if page.is_some() || dependent_request(next) {
        FollowUp::Act
    } else {
        return None;
    };
    Some(Launch {
        pending,
        page,
        follow_up: rest.to_owned(),
    })
}

/// A dependent launch must not fall back to a single pick, even if the
/// opening step fired mid-sentence or a planning model isn't configured.
pub(crate) fn launch_goal(text: &str) -> bool {
    !crate::plan::names_secret(text)
        && !crate::teach::is_how_to(text)
        && launch_follow_up(text).is_some()
}

pub(crate) fn web_target(text: &str) -> Option<WebRequest> {
    if crate::plan::names_secret(text) || crate::teach::is_how_to(text) {
        return None;
    }
    launch_follow_up(text)?.page
}

/// "Look at the example and do the same" needs the observation and the instruction
/// together. "Look at" on its own is also common in dictation.
fn inspect_then_act(words: &[String]) -> bool {
    if says_you(words) {
        return false;
    }
    let after = match words {
        [first, ..] if matches!(first.as_str(), "find" | "search" | "read" | "check") => 2,
        _ if starts_with(words, "look at") || starts_with(words, "look up") => 3,
        _ => return false,
    };
    words.iter().enumerate().skip(after).any(|(i, word)| {
        matches!(word.as_str(), "and" | "then") && dependent_request(unfilled(&words[i + 1..]))
    })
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
    // A phrase inside an explicit text value ("type tell me the total")
    // is never a second instruction. Route on the commands alone in this case.
    let commands;
    let routing_text = if tasks.iter().any(|t| {
        t.dictation
            .as_deref()
            .is_some_and(|d| d.trim() != t.text.trim())
    }) {
        commands = tasks
            .iter()
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join(" and ");
        &commands
    } else {
        text
    };
    let all = said_words(&crate::spans::command_shape(routing_text));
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
                && later_clause_asks(&crate::spans::command_shape(&t.text))
        });
        if dictated_change || ends_in_save(all) || inspect_then_act(rest) || launch_goal(text) {
            return true;
        }
    }
    for t in tasks {
        let words = said_words(&crate::spans::command_shape(&t.text));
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

#[cfg(test)]
mod destination_handoff_tests {
    use super::*;

    #[test]
    fn an_indirect_goal_keeps_its_background_preference_and_follow_up() {
        let goal = "open a way to play a tile puzzle and solve it";
        assert!(destination::needs_plan(goal));
        assert_eq!(
            background_open(&format!("{goal} in the background")).as_deref(),
            Some(goal)
        );
        assert_eq!(
            background_open("open Notes and type in the background"),
            None
        );
        let page = web_target("open https://example.org/Docs?x=1&y=2 and click Help").unwrap();
        assert_eq!(page.url, "https://example.org/Docs?x=1&y=2");
    }
}

#[cfg(test)]
mod goal_browser_tests {
    use super::*;

    #[test]
    fn a_browser_counts_when_the_words_name_exactly_one() {
        use web::Browser;
        assert_eq!(goal_browser("look it up in Safari"), Some(Browser::Safari));
        assert_eq!(
            goal_browser("open it in google chrome"),
            Some(Browser::Chrome)
        );
        assert_eq!(goal_browser("check the price on Edge"), Some(Browser::Edge));
        assert_eq!(goal_browser("measure the edge of the arc"), None);
        assert_eq!(goal_browser("compare it in Safari and Firefox"), None);
        assert_eq!(goal_browser("fill in the form for the customer"), None);
    }
}

#[cfg(test)]
mod read_before_tests {
    use super::*;

    const CUSTOMER: &str = "<window>App: TextEdit — window \"customer.txt\"</window>\n<text>\nt4. Customer card\n</text>\n<elements>\n3. text area \"customer.txt\"\n</elements>\n<fields>\n3. \"customer.txt\"\nL1: Name: Dana Ruiz\nL2: Wants: 3 boxes‸\n</fields>\n<windows>\nTextEdit — \"form.txt\"\n</windows>\n";

    #[test]
    fn a_window_s_words_are_kept_without_its_numbers_or_caret() {
        assert_eq!(
            read_words(CUSTOMER).as_deref(),
            Some(
                "From TextEdit — window \"customer.txt\":\nCustomer card\nName: Dana Ruiz\nWants: 3 boxes"
            )
        );
        assert_eq!(
            read_words(
                "<window>App: Mail — window \"x\"</window>\n<elements>\n1. button \"Send\"\n</elements>\n"
            ),
            None
        );
    }

    /// Words read from pixels can be misread by a letter: a window with text of its own keeps
    /// that, and its screen text only when it has none.
    #[test]
    fn screen_text_is_kept_only_for_a_window_with_no_text_of_its_own() {
        let page = "<window>App: Safari — window \"Example\"</window>\n<text>\nRun by Public Technical Identifiers\n</text>\n<screen_text>\nRun by Public lechnical Identifiers\n</screen_text>\n";
        let words = read_words(page).unwrap();
        assert!(
            words.contains("Technical") && !words.contains("lechnical"),
            "{words}"
        );
        let thin = "<window>App: Game — window \"Board\"</window>\n<screen_text>\nScore 12\n</screen_text>\n";
        assert!(read_words(thin).unwrap().contains("Score 12"));
    }

    #[test]
    fn only_windows_left_are_listed_the_last_three() {
        let mut read = ReadBefore::default();
        let win = |n: u32| WindowRef {
            pid: 1,
            window_id: n,
        };
        assert_eq!(read.turn(win(1), CUSTOMER), "");
        assert_eq!(
            read.turn(win(1), CUSTOMER),
            "",
            "the same window is not read before"
        );
        let block = read.turn(
            win(2),
            "<window>App: TextEdit — window \"form.txt\"</window>\n<text>\nOrder\n</text>\n",
        );
        assert!(block.starts_with("<read_before>\n"), "{block}");
        assert!(block.contains("Wants: 3 boxes"), "{block}");
        assert!(!block.contains("Order"), "{block}");
        // Back in the first window: the second is what was read before.
        let block = read.turn(win(1), CUSTOMER);
        assert!(
            block.contains("Order") && !block.contains("Wants"),
            "{block}"
        );
        for n in 3..=6 {
            read.turn(win(n), &CUSTOMER.replace("Dana", &format!("Name{n}")));
        }
        let block = read.turn(win(7), CUSTOMER);
        assert_eq!(block.matches("From ").count(), MAX_READ_WINDOWS, "{block}");
        assert!(
            block.contains("Name6") && !block.contains("Name3"),
            "{block}"
        );
    }
}

#[cfg(test)]
mod action_log_tests {
    use super::*;

    fn act(json: serde_json::Value) -> Act {
        serde_json::from_value(json).unwrap()
    }

    fn landed(kind: ActionKind) -> Option<StepOutcome> {
        Some(StepOutcome::Done {
            action: kind,
            label: "it".into(),
            n: 1,
            changed: true,
        })
    }

    #[test]
    fn a_write_that_never_went_out_is_a_failed_step_not_a_partial_write() {
        let mut log = ActionLog::default();
        log.observe(
            &act(json!({"do": "type", "n": 1, "text": "hi"})),
            false,
            None,
            Sent::Nothing,
        );
        assert_eq!(log.unresolved, Some(Verb::Type));
        assert!(!log.partial);
    }

    #[test]
    fn a_write_that_may_have_landed_waits_for_a_write() {
        let mut log = ActionLog::default();
        log.observe(
            &act(json!({"do": "type", "n": 1, "text": "hi"})),
            false,
            None,
            Sent::Maybe,
        );
        assert!(log.partial);
        log.observe(
            &act(json!({"do": "click", "n": 2})),
            true,
            landed(ActionKind::Click),
            Sent::Maybe,
        );
        log.observe(
            &act(json!({"do": "go", "url": "https://example.org"})),
            true,
            landed(ActionKind::Click),
            Sent::Maybe,
        );
        assert_eq!(log.unresolved, Some(Verb::Type));
        log.observe(
            &act(json!({"do": "type", "n": 1, "text": "hi"})),
            true,
            landed(ActionKind::Type),
            Sent::Maybe,
        );
        assert_eq!(log.unresolved, None);
        assert!(!log.partial);
    }

    /// A press that failed, then a page opened by its address: that is another way there.
    #[test]
    fn a_failed_press_is_resolved_by_going_to_the_page_another_way() {
        let mut log = ActionLog::default();
        log.observe(
            &act(json!({"do": "click", "n": 5})),
            false,
            None,
            Sent::Nothing,
        );
        assert_eq!(log.unresolved, Some(Verb::Click));
        log.observe(
            &act(json!({"do": "go", "url": "https://example.org/today"})),
            true,
            landed(ActionKind::Click),
            Sent::Maybe,
        );
        assert_eq!(log.unresolved, None);
    }

    /// Looking, waiting and scrolling are no other way: the failed press still stands.
    #[test]
    fn looking_waiting_and_scrolling_do_not_resolve_a_failed_press() {
        let mut log = ActionLog::default();
        log.observe(
            &act(json!({"do": "click", "n": 5})),
            false,
            None,
            Sent::Maybe,
        );
        for verb in ["look", "wait", "scroll"] {
            log.observe(
                &act(json!({"do": verb})),
                true,
                landed(ActionKind::Scroll),
                Sent::Maybe,
            );
        }
        assert_eq!(log.unresolved, Some(Verb::Click));
    }

    #[test]
    fn a_refused_attempt_leaves_nothing_to_resolve() {
        let mut log = ActionLog::default();
        log.observe(
            &act(json!({"do": "click", "at": [1.0, 2.0]})),
            false,
            None,
            Sent::Refused,
        );
        assert_eq!(log.unresolved, None);
    }
}
