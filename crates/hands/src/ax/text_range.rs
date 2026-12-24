//! Selects a run of text inside a text field or text area through Accessibility: the app is
//! never activated, and neither the keyboard focus nor the pointer moves. A menu command or a
//! key then acts on that run alone ("make the title bold").

use std::collections::VecDeque;

use super::viewport::Read;
use super::*;
use crate::driver::StyledRun;

/// An unresponsive app must not hold the step or the AX worker long.
const BUDGET: Duration = Duration::from_millis(1500);
/// One AX message.
const MESSAGE: Duration = Duration::from_millis(80);
/// The write that sets the selection, and the check before it: an app can answer its first
/// write from a fresh process slowly (live, TextEdit's took longer than a read's 40 ms).
const WRITE: Duration = Duration::from_millis(600);
/// Elements read while looking for the field, so a large page cannot hold the worker.
const MAX_NODES: usize = 3000;
/// How deep under its window the field may sit.
const MAX_DEPTH: usize = 48;
/// Font runs read for a selection's note: enough to tell a mix.
const MAX_RUNS: usize = 8;
/// Reading a text area's styles for an observation: one look, so it must be quick.
const STYLE_BUDGET: Duration = Duration::from_millis(300);
/// The text whose styles are read: a page or two, in UTF-16 units.
const MAX_STYLE_UNITS: usize = 4000;
/// Font runs read for an observation.
const MAX_STYLE_RUNS: usize = 64;
/// The roles that hold editable text a selection can be set in.
const TEXT_ROLES: [&str; 3] = ["AXTextArea", "AXTextField", "AXComboBox"];

/// Where `text` first occurs in `value`, in UTF-16 units (AppKit's text ranges count them), as
/// (location, length). None for empty text, or text that is not there.
pub(crate) fn utf16_span(value: &str, text: &str) -> Option<(CFIndex, CFIndex)> {
    if text.is_empty() {
        return None;
    }
    let at = value.find(text)?;
    let location = value[..at].encode_utf16().count();
    let length = text.encode_utf16().count();
    Some((
        CFIndex::try_from(location).ok()?,
        CFIndex::try_from(length).ok()?,
    ))
}

/// The snapshot's frame and an AX frame are the same element, to within rounding.
pub(super) fn same_frame(snap: Rect, ax: Rect) -> bool {
    snap.w > 0.0
        && snap.h > 0.0
        && [snap.x - ax.x, snap.y - ax.y, snap.w - ax.w, snap.h - ax.h]
            .iter()
            .all(|d| d.is_finite() && d.abs() <= 2.0)
}

/// Where a write puts the selection: over the words, or a caret right before or after them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spot {
    Over,
    Before,
    After,
}

/// The range a write of `spot` sets, for words at `location` of `length` (UTF-16 units).
pub(crate) fn range_for(location: CFIndex, length: CFIndex, spot: Spot) -> (CFIndex, CFIndex) {
    match spot {
        Spot::Over => (location, length),
        Spot::Before => (location, 0),
        Spot::After => (location + length, 0),
    }
}

/// A selection written to a field: the field, where the words are, how the write went, and
/// the deadline its read-back shares.
struct Written {
    field: Cf,
    location: CFIndex,
    length: CFIndex,
    set: Result<(), DriverError>,
    deadline: Instant,
}

impl Written {
    /// Gives the field the rest of the write's time for one more message; None when none is
    /// left.
    fn again(&self) -> Option<()> {
        let left = self.deadline.checked_duration_since(Instant::now())?;
        (left >= Duration::from_millis(1)).then(|| set_timeout(&self.field, WRITE.min(left)))
    }
}

/// Writes the selection of the one `role` element of `win` at `frame` (as the snapshot showed
/// it) to `spot` of the first `text` there. A password field is never touched.
fn write_range(
    win: &WindowInfo,
    role: &str,
    frame: Rect,
    text: &str,
    spot: Spot,
) -> Result<Written, DriverError> {
    let deadline = Instant::now() + BUDGET;
    let read = Read(deadline);
    let missing = |what: &str| DriverError::NotFound(what.into());
    if !TEXT_ROLES.contains(&role) || win.win.pid <= 0 || win.win.window_id == 0 {
        return Err(missing("text field"));
    }
    let app = AxMenus::new(win.win.pid, MESSAGE)?;
    let windows = windows_of(|name| read.get(&app.app, name));
    let window = unique_window(&windows, win.win.window_id, |w| {
        read.prepare(w)?;
        window_id(w)
    })
    .ok_or_else(|| missing("window"))?;
    let field = find(&read, window, role, frame)?;
    if read.text(&field, "AXSubrole").as_deref() == Some("AXSecureTextField") {
        return Err(missing("text field"));
    }
    let value = read
        .text(&field, "AXValue")
        .ok_or_else(|| missing("text"))?;
    let (location, length) = utf16_span(&value, text).ok_or_else(|| missing("that text"))?;
    let mut written = Written {
        field,
        location,
        length,
        set: Ok(()),
        deadline,
    };
    let key = Cf::string("AXSelectedTextRange");
    let mut settable = 0;
    written.again().ok_or(DriverError::Timeout)?;
    // SAFETY: both handles are live and the output is a macOS Boolean (UInt8).
    let code = unsafe { AXUIElementIsAttributeSettable(written.field.0, key.0, &mut settable) };
    if code == AX_ERROR_ATTRIBUTE_UNSUPPORTED || (code == AX_SUCCESS && settable == 0) {
        return Err(DriverError::BackgroundUnsupported("text selection".into()));
    }
    // An app too slow to say whether it is settable is asked to set it all the same: the
    // read-back decides.
    if code != AX_SUCCESS && code != AX_ERROR_CANNOT_COMPLETE {
        return Err(ax_error(code, "text selection"));
    }
    let (location, length) = range_for(location, length, spot);
    let range = CFRange { location, length };
    // SAFETY: a live CFRange of the matching kind; AXValueCreate copies it (+1 result).
    let range = Cf::owned(unsafe { AXValueCreate(AX_VALUE_CF_RANGE, (&raw const range).cast()) })
        .ok_or_else(|| missing("text range"))?;
    written.again().ok_or(DriverError::Timeout)?;
    // SAFETY: the field, attribute name and range are owned through the call.
    let code = unsafe { AXUIElementSetAttributeValue(written.field.0, key.0, range.0) };
    if code != AX_SUCCESS {
        written.set = Err(ax_error(code, "text selection"));
    }
    Ok(written)
}

/// Selects the first `text` in the one `role` element of `win` at `frame` (as the snapshot
/// showed it), then reads the selection back: `Ok` only when exactly `text` is selected. A
/// password field is never touched.
pub(crate) fn select(
    win: &WindowInfo,
    role: &str,
    frame: Rect,
    text: &str,
) -> Result<ActionOutcome, DriverError> {
    let written = write_range(win, role, frame, text, Spot::Over)?;
    // Read back within the write's window too: an app slow to set it is slow to tell.
    let selected = written
        .again()
        .and_then(|()| string_attr(&written.field, "AXSelectedText"));
    let font = (selected.as_deref() == Some(text))
        .then(|| {
            written.again().and_then(|()| {
                font_runs(&written.field, written.location, written.length, MAX_RUNS)
            })
        })
        .flatten();
    let mut out = settled(written.set, selected.as_deref(), text)?;
    if out.ok {
        let fonts: Option<Vec<(String, f64)>> =
            font.map(|runs| runs.into_iter().map(|r| (r.2, r.3)).collect());
        out.detail =
            crate::driver::selected_detail(fonts.as_deref().and_then(font_note).as_deref());
    }
    Ok(out)
}

/// Puts the caret right before (`after` false) or right after the first `text` in the one
/// `role` element of `win` at `frame` (as the snapshot showed it), selecting nothing, then reads
/// it back: `ok` only when the caret is there. A password field is never touched.
pub(crate) fn caret_at(
    win: &WindowInfo,
    role: &str,
    frame: Rect,
    text: &str,
    after: bool,
) -> Result<ActionOutcome, DriverError> {
    let spot = if after { Spot::After } else { Spot::Before };
    let written = write_range(win, role, frame, text, spot)?;
    let want = range_for(written.location, written.length, spot);
    let now = written.again().and_then(|()| {
        let value = Read(written.deadline).get(&written.field, "AXSelectedTextRange")?;
        borrowed_ax_value::<CFRange>(value.0, AX_VALUE_CF_RANGE)
    });
    let landed = now.is_some_and(|r| (r.location, r.length) == want);
    match written.set {
        Err(DriverError::Timeout) if landed => {}
        Err(e) => return Err(e),
        Ok(()) => {}
    }
    Ok(ActionOutcome {
        ok: landed,
        background: true,
        effect: if landed {
            Effect::Confirmed
        } else {
            Effect::Unconfirmed
        },
        detail: "the caret is there".into(),
    })
}

/// Putting the caret at a field's end: it comes before typing into a field that holds text.
const CARET_BUDGET: Duration = Duration::from_millis(500);

/// Puts the caret at the end of the one `role` element of `win` at `frame` (as the snapshot
/// showed it), so text typed next adds to its text and types over no selection. A password
/// field is never touched.
pub(crate) fn caret_to_end(win: &WindowInfo, role: &str, frame: Rect) -> Result<bool, DriverError> {
    let deadline = Instant::now() + CARET_BUDGET;
    let read = Read(deadline);
    let missing = |what: &str| DriverError::NotFound(what.into());
    if !TEXT_ROLES.contains(&role) || win.win.pid <= 0 || win.win.window_id == 0 {
        return Err(missing("text field"));
    }
    let app = AxMenus::new(win.win.pid, MESSAGE)?;
    let windows = windows_of(|name| read.get(&app.app, name));
    let window = unique_window(&windows, win.win.window_id, |w| {
        read.prepare(w)?;
        window_id(w)
    })
    .ok_or_else(|| missing("window"))?;
    let field = find(&read, window, role, frame)?;
    if read.text(&field, "AXSubrole").as_deref() == Some("AXSecureTextField") {
        return Err(missing("text field"));
    }
    let value = read
        .text(&field, "AXValue")
        .ok_or_else(|| missing("text"))?;
    let end = CFIndex::try_from(value.encode_utf16().count()).map_err(|_| missing("text"))?;
    let left = deadline
        .checked_duration_since(Instant::now())
        .filter(|left| *left >= Duration::from_millis(1))
        .ok_or(DriverError::Timeout)?;
    set_timeout(&field, WRITE.min(left));
    let range = CFRange {
        location: end,
        length: 0,
    };
    // SAFETY: a live CFRange of the matching kind; AXValueCreate copies it (+1 result).
    let range = Cf::owned(unsafe { AXValueCreate(AX_VALUE_CF_RANGE, (&raw const range).cast()) })
        .ok_or_else(|| missing("text range"))?;
    let key = Cf::string("AXSelectedTextRange");
    // SAFETY: the field, attribute name and range are owned through the call.
    let code = unsafe { AXUIElementSetAttributeValue(field.0, key.0, range.0) };
    if code != AX_SUCCESS {
        return Err(ax_error(code, "text selection"));
    }
    Ok(true)
}

/// Where the caret is, or what is selected, in the one `role` element of `win` at `frame` (as
/// the snapshot showed it): location and length in UTF-16 units of its value. Read in one quick
/// look; nothing is selected, focused or pressed. None for a password field or when the app does
/// not tell.
pub(crate) fn caret(win: &WindowInfo, role: &str, frame: Rect) -> Option<(usize, usize)> {
    let deadline = Instant::now() + STYLE_BUDGET;
    let read = Read(deadline);
    if !TEXT_ROLES.contains(&role) || win.win.pid <= 0 || win.win.window_id == 0 {
        return None;
    }
    let app = AxMenus::new(win.win.pid, MESSAGE).ok()?;
    let windows = windows_of(|name| read.get(&app.app, name));
    let window = unique_window(&windows, win.win.window_id, |w| {
        read.prepare(w)?;
        window_id(w)
    })?;
    let field = find(&read, window, role, frame).ok()?;
    if read.text(&field, "AXSubrole").as_deref() == Some("AXSecureTextField") {
        return None;
    }
    let value = read.get(&field, "AXSelectedTextRange")?;
    let range = borrowed_ax_value::<CFRange>(value.0, AX_VALUE_CF_RANGE)?;
    Some((
        usize::try_from(range.location).ok()?,
        usize::try_from(range.length).ok()?,
    ))
}

/// The fonts of the text area of `win` at `frame` (as the snapshot showed it), run by run,
/// read in one look: nothing is selected, focused or pressed. None when the app does not tell
/// them, the look runs out of time, or the field is a password field.
pub(crate) fn styles(win: &WindowInfo, role: &str, frame: Rect) -> Option<Vec<StyledRun>> {
    let deadline = Instant::now() + STYLE_BUDGET;
    let read = Read(deadline);
    if role != "AXTextArea" || win.win.pid <= 0 || win.win.window_id == 0 {
        return None;
    }
    let app = AxMenus::new(win.win.pid, MESSAGE).ok()?;
    let windows = windows_of(|name| read.get(&app.app, name));
    let window = unique_window(&windows, win.win.window_id, |w| {
        read.prepare(w)?;
        window_id(w)
    })?;
    let field = find(&read, window, role, frame).ok()?;
    if read.text(&field, "AXSubrole").as_deref() == Some("AXSecureTextField") {
        return None;
    }
    let value = read.text(&field, "AXValue")?;
    let units: Vec<u16> = value.encode_utf16().take(MAX_STYLE_UNITS).collect();
    let length = CFIndex::try_from(units.len()).ok().filter(|&n| n > 0)?;
    let left = deadline.checked_duration_since(Instant::now())?;
    set_timeout(&field, left);
    let runs = font_runs(&field, 0, length, MAX_STYLE_RUNS)?;
    Some(styled(&units, &runs))
}

/// One font run: where it starts and ends (UTF-16 units from the read's start), the font's
/// name and its size in points.
type FontRun = (CFIndex, CFIndex, String, f64);

/// The text's stretches by font, as the model reads them: a run of only spaces or line breaks
/// joins the one before it, neighbours in one font join, and each is trimmed.
fn styled(units: &[u16], runs: &[FontRun]) -> Vec<StyledRun> {
    let mut out: Vec<StyledRun> = Vec::new();
    for (start, end, name, points) in runs {
        let (Ok(start), Ok(end)) = (usize::try_from(*start), usize::try_from(*end)) else {
            continue;
        };
        let Some(part) = units.get(start..end.min(units.len())) else {
            continue;
        };
        let text = String::from_utf16_lossy(part);
        let font = format!("{name} {points} pt");
        match out.last_mut() {
            Some(last) if text.trim().is_empty() || last.font == font => last.text.push_str(&text),
            _ if text.trim().is_empty() => {}
            _ => out.push(StyledRun { text, font }),
        }
    }
    for run in &mut out {
        run.text = run.text.trim().to_string();
    }
    out
}

/// The font runs of `length` UTF-16 units from `location` in `field`, at most `max`, or None
/// when the app does not tell them.
fn font_runs(field: &Cf, location: CFIndex, length: CFIndex, max: usize) -> Option<Vec<FontRun>> {
    let range = CFRange { location, length };
    // SAFETY: a live CFRange of the matching kind; AXValueCreate copies it (+1 result).
    let range = Cf::owned(unsafe { AXValueCreate(AX_VALUE_CF_RANGE, (&raw const range).cast()) })?;
    let key = Cf::string("AXAttributedStringForRange");
    let mut out = std::ptr::null();
    // SAFETY: all argument handles are live. Copy returns a +1 reference.
    if unsafe { AXUIElementCopyParameterizedAttributeValue(field.0, key.0, range.0, &mut out) }
        != AX_SUCCESS
    {
        return None;
    }
    let styled = Cf::owned(out)?;
    let name_key = Cf::string("AXFontName");
    let mut runs = Vec::new();
    // SAFETY: each borrowed object is type-checked and owned by the live attributed string.
    unsafe {
        if CFGetTypeID(styled.0) != CFAttributedStringGetTypeID() {
            return None;
        }
        let count = CFStringGetLength(CFAttributedStringGetString(styled.0));
        let mut i = 0;
        while i < count && runs.len() < max {
            let mut run = CFRange::default();
            let dict = CFAttributedStringGetAttribute(styled.0, i, kAXFontTextAttribute, &mut run);
            let end = run.location.checked_add(run.length)?;
            if dict.is_null() || CFGetTypeID(dict) != CFDictionaryGetTypeID() || end <= i {
                return None;
            }
            let name = borrowed_string(CFDictionaryGetValue(dict, name_key.0))?;
            let size = CFDictionaryGetValue(dict, kAXFontSizeKey);
            let mut points = 0.0_f64;
            if size.is_null()
                || CFGetTypeID(size) != CFNumberGetTypeID()
                || !CFNumberGetValue(size, NUMBER_DOUBLE, (&raw mut points).cast())
                || !points.is_finite()
                || points <= 0.0
            {
                return None;
            }
            runs.push((i, end.min(count), name, points));
            i = end;
        }
    }
    Some(runs)
}

/// The fonts of a selection, said once: "Helvetica-Bold 12 pt", or each of a mix in order
/// ("mixed: Helvetica 12 pt, Helvetica-Bold 12 pt"). None with no run or an unnamed font.
fn font_note(runs: &[(String, f64)]) -> Option<String> {
    let mut fonts: Vec<String> = Vec::new();
    for (name, points) in runs {
        if name.is_empty() {
            return None;
        }
        let font = format!("{name} {points} pt");
        if !fonts.contains(&font) {
            fonts.push(font);
        }
    }
    match fonts.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        many => Some(format!("mixed: {}", many.join(", "))),
    }
}

/// What setting the selection came to: what the field reads back decides. A write the app
/// answered late ([`DriverError::Timeout`]) may still have landed; any other failure stands.
fn settled(
    set: Result<(), DriverError>,
    selected: Option<&str>,
    text: &str,
) -> Result<ActionOutcome, DriverError> {
    let landed = selected == Some(text);
    match set {
        Err(DriverError::Timeout) if landed => {}
        Err(e) => return Err(e),
        Ok(()) => {}
    }
    Ok(ActionOutcome {
        ok: landed,
        background: true,
        effect: if landed {
            Effect::Confirmed
        } else {
            Effect::Unconfirmed
        },
        detail: "selected text".into(),
    })
}

/// Whether the one `role` element of `win` is still at `frame` (as the snapshot showed it).
/// Reads roles and places in one quick look, never what a field holds.
pub(crate) fn stands(win: &WindowInfo, role: &str, frame: Rect) -> bool {
    let read = Read(Instant::now() + STYLE_BUDGET);
    if win.win.pid <= 0 || win.win.window_id == 0 {
        return false;
    }
    let Ok(app) = AxMenus::new(win.win.pid, MESSAGE) else {
        return false;
    };
    let windows = windows_of(|name| read.get(&app.app, name));
    let window = unique_window(&windows, win.win.window_id, |w| {
        read.prepare(w)?;
        window_id(w)
    });
    window.is_some_and(|window| find(&read, window, role, frame).is_ok())
}

/// The one `role` element under `window` at `frame`, breadth first and bounded. Two at the
/// same place are refused: the selection would be a guess.
fn find(read: &Read, window: &Cf, role: &str, frame: Rect) -> Result<Cf, DriverError> {
    let root = Cf::retained(window.0).ok_or_else(|| DriverError::NotFound("window".into()))?;
    let mut queue = VecDeque::from([(root, 0_usize)]);
    let mut visited = 0;
    let mut found: Option<Cf> = None;
    while let Some((el, depth)) = queue.pop_front() {
        visited += 1;
        if visited > MAX_NODES || Instant::now() >= read.0 {
            break;
        }
        if read.text(&el, "AXRole").as_deref() == Some(role)
            && read.frame(&el).is_some_and(|ax| same_frame(frame, ax))
        {
            if found.replace(el).is_some() {
                return Err(DriverError::NotFound("one text field there".into()));
            }
            continue;
        }
        if depth >= MAX_DEPTH {
            continue;
        }
        if let Some(children) = read.get(&el, "AXChildren") {
            for child in array_items(children.0) {
                if queue.len() + visited >= MAX_NODES {
                    break;
                }
                queue.push_back((child, depth + 1));
            }
        }
    }
    found.ok_or_else(|| DriverError::NotFound("text field".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_span_counts_utf16_units_from_the_first_occurrence() {
        assert_eq!(utf16_span("Shopping\neggs\nmilk", "Shopping"), Some((0, 8)));
        assert_eq!(utf16_span("Shopping\neggs\nmilk", "milk"), Some((14, 4)));
        // An emoji is two UTF-16 units; é is one.
        assert_eq!(utf16_span("🥚 café list", "list"), Some((8, 4)));
        assert_eq!(utf16_span("tea, tea", "tea"), Some((0, 3)));
        assert_eq!(utf16_span("eggs", "bread"), None);
        assert_eq!(utf16_span("eggs", ""), None);
    }

    #[test]
    fn a_caret_goes_right_before_or_right_after_the_words_and_selects_nothing() {
        assert_eq!(range_for(14, 4, Spot::Over), (14, 4));
        assert_eq!(range_for(14, 4, Spot::Before), (14, 0));
        assert_eq!(range_for(14, 4, Spot::After), (18, 0));
    }

    #[test]
    fn a_frame_matches_only_to_within_rounding() {
        let f = Rect {
            x: 10.0,
            y: 20.0,
            w: 300.0,
            h: 40.0,
        };
        assert!(same_frame(f, f));
        assert!(same_frame(
            f,
            Rect {
                x: 11.5,
                h: 41.0,
                ..f
            }
        ));
        assert!(!same_frame(f, Rect { y: 25.0, ..f }));
        assert!(!same_frame(Rect { w: 0.0, ..f }, Rect { w: 0.0, ..f }));
        assert!(!same_frame(f, Rect { x: f64::NAN, ..f }));
    }

    #[test]
    fn a_font_is_named_once_with_its_size_and_a_mix_lists_each() {
        let run = |name: &str, size: f64| (name.to_string(), size);
        assert_eq!(
            font_note(&[run("Helvetica-Bold", 12.0)]).as_deref(),
            Some("Helvetica-Bold 12 pt")
        );
        assert_eq!(
            font_note(&[run("Helvetica", 12.0), run("Helvetica", 12.0)]).as_deref(),
            Some("Helvetica 12 pt")
        );
        assert_eq!(
            font_note(&[run("Helvetica", 12.0), run("Helvetica-Bold", 13.5)]).as_deref(),
            Some("mixed: Helvetica 12 pt, Helvetica-Bold 13.5 pt")
        );
        assert_eq!(font_note(&[]), None);
        assert_eq!(font_note(&[run("", 12.0)]), None);
    }

    #[test]
    fn styles_join_by_font_and_blank_runs_join_the_one_before() {
        let text = "Groceries\neggs\nalmond milk\nbread";
        let units: Vec<u16> = text.encode_utf16().collect();
        let run = |start: CFIndex, end: CFIndex, name: &str| (start, end, name.to_string(), 12.0);
        // Groceries⏎ | eggs | ⏎ (bold) | almond milk | ⏎ | bread
        let runs = [
            run(0, 10, "Helvetica"),
            run(10, 14, "Helvetica-Bold"),
            run(14, 15, "Helvetica"),
            run(15, 26, "Helvetica-Oblique"),
            run(26, 27, "Helvetica"),
            run(27, 32, "Helvetica-Bold"),
        ];
        assert_eq!(
            styled(&units, &runs),
            vec![
                StyledRun::new("Groceries", "Helvetica 12 pt"),
                StyledRun::new("eggs", "Helvetica-Bold 12 pt"),
                StyledRun::new("almond milk", "Helvetica-Oblique 12 pt"),
                StyledRun::new("bread", "Helvetica-Bold 12 pt"),
            ]
        );
        // One font throughout is one stretch; a blank start is dropped.
        let one = [run(0, 10, "Helvetica"), run(10, 32, "Helvetica")];
        assert_eq!(
            styled(&units, &one),
            vec![StyledRun::new(text, "Helvetica 12 pt")]
        );
        let blank: Vec<u16> = " x".encode_utf16().collect();
        assert_eq!(
            styled(&blank, &[run(0, 1, "Menlo"), run(1, 2, "Helvetica")]),
            vec![StyledRun::new("x", "Helvetica 12 pt")]
        );
        // A run past the text is cut to it.
        assert_eq!(
            styled(&units[..4], &[run(0, 10, "Helvetica")]),
            vec![StyledRun::new("Groc", "Helvetica 12 pt")]
        );
    }

    /// Live 2026-12-18: the first selection a fresh Wingsuit made in TextEdit failed "driver
    /// timed out", and the next, a turn later, landed. A write the app answers late may still
    /// land: what the field reads back decides.
    #[test]
    fn a_late_answer_to_the_selection_is_judged_by_what_reads_back() {
        let landed = settled(Err(DriverError::Timeout), Some("eggs"), "eggs").unwrap();
        assert!(landed.ok);
        assert_eq!(landed.effect, Effect::Confirmed);
        assert!(matches!(
            settled(Err(DriverError::Timeout), None, "eggs"),
            Err(DriverError::Timeout)
        ));
        assert!(matches!(
            settled(Err(DriverError::Timeout), Some("milk"), "eggs"),
            Err(DriverError::Timeout)
        ));
        let other = settled(Ok(()), Some("milk"), "eggs").unwrap();
        assert!(!other.ok);
        assert_eq!(other.effect, Effect::Unconfirmed);
        assert!(settled(Ok(()), Some("eggs"), "eggs").unwrap().ok);
        // Another failure is never taken for a landed selection.
        assert!(matches!(
            settled(
                Err(DriverError::NotFound("text selection".into())),
                Some("eggs"),
                "eggs"
            ),
            Err(DriverError::NotFound(_))
        ));
    }
}
