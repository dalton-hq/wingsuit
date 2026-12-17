//! Hit testing is for identity only. Never post a pointer event or press an
//! ancestor of the hit. Re-prove the native element and page at commit.
use super::*;
use crate::driver::{WebButtonLayer, web_contains};

struct Target<'a> {
    win: &'a WindowInfo,
    address: &'a str,
    layer: Option<&'a WebButtonLayer>,
    label: &'a str,
    frame: Rect,
}

struct Observed<T> {
    button: T,
    layer: Option<(T, WebButtonLayer)>,
    root: T,
    window: T,
    roles: Vec<String>,
    title: Option<String>,
    description: Option<String>,
    enabled: bool,
    bounds: Rect,
    address: String,
    web_frame: Rect,
    owner: WindowRef,
    enclosing: WindowRef,
    window_title: String,
    window_frame: Rect,
    minimized: bool,
}

fn stale() -> DriverError {
    DriverError::StaleElement("web button".into())
}

impl Target<'_> {
    fn valid(&self) -> bool {
        crate::driver::web_window(self.win)
            && crate::driver::browser_url(self.address)
            && !self.label.trim().is_empty()
            && !self.label.chars().any(char::is_control)
            && web_contains(self.win.frame, self.frame)
            && self.layer.is_none_or(|layer| {
                layer.permits(self.address, self.win.frame, self.label, self.frame)
            })
    }

    fn matches<T>(&self, found: &Observed<T>) -> bool {
        let [button, document, ancestors @ .., window] = found.roles.as_slice() else {
            return false;
        };
        // Only the layer-specific capability allows a second document.
        // A deeper frame or a link ancestor is never a dismissal surface.
        let parents = match (self.layer, &found.layer, ancestors) {
            (None, None, rest) => rest,
            (Some(expected), Some((_, layer)), [scroll, group, root, rest @ ..])
                if scroll == "AXScrollArea"
                    && group == "AXGroup"
                    && root == "AXWebArea"
                    && layer == expected
                    && layer.covers_page(found.web_frame, self.win.frame) =>
            {
                rest
            }
            _ => return false,
        };
        let mut names = [found.title.as_deref(), found.description.as_deref()]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .peekable();
        button == "AXButton"
            && document == "AXWebArea"
            && window == "AXWindow"
            && parents.iter().all(|r| {
                matches!(
                    r.as_str(),
                    "AXScrollArea" | "AXGroup" | "AXTabGroup" | "AXSplitGroup"
                )
            })
            && names.peek().is_some()
            && names.all(|s| s == self.label)
            && found.enabled
            && !found.minimized
            && found.bounds == self.frame
            && self.address == found.address
            && web_contains(found.web_frame, self.frame)
            && self.win.win == found.owner
            && self.win.win == found.enclosing
            && self.win.title == found.window_title
            && self.win.frame == found.window_frame
    }
}

fn guarded<T>(
    target: &Target<'_>,
    current: &dyn Fn() -> bool,
    mut read: impl FnMut() -> Option<Observed<T>>,
    same: impl Fn(&T, &T) -> bool,
    press: impl FnOnce(&T) -> Result<ActionOutcome, DriverError>,
) -> Result<ActionOutcome, DriverError> {
    if !target.valid() || !current() {
        return Err(stale());
    }
    let first = read().filter(|hit| target.matches(hit)).ok_or_else(stale)?;
    if !current() {
        return Err(stale());
    }
    let last = read().filter(|hit| target.matches(hit)).ok_or_else(stale)?;
    let same_layer = match (&first.layer, &last.layer) {
        (None, None) => true,
        (Some((a, _)), Some((b, _))) => same(a, b),
        _ => false,
    };
    if !same_layer
        || !same(&first.button, &last.button)
        || !same(&first.root, &last.root)
        || !same(&first.window, &last.window)
        || first.roles != last.roles
        || first.web_frame != last.web_frame
        || !current()
    {
        return Err(stale());
    }
    press(&last.button)
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCopyElementAtPosition(
        app: CFTypeRef,
        x: f32,
        y: f32,
        out: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementGetPid(element: CFTypeRef, pid: *mut i32) -> AXError;
}

fn reference(read: &viewport::Read, window: &Cf) -> Option<WindowRef> {
    read.prepare(window)?;
    let mut pid = 0;
    // SAFETY: a type-checked AX element and writable pid_t for the call.
    (unsafe { AXUIElementGetPid(window.0, &mut pid) } == AX_SUCCESS).then_some(())?;
    Some(WindowRef {
        pid,
        window_id: window_id(window)?,
    })
}

fn checked_string(value: CFTypeRef) -> Option<String> {
    // C string conversion stops at an embedded zero. Never accept a
    // matching prefix of a longer native label, title or URL.
    let text = borrowed_string(value)?;
    // SAFETY: borrowed_string checked this live reference is a CFString.
    let units = usize::try_from(unsafe { CFStringGetLength(value) }).ok()?;
    (text.encode_utf16().count() == units).then_some(text)
}

pub(super) fn document_address(read: &viewport::Read, document: &Cf) -> Option<String> {
    let url = read.get(document, "AXURL")?;
    // SAFETY: retain the CFURL until its borrowed string has been copied.
    unsafe {
        if CFGetTypeID(url.0) != CFURLGetTypeID() {
            return None;
        }
        checked_string(CFURLGetString(url.0))
    }
}

fn observe(read: &viewport::Read, app: &Cf, frame: Rect) -> Option<Observed<Cf>> {
    let (x, y) = frame.center();
    read.prepare(app)?;
    let mut raw = std::ptr::null();
    // SAFETY: the AX application is retained. A successful Copy returns
    // a +1 element. This call performs hit testing without moving the mouse.
    let status = unsafe { AXUIElementCopyElementAtPosition(app.0, x as f32, y as f32, &mut raw) };
    if status != AX_SUCCESS {
        return None;
    }
    let button = Cf::owned(raw)?;
    let role = checked_string(read.get(&button, "AXRole")?.0)?;
    if role != "AXButton" {
        return None;
    }
    let mut root = read.get(&button, "AXParent")?;
    let root_role = checked_string(read.get(&root, "AXRole")?.0)?;
    if root_role != "AXWebArea" {
        return None;
    }
    let mut roles = vec![role, root_role];
    let mut layer = None;
    let mut window = read.get(&root, "AXParent")?;
    loop {
        if roles.len() >= 20 {
            return None;
        }
        let role = checked_string(read.get(&window, "AXRole")?.0)?;
        let done = role == "AXWindow";
        let outer_document = role == "AXWebArea";
        roles.push(role);
        if done {
            break;
        }
        let next = read.get(&window, "AXParent")?;
        if outer_document {
            if layer.is_some() {
                return None;
            }
            let binding = WebButtonLayer {
                address: document_address(read, &root)?,
                frame: read.frame(&root)?,
            };
            layer = Some((root, binding));
            root = window;
        }
        window = next;
    }
    let optional_text = |key: &str| {
        read.prepare(&button)?;
        match attr(&button, key).ok()? {
            Some(s) => Some(Some(checked_string(s.0)?)),
            None => Some(None),
        }
    };
    Some(Observed {
        enclosing: reference(read, &window)?,
        owner: reference(read, &read.get(&button, "AXWindow")?)?,
        window_title: checked_string(read.get(&window, "AXTitle")?.0)?,
        window_frame: read.frame(&window)?,
        minimized: borrowed_bool(read.get(&window, "AXMinimized")?.0)?,
        web_frame: read.frame(&root)?,
        address: document_address(read, &root)?,
        title: optional_text("AXTitle")?,
        description: optional_text("AXDescription")?,
        bounds: read.frame(&button)?,
        enabled: borrowed_bool(read.get(&button, "AXEnabled")?.0)?,
        roles,
        button,
        layer,
        root,
        window,
    })
}

pub(crate) fn press(
    win: &WindowInfo,
    address: &str,
    layer: Option<&WebButtonLayer>,
    label: &str,
    frame: Rect,
    deadline: Instant,
    current: &dyn Fn() -> bool,
) -> Result<ActionOutcome, DriverError> {
    let target = Target {
        win,
        address,
        layer,
        label,
        frame,
    };
    if !target.valid() || !current() || Instant::now() >= deadline {
        return Err(stale());
    }
    let app = AxMenus::new(win.win.pid, Duration::from_millis(50))?;
    let read = viewport::Read(deadline);
    let action = Cf::string("AXPress");
    // SAFETY: both AX references are owned throughout the comparison.
    let same = |a: &Cf, b: &Cf| unsafe { CFEqual(a.0, b.0) };
    guarded(
        &target,
        current,
        || observe(&read, &app.app, frame),
        same,
        |button| {
            read.prepare(button).ok_or_else(stale)?;
            set_timeout(button, Duration::from_millis(250));
            if Instant::now() >= deadline || !current() {
                return Err(stale());
            }
            // SAFETY: press the exact verified AXButton, still retained. No
            // coordinate event, focus change or fallback is permitted.
            let code = unsafe { AXUIElementPerformAction(button.0, action.0) };
            if code != AX_SUCCESS {
                return Err(ax_error(code, "AXPress"));
            }
            Ok(ActionOutcome {
                ok: true,
                background: true,
                effect: Effect::Unverifiable,
                detail: "pressed web button".into(),
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn native_label_must_not_be_a_truncated_prefix() {
        let label = Cf::string("Fermer 🚪");
        assert_eq!(checked_string(label.0).as_deref(), Some("Fermer 🚪"));
        let longer = Cf::string("Dismiss dialog\0 and continue");
        assert_eq!(checked_string(longer.0), None);
    }

    fn window() -> WindowInfo {
        WindowInfo {
            win: WindowRef {
                pid: 888,
                window_id: 17,
            },
            app_name: "Safari".into(),
            bundle_id: "com.apple.Safari".into(),
            title: "Sample article".into(),
            focused: false,
            on_screen: true,
            frame: Rect {
                x: -500.,
                y: 30.,
                w: 1000.,
                h: 800.,
            },
        }
    }
    fn target(win: &WindowInfo) -> Target<'_> {
        Target {
            win,
            address: "https://example.org/article/?k=1",
            layer: None,
            label: "Dismiss dialog",
            frame: Rect {
                x: -51.,
                y: 230.,
                w: 32.,
                h: 32.,
            },
        }
    }
    fn observation() -> Observed<u8> {
        let win = window();
        let expected = target(&win);
        Observed {
            button: 1,
            layer: None,
            root: 2,
            window: 3,
            roles: [
                "AXButton",
                "AXWebArea",
                "AXScrollArea",
                "AXGroup",
                "AXTabGroup",
                "AXSplitGroup",
                "AXWindow",
            ]
            .map(str::to_owned)
            .to_vec(),
            title: Some(expected.label.into()),
            description: Some(expected.label.into()),
            enabled: true,
            bounds: expected.frame,
            address: expected.address.into(),
            web_frame: Rect {
                x: -500.,
                y: 134.,
                w: 1000.,
                h: 696.,
            },
            owner: win.win,
            enclosing: win.win,
            window_title: win.title,
            window_frame: win.frame,
            minimized: false,
        }
    }

    fn layer() -> WebButtonLayer {
        WebButtonLayer {
            address: "https://example.org/article/".into(),
            frame: observation().web_frame,
        }
    }

    fn layer_target<'a>(win: &'a WindowInfo, layer: &'a WebButtonLayer) -> Target<'a> {
        Target {
            address: "https://example.org/article/#overlay",
            label: "Close ad",
            layer: Some(layer),
            ..target(win)
        }
    }

    fn layer_observation() -> Observed<u8> {
        let mut hit = observation();
        let win = window();
        let binding = layer();
        let expected = layer_target(&win, &binding);
        hit.roles.splice(
            2..2,
            ["AXScrollArea", "AXGroup", "AXWebArea"].map(str::to_owned),
        );
        hit.title = Some(expected.label.into());
        hit.description = Some(expected.label.into());
        hit.address = expected.address.into();
        hit.layer = Some((4, binding));
        hit.web_frame.h *= 3.;
        hit
    }

    #[test]
    fn an_overlay_requires_distinct_authority_and_two_matching_hits_on_its_button() {
        let win = window();
        let binding = layer();
        let expected = layer_target(&win, &binding);
        let root_only = Target {
            layer: None,
            ..expected
        };
        assert!(!root_only.matches(&layer_observation()));
        let mut root = observation();
        root.title = Some(expected.label.into());
        root.description = root.title.clone();
        root.address = expected.address.into();
        assert!(root_only.matches(&root));
        assert!(!expected.matches(&root));
        let reads = Cell::new(0);
        let result = guarded(
            &expected,
            &|| true,
            || {
                reads.set(reads.get() + 1);
                Some(layer_observation())
            },
            u8::eq,
            |button| {
                assert_eq!(reads.get(), 2);
                assert_eq!(*button, 1);
                Ok(ActionOutcome {
                    ok: true,
                    background: true,
                    effect: Effect::Unverifiable,
                    detail: String::new(),
                })
            },
        );
        assert!(result.unwrap().background);
    }

    #[test]
    fn no_press_after_an_overlay_or_document_changes() {
        let corruptions: &[fn(&mut Observed<u8>)] = &[
            |o| o.layer = None,
            |o| o.layer.as_mut().unwrap().0 += 1,
            |o| o.layer.as_mut().unwrap().1.address.push_str("other"),
            |o| o.layer.as_mut().unwrap().1.frame.y += 1.,
            |o| o.address = layer().address,
            |o| o.web_frame.x += 1.,
            |o| o.web_frame.h -= 1.,
            |o| o.button += 1,
            |o| o.root += 1,
            |o| o.window += 1,
            |o| o.owner.pid += 1,
            |o| o.enclosing.window_id += 1,
            |o| o.bounds.x += 1.,
            |o| o.minimized = true,
            |o| o.enabled = false,
            |o| o.description = Some("Open".into()),
            |o| o.title = Some("Close ad and visit".into()),
            |o| o.roles[0] = "AXLink".into(),
            |o| o.roles[1] = "AXGroup".into(),
            |o| o.roles[2] = "AXLink".into(),
            |o| o.roles.insert(4, "AXWebArea".into()),
            |o| o.roles.insert(6, "AXWebArea".into()),
        ];
        for (i, alter) in corruptions.iter().enumerate() {
            let mut reads = 0;
            let result = guarded(
                &layer_target(&window(), &layer()),
                &|| true,
                || {
                    reads += 1;
                    let mut hit = layer_observation();
                    if reads == 2 {
                        alter(&mut hit);
                    }
                    Some(hit)
                },
                u8::eq,
                |_| panic!("pressed altered layer {i}"),
            );
            assert_eq!(reads, 2);
            assert!(result.is_err(), "{i}");
            assert!(!format!("{result:?}").contains("example.org"));
        }
    }

    #[test]
    fn the_layer_capability_rejects_arbitrary_labels_origins_and_small_frames() {
        let win = window();
        let binding = layer();
        let mut t = layer_target(&win, &binding);
        assert!(t.valid());
        for label in ["Close", "Open", "Continue", "Close ad now", "Close ad\0"] {
            t.label = label;
            assert!(!t.valid(), "{label}");
        }
        t.label = "Close advertisement";
        assert!(t.valid());
        for address in [
            "http://example.org/frame",
            "https://example.org:4100/frame",
            "https://example.org.example.com/frame",
            "https://example.org@unexpected.org/frame",
            "https://example.org/frame?key=value",
            "https://example.org/frame#fragment",
            "https://example.org/article/#overlay",
        ] {
            let altered = WebButtonLayer {
                address: address.into(),
                ..layer()
            };
            assert!(!layer_target(&win, &altered).valid());
        }
        let small = WebButtonLayer {
            frame: t.frame,
            ..layer()
        };
        assert!(!layer_target(&win, &small).valid());
    }
    #[test]
    fn a_verified_background_element_is_pressed_once_after_two_reads() {
        let reads = Cell::new(0);
        let pressed = Cell::new(0);
        let action = guarded(
            &target(&window()),
            &|| true,
            || {
                reads.set(reads.get() + 1);
                Some(observation())
            },
            u8::eq,
            |id| {
                assert_eq!(reads.get(), 2);
                assert_eq!(*id, 1);
                pressed.set(pressed.get() + 1);
                Ok(ActionOutcome {
                    ok: true,
                    background: true,
                    effect: Effect::Unverifiable,
                    detail: String::new(),
                })
            },
        );
        assert!(action.unwrap().background);
        assert_eq!(pressed.get(), 1);
    }
    #[test]
    fn changes_and_link_or_child_frame_hits_never_press_any_element() {
        let corruptions: &[fn(&mut Observed<u8>)] = &[
            |o| o.roles[0] = "AXLink".into(),
            |o| o.roles.insert(1, "AXLink".into()),
            |o| o.roles.insert(2, "AXWebArea".into()),
            |o| o.roles.insert(1, "AXGroup".into()),
            |o| o.roles.insert(2, "AXToolbar".into()),
            |o| o.roles.clear(),
            |o| o.owner.window_id += 1,
            |o| o.enclosing.pid += 1,
            |o| o.window_title.push('!'),
            |o| o.minimized = true,
            |o| o.enabled = false,
            |o| o.address.push_str("#elsewhere"),
            |o| o.address = "https://example.org/article/?k=2".into(),
            |o| o.title = Some("other".into()),
            |o| o.description = Some("open".into()),
            |o| {
                o.title = None;
                o.description = None;
            },
            |o| o.bounds.x += 1.,
            |o| o.window_frame.y += 1.,
            |o| o.web_frame.h = 10.,
            |o| o.button += 1,
            |o| o.root += 1,
            |o| o.window += 1,
        ];
        for (n, alter) in corruptions.iter().enumerate() {
            let mut calls = 0;
            let result = guarded(
                &target(&window()),
                &|| true,
                || {
                    calls += 1;
                    let mut hit = observation();
                    if calls == 2 {
                        alter(&mut hit);
                    }
                    Some(hit)
                },
                u8::eq,
                |_| panic!("pressed divergent target {n}"),
            );
            assert!(result.is_err(), "{n}");
            assert!(!format!("{result:?}").contains("article"));
        }
    }
    #[test]
    fn cancellation_at_commit_does_not_send_the_press() {
        let active = Cell::new(true);
        let mut reads = 0;
        let result = guarded(
            &target(&window()),
            &|| active.get(),
            || {
                reads += 1;
                if reads == 2 {
                    active.set(false);
                }
                Some(observation())
            },
            u8::eq,
            |_| panic!("pressed after cancellation"),
        );
        assert_eq!(reads, 2);
        assert!(result.is_err());
    }
}
