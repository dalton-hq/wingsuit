//! A browser does not always publish AXDocument or AXURL on the window. Follow
//! only its structural containers to one document root. Never descend into the
//! document, browser chrome or tab strip, or inspect their text.
use super::*;

fn document<T>(window: &T, children: impl Fn(&T) -> Option<Vec<(String, T)>>) -> Option<T> {
    let mut owner = None;
    let mut scroll = false;
    for _ in 0..8 {
        let items = children(owner.as_ref().unwrap_or(window))?;
        let mut branch = None;
        for (role, child) in items {
            match role.as_str() {
                "AXSheet" | "AXDialog" | "AXPopover" => return None,
                "AXGroup" | "AXSplitGroup" | "AXTabGroup" | "AXScrollArea" | "AXWebArea" => {}
                _ => continue,
            }
            if branch.replace((role, child)).is_some() {
                return None;
            }
        }
        let (role, next) = branch?;
        if role == "AXWebArea" {
            return scroll.then_some(next);
        }
        scroll |= role == "AXScrollArea";
        owner = Some(next);
    }
    None
}

/// The address of the one web document a window's containers lead to, in any browser.
pub(super) fn document_address(read: &viewport::Read, window: &Cf) -> Option<String> {
    let root = document(window, |element| read.children(element))?;
    address(read, &root)
}

fn checked_string(value: CFTypeRef) -> Option<String> {
    // C string conversion stops at an embedded zero. Never accept a
    // matching prefix of a longer native label, title or URL.
    let text = borrowed_string(value)?;
    // SAFETY: borrowed_string checked this live reference is a CFString.
    let units = usize::try_from(unsafe { CFStringGetLength(value) }).ok()?;
    (text.encode_utf16().count() == units).then_some(text)
}

pub(super) fn address(read: &viewport::Read, document: &Cf) -> Option<String> {
    let url = read.get(document, "AXURL")?;
    // SAFETY: retain the CFURL until its borrowed string has been copied.
    unsafe {
        if CFGetTypeID(url.0) != CFURLGetTypeID() {
            return None;
        }
        checked_string(CFURLGetString(url.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_the_active_root_without_inspecting_tabs_or_web_content() {
        let root = document(&0, |i| match i {
            0 => Some(vec![
                ("AXSplitGroup".into(), 1),
                ("AXToolbar".into(), 20),
                ("AXOpaqueProviderGroup".into(), 21),
                ("AXButton".into(), 22),
            ]),
            1 => Some(vec![("AXTabGroup".into(), 2)]),
            2 | 3 => Some(vec![("AXGroup".into(), i + 1)]),
            4 => Some(vec![("AXScrollArea".into(), 5)]),
            5 => Some(vec![("AXWebArea".into(), 6)]),
            _ => panic!("inspected a tab, toolbar or page content"),
        });
        assert_eq!(root, Some(6));
    }

    #[test]
    fn ambiguous_split_sheet_unreadable_branch_or_cycle_has_no_address() {
        for role in [
            "AXSheet",
            "AXDialog",
            "AXGroup",
            "AXWebArea",
            "AXSplitGroup",
        ] {
            assert_eq!(
                document(&0, |i| match i {
                    0 => Some(vec![("AXScrollArea".into(), 1)]),
                    1 => Some(vec![(role.into(), 2), ("AXWebArea".into(), 3)]),
                    _ => unreachable!(),
                }),
                None
            );
        }
        assert_eq!(document(&0, |_| None), None);
        assert_eq!(document(&0, |_| Some(vec![("AXWebArea".into(), 1)])), None);
        assert_eq!(document(&0, |_| Some(vec![("AXGroup".into(), 0)])), None);
    }
}
