//! A text field that explicitly refused background delivery. The user may lend
//! the keyboard, but the app can change during the question or the wait for it.
use super::*;
use wingsuit_hands::{DriverError, ElementRef};

pub(super) const FOCUSED: &str =
    "the field has keyboard focus. Check the caret and value before editing";

pub(super) fn has_focus(snap: &WindowSnapshot, selector: &Selector) -> bool {
    selector.find_unique(snap).is_some_and(|e| {
        e.focused
            && e.enabled
            && !verify::is_secure(e)
            && snap.elements.iter().filter(|e| e.focused).count() == 1
    })
}

/// A single goal's last verified text. A replan may use different element
/// numbers or omit the number entirely, so compare the actual control.
#[derive(Clone)]
pub(super) struct Entry {
    window: WindowRef,
    field: Selector,
    text: String,
    pub(super) warned: bool,
}

impl Entry {
    pub(super) fn new(snap: &WindowSnapshot, field: &Element, text: &str) -> Self {
        Self {
            window: snap.info.win,
            field: Selector::within(snap, field),
            text: text.into(),
            warned: false,
        }
    }

    /// Recheck the field on this turn. The user may have edited or sent
    /// the draft since the initial readback.
    pub(super) fn present(&self, snap: &WindowSnapshot) -> Option<u32> {
        self.field(snap).map(|field| field.idx)
    }

    pub(super) fn field<'a>(&self, snap: &'a WindowSnapshot) -> Option<&'a Element> {
        if self.window != snap.info.win {
            return None;
        }
        let field = self.field.find_unique(snap)?;
        (field.enabled && !verify::is_secure(field) && field.value.as_deref() == Some(&self.text))
            .then_some(field)
    }

    pub(super) fn draft(&self, snap: &WindowSnapshot, field: &Element) -> Option<&str> {
        (self.present(snap) == Some(field.idx)).then_some(self.text.as_str())
    }

    pub(super) fn repeated(&self, snap: &WindowSnapshot, field: &Element, text: &str) -> bool {
        self.text == text && self.present(snap) == Some(field.idx)
    }
}

/// A field loan covers typing and caret movements, never a window or app shortcut.
pub(super) fn editor_key(keys: &str) -> bool {
    is_bare_return(keys) || front_key(keys).is_some() || navigation(keys)
}

fn navigation(keys: &str) -> bool {
    let lower = keys.to_ascii_lowercase();
    let mut parts = lower.split('+').map(str::trim);
    let key = parts.next_back().unwrap_or_default();
    if key == "a" {
        return matches!(parts.next(), Some("cmd" | "command")) && parts.next().is_none();
    }
    matches!(key, "left" | "right" | "up" | "down" | "home" | "end")
        && parts.all(|m| matches!(m, "cmd" | "command" | "option" | "alt" | "shift"))
}

/// The host runs this once inside its exclusive foreground loan. Keep the
/// observation and the actual write together, after any wait for another agent.
pub struct FieldInput<'a> {
    host: &'a dyn DriveHost,
    ctx: &'a AgentCtx,
    win: &'a WindowInfo,
    ticket: &'a observation::Ticket,
    epoch: u64,
    page: Option<link::Request>,
    selector: Selector,
    field: &'a Element,
    reviewed: &'a WindowSnapshot,
    intent: &'a Intent,
}

/// A focus refusal or a desktop switch before dispatch leaves the field
/// untouched. An uncertain write ends the run, even on reported success.
pub enum FieldResult {
    Verified(ActionKind),
    Presented,
    FocusRefused,
    OffDesktop,
    Unverified(String),
    Failed(&'static str),
    /// The person used the window or paused the agent first, so nothing was typed.
    Moved,
    Cancelled,
}

impl FieldInput<'_> {
    pub(crate) fn window(&self) -> WindowRef {
        self.win.win
    }

    fn target<'s>(&self, snap: &'s WindowSnapshot) -> Option<&'s Element> {
        let info = &snap.info;
        if info.win != self.win.win
            || info.bundle_id != self.win.bundle_id
            || !sysprompt::usable(info)
            || web::private_browser_window(info)
            || !self.ctx.cfg.blackout_list().allows(&info.bundle_id)
        {
            return None;
        }
        let el = match &self.page {
            Some(request) => {
                let el = request.target(snap, self.win)?;
                if request.covered(snap, el) {
                    return None;
                }
                el
            }
            None if info.title == self.win.title => self.selector.find_unique(snap)?,
            None => return None,
        };
        (el.enabled
            && !el.token.is_empty()
            && !verify::is_secure(el)
            && !crate::secrets::names_secret(&el.label)
            && info.frame.intersects(&el.frame))
        .then_some(el)
    }

    /// Rebind to the unchanged field, using the fresh token, never typing into
    /// whichever control happens to have focus. A lost receipt is terminal.
    pub async fn deliver(self) -> FieldResult {
        let ctx = self.ctx;
        // Every way here is before anything was typed.
        let changed = || match self.ticket.current(ctx) {
            Ok(false) => FieldResult::Moved,
            _ => FieldResult::Failed(copy::FIELD_CHANGED),
        };
        let read = || {
            self.ticket
                .read_only(ctx, read_window(ctx, self.win, self.page.is_some()))
        };
        let Ok(Some(Ok(before))) = read().await else {
            return changed();
        };
        if !step::same_editor_context(self.reviewed, &before) {
            return changed();
        }
        if before.info.other_desktop {
            // The renderer can report a visible editor during a Space
            // transition. Verify the destination, then end this batch and
            // let the planner observe focus and the draft in the new view.
            if !self.host.can_present(self.win.win) {
                return FieldResult::OffDesktop;
            }
            if self.target(&before).is_none() || !step::review_intact(ctx, self.epoch) {
                return changed();
            }
            if let Err(why) = self.host.refresh_lent_window(&before.info).await {
                return FieldResult::Failed(why);
            }
            let Ok(Some(Ok(shown))) = read().await else {
                return changed();
            };
            if !step::same_editor_context(self.reviewed, &shown)
                || self
                    .target(&shown)
                    .is_none_or(|e| e.label != self.field.label || e.value != self.field.value)
            {
                return changed();
            }
            return FieldResult::Presented;
        }
        let Some(el) = self
            .target(&before)
            .filter(|e| e.label == self.field.label && e.value == self.field.value)
        else {
            return changed();
        };
        if before.info.other_desktop || !before.info.on_screen {
            return FieldResult::OffDesktop;
        }
        let intent = self.intent;
        let keys = intent.keys.as_deref();
        if keys.is_some()
            && (!el.focused || before.elements.iter().filter(|e| e.focused).count() != 1)
        {
            return changed();
        }
        let action = if keys.is_some() {
            ActionKind::Shortcut
        } else {
            ActionKind::Type
        };
        let uncertain = || match keys {
            Some(_) => FieldResult::Unverified(copy::cant_tell(&intent.text)),
            None => FieldResult::Unverified(step::UNVERIFIED_TEXT.into()),
        };
        let caret = if keys.is_some_and(navigation) {
            ctx.driver.text_caret(self.win, el).await
        } else {
            None
        };
        if ctx.cancel.is_cancelled() {
            return FieldResult::Cancelled;
        }
        if !self.host.pointer_still_lent(self.win.win) {
            return FieldResult::Failed(copy::BACKGROUND_TYPING);
        }
        if ctx.gate.is_paused()
            || !step::review_intact(ctx, self.epoch)
            || self.ticket.current(ctx) != Ok(true)
        {
            return changed();
        }
        let span = ctx
            .tracer
            .start(names::DRIVER_ACTION)
            .agent(&ctx.name)
            .utterance(intent.utterance)
            .attr("action", json!(action))
            .attr("background", json!(false));
        let result = match (keys, intent.dictation.as_deref()) {
            (Some(keys), None) => {
                ctx.driver
                    .press_keys(&ctx.session, self.win.win, keys)
                    .await
            }
            (None, Some(text)) => {
                let target = ElementRef::from_element(self.win.win, el);
                ctx.driver.type_text(&ctx.session, &target, text).await
            }
            _ => return changed(),
        };
        span.attr("ok", json!(result.as_ref().is_ok_and(|r| r.ok)))
            .end();
        let effect = match result {
            Ok(outcome) if outcome.ok => outcome.effect,
            Err(DriverError::ScreenLocked) => {
                return FieldResult::Failed(copy::SCREEN_LOCKED);
            }
            Err(error) if error.is_focus_refusal() => {
                return FieldResult::FocusRefused;
            }
            Err(DriverError::StaleElement(_)) => return changed(),
            Err(DriverError::BackgroundUnsupported(_)) => {
                return FieldResult::Failed(copy::KEYBOARD_REFUSED);
            }
            _ => return uncertain(),
        };
        // An editor may render a frame after the driver replies. No second write,
        // even if the driver claims success but only part of the text arrived.
        let mut read_field = false;
        let mut checked = async || {
            if keys.is_some() && effect == wingsuit_hands::driver::Effect::Confirmed {
                return true;
            }
            loop {
                let after = match read().await {
                    Ok(Some(Ok(after))) => after,
                    // The exact window can disappear from AX during a Space transition.
                    // Only repeat the read, under the same ticket and deadline.
                    Ok(Some(Err(DriverError::NotFound(_) | DriverError::Timeout))) => {
                        sleep(step::TEXT_POLL).await;
                        continue;
                    }
                    _ => return false,
                };
                // New text in the same editor is positive evidence even on another
                // desktop. Missing text or a stale caret there proves nothing.
                if after.info.win == self.win.win
                    && after.info.bundle_id == self.win.bundle_id
                    && (!after.info.workable() || (after.info.other_desktop && keys.is_some()))
                {
                    sleep(Duration::from_millis(150)).await;
                    continue;
                }
                let was = el.value.as_deref().unwrap_or_default();
                let submitting = keys.is_some_and(is_bare_return) && !was.trim().is_empty();
                let same = if submitting {
                    step::submission_context(&before, &after, was)
                } else {
                    step::same_editor_context(&before, &after)
                };
                let Some(now) = self.target(&after).filter(|_| same) else {
                    // Submission can briefly replace the editor or its surrounding
                    // rows. Only retry observation within this window and deadline.
                    if submitting
                        && after.info.win == before.info.win
                        && after.info.bundle_id == before.info.bundle_id
                        && after.info.title == before.info.title
                    {
                        sleep(step::TEXT_POLL).await;
                        continue;
                    }
                    return false;
                };
                read_field = true;
                let value = now.value.as_deref();
                let verified = match intent.dictation.as_deref() {
                    Some(text) => verify::typed(Some(was), value, text, false) == Some(true),
                    None if keys.is_some_and(is_bare_return) => {
                        submitting && value.is_none_or(str::is_empty)
                    }
                    None if keys.is_some_and(navigation) => {
                        now.focused
                            && caret.is_some()
                            && ctx
                                .driver
                                .text_caret(self.win, now)
                                .await
                                .is_some_and(|c| Some(c) != caret)
                    }
                    None => value.is_some_and(|v| v != was),
                };
                if verified {
                    return true;
                }
                sleep(step::TEXT_POLL).await;
            }
        };
        // A renderer can freeze on the pre-write value for as long as the
        // window is away. Recheck the original field after the deadline.
        // Only repeat readback, never the dispatched input.
        let verified = match timeout(Duration::from_secs(3), checked()).await {
            Ok(verified) => verified,
            Err(_) if intent.dictation.is_some() => {
                if let Ok(Some(Ok(stale))) = read().await
                    && stale.info.other_desktop
                    && step::same_editor_context(&before, &stale)
                    && self.target(&stale).is_some_and(|e| e.value == el.value)
                    && self.host.refresh_lent_window(&stale.info).await.is_ok()
                {
                    timeout(step::PAGE_TEXT_WAIT, checked())
                        .await
                        .unwrap_or(false)
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        if !verified {
            if keys.is_some_and(is_bare_return) {
                return FieldResult::Unverified(copy::return_unverified(read_field).into());
            }
            return uncertain();
        }
        FieldResult::Verified(action)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn input_in_front(
    ctx: &AgentCtx,
    obs: &Observed,
    field: &Element,
    intent: &Intent,
    page: Option<&WebRequest>,
    host: &dyn DriveHost,
    scratch: &mut Scratch,
    ticket: &observation::Ticket,
    goal: &Goal,
) -> Did {
    let win = &obs.snap.info;
    let stop = |why: &str| {
        Did::end(
            false,
            "stopped: keyboard unavailable",
            DriveEnd::Stopped(why.into()),
        )
    };
    if win.other_desktop && (!host.can_present(win.win) || scratch.presented.contains(&win.win)) {
        return background_only(scratch, win, intent);
    }
    if !win.workable() || step::nobody_there(ctx) {
        return stop(copy::BACKGROUND_TYPING);
    }
    let epoch = match crate::confirm::begin(ctx) {
        Ok(epoch) => epoch,
        Err(out) => return Did::end(false, "stopped", DriveEnd::Ended(out)),
    };
    match borrow_mouse(ctx, win, host, scratch, goal, MouseCause::Typing).await {
        Ok(true) => {}
        Ok(false) => return stop(copy::BACKGROUND_TYPING),
        Err(did) => return did,
    }
    let selector = Selector::within(&obs.snap, field);
    let input = FieldInput {
        host,
        ctx,
        win,
        ticket,
        epoch,
        page: page.map(|p| on_page(p, selector.clone(), obs, scratch)),
        selector,
        field,
        reviewed: &obs.snap,
        intent,
    };
    let out = host.input_in_front(input).await;
    if ctx.cancel.is_cancelled() {
        return Did::end(false, "stopped", DriveEnd::Cancelled);
    }
    match out {
        FieldResult::Presented => {
            scratch.presented.insert(win.win);
            scratch.unsent = true;
            if intent.dictation.is_some() {
                scratch
                    .blocked_return
                    .insert(win.win, copy::OFF_DESKTOP_INPUT);
            }
            Did::presented(false)
        }
        FieldResult::OffDesktop => background_only(scratch, win, intent),
        FieldResult::Verified(action) => {
            if let Some(text) = &intent.dictation {
                scratch.blocked_return.remove(&win.win);
                scratch.last_entry = Some(Entry::new(&obs.snap, field, text));
            }
            scratch.keyboard_field = Some((win.win, Selector::within(&obs.snap, field)));
            scratch.delivered = Some(StepOutcome::Done {
                action,
                label: intent.text.clone(),
                n: intent.n,
                changed: true,
            });
            Did {
                ok: true,
                said: if intent.keys.is_some() {
                    "used the keyboard in the focused field. Check the new view before deciding what to do next"
                } else {
                    "typed with the keyboard and verified the text. Do not repeat the write"
                }.into(),
                flow: Flow::Look,
                guided: false,
            }
        }
        // This specific refusal guarantees no keys were sent. Let the model
        // choose how to focus the field. Never retry after a lost receipt.
        FieldResult::FocusRefused if !scratch.blocked_return.contains_key(&win.win) => {
            scratch.blocked_return.insert(win.win, copy::FOCUS_REFUSED);
            scratch.unsent = true;
            scratch.pictures = true;
            Did::failed(FOCUS_REFUSED)
        }
        FieldResult::FocusRefused => stop(copy::FOCUS_REFUSED),
        FieldResult::Failed(why) => stop(why),
        FieldResult::Moved => not_sent(scratch, copy::DRIVE_VIEW_MOVED.into()),
        FieldResult::Cancelled => Did::end(false, "stopped", DriveEnd::Cancelled),
        FieldResult::Unverified(why) => {
            scratch.cant_tell = Some(why.clone());
            Did::end(
                false,
                "stopped: keyboard input not verified",
                DriveEnd::Stopped(why),
            )
        }
    }
}

pub(super) const FOCUS_REFUSED: &str = "the app could not confirm keyboard focus, so nothing was typed. Check the current view and decide how to focus the intended field. Do not submit an empty draft";

// The driver explicitly refused background input, or the window moved
// before the loan. No input went out. Let the agent reassess the controls.
fn background_only(scratch: &mut Scratch, win: &WindowInfo, intent: &Intent) -> Did {
    scratch.unsent = true;
    if intent.dictation.is_some() {
        scratch
            .blocked_return
            .insert(win.win, copy::OFF_DESKTOP_INPUT);
    }
    Did::failed(copy::OFF_DESKTOP_INPUT)
}
