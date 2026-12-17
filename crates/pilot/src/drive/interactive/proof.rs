//! Read-only evidence on a verified page.

use crate::{drive::clip, sources::confidential};
use wingsuit_proto::screen::{Element, WindowSnapshot};

fn control(role: &str) -> bool {
    role.ends_with("Button")
        || role.ends_with("Field")
        || role.starts_with("AXMenu")
        || matches!(
            role,
            "AXLink" | "AXComboBox" | "AXTextArea" | "AXCheckBox" | "AXSlider" | "AXToolbar"
        )
}

fn private(text: &str, secrets: &[String]) -> bool {
    confidential(text) || secrets.iter().any(|s| !s.is_empty() && text.contains(s))
}

/// A quoted label can itself contain a row separator, quotes or a result ID.
/// Consume exactly one string before inspecting any structural delimiters.
fn quoted(s: &str) -> Option<(String, &str)> {
    // Layout uses Rust's Debug escaping. In particular, variation selectors
    // and joiners in a caption are emitted as \u{...}, which isn't JSON.
    let mut chars = s.strip_prefix('"')?.chars();
    let mut text = String::new();
    loop {
        let ch = match chars.next()? {
            '"' => return Some((text, chars.as_str())),
            '\\' => match chars.next()? {
                c @ ('"' | '\\') => c,
                'u' => {
                    let (hex, tail) = chars.as_str().strip_prefix('{')?.split_once('}')?;
                    if hex.len() > 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return None;
                    }
                    chars = tail.chars();
                    char::from_u32(u32::from_str_radix(hex, 16).ok()?)?
                }
                _ => return None,
            },
            c => c,
        };
        text.push(ch);
    }
}

struct Cell<'a> {
    text: String,
    color: &'a str,
    el: &'a Element,
}

/// Match display cells back to trusted geometry and roles. The layout alone
/// cannot distinguish a label on a button from a read-only status.
fn cell<'a>(
    elements: &[&'a Element],
    x: f64,
    y: f64,
    text: String,
    color: &'a str,
    secrets: &[String],
) -> Option<Cell<'a>> {
    let el = elements.iter().copied().find(|el| {
        if !matches!(el.role.as_str(), "AXStaticText" | "AXHeading")
            || el.path.split('/').any(control)
        {
            return false;
        }
        let (cx, cy) = el.frame.center();
        // Layout rounds centers to points and anchors rows at the topmost
        // center with a tolerance capped at twelve points.
        if (cx - x).abs() > 0.51 || !(-0.51..=12.51).contains(&(cy - y)) {
            return false;
        }
        let raw = if el.label.trim().is_empty() && el.role == "AXStaticText" {
            el.value.as_deref().unwrap_or_default()
        } else {
            el.label.as_str()
        };
        !raw.trim().is_empty() && !private(raw, secrets) && clip(raw, 48) == text
    })?;
    let (cx, cy) = el.frame.center();
    if elements
        .iter()
        .any(|other| control(&other.role) && other.frame.contains(cx, cy))
    {
        return None;
    }
    Some(Cell { text, color, el })
}

fn emit(row: &[Cell<'_>], secrets: &[String], out: &mut Vec<String>) {
    use std::fmt::Write;
    if row.is_empty() {
        return;
    }
    // A digital readout may render each group of digits separately. Only
    // join a complete time. A partial run is still separate evidence.
    if row.len() > 1 && !single(&row[0]) {
        let joined: String = row.iter().map(|c| c.text.as_str()).collect();
        if joined.ends_with('.') || elapsed(&joined).is_none() {
            for cell in row {
                emit(std::slice::from_ref(cell), secrets, out);
            }
            return;
        }
    }
    let value: String = row.iter().map(|c| c.text.as_str()).collect();
    if private(&value, secrets) {
        return;
    }
    let mut line = format!("R{} {value:?}", out.len() + 1);
    if single(&row[0]) {
        line.push_str(" |");
        for (i, cell) in row.iter().enumerate() {
            let _ = write!(line, " {}:{}{}", i + 1, cell.text, cell.color);
        }
    }
    out.push(line);
}

fn single(cell: &Cell<'_>) -> bool {
    let mut chars = cell.text.chars();
    chars.next().is_some_and(char::is_alphanumeric) && chars.next().is_none()
}

/// Produce observation-local IDs for the model. A status stands alone.
/// Adjacent glyphs are one result with a compact value and indexed colors.
pub(super) fn results(snap: &WindowSnapshot, layout: &str, secrets: &[String]) -> String {
    // A long document's center can be far below the visible window.
    let roots = snap
        .elements
        .iter()
        .filter(|el| el.role == "AXWebArea" && super::link::in_document(el));
    if !snap.info.on_screen || roots.count() != 1 {
        return String::new();
    }
    let elements: Vec<_> = super::visible(snap).collect();
    let win = snap.info.frame;
    let mut out = Vec::new();
    for line in layout.lines() {
        let Some((y, mut rest)) = line.strip_prefix("y=").and_then(|s| s.split_once(' ')) else {
            continue;
        };
        let Ok(y) = y.parse::<f64>() else { continue };
        let mut row = Vec::<Cell<'_>>::new();
        while let Some((x, part)) = rest.strip_prefix("x=").and_then(|s| s.split_once(' ')) {
            let (Ok(x), Some((text, tail))) = (x.parse::<f64>(), quoted(part)) else {
                break;
            };
            let (color, next) = tail.split_once(" | ").unwrap_or((tail, ""));
            rest = next;
            let Some(item) = cell(&elements, win.x + x, win.y + y, text, color, secrets) else {
                emit(&row, secrets, &mut out);
                row.clear();
                continue;
            };
            if let Some(last) = row.last() {
                let a = last.el.frame;
                let b = item.el.frame;
                let gap = b.center().0 - a.center().0;
                let glyphs = single(&row[0])
                    && single(last)
                    && single(&item)
                    && gap > 0.
                    && gap <= 3. * a.w.max(a.h).max(b.w).max(b.h);
                let digital = row.len() < 4
                    && row[0].text.ends_with(':')
                    && last.text.ends_with([':', '.'])
                    && last.el.path == item.el.path
                    && (a.x + a.w - b.x).abs() <= 2.
                    && (a.center().1 - b.center().1).abs() <= 2.
                    && (a.h - b.h).abs() <= 2.
                    && item
                        .text
                        .bytes()
                        .all(|c| c.is_ascii_digit() || matches!(c, b':' | b'.'));
                if !glyphs && !digital {
                    emit(&row, secrets, &mut out);
                    row.clear();
                }
            }
            row.push(item);
        }
        emit(&row, secrets, &mut out);
    }
    out.join("\n")
}

struct Row<'a> {
    id: &'a str,
    body: &'a str,
    text: String,
    detail: &'a str,
}

fn rows(s: &str) -> impl Iterator<Item = Row<'_>> {
    s.lines().filter_map(|line| {
        let (id, body) = line.split_once(' ')?;
        let n = id.strip_prefix('R')?.parse::<usize>().ok()?;
        let (text, detail) = quoted(body)?;
        (n > 0 && !text.is_empty() && (detail.is_empty() || detail.starts_with(" | 1:"))).then_some(
            Row {
                id,
                body,
                text,
                detail,
            },
        )
    })
}

pub(super) fn runs(results: &str) -> Vec<String> {
    rows(results)
        .filter(|r| !r.detail.is_empty())
        .map(|r| r.text)
        .collect()
}

/// A page opened for a new task can restore someone's earlier entries.
/// A row with per-symbol feedback, or a stack of equal-width symbol rows,
/// is different from an empty surface, a lone counter or a line of prose.
pub(super) fn prior_entries(results: &str) -> bool {
    let mut widths = std::collections::HashSet::new();
    rows(results).any(|row| {
        let width = row.text.chars().count();
        !row.detail.is_empty()
            && (2..=super::MAX_KEYS).contains(&width)
            && (!widths.insert(width)
                || paints(&row).is_some_and(|colors| colors.iter().any(|c| c != &colors[0])))
    })
}

/// Parse an elapsed display in m:ss or h:mm:ss format with optional
/// fractional seconds. Ordinary changing numeric labels are not clocks.
fn elapsed(text: &str) -> Option<(usize, u64)> {
    let (base, fraction) = text.split_once('.').unwrap_or((text, ""));
    let parts: Vec<_> = base.split(':').collect();
    if text.ends_with('.')
        || !(2..=3).contains(&parts.len())
        || fraction.len() > 6
        || !fraction.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let mut seconds = 0;
    for (i, part) in parts.iter().enumerate() {
        if part.len() > 4 || !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let n = part.parse::<u64>().ok()?;
        if i > 0 && (part.len() != 2 || n >= 60) {
            return None;
        }
        seconds = seconds * 60 + n;
    }
    Some((
        parts.len(),
        seconds * 1_000_000 + format!("{fraction:0<6}").parse::<u64>().ok()?,
    ))
}

/// Two independent reads can share a URL while showing different selected
/// sessions. A missing selector (e.g. under a summary) is inconclusive.
/// Only a replacement within the same kind of selection contradicts it.
pub(super) fn workspace_conflict(before: &WindowSnapshot, after: &WindowSnapshot) -> bool {
    use std::collections::{BTreeMap, BTreeSet};

    fn selections(snap: &WindowSnapshot) -> BTreeMap<&str, BTreeSet<String>> {
        let mut selected = BTreeMap::<_, BTreeSet<_>>::new();
        for e in super::visible(snap) {
            if e.path
                .split('/')
                .any(|role| matches!(role, "AXDialog" | "AXSheet" | "AXAlert" | "AXPopover"))
            {
                continue;
            }
            let label = match e.role.as_str() {
                "AXLink" if super::current_link(e) => &e.label,
                "AXRadioButton" | "AXButton" | "AXCheckBox"
                    if matches!(e.value.as_deref(), Some("1" | "true")) =>
                {
                    &e.label
                }
                "AXPopUpButton" => e.value.as_deref().unwrap_or_default(),
                _ => continue,
            };
            // Keep an attached caption even when its clock moves.
            let name = label
                .split_whitespace()
                .map(|word| {
                    let digits = word.trim_matches(|c: char| !c.is_ascii_digit());
                    if elapsed(digits).is_some() {
                        word.replace(digits, "")
                    } else {
                        word.to_owned()
                    }
                })
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !name.is_empty() {
                selected.entry(e.role.as_str()).or_default().insert(name);
            }
        }
        selected
    }

    let old = selections(before);
    selections(after).iter().any(|(role, new)| {
        old.get(role)
            .is_some_and(|prior| !new.is_subset(prior) && !prior.is_subset(new))
    })
}

fn only<T>(mut it: impl Iterator<Item = T>) -> Option<T> {
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

/// Compare colors only where the same positions were sampled on both
/// reads. Losing or gaining a sample on its own is not a state change.
fn colors_changed(before: &str, after: &str) -> bool {
    !same_paint(before, after)
        && before.contains('#')
        && before
            .split_whitespace()
            .map(|s| s.contains('#'))
            .eq(after.split_whitespace().map(|s| s.contains('#')))
}

/// Preserve every symbol, position and color category. Two samples from
/// the same fill can straddle a category boundary during a redraw.
fn same_paint(a: &str, b: &str) -> bool {
    fn equivalent(a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        let (Some((left, x)), Some((right, y))) = (a.split_once('#'), b.split_once('#')) else {
            return false;
        };
        if left == right {
            return true;
        }
        let rgb = |hex: &str| {
            (hex.len() == 6)
                .then(|| u32::from_str_radix(hex, 16).ok())
                .flatten()
                .map(u32::to_be_bytes)
        };
        let (Some(x), Some(y)) = (rgb(x), rgb(y)) else {
            return false;
        };
        x.into_iter().zip(y).all(|(u, v)| u.abs_diff(v) <= 8)
    }
    let mut other = b.split_whitespace();
    a.split_whitespace()
        .all(|token| other.next().is_some_and(|s| equivalent(token, s)))
        && other.next().is_none()
}

/// A transient caption sometimes reappears in a dialog with different
/// emphasis or without a decorative suffix. Compare the complete wording.
/// Never drop a sign, number, question mark, or arbitrary trailing word.
fn caption(text: &str) -> (&str, &str) {
    let (words, decoration) = text
        .rsplit_once(' ')
        .filter(|(title, icon)| {
            title.ends_with(['!', '！'])
                && icon
                    .chars()
                    .all(|c| matches!(c, '\u{1f000}'..='\u{1faff}' | '\u{fe0f}' | '\u{200d}'))
        })
        .unwrap_or((text, ""));
    let plain = words.trim_end_matches(['!', '！']);
    if plain.ends_with(char::is_alphabetic) {
        (plain, decoration)
    } else {
        (text, "")
    }
}

fn same_content(a: &Row<'_>, b: &Row<'_>) -> bool {
    if !a.detail.is_empty() || !b.detail.is_empty() {
        return a.text == b.text && same_paint(a.detail, b.detail);
    }
    let (x, left) = caption(&a.text);
    let (y, right) = caption(&b.text);
    x == y && (left == right || left.is_empty() || right.is_empty())
}

fn cited<'a>(seen: &'a str, proof: &str) -> Option<Row<'a>> {
    let proof = proof.trim();
    if proof.is_empty() {
        return None;
    }
    let indexed = proof
        .strip_prefix('R')
        .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()));
    only(rows(seen).filter(|row| {
        if indexed {
            proof == row.id || proof.split_once(' ') == Some((row.id, row.body))
        } else {
            proof == row.text
        }
    }))
}

/// Bind proof to the seen listing, then follow the content, never the row
/// number, across observations. A shifting banner must not invalidate it.
pub(super) fn check(baseline: &str, seen: &str, fresh: &str, proof: &str, read: bool) -> bool {
    let Some(row) = cited(seen, proof) else {
        return false;
    };
    if !read
        && (row.text.ends_with(['…', '?', '？'])
            || row.text.ends_with("...")
            || (!row.detail.is_empty()
                && row.text.chars().count() > 1
                && !row.detail.contains('#'))
            || rows(baseline).any(|old| {
                caption(&old.text)
                    .0
                    .eq_ignore_ascii_case(caption(&row.text).0)
                    && !colors_changed(old.detail, row.detail)
            }))
    {
        return false;
    }
    let copies = rows(fresh).filter(|new| same_content(new, &row)).count();
    if copies > 0 {
        let original = rows(seen).filter(|old| same_content(old, &row)).count();
        return copies == original || (!read && original == 1 && row.detail.is_empty());
    }
    // An advancing display may prove an action started a timer. It cannot
    // substantiate the earlier time as a current reading or comparison.
    if read {
        return false;
    }
    advanced(baseline, seen, fresh, proof)
}

/// A second reading may have different row numbers. Only expose IDs from
/// the original view with independently confirmed, newly changed content.
pub(super) fn candidates<'a>(baseline: &str, seen: &'a str, witness: &str) -> Vec<&'a str> {
    rows(seen)
        .filter(|row| check(baseline, seen, witness, row.id, false))
        .map(|row| row.id)
        .take(96)
        .collect()
}

/// Only a timing hint. An echo of the submitted text or another tick of
/// the same counter is too weak to shorten the wait for feedback.
pub(super) fn stable_status(baseline: &str, seen: &str, fresh: &str, input: &str) -> bool {
    let letters = |text: &str| {
        text.chars()
            .filter(|c| c.is_alphabetic())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let input = letters(input);
    let prior: Vec<_> = rows(baseline).map(|row| letters(&row.text)).collect();
    rows(seen).any(|row| {
        let text = letters(&row.text);
        row.detail.is_empty()
            && !text.is_empty()
            && text != input
            && !prior.contains(&text)
            && check(baseline, seen, fresh, row.id, false)
    })
}

/// Tie a citation to the observed transition. A visual response and a
/// transient caption can appear together, then both vanish under a recap.
/// Describe only changes confirmed independently, never infer their meaning.
pub(super) fn evidence(baseline: &str, seen: &str, witness: &str, proof: &str) -> String {
    use std::fmt::Write;
    let Some(citation) = cited(seen, proof) else {
        return String::new();
    };
    if !check(baseline, seen, witness, citation.id, false) {
        return String::new();
    }
    let mut observations = String::new();
    let changes = candidates(baseline, seen, witness);
    for row in std::iter::once(citation.id)
        .chain(changes.into_iter().filter(|id| *id != citation.id))
        .take(12)
        .filter_map(|id| cited(seen, id))
    {
        let _ = write!(observations, "{} {:?}", row.id, row.text);
        if let Some(colors) = paints(&row) {
            let n = colors.len();
            if colors.iter().all(|c| *c == colors[0]) {
                let _ = write!(
                    observations,
                    " (all {n} cells have a {} background)",
                    colors[0]
                );
            } else {
                let _ = write!(
                    observations,
                    " (cell backgrounds in order: {})",
                    colors.join(", ")
                );
            }
        }
        observations.push('\n');
    }
    observations
}

/// A summary may hide the row that just changed and replace its fills with
/// those of the covering sheet. Describe the original observation separately.
/// A color has no intrinsic success semantics. The independent reviewer must
/// still establish what the feedback means for the user's goal.
pub(super) fn painted_change(baseline: &str, seen: &str, witness: &str) -> Option<String> {
    let mut changed = rows(seen).filter_map(|row| {
        let colors = paints(&row)?;
        check(baseline, seen, witness, row.id, false).then_some((row, colors))
    });
    let (row, colors) = changed.next()?;
    if changed.next().is_some() {
        return None;
    }
    let uniform = colors.iter().all(|c| c == &colors[0]);
    let mut summary = format!(
        "Only one complete symbol row changed and was confirmed twice: {} {:?}. Its {} positions, left to right, showed {}.",
        row.id,
        row.text,
        colors.len(),
        colors.join(", ")
    );
    if uniform {
        let count = rows(baseline)
            .filter_map(|r| paints(&r))
            .filter(|prior| {
                prior.len() == colors.len()
                    && prior.contains(&colors[0])
                    && prior.iter().any(|c| c != &colors[0])
            })
            .count();
        if count > 0 {
            summary.push_str(&format!(" The same {} fill previously appeared on some but not all positions in {} prior row(s). It now appears at every position of this changed row.", colors[0], count));
        }
    }
    Some(summary)
}

fn paints<'a>(row: &Row<'a>) -> Option<Vec<&'a str>> {
    let mut tokens = row.detail.strip_prefix(" | ")?.split_whitespace();
    let mut colors = Vec::new();
    for (i, symbol) in row.text.chars().enumerate() {
        if tokens.next()? != format!("{}:{symbol}", i + 1) {
            return None;
        }
        let (name, rgb) = tokens.next()?.split_once('#')?;
        if name.is_empty()
            || !name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
            || rgb.len() != 6
            || !rgb.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        colors.push(name);
    }
    (colors.len() >= 2 && tokens.next().is_none()).then_some(colors)
}

pub(super) fn advanced(baseline: &str, seen: &str, fresh: &str, proof: &str) -> bool {
    let Some(row) = cited(seen, proof) else {
        return false;
    };
    let Some((shape, time)) = elapsed(&row.text) else {
        return false;
    };
    let clocks = |s: &str| {
        rows(s)
            .filter_map(|r| elapsed(&r.text))
            .filter(|(format, _)| *format == shape)
            .map(|(_, t)| t)
            .collect::<Vec<_>>()
    };
    if clocks(seen) != [time] {
        return false;
    }
    let after = clocks(fresh);
    let [after] = after.as_slice() else {
        return false;
    };
    *after > time
        && match clocks(baseline).as_slice() {
            [] => true,
            [start] => *start < time,
            _ => false,
        }
}

/// The generic text renderer can only quote a single readout. Once the
/// reviewer confirms a running timer, show what we actually saw it do.
pub(super) fn elapsed_receipt(
    baseline: &str,
    seen: &str,
    fresh: &str,
    proof: &str,
) -> Option<String> {
    if !advanced(baseline, seen, fresh, proof) {
        return None;
    }
    let first = cited(seen, proof)?.text;
    let format = elapsed(&first)?.0;
    let second = only(rows(fresh).filter(|r| elapsed(&r.text).is_some_and(|v| v.0 == format)))?;
    Some(format!(
        "It’s running. I saw the time advance from {first} to {}.",
        second.text
    ))
}

/// Keep signs, decimal points, time separators, currencies and units attached.
/// Row numbers, color samples and adjacent result rows are never quantities.
fn figures(text: &str) -> impl Iterator<Item = (&str, Option<&str>)> {
    let mut parts = text
        .split_whitespace()
        .map(|part| part.trim_matches(['.', ',', ':', ';', '!', '?', '"', '“', '”']))
        .peekable();
    std::iter::from_fn(move || {
        let value = parts.find(|part| part.contains(char::is_numeric))?;
        let suffix = parts.next_if(|part| matches!(*part, "am" | "pm" | "a.m" | "p.m"));
        Some((value, suffix))
    })
}

/// Allow a short completion sentence for a single past-tense status. The
/// subject must name that same process. No extra objects, claims or clauses.
fn completion_sentence(label: &str, sentence: &str) -> bool {
    let Some(stem) = label.strip_suffix("ed") else {
        return false;
    };
    let Some((noun, predicate)) = sentence
        .strip_prefix("the ")
        .and_then(|s| s.split_once(' '))
    else {
        return false;
    };
    stem.len() >= 3
        && stem.chars().all(|c| c.is_ascii_alphabetic())
        && matches!(
            predicate,
            "finished" | "completed" | "is complete" | "is done"
        )
        && (noun == stem
            || noun.strip_suffix("ion") == Some(stem)
            || noun.strip_suffix("ing") == Some(stem)
            || stem
                .strip_suffix('t')
                .is_some_and(|root| noun.strip_suffix("sion") == Some(root)))
}

/// After the fresh check, show only what the cited result supports. A
/// conflicting reading needs another observation. An action may have a
/// count in its history but only a short status on screen. In that case
/// keep the status, never repeat a count that wasn't observed here.
pub(super) fn grounded(seen: &str, proof: &str, report: &str, read: bool) -> Option<String> {
    let row = cited(seen, proof)?;
    let text = row.text.trim();
    if text.is_empty()
        || text.ends_with(['…', '?', '？'])
        || text.ends_with("...")
        || text.chars().any(char::is_control)
        || confidential(text)
        || text.chars().count() > 220
    {
        return None;
    }
    let report = report.trim();
    let label = text.to_ascii_lowercase();
    let sentence = report.to_ascii_lowercase();
    let mut available = figures(&label).peekable();
    if (read || available.peek().is_some())
        && figures(&sentence).any(|claim| !available.any(|value| value == claim))
    {
        return None;
    }
    if row.detail.is_empty() && report.chars().count() <= 220 {
        let plain = text.trim_end_matches(['.', '!']);
        let answer = report.trim_end_matches(['.', '!']);
        // A sentence may start with a pronoun. Preserve the case of every
        // unit and identifier instead of lowercasing the entire reading.
        let with_pronoun = answer.strip_prefix("It ").is_some_and(|rest| {
            let mut a = rest.chars();
            let mut b = plain.chars();
            a.next()
                .zip(b.next())
                .is_some_and(|(x, y)| x.eq_ignore_ascii_case(&y))
                && a.as_str() == b.as_str()
        });
        if answer == plain
            || with_pronoun
            || (!read
                && completion_sentence(
                    label.trim_end_matches(['.', '!']),
                    sentence.trim_end_matches(['.', '!']),
                ))
        {
            return Some(report.to_owned());
        }
    }
    Some(text.to_owned())
}

/// One independently checkable value. Keep units exact, including case.
/// Unsupported formats may be quoted literally but never used as operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Quantity<'a> {
    Fixed(i128, (&'a str, &'a str)), // hundredths, unit and scale
    Clock(i128, (bool, &'a str)),    // minutes, explicit meridiem and zone
    Literal(&'a str),
}

fn currency(word: &str) -> bool {
    matches!(word, "$" | "£" | "¥" | "¢")
        || (word.chars().count() == 1
            && word.starts_with(|c| ('\u{20a0}'..='\u{20cf}').contains(&c)))
        || (word.len() == 3 && word.bytes().all(|c| c.is_ascii_uppercase()))
}

fn quantity<'a>(prev: &'a str, raw: &'a str, next: &'a str, after: &'a str) -> Quantity<'a> {
    use Quantity::*;
    let body = raw.trim_end_matches(|c: char| c.is_alphabetic() || c == '%');
    let suffix = &raw[body.len()..];
    if let Some((h, m)) = body.split_once(':') {
        let Some((hour, minute)) = h.parse::<i128>().ok().zip(m.parse::<i128>().ok()) else {
            return Literal(raw);
        };
        if h.len() > 2 || m.len() != 2 || !(0..60).contains(&minute) || !(0..24).contains(&hour) {
            return Literal(raw);
        }
        let marker = if suffix.is_empty() { next } else { suffix }.to_ascii_lowercase();
        let pm = matches!(marker.as_str(), "pm" | "p.m");
        let twelve = pm || matches!(marker.as_str(), "am" | "a.m");
        let zone = if twelve && suffix.is_empty() {
            after
        } else {
            next
        };
        let zone = if (2..=5).contains(&zone.len()) && zone.bytes().all(|c| c.is_ascii_uppercase())
        {
            zone
        } else {
            ""
        };
        if twelve {
            return if (1..=12).contains(&hour) {
                Clock(
                    (hour % 12 + i128::from(pm) * 12) * 60 + minute,
                    (true, zone),
                )
            } else {
                Literal(raw)
            };
        }
        return if suffix.is_empty() {
            Clock(hour * 60 + minute, (false, zone))
        } else {
            Literal(raw)
        };
    }
    let negative = body.starts_with(['-', '−']) || matches!(prev, "-" | "−");
    let unsigned = body.strip_prefix(['-', '−', '+']).unwrap_or(body);
    let Some((prefix, cents)) = crate::sources::decimal(unsigned) else {
        return Literal(raw);
    };
    let unit = if !prefix.is_empty() && !suffix.is_empty() {
        return Literal(raw);
    } else if !prefix.is_empty() {
        prefix
    } else if !suffix.is_empty() {
        suffix
    } else if currency(prev) {
        prev
    } else if currency(next)
        || next == "%"
        || (next.chars().all(char::is_alphabetic)
            && !matches!(
                next,
                "and"
                    | "or"
                    | "vs"
                    | "to"
                    | "than"
                    | "each"
                    | "apart"
                    | "more"
                    | "less"
                    | "higher"
                    | "lower"
                    | "fewer"
                    | "cheaper"
                    | "total"
                    | "in"
            ))
    {
        next
    } else {
        ""
    };
    // A second qualifier can distinguish two amounts even when both
    // use the same currency symbol. Do not silently convert either.
    let scale = if (!prefix.is_empty() || currency(prev) || !suffix.is_empty())
        && (currency(next)
            || matches!(
                next,
                "thousand" | "million" | "billion" | "trillion" | "k" | "M" | "B"
            )) {
        next
    } else {
        ""
    };
    let value = i128::from(cents);
    Fixed(if negative { -value } else { value }, (unit, scale))
}

fn quantities(text: &str) -> Vec<Quantity<'_>> {
    let parts: Vec<_> = text
        .split_whitespace()
        .map(|s| {
            s.trim_start_matches(['"', '“'])
                .trim_end_matches(['.', ',', ':', ';', '!', '?', '"', '”'])
        })
        .collect();
    parts
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let prev = i.checked_sub(1).map_or("", |i| parts[i]);
            let next = parts.get(i + 1).copied().unwrap_or_default();
            let after = parts.get(i + 2).copied().unwrap_or_default();
            s.contains(char::is_numeric)
                .then(|| quantity(prev, s, next, after))
        })
        .collect()
}

/// If the answer names one of two distinct labels as the subject, bind
/// the first price or comparison to that label. Leave paraphrases and
/// overlapping labels to the semantic review.
fn subject(evidence: &[Row<'_>], report: &str) -> Option<usize> {
    let [a, b] = evidence else {
        return None;
    };
    let label = |r: &Row<'_>| {
        r.text
            .split_whitespace()
            .take_while(|s| !s.contains(char::is_numeric))
            .collect::<Vec<_>>()
            .join(" ")
            .trim_end_matches(':')
            .to_ascii_lowercase()
    };
    let labels = [label(a), label(b)];
    if labels[0].contains(&labels[1]) || labels[1].contains(&labels[0]) {
        return None;
    }
    let prefix = report
        .split_once(char::is_numeric)
        .map_or(report, |(prefix, _)| prefix);
    let mentions = labels.iter().enumerate().filter_map(|(i, label)| {
        let (before, after) = prefix.split_once(label)?;
        (!before.ends_with(char::is_alphanumeric)
            && !after.starts_with(char::is_alphanumeric)
            && !before.contains("than "))
        .then_some((before.len(), i))
    });
    mentions.min().map(|(_, i)| i)
}

/// The semantic reviewer checks the answer against the user's goal. Even
/// if it agrees, a new figure requires an independent, exact calculation
/// using one unambiguous operand per row. Never use row IDs or paint tags.
pub(super) fn supported(facts: &str, report: &str) -> bool {
    use Quantity::*;
    let evidence: Vec<_> = rows(facts).collect();
    if !(2..=8).contains(&evidence.len())
        || evidence.len() != facts.lines().count()
        || report.trim().is_empty()
        || report.chars().count() > 220
        || confidential(report)
        || report.chars().any(char::is_control)
        || evidence.iter().enumerate().any(|(i, r)| {
            r.text.ends_with(['…', '?', '？'])
                || r.text.ends_with("...")
                || confidential(&r.text)
                || evidence[..i].iter().any(|other| other.id == r.id)
        })
    {
        return false;
    }
    let values: Vec<_> = evidence.iter().map(|r| quantities(&r.text)).collect();
    let copied = |q: &Quantity| values.iter().any(|line| line.contains(q));
    let mut claims = quantities(report);
    for claim in &mut claims {
        // A label can be followed by a parenthesized quote. Only unwrap
        // it when the exact amount is cited. Never erase parentheses on
        // the source page, where they may denote an accounting negative.
        if let Literal(token) = *claim
            && !copied(claim)
            && let Some(inner) = token.strip_prefix('(').and_then(|s| s.strip_suffix(')'))
        {
            let amount = quantity("", inner, "", "");
            if !copied(&amount) {
                return false;
            }
            *claim = amount;
        }
    }
    let words = report.to_ascii_lowercase();
    let has = |terms: &[&str]| {
        words
            .split_whitespace()
            .any(|w| terms.contains(&w.trim_matches(['.', ',', ':', ';'])))
    };
    let sum = has(&[
        "sum",
        "total",
        "combined",
        "together",
        "altogether",
        "plus",
        "+",
    ]);
    let mean = has(&["mean", "average"]);
    let lower = has(&[
        "cheaper", "less", "fewer", "lower", "lighter", "shorter", "earlier",
    ]);
    let higher = has(&["more", "higher", "heavier", "longer", "later"]);
    let diff = lower || higher || has(&["difference", "gap", "apart", "minus"]);
    let operations = usize::from(sum) + usize::from(mean) + usize::from(diff);
    let named = subject(&evidence, &words).filter(|_| values.iter().all(|v| v.len() == 1));
    if let Some(i) = named
        && lower != higher
    {
        let (left, right) = match (values[i][0], values[1 - i][0]) {
            (Fixed(a, u), Fixed(b, v)) if u == v => (a, b),
            (Clock(a, u), Clock(b, v)) if u == v => (a, b),
            _ => return false,
        };
        if (lower && left >= right) || (higher && left <= right) {
            return false;
        }
    }
    if claims.is_empty() {
        return true;
    }
    let valid_quotes = |quotes: &[Quantity]| {
        if !quotes.is_empty() && named.is_some_and(|i| quotes[0] != values[i][0]) {
            return false;
        }
        // Two quotes require two sources for that value, even if the
        // amounts happen to be the same.
        let mut available: Vec<_> = values.iter().flatten().collect();
        quotes.iter().all(|q| {
            if let Some(i) = available.iter().position(|v| *v == q) {
                available.swap_remove(i);
                true
            } else {
                false
            }
        })
    };
    if (operations == 0 || (lower != higher && operations == 1 && claims.len() == 2))
        && claims.iter().all(copied)
    {
        return valid_quotes(&claims);
    }
    if operations > 1
        || values.iter().any(|v| v.len() != 1)
        || evidence
            .iter()
            .enumerate()
            .any(|(i, r)| evidence[..i].iter().any(|other| other.text == r.text))
    {
        return false;
    }
    let inputs: Vec<_> = values.iter().map(|v| v[0]).collect();
    if let [Clock(a, am), Clock(b, bm)] = inputs.as_slice() {
        if am != bm || sum || mean {
            return false;
        }
        let minutes = (a - b).abs();
        let (mut hours, mut mins) = (None, None);
        for claim in &claims {
            if copied(claim) {
                continue;
            }
            match claim {
                Fixed(n, ("hour" | "hours" | "hr" | "hrs" | "h", ""))
                    if *n >= 0 && hours.is_none() =>
                {
                    hours = Some(*n)
                }
                Fixed(n, ("minute" | "minutes" | "min" | "mins", ""))
                    if *n >= 0 && mins.is_none() =>
                {
                    mins = Some(*n)
                }
                _ => return false,
            };
        }
        return hours.unwrap_or_default() * 60 + mins.unwrap_or_default() == minutes * 100;
    }
    let Fixed(_, unit) = inputs[0] else {
        return false;
    };
    let mut amounts = Vec::new();
    for item in inputs {
        let Fixed(n, u) = item else {
            return false;
        };
        if u != unit {
            return false;
        }
        amounts.push(n);
    }
    // At most eight signed u64 amounts in hundredths fit comfortably in i128.
    let total: i128 = amounts.iter().sum();
    let count = amounts.len() as i128;
    let result = if sum {
        total
    } else if mean && total % count == 0 {
        total / count
    } else if diff && count == 2 {
        (amounts[0] - amounts[1]).abs()
    } else {
        return false;
    };
    let expected = Fixed(result, unit);
    // Remove one computed result. Every remaining quote must still be
    // justified exactly once, in the same way as a direct comparison.
    claims.iter().enumerate().any(|(i, value)| {
        if *value != expected {
            return false;
        }
        let mut quoted = claims.clone();
        quoted.remove(i);
        valid_quotes(&quoted)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::layout;
    use wingsuit_proto::screen::{Element, Rect, WindowInfo, WindowRef};

    fn fixture(rows: &[&[&str]]) -> WindowSnapshot {
        let frame = Rect {
            x: 120.,
            y: -50.,
            w: 800.,
            h: 500.,
        };
        let mut snap = WindowSnapshot {
            info: WindowInfo {
                win: WindowRef {
                    pid: 1,
                    window_id: 1,
                },
                app_name: "Browser".into(),
                bundle_id: "browser".into(),
                title: "Page".into(),
                frame,
                on_screen: true,
                focused: false,
            },
            elements: Vec::new(),
            t_ns: 0,
        };
        let root = Element {
            idx: 0,
            token: "area".into(),
            role: "AXWebArea".into(),
            path: "AXWindow/AXWebArea".into(),
            label: String::new(),
            value: None,
            frame,
            enabled: true,
            focused: false,
            secure: false,
        };
        snap.elements.push(root.clone());
        for (i, row) in rows.iter().enumerate() {
            for (j, label) in row.iter().enumerate() {
                snap.elements.push(Element {
                    idx: snap.elements.len() as u32,
                    role: "AXStaticText".into(),
                    path: format!("{}/AXStaticText", root.path),
                    label: label.to_string(),
                    frame: Rect {
                        x: frame.x + 24. + j as f64 * 30.,
                        y: frame.y + 10. + i as f64 * 40.,
                        w: 20.,
                        h: 20.,
                    },
                    ..root.clone()
                });
            }
        }
        snap
    }

    fn read(snap: &WindowSnapshot) -> String {
        results(snap, &layout::summary(snap, None, &[]), &[])
    }

    #[test]
    fn compare_only_exact_amounts_or_a_recomputed_result_in_the_cited_unit() {
        let prices = "R2 \"First $12\"\nR8 \"Second $20\"";
        for report in [
            "First costs $8 less than second.",
            "Together they cost $32.",
            "First is $12 and second is $20.",
            "The average is $16.",
            "First costs less.",
        ] {
            assert!(supported(prices, report), "{report}");
        }
        for report in [
            "First costs $11 less.",
            "First costs $32 less.",
            "The total is $8.",
            "First costs €8 less.",
            "The difference is 8.",
            "First costs $8 less and closes at 18:00.",
            "The first costs $8.",
            "The difference is $20.",
            "First costs $8 less across 2 visits.",
            "The difference is $8.01.",
        ] {
            assert!(!supported(prices, report), "{report}");
        }
        let decimals = "R1 \"One €1,000.15\"\nR2 \"Two €999.98\"";
        assert!(supported(decimals, "The difference is €0.17."));
        assert!(!supported(decimals, "The difference is €0.18."));
    }

    #[test]
    fn quoted_prices_in_parentheses_must_match_their_labels_and_the_computed_difference() {
        let facts = "R1 \"Morning pass $12\"\nR2 \"All-day pass $20\"";
        for answer in [
            "The Morning pass ($12) is cheaper than the All-day pass ($20) by $8.",
            "The Morning pass ($12) is cheaper than the All-day pass ($20), by $8.",
            "The Morning pass ($12) is cheaper than the All-day pass ($20).",
            "The All-day pass ($20) is $8 more than the Morning pass ($12).",
        ] {
            assert!(supported(facts, answer), "{answer}");
        }
        for answer in [
            "The Morning pass ($20) is cheaper than the All-day pass ($12) by $8.",
            "The Morning pass ($12) is cheaper than the All-day pass ($12) by $8.",
            "The Morning pass ($8) is cheaper than the All-day pass ($20) by $12.",
            "The Morning pass ($12) is cheaper than the All-day pass (€20) by $8.",
            "The Morning pass ($12) is cheaper than the All-day pass ($20) by $9.",
        ] {
            assert!(!supported(facts, answer), "{answer}");
        }
    }

    #[test]
    fn a_formatted_comparison_is_checked_after_presentation_cleanup() {
        use super::super::{Action, Decision, cited_facts, completion};
        let rows =
            "R1 \"Morning pass $12\"\nR2 \"All-day pass $20\"\nR3 \"Today's hours 09:00–16:30\"";
        let answer = "The Morning pass ($12) is cheaper than the All-day pass ($20) by $8.";
        for suffix in ["", "</br>", " <br/>"] {
            let decision = Decision {
                action: Action::Finish,
                target: 0,
                note: "Comparing the visible passes.".into(),
                value: format!("{answer}{suffix}"),
                proof: "R1".into(),
                support: vec!["R2".into()],
            }
            .presentable();
            let text = completion(&decision, rows, rows, rows, true).unwrap();
            assert_eq!(text, answer);
            let facts = cited_facts(&decision, rows).unwrap();
            assert!(supported(&facts, &text));
            let changed = rows.replace("$20", "$21");
            assert!(completion(&decision, rows, rows, &changed, true).is_none());
        }
    }

    #[test]
    fn the_right_difference_with_the_wrong_label_or_direction_is_not_supported() {
        let facts = "R1 \"Morning pass $12\"\nR2 \"Day pass $20\"";
        for s in [
            "The day pass costs $8 less than the morning pass.",
            "The morning pass is $8 more.",
            "The day pass costs $12 and the morning pass costs $20.",
            "Morning pass $12, day pass $12.",
            "The morning pass costs $20.",
            "The day pass is cheaper.",
        ] {
            assert!(!supported(facts, s), "{s}");
        }
        for s in [
            "The morning pass costs $8 less than the day pass.",
            "The day pass costs $8 more.",
            "The day pass costs $20 and the morning pass costs $12.",
            "Morning pass $12 is cheaper than day pass $20.",
            "The morning pass costs $12.",
            "The morning pass is cheaper.",
        ] {
            assert!(supported(facts, s), "{s}");
        }
    }

    #[test]
    fn clock_arithmetic_does_not_combine_independent_claims_or_malformed_numbers() {
        let facts = "R1 \"Open 08:30\"\nR2 \"Close 17:00\"";
        assert!(supported(facts, "Open for 8 hours and 30 minutes."));
        assert!(!supported(facts, "Open for 6 hours and also 2.5 hours."));
        assert!(!supported(facts, "Open at 17:00, close at 08:30."));
        assert!(!supported(
            "R1 \"First 50\"\nR2 \"Second 15\"",
            "First .50."
        ));
    }

    #[test]
    fn never_drop_or_swap_a_currency_scale_or_time_zone() {
        let amounts = "R1 \"East $12 million\"\nR2 \"West $20 million\"";
        assert!(!supported(amounts, "East costs $12."));
        assert!(!supported(amounts, "East costs $12 billion."));
        assert!(supported(amounts, "East costs $12 million."));
        let times = "R1 \"East 8:30 AM UTC\"\nR2 \"West 05:00 PST\"";
        assert!(!supported(times, "East 8:30 AM PST."));
        assert!(!supported(times, "West 05:00 UTC."));
        assert!(supported(times, "East 8:30 AM UTC and West 05:00 PST."));
        let sources = "R1 \"East $20 USD\"\nR2 \"West $12 USD\"";
        assert!(!supported(sources, "East $20 CAD."));
        assert!(!supported(sources, "East costs $8 more."));
    }

    #[test]
    fn never_mix_units_signs_or_multiply_a_duplicated_observation() {
        for (facts, answer) in [
            ("R1 \"One £20\"\nR2 \"Two $11\"", "One is $9 more."),
            ("R1 \"One USD 20\"\nR2 \"Two USD 11\"", "One is EUR 9 more."),
            ("R1 \"One € 20\"\nR2 \"Two € 11\"", "One is $ 9 more."),
            ("R1 \"One 20 kg\"\nR2 \"Two 11 kg\"", "One is 9 lb more."),
            ("R1 \"One 20 mW\"\nR2 \"Two 11 mW\"", "One is 9 MW more."),
            ("R1 \"One −20%\"\nR2 \"Two 11%\"", "The total is 31%."),
            ("R1 \"Paid $25\"\nR1 \"Paid $25\"", "The total is $50."),
            ("R1 \"Paid $25…\"\nR2 \"Paid $20\"", "The total is $45."),
            ("R1 \"One $5 or $10\"\nR2 \"Two $20\"", "The total is $35."),
            ("R1 \"One $5\"\nR2 \"Two $20\"", "One is 5."),
            (
                "R1 \"AB\" | 1:A blue#000088 2:B gray#999999\nR2 \"CD\"",
                "There are 2.",
            ),
        ] {
            assert!(!supported(facts, answer), "{facts} -> {answer}");
        }
        assert!(supported(
            "R1 \"One −20%\"\nR2 \"Two 11%\"",
            "The total is −9%."
        ));
        assert!(supported(
            "R1 \"One 20 kg\"\nR2 \"Two 11 kg\"",
            "One is 9 kg heavier."
        ));
    }

    #[test]
    fn a_clock_reading_must_be_current_and_a_duration_is_not_another_time_of_day() {
        let times = "R1 \"Opening 8:30 AM\"\nR2 \"Closing 5:00 PM\"";
        assert!(supported(times, "Open from 8:30 AM to 5:00 PM."));
        assert!(supported(times, "It is open for 8.5 hours."));
        for answer in [
            "Open from 8:30 PM.",
            "It closes at 8:30.",
            "It is open for 9 hours.",
            "Open for 8.5 minutes.",
        ] {
            assert!(!supported(times, answer), "{answer}");
        }
        assert!(!check("", "R1 \"08:30\"", "R1 \"18:30\"", "R1", true));
    }

    #[test]
    fn a_report_cannot_use_a_different_rows_time_or_erase_an_amounts_sign() {
        let rows = "R1 \"Closes at 18:00\"\nR2 \"Opens at 21:00\"\nR3 \"Fee $24.95\"\nR4 \"Change −3.5%\"\nR5 \"From 8:30 AM\"";
        for (id, report) in [
            ("R1", "Closes at 21:00."),
            ("R1", "Closes at 18."),
            ("R1", "Closes at 18:00 and reopens at 21:00."),
            ("R3", "Fee $24."),
            ("R3", "Fee €24.95."),
            ("R4", "Change 3.5%."),
            ("R5", "From 8:30 PM."),
        ] {
            assert_eq!(grounded(rows, id, report, true), None, "{report}");
        }
        assert_eq!(
            grounded(rows, "R1", "It closes at 18:00.", true).as_deref(),
            Some("It closes at 18:00.")
        );
        assert_eq!(
            grounded(rows, "R3", "Fee $24.95.", true).as_deref(),
            Some("Fee $24.95.")
        );
    }

    #[test]
    fn a_citation_preserves_qualifications_and_drops_invented_details() {
        let labels = "R1 \"Not available on weekends\"\nR2 \"Closes at 18:00 except Fridays\"\nR3 \"Converted\"";
        for (id, report, expected) in [
            ("R1", "Available on weekends.", "Not available on weekends"),
            ("R2", "Closes at 18:00.", "Closes at 18:00 except Fridays"),
            ("R2", "Opens at 18:00.", "Closes at 18:00 except Fridays"),
            ("R3", "Uploaded successfully.", "Converted"),
        ] {
            assert_eq!(
                grounded(labels, id, report, true).as_deref(),
                Some(expected)
            );
        }
        assert_eq!(
            grounded(labels, "R3", "The conversion finished.", false).as_deref(),
            Some("The conversion finished.")
        );
        assert_eq!(
            grounded(
                labels,
                "R3",
                "The conversion finished after 3 attempts.",
                false
            )
            .as_deref(),
            Some("Converted")
        );
        assert_eq!(
            grounded(labels, "R3", "I converted it and emailed the file.", false).as_deref(),
            Some("Converted")
        );
    }

    #[test]
    fn units_identifiers_and_paired_times_keep_their_meaning() {
        let rows = "R1 \"Power 3 mW\"\nR2 \"Code AbCd\"\nR3 \"Open 8:30 AM to 5:30 PM\"";
        assert_eq!(
            grounded(rows, "R1", "Power 3 MW.", true).as_deref(),
            Some("Power 3 mW")
        );
        assert_eq!(
            grounded(rows, "R2", "Code ABCD.", true).as_deref(),
            Some("Code AbCd")
        );
        assert_eq!(grounded(rows, "R3", "Open 8:30 PM.", true), None);
    }

    #[test]
    fn grounding_uses_the_same_unambiguous_complete_citation_as_verification() {
        let rows = "R1 \"Ready\"\nR2 \"Ready\"\nR3 \"Truncated…\"\nR4 \"AW\" | 1:A teal#208787 2:W teal#208787";
        for proof in ["", "Ready", "R0", "R1 \"Other\"", "R3"] {
            assert_eq!(grounded(rows, proof, "Ready.", true), None, "{proof}");
        }
        assert_eq!(
            grounded(rows, "R2 \"Ready\"", "Ready.", true).as_deref(),
            Some("Ready.")
        );
        assert_eq!(
            grounded(rows, "R4", "Found it in 2 attempts.", false).as_deref(),
            Some("AW")
        );
        assert_eq!(grounded(rows, "R4", "Result 2.", true), None);
    }

    #[test]
    fn long_document_centers_can_be_offscreen_but_their_visible_results_are_not() {
        let mut snap = fixture(&[&["Visible"], &["Outside"]]);
        snap.elements[0].frame.h = 18_000.;
        snap.elements[2].frame.y = 8_000.;
        assert_eq!(read(&snap), "R1 \"Visible\"");
        let original = layout::summary(&snap, None, &[]);
        snap.elements.push(snap.elements[0].clone());
        assert!(results(&snap, &original, &[]).is_empty());
    }

    #[test]
    fn quoting_and_separators_cannot_manufacture_a_second_result() {
        let label = "Done | x=50 \"R5\"";
        let snap = fixture(&[&[label]]);
        let seen = read(&snap);
        assert_eq!(seen.lines().count(), 1);
        assert!(!check("", &seen, &seen, "R5", false));
        assert!(!check("", &seen, &seen, "Done", false));
        assert!(check("", &seen, &seen, label, false));
    }

    #[test]
    fn separate_regions_and_control_children_cannot_be_combined_or_expose_a_secret() {
        let mut snap = fixture(&[&["A", "1", "B"], &["S", "S", "8"], &["Q", "P"]]);
        snap.elements[2].path = "AXWindow/AXWebArea/AXButton/AXStaticText".into();
        snap.elements[8].frame.x += 400.;
        let layout = layout::summary(&snap, None, &[]);
        let seen = results(&snap, &layout, &["SS8".to_string()]);
        assert_eq!(runs(&seen), ["A", "B", "Q", "P"]);
        assert!(!seen.contains("SS8"));
        let mut covering = snap.elements[1].clone();
        covering.role = "AXLink".into();
        snap.elements.push(covering);
        assert!(!runs(&read(&snap)).contains(&String::from("A")));
    }

    #[test]
    fn ambiguous_quotes_require_a_result_id_and_cannot_latch_onto_a_duplicate() {
        let seen = "R1 \"Reading\"\nR2 \"Reading\"";
        assert!(!check("", seen, seen, "Reading", false));
        assert!(check("", seen, seen, "R2", true));
        assert!(!check("", seen, "R1 \"Reading\"", "R2", true));
    }

    #[test]
    fn a_transient_receipt_includes_only_confirmed_new_feedback() {
        let old = "R1 \"Warm-up\"\nR2 \"Z1\" | 1:Z blue#648adb 2:1 gray#929292";
        let result = format!(
            "{old}\nR3 \"Z1\" | 1:Z blue#648adb 2:1 blue#648adb\nR4 \"Well done\"\nR5 \"Transient\""
        );
        let witness = result.replace("R5 \"Transient\"", "R7 \"Other text\"");
        let details = evidence(old, &result, &witness, "R4");
        assert_eq!(
            details,
            "R4 \"Well done\"\nR3 \"Z1\" (all 2 cells have a blue background)\n"
        );
        assert!(evidence(old, &result, &witness, "R5").is_empty());
        assert!(evidence(old, &result, &witness, "R1").is_empty());
        for (text, uniform) in [
            ("R1 \"BB\" | 1:B gray#000000 2:B", false),
            ("R1 \"BB\" | 1:B gray#000000 2:B blue#0000ab", false),
            ("R1 \"BB\" | 1:B gray#000000 3:B gray#000000", false),
            ("R1 \"BB\" | 1:B gray#000000 2:B gray#000000", true),
        ] {
            assert_eq!(evidence("", text, text, "R1").contains("all 2"), uniform);
        }
    }

    #[test]
    fn visual_comparison_requires_a_single_new_and_independently_witnessed_row() {
        let before = "R1 \"3M\" | 1:3 blue#2020aa 2:M gray#929292";
        let receipt = "R2 \"7K\" | 1:7 blue#2222aa 2:K blue#2222aa";
        let latest = format!("{before}\n{receipt}\nR3 \"Finished\"");
        let comparison = painted_change(before, &latest, receipt).unwrap();
        assert!(comparison.contains("every position") && comparison.contains("R2"));
        assert!(painted_change(before, &latest, before).is_none());
        assert!(painted_change(before, before, before).is_none());
        assert!(painted_change("", &latest, &latest).is_none());
        let missing = receipt.replace("2:K blue#2222aa", "2:K");
        assert!(painted_change(before, &missing, &missing).is_none());
        let mixed = receipt.replace("2:K blue#2222aa", "2:K amber#aabb22");
        let facts = painted_change(before, &mixed, &mixed).unwrap();
        assert!(!facts.contains("every position") && facts.contains("blue, amber"));
    }

    #[test]
    fn missing_a_color_sample_is_not_evidence_of_a_change() {
        let before = "R1 \"XA\" | 1:X gray#888888 2:A gray#888888";
        let missing = "R1 \"XA\" | 1:X gray#888888 2:A";
        assert!(!check(before, missing, missing, "R1", false));
        assert!(!check(missing, before, before, "R1", false));
    }

    #[test]
    fn a_result_can_move_or_be_renumbered_but_must_still_be_visible() {
        let before = "R1 \"News\"";
        let seen = "R1 \"News\"\nR2 \"Complete\"";
        let after = "R1 \"Complete\"\nR2 \"New caption\"";
        for proof in ["R2", "R2 \"Complete\"", "Complete"] {
            assert!(check(before, seen, after, proof, false), "{proof}");
            assert!(!check(before, seen, before, proof, false));
        }
        for proof in ["", "R3", "R2 \"News\"", "Complet", "R0"] {
            assert!(!check(before, seen, after, proof, false));
        }
        assert!(!check(after, seen, after, "R2", false));
        assert!(check(after, seen, after, "R2", true));
    }

    #[test]
    fn a_new_status_can_move_from_a_caption_into_a_dialog() {
        let baseline = "R1 \"Working\"";
        let seen = "R1 \"Working\"\nR2 \"Conversion complete! 🎉\"";
        for fresh in [
            "R1 \"Conversion complete\"",
            "R3 \"Conversion complete! 🎉\"\nR4 \"Conversion complete! 🎉\"",
            "R1 \"Conversion complete! 🎉\"\nR2 \"Conversion complete\"",
        ] {
            assert!(check(baseline, seen, fresh, "R2", false), "{fresh}");
            assert!(!check(
                "R9 \"Conversion complete\"",
                seen,
                fresh,
                "R2",
                false
            ));
        }
        for other in [
            "Conversion incomplete",
            "Conversion complete?",
            "Conversion complete ❌",
            "Ad complete",
            "No conversion complete",
            "Conversion complete 2",
        ] {
            assert!(
                !check(baseline, seen, &format!("R2 {other:?}"), "R2", false),
                "{other}"
            );
        }
    }

    #[test]
    fn an_obscured_visual_result_cannot_be_replaced_by_an_unrelated_modal() {
        let seen = "R1 \"XK\" | 1:X teal#208787 2:K teal#208787";
        let popup = "R1 \"Subscription complete!\"";
        assert!(!check("", seen, popup, "R1", false));
        assert!(!check("", seen, "R1 \"XK\"", "R1", false));
        assert!(!check(
            "",
            seen,
            "R1 \"XK\" | 1:X teal#208787 2:K",
            "R1",
            false
        ));
    }

    #[test]
    fn plain_echoes_and_incidental_repaints_are_not_new_visual_feedback() {
        let echo = "R1 \"XP\" | 1:X 2:P";
        assert!(!check("", echo, echo, "R1", false));
        assert!(check("", echo, echo, "R1", true));
        let old = "R1 \"XP\" | 1:X teal#208787 2:P gray#7f7f7f";
        let repainted = "R2 \"XP\" | 1:X teal#228789 2:P gray#808080";
        assert!(!check(old, repainted, repainted, "R2", false));
        assert!(check("", old, repainted, "R1", false));
        assert!(!check(
            "",
            old,
            "R1 \"XP\" | 1:X teal#208787 2:P red#e01000",
            "R1",
            false
        ));
    }

    #[test]
    fn a_small_rgb_drift_across_a_hue_boundary_is_not_new_feedback() {
        let original = "R1 \"AB\" | 1:A gray#a1adc9 2:B gray#888888";
        let near = "R1 \"AB\" | 1:A blue#a0adc9 2:B gray#888888";
        let changed = "R1 \"AB\" | 1:A blue#2244cc 2:B gray#888888";
        assert!(!check(original, near, near, "R1", false));
        assert!(check("", original, near, "R1", false));
        assert!(check(original, changed, changed, "R1", false));
        assert!(!check("", original, changed, "R1", false));
    }

    #[test]
    fn no_changing_numeric_signs_or_truncated_messages_as_success() {
        assert!(!check("", "R1 \"-42\"", "R1 \"42\"", "R1", false));
        assert!(!check("", "R1 \"12.25\"", "R1 \"1225\"", "R1", false));
        let truncated = "R1 \"Action finished but the next required step is…\"";
        assert!(!check("", truncated, truncated, "R1", false));
    }

    #[test]
    fn a_unicode_status_and_its_neighbor_are_both_readable() {
        let label = "Finished \u{1f6e0}\u{fe0f}";
        let page = fixture(&[&[label, "Report"]]);
        let listing = read(&page);
        assert_eq!(listing.lines().count(), 2);
        assert!(check("", &listing, &listing, "R1", false));
        assert!(check("", &listing, &listing, "Report", false));
    }

    #[test]
    fn read_only_rows_exclude_controls_editable_ancestors_and_secrets() {
        let mut snap = fixture(&[
            &["Overview"],
            &[""],
            &["Run"],
            &["Link"],
            &["Typed"],
            &["hidden"],
            &["private"],
            &["API key"],
            &["Frame"],
        ]);
        snap.elements[1].role = "AXHeading".into();
        snap.elements[2].value = Some("Available".into());
        snap.elements[3].role = "AXButton".into();
        for (idx, role) in [(4, "AXLink"), (5, "AXTextField"), (9, "AXWebArea")] {
            snap.elements[idx].path = format!("AXWindow/AXWebArea/{role}/AXStaticText");
        }
        snap.elements[6].secure = true;
        let layout = layout::summary(&snap, None, &[]);
        assert_eq!(
            results(&snap, &layout, &["private".into()]),
            "R1 \"Overview\"\nR2 \"Available\""
        );
        assert_eq!(results(&snap, "", &[]), "");
        snap.info.on_screen = false;
        assert!(results(&snap, &layout, &[]).is_empty());
    }

    #[test]
    fn contiguous_cells_preserve_order_repetitions_and_colors() {
        let snap = fixture(&[&["X", "X", "7"], &["A"], &["Q", "4"], &["ordinary"]]);
        let layout = layout::summary(&snap, None, &[]).replace("\"X\"", "\"X\" green#123456");
        let seen = results(&snap, &layout, &[]);
        assert_eq!(runs(&seen), ["XX7", "A", "Q4"]);
        assert!(seen.starts_with("R1 \"XX7\" | 1:X green#123456 2:X green#123456 3:7"));
        let prior = seen.replace("green#123456", "gray#777777");
        assert!(check(&prior, &seen, &seen, "R1", false));
        assert!(!check(&prior, &seen, &prior, "R1", false));
        assert!(!check(&seen, &seen, &seen, "R1", false));
        assert!(!check(&prior, &seen, &read(&snap), "R1", false));
    }

    #[test]
    fn a_segmented_clock_is_one_fresh_observation_only_when_pieces_touch() {
        let mut display = fixture(&[&["03:", "24:", "15.", "703"], &["Menu"]]);
        for (i, el) in display.elements[1..5].iter_mut().enumerate() {
            el.frame.x = 160. + i as f64 * 40.;
            el.frame.w = 40.;
        }
        assert_eq!(read(&display), "R1 \"03:24:15.703\"\nR2 \"Menu\"");
        display.elements[3].frame.x += 8.;
        assert!(!read(&display).contains("03:24:15.703"));
        display.elements[3].frame.x -= 8.;
        display.elements[4].path.push_str("/AXLink");
        assert!(!read(&display).contains("03:24:15.703"));
        assert!(!read(&fixture(&[&["$1", "25"]])).contains("$125"));
        assert!(!read(&fixture(&[&["03:", "24:", "15.", "703"]])).contains("03:24:15.703"));
    }

    #[test]
    fn a_clock_attached_to_the_selected_name_does_not_hide_a_session_change() {
        let mut a = fixture(&[&["North(00:01)"]]);
        let choice = &mut a.elements[1];
        choice.role = "AXRadioButton".into();
        choice.path = "AXWindow/AXWebArea/AXRadioButton".into();
        choice.value = Some("1".into());
        let mut b = a.clone();
        b.elements[1].label = "North(00:02)".into();
        assert!(!workspace_conflict(&a, &b));
        b.elements[1].label = "South(00:02)".into();
        assert!(workspace_conflict(&a, &b));
    }

    #[test]
    fn only_a_replaced_visible_selection_conflicts_with_a_receipt() {
        for (role, value) in [
            ("AXButton", "true"),
            ("AXCheckBox", "1"),
            ("AXRadioButton", "1"),
            ("AXLink", "current"),
            ("AXPopUpButton", "North"),
        ] {
            let mut a = fixture(&[&["North 00:01", "South", "Other"], &["Waiting"]]);
            for e in &mut a.elements[1..=3] {
                e.role = role.into();
                e.path = format!("AXWindow/AXWebArea/{role}");
            }
            a.elements[1].value = Some(value.into());
            a.elements[3].value = Some(
                if role == "AXPopUpButton" {
                    "Side"
                } else {
                    value
                }
                .into(),
            );
            let mut b = a.clone();
            b.elements[1].label = "North 00:02".into();
            b.elements[2].label = "New option".into();
            b.elements[4].label = "Finished".into();
            assert!(!workspace_conflict(&a, &b), "{role}");
            b.elements[1].value = None;
            assert!(!workspace_conflict(&a, &b), "{role}");
            b.elements[2].value = Some(
                if role == "AXPopUpButton" {
                    "South"
                } else {
                    value
                }
                .into(),
            );
            assert!(workspace_conflict(&a, &b), "{role}");
            b.elements[2].path = format!("AXWindow/AXWebArea/AXDialog/{role}");
            assert!(!workspace_conflict(&a, &b), "{role}");
            b.elements[2].path = format!("AXWindow/AXWebArea/AXWebArea/{role}");
            assert!(!workspace_conflict(&a, &b), "{role}");
        }
    }

    #[test]
    fn advancing_elapsed_time_is_verified_without_accepting_arbitrary_number_changes() {
        let old = "R1 \"00:00.000\"";
        let seen = "R1 \"00:03.080\"";
        let fresh = "R1 \"00:04.010\"";
        assert!(check(old, seen, fresh, "R1", false));
        assert_eq!(
            elapsed_receipt(old, seen, fresh, "R1").as_deref(),
            Some("It’s running. I saw the time advance from 00:03.080 to 00:04.010.")
        );
        assert!(elapsed_receipt(old, seen, seen, "R1").is_none());
        assert!(elapsed_receipt(old, seen, fresh, "R2").is_none());
        assert!(!check(old, fresh, seen, "R1", false));
        assert!(!check(seen, seen, fresh, "R1", false));
        assert!(!check("R1 \"1\"", "R1 \"2\"", "R1 \"3\"", "R1", false));
    }
}
