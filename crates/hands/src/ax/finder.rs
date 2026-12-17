//! A bounded Finder list view. Only actual, visible filename controls
//! supply file references. Neither a title nor a group label names a file.
use super::*;
use crate::driver::FinderFile;

use super::viewport::Read;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Header,
    Member,
    File,
}

fn complete(rows: &[Row], visible: usize) -> bool {
    if rows.len() != visible {
        return false;
    }
    let (files, kind) = match rows {
        [Row::Header, members @ ..] => (members, Row::Member),
        _ => (rows, Row::File),
    };
    (1..=12).contains(&files.len()) && files.iter().all(|r| *r == kind)
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementGetAttributeValueCount(
        element: CFTypeRef,
        attribute: CFTypeRef,
        count: *mut CFIndex,
    ) -> AXError;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFURLGetTypeID() -> CFTypeID;
    fn CFURLGetString(url: CFTypeRef) -> CFTypeRef;
    fn CFURLCreateFilePathURL(
        allocator: CFTypeRef,
        url: CFTypeRef,
        error: *mut CFTypeRef,
    ) -> CFTypeRef;
}

fn file_url(url: &Cf) -> Option<String> {
    // SAFETY: both URL objects stay owned during conversion. Resolve the
    // Finder file reference directly, never parse its opaque numeric ID.
    unsafe {
        if CFGetTypeID(url.0) != CFURLGetTypeID()
            || !borrowed_string(CFURLGetString(url.0))?.starts_with("file:///")
        {
            return None;
        }
        let path = Cf::owned(CFURLCreateFilePathURL(
            std::ptr::null(),
            url.0,
            std::ptr::null_mut(),
        ))?;
        borrowed_string(CFURLGetString(path.0))
    }
}

fn same(a: &Cf, b: &Cf) -> bool {
    // SAFETY: both references are retained for this call.
    unsafe { CFEqual(a.0, b.0) }
}

fn child(read: &Read, parent: &Cf, role: &str) -> Option<Cf> {
    let mut found = read
        .children(parent)?
        .into_iter()
        .filter(|(r, _)| r == role);
    let (_, only) = found.next()?;
    found.next().is_none().then_some(only)
}

fn rows(read: &Read, list: &Cf) -> Option<Vec<Cf>> {
    // Bound the count first. Never request a large outline and truncate it.
    read.prepare(list)?;
    let attribute = Cf::string("AXRows");
    let mut count = 0;
    // SAFETY: live references and a writable CFIndex for the duration.
    let code = unsafe { AXUIElementGetAttributeValueCount(list.0, attribute.0, &mut count) };
    if code != AX_SUCCESS || !(1..=13).contains(&count) {
        return None;
    }
    let all = read.elements(list, "AXRows")?;
    let visible = read.elements(list, "AXVisibleRows")?;
    (all.len() == count as usize
        && visible.len() == all.len()
        && all.iter().zip(visible).all(|(a, b)| same(a, &b)))
    .then_some(all)
}

pub(crate) fn visible_files(win: &WindowInfo, timeout: Duration) -> Option<Vec<FinderFile>> {
    let read = Read(Instant::now() + Duration::from_millis(850));
    let window = finder_window(win, timeout).ok()?;
    if attr(&window, "AXDocument").ok()?.is_some() {
        return None;
    }
    // The nested split holds content. The first split also has a sidebar
    // outline. A sidebar, tree of arbitrary descendants or search results
    // must never supply a filename.
    let outer = child(&read, &window, "AXSplitGroup")?;
    let content = child(&read, &outer, "AXSplitGroup")?;
    let area = child(&read, &content, "AXScrollArea")?;
    let list = child(&read, &area, "AXOutline")?;
    if read.text(&list, "AXIdentifier")? != "ListView"
        || !same(&read.get(&list, "AXWindow")?, &window)
    {
        return None;
    }
    let items = rows(&read, &list)?;
    let mut layout = vec![];
    let mut files = vec![];
    for (i, row) in items.iter().enumerate() {
        if read.text(row, "AXRole")? != "AXRow" || read.text(row, "AXSubrole")? != "AXOutlineRow" {
            return None;
        }
        let level = borrowed_i64(read.get(row, "AXDisclosureLevel")?.0)?;
        let expanded = borrowed_bool(read.get(row, "AXDisclosing")?.0)?;
        let parent = attr(row, "AXDisclosedByRow").ok()?;
        let cells = read.elements(row, "AXChildren")?;
        let name = cells.first()?;
        if read.text(name, "AXRole")? != "AXCell" {
            return None;
        }
        let controls = read.children(name)?;
        // A single expanded, non-file grouping header is presentation only.
        if i == 0
            && level == 0
            && expanded
            && parent.is_none()
            && cells.len() == 1
            && !controls.is_empty()
            && controls
                .iter()
                .all(|(r, _)| matches!(r.as_str(), "AXStaticText" | "AXImage"))
        {
            layout.push(Row::Header);
            continue;
        }
        layout.push(match (level, expanded, parent) {
            (0, false, None) => Row::File,
            (1, false, Some(parent)) if i > 0 && same(&parent, items.first()?) => Row::Member,
            _ => return None,
        });
        let mut fields = controls.iter().filter(|(r, _)| r == "AXTextField");
        let (_, field) = fields.next()?;
        if fields.next().is_some() || !same(&read.get(field, "AXWindow")?, &window) {
            return None;
        }
        let filename = read.text(field, "AXFilename")?;
        if filename.is_empty()
            || filename != read.text(field, "AXValue")?
            || !filename.to_ascii_lowercase().ends_with(".txt")
        {
            return None;
        }
        let url = file_url(&read.get(field, "AXURL")?)?;
        files.push(FinderFile { filename, url });
    }
    let current = rows(&read, &list)?;
    (complete(&layout, current.len())
        && items.iter().zip(current).all(|(a, b)| same(a, &b))
        && same_finder_window(&window, win)
        && attr(&window, "AXDocument").ok()?.is_none())
    .then_some(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_complete_flat_list_or_one_fully_expanded_presentation_group() {
        use Row::*;
        assert!(complete(&[File, File], 2));
        assert!(complete(&[Header, Member, Member], 3));
        for rows in [
            &[][..],
            &[Header],
            &[Member],
            &[Header, File],
            &[File, Member],
            &[Header, Member, Header, Member],
            &[Header, Header],
            &[File; 13],
        ] {
            assert!(!complete(rows, rows.len()));
        }
        assert!(!complete(&[File, File], 1));
        assert!(!complete(&[Header, Member, Member], 2));
    }
}
