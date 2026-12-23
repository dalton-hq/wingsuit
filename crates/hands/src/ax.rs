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

use crate::driver::{ActionOutcome, Effect};
use crate::error::DriverError;
use crate::menu::{self, ItemInfo, MenuRead, MenuSource};

pub(crate) mod activation;
pub(crate) mod focus;
mod location;
pub mod open_menu;
mod page_layout;
mod page_text;
mod reveal;
pub(crate) mod text_range;
pub(crate) mod viewport;

type CFTypeRef = *const c_void;
type CFIndex = isize;
type CFTypeID = usize;
type AXError = i32;

pub use page_text::{LaidOut, controls as page_controls, read as page_text};

const UTF8: u32 = 0x0800_0100;
const NUMBER_SINT32: CFIndex = 3;
const NUMBER_SINT64: CFIndex = 4;
const NUMBER_DOUBLE: CFIndex = 13;
const AX_VALUE_CGPOINT: u32 = 1;
const AX_VALUE_CGSIZE: u32 = 2;
const AX_VALUE_CGRECT: u32 = 3;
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
#[derive(Default, Clone, Copy)]
struct CGRect {
    at: CGPoint,
    size: CGSize,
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
    fn AXUIElementGetPid(el: CFTypeRef, pid: *mut i32) -> AXError;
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
    static kCFTypeDictionaryKeyCallBacks: Opaque;
    static kCFTypeDictionaryValueCallBacks: Opaque;
    static kCFBooleanFalse: CFTypeRef;
    fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> bool;
    fn CFHash(cf: CFTypeRef) -> usize;
    fn CFNumberCreate(alloc: CFTypeRef, kind: CFIndex, value: *const c_void) -> CFTypeRef;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        key_callbacks: *const Opaque,
        value_callbacks: *const Opaque,
    ) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFStringGetTypeID() -> CFTypeID;
    fn CFURLGetTypeID() -> CFTypeID;
    fn CFURLGetString(url: CFTypeRef) -> CFTypeRef;
    fn CFURLCreateWithString(alloc: CFTypeRef, string: CFTypeRef, base: CFTypeRef) -> CFTypeRef;
    fn CFURLCopyFileSystemPath(url: CFTypeRef, style: CFIndex) -> CFTypeRef;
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

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSCopyAllHandlersForURLScheme(scheme: CFTypeRef) -> CFTypeRef;
    fn LSCopyApplicationURLsForURL(url: CFTypeRef, roles: u32) -> CFTypeRef;
    fn LSCopyDefaultApplicationURLForURL(
        url: CFTypeRef,
        roles: u32,
        error: *mut CFTypeRef,
    ) -> CFTypeRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGWindowLayer: CFTypeRef;
    static kCGWindowOwnerPID: CFTypeRef;
    static kCGWindowNumber: CFTypeRef;
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGWindowListCopyWindowInfo(options: u32, relative_to: u32) -> CFTypeRef;
    fn CGSessionCopyCurrentDictionary() -> CFTypeRef;
    fn CGEventCreate(source: CFTypeRef) -> CFTypeRef;
    fn CGEventGetLocation(event: CFTypeRef) -> CGPoint;
    fn CGWarpMouseCursorPosition(point: CGPoint) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(connected: u8) -> i32;
}

/// CoreGraphics returns the main display first and uses the same global points as
/// WindowServer. Query each time because displays can move or disconnect during a run.
pub(crate) fn display_frames() -> Vec<Rect> {
    let mut count = 0;
    // SAFETY: a null buffer queries the count. The second call can write at most
    // that many IDs. A display lost during the read has empty bounds.
    unsafe {
        if CGGetActiveDisplayList(0, std::ptr::null_mut(), &mut count) != 0 || count == 0 {
            return Vec::new();
        }
        let mut ids = vec![0; count as usize];
        if CGGetActiveDisplayList(count, ids.as_mut_ptr(), &mut count) != 0 {
            return Vec::new();
        }
        ids.truncate(count as usize);
        crate::driver::distinct_display_frames(ids.into_iter().map(|id| {
            let bounds = CGDisplayBounds(id);
            Rect {
                x: bounds.at.x,
                y: bounds.at.y,
                w: bounds.size.w,
                h: bounds.size.h,
            }
        }))
    }
}

/// The bundle ids of every app LaunchServices lists as opening `https` links: the browsers on this
/// Mac, whatever they are called. Read from LaunchServices' database: no app is launched or asked.
/// Empty when it won't read.
pub fn web_handlers() -> Vec<String> {
    let scheme = Cf::string("https");
    // SAFETY: a Copy result (+1) owned by `Cf`; its elements are borrowed from it and type-checked
    // by `borrowed_string`.
    unsafe {
        let Some(list) = Cf::owned(LSCopyAllHandlersForURLScheme(scheme.0)) else {
            return Vec::new();
        };
        if CFGetTypeID(list.0) != CFArrayGetTypeID() {
            return Vec::new();
        }
        (0..CFArrayGetCount(list.0))
            .filter_map(|i| borrowed_string(CFArrayGetValueAtIndex(list.0, i)))
            .collect()
    }
}

const ALL_ROLES: u32 = u32::MAX;
const POSIX: CFIndex = 0;

/// Where each app macOS can open an `https` link in is installed. Read from LaunchServices'
/// database: no app is launched or asked.
pub fn web_app_paths() -> Vec<String> {
    let any = Cf::string("https://example.com/");
    // SAFETY: each Create or Copy result (+1) is owned by a `Cf` and released once; the array's
    // URLs are borrowed from it while it lives.
    unsafe {
        let Some(url) = Cf::owned(CFURLCreateWithString(
            std::ptr::null(),
            any.0,
            std::ptr::null(),
        )) else {
            return Vec::new();
        };
        let Some(list) = Cf::owned(LSCopyApplicationURLsForURL(url.0, ALL_ROLES)) else {
            return Vec::new();
        };
        if CFGetTypeID(list.0) != CFArrayGetTypeID() {
            return Vec::new();
        }
        (0..CFArrayGetCount(list.0))
            .filter_map(|i| {
                let app = CFArrayGetValueAtIndex(list.0, i);
                let path = Cf::owned(CFURLCopyFileSystemPath(app, POSIX))?;
                borrowed_string(path.0)
            })
            .collect()
    }
}

/// Where the app macOS opens `https` links in is installed. Read from LaunchServices' database:
/// no app is launched or asked.
pub fn default_web_app() -> Option<String> {
    // Only the scheme counts: the address is never opened.
    let any = Cf::string("https://example.com/");
    // SAFETY: each Create or Copy result (+1) is owned by a `Cf` and released once; `any` and
    // the URLs outlive the calls that borrow them; no error object is asked for.
    unsafe {
        let url = Cf::owned(CFURLCreateWithString(
            std::ptr::null(),
            any.0,
            std::ptr::null(),
        ))?;
        let app = Cf::owned(LSCopyDefaultApplicationURLForURL(
            url.0,
            ALL_ROLES,
            std::ptr::null_mut(),
        ))?;
        let path = Cf::owned(CFURLCopyFileSystemPath(app.0, POSIX))?;
        borrowed_string(path.0)
    }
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
    // SAFETY: type-checked before use; `T` matches `kind` (CGPoint, CGSize, CGRect or CFRange).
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

/// The app's windows. `AXWindows` leaves out those on a desktop that isn't showing; the app's
/// main and focused windows are told all the same, wherever they are.
fn windows_of(get: impl Fn(&str) -> Option<Cf>) -> Vec<Cf> {
    let mut windows = get("AXWindows").map_or_else(Vec::new, |list| array_items(list.0));
    for name in ["AXMainWindow", "AXFocusedWindow"] {
        if let Some(window) = get(name)
            && let Some(id) = window_id(&window)
            && !windows.iter().any(|w| window_id(w) == Some(id))
        {
            windows.push(window);
        }
    }
    windows
}

/// Every window app `pid` has in WindowServer's list, on screen or not. Reads no window's
/// contents or title, and asks the app nothing. `None` when the list is unreadable.
pub fn app_windows(pid: i32) -> Option<std::collections::HashSet<u32>> {
    reveal::ids_of(pid)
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

/// Only the focused window's native document address. A browser may keep
/// that attribute on the active document root instead. Never inspect an
/// address field, web content, other windows, or a screenshot to resolve a URL.
/// The caller checks that the app opens web links.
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
                    return location::document_address(&read, window);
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

/// The attributes read for every menu item, in one round trip.
const ITEM_ATTRS: [&str; 9] = [
    "AXTitle",
    "AXEnabled",
    "AXMenuItemCmdChar",
    "AXMenuItemCmdGlyph",
    "AXMenuItemCmdModifiers",
    "AXChildren",
    "AXPosition",
    "AXSize",
    "AXIdentifier",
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
            id: borrowed_string(v(8)),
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
    let windows = [(41, "News"), (42, "Puzzle")];
    let identify = |w: &(u32, &str)| Some(w.0);
    assert_eq!(unique_window(&windows, 42, identify), Some(&windows[1]));
    assert_eq!(unique_window(&windows, 0, identify), None);
    assert_eq!(unique_window(&windows, 43, identify), None);
    assert_eq!(unique_window(&windows, 42, |_| None), None);
    assert_eq!(
        unique_window(&[(42, "News"), (42, "Puzzle")], 42, identify),
        None
    );
}
