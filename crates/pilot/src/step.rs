//! One action of the agent's loop: snapshot → the action the model chose → commit rules →
//! show → check eligibility → act → check.
//!
//! The agent's model picks every action ([`crate::drive`]); a step only carries it out. There
//! is no picker, rule or guess here that chooses what to act on. Cancellation is honoured at
//! every wait up to the commit point; after it, the driver call (and its one stale-element
//! retry) is issued and allowed to finish. A scroll can abandon a slow receipt or read-back on
//! Stop. Once dispatched it is never retried automatically. A second stale element means
//! nothing landed: the loop looks again and plans afresh.
//!
//! A pause (barge-in, or the user's Pause) holds the step before its commit point, both at the start and after the last read.
//! A paused step redraws its ghost cursor on resume.
//! A step whose cursor was drawn more than half its TTL ago refreshes it too, so the cursor is on screen when the action lands.
//!
//! Every read the action needs (whether an app runs) happens before the commit point, so
//! nothing new starts after a stop. After a stale element, only a Safe action may follow the
//! element into a re-read; a state change or a risky action is planned again.
//!
//! After the action, the check (`verify`): did the window change the way the action should
//! change it? What it saw goes back to the loop, whose next turn sees the window as it is.
//!
//! Nothing here activates an app or moves the user's cursor: the ghost cursor is an overlay mark, and no action waits for it to arrive.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::time::{Instant, sleep, sleep_until};
use wingsuit_hands::driver::Press;
use wingsuit_hands::{DriverError, Effect, ElementRef, ScrollPosition};
use wingsuit_proto::messages::{AgentState, CoreMsg, Mark};
use wingsuit_proto::screen::{ActionKind, Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::names;

use crate::agent::AgentCtx;
use crate::commit::{self, ActionClass};
use crate::confirm;
use crate::copy;
use crate::drive::observation::Standing;
use crate::drive::{edit, link};
use crate::loopdet::LoopVerdict;
use crate::risk::{self, RiskCategory};
use crate::skills::{Selector, fingerprint};
use crate::sysprompt;
use crate::ui::{bar_idle, bar_problem};
use crate::verify;
use crate::vision::{PressMark, press_mark};

pub(crate) mod scroll;
mod viewport;

/// What one step is asked to do.
#[derive(Debug, Clone, PartialEq)]
pub struct Intent {
    pub utterance: u64,
    /// What the action is, for the ghost cursor and the records: its target's label.
    pub text: String,
    /// The number the model called the element by, 0 for anything else.
    pub n: u32,
    /// Words to type exactly as given, or the whole value to write.
    pub dictation: Option<String>,
    /// The chord a `Shortcut` presses.
    pub keys: Option<String>,
    /// For a scroll: up, else down.
    pub up: bool,
    /// For a scroll: how many lines, else [`SCROLL_LINES`].
    pub lines: Option<i32>,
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
            StepOutcome::Answered { .. } => "answered",
        }
    }
}

/// A scroll moves this many lines, unless it says how many.
const SCROLL_LINES: i32 = 5;
// A wheel event is cheap, but the driver's generic RPC deadline is several seconds.
const SCROLL_DELIVERY: Duration = Duration::from_millis(900);
const SCROLL_READ: Duration = Duration::from_millis(500);
/// How far (points) a re-rendered element's centre may move and still be the same element.
const REFIND_RADIUS: f64 = 8.0;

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
/// The role given to a menu-bar command.
const MENU_ROLE: &str = "menu item";
/// The role given to an app to open.
const APP_ROLE: &str = "app";
/// The role given to a shortcut the task loop presses in the window.
const KEYS_ROLE: &str = "keys";
/// The role given to a point that only pixels located.
const POINT_ROLE: &str = "point";

/// What a step did, with what the controller needs to know about it beyond its outcome.
pub(crate) struct Stepped {
    pub out: StepOutcome,
    /// The window `open_app` returned, when the step opened an app.
    pub opened: Option<WindowInfo>,
    /// The action landed on the first try and its check passed.
    pub verified: bool,
    /// The commit class the landed action had.
    pub class: Option<ActionClass>,
    /// A risky action whose check failed: the bar's "can't tell" text. It was
    /// never tried again.
    pub cant_tell: Option<String>,
}

impl From<StepOutcome> for Stepped {
    /// An outcome with nothing landed.
    fn from(out: StepOutcome) -> Self {
        Self {
            out,
            opened: None,
            verified: false,
            class: None,
            cant_tell: None,
        }
    }
}

/// Why an attempt stopped before acting, beyond its outcome.
pub(crate) enum Halt {
    /// The same action met the same screen once too often.
    Looped,
    /// What the action is aimed at is not in the window any more.
    Lost,
    /// The driver refused the target before sending any text.
    FocusRefused,
}

/// One action the task loop chose (`drive.rs`).
struct Forced {
    action: ActionKind,
    aim: Aim,
    /// The loop judged it risky on its own (a Return that may send): it has this
    /// category whatever its label says.
    risk: Option<RiskCategory>,
    /// The loop's first write into this window's document body in the run: it is risky when
    /// the body, as read now, already holds words.
    first_write: bool,
}

/// What a forced action is aimed at.
pub(crate) enum Aim {
    /// A uniquely named link under a verified browser origin.
    Link(link::Request),
    /// An element of the window, found again by (role, label, path).
    Element(Selector),
    /// A point in global screen points, with the OCR text under it when there is any.
    Point(f64, f64, Option<String>),
    /// Keys chosen for this window. A focused field that needed the lent
    /// keyboard keeps that route through the same checks as any other key.
    Keys {
        foreground: bool,
        /// Return must read the same page as the draft. The shorter window
        /// snapshot can omit an editor near the end of the document.
        return_page: Option<crate::web::WebRequest>,
    },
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
struct Landed<'a> {
    /// The verified editor behind a proposed submission by click.
    click_draft: Option<&'a Element>,
    /// Generic planner actions must retain the same observation through the reads and the last pre-dispatch check.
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
    /// The window as the attempt saw it before acting.
    before: Option<WindowSnapshot>,
    /// What it says is the same, and the part of it that shows is not.
    moved: bool,
    /// Hand a verified page observation to its bound caller, never to another turn.
    page_after: Option<WindowSnapshot>,
    /// The commit class of the action that landed.
    class: Option<ActionClass>,
    /// The action the attempt chose.
    action: Option<ActionKind>,
    /// The attempt aimed the user's words at a password field: nothing of it may be logged or
    /// learned.
    secret: bool,
    /// What the driver said of the action that landed.
    effect: Option<Effect>,
    /// The window's pixels before a press whose result the window's text does not show.
    before_png: Option<Vec<u8>>,
    /// What such a press left in the pixels right after it.
    mark: Option<PressMark>,
}

impl Landed<'_> {
    /// The window is not as the plan saw it any more, for an action that needs it to be.
    /// Opening an app uses nothing of the window in front: only a hold stops it.
    fn outdated(&self, ctx: &AgentCtx, action: ActionKind) -> bool {
        self.ticket.as_ref().is_some_and(|t| match t.standing(ctx) {
            Ok(Standing::Current) => false,
            Ok(Standing::Moved) => action != ActionKind::Open,
            Ok(Standing::Held) | Err(_) => true,
        })
    }
}

/// A launch has no on-screen element to point at.
/// The pill names its destination before dispatch.
/// A pause replaces the pill, so show the preview again on resume.
/// Paths and URLs never belong in the event trace.
pub(crate) async fn preview_open(ctx: &AgentCtx, utterance: u64, label: &str) -> bool {
    let text = copy::step_text(ActionKind::Open, label);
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
        // Speech can close the gate again while the preview is sent.
        if !ctx.gate.is_paused() {
            return !ctx.cancel.is_cancelled();
        }
    }
}

/// One try at the step. See the module docs for the order and the commit point.
async fn attempt(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    forced: &Forced,
    landed: &mut Landed<'_>,
) -> StepOutcome {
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

    // 3. The window as it is now.
    let page_link = on_a_page(Some(&forced.aim));
    // A value written whole (`set`), not typed in.
    let value = matches!(forced.aim, Aim::Value(_));
    let changed = if page_link {
        link::UNVERIFIED
    } else {
        edit::CHANGED
    };
    let mut revision = viewport::revision(ctx, win);
    let mut seen = match forced.aim.target() {
        // The loop names the app to open: no window is read for it.
        Aim::App(_) => None,
        _ => match read_snapshot(ctx, win.win, intent, page_link).await {
            Ok(snap) => Some(snap),
            Err(DriverError::ScreenLocked) => {
                show_problem(ctx, copy::SCREEN_LOCKED);
                return StepOutcome::Blocked(copy::SCREEN_LOCKED.into());
            }
            Err(e) => return StepOutcome::Failed(e.to_string()),
        },
    };
    if landed.outdated(ctx, forced.action) {
        landed.halt = Some(Halt::Lost);
        return StepOutcome::Deferred;
    }
    landed.fingerprint = seen.as_ref().map(fingerprint);
    // 4. The loop's own target.
    let Some(mut target) = forced_target(seen.as_ref(), win, intent, forced) else {
        landed.halt = Some(Halt::Lost);
        return StepOutcome::Deferred;
    };
    let action = forced.action;
    landed.action = Some(action);

    let mut stale = 0u8;
    // Typing is kept only with words to type and a target that takes them; otherwise it
    // is a click (a menu command is pressed). A value written whole goes to the element
    // whatever it is: a pop-up takes its option that way, a slider its value.
    let action = if action == ActionKind::Type && !value && !takes_typing(&target) {
        ActionKind::Click
    } else {
        action
    };
    if target.secure && action == ActionKind::Type && intent.dictation.is_some() {
        landed.secret = true;
        ctx.typed_secret(intent.dictation.as_deref().unwrap_or_default());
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
    let class = classify(action, &target, keys, intent.dictation.is_some());
    // A point only pixels located, with no text under it: nothing says it is safe. Nor
    // does a loop action the loop itself judged risky, nor the run's first words added to a
    // document body that already holds some, in any app.
    let adds_to_body = forced.first_write
        && action == ActionKind::Type
        && intent.dictation.is_some()
        && target.filled
        && target
            .frame
            .is_some_and(|f| commit::is_document_body(win.frame, &target.role, f));
    let class = if target.unread || forced.risk.is_some() || adds_to_body {
        ActionClass::Risky
    } else {
        class
    };
    let risky = class == ActionClass::Risky;
    // A drag needs somewhere to let go: only the task loop's own drag names one.
    let dropped = matches!(forced.aim, Aim::Drag(..));
    if action == ActionKind::Focus || (action == ActionKind::Drag && !dropped) {
        return StepOutcome::Failed(format!("{} is not supported", action_verb(action)));
    }
    if action == ActionKind::Shortcut && keys.is_none() {
        return StepOutcome::Failed(copy::NO_SHORTCUT.to_string());
    }

    // 7. Dry run.
    if ctx.cfg.dry_run {
        return StepOutcome::WouldDo {
            action,
            label: target.label,
            n: intent.n,
        };
    }

    // A risky action still requires a live shell throughout the preview.
    let review = if risky {
        match confirm::begin(ctx) {
            Ok(epoch) => Some(epoch),
            Err(out) => return out,
        }
    } else {
        None
    };
    // Bind a generic planner's approval to the actual preview. A
    // window can replace its document without a hand or wheel event.
    let reviewed = review.is_some()
        && landed.ticket.as_ref().is_some_and(|t| t.managed())
        && seen.as_ref().is_some();

    // Repeated manual scrolls are intentional. A planner scrolling the same
    // unchanged view indefinitely is stuck, even if it changes element numbers.
    if let Some(snap) = seen.as_ref() {
        let key = if action == ActionKind::Scroll {
            format!("scroll:{:?}:{}", win.win, scroll_lines(intent))
        } else {
            format!("{}:{}:{}", action_verb(action), target.role, target.label)
        };
        // The task loop sees its own history: coming back to a screen (another round)
        // is its call. Only the same action on a screen it did not change, or scroll, is stuck.
        let mut loops = ctx.loops.lock().unwrap_or_else(|e| e.into_inner());
        let verdict = loops.observe_in_a_row(snap.digest() ^ snap.view(), &key);
        drop(loops);
        if let LoopVerdict::Loop { .. } = verdict {
            landed.halt = Some(Halt::Looped);
            landed.before = Some(snap.clone());
            return StepOutcome::Deferred;
        }
    }

    // 8. Show it immediately and take the one read needed for verification.
    // The action never waits for the pointer. The read may not outlive a stop.
    let cursor = show_cursor(ctx, win, intent, &target, action);
    let mut drawn_at = Instant::now();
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
            match action {
                ActionKind::Open => (Some(app_running(ctx, &target.label).await), None, None),
                ActionKind::Scroll if !page_link => {
                    viewport = scroll_position(ctx, win, &target).await;
                    (None, None, None)
                }
                _ if target.menu.is_some() => (None, app_windows(ctx, win.win.pid).await, None),
                ActionKind::Click | ActionKind::Select | ActionKind::Drag
                    if seen.is_some() =>
                    (None, None, verify::capture(ctx, win).await),
                _ => (None, None, None),
            }
        } => before,
    };

    // 9. A pause (barge-in or the user's Pause) still holds the step
    // before the commit point. There is no timed wait.
    // Whether the step was held by a pause: the cursor's TTL may have run out meanwhile.
    let mut held = false;
    loop {
        held |= ctx.gate.is_paused();
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return cancelled(ctx, &[cursor]),
            () = ctx.gate.wait() => {}
        }
        if landed.outdated(ctx, action) {
            clear(ctx, &[cursor]);
            landed.halt = Some(Halt::Lost);
            return StepOutcome::Deferred;
        }
        if std::mem::take(&mut held) {
            // The app may have closed (or opened) its windows while the step was held: read
            // again, still before the commit point and still raced against a stop.
            if was_running.is_some() {
                tokio::select! {
                    biased;
                    () = ctx.cancel.cancelled() => return cancelled(ctx, &[cursor]),
                    running = app_running(ctx, &target.label) => was_running = Some(running),
                }
            }
            // The user may have scrolled during the pause.
            // Never count that movement toward this instruction.
            if viewport.is_some() {
                viewport = scroll_position(ctx, win, &target).await;
            }
            // Redraw in place with a fresh TTL.
            draw_cursor(ctx, cursor, win, intent, &target, action);
            drawn_at = Instant::now();
        }
        let current_revision = viewport::revision(ctx, win);
        if revision != current_revision {
            revision = current_revision;
            // Page, text and dictation actions have stronger
            // mandatory readbacks below. Other UI targets need a fresh
            // identity and preview when the user has moved the viewport.
            if !page_link
                && (target.element.is_some() || target.point.is_some())
                && action != ActionKind::Scroll
            {
                let refreshed = tokio::select! {
                    biased;
                    ()=ctx.cancel.cancelled()=>return cancelled(ctx,&[cursor]),
                    result=viewport::refresh(ctx,win,intent,seen.as_ref(),&target)=>result,
                };
                let Some((current, updated)) = refreshed else {
                    clear(ctx, &[cursor]);
                    return StepOutcome::Failed(
                        "The view moved and I couldn't identify the same control again.".into(),
                    );
                };
                let moved = target.frame != updated.frame;
                target = updated;
                seen = Some(current);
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
        if review.is_some_and(|epoch| !review_intact(ctx, epoch)) {
            return review_lost(ctx, &[cursor]);
        }
        // Recheck the browser origin after the read or pause.
        // Use the new element token only while the proof still holds.
        if page_link || reviewed {
            let f = forced;
            let snap = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => return cancelled(ctx, &[cursor]),
                snap = read_snapshot(ctx, win.win, intent, page_link) => snap,
            };
            let fresh = snap
                .ok()
                .filter(|_| edit::leased(ctx, win.win))
                .filter(|s| !reviewed || seen.as_ref().is_some_and(|old| same_review(old, s)));
            let Some((fresh, updated)) = fresh
                .and_then(|s| forced_target(Some(&s), win, intent, f).map(|target| (s, target)))
            else {
                // This refusal precedes dispatch. A caller can re-observe
                // the page and bind a still-eligible target. A driver's
                // error after dispatch never carries this guarantee.
                if page_link || reviewed {
                    landed.halt = Some(Halt::Lost);
                }
                clear(ctx, &[cursor]);
                return StepOutcome::Failed(changed.into());
            };
            target = updated;
            if action == ActionKind::Scroll {
                target.label = scroll_direction(intent).into();
            }
            seen = Some(fresh);
        }
        // 10. Commit point. The last cancellation (and pause) check before the driver call.
        if ctx.cancel.is_cancelled() {
            return cancelled(ctx, &[cursor]);
        }
        if !ctx.gate.is_paused() && viewport::revision(ctx, win) == revision {
            break;
        }
    }
    // A slow read can outlast the cursor's TTL: past half of it, redraw in place so the
    // cursor is on screen when the action lands.
    let half_ttl = Duration::from_millis(u64::from(ctx.cfg.mark_ttl_ms) / 2);
    if drawn_at.elapsed() > half_ttl {
        draw_cursor(ctx, cursor, win, intent, &target, action);
    }
    if risky {
        let category = risk::both(risk::category(risk_words(&target), keys), forced.risk)
            .unwrap_or(RiskCategory::Other);
        confirm::auto_approve(ctx, intent.utterance, category);
    }
    // The last look at the cancel token, right before the driver call.
    if ctx.cancel.is_cancelled() {
        return cancelled(ctx, &[cursor]);
    }
    if review.is_some_and(|epoch| !review_intact(ctx, epoch)) {
        return review_lost(ctx, &[cursor]);
    }
    // A newly planned key in a field that explicitly required the keyboard
    // goes through the host's loan once, with a fresh focus check there.
    if matches!(
        forced.aim,
        Aim::Keys {
            foreground: true,
            ..
        }
    ) {
        clear(ctx, &[cursor]);
        return StepOutcome::NeedsForeground(copy::borrow(&win.app_name));
    }
    // From here on nothing waits on the pause gate. Scroll can abandon the
    // receipt, but must still remember the attempt if speech changes.

    // Only a Safe action may follow its element into a re-read. A re-layout (a new row
    // at the top of a fixed list) must never put a risky action on another row.
    let may_refind = class == ActionClass::Safe;

    // A page the person goes to after this is not the action's doing.
    let uses = viewport::uses(ctx, win);

    // 11–12. Act; one re-snapshot and retry on a stale element, then ask.
    let mut current = target;
    let mut lost_scroll = None;
    let acted = loop {
        if landed.outdated(ctx, action) {
            clear(ctx, &[cursor]);
            landed.halt = Some(Halt::Lost);
            return StepOutcome::Deferred;
        }
        match act(
            ctx,
            cursor,
            win,
            intent,
            action,
            &current,
            was_running == Some(true),
            Some(&forced.aim),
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
                return uncertain_scroll(ctx, cursor);
            }
            Err(DriverError::StaleElement(_)) if page_link => {
                clear(ctx, &[cursor]);
                return StepOutcome::Failed(changed.into());
            }
            Err(DriverError::StaleElement(_)) if stale < 2 => {
                stale += 1;
                let snap = match read_snapshot(ctx, win.win, intent, false).await {
                    Ok(snap) => snap,
                    Err(e) => break Err(e),
                };
                let refound = match seen.as_ref() {
                    Some(before) if stale == 1 && may_refind => refind(before, &snap, &current),
                    _ => None,
                };
                seen = Some(snap);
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
            landed.before = seen.clone();
            // Never repeat a risky action that may have landed, or type a password twice.
            landed.retry = current.element.is_some()
                && !current.secure
                && !risky
                && (matches!(action, ActionKind::Click | ActionKind::Select)
                    || (action == ActionKind::Type && intent.dictation.is_some()));
            landed.class = Some(class);
            // 13. Check what changed.
            let check = match (seen.as_ref(), was_running) {
                (Some(before), _) => Check::Window(before),
                (None, Some(was_running)) => Check::App {
                    name: &current.label,
                    was_running,
                },
                (None, None) => Check::Nothing,
            };
            let (changed, passed, after, mark) = check_action(
                ctx,
                win,
                intent,
                check,
                Acted {
                    action,
                    submission: landed.ticket.as_ref().filter(|_| risky).and_then(|ticket| {
                        let before = seen.as_ref()?;
                        let field = if keys.is_some_and(crate::drive::is_bare_return) {
                            before.elements.iter().find(|e| e.focused)?
                        } else {
                            let draft = landed.click_draft?;
                            let current = Selector::of(draft).find_unique(before)?;
                            if current.label != draft.label || current.value != draft.value {
                                return None;
                            }
                            current
                        };
                        Some((ticket, field))
                    }),
                    value,
                    page: page_link,
                    viewport,
                    lost_scroll,
                    target: &current,
                    effect,
                    before_png: before_png.as_deref(),
                    menu: current.menu.is_some().then(|| windows_before.take()),
                    uses,
                },
            )
            .await;
            landed.passed = passed;
            landed.mark = mark;
            landed.moved = !changed
                && seen
                    .as_ref()
                    .zip(after.as_ref())
                    .is_some_and(|(before, after)| before.view() != after.view());
            landed.before_png = before_png;
            if action == ActionKind::Scroll && passed.is_none() {
                return uncertain_scroll(ctx, cursor);
            }
            // A whole value written again replaces it again: never a doubled write.
            let uncertain_write = action == ActionKind::Type
                && intent.dictation.is_some()
                && !value
                && current.menu.is_none()
                && passed != Some(true)
                && (changed
                    || after.is_none()
                    || matches!(effect, Effect::Unconfirmed | Effect::Confirmed));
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
            StepOutcome::Done {
                action,
                label: current.label,
                n: intent.n,
                changed,
            }
        }
        // The loop's own action never asks a person which one: it is lost, and the loop
        // plans again from a fresh look.
        Err(DriverError::StaleElement(_)) if stale <= 2 => {
            clear(ctx, &[cursor]);
            landed.halt = Some(Halt::Lost);
            StepOutcome::Deferred
        }
        Err(DriverError::ScreenLocked) => {
            clear(ctx, &[cursor]);
            show_problem(ctx, copy::SCREEN_LOCKED);
            StepOutcome::Blocked(copy::SCREEN_LOCKED.into())
        }
        Err(error)
            if action == ActionKind::Type
                && !value
                && current.element.is_some()
                && intent.dictation.is_some()
                && error.is_focus_refusal() =>
        {
            clear(ctx, &[cursor]);
            landed.halt = Some(Halt::FocusRefused);
            StepOutcome::Deferred
        }
        Err(DriverError::BackgroundUnsupported(_)) => {
            clear(ctx, &[cursor]);
            // The pilot asks to borrow the screen, once the agent is not paused.
            StepOutcome::NeedsForeground(copy::borrow(&win.app_name))
        }
        // A menu command gone or greyed out by the time it was pressed.
        Err(DriverError::NotFound(_)) if current.menu.is_some() => {
            clear(ctx, &[cursor]);
            StepOutcome::Failed(copy::menu_gone(&current.label))
        }
        // An app that never started: plain words.
        Err(DriverError::NotFound(_)) if action == ActionKind::Open => {
            clear(ctx, &[cursor]);
            StepOutcome::Failed(copy::didnt_open(&current.label))
        }
        Err(DriverError::Timeout | DriverError::Io(_))
            if matches!(
                action,
                ActionKind::Type | ActionKind::Shortcut | ActionKind::Click | ActionKind::Select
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
            StepOutcome::Blocked(text.into())
        }
        Err(e) => {
            clear(ctx, &[cursor]);
            StepOutcome::Failed(e.to_string())
        }
    }
}

/// What one of the task loop's actions did.
pub(crate) struct DriveActed {
    pub page_after: Option<WindowSnapshot>,
    pub stepped: Stepped,
    /// Present only when the action stopped before sending input.
    pub halt: Option<Halt>,
    /// The driver says the click it sent probably did nothing (the control doesn't take a press,
    /// as Dia's page buttons often don't), and the window showed no change.
    pub noop: bool,
    /// The window says the same as before and shows another part of it: it scrolled.
    pub moved: bool,
    /// The window's pixels before the action, when they were taken.
    pub before_png: Option<Vec<u8>>,
    /// What a press the window's text does not show left in its pixels, right after it.
    pub mark: Option<PressMark>,
}

/// One action the task loop chose, through the step's own pipeline from the blackout check
/// on: the commit rules (the risk floor and shell checks), the ghost cursor, background
/// delivery, the check after it and the undo log. The model chose it, so it is taken at full
/// confidence; it is never retried or composed: the loop looks
/// again and decides. `risk` makes it risky in that category whatever its label says (a Return
/// that may send). `first_write` is the run's first write into this window's document body: it
/// is risky when the body, as read at the action, already holds words.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn drive_planned_action(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    action: ActionKind,
    aim: Aim,
    risk: Option<RiskCategory>,
    first_write: bool,
    ticket: &crate::drive::observation::Ticket,
    click_draft: Option<&Element>,
) -> DriveActed {
    drive_action_inner(
        ctx,
        win,
        intent,
        action,
        aim,
        risk,
        first_write,
        Landed {
            click_draft,
            ticket: Some(ticket.clone()),
            ..Landed::default()
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn drive_action_inner(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    action: ActionKind,
    aim: Aim,
    risk: Option<RiskCategory>,
    first_write: bool,
    mut landed: Landed<'_>,
) -> DriveActed {
    let forced = Forced {
        action,
        aim,
        risk,
        first_write,
    };
    let out = attempt(ctx, win, intent, &forced, &mut landed).await;
    let cant_tell = match &out {
        // An app that opened shows itself: the loop looks for its window next.
        StepOutcome::Done { action, label, .. }
            if *action != ActionKind::Open
                && landed.passed != Some(true)
                && landed.class == Some(ActionClass::Risky) =>
        {
            if *action == ActionKind::Shortcut
                && intent
                    .keys
                    .as_deref()
                    .is_some_and(crate::drive::is_bare_return)
            {
                Some(copy::return_unverified(landed.passed.is_some()).into())
            } else {
                Some(copy::cant_tell(label))
            }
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
            opened: landed.opened,
            verified,
            class: landed.class,
            cant_tell,
        },
        halt: landed.halt,
        noop,
        moved: landed.moved,
        before_png: landed.before_png,
        mark: landed.mark,
    }
}

// ---------------------------------------------------------------- what the step acts on

/// The thing an action is aimed at.
struct Target {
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
    /// Always risky.
    unread: bool,
    /// A menu-bar command: its path, pressed with `press_menu`. Its label is the path as
    /// shown ("Playback › Play").
    menu: Option<Vec<String>>,
    /// The element holds words: a text value that is not blank.
    filled: bool,
}

impl Target {
    fn element(win: WindowRef, el: &Element) -> Self {
        Self {
            label: el.label.clone(),
            role: el.role.clone(),
            frame: Some(el.frame),
            element: Some(ElementRef::from_element(win, el)),
            path: Some(el.path.clone()),
            point: None,
            secure: verify::is_secure(el),
            unread: false,
            menu: None,
            filled: el.value.as_deref().is_some_and(|v| !v.trim().is_empty()),
        }
    }

    /// Something that is no element of the window: an app, a chord, a menu command.
    fn named(label: &str, role: &str) -> Self {
        Self {
            label: label.to_string(),
            role: role.to_string(),
            frame: None,
            element: None,
            path: None,
            point: None,
            secure: false,
            unread: false,
            menu: None,
            filled: false,
        }
    }

    /// Something only pixels located: clicked at its centre.
    fn pixels(label: &str, role: &str, frame: Rect) -> Self {
        Self {
            frame: Some(frame),
            point: Some(frame.center()),
            ..Self::named(label, role)
        }
    }

    /// A point only pixels located: labelled by the text under it when there is any, else by
    /// the action's own words and `unread`.
    fn point(x: f64, y: f64, under: Option<&str>, said: &str) -> Self {
        let at = Rect {
            x,
            y,
            w: 0.0,
            h: 0.0,
        };
        Self {
            unread: under.is_none(),
            ..Self::pixels(under.unwrap_or(said), POINT_ROLE, at)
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
    Some(Target::element(after.info.win, now[i]))
}

/// Whether `app` has a window to work in, on any desktop. A running app with only hidden
/// windows (the user closed its last one) counts as not running, so "open X" asks it for one.
pub(crate) async fn app_running(ctx: &AgentCtx, app: &str) -> bool {
    let has = |ws: Vec<WindowInfo>| ws.iter().any(|w| w.app_name.eq_ignore_ascii_case(app));
    // The listing of what is on screen is the cheap one.
    ctx.driver.visible_windows().await.is_ok_and(has)
        || ctx.driver.workable_windows().await.is_ok_and(has)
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

fn uncertain_scroll(ctx: &AgentCtx, cursor: u64) -> StepOutcome {
    clear(ctx, &[cursor]);
    let note = "I couldn't confirm the scroll, so I stopped.";
    if ctx.cancel.is_cancelled() {
        return StepOutcome::Cancelled;
    }
    show_problem(ctx, note);
    StepOutcome::Blocked(note.into())
}

fn scroll_direction(intent: &Intent) -> &'static str {
    if intent.up { "up" } else { "down" }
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

/// The lines a scroll moves: positive up, negative down (`Driver::scroll`).
fn scroll_lines(intent: &Intent) -> i32 {
    let lines = intent.lines.unwrap_or(SCROLL_LINES);
    if intent.up { lines } else { -lines }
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

/// Whether `win`'s app opens web links (`Driver::opens_web`): a browser, whatever it is called.
fn browser_window(ctx: &AgentCtx, win: &WindowInfo) -> bool {
    ctx.driver.opens_web(&win.bundle_id)
}

/// Nobody can answer a question or a card: headless, or the shell has already left.
pub(crate) fn nobody_there(ctx: &AgentCtx) -> bool {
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

// ---------------------------------------------------------------- show and recheck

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
    // Only a mark that was drawn is traced.
    if send_cursor(ctx, id, win, (x, y), action, &shown) {
        ctx.tracer.mark(
            names::OVERLAY_SHOWN,
            Some(intent.utterance),
            Some(&ctx.name),
            json!({"mark": "ghost_cursor", "action": action, "label": target.label, "n": intent.n}),
        );
    }
}

/// Show the agent's pointer at the action's screen coordinates, even in the background.
/// The action never waits for it.
/// Returns the mark's id.
pub(crate) fn show_press(
    ctx: &AgentCtx,
    win: &WindowInfo,
    at: (f64, f64),
    action: ActionKind,
) -> u64 {
    let id = ctx.ids.next();
    // Only a mark that was drawn is traced.
    if send_cursor(ctx, id, win, at, action, "") {
        ctx.tracer.mark(
            names::OVERLAY_SHOWN,
            None,
            Some(&ctx.name),
            json!({"mark": "ghost_cursor", "action": action}),
        );
    }
    id
}

/// How long an item stays where it is after the drag is sent, as measured on screen.
const DRAG_HOLD: Duration = Duration::from_millis(100);
/// How often the pointer moves on: short enough for its glides to join into one motion.
const DRAG_TICK: Duration = Duration::from_millis(50);
/// How many ticks the item takes to reach the drop, as measured on screen.
const DRAG_TICKS: u32 = 12;

/// Runs `drag` while the agent's own pointer, mark `id`, goes with the item from `from` to `to`.
/// The driver reports nothing before the drop, so the pointer keeps the measured pace.
/// The drag never waits for it.
pub(crate) async fn follow_drag<T>(
    ctx: &AgentCtx,
    id: u64,
    win: &WindowInfo,
    from: (f64, f64),
    to: (f64, f64),
    drag: impl Future<Output = T>,
) -> T {
    let began = Instant::now();
    tokio::pin!(drag);
    // One stop of the pointer for each tick.
    for tick in 1..=DRAG_TICKS {
        tokio::select! {
            biased;
            // A drag that ended early, or was refused, moves the pointer no further.
            done = &mut drag => return done,
            () = sleep_until(began + DRAG_HOLD + DRAG_TICK * tick) => {}
        }
        // The share of the way done.
        let part = f64::from(tick) / f64::from(DRAG_TICKS);
        let at = (
            from.0 + (to.0 - from.0) * part,
            from.1 + (to.1 - from.1) * part,
        );
        send_cursor(ctx, id, win, at, ActionKind::Drag, "");
    }
    drag.await
}

/// Sends the ghost cursor at `(x, y)`, with a fresh TTL.
/// False when nothing was drawn, because a cursor for a window on another desktop would point at whatever is on screen instead.
fn send_cursor(
    ctx: &AgentCtx,
    id: u64,
    win: &WindowInfo,
    (x, y): (f64, f64),
    action: ActionKind,
    label: &str,
) -> bool {
    if win.other_desktop {
        return false;
    }
    let doing = copy::step_text(action, label);
    ctx.ui.send(CoreMsg::OverlayDraw {
        id,
        mark: Mark::GhostCursor {
            agent: ctx.name.clone(),
            x,
            y,
            label: format!("{} · {}", ctx.name, doing.trim_end()),
            state: AgentState::Working,
        },
        ttl_ms: Some(ctx.cfg.mark_ttl_ms),
    });
    true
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

/// A new connection cannot inherit approval from the previous one.
/// A receiver keeps the generation from the start of this turn, even if a
/// disconnect and reconnect are coalesced into a single notification.
pub(crate) fn review_intact(ctx: &AgentCtx, epoch: u64) -> bool {
    ctx.shell.as_ref().is_none_or(|rx| {
        let attached = rx.borrow();
        *attached && !attached.has_changed()
    }) && ctx.ui.review_epoch() == Some(epoch)
}

pub(crate) fn review_lost(ctx: &AgentCtx, ids: &[u64]) -> StepOutcome {
    if ctx.cancel.is_cancelled() {
        return cancelled(ctx, ids);
    }
    clear(ctx, ids);
    show_problem(ctx, copy::REVIEW_LOST);
    StepOutcome::Blocked(copy::REVIEW_LOST.into())
}

/// An approval covers one unchanged view. Ignore opaque driver token
/// churn, but reject a new recipient, field, button, focus or permission.
fn same_review(before: &WindowSnapshot, after: &WindowSnapshot) -> bool {
    before.info == after.info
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

// ---------------------------------------------------------------- act and check

/// Issues the driver call. `running` (Open only) skips the launch of an app that is already
/// running: `open_app` never activates anything, so there is nothing left to do. Returns the
/// window `open_app` gave back, for an app it opened, and what the driver could prove.
/// `cursor` is the mark of the agent's own pointer, which goes with a dragged item.
#[allow(clippy::too_many_arguments)]
async fn act(
    ctx: &AgentCtx,
    cursor: u64,
    win: &WindowInfo,
    intent: &Intent,
    action: ActionKind,
    target: &Target,
    running: bool,
    aim: Option<&Aim>,
) -> Result<(Option<WindowInfo>, Effect), DriverError> {
    let mut span = ctx
        .tracer
        .start(names::DRIVER_ACTION)
        .utterance(intent.utterance)
        .agent(&ctx.name)
        .attr("action", json!(action))
        .attr("label", json!(target.label))
        .attr("n", json!(intent.n))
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
    let res = match (action, &target.element) {
        // A menu command is pressed, whatever the action said.
        (ActionKind::Click | ActionKind::Select | ActionKind::Type, _) if target.menu.is_some() => {
            let path = target.menu.as_deref().unwrap_or_default();
            d.press_menu(s, win.win, path).await.map(Some)
        }
        (ActionKind::Open, _) if running => Ok(None),
        (ActionKind::Open, _) => d.open_app(s, &target.label).await.map(|w| {
            opened = Some(w);
            None
        }),
        (ActionKind::Shortcut, _) => match intent.keys.as_deref() {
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
                Some(from) => {
                    let drag = d.drag(s, win.win, from, *to);
                    follow_drag(ctx, cursor, win, from, *to, drag)
                        .await
                        .map(Some)
                }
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
            // One part of a page's date or time takes its number typed, and no value.
            Some(text) if on_a_page(aim) && target.role == "AXIncrementor" => {
                d.type_slowly(s, el, text).await.map(Some)
            }
            Some(text) if matches!(aim, Some(Aim::Value(_))) => {
                // A page in Safari puts a value set from outside into the field that has the focus
                // too, which is the last one filled in. Pressed first, the field meant has it.
                if in_a_page(aim, target) && commit::is_text_role(&target.role) {
                    let _ = d.click(s, el).await;
                }
                let set = d.set_value(s, el, text).await;
                if !on_a_page(aim) || target.role != "AXPopUpButton" {
                    set.map(Some)
                } else {
                    // A browser may hand over a drop-down only by a script the person never
                    // allowed, or tell nothing of its options while it is closed: the option's
                    // name is typed into it, closed, as by hand.
                    match set {
                        Err(refused @ (DriverError::Permission(_) | DriverError::NotFound(_))) => {
                            pick_typed(ctx, win, target, el, text, refused)
                                .await
                                .map(Some)
                        }
                        done => done.map(Some),
                    }
                }
            }
            Some(text) => d.type_text(s, el, text).await.map(Some),
            None => d.click(s, el).await.map(Some),
        },
        (ActionKind::Scroll, Some(el)) => {
            scroll_call(ctx, SCROLL_DELIVERY, d.scroll(s, el, scroll_lines(intent)))
                .await
                .map(Some)
        }
        _ => Err(DriverError::NotFound(format!(
            "no {} target",
            action_verb(action)
        ))),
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

/// How long typed text may take to show in its field, and how often the field is read for it.
pub(crate) const PAGE_TEXT_WAIT: Duration = Duration::from_millis(800);
const NATIVE_TEXT_WAIT: Duration = Duration::ZERO;
pub(crate) const TEXT_POLL: Duration = Duration::from_millis(60);

/// Whether the action is aimed at a control of a verified web page.
fn on_a_page(aim: Option<&Aim>) -> bool {
    aim.is_some_and(|a| {
        matches!(
            a.target(),
            Aim::Link(_)
                | Aim::Keys {
                    return_page: Some(_),
                    ..
                }
        )
    })
}

/// Whether `target` is in a web page: the one worked on, or one an app shows in its window.
fn in_a_page(aim: Option<&Aim>, target: &Target) -> bool {
    let path = target.path.as_deref().unwrap_or_default();
    on_a_page(aim) || path.split('/').any(|part| part == "AXWebArea")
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
    action: ActionKind, // what was done
    /// Binds any delayed check of a possible send to this observation.
    submission: Option<(&'a crate::drive::observation::Ticket, &'a Element)>,
    /// A whole value written with `set_value` (`set`): the check reads the value back.
    value: bool,
    page: bool,                                    // it acted on a link of a web page
    viewport: Option<ScrollPosition>,              // where the view was before a scroll
    lost_scroll: Option<&'a scroll::ReceiptGuard>, // set when a scroll's receipt never came
    target: &'a Target,                            // what it was done to
    effect: Effect,                                // what the driver says it did
    /// The window's pixels before the action, when this agent may take them.
    before_png: Option<&'a [u8]>,
    /// For a menu command: the app's window ids before the press, when they could be read.
    menu: Option<Option<Vec<u32>>>,
    uses: u64, // the person's clicks and keys in the window until the action
}

/// The ids of app `pid`'s windows on screen, sorted; `None` when they cannot be read.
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

/// Whether the app's windows came or went (File › New) since `before`.
async fn windows_moved(ctx: &AgentCtx, win: &WindowInfo, before: &Option<Vec<u32>>) -> bool {
    match before {
        Some(was) => app_windows(ctx, win.win.pid)
            .await
            .is_some_and(|now| &now != was),
        None => false,
    }
}

/// A browser often acknowledges a click well before the next page loads. A
/// focus ring, a disappearing toolbar and unrelated pixel changes prove
/// nothing. Poll only the leased window, and never dispatch the click again.
/// `None` too once the person clicked or typed there: the page may be one they went to.
async fn link_destination(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    before: &WindowSnapshot,
    uses: u64, // the person's clicks and keys there until the click
) -> Option<WindowSnapshot> {
    let old = crate::web::page_address(before, win)?;
    let ours =
        || !ctx.gate.is_paused() && edit::leased(ctx, win.win) && viewport::uses(ctx, win) == uses;
    let read = async {
        for delay in [0, 60, 100, 180, 300, 480, 550] {
            if delay > 0 {
                sleep(Duration::from_millis(delay)).await;
            }
            if !ours() {
                break;
            }
            let Ok(next) = read_snapshot(ctx, win.win, intent, true).await else {
                continue;
            };
            if next.info.win != win.win
                || next.info.bundle_id != win.bundle_id
                || !sysprompt::usable(&next.info)
                || !ours()
            {
                break;
            }
            if let Some(address) = crate::web::page_address(&next, &next.info)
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
/// `None` when paused, off the lease, in another window, used by the person since, or when nothing
/// changed.
async fn changed_in_place(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    before: &WindowSnapshot,
    uses: u64, // the person's clicks and keys there until the click
) -> Option<WindowSnapshot> {
    let old = crate::web::page_address(before, win)?;
    let ours =
        || !ctx.gate.is_paused() && edit::leased(ctx, win.win) && viewport::uses(ctx, win) == uses;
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
        && crate::web::page_address(&after, &after.info) == Some(old)
        && verify::check(before, &after, None).ok)
        .then_some(after)
}

/// A persistent window can reuse a generically named editor when the user
/// changes the active item. Check the surrounding context as well as the field.
pub(crate) fn same_editor_context(before: &WindowSnapshot, after: &WindowSnapshot) -> bool {
    fn context(snap: &WindowSnapshot) -> impl Iterator<Item = (&str, &str, Option<&str>, bool)> {
        snap.elements
            .iter()
            .filter(|e| e.role == "AXHeading" || e.selected)
            .map(|e| {
                let value = e
                    .value
                    .as_deref()
                    .filter(|_| !commit::is_text_role(&e.role));
                (e.role.as_str(), e.label.as_str(), value, e.selected)
            })
    }
    context(before).eq(context(after))
}

/// A new message can add headings or scroll older rows out of the tree.
/// A changed transcript needs a new copy of the exact draft outside the
/// editor. The caller also verifies the document and the cleared field.
pub(crate) fn submission_context(
    before: &WindowSnapshot,
    after: &WindowSnapshot,
    draft: &str,
) -> bool {
    if same_editor_context(before, after) {
        return true;
    }
    fn headings(s: &WindowSnapshot) -> impl Iterator<Item = &str> {
        s.elements
            .iter()
            .filter(|e| e.role == "AXHeading")
            .map(|e| e.label.as_str())
    }
    fn selection(s: &WindowSnapshot) -> impl Iterator<Item = (&str, &str)> {
        s.elements
            .iter()
            .filter(|e| e.selected)
            .map(|e| (e.role.as_str(), e.label.as_str()))
    }
    let copies = |s: &WindowSnapshot| {
        s.elements
            .iter()
            .filter(|e| {
                e.role == "AXStaticText"
                    && !verify::is_secure(e)
                    && (e.label == draft || e.value.as_deref() == Some(draft))
                    // Rich editors mirror their own value in a static child.
                    // Only count copies outside editable controls.
                    && !e.path.split('/').any(commit::is_text_role)
            })
            .count()
    };
    let mut current = headings(after);
    let appended =
        headings(before).all(|label| current.next() == Some(label)) && current.next().is_some();
    let same_topic = headings(before).next().is_some_and(|label| {
        !label.trim().is_empty()
            && before.info.title.contains(label)
            && headings(after).next() == Some(label)
    });
    !draft.trim().is_empty()
        && before.info.title == after.info.title
        && selection(before).eq(selection(after))
        && (appended || same_topic)
        && copies(after) > copies(before)
}

/// Editors can clear a draft a few frames after a submission. Recheck the field
/// that held it, never treating unrelated updates as a late acknowledgement.
async fn draft_cleared(
    ctx: &AgentCtx,
    before: &WindowSnapshot,
    intent: &Intent,
    ticket: &crate::drive::observation::Ticket,
    field: &Element,
    page: bool,
) -> Option<WindowSnapshot> {
    let address = if page {
        Some(crate::web::page_address(before, &before.info)?)
    } else {
        None
    };
    if !field.enabled
        || !commit::is_text_role(&field.role)
        || verify::is_secure(field)
        || field.value.as_deref().is_none_or(|v| v.trim().is_empty())
    {
        return None;
    }
    let selector = Selector::within(before, field);
    let poll = async {
        loop {
            sleep(TEXT_POLL).await;
            if ctx.gate.is_paused() || ticket.current(ctx) != Ok(true) {
                return None;
            }
            let after = read_snapshot(ctx, before.info.win, intent, page)
                .await
                .ok()?;
            if ctx.gate.is_paused()
                || ticket.current(ctx) != Ok(true)
                || after.info.win != before.info.win
                || after.info.bundle_id != before.info.bundle_id
                || after.info.title != before.info.title
                || !submission_context(before, &after, field.value.as_deref().unwrap_or_default())
                || address
                    .is_some_and(|url| crate::web::page_address(&after, &after.info) != Some(url))
                || !sysprompt::usable(&after.info)
            {
                return None;
            }
            let now = selector.find_unique(&after)?;
            if verify::is_secure(now) || now.label != field.label || !now.enabled {
                return None;
            }
            if now.value.as_deref().is_none_or(str::is_empty) {
                return Some(after);
            }
            if now.value != field.value {
                return None;
            }
        }
    };
    tokio::time::timeout(PAGE_TEXT_WAIT, poll)
        .await
        .ok()
        .flatten()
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
) -> (
    bool,
    Option<bool>,
    Option<WindowSnapshot>,
    Option<PressMark>,
) {
    let span = ctx
        .tracer
        .start(names::VERIFY)
        .utterance(intent.utterance)
        .agent(&ctx.name);
    let mut seen_after = None;
    let mut mark = None;
    let (changed, passed) = match check {
        Check::Window(before) if acted.action == ActionKind::Scroll => {
            let read = read_snapshot(ctx, win.win, intent, acted.page);
            let (snapshot, movement) = tokio::join!(scroll_call(ctx, SCROLL_READ, read), async {
                let position = acted.viewport?;
                viewport_moved(ctx, win, acted.target, position, scroll_lines(intent)).await
            });
            match snapshot {
                Ok(after)
                    if !after.elements.is_empty()
                        && after.info.win == before.info.win
                        && after.info.bundle_id == before.info.bundle_id
                        && sysprompt::usable(&after.info)
                        && (!acted.page
                            || crate::web::page_address(before, win).is_some_and(|url| {
                                crate::web::page_address(&after, win) == Some(url)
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
            seen_after = link_destination(ctx, win, intent, before, acted.uses).await;
            if seen_after.is_none() {
                seen_after = changed_in_place(ctx, win, intent, before, acted.uses).await;
            }
            let moved = seen_after.is_some();
            (moved, Some(moved))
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
            // A page shows typed text a moment after the keys went out.
            let until = Instant::now()
                + if acted.page {
                    PAGE_TEXT_WAIT
                } else {
                    NATIVE_TEXT_WAIT
                };
            let mut changed = false;
            let mut first = true;
            loop {
                seen_after = read_snapshot(ctx, win.win, intent, acted.page).await.ok();
                let (was, now) = field_values(before, seen_after.as_ref(), acted.target);
                // An empty field can come with no value at all (Safari's do).
                let was = was.or_else(|| holds_nothing(before, acted.target).then_some(""));
                changed |= was.zip(now).is_some_and(|(a, b)| a != b);
                let typed = verify::typed(was, now, text, acted.target.secure);
                let unseen = typed == Some(false) || (typed.is_none() && now.is_none());
                if unseen && !acted.target.secure && (first || Instant::now() < until) {
                    first = false;
                    sleep(TEXT_POLL).await;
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
                    && (acted.page || acted.effect != Effect::Confirmed)
                    && let Some(b) = acted.before_png
                    && let Some(a) = verify::capture(ctx, win).await
                {
                    v = verify::check(before, &after, Some((b, &a)));
                    mark = acted
                        .target
                        .frame
                        .and_then(|control| press_mark(b, &a, win.frame, control));
                    // A press the driver doubts may have drawn only the keyboard's focus.
                    v.ok |= match mark {
                        Some(PressMark::Inside) => true,
                        Some(PressMark::Around) => acted.effect != Effect::Unconfirmed,
                        _ => false,
                    };
                }
                let confirmed = acted.effect == Effect::Confirmed;
                seen_after = Some(after);
                if !v.ok
                    && !confirmed
                    && let Some((ticket, field)) = acted.submission
                    && let Some(late) =
                        draft_cleared(ctx, before, intent, ticket, field, acted.page).await
                {
                    seen_after = Some(late);
                    v.ok = true;
                }
                match &acted.menu {
                    // A menu command: its window or its app changed, or nothing shows it (done,
                    // unverified: never pressed again).
                    Some(windows) => {
                        let ok = v.ok || confirmed || windows_moved(ctx, win, windows).await;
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
    let span = match mark {
        Some(mark) => span.attr("pixels", json!(mark.name())),
        None => span,
    };
    span.attr("changed", json!(changed))
        .attr("passed", json!(passed))
        .end();
    (changed, passed, seen_after, mark)
}

/// Types an option's name into `target`, a page's closed drop-down whose options the driver
/// `refused` to pick from. An option that isn't there picks nothing: an error that says so, as
/// the closed drop-down does not.
async fn pick_typed(
    ctx: &AgentCtx,
    win: &WindowInfo,
    target: &Target,
    el: &ElementRef,
    text: &str,
    refused: DriverError,
) -> Result<wingsuit_hands::ActionOutcome, DriverError> {
    // Reading the page makes the control read before it stale: the keys go to this one.
    let (el, was) = match page_control(ctx, win, target).await {
        Some((fresh, was)) => (fresh, was),
        None => (el.clone(), None),
    };
    let typed = ctx.driver.type_slowly(&ctx.session, &el, text).await?;
    let until = Instant::now() + PAGE_TEXT_WAIT;
    loop {
        sleep(TEXT_POLL).await;
        let now = page_control(ctx, win, target).await.and_then(|(_, v)| v);
        if now.as_deref().is_some_and(|now| same_value(now, text)) {
            return Ok(typed);
        }
        if Instant::now() >= until {
            // Another option, or one that can't be read: the next look shows it.
            if now != was || now.is_none() {
                return Ok(typed);
            }
            let listed = match refused {
                DriverError::NotFound(listed) => format!("{listed}. "),
                _ => String::new(),
            };
            return Err(DriverError::NotFound(format!(
                "{listed}{}",
                copy::no_option(text)
            )));
        }
    }
}

/// `target` of the page in `win` as it is now, and the value it holds.
async fn page_control(
    ctx: &AgentCtx,
    win: &WindowInfo,
    target: &Target,
) -> Option<(ElementRef, Option<String>)> {
    let snap = ctx.driver.page_snapshot(&ctx.session, win.win).await.ok()?;
    let el = target.selector()?.find_unique(&snap)?;
    Some((ElementRef::from_element(win.win, el), el.value.clone()))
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

/// Whether `target`, a text field, came with no value in `snap`.
fn holds_nothing(snap: &WindowSnapshot, target: &Target) -> bool {
    let token = target.element.as_ref().map(|e| e.token.as_str());
    snap.elements
        .iter()
        .find(|e| Some(e.token.as_str()) == token)
        .is_some_and(|e| e.value.is_none() && commit::is_text_role(&e.role))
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

/// The commit rules' class for an action on `target`. A menu command is judged by its title
/// (the loop has judged its shortcut), and the window's own close button is Risky: closing is
/// never guessed.
fn classify(
    action: ActionKind,
    target: &Target,
    keys: Option<&str>,
    dictation: bool,
) -> ActionClass {
    let title = target
        .menu
        .as_ref()
        .and_then(|p| p.last())
        .map_or(risk_words(target), String::as_str);
    if target.label == CLOSE_WINDOW {
        return ActionClass::Risky;
    }
    // A text field's label is its name or the words it holds (a text area's can be the whole
    // document): clicking or typing into it does none of what those words say.
    let title = if target.menu.is_none() && commit::is_text_role(&target.role) {
        ""
    } else {
        title
    };
    commit::classify(action, &target.role, title, keys, dictation)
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

/// What the loop's action is aimed at, in the window as it is now.
fn forced_target(
    seen: Option<&WindowSnapshot>,
    win: &WindowInfo,
    intent: &Intent,
    f: &Forced,
) -> Option<Target> {
    match f.aim.target() {
        Aim::Link(request) => {
            let el = request.target(seen?, win)?;
            Some(Target::element(win.win, el))
        }
        Aim::Element(sel) => {
            let snap = seen?;
            Some(Target::element(snap.info.win, sel.find_unique(snap)?))
        }
        Aim::Point(x, y, under) => {
            Some(Target::point(*x, *y, under.as_deref(), intent.text.trim()))
        }
        Aim::Keys { return_page, .. } => {
            if let Some(page) = return_page
                && !page.matches_exactly(seen?, win)
            {
                return None;
            }
            let label = intent
                .keys
                .as_deref()
                .map(|keys| match intent.text.trim() {
                    "" => copy::keys_label(keys),
                    named => named.to_string(),
                })?;
            Some(Target::named(&label, KEYS_ROLE))
        }
        Aim::Menu(path) => Some(Target {
            menu: Some(path.clone()),
            ..Target::named(&copy::menu_label(path), MENU_ROLE)
        }),
        Aim::App(app) => Some(Target::named(app, APP_ROLE)),
        // `target` never returns a wrapper.
        Aim::Value(_) | Aim::As(..) | Aim::Drag(..) => None,
    }
}

// ---------------------------------------------------------------- ui helpers

pub(crate) fn show_problem(ctx: &AgentCtx, text: &str) {
    ctx.ui.send(CoreMsg::Bar(bar_problem(&ctx.name, text)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::RecordingUi;
    use std::sync::Arc;
    use wingsuit_decide::{FakeDecider, Router};
    use wingsuit_hands::fake::FakeDriver;
    use wingsuit_trace::{MemorySink, Tracer};

    /// A visible window needs no focus for its pointer, but a hidden desktop gets none.
    #[test]
    fn a_press_shows_the_pointer_at_its_point_and_never_on_another_desktop() {
        let ui = Arc::new(RecordingUi::default());
        let tracer = Tracer::new("test", Arc::new(MemorySink::new()));
        let fake = Arc::new(FakeDecider::new(|_| panic!("unexpected decision")));
        let driver = Arc::new(FakeDriver::default());
        let (ctx, _) = AgentCtx::new(
            "A",
            driver.clone(),
            Arc::new(Router::new(fake.clone(), fake, tracer.clone())),
            ui.clone(),
            tracer,
            Arc::new(Default::default()),
        );
        let mut win = WindowInfo {
            win: WindowRef {
                pid: 1,
                window_id: 2,
            },
            app_name: "Easel".into(),
            bundle_id: "org.example.canvas".into(),
            title: "Private title".into(),
            frame: Rect {
                x: 0.0,
                y: 0.0,
                w: 700.0,
                h: 400.0,
            },
            on_screen: true,
            other_desktop: false,
            focused: false,
        };
        show_press(&ctx, &win, (40.0, 60.0), ActionKind::Click);
        win.other_desktop = true;
        show_press(&ctx, &win, (40.0, 60.0), ActionKind::Click);
        let marks = ui.marks();
        assert_eq!(marks.len(), 1, "{marks:?}");
        assert_eq!(
            marks[0],
            Mark::GhostCursor {
                agent: "A".into(),
                x: 40.0,
                y: 60.0,
                label: "A · Clicking".into(),
                state: AgentState::Working,
            }
        );
        assert!(driver.calls().is_empty(), "the pointer sends no input");
    }
}
