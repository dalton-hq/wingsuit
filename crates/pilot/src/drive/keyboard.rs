//! A text field that explicitly refused background delivery. The user may lend
//! the keyboard, but the app can change during the question or the wait for it.
use super::*;
use wingsuit_hands::{DriverError, ElementRef};

/// The host runs this once inside its exclusive foreground loan. Keep the
/// observation and the actual write together, after any wait for another agent.
pub struct FieldInput<'a> {
    ctx: &'a AgentCtx,
    win: &'a WindowInfo,
    ticket: &'a observation::Ticket,
    epoch: u64,
    page: Option<link::Request>,
    selector: Selector,
    field: &'a Element,
    intent: &'a Intent,
}

/// Only a focus refusal proves no keys went out and can be replanned.
/// An uncertain write ends the run, even when the app reported success.
pub enum FieldResult {
    Verified(ActionKind),
    FocusRefused,
    Unverified(String),
    Failed(&'static str),
    Cancelled,
}

impl FieldInput<'_> {
    fn target<'s>(&self, snap: &'s WindowSnapshot) -> Option<&'s Element> {
        let info = &snap.info;
        if info.win != self.win.win
            || info.bundle_id != self.win.bundle_id
            || !info.on_screen
            || info.other_desktop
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
        let changed = || FieldResult::Failed(copy::FIELD_CHANGED);
        let read = || {
            self.ticket
                .read_only(ctx, read_window(ctx, self.win, self.page.is_some()))
        };
        let Ok(Some(Ok(before))) = read().await else {
            return changed();
        };
        let Some(el) = self
            .target(&before)
            .filter(|e| e.label == self.field.label && e.value == self.field.value)
        else {
            return changed();
        };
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
        if ctx.cancel.is_cancelled() {
            return FieldResult::Cancelled;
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
            Err(DriverError::Protocol(code)) if code == "target_focus_unconfirmed" => {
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
        let checked = async {
            if keys.is_some() && effect == wingsuit_hands::driver::Effect::Confirmed {
                return true;
            }
            loop {
                let Ok(Some(Ok(after))) = read().await else {
                    return false;
                };
                let Some(now) = self.target(&after) else {
                    return false;
                };
                read_field = true;
                let was = el.value.as_deref().unwrap_or_default();
                let value = now.value.as_deref();
                let verified = match intent.dictation.as_deref() {
                    Some(text) => verify::typed(Some(was), value, text, false) == Some(true),
                    None if keys.is_some_and(is_bare_return) => {
                        !was.is_empty() && value.is_none_or(str::is_empty)
                    }
                    None => value.is_some_and(|v| v != was),
                };
                if verified {
                    return true;
                }
                sleep(step::TEXT_POLL).await;
            }
        };
        if !timeout(step::PAGE_TEXT_WAIT, checked)
            .await
            .unwrap_or(false)
        {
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
    if !win.on_screen || win.other_desktop || step::nobody_there(ctx) {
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
        ctx,
        win,
        ticket,
        epoch,
        page: page.map(|p| on_page(p, selector.clone(), obs, scratch)),
        selector,
        field,
        intent,
    };
    let out = host.input_in_front(input).await;
    if ctx.cancel.is_cancelled() {
        return Did::end(false, "stopped", DriveEnd::Cancelled);
    }
    match out {
        FieldResult::Verified(action) => {
            scratch.focus_refused = None;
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
                    "typed with the keyboard and read the text back. Check the new view before deciding what to do next"
                }.into(),
                flow: Flow::Look,
                guided: false,
            }
        }
        // This specific refusal guarantees no keys were sent. Let the model
        // choose how to focus the field. Never retry after a lost receipt.
        FieldResult::FocusRefused if scratch.focus_refused != Some(win.win) => {
            scratch.focus_refused = Some(win.win);
            scratch.unsent = true;
            scratch.pictures = true;
            Did::failed(
                "the app could not confirm keyboard focus, so nothing was typed. Check the current view and decide how to focus the intended field. Do not submit an empty draft",
            )
        }
        FieldResult::FocusRefused => stop(copy::FOCUS_REFUSED),
        FieldResult::Failed(why) => stop(why),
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
