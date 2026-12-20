//! What a window says, line by line: an element's words, or a table row with its cells in
//! their places. A tree often says the same thing more than once (a heading and the text in
//! it), in the same place; the same words in another place are another thing to read.

use super::*;

/// Between the cells of a row.
const CELLS: &str = " | ";

/// One line of what a window says.
#[derive(Debug)]
pub(super) struct Line {
    pub(super) text: String,
    /// Where it stands.
    pub(super) frame: Rect,
}

/// The lines of `snap`, in its order. `numbers` are the elements a step can act on, by their
/// index: their own words stand in the elements list, and in a row they are told as `[n]`.
pub(super) fn lines(snap: &WindowSnapshot, numbers: &HashMap<u32, u32>) -> Vec<Line> {
    let all = &snap.elements;
    let mut out: Vec<Line> = Vec::new();
    let mut said: HashMap<String, Vec<Rect>> = HashMap::new();
    let mut i = 0;
    while let Some(el) = all.get(i) {
        let inside = within(&all[i..]);
        // A row with rows in it is a frame around a table, not a line of one.
        if el.role == "AXRow" && !inside.iter().any(|e| e.role == "AXRow") {
            i += 1 + inside.len();
            if let Some((line, words)) = row(el, inside, numbers) {
                for (word, at) in words {
                    said.entry(word).or_default().push(at);
                }
                out.push(line);
            }
            continue;
        }
        i += 1;
        if numbers.contains_key(&el.idx) {
            continue;
        }
        let Some(text) = reading::said_by(el) else {
            continue;
        };
        let at = said.entry(text.clone()).or_default();
        if at.iter().any(|other| same_spot(other, &el.frame)) {
            continue;
        }
        at.push(el.frame);
        out.push(Line {
            text,
            frame: el.frame,
        });
    }
    out
}

/// The elements in `from[0]`, as the tree lists them: right after it.
fn within(from: &[Element]) -> &[Element] {
    let inside = format!("{}/", from[0].path);
    let end = from[1..]
        .iter()
        .take_while(|e| e.path.starts_with(&inside))
        .count();
    &from[1..=end]
}

/// Whether two elements with the same words are one thing on screen: most of the smaller one
/// lies on the other. One without a place can't be told apart.
fn same_spot(a: &Rect, b: &Rect) -> bool {
    let smaller = a.area().min(b.area());
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    smaller <= 0. || (w > 0. && h > 0. && w * h * 2. > smaller)
}

/// Words and where they stand.
type Said = Vec<(String, Rect)>;

/// A row as one line, and the words it says. `None` when it says nothing the elements list
/// doesn't.
fn row(el: &Element, inside: &[Element], numbers: &HashMap<u32, u32>) -> Option<(Line, Said)> {
    let depth = |e: &Element| e.path.matches('/').count();
    let mut cells: Vec<(Vec<String>, Said)> = Vec::new();
    let mut rest = inside;
    while let Some(cell) = rest.first() {
        let held = match depth(cell) == depth(el) + 1 {
            true => within(rest).len(),
            false => 0,
        };
        cells.push(self::cell(&rest[..=held], numbers));
        rest = &rest[held + 1..];
    }
    let mut words: Said = cells.iter().flat_map(|(_, said)| said.clone()).collect();
    if words.is_empty() {
        // Only the row itself says anything.
        let own = reading::said_by(el).filter(|_| !numbers.contains_key(&el.idx))?;
        words.push((own.clone(), el.frame));
        cells = vec![(vec![own], Vec::new())];
    }
    let listed = |e: &Element| numbers.contains_key(&e.idx);
    let full = cells.iter().filter(|(parts, _)| !parts.is_empty()).count();
    let news = std::iter::once(el)
        .chain(inside)
        .any(|e| !listed(e) && reading::said_by(e).is_some());
    if full < 2 && !news {
        return None;
    }
    let mut text: Vec<String> = cells
        .into_iter()
        .map(|(parts, _)| parts.join(" "))
        .collect();
    while text.last().is_some_and(String::is_empty) {
        text.pop();
    }
    let at: Vec<Rect> = words.iter().map(|(_, at)| *at).collect();
    let line = Line {
        text: text.join(CELLS),
        frame: show::union(&at).unwrap_or(el.frame),
    };
    Some((line, words))
}

/// What a cell says, `[n]` for what can be acted on in it, and its words alone.
fn cell(cell: &[Element], numbers: &HashMap<u32, u32>) -> (Vec<String>, Said) {
    let (mut parts, mut said) = (Vec::new(), Said::new());
    // A cell's own name is its words again.
    let mut tell = |e: &Element, parts: &mut Vec<String>| {
        if let Some(text) = reading::said_by(e)
            && !said
                .iter()
                .any(|(other, at)| *other == text && same_spot(at, &e.frame))
        {
            parts.push(text.clone());
            said.push((text, e.frame));
        }
    };
    for e in cell {
        match numbers.get(&e.idx) {
            _ if e.role == "AXCell" => {}
            Some(n) => parts.push(format!("[{n}]")),
            None => tell(e, &mut parts),
        }
    }
    if parts.is_empty() {
        for e in cell.iter().filter(|e| e.role == "AXCell") {
            tell(e, &mut parts);
        }
    }
    (parts, said)
}
