//! The macOS Accessibility (AX) API, just enough to read and press an app's menu-bar commands.
//!
//! Raw `extern "C"` to ApplicationServices and CoreFoundation. Every call here blocks: run it on
//! a blocking thread. Nothing here opens a menu, activates or raises an app, or moves the
//! cursor, and nothing calls a prompting API (`AXIsProcessTrustedWithOptions` with prompt is
//! never used; only the silent `AXIsProcessTrusted`).

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::time::{Duration, Instant};

use wingsuit_proto::screen::Rect;

use crate::driver::{ActionOutcome, Effect};
use crate::error::DriverError;
use crate::menu::{self, ItemInfo, MenuRead, MenuSource};

type CFTypeRef = *const c_void;
type CFIndex = isize;
type CFTypeID = usize;
type AXError = i32;

const UTF8: u32 = 0x0800_0100;
const NUMBER_SINT64: CFIndex = 4;
const AX_VALUE_CGPOINT: u32 = 1;
const AX_VALUE_CGSIZE: u32 = 2;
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
struct Opaque {
    _p: [u8; 0],
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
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
    fn AXUIElementPerformAction(el: CFTypeRef, action: CFTypeRef) -> AXError;
    fn AXUIElementSetMessagingTimeout(el: CFTypeRef, seconds: f32) -> AXError;
    fn AXValueGetTypeID() -> CFTypeID;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: Opaque;
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFStringGetTypeID() -> CFTypeID;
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
    // SAFETY: type-checked before use; `T` matches `kind` (CGPoint or CGSize).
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
