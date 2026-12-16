//! Windows whose accessibility tree says too little: few actionable elements, or an app known
//! to describe itself poorly (Chromium and Electron apps). Their steps read the pixels early:
//! the OCR's text joins the candidates, and an unsure pick goes straight to vision.

use wingsuit_proto::messages::TextBox;
use wingsuit_proto::screen::WindowSnapshot;

use crate::candidates::actionable;
use crate::ocr::elements_from_ocr;

/// Fewer actionable elements than this, and a window is sparse (pinned).
pub const SPARSE_BELOW: usize = 25;

/// Apps whose accessibility trees are known to be thin: Chromium and Electron apps. The one
/// list (bundle ids, lowercase).
pub const POOR_AX_APPS: [&str; 16] = [
    "com.spotify.client",
    "com.tinyspeck.slackmacgap",
    "com.hnc.discord",
    "com.microsoft.vscode",
    "com.microsoft.vscodeinsiders",
    "com.todesktop.230313mzl4w4u92",
    "notion.id",
    "com.figma.desktop",
    "md.obsidian",
    "com.linear",
    "net.whatsapp.whatsapp",
    "com.microsoft.teams2",
    "us.zoom.xos",
    "com.github.githubclient",
    "com.electron.dockerdesktop",
    "com.anthropic.claudefordesktop",
];

/// Whether `bundle_id` is an app with a poor accessibility tree ([`POOR_AX_APPS`], any case).
pub fn poor_ax(bundle_id: &str) -> bool {
    let id = bundle_id.to_ascii_lowercase();
    POOR_AX_APPS.contains(&id.as_str())
}

/// How many of the window's elements a step could act on.
pub fn actionable_count(snap: &WindowSnapshot) -> usize {
    snap.elements.iter().filter(|e| actionable(e)).count()
}

/// Whether the snapshot says too little: fewer than [`SPARSE_BELOW`] actionable elements, or an
/// app on [`POOR_AX_APPS`].
pub fn is_sparse(snap: &WindowSnapshot) -> bool {
    actionable_count(snap) < SPARSE_BELOW || poor_ax(&snap.info.bundle_id)
}

/// The window's elements with the OCR's lines after them, as one snapshot to list candidates
/// from. The OCR lines are numbered after the tree's last `idx`; a line that only repeats an
/// actionable element's label is dropped (the element is the better target). The result is
/// for candidates only: the check after an action diffs the driver's own snapshot.
pub fn merge_ocr(snap: &WindowSnapshot, boxes: &[TextBox]) -> WindowSnapshot {
    let next = snap.elements.iter().map(|e| e.idx + 1).max().unwrap_or(0);
    let named: Vec<String> = snap
        .elements
        .iter()
        .filter(|e| actionable(e))
        .map(|e| e.label.trim().to_lowercase())
        .collect();
    let mut elements = snap.elements.clone();
    elements.extend(
        elements_from_ocr(boxes)
            .into_iter()
            .filter(|e| !named.contains(&e.label.trim().to_lowercase()))
            .map(|mut e| {
                e.idx += next;
                e.token = format!("ocr:{}", e.idx);
                e
            }),
    );
    WindowSnapshot {
        info: snap.info.clone(),
        elements,
        t_ns: snap.t_ns,
    }
}
