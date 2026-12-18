//! Tell an app in the background that it is not active.
//!
//! To make a background window key, cua posts AppKit's application-activated event to its app,
//! for any key it sends, and only its menu route posts the deactivated one afterwards. Left like
//! that, the app draws and routes input as the front app behind the user's own. The
//! application-deactivated event undoes it: one event record posted to that process only, so
//! WindowServer's front app (the user's) stays as it is. Nothing is posted when the app is in
//! front, or when that cannot be told.
//!
//! The record is AppKit's: type 0x0d is `NSEventTypeAppKitDefined`, byte 0x8a its subtype (2,
//! `NSEventSubtypeApplicationDeactivated`), the window number at 0x3c. SkyLight posts it
//! (`SLPSPostEventRecordTo`) and names the front process (`_SLPSGetFrontProcess`); none of this
//! needs a grant, prompts, raises a window or moves the cursor.

use std::ffi::c_void;
use std::sync::OnceLock;

use wingsuit_proto::screen::WindowRef;

/// A process serial number, as SkyLight writes it.
type Psn = [u8; 8];

const RECORD_LEN: usize = 0xF8;
const APPKIT_DEFINED: u8 = 0x0D;
const APPLICATION_DEACTIVATED: u8 = 0x02;

/// The application-deactivated record for `window_id`.
pub(crate) fn deactivated_record(window_id: u32) -> [u8; RECORD_LEN] {
    let mut record = [0u8; RECORD_LEN];
    record[0x04] = RECORD_LEN as u8;
    record[0x08] = APPKIT_DEFINED;
    record[0x3C..0x40].copy_from_slice(&window_id.to_le_bytes());
    record[0x8A] = APPLICATION_DEACTIVATED;
    record
}

/// Whether the target is behind: both processes known, and the front one is another.
pub(crate) fn behind(front: Option<Psn>, target: Option<Psn>) -> bool {
    matches!((front, target), (Some(front), Some(target)) if front != target)
}

/// Tell the app of `win` it is not active, unless it is the front app. True when posted.
pub(crate) fn release(win: WindowRef) -> bool {
    let Some(post) = sym::<PostRecord>(c"SLPSPostEventRecordTo") else {
        return false;
    };
    let target = psn_of(win);
    if !behind(front_psn(), target) {
        return false;
    }
    let (Some(psn), record) = (target, deactivated_record(win.window_id)) else {
        return false;
    };
    // SAFETY: the named function takes a pointer to an 8-byte PSN and a 248-byte record; both
    // live on this stack for the call.
    unsafe { post(psn.as_ptr().cast(), record.as_ptr()) == 0 }
}

/// `OSStatus SLPSPostEventRecordTo(const ProcessSerialNumber *, const uint8_t *record)`
type PostRecord = unsafe extern "C" fn(*const c_void, *const u8) -> i32;
/// `OSStatus _SLPSGetFrontProcess(ProcessSerialNumber *)`
type FrontProcess = unsafe extern "C" fn(*mut c_void) -> i32;
/// `CGSConnectionID CGSMainConnectionID(void)`
type MainConnection = unsafe extern "C" fn() -> u32;
/// `CGError SLSGetWindowOwner(CGSConnectionID, CGWindowID, CGSConnectionID *owner)`
type WindowOwner = unsafe extern "C" fn(u32, u32, *mut u32) -> i32;
/// `CGError SLSGetConnectionPSN(CGSConnectionID, ProcessSerialNumber *)`
type ConnectionPsn = unsafe extern "C" fn(u32, *mut c_void) -> i32;
/// `OSStatus GetProcessForPID(pid_t, ProcessSerialNumber *)`
type ProcessForPid = unsafe extern "C" fn(i32, *mut c_void) -> i32;

fn front_psn() -> Option<Psn> {
    let front = sym::<FrontProcess>(c"_SLPSGetFrontProcess")?;
    let mut psn = Psn::default();
    // SAFETY: the named function writes 8 bytes to the pointer it is given.
    (unsafe { front(psn.as_mut_ptr().cast()) } == 0).then_some(psn)
}

/// The PSN of the process that owns `win`'s window, or else of its pid.
fn psn_of(win: WindowRef) -> Option<Psn> {
    let mut psn = Psn::default();
    if let (Some(main), Some(owner), Some(of_connection)) = (
        sym::<MainConnection>(c"CGSMainConnectionID"),
        sym::<WindowOwner>(c"SLSGetWindowOwner"),
        sym::<ConnectionPsn>(c"SLSGetConnectionPSN"),
    ) {
        let mut connection = 0;
        // SAFETY: each named function takes plain integers and writes to the one pointer given,
        // which lives on this stack.
        let found = unsafe {
            owner(main(), win.window_id, &mut connection) == 0
                && connection != 0
                && of_connection(connection, psn.as_mut_ptr().cast()) == 0
        };
        if found {
            return Some(psn);
        }
    }
    let for_pid = sym::<ProcessForPid>(c"GetProcessForPID")?;
    // SAFETY: the named function writes 8 bytes to the pointer it is given.
    (unsafe { for_pid(win.pid, psn.as_mut_ptr().cast()) } == 0).then_some(psn)
}

/// The function named `name`, from SkyLight or a framework already loaded.
fn sym<F: Copy>(name: &std::ffi::CStr) -> Option<F> {
    static SKYLIGHT: OnceLock<()> = OnceLock::new();
    SKYLIGHT.get_or_init(|| {
        // SAFETY: dlopen takes a NUL-terminated path; the handle is kept for the process.
        unsafe {
            libc::dlopen(
                c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight".as_ptr(),
                libc::RTLD_LAZY | libc::RTLD_GLOBAL,
            );
        }
    });
    // SAFETY: dlsym takes a NUL-terminated name.
    let ptr = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    // SAFETY: callers name each symbol with its C signature as `F`, a function pointer.
    (!ptr.is_null()).then(|| unsafe { std::mem::transmute_copy::<*mut c_void, F>(&ptr) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_record_is_appkits_application_deactivated_event_for_the_window() {
        let record = deactivated_record(0x0001_6F2D);
        assert_eq!(record.len(), 248);
        assert_eq!(record[0x04], 0xF8);
        assert_eq!(record[0x08], 0x0D, "NSEventTypeAppKitDefined");
        assert_eq!(record[0x8A], 0x02, "ApplicationDeactivated, not Activated");
        assert_eq!(&record[0x3C..0x40], &[0x2D, 0x6F, 0x01, 0x00]);
        let set = [0x04, 0x08, 0x3C, 0x3D, 0x3E, 0x8A];
        for (i, byte) in record.iter().enumerate() {
            if !set.contains(&i) {
                assert_eq!(*byte, 0, "byte {i:#x}");
            }
        }
    }

    #[test]
    fn only_an_app_known_to_be_behind_is_released() {
        let user = Some([1, 0, 0, 0, 7, 0, 0, 0]);
        let app = Some([1, 0, 0, 0, 9, 0, 0, 0]);
        assert!(behind(user, app));
        assert!(!behind(app, app), "the front app is the active one");
        assert!(
            !behind(None, app),
            "the front app unknown: it may be this one"
        );
        assert!(!behind(user, None));
    }
}
