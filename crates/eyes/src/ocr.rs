//! OCR boxes as pseudo-elements, for windows whose accessibility tree is empty.

use wingsuit_proto::messages::TextBox;
use wingsuit_proto::screen::Element;

pub fn elements_from_ocr(boxes: &[TextBox]) -> Vec<Element> {
    boxes
        .iter()
        .enumerate()
        .map(|(i, b)| Element {
            idx: i as u32,
            token: format!("ocr:{i}"),
            role: "AXStaticText".into(),
            label: b.text.clone(),
            value: None,
            frame: b.frame,
            enabled: true,
            focused: false,
            path: "ocr".into(),
            secure: false,
        })
        .collect()
}
