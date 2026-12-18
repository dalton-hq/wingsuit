//! OCR boxes as pseudo-elements, for windows whose accessibility tree is empty.

use wingsuit_proto::messages::TextBox;
use wingsuit_proto::screen::Element;

/// The `path` of every OCR pseudo-element: no accessibility element has it.
pub const OCR_PATH: &str = "ocr";

/// The role OCR pseudo-elements carry.
pub const OCR_ROLE: &str = "AXStaticText";

/// Whether `el` is text the OCR read, not an accessibility element.
pub fn is_ocr(el: &Element) -> bool {
    el.path == OCR_PATH
}

pub fn elements_from_ocr(boxes: &[TextBox]) -> Vec<Element> {
    boxes
        .iter()
        .enumerate()
        .map(|(i, b)| Element {
            selected: false,
            idx: i as u32,
            token: format!("ocr:{i}"),
            role: OCR_ROLE.into(),
            label: b.text.clone(),
            value: None,
            frame: b.frame,
            enabled: true,
            focused: false,
            path: OCR_PATH.into(),
            secure: false,
        })
        .collect()
}
