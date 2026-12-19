//! One agent step: snapshot → list → decide → commit rules → show → confirm → act → check.
//!
//! The order is pinned (plan Task 30). Cancellation is honoured at every wait up to the commit
//! point; after it, the driver call (and its one stale-element retry) is issued and allowed to
//! finish. A scroll can abandon a slow receipt or read-back on Stop. Once dispatched it
//! is never retried automatically, even if a speech partial is cancelled. The one way back is a
//! second stale element: nothing landed, so the step asks again, and that question, like every
//! wait before the commit point, can be stopped.
//!
//! A pause (barge-in, or the user taking the window back) holds the step before its commit
//! point too: at the start, after the cursor glide, and during a confirm countdown, which then
//! starts over in full on resume. Nothing after the commit point waits on the gate. A step
//! that was held redraws its ghost cursor (same mark id, fresh TTL) before it goes on, and so
//! does a step whose cursor was drawn more than half its TTL ago (a long countdown), so the
//! cursor is on screen when the action lands.
//!
//! Every read the action needs (whether an app runs) happens before the commit point, so
//! nothing new starts after a stop. After a stale element, only a Safe action may follow the
//! element into a re-read; a state change or a risky (confirmed) action asks again.
//!
//! After the action, the check (`verify`): did the window change the way the action should
//! change it? A click or a typed text that shows nothing is tried once more as a fresh
//! background step (snapshot → decide → commit → show → act → check), never in the
//! foreground. A second failed check, or the same action meeting the same screen for the third
//! time (`LoopDetector`), puts up the Stuck card instead: "Show me" or "Skip".
//!
//! A step can also replay a recorded skill step: the element is found by (role, label, path)
//! with no model call, and everything after that is the same pipeline, commit rules and all.
//!
//! **LLM paths** (when the agent has a router). A pick too unsure to fire on its own gets a
//! second opinion from the Plan role, taken only within the top 3 (`fallback`), traced as
//! `decide.llm`. A compose request ("write a note about lunch") streams the Compose role's
//! words into a text field (`compose`); any other role asks. A window with fewer than three
//! actionable elements falls back to vision: OCR, then the Deep role's point (`vision`). A
//! sparse window (fewer than 25 actionable elements, or an app with a poor tree,
//! `wingsuit_eyes::sparse`) gets the OCR's text merged into its candidates, and an unsure,
//! safe pick there goes straight to vision. Before the Stuck card, one Deep call may point at
//! what to try instead. Every one of these goes through the same commit rules, ghost cursor,
//! countdown and stop as any other action.
//!
//! **Asking is the last resort.** An unsure step tries, in order: a rule (apps by name), the
//! picker, the Plan role's pick, vision (the Deep role's point in the window's pixels, traced
//! as `decide.vision`; never for a risky pick or a window it may not capture), then up to two
//! verified guesses (`decide.guess`; from 0.2 up, or 0.05 up once vision is out or with none to
//! turn to). Only a risky, ambiguous step, or one where all of these failed, asks.
//!
//! - In a sparse window the step goes to vision before the Plan role; when vision misses (no
//!   answer, no capture, past its deadline, or a pick whose check fails) the Plan role still
//!   gets its say before the guesses.
//! - The first guess is the picker's own pick; a second is only a candidate whose own label the
//!   words name.
//! - When the models cannot ground a request, unrelated controls are neither guesses nor
//!   answers. Hand off the goal, or ask where to look.
//! - Each Plan-role pick and each vision call has a deadline (`llm_pick_timeout_ms`,
//!   `vision_timeout_ms`); past it the step moves on. The bar says "Thinking it over…" or
//!   "Looking at the screen…" while one runs.
//! - With the picker down, its notice goes up and the Plan role picks from the same list.
//!
//! Nothing here activates an app or moves the user's cursor: the ghost cursor is an overlay mark.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::time::{Instant, sleep};
use wingsuit_decide::{DecideError, DecideInput};
use wingsuit_eyes::candidates::{self, Candidate, CandidateList};
use wingsuit_eyes::menu::{self as menus, MAX_MENU_CANDIDATES, MENU_ROLE};
use wingsuit_eyes::ocr::{self, elements_from_ocr};
use wingsuit_eyes::roles::short_role;
use wingsuit_eyes::sparse;
use wingsuit_eyes::text::words;
use wingsuit_hands::driver::Press;
use wingsuit_hands::{DriverError, Effect, ElementRef, ScrollPosition};
use wingsuit_llm::router::LlmRole;
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{AgentDot, AgentState, Badge, BarButton, BarState, CoreMsg, Mark};
use wingsuit_proto::screen::{
    ActionKind, Element, MenuCommand, Rect, WindowInfo, WindowRef, WindowSnapshot,
};
use wingsuit_proto::secret;
use wingsuit_trace::names;

use crate::agent::{AgentCtx, AgentInput};
use crate::commit::{self, ActionClass, Phase, Verdict};
use crate::compose::{self, Field};
use crate::confirm::{ConfirmOutcome, countdown};
use crate::copy;
use crate::drive::{edit, format::Command as FormatCommand, link};
use crate::fallback::{self, DeepAnswer, LLM_PICK_CONF, LLM_PICK_MIN};
use crate::loopdet::LoopVerdict;
use crate::menu::{MENU_RULE, menu_by_rule, menu_risky};
use crate::plan;
use crate::risk::{self, RiskCategory};
use crate::rollback::{UndoEntry, UndoKind};
use crate::skills::{Selector, SkillStep, fingerprint};
use crate::sysprompt;
use crate::ui::{bar_acting, bar_confirm, bar_idle, bar_problem, bar_thinking, bar_waiting};
use crate::verify;
use crate::vision;

pub(crate) mod scroll;
mod viewport;

/// What one step is asked to do.
#[derive(Debug, Clone, PartialEq)]
pub struct Intent {
    pub utterance: u64,
    /// The command text, as heard.
    pub text: String,
    /// What the user's words suggest doing; it ranks the candidates.
    pub hint: Option<ActionKind>,
    /// Words to type exactly as said.
    pub dictation: Option<String>,
    /// The chord a `Shortcut` presses (`plan::shortcut_for`).
    pub keys: Option<String>,
    pub phase: Phase,
}

/// What a model is told a step of words said with no command before them is about.
pub const DICTATION_ONLY: &str = "type into the focused text field";

impl Intent {
    fn bare_dictation(&self) -> bool {
        self.dictation
            .as_ref()
            .is_some_and(|words| words.trim() == self.text.trim())
    }

    /// The step's text as any model (the picker, the Plan or Deep role) may see it. When the
    /// text is its own dictated words, they may be a password for a field not yet known: no
    /// model gets them, and the step is picked by role and position only ([`DICTATION_ONLY`]).
    pub fn for_models(&self) -> &str {
        if self.bare_dictation() {
            DICTATION_ONLY
        } else {
            &self.text
        }
    }

    /// Whether the step types a value said for a secret field: its text names one (a
    /// password, PIN, security code, …) and it has words to type. The planner took the value
    /// out of the words ([`plan::Secret::Taken`]), so it is secret from the start, before any
    /// field is read: no training-log row, and its request is never learned.
    pub fn secret(&self) -> bool {
        self.dictation.is_some() && plan::names_secret(&self.text)
    }
}

/// What a step did. As JSON it is externally tagged in snake case: `{"done": {…}}`,
/// `{"waiting": "…"}`, `"cancelled"`; the tag is [`StepOutcome::kind`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepOutcome {
    /// The action landed. `changed` is whether the window visibly changed afterwards.
    Done {
        action: ActionKind,
        label: String,
        n: u32,
        changed: bool,
    },
    /// Dry run: what would have been done.
    WouldDo {
        action: ActionKind,
        label: String,
        n: u32,
    },
    /// The commit rules said wait (the user is still talking, or the pick is unsure mid-sentence).
    Deferred,
    /// The step ended at a question without acting. `answered` is false when the user skipped.
    Asked {
        answered: bool,
    },
    /// A live clarification, distinct from a picker question the user skipped.
    Question(String),
    Cancelled,
    /// A sidecar is missing or slow; the text is on the bar.
    Waiting(String),
    /// The window is on the blackout list; the text is on the bar.
    Blocked(String),
    /// Only a foreground "borrow the screen" could do it; the text is on the bar.
    NeedsForeground(String),
    Failed(String),
    /// The step could not get it done and showed the Stuck card. `skipped` is false when the
    /// user showed the element instead (their own click did it).
    Stuck {
        skipped: bool,
    },
    /// A question was answered: `text` is the answer, in plain words. Nothing was pressed.
    Answered {
        text: String,
    },
}

impl StepOutcome {
    /// A short name for logs: `done`, `would_do`, `deferred`, …
    pub fn kind(&self) -> &'static str {
        match self {
            StepOutcome::Done { .. } => "done",
            StepOutcome::WouldDo { .. } => "would_do",
            StepOutcome::Deferred => "deferred",
            StepOutcome::Asked { .. } | StepOutcome::Question(_) => "asked",
            StepOutcome::Cancelled => "cancelled",
            StepOutcome::Waiting(_) => "waiting",
            StepOutcome::Blocked(_) => "blocked",
            StepOutcome::NeedsForeground(_) => "needs_foreground",
            StepOutcome::Failed(_) => "failed",
            StepOutcome::Stuck { .. } => "stuck",
            StepOutcome::Answered { .. } => "answered",
        }
    }
}

/// How many apps are offered for "open X" (pinned).
const APP_OPTIONS: usize = 20;
/// At most this many candidates get a numbered badge when the step asks.
const MAX_BADGES: usize = 4;
/// The fastest cursor setting: a brief flash instead of a glide.
const FLASH_MS: u64 = 50;
/// A scroll moves this many lines: positive scrolls up, negative down (`Driver::scroll`).
const SCROLL_LINES: i32 = 5;
// A wheel event is cheap, but the driver's generic RPC deadline is several seconds.
const SCROLL_DELIVERY: Duration = Duration::from_millis(900);
const SCROLL_READ: Duration = Duration::from_millis(500);
/// How far (points) a re-rendered element's centre may move and still be the same element.
const REFIND_RADIUS: f64 = 8.0;
/// How alike the spoken name and an app's name must be for "open X" to mean that app.
const APP_SIMILARITY: f64 = 0.8;
/// A spoken name shorter than this (in chars) matches an app only exactly.
const APP_FUZZY_MIN_CHARS: usize = 4;
/// What a name scores when it starts with the spoken words, or holds them word for word.
const APP_PREFIX_SCORE: f64 = 0.9;
/// How far ahead of the next app the best one must be for the rule to take it (pinned).
const APP_LEAD: f64 = 0.15;
/// Other names apps go by: (what people say, the app's name), lowercased (pinned).
const APP_ALIASES: [(&str, &str); 5] = [
    ("vs code", "visual studio code"),
    ("vscode", "visual studio code"),
    ("t3", "t3 code"),
    ("t3", "t3 code beta"),
    ("t3 code", "t3 code beta"),
];
/// Vendor words an app's short name drops: "Google Chrome" is also "Chrome" (pinned).
const APP_VENDORS: [&str; 6] = [
    "google",
    "microsoft",
    "adobe",
    "apple",
    "mozilla",
    "jetbrains",
];
/// The mark recorded when the opt-in training log cannot be written.
const TRAINING_LOG_ERROR: &str = "training_log.error";
/// How often the countdown checks in.
const COUNTDOWN_TICK: Duration = Duration::from_millis(100);
/// The fix shown when the picker does not answer.
pub(crate) const MODELS_UP: &str = "Run wingsuit models up.";

/// How many decide timeouts a step waits for a slow picker before it gives up. The HTTP
/// client's own timeout is longer (see `wingsuit_core::runtime::http_decider_for`).
pub const DECIDE_PATIENCE: u32 = 5;
/// The window's own close button, as the driver names it.
const CLOSE_WINDOW: &str = "close window";

/// A typed text that could not be read back: it may have landed in part, so nothing after it
/// runs and it is never typed again blindly.
pub(crate) const UNVERIFIED_TEXT: &str =
    "I couldn't verify the text. Check the field before trying again.";
/// Roles that never take typed text: a Type aimed at one is a click (pinned).
const PRESS_ONLY_ROLES: [&str; 11] = [
    "AXButton",
    "AXMenuItem",
    "AXMenuButton",
    "AXPopUpButton",
    "AXLink",
    "AXCheckBox",
    "AXRadioButton",
    "AXTab",
    "AXDisclosureTriangle",
    "AXSlider",
    MENU_ROLE,
];
/// Traced when a step reads the app's menu bar: `{"count": n}` or `{"error": …}`.
const MENUS_READ: &str = "driver.menus";
/// The role given to app candidates.
const APP_ROLE: &str = "app";
/// The role given to a shortcut the task loop presses in the window.
const KEYS_ROLE: &str = "keys";
/// The `decide.rule` name of an app picked by its name.
const APP_RULE: &str = "app_name";
/// Labels in the decide state are cut to this many characters.
const MAX_STATE_LABEL: usize = 60;
/// Traced when the user shows the element the step could not find: the answer.
pub const SHOW_ME: &str = "stuck.show_me";
/// Traced when the Stuck card goes up.
const STUCK_SHOWN: &str = "stuck.shown";
/// Failed checks before the Stuck card: the first try and one retry.
const MAX_TRIES: u8 = 2;
/// Fewer actionable elements than this, and the step looks at the pixels instead.
const VISION_BELOW: usize = 3;
/// The confidence a Deep-role answer (a vision point, or deep think's pick) is taken at.
const DEEP_CONF: f32 = 0.75;
/// The role given to a point that only pixels located.
const POINT_ROLE: &str = "point";
/// Traced when a step falls back to vision: `{"via": "ocr" | "deep"}`.
const VISION_MARK: &str = "vision.fallback";
/// Traced when deep think answers before the Stuck card.
const DEEP_THINK: &str = "stuck.deep_think";
/// The most guesses an unsure, safe step makes before it asks (pinned).
const MAX_GUESSES: u8 = 2;
/// Below this picker confidence the step has no guess worth trying when vision can look
/// instead: after vision, it asks.
const GUESS_MIN: f32 = LLM_PICK_MIN;
/// The guess floor for a safe step with no vision to turn to (pinned): a wrong safe click is
/// undoable, a question the user can't answer is not.
const GUESS_MIN_BLIND: f32 = 0.05;

/// Runs one step in `win` for `intent`. See the module docs for the order and the commit point.
pub async fn run_step(ctx: &AgentCtx, win: &WindowInfo, intent: &Intent) -> StepOutcome {
    run_step_detailed(ctx, win, intent).await.out
}

/// What a step did, with what the controller needs to know about it beyond its outcome.
pub(crate) struct Stepped {
    pub out: StepOutcome,
    /// The role of the element the action landed on (`None` for apps, or when nothing landed).
    pub role: Option<String>,
    /// The window `open_app` returned, when the step opened an app.
    pub opened: Option<WindowInfo>,
    /// The element the action landed on, to find it again (`None` for apps).
    pub sel: Option<Selector>,
    /// The action landed on the first try and its check passed.
    pub verified: bool,
    /// The fingerprint of the window the step started in.
    pub fingerprint: Option<u64>,
    /// The action that landed was a replayed skill step.
    pub replayed: bool,
    /// The commit class the landed action had.
    pub class: Option<ActionClass>,
    /// The landed action showed a confirm first.
    pub confirmed: bool,
    /// A risky or confirmed action whose check failed: the bar's "can't tell" text. It was
    /// never tried again.
    pub cant_tell: Option<String>,
    /// The step aimed the user's words at a password field: its request is never learned.
    pub secret: bool,
    /// The step would have asked, or put up the Stuck card, and handed the words to the task
    /// loop instead ([`AgentCtx::hand_off`]). The outcome is `Deferred`. A step that would
    /// have asked landed nothing; one that was stuck may have acted already (two tries whose
    /// check failed): [`Self::tried`] says what, for the loop's history.
    pub hand_off: bool,
    /// What a stuck step already did before it handed off, as a line of the loop's history.
    pub tried: Option<String>,
}

impl From<StepOutcome> for Stepped {
    /// An outcome with nothing landed.
    fn from(out: StepOutcome) -> Self {
        Self {
            out,
            role: None,
            opened: None,
            sel: None,
            verified: false,
            fingerprint: None,
            replayed: false,
            class: None,
            confirmed: false,
            cant_tell: None,
            secret: false,
            hand_off: false,
            tried: None,
        }
    }
}

/// [`run_step`], with the landed element's role and the opened app's window.
pub(crate) async fn run_step_detailed(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
) -> Stepped {
    ctx.undo.lock().await.begin_step();
    run(ctx, win, intent, None).await
}

/// Runs a recorded skill step: the element is found by its selector in a fresh snapshot and
/// the decider is never called. When the element is not there, or the check after the action
/// fails, the step goes on as a normal step from there (`Stepped::replayed` is then false).
pub(crate) async fn replay_step(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    skill: &SkillStep,
) -> Stepped {
    ctx.undo.lock().await.begin_step();
    run(ctx, win, intent, Some(skill)).await
}

/// Why an attempt stopped before acting, beyond its outcome.
enum Halt {
    /// A replayed step's element is not in the window: nothing was shown or done.
    Mismatch,
    /// The same action met the same screen once too often.
    Looped,
    /// What deep think pointed at is not in the window any more.
    Lost,
}

/// What deep think said to try instead, for one more attempt; or one action the task loop
/// chose (`drive.rs`).
struct Forced {
    action: ActionKind,
    aim: Aim,
    /// The confidence the commit rules see.
    conf: f32,
    /// One of the task loop's actions: never composed, never retried, no Stuck card.
    drive: bool,
    /// The loop judged it risky on its own (a Return that may send): it counts down as this
    /// category whatever its label says.
    risk: Option<RiskCategory>,
}

/// What a forced action is aimed at.
pub(crate) enum Aim {
    /// A uniquely named link under a verified browser origin.
    Link(link::Request),
    /// A dialog glyph bound to one verified page, caption and position.
    Dismiss(Box<crate::drive::dismiss::Target>),
    /// A change to a complete document, or Save after that exact change.
    Document(edit::Document),
    /// A native command on an existing, named main document.
    Format(FormatCommand),
    /// An element of the window, found again by (role, label, path).
    Element(Selector),
    /// A point in global screen points, with the OCR text under it when there is any.
    Point(f64, f64, Option<String>),
    /// The window itself: a shortcut, whose keys are the intent's.
    Keys,
    /// A menu-bar command of the window's app, by its path.
    Menu(Vec<String>),
    /// An app, by name: opened (or found running) without activating it.
    App(String),
    /// The whole value of what the inner aim finds (an [`Aim::Element`], or an [`Aim::Link`] on
    /// a page), written with `set_value`: a field's text, a pop-up's option, a slider's,
    /// stepper's or date field's value. The intent's dictation is the value.
    Value(Box<Aim>),
    /// What the inner aim finds, pressed with [`Driver::press_as`](wingsuit_hands::Driver::press_as)
    /// instead of a click: a double-click opens it, a right-click shows its menu, a cmd- or
    /// shift-click adds it to a selection.
    As(Press, Box<Aim>),
    /// What the inner aim finds (an element, or a point), dragged with
    /// [`Driver::drag`](wingsuit_hands::Driver::drag) to this point in global screen points.
    Drag(Box<Aim>, (f64, f64)),
}

impl Aim {
    /// What the action is aimed at: a wrapper's inner aim ([`Aim::Value`], [`Aim::As`],
    /// [`Aim::Drag`]), else the aim itself.
    fn target(&self) -> &Aim {
        match self {
            Aim::Value(inner) | Aim::As(_, inner) | Aim::Drag(inner, _) => inner,
            aim => aim,
        }
    }
}

/// What an attempt did, filled in as it goes.
#[derive(Default)]
struct Landed {
    /// Generic planner actions must retain the same observation through
    /// the glide, any countdown and the last pre-dispatch check.
    ticket: Option<crate::drive::observation::Ticket>,
    role: Option<String>,
    opened: Option<WindowInfo>,
    sel: Option<Selector>,
    /// Whether the check passed. `None` when there was nothing to check, or it could not tell.
    passed: Option<bool>,
    /// A failed check is worth a retry: a click or typed text on an element.
    retry: bool,
    /// The fingerprint of the window the attempt looked at first.
    fingerprint: Option<u64>,
    halt: Option<Halt>,
    /// The label and frame of what the attempt aimed at, for the Stuck card.
    aimed: Option<(String, Option<Rect>)>,
    /// The window as the attempt saw it before acting.
    before: Option<WindowSnapshot>,
    /// Hand a verified page observation to its bound caller, never to another turn.
    page_after: Option<WindowSnapshot>,
    /// The commit class of the action that landed.
    class: Option<ActionClass>,
    /// The action that landed showed a confirm first.
    confirmed: bool,
    /// The action the attempt chose.
    action: Option<ActionKind>,
    /// The attempt aimed the user's words at a password field: nothing of it may be logged or
    /// learned.
    secret: bool,
    /// The attempt would have asked and handed off to the task loop instead.
    hand_off: bool,
    /// What the driver said of the action that landed.
    effect: Option<Effect>,
}

/// The step: attempts, the one retry after a failed check, loops and the Stuck card.
async fn run(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    mut skill: Option<&SkillStep>,
) -> Stepped {
    let mut failed = 0u8;
    let mut first_fp = None;
    let mut forced: Option<Forced> = None;
    let mut deep_tried = false;
    let mut secret = intent.secret();
    if secret && let Some(words) = &intent.dictation {
        ctx.typed_secret(words);
    }
    loop {
        let mut row = None;
        let mut landed = Landed::default();
        let force = forced.take();
        let out = attempt(
            ctx,
            win,
            intent,
            skill,
            force.as_ref(),
            &mut row,
            &mut landed,
        )
        .await;
        first_fp = first_fp.or(landed.fingerprint);
        // Words aimed at a password field: the training log never gets the row (the words are
        // in its transcript).
        secret |= landed.secret;
        if secret {
            row = None;
        }
        let replayed = skill.is_some();
        let stuck_now = match landed.halt {
            Some(Halt::Mismatch) => {
                // The skill no longer fits: the normal loop takes over from this step.
                skill = None;
                continue;
            }
            Some(Halt::Looped | Halt::Lost) => true,
            None if matches!(out, StepOutcome::Done { .. })
                && landed.retry
                && landed.passed == Some(false) =>
            {
                failed += 1;
                // A retry is a fresh, normal background step.
                skill = None;
                if failed < MAX_TRIES {
                    log_row(ctx, intent, row, &out).await;
                    continue;
                }
                true
            }
            None => false,
        };
        // Would ask, or put up the Stuck card: the task loop takes the words instead. An
        // attempt that handed off already checked that the words may go.
        if landed.hand_off || (stuck_now && hands_off(ctx, intent, skill)) {
            log_row(ctx, intent, row, &out).await;
            return Stepped {
                fingerprint: first_fp,
                secret,
                hand_off: true,
                tried: stuck_now
                    .then(|| tried_line(ctx, &landed, failed))
                    .flatten(),
                ..Stepped::from(StepOutcome::Deferred)
            };
        }
        // Before the card: one Deep-role call may point at what to try instead.
        if stuck_now && !deep_tried {
            deep_tried = true;
            if let Some(f) = deep_think(ctx, win, intent, &landed).await {
                log_row(ctx, intent, row, &out).await;
                forced = Some(f);
                skill = None;
                continue;
            }
        }
        let out = if stuck_now {
            stuck(ctx, win, intent, &landed, &mut row).await
        } else {
            out
        };
        // A risky or confirmed action may have landed for good even though nothing shows it:
        // never again on its own, and no Stuck card. Say so, and leave it to the user.
        let cant_tell = match &out {
            StepOutcome::Done { label, .. }
                if !stuck_now
                    && landed.passed != Some(true)
                    && (landed.class == Some(ActionClass::Risky) || landed.confirmed) =>
            {
                let text = copy::cant_tell(label);
                show_problem(ctx, &text);
                Some(text)
            }
            _ => None,
        };
        log_row(ctx, intent, row, &out).await;
        let verified = !stuck_now
            && failed == 0
            && matches!(out, StepOutcome::Done { .. })
            && landed.passed == Some(true);
        return Stepped {
            out,
            role: landed.role,
            opened: landed.opened,
            sel: landed.sel,
            verified,
            fingerprint: first_fp,
            replayed,
            class: landed.class,
            confirmed: landed.confirmed,
            cant_tell,
            secret,
            hand_off: false,
            tried: None,
        };
    }
}

/// What a stuck step did before it handed off, as the task loop's history writes an action:
/// what it aimed at and why it stopped. `None` when nothing says what it aimed at.
fn tried_line(ctx: &AgentCtx, landed: &Landed, failed: u8) -> Option<String> {
    let action = landed.action?;
    let (label, _) = landed.aimed.clone()?;
    let what = format!("{} \"{}\"", action_verb(action), clip_label(&label));
    let line = match landed.halt {
        Some(Halt::Looped) => format!("{what} → stopped: the same action on the same screen again"),
        Some(Halt::Lost) => format!("{what} → failed: it isn't on screen any more"),
        _ if failed > 0 => {
            format!("{what} twice → done both times, but nothing showed it worked: try another way")
        }
        _ => format!("{what} → done, but nothing showed it worked: try another way"),
    };
    Some(candidates::hide(&line, &ctx.typed_secrets()))
}

fn clip_label(label: &str) -> String {
    let one = label.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 40 {
        format!("{}…", one.chars().take(39).collect::<String>())
    } else {
        one
    }
}

/// Appends the attempt's row to the opt-in training log, if any.
async fn log_row(ctx: &AgentCtx, intent: &Intent, row: Option<Row>, out: &StepOutcome) {
    if let (Some(path), Some(row)) = (&ctx.cfg.training_log, row) {
        // The opt-in training log never fails a step, but a failed write is traced (without
        // the row) so a user who opted in can see why nothing is collected.
        if let Err(e) = append_row(path, &row.finish(out)).await {
            ctx.tracer.mark(
                TRAINING_LOG_ERROR,
                Some(intent.utterance),
                Some(&ctx.name),
                json!({"error": e}),
            );
        }
    }
}

/// How long the ghost cursor glides before the action: the cursor speed, or a brief flash.
pub(crate) fn glide_ms(cursor_speed_ms: u32) -> u64 {
    match cursor_speed_ms {
        0 => FLASH_MS,
        ms => u64::from(ms),
    }
}

/// A launch has no on-screen element to point at. Give its destination a few
/// frames on the pill before dispatch. A pause replaces the pill, so show the
/// preview again on resume. Paths and URLs never belong in the event trace.
pub(crate) async fn preview_open(ctx: &AgentCtx, utterance: u64, label: &str) -> bool {
    let text = copy::step_text(ActionKind::Open, label);
    let lead = Duration::from_millis(glide_ms(ctx.cfg.cursor_speed_ms).clamp(FLASH_MS, 100));
    loop {
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return false,
            () = ctx.gate.wait() => {}
        }
        ctx.ui
            .send(CoreMsg::Bar(crate::ui::bar_driving(&ctx.name, &text)));
        ctx.tracer.mark(
            names::OVERLAY_SHOWN,
            Some(utterance),
            Some(&ctx.name),
            json!({"mark": "bar", "action": "open"}),
        );
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return false,
            () = ctx.gate.wait_paused() => continue,
            () = tokio::time::sleep(lead) => return !ctx.cancel.is_cancelled(),
        }
    }
}

/// One try at the step. See the module docs for the order and the commit point.
async fn attempt(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    skill: Option<&SkillStep>,
    forced: Option<&Forced>,
    row: &mut Option<Row>,
    landed: &mut Landed,
) -> StepOutcome {
    // Composed text needs the whole request: never mid-sentence. The task loop's own actions
    // type the loop's words as they are.
    let direct_scroll = skill.is_none()
        && forced.is_none()
        && intent.dictation.is_none()
        && intent.keys.is_none()
        && scroll::parse(&intent.text).is_some();
    let compose = !direct_scroll && !forced.is_some_and(|f| f.drive) && wants_compose(ctx, intent);
    if compose && intent.phase == Phase::MidSentence {
        return StepOutcome::Deferred;
    }

    // 1. The pause gate. Stop also ends a paused wait.
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return StepOutcome::Cancelled,
        () = ctx.gate.wait() => {}
    }
    if ctx.cancel.is_cancelled() {
        return StepOutcome::Cancelled;
    }

    // 2. Blackout: no driver call of any kind for this window. A macOS prompt is the user's to
    // answer: no driver call either.
    if !ctx.cfg.blackout_list().allows(&win.bundle_id) {
        let text = copy::blackout(&win.app_name);
        show_problem(ctx, &text);
        return StepOutcome::Blocked(text);
    }
    if sysprompt::is_prompt(win) {
        show_problem(ctx, copy::MACOS_PROMPT);
        return StepOutcome::Blocked(copy::MACOS_PROMPT.to_string());
    }

    // 3. Snapshot and list (or the app list, for "open X"; a skill step is always in the
    // window).
    let document = forced.is_some_and(|f| matches!(f.aim, Aim::Document(_)));
    let formatting = forced.and_then(|f| match f.aim {
        Aim::Format(command) => Some(command),
        _ => None,
    });
    let dismiss = forced.is_some_and(|f| matches!(f.aim, Aim::Dismiss(_)));
    let page_link = dismiss || forced.is_some_and(|f| matches!(f.aim.target(), Aim::Link(_)));
    // A value written whole (`set`), not typed in.
    let value = forced.is_some_and(|f| matches!(f.aim, Aim::Value(_)));
    let changed = if dismiss {
        "I couldn't verify the dialog again, so I didn't click."
    } else if page_link {
        link::UNVERIFIED
    } else {
        edit::CHANGED
    };
    if dismiss && !edit::leased(ctx, win.win) {
        return StepOutcome::Failed(changed.into());
    }
    // An app launch can arrive as a single text span. It must resolve to an
    // installed app or ask. It is never the content of a text field.
    let app_request = intent.bare_dictation() && app_words(intent).is_some();
    let browser_dictation = !app_request
        && !forced.is_some_and(|f| f.drive)
        && browser_window(win)
        && (intent.bare_dictation()
            || compose
            || (intent.dictation.is_some() && !names_navigation_field(&intent.text)));
    if browser_dictation && (!win.focused || !win.on_screen) {
        return no_match(ctx, intent);
    }
    let mut revision = viewport::revision(ctx, win);
    let observed = match forced.map(|f| f.aim.target()) {
        _ if browser_dictation => {
            read_snapshot(ctx, win.win, intent, true)
                .await
                .map(|snap| Seen::Window {
                    list: dictation_fields(&snap, ctx.cfg.max_pick),
                    snap,
                    menus: Menus::default(),
                })
        }
        Some(Aim::Document(_)) => edit::read(ctx, win.win).await.map(|snap| Seen::Window {
            list: build_list(ctx, &snap, intent),
            snap,
            menus: Menus::default(),
        }),
        Some(Aim::Link(_) | Aim::Dismiss(_)) => read_snapshot(ctx, win.win, intent, true)
            .await
            .map(|snap| Seen::Window {
                list: build_list(ctx, &snap, intent),
                snap,
                menus: Menus::default(),
            }),
        // The loop names the app: the app list is that one app.
        Some(Aim::App(app)) => Ok(Seen::Apps(vec![(1, app.clone())])),
        // No candidate text or menu titles are needed to choose a viewport.
        None if direct_scroll => snapshot(ctx, win.win, intent)
            .await
            .map(|snap| Seen::Window {
                list: CandidateList {
                    win: win.win,
                    items: Vec::new(),
                },
                snap,
                menus: Menus::default(),
            }),
        _ => observe(ctx, win, intent, skill.is_none() && forced.is_none()).await,
    };
    let mut seen = match observed {
        Ok(seen) => seen,
        Err(DriverError::NotFound(_)) if document => {
            let note = if intent.keys.as_deref() == Some("cmd+s") {
                "I couldn't verify the document for Save. Bring it to the front and check your changes."
            } else {
                "I couldn't verify the whole document. Bring it to the front and try again."
            };
            return StepOutcome::Failed(note.into());
        }
        Err(DriverError::ScreenLocked) => {
            show_problem(ctx, copy::SCREEN_LOCKED);
            return StepOutcome::Blocked(copy::SCREEN_LOCKED.into());
        }
        Err(e) => return StepOutcome::Failed(e.to_string()),
    };
    // A window that asks to Allow access is a macOS prompt too, whatever app shows it.
    if seen.snapshot().is_some_and(sysprompt::asks_to_allow) {
        show_problem(ctx, copy::MACOS_PROMPT);
        return StepOutcome::Blocked(copy::MACOS_PROMPT.to_string());
    }
    if let Some(ticket) = &landed.ticket
        && !matches!(ticket.current(ctx), Ok(true))
    {
        landed.halt = Some(Halt::Lost);
        return StepOutcome::Deferred;
    }
    landed.fingerprint = seen.snapshot().map(fingerprint);
    let fresh = skill.is_none() && forced.is_none() && !direct_scroll;
    if app_request && !matches!(seen, Seen::Apps(_)) {
        return no_match(ctx, intent);
    }
    if browser_dictation
        && seen
            .snapshot()
            .and_then(|snap| focused_web_editor(snap, win))
            .is_none()
    {
        return no_match(ctx, intent);
    }
    // A phrase the parser took for bare dictation can be an unrecognised command.
    // If the window has nowhere to type, no picker needs to see any part of it. A written
    // request is a request: the task loop takes it whole.
    if fresh && intent.bare_dictation() && seen.list().is_some_and(|list| list.items.is_empty()) {
        if ctx.written && hands_off_words(ctx, intent, skill) {
            landed.hand_off = true;
            return StepOutcome::Deferred;
        }
        return no_match(ctx, intent);
    }
    // A menu command the words name by its title is pressed with no model call, and no look
    // at the pixels first: CEF apps show accessibility nothing but their menu bar.
    let menu_pick = if fresh && !compose && intent.dictation.is_none() {
        menu_rule(ctx, intent, &mut seen)
    } else {
        None
    };
    // A thin accessibility tree: look at the pixels. Nearly empty, the pixels stand in for it;
    // sparse (few elements, or an app known to describe itself poorly), the OCR's text joins it
    // (ruling 2).
    let thin = match &seen {
        Seen::Window { snap, .. } if fresh && wants_vision(ctx, intent, compose) => Some((
            sparse::actionable_count(snap),
            sparse::is_sparse(snap),
            snap.clone(),
        )),
        _ => None,
    };
    // A menu command named by the rule needs no look at the pixels.
    let thin = thin.filter(|_| menu_pick.is_none());
    let mut sparse_win = false;
    if let Some((count, is_sparse, snap)) = thin {
        let looked = if count < VISION_BELOW {
            vision_fallback(ctx, win, intent, &snap).await
        } else if is_sparse {
            sparse_win = true;
            ocr_merged(ctx, win, intent, &snap, seen.menus()).await
        } else {
            Ok(None)
        };
        match looked {
            Ok(Some(v)) => seen = v,
            Ok(None) => {}
            Err(out) => return out,
        }
    }

    // The words name a menu command that is greyed out, and nothing else: say so, rather than
    // guess at something that only shares a word. After the look at the pixels: text on screen the
    // words name is something to click.
    if fresh
        && !compose
        && intent.phase == Phase::EndOfTurn
        && intent.dictation.is_none()
        && intent.keys.is_none()
        && let Some(text) = greyed_out(win, intent, &seen)
    {
        return StepOutcome::Failed(text);
    }
    // Whether the Plan role has had its say on this attempt (it is asked once).
    let mut llm_tried = false;
    // 4. Decide, or take the skill's element.
    let (action, mut n, mut conf, mut risk_score, mut chosen) = match (skill, forced) {
        // Deep think's answer: no model call, the same commit rules after it. No score was made
        // for it: its own label's rule floor decides what is risky.
        (None, Some(f)) => match forced_target(&seen, win, intent, f) {
            Some(target) => (f.action, Some(target.n), f.conf, 0, Some(target)),
            None => {
                landed.halt = Some(Halt::Lost);
                return StepOutcome::Deferred;
            }
        },
        (None, None) if direct_scroll => {
            let Some(target) = seen.snapshot().and_then(|snap| scroll::target(win, snap)) else {
                if intent.phase == Phase::MidSentence {
                    return StepOutcome::Deferred;
                }
                let text = "Which area should I scroll? Focus it and ask again.";
                show_waiting(ctx, text);
                return StepOutcome::Waiting(text.into());
            };
            ctx.tracer.mark(
                names::DECIDE_RULE,
                Some(intent.utterance),
                Some(&ctx.name),
                json!({"rule": "scroll"}),
            );
            (ActionKind::Scroll, Some(target.n), 1.0, 0, Some(target))
        }
        // Only pixels found it: the Deep role's point, clicked.
        (None, None) if matches!(seen, Seen::Point { .. }) => {
            *row = Some(Row::new(
                intent,
                &seen,
                Some(1),
                DEEP_CONF,
                ActionKind::Click,
            ));
            (ActionKind::Click, Some(1), DEEP_CONF, 0, None)
        }
        (None, None) => {
            // An app the words clearly name is opened with no model call (ruling 1).
            let ruled = match &seen {
                Seen::Apps(apps) => app_rule(ctx, intent, apps),
                _ => menu_pick,
            };
            let decided = match ruled {
                Some(pick) => Ok((pick, 0)),
                None => decide(ctx, win, intent, &seen, browser_dictation).await,
            };
            let (pick, mut risk_score) = match decided {
                Ok(d) => d,
                // The picker is down: its notice stays up, and the Plan role may still finish the
                // step from the same list.
                Err(out) if picker_down(ctx, &out) => {
                    llm_tried = true;
                    match picker_down_pick(ctx, intent, &seen).await {
                        Ok(Some(pick)) => (pick, 0),
                        Ok(None) => return out,
                        Err(stopped) => return stopped,
                    }
                }
                Err(out) => return out,
            };
            let action = match seen {
                Seen::Apps(_) => ActionKind::Open,
                // Composed text goes into a field.
                Seen::Window { .. } if compose || intent.bare_dictation() => ActionKind::Type,
                // "Open" aimed at something in the window ("open the attachment") clicks it;
                // only the app path launches apps. A menu command is only ever pressed, and
                // typing needs words to type: without any, it is a click.
                Seen::Window { .. } => match screen_action(pick.action) {
                    _ if pick.element_n.is_some_and(|n| seen.is_menu(n)) => ActionKind::Click,
                    ActionKind::Open => ActionKind::Click,
                    ActionKind::Type if intent.dictation.is_none() => ActionKind::Click,
                    a => a,
                },
                // Text the OCR read is only ever clicked.
                Seen::Ocr { .. } | Seen::Point { .. } => ActionKind::Click,
            };
            // On the app path the action is fixed by the words, so only the element answer
            // counts; so it is for compose and OCR text, whose action is fixed too.
            let mut conf = match seen {
                Seen::Window { .. } if !compose => pick.element_conf.min(pick.action_conf),
                _ => pick.element_conf,
            };
            let mut n = pick.element_n;
            // Unsure: a second opinion from the Plan role, taken only within the top 3. It is
            // asked about any pick too unsure to fire on its own, however unsure, before vision,
            // a guess or an ask (ruling 3). In a sparse window an unsure, safe pick goes straight
            // to vision instead, when the step can look (ruling 2).
            let to_vision = sparse_win
                && vision_ready(ctx, win, intent, compose, &seen, action)
                && !risky_pick(
                    &seen,
                    n,
                    risk_score,
                    action,
                    intent,
                    compose,
                    &ctx.cfg.thresholds,
                );
            if let (Some(llm), Some(list)) = (&ctx.llm, seen.list())
                && conf < fire_threshold(ctx, intent, compose)
                && !to_vision
                && !llm_tried
            {
                llm_tried = true;
                let picked = tokio::select! {
                    biased;
                    () = ctx.cancel.cancelled() => return StepOutcome::Cancelled,
                    p = llm_pick(ctx, llm, intent, list, conf) => p,
                };
                if let Some(m) = picked {
                    // Another element: the picker's risk score was for its own pick. The new
                    // one is scored by its own label's rule floor.
                    if n != Some(m) {
                        risk_score = 0;
                    }
                    n = Some(m);
                    conf = LLM_PICK_CONF;
                }
            }
            *row = Some(Row::new(intent, &seen, n, conf, action));
            (action, n, conf, risk_score, None)
        }
        (Some(skill), _) => match replay_target(&seen, intent, skill) {
            // No model gave a risk score: the rule floor alone decides what is risky.
            Some(target) => (skill.action, Some(target.n), 1.0, 0, Some(target)),
            None => {
                landed.halt = Some(Halt::Mismatch);
                return StepOutcome::Deferred;
            }
        },
    };

    landed.action = Some(action);

    // With a model, a pick too unsure to fire on its own is the task loop's (agent first): it
    // sees the window too, can take more than one action, and checks the outcome against the
    // words. A look at the pixels and a guessed click here cost seconds, and the one action they
    // can take may be the wrong kind ("change oat milk to almond milk" is no click).
    if fresh
        && !browser_dictation
        && conf < fire_threshold(ctx, intent, compose)
        && hands_off(ctx, intent, skill)
    {
        landed.hand_off = true;
        return StepOutcome::Deferred;
    }

    let t = ctx.cfg.thresholds;
    let mut asked = false;
    let mut must_ask = false;
    let mut stale = 0u8;
    // What the pickers said, for the guesses after a vision pick that did nothing.
    let (kev_n, kev_conf, kev_risk) = (n, conf, risk_score);
    // Vision before any guess or ask (ruling 1): a pick too unsure to fire on its own, and not
    // a risky one (a risky, ambiguous step asks: ruling 3a), is looked for in the window's
    // pixels, when this agent may take them. Its point picks the candidate under it, or is a
    // point to click; either is checked like a guess.
    let sees = fresh && vision_ready(ctx, win, intent, compose, &seen, action);
    // A pick from vision or a late Plan-role pick, checked like a guess: when its check fails,
    // the next rung takes over.
    let mut pending: Option<Rung> = None;
    let mut vision_n = None;
    // Vision was tried and is out: it found nothing, could not capture, ran past its deadline,
    // or its pick failed its check. The guesses then go as low as with no vision at all.
    let mut vision_out = false;
    if sees
        && conf < fire_threshold(ctx, intent, compose)
        && !risky_pick(&seen, n, risk_score, action, intent, compose, &t)
    {
        match look(ctx, win, intent, &seen).await {
            Ok(Some((target, under))) => {
                // Another element: scored by its own label's rule floor, as an LLM pick is.
                if under != kev_n {
                    risk_score = 0;
                }
                vision_n = under;
                n = under;
                conf = DEEP_CONF;
                chosen = Some(target);
                pending = Some(Rung::Vision);
                if let Some(row) = row.as_mut() {
                    row.n = n;
                    row.conf = conf;
                }
            }
            Ok(None) => vision_out = true,
            Err(out) => return out,
        }
    }
    // Vision is out and the Plan role has not had its say (a sparse window went straight to
    // vision): its pick from the same list comes before any guess (ruling 3b).
    if vision_out && !llm_tried {
        llm_tried = true;
        match late_llm_pick(ctx, intent, &seen, &[]).await {
            Ok(Some(m)) => {
                if Some(m) != kev_n {
                    risk_score = 0;
                }
                n = Some(m);
                conf = LLM_PICK_CONF;
                pending = Some(Rung::Llm);
                if let Some(row) = row.as_mut() {
                    row.n = n;
                    row.conf = conf;
                }
            }
            Ok(None) => {}
            Err(out) => return out,
        }
    }
    // A safe pick the step is unsure of is tried, checked, and the next candidate tried when the
    // check fails, before any ask (ruling 3): only a click, select or open the check can see,
    // at the end of the turn, on a pick the picker had some idea about. With no vision to turn
    // to, or once vision is out, the floor is lower: a wrong safe click is undoable, a question
    // may not be answerable.
    let picking_target =
        intent.phase == Phase::EndOfTurn && fresh && !compose && intent.dictation.is_none();
    let guess_kind = picking_target
        && matches!(
            action,
            ActionKind::Click | ActionKind::Select | ActionKind::Open
        )
        && matches!(seen, Seen::Window { .. } | Seen::Ocr { .. } | Seen::Apps(_));
    let guessable_at = |vision_out: bool| {
        let floor = if sees && !vision_out {
            GUESS_MIN
        } else {
            GUESS_MIN_BLIND
        };
        guess_kind && kev_conf >= floor
    };
    let mut guessable = guessable_at(vision_out);
    let mut guesses = 0u8;
    let mut tried: Vec<u32> = Vec::new();
    loop {
        let rung = pending.take();
        let vision_try = rung.is_some();
        // A low picker score can still be the highest on a completely unrelated screen.
        // Check after vision and any late Plan pick, including when a vision try failed.
        let choices = if picking_target
            && intent.keys.is_none()
            && stale == 0
            && !vision_try
            && !asked
            && (n.is_none() || conf < fire_threshold(ctx, intent, compose))
            && seen.list().is_some()
        {
            matching_choices(&seen, intent, llm_tried)
        } else {
            None
        };
        if choices.as_ref().is_some_and(|numbers| numbers.len() != 1) {
            must_ask = true;
        }
        // 5. Ask when there is no element, or the pick is unsure: unless it can be guessed.
        let mut target = chosen.take().or_else(|| n.and_then(|n| seen.target(n)));
        let can_guess = guessable
            && !vision_try
            && !asked
            && !must_ask
            && guesses < MAX_GUESSES
            && target.is_some();
        let mut guessing = false;
        if (target.is_none() || conf < t.ask || must_ask) && can_guess {
            guessing = true;
        } else if target.is_none() || conf < t.ask || must_ask {
            if fresh && !browser_dictation && hands_off(ctx, intent, skill) {
                landed.hand_off = true;
                return StepOutcome::Deferred;
            }
            let numbers = choices.unwrap_or_else(|| seen.numbers());
            match ask(ctx, win, intent, &seen, &numbers).await {
                Answer::Chose(a) => {
                    n = Some(a);
                    conf = 1.0;
                    asked = true;
                    target = seen.target(a);
                    if let Some(row) = row.as_mut() {
                        row.n = n;
                        row.conf = conf;
                    }
                }
                Answer::Ended(out) => return out,
            }
        }
        let Some(mut target) = target else {
            return StepOutcome::Failed("the answer matches no candidate".into());
        };
        // Typing is kept only with words to type and a target that takes them; otherwise it
        // is a click (a menu command is pressed). A value written whole goes to the element
        // whatever it is: a pop-up takes its option that way, a slider its value.
        let action = if action == ActionKind::Type && !compose && !value && !takes_typing(&target) {
            ActionKind::Click
        } else {
            action
        };
        if target.secure && action == ActionKind::Type && intent.dictation.is_some() {
            landed.secret = true;
            ctx.typed_secret(intent.dictation.as_deref().unwrap_or_default());
        }
        // Composed text goes only into a text field, never a password field: anything else
        // asks.
        if compose && !compose::takes_text(&target.role, target.secure) {
            if asked {
                return StepOutcome::Asked { answered: true };
            }
            must_ask = true;
            continue;
        }

        // An AX text view's label can be the entire document. Only the
        // direction belongs in scroll risk checks, the UI and the trace.
        // The words inside a document are not the action of scrolling.
        if action == ActionKind::Scroll {
            target.label = scroll_direction(intent).into();
        }

        // 6. Commit rules. A shortcut's keys come from the words, never the element's label, and
        // the risk floor sees them.
        let keys = (action == ActionKind::Shortcut)
            .then_some(intent.keys.as_deref())
            .flatten();
        let class = classify(
            action,
            &target,
            keys,
            risk_score,
            !document && (intent.dictation.is_some() || compose),
            &t,
        );
        // A point only pixels located, with no text under it: nothing says it is safe. Nor
        // does a loop action the loop itself judged risky.
        let class = if target.unread || forced.is_some_and(|f| f.risk.is_some()) {
            ActionClass::Risky
        } else {
            class
        };
        // A replay has no model to score its risk: what the step was when it was recorded is
        // its floor.
        let class = skill.map_or(class, |sk| replay_class(class, sk));
        let verdict = match commit::verdict(class, conf, intent.phase, &t) {
            // Unsure, but safe and checkable: try it rather than ask. A risky one never guesses.
            Verdict::Ask if can_guess && class != ActionClass::Risky => {
                guessing = true;
                Verdict::Fire
            }
            v => v,
        };
        // A vision pick is checked like a guess, unless it is risky: a confirmed action that
        // shows nothing may still have landed, and nothing else is tried after it.
        if vision_try && class != ActionClass::Risky {
            guessing = true;
        }
        // Its own span, ended with what the check said.
        let mut guess_span = (guessing && !vision_try && verdict == Verdict::Fire).then(|| {
            ctx.tracer
                .start(names::DECIDE_GUESS)
                .utterance(intent.utterance)
                .agent(&ctx.name)
                .attr("try", json!(guesses + 1))
                .attr("conf", json!(conf))
                .attr("n", json!(target.n))
                .attr("outcome", json!("stopped"))
        });
        match verdict {
            Verdict::Wait => return StepOutcome::Deferred,
            Verdict::Ask if asked => return StepOutcome::Asked { answered: true },
            Verdict::Ask => {
                must_ask = true;
                continue;
            }
            Verdict::Fire | Verdict::FireAfterConfirm => {}
        }
        // A drag needs somewhere to let go: only the task loop's own drag names one.
        let dropped = forced.is_some_and(|f| matches!(f.aim, Aim::Drag(..)));
        if action == ActionKind::Focus || (action == ActionKind::Drag && !dropped) {
            return StepOutcome::Failed(format!("{} is not supported", action_verb(action)));
        }
        // An exact size has no key: the driver sets it through the app's scripting.
        if action == ActionKind::Shortcut
            && keys.is_none()
            && !matches!(formatting, Some(FormatCommand::Size(_)))
        {
            return StepOutcome::Failed(copy::NO_SHORTCUT.to_string());
        }

        // 7. Dry run.
        if ctx.cfg.dry_run {
            return StepOutcome::WouldDo {
                action,
                label: target.label,
                n: target.n,
            };
        }

        // No shell to show a countdown or take a Stop: a risky step never lands unseen.
        let review = if class == ActionClass::Risky || verdict == Verdict::FireAfterConfirm {
            if nobody_there(ctx) {
                let text = copy::HEADLESS_RISKY.to_string();
                show_problem(ctx, &text);
                return StepOutcome::Blocked(text);
            }
            let Some(epoch) = ctx.ui.review_epoch() else {
                return review_lost(ctx, &[]);
            };
            Some(epoch)
        } else {
            None
        };
        // Bind a generic planner's countdown to the actual preview. A
        // window can replace its document without a hand or wheel event.
        let reviewed = review.is_some()
            && landed.ticket.as_ref().is_some_and(|t| t.managed())
            && seen.snapshot().is_some();

        // Repeated manual scrolls are intentional. A planner scrolling the same
        // unchanged view indefinitely is stuck, even if it changes element numbers.
        if (action != ActionKind::Scroll || forced.is_some_and(|f| f.drive))
            && let Some(snap) = seen.snapshot()
        {
            let key = if action == ActionKind::Scroll {
                format!("scroll:{:?}:{}", win.win, scroll_lines(&intent.text))
            } else {
                format!("{}:{}:{}", action_verb(action), target.role, target.label)
            };
            // The task loop sees its own history: coming back to a screen (another round)
            // is its call. Only the same action on a screen it did not change is stuck.
            let mut loops = ctx.loops.lock().unwrap_or_else(|e| e.into_inner());
            let verdict = if forced.is_some_and(|f| f.drive) {
                loops.observe_in_a_row(snap.digest(), &key)
            } else {
                loops.observe(snap.digest(), &key)
            };
            drop(loops);
            if let LoopVerdict::Loop { .. } = verdict {
                landed.halt = Some(Halt::Looped);
                landed.aimed = Some((target.label.clone(), target.frame));
                landed.before = Some(snap.clone());
                return StepOutcome::Deferred;
            }
        }

        // 8. Show it immediately. Take the one read needed for verification during
        // the glide. Neither the read nor the preview may outlive a stop.
        let cursor = show_cursor(ctx, win, intent, &target, action);
        let mut drawn_at = Instant::now();
        let glide_end = drawn_at + Duration::from_millis(glide_ms(ctx.cfg.cursor_speed_ms));
        let mut viewport = None;
        let scroll_guard = if action == ActionKind::Scroll && !page_link {
            scroll::ReceiptGuard::watch(ctx, win)
        } else {
            None
        };
        let (mut was_running, mut windows_before, mut before_png) = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return cancelled(ctx, &[cursor]),
            before = async {
                let baseline = match action {
                    ActionKind::Open => (Some(app_running(ctx, &target.label).await), None, None),
                    ActionKind::Scroll if !page_link => {
                        viewport = scroll_position(ctx, win, &target).await;
                        (None, None, None)
                    }
                    _ if target.menu.is_some() => (None, app_windows(ctx, win.win.pid).await, None),
                    ActionKind::Click | ActionKind::Select | ActionKind::Drag if !dismiss
                        && seen.snapshot().is_some() =>
                        (None, None, verify::capture(ctx, win).await),
                    _ => (None, None, None),
                };
                tokio::time::sleep_until(glide_end).await;
                baseline
            } => before,
        };

        // 9. Soft confirm for risky actions in a checked category. A pause (barge-in, or the
        // user taking the window back) holds the step here, before the commit point; a pause
        // during the countdown freezes it, and it starts over in full on resume because the
        // user's attention was elsewhere.
        let confirm = (verdict == Verdict::FireAfterConfirm)
            .then(|| {
                risk::category(risk_words(&target), keys)
                    .or(forced.and_then(|f| f.risk))
                    .unwrap_or(RiskCategory::Other)
            })
            .filter(|cat| ctx.cfg.needs_confirm(*cat));
        let mut confirm_id = None;
        let mut font_sizes = None;
        let mut save_url = None;
        // Whether the step was held by a pause: the cursor's TTL may have run out meanwhile.
        let mut held = false;
        loop {
            held |= ctx.gate.is_paused();
            tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => {
                    let ids: Vec<u64> = [Some(cursor), confirm_id].into_iter().flatten().collect();
                    return cancelled(ctx, &ids);
                }
                () = ctx.gate.wait() => {}
            }
            if landed
                .ticket
                .as_ref()
                .is_some_and(|t| !matches!(t.current(ctx), Ok(true)))
            {
                let ids = [Some(cursor), confirm_id]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>();
                clear(ctx, &ids);
                landed.halt = Some(Halt::Lost);
                return StepOutcome::Deferred;
            }
            if std::mem::take(&mut held) {
                // The app may have closed (or opened) its windows while the step was held: read
                // again, still before the commit point and still raced against a stop.
                if was_running.is_some() {
                    tokio::select! {
                        biased;
                        () = ctx.cancel.cancelled() => {
                            let ids: Vec<u64> =
                                [Some(cursor), confirm_id].into_iter().flatten().collect();
                            return cancelled(ctx, &ids);
                        }
                        running = app_running(ctx, &target.label) => was_running = Some(running),
                    }
                }
                // A user who took over may have scrolled during the pause.
                // Never count that movement toward this instruction.
                if viewport.is_some() {
                    viewport = scroll_position(ctx, win, &target).await;
                }
                // In place, with a fresh TTL; the confirm (if any) is redrawn by its restart.
                draw_cursor(ctx, cursor, win, intent, &target, action);
                drawn_at = Instant::now();
            }
            let current_revision = viewport::revision(ctx, win);
            if revision != current_revision {
                revision = current_revision;
                // Page, text, formatting and dictation actions have stronger
                // mandatory readbacks below. Other UI targets need a fresh
                // identity and preview when the user has moved the viewport.
                if !page_link
                    && !document
                    && formatting.is_none()
                    && !browser_dictation
                    && (target.element.is_some() || target.point.is_some())
                    && action != ActionKind::Scroll
                {
                    let refreshed = tokio::select! {
                        biased;
                        ()=ctx.cancel.cancelled()=>return cancelled(ctx,&[cursor]),
                        result=viewport::refresh(ctx,win,intent,&seen,&target)=>result,
                    };
                    let Some((current, updated)) = refreshed else {
                        clear(ctx, &[cursor]);
                        return StepOutcome::Failed(
                            "The view moved and I couldn't identify the same control again.".into(),
                        );
                    };
                    let moved = target.frame != updated.frame;
                    target = updated;
                    seen = current;
                    before_png = None;
                    if moved {
                        draw_cursor(ctx, cursor, win, intent, &target, action);
                        drawn_at = Instant::now();
                        tokio::select! {
                            biased;
                            ()=ctx.cancel.cancelled()=>return cancelled(ctx,&[cursor]),
                            ()=tokio::time::sleep(Duration::from_millis(50))=>{}
                        }
                    }
                }
                if action == ActionKind::Scroll && viewport.is_some() {
                    viewport = scroll_position(ctx, win, &target).await;
                }
                if ctx.gate.is_paused() || viewport::revision(ctx, win) != revision {
                    continue;
                }
            }
            if let Some(cat) = confirm {
                if review.is_some_and(|epoch| !review_intact(ctx, epoch)) {
                    let ids = [Some(cursor), confirm_id]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>();
                    return review_lost(ctx, &ids);
                }
                match soft_confirm(ctx, win, intent, &target, action, cat, &mut confirm_id).await {
                    Confirmed::Proceed => {}
                    Confirmed::Lost => return review_lost(ctx, &[cursor]),
                    Confirmed::Cancelled => return cancelled(ctx, &[cursor]),
                    Confirmed::Paused => {
                        held = true;
                        continue;
                    }
                }
            }
            // Recheck the document or browser origin after the glide, pause or
            // countdown. Use the new element token only while the proof still holds.
            if (document || page_link || formatting.is_some() || reviewed)
                && let Some(f) = forced
            {
                let snap = tokio::select! {
                    biased;
                    () = ctx.cancel.cancelled() => return cancelled(ctx, &[cursor]),
                    snap = async {
                        if let Aim::Document(doc) = &f.aim {
                            if let Some(transfer) = &doc.handoff
                                && !transfer.current(ctx, win).await
                            {
                                return Err(DriverError::NotFound(edit::CHANGED.into()));
                            }
                            if action == ActionKind::Shortcut && intent.keys.as_deref() == Some("cmd+s") {
                                save_url = tokio::time::timeout(
                                    Duration::from_millis(250),
                                    ctx.driver.document_url(win),
                                ).await.ok().flatten();
                                if let Some(transfer) = &doc.handoff
                                    && !transfer.same_url(save_url.as_deref())
                                {
                                    return Err(DriverError::NotFound(edit::CHANGED.into()));
                                }
                            }
                            let snapshot = edit::read(ctx, win.win).await?;
                            if let Some(transfer) = &doc.handoff
                                && !transfer.destination_current(ctx, win).await
                            {
                                return Err(DriverError::NotFound(edit::CHANGED.into()));
                            }
                            Ok(snapshot)
                        } else {
                            if let Some(command) = formatting {
                                if !ctx.driver.format_target(win, command.needs_selection()).await {
                                    return Err(DriverError::NotFound(edit::CHANGED.into()));
                                }
                                if command.needs_selection() {
                                    font_sizes = ctx.driver.font_sizes(win).await;
                                }
                            }
                            read_snapshot(ctx, win.win, intent, page_link).await
                        }
                    } => snap,
                };
                let fresh = snap
                    .ok()
                    .filter(|_| edit::leased(ctx, win.win))
                    .filter(|s| !reviewed || seen.snapshot().is_some_and(|old| same_review(old, s)))
                    .map(|snap| Seen::Window {
                        list: build_list(ctx, &snap, intent),
                        snap,
                        menus: Menus::default(),
                    });
                let Some((fresh, mut updated)) =
                    fresh.and_then(|s| forced_target(&s, win, intent, f).map(|target| (s, target)))
                else {
                    // This refusal precedes dispatch. A caller can re-observe
                    // the page and bind a still-eligible target. A driver's
                    // error after dispatch never carries this guarantee.
                    if (page_link || reviewed) && f.drive {
                        landed.halt = Some(Halt::Lost);
                    }
                    clear(ctx, &[cursor]);
                    return StepOutcome::Failed(changed.into());
                };
                if let Aim::Dismiss(dialog) = &f.aim {
                    let Some(snap) = fresh.snapshot() else {
                        clear(ctx, &[cursor]);
                        return StepOutcome::Failed(changed.into());
                    };
                    before_png = tokio::select! {
                        biased;
                        () = ctx.cancel.cancelled() => return cancelled(ctx, &[cursor]),
                        image = async {
                            let png = dialog.pixels(ctx, win, snap).await?;
                            // A redirect during capture can leave an identical
                            // glyph at the same position on a different page.
                            let latest = read_snapshot(ctx, win.win, intent, true).await.ok()?;
                            if dialog.requires_ax() {
                                updated = Target::element(0, win.win, dialog.button(&latest, win)?);
                            } else {
                                dialog.target(&latest, win)?;
                            }
                            edit::leased(ctx, win.win).then_some(png)
                        } => image,
                    };
                    if before_png.is_none() {
                        clear(ctx, &[cursor]);
                        return StepOutcome::Failed(changed.into());
                    }
                }
                target = updated;
                if action == ActionKind::Scroll {
                    target.label = scroll_direction(intent).into();
                }
                seen = fresh;
            }
            // The user can move the caret, switch tabs or switch apps during preview.
            // A fresh snapshot invalidates the old element token even on the same page.
            if browser_dictation {
                let latest = tokio::select! {
                    biased;
                    () = ctx.cancel.cancelled() => return cancelled(ctx, &[cursor]),
                    snap = async {
                        // Snapshot focus is the application's active flag. The window
                        // list distinguishes two open windows in that same browser.
                        let windows = ctx.driver.visible_windows().await.ok()?;
                        let mut active = windows.iter().filter(|w| w.focused && w.on_screen);
                        let current = active.next()?;
                        if current.win != win.win || current.bundle_id != win.bundle_id
                            || current.title != win.title || active.next().is_some() {
                            return None;
                        }
                        read_snapshot(ctx, win.win, intent, true).await.ok()
                    } => snap,
                };
                let updated = latest.as_ref().and_then(|snap| {
                    let before = crate::web::https_address(seen.snapshot()?, win)?;
                    let (field, url) = focused_web_editor(snap, win)?;
                    (url == before
                        && field.role == target.role
                        && field.label == target.label
                        && Some(&field.path) == target.path.as_ref()
                        && Some(field.frame) == target.frame)
                        .then(|| Target::element(target.n, win.win, field))
                });
                let (Some(snap), Some(updated)) = (latest, updated) else {
                    clear(ctx, &[cursor]);
                    return no_match(ctx, intent);
                };
                target = updated;
                seen = Seen::Window {
                    list: dictation_fields(&snap, ctx.cfg.max_pick),
                    snap,
                    menus: Menus::default(),
                };
            }
            // 10. Commit point. The last cancellation (and pause) check before the driver call.
            if ctx.cancel.is_cancelled() {
                return cancelled(ctx, &[cursor]);
            }
            if !ctx.gate.is_paused() && viewport::revision(ctx, win) == revision {
                break;
            }
        }
        // A long countdown outlasts the cursor's TTL: past half of it, redraw in place so the
        // cursor is on screen when the action lands.
        let half_ttl = Duration::from_millis(u64::from(ctx.cfg.mark_ttl_ms) / 2);
        if drawn_at.elapsed() > half_ttl {
            draw_cursor(ctx, cursor, win, intent, &target, action);
        }
        // The last look at the cancel token, right before the driver call.
        if ctx.cancel.is_cancelled() {
            return cancelled(ctx, &[cursor]);
        }
        if review.is_some_and(|epoch| !review_intact(ctx, epoch)) {
            return review_lost(ctx, &[cursor]);
        }
        // From here on nothing waits on the pause gate. Scroll can abandon the
        // receipt, but must still remember the attempt if speech changes.

        // Only a Safe action may follow its element into a re-read. A state change, or a
        // risky action the user saw confirmed, asks again: a re-layout can look like a re-read
        // (a new row at the top of a fixed list), and the action must not land on another row.
        let may_refind = class == ActionClass::Safe && confirm_id.is_none();

        // Composed text: the words stream in behind the cursor, already on screen.
        if compose && let Some(el) = target.element.clone() {
            let field = Field {
                before: seen
                    .snapshot()
                    .and_then(|s| s.elements.iter().find(|e| e.token == el.token))
                    .and_then(|e| e.value.clone()),
                bundle_id: win.bundle_id.clone(),
                sel: target.selector().unwrap_or_else(|| Selector {
                    role: target.role.clone(),
                    label: target.label.clone(),
                    path: String::new(),
                    twin: None,
                    by_text: false,
                }),
                frame: target.frame.unwrap_or_default(),
                target: el,
            };
            let context = candidates::hide(
                &compose_context(win, seen.snapshot(), &target),
                &ctx.typed_secrets(),
            );
            let res = compose::compose_with(ctx, &field, &intent.text, &context, cursor).await;
            landed.role = Some(target.role.clone());
            landed.sel = target.selector();
            landed.aimed = Some((target.label.clone(), target.frame));
            landed.before = seen.snapshot().cloned();
            return match res {
                // Stopped: whatever went in stays (and is logged for "undo that").
                Ok(c) if c.stopped => cancelled(ctx, &[cursor]),
                Ok(c) => StepOutcome::Done {
                    action,
                    label: target.label,
                    n: target.n,
                    changed: c.typed > 0,
                },
                Err(_) if ctx.cancel.is_cancelled() => cancelled(ctx, &[cursor]),
                Err(f) => StepOutcome::Failed(f.shown.to_string()),
            };
        }

        // 11–12. Act; one re-snapshot and retry on a stale element, then ask.
        let mut current = target;
        let mut lost_scroll = None;
        let acted = loop {
            if landed
                .ticket
                .as_ref()
                .is_some_and(|t| !matches!(t.current(ctx), Ok(true)))
            {
                clear(ctx, &[cursor]);
                landed.halt = Some(Halt::Lost);
                return StepOutcome::Deferred;
            }
            if let Some(Aim::Document(doc)) = forced.map(|f| &f.aim)
                && let Some(transfer) = &doc.handoff
                && !transfer.intact(ctx, win)
            {
                clear(ctx, &[cursor]);
                return StepOutcome::Failed(changed.into());
            }
            match act(
                ctx,
                win,
                intent,
                action,
                &current,
                was_running == Some(true),
                forced.map(|f| (&f.aim, revision)),
            )
            .await
            {
                Ok(done) => break Ok(done),
                // A timed-out wheel may already have moved the view. Reuse
                // the normal bounded read-back only, never the input path.
                Err(DriverError::Timeout)
                    if viewport.is_some()
                        && let Some(guard) = &scroll_guard
                        && guard.intact(ctx, win) =>
                {
                    lost_scroll = Some(guard);
                    break Ok((None, Effect::Unconfirmed));
                }
                Err(err)
                    if action == ActionKind::Scroll
                        && !matches!(err, DriverError::BackgroundUnsupported(_)) =>
                {
                    return uncertain_scroll(ctx, cursor, intent);
                }
                Err(DriverError::StaleElement(_)) if browser_dictation => {
                    clear(ctx, &[cursor]);
                    return no_match(ctx, intent);
                }
                Err(DriverError::StaleElement(_)) if document || page_link => {
                    clear(ctx, &[cursor]);
                    return StepOutcome::Failed(changed.into());
                }
                Err(DriverError::StaleElement(_)) if stale < 2 => {
                    stale += 1;
                    let snap = match snapshot(ctx, win.win, intent).await {
                        Ok(snap) => snap,
                        Err(e) => break Err(e),
                    };
                    let refound = match seen.snapshot() {
                        Some(before) if stale == 1 && may_refind => refind(before, &snap, &current),
                        _ => None,
                    };
                    let list = build_list(ctx, &snap, intent);
                    seen = Seen::Window {
                        snap,
                        list,
                        menus: Menus::default(),
                    };
                    match refound {
                        Some(fresh) => current = fresh,
                        None => break Err(DriverError::StaleElement(current.label.clone())),
                    }
                }
                Err(e) => break Err(e),
            }
        };
        match acted {
            Ok((opened, effect)) => {
                landed.opened = opened;
                landed.effect = Some(effect);
                landed.role = current.element.is_some().then(|| current.role.clone());
                landed.sel = current.selector();
                landed.aimed = Some((current.label.clone(), current.frame));
                landed.before = seen.snapshot().cloned();
                // Never repeat what may already have landed for good: a risky action, or one the
                // user confirmed (a second Send behind a second countdown).
                // Nor a password: typed twice, it is wrong.
                landed.retry = !browser_dictation
                    && !dismiss
                    && current.element.is_some()
                    && !current.secure
                    && class != ActionClass::Risky
                    && verdict != Verdict::FireAfterConfirm
                    && (matches!(action, ActionKind::Click | ActionKind::Select)
                        || (action == ActionKind::Type && intent.dictation.is_some()));
                landed.class = Some(class);
                landed.confirmed = confirm_id.is_some();
                // 13. Check what changed.
                let check = match (seen.snapshot(), was_running) {
                    (Some(before), _) => Check::Window(before),
                    (None, Some(was_running)) => Check::App {
                        name: &current.label,
                        was_running,
                    },
                    (None, None) => Check::Nothing,
                };
                let (changed, passed, after) = check_action(
                    ctx,
                    win,
                    intent,
                    check,
                    Acted {
                        action,
                        document,
                        value,
                        save_url,
                        page: page_link,
                        formatting,
                        font_sizes,
                        viewport,
                        lost_scroll,
                        target: &current,
                        effect,
                        before_png,
                        menu: current.menu.is_some().then(|| MenuBefore {
                            menus: seen.menus(),
                            windows: windows_before.take(),
                        }),
                    },
                )
                .await;
                landed.passed = passed;
                if action == ActionKind::Scroll && passed.is_none() {
                    return uncertain_scroll(ctx, cursor, intent);
                }
                if formatting.is_some() && passed == Some(false) {
                    clear(ctx, &[cursor]);
                    return StepOutcome::Failed(
                        "I couldn't verify the change. Please check the document.".into(),
                    );
                }
                if let Some(span) = guess_span.take() {
                    let outcome = match passed {
                        Some(true) => "verified",
                        Some(false) => "no_change",
                        None => "unknown",
                    };
                    span.attr("outcome", json!(outcome)).end();
                }
                // A whole value written again replaces it again: never a doubled write.
                let uncertain_write = action == ActionKind::Type
                    && intent.dictation.is_some()
                    && !document
                    && !value
                    && current.menu.is_none()
                    && passed != Some(true)
                    && (changed
                        || after.is_none()
                        || matches!(effect, Effect::Unconfirmed | Effect::Confirmed));
                // Only a verified document edit is ours to undo. Its Save must not hide
                // the edit behind a separate shortcut entry when asked to "undo that".
                if !document || (action == ActionKind::Type && passed == Some(true)) {
                    record_undo(
                        ctx,
                        win,
                        intent,
                        seen.snapshot(),
                        after.as_ref().filter(|_| !uncertain_write),
                        class,
                        action,
                        &current,
                        document,
                    )
                    .await;
                }
                if page_link {
                    landed.page_after = after;
                }
                if uncertain_write {
                    // Never continue to a later step (such as Send) or type a
                    // second time when a partial write may have landed.
                    clear(ctx, &[cursor]);
                    let text = UNVERIFIED_TEXT;
                    show_problem(ctx, text);
                    return StepOutcome::Blocked(text.into());
                }
                // A guess the check says did nothing: the next candidate, then the ask.
                if guessing && passed == Some(false) && action != ActionKind::Scroll {
                    clear(ctx, &[cursor]);
                    match rung {
                        Some(Rung::Vision) => {
                            // Vision's pick did nothing: vision is out. The Plan role's pick,
                            // when it has not had its say, then the guesses.
                            tried.extend(vision_n);
                            vision_out = true;
                            guessable = guessable_at(vision_out);
                            if !llm_tried {
                                llm_tried = true;
                                match late_llm_pick(ctx, intent, &seen, &tried).await {
                                    Ok(Some(m)) => {
                                        risk_score = if Some(m) == kev_n { kev_risk } else { 0 };
                                        n = Some(m);
                                        conf = LLM_PICK_CONF;
                                        pending = Some(Rung::Llm);
                                        must_ask = false;
                                        continue;
                                    }
                                    Ok(None) => {}
                                    Err(out) => return out,
                                }
                            }
                        }
                        Some(Rung::Llm) => tried.push(current.n),
                        None => {
                            guesses += 1;
                            tried.push(current.n);
                            n = next_guess(&seen, intent, &tried);
                            must_ask = n.is_none() || guesses >= MAX_GUESSES;
                            continue;
                        }
                    }
                    // The pickers' own pick, guessed from the top; then one whose label matches.
                    conf = kev_conf;
                    risk_score = kev_risk;
                    n = kev_n
                        .filter(|k| !tried.contains(k))
                        .or_else(|| next_guess(&seen, intent, &tried));
                    must_ask = n.is_none() || !guessable;
                    continue;
                }
                return StepOutcome::Done {
                    action,
                    label: current.label,
                    n: current.n,
                    changed,
                };
            }
            // The loop's own action never asks a person which one: it is lost, and the loop
            // plans again from a fresh look.
            Err(DriverError::StaleElement(_)) if stale <= 2 && forced.is_some_and(|f| f.drive) => {
                clear(ctx, &[cursor]);
                landed.halt = Some(Halt::Lost);
                return StepOutcome::Deferred;
            }
            Err(DriverError::StaleElement(_)) if stale <= 2 => {
                // Two stale tries: never a third automatic one. Ask on the fresh list.
                clear(ctx, &[cursor]);
                stale = 3;
                n = None;
                must_ask = true;
            }
            Err(DriverError::ScreenLocked) => {
                clear(ctx, &[cursor]);
                show_problem(ctx, copy::SCREEN_LOCKED);
                return StepOutcome::Blocked(copy::SCREEN_LOCKED.into());
            }
            Err(DriverError::BackgroundUnsupported(_)) => {
                clear(ctx, &[cursor]);
                // The pilot asks to borrow the screen, once the agent is not paused.
                return StepOutcome::NeedsForeground(copy::borrow(&win.app_name));
            }
            // A menu command gone or greyed out by the time it was pressed.
            Err(DriverError::NotFound(_)) if current.menu.is_some() => {
                clear(ctx, &[cursor]);
                return StepOutcome::Failed(copy::menu_gone(&current.label));
            }
            // An app that never started: plain words.
            Err(DriverError::NotFound(_)) if action == ActionKind::Open => {
                clear(ctx, &[cursor]);
                return StepOutcome::Failed(copy::didnt_open(&current.label));
            }
            Err(DriverError::Timeout | DriverError::Io(_))
                if matches!(
                    action,
                    ActionKind::Type
                        | ActionKind::Shortcut
                        | ActionKind::Click
                        | ActionKind::Select
                ) =>
            {
                clear(ctx, &[cursor]);
                // The app could have received this action before the connection
                // dropped. Do not let a planner issue it or the next step again.
                let text = if action == ActionKind::Type {
                    UNVERIFIED_TEXT
                } else {
                    "I lost confirmation from the app. Check the result before trying again."
                };
                show_problem(ctx, text);
                return StepOutcome::Blocked(text.into());
            }
            Err(e) => {
                clear(ctx, &[cursor]);
                return StepOutcome::Failed(e.to_string());
            }
        }
    }
}

/// Whether a step that would ask (or put up the Stuck card) hands its words to the task loop
/// instead: the agent allows it, the turn is over, the step is the user's own words (no skill
/// replay), and its words may go to a model (never a secret, never words that are only
/// dictation).
fn hands_off(ctx: &AgentCtx, intent: &Intent, skill: Option<&SkillStep>) -> bool {
    hands_off_words(ctx, intent, skill) && intent.for_models() == intent.text
}

/// [`hands_off`], for words that may be only dictation: the caller knows they are a request.
pub(crate) fn hands_off_words(ctx: &AgentCtx, intent: &Intent, skill: Option<&SkillStep>) -> bool {
    ctx.hand_off
        && ctx.llm.is_some()
        && intent.phase == Phase::EndOfTurn
        && skill.is_none()
        && !intent.secret()
        && !plan::names_secret(&intent.text)
}

/// What one of the task loop's actions did.
pub(crate) struct DriveActed {
    pub page_after: Option<WindowSnapshot>,
    pub stepped: Stepped,
    /// The same action met the same screen once too often (`LoopDetector`): nothing landed.
    pub looped: bool,
    /// What the action was aimed at is not in the window any more: nothing landed.
    pub lost: bool,
    /// The driver says the click it sent probably did nothing (the control doesn't take a press,
    /// as Dia's page buttons often don't), and the window showed no change.
    pub noop: bool,
}

/// One action the task loop chose, through the step's own pipeline from the blackout check
/// on: the commit rules (the risk floor and the countdown), the ghost cursor, background
/// delivery, the check after it and the undo log. The model chose it, so it is taken at full
/// confidence; it is never retried, composed or followed by the Stuck card: the loop looks
/// again and decides. `risk` makes it risky in that category whatever its label says (a Return
/// that may send).
pub(crate) async fn drive_action(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    action: ActionKind,
    aim: Aim,
    risk: Option<RiskCategory>,
) -> DriveActed {
    drive_action_inner(ctx, win, intent, action, aim, risk, Landed::default()).await
}

pub(crate) async fn drive_planned_action(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    action: ActionKind,
    aim: Aim,
    risk: Option<RiskCategory>,
    ticket: &crate::drive::observation::Ticket,
) -> DriveActed {
    drive_action_inner(
        ctx,
        win,
        intent,
        action,
        aim,
        risk,
        Landed {
            ticket: Some(ticket.clone()),
            ..Landed::default()
        },
    )
    .await
}

async fn drive_action_inner(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    action: ActionKind,
    aim: Aim,
    risk: Option<RiskCategory>,
    mut landed: Landed,
) -> DriveActed {
    ctx.undo.lock().await.begin_step();
    let forced = Forced {
        action,
        aim,
        conf: 1.0,
        drive: true,
        risk,
    };
    let mut row = None;
    let out = attempt(ctx, win, intent, None, Some(&forced), &mut row, &mut landed).await;
    let looped = matches!(landed.halt, Some(Halt::Looped));
    let lost = matches!(landed.halt, Some(Halt::Lost));
    let cant_tell = match &out {
        StepOutcome::Done { label, .. }
            if landed.passed != Some(true)
                && (landed.class == Some(ActionClass::Risky) || landed.confirmed) =>
        {
            Some(copy::cant_tell(label))
        }
        _ => None,
    };
    let verified = matches!(out, StepOutcome::Done { .. }) && landed.passed == Some(true);
    let noop = matches!(
        out,
        StepOutcome::Done {
            action: ActionKind::Click,
            changed: false,
            ..
        }
    ) && landed.effect == Some(Effect::Unconfirmed);
    DriveActed {
        page_after: landed.page_after,
        stepped: Stepped {
            out,
            role: landed.role,
            opened: landed.opened,
            sel: landed.sel,
            verified,
            fingerprint: landed.fingerprint,
            replayed: false,
            class: landed.class,
            confirmed: landed.confirmed,
            cant_tell,
            secret: landed.secret,
            hand_off: false,
            tried: None,
        },
        looped,
        lost,
        noop,
    }
}

// ---------------------------------------------------------------- what the step can pick from

/// The candidates: elements of one window snapshot, or app names for "open X".
enum Seen {
    Window {
        snap: WindowSnapshot,
        list: CandidateList,
        /// The app's menu-bar commands, and those in `list`.
        menus: Menus,
    },
    Apps(Vec<(u32, String)>),
    /// Text the OCR read in a window whose accessibility tree is thin: `ocr` holds the boxes as
    /// pseudo-elements (with the tree's own elements too, for a sparse window), `snap` the
    /// window as the driver sees it.
    Ocr {
        snap: WindowSnapshot,
        ocr: WindowSnapshot,
        list: CandidateList,
        /// The app's menu-bar commands, as in [`Seen::Window`] (none when the text stands in
        /// for a window that shows nothing).
        menus: Menus,
    },
    /// A point only the Deep role could find, in global screen points. `under` is the OCR text
    /// under it, when there is any: what the point is, for the commit rules.
    Point {
        snap: WindowSnapshot,
        label: String,
        under: Option<String>,
        x: f64,
        y: f64,
    },
}

/// An app's menu-bar commands as a step sees them.
#[derive(Default, Clone)]
struct Menus {
    /// Every command read (the `menu_name` rule looks at all of them).
    all: Vec<MenuCommand>,
    /// The ones in the candidate list: number, command, and the frame of its menu's title in
    /// the menu bar (where the ghost cursor points), when known.
    listed: Vec<(u32, MenuCommand, Option<Rect>)>,
}

/// The thing an action is aimed at.
struct Target {
    n: u32,
    label: String,
    role: String,
    /// `None` for apps.
    frame: Option<Rect>,
    /// `None` for apps.
    element: Option<ElementRef>,
    /// The element's place in the tree. `None` for apps.
    path: Option<String>,
    /// Where to click when there is no element to click: OCR text, or a Deep-role point.
    point: Option<(f64, f64)>,
    /// A password field ([`verify::is_secure`]).
    secure: bool,
    /// A point only pixels located, with no text under it: nothing says what it is, so it is
    /// Risky and always counts down.
    unread: bool,
    /// A menu-bar command: its path, pressed with `press_menu`. Its label is the path as
    /// shown ("Playback › Play").
    menu: Option<Vec<String>>,
}

impl Target {
    fn element(n: u32, win: WindowRef, el: &Element) -> Self {
        Self {
            n,
            label: el.label.clone(),
            role: el.role.clone(),
            frame: Some(el.frame),
            element: Some(ElementRef::from_element(win, el)),
            path: Some(el.path.clone()),
            point: None,
            secure: verify::is_secure(el),
            unread: false,
            menu: None,
        }
    }

    /// Something only pixels located: clicked at its centre.
    fn pixels(n: u32, label: &str, role: &str, frame: Rect) -> Self {
        Self {
            n,
            label: label.to_string(),
            role: role.to_string(),
            frame: Some(frame),
            element: None,
            path: None,
            point: Some(frame.center()),
            secure: false,
            unread: false,
            menu: None,
        }
    }

    /// A point only pixels located (a Holo or Claude point): labelled by the OCR text under it
    /// when there is any, else by the user's words and `unread`.
    fn point(x: f64, y: f64, under: Option<&str>, said: &str) -> Self {
        let at = Rect {
            x,
            y,
            w: 0.0,
            h: 0.0,
        };
        Self {
            unread: under.is_none(),
            ..Self::pixels(1, under.unwrap_or(said), POINT_ROLE, at)
        }
    }

    /// How to find the element again. `None` for apps.
    fn selector(&self) -> Option<Selector> {
        self.path.as_ref().map(|path| Selector {
            role: self.role.clone(),
            label: self.label.clone(),
            path: path.clone(),
            twin: None,
            by_text: false,
        })
    }
}

impl Seen {
    /// The numbered candidates of a window (with the OCR's text, when it was read).
    fn list(&self) -> Option<&CandidateList> {
        match self {
            Seen::Window { list, .. } | Seen::Ocr { list, .. } => Some(list),
            Seen::Apps(_) | Seen::Point { .. } => None,
        }
    }

    fn snapshot(&self) -> Option<&WindowSnapshot> {
        match self {
            Seen::Window { snap, .. } | Seen::Ocr { snap, .. } | Seen::Point { snap, .. } => {
                Some(snap)
            }
            Seen::Apps(_) => None,
        }
    }

    /// The numbered lines, best first.
    fn lines(&self) -> Vec<String> {
        match self {
            Seen::Window { list, .. } | Seen::Ocr { list, .. } => {
                list.items.iter().map(|c| c.line.clone()).collect()
            }
            Seen::Apps(apps) => apps.iter().map(|(n, a)| app_line(*n, a)).collect(),
            Seen::Point { label, under, .. } => {
                vec![point_line(under.as_deref().unwrap_or(label))]
            }
        }
    }

    /// `{n: line}`: the `element` question's options.
    fn options(&self) -> BTreeMap<String, String> {
        match self {
            Seen::Window { list, .. } | Seen::Ocr { list, .. } => list.options(),
            Seen::Apps(apps) => apps
                .iter()
                .map(|(n, a)| (n.to_string(), app_line(*n, a)))
                .collect(),
            Seen::Point { label, under, .. } => BTreeMap::from([(
                "1".to_string(),
                point_line(under.as_deref().unwrap_or(label)),
            )]),
        }
    }

    /// Candidate numbers, best first.
    fn numbers(&self) -> Vec<u32> {
        match self {
            Seen::Window { list, .. } | Seen::Ocr { list, .. } => {
                list.items.iter().map(|c| c.n).collect()
            }
            Seen::Apps(apps) => apps.iter().map(|(n, _)| *n).collect(),
            Seen::Point { .. } => vec![1],
        }
    }

    /// The app's menu-bar commands, as read for this step.
    fn menus(&self) -> &[MenuCommand] {
        match self {
            Seen::Window { menus, .. } | Seen::Ocr { menus, .. } => &menus.all,
            _ => &[],
        }
    }

    /// Whether candidate `n` is a menu command.
    fn is_menu(&self, n: u32) -> bool {
        matches!(
            self,
            Seen::Window { menus, .. } | Seen::Ocr { menus, .. }
                if menus.listed.iter().any(|(m, ..)| *m == n)
        )
    }

    fn target(&self, n: u32) -> Option<Target> {
        match self {
            Seen::Window { menus, .. } | Seen::Ocr { menus, .. } if self.is_menu(n) => {
                let (_, cmd, frame) = menus.listed.iter().find(|(m, ..)| *m == n)?;
                Some(Target {
                    n,
                    label: menus::path_text(&cmd.path),
                    role: MENU_ROLE.into(),
                    frame: *frame,
                    element: None,
                    path: None,
                    point: None,
                    secure: false,
                    unread: false,
                    menu: Some(cmd.path.clone()),
                })
            }
            Seen::Window { snap, list, .. } => {
                let c = list.by_n(n)?;
                let el = snap.elements.iter().find(|e| e.idx == c.element_idx)?;
                Some(Target::element(n, snap.info.win, el))
            }
            // Text the OCR read is clicked at its centre; a tree element by its token.
            Seen::Ocr {
                snap, ocr, list, ..
            } => {
                let c = list.by_n(n)?;
                let el = ocr.elements.iter().find(|e| e.idx == c.element_idx)?;
                Some(if ocr::is_ocr(el) {
                    Target::pixels(n, &el.label, &el.role, el.frame)
                } else {
                    Target::element(n, snap.info.win, el)
                })
            }
            Seen::Point {
                label, under, x, y, ..
            } => (n == 1).then(|| Target::point(*x, *y, under.as_deref(), label)),
            Seen::Apps(apps) => apps.iter().find(|(m, _)| *m == n).map(|(_, a)| Target {
                n,
                label: a.clone(),
                role: APP_ROLE.into(),
                frame: None,
                element: None,
                path: None,
                point: None,
                secure: false,
                unread: false,
                menu: None,
            }),
        }
    }
}

fn app_line(n: u32, app: &str) -> String {
    format!("{n}. {APP_ROLE} \"{app}\"")
}

fn point_line(label: &str) -> String {
    format!("1. {POINT_ROLE} \"{label}\"")
}

/// The same element in a fresh snapshot, taken only when the stale element came from a
/// re-read, never a re-layout. Labels are not unique (a "Delete" on every row), so the
/// `(role, label)` matches of `before` (the snapshot `old` came from) and `after` are paired
/// in document order (`idx`): there must be as many of each, and every fresh centre must be
/// within [`REFIND_RADIUS`] of its old one. Then `old`'s partner is taken. Anything else (a
/// row inserted, removed or moved, a lone match that moved) is `None`: the step asks rather
/// than act on another row after the commit point.
fn refind(before: &WindowSnapshot, after: &WindowSnapshot, old: &Target) -> Option<Target> {
    let token = &old.element.as_ref()?.token;
    fn matches<'s>(snap: &'s WindowSnapshot, old: &Target) -> Vec<&'s Element> {
        let mut m: Vec<&Element> = snap
            .elements
            .iter()
            .filter(|e| e.role == old.role && e.label == old.label)
            .collect();
        m.sort_by_key(|e| e.idx);
        m
    }
    let (was, now) = (matches(before, old), matches(after, old));
    let reread = was.len() == now.len()
        && was.iter().zip(&now).all(|(a, b)| {
            let ((ax, ay), (bx, by)) = (a.frame.center(), b.frame.center());
            (ax - bx).hypot(ay - by) <= REFIND_RADIUS
        });
    if !reread {
        return None;
    }
    let i = was.iter().position(|e| &e.token == token)?;
    Some(Target::element(old.n, after.info.win, now[i]))
}

/// The words after "open", "launch" or "switch to"; with only an `Open` hint, all of them.
/// `None` when neither applies.
/// Filler at either end, and the "up" of "pull up X", are not part of it
/// ([`crate::text::unfilled`]).
fn app_words(intent: &Intent) -> Option<String> {
    let text = crate::text::unfilled(&intent.text).to_lowercase();
    let mut it = text.split_whitespace();
    let first = it
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_alphanumeric());
    let rest = |n: usize| {
        text.split_whitespace()
            .skip(n)
            .collect::<Vec<_>>()
            .join(" ")
    };
    match first {
        "open" | "launch" => Some(rest(1)),
        "switch" if it.next() == Some("to") => Some(rest(2)),
        _ => (intent.hint == Some(ActionKind::Open)).then_some(text),
    }
}

/// What the user called the app: the words after "open", with stopwords ("the", "my", …)
/// gone already (`words`) and a trailing "app", "application" or "window" dropped ("Spotify.app"
/// is "spotify app", so it is dropped too).
fn bare_app_words(said: &str) -> String {
    let mut bare = words(said);
    if bare
        .last()
        .is_some_and(|w| matches!(w.as_str(), "app" | "application" | "window"))
    {
        bare.pop();
    }
    bare.join(" ")
}

/// The names `app` answers to, lowercased: its name, its short name (without a vendor word:
/// "Google Chrome" is also "chrome") and its aliases ([`APP_ALIASES`]).
fn app_names(app: &str) -> Vec<String> {
    let name = words(app);
    let full = name.join(" ");
    let mut names = vec![full.clone()];
    if let [vendor, rest @ ..] = name.as_slice()
        && !rest.is_empty()
        && APP_VENDORS.contains(&vendor.as_str())
    {
        names.push(rest.join(" "));
    }
    names.extend(
        APP_ALIASES
            .iter()
            .filter(|(_, of)| *of == full)
            .map(|(alias, _)| alias.to_string()),
    );
    names.retain(|n| !n.is_empty());
    names
}

/// Whether `said` as a whole names one of `apps`. What is left of it ([`bare_app_words`]) must
/// be one of an app's names ([`app_names`], any case), or fuzzily alike to one of them
/// ([`fuzzy_names`]). An app's name inside a longer phrase is not that app ("open the
/// attachment preview" stays in the window), and neither is a word inside a longer app name
/// ("open the code" is not Visual Studio Code).
pub(crate) fn names_an_app(apps: &[String], said: &str) -> bool {
    let bare = bare_app_words(said);
    if bare.is_empty() {
        return false;
    }
    apps.iter().any(|app| {
        app_names(app)
            .iter()
            .any(|n| bare == *n || fuzzy_names(&bare, n))
    })
}

/// One-word app names that are no everyday English word: named anywhere in a request, they
/// are the app. Every other one-word name ("cursor", "slack", "arc", "notes") is a word people
/// say about other things, and counts only when marked as an app's ([`APP_MARKERS`], or
/// "cursor's"). Names of more than one word need no mark (pinned, lowercase).
const DISTINCTIVE_APPS: [&str; 24] = [
    "spotify",
    "textedit",
    "xcode",
    "figma",
    "whatsapp",
    "telegram",
    "safari",
    "chrome",
    "finder",
    "calculator",
    "firefox",
    "vscode",
    "photoshop",
    "powerpoint",
    "facetime",
    "quicktime",
    "garageband",
    "imovie",
    "iterm",
    "iterm2",
    "ghostty",
    "intellij",
    "pycharm",
    "webstorm",
];
/// Words that mark the next word as an app's name: the places ("in notes", "on spotify", "go to
/// slack") and the verbs that take an app ("quit cursor") (pinned). One "the", "my" or "that"
/// may stand between.
const APP_MARKERS: [&str; 9] = [
    "in", "on", "into", "to", "open", "launch", "quit", "hide", "close",
];

/// The one app of `apps` the request names as whole words anywhere: its name, short name or
/// alias ([`app_names`]), the possessive too ("spotify's kinda loud", "flip shuffle on spotify
/// will ya"). Never inside another word, never fuzzy. A one-word name that is not distinctive
/// ([`DISTINCTIVE_APPS`]) counts only when marked as an app's (also as what the words open
/// with: "slack is being noisy"): "move the cursor" is not the Cursor app. Two apps named:
/// `None`.
pub(crate) fn app_named_in(apps: &[String], said: &str) -> Option<String> {
    // Each word said, and whether it was possessive ("spotify's", "notes'").
    let said: Vec<(String, bool)> = crate::text::words(&said.replace('’', "'"))
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(
            |w| match w.strip_suffix("'s").or_else(|| w.strip_suffix('\'')) {
                Some(bare) => (bare.to_string(), true),
                None => (w.to_string(), false),
            },
        )
        .collect();
    let word = |i: usize| said.get(i).map_or("", |(w, _)| w.as_str());
    let marker = |i: usize| APP_MARKERS.contains(&word(i));
    let marked = |at: usize, end: usize| {
        // "i need to zoom in" is the verb, not the Zoom app.
        if word(at) == "zoom" && matches!(word(end), "in" | "out") {
            return said[end - 1].1;
        }
        // "slack is being noisy" is "slack's being noisy": the app the words are about.
        said[end - 1].1
            || (at == 0 && word(end) == "is")
            // "Look at Mail at the top message" names an app directly. Don't turn
            // "at" into a general app marker ("look at the cursor", "look at T3 and U3").
            || (at == 2 && word(0) == "look" && word(1) == "at" && word(end) == "at")
            || at.checked_sub(1).is_some_and(|i| {
                marker(i)
                    || (matches!(word(i), "the" | "my" | "that")
                        && i.checked_sub(1).is_some_and(marker))
            })
    };
    let names_it = |app: &String| {
        app_names(app).iter().any(|name| {
            let n: Vec<&str> = name.split(' ').collect();
            let anywhere = n.len() > 1 || DISTINCTIVE_APPS.contains(&name.as_str());
            (0..said.len()).any(|at| {
                let end = at + n.len();
                end <= said.len()
                    && said[at..end].iter().zip(&n).all(|((w, _), n)| w == n)
                    && (anywhere || marked(at, end))
            })
        })
    };
    let mut named = apps.iter().filter(|a| names_it(a));
    let first = named.next()?;
    named.all(|a| a == first).then(|| first.clone())
}

/// Whether `said` names `app` as whole words anywhere: its name, short name or alias, the
/// possessive too. No everyday-word rule: for checking that the user asked for an app.
pub(crate) fn mentions_app(app: &str, said: &str) -> bool {
    let said: Vec<String> = crate::text::words(&said.replace('’', "'"))
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(|w| {
            w.strip_suffix("'s")
                .or_else(|| w.strip_suffix('\''))
                .unwrap_or(w)
                .to_string()
        })
        .collect();
    app_names(app).iter().any(|name| {
        let n: Vec<&str> = name.split(' ').collect();
        said.windows(n.len())
            .any(|w| w.iter().zip(&n).all(|(a, b)| a == b))
    })
}

/// How well `bare` names `app`: `(exact, score)`. Exact is one of its names; a name that starts
/// with the words, or holds them word for word, scores [`APP_PREFIX_SCORE`]; anything else is
/// how alike they are ([`similarity`]).
fn app_score(bare: &str, app: &str) -> (bool, f64) {
    let said: Vec<&str> = bare.split(' ').collect();
    let mut best = (false, 0.0f64);
    for name in app_names(app) {
        if name == bare {
            return (true, 1.0);
        }
        let parts: Vec<&str> = name.split(' ').collect();
        let score = if name.starts_with(bare) || parts.windows(said.len()).any(|w| w == said) {
            APP_PREFIX_SCORE
        } else {
            similarity(bare, &name)
        };
        best.1 = best.1.max(score);
    }
    best
}

/// The one app `said` clearly names, decided by rule with no model (ruling 1): the only exact
/// name, or else the best score when it is at least [`APP_SIMILARITY`] and [`APP_LEAD`] ahead
/// of the next. Two exact names, or close scores, are a tie: `None`, and the picker decides.
pub(crate) fn app_by_rule(apps: &[String], said: &str) -> Option<String> {
    let bare = bare_app_words(said);
    if bare.is_empty() {
        return None;
    }
    let scored: Vec<(&String, (bool, f64))> =
        apps.iter().map(|a| (a, app_score(&bare, a))).collect();
    let mut exact = scored.iter().filter(|(_, (e, _))| *e);
    if let Some((app, _)) = exact.next() {
        return exact.next().is_none().then(|| (*app).clone());
    }
    let mut best: Option<(&String, f64)> = None;
    let mut second = 0.0f64;
    for (app, (_, score)) in &scored {
        match best {
            Some((_, b)) if *score <= b => second = second.max(*score),
            _ => {
                second = best.map_or(second, |(_, b)| second.max(b));
                best = Some((app, *score));
            }
        }
    }
    let (app, score) = best?;
    (score >= APP_SIMILARITY && score - second >= APP_LEAD).then(|| app.clone())
}

/// The apps for the picker (or the ask), best named first and numbered from 1, at most `max`.
/// Equal scores keep the installed order.
fn rank_apps(apps: &[String], said: &str, max: usize) -> Vec<(u32, String)> {
    let bare = bare_app_words(said);
    let mut scored: Vec<(usize, f64)> = apps
        .iter()
        .enumerate()
        .map(|(i, a)| (i, app_score(&bare, a).1))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    scored
        .into_iter()
        .take(max)
        .enumerate()
        .map(|(i, (idx, _))| (i as u32 + 1, apps[idx].clone()))
        .collect()
}

/// A near miss ("safri" → Safari): at least [`APP_SIMILARITY`] alike, but never when one is a
/// prefix of the other (a singular noun is not the app with its plural name: "message" is not
/// Messages, "photo" is not Photo Booth), and never for fewer than [`APP_FUZZY_MIN_CHARS`].
fn fuzzy_names(said: &str, name: &str) -> bool {
    said.chars().count() >= APP_FUZZY_MIN_CHARS
        && !said.starts_with(name)
        && !name.starts_with(said)
        && similarity(said, name) >= APP_SIMILARITY
}

/// 1 − (edit distance ÷ the longer length), over chars. The distance counts a swap of two
/// neighbours as one edit ("spotfiy" is one edit from "spotify"). Empty text is like nothing.
fn similarity(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let longest = a.len().max(b.len());
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    // Optimal string alignment: rows i-2, i-1 and i of the distance table.
    let mut before: Vec<usize> = Vec::new();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 0..a.len() {
        let mut cur = vec![i + 1; b.len() + 1];
        for j in 0..b.len() {
            let sub = prev[j] + usize::from(a[i] != b[j]);
            let mut d = sub.min(prev[j + 1] + 1).min(cur[j] + 1);
            if i > 0 && j > 0 && a[i] == b[j - 1] && a[i - 1] == b[j] {
                d = d.min(before[j - 1] + 1);
            }
            cur[j + 1] = d;
        }
        before = std::mem::replace(&mut prev, cur);
    }
    1.0 - prev[b.len()] as f64 / longest as f64
}

/// The app list for "open X": only when the words ask to open, launch or switch to something
/// (or the hint is `Open`) and what follows names an app. "open a new tab" and "switch to the
/// inbox" stay in the window. A failed app lookup also stays in the window.
async fn app_list(ctx: &AgentCtx, intent: &Intent) -> Option<Vec<String>> {
    let said = app_words(intent)?;
    let apps = ctx.driver.list_apps().await.ok()?;
    names_an_app(&apps, &said).then_some(apps)
}

/// The pick for the app `apps` (ranked, best first) clearly names, by rule: traced as
/// `decide.rule` with the app's name, never the words said.
fn app_rule(
    ctx: &AgentCtx,
    intent: &Intent,
    apps: &[(u32, String)],
) -> Option<wingsuit_decide::Pick> {
    let said = app_words(intent)?;
    let names: Vec<String> = apps.iter().map(|(_, a)| a.clone()).collect();
    let app = app_by_rule(&names, &said)?;
    let (n, _) = apps.iter().find(|(_, a)| *a == app)?;
    ctx.tracer.mark(
        names::DECIDE_RULE,
        Some(intent.utterance),
        Some(&ctx.name),
        json!({"rule": APP_RULE, "app": app}),
    );
    Some(wingsuit_decide::Pick {
        element_n: Some(*n),
        element_conf: 1.0,
        action: wingsuit_decide::ActionKind::Open,
        action_conf: 1.0,
    })
}

/// Whether `app` has an on-screen window. A running app with only off-screen windows (the
/// user closed its last one) counts as not running, so "open X" asks it for a window.
async fn app_running(ctx: &AgentCtx, app: &str) -> bool {
    ctx.driver.visible_windows().await.is_ok_and(|ws| {
        ws.iter()
            .any(|w| w.on_screen && w.app_name.eq_ignore_ascii_case(app))
    })
}

/// Do not leave later commands queued behind an abandoned RPC. The driver detaches
/// this agent's session before waiting for the remote cleanup acknowledgement.
async fn scroll_call<T>(
    ctx: &AgentCtx,
    limit: Duration,
    call: impl std::future::Future<Output = Result<T, DriverError>>,
) -> Result<T, DriverError> {
    let result = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => Err(DriverError::Timeout),
        result = tokio::time::timeout(limit, call) => result.unwrap_or(Err(DriverError::Timeout)),
    };
    if matches!(result, Err(DriverError::Timeout)) {
        let _ = tokio::time::timeout(
            Duration::from_millis(25),
            ctx.driver.end_session(&ctx.session),
        )
        .await;
    }
    result
}

fn uncertain_scroll(ctx: &AgentCtx, cursor: u64, intent: &Intent) -> StepOutcome {
    clear(ctx, &[cursor]);
    let note = "I couldn't confirm the scroll, so I stopped.";
    if !ctx.cancel.is_cancelled() {
        show_problem(ctx, note);
    } else if intent.phase != Phase::MidSentence {
        return StepOutcome::Cancelled;
    }
    // Even a cancelled speech partial must tell the final that input may have landed.
    StepOutcome::Blocked(note.into())
}

fn scroll_direction(intent: &Intent) -> &'static str {
    if scroll_lines(&intent.text) > 0 {
        "up"
    } else {
        "down"
    }
}

/// A local Accessibility read on a single, unambiguous native view. Optional
/// before dispatch. It does not hold a driver session or trigger a screenshot.
async fn scroll_position(
    ctx: &AgentCtx,
    win: &WindowInfo,
    target: &Target,
) -> Option<ScrollPosition> {
    let element = target.element.as_ref()?;
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => None,
        result = tokio::time::timeout(Duration::from_millis(150),
            ctx.driver.scroll_position(win, element)) => result.ok().flatten(),
    }
}

/// A wheel receipt may precede the first visible frame. Re-sample the view
/// once when it is unchanged, never re-issue the scroll. Losing the bound
/// view or moving in the wrong direction makes the result uncertain.
async fn viewport_moved(
    ctx: &AgentCtx,
    win: &WindowInfo,
    target: &Target,
    before: ScrollPosition,
    dy: i32,
) -> Option<bool> {
    let mut after = scroll_position(ctx, win, target).await?;
    if before == after {
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return None,
            () = sleep(Duration::from_millis(50)) => {}
        }
        after = scroll_position(ctx, win, target).await?;
    }
    if before.moved(&after, dy) {
        Some(true)
    } else if before == after {
        Some(false)
    } else {
        None
    }
}

/// The scroll for these words: the first whole word "up" or "down" decides ("scroll down to
/// the sign up button" scrolls down); with neither, it scrolls down.
fn scroll_lines(text: &str) -> i32 {
    let lines = if text
        .split_whitespace()
        .zip(text.split_whitespace().skip(1))
        .any(|(a, b)| {
            (a.eq_ignore_ascii_case("one") || a == "1")
                && b.trim_end_matches(['.', ',', '!', '?'])
                    .eq_ignore_ascii_case("line")
        }) {
        1
    } else {
        SCROLL_LINES
    };
    if let Some(request) = scroll::parse(text) {
        return if request.up { lines } else { -lines };
    }
    let first = text
        .split(|c: char| !c.is_alphanumeric())
        .find(|w| w.eq_ignore_ascii_case("up") || w.eq_ignore_ascii_case("down"));
    match first {
        Some(w) if w.eq_ignore_ascii_case("up") => lines,
        _ => -lines,
    }
}

/// The candidates. With `apps`, "open X" words get the app list instead of the window.
async fn observe(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    apps: bool,
) -> Result<Seen, DriverError> {
    if apps && let Some(apps) = app_list(ctx, intent).await {
        let span = ctx.tracer.start(names::CANDIDATES);
        let said = app_words(intent).unwrap_or_default();
        let ranked = rank_apps(&apps, &said, APP_OPTIONS);
        span.utterance(intent.utterance)
            .agent(&ctx.name)
            .attr("count", json!(ranked.len()))
            .attr("apps", json!(true))
            .end();
        return Ok(Seen::Apps(ranked));
    }
    let snap = snapshot(ctx, win.win, intent).await?;
    // A fresh step also sees the app's menu bar; a replay or a forced pick only the window.
    if !apps || intent.bare_dictation() {
        let list = build_list(ctx, &snap, intent);
        return Ok(Seen::Window {
            snap,
            list,
            menus: Menus::default(),
        });
    }
    let all = read_menus(ctx, win.win, intent).await;
    let (list, menus) = list_with_menus(ctx, &snap, intent, all).await;
    Ok(Seen::Window { snap, list, menus })
}

/// The window's candidates with the menu commands the words touch among them.
async fn list_with_menus(
    ctx: &AgentCtx,
    snap: &WindowSnapshot,
    intent: &Intent,
    all: Vec<MenuCommand>,
) -> (CandidateList, Menus) {
    let span = ctx.tracer.start(names::CANDIDATES);
    let (list, listed) = candidates::build_with_menus(
        snap,
        intent.for_models(),
        intent.hint,
        ctx.cfg.max_pick,
        &ctx.typed_secrets(),
        &all,
        MAX_MENU_CANDIDATES,
    );
    span.utterance(intent.utterance)
        .agent(&ctx.name)
        .attr("count", json!(list.items.len()))
        .attr("menus", json!(listed.len()))
        .end();
    let mut menus = Menus {
        all,
        listed: Vec::new(),
    };
    for (n, cmd) in listed {
        let frame = title_frame(ctx, snap.info.win, &cmd).await;
        menus.listed.push((n, cmd, frame));
    }
    (list, menus)
}

/// The app's menu-bar commands, or none when they cannot be read (the step goes on with the
/// window alone). Traced as `driver.menus` with the count or the error.
async fn read_menus(ctx: &AgentCtx, win: WindowRef, intent: &Intent) -> Vec<MenuCommand> {
    let span = ctx
        .tracer
        .start(MENUS_READ)
        .utterance(intent.utterance)
        .agent(&ctx.name);
    match ctx.driver.menu_commands(win).await {
        Ok(all) => {
            span.attr("count", json!(all.len())).end();
            all
        }
        Err(e) => {
            span.attr("error", json!(e.to_string())).end();
            Vec::new()
        }
    }
}

/// Where the menu bar shows `cmd`'s menu, for the ghost cursor.
async fn title_frame(ctx: &AgentCtx, win: WindowRef, cmd: &MenuCommand) -> Option<Rect> {
    let top = cmd.path.first()?;
    ctx.driver.menu_title_frame(win, top).await
}

/// The message for words that name a greyed-out menu command and touch nothing enabled, in
/// the window or its menus. The app's own name is no match: "About Spotify" is not what "flip
/// shuffle on spotify" asks for.
fn greyed_out(win: &WindowInfo, intent: &Intent, seen: &Seen) -> Option<String> {
    let shown = match seen {
        Seen::Window { snap, .. } => snap,
        Seen::Ocr { ocr, .. } => ocr,
        _ => return None,
    };
    let said = intent.for_models();
    let title = menus::greyed_out(seen.menus(), said)?.path.last()?;
    let app: Vec<String> = app_names(&win.app_name)
        .iter()
        .flat_map(|n| n.split(' ').map(str::to_string))
        .collect();
    let rest = wingsuit_eyes::text::words(said)
        .into_iter()
        .filter(|w| !app.iter().any(|a| w.strip_suffix("'s").unwrap_or(w) == a))
        .collect::<Vec<_>>()
        .join(" ");
    let enabled =
        !menus::rank(seen.menus(), &rest, 1).is_empty() || candidates::any_match(shown, &rest);
    (!enabled).then(|| copy::greyed_out(title, &win.app_name))
}

/// The pick for the one enabled menu command the step's words name by its title (the
/// `menu_name` rule), traced as `decide.rule` with its path. The command joins the candidates
/// if it is not among them yet.
fn menu_rule(ctx: &AgentCtx, intent: &Intent, seen: &mut Seen) -> Option<wingsuit_decide::Pick> {
    let Seen::Window { list, menus, .. } = seen else {
        return None;
    };
    let cmd = menu_by_rule(&menus.all, &intent.text)?.clone();
    let n = match menus.listed.iter().find(|(_, c, _)| *c == cmd) {
        Some((n, ..)) => *n,
        None => {
            let n = list.items.iter().map(|c| c.n).max().unwrap_or(0) + 1;
            list.items.push(Candidate {
                n,
                element_idx: menus::MENU_IDX_BASE + menus.listed.len() as u32,
                score: 0.0,
                line: menus::line(n, &cmd),
            });
            menus.listed.push((n, cmd.clone(), None));
            n
        }
    };
    ctx.tracer.mark(
        names::DECIDE_RULE,
        Some(intent.utterance),
        Some(&ctx.name),
        json!({"rule": MENU_RULE, "path": cmd.path}),
    );
    Some(wingsuit_decide::Pick {
        element_n: Some(n),
        element_conf: 1.0,
        action: wingsuit_decide::ActionKind::Click,
        action_conf: 1.0,
    })
}

async fn snapshot(
    ctx: &AgentCtx,
    win: WindowRef,
    intent: &Intent,
) -> Result<WindowSnapshot, DriverError> {
    read_snapshot(ctx, win, intent, false).await
}

async fn read_snapshot(
    ctx: &AgentCtx,
    win: WindowRef,
    intent: &Intent,
    page: bool,
) -> Result<WindowSnapshot, DriverError> {
    let span = ctx
        .tracer
        .start(names::DRIVER_SNAPSHOT)
        .utterance(intent.utterance)
        .agent(&ctx.name);
    let out = if page {
        ctx.driver.page_snapshot(&ctx.session, win).await
    } else {
        ctx.driver.snapshot(&ctx.session, win).await
    };
    match &out {
        Ok(s) => span.attr("elements", json!(s.elements.len())).end(),
        Err(e) => span.attr("error", json!(e.to_string())).end(),
    }
    out
}

/// A replayed step's class: never lower than what it was recorded as. A step recorded Risky, or
/// one that showed a confirm, replays Risky and counts down; one recorded as a state change
/// never fires as Safe. Older rows (no class) keep the class the rules give now.
fn replay_class(class: ActionClass, skill: &SkillStep) -> ActionClass {
    match skill.class {
        _ if skill.confirmed => ActionClass::Risky,
        Some(ActionClass::Risky) => ActionClass::Risky,
        Some(ActionClass::StateChange) if class == ActionClass::Safe => ActionClass::StateChange,
        _ => class,
    }
}

/// The element a skill step names, in the window as it is now: exactly one element with its
/// role, label and path, and the words the step needs (dictation for typing, keys for a
/// shortcut). `None` is a mismatch.
fn replay_target(seen: &Seen, intent: &Intent, skill: &SkillStep) -> Option<Target> {
    let Seen::Window { snap, list, .. } = seen else {
        return None;
    };
    let fits = match skill.action {
        ActionKind::Click | ActionKind::Select | ActionKind::Scroll => true,
        ActionKind::Type => !skill.text || intent.dictation.is_some(),
        ActionKind::Shortcut => intent.keys.is_some(),
        ActionKind::Open | ActionKind::Drag | ActionKind::Focus => false,
    };
    if !fits {
        return None;
    }
    let el = skill.selector().find_unique(snap)?;
    let n = list
        .items
        .iter()
        .find(|c| c.element_idx == el.idx)
        .map_or(0, |c| c.n);
    // A recorded selector cannot restore a field filtered out for this utterance.
    if intent.bare_dictation() && n == 0 {
        return None;
    }
    Some(Target::element(n, snap.info.win, el))
}

fn build_list(ctx: &AgentCtx, snap: &WindowSnapshot, intent: &Intent) -> CandidateList {
    let span = ctx.tracer.start(names::CANDIDATES);
    let list = if intent.bare_dictation() {
        dictation_fields(snap, ctx.cfg.max_pick)
    } else {
        candidates::build_hiding(
            snap,
            intent.for_models(),
            intent.hint,
            ctx.cfg.max_pick,
            &ctx.typed_secrets(),
        )
    };
    span.utterance(intent.utterance)
        .agent(&ctx.name)
        .attr("count", json!(list.items.len()))
        .end();
    list
}

fn browser_window(win: &WindowInfo) -> bool {
    use crate::web::Browser;
    Browser::from_bundle_id(&win.bundle_id).is_some()
        || Browser::ALL.iter().any(|b| {
            win.app_name.eq_ignore_ascii_case(b.app())
                || win.app_name.eq_ignore_ascii_case(b.name())
        })
}

fn names_navigation_field(text: &str) -> bool {
    let tokens = words(text);
    tokens
        .iter()
        .any(|word| matches!(word.as_str(), "search" | "omnibox"))
        || tokens.windows(2).any(|pair| {
            matches!(pair[0].as_str(), "address" | "url" | "location")
                && matches!(pair[1].as_str(), "bar" | "field" | "box")
        })
}

fn navigation_field(e: &Element) -> bool {
    e.role == "AXSearchField"
        || e.path.split('/').any(|part| {
            matches!(
                part,
                "AXToolbar" | "AXMenuBar" | "AXSearchField" | "AXPopover" | "AXComboBox"
            )
        })
        || words(&e.label)
            .iter()
            .any(|word| matches!(word.as_str(), "search" | "find" | "omnibox" | "url"))
        || e.label.eq_ignore_ascii_case("address bar")
}

/// A browser can expose dozens of form fields and its address bar on every
/// page. Only the current, unambiguous document editor can take unprompted text.
fn focused_web_editor<'a>(
    snap: &'a WindowSnapshot,
    win: &WindowInfo,
) -> Option<(&'a Element, &'a str)> {
    if !win.focused || !snap.info.focused || !snap.info.on_screen {
        return None;
    }
    let mut focused = snap.elements.iter().filter(|e| {
        e.focused
            && (commit::is_text_role(&e.role) || matches!(e.role.as_str(), "AXComboBox" | "AXCell"))
    });
    let field = focused.next()?;
    if focused.next().is_some()
        || !matches!(field.role.as_str(), "AXTextArea" | "AXTextField")
        || verify::is_secure(field)
        || !candidates::actionable(field)
        || !field.frame.intersects(&snap.info.frame)
        || navigation_field(field)
        || field.path.split('/').filter(|p| *p == "AXWebArea").count() != 1
        || field
            .path
            .split('/')
            .any(|p| matches!(p, "AXMenu" | "AXList" | "AXRow" | "AXTable"))
    {
        return None;
    }
    let url = crate::web::https_address(snap, win)?;
    let parsed = url::Url::parse(url).ok()?;
    let search = |s: &str| {
        words(s)
            .iter()
            .any(|w| matches!(w.as_str(), "search" | "results"))
    };
    if search(&snap.info.title)
        || search(parsed.path())
        || parsed
            .host_str()
            .is_some_and(|host| host.starts_with("search."))
        || parsed
            .query_pairs()
            .any(|(k, _)| matches!(k.as_ref(), "q" | "query" | "search"))
    {
        return None;
    }
    Some((field, url))
}

/// Bare dictation asks only where to type. Keep the original AX references local and
/// expose only the field roles and focus. Filter before truncation so a blank editor
/// below a large toolbar is still available even when it has no focus flag.
fn dictation_fields(snap: &WindowSnapshot, max: usize) -> CandidateList {
    let browser = browser_window(&snap.info);
    let editor = browser
        .then(|| focused_web_editor(snap, &snap.info))
        .flatten();
    let mut fields: Vec<_> = snap
        .elements
        .iter()
        .filter(|e| {
            if browser {
                return editor.is_some_and(|(field, _)| std::ptr::eq(field, *e));
            }
            candidates::actionable(e)
                && e.frame.intersects(&snap.info.frame)
                && !navigation_field(e)
                && (commit::is_text_role(&e.role)
                    || e.role == "AXComboBox"
                    || (e.focused && e.role == "AXCell"))
        })
        .collect();
    fields.sort_by_key(|e| !e.focused);
    let items = fields
        .into_iter()
        .take(max)
        .enumerate()
        .map(|(i, field)| {
            let n = i as u32 + 1;
            let focus = if field.focused { " · focused" } else { "" };
            Candidate {
                n,
                element_idx: field.idx,
                score: if field.focused { 1.0 } else { 0.0 },
                line: format!("{n}. {}{focus}", short_role(&field.role)),
            }
        })
        .collect();
    CandidateList {
        win: snap.info.win,
        items,
    }
}

// ---------------------------------------------------------------- decide

/// The app, the window and the focused element. Never the numbered list, which goes only into
/// the `element` question's options (`systemone.md` §8 item 5).
fn screen_text(win: &WindowInfo, snap: Option<&WindowSnapshot>) -> String {
    let info = snap.map_or(win, |s| &s.info);
    let mut s = format!("App: {} — window \"{}\"", info.app_name, info.title);
    if let Some(f) = snap.and_then(|s| s.elements.iter().find(|e| e.focused)) {
        let label: String = f.label.chars().take(MAX_STATE_LABEL).collect();
        s.push_str(&format!("\nFocused: {} \"{label}\"", short_role(&f.role)));
    }
    s
}

async fn decide(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    seen: &Seen,
    browser_dictation: bool,
) -> Result<(wingsuit_decide::Pick, u8), StepOutcome> {
    let mut options = seen.options();
    let screen = if browser_dictation {
        // A single verified editor needs no browser title, URL or AX label.
        String::new()
    } else if intent.bare_dictation() {
        // The picker still needs to distinguish e.g. Password from Body. Keep field
        // labels out of the Plan client's candidate list, and values out of both.
        let secrets = ctx.typed_secrets();
        for n in seen.numbers() {
            if let Some(target) = seen.target(n)
                && let Some(line) = options.get_mut(&n.to_string())
            {
                let label = candidates::hide(&target.label, &secrets);
                let label: String = label.chars().take(MAX_STATE_LABEL).collect();
                line.push_str(&format!(" \"{label}\""));
            }
        }
        String::new()
    } else {
        candidates::hide(&screen_text(win, seen.snapshot()), &ctx.typed_secrets())
    };
    let input = DecideInput {
        transcript: intent.for_models(),
        utterance: intent.utterance,
        window_titles: &[],
        options: &options,
        screen_text: &screen,
    };
    // Past the decide timeout Kev is slow, not gone: it finishes every request it took, so
    // waiting beats a re-ask that queues behind it. The bar says so; the step gives up at
    // DECIDE_PATIENCE times the timeout.
    let soft = Duration::from_millis(u64::from(ctx.cfg.decide_timeout_ms));
    let decided = ctx.router.action(input);
    tokio::pin!(decided);
    let res = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(StepOutcome::Cancelled),
        r = &mut decided => Some(r),
        () = sleep(soft) => None,
    };
    let res = match res {
        Some(r) => r,
        None => {
            ctx.ui
                .send(CoreMsg::Bar(bar_thinking(&copy::picker_still_working(
                    &ctx.cfg.picker_name,
                ))));
            let rest = soft * (DECIDE_PATIENCE - 1);
            tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => return Err(StepOutcome::Cancelled),
                r = &mut decided => r,
                () = sleep(rest) => Err(DecideError::Timeout),
            }
        }
    };
    let waiting = |text: String| {
        show_problem(ctx, &text);
        StepOutcome::Waiting(text)
    };
    let name = &ctx.cfg.picker_name;
    match res {
        Ok((Ok(pick), risk)) => Ok((pick, risk)),
        Ok((Err(DecideError::Unavailable(_)), _)) | Err(DecideError::Unavailable(_)) => {
            Err(waiting(copy::missing(name, MODELS_UP)))
        }
        Ok((Err(_), _)) | Err(DecideError::Timeout) => Err(waiting(copy::picker_slow(name))),
        Err(DecideError::Cancelled) => Err(StepOutcome::Cancelled),
        Err(e) => Err(StepOutcome::Failed(format!("{}: {e}", ctx.cfg.picker_name))),
    }
}

fn screen_action(a: wingsuit_decide::ActionKind) -> ActionKind {
    use wingsuit_decide::ActionKind as A;
    match a {
        A::Click => ActionKind::Click,
        A::Type => ActionKind::Type,
        A::Scroll => ActionKind::Scroll,
        A::Open => ActionKind::Open,
        A::Select => ActionKind::Select,
        A::Drag => ActionKind::Drag,
        A::Shortcut => ActionKind::Shortcut,
    }
}

// ---------------------------------------------------------------- ask

enum Answer {
    Chose(u32),
    Ended(StepOutcome),
}

fn no_match(ctx: &AgentCtx, intent: &Intent) -> StepOutcome {
    if intent.phase == Phase::MidSentence {
        return StepOutcome::Deferred;
    }
    show_waiting(ctx, copy::NO_MATCH);
    StepOutcome::Question(copy::NO_MATCH.into())
}

/// Numbered badges over the top candidates and "Which one? 1–4" on the bar, then waits for an
/// answer. Mid-sentence it never asks (the user is still talking): it defers instead. With no
/// shell to show the question or take its answer (headless, a shell that left before it
/// opened, or one that leaves while it is open) it never waits: the step ends as "no answer",
/// blocked on the user.
async fn ask(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    seen: &Seen,
    numbers: &[u32],
) -> Answer {
    if intent.phase == Phase::MidSentence {
        return Answer::Ended(StepOutcome::Deferred);
    }
    if numbers.is_empty() {
        return Answer::Ended(no_match(ctx, intent));
    }
    if nobody_there(ctx) {
        return Answer::Ended(nobody_to_ask(ctx));
    }
    let mut shell = ctx.shell.clone();
    let mut inbox = ctx.inbox.lock().await;
    // Anything sent before the question was shown does not answer it.
    while inbox.try_recv().is_ok() {}

    let k = numbers.len().min(MAX_BADGES);
    let displayed = &numbers[..k];
    let badges: Vec<Badge> = displayed
        .iter()
        .enumerate()
        .map(|(i, n)| Badge {
            n: i as u32 + 1,
            rect: seen.target(*n).and_then(|t| t.frame).unwrap_or_default(),
        })
        .collect();
    // Choices with no place on screen (apps): the card lists them by name, and the shell puts
    // it by the bar (an empty anchor), not at a window corner with numbers nowhere.
    let placed = badges.iter().any(|b| b.rect.area() > 0.0);
    let options: Vec<String> = if placed {
        Vec::new()
    } else {
        displayed
            .iter()
            .filter_map(|n| seen.target(*n).map(|t| t.label))
            .collect()
    };
    let anchor = if placed {
        badges
            .iter()
            .map(|b| b.rect)
            .filter(|r| r.area() > 0.0)
            .reduce(union)
            .unwrap_or(win.frame)
    } else {
        Rect::default()
    };
    let question = copy::target_question(k, intent.bare_dictation());
    let id = ctx.ids.next();
    ctx.ui.send(CoreMsg::OverlayDraw {
        id,
        mark: Mark::Badges {
            agent: ctx.name.clone(),
            badges,
            question: question.clone(),
            hint: copy::badges_hint(k),
            anchor,
            options,
        },
        ttl_ms: None,
    });
    show_waiting(ctx, &copy::waiting_bar(&question, k));
    // Open from now on: a number the user says or types comes here, never as a new request.
    let _open = ctx.asks.open(&ctx.name);

    enum Reply {
        Chose(u32),
        Skipped,
        Detached,
        Stopped,
    }
    let answer = loop {
        // A detach first: when it also stops an agent's task, the outcome still says the user
        // was needed. Either way nothing is acted on.
        tokio::select! {
            biased;
            () = detached(&mut shell) => break Reply::Detached,
            () = ctx.cancel.cancelled() => break Reply::Stopped,
            msg = inbox.recv() => match msg {
                // Badge numbers are local to the displayed choices. A hidden candidate's
                // original rank is never itself permission to click it.
                Some(AgentInput::Answer(n)) if (1..=k as u32).contains(&n) => {
                    break Reply::Chose(displayed[n as usize - 1]);
                }
                Some(AgentInput::Skip) | None => break Reply::Skipped,
                // A number that is not on the list, or input meant for something else.
                Some(_) => {}
            },
        }
    };
    clear(ctx, &[id]);
    match answer {
        Reply::Chose(n) => Answer::Chose(n),
        Reply::Skipped => {
            ctx.ui.send(CoreMsg::Bar(bar_idle()));
            Answer::Ended(StepOutcome::Asked { answered: false })
        }
        Reply::Detached => Answer::Ended(nobody_to_ask(ctx)),
        Reply::Stopped => Answer::Ended(cancelled(ctx, &[])),
    }
}

/// A question nobody can answer (no shell): the user is needed, and the outcome says so.
fn nobody_to_ask(ctx: &AgentCtx) -> StepOutcome {
    let text = copy::HEADLESS_ASK.to_string();
    show_problem(ctx, &text);
    StepOutcome::Blocked(text)
}

/// Nobody can answer a question or a card: headless, or the shell has already left.
fn nobody_there(ctx: &AgentCtx) -> bool {
    ctx.cfg.headless || ctx.shell.as_ref().is_some_and(|rx| !*rx.borrow())
}

/// Returns when the shell is gone: at once if it is already, else when it leaves. Never
/// without a shell to watch.
pub(crate) async fn detached(shell: &mut Option<tokio::sync::watch::Receiver<bool>>) {
    if let Some(rx) = shell {
        if !*rx.borrow_and_update() {
            return;
        }
        while rx.changed().await.is_ok() {
            if !*rx.borrow_and_update() {
                return;
            }
        }
    }
    std::future::pending().await
}

fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect {
        x,
        y,
        w: (a.x + a.w).max(b.x + b.w) - x,
        h: (a.y + a.h).max(b.y + b.h) - y,
    }
}

// ---------------------------------------------------------------- show and confirm

/// Where the bar is. The core has no screen geometry, so it uses the bottom center of the
/// window the agent works in: the bar sits bottom center, just above the Dock.
fn bar_point(win: &WindowInfo) -> (f64, f64) {
    (win.frame.x + win.frame.w / 2.0, win.frame.y + win.frame.h)
}

/// Draws the ghost cursor under a new mark id and returns the id.
fn show_cursor(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    target: &Target,
    action: ActionKind,
) -> u64 {
    let id = ctx.ids.next();
    draw_cursor(ctx, id, win, intent, target, action);
    id
}

/// Draws (or redraws in place) the ghost cursor under mark `id`, with a fresh TTL.
fn draw_cursor(
    ctx: &AgentCtx,
    id: u64,
    win: &WindowInfo,
    intent: &Intent,
    target: &Target,
    action: ActionKind,
) {
    // A scrollable AXTextArea can span thousands of lines beyond both edges
    // of its window. Only the cursor uses the clipped frame. The driver still
    // gets the original element token and geometry.
    let (x, y) = match target.frame {
        Some(f) if action == ActionKind::Scroll => {
            let w = win.frame;
            if w.intersects(&f) {
                (
                    (f.x.max(w.x) + (f.x + f.w).min(w.x + w.w)) / 2.0,
                    (f.y.max(w.y) + (f.y + f.h).min(w.y + w.h)) / 2.0,
                )
            } else {
                w.center()
            }
        }
        Some(f) => f.center(),
        None => bar_point(win),
    };
    // A shortcut shows the keys it presses ("⌘T"), not the element it was aimed at.
    let shown = match (action, intent.keys.as_deref()) {
        (ActionKind::Shortcut, Some(keys)) => copy::keys_label(keys),
        _ => target.label.clone(),
    };
    ctx.ui.send(CoreMsg::OverlayDraw {
        id,
        mark: Mark::GhostCursor {
            agent: ctx.name.clone(),
            x,
            y,
            label: format!("{} · {}", ctx.name, copy::step_text(action, &shown)),
            state: AgentState::Working,
        },
        ttl_ms: Some(ctx.cfg.mark_ttl_ms),
    });
    ctx.tracer.mark(
        names::OVERLAY_SHOWN,
        Some(intent.utterance),
        Some(&ctx.name),
        json!({"mark": "ghost_cursor", "action": action, "label": target.label, "n": target.n}),
    );
}

/// The plain verb for an action: "click", "type", …
fn action_verb(action: ActionKind) -> &'static str {
    match action {
        ActionKind::Click => "click",
        ActionKind::Type => "type",
        ActionKind::Scroll => "scroll",
        ActionKind::Open => "open",
        ActionKind::Select => "select",
        ActionKind::Drag => "drag",
        ActionKind::Shortcut => "press",
        ActionKind::Focus => "focus",
    }
}

/// The verb and object of the confirm line. The four named categories read from the user's
/// words ("send it" → "Sending it in 3 s"); `Other` names the action and its target
/// ("Clicking Sign out in 3 s").
fn confirm_words(
    cat: RiskCategory,
    action: ActionKind,
    label: &str,
    text: &str,
) -> (String, Option<String>) {
    if action == ActionKind::Shortcut
        && cat == RiskCategory::Other
        && label == FormatCommand::Left.chord().0
    {
        return ("rotate".into(), Some("left".into()));
    }
    if action == ActionKind::Type && cat == RiskCategory::Other && label == edit::BODY {
        return ("append".into(), Some(text.into()));
    }
    if action == ActionKind::Type && cat == RiskCategory::Delete && label == edit::BODY {
        return ("replace".into(), Some(text.to_string()));
    }
    let verb = match cat {
        RiskCategory::Send => "send",
        RiskCategory::Delete => "delete",
        RiskCategory::Pay => "pay",
        RiskCategory::Post => "post",
        RiskCategory::Other => {
            let label = label.trim();
            return (
                action_verb(action).to_string(),
                (!label.is_empty()).then(|| label.to_string()),
            );
        }
    };
    let object = copy::object_phrase(text);
    let mut words: Vec<&str> = object.split_whitespace().collect();
    if words.first().is_some_and(|w| w.eq_ignore_ascii_case(verb)) {
        words.remove(0);
    }
    let object = words.join(" ");
    (verb.to_string(), (!object.is_empty()).then_some(object))
}

/// How a soft confirm ended.
enum Confirmed {
    Proceed,
    Cancelled,
    Lost,
    /// The gate paused mid-countdown. The mark stays up (its id is kept) for the restart.
    Paused,
}

/// A new connection cannot complete a review shown by the previous one.
/// A receiver keeps the generation from the start of this turn, even if a
/// disconnect and reconnect are coalesced into a single notification.
pub(crate) fn review_intact(ctx: &AgentCtx, epoch: u64) -> bool {
    ctx.shell.as_ref().is_none_or(|rx| {
        let attached = rx.borrow();
        *attached && !attached.has_changed()
    }) && ctx.ui.review_epoch() == Some(epoch)
}

fn review_lost(ctx: &AgentCtx, ids: &[u64]) -> StepOutcome {
    if ctx.cancel.is_cancelled() {
        return cancelled(ctx, ids);
    }
    clear(ctx, ids);
    show_problem(ctx, copy::REVIEW_LOST);
    StepOutcome::Blocked(copy::REVIEW_LOST.into())
}

/// A countdown authorizes one unchanged view. Ignore opaque driver token
/// churn, but reject a new recipient, field, button, focus or permission.
fn same_review(before: &WindowSnapshot, after: &WindowSnapshot) -> bool {
    before.info == after.info
        && !sysprompt::asks_to_allow(after)
        && before.elements.len() == after.elements.len()
        && before.elements.iter().zip(&after.elements).all(|(a, b)| {
            a.role == b.role
                && a.path == b.path
                && a.label == b.label
                && a.value == b.value
                && a.frame == b.frame
                && a.enabled == b.enabled
                && a.focused == b.focused
                && a.secure == b.secure
        })
}

/// Confirm mark, confirm bar, optional speech, then the countdown on a child token. `mark` is
/// the confirm mark's id, kept across a pause so the restart redraws it in place; the speech
/// is said once.
async fn soft_confirm(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    target: &Target,
    action: ActionKind,
    cat: RiskCategory,
    mark: &mut Option<u64>,
) -> Confirmed {
    let (verb, object) = confirm_words(cat, action, &target.label, &intent.text);
    let ms = ctx.cfg.countdown_ms;
    let title = copy::confirm_title(&verb, object.as_deref(), ms);
    let rect = target.frame.unwrap_or_else(|| {
        let (x, y) = bar_point(win);
        Rect {
            x,
            y,
            w: 0.0,
            h: 0.0,
        }
    });
    let first = mark.is_none();
    let id = *mark.get_or_insert_with(|| ctx.ids.next());
    ctx.ui.send(CoreMsg::OverlayDraw {
        id,
        mark: Mark::Confirm {
            agent: ctx.name.clone(),
            rect,
            title: title.clone(),
            subtitle: copy::CONFIRM_SUBTITLE.to_string(),
            countdown_ms: ms,
        },
        ttl_ms: None,
    });
    ctx.ui
        .send(CoreMsg::Bar(bar_confirm(&ctx.name, &title, ms)));
    ctx.tracer.mark(
        names::CONFIRM_START,
        Some(intent.utterance),
        Some(&ctx.name),
        json!({"category": cat, "label": target.label, "countdown_ms": ms}),
    );
    if ctx.cfg.speak_confirms && first {
        ctx.ui.send(CoreMsg::Speak {
            text: copy::spoken_confirm(&verb, object.as_deref()),
        });
    }
    // A pause wins a tie with the countdown's end: the action never lands while paused. The
    // user touching the window being counted down cancels the step (spec §7.4).
    let touched = ctx.countdown.arm(win.win);
    // The countdown is the user's time to say stop, not the goal's.
    let _held = ctx.gate.hold();
    let mut shell = ctx.shell.clone();
    let out = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => ConfirmOutcome::Cancelled,
        () = detached(&mut shell) => {
            ctx.countdown.disarm();
            clear(ctx, &[id]);
            return Confirmed::Lost;
        }
        () = ctx.gate.wait_paused() => {
            ctx.countdown.disarm();
            return Confirmed::Paused;
        }
        () = touched => ConfirmOutcome::Cancelled,
        out = countdown(
            Duration::from_millis(u64::from(ms)),
            COUNTDOWN_TICK,
            ctx.cancel.child_token(),
            |_| {},
        ) => out,
    };
    ctx.countdown.disarm();
    clear(ctx, &[id]);
    match out {
        ConfirmOutcome::Proceed => Confirmed::Proceed,
        ConfirmOutcome::Cancelled => Confirmed::Cancelled,
    }
}

// ---------------------------------------------------------------- act and check

/// Issues the driver call. `running` (Open only) skips the launch of an app that is already
/// running: `open_app` never activates anything, so there is nothing left to do. Returns the
/// window `open_app` gave back, for an app it opened, and what the driver could prove.
async fn act(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    action: ActionKind,
    target: &Target,
    running: bool,
    binding: Option<(&Aim, u64)>,
) -> Result<(Option<WindowInfo>, Effect), DriverError> {
    let mut span = ctx
        .tracer
        .start(names::DRIVER_ACTION)
        .utterance(intent.utterance)
        .agent(&ctx.name)
        .attr("action", json!(action))
        .attr("label", json!(target.label))
        .attr("n", json!(target.n))
        .attr("agent", json!(ctx.name));
    let s = ctx.session.as_str();
    let d = &ctx.driver;
    if running {
        span = span.attr("already_running", json!(true));
    }
    let mut opened = None;
    if let Some(path) = &target.menu {
        span = span.attr("menu", json!(path));
    }
    let aim = binding.map(|(aim, _)| aim);
    let res = if let Some((Aim::Dismiss(dialog), revision)) = binding
        && dialog.requires_ax()
    {
        // The visual X can overlap a link in another document. Only the
        // named button itself may receive AXPress, never a point or token.
        span = span.attr("route", json!("ax_press"));
        match target.frame {
            Some(frame)
                if action == ActionKind::Click
                    && target.role == "AXButton"
                    && target.element.is_some()
                    && target.point.is_none()
                    && target.menu.is_none()
                    && !target.secure =>
            {
                let (cancel, gate, leases, shell) = (
                    ctx.cancel.clone(),
                    ctx.gate.clone(),
                    ctx.leases.clone(),
                    ctx.shell.clone(),
                );
                let (owner, id, held) = (ctx.name.clone(), win.win, gate.held_for());
                let current = std::sync::Arc::new(move || {
                    if cancel.is_cancelled()
                        || gate.is_paused()
                        || gate.held_for() != held
                        || shell.as_ref().is_some_and(|rx| {
                            let attached = rx.borrow();
                            !*attached || attached.has_changed() || rx.has_changed().is_err()
                        })
                    {
                        return false;
                    }
                    let book = leases.lock().unwrap_or_else(|e| e.into_inner());
                    book.viewport(id) == revision && book.holder(id).as_ref() == Some(&owner)
                });
                if let Some(layer) = dialog.layer() {
                    span = span.attr("layer", json!(true));
                    d.press_web_layer_button(
                        win,
                        dialog.address(),
                        &layer,
                        &target.label,
                        frame,
                        current,
                    )
                    .await
                } else {
                    d.press_web_button(win, dialog.address(), &target.label, frame, current)
                        .await
                }
                .map(Some)
            }
            _ => Err(DriverError::StaleElement("web button".into())),
        }
    } else {
        match (action, &target.element) {
            // A menu command is pressed, whatever the action said.
            (ActionKind::Click | ActionKind::Select | ActionKind::Type, _)
                if target.menu.is_some() =>
            {
                let path = target.menu.as_deref().unwrap_or_default();
                d.press_menu(s, win.win, path).await.map(Some)
            }
            (ActionKind::Open, _) if running => Ok(None),
            (ActionKind::Open, _) => d.open_app(s, &target.label).await.map(|w| {
                opened = Some(w);
                None
            }),
            (ActionKind::Shortcut, _)
                if let Some(Aim::Format(FormatCommand::Size(points))) = aim =>
            {
                match d.set_font_size(win, *points).await {
                    Ok(out) => {
                        span = span.attr(
                            "format_route",
                            json!(wingsuit_hands::driver::FormatRoute::AppleEvents),
                        );
                        Ok(Some(out))
                    }
                    Err(error) => Err(error),
                }
            }
            (ActionKind::Shortcut, _) => match intent.keys.as_deref() {
                Some(keys) if matches!(aim, Some(Aim::Format(cmd)) if *cmd != FormatCommand::Save) => {
                    match d.press_format_keys(s, win, keys).await {
                        Ok((out, route)) => {
                            span = span.attr("format_route", json!(route));
                            Ok(Some(out))
                        }
                        Err(error) => Err(error),
                    }
                }
                Some(keys) => d.press_keys(s, win.win, keys).await.map(Some),
                None => Err(DriverError::NotFound(copy::NO_SHORTCUT.to_string())),
            },
            // A double or right click: the driver's own press by the element, never a point.
            (ActionKind::Click, Some(el)) if let Some(Aim::As(press, _)) = aim => {
                d.press_as(s, el, *press).await.map(Some)
            }
            (ActionKind::Click, None) if matches!(aim, Some(Aim::As(..))) => {
                Err(DriverError::NotFound("no element to press that way".into()))
            }
            // A drag: pressed at the element's centre (or the point the ghost cursor showed),
            // let go at the drop. Never from a password field.
            (ActionKind::Drag, el)
                if let Some(Aim::Drag(_, to)) = aim
                    && !target.secure =>
            {
                let from = match (el, target.point) {
                    (Some(_), _) => target.frame.map(|f| f.center()),
                    (None, point) => point,
                };
                match from {
                    Some(from) => d.drag(s, win.win, from, *to).await.map(Some),
                    None => Err(DriverError::NotFound("nothing to drag".into())),
                }
            }
            (ActionKind::Click | ActionKind::Select, Some(el)) => d.click(s, el).await.map(Some),
            // Only pixels located it: click the point the ghost cursor showed.
            (ActionKind::Click | ActionKind::Select, None) if target.point.is_some() => {
                let (x, y) = target.point.unwrap_or_default();
                d.click_point(s, win.win, x, y).await.map(Some)
            }
            // With no words to type, typing means "put the caret there": the user dictates next.
            (ActionKind::Type, Some(el)) => match intent.dictation.as_deref() {
                Some(text) if matches!(aim, Some(Aim::Document(_) | Aim::Value(_))) => {
                    d.set_value(s, el, text).await.map(Some)
                }
                Some(text) => d.type_text(s, el, text).await.map(Some),
                None => d.click(s, el).await.map(Some),
            },
            (ActionKind::Scroll, Some(el)) => scroll_call(
                ctx,
                SCROLL_DELIVERY,
                d.scroll(s, el, scroll_lines(&intent.text)),
            )
            .await
            .map(Some),
            _ => Err(DriverError::NotFound(format!(
                "no {} target",
                action_verb(action)
            ))),
        }
    };
    let res = match res {
        Ok(Some(o)) if !o.ok => Err(DriverError::Protocol(format!(
            "not delivered: {}",
            o.detail
        ))),
        Ok(o) => {
            if let Some(o) = &o {
                span = span
                    .attr("effect", json!(o.effect))
                    .attr("background", json!(o.background));
            }
            Ok(o.map_or(Effect::Unknown, |o| o.effect))
        }
        Err(e) => Err(e),
    };
    if let Err(e) = &res {
        span = span.attr("error", json!(e.to_string()));
    }
    span.end();
    res.map(|effect| (opened, effect))
}

/// What the check after an action compares.
enum Check<'a> {
    /// The window before the action: re-snapshot and diff.
    Window(&'a WindowSnapshot),
    /// An app open: changed only if it runs now and did not before.
    App {
        name: &'a str,
        was_running: bool,
    },
    Nothing,
}

/// What landed, for the check.
struct Acted<'a> {
    action: ActionKind,
    document: bool,
    /// A whole value written with `set_value` (`set`): the check reads the value back.
    value: bool,
    save_url: Option<String>,
    page: bool,
    formatting: Option<FormatCommand>,
    font_sizes: Option<Vec<f64>>,
    viewport: Option<ScrollPosition>,
    lost_scroll: Option<&'a scroll::ReceiptGuard>,
    target: &'a Target,
    effect: Effect,
    /// The window's pixels before the action, when this agent may take them.
    before_png: Option<Vec<u8>>,
    /// For a menu command: the app's menus and windows before the press.
    menu: Option<MenuBefore<'a>>,
}

/// The app as it was before a menu command was pressed.
struct MenuBefore<'a> {
    menus: &'a [MenuCommand],
    /// The app's window ids, when they could be read.
    windows: Option<Vec<u32>>,
}

/// The ids of app `pid`'s on-screen windows, sorted; `None` when they cannot be read.
async fn app_windows(ctx: &AgentCtx, pid: i32) -> Option<Vec<u32>> {
    let mut ids: Vec<u32> = ctx
        .driver
        .visible_windows()
        .await
        .ok()?
        .into_iter()
        .filter(|w| w.win.pid == pid && w.on_screen)
        .map(|w| w.win.window_id)
        .collect();
    ids.sort_unstable();
    Some(ids)
}

/// Whether a menu press visibly did something beyond its window: the app's menus read
/// differently (Play became Pause), or its windows came or went (File › New).
async fn menu_moved(ctx: &AgentCtx, win: &WindowInfo, before: &MenuBefore<'_>) -> bool {
    let menus = ctx.driver.menu_commands(win.win).await.ok();
    let menus_moved = menus.is_some_and(|now| !before.menus.is_empty() && now != before.menus);
    if menus_moved {
        return true;
    }
    match &before.windows {
        Some(was) => app_windows(ctx, win.win.pid)
            .await
            .is_some_and(|now| &now != was),
        None => false,
    }
}

/// A browser often acknowledges a click well before the next page loads. A
/// focus ring, a disappearing toolbar and unrelated pixel changes prove
/// nothing. Poll only the leased window, and never dispatch the click again.
async fn link_destination(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    before: &WindowSnapshot,
) -> Option<WindowSnapshot> {
    let old = crate::web::https_address(before, win)?;
    let read = async {
        for delay in [0, 60, 100, 180, 300, 480, 550] {
            if delay > 0 {
                sleep(Duration::from_millis(delay)).await;
            }
            if ctx.gate.is_paused() || !edit::leased(ctx, win.win) {
                break;
            }
            let Ok(next) = read_snapshot(ctx, win.win, intent, true).await else {
                continue;
            };
            if next.info.win != win.win
                || next.info.bundle_id != win.bundle_id
                || !sysprompt::usable(&next.info)
                || sysprompt::asks_to_allow(&next)
                || ctx.gate.is_paused()
                || !edit::leased(ctx, win.win)
            {
                break;
            }
            if let Some(address) = crate::web::https_address(&next, &next.info)
                && (address != old
                    || (!next.info.title.is_empty() && next.info.title != before.info.title))
            {
                return Some(next);
            }
        }
        None
    };
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => None,
        result = tokio::time::timeout(Duration::from_millis(2000), read) => result.ok().flatten(),
    }
}

/// The page after a link click that kept its address, when the click changed the document in
/// place (a tab, the next step of an exercise): the diff a button on the page is held to.
/// `None` when paused, off the lease, in another window, or when nothing changed.
async fn changed_in_place(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    before: &WindowSnapshot,
) -> Option<WindowSnapshot> {
    let old = crate::web::https_address(before, win)?;
    let ours = || !ctx.gate.is_paused() && edit::leased(ctx, win.win);
    if !ours() {
        return None;
    }
    let after = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return None,
        read = read_snapshot(ctx, win.win, intent, true) => read.ok()?,
    };
    (ours()
        && after.info.win == win.win
        && after.info.bundle_id == win.bundle_id
        && sysprompt::usable(&after.info)
        && !sysprompt::asks_to_allow(&after)
        && crate::web::https_address(&after, &after.info) == Some(old)
        && verify::check(before, &after, None).ok)
        .then_some(after)
}

/// Whether anything meaningful changed, whether the check passed (`None` when there is
/// nothing it could tell), and the window after the action when it was read. Accessibility
/// first; pixels only when it shows nothing, the driver proved nothing, and pixels were taken
/// before. Typed text must have arrived in the field's value; a value that cannot be read,
/// before or after, passes only on the driver's own read-back and is otherwise "can't tell",
/// never a retry. A read-back the driver did itself (`Effect::Confirmed`) is a passed check,
/// and a window that went away (a sent message's compose window) is a change.
async fn check_action(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    check: Check<'_>,
    acted: Acted<'_>,
) -> (bool, Option<bool>, Option<WindowSnapshot>) {
    let span = ctx
        .tracer
        .start(names::VERIFY)
        .utterance(intent.utterance)
        .agent(&ctx.name);
    let mut seen_after = None;
    let (changed, passed) = match check {
        Check::Window(before) if acted.action == ActionKind::Scroll => {
            let read = read_snapshot(ctx, win.win, intent, acted.page);
            let (snapshot, movement) = tokio::join!(scroll_call(ctx, SCROLL_READ, read), async {
                let position = acted.viewport?;
                viewport_moved(ctx, win, acted.target, position, scroll_lines(&intent.text)).await
            });
            match snapshot {
                Ok(after)
                    if !after.elements.is_empty()
                        && after.info.win == before.info.win
                        && after.info.bundle_id == before.info.bundle_id
                        && sysprompt::usable(&after.info)
                        && !sysprompt::asks_to_allow(&after)
                        && (!acted.page
                            || crate::web::https_address(before, win).is_some_and(|url| {
                                crate::web::https_address(&after, win) == Some(url)
                            })) =>
                {
                    // Edits to a document do not prove scrolling. When the
                    // viewport is measurable, require movement in the requested
                    // direction on the same document.
                    let result = match acted.viewport {
                        _ if let Some(guard) = acted.lost_scroll => {
                            // A stationary edge only proves a completed attempt
                            // if the driver acknowledged delivery. A generic
                            // window diff can never replace a missing receipt.
                            let moved = movement == Some(true)
                                && scroll::same_view(win, before, &after, acted.target)
                                && guard.intact(ctx, win);
                            (moved, moved.then_some(true))
                        }
                        Some(_) if before.info.title != after.info.title => (false, None),
                        Some(_) => (movement == Some(true), movement),
                        None => {
                            let changed = verify::check(before, &after, None).ok;
                            let passed = match (changed, acted.effect) {
                                (false, Effect::Unconfirmed) => None,
                                _ => Some(changed || acted.effect == Effect::Confirmed),
                            };
                            (changed, passed)
                        }
                    };
                    seen_after = Some(after);
                    result
                }
                _ => (false, None),
            }
        }
        Check::Window(before)
            if acted.page && acted.action == ActionKind::Click && acted.target.role == "AXLink" =>
        {
            seen_after = link_destination(ctx, win, intent, before).await;
            if seen_after.is_none() {
                seen_after = changed_in_place(ctx, win, intent, before).await;
            }
            let moved = seen_after.is_some();
            (moved, Some(moved))
        }
        Check::Window(_) if let Some(command) = acted.formatting => {
            // Prefer direct evidence when the app exposes text styles. An
            // arbitrary change to the window cannot prove a font edit or Save.
            let mut matched = ctx
                .driver
                .format_target(win, command == FormatCommand::SelectAll)
                .await;
            let confirmed = acted.effect == Effect::Confirmed;
            // The application may still be rebuilding its AX children after a
            // format change or Save. Retry only the read, never the command.
            if !matched && (command != FormatCommand::Save || confirmed) {
                sleep(Duration::from_millis(120)).await;
                matched = ctx
                    .driver
                    .format_target(win, command == FormatCommand::SelectAll)
                    .await;
            }
            let passed = match command {
                FormatCommand::Save => Some(matched && confirmed),
                FormatCommand::SelectAll => Some(matched),
                _ if let Some(before) = &acted.font_sizes => {
                    let ok = matched
                        && ctx
                            .driver
                            .font_sizes(win)
                            .await
                            .is_some_and(|after| command.matches_sizes(before, &after));
                    Some(ok)
                }
                _ if matched && acted.effect == Effect::Unverifiable => None,
                _ => Some(matched && confirmed),
            };
            (passed == Some(true), passed)
        }
        Check::Window(before) if acted.document && acted.action == ActionKind::Shortcut => {
            // A verified receipt or independent persisted bytes, plus an
            // exact read of the editor. The text area alone proves no Save.
            if intent.keys.as_deref() == Some("cmd+s") {
                seen_after = match (acted.effect, acted.save_url.as_deref()) {
                    (Effect::Confirmed, url) => edit::saved(ctx, before, url).await,
                    (Effect::Unverifiable, Some(url)) => {
                        edit::save::persisted(ctx, before, url).await
                    }
                    _ => None,
                };
            }
            (false, Some(seen_after.is_some()))
        }
        Check::Window(before) if acted.document => {
            let after = edit::read(ctx, win.win).await.ok();
            let (was, now) = field_values(before, after.as_ref(), acted.target);
            let expected = intent.dictation.as_deref().or(was);
            let ok = after
                .as_ref()
                .is_some_and(|s| s.info.title == before.info.title)
                && expected.is_some()
                && now == expected;
            let changed = ok && now != was;
            seen_after = after;
            (changed, Some(ok))
        }
        Check::Window(before)
            if acted.value
                && let Some(text) = intent.dictation.as_deref() =>
        {
            // The value read back: what was asked for, or (a date the app writes its own way)
            // any new value, which the next look shows. The same value as before is no change,
            // unless the driver read the new one back itself.
            seen_after = read_snapshot(ctx, win.win, intent, acted.page).await.ok();
            let (was, now) = field_values(before, seen_after.as_ref(), acted.target);
            let changed = was.zip(now).is_some_and(|(a, b)| a != b);
            let passed = match now {
                Some(now) if same_value(now, text) => Some(true),
                _ if acted.effect == Effect::Confirmed => Some(true),
                Some(_) => Some(changed),
                None => None,
            };
            (changed || passed == Some(true), passed)
        }
        Check::Window(before)
            if acted.action == ActionKind::Type
                && acted.menu.is_none()
                && let Some(text) = intent.dictation.as_deref() =>
        {
            // AX can expose part of an insertion before the rest arrives. Read
            // once more on a mismatch. Changes elsewhere in the window (e.g.
            // focus) prove nothing about this field. A lost window is no proof
            // either, unless the driver itself read the text back.
            let mut changed = false;
            let mut first = true;
            loop {
                seen_after = read_snapshot(ctx, win.win, intent, acted.page).await.ok();
                let (was, now) = field_values(before, seen_after.as_ref(), acted.target);
                changed |= was.zip(now).is_some_and(|(a, b)| a != b);
                let typed = verify::typed(was, now, text, acted.target.secure);
                if first && typed == Some(false) && !acted.target.secure {
                    first = false;
                    sleep(Duration::from_millis(60)).await;
                    continue;
                }
                let confirmed = first && acted.effect == Effect::Confirmed;
                let passed = typed.or_else(|| confirmed.then_some(true));
                break (changed || passed == Some(true), passed);
            }
        }
        Check::Window(before) => match read_snapshot(ctx, win.win, intent, acted.page).await {
            Ok(after) => {
                let mut v = verify::check(before, &after, None);
                if !v.ok
                    && acted.effect != Effect::Confirmed
                    && let Some(b) = &acted.before_png
                    && let Some(a) = verify::capture(ctx, win).await
                {
                    v = verify::check(before, &after, Some((b, &a)));
                }
                let confirmed = acted.effect == Effect::Confirmed;
                seen_after = Some(after);
                match &acted.menu {
                    // A menu command: its window or its app changed, or nothing shows it (done,
                    // unverified: never pressed again).
                    Some(m) => {
                        let ok = v.ok || confirmed || menu_moved(ctx, win, m).await;
                        (ok, ok.then_some(true))
                    }
                    None => (v.ok, Some(v.ok || confirmed)),
                }
            }
            Err(DriverError::NotFound(_)) => (true, Some(true)),
            Err(_) => (false, None),
        },
        Check::App {
            was_running: true, ..
        } => (false, None),
        Check::App { name, .. } => (app_running(ctx, name).await, None),
        Check::Nothing => (false, None),
    };
    let span = if acted.lost_scroll.is_some() {
        span.attr("receipt_lost", json!(true))
    } else {
        span
    };
    span.attr("changed", json!(changed))
        .attr("passed", json!(passed))
        .end();
    (changed, passed, seen_after)
}

/// Whether a value read back is the one written: the same words in any case (a pop-up matches
/// its option's title that way), or the same number ("70" and "70.0").
fn same_value(read: &str, written: &str) -> bool {
    let (read, written) = (read.trim(), written.trim());
    read.eq_ignore_ascii_case(written)
        || read
            .parse::<f64>()
            .ok()
            .zip(written.parse::<f64>().ok())
            .is_some_and(|(a, b)| a == b)
}

/// The value `target` held before the action and holds after it, each when it can be read.
fn field_values<'a>(
    before: &'a WindowSnapshot,
    after: Option<&'a WindowSnapshot>,
    target: &Target,
) -> (Option<&'a str>, Option<&'a str>) {
    let token = target.element.as_ref().map(|e| e.token.as_str());
    let was = before
        .elements
        .iter()
        .find(|e| Some(e.token.as_str()) == token)
        .and_then(|e| e.value.as_deref());
    let now = after
        .and_then(|after| {
            target
                .selector()
                .and_then(|sel| sel.find_unique(after))
                .or_else(|| {
                    after
                        .elements
                        .iter()
                        .find(|e| Some(e.token.as_str()) == token)
                })
        })
        .and_then(|e| e.value.as_deref());
    (was, now)
}

/// Logs what the action changed, for rollback: typed text with the field's value from before
/// and the value the agent left, both as read (never guessed: a value that could not be read,
/// or a password field's, makes it something that cannot be undone); a state change or a risky
/// action as something that cannot be undone. Safe actions (a scroll, a tab, a field focus) change nothing worth
/// undoing.
#[allow(clippy::too_many_arguments)]
async fn record_undo(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    before: Option<&WindowSnapshot>,
    after: Option<&WindowSnapshot>,
    class: ActionClass,
    action: ActionKind,
    target: &Target,
    document: bool,
) {
    let kind = match (action, &target.element, target.selector()) {
        // A password field reads back bullets: its value is never read for undo, and never
        // written back.
        (ActionKind::Type, Some(_), _) if intent.dictation.is_some() && target.secure => {
            UndoKind::Irreversible(target.label.clone())
        }
        (ActionKind::Type, Some(el), Some(sel)) if intent.dictation.is_some() => {
            match before.map(|b| field_values(b, after, target)) {
                Some((Some(was), Some(now))) if document => UndoKind::DocumentChange {
                    title: win.title.clone(),
                    before: was.to_owned(),
                    after: now.to_owned(),
                },
                Some((Some(was), Some(now))) => UndoKind::ValueChange {
                    target: el.clone(),
                    sel,
                    before: was.to_string(),
                    after: now.to_string(),
                },
                _ => UndoKind::Irreversible(target.label.clone()),
            }
        }
        // Without words, typing only put the caret in the field.
        (ActionKind::Type, ..) => return,
        _ if class == ActionClass::Safe => return,
        (ActionKind::Shortcut, ..) => UndoKind::Irreversible(
            intent
                .keys
                .as_deref()
                .map_or_else(|| target.label.clone(), copy::keys_label),
        ),
        _ => UndoKind::Irreversible(target.label.clone()),
    };
    let bundle_id = win.bundle_id.clone();
    let win = target.element.as_ref().map_or(win.win, |e| e.win);
    ctx.undo.lock().await.push(UndoEntry {
        win,
        bundle_id,
        kind,
    });
}

// ---------------------------------------------------------------- stuck

/// The Stuck card: "I tried twice and can't find Save." with Show me and Skip. Mid-sentence it
/// never goes up (the user is still talking): the step defers to the end of the turn. "Show
/// me" comes back as the point the user clicked in the window; the step clicks nothing itself
/// and records the element at that point as the answer.
async fn stuck(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    landed: &Landed,
    row: &mut Option<Row>,
) -> StepOutcome {
    if intent.phase == Phase::MidSentence {
        return StepOutcome::Deferred;
    }
    // The words of a lone dictation or a secret task may be a password: never the label.
    let (label, anchor) = landed.aimed.clone().unwrap_or_else(|| {
        if intent.secret() || intent.for_models() != intent.text {
            (copy::THAT_FIELD.to_string(), None)
        } else {
            (intent.text.clone(), None)
        }
    });
    let title = copy::stuck_title(&label);
    // No shell to show the card or take its answer: never wait on it.
    if nobody_there(ctx) {
        ctx.tracer.mark(
            STUCK_SHOWN,
            Some(intent.utterance),
            Some(&ctx.name),
            json!({"label": label, "headless": true}),
        );
        show_problem(ctx, &title);
        return StepOutcome::Blocked(title);
    }
    let mut inbox = ctx.inbox.lock().await;
    // Anything sent before the card was shown does not answer it.
    while inbox.try_recv().is_ok() {}

    let id = ctx.ids.next();
    ctx.ui.send(CoreMsg::OverlayDraw {
        id,
        mark: Mark::Stuck {
            agent: ctx.name.clone(),
            anchor,
            title: title.clone(),
            subtitle: copy::STUCK_SUBTITLE.to_string(),
        },
        ttl_ms: None,
    });
    show_waiting(ctx, &title);
    ctx.tracer.mark(
        STUCK_SHOWN,
        Some(intent.utterance),
        Some(&ctx.name),
        json!({"label": label}),
    );

    let mut shell = ctx.shell.clone();
    let answer = loop {
        tokio::select! {
            biased;
            // The shell left: nobody can answer the card, so it ends as a headless one does.
            () = detached(&mut shell) => {
                clear(ctx, &[id]);
                show_problem(ctx, &title);
                return StepOutcome::Blocked(title);
            }
            () = ctx.cancel.cancelled() => break None,
            msg = inbox.recv() => match msg {
                Some(AgentInput::ShowMe { x, y }) => break Some(Some((x, y))),
                Some(AgentInput::Skip) | None => break Some(None),
                // A number, a resume: not an answer to this card.
                Some(_) => {}
            },
        }
    };
    clear(ctx, &[id]);
    match answer {
        None => cancelled(ctx, &[]),
        Some(None) => {
            ctx.ui.send(CoreMsg::Bar(bar_idle()));
            StepOutcome::Stuck { skipped: true }
        }
        Some(Some((x, y))) => {
            let shown = landed
                .before
                .as_ref()
                .and_then(|snap| element_at(snap, x, y).map(|el| (el, snap.info.win)));
            let (role, label, path) = shown.map_or((None, None, None), |(el, _)| {
                (Some(&el.role), Some(&el.label), Some(&el.path))
            });
            ctx.tracer.mark(
                SHOW_ME,
                Some(intent.utterance),
                Some(&ctx.name),
                json!({"x": x, "y": y, "role": role, "label": label, "path": path, "win": win.win}),
            );
            // The answer, for the opt-in training log: the shown element's number, if it was
            // on the list.
            if let (Some(row), Some((el, _))) = (row.as_mut(), shown) {
                row.n = row_number(row, el);
                row.conf = 1.0;
            }
            ctx.ui.send(CoreMsg::Bar(bar_idle()));
            StepOutcome::Stuck { skipped: false }
        }
    }
}

/// The smallest element whose frame holds the point.
fn element_at(snap: &WindowSnapshot, x: f64, y: f64) -> Option<&Element> {
    snap.elements
        .iter()
        .filter(|e| e.frame.contains(x, y))
        .min_by(|a, b| a.frame.area().total_cmp(&b.frame.area()))
}

/// The candidate number of `el` on the row's list, read back from its line.
fn row_number(row: &Row, el: &Element) -> Option<u32> {
    let quoted = format!("\"{}\"", el.label);
    row.list
        .iter()
        .find(|line| line.contains(&quoted))
        .and_then(|line| line.split('.').next())
        .and_then(|n| n.trim().parse().ok())
}

// ---------------------------------------------------------------- LLM paths

/// A compose request ("write a note about lunch") for an agent with an LLM: no words of the
/// user's own to type and no shortcut.
fn wants_compose(ctx: &AgentCtx, intent: &Intent) -> bool {
    ctx.llm.is_some()
        && intent.dictation.is_none()
        && intent.keys.is_none()
        && compose::is_compose(&intent.text)
}

/// Whether a thin accessibility tree may send this step to the pixels: only at the end of the
/// turn (a Deep call takes seconds), with OCR or an LLM to read them, and only for a click
/// (typing, scrolling, a shortcut or "open X" need no pixels).
fn wants_vision(ctx: &AgentCtx, intent: &Intent, compose: bool) -> bool {
    intent.phase == Phase::EndOfTurn
        && (ctx.ocr.is_some() || ctx.llm.is_some())
        && !compose
        && intent.dictation.is_none()
        && intent.keys.is_none()
        && matches!(
            intent.hint,
            None | Some(ActionKind::Click) | Some(ActionKind::Select)
        )
}

/// The confidence a pick needs to fire on its own at this point of the turn: at the end of a
/// turn, a click or select needs the state-change threshold; typed words and compose fire from
/// the ask threshold up.
fn fire_threshold(ctx: &AgentCtx, intent: &Intent, compose: bool) -> f32 {
    let t = ctx.cfg.thresholds;
    if intent.phase == Phase::EndOfTurn && !compose && intent.dictation.is_none() {
        t.state.max(t.ask)
    } else {
        t.ask
    }
}

/// Whether an unsure step can look before it guesses or asks (ruling 1): an agent with a
/// Deep role (local Holo, or the cloud model with consent), a click or select at the end of the
/// turn ([`wants_vision`]), on a window's candidates, in a window this agent may capture (never
/// a blackout app).
fn vision_ready(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    compose: bool,
    seen: &Seen,
    action: ActionKind,
) -> bool {
    ctx.llm.is_some()
        && wants_vision(ctx, intent, compose)
        && matches!(action, ActionKind::Click | ActionKind::Select)
        && matches!(seen, Seen::Window { .. } | Seen::Ocr { .. })
        && verify::may_capture(ctx, win)
}

/// Whether the pick is risky (ruling 3a): its target is Risky by the commit rules (the rule
/// floor, or the picker's risk score), or only pixels located it. With no target, the risk
/// score alone decides.
fn risky_pick(
    seen: &Seen,
    n: Option<u32>,
    risk_score: u8,
    action: ActionKind,
    intent: &Intent,
    compose: bool,
    t: &commit::Thresholds,
) -> bool {
    let Some(target) = n.and_then(|n| seen.target(n)) else {
        return risk_score >= t.risky_score;
    };
    let keys = (action == ActionKind::Shortcut)
        .then_some(intent.keys.as_deref())
        .flatten();
    target.unread
        || classify(
            action,
            &target,
            keys,
            risk_score,
            intent.dictation.is_some() || compose,
            t,
        ) == ActionClass::Risky
}

/// The commit rules' class for an action on `target`. A menu command is judged by its title,
/// and one that ends, closes or loses something (Quit, Close, Restart, Log Out, Don't Save…)
/// is Risky, as is the window's own close button: closing is never guessed.
fn classify(
    action: ActionKind,
    target: &Target,
    keys: Option<&str>,
    risk_score: u8,
    dictation: bool,
    t: &commit::Thresholds,
) -> ActionClass {
    let title = target
        .menu
        .as_ref()
        .and_then(|p| p.last())
        .map_or(risk_words(target), String::as_str);
    let ends = (target.menu.is_some() || target.label == CLOSE_WINDOW) && menu_risky(title);
    if ends {
        return ActionClass::Risky;
    }
    // A text field's label is its name or the words it holds (a text area's can be the whole
    // document): clicking or typing into it does none of what those words say.
    let title = if target.menu.is_none() && commit::is_text_role(&target.role) {
        ""
    } else {
        title
    };
    commit::classify(action, &target.role, title, keys, risk_score, dictation, t)
}

/// The words the risk rules read for `target`: none for a key press, whose label is only the
/// keys' own name ("FORWARD-DELETE" is no Forward or Delete button); its chord is judged.
fn risk_words(target: &Target) -> &str {
    if target.role == KEYS_ROLE && target.menu.is_none() {
        ""
    } else {
        &target.label
    }
}

/// Whether `target` takes typed text: anything but a control that is only ever pressed or
/// picked (a button, a menu command, a link, a checkbox…). A web area or a group may be a
/// rich-text box, so it counts.
fn takes_typing(target: &Target) -> bool {
    target.menu.is_none()
        && target.element.is_some()
        && !PRESS_ONLY_ROLES.contains(&target.role.as_str())
}

/// The Plan role's pick ([`fallback::llm_pick_with`]), traced as `decide.llm` with the model,
/// its timing and what came of it. The bar says it is thinking while it runs; past
/// `llm_pick_timeout_ms` it gives up (`outcome: timeout`) and the step moves on to the next rung.
async fn llm_pick(
    ctx: &AgentCtx,
    llm: &wingsuit_llm::router::LlmRouter,
    intent: &Intent,
    list: &CandidateList,
    conf: f32,
) -> Option<u32> {
    let (_, model) = llm.pick(LlmRole::Plan);
    let span = ctx
        .tracer
        .start(names::DECIDE_LLM)
        .utterance(intent.utterance)
        .agent(&ctx.name)
        .attr("model", json!(model))
        .attr("conf", json!(conf))
        .attr("outcome", json!("stopped"));
    show_model_bar(ctx, copy::THINKING_IT_OVER);
    let deadline = Duration::from_millis(u64::from(ctx.cfg.llm_pick_timeout_ms));
    let picked = tokio::time::timeout(
        deadline,
        fallback::llm_pick_with(llm, intent.for_models(), list, &ctx.cfg.instructions),
    )
    .await;
    show_step_bar(ctx, intent);
    let (picked, outcome) = match picked {
        Ok(Some(n)) => (Some(n), "picked"),
        Ok(None) => (None, "none"),
        Err(_) => (None, "timeout"),
    };
    span.attr("outcome", json!(outcome))
        .attr("n", json!(picked))
        .end();
    picked
}

/// Where a pick checked like a guess came from: when its check fails, the next rung takes over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rung {
    Vision,
    Llm,
}

/// Whether the step ended on the picker being down (`copy::missing`).
fn picker_down(ctx: &AgentCtx, out: &StepOutcome) -> bool {
    matches!(out, StepOutcome::Waiting(text) if *text == copy::missing(&ctx.cfg.picker_name, MODELS_UP))
}

/// The picker is down: the Plan role's pick over the same list's top candidates stands in for
/// it, at the LLM pick's confidence. `Ok(None)` with no LLM, no list, or no answer. A stop ends it.
async fn picker_down_pick(
    ctx: &AgentCtx,
    intent: &Intent,
    seen: &Seen,
) -> Result<Option<wingsuit_decide::Pick>, StepOutcome> {
    let (Some(llm), Some(list)) = (&ctx.llm, seen.list()) else {
        return Ok(None);
    };
    let picked = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(StepOutcome::Cancelled),
        p = llm_pick(ctx, llm, intent, list, 0.0) => p,
    };
    Ok(picked.map(|n| wingsuit_decide::Pick {
        element_n: Some(n),
        element_conf: LLM_PICK_CONF,
        action: decide_action(intent.hint),
        action_conf: 1.0,
    }))
}

/// The action the words suggest, as the picker would have answered it: a click by default.
fn decide_action(hint: Option<ActionKind>) -> wingsuit_decide::ActionKind {
    use wingsuit_decide::ActionKind as A;
    match hint {
        Some(ActionKind::Type) => A::Type,
        Some(ActionKind::Scroll) => A::Scroll,
        Some(ActionKind::Open) => A::Open,
        Some(ActionKind::Select) => A::Select,
        Some(ActionKind::Drag) => A::Drag,
        Some(ActionKind::Shortcut) => A::Shortcut,
        Some(ActionKind::Click | ActionKind::Focus) | None => A::Click,
    }
}

/// The Plan role's pick once vision is out, when it has not had its say: never one already
/// tried. `Ok(None)` with no LLM, no list or no new answer. A stop ends it.
async fn late_llm_pick(
    ctx: &AgentCtx,
    intent: &Intent,
    seen: &Seen,
    tried: &[u32],
) -> Result<Option<u32>, StepOutcome> {
    let (Some(llm), Some(list)) = (&ctx.llm, seen.list()) else {
        return Ok(None);
    };
    let picked = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(cancelled(ctx, &[])),
        p = llm_pick(ctx, llm, intent, list, 0.0) => p,
    };
    Ok(picked.filter(|m| !tried.contains(m)))
}

/// Ground weak picks in what the user named. An explicit local click without a Plan model
/// keeps the picker's normal disambiguation ("click that"). After the model abstains, or
/// for a broader goal, require more than a generic verb or a prefix like "win" in "Window".
/// `None` keeps the ordinary picker. An empty list means this window has no plausible answer.
fn matching_choices(seen: &Seen, intent: &Intent, llm_tried: bool) -> Option<Vec<u32>> {
    let said = words(intent.for_models());
    let pointing = matches!(
        said.first().map(String::as_str),
        Some("click" | "press" | "tap" | "select" | "choose")
    );
    if !llm_tried && pointing {
        return None;
    }
    // "Go to the site and play it" does not name a Play control. But "click Play" does.
    let mut object: Vec<_> = if pointing {
        said[1..].iter().collect()
    } else {
        said.iter()
            .filter(|w| !crate::spans::COMMAND_VERBS.contains(&w.as_str()))
            .collect()
    };
    if !pointing
        && object.is_empty()
        && let Some(last) = said.last()
    {
        object.push(last);
    }
    Some(
        seen.numbers()
            .into_iter()
            .filter(|&n| {
                seen.target(n).is_some_and(|target| {
                    words(&target.label)
                        .iter()
                        .any(|word| object.contains(&word))
                })
            })
            .collect(),
    )
}

/// The next guess after the picker's own: the best-listed candidate not tried yet whose own
/// label matches the step's words. A candidate nobody chose and nothing names is never guessed.
fn next_guess(seen: &Seen, intent: &Intent, tried: &[u32]) -> Option<u32> {
    let said = words(intent.for_models());
    seen.numbers()
        .into_iter()
        .filter(|m| !tried.contains(m))
        .find(|m| {
            seen.target(*m)
                .is_some_and(|t| label_matches(&t.label, &said))
        })
}

/// Whether one of `label`'s words is one of the words said, or one starts the other (3 letters
/// up): "Liked Songs" for "play my liked songs", "Settings" for "open the setting".
fn label_matches(label: &str, said: &[String]) -> bool {
    words(label).iter().any(|l| {
        said.iter().any(|w| {
            l == w
                || (l.chars().count() >= 3
                    && w.chars().count() >= 3
                    && (l.starts_with(w.as_str()) || w.starts_with(l.as_str())))
        })
    })
}

/// The bar while a model thinks: what it is doing, with the agent's dot and Stop, so a cold
/// model never leaves the user with a silent bar.
fn show_model_bar(ctx: &AgentCtx, text: &str) {
    ctx.ui.send(CoreMsg::Bar(BarState {
        agents: vec![AgentDot {
            agent: ctx.name.clone(),
            state: AgentState::Working,
        }],
        button: Some(BarButton::Stop),
        ..bar_thinking(text)
    }));
}

/// The bar back on the step once a model has answered: its words, the dot and Stop.
fn show_step_bar(ctx: &AgentCtx, intent: &Intent) {
    ctx.ui.send(CoreMsg::Bar(BarState {
        detail: None,
        ..bar_acting(&ctx.name, &intent.text, 1, 1)
    }));
}

/// One vision call, cut off at `vision_timeout_ms`: `None` past it, as for no answer.
async fn deep_point_within(
    ctx: &AgentCtx,
    llm: &wingsuit_llm::router::LlmRouter,
    frame: Rect,
    goal: &str,
    png: &[u8],
) -> Result<Option<(f64, f64)>, tokio::time::error::Elapsed> {
    show_model_bar(ctx, copy::LOOKING_AT_SCREEN);
    let deadline = Duration::from_millis(u64::from(ctx.cfg.vision_timeout_ms));
    tokio::time::timeout(deadline, vision::deep_point(ctx, llm, frame, goal, png)).await
}

/// Vision before an ask (ruling 1): the Deep role's point in the window's pixels, with the
/// candidate under it (the smallest whose frame holds it), or the bare point when none does.
/// `Ok(None)` when the window cannot be captured or the model finds nothing. Traced as
/// `decide.vision` with the model, its timing and its outcome. A stop ends it.
async fn look(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    seen: &Seen,
) -> Result<Option<(Target, Option<u32>)>, StepOutcome> {
    let (Some(llm), Some(snap)) = (ctx.llm.clone(), seen.snapshot()) else {
        return Ok(None);
    };
    let (_, model) = llm.pick(LlmRole::Deep);
    let span = ctx
        .tracer
        .start(names::DECIDE_VISION)
        .utterance(intent.utterance)
        .agent(&ctx.name)
        .attr("model", json!(model))
        .attr("outcome", json!("stopped"));
    let png = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(cancelled(ctx, &[])),
        png = verify::capture(ctx, win) => png,
    };
    let Some(png) = png else {
        span.attr("outcome", json!("no_capture")).end();
        return Ok(None);
    };
    let point = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(cancelled(ctx, &[])),
        p = deep_point_within(ctx, &llm, snap.info.frame, intent.for_models(), &png) => p,
    };
    show_step_bar(ctx, intent);
    let Some((x, y)) = (match point {
        Ok(p) => p,
        Err(_) => {
            span.attr("outcome", json!("timeout")).end();
            return Ok(None);
        }
    }) else {
        span.attr("outcome", json!("none")).end();
        return Ok(None);
    };
    let area = |t: &Target| t.frame.map_or(f64::MAX, |f| f.area());
    let under = seen
        .numbers()
        .into_iter()
        .filter_map(|n| seen.target(n))
        .filter(|t| t.frame.is_some_and(|f| f.contains(x, y)))
        .min_by(|a, b| area(a).total_cmp(&area(b)));
    Ok(Some(match under {
        Some(target) => {
            let n = target.n;
            span.attr("outcome", json!("element"))
                .attr("n", json!(n))
                .end();
            (target, Some(n))
        }
        None => {
            span.attr("outcome", json!("point")).end();
            (Target::point(x, y, None, intent.for_models().trim()), None)
        }
    }))
}

/// A sparse window's OCR text, merged into its candidates (ruling 2). `Ok(None)` without OCR,
/// when this agent may not capture the window, or when the OCR reads nothing: the step stays on
/// the tree. A stop ends it.
async fn ocr_merged(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    snap: &WindowSnapshot,
    menus: &[MenuCommand],
) -> Result<Option<Seen>, StepOutcome> {
    let Some(engine) = ctx.ocr.clone() else {
        return Ok(None);
    };
    if !verify::may_capture(ctx, win) {
        return Ok(None);
    }
    let png = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(cancelled(ctx, &[])),
        png = verify::capture(ctx, win) => png,
    };
    let Some(png) = png else {
        return Ok(None);
    };
    let boxes = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(cancelled(ctx, &[])),
        b = engine.recognize(&png, snap.info.frame) => b,
    };
    let boxes = match boxes {
        Ok(b) if !b.is_empty() => b,
        _ => return Ok(None),
    };
    let merged = sparse::merge_ocr(snap, &boxes);
    // The screen's text joins the menu commands, never replaces them: a CEF app's window says
    // little, and its menus are what works.
    let (list, menus) = list_with_menus(ctx, &merged, intent, menus.to_vec()).await;
    trace_vision(ctx, intent, "ocr_merge");
    Ok(Some(Seen::Ocr {
        snap: snap.clone(),
        ocr: merged,
        list,
        menus,
    }))
}

/// The vision fallback: the window's pixels (only when this agent may take them), the OCR's
/// text with the same questions, and with no text match the Deep role's point. `Ok(None)`
/// leaves the step on the accessibility tree. A stop ends it.
async fn vision_fallback(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    snap: &WindowSnapshot,
) -> Result<Option<Seen>, StepOutcome> {
    // Never a blackout app, and with `capture_only_leased` only a window this agent leases.
    if !verify::may_capture(ctx, win) {
        return Ok(None);
    }
    let png = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(cancelled(ctx, &[])),
        png = verify::capture(ctx, win) => png,
    };
    let Some(png) = png else {
        return Ok(None);
    };
    let frame = snap.info.frame;
    let mut read = Vec::new();
    if let Some(ocr) = ctx.ocr.clone() {
        let boxes = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return Err(cancelled(ctx, &[])),
            b = ocr.recognize(&png, frame) => b,
        };
        if let Ok(boxes) = boxes {
            if let Some(seen) = ocr_seen(ctx, snap, &boxes, intent) {
                trace_vision(ctx, intent, "ocr");
                return Ok(Some(seen));
            }
            read = boxes;
        }
    }
    let Some(llm) = ctx.llm.clone() else {
        return Ok(None);
    };
    let point = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(cancelled(ctx, &[])),
        p = deep_point_within(ctx, &llm, frame, intent.for_models(), &png) => p,
    };
    show_step_bar(ctx, intent);
    Ok(point.ok().flatten().map(|(x, y)| {
        trace_vision(ctx, intent, "deep");
        Seen::Point {
            snap: snap.clone(),
            label: intent.text.trim().to_string(),
            under: text_at(&read, x, y),
            x,
            y,
        }
    }))
}

/// The OCR text under a point: the smallest box that holds it.
fn text_at(boxes: &[wingsuit_proto::messages::TextBox], x: f64, y: f64) -> Option<String> {
    boxes
        .iter()
        .filter(|b| b.frame.contains(x, y) && !b.text.trim().is_empty())
        .min_by(|a, b| a.frame.area().total_cmp(&b.frame.area()))
        .map(|b| b.text.trim().to_string())
}

/// The OCR text under a point of `win`, read from `png` (the window as deep think saw it).
/// `None` without OCR or a screenshot, or when it reads nothing there.
async fn read_under(
    ctx: &AgentCtx,
    png: Option<&[u8]>,
    frame: Rect,
    x: f64,
    y: f64,
) -> Option<String> {
    let (ocr, png) = (ctx.ocr.clone()?, png?);
    let boxes = ocr.recognize(png, frame).await.ok()?;
    text_at(&boxes, x, y)
}

fn trace_vision(ctx: &AgentCtx, intent: &Intent, via: &str) {
    ctx.tracer.mark(
        VISION_MARK,
        Some(intent.utterance),
        Some(&ctx.name),
        json!({"via": via}),
    );
}

/// The OCR's boxes as candidates, best match first. `None` when no box matches the words.
fn ocr_seen(
    ctx: &AgentCtx,
    snap: &WindowSnapshot,
    boxes: &[wingsuit_proto::messages::TextBox],
    intent: &Intent,
) -> Option<Seen> {
    let elements = elements_from_ocr(boxes);
    let typed = ctx.typed_secrets();
    let said = words(&intent.text);
    let mut scored: Vec<(&Element, f32)> = elements
        .iter()
        .map(|e| (e, candidates::score(e, &said, None)))
        .collect();
    if !scored.iter().any(|(_, s)| *s > 0.0) {
        return None;
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let items = scored
        .into_iter()
        .take(ctx.cfg.max_pick)
        .enumerate()
        .map(|(i, (e, score))| {
            let n = i as u32 + 1;
            Candidate {
                n,
                element_idx: e.idx,
                score,
                line: candidates::line_hiding(n, e, &typed),
            }
        })
        .collect();
    let list = CandidateList {
        win: snap.info.win,
        items,
    };
    let ocr = WindowSnapshot {
        info: snap.info.clone(),
        elements,
        t_ns: snap.t_ns,
    };
    Some(Seen::Ocr {
        snap: snap.clone(),
        ocr,
        list,
        menus: Menus::default(),
    })
}

/// Where composed text goes, for the Compose role: the window and the field.
fn compose_context(win: &WindowInfo, snap: Option<&WindowSnapshot>, target: &Target) -> String {
    let mut s = screen_text(win, snap);
    s.push_str(&format!(
        "\nField: {} \"{}\"",
        short_role(&target.role),
        target.label
    ));
    let value = target
        .element
        .as_ref()
        .and_then(|el| snap?.elements.iter().find(|e| e.token == el.token))
        .and_then(|e| e.value.as_deref())
        .filter(|v| !v.trim().is_empty());
    if let Some(v) = value {
        // A field named for a secret never shows its value (`candidates::line_hiding`).
        let v = if secret::names_secret(&target.label) {
            candidates::HIDDEN
        } else {
            v
        };
        s.push_str(&format!("\nIt already holds: \"{v}\""));
    }
    s
}

/// The target deep think named, in the window as it is now.
fn forced_target(seen: &Seen, win: &WindowInfo, intent: &Intent, f: &Forced) -> Option<Target> {
    match f.aim.target() {
        Aim::Dismiss(dialog) => {
            if f.action != ActionKind::Click {
                return None;
            }
            if dialog.requires_ax() {
                return Some(Target::element(
                    0,
                    win.win,
                    dialog.button(seen.snapshot()?, win)?,
                ));
            }
            let icon = dialog.target(seen.snapshot()?, win)?;
            Some(Target {
                // A shape with no readable label keeps the pixel risk floor.
                unread: true,
                ..Target::pixels(0, dialog.label(), POINT_ROLE, icon)
            })
        }
        Aim::Link(request) => {
            let el = request.target(seen.snapshot()?, win)?;
            Some(Target::element(0, win.win, el))
        }
        Aim::Document(doc) => {
            let snap = seen.snapshot()?;
            let el = doc.field(snap)?;
            Some(Target::element(0, snap.info.win, el))
        }
        Aim::Element(sel) => {
            let Seen::Window { snap, list, .. } = seen else {
                return None;
            };
            let el = sel.find_unique(snap)?;
            let n = list
                .items
                .iter()
                .find(|c| c.element_idx == el.idx)
                .map_or(0, |c| c.n);
            Some(Target::element(n, snap.info.win, el))
        }
        Aim::Point(x, y, under) => Some(Target::point(
            *x,
            *y,
            under.as_deref(),
            intent.for_models().trim(),
        )),
        Aim::Keys | Aim::Format(_) => Some(Target {
            n: 0,
            label: if let Aim::Format(cmd) = f.aim {
                let snap = seen.snapshot()?;
                if snap.info.win != win.win
                    || snap.info.title != win.title
                    || snap.info.bundle_id != win.bundle_id
                    || sysprompt::asks_to_allow(snap)
                {
                    return None;
                }
                cmd.chord().0.to_owned()
            } else {
                intent.keys.as_deref().map(copy::keys_label)?
            },
            role: KEYS_ROLE.into(),
            frame: None,
            element: None,
            path: None,
            point: None,
            secure: false,
            unread: false,
            menu: None,
        }),
        Aim::Menu(path) => Some(Target {
            n: 0,
            label: copy::menu_label(path),
            role: MENU_ROLE.into(),
            frame: None,
            element: None,
            path: None,
            point: None,
            secure: false,
            unread: false,
            menu: Some(path.clone()),
        }),
        Aim::App(_) => seen.target(1),
        // `target` never returns a wrapper.
        Aim::Value(_) | Aim::As(..) | Aim::Drag(..) => None,
    }
}

/// Deep think before the Stuck card: one Deep-role call with the window's screenshot (when this
/// agent may take it) and the numbered list. `None` (show the card) without an LLM, mid-
/// sentence, for a blackout app, when it finds nothing, or when it names what already failed:
/// that would only repeat it.
async fn deep_think(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    landed: &Landed,
) -> Option<Forced> {
    let llm = ctx.llm.clone()?;
    if intent.phase != Phase::EndOfTurn || !ctx.cfg.blackout_list().allows(&win.bundle_id) {
        return None;
    }
    let before = landed.before.as_ref()?;
    let action = landed.action?;
    let (label, frame) = landed.aimed.clone().unwrap_or_default();
    let typed = ctx.typed_secrets();
    let list = candidates::build_hiding(
        before,
        intent.for_models(),
        intent.hint,
        ctx.cfg.max_pick,
        &typed,
    );
    let lines: Vec<String> = list.items.iter().map(|c| c.line.clone()).collect();
    let tried = candidates::hide(
        &format!(
            "{} \"{label}\" did not do it: the window did not change as it should.",
            action_verb(action)
        ),
        &typed,
    );
    let (answer, png) = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return None,
        a = async {
            let png = verify::capture(ctx, win).await;
            let answer = fallback::deep_on_stuck(
                ctx, &llm, before.info.frame, intent.for_models(), &tried, &lines, png.clone(),
            )
            .await;
            (answer, png)
        } => a,
    };
    let answer = answer?;
    ctx.tracer.mark(
        DEEP_THINK,
        Some(intent.utterance),
        Some(&ctx.name),
        json!({"answer": format!("{answer:?}")}),
    );
    let aim = match answer {
        DeepAnswer::Element(n) => {
            let c = list.by_n(n)?;
            let el = before.elements.iter().find(|e| e.idx == c.element_idx)?;
            (el.label != label).then(|| Aim::Element(Selector::of(el)))?
        }
        DeepAnswer::Point(x, y) => {
            let again = frame.is_some_and(|f| f.contains(x, y));
            let clicks = matches!(action, ActionKind::Click | ActionKind::Select);
            if !clicks || again {
                return None;
            }
            // What is under the point says what clicking it does.
            let under = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => return None,
                t = read_under(ctx, png.as_deref(), before.info.frame, x, y) => t,
            };
            Aim::Point(x, y, under)
        }
    };
    Some(Forced {
        action,
        aim,
        conf: DEEP_CONF,
        drive: false,
        risk: None,
    })
}

// ---------------------------------------------------------------- ui helpers

fn show_problem(ctx: &AgentCtx, text: &str) {
    ctx.ui.send(CoreMsg::Bar(bar_problem(&ctx.name, text)));
}

fn show_waiting(ctx: &AgentCtx, text: &str) {
    ctx.ui.send(CoreMsg::Bar(bar_waiting(&ctx.name, text)));
}

fn clear(ctx: &AgentCtx, ids: &[u64]) {
    for id in ids {
        ctx.ui.send(CoreMsg::OverlayClear { id: Some(*id) });
    }
}

/// Clears this step's marks and idles the bar.
fn cancelled(ctx: &AgentCtx, ids: &[u64]) -> StepOutcome {
    clear(ctx, ids);
    ctx.ui.send(CoreMsg::Bar(bar_idle()));
    StepOutcome::Cancelled
}

// ---------------------------------------------------------------- training log

/// One line of the opt-in training log, filled in as the step goes.
struct Row {
    transcript: String,
    list: Vec<String>,
    n: Option<u32>,
    conf: f32,
    action: ActionKind,
}

#[derive(Serialize)]
struct RowOut<'a> {
    t_ns: u64,
    transcript: &'a str,
    list: &'a [String],
    pick: PickOut,
    action: ActionKind,
    outcome: &'static str,
}

#[derive(Serialize)]
struct PickOut {
    n: Option<u32>,
    conf: f32,
}

impl Row {
    fn new(intent: &Intent, seen: &Seen, n: Option<u32>, conf: f32, action: ActionKind) -> Self {
        Self {
            transcript: intent.text.clone(),
            list: seen.lines(),
            n,
            conf,
            action,
        }
    }

    fn finish(&self, out: &StepOutcome) -> RowOut<'_> {
        RowOut {
            t_ns: now_ns(),
            transcript: &self.transcript,
            list: &self.list,
            pick: PickOut {
                n: self.n,
                conf: self.conf,
            },
            action: self.action,
            outcome: out.kind(),
        }
    }
}

/// Appends the row as one JSON line, off the async worker so a slow volume never stalls the
/// agent. The error text never holds the row.
async fn append_row(path: &Path, row: &RowOut<'_>) -> Result<(), String> {
    let mut line = serde_json::to_string(row).map_err(|e| e.to_string())?;
    line.push('\n');
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?
            .write_all(line.as_bytes())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::{app_named_in, names_an_app};

    #[test]
    fn one_line_scroll_is_a_single_step_and_preserves_direction() {
        assert_eq!(super::scroll_lines("Scroll down one line"), -1);
        assert_eq!(super::scroll_lines("Scroll UP 1 line."), 1);
        assert_eq!(super::scroll_lines("Scroll down"), -super::SCROLL_LINES);
        assert_eq!(
            super::scroll_lines("Scroll up one page"),
            super::SCROLL_LINES
        );
    }

    fn apps(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// QA 2026-12-16 (s12, s13): a running app named anywhere is the app, possessive too.
    #[test]
    fn an_app_named_anywhere_is_the_app() {
        let running = apps(&[
            "Spotify",
            "TextEdit",
            "Preview",
            "Calculator",
            "Google Chrome",
        ]);
        for (said, want) in [
            (
                "spotify's kinda loud, knock it down a notch",
                Some("Spotify"),
            ),
            ("flip shuffle on spotify will ya", Some("Spotify")),
            ("skip this song in Spotify", Some("Spotify")),
            ("spotify will ya turn it up", Some("Spotify")),
            ("what's on the calculator", Some("Calculator")),
            ("reload chrome", Some("Google Chrome")),
            ("go back in the browser", None),
            // Never inside another word, never fuzzy.
            ("spotifyish noise", None),
            ("spotfiy is loud", None),
            // An everyday word is the app only when marked as one.
            ("preview the attachment", None),
            ("zoom in on preview", Some("Preview")),
            ("preview's window is tiny", Some("Preview")),
            ("open that pic in preview", Some("Preview")),
            // Two apps named: neither.
            ("copy from textedit into spotify", None),
        ] {
            assert_eq!(app_named_in(&running, said).as_deref(), want, "{said}");
        }
    }

    /// Review I2: an everyday word that is also a running app's name never takes the task
    /// from the window in front (TextEdit here) unless it is marked as an app.
    #[test]
    fn an_everyday_word_is_the_app_only_when_marked() {
        for (app, said, want) in [
            ("Cursor", "move the cursor to the end of the line", false),
            ("Cursor", "look at the cursor at the end of the line", false),
            ("T3 Code (Beta)", "look at T3 at the open editor", true),
            ("T3 Code", "look at T3 at the open editor", true),
            ("T3 Code (Beta)", "check the build in T3 Code", true),
            ("T3 Code (Beta)", "change cell T3", false),
            ("T3 Code (Beta)", "look at T3 and U3 in the table", false),
            ("Cursor", "open cursor", true),
            ("Cursor", "in cursor, run the tests", true),
            ("Cursor", "cursor's frozen", true),
            ("Cursor", "switch to cursor", true),
            ("Cursor", "go to cursor", true),
            ("Cursor", "quit cursor", true),
            ("Cursor", "hide cursor", true),
            ("Cursor", "close cursor", true),
            ("Cursor", "launch cursor", true),
            ("Slack", "type cut him some slack in the reply", false),
            ("Slack", "check slack", false),
            ("Slack", "post it in slack", true),
            ("Slack", "paste it into slack", true),
            ("Slack", "slack is being noisy", true),
            ("Cursor", "the cursor is stuck", false),
            ("Arc", "draw an arc", false),
            ("Things", "add things to the list", false),
            ("Bear", "bear with me", false),
            ("Notion", "i have no notion why", false),
            ("Linear", "make the gradient linear", false),
            ("Signal", "the signal is weak", false),
            ("Discord", "there's some discord on the team", false),
            ("Warp", "warp the image a bit", false),
            ("Spark", "that might spark joy", false),
            ("Craft", "craft a reply", false),
            ("Zoom", "zoom in", false),
            ("Zoom", "i need to zoom in", false),
            ("Zoom", "switch to zoom", true),
            ("Microsoft Word", "fix the last word", false),
            ("Microsoft Word", "paste it in word", true),
            ("Home", "i'm working from home", false),
        ] {
            let running = apps(&["TextEdit", app]);
            assert_eq!(
                app_named_in(&running, said).as_deref(),
                want.then_some(app),
                "{said}"
            );
        }
    }

    #[test]
    fn a_short_app_name_must_identify_one_running_app() {
        let running = apps(&["T3 Code", "T3 Code (Beta)"]);
        assert_eq!(app_named_in(&running, "look at T3 at the top tab"), None);
    }

    /// Distinctive names, and names of more than one word, need no mark.
    #[test]
    fn a_distinctive_name_is_the_app_anywhere() {
        for app in [
            "Spotify",
            "TextEdit",
            "Xcode",
            "Figma",
            "WhatsApp",
            "Telegram",
            "Safari",
            "Chrome",
            "Finder",
            "Calculator",
            "Visual Studio Code",
            "App Store",
        ] {
            let said = format!("is {} still busy", app.to_lowercase());
            assert_eq!(
                app_named_in(&apps(&[app]), &said).as_deref(),
                Some(app),
                "{said}"
            );
        }
    }

    /// The "open X" rule stays: an app's name inside a longer phrase after "open" is not the
    /// app ("open the attachment preview" stays in the window).
    #[test]
    fn names_an_app_still_wants_the_whole_object() {
        let running = apps(&["Preview", "Notes"]);
        assert!(!names_an_app(&running, "the attachment preview"));
        assert!(names_an_app(&running, "preview"));
        assert!(names_an_app(&running, "the notes app"));
    }
}
