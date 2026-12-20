//! What a table's rows say, out of a driver's element rows. A web table is told cell by cell in
//! its rows, again in its columns, and its headings once more; its cells have no names, only
//! words inside them. A sidebar's rows are nameless the same way.

use std::collections::HashSet;

use super::*;

/// Roles whose rows are told again, column by column.
const TABLES: [&str; 2] = ["AXTable", "AXOutline"];
/// What a person presses or fills in. Its words name it, not the cell around it.
const CONTROLS: [&str; 13] = [
    "AXLink",
    "AXButton",
    "AXCheckBox",
    "AXRadioButton",
    "AXPopUpButton",
    "AXMenuButton",
    "AXComboBox",
    "AXTextField",
    "AXTextArea",
    "AXSearchField",
    "AXSlider",
    "AXIncrementor",
    "AXTab",
];

/// What to change in a driver's element rows, by their place in the list.
#[derive(Default)]
pub(super) struct Told {
    /// Copies of what a row of the same table already told.
    pub(super) repeats: HashSet<usize>,
    /// Names for the nameless: a cell's own words, or those of a row that has no cells.
    pub(super) names: HashMap<usize, String>,
}

/// One element row with what is needed of it.
struct Node<'a> {
    role: &'a str,
    label: String,
    value: Option<String>,
    parent: Option<usize>,
    raw: &'a Value,
}

/// Reads `raw`, the driver's element rows. A secret's value names nothing.
pub(super) fn told(raw: &[Value]) -> Told {
    let places: HashMap<i64, usize> = raw
        .iter()
        .enumerate()
        .filter_map(|(i, e)| Some((e.get("element_index")?.as_i64()?, i)))
        .collect();
    let nodes: Vec<Node> = raw
        .iter()
        .enumerate()
        .map(|(i, e)| Node {
            role: e.get("role").and_then(Value::as_str).unwrap_or(""),
            label: element_label(e),
            value: element_value(e.get("value")).filter(|_| !is_password(e) && !named_secret(e)),
            // A parent comes before what is in it: nothing here goes round in circles.
            parent: e
                .get("parent_index")
                .and_then(Value::as_i64)
                .and_then(|p| places.get(&p).copied())
                .filter(|p| *p < i),
            raw: e,
        })
        .collect();
    if !nodes
        .iter()
        .any(|n| n.role == "AXRow" || n.role == "AXCell")
    {
        return Told::default();
    }
    Told {
        repeats: repeats(&nodes),
        names: names(&nodes),
    }
}

/// The places above `i`, nearest first.
fn above<'a>(nodes: &'a [Node], i: usize) -> impl Iterator<Item = usize> + 'a {
    std::iter::successors(nodes[i].parent, |p| nodes[*p].parent)
}

fn repeats(nodes: &[Node]) -> HashSet<usize> {
    // The table and whether it is in one of its rows.
    let home = |i: usize| {
        let mut in_row = false;
        for p in above(nodes, i) {
            if TABLES.contains(&nodes[p].role) {
                return Some((p, in_row));
            }
            in_row |= nodes[p].role == "AXRow";
        }
        None
    };
    let key = |table: usize, n: &Node| {
        let frame = n.raw.get("frame").map(Value::to_string);
        (
            table,
            n.role.to_owned(),
            n.label.clone(),
            n.value.clone(),
            frame,
        )
    };
    let mut in_rows = HashSet::new();
    let mut elsewhere = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        match home(i) {
            Some((table, true)) => {
                in_rows.insert(key(table, n));
            }
            Some((table, false)) if n.role != "AXRow" => elsewhere.push((i, key(table, n))),
            _ => {}
        }
    }
    elsewhere
        .into_iter()
        .filter(|(_, key)| in_rows.contains(key))
        .map(|(i, _)| i)
        .collect()
}

fn names(nodes: &[Node]) -> HashMap<usize, String> {
    let nameless = |n: &Node| n.label.trim().is_empty() && n.value.is_none();
    let with_cells: HashSet<usize> = (0..nodes.len())
        .filter(|&i| nodes[i].role == "AXCell")
        .flat_map(|i| above(nodes, i))
        .collect();
    let mut words: HashMap<usize, Vec<&str>> = HashMap::new();
    for (i, n) in nodes.iter().enumerate() {
        // A row's own name can be a field: a file's, which can be renamed there.
        let field = n.role == "AXTextField";
        if n.role != "AXStaticText" && !field {
            continue;
        }
        let said = n.value.as_deref().unwrap_or(&n.label).trim();
        if said.is_empty() {
            continue;
        }
        for p in above(nodes, i) {
            let holder = &nodes[p];
            if CONTROLS.contains(&holder.role) || TABLES.contains(&holder.role) {
                break;
            }
            let names = match holder.role {
                "AXCell" => !field,
                "AXRow" => !with_cells.contains(&p),
                _ => continue,
            };
            if names && nameless(holder) {
                words.entry(p).or_default().push(said);
            }
            break;
        }
    }
    words
        .into_iter()
        .map(|(i, words)| (i, words.join(" ")))
        .collect()
}
