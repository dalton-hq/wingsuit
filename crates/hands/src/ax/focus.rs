//! Restore a missing focus flag from the owning application's AXFocusedUIElement.
use super::*;
use wingsuit_proto::screen::{Element, WindowSnapshot};

/// A short auxiliary read. Reuse the per-message timeouts and total budget of
/// viewport reads, including any wait to start on the blocking pool.
pub(crate) async fn restore(snap: &mut WindowSnapshot, win: WindowRef) {
    if win.pid <= 0
        || win.window_id == 0
        || win != snap.info.win
        || snap.elements.iter().any(|e| e.focused)
        || !snap.elements.iter().any(eligible)
    {
        return;
    }
    let deadline = Instant::now() + viewport::BUDGET;
    let task = tokio::task::spawn_blocking(move || read(win, deadline));
    if let Ok(Ok(Some((role, frame)))) = tokio::time::timeout(viewport::BUDGET, task).await {
        mark(snap, win, &role, frame);
    }
}

fn eligible(e: &Element) -> bool {
    matches!(
        e.role.as_str(),
        "AXTextArea" | "AXTextField" | "AXSearchField" | "AXComboBox"
    ) && e.enabled
        && !e.secure
        && !e.token.is_empty()
        && e.frame.w > 0.
        && e.frame.h > 0.
}

fn mark(snap: &mut WindowSnapshot, win: WindowRef, role: &str, frame: Rect) {
    if win != snap.info.win || snap.elements.iter().any(|e| e.focused) {
        return;
    }
    // Count even disabled and secure twins. If either might be focused,
    // nothing here identifies the editable one as the keyboard target.
    let mut matches = snap
        .elements
        .iter_mut()
        .filter(|e| e.role == role && text_range::same_frame(e.frame, frame));
    if let Some(field) = matches.next()
        && matches.next().is_none()
        && eligible(field)
    {
        field.focused = true;
    }
}

fn owner(read: &viewport::Read, element: &Cf) -> Option<i32> {
    read.prepare(element)?;
    let mut pid = 0;
    // SAFETY: prepare checked the type of the live AX element. pid is a valid pid_t output.
    (unsafe { AXUIElementGetPid(element.0, &mut pid) } == AX_SUCCESS).then_some(pid)
}

/// Query just this app's focused element and its window, never the field's
/// contents, label, siblings, or the app's list of windows.
fn read(win: WindowRef, deadline: Instant) -> Option<(String, Rect)> {
    let read = viewport::Read(deadline);
    let app = AxMenus::new(win.pid, viewport::BUDGET).ok()?;
    let field = read.get(&app.app, "AXFocusedUIElement")?;
    if owner(&read, &field)? != win.pid {
        return None;
    }
    let window = read.get(&field, "AXWindow")?;
    if owner(&read, &window)? != win.pid || window_id(&window)? != win.window_id {
        return None;
    }
    let role = read.text(&field, "AXRole")?;
    read.prepare(&field)?;
    if let Some(subrole) = attr(&field, "AXSubrole").ok()?
        && borrowed_string(subrole.0)? == "AXSecureTextField"
    {
        return None;
    }
    if !borrowed_bool(read.get(&field, "AXEnabled")?.0)? {
        return None;
    }
    let frame = read.frame(&field)?;
    (frame.w > 0. && frame.h > 0. && Instant::now() <= deadline).then_some((role, frame))
}

/// Whether the app of `win` has the keyboard focus in a password field.
/// Reads the focused element's role and subrole only, never its contents or name.
pub(crate) fn secure(win: WindowRef, deadline: Instant) -> Option<bool> {
    let read = viewport::Read(deadline);
    let app = AxMenus::new(win.pid, viewport::BUDGET).ok()?;
    let field = read.get(&app.app, "AXFocusedUIElement")?;
    // Focus in another app tells nothing about this one.
    if owner(&read, &field)? != win.pid {
        return None;
    }
    let role = read.text(&field, "AXRole")?;
    read.prepare(&field)?;
    // No subrole is an answer. A failed read is not.
    let subrole = match attr(&field, "AXSubrole").ok()? {
        Some(subrole) => Some(borrowed_string(subrole.0)?),
        None => None,
    };
    let secure = settled(&role, subrole.as_deref())?;
    // A password field counts in any window of the app, a sheet too: the keys go there.
    if !secure {
        let window = read.get(&field, "AXWindow")?;
        if owner(&read, &window)? != win.pid || window_id(&window)? != win.window_id {
            return None;
        }
    }
    Some(secure)
}

/// What the role and subrole of the focused element settle: a password field, or a control that takes no text.
/// A plain text field may be a PIN box by its name, and a page or a group may only hold the field with the focus: neither is settled.
fn settled(role: &str, subrole: Option<&str>) -> Option<bool> {
    // Controls that take no typed text.
    const NO_TEXT: [&str; 9] = [
        "AXButton",
        "AXCheckBox",
        "AXLink",
        "AXList",
        "AXOutline",
        "AXPopUpButton",
        "AXRadioButton",
        "AXSlider",
        "AXTable",
    ];
    // macOS marks a password field by its role or its subrole.
    if role == "AXSecureTextField" || subrole == Some("AXSecureTextField") {
        return Some(true);
    }
    NO_TEXT.contains(&role).then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const WINDOW: WindowRef = WindowRef {
        pid: 3,
        window_id: 8,
    };
    const FIELD: Rect = Rect {
        x: -441.5,
        y: 301.,
        w: 230.,
        h: 88.,
    };

    fn editor() -> WindowSnapshot {
        crate::cua::parse_window_state(&json!({
            "pid": WINDOW.pid, "window_id": WINDOW.window_id,
            "elements": [
                {"element_index": 0, "role":"AXWindow", "frame":{"x":-800, "y":30, "w":800, "h":500}},
                {"element_index": 1, "parent_index":0, "role":"AXWebArea"},
                {"element_index": 2, "parent_index":1, "element_token":"field", "role":"AXTextArea",
                 "frame":{"x":-442, "y":301, "w":230, "h":88}}
            ]
        })).unwrap()
    }

    /// The focused element's answer and the snapshot's `secure` flag never disagree.
    #[test]
    fn a_settled_focus_agrees_with_the_snapshot() {
        for (role, subrole, name, settles) in [
            ("AXTextField", Some("AXSecureTextField"), "", Some(true)),
            ("AXTextField", None, "Card CVC", None),
            ("AXTextArea", None, "Body", None),
            ("AXComboBox", None, "PIN code", None),
            ("AXButton", None, "Show password", Some(false)),
            ("AXOutline", Some("AXSourceList"), "Mailboxes", Some(false)),
        ] {
            let mut read = json!({
                "pid": WINDOW.pid, "window_id": WINDOW.window_id,
                "elements": [{"element_index": 0, "role": role, "label": name}]
            });
            if let Some(subrole) = subrole {
                read["elements"][0]["subrole"] = json!(subrole);
            }
            let snap = crate::cua::parse_window_state(&read).unwrap();
            let answer = settled(role, subrole);
            assert_eq!(answer, settles, "{role} {name}");
            assert!(answer.is_none_or(|secure| secure == snap.elements[0].secure));
        }
    }

    /// An app that does not tell its focused field names what holds it.
    #[test]
    fn focus_on_a_holder_of_fields_settles_nothing() {
        for role in ["AXWebArea", "AXGroup", "AXWindow", "AXScrollArea", ""] {
            assert_eq!(settled(role, None), None, "{role}");
        }
        assert_eq!(settled("AXSecureTextField", None), Some(true));
    }

    #[test]
    fn a_window_with_no_reported_focus_can_identify_its_editor_by_geometry() {
        let mut snap = editor();
        let mut want = snap.clone();
        want.elements[2].focused = true;
        mark(&mut snap, WINDOW, "AXTextArea", FIELD);
        assert_eq!(snap, want);
    }

    #[test]
    fn uncertain_or_unsafe_focus_is_never_inferred() {
        let untouched = |mut snap: WindowSnapshot, win, role, frame| {
            let original = snap.clone();
            mark(&mut snap, win, role, frame);
            assert_eq!(snap, original);
        };
        untouched(
            editor(),
            WindowRef { pid: 7, ..WINDOW },
            "AXTextArea",
            FIELD,
        );
        untouched(
            editor(),
            WindowRef {
                window_id: 7,
                ..WINDOW
            },
            "AXTextArea",
            FIELD,
        );
        untouched(editor(), WINDOW, "AXTextField", FIELD);
        untouched(editor(), WINDOW, "AXTextArea", Rect { x: -450., ..FIELD });
        let mut snap = editor();
        snap.elements[0].focused = true;
        untouched(snap, WINDOW, "AXTextArea", FIELD);
        let mut snap = editor();
        snap.elements[2].secure = true;
        untouched(snap, WINDOW, "AXTextArea", FIELD);
        let mut snap = editor();
        snap.elements[2].enabled = false;
        untouched(snap, WINDOW, "AXTextArea", FIELD);
        let mut snap = editor();
        snap.elements[2].token.clear();
        untouched(snap, WINDOW, "AXTextArea", FIELD);
        let mut snap = editor();
        let mut twin = snap.elements[2].clone();
        twin.secure = true;
        snap.elements.push(twin);
        untouched(snap, WINDOW, "AXTextArea", FIELD);
    }
}
