//! One agent step: snapshot → list → decide → commit rules → show → confirm → act → check.
//!
//! The order is pinned (plan Task 30). Cancellation is honoured at every wait up to the commit
//! point; after it, the driver call (and its one stale-element retry) is issued and allowed to
//! finish, and the step reports what happened rather than `Cancelled`. The one way back is a
//! second stale element: nothing landed, so the step asks again, and that question, like every
//! wait before the commit point, can be stopped.
//!
//! Nothing here activates an app or moves the user's cursor: the ghost cursor is an overlay mark.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use serde_json::json;
use tokio::time::sleep;
use wingsuit_decide::{DecideError, DecideInput};
use wingsuit_eyes::candidates::{self, CandidateList};
use wingsuit_eyes::diff::diff;
use wingsuit_eyes::roles::short_role;
use wingsuit_hands::{DriverError, ElementRef};
use wingsuit_proto::clock::now_ns;
use wingsuit_proto::messages::{AgentState, Badge, CoreMsg, Mark};
use wingsuit_proto::screen::{ActionKind, Element, Rect, WindowInfo, WindowRef, WindowSnapshot};
use wingsuit_trace::names;

use crate::agent::{AgentCtx, AgentInput};
use crate::commit::{self, Phase, Verdict};
use crate::confirm::{ConfirmOutcome, countdown};
use crate::copy;
use crate::risk::{self, RiskCategory};
use crate::ui::{bar_confirm, bar_idle, bar_waiting};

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

#[derive(Debug, Clone, PartialEq)]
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
    Cancelled,
    /// A sidecar is missing or slow; the text is on the bar.
    Waiting(String),
    /// The window is on the blackout list; the text is on the bar.
    Blocked(String),
    /// Only a foreground "borrow the screen" could do it; the text is on the bar.
    NeedsForeground(String),
    Failed(String),
}

impl StepOutcome {
    /// A short name for logs: `done`, `would_do`, `deferred`, …
    pub fn kind(&self) -> &'static str {
        match self {
            StepOutcome::Done { .. } => "done",
            StepOutcome::WouldDo { .. } => "would_do",
            StepOutcome::Deferred => "deferred",
            StepOutcome::Asked { .. } => "asked",
            StepOutcome::Cancelled => "cancelled",
            StepOutcome::Waiting(_) => "waiting",
            StepOutcome::Blocked(_) => "blocked",
            StepOutcome::NeedsForeground(_) => "needs_foreground",
            StepOutcome::Failed(_) => "failed",
        }
    }
}

/// How many apps are offered for "open X" (pinned).
const APP_OPTIONS: usize = 20;
/// At most this many candidates get a numbered badge when the step asks.
const MAX_BADGES: usize = 4;
/// The fastest cursor setting: a brief flash instead of a glide.
const FLASH_MS: u64 = 50;
/// A scroll moves this many lines (negative scrolls down).
const SCROLL_LINES: i32 = -5;
/// How often the countdown checks in.
const COUNTDOWN_TICK: Duration = Duration::from_millis(100);
/// The fix shown when the picker does not answer.
const MODELS_UP: &str = "Run wingsuit models up.";
/// The role given to app candidates.
const APP_ROLE: &str = "app";
/// Labels in the decide state are cut to this many characters.
const MAX_STATE_LABEL: usize = 60;

/// Runs one step in `win` for `intent`. See the module docs for the order and the commit point.
pub async fn run_step(ctx: &AgentCtx, win: &WindowInfo, intent: &Intent) -> StepOutcome {
    let mut row = None;
    let out = step(ctx, win, intent, &mut row).await;
    if let (Some(path), Some(row)) = (&ctx.cfg.training_log, row) {
        // Best effort: the opt-in training log never fails a step.
        let _ = append_row(path, &row.finish(&out));
    }
    out
}

async fn step(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    row: &mut Option<Row>,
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

    // 2. Blackout: no driver call of any kind for this window.
    if !ctx.cfg.blackout_list().allows(&win.bundle_id) {
        let text = copy::blackout(&win.app_name);
        show_waiting(ctx, &text);
        return StepOutcome::Blocked(text);
    }

    // 3. Snapshot and list (or the app list, for "open X").
    let mut seen = match observe(ctx, win, intent).await {
        Ok(seen) => seen,
        Err(e) => return StepOutcome::Failed(e.to_string()),
    };

    // 4. Decide.
    let (pick, risk_score) = match decide(ctx, win, intent, &seen).await {
        Ok(d) => d,
        Err(out) => return out,
    };
    let action = match seen {
        Seen::Apps(_) => ActionKind::Open,
        Seen::Window { .. } => screen_action(pick.action),
    };
    let mut n = pick.element_n;
    // On the app path the action is fixed by the words, so only the element answer counts.
    let mut conf = match seen {
        Seen::Apps(_) => pick.element_conf,
        Seen::Window { .. } => pick.element_conf.min(pick.action_conf),
    };
    *row = Some(Row::new(intent, &seen, n, conf, action));

    let t = ctx.cfg.thresholds;
    let mut asked = false;
    let mut must_ask = false;
    let mut stale = 0u8;
    loop {
        // 5. Ask when there is no element, or the pick is unsure.
        let mut target = n.and_then(|n| seen.target(n));
        if target.is_none() || conf < t.ask || must_ask {
            match ask(ctx, win, intent, &seen).await {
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
        let Some(target) = target else {
            return StepOutcome::Failed("the answer matches no candidate".into());
        };

        // 6. Commit rules. A shortcut's keys come from the words, never the element's label, and
        // the risk floor sees them.
        let keys = (action == ActionKind::Shortcut)
            .then_some(intent.keys.as_deref())
            .flatten();
        let class = commit::classify(
            action,
            &target.role,
            &target.label,
            keys,
            risk_score,
            intent.dictation.is_some(),
            &t,
        );
        let verdict = commit::verdict(class, conf, intent.phase, &t);
        match verdict {
            Verdict::Wait => return StepOutcome::Deferred,
            Verdict::Ask if asked => return StepOutcome::Asked { answered: true },
            Verdict::Ask => {
                must_ask = true;
                continue;
            }
            Verdict::Fire | Verdict::FireAfterConfirm => {}
        }
        if matches!(action, ActionKind::Drag | ActionKind::Focus) {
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
                n: target.n,
            };
        }

        // 8. Show it before it lands.
        let cursor = show_cursor(ctx, win, intent, &target, action);
        let glide = match ctx.cfg.cursor_speed_ms {
            0 => FLASH_MS,
            ms => u64::from(ms),
        };
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return cancelled(ctx, &[cursor]),
            () = sleep(Duration::from_millis(glide)) => {}
        }

        // 9. Soft confirm for risky actions in a checked category.
        if verdict == Verdict::FireAfterConfirm {
            let cat = risk::category(&target.label, keys).unwrap_or(RiskCategory::Other);
            if ctx.cfg.needs_confirm(cat)
                && soft_confirm(ctx, win, intent, &target, action, cat).await
                    == ConfirmOutcome::Cancelled
            {
                return cancelled(ctx, &[cursor]);
            }
        }

        // 10. Commit point. The last cancellation check before the driver call.
        if ctx.cancel.is_cancelled() {
            return cancelled(ctx, &[cursor]);
        }
        // From here on the driver call is issued and allowed to finish.

        // 11–12. Act; one re-snapshot and retry on a stale element, then ask.
        let mut current = target;
        let acted = loop {
            match act(ctx, win, intent, action, &current).await {
                Ok(()) => break Ok(()),
                Err(DriverError::StaleElement(_)) if stale < 2 => {
                    stale += 1;
                    let snap = match snapshot(ctx, win.win, intent).await {
                        Ok(snap) => snap,
                        Err(e) => break Err(e),
                    };
                    let refound = (stale == 1).then(|| refind(&snap, &current)).flatten();
                    let list = build_list(ctx, &snap, intent);
                    seen = Seen::Window { snap, list };
                    match refound {
                        Some(fresh) => current = fresh,
                        None => break Err(DriverError::StaleElement(current.label.clone())),
                    }
                }
                Err(e) => break Err(e),
            }
        };
        match acted {
            Ok(()) => {
                // 13. Check what changed.
                let changed = verify(ctx, win, intent, seen.snapshot()).await;
                return StepOutcome::Done {
                    action,
                    label: current.label,
                    n: current.n,
                    changed,
                };
            }
            Err(DriverError::StaleElement(_)) if stale <= 2 => {
                // Two stale tries: never a third automatic one. Ask on the fresh list.
                clear(ctx, &[cursor]);
                stale = 3;
                n = None;
                must_ask = true;
            }
            Err(DriverError::BackgroundUnsupported(_)) => {
                clear(ctx, &[cursor]);
                let text = copy::borrow(&win.app_name);
                show_waiting(ctx, &text);
                return StepOutcome::NeedsForeground(text);
            }
            Err(e) => return StepOutcome::Failed(e.to_string()),
        }
    }
}

// ---------------------------------------------------------------- what the step can pick from

/// The candidates: elements of one window snapshot, or app names for "open X".
enum Seen {
    Window {
        snap: WindowSnapshot,
        list: CandidateList,
    },
    Apps(Vec<(u32, String)>),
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
}

impl Target {
    fn element(n: u32, win: WindowRef, el: &Element) -> Self {
        Self {
            n,
            label: el.label.clone(),
            role: el.role.clone(),
            frame: Some(el.frame),
            element: Some(ElementRef::from_element(win, el)),
        }
    }
}

impl Seen {
    fn snapshot(&self) -> Option<&WindowSnapshot> {
        match self {
            Seen::Window { snap, .. } => Some(snap),
            Seen::Apps(_) => None,
        }
    }

    /// The numbered lines, best first.
    fn lines(&self) -> Vec<String> {
        match self {
            Seen::Window { list, .. } => list.items.iter().map(|c| c.line.clone()).collect(),
            Seen::Apps(apps) => apps.iter().map(|(n, a)| app_line(*n, a)).collect(),
        }
    }

    /// `{n: line}`: the `element` question's options.
    fn options(&self) -> BTreeMap<String, String> {
        match self {
            Seen::Window { list, .. } => list.options(),
            Seen::Apps(apps) => apps
                .iter()
                .map(|(n, a)| (n.to_string(), app_line(*n, a)))
                .collect(),
        }
    }

    /// Candidate numbers, best first.
    fn numbers(&self) -> Vec<u32> {
        match self {
            Seen::Window { list, .. } => list.items.iter().map(|c| c.n).collect(),
            Seen::Apps(apps) => apps.iter().map(|(n, _)| *n).collect(),
        }
    }

    fn target(&self, n: u32) -> Option<Target> {
        match self {
            Seen::Window { snap, list } => {
                let c = list.by_n(n)?;
                let el = snap.elements.iter().find(|e| e.idx == c.element_idx)?;
                Some(Target::element(n, snap.info.win, el))
            }
            Seen::Apps(apps) => apps.iter().find(|(m, _)| *m == n).map(|(_, a)| Target {
                n,
                label: a.clone(),
                role: APP_ROLE.into(),
                frame: None,
                element: None,
            }),
        }
    }
}

fn app_line(n: u32, app: &str) -> String {
    format!("{n}. {APP_ROLE} \"{app}\"")
}

/// The same element in a fresh snapshot, found by role and label.
fn refind(snap: &WindowSnapshot, old: &Target) -> Option<Target> {
    snap.elements
        .iter()
        .find(|e| e.role == old.role && e.label == old.label)
        .map(|e| Target::element(old.n, snap.info.win, e))
}

/// "open X", "launch X", "switch to X", or an `Open` hint.
fn wants_app(intent: &Intent) -> bool {
    if intent.hint == Some(ActionKind::Open) {
        return true;
    }
    let text = intent.text.trim().to_lowercase();
    let first = text
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_alphanumeric());
    matches!(first, "open" | "launch") || text.starts_with("switch to ")
}

async fn observe(ctx: &AgentCtx, win: &WindowInfo, intent: &Intent) -> Result<Seen, DriverError> {
    if wants_app(intent) {
        let apps = ctx.driver.list_apps().await?;
        let span = ctx.tracer.start(names::CANDIDATES);
        let ranked = candidates::app_candidates(&apps, &intent.text, APP_OPTIONS);
        span.utterance(intent.utterance)
            .agent(&ctx.name)
            .attr("count", json!(ranked.len()))
            .attr("apps", json!(true))
            .end();
        return Ok(Seen::Apps(ranked));
    }
    let snap = snapshot(ctx, win.win, intent).await?;
    let list = build_list(ctx, &snap, intent);
    Ok(Seen::Window { snap, list })
}

async fn snapshot(
    ctx: &AgentCtx,
    win: WindowRef,
    intent: &Intent,
) -> Result<WindowSnapshot, DriverError> {
    let span = ctx
        .tracer
        .start(names::DRIVER_SNAPSHOT)
        .utterance(intent.utterance)
        .agent(&ctx.name);
    let out = ctx.driver.snapshot(&ctx.session, win).await;
    match &out {
        Ok(s) => span.attr("elements", json!(s.elements.len())).end(),
        Err(e) => span.attr("error", json!(e.to_string())).end(),
    }
    out
}

fn build_list(ctx: &AgentCtx, snap: &WindowSnapshot, intent: &Intent) -> CandidateList {
    let span = ctx.tracer.start(names::CANDIDATES);
    let list = candidates::build(snap, &intent.text, intent.hint, ctx.cfg.max_pick);
    span.utterance(intent.utterance)
        .agent(&ctx.name)
        .attr("count", json!(list.items.len()))
        .end();
    list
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
) -> Result<(wingsuit_decide::Pick, u8), StepOutcome> {
    let options = seen.options();
    let screen = screen_text(win, seen.snapshot());
    let input = DecideInput {
        transcript: &intent.text,
        utterance: intent.utterance,
        window_titles: &[],
        options: &options,
        screen_text: &screen,
    };
    let timeout = sleep(Duration::from_millis(u64::from(ctx.cfg.decide_timeout_ms)));
    let res = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => return Err(StepOutcome::Cancelled),
        () = timeout => Err(DecideError::Timeout),
        r = ctx.router.decide(input) => r,
    };
    let missing = || {
        let text = copy::missing(&ctx.cfg.picker_name, MODELS_UP);
        show_waiting(ctx, &text);
        StepOutcome::Waiting(text)
    };
    match res {
        Ok(d) => match d.pick {
            Some(pick) => Ok((pick, d.quick.risk)),
            // The router keeps the quick answers when only the pick failed.
            None => Err(missing()),
        },
        Err(DecideError::Unavailable(_) | DecideError::Timeout) => Err(missing()),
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

/// Numbered badges over the top candidates and "Which one? 1–4" on the bar, then waits for an
/// answer. Mid-sentence it never asks (the user is still talking): it defers instead.
async fn ask(ctx: &AgentCtx, win: &WindowInfo, intent: &Intent, seen: &Seen) -> Answer {
    if intent.phase == Phase::MidSentence {
        return Answer::Ended(StepOutcome::Deferred);
    }
    let numbers = seen.numbers();
    if numbers.is_empty() {
        return Answer::Ended(StepOutcome::Failed("nothing on screen to pick".into()));
    }
    let mut inbox = ctx.inbox.lock().await;
    // Anything sent before the question was shown does not answer it.
    while inbox.try_recv().is_ok() {}

    let k = numbers.len().min(MAX_BADGES);
    let badges: Vec<Badge> = numbers[..k]
        .iter()
        .map(|n| Badge {
            n: *n,
            rect: seen.target(*n).and_then(|t| t.frame).unwrap_or_default(),
        })
        .collect();
    let anchor = badges
        .iter()
        .map(|b| b.rect)
        .filter(|r| r.area() > 0.0)
        .reduce(union)
        .unwrap_or(win.frame);
    let question = copy::which_one(None);
    let id = ctx.ids.next();
    ctx.ui.send(CoreMsg::OverlayDraw {
        id,
        mark: Mark::Badges {
            badges,
            question: question.clone(),
            hint: copy::badges_hint(k),
            anchor,
        },
        ttl_ms: None,
    });
    show_waiting(ctx, &copy::waiting_bar(&question, k));

    let answer = loop {
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => break None,
            msg = inbox.recv() => match msg {
                Some(AgentInput::Answer(n)) if seen.target(n).is_some() => break Some(Ok(n)),
                Some(AgentInput::Skip) | None => break Some(Err(())),
                // A number that is not on the list, or input meant for something else.
                Some(_) => {}
            },
        }
    };
    clear(ctx, &[id]);
    match answer {
        Some(Ok(n)) => Answer::Chose(n),
        Some(Err(())) => {
            ctx.ui.send(CoreMsg::Bar(bar_idle()));
            Answer::Ended(StepOutcome::Asked { answered: false })
        }
        None => Answer::Ended(cancelled(ctx, &[])),
    }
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

fn show_cursor(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    target: &Target,
    action: ActionKind,
) -> u64 {
    let (x, y) = target.frame.map_or_else(|| bar_point(win), |f| f.center());
    let id = ctx.ids.next();
    ctx.ui.send(CoreMsg::OverlayDraw {
        id,
        mark: Mark::GhostCursor {
            agent: ctx.name.clone(),
            x,
            y,
            label: format!("{} · {}", ctx.name, copy::step_text(action, &target.label)),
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
    id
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

/// Confirm mark, confirm bar, optional speech, then the countdown on a child token.
async fn soft_confirm(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    target: &Target,
    action: ActionKind,
    cat: RiskCategory,
) -> ConfirmOutcome {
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
    let id = ctx.ids.next();
    ctx.ui.send(CoreMsg::OverlayDraw {
        id,
        mark: Mark::Confirm {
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
    if ctx.cfg.speak_confirms {
        ctx.ui.send(CoreMsg::Speak {
            text: copy::spoken_confirm(&verb, object.as_deref()),
        });
    }
    let out = countdown(
        Duration::from_millis(u64::from(ms)),
        COUNTDOWN_TICK,
        ctx.cancel.child_token(),
        |_| {},
    )
    .await;
    clear(ctx, &[id]);
    out
}

// ---------------------------------------------------------------- act and check

async fn act(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    action: ActionKind,
    target: &Target,
) -> Result<(), DriverError> {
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
    let res = match (action, &target.element) {
        (ActionKind::Open, _) => d.open_app(s, &target.label).await.map(|_| None),
        (ActionKind::Shortcut, _) => match intent.keys.as_deref() {
            Some(keys) => d.press_keys(s, win.win, keys).await.map(Some),
            None => Err(DriverError::NotFound(copy::NO_SHORTCUT.to_string())),
        },
        (ActionKind::Click | ActionKind::Select, Some(el)) => d.click(s, el).await.map(Some),
        // With no words to type, typing means "put the caret there": the user dictates next.
        (ActionKind::Type, Some(el)) => match intent.dictation.as_deref() {
            Some(text) => d.type_text(s, el, text).await.map(Some),
            None => d.click(s, el).await.map(Some),
        },
        (ActionKind::Scroll, Some(el)) => d.scroll(s, el, SCROLL_LINES).await.map(Some),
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
            if let Some(o) = o {
                span = span
                    .attr("effect", json!(o.effect))
                    .attr("background", json!(o.background));
            }
            Ok(())
        }
        Err(e) => Err(e),
    };
    if let Err(e) = &res {
        span = span.attr("error", json!(e.to_string()));
    }
    span.end();
    res
}

/// Re-snapshots and reports whether anything meaningful changed. Opening an app takes no
/// snapshot: `open_app` returning its window is the check.
async fn verify(
    ctx: &AgentCtx,
    win: &WindowInfo,
    intent: &Intent,
    before: Option<&WindowSnapshot>,
) -> bool {
    let span = ctx
        .tracer
        .start(names::VERIFY)
        .utterance(intent.utterance)
        .agent(&ctx.name);
    let changed = match before {
        Some(before) => match snapshot(ctx, win.win, intent).await {
            Ok(after) => diff(before, &after).is_meaningful(),
            Err(_) => false,
        },
        None => true,
    };
    span.attr("changed", json!(changed)).end();
    changed
}

// ---------------------------------------------------------------- ui helpers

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

fn append_row(path: &Path, row: &RowOut<'_>) -> std::io::Result<()> {
    let mut line = serde_json::to_string(row)?;
    line.push('\n');
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}
