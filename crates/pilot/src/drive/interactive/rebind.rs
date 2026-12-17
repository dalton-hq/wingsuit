//! Revalidate a rejected keypad preview after a layout or viewport change.
use super::*;

/// Only step::drive_action can attest that dispatch never started. A
/// similarly worded error returned by the driver is not that attestation.
pub(super) enum Refusal {
    BeforeInput,
    Other(StepOutcome),
}

impl From<Refusal> for StepOutcome {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::BeforeInput => failed(CHANGED),
            Refusal::Other(out) => out,
        }
    }
}

pub(super) fn revision(ctx: &AgentCtx, win: &WindowInfo) -> u64 {
    ctx.leases
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .viewport(win.win)
}

/// An isolated wheel event costs only one read. If momentum invalidates
/// that read, wait for one quiet sampling interval before the final check.
/// No input is sent during this wait, and a busy viewport has a bound.
pub(super) async fn moved(
    ctx: &AgentCtx,
    original: &Screen,
    received: &WindowSnapshot,
    decision: &Decision,
    prefix: &str,
    secrets: &[String],
) -> Result<(u64, WindowSnapshot), StepOutcome> {
    let mut win = received.info.clone();
    let mut current = revision(ctx, &win);
    for attempt in 0..2 {
        if attempt > 0 {
            for _ in 0..8 {
                tokio::select! {
                    biased;
                    () = ctx.cancel.cancelled() => return Err(StepOutcome::Cancelled),
                    () = sleep(Duration::from_millis(120)) => (),
                }
                let latest = revision(ctx, &win);
                if current == latest {
                    break;
                }
                current = latest;
            }
        }
        // A manual pause is user-controlled. Time only the corrective
        // read, so a stalled snapshot cannot occupy the agent indefinitely.
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return Err(StepOutcome::Cancelled),
            () = ctx.gate.wait() => (),
        }
        let next = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return Err(StepOutcome::Cancelled),
            () = sleep(Duration::from_millis(2100)) => return Err(failed(CHANGED)),
            observed = Screen::read(ctx, &mut win, &original.page) => observed?,
        };
        if ctx.cancel.is_cancelled() {
            return Err(StepOutcome::Cancelled);
        }
        if ctx.gate.is_paused()
            || ctx.typed_secrets() != secrets
            || !continuation(original, received, &next, decision, prefix, secrets)
        {
            return Err(failed(CHANGED));
        }
        let latest = revision(ctx, &win);
        if current == latest {
            return Ok((current, next.snap));
        }
        current = latest;
    }
    Err(failed(CHANGED))
}

/// A same-document layer can arrive between two otherwise confirmed
/// inputs without a wheel event. Re-read once, then offer at most one
/// independently bound collapse. A stopped preview is never a receipt.
pub(super) async fn uncover(
    session: &mut Session<'_>,
    original: &Screen,
    received: &WindowSnapshot,
    decision: &Decision,
    prefix: &str,
    secrets: &[String],
) -> Result<WindowSnapshot, StepOutcome> {
    let ctx = session.ctx;
    let observation = observation::Observation::new(ctx, session.win.win)?;
    let mut win = received.info.clone();
    let blocked = || {
        failed(
            "I kept the text I entered. The next control is covered or changed, so I didn't press it.",
        )
    };
    let mut collapsed = false;
    session.note("Rechecking the next button…");
    for delay in [0, 240, 520] {
        let Some(next) = observation
            .read_only(async {
                if delay > 0 {
                    sleep(Duration::from_millis(delay)).await;
                }
                Screen::read(ctx, &mut win, &original.page).await
            })
            .await?
        else {
            return Err(blocked());
        };
        let next = next?;
        if ctx.typed_secrets() != secrets || !observation.current()? {
            return Err(blocked());
        }
        if continuation(original, received, &next, decision, prefix, secrets) {
            // Revalidation of the remainder is still mandatory. A visible
            // AX button underneath a newly painted frame is insufficient.
            let input = keypad_input(original, decision, secrets).map_err(|_| blocked())?;
            let key = input.keys.get(prefix.len()).copied().or(input.finish);
            if let Some(button) = key.and_then(|k| next_button(&next.snap, k, secrets))
                && exposed(&next.snap, button)
                && (prefix.len() < decision.value.len() || local_commit(&next.snap, button))
            {
                return Ok(next.snap);
            }
        }
        let Some(cover) = next.close.as_ref().filter(|target| target.collapse()) else {
            continue;
        };
        if collapsed {
            continue;
        }
        let prior = before_prefix(original, &next, prefix).ok_or_else(blocked)?;
        if !secrets.is_empty()
            || session.plan.intent != destination::Intent::Act
            || original.close.is_some()
            || original.page != next.page
            || !same_document(received, &original.snap.info, &original.page)
            || received.info.title != next.snap.info.title
            || received.info.focused != next.snap.info.focused
            || control_state(received) != control_state(&next.snap)
            || control_state(&prior) != control_state(&original.snap)
            || proof::results(&prior, &next.layout, secrets) != original.results
            || !observation.current()?
        {
            return Err(blocked());
        }
        session.note("Moving the panel out of the way…");
        session
            .press(
                Aim::Dismiss(cover.clone()),
                ActionKind::Click,
                cover.label(),
                None,
                None,
            )
            .await?;
        collapsed = true;
    }
    Err(blocked())
}

/// Identify exactly one contiguous insertion. A replacement, two disjoint
/// insertions, or an ambiguous overlap with an existing run is not a prefix.
fn insertion(before: &str, after: &str, prefix: &str) -> Option<std::ops::Range<usize>> {
    if prefix.is_empty() || !prefix.is_ascii() || after.len() != before.len() + prefix.len() {
        return None;
    }
    // Bound possible insertion points in two linear passes, even in a long
    // editor value. Only the proposed short sequence is compared per point.
    let latest = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let earliest = before.len()
        - before
            .bytes()
            .rev()
            .zip(after.bytes().rev())
            .take_while(|(a, b)| a == b)
            .count();
    let mut found = (earliest..=latest)
        .filter(|&i| after.as_bytes()[i..i + prefix.len()].eq_ignore_ascii_case(prefix.as_bytes()));
    let i = found.next()?;
    found.next().is_none().then_some(i..i + prefix.len())
}

/// Remove only the exact receipt from a comparison copy, never the page.
/// This lets us check the original decision's scope, painted controls and
/// results without mistaking the verified prefix for a new result.
fn before_prefix(old: &Screen, fresh: &Screen, prefix: &str) -> Option<WindowSnapshot> {
    let mut projected = fresh.snap.clone();
    let original = glyphs(&old.snap);
    let current = glyphs(&fresh.snap);
    if current != original {
        let range = insertion(&original, &current, prefix)?;
        let positions = visible(&fresh.snap)
            .filter(|el| glyph(el).is_some())
            .map(|el| fresh.snap.elements.iter().position(|e| std::ptr::eq(e, el)))
            .skip(range.start)
            .take(range.len())
            .collect::<Option<Vec<_>>>()?;
        if positions.len() != range.len()
            || !proof::runs(&fresh.results)
                .iter()
                .any(|run| run.eq_ignore_ascii_case(prefix))
        {
            return None;
        }
        for index in positions.into_iter().rev() {
            projected.elements.remove(index);
        }
    } else {
        let mut fields = visible(&old.snap).filter(|e| e.focused && commit::is_text_role(&e.role));
        let old_field = fields.next()?;
        if fields.next().is_some() || verify::is_secure(old_field) {
            return None;
        }
        let selector = Selector::of(old_field);
        let field = selector.find_unique(&fresh.snap)?;
        if !field.focused || verify::is_secure(field) {
            return None;
        }
        insertion(
            old_field.value.as_deref().unwrap_or_default(),
            field.value.as_deref()?,
            prefix,
        )?;
        projected
            .elements
            .iter_mut()
            .find(|e| selector.matches(e))?
            .value = old_field.value.clone();
    }
    Some(projected)
}

/// The last verified receipt and the new document must differ in geometry
/// only. The original scope must also still hold, apart from that prefix.
fn continuation(
    old: &Screen,
    received: &WindowSnapshot,
    fresh: &Screen,
    decision: &Decision,
    prefix: &str,
    secrets: &[String],
) -> bool {
    if !decision.value.starts_with(prefix)
        || !same_document(received, &old.snap.info, &old.page)
        || received.info.title != fresh.snap.info.title
        || received.info.focused != fresh.snap.info.focused
        || facts(received) != facts(&fresh.snap)
        || control_state(received) != control_state(&fresh.snap)
        || !unobstructed(fresh)
    {
        return false;
    }
    let Some(snap) = before_prefix(old, fresh, prefix) else {
        return false;
    };
    let comparison = Screen {
        results: proof::results(&snap, &fresh.layout, secrets),
        controls: fresh.controls.clone(),
        layout: String::new(),
        picture: None,
        close: fresh.close.clone(),
        page: fresh.page.clone(),
        snap,
    };
    retry(old, &comparison, decision, secrets).is_some()
}

/// Keep every visible fact, including status and input, but allow positions,
/// AX tokens and the order in which the buttons were enumerated to change.
fn facts(snap: &WindowSnapshot) -> Vec<impl Ord + '_> {
    let mut rows = visible(snap)
        .map(|e| (&e.path, &e.role, &e.label, &e.value, e.enabled, e.focused))
        .collect::<Vec<_>>();
    rows.sort_unstable();
    rows
}

/// Include control feedback that AX may not expose (for instance, a
/// highlighted mode). Identifiers and coordinates may change on a scroll.
/// Field values are matched separately against the exact insertion.
fn appearance(screen: &Screen) -> Vec<&str> {
    let mut descriptors = screen
        .controls
        .lines()
        .filter_map(|line| {
            if line.starts_with("Local visual observation:") {
                // A verified entry can consume an empty row, but the width of
                // the input area cannot change during the same sequence.
                return Some(
                    line.split_once(" and at least ")
                        .map_or(line, |(width, _)| width),
                );
            }
            let (id, text) = line.split_once(' ')?;
            id.parse::<usize>().ok()?;
            let label = text.rsplit_once(" at x=").map_or(text, |(body, _)| body);
            Some(
                label
                    .strip_suffix(" occupied")
                    .or_else(|| label.strip_suffix(" empty"))
                    .unwrap_or(label),
            )
        })
        .collect::<Vec<_>>();
    descriptors.sort_unstable();
    descriptors
}

fn unobstructed(screen: &Screen) -> bool {
    screen.close.is_none()
        && !crate::web::private_window(&screen.snap.info.title)
        && !screen.snap.elements.iter().any(|e| {
            Pressed::dialog(e)
                || e.secure && link::in_document(e)
                || e.focused && !link::in_document(e) && commit::is_text_role(&e.role)
        })
}

/// Match only controls that were offered, including their painted feedback.
/// The planner may have had a previously pressed button explicitly withheld.
pub(super) fn offered<'a>(
    screen: &'a Screen,
    items: &[&Element],
    button: &Element,
) -> Option<(usize, &'a str)> {
    let id = items.iter().position(|e| std::ptr::eq(*e, button))? + 1;
    if button.role != "AXButton"
        || screen.snap.elements.iter().any(|e| {
            !std::ptr::eq(e, button)
                && ((e.role == "AXButton"
                    && e.label.trim().eq_ignore_ascii_case(button.label.trim())
                    && link::in_document(e))
                    || (e.frame.intersects(&button.frame)
                        && (matches!(e.role.as_str(), "AXButton" | "AXLink")
                            || commit::is_text_role(&e.role)
                            || e.role == "AXWebArea" && !link::in_document(e))))
        })
    {
        return None;
    }
    let prefix = format!("{id} ");
    let text = screen
        .controls
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))?;
    if !text.starts_with(&format!("Button {:?}", clip(&button.label, 64))) {
        return None;
    }
    Some((
        id,
        text.rsplit_once(" at x=").map_or(text, |(body, _)| body),
    ))
}

/// The caller must have confirmed zero delivered actions and must recheck
/// scope and validate each fresh target through the normal commit path.
pub(super) fn retry(
    old: &Screen,
    fresh: &Screen,
    decision: &Decision,
    secrets: &[String],
) -> Option<Decision> {
    let a = &old.snap;
    let b = &fresh.snap;
    if decision.action != Action::Keys
        || old.page != fresh.page
        || !same_document(a, &a.info, &old.page)
        || !same_document(b, &a.info, &old.page)
        || a.info.title != b.info.title
        || a.info.app_name != b.info.app_name
        || a.info.focused != b.info.focused
        || !unobstructed(old)
        || !unobstructed(fresh)
        || old.results != fresh.results
        || appearance(old) != appearance(fresh)
        || control_state(a) != control_state(b)
        || facts(a) != facts(b)
        || secrets
            .iter()
            .any(|s| !s.is_empty() && decision.value.contains(s))
    {
        return None;
    }
    let before = controls(a, secrets);
    let after = controls(b, secrets);
    let remap = |key: &Element| {
        let next = Selector::of(key).find_unique(b)?;
        let (_, previous) = offered(old, &before, key)?;
        let (id, current) = offered(fresh, &after, next)?;
        (previous == current).then_some(id)
    };
    sequence(a, &decision.value, secrets)?;
    // Feedback can change the meaning of the next move even when it is
    // painted on a key outside the proposed sequence.
    let mut count = 0;
    for key in before.iter().filter(|e| {
        let label = e.label.trim();
        e.role == "AXButton" && label.len() == 1 && label.as_bytes()[0].is_ascii_alphanumeric()
    }) {
        remap(key)?;
        count += 1;
    }
    if count < 2 {
        return None;
    }
    let target = if decision.target == 0 {
        0
    } else {
        let finish = before.get(decision.target - 1)?;
        if !commit_key(finish) || duplicate(&proof::runs(&old.results), &decision.value) {
            return None;
        }
        remap(finish)?
    };
    Some(Decision {
        action: Action::Keys,
        target,
        note: decision.note.clone(),
        value: decision.value.clone(),
        proof: decision.proof.clone(),
        support: decision.support.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_proto::screen::WindowRef;

    fn page() -> Screen {
        let frame = Rect {
            x: 0.,
            y: 0.,
            w: 600.,
            h: 480.,
        };
        let address = "https://example.org/practice";
        let mut snap = WindowSnapshot {
            info: WindowInfo {
                win: WindowRef {
                    pid: 30,
                    window_id: 15,
                },
                app_name: "Safari".into(),
                bundle_id: "com.apple.Safari".into(),
                title: "Practice".into(),
                focused: true,
                on_screen: true,
                frame,
            },
            elements: vec![],
            t_ns: 0,
        };
        for (i, (role, label)) in [
            ("AXWebArea", "Practice"),
            ("AXTextField", "smart search field"),
            ("AXStaticText", "Ready"),
            ("AXButton", "A"),
            ("AXButton", "B"),
            ("AXButton", "Check"),
        ]
        .into_iter()
        .enumerate()
        {
            snap.elements.push(Element {
                idx: i as u32,
                token: format!("old{i}"),
                role: role.into(),
                label: label.into(),
                value: (i < 2).then(|| address.into()),
                enabled: true,
                focused: false,
                secure: false,
                frame: if i == 0 {
                    frame
                } else {
                    Rect {
                        x: i as f64 * 70.,
                        y: 100.,
                        w: 50.,
                        h: 32.,
                    }
                },
                path: match i {
                    0 => "AXWindow/AXWebArea".into(),
                    1 => "AXWindow/AXToolbar/AXTextField".into(),
                    _ => format!("AXWindow/AXWebArea/AXGroup/{role}"),
                },
            });
        }
        let mut page = Screen {
            snap,
            page: WebRequest {
                url: address.into(),
                browser: None,
            },
            layout: String::new(),
            results: String::new(),
            controls: String::new(),
            picture: None,
            close: None,
        };
        refresh(&mut page);
        page
    }

    fn refresh(s: &mut Screen) {
        s.layout = layout::summary(&s.snap, None, &[]);
        s.results = proof::results(&s.snap, &s.layout, &[]);
        s.controls = describe_controls(&s.snap, &[], &Default::default());
    }

    fn action() -> Decision {
        Decision {
            action: Action::Keys,
            target: 3,
            value: "ABA".into(),
            note: "Enter the sequence".into(),
            proof: String::new(),
            support: vec![],
        }
    }

    fn reflowed() -> Screen {
        let mut s = page();
        for (i, e) in s.snap.elements.iter_mut().enumerate().skip(3) {
            e.idx += 20;
            e.token = format!("new{i}");
            e.frame.y += 60.;
        }
        s.snap.elements.swap(3, 5);
        refresh(&mut s);
        s
    }

    #[test]
    fn a_receipt_requires_a_unique_contiguous_insertion() {
        assert_eq!(insertion("XC", "XaBC", "AB"), Some(1..3));
        for (before, after, prefix) in [
            ("X", "AXB", "AB"),
            ("A", "AA", "A"),
            ("AB", "ABAB", "AB"),
            ("X", "BZ", "B"),
            ("", "B", "A"),
            ("", "", ""),
        ] {
            assert!(insertion(before, after, prefix).is_none());
        }
    }

    #[test]
    fn focused_field_receipt_preserves_every_other_visible_control() {
        let mut old = page();
        let mut fresh = reflowed();
        for screen in [&mut old, &mut fresh] {
            let mut mode = screen.snap.elements[4].clone();
            mode.idx = 38;
            mode.label = "Mode".into();
            mode.token = "mode".into();
            mode.frame.y += 100.;
            screen.snap.elements.push(mode);
            let mut field = screen.snap.elements[1].clone();
            field.idx = 44;
            field.path = "AXWindow/AXWebArea/AXTextField".into();
            field.token = "entry".into();
            field.label = "Entry".into();
            field.value = None;
            field.frame.y += 200.;
            field.focused = true;
            screen.snap.elements.push(field);
            refresh(screen);
        }
        fresh.snap.elements.last_mut().unwrap().value = Some("A".into());
        refresh(&mut fresh);
        let received = fresh.snap.clone();
        assert!(continuation(&old, &received, &fresh, &action(), "A", &[]));
        assert!(!continuation(&old, &received, &fresh, &action(), "AB", &[]));
        fresh.controls = fresh.controls.replace("\"Mode\"", "\"Mode\" red#ff0000");
        assert!(!continuation(&old, &received, &fresh, &action(), "A", &[]));
    }

    #[test]
    fn reflow_finds_the_original_keys_and_rebinds_only_the_final_id() {
        let old = page();
        let fresh = reflowed();
        let d = retry(&old, &fresh, &action(), &[]).expect("unchanged content in a new layout");
        assert_eq!(d.target, 1);
        assert_eq!(d.action, Action::Keys);
        assert_eq!(d.value, "ABA");
        assert_eq!(d.note, action().note);
        let mut plain = action();
        plain.target = 0;
        assert_eq!(retry(&old, &fresh, &plain, &[]).unwrap().target, 0);
    }

    #[test]
    fn status_input_mode_dialog_and_origin_changes_always_cancel_the_retry() {
        for change in [
            "status",
            "results",
            "glyph",
            "field",
            "focus",
            "mode",
            "hidden",
            "new dialog",
            "close",
            "private",
            "origin",
            "path",
            "draft",
            "window",
            "title",
            "new button",
            "ad over keys",
            "secure",
            "paint",
            "masked",
            "key path",
            "key disabled",
            "key overlap",
            "final removed",
        ] {
            let old = page();
            let mut fresh = reflowed();
            let mut extra = fresh.snap.elements[2].clone();
            extra.token = "extra".into();
            extra.idx = 77;
            match change {
                "status" => fresh.snap.elements[2].label = "Complete".into(),
                "glyph" => fresh.snap.elements[2].label = "A".into(),
                "field" | "secure" | "new dialog" | "new button" | "ad over keys" => {
                    let role = match change {
                        "new dialog" => "AXDialog",
                        "new button" => "AXButton",
                        "ad over keys" => "AXWebArea",
                        _ => "AXTextField",
                    };
                    extra.path = format!("AXWindow/AXWebArea/{role}");
                    extra.role = role.into();
                    extra.secure = change == "secure";
                    extra.value = Some("A".into());
                    extra.frame = fresh.snap.elements[5].frame;
                    fresh.snap.elements.push(extra);
                }
                "focus" => fresh.snap.info.focused = false,
                "mode" => fresh.snap.elements[3].value = Some("selected".into()),
                "hidden" => fresh.snap.elements[3].frame.x = 1800.,
                "close" => {
                    fresh.close = Some(Box::new(dismiss::Target::new(
                        fresh.page.clone(),
                        &fresh.snap,
                        extra.frame,
                    )))
                }
                "private" => fresh.snap.info.title.push_str(" — Private Browsing"),
                "origin" => fresh.snap.elements[0].value = Some("https://example.net/".into()),
                "path" => fresh.page.url.push_str("/other"),
                "draft" => fresh.snap.elements[1].focused = true,
                "window" => fresh.snap.info.win.window_id += 1,
                "title" => fresh.snap.info.title = "Another session".into(),
                "key path" => fresh.snap.elements[5].path = "AXWindow/AXWebArea/AXButton".into(),
                "key disabled" => fresh.snap.elements[5].enabled = false,
                "key overlap" => fresh.snap.elements[5].frame = fresh.snap.elements[4].frame,
                "final removed" => {
                    fresh.snap.elements.remove(3);
                }
                "results" | "paint" | "masked" => (),
                _ => unreachable!(),
            }
            refresh(&mut fresh);
            match change {
                "results" => fresh.results.push_str("\nR2 \"New round\""),
                "paint" => fresh.controls = fresh.controls.replace("\"A\"", "\"A\" red#ff0000"),
                "masked" => {
                    fresh.controls = fresh
                        .controls
                        .lines()
                        .skip(1)
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                _ => (),
            }
            assert!(retry(&old, &fresh, &action(), &[]).is_none(), "{change}");
        }
    }

    #[test]
    fn a_single_requested_character_still_requires_an_unchanged_distinct_pad() {
        let one = Decision {
            value: "A".into(),
            target: 0,
            ..action()
        };
        let mut old = page();
        let mut fresh = reflowed();
        assert!(retry(&old, &fresh, &one, &[]).is_some());
        fresh.controls = fresh.controls.replace("\"B\"", "\"B\" red#ff0000");
        assert!(retry(&old, &fresh, &one, &[]).is_none());
        for page in [&mut old, &mut fresh] {
            page.snap.elements.retain(|e| e.label != "B");
            refresh(page);
        }
        assert!(retry(&old, &fresh, &one, &[]).is_none());
    }

    #[test]
    fn unchanged_controls_cannot_authorize_a_changed_input() {
        let mut old = page();
        let mut fresh = reflowed();
        for page in [&mut old, &mut fresh] {
            let mut field = page.snap.elements[1].clone();
            field.idx = 41;
            field.path = "AXWindow/AXWebArea/AXTextField".into();
            field.token = "text".into();
            field.label = "Current reply".into();
            field.value = Some("A".into());
            field.frame.y += 160.;
            field.focused = true;
            page.snap.elements.push(field);
            refresh(page);
        }
        assert!(retry(&old, &fresh, &action(), &[]).is_some());
        fresh.snap.elements.last_mut().unwrap().value = Some("B".into());
        refresh(&mut fresh);
        assert!(retry(&old, &fresh, &action(), &[]).is_none());
    }

    #[test]
    fn ambiguous_or_ineligible_sequences_are_never_reissued() {
        for label in ["A", "a", "Check", "check"] {
            let mut old = page();
            let mut fresh = reflowed();
            for screen in [&mut old, &mut fresh] {
                let mut extra = screen.snap.elements[3].clone();
                extra.label = label.into();
                extra.path = "AXWindow/AXWebArea/AXButton".into();
                extra.frame.y += 110.;
                extra.idx = 70;
                extra.token = "extra".into();
                screen.snap.elements.push(extra);
                refresh(screen);
            }
            assert!(retry(&old, &fresh, &action(), &[]).is_none(), "{label}");
        }
        let old = page();
        let fresh = reflowed();
        for d in [
            Decision {
                action: Action::Click,
                ..action()
            },
            Decision {
                action: Action::Type,
                ..action()
            },
            Decision {
                target: 1,
                ..action()
            },
            Decision {
                target: usize::MAX,
                ..action()
            },
            Decision {
                value: "CC".into(),
                ..action()
            },
            Decision {
                value: "A!".into(),
                ..action()
            },
            Decision {
                value: String::new(),
                ..action()
            },
        ] {
            assert!(retry(&old, &fresh, &d, &[]).is_none());
        }
        for secret in ["ABA", "B", "Check"] {
            assert!(retry(&old, &fresh, &action(), &[secret.into()]).is_none());
        }
    }
}
