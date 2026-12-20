//! A page's pieces of text put together the way they stand on it. Chromium gives a page's text
//! with nothing between one block and the next, so a table's "12" and "30" read as "1230".
//! Its pieces, each with its place and what holds it, tell where a line or a cell ends.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use super::Rect;

/// Between the cells of a row.
const CELLS: &str = " | ";
/// How far apart two pieces of one word may be drawn, and how flat a piece is that the browser
/// puts on the edge of its window because it is scrolled away.
const TOUCHING: f64 = 2.0;
const AWAY: f64 = 2.0;

/// One piece of a page's text, in the page's order.
pub(super) struct Piece<N> {
    pub(super) node: N,
    pub(super) text: String,
    /// A control says all that is in it: the pieces inside it are its name again.
    pub(super) control: bool,
    pub(super) parent: Option<N>,
    pub(super) frame: Option<Rect>,
}

/// What holds pieces.
pub(super) struct Holder<N> {
    pub(super) role: String,
    /// Part of a line of text, like a link or a raised number.
    pub(super) inline: bool,
    /// Which column a cell is in, from 0.
    pub(super) column: Option<usize>,
    pub(super) parent: Option<N>,
}

/// Where a piece belongs.
#[derive(Clone)]
struct Home<N> {
    /// What holds the line of text it is in: above every link around it.
    block: Option<N>,
    cell: Option<N>,
    column: usize,
    row: Option<N>,
    in_control: bool,
}

impl<N> Home<N> {
    const NOWHERE: Self = Self {
        block: None,
        cell: None,
        column: 0,
        row: None,
        in_control: false,
    };
}

/// The text of `pieces`, laid out. `holder` looks up what a node is, and is asked once for
/// each; with `None` from it (out of time, or gone) there is no text.
pub(super) fn laid_out<N: Clone + Eq + Hash>(
    pieces: impl IntoIterator<Item = Option<Piece<N>>>,
    mut holder: impl FnMut(&N) -> Option<Holder<N>>,
) -> Option<String> {
    let mut holders: HashMap<N, Holder<N>> = HashMap::new();
    let mut homes: HashMap<N, Home<N>> = HashMap::new();
    let mut controls: HashSet<N> = HashSet::new();
    let mut out = String::new();
    let mut last: Option<(Home<N>, Option<Rect>)> = None;
    for piece in pieces {
        let piece = piece?;
        let home = match &piece.parent {
            None => Home::NOWHERE,
            Some(parent) => {
                if !homes.contains_key(parent) {
                    let home = home_of(parent, &controls, &mut holders, &mut holder)?;
                    homes.insert(parent.clone(), home);
                }
                homes[parent].clone()
            }
        };
        if home.in_control || piece.text.is_empty() {
            continue;
        }
        if piece.control {
            controls.insert(piece.node.clone());
        }
        let first_in_row = |home: &Home<N>| CELLS.repeat(home.column);
        match &last {
            None => out.push_str(&first_in_row(&home)),
            Some((before, _)) if home.row.is_some() && before.row == home.row => {
                if before.cell != home.cell {
                    let on = home.column.saturating_sub(before.column).max(1);
                    out.push_str(&CELLS.repeat(on));
                } else if before.block != home.block {
                    out.push(' ');
                } else {
                    out.push_str(between(&out, &last, &piece));
                }
            }
            Some((before, _)) if before.row == home.row && before.block == home.block => {
                out.push_str(between(&out, &last, &piece));
            }
            Some(_) => {
                out.push('\n');
                out.push_str(&first_in_row(&home));
            }
        }
        out.push_str(&piece.text);
        last = Some((home, piece.frame));
    }
    Some(out)
}

/// What comes between `piece` and the text before it in the same block. Blocks without a role
/// are not told, so two words here can be one line or two boxes side by side: their places
/// tell which.
fn between<N>(out: &str, last: &Option<(Home<N>, Option<Rect>)>, piece: &Piece<N>) -> &'static str {
    let (Some(end), Some(start)) = (out.chars().next_back(), piece.text.chars().next()) else {
        return "";
    };
    // No line starts with what closes one.
    if end.is_whitespace() || start.is_whitespace() || ",.;:!?)]".contains(start) {
        return "";
    }
    let one_word = end.is_alphanumeric() && start.is_alphanumeric();
    let unknown = if one_word { " " } else { "" };
    let (Some((_, Some(a))), Some(b)) = (last, &piece.frame) else {
        return unknown;
    };
    let gap = b.x - (a.x + a.w);
    if a.h <= AWAY || b.h <= AWAY {
        return if gap.abs() <= TOUCHING { unknown } else { "\n" };
    }
    if a.y >= b.y + b.h || b.y >= a.y + a.h {
        return "\n";
    }
    // Two boxes stand apart by more than a word's space. What follows a piece of several lines
    // starts inside its box.
    if gap > a.h.min(b.h) {
        return CELLS;
    }
    // Drawn as one word: touching, and as tall.
    if gap.abs() <= TOUCHING && (a.h - b.h).abs() <= TOUCHING {
        return "";
    }
    unknown
}

fn home_of<N: Clone + Eq + Hash>(
    parent: &N,
    controls: &HashSet<N>,
    holders: &mut HashMap<N, Holder<N>>,
    look_up: &mut impl FnMut(&N) -> Option<Holder<N>>,
) -> Option<Home<N>> {
    let mut home = Home::NOWHERE;
    let mut at = Some(parent.clone());
    // A cycle in cached parents makes no further calls to the time-limited AX reader.
    let mut depth = 0;
    while let Some(node) = at {
        depth += 1;
        if depth > 256 {
            return None;
        }
        if !holders.contains_key(&node) {
            let found = look_up(&node)?;
            holders.insert(node.clone(), found);
        }
        let holder = &holders[&node];
        home.in_control |= controls.contains(&node);
        if holder.inline {
            home.block = None;
        } else if home.block.is_none() {
            home.block = Some(node.clone());
        }
        match holder.role.as_str() {
            "AXCell" if home.cell.is_none() => {
                home.cell = Some(node.clone());
                home.column = holder.column.unwrap_or(0);
                // A bogus AX range must not turn into an unbounded string of separators.
                if home.column > 1024 {
                    return None;
                }
            }
            "AXRow" => {
                home.row = Some(node.clone());
                break;
            }
            "AXWebArea" => break,
            _ => {}
        }
        at = holder.parent.clone();
    }
    if home.row.is_none() {
        (home.cell, home.column) = (None, 0);
    }
    Some(home)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page of nodes by number: 0 is the document.
    #[derive(Default)]
    struct Page {
        holders: HashMap<u32, (String, bool, Option<usize>, u32)>,
        pieces: Vec<Piece<u32>>,
    }

    impl Page {
        fn holds(mut self, node: u32, role: &str, parent: u32) -> Self {
            let inline = role == "AXLink";
            self.holders
                .insert(node, (role.into(), inline, None, parent));
            self
        }
        fn cell(mut self, node: u32, column: usize, row: u32) -> Self {
            self.holders
                .insert(node, ("AXCell".into(), false, Some(column), row));
            self
        }
        fn says(self, text: &str, parent: u32) -> Self {
            self.says_at(text, parent, None)
        }
        fn says_at(mut self, text: &str, parent: u32, frame: Option<[f64; 4]>) -> Self {
            self.pieces.push(Piece {
                node: 1000 + self.pieces.len() as u32,
                text: text.into(),
                control: false,
                parent: Some(parent),
                frame: frame.map(|[x, y, w, h]| Rect { x, y, w, h }),
            });
            self
        }
        fn button(mut self, node: u32, name: &str, parent: u32) -> Self {
            self = self.holds(node, "AXButton", parent).says(name, parent);
            let piece = self.pieces.last_mut().unwrap();
            (piece.node, piece.control) = (node, true);
            self
        }
        fn text(self) -> String {
            let holders = self.holders;
            laid_out(self.pieces.into_iter().map(Some), |n| {
                let document = ("AXWebArea".into(), false, None, 0);
                let (role, inline, column, parent) = if *n == 0 {
                    document
                } else {
                    holders[n].clone()
                };
                Some(Holder {
                    role,
                    inline,
                    column,
                    parent: (*n != 0).then_some(parent),
                })
            })
            .unwrap()
        }
    }

    /// Live 2026-12-20: Chromium told these rows as "201912302020￼41".
    #[test]
    fn a_table_keeps_its_rows_and_its_empty_cells() {
        let mut page = Page::default().holds(1, "AXTable", 0);
        let mut node = 10;
        for row in [
            ["Year", "Pairs", "Chicks"],
            ["2019", "12", "30"],
            ["2020", "", "41"],
        ] {
            let r = node;
            page = page.holds(r, "AXRow", 1);
            for (c, word) in row.into_iter().enumerate() {
                node += 1;
                page = page.cell(node, c, r);
                if !word.is_empty() {
                    page = page.says(word, node);
                }
            }
            node += 1;
        }
        // A cell of two paragraphs, after an empty first one.
        page = page.holds(50, "AXRow", 1).cell(51, 1, 50);
        page = page.holds(52, "AXGroup", 51).says("15", 52);
        page = page.holds(53, "AXGroup", 51).says("(late)", 53);
        let text = page.holds(60, "AXGroup", 0).says("After it", 60).text();
        assert_eq!(
            text,
            "Year | Pairs | Chicks\n2019 | 12 | 30\n2020 |  | 41\n | 15 (late)\nAfter it"
        );
    }

    #[test]
    fn a_line_with_links_in_it_stays_one_line() {
        let text = Page::default()
            .holds(1, "AXHeading", 0)
            .says("Gulls", 1)
            .holds(2, "AXGroup", 0)
            .says("The ", 2)
            .holds(3, "AXLink", 2)
            .says_at("grey gull", 3, Some([40., 10., 60., 18.]))
            .says_at("s nest", 2, Some([100., 10., 40., 18.]))
            .says("[4]", 2)
            .holds(4, "AXGroup", 0)
            .says("Next", 4)
            .text();
        assert_eq!(text, "Gulls\nThe grey gulls nest[4]\nNext");
    }

    /// A citation's brackets are groups in a link. A card is a link around its lines.
    #[test]
    fn what_a_link_holds_is_part_of_the_line_around_it() {
        let text = Page::default()
            .holds(1, "AXGroup", 0)
            .says_at("in 2025.", 1, Some([10., 700., 50., 1.]))
            .holds(2, "AXLink", 1)
            .holds(3, "AXGroup", 2)
            .says_at("[", 3, Some([59., 700., 5., 1.]))
            .says_at("1", 2, Some([63., 700., 8., 1.]))
            .holds(4, "AXGroup", 2)
            .says_at("]", 4, Some([70., 700., 4., 1.]))
            .holds(5, "AXLink", 0)
            .holds(6, "AXGroup", 5)
            .says_at("Red lamp", 6, Some([10., 100., 60., 18.]))
            .holds(7, "AXGroup", 5)
            .says_at("19 left", 7, Some([10., 122., 50., 18.]))
            .text();
        assert_eq!(text, "in 2025.[1]\nRed lamp\n19 left");
    }

    /// Boxes have no role of their own: only their places tell them apart.
    #[test]
    fn values_in_boxes_side_by_side_are_not_one_number() {
        let text = Page::default()
            .says_at("Users", 0, Some([10., 10., 40., 18.]))
            .says_at("1,234", 0, Some([200., 10., 40., 18.]))
            .says_at("56", 0, Some([400., 10., 20., 18.]))
            .says_at("Sales", 0, Some([10., 40., 40., 18.]))
            // A price with its cents drawn smaller, then words that touch.
            .says_at("$", 0, Some([200., 40., 10., 18.]))
            .says_at("19", 0, Some([210., 40., 20., 18.]))
            .says_at("99", 0, Some([230., 40., 10., 9.]))
            // Scrolled away: on the window's edge, a point high.
            .says_at("78", 0, Some([10., 600., 20., 1.]))
            .says_at("90", 0, Some([30., 600., 20., 1.]))
            .says_at("12", 0, Some([200., 600., 20., 1.]))
            .text();
        assert_eq!(text, "Users | 1,234 | 56\nSales | $19 99\n78 90\n12");
    }

    /// Live 2026-12-20: "China | , with both", where a link ends a few points before the comma.
    /// A piece of several lines has what follows it inside its box.
    #[test]
    fn a_sentence_is_not_cut_where_a_link_or_a_long_piece_ends() {
        let text = Page::default()
            .says_at("China", 0, Some([100., 10., 40., 18.]))
            .says_at(", with both", 0, Some([144., 10., 300., 58.]))
            .says_at("[4]", 0, Some([90., 50., 16., 14.]))
            .says_at("78", 0, Some([125., 50., 16., 18.]))
            .text();
        assert_eq!(text, "China, with both[4] | 78");
        // Scrolled away, a link of two lines: its box says nothing about where it ends.
        let text = Page::default()
            .says_at("the United Kingdom", 0, Some([10., 600., 300., 1.]))
            .says_at(", are counted", 0, Some([60., 600., 300., 1.]))
            .text();
        assert_eq!(text, "the United Kingdom, are counted");
    }

    #[test]
    fn a_button_says_its_name_once() {
        let text = Page::default()
            .button(5, "Save all", 0)
            .says("Save", 5)
            .says(" all", 5)
            .holds(6, "AXGroup", 0)
            .says("Done", 6)
            .text();
        assert_eq!(text, "Save all\nDone");
    }

    #[test]
    fn invalid_parent_cycles_and_column_indices_stop_the_read() {
        let page = Page::default().holds(1, "AXGroup", 1).says("Loop", 1);
        let cycle = |_: &u32| {
            Some(Holder {
                role: "AXGroup".into(),
                inline: false,
                column: None,
                parent: Some(1),
            })
        };
        assert_eq!(laid_out(page.pieces.into_iter().map(Some), cycle), None);
        let mut bad_cell = |_: &u32| {
            Some(Holder {
                role: "AXCell".into(),
                inline: false,
                column: Some(usize::MAX),
                parent: None,
            })
        };
        assert!(home_of(&1, &HashSet::new(), &mut HashMap::new(), &mut bad_cell).is_none());
    }

    #[test]
    fn without_all_of_the_page_there_is_no_text() {
        let lost = |_: &u32| None::<Holder<u32>>;
        let page = Page::default().says("Half", 3);
        assert_eq!(laid_out(page.pieces.into_iter().map(Some), lost), None);
        assert_eq!(laid_out([None::<Piece<u32>>], lost), None);
    }
}
