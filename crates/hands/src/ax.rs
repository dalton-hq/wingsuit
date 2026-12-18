//! The macOS Accessibility (AX) API, just enough to read and press an app's menu-bar commands.
//!
//! Raw `extern "C"` to ApplicationServices and CoreFoundation. Every call here blocks: run it on
//! a blocking thread. Only the raise helpers can present one explicitly requested window.
//! No call moves the cursor or prompts (`AXIsProcessTrustedWithOptions` with prompt is
//! never used; only the silent `AXIsProcessTrusted`).

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::time::{Duration, Instant};

use wingsuit_proto::screen::{Rect, WindowInfo, WindowRef};

use crate::driver::{ActionOutcome, Effect, FormatRoute};
use crate::error::DriverError;
use crate::menu::{self, ItemInfo, MenuRead, MenuSource};

pub(crate) mod activation;
pub(crate) mod finder;
mod location;
mod reveal;
pub(crate) mod text_range;
pub(crate) mod viewport;
pub(crate) mod web_button;

type CFTypeRef = *const c_void;
type CFIndex = isize;
type CFTypeID = usize;
type AXError = i32;

const UTF8: u32 = 0x0800_0100;
const NUMBER_SINT64: CFIndex = 4;
const NUMBER_DOUBLE: CFIndex = 13;
const AX_VALUE_CGPOINT: u32 = 1;
const AX_VALUE_CGSIZE: u32 = 2;
const AX_VALUE_CF_RANGE: u32 = 4;
/// The shortest wait given to one AX message near the end of a read's budget.
const MIN_WAIT: Duration = Duration::from_millis(20);

const AX_SUCCESS: AXError = 0;
const AX_ERROR_INVALID_UI_ELEMENT: AXError = -25202;
const AX_ERROR_CANNOT_COMPLETE: AXError = -25204;
const AX_ERROR_ATTRIBUTE_UNSUPPORTED: AXError = -25205;
const AX_ERROR_API_DISABLED: AXError = -25211;
const AX_ERROR_NO_VALUE: AXError = -25212;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct CGSize {
    w: f64,
    h: f64,
}

#[repr(C)]
#[derive(Default)]
struct CFRange {
    location: CFIndex,
    length: CFIndex,
}

#[repr(C)]
struct Opaque {
    _p: [u8; 0],
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXFontTextAttribute: CFTypeRef;
    static kAXFontSizeKey: CFTypeRef;
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementCopyAttributeValue(
        el: CFTypeRef,
        attr: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementCopyMultipleAttributeValues(
        el: CFTypeRef,
        attrs: CFTypeRef,
        options: u32,
        out: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementCopyParameterizedAttributeValue(
        el: CFTypeRef,
        attr: CFTypeRef,
        parameter: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementPerformAction(el: CFTypeRef, action: CFTypeRef) -> AXError;
    fn AXUIElementIsAttributeSettable(el: CFTypeRef, attr: CFTypeRef, out: *mut u8) -> AXError;
    fn AXUIElementSetAttributeValue(el: CFTypeRef, attr: CFTypeRef, value: CFTypeRef) -> AXError;
    fn AXUIElementSetMessagingTimeout(el: CFTypeRef, seconds: f32) -> AXError;
    fn AXValueGetTypeID() -> CFTypeID;
    fn AXValueCreate(kind: u32, value: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: Opaque;
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> bool;
    fn CFStringGetTypeID() -> CFTypeID;
    fn CFURLGetTypeID() -> CFTypeID;
    fn CFURLGetString(url: CFTypeRef) -> CFTypeRef;
    fn CFAttributedStringGetTypeID() -> CFTypeID;
    fn CFAttributedStringGetString(value: CFTypeRef) -> CFTypeRef;
    fn CFAttributedStringGetAttribute(
        value: CFTypeRef,
        index: CFIndex,
        name: CFTypeRef,
        effective_range: *mut CFRange,
    ) -> CFTypeRef;
    fn CFDictionaryGetTypeID() -> CFTypeID;
    fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFBooleanGetTypeID() -> CFTypeID;
    fn CFNumberGetTypeID() -> CFTypeID;
    fn CFArrayGetTypeID() -> CFTypeID;
    fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        len: CFIndex,
        encoding: u32,
        external: bool,
    ) -> CFTypeRef;
    fn CFStringGetLength(s: CFTypeRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(len: CFIndex, encoding: u32) -> CFIndex;
    fn CFStringGetCString(s: CFTypeRef, buf: *mut u8, size: CFIndex, encoding: u32) -> bool;
    fn CFBooleanGetValue(b: CFTypeRef) -> bool;
    fn CFNumberGetValue(n: CFTypeRef, kind: CFIndex, out: *mut c_void) -> bool;
    fn CFArrayCreate(
        alloc: CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        callbacks: *const Opaque,
    ) -> CFTypeRef;
    fn CFArrayGetCount(a: CFTypeRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: CFIndex) -> CFTypeRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGWindowLayer: CFTypeRef;
    static kCGWindowOwnerPID: CFTypeRef;
    static kCGWindowNumber: CFTypeRef;
    fn CGWindowListCopyWindowInfo(options: u32, relative_to: u32) -> CFTypeRef;
    fn CGSessionCopyCurrentDictionary() -> CFTypeRef;
    fn CGEventCreate(source: CFTypeRef) -> CFTypeRef;
    fn CGEventGetLocation(event: CFTypeRef) -> CGPoint;
    fn CGWarpMouseCursorPosition(point: CGPoint) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(connected: u8) -> i32;
}

/// Whether this login session's screen is locked: nothing reaches any app until the person
/// unlocks it. Needs no permission. False when the session can't be read.
pub fn screen_locked() -> bool {
    // SAFETY: a Copy result (+1) owned by `Cf`; the value is borrowed from it and type-checked.
    unsafe {
        let Some(session) = Cf::owned(CGSessionCopyCurrentDictionary()) else {
            return false;
        };
        let key = Cf::string("CGSSessionScreenIsLocked");
        let value = CFDictionaryGetValue(session.0, key.0);
        !value.is_null() && CFGetTypeID(value) == CFBooleanGetTypeID() && CFBooleanGetValue(value)
    }
}

/// Where the pointer is now, in global points (top-left origin).
pub fn pointer() -> Option<(f64, f64)> {
    // SAFETY: a null source is allowed; the event is a +1 reference released by `Cf`.
    let event = Cf::owned(unsafe { CGEventCreate(std::ptr::null()) })?;
    // SAFETY: `event` is a live CGEvent.
    let at = unsafe { CGEventGetLocation(event.0) };
    Some((at.x, at.y))
}

/// Puts the pointer back at `to` after a click lent the user's mouse, only while it is still
/// where the click left it (`clicked`): a user who moved it meanwhile keeps it where they put it.
pub fn give_pointer_back(to: (f64, f64), clicked: (f64, f64)) {
    let Some(now) = pointer() else { return };
    if (now.0 - clicked.0).abs() > 2. || (now.1 - clicked.1).abs() > 2. {
        return;
    }
    // SAFETY: plain CoreGraphics calls on values. Re-associating ends the short freeze a warp
    // leaves on the pointer.
    unsafe {
        CGWarpMouseCursorPosition(CGPoint { x: to.0, y: to.1 });
        CGAssociateMouseAndMouseCursorPosition(1);
    }
}

/// An owned CoreFoundation reference, released on drop.
pub struct Cf(CFTypeRef);

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `Cf` only ever holds a +1 reference it owns.
            unsafe { CFRelease(self.0) }
        }
    }
}

impl Cf {
    /// Takes ownership of a +1 reference (a Create or Copy result). `None` when null.
    fn owned(r: CFTypeRef) -> Option<Self> {
        (!r.is_null()).then_some(Self(r))
    }

    /// Retains a borrowed reference (an array element).
    fn retained(r: CFTypeRef) -> Option<Self> {
        // SAFETY: `r` is a live CF object borrowed from a container we hold.
        (!r.is_null()).then(|| Self(unsafe { CFRetain(r) }))
    }

    fn string(s: &str) -> Self {
        // SAFETY: the bytes are valid UTF-8 for the call's duration.
        Self(unsafe {
            CFStringCreateWithBytes(
                std::ptr::null(),
                s.as_ptr(),
                s.len() as CFIndex,
                UTF8,
                false,
            )
        })
    }
}

fn borrowed_string(r: CFTypeRef) -> Option<String> {
    // SAFETY: type-checked before use; the buffer is sized for the encoding's maximum.
    unsafe {
        if r.is_null() || CFGetTypeID(r) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(r);
        let size = CFStringGetMaximumSizeForEncoding(len, UTF8) + 1;
        let mut buf = vec![0u8; usize::try_from(size).ok()?];
        if !CFStringGetCString(r, buf.as_mut_ptr(), size, UTF8) {
            return None;
        }
        let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        buf.truncate(end);
        String::from_utf8(buf).ok()
    }
}

fn borrowed_bool(r: CFTypeRef) -> Option<bool> {
    // SAFETY: type-checked before use.
    unsafe {
        (!r.is_null() && CFGetTypeID(r) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(r))
    }
}

fn borrowed_i64(r: CFTypeRef) -> Option<i64> {
    // SAFETY: type-checked before use; the out pointer is a live i64.
    unsafe {
        if r.is_null() || CFGetTypeID(r) != CFNumberGetTypeID() {
            return None;
        }
        let mut v: i64 = 0;
        CFNumberGetValue(r, NUMBER_SINT64, (&mut v as *mut i64).cast()).then_some(v)
    }
}

fn borrowed_ax_value<T: Default>(r: CFTypeRef, kind: u32) -> Option<T> {
    // SAFETY: type-checked before use; `T` matches `kind` (CGPoint, CGSize, or CFRange).
    unsafe {
        if r.is_null() || CFGetTypeID(r) != AXValueGetTypeID() {
            return None;
        }
        let mut v = T::default();
        AXValueGetValue(r, kind, (&mut v as *mut T).cast()).then_some(v)
    }
}

/// The elements of a CF array, each retained.
fn array_items(a: CFTypeRef) -> Vec<Cf> {
    // SAFETY: type-checked before use; indices are in range.
    unsafe {
        if a.is_null() || CFGetTypeID(a) != CFArrayGetTypeID() {
            return Vec::new();
        }
        (0..CFArrayGetCount(a))
            .filter_map(|i| Cf::retained(CFArrayGetValueAtIndex(a, i)))
            .collect()
    }
}

fn ax_error(code: AXError, what: &str) -> DriverError {
    match code {
        AX_ERROR_API_DISABLED => DriverError::Permission("accessibility".into()),
        AX_ERROR_CANNOT_COMPLETE => DriverError::Timeout,
        AX_ERROR_INVALID_UI_ELEMENT => DriverError::NotFound(what.into()),
        other => DriverError::Protocol(format!("ax error {other} ({what})")),
    }
}

/// One element's attribute; `Ok(None)` when it has no such attribute or no value.
fn attr(el: &Cf, name: &str) -> Result<Option<Cf>, DriverError> {
    let key = Cf::string(name);
    let mut out: CFTypeRef = std::ptr::null();
    // SAFETY: live element and key; `out` receives a +1 reference on success.
    let code = unsafe { AXUIElementCopyAttributeValue(el.0, key.0, &mut out) };
    match code {
        AX_SUCCESS => Ok(Cf::owned(out)),
        AX_ERROR_NO_VALUE | AX_ERROR_ATTRIBUTE_UNSUPPORTED => Ok(None),
        c => Err(ax_error(c, name)),
    }
}

fn set_timeout(el: &Cf, timeout: Duration) {
    // SAFETY: a live element.
    unsafe {
        AXUIElementSetMessagingTimeout(el.0, timeout.as_secs_f32());
    }
}

fn string_attr(el: &Cf, name: &str) -> Option<String> {
    borrowed_string(attr(el, name).ok()??.0)
}

/// Only direct children. A sheet may receive a shortcut meant for the document.
fn document_children(el: &Cf, timeout: Duration) -> Option<Vec<(String, Cf)>> {
    let children = array_items(attr(el, "AXChildren").ok()??.0);
    if children.is_empty() {
        return None;
    }
    children
        .into_iter()
        .map(|child| {
            set_timeout(&child, timeout);
            let role = string_attr(&child, "AXRole")?;
            (!matches!(role.as_str(), "AXSheet" | "AXDialog")).then_some((role, child))
        })
        .collect()
}

/// Check the exact saved window before addressing app commands to it. The window-id
/// lookup is private on macOS, so its absence disables editing without preventing startup.
fn document_root(win: &WindowInfo, timeout: Duration) -> Option<Cf> {
    let app = AxMenus::new(win.win.pid, timeout).ok()?;
    if let Some(main) = attr(&app.app, "AXMainWindow").ok()? {
        return Some(main);
    }
    let windows = array_items(attr(&app.app, "AXWindows").ok()??.0);
    if let [only] = windows.as_slice() {
        return Cf::retained(only.0);
    }
    // A background launch of TextEdit can have no AXMainWindow even after all
    // the documents have loaded. Require independent agreement on the exact
    // front document *within TextEdit*. No activation or ordering by title.
    if !win.on_screen || win.bundle_id != "com.apple.TextEdit" || !(2..=5).contains(&windows.len())
    {
        return None;
    }
    let focused = match attr(&app.app, "AXFocusedWindow").ok()? {
        Some(window) => Some(window_id(&window)?),
        None => None,
    };
    for w in &windows {
        set_timeout(w, timeout);
        if string_attr(w, "AXSubrole")? != "AXStandardWindow"
            || (window_id(w)? != win.win.window_id
                && attr(w, "AXMain")
                    .ok()?
                    .is_some_and(|flag| borrowed_bool(flag.0) != Some(false)))
        {
            return None;
        }
    }
    let window = background_document(
        &windows,
        win.win.window_id,
        focused,
        first_normal_window_is(win, true),
        window_id,
    )?;
    Cf::retained(window.0)
}

fn background_document<T>(
    windows: &[T],
    id: u32,
    focused: Option<u32>,
    top_in_app: bool,
    number: impl Fn(&T) -> Option<u32>,
) -> Option<&T> {
    if !top_in_app || number(windows.first()?)? != id || focused.is_some_and(|other| other != id) {
        return None;
    }
    unique_window(windows, id, number)
}

fn window_id(window: &Cf) -> Option<u32> {
    let mut id = 0;
    // SAFETY: the named AX function takes a live AXUIElementRef and a CGWindowID
    // output pointer. Both stay alive for the call. Never call a missing symbol.
    unsafe {
        let sym = libc::dlsym(libc::RTLD_DEFAULT, c"_AXUIElementGetWindow".as_ptr());
        if sym.is_null() {
            return None;
        }
        let get_window: unsafe extern "C" fn(CFTypeRef, *mut u32) -> AXError =
            std::mem::transmute(sym);
        (get_window(window.0, &mut id) == AX_SUCCESS).then_some(id)
    }
}

fn unique_window<T>(windows: &[T], id: u32, number: impl Fn(&T) -> Option<u32>) -> Option<&T> {
    if id == 0 {
        return None;
    }
    let mut matches = windows.iter().filter(|w| number(w) == Some(id));
    let only = matches.next()?;
    matches.next().is_none().then_some(only)
}

fn first_normal_window_is(win: &WindowInfo, in_app: bool) -> bool {
    const ON_SCREEN_EXCLUDING_DESKTOP: u32 = 1 | (1 << 4);
    // SAFETY: Copy returns an owned array. Keep it alive while reading each
    // dictionary's numeric fields, checking types before using borrowed data.
    unsafe {
        let Some(rows) = Cf::owned(CGWindowListCopyWindowInfo(ON_SCREEN_EXCLUDING_DESKTOP, 0))
        else {
            return false;
        };
        for row in array_items(rows.0) {
            if CFGetTypeID(row.0) != CFDictionaryGetTypeID() {
                return false;
            }
            let number = |key| borrowed_i64(CFDictionaryGetValue(row.0, key));
            if number(kCGWindowLayer) == Some(0) {
                let Some(pid) = number(kCGWindowOwnerPID) else {
                    return false;
                };
                if pid == i64::from(win.win.pid) {
                    return number(kCGWindowNumber) == Some(i64::from(win.win.window_id));
                }
                if !in_app {
                    return false;
                }
            }
        }
    }
    false
}

/// WindowServer ordering on the current Space, without reading any window's contents.
/// A window outside this Space or an ambiguous identity is an error, never a covered window.
pub fn window_exposed(win: &WindowInfo) -> Result<bool, DriverError> {
    if !win.on_screen || win.win.pid <= 0 || win.win.window_id == 0 {
        return Err(DriverError::NotFound("requested visible window".into()));
    }
    reveal::visible(win.win, Duration::ZERO)
}

/// The windows WindowServer orders on screen that nobody can see (fully transparent, or with no
/// area). Reads no window's contents. `None` when WindowServer's list is unreadable.
pub fn unseen_windows() -> Option<std::collections::HashSet<WindowRef>> {
    reveal::invisible()
}

/// Present only an explicitly requested visible window. A title alone never
/// identifies a window. Background actions do not call this function.
pub fn raise_window(win: &WindowInfo, timeout: Duration) -> Result<(), DriverError> {
    raise_window_if(win, timeout, || true)
}

/// A worker can outlive its async caller. Check for a takeover on that worker
/// before each operation that can change the window order.
pub fn raise_window_if(
    win: &WindowInfo,
    timeout: Duration,
    current: impl Fn() -> bool,
) -> Result<(), DriverError> {
    let missing = || DriverError::NotFound("requested window".into());
    if !current()
        || !win.on_screen
        || win.win.pid <= 0
        || win.win.window_id == 0
        || win.title.trim().is_empty()
    {
        return Err(missing());
    }
    let app = AxMenus::new(win.win.pid, timeout)?;
    let windows = array_items(attr(&app.app, "AXWindows")?.ok_or_else(missing)?.0);
    let window = unique_window(&windows, win.win.window_id, |w| {
        set_timeout(w, timeout);
        window_id(w)
    })
    .ok_or_else(missing)?;
    let unchanged = || {
        window_id(window) == Some(win.win.window_id)
            && string_attr(window, "AXRole").as_deref() == Some("AXWindow")
            && attr(window, "AXMinimized")
                .ok()
                .flatten()
                .and_then(|v| borrowed_bool(v.0))
                == Some(false)
            && string_attr(window, "AXTitle").as_deref() == Some(win.title.as_str())
    };
    reveal::show(&app.app, window, win.win, timeout, unchanged, current)
}

/// Only the focused window's native document address. Safari may keep
/// that attribute on the active document root. Never inspect an address
/// field, web content, other windows, or a screenshot to resolve a URL.
pub(crate) fn browser_address(win: &WindowInfo, deadline: Instant) -> Option<String> {
    let read = viewport::Read(deadline);
    let app = AxMenus::new(
        win.win.pid,
        deadline.checked_duration_since(Instant::now())?,
    )
    .ok()?;
    let focused = || {
        if !borrowed_bool(read.get(&app.app, "AXFrontmost")?.0)? {
            return None;
        }
        let window = read.get(&app.app, "AXFocusedWindow")?;
        read.prepare(&window)?;
        (window_id(&window)? == win.win.window_id
            && read.text(&window, "AXRole")? == "AXWindow"
            && !borrowed_bool(read.get(&window, "AXMinimized")?.0)?
            && read.text(&window, "AXTitle")? == win.title)
            .then_some(window)
    };
    let address = |window: &Cf| {
        read.prepare(window)?;
        match attr(window, "AXDocument").ok()? {
            Some(value) => borrowed_string(value.0),
            None => {
                read.prepare(window)?;
                let Some(url) = attr(window, "AXURL").ok()? else {
                    if win.bundle_id != "com.apple.Safari" {
                        return None;
                    }
                    return location::safari(&read, window);
                };
                // SAFETY: the attribute owns this URL until the borrowed
                // string has been copied. Check its type before conversion.
                unsafe {
                    if CFGetTypeID(url.0) != CFURLGetTypeID() {
                        return None;
                    }
                    borrowed_string(CFURLGetString(url.0))
                }
            }
        }
    };
    let url = address(&focused()?)?;
    // A tab switch can keep both the window number and the title unchanged.
    (crate::driver::browser_url(&url) && address(&focused()?)? == url).then_some(url)
}

fn finder_window(win: &WindowInfo, timeout: Duration) -> Result<Cf, DriverError> {
    let missing = || DriverError::NotFound("Finder window".into());
    if !crate::driver::finder_window(win) {
        return Err(missing());
    }
    let app = AxMenus::new(win.win.pid, timeout)?;
    let windows = array_items(attr(&app.app, "AXWindows")?.ok_or_else(missing)?.0);
    let window = unique_window(&windows, win.win.window_id, |w| {
        set_timeout(w, timeout);
        window_id(w)
    })
    .ok_or_else(missing)?;
    if !same_finder_window(window, win) {
        return Err(missing());
    }
    Cf::retained(window.0).ok_or_else(missing)
}

fn same_finder_window(window: &Cf, win: &WindowInfo) -> bool {
    window_id(window) == Some(win.win.window_id)
        && string_attr(window, "AXTitle").as_deref() == Some(win.title.as_str())
        && string_attr(window, "AXRole").as_deref() == Some("AXWindow")
        && matches!(attr(window, "AXMinimized"), Ok(Some(v)) if borrowed_bool(v.0) == Some(false))
}

/// Finder can omit AXDocument. A missing attribute and a stale identity
/// are different outcomes, neither is permission to read any files.
pub(crate) fn finder_document(
    win: &WindowInfo,
    timeout: Duration,
) -> Result<Option<String>, DriverError> {
    let missing = || DriverError::NotFound("Finder window".into());
    let window = finder_window(win, timeout)?;
    let url = attr(&window, "AXDocument")?
        .map(|v| borrowed_string(v.0).ok_or_else(missing))
        .transpose()?;
    same_finder_window(&window, win)
        .then_some(url)
        .ok_or_else(missing)
}

fn checked_document(win: &WindowInfo, window: &Cf, timeout: Duration) -> Option<Vec<(String, Cf)>> {
    let ext = win.title.rsplit_once('.')?.1;
    set_timeout(window, timeout);
    if window_id(window)? != win.win.window_id {
        return None;
    }
    let url = string_attr(window, "AXDocument")?;
    if string_attr(window, "AXTitle")? != win.title
        || !url.starts_with("file://")
        || !url.rsplit_once('.')?.1.eq_ignore_ascii_case(ext)
    {
        return None;
    }
    document_children(window, timeout)
}

fn text_area(children: Vec<(String, Cf)>, timeout: Duration) -> Option<Cf> {
    fn only(children: Vec<(String, Cf)>, role: &str) -> Option<Cf> {
        let mut matching = children.into_iter().filter(|(r, _)| r == role);
        let (_, child) = matching.next()?;
        matching.next().is_none().then_some(child)
    }
    let scroll = only(children, "AXScrollArea")?;
    only(document_children(&scroll, timeout)?, "AXTextArea")
}

/// cua-driver's display strings trim whitespace. Read the actual TextEdit value.
pub(crate) fn document_text(win: &WindowInfo, timeout: Duration) -> Option<String> {
    if win.bundle_id != "com.apple.TextEdit" || !win.title.to_ascii_lowercase().ends_with(".txt") {
        return None;
    }
    let window = document_root(win, timeout)?;
    complete_value(checked_document(win, &window, timeout)?, timeout)
}

fn supports_document_url(win: &WindowInfo) -> bool {
    win.on_screen
        && win.win.pid > 0
        && win.win.window_id != 0
        && !win.title.chars().any(char::is_control)
        && match win.bundle_id.as_str() {
            "com.apple.TextEdit" => win.title.to_ascii_lowercase().ends_with(".txt"),
            "com.apple.Preview" => crate::driver::format_supported(win, false),
            _ => false,
        }
}

/// A saved rich-text document whose path an Apple Event may name ([`rich_text_url`]).
fn supports_rich_text_url(win: &WindowInfo) -> bool {
    win.on_screen
        && win.win.pid > 0
        && win.win.window_id != 0
        && !win.title.chars().any(char::is_control)
        && crate::driver::format_supported(win, true)
}

/// Identity for a read only. A document may cease to be the main window
/// during Save. Editing and shortcuts still require document_root.
fn document_by_id(win: &WindowInfo, timeout: Duration) -> Option<Cf> {
    let app = AxMenus::new(win.win.pid, timeout).ok()?;
    let windows = array_items(attr(&app.app, "AXWindows").ok()??.0);
    let target = unique_window(&windows, win.win.window_id, |window| {
        set_timeout(window, timeout);
        window_id(window)
    })?;
    Cf::retained(target.0)
}

/// Probe only the IDs. Peers can be hidden, edited, or on another Space
/// and their titles, contents and saved paths are not needed for this check.
pub(crate) fn preview_has_no_peers(
    win: &WindowInfo,
    hidden: &[WindowRef],
    timeout: Duration,
) -> Option<bool> {
    if win.bundle_id != "com.apple.Preview" || !supports_document_url(win) {
        return None;
    }
    let read = viewport::Read(Instant::now() + timeout);
    let app = AxMenus::new(win.win.pid, timeout).ok()?;
    let list = read.get(&app.app, "AXWindows")?;
    let windows = array_items(list.0);
    // SAFETY: a nonempty result from array_items proves the type. Keep the
    // array alive and reject any missing or unretainable entries.
    if windows.is_empty() || unsafe { CFArrayGetCount(list.0) } != windows.len() as CFIndex {
        return None;
    }
    let ids = windows.iter().map(|window| {
        read.prepare(window)?;
        window_id(window)
    });
    Some(crate::driver::preview_peers_absent(win, hidden, ids))
}

/// Resolve the saved source from AX only. Preview exports use the saved
/// image, so refuse a visible edit indicator. TextEdit may still be saving.
pub(crate) fn document_url(win: &WindowInfo, timeout: Duration) -> Option<String> {
    if !supports_document_url(win) {
        return None;
    }
    exact_document_url(win, timeout)
}

/// The saved file of this exact TextEdit RTF window, for an Apple Event to name. The same
/// checks as [`document_url`], which serves only plain text and images.
pub(crate) fn rich_text_url(win: &WindowInfo, timeout: Duration) -> Option<String> {
    if !supports_rich_text_url(win) {
        return None;
    }
    exact_document_url(win, timeout)
}

fn exact_document_url(win: &WindowInfo, timeout: Duration) -> Option<String> {
    // Background launches can leave a different document as AXMainWindow.
    // This lookup only reads metadata. Require the same unique window ID
    // twice, just as when TextEdit loses its main window during Save.
    let window = document_by_id(win, timeout)?;
    checked_document(win, &window, timeout)?;
    let url = string_attr(&window, "AXDocument")?;
    if !url.starts_with("file:///") || url.len() > 2048 || url.chars().any(char::is_control) {
        return None;
    }
    if win.bundle_id == "com.apple.Preview" {
        let edited = |el: &Cf, key| match attr(el, key).ok()? {
            Some(flag) => borrowed_bool(flag.0),
            None => Some(false),
        };
        if edited(&window, "AXEdited")? || edited(&window, "AXDocumentEdited")? {
            return None;
        }
        if let Some(button) = attr(&window, "AXCloseButton").ok()? {
            set_timeout(&button, timeout);
            if edited(&button, "AXEdited")? {
                return None;
            }
        }
    }
    let current = document_by_id(win, timeout)?;
    set_timeout(&current, timeout);
    (window_id(&current)? == win.win.window_id
        && string_attr(&current, "AXRole")? == "AXWindow"
        && !borrowed_bool(attr(&current, "AXMinimized").ok()??.0)?
        && string_attr(&current, "AXTitle")? == win.title
        && string_attr(&current, "AXDocument")? == url)
        .then_some(url)
}

/// AXMainWindow can be absent or can refer to a different invoice. Resolve
/// only the requested window ID, then recheck the saved file and title.
/// This is separate from the main-window guards on edits and key commands.
pub(crate) fn read_only_document(win: &WindowInfo, timeout: Duration) -> Option<String> {
    if !win.on_screen
        || win.win.window_id == 0
        || win.bundle_id != "com.apple.TextEdit"
        || !win.title.to_ascii_lowercase().ends_with(".txt")
    {
        return None;
    }
    let window = document_by_id(win, timeout)?;
    complete_value(checked_document(win, &window, timeout)?, timeout)
}

fn complete_value(children: Vec<(String, Cf)>, timeout: Duration) -> Option<String> {
    let field = text_area(children, timeout)?;
    let count = borrowed_i64(attr(&field, "AXNumberOfCharacters").ok()??.0)?;
    if !(1..=4096).contains(&count) {
        return None;
    }
    let text = string_attr(&field, "AXValue")?;
    (text.encode_utf16().count() == count as usize).then_some(text)
}

fn format_window<'a, T>(
    windows: &'a [T],
    main: Option<&T>,
    same: impl Fn(&T, &T) -> bool,
    auxiliary: impl Fn(&T) -> bool,
) -> Option<&'a T> {
    match (windows, main) {
        // An inactive app may omit AXMainWindow. Never guess between two.
        ([one], None) => Some(one),
        ([one], Some(main)) if same(one, main) => Some(one),
        ([one, two], Some(main)) if same(one, main) && auxiliary(two) => Some(one),
        ([one, two], Some(main)) if same(two, main) && auxiliary(one) => Some(two),
        _ => None,
    }
}

/// TextEdit can leave an untitled, nonmodal AXDialog in AXWindows after
/// resizing text. It is safe to ignore only when it cannot receive a command.
fn inactive_panel(window: &Cf, timeout: Duration) -> bool {
    set_timeout(window, timeout);
    string_attr(window, "AXRole").as_deref() == Some("AXWindow")
        && string_attr(window, "AXSubrole").as_deref() == Some("AXDialog")
        && ["AXTitle", "AXDocument"].iter().all(|key| match attr(window, key) {
            Ok(None) => true,
            Ok(Some(value)) => borrowed_string(value.0).as_deref() == Some(""),
            Err(_) => false,
        })
        && ["AXModal", "AXMain", "AXFocused"].iter().all(|key| {
            matches!(attr(window, key), Ok(Some(value)) if borrowed_bool(value.0) == Some(false))
        })
}

fn format_children(win: &WindowInfo, timeout: Duration) -> Option<Vec<(String, Cf)>> {
    let app = AxMenus::new(win.win.pid, timeout).ok()?;
    let windows = array_items(attr(&app.app, "AXWindows").ok()??.0);
    let main = attr(&app.app, "AXMainWindow").ok()?;
    let window = format_window(
        &windows,
        main.as_ref(),
        // SAFETY: both elements remain owned through the comparison.
        |a, b| unsafe { CFEqual(a.0, b.0) },
        |w| win.bundle_id == "com.apple.TextEdit" && inactive_panel(w, timeout),
    )?;
    checked_document(win, window, timeout)
}

pub(crate) fn format_target(win: &WindowInfo, require_selection: bool, timeout: Duration) -> bool {
    if !crate::driver::format_supported(win, require_selection) {
        return false;
    }
    let Some(children) = format_children(win, timeout) else {
        return false;
    };
    if !require_selection {
        return true;
    }
    let Some(field) = text_area(children, timeout) else {
        return false;
    };
    let (Ok(Some(selection)), Ok(Some(value))) =
        (attr(&field, "AXSelectedText"), attr(&field, "AXValue"))
    else {
        return false;
    };
    // SAFETY: both references are owned and live. Check their types before asking for
    // length. Comparing in place avoids copying private text or truncating at a NUL.
    unsafe {
        CFGetTypeID(selection.0) == CFStringGetTypeID()
            && CFGetTypeID(value.0) == CFStringGetTypeID()
            && CFStringGetLength(selection.0) > 0
            && CFEqual(selection.0, value.0)
    }
}

/// AppKit text ranges use UTF-16 offsets. Work with the CFString in place.
fn full_text_range(value: &Cf) -> Option<Cf> {
    // SAFETY: check the type before reading, and pass a live CFRange of the
    // matching kind to AXValueCreate, which copies it and returns a +1 value.
    unsafe {
        if CFGetTypeID(value.0) != CFStringGetTypeID() {
            return None;
        }
        let length = CFStringGetLength(value.0);
        if length <= 0 {
            return None;
        }
        let range = CFRange {
            location: 0,
            length,
        };
        Cf::owned(AXValueCreate(AX_VALUE_CF_RANGE, (&raw const range).cast()))
    }
}

/// A single bounded AX request for a short RTF. Keep the attributed string
/// inside this read and compare only sizes outside it. A partial range, an
/// unsupported font or a changed text body supplies no evidence.
pub(crate) fn font_sizes(win: &WindowInfo, timeout: Duration) -> Option<Vec<f64>> {
    if !crate::driver::format_supported(win, true) {
        return None;
    }
    let field = text_area(format_children(win, timeout)?, timeout)?;
    let value = attr(&field, "AXValue").ok()??;
    let range = full_text_range(&value)?;
    let count = borrowed_ax_value::<CFRange>(range.0, AX_VALUE_CF_RANGE)?.length;
    if !(1..=4096).contains(&count) {
        return None;
    }
    let key = Cf::string("AXAttributedStringForRange");
    let mut out = std::ptr::null();
    // SAFETY: all argument handles are live. Copy returns a +1 reference.
    if unsafe { AXUIElementCopyParameterizedAttributeValue(field.0, key.0, range.0, &mut out) }
        != AX_SUCCESS
    {
        return None;
    }
    let styled = Cf::owned(out)?;
    let mut sizes = Vec::with_capacity(count as usize);
    // SAFETY: each borrowed object is type-checked and owned by the live
    // attributed string. Equality checks its entire text and hence its length.
    unsafe {
        if CFGetTypeID(styled.0) != CFAttributedStringGetTypeID()
            || !CFEqual(CFAttributedStringGetString(styled.0), value.0)
        {
            return None;
        }
        let mut i = 0;
        while i < count {
            let mut run = CFRange::default();
            let dict = CFAttributedStringGetAttribute(styled.0, i, kAXFontTextAttribute, &mut run);
            if dict.is_null() || CFGetTypeID(dict) != CFDictionaryGetTypeID() {
                return None;
            }
            let end = run.location.checked_add(run.length)?;
            if run.location != i || end <= i || end > count {
                return None;
            }
            let size = CFDictionaryGetValue(dict, kAXFontSizeKey);
            let mut points = 0.0_f64;
            if size.is_null()
                || CFGetTypeID(size) != CFNumberGetTypeID()
                || !CFNumberGetValue(size, NUMBER_DOUBLE, (&raw mut points).cast())
                || !points.is_finite()
                || points <= 0.0
            {
                return None;
            }
            sizes.resize(end as usize, points);
            i = end;
        }
    }
    Some(sizes)
}

/// Address the one text area directly, without moving focus or opening a
/// disabled menu. Fall back only if the attribute is unavailable before a write.
fn select_text(win: &WindowInfo, timeout: Duration) -> Result<Option<ActionOutcome>, DriverError> {
    let invalid = || DriverError::NotFound("document changed".into());
    let field = text_area(format_children(win, timeout).ok_or_else(invalid)?, timeout)
        .ok_or_else(invalid)?;
    let key = Cf::string("AXSelectedTextRange");
    let mut settable = 0;
    // SAFETY: both handles are live and the output is a macOS Boolean (UInt8).
    let code = unsafe { AXUIElementIsAttributeSettable(field.0, key.0, &mut settable) };
    if code == AX_ERROR_ATTRIBUTE_UNSUPPORTED || (code == AX_SUCCESS && settable == 0) {
        return Ok(None);
    }
    if code != AX_SUCCESS {
        return Err(ax_error(code, "text selection"));
    }
    let value = attr(&field, "AXValue")?.ok_or_else(invalid)?;
    let range = full_text_range(&value).ok_or_else(invalid)?;
    // SAFETY: the text area, attribute name and range are owned through the call.
    let code = unsafe { AXUIElementSetAttributeValue(field.0, key.0, range.0) };
    if code != AX_SUCCESS {
        return Err(ax_error(code, "text selection"));
    }
    Ok(Some(ActionOutcome {
        ok: true,
        background: true,
        effect: Effect::Unverifiable, // The pilot checks the selection before formatting.
        detail: "selected document text".into(),
    }))
}

/// Native AXPress avoids the hotkey driver's window-change watch for commands
/// that cannot open another window. Only an unresolved path can fall back.
pub(crate) fn press_format(
    win: &WindowInfo,
    keys: &str,
    timeout: Duration,
    budget: Duration,
) -> Result<Option<(ActionOutcome, FormatRoute)>, DriverError> {
    if keys == "cmd+a"
        && crate::driver::format_supported(win, true)
        && let Some(outcome) = select_text(win, timeout)?
    {
        return Ok(Some((outcome, FormatRoute::TextRange)));
    }
    let deadline = Instant::now() + budget;
    let mut src = AxMenus::new(win.win.pid, timeout)?.until(deadline);
    let item = menu::resolve_format(&mut src, &win.bundle_id, keys, |selection| {
        format_target(win, selection, timeout)
    })?;
    if Instant::now() >= deadline {
        return Err(DriverError::Timeout);
    }
    item.map(|item| src.press(&item).map(|out| (out, FormatRoute::Menu)))
        .transpose()
}

/// The attributes read for every menu item, in one round trip.
const ITEM_ATTRS: [&str; 8] = [
    "AXTitle",
    "AXEnabled",
    "AXMenuItemCmdChar",
    "AXMenuItemCmdGlyph",
    "AXMenuItemCmdModifiers",
    "AXChildren",
    "AXPosition",
    "AXSize",
];

/// The menu bar of one app, through the AX API.
pub struct AxMenus {
    app: Cf,
    timeout: Duration,
    attrs: Cf,
    /// When the whole read must be done: no message waits past it.
    deadline: Option<Instant>,
}

impl AxMenus {
    /// The app `pid`'s menus, with `timeout` per AX message. Refuses at once, with no AX call
    /// that could prompt, when this process is not trusted for Accessibility.
    pub fn new(pid: i32, timeout: Duration) -> Result<Self, DriverError> {
        // SAFETY: plain calls with no pointers.
        if !unsafe { AXIsProcessTrusted() } {
            return Err(DriverError::Permission("accessibility".into()));
        }
        // SAFETY: returns a +1 reference.
        let app = Cf::owned(unsafe { AXUIElementCreateApplication(pid) })
            .ok_or_else(|| DriverError::NotFound(format!("app {pid}")))?;
        set_timeout(&app, timeout);
        let keys: Vec<Cf> = ITEM_ATTRS.iter().map(|a| Cf::string(a)).collect();
        let raw: Vec<CFTypeRef> = keys.iter().map(|k| k.0).collect();
        // SAFETY: `raw` holds live strings; the array retains them.
        let attrs = Cf(unsafe {
            CFArrayCreate(
                std::ptr::null(),
                raw.as_ptr(),
                raw.len() as CFIndex,
                &kCFTypeArrayCallBacks,
            )
        });
        Ok(Self {
            app,
            timeout,
            attrs,
            deadline: None,
        })
    }

    /// No AX message waits past `deadline`: each one's timeout is cut to the time left.
    pub fn until(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// The timeout for the next message: the per-message one, or the time left if less.
    fn wait(&self) -> Duration {
        match self.deadline {
            Some(d) => self
                .timeout
                .min(d.saturating_duration_since(Instant::now()))
                .max(MIN_WAIT),
            None => self.timeout,
        }
    }

    fn children(&self, el: &Cf) -> Result<Vec<Cf>, DriverError> {
        set_timeout(el, self.wait());
        Ok(attr(el, "AXChildren")?
            .map(|a| array_items(a.0))
            .unwrap_or_default())
    }

    /// Presses `item` (`AXPress`).
    pub fn press(&self, item: &Cf) -> Result<ActionOutcome, DriverError> {
        set_timeout(item, self.wait());
        let action = Cf::string("AXPress");
        // SAFETY: live element and action name.
        let code = unsafe { AXUIElementPerformAction(item.0, action.0) };
        if code != AX_SUCCESS {
            return Err(ax_error(code, "AXPress"));
        }
        Ok(ActionOutcome {
            ok: true,
            background: true,
            effect: Effect::Unverifiable,
            detail: "pressed menu item".into(),
        })
    }
}

impl MenuSource for AxMenus {
    type Item = Cf;

    fn bar(&mut self) -> Result<Vec<Cf>, DriverError> {
        let bar = attr(&self.app, "AXMenuBar")?
            .ok_or_else(|| DriverError::NotFound("menu bar".into()))?;
        self.children(&bar)
    }

    fn info(&mut self, item: &Cf) -> Result<ItemInfo, DriverError> {
        set_timeout(item, self.wait());
        let mut out: CFTypeRef = std::ptr::null();
        // SAFETY: live element and attribute array; `out` receives a +1 array on success.
        let code =
            unsafe { AXUIElementCopyMultipleAttributeValues(item.0, self.attrs.0, 0, &mut out) };
        if code != AX_SUCCESS {
            return Err(ax_error(code, "menu item"));
        }
        let values = Cf::owned(out).ok_or_else(|| DriverError::Protocol("no values".into()))?;
        // SAFETY: an array we own; indices checked against its count. Values that failed are
        // AXValues of the error type, which every reader below rejects by type.
        let v = |i: usize| unsafe {
            if (i as CFIndex) < CFArrayGetCount(values.0) {
                CFArrayGetValueAtIndex(values.0, i as CFIndex)
            } else {
                std::ptr::null()
            }
        };
        // SAFETY: `v(5)` is borrowed from `values`, alive here.
        let has_submenu = unsafe {
            let kids = v(5);
            !kids.is_null() && CFGetTypeID(kids) == CFArrayGetTypeID() && CFArrayGetCount(kids) > 0
        };
        let pos: Option<CGPoint> = borrowed_ax_value(v(6), AX_VALUE_CGPOINT);
        let size: Option<CGSize> = borrowed_ax_value(v(7), AX_VALUE_CGSIZE);
        let frame = match (pos, size) {
            (Some(p), Some(s)) if s.w > 0.0 && s.h > 0.0 => Some(Rect {
                x: p.x,
                y: p.y,
                w: s.w,
                h: s.h,
            }),
            _ => None,
        };
        Ok(ItemInfo {
            title: borrowed_string(v(0)).unwrap_or_default(),
            enabled: borrowed_bool(v(1)).unwrap_or(false),
            cmd_char: borrowed_string(v(2)),
            cmd_glyph: borrowed_i64(v(3)),
            cmd_modifiers: borrowed_i64(v(4)),
            has_submenu,
            frame,
        })
    }

    fn window_titles(&mut self) -> Vec<String> {
        let Ok(Some(windows)) = attr(&self.app, "AXWindows") else {
            return Vec::new();
        };
        array_items(windows.0)
            .iter()
            .filter_map(|w| {
                set_timeout(w, self.wait());
                attr(w, "AXTitle").ok().flatten()
            })
            .filter_map(|t| borrowed_string(t.0))
            .filter(|t| !t.is_empty())
            .collect()
    }

    fn submenu(&mut self, item: &Cf) -> Result<Vec<Cf>, DriverError> {
        // A menu-bar item or a menu item holds one AXMenu; its children are the items.
        let Some(menu) = self.children(item)?.into_iter().next() else {
            return Ok(Vec::new());
        };
        self.children(&menu)
    }
}

/// Reads app `pid`'s menu-bar commands, `timeout` per AX message and `budget` in all; past the
/// budget, what was read so far.
pub fn read_menus(pid: i32, timeout: Duration, budget: Duration) -> Result<MenuRead, DriverError> {
    let deadline = Instant::now() + budget;
    let mut src = AxMenus::new(pid, timeout)?.until(deadline);
    menu::read(&mut src, &mut || Instant::now() >= deadline)
}

/// How often an item is read while waiting for it to read disabled.
const SETTLE_POLL: Duration = Duration::from_millis(100);

/// Waits until the menu item at `path` of app `pid` reads disabled, reading it every
/// [`SETTLE_POLL`] until `deadline`. See [`crate::menu::STALE_MENUS`].
pub fn wait_menu_disabled(pid: i32, path: &[String], timeout: Duration, deadline: Instant) -> bool {
    let Ok(src) = AxMenus::new(pid, timeout) else {
        return false;
    };
    let mut src = src.until(deadline);
    crate::menu::wait_disabled(&mut src, path, |_| {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        std::thread::sleep(SETTLE_POLL.min(left));
        true
    })
}

/// Presses the enabled item at `path` in app `pid`'s menu bar, found live.
pub fn press_menu(
    pid: i32,
    path: &[String],
    timeout: Duration,
) -> Result<ActionOutcome, DriverError> {
    let mut src = AxMenus::new(pid, timeout)?;
    let item = menu::resolve(&mut src, path)?;
    src.press(&item)
}

#[test]
fn a_reveal_requires_one_exact_window_id_and_has_no_first_window_fallback() {
    let windows = [(41, "News"), (42, "Wordle")];
    let identify = |w: &(u32, &str)| Some(w.0);
    assert_eq!(unique_window(&windows, 42, identify), Some(&windows[1]));
    assert_eq!(unique_window(&windows, 0, identify), None);
    assert_eq!(unique_window(&windows, 43, identify), None);
    assert_eq!(unique_window(&windows, 42, |_| None), None);
    assert_eq!(
        unique_window(&[(42, "News"), (42, "Wordle")], 42, identify),
        None
    );
}

#[test]
fn select_all_range_uses_utf16_offsets_and_refuses_empty_values() {
    let value = Cf::string("Hi 🪂\n");
    let range = full_text_range(&value).unwrap();
    let decoded = borrowed_ax_value::<CFRange>(range.0, AX_VALUE_CF_RANGE).unwrap();
    assert_eq!((decoded.location, decoded.length), (0, 6));
    assert!(full_text_range(&Cf::string("")).is_none());
    assert!(full_text_range(&range).is_none());
}

#[test]
fn only_a_background_auxiliary_may_accompany_the_identified_main_document() {
    let doc = 1;
    let dialog = 2;
    let other = 3;
    let resolve = |windows: &[u8], main: Option<&u8>| {
        format_window(windows, main, |a, b| a == b, |item| *item == dialog).copied()
    };
    assert_eq!(resolve(&[doc], None), Some(doc));
    assert_eq!(resolve(&[doc], Some(&other)), None);
    assert_eq!(resolve(&[doc, dialog], Some(&doc)), Some(doc));
    assert_eq!(resolve(&[dialog, doc], Some(&doc)), Some(doc));
    assert_eq!(resolve(&[doc, dialog], None), None);
    assert_eq!(resolve(&[doc, dialog], Some(&dialog)), None);
    assert_eq!(resolve(&[doc, other], Some(&doc)), None);
    assert_eq!(resolve(&[doc, other, dialog], Some(&doc)), None);
}

#[test]
fn only_a_current_plain_text_or_image_window_can_supply_a_file_url() {
    let mut win = WindowInfo {
        win: wingsuit_proto::screen::WindowRef {
            pid: 12,
            window_id: 7,
        },
        app_name: "TextEdit".into(),
        bundle_id: "com.apple.TextEdit".into(),
        title: "Plan.txt".into(),
        frame: Default::default(),
        on_screen: true,
        focused: false,
    };
    assert!(supports_document_url(&win));
    win.title = "Plan.png".into();
    assert!(!supports_document_url(&win));
    win.bundle_id = "com.apple.Preview".into();
    win.app_name = "Preview".into();
    assert!(supports_document_url(&win));
    win.title = "Plan.png — Edited".into();
    assert!(!supports_document_url(&win));
    win.title = "Plan.png".into();
    win.on_screen = false;
    assert!(!supports_document_url(&win));
    win.on_screen = true;
    win.win.window_id = 0;
    assert!(!supports_document_url(&win));
}

#[test]
fn only_a_current_rich_text_window_can_name_its_file_for_scripting() {
    let mut win = WindowInfo {
        win: wingsuit_proto::screen::WindowRef {
            pid: 12,
            window_id: 7,
        },
        app_name: "TextEdit".into(),
        bundle_id: "com.apple.TextEdit".into(),
        title: "proposal.rtf".into(),
        frame: Default::default(),
        on_screen: true,
        focused: false,
    };
    assert!(supports_rich_text_url(&win));
    win.title = "proposal.RTF".into();
    assert!(supports_rich_text_url(&win));
    for title in ["proposal.txt", "proposal", "proposal.rtf\n", "Untitled"] {
        win.title = title.into();
        assert!(!supports_rich_text_url(&win), "{title}");
    }
    win.title = "proposal.rtf".into();
    win.on_screen = false;
    assert!(!supports_rich_text_url(&win));
    win.on_screen = true;
    win.win.window_id = 0;
    assert!(!supports_rich_text_url(&win));
    win.win.window_id = 7;
    win.win.pid = 0;
    assert!(!supports_rich_text_url(&win));
    win.win.pid = 12;
    win.bundle_id = "com.apple.Preview".into();
    win.app_name = "Preview".into();
    assert!(!supports_rich_text_url(&win));
}

#[test]
fn multi_document_save_requires_accessibility_and_window_server_to_agree() {
    let chosen = |ids: &[u32], focused, top| {
        background_document(ids, 29, focused, top, |id| Some(*id)).copied()
    };
    assert_eq!(chosen(&[29, 17, 18], None, true), Some(29));
    assert_eq!(chosen(&[29, 17, 18], Some(29), true), Some(29));
    assert_eq!(chosen(&[29, 17, 18], Some(18), true), None);
    assert_eq!(chosen(&[29, 17, 18], None, false), None);
    assert_eq!(chosen(&[17, 29, 18], None, true), None);
    assert_eq!(chosen(&[29, 29], None, true), None);
    assert_eq!(chosen(&[], None, true), None);
}
