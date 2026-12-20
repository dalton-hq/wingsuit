//! Tables and lists as the driver tells them: Chromium and Safari tell a web table's cells
//! once in its rows, again in its columns and its headings once more, none of them with a name.

use super::*;

fn web_table() -> WindowSnapshot {
    let told = serde_json::from_str(include_str!("web_table.json")).unwrap();
    cua::parse_window_state(&told).unwrap()
}

fn said<'a>(snap: &'a WindowSnapshot, role: &str) -> Vec<&'a str> {
    let of = snap.elements.iter().filter(|e| e.role == role);
    of.map(|e| e.label.as_str()).collect()
}

/// Live 2026-12-20: two rows for rye loaves read as one, and 49 nameless rows and cells were
/// offered for a table of five rows by four.
#[test]
fn a_web_table_is_told_once_row_by_row() {
    let snap = web_table();
    assert_eq!(
        said(&snap, "AXStaticText"),
        [
            "Bakery orders",
            "Customer",
            "Item",
            "Count",
            "Ada Moss",
            "Rye loaf",
            "3",
            "Ben Frost",
            "Croissant",
            "12",
            "Cleo Park",
            "Seeded roll",
            "24",
            "Dan Wills",
            "Rye loaf",
            "1",
        ]
    );
    assert_eq!(said(&snap, "AXButton").len(), 4);
}

#[test]
fn a_cell_without_a_name_is_named_by_its_words() {
    let snap = web_table();
    let cells = said(&snap, "AXCell");
    assert_eq!(cells.len(), 20);
    assert_eq!(
        cells[..8],
        [
            "Customer", "Item", "Count", "", "Ada Moss", "Rye loaf", "3", ""
        ]
    );
    // A row is its cells: it gets no name of its own.
    assert_eq!(said(&snap, "AXRow"), [""; 5]);
}

/// A sidebar's row holds its name right in it. What a field for a secret holds names nothing.
#[test]
fn a_row_without_cells_is_named_by_its_words() {
    let told = json!({
        "pid": 5, "window_id": 6, "app_name": "Files", "window_title": "Files",
        "elements": [
            {"role":"AXWindow","element_index":0},
            {"role":"AXOutline","element_index":1,"parent_index":0},
            {"role":"AXRow","element_index":2,"parent_index":1},
            {"role":"AXTextField","element_index":3,"parent_index":2,"value":"Downloads"},
            {"role":"AXRow","element_index":4,"parent_index":1,"label":"Own name"},
            {"role":"AXStaticText","element_index":5,"parent_index":4,"value":"Other words"},
            {"role":"AXRow","element_index":6,"parent_index":1},
            {"role":"AXTextField","element_index":7,"parent_index":6,"label":"Password","value":"4711"},
        ],
    });
    let snap = cua::parse_window_state(&told).unwrap();
    assert_eq!(said(&snap, "AXRow"), ["Downloads", "Own name", "Password"]);
}

/// The same words in two places of a table are two things, and so is what is only in a column.
#[test]
fn only_what_a_row_already_told_is_left_out() {
    let cell = |i: u32, parent: u32, y: f64| {
        json!({"role":"AXStaticText","element_index":i,"parent_index":parent,"label":"Paid",
               "frame":{"x":10.,"y":y,"w":40.,"h":20.}})
    };
    let told = json!({
        "pid": 5, "window_id": 6, "app_name": "Bills", "window_title": "Bills",
        "elements": [
            {"role":"AXWindow","element_index":0},
            {"role":"AXTable","element_index":1,"parent_index":0},
            {"role":"AXRow","element_index":2,"parent_index":1},
            cell(3, 2, 100.),
            {"role":"AXRow","element_index":4,"parent_index":1},
            cell(5, 4, 130.),
            {"role":"AXColumn","element_index":6,"parent_index":1},
            cell(7, 6, 100.), cell(8, 6, 130.), cell(9, 6, 160.),
            cell(10, 0, 100.),
        ],
    });
    let snap = cua::parse_window_state(&told).unwrap();
    let idx: Vec<u32> = snap
        .elements
        .iter()
        .filter(|e| e.role == "AXStaticText")
        .map(|e| e.idx)
        .collect();
    assert_eq!(idx, [3, 5, 9, 10]);
}
