//! `click_all`: one planned press, repeated on every control like the one the model chose.
//!
//! The model picks a sample once. The loop here finds the others by what they read and how they
//! look, presses the next one that is still as the sample was, checks that it changed, and
//! scrolls on. The window is read again after every press, so a list that moves under it, folds
//! or shrinks is followed, and a control that is already done is never pressed. No model call is
//! made until the whole view is through.

use wingsuit_hands::ElementRef;

use super::*;
use crate::vision::{Look, click_shows};

/// The longest one of these runs before the model looks again, and hears what the person added.
const BUDGET: Duration = Duration::from_secs(120);
/// How long a press gets to show before it counts as one that did nothing.
const SETTLE: Duration = Duration::from_millis(800);
/// Two frames this close are the same place, in points.
const NEAR: f64 = 1.5;
/// A control this close to the edge of the view may go on beyond it.
const EDGE: f64 = 2.0;
/// Screens in a row without one before the model decides whether to go on.
const EMPTY_SCREENS: usize = 8;

/// Whether `act` presses every control like its target.
pub(super) fn wanted(act: &Act) -> bool {
    act.verb == Verb::Click
        && act
            .how
            .as_deref()
            .is_some_and(|how| how.trim().eq_ignore_ascii_case("all"))
}

/// How a press is sent: the next one is tried only when the one before it reached nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    /// By the element, in the background.
    Press,
    /// At its place, in the background.
    Point,
    /// At its place, with the person's mouse, on their yes.
    Mouse,
}

/// The window at one moment.
struct View {
    controls: Vec<Element>,
    shot: Option<Vec<u8>>,
}

impl View {
    /// What tells one view from another: what every control reads and where it is.
    fn differs(&self, other: &View) -> bool {
        self.controls.len() != other.controls.len()
            || self.controls.iter().zip(&other.controls).any(|(a, b)| {
                (&a.role, &a.label, &a.value, a.selected, a.enabled)
                    != (&b.role, &b.label, &b.value, b.selected, b.enabled)
                    || whole(&a.frame) != whole(&b.frame)
            })
    }

    /// Whether anything is at another place than in `other`.
    fn shifted(&self, other: &View) -> bool {
        let places = |v: &View| {
            v.controls
                .iter()
                .map(|e| whole(&e.frame))
                .collect::<Vec<_>>()
        };
        places(self) != places(other)
    }
}

/// Where the views come from.
struct Reads {
    /// The page's address, for a browser window.
    url: Option<String>,
    /// The page's controls come all at once, past the cap of a snapshot.
    whole: bool,
}

impl Reads {
    async fn controls(&self, ctx: &AgentCtx, win: &WindowInfo) -> Result<Vec<Element>, String> {
        const GONE: &str = "the page went to another address or could not be read";
        let Some(url) = self.url.as_deref() else {
            let snap = ctx.driver.snapshot(&ctx.session, win.win).await;
            return snap.map(|s| s.elements).map_err(|e| e.to_string());
        };
        if self.whole {
            let controls = ctx.driver.page_controls(win.win, url).await;
            return controls.ok_or_else(|| GONE.into());
        }
        let snap = ctx
            .driver
            .page_snapshot(&ctx.session, win.win)
            .await
            .map_err(|e| e.to_string())?;
        if web::page_address(&snap, &snap.info) != Some(url) {
            return Err(GONE.into());
        }
        Ok(snap.elements)
    }

    async fn view(&self, ctx: &AgentCtx, win: &WindowInfo) -> Result<View, String> {
        let controls = self.controls(ctx, win).await?;
        let shot = verify::capture(ctx, win).await;
        Ok(View { controls, shot })
    }
}

/// The control the model chose, as it was before anything was pressed.
struct Sample {
    control: Element,
    /// How it looked. `None` when the window can't be captured.
    look: Option<Look>,
    /// Its value tells its state. For any other control only the look does.
    told: bool,
    window: Rect,
    /// The part of the window that shows the page, or the whole window.
    area: Rect,
}

impl Sample {
    /// Another of the same kind, done or not.
    fn is_kin(&self, e: &Element) -> bool {
        !e.secure && e.role == self.control.role && e.label == self.control.label
    }

    fn kin<'a>(&'a self, view: &'a View) -> impl Iterator<Item = &'a Element> {
        view.controls.iter().filter(|e| self.is_kin(e))
    }

    /// What every control of its role reads, in order: one that gets another name keeps its turn.
    fn reads<'a>(&self, view: &'a View) -> Vec<(&'a str, Option<&'a str>, bool)> {
        let peers = view.controls.iter().filter(|e| e.role == self.control.role);
        peers
            .map(|e| (e.label.as_str(), e.value.as_deref(), e.selected))
            .collect()
    }

    /// One of its kind that reads as the sample did.
    fn reads_left(&self, e: &Element) -> bool {
        self.is_kin(e)
            && e.enabled
            && e.value == self.control.value
            && e.selected == self.control.selected
    }

    /// Those in view still to press: they read as the sample did, and where a press goes by its
    /// place or only the look tells a state, they look as it did too.
    fn left<'a>(&'a self, view: &'a View, route: Route) -> Vec<&'a Element> {
        let all = view.controls.iter();
        let mut left: Vec<&Element> = all
            .filter(|e| self.reads_left(e) && self.shows_whole(&e.frame))
            .collect();
        if route == Route::Press && self.told {
            return left;
        }
        let Some(look) = &self.look else {
            return left;
        };
        let frames: Vec<Rect> = left.iter().map(|e| e.frame).collect();
        let alike = view
            .shot
            .as_deref()
            .and_then(|shot| look.among(shot, self.window, &frames))
            // Without pixels nothing says which are done.
            .unwrap_or_else(|| vec![false; frames.len()]);
        let mut alike = alike.into_iter();
        left.retain(|_| alike.next().unwrap_or(false));
        left
    }

    /// Whether one in view reads as the sample did and is left alone all the same: it has another
    /// size, or looks neither as the sample did nor as `done`, one that was pressed.
    fn odd(&self, view: &View, route: Route, done: Option<&Look>) -> bool {
        let size = &self.control.frame;
        let same = view.controls.iter().filter(|e| self.reads_left(e));
        let (shown, rest): (Vec<&Element>, Vec<&Element>) =
            same.partition(|e| self.shows_whole(&e.frame));
        let resized = rest.iter().any(|e| {
            let f = &e.frame;
            // One that is cut off is only less high, and shows whole in another view. One of a
            // point is hidden.
            let cut = (f.w - size.w).abs() <= NEAR && f.h < size.h;
            let inside = !self.beyond(e, true) && !self.beyond(e, false);
            inside && !cut && f.w > EDGE && f.h > EDGE
        });
        if resized || self.look.is_none() || (route == Route::Press && self.told) {
            return resized;
        }
        let left = self.left(view, route);
        let left: Vec<_> = left.iter().map(|e| whole(&e.frame)).collect();
        let shown = shown.iter().map(|e| e.frame);
        let others: Vec<Rect> = shown.filter(|f| !left.contains(&whole(f))).collect();
        let known = done
            .zip(view.shot.as_deref())
            .and_then(|(done, shot)| done.among(shot, self.window, &others));
        !others.is_empty() && known.is_none_or(|known| known.contains(&false))
    }

    /// Whether all of it is in view, at the sample's size: a browser squeezes what is beyond the
    /// view onto its edge.
    fn shows_whole(&self, f: &Rect) -> bool {
        let (area, size) = (&self.area, &self.control.frame);
        (f.w - size.w).abs() <= NEAR
            && (f.h - size.h).abs() <= NEAR
            && f.x >= area.x - NEAR
            && f.y >= area.y - NEAR
            && f.x + f.w <= area.x + area.w + NEAR
            && f.y + f.h <= area.y + area.h + NEAR
    }

    /// Whether `e` lies past the view on that side.
    fn beyond(&self, e: &Element, up: bool) -> bool {
        if up {
            e.frame.y < self.area.y + EDGE
        } else {
            e.frame.y + e.frame.h > self.area.y + self.area.h - EDGE
        }
    }

    /// Whether there may be more to press on that side: one is listed there, or the view still
    /// shows the kind, done or not. A long list may list only the rows near its view.
    fn more(&self, view: &View, up: bool) -> bool {
        self.kin(view)
            .any(|e| self.shows_whole(&e.frame) || (self.reads_left(e) && self.beyond(e, up)))
    }

    /// The column the controls are in: the wheel turns over what holds them.
    fn column(&self) -> Rect {
        Rect {
            y: self.area.y,
            h: self.area.h,
            ..self.control.frame
        }
    }
}

/// Why the run ended.
enum Ended {
    /// None is left, from one end of the view to the other.
    All,
    /// None in a row of screens, and the view goes on.
    Far,
    /// The others are done, and some that read the same but look different were left alone.
    Odd,
    /// Nothing would tell the pressed ones from the others in another view.
    Stay,
    /// One press changed how all the others look, or took them all away.
    Covered,
    /// A press did nothing.
    NoEffect(Option<String>),
    /// The background did not reach them and the person kept their mouse.
    MouseKept,
    /// The person took the window.
    Held,
    Time,
    Gone(String),
}

impl Ended {
    fn why(&self) -> String {
        match self {
            Self::All => "none like it is left, up or down. Any with another name was left alone".into(),
            Self::Far => "none like it in the last screens, and the view goes on. Scroll on if there may be more".into(),
            Self::Odd => "all that look like it are done, but some with the same name look different or have another size, and were left alone. Scroll to them and look: if they still need it, use click_all on one of them".into(),
            Self::Stay => "they may look and read the same after a press, so only those in view were pressed, once each. Check the image, and scroll on yourself if there are more".into(),
            Self::Covered => "the last press changed how all the others look, as when something opens over them. Look before going on: there may be more".into(),
            Self::NoEffect(None) => "the last press changed nothing. Check the image before pressing that one again".into(),
            Self::NoEffect(Some(error)) => format!("the last press did not go through ({error})"),
            Self::MouseKept => MOUSE_KEPT.into(),
            Self::Held => "the person used the window. Look again, then use click_all on one that is left".into(),
            Self::Time => "there may be more. Use click_all again on one that is left".into(),
            Self::Gone(why) => format!("{why}. Look again before going on"),
        }
    }
}

/// The control `act` points at in `view`: the numbered one, or the innermost at the spot.
fn chosen<'a>(
    controls: &'a [Element],
    el: Option<&Element>,
    at: (f64, f64),
) -> Option<&'a Element> {
    match el {
        Some(el) => controls.iter().find(|e| {
            e.role == el.role
                && [
                    e.frame.x - el.frame.x,
                    e.frame.y - el.frame.y,
                    e.frame.w - el.frame.w,
                    e.frame.h - el.frame.h,
                ]
                .iter()
                .all(|off| off.abs() <= NEAR)
        }),
        None => controls
            .iter()
            .filter(|e| candidates::actionable(e) && e.frame.contains(at.0, at.1))
            .min_by(|a, b| a.frame.area().total_cmp(&b.frame.area())),
    }
}

/// Presses the control `act` points at and every other one like it.
#[allow(clippy::too_many_arguments)]
pub(super) async fn press_all(
    ctx: &AgentCtx,
    win: &WindowInfo,
    obs: &Observed,
    act: &Act,
    marked: Option<RiskCategory>,
    host: &dyn DriveHost,
    scratch: &mut Scratch,
    ticket: &observation::Ticket,
    goal: &Goal,
) -> Did {
    // Until the first press is sent, a refusal changes nothing in the app.
    scratch.refused = true;
    let stopped = || Did::end(false, "stopped", DriveEnd::Cancelled);
    let el = match act.n {
        None => None,
        Some(n) => match element(obs, n) {
            Some(el) => Some(el),
            None => return Did::failed(format!("{n} is not in the list")),
        },
    };
    let spot = act.at.and_then(|at| scratch.picture?.point(at));
    let Some(at) = el.map(|el| el.frame.center()).or(spot) else {
        return Did::failed(
            "click_all needs the number of one of the controls, or its spot in this turn's image",
        );
    };
    let window = obs.snap.info.frame;
    let mut reads = Reads {
        url: web::page_address(&obs.snap, &obs.snap.info)
            .filter(|_| obs.page)
            .map(str::to_owned),
        whole: true,
    };
    // A browser that doesn't tell its controls at once is read as any window.
    if let Some(url) = reads.url.as_deref() {
        let controls = ctx.driver.page_controls(win.win, url).await;
        reads.whole = controls.is_some_and(|all| chosen(&all, el, at).is_some());
    }
    let mut view = match reads.view(ctx, win).await {
        Ok(view) => view,
        Err(why) => return Did::failed(why).looking(),
    };
    let Some(control) = chosen(&view.controls, el, at).cloned() else {
        scratch.pictures = true;
        return Did::guided("there is no control there that can be told from the others. Point at the middle of the button or box itself, or click them one by one").looking();
    };
    if control.secure || commit::is_text_role(&control.role) {
        return Did::guided("click_all is for buttons, boxes and links, never a text field");
    }
    let risk = crate::risk::both(marked, crate::risk::category(&control.label, None));
    if let Err(did) = approve_direct(ctx, goal, risk).await {
        return did;
    }
    match ticket.current(ctx) {
        Ok(true) => {}
        Ok(false) => {
            return Did::failed("the window moved or scrolled since you saw it. Read it again")
                .looking();
        }
        Err(end) => return Did::end(false, "stopped", end),
    }
    // The person's own clicks and keys in the window so far.
    let uses = || {
        let leases = ctx.leases.lock().unwrap_or_else(|e| e.into_inner());
        leases.uses(win.win)
    };
    let used = uses();
    if ctx.cfg.dry_run {
        scratch.delivered = Some(StepOutcome::WouldDo {
            action: ActionKind::Click,
            label: control.label,
            n: act.n.unwrap_or(0),
        });
        return Did::ok("done (dry run: nothing was really done)");
    }
    let page_area = web::document_area(&obs.snap).filter(|_| obs.page);
    let sample = Sample {
        look: view
            .shot
            .as_deref()
            .and_then(|shot| Look::of(shot, window, control.frame)),
        told: control
            .value
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty()),
        window,
        area: page_area.unwrap_or(window),
        control,
    };
    // What is cut off or out of view has no look or size to hold the others against.
    if !sample.shows_whole(&sample.control.frame) {
        return Did::guided(
            "that one is not all in view, so nothing was pressed. Point at one that is, or scroll to it first",
        )
        .looking();
    }
    if sample.look.is_none() && stateless_toggle(&sample.control) {
        return Did::guided(
            "this window doesn't say which of these are on, and it can't be seen, so none was pressed. Press only those you know are off, one by one",
        );
    }
    let mut ticket = ticket.clone();
    let deadline = Deadline::new(&ctx.gate, BUDGET);
    let mut route = if sample.control.token.is_empty() {
        Route::Point
    } else {
        Route::Press
    };
    let places = |v: &View| sample.kin(v).map(|e| whole(&e.frame)).collect::<Vec<_>>();
    // Whether this route changed anything yet: one that never did is given up for the next.
    let mut lands = false;
    let mut pressed = 0usize;
    // Where those are that were pressed and still read as before. One can look different only
    // while the pointer is on it.
    let mut tapped: Vec<[i64; 4]> = Vec::new();
    let mut up = false;
    // Any control up there will do: a browser lists only those near its view. A link of one point,
    // at the top of many pages, is hidden there and not scrolled past.
    let mut controls = view.controls.iter();
    let above = controls.any(|e| e.frame.w > EDGE && sample.beyond(e, true));
    let (mut empty, mut far, mut odd) = (0, false, false);
    // How one looks once it is pressed, where it still reads as before.
    let mut done: Option<Look> = None;
    let ended = loop {
        if ctx.cancel.is_cancelled() {
            return stopped();
        }
        if deadline.passed() {
            break Ended::Time;
        }
        // A click or a key of theirs may have put another document there, so nothing more is pressed.
        if uses() != used {
            break Ended::Held;
        }
        let left = sample.left(&view, route);
        // A pressed one looks as before again, or the only one pressed may be about to.
        let stay = left.iter().any(|e| tapped.contains(&whole(&e.frame)))
            || (pressed == 1 && !tapped.is_empty());
        match ticket.standing(ctx) {
            Ok(Standing::Current) => {}
            Ok(Standing::Held) => break Ended::Held,
            // Every press is planned on a fresh read, so a view that moved is only read again.
            Ok(Standing::Moved) => {
                if stay {
                    break Ended::Stay;
                }
                tapped.clear();
                if let Err(end) = ticket.rebase(ctx) {
                    return Did::end(false, "stopped", end);
                }
                view = match reads.view(ctx, win).await {
                    Ok(view) => view,
                    Err(why) => break Ended::Gone(why),
                };
                continue;
            }
            Err(end) => return Did::end(false, "stopped", end),
        }
        let next = left
            .into_iter()
            .find(|e| !tapped.contains(&whole(&e.frame)))
            .cloned();
        let Some(target) = next else {
            if stay {
                break Ended::Stay;
            }
            tapped.clear();
            odd |= sample.odd(&view, route, done.as_ref());
            empty = if sample.more(&view, up) { 0 } else { empty + 1 };
            let mut end = empty > EMPTY_SCREENS;
            far |= end;
            if !end {
                let wheel = Act {
                    verb: Verb::Scroll,
                    dir: Some(if up { "up" } else { "down" }.into()),
                    n: None,
                    at: None,
                    how: None,
                    ..act.clone()
                };
                let column = Some(sample.column());
                let did = scroll_at(ctx, win, obs, &wheel, column, scratch, &ticket).await;
                if matches!(did.flow, Flow::End(_)) {
                    return did;
                }
                if let Err(end) = ticket.rebase(ctx) {
                    return Did::end(false, "stopped", end);
                }
                let now = match reads.view(ctx, win).await {
                    Ok(now) => now,
                    Err(why) => break Ended::Gone(why),
                };
                // Rows that look alike can hide in the picture that the view moved, and without
                // a picture only the controls tell.
                end =
                    !now.shifted(&view) && (!did.ok || (now.shot.is_none() && !now.differs(&view)));
                view = now;
            }
            if end {
                // ponytail: what was above the start is reached by going back up past what is
                // done. Jump there by the page's own scroll position if that gets slow.
                if up || !above {
                    break match (far, odd) {
                        (true, _) => Ended::Far,
                        (_, true) => Ended::Odd,
                        _ => Ended::All,
                    };
                }
                up = true;
                empty = 0;
            }
            continue;
        };
        empty = 0;
        // By their look, whatever the route: a value reads the same under a question.
        let others = sample.left(&view, Route::Point).len() > 1;
        let at = target.frame.center();
        (scratch.refused, scratch.tried) = (false, true);
        let sent = if route == Route::Press {
            step::show_press(ctx, win, at, ActionKind::Click);
            let target = ElementRef::from_element(win.win, &target);
            ctx.driver
                .click(&ctx.session, &target)
                .await
                .map(drop)
                .map_err(|e| e.to_string())
        } else {
            match click_point(ctx, win, at, None, route == Route::Mouse, host, goal).await {
                // Nothing was sent, and the next round reads the window again.
                Ok(Some(Err(why))) if why == copy::DRIVE_VIEW_MOVED => continue,
                Ok(Some(sent)) => sent,
                Ok(None) => return stopped(),
                Err(did) => return did,
            }
        };
        let settle = if risk.is_some() {
            COMMIT_SETTLE
        } else {
            SETTLE
        };
        let (place, were) = (whole(&target.frame), places(&view));
        let turn = were.iter().position(|p| *p == place);
        let read = sample.reads(&view);
        let peers = view.controls.iter().filter(|e| e.role == target.role);
        let nth = peers.map(|e| whole(&e.frame)).position(|p| p == place);
        let started = Instant::now();
        let mut last: Option<View> = None;
        let seen = loop {
            tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => return stopped(),
                () = sleep(POINTER_POLL) => {}
            }
            let now = match reads.view(ctx, win).await {
                Ok(now) => now,
                Err(why) => break Err(why),
            };
            let are = places(&now);
            // It is where it was, or in its turn among them when the press moved the list.
            let same = if are.contains(&place) {
                Some(place)
            } else {
                turn.and_then(|turn| are.get(turn).copied())
            };
            // It reads otherwise in its turn, after the same ones: others that came into the list
            // since don't hide that it changed.
            let reads = sample.reads(&now);
            let changed = nth.is_some_and(|n| {
                reads.get(..n) == read.get(..n) && reads.get(n).is_some_and(|r| *r != read[n])
            });
            let still = !changed
                && are.len() >= were.len()
                && sample
                    .left(&now, route)
                    .iter()
                    .any(|e| Some(whole(&e.frame)) == same);
            let landed = !still || now.differs(&view) || shows(&view, &now, window, at);
            // The next press is placed on this view, so the list must have come to rest in it.
            let rests = !last.as_ref().unwrap_or(&view).differs(&now);
            if (!still && rests) || started.elapsed() >= settle {
                break Ok((still, landed, same, now));
            }
            last = Some(now);
        };
        let (still, landed, same, now) = match seen {
            Ok(seen) => seen,
            // The press led away from the page, or closed the window.
            Err(why) => {
                pressed += 1;
                break Ended::Gone(why);
            }
        };
        view = now;
        if landed {
            pressed += 1;
            lands = true;
            let moved = places(&view) != were;
            let left = sample.left(&view, Route::Point);
            let left: Vec<_> = left.iter().map(|e| whole(&e.frame)).collect();
            let it = sample.kin(&view).find(|e| Some(whole(&e.frame)) == same);
            // Never the look of another one that took its place.
            if let Some(it) = it.filter(|e| sample.reads_left(e))
                && !left.contains(&whole(&it.frame))
                && let Some(shot) = view.shot.as_deref()
            {
                done = Look::of(shot, window, it.frame);
            }
            // Something opened over them: what is behind it is not to be pressed.
            if others && left.is_empty() && (!moved || sample.kin(&view).next().is_none()) {
                break Ended::Covered;
            }
            if moved {
                // Nothing tells which of them was pressed.
                if still {
                    break Ended::Stay;
                }
                tapped.clear();
            } else if sample
                .kin(&view)
                .any(|e| whole(&e.frame) == place && sample.reads_left(e))
            {
                tapped.push(place);
            }
            continue;
        }
        // Sent again another way only while nothing ever landed this way, the window can be
        // seen, and a second one could do no harm.
        if lands || risk.is_some() || view.shot.is_none() {
            break Ended::NoEffect(sent.err());
        }
        match route {
            Route::Press => route = Route::Point,
            Route::Point => {
                match borrow_mouse(ctx, win, host, scratch, goal, MouseCause::Spots).await {
                    Ok(true) => route = Route::Mouse,
                    Ok(false) => break Ended::MouseKept,
                    Err(did) => return did,
                }
                // The person may have used the window while they were asked.
                view = match reads.view(ctx, win).await {
                    Ok(view) => view,
                    Err(why) => break Ended::Gone(why),
                };
            }
            Route::Mouse => break Ended::NoEffect(sent.err()),
        }
    };
    // Whatever it did, the next turn sees the window, and where the caret went is unknown.
    scratch.pictures = true;
    scratch.field = None;
    scratch.spot = None;
    scratch.delivered = None;
    let why = ended.why();
    if pressed == 0 {
        return Did::failed(why).looking();
    }
    scratch.refused = false;
    scratch.swept = matches!(ended, Ended::All);
    scratch.delivered = Some(StepOutcome::Done {
        action: ActionKind::Click,
        label: sample.control.label,
        n: 0,
        changed: true,
    });
    Did::ok(format!(
        "pressed {pressed} like this one, each checked for a change after its press; {why}"
    ))
    .looking()
}

/// Whether a press at `at` shows in the pixels of `after`, against `before`.
fn shows(before: &View, after: &View, window: Rect, at: (f64, f64)) -> bool {
    before
        .shot
        .as_deref()
        .zip(after.shot.as_deref())
        .and_then(|(before, after)| click_shows(before, after, window, at))
        == Some(true)
}
