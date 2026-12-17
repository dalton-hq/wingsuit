//! A local correction belongs to one round. It cannot operate a field or send
//! a key chord. The only available action is a fresh, verified keypad press.
use super::*;

const NO_EDIT: &str = "I can't verify an editable entry of my own. I left it untouched.";
const NO_REPEAT: &str =
    "I already submitted this entry. Check the visible feedback before choosing a new one.";

pub(super) fn backspace(el: &Element) -> bool {
    // Catch ambiguous labels here too. They must never fall through to
    // ordinary clicks. Only an exact, unadorned button can be used below.
    el.label.contains(['⌫', '⌦'])
        || el
            .label
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase()
            .contains("backspace")
}

fn enter(el: &Element) -> bool {
    let label = el.label.trim();
    el.role == "AXButton"
        && (label.eq_ignore_ascii_case("enter")
            || label.eq_ignore_ascii_case("return")
            || label == "↵")
}

// Between symbols only the input may change. During a preview bind the
// glyphs too. Tokens are reissued on every snapshot and cannot be cached.
fn geometry(snap: &WindowSnapshot, preview: bool) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    let win = &snap.info;
    (
        win.win,
        &win.title,
        win.focused,
        win.on_screen,
        &win.app_name,
        [win.frame.x, win.frame.y, win.frame.w, win.frame.h].map(f64::to_bits),
    )
        .hash(&mut hash);
    if preview {
        keypad(snap).hash(&mut hash);
        cells(snap).is_some().hash(&mut hash);
    }
    for e in snap.elements.iter().filter(|e| {
        e.role == "AXWebArea"
            || Pressed::dialog(e)
            || e.secure
            || link::in_document(e) && (preview || glyph(e).is_none())
            || e.focused && commit::is_text_role(&e.role)
    }) {
        let f = e.frame;
        (
            &e.path,
            &e.role,
            [f.x, f.y, f.w, f.h].map(f64::to_bits),
            e.enabled,
            e.secure,
        )
            .hash(&mut hash);
        if link::in_document(e) {
            (&e.label, &e.value).hash(&mut hash);
        }
        if commit::is_text_role(&e.role) {
            e.focused.hash(&mut hash);
        }
    }
    hash.finish()
}

pub(super) fn target_state(snap: &WindowSnapshot) -> u64 {
    geometry(snap, true)
}

/// Only one local backspace and one commit key among a group of nearby
/// character buttons. Never infer a key from a location or an unnamed icon.
fn keypad(snap: &WindowSnapshot) -> Option<(usize, usize)> {
    let root = visual::page_root(snap, &[])?;
    if dismiss::obstructed(snap)
        || web::private_window(&snap.info.title)
        || snap.elements.iter().any(|e| {
            Pressed::dialog(e)
                || matches!(e.role.as_str(), "AXDialog" | "AXSheet" | "AXPopover")
                || (link::in_document(e) || e.focused)
                    && (verify::is_secure(e)
                        || commit::is_text_role(&e.role)
                        || e.role == "AXComboBox")
        })
    {
        return None;
    }
    let items = controls(snap, &[]);
    let locate = |kind: fn(&Element) -> bool| {
        let mut keys = snap
            .elements
            .iter()
            .filter(|e| link::in_document(e) && kind(e));
        let key = keys.next()?;
        if keys.next().is_some()
            || key.role != "AXButton"
            || key.value.as_deref().is_some_and(|v| !v.is_empty())
            || !visual::clear(snap, root, key)
            || !key.path.strip_suffix("/AXButton")?.split('/').all(|part| {
                matches!(
                    part,
                    "AXWindow"
                        | "AXGroup"
                        | "AXSplitGroup"
                        | "AXTabGroup"
                        | "AXScrollArea"
                        | "AXWebArea"
                )
            })
            || snap
                .elements
                .iter()
                .filter(|e| e.token == key.token)
                .count()
                != 1
        {
            return None;
        }
        let row = key.frame;
        let adjacent = items.iter().any(|e| {
            key_button(e)
                && e.path == key.path
                && (e.frame.center().1 - row.center().1).abs() <= row.h * 0.4
                && (e.frame.center().0 - row.center().0).abs() <= row.w * 0.5 + row.h * 2.
                && !e.frame.intersects(&row)
        });
        if !adjacent {
            return None;
        }
        Some((items.iter().position(|el| std::ptr::eq(*el, key))? + 1, key))
    };
    let (back, b) = locate(backspace)?;
    let (submit, s) = locate(enter)?;
    if s.path != b.path || !(b.label.eq_ignore_ascii_case("backspace") || b.label == "⌫") {
        return None;
    }
    let keys = items
        .iter()
        .filter(|e| key_button(e))
        .map(|e| (e.path == b.path && visual::clear(snap, root, e)).then_some(e.frame))
        .collect::<Option<Vec<_>>>()?;
    let count = keys.len();
    (count >= 6 && visual::cluster(keys, count)?.len() == count).then_some((back, submit))
}

#[derive(Clone, PartialEq)]
struct Cell(char, Rect, String);

fn cells(snap: &WindowSnapshot) -> Option<Vec<Cell>> {
    let root = visual::page_root(snap, &[])?;
    visible(snap)
        .filter_map(|e| {
            glyph(e)
                .map(|ch| visual::clear(snap, root, e).then(|| Cell(ch, e.frame, e.path.clone())))
        })
        .collect()
}

/// Only parse the locally generated, numbered glyph annotations. Every
/// sample must match a character in the same row and have an RGB value.
fn paint(screen: &Screen, cells: &[Cell], tail: usize) -> Option<Vec<u32>> {
    let runs = proof::runs(&screen.results);
    if tail > 0 && runs.last()?.len() != tail {
        return None;
    }
    let mut out = Vec::new();
    let mut runs = runs.iter();
    for body in screen
        .results
        .lines()
        .filter_map(|line| line.split_once(' ').map(|pair| pair.1))
    {
        let Some((text, detail)) = body.strip_prefix('"').and_then(|s| s.split_once("\" | "))
        else {
            continue;
        };
        if !text.bytes().all(|b| b.is_ascii_alphanumeric()) || text != runs.next()? {
            return None;
        }
        let mut samples = detail.split_whitespace();
        for (index, ch) in text.chars().enumerate() {
            if cells.get(out.len())?.0 != ch || samples.next()? != format!("{}:{ch}", index + 1) {
                return None;
            }
            out.push(rgb(samples.next()?)?);
        }
        if samples.next().is_some() {
            return None;
        }
    }
    (runs.next().is_none() && out.len() == cells.len()).then_some(out)
}

fn rgb(sample: &str) -> Option<u32> {
    let (name, hex) = sample.split_once('#')?;
    if name.is_empty() || hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

// Ignore small sampling differences just as the result verifier does.
// A noisy reading proves neither acceptance nor an unchanged draft.
fn changed(a: u32, b: u32) -> bool {
    a.to_be_bytes()
        .into_iter()
        .zip(b.to_be_bytes())
        .any(|(x, y)| x.abs_diff(y) > 8)
}

/// A changed highlight on the keypad can be feedback even when the input
/// itself hasn't changed. Require actual paint on each key, including after
/// the last glyph disappears. Button focus alone may follow the last press.
fn key_colors(screen: &Screen) -> Option<Vec<u32>> {
    controls(&screen.snap, &[])
        .iter()
        .enumerate()
        .filter(|(_, key)| key_button(key) || enter(key) || backspace(key))
        .map(|(i, key)| {
            let prefix = format!("{} Button {:?} ", i + 1, key.label);
            let detail = screen
                .controls
                .lines()
                .find_map(|line| line.strip_prefix(&prefix))?;
            let color = detail
                .strip_prefix("focused ")
                .unwrap_or(detail)
                .split_whitespace()
                .next()?;
            rgb(color)
        })
        .collect()
}

fn lease(ctx: &AgentCtx, win: &WindowInfo) -> Option<(u64, u64)> {
    let table = ctx.leases.lock().unwrap_or_else(|e| e.into_inner());
    (table.holder(win.win).as_deref() == Some(&ctx.name)).then_some(())?;
    Some((table.generation(win.win)?, table.viewport(win.win)))
}

struct Draft {
    page: WebRequest,
    win: WindowInfo,
    session: String,
    gate: tokio::sync::watch::Receiver<bool>,
    lease: (u64, u64),
    fixed: u64,
    cells: Vec<Cell>,
    base: usize,
    value: String,
    colors: Vec<u32>,
    keys: Vec<u32>,
    time: u64,
}

impl Draft {
    fn current(&self, ctx: &AgentCtx, snap: &WindowSnapshot) -> bool {
        !ctx.cancel.is_cancelled()
            && ctx.session == self.session
            && lease(ctx, &self.win) == Some(self.lease)
            && ctx.cfg.blackout_list().allows(&self.win.bundle_id)
            && !*self.gate.borrow()
            && !self.gate.has_changed().unwrap_or(true)
            && ctx.typed_secrets().is_empty()
            && snap.info == self.win
            && same_document(snap, &self.win, &self.page)
            && geometry(snap, false) == self.fixed
            && keypad(snap).is_some()
    }

    /// The suffix must grow left to right, on a separate line from all
    /// earlier material. Require an exact receipt after every symbol.
    fn append(&mut self, snap: &WindowSnapshot) -> bool {
        let Some(mut current) = cells(snap) else {
            return false;
        };
        let Some(cell) = current.pop() else {
            return false;
        };
        let typed = self.cells.len() - self.base;
        if current != self.cells
            || snap.t_ns <= self.time
            || !self
                .value
                .as_bytes()
                .get(typed)
                .is_some_and(|&ch| (cell.0 as u8).eq_ignore_ascii_case(&ch))
            || self.cells.last().is_some_and(|prev| {
                if typed == 0 {
                    prev.1.y + prev.1.h > cell.1.y
                } else {
                    prev.2 != cell.2
                        || prev.1.x + prev.1.w > cell.1.x
                        || (prev.1.center().1 - cell.1.center().1).abs() > cell.1.h * 0.3
                }
            })
        {
            return false;
        }
        self.time = snap.t_ns;
        self.cells.push(cell);
        true
    }

    fn matching(&self, ctx: &AgentCtx, snap: &WindowSnapshot) -> bool {
        self.current(ctx, snap)
            && snap.t_ns > self.time
            && cells(snap).as_ref() == Some(&self.cells)
    }

    async fn read(&self, ctx: &AgentCtx) -> Option<Screen> {
        let mut win = self.win.clone();
        let fresh = tokio::select! {
            biased;
            ()=ctx.cancel.cancelled()=>return None,
            result=timeout(Duration::from_millis(2100),Screen::read(ctx,&mut win,&self.page))=>result.ok()?.ok()?,
        };
        (fresh.page == self.page && fresh.close.is_none() && self.matching(ctx, &fresh.snap))
            .then_some(fresh)
    }

    fn measured(&self, screen: &Screen) -> Option<Vec<u32>> {
        if screen.page != self.page || screen.close.is_some() {
            return None;
        }
        paint(screen, &self.cells, self.cells.len() - self.base)
    }

    fn complete_feedback(&self, colors: &[u32]) -> bool {
        colors[..self.base] == self.colors[..self.base]
            && colors[self.base..]
                .iter()
                .zip(&self.colors[self.base..])
                .all(|(&a, &b)| changed(a, b))
    }

    fn unchanged(&self, screen: &Screen) -> bool {
        self.measured(screen).as_ref() == Some(&self.colors)
            && key_colors(screen).as_ref() == Some(&self.keys)
    }
}

/// Constructed only inside the existing grouped-key path. Failure to
/// establish a binding disables correction, never authorizes more input.
#[derive(Default)]
pub(super) struct Entry(Option<Draft>, Option<(WebRequest, String)>);

impl Entry {
    pub(super) fn new(ctx: &AgentCtx, screen: &Screen, d: &Decision) -> Self {
        let observe = || {
            let snap = &screen.snap;
            if d.action != Action::Keys
                || screen.close.is_some()
                || d.target != keypad(snap)?.1
                || d.value.len() < 2
                || d.value.len() > MAX_KEYS
                || !d.value.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                return None;
            }
            sequence(snap, &d.value, &[])?
                .iter()
                .all(|e| key_button(e))
                .then_some(())?;
            let cells = cells(snap)?;
            let draft = Draft {
                page: screen.page.clone(),
                win: snap.info.clone(),
                session: ctx.session.clone(),
                gate: ctx.gate.watch(),
                lease: lease(ctx, &snap.info)?,
                fixed: geometry(snap, false),
                base: cells.len(),
                cells,
                value: d.value.clone(),
                colors: Vec::new(),
                keys: Vec::new(),
                time: snap.t_ns,
            };
            draft.current(ctx, snap).then_some(draft)
        };
        let submission = d
            .target
            .checked_sub(1)
            .and_then(|i| controls(&screen.snap, &ctx.typed_secrets()).get(i).copied())
            .filter(|key| {
                enter(key)
                    && d.action == Action::Keys
                    && !d.value.is_empty()
                    && d.value.len() <= MAX_KEYS
            })
            .map(|_| (screen.page.clone(), d.value.clone()));
        Self(observe(), submission)
    }

    pub(super) fn received(&mut self, ctx: &AgentCtx, snap: &WindowSnapshot) {
        if let Some(draft) = self.0.as_mut()
            && (!draft.current(ctx, snap) || !draft.append(snap))
        {
            self.0 = None;
        }
    }

    pub(super) async fn before_submit(&mut self, ctx: &AgentCtx, snap: &WindowSnapshot) {
        let Some(mut draft) = self.0.take() else {
            return;
        };
        if draft.cells.len() != draft.base + draft.value.len()
            || snap.t_ns != draft.time
            || !draft.current(ctx, snap)
        {
            return;
        }
        let Some(screen) = draft.read(ctx).await else {
            return;
        };
        let (Some(colors), Some(keys)) = (draft.measured(&screen), key_colors(&screen)) else {
            return;
        };
        if !colors[draft.base..]
            .iter()
            .all(|&v| v == colors[draft.base])
        {
            return;
        }
        draft.colors = colors;
        draft.keys = keys;
        draft.time = screen.snap.t_ns;
        self.0 = Some(draft);
    }
}

/// One earlier submission by this agent established how this particular
/// surface responds. Never infer acceptance from a fixed color or layout.
struct Example {
    entry: Draft,
    feedback: Vec<u32>,
}

impl Example {
    fn recognizes(&self, next: &Draft, ctx: &AgentCtx, snap: &WindowSnapshot) -> bool {
        let prev = &self.entry;
        let n = prev.value.len();
        prev.current(ctx, snap)
            && prev.page == next.page
            && next.base == prev.cells.len()
            && next.value.len() == n
            && next.cells[..next.base] == prev.cells
            && next.colors[..next.base] == self.feedback
            && prev.colors[prev.base] == next.colors[next.base]
            && prev.cells[prev.base..]
                .iter()
                .zip(&next.cells[next.base..])
                .all(|(prior, cell)| {
                    let a = prior.1;
                    let b = cell.1;
                    prior.2 == cell.2
                        && (a.center().0 - b.center().0).abs() <= 2.
                        && (a.h - b.h).abs() <= 2.
                        && b.y >= a.y + a.h
                        && b.y - a.y <= a.h * 3.
                })
    }
}

#[derive(Default)]
pub(super) struct State {
    pending: Option<Draft>,
    previous: Option<Example>,
    offered: Option<(usize, u64)>,
    submitted: Vec<(WebRequest, String)>,
}

impl State {
    pub(super) fn submitted(
        &mut self,
        ctx: &AgentCtx,
        entry: &mut Entry,
        after: Option<&WindowSnapshot>,
    ) {
        self.offered = None;
        if let Some(pair) = entry.1.take() {
            self.submitted.push(pair);
        }
        self.pending = entry.0.take().and_then(|mut draft| {
            let snap = after?;
            if draft.colors.len() != draft.cells.len()
                || draft.cells.len() != draft.base + draft.value.len()
                || !draft.matching(ctx, snap)
            {
                return None;
            }
            draft.time = snap.t_ns;
            Some(draft)
        });
        if self.pending.is_none() {
            self.previous = None;
        }
    }

    /// A timing sample never consumes the pending draft or offers an edit.
    /// The entire submitted row and keypad must still be measurable.
    pub(super) fn painted(&self, ctx: &AgentCtx, screen: &Screen) -> Option<Vec<u32>> {
        let draft = self.pending.as_ref()?;
        if !draft.matching(ctx, &screen.snap)
            || screen.snap.t_ns.saturating_sub(draft.time) < 1_000_000_000
        {
            return None;
        }
        let mut colors = draft.measured(screen)?;
        if !draft.complete_feedback(&colors) {
            return None;
        }
        colors.extend(key_colors(screen)?);
        Some(colors)
    }

    pub(super) fn hint(&mut self, ctx: &AgentCtx, screen: &Screen) -> String {
        self.offered = None;
        if self.previous.as_ref().is_some_and(|prev| {
            screen.close.is_some()
                || screen.page != prev.entry.page
                || !prev.entry.current(ctx, &screen.snap)
        }) {
            self.previous = None;
        }
        let Some(back) = self.observe(ctx, screen) else {
            return String::new();
        };
        format!(
            "\nThe latest entry has none of the feedback shown on the preceding entry. \
             If a correction is appropriate, choose click on control {back} to clear only my latest entry, \
             one verified local backspace at a time. Choose a different input on the next observation. \
             Do not submit again now."
        )
    }

    fn observe(&mut self, ctx: &AgentCtx, screen: &Screen) -> Option<usize> {
        let draft = self.pending.take()?;
        if !draft.matching(ctx, &screen.snap)
            || screen.snap.t_ns.saturating_sub(draft.time) < 1_000_000_000
        {
            return None;
        }
        let colors = draft.measured(screen)?;
        if draft.complete_feedback(&colors) {
            self.previous = Some(Example {
                entry: draft,
                feedback: colors,
            });
            return None;
        }
        if colors != draft.colors
            || key_colors(screen)? != draft.keys
            || !self
                .previous
                .as_ref()?
                .recognizes(&draft, ctx, &screen.snap)
        {
            return None;
        }
        let (back, _) = keypad(&screen.snap)?;
        self.pending = Some(draft);
        self.offered = Some((back, screen.snap.t_ns));
        Some(back)
    }

    fn duplicate(&self, screen: &Screen, value: &str) -> bool {
        self.submitted
            .iter()
            .any(|(page, prior)| page == &screen.page && prior.eq_ignore_ascii_case(value))
    }

    pub(super) fn offered(&self, screen: &Screen) -> Option<usize> {
        self.offered
            .filter(|(_, time)| *time == screen.snap.t_ns)
            .map(|(id, _)| id)
    }

    /// A duplicate is a local no-op. It must never spend a mode review
    /// or count against the independent limit on genuine refusals.
    pub(super) fn would_repeat(
        &self,
        screen: &Screen,
        d: &Decision,
        chosen: Option<&Element>,
    ) -> bool {
        if let Some(id) = self.offered(screen) {
            return match d.action {
                Action::Click => d.target != id || !chosen.is_some_and(backspace),
                Action::Keys | Action::Type | Action::Up | Action::Down => true,
                _ => false,
            };
        }
        d.action == Action::Keys && self.duplicate(screen, &d.value)
            || d.action == Action::Click
                && chosen.is_some_and(enter)
                && proof::runs(&screen.results)
                    .last()
                    .is_some_and(|v| self.duplicate(screen, v))
    }

    /// A proposed backspace never falls through to a normal click. One
    /// explicit decision can retract the verified row, never another row.
    pub(super) async fn preflight(
        &mut self,
        session: &mut Session<'_>,
        screen: &Screen,
        d: &Decision,
    ) -> Result<Option<String>, StepOutcome> {
        let ctx = session.ctx;
        let items = controls(&screen.snap, &ctx.typed_secrets());
        let chosen = d.target.checked_sub(1).and_then(|i| items.get(i)).copied();
        if matches!(d.action, Action::Keys | Action::Click) && chosen.is_some_and(backspace) {
            if d.action != Action::Click
                || session.plan.intent != destination::Intent::Act
                || !session.taken
                || !d.value.is_empty()
                || !d.proof.is_empty()
                || !d.support.is_empty()
                || self.offered.take() != Some((d.target, screen.snap.t_ns))
                || keypad(&screen.snap).map(|keys| keys.0) != Some(d.target)
            {
                return Ok(Some(NO_EDIT.into()));
            }
            let Some(mut draft) = self.pending.take() else {
                return Ok(Some(NO_EDIT.into()));
            };
            if !draft.matching(ctx, &screen.snap)
                || !draft.unchanged(screen)
                || session.win != draft.win
            {
                return Ok(Some(NO_EDIT.into()));
            }
            if session.actions.saturating_add(draft.value.len()) > ctx.cfg.drive.max_actions {
                return Err(failed(copy::DRIVE_BUDGET));
            }
            draft.time = screen.snap.t_ns;
            draft.clear(session).await?;
            return Ok(Some(
                "Cleared my latest entry. The earlier rows are unchanged. Choose a new sequence."
                    .into(),
            ));
        }
        if self.would_repeat(screen, d, chosen) {
            return Ok(Some(NO_REPEAT.into()));
        }
        if d.action != Action::Wait {
            self.offered = None;
            self.pending = None;
            if d.action != Action::Keys {
                self.previous = None;
            }
        }
        Ok(None)
    }
}

impl Draft {
    /// Verify the exact suffix shrank by one. Even an apparent no-op
    /// disarms the remaining presses immediately. Never retry a backspace.
    fn removed(&mut self, ctx: &AgentCtx, snap: &WindowSnapshot) -> bool {
        if self.cells.len() <= self.base
            || snap.t_ns <= self.time
            || !self.current(ctx, snap)
            || cells(snap).as_deref() != Some(&self.cells[..self.cells.len() - 1])
        {
            return false;
        }
        self.cells.pop();
        self.colors.pop();
        self.time = snap.t_ns;
        true
    }

    async fn clear(&mut self, session: &mut Session<'_>) -> Result<(), StepOutcome> {
        let ctx = session.ctx;
        session.note("Correcting my last entry…");
        loop {
            let screen = self.read(ctx).await.ok_or_else(|| {
                if ctx.cancel.is_cancelled() {
                    StepOutcome::Cancelled
                } else {
                    failed(UNKNOWN)
                }
            })?;
            if !self.unchanged(&screen) {
                return Err(failed(UNKNOWN));
            }
            if self.cells.len() == self.base {
                return Ok(());
            }
            let snap = &screen.snap;
            let (id, _) = keypad(snap).ok_or_else(|| failed(UNKNOWN))?;
            let button = controls(snap, &[])[id - 1];
            let aim = Aim::Link(target(snap, &self.page, button));
            self.time = snap.t_ns;
            // The step owns cancellation at its commit point. Dropping an
            // in-flight dispatch would lose the receipt for a delivered click.
            let after = session
                .press(aim, ActionKind::Click, &button.label, None, None)
                .await?;
            if !after.as_ref().is_some_and(|next| self.removed(ctx, next)) {
                return Err(failed(UNKNOWN));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use wingsuit_decide::{FakeDecider, Router};
    use wingsuit_hands::{ActionOutcome, Driver, DriverError, Effect, ElementRef};
    use wingsuit_proto::screen::WindowRef;
    use wingsuit_trace::{MemorySink, Tracer};

    const WIN: WindowRef = WindowRef {
        pid: 82,
        window_id: 34,
    };
    const ORIGINAL: &str = "1BA";
    const ACCEPTED: &str = "A2B";
    const REJECTED: &str = "33C";
    const BUTTONS: [&str; 8] = ["Enter", "A", "B", "C", "1", "2", "3", "Backspace"];
    const BACK: usize = BUTTONS.len();

    fn page() -> WebRequest {
        WebRequest {
            url: "https://example.org/exercise".into(),
            browser: None,
        }
    }

    fn decision(action: Action, target: usize, value: &str) -> Decision {
        Decision {
            action,
            target,
            value: value.into(),
            proof: String::new(),
            note: String::new(),
            support: vec![],
        }
    }

    fn snapshot(text: &str, t_ns: u64) -> WindowSnapshot {
        let rect = |x, y, w, h| Rect { x, y, w, h };
        let info = WindowInfo {
            win: WIN,
            app_name: "Safari".into(),
            bundle_id: "com.apple.Safari".into(),
            title: "Exercise".into(),
            frame: rect(0., 0., 320., 240.),
            on_screen: true,
            focused: true,
        };
        let mut elements = Vec::new();
        let mut add = |role: &str, label: &str, frame: Rect| {
            let idx = elements.len() as u32;
            elements.push(Element {
                idx,
                role: role.into(),
                label: label.into(),
                frame,
                path: match idx {
                    0 => "AXWindow/AXWebArea".into(),
                    1 => "AXWindow/AXToolbar/AXTextField".into(),
                    _ => format!("AXWindow/AXWebArea/AXGroup/{role}"),
                },
                token: format!("{t_ns}-{idx}"),
                value: (idx < 2).then(|| page().url),
                enabled: true,
                focused: false,
                secure: false,
            });
        };
        add("AXWebArea", "Exercise", rect(0., 24., 320., 216.));
        add(
            "AXTextField",
            "smart search field",
            rect(20., 2., 215., 18.),
        );
        for (i, name) in BUTTONS.iter().enumerate() {
            add("AXButton", name, rect(6. + i as f64 * 39., 182., 35., 35.));
        }
        for (i, ch) in text.chars().enumerate() {
            add(
                "AXStaticText",
                &ch.to_string(),
                rect(
                    108. + (i % 3) as f64 * 42.,
                    42. + (i / 3) as f64 * 36.,
                    18.,
                    22.,
                ),
            );
        }
        WindowSnapshot {
            info,
            t_ns,
            elements,
        }
    }

    #[derive(Clone, Copy, Default)]
    enum Fault {
        #[default]
        None,
        NoEffect,
        WrongCell,
        LostReceipt,
        Repaint,
        Cover,
    }

    // Real local PNG measurements, changing AX tokens and exactly one
    // permitted dispatch method. A coordinate click or key chord panics.
    struct Panel {
        text: String,
        marked: usize,
        time: u64,
        clicks: Vec<String>,
        fault: Fault,
    }

    type Interruption = (u64, Box<dyn FnOnce() + Send>);
    struct Pad(Mutex<Panel>, Mutex<Option<Interruption>>);

    impl Pad {
        fn sample(&self) -> WindowSnapshot {
            let mut panel = self.0.lock().unwrap();
            panel.time += 1;
            let mut snap = snapshot(&panel.text, panel.time);
            if matches!(panel.fault, Fault::Cover) {
                overlay(&mut snap);
            }
            snap
        }

        async fn read(&self, ctx: &AgentCtx) -> Screen {
            Screen::read(ctx, &mut self.sample().info, &page())
                .await
                .unwrap()
        }
    }

    fn overlay(snap: &mut WindowSnapshot) {
        let mut area = snap.elements[0].clone();
        area.path.push_str("/AXWebArea");
        area.frame = Rect {
            x: 0.,
            y: 158.,
            w: 320.,
            h: 82.,
        };
        area.value = None;
        area.idx = 150;
        area.token = "cover".into();
        snap.elements.push(area);
    }

    #[async_trait]
    impl Driver for Pad {
        async fn list_windows(&self) -> Result<Vec<WindowInfo>, DriverError> {
            Ok(vec![self.sample().info])
        }
        async fn list_apps(&self) -> Result<Vec<String>, DriverError> {
            unreachable!()
        }
        async fn snapshot(&self, _: &str, win: WindowRef) -> Result<WindowSnapshot, DriverError> {
            assert_eq!(win, WIN);
            let snap = self.sample();
            let mut hook = self.1.lock().unwrap();
            if hook.as_ref().is_some_and(|(at, _)| *at == snap.t_ns) {
                let (_, interrupt) = hook.take().unwrap();
                interrupt();
            }
            Ok(snap)
        }
        async fn capture_png(&self, _: &str, win: WindowRef) -> Result<Vec<u8>, DriverError> {
            assert_eq!(win, WIN);
            let marked = self.0.lock().unwrap().marked;
            let mut rgba = vec![255; 320 * 240 * 4];
            for y in 42..42 + 36 * marked {
                rgba[y * 320 * 4..(y + 1) * 320 * 4].fill(0x60);
                for x in 0..320 {
                    rgba[(y * 320 + x) * 4 + 3] = 255;
                }
            }
            Ok(crate::vision::encode_rgba(&rgba, 320, 240).unwrap())
        }
        async fn click(&self, _: &str, target: &ElementRef) -> Result<ActionOutcome, DriverError> {
            let mut panel = self.0.lock().unwrap();
            let snap = snapshot(&panel.text, panel.time);
            let button = snap
                .elements
                .iter()
                .find(|e| e.token == target.token)
                .expect("fresh token");
            assert_eq!(target.win, WIN);
            assert_eq!(button.role, "AXButton");
            assert_eq!(button.frame, target.frame);
            panel.clicks.push(button.label.clone());
            match button.label.as_str() {
                "Enter" => {
                    if panel.text.ends_with(ACCEPTED) {
                        panel.marked += 1;
                    }
                }
                "Backspace" => match panel.fault {
                    Fault::NoEffect => {}
                    Fault::LostReceipt => {
                        panel.text.pop();
                        return Err(DriverError::StaleElement("lost".into()));
                    }
                    Fault::WrongCell => {
                        panel.text.remove(0);
                    }
                    Fault::Repaint => {
                        panel.text.pop();
                        panel.marked += 1;
                    }
                    Fault::Cover => panic!("covered button pressed"),
                    Fault::None => {
                        panel.text.pop();
                    }
                },
                letter if key_button(button) => panel.text.push_str(letter),
                _ => panic!("unexpected button"),
            }
            Ok(ActionOutcome {
                ok: true,
                background: true,
                effect: Effect::Unverifiable,
                detail: String::new(),
            })
        }
        async fn click_point(
            &self,
            _: &str,
            _: WindowRef,
            _: f64,
            _: f64,
        ) -> Result<ActionOutcome, DriverError> {
            unreachable!()
        }
        async fn press_keys(
            &self,
            _: &str,
            _: WindowRef,
            _: &str,
        ) -> Result<ActionOutcome, DriverError> {
            unreachable!()
        }
        async fn type_text(
            &self,
            _: &str,
            _: &ElementRef,
            _: &str,
        ) -> Result<ActionOutcome, DriverError> {
            unreachable!()
        }
        async fn set_value(
            &self,
            _: &str,
            _: &ElementRef,
            _: &str,
        ) -> Result<ActionOutcome, DriverError> {
            unreachable!()
        }
        async fn scroll(
            &self,
            _: &str,
            _: &ElementRef,
            _: i32,
        ) -> Result<ActionOutcome, DriverError> {
            unreachable!()
        }
        async fn open_app(&self, _: &str, _: &str) -> Result<WindowInfo, DriverError> {
            unreachable!()
        }
        async fn end_session(&self, _: &str) -> Result<(), DriverError> {
            Ok(())
        }
    }

    fn fixture() -> (AgentCtx, Arc<Pad>, Goal, destination::Plan) {
        let pad = Arc::new(Pad(
            Mutex::new(Panel {
                text: ORIGINAL.into(),
                marked: 1,
                time: 0,
                clicks: vec![],
                fault: Fault::None,
            }),
            Mutex::new(None),
        ));
        let tracer = Tracer::new("keypad", Arc::new(MemorySink::new()));
        let fake = Arc::new(FakeDecider::new(|_| panic!("no new decisions")));
        let (mut ctx, _) = AgentCtx::new(
            "A",
            pad.clone(),
            Arc::new(Router::new(fake.clone(), fake, tracer.clone())),
            Arc::new(crate::ui::NullUi),
            tracer,
            Arc::new(Default::default()),
        );
        Arc::make_mut(&mut ctx.cfg).cursor_speed_ms = 0;
        ctx.leases.lock().unwrap().acquire(&ctx.name, WIN).unwrap();
        let goal = Goal {
            utterance: 11,
            text: "Complete the inventory exercise".into(),
        };
        let plan = destination::Plan {
            choose_method: false,
            pages: vec![page()],
            intent: destination::Intent::Act,
            count: 1,
            success: "Completed".into(),
        };
        (ctx, pad, goal, plan)
    }

    fn session<'a>(ctx: &'a AgentCtx, goal: &'a Goal, plan: &'a destination::Plan) -> Session<'a> {
        Session {
            ctx,
            win: snapshot("", 0).info,
            goal,
            host: &crate::drive::NoHost,
            plan,
            completed: 0,
            actions: 0,
            taken: false,
        }
    }

    #[tokio::test]
    async fn grouped_sequences_learn_feedback_and_clear_only_the_verified_tail() {
        let (ctx, pad, goal, plan) = fixture();
        let mut session = session(&ctx, &goal, &plan);
        let mut state = State::default();
        let mut screen = pad.read(&ctx).await;
        for value in [ACCEPTED, REJECTED] {
            let request = decision(Action::Keys, 1, value);
            session
                .execute(&screen, &request, &mut state)
                .await
                .unwrap();
            pad.0.lock().unwrap().time += 2_000_000_000;
            screen = pad.read(&ctx).await;
            let hint = state.hint(&ctx, &screen);
            assert_eq!(hint.is_empty(), value == ACCEPTED);
        }
        assert!(state.previous.is_some());
        let clear = decision(Action::Click, BACK, "");
        session.execute(&screen, &clear, &mut state).await.unwrap();
        assert_eq!(session.actions, 11);
        let fresh = pad.read(&ctx).await;
        assert_eq!(glyphs(&fresh.snap), format!("{ORIGINAL}{ACCEPTED}"));
        let replay = decision(Action::Keys, 1, "33c");
        assert_eq!(
            session.execute(&fresh, &replay, &mut state).await.unwrap(),
            NO_REPEAT
        );
        assert_eq!(
            session.execute(&fresh, &clear, &mut state).await.unwrap(),
            NO_EDIT
        );
        assert_eq!(
            pad.0.lock().unwrap().clicks,
            [
                "A",
                "2",
                "B",
                "Enter",
                "3",
                "3",
                "C",
                "Enter",
                "Backspace",
                "Backspace",
                "Backspace"
            ]
        );
    }

    // Feed the same per-character receipts as Session::keys, skipping only
    // its preview delays. The last submit has yet to be assessed.
    async fn pending(ctx: &AgentCtx, pad: &Pad) -> (State, Screen) {
        let mut state = State::default();
        let mut screen = pad.read(ctx).await;
        for value in [ACCEPTED, REJECTED] {
            let mut entry = Entry::new(ctx, &screen, &decision(Action::Keys, 1, value));
            let mut receipt = screen.snap.clone();
            for ch in value.chars() {
                pad.0.lock().unwrap().text.push(ch);
                receipt = pad.sample();
                entry.received(ctx, &receipt);
            }
            entry.before_submit(ctx, &receipt).await;
            if value == ACCEPTED {
                pad.0.lock().unwrap().marked += 1;
            }
            state.submitted(ctx, &mut entry, Some(&pad.sample()));
            pad.0.lock().unwrap().time += 2_000_000_000;
            screen = pad.read(ctx).await;
            if value == ACCEPTED {
                assert!(state.hint(ctx, &screen).is_empty());
                assert!(state.previous.is_some());
            }
        }
        assert!(state.pending.is_some());
        (state, screen)
    }

    #[tokio::test]
    async fn settling_requires_the_whole_new_row_and_does_not_consume_correction() {
        let (ctx, pad, _, _) = fixture();
        let (mut state, mut screen) = pending(&ctx, &pad).await;
        let unpainted = screen.results.clone();
        assert!(state.painted(&ctx, &screen).is_none());
        for partial in ["black#101010", ""] {
            screen.results = unpainted.replacen("white#ffffff", partial, 1);
            assert!(state.painted(&ctx, &screen).is_none());
        }
        screen.results = unpainted.replace("white#ffffff", "black#101010");
        assert!(state.painted(&ctx, &screen).is_some());
        let time = screen.snap.t_ns;
        screen.snap.t_ns = state.pending.as_ref().unwrap().time + 999_999_999;
        assert!(state.painted(&ctx, &screen).is_none());
        screen.snap.t_ns = time;
        screen.results = unpainted;
        assert!(!state.hint(&ctx, &screen).is_empty());
        assert!(pad.0.lock().unwrap().clicks.is_empty());
    }

    #[tokio::test]
    async fn every_unverified_backspace_ends_the_batch_without_a_retry() {
        for fault in [
            Fault::NoEffect,
            Fault::WrongCell,
            Fault::LostReceipt,
            Fault::Repaint,
            Fault::Cover,
        ] {
            let (ctx, pad, goal, plan) = fixture();
            let (mut state, screen) = pending(&ctx, &pad).await;
            assert!(!state.hint(&ctx, &screen).is_empty());
            let mut session = session(&ctx, &goal, &plan);
            session.taken = true;
            pad.0.lock().unwrap().fault = fault;
            let clear = decision(Action::Click, BACK, "");
            assert!(session.execute(&screen, &clear, &mut state).await.is_err());
            assert_eq!(
                session.execute(&screen, &clear, &mut state).await.unwrap(),
                NO_EDIT
            );
            let panel = pad.0.lock().unwrap();
            assert_eq!(
                panel.clicks.len(),
                usize::from(!matches!(fault, Fault::Cover))
            );
        }
    }

    #[tokio::test]
    async fn even_a_brief_takeover_during_the_final_preview_invalidates_the_click() {
        for case in 0..3 {
            let (ctx, pad, goal, plan) = fixture();
            let (mut state, screen) = pending(&ctx, &pad).await;
            assert!(!state.hint(&ctx, &screen).is_empty());
            let mut session = session(&ctx, &goal, &plan);
            session.taken = true;
            let leases = ctx.leases.clone();
            let gate = ctx.gate.clone();
            // Recheck the paint, draw a preview, then interrupt the final
            // AX read. The returned document and token still look valid.
            let at = pad.0.lock().unwrap().time + 3;
            *pad.1.lock().unwrap() = Some((
                at,
                Box::new(move || match case {
                    0 => {
                        gate.pause();
                        gate.resume();
                    }
                    1 => leases.lock().unwrap().scrolled(WIN),
                    _ => {
                        let mut table = leases.lock().unwrap();
                        table.release("A", WIN);
                        table.acquire("A", WIN).unwrap();
                    }
                }),
            ));
            let clear = decision(Action::Click, BACK, "");
            assert!(session.execute(&screen, &clear, &mut state).await.is_err());
            assert!(pad.1.lock().unwrap().is_none());
            assert!(pad.0.lock().unwrap().clicks.is_empty());
        }
    }

    #[tokio::test]
    async fn the_offer_requires_complete_stable_local_feedback_and_a_prior_example() {
        for case in 0..11 {
            let (ctx, pad, _, _) = fixture();
            let (mut state, mut screen) = pending(&ctx, &pad).await;
            match case {
                0 => state.previous = None,
                1 => screen.snap.t_ns -= 1_500_000_000,
                2 => screen.controls = screen.controls.replacen("#ffffff", "#307001", 1),
                3 => screen.results = screen.results.replacen("#ffffff", "#307001", 1),
                4 => screen.results = screen.results.replace("#606060", "#307001"),
                5 => screen.results = screen.results.replace("white#ffffff", ""),
                6 => screen.controls = screen.controls.replace("Backspace", "hidden"),
                7 => screen.page.url.push_str("/other"),
                8 => {
                    screen.close = Some(Box::new(dismiss::Target::new(
                        page(),
                        &screen.snap,
                        screen.snap.info.frame,
                    )))
                }
                9 => screen.results = screen.results.replace("2:3", "1:3"),
                _ => screen.results = screen.results.replace("#ffffff", "#fefefe"),
            }
            assert!(state.hint(&ctx, &screen).is_empty(), "case {case}");
            assert!(state.offered.is_none());
            if case == 10 {
                assert_eq!(state.previous.as_ref().unwrap().entry.value, ACCEPTED);
            }
            assert!(pad.0.lock().unwrap().clicks.is_empty());
        }
    }

    #[tokio::test]
    async fn authority_and_evidence_must_still_hold_after_the_planner_returns() {
        for case in 0..12 {
            let (ctx, pad, goal, mut plan) = fixture();
            let (mut state, mut screen) = pending(&ctx, &pad).await;
            assert!(!state.hint(&ctx, &screen).is_empty());
            let mut clear = decision(Action::Click, BACK, "");
            match case {
                0 => ctx.cancel.cancel(),
                1 => {
                    ctx.gate.pause();
                    ctx.gate.resume();
                }
                2 => ctx.leases.lock().unwrap().scrolled(WIN),
                3 => {
                    let mut table = ctx.leases.lock().unwrap();
                    table.release(&ctx.name, WIN);
                    table.acquire(&ctx.name, WIN).unwrap();
                }
                4 => ctx.typed_secret("sensitive"),
                5 => plan.intent = destination::Intent::Read,
                6 => clear = decision(Action::Keys, BACK, "A1"),
                7 => clear.value = "more".into(),
                8 => screen.snap.t_ns += 1,
                9 => screen.snap.info.win.window_id += 1,
                10 => screen.snap.elements[0].value = Some("https://example.org/new".into()),
                _ => screen.snap.elements.last_mut().unwrap().label = "B".into(),
            }
            let mut session = session(&ctx, &goal, &plan);
            session.taken = true;
            assert_eq!(
                session.execute(&screen, &clear, &mut state).await.unwrap(),
                NO_EDIT,
                "case {case}"
            );
            assert!(pad.0.lock().unwrap().clicks.is_empty());
        }
    }

    #[tokio::test]
    async fn decline_in_place_edits_preexisting_partial_input_and_ambiguous_receipts() {
        let (ctx, pad, goal, plan) = fixture();
        let mut session = session(&ctx, &goal, &plan);
        session.taken = true;
        let mut state = State::default();
        let clear = decision(Action::Click, BACK, "");
        let screen = pad.read(&ctx).await;
        assert_eq!(
            session.execute(&screen, &clear, &mut state).await.unwrap(),
            NO_EDIT
        );
        for (before, after) in [
            ("1", "1A"),
            ("1BA", "1BA"),
            ("1BA", "1BAA2"),
            ("1BA", "1CAA"),
            ("1BA", "1BAC"),
        ] {
            pad.0.lock().unwrap().text = before.into();
            let original = pad.read(&ctx).await;
            let mut entry = Entry::new(&ctx, &original, &decision(Action::Keys, 1, ACCEPTED));
            assert!(entry.0.is_some());
            entry.received(&ctx, &snapshot(after, original.snap.t_ns + 1));
            assert!(entry.0.is_none());
        }
        let mut entry = Entry::new(&ctx, &screen, &decision(Action::Keys, 1, ACCEPTED));
        state.submitted(&ctx, &mut entry, None);
        assert!(state.hint(&ctx, &screen).is_empty());
        assert!(state.duplicate(&screen, ACCEPTED));
        assert!(pad.0.lock().unwrap().clicks.is_empty());
    }

    #[tokio::test]
    async fn ambiguous_edit_labels_never_fall_through_to_an_ordinary_click() {
        let (ctx, pad, goal, plan) = fixture();
        let mut session = session(&ctx, &goal, &plan);
        let mut state = State::default();
        let mut screen = pad.read(&ctx).await;
        for label in ["Back space", "BACK-SPACE", "Backspace all", "⌫ all", "⌦"] {
            screen.snap.elements[BACK + 1].label = label.into();
            assert!(keypad(&screen.snap).is_none());
            for request in [
                decision(Action::Click, BACK, ""),
                decision(Action::Keys, BACK, "AB"),
            ] {
                assert_eq!(
                    session
                        .execute(&screen, &request, &mut state)
                        .await
                        .unwrap(),
                    NO_EDIT
                );
            }
        }
        assert!(pad.0.lock().unwrap().clicks.is_empty());
    }

    #[tokio::test]
    async fn reserve_the_entire_batch_and_prevent_resubmission_or_appending() {
        let (ctx, pad, goal, plan) = fixture();
        let (mut state, screen) = pending(&ctx, &pad).await;
        assert!(!state.hint(&ctx, &screen).is_empty());
        let mut session = session(&ctx, &goal, &plan);
        session.taken = true;
        session.actions = ctx.cfg.drive.max_actions - 2;
        for d in [
            decision(Action::Keys, 1, "1C3"),
            decision(Action::Click, 1, ""),
            decision(Action::Click, 2, ""),
        ] {
            let buttons = controls(&screen.snap, &[]);
            assert!(state.would_repeat(&screen, &d, buttons.get(d.target - 1).copied()));
            assert_eq!(
                session.execute(&screen, &d, &mut state).await.unwrap(),
                NO_REPEAT
            );
        }
        assert!(
            matches!(session.execute(&screen,&decision(Action::Click,BACK,""),&mut state).await,
            Err(StepOutcome::Failed(why)) if why==copy::DRIVE_BUDGET)
        );
        assert!(pad.0.lock().unwrap().clicks.is_empty());
    }

    #[test]
    fn preview_rejects_overlays_ambiguous_controls_and_changed_or_clipped_content() {
        let original = snapshot(ORIGINAL, 1);
        let back = BACK + 1;
        assert_eq!(keypad(&original), Some((BACK, 1)));
        let aim = target(&original, &page(), &original.elements[back]);
        assert!(aim.target(&snapshot(ORIGINAL, 2), &original.info).is_some());
        for case in 0..18 {
            let mut s = snapshot(ORIGINAL, 2);
            match case {
                0 => overlay(&mut s),
                1 => s.elements[back].role = "AXLink".into(),
                2 => s.elements[back].label = "Backspace all".into(),
                3 => s.elements[back].enabled = false,
                4 => s.elements[back].value = Some("selected".into()),
                5 => s.elements[back].frame.x = 300.,
                6 => s.elements[back].token = s.elements[3].token.clone(),
                7 => s.elements[back].path = "AXWindow/AXWebArea/AXLink/AXButton".into(),
                8 => s.elements[3].path = "AXWindow/AXWebArea/AXDialog/AXButton".into(),
                9 => s.elements[3].role = "AXSecureTextField".into(),
                10 => s.elements[1].focused = true,
                11 => s.elements.push(s.elements[back].clone()),
                12 => s.elements[3].role = "AXTextField".into(),
                13 => s.elements[back].frame.y = 145.,
                14 => {
                    // Two independent groups, each with one adjacent special key.
                    s.info.frame.w += 200.;
                    s.elements[0].frame.w += 200.;
                    for key in &mut s.elements[6..=back] {
                        key.frame.x += 200.;
                    }
                }
                15 => {
                    let mut image = s.elements[back].clone();
                    image.idx = 90;
                    image.token = "badge".into();
                    image.role = "AXImage".into();
                    image.path = "AXWindow/AXWebArea/AXImage".into();
                    image.label = "Information".into();
                    image.frame.x += 34.;
                    s.elements.push(image);
                }
                16 => s.elements.last_mut().unwrap().frame.y += 3.,
                _ => s.info.title = "Another exercise".into(),
            }
            if case < 16 {
                assert!(keypad(&s).is_none(), "case {case}");
            }
            assert!(aim.target(&s, &original.info).is_none(), "case {case}");
        }
    }
}
