//! Document changes through an app's scripting interface (Apple Events), in the background.
//!
//! TextEdit runs Format › Font › Bigger and Smaller only while it is the active app: in the
//! background those items read disabled, an AXPress on them does nothing, and a background
//! shortcut lands about half the time. Its scripting interface sets a document's text size
//! directly, without activating the app or opening a menu.
//!
//! The event names the document by its file path, read from the exact window the pilot has
//! verified, so a same-named document elsewhere (another Space) is never touched. The first
//! event asks macOS for the user's one-time Automation consent ("Wingsuit wants to control
//! TextEdit"). A refusal stands until the user changes it in System Settings; the caller then
//! presses the menu commands instead.

use std::ffi::{CString, c_char, c_void};
use std::time::Duration;

use wingsuit_proto::screen::WindowInfo;

use crate::driver::{ActionOutcome, Effect};
use crate::error::DriverError;

/// `AEDesc`: a descriptor type and the handle holding its data.
#[repr(C)]
struct AEDesc {
    descriptor_type: u32,
    data_handle: *mut c_void,
}

impl AEDesc {
    fn null() -> Self {
        Self {
            descriptor_type: code(b"null"),
            data_handle: std::ptr::null_mut(),
        }
    }
}

/// A descriptor this module created, disposed of when dropped. An `AEDesc` is
/// address-sensitive on current macOS: a bitwise move makes the framework crash on its next
/// use. So each one is filled in place in its own box and never leaves it; moving a `Desc`
/// moves only the box pointer.
struct Desc(Box<AEDesc>);

impl Desc {
    fn new() -> Self {
        Self(Box::new(AEDesc::null()))
    }

    fn ptr(&self) -> *const AEDesc {
        &raw const *self.0
    }

    fn out(&mut self) -> *mut AEDesc {
        &raw mut *self.0
    }
}

impl Drop for Desc {
    fn drop(&mut self) {
        // SAFETY: the descriptor was filled in place by an AE call and is disposed of once.
        unsafe { AEDisposeDesc(self.out()) };
    }
}

#[repr(C)]
struct AEBuildError {
    error: u32,
    position: u32,
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn AECreateDesc(kind: u32, data: *const c_void, size: isize, out: *mut AEDesc) -> i16;
    fn AEDisposeDesc(desc: *mut AEDesc) -> i16;
    fn AEBuildAppleEvent(
        class: u32,
        id: u32,
        address_type: u32,
        address: *const c_void,
        address_length: isize,
        return_id: i16,
        transaction_id: i32,
        out: *mut AEDesc,
        error: *mut AEBuildError,
        format: *const c_char,
        ...
    ) -> i32;
    fn AESendMessage(event: *const AEDesc, reply: *mut AEDesc, mode: i32, ticks: isize) -> i32;
    fn AEGetParamPtr(
        event: *const AEDesc,
        key: u32,
        desired: u32,
        actual: *mut u32,
        data: *mut c_void,
        max: isize,
        size: *mut isize,
    ) -> i16;
    fn AEDeterminePermissionToAutomateTarget(
        target: *const AEDesc,
        class: u32,
        id: u32,
        ask_user_if_needed: u8,
    ) -> i32;
}

const fn code(c: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*c)
}

const TYPE_PID: u32 = code(b"kpid");
const TYPE_UTF8: u32 = code(b"utf8");
const TYPE_SINT32: u32 = code(b"long");
const CORE_SUITE: u32 = code(b"core");
const SET_DATA: u32 = code(b"setd");
const KEY_ERROR_NUMBER: u32 = code(b"errn");
/// `kAutoGenerateReturnID`, `kAnyTransactionID`.
const AUTO_RETURN_ID: i16 = -1;
const ANY_TRANSACTION: i32 = 0;
/// `kAEWaitReply | kAENeverInteract | kAEDontRecord`: never bring the app forward.
const SEND_MODE: i32 = 0x3 | 0x10 | 0x1000;
/// How long the app may take to answer, in ticks (1/60 s).
const REPLY_TICKS: isize = 120;

/// `errAEEventNotPermitted`: the user refused the Automation grant.
const NOT_PERMITTED: i32 = -1743;
/// `errAEEventWouldRequireUserConsent`: the grant has not been asked for yet.
const WOULD_ASK: i32 = -1744;

/// `set size of text of (every document whose path is @) to <points>`. The path is a
/// parameter, never spliced into the format, so no file name can change the event.
fn size_format(points: u32) -> CString {
    let format = format!(
        "'----':obj{{form:prop, want:type(prop), seld:type(ptsz), \
         from:obj{{form:prop, want:type(prop), seld:type(ctxt), \
         from:obj{{form:test, want:type(docu), from:null(), \
         seld:cmpd{{relo:'=   ', \
         obj1:obj{{form:prop, want:type(prop), seld:type(ppth), from:exmn()}}, \
         obj2:@}}}}}}}}, data:{points}"
    );
    CString::new(format).expect("no NUL in a fixed format")
}

/// The POSIX path of a local `file://` URL (`AXDocument`), percent-decoded. Anything that is
/// not a plain local absolute path is refused.
pub(crate) fn file_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') || rest.contains(['?', '#']) {
        return None;
    }
    let raw = rest.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            let hex = std::str::from_utf8(raw.get(i + 1..i + 3)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    (!path.chars().any(char::is_control)).then_some(path)
}

/// What an Apple Event status means to the caller.
fn status_error(status: i32, what: &str) -> DriverError {
    match status {
        NOT_PERMITTED | WOULD_ASK => DriverError::Permission("automation".into()),
        // procNotFound, connectionInvalid: the app is gone.
        -600 | -609 => DriverError::NotFound(format!("{what}: app not running")),
        // errAETimeout.
        -1712 => DriverError::Timeout,
        // errAENoSuchObject, errAEIllegalIndex: no such document.
        -1728 | -1719 => DriverError::NotFound(format!("{what}: no such document")),
        other => DriverError::Protocol(format!("{what}: Apple Event error {other}")),
    }
}

fn pid_address(pid: i32) -> Result<Desc, DriverError> {
    let mut desc = Desc::new();
    // SAFETY: `pid` outlives the call, which copies its 4 bytes into the boxed descriptor.
    let err = unsafe { AECreateDesc(TYPE_PID, (&raw const pid).cast(), 4, desc.out()) };
    if err != 0 {
        return Err(status_error(i32::from(err), "address"));
    }
    Ok(desc)
}

/// The size event for app `pid`, built locally: nothing is sent.
fn size_event(pid: i32, path: &str, points: u32) -> Result<Desc, DriverError> {
    let mut text = Desc::new();
    // SAFETY: the bytes outlive the call, which copies them into the boxed descriptor.
    let err = unsafe {
        AECreateDesc(
            TYPE_UTF8,
            path.as_ptr().cast(),
            path.len() as isize,
            text.out(),
        )
    };
    if err != 0 {
        return Err(status_error(i32::from(err), "path"));
    }
    let format = size_format(points);
    let mut event = Desc::new();
    let mut error = AEBuildError {
        error: 0,
        position: 0,
    };
    // SAFETY: every pointer is live for the call; the one `@` takes the path descriptor.
    let status = unsafe {
        AEBuildAppleEvent(
            CORE_SUITE,
            SET_DATA,
            TYPE_PID,
            (&raw const pid).cast(),
            4,
            AUTO_RETURN_ID,
            ANY_TRANSACTION,
            event.out(),
            &mut error,
            format.as_ptr(),
            text.ptr(),
        )
    };
    if status != 0 {
        return Err(DriverError::Protocol(format!(
            "size event: build error {} at {}",
            error.error, error.position
        )));
    }
    Ok(event)
}

/// Asks macOS whether this process may send app `pid` the set-data event. With `ask`, the
/// first time shows the user the one-time consent prompt and waits for the answer.
fn permission(pid: i32, ask: bool) -> i32 {
    let Ok(address) = pid_address(pid) else {
        return NOT_PERMITTED;
    };
    // SAFETY: a live address descriptor.
    unsafe {
        AEDeterminePermissionToAutomateTarget(address.ptr(), CORE_SUITE, SET_DATA, u8::from(ask))
    }
}

/// Whether [`set_font_size`] can reach this window: a saved TextEdit RTF, and an Automation
/// grant that is given or not yet asked for. Never prompts.
pub(crate) fn may_set_font_size(win: &WindowInfo) -> bool {
    crate::driver::format_supported(win, true)
        && win.win.pid > 0
        && matches!(permission(win.win.pid, false), 0 | WOULD_ASK)
}

/// Sets every character of `win`'s document to `points`. The document is the one this exact
/// window shows (its `AXDocument`), named by path. The effect is unverifiable here: the caller
/// reads the sizes back.
pub(crate) fn set_font_size(
    win: &WindowInfo,
    points: u32,
    timeout: Duration,
) -> Result<ActionOutcome, DriverError> {
    if !crate::driver::format_supported(win, true) || win.win.pid <= 0 {
        return Err(DriverError::NotFound("no scripting route".into()));
    }
    let url = crate::ax::rich_text_url(win, timeout)
        .ok_or_else(|| DriverError::NotFound("document".into()))?;
    let path = file_path(&url).ok_or_else(|| DriverError::NotFound("document path".into()))?;
    let allowed = permission(win.win.pid, true);
    if allowed != 0 {
        return Err(status_error(allowed, "automation"));
    }
    let event = size_event(win.win.pid, &path, points)?;
    let mut reply = Desc::new();
    // SAFETY: live event and reply descriptors, both boxed in place.
    let status = unsafe { AESendMessage(event.ptr(), reply.out(), SEND_MODE, REPLY_TICKS) };
    if status != 0 {
        return Err(status_error(status, "set size"));
    }
    let mut number: i32 = 0;
    let mut actual_type = 0u32;
    let mut size = 0isize;
    // SAFETY: a live reply; `number` holds the 4 bytes asked for.
    let read = unsafe {
        AEGetParamPtr(
            reply.ptr(),
            KEY_ERROR_NUMBER,
            TYPE_SINT32,
            &mut actual_type,
            (&raw mut number).cast(),
            4,
            &mut size,
        )
    };
    if read == 0 && number != 0 {
        return Err(status_error(number, "set size"));
    }
    Ok(ActionOutcome {
        ok: true,
        background: true,
        effect: Effect::Unverifiable,
        detail: "set the font size".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn AEPrintDescToHandle(desc: *const AEDesc, out: *mut *mut *mut c_char) -> i32;
        fn DisposeHandle(handle: *mut *mut c_char);
    }

    /// The event as AppleScript's debugger prints it.
    fn printed(desc: &Desc) -> String {
        let mut handle: *mut *mut c_char = std::ptr::null_mut();
        // SAFETY: a live descriptor; the handle is ours to dispose of.
        unsafe {
            assert_eq!(AEPrintDescToHandle(desc.ptr(), &mut handle), 0);
            let text = std::ffi::CStr::from_ptr(*handle)
                .to_string_lossy()
                .into_owned();
            DisposeHandle(handle);
            text
        }
    }

    #[test]
    fn the_size_event_builds_locally_and_names_the_document_by_path() {
        // Building parses the format; nothing is sent to any app.
        let event = size_event(
            std::process::id() as i32,
            "/Users/me/WingsuitTests/memo.rtf",
            14,
        )
        .expect("the event builds");
        let text = printed(&event);
        for part in [
            "'core'\\'setd'",
            "'ptsz'",
            "'ctxt'",
            "'docu'",
            "'ppth'",
            "'test'",
        ] {
            assert!(text.contains(part), "{part} missing in {text}");
        }
        assert!(text.contains("/Users/me/WingsuitTests/memo.rtf"), "{text}");
        assert!(text.contains("'data':14"), "{text}");
    }

    #[test]
    fn descriptors_survive_their_wrappers_moving() {
        // A bitwise move of an AEDesc crashes the framework; moving the box must not.
        let events: Vec<Desc> = (12..15)
            .map(|n| size_event(std::process::id() as i32, "/tmp/memo.rtf", n).unwrap())
            .collect();
        let last = events.into_iter().last().unwrap();
        assert!(printed(&last).contains("'data':14"));
    }

    #[test]
    fn a_path_with_quotes_or_braces_stays_one_parameter() {
        let path = "/tmp/a 'b' {c}, data:99.rtf";
        let event = size_event(std::process::id() as i32, path, 12).expect("the event builds");
        let text = printed(&event);
        // The whole path arrives as one UTF-8 string; nothing in it is parsed as the format.
        assert!(text.contains(&format!("'utf8'\"{path}\"")), "{text}");
        assert!(text.ends_with("'data':12 }"), "{text}");
        assert_eq!(text.matches("'data':").count(), 1, "{text}");
    }

    #[test]
    fn only_a_plain_local_file_url_gives_a_path() {
        assert_eq!(
            file_path("file:///Users/me/My%20Notes/memo.rtf").as_deref(),
            Some("/Users/me/My Notes/memo.rtf")
        );
        assert_eq!(
            file_path("file://localhost/tmp/caf%C3%A9.rtf").as_deref(),
            Some("/tmp/café.rtf")
        );
        for bad in [
            "https://example.com/memo.rtf",
            "file://server/share/memo.rtf",
            "file:///tmp/memo.rtf?x=1",
            "file:///tmp/memo.rtf#top",
            "file:///tmp/bad%2",
            "file:///tmp/bad%zz.rtf",
            "file:///tmp/nul%00.rtf",
            "file:///tmp/bad%FF.rtf",
            "file:relative.rtf",
        ] {
            assert_eq!(file_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn apple_event_statuses_map_to_what_the_caller_can_do() {
        assert_eq!(
            status_error(NOT_PERMITTED, "x"),
            DriverError::Permission("automation".into())
        );
        assert_eq!(
            status_error(WOULD_ASK, "x"),
            DriverError::Permission("automation".into())
        );
        assert_eq!(status_error(-1712, "x"), DriverError::Timeout);
        assert!(matches!(status_error(-600, "x"), DriverError::NotFound(_)));
        assert!(matches!(status_error(-1728, "x"), DriverError::NotFound(_)));
        assert!(matches!(status_error(-50, "x"), DriverError::Protocol(_)));
    }

    #[test]
    fn the_route_is_only_for_a_saved_rich_text_document() {
        let mut win = WindowInfo {
            win: wingsuit_proto::screen::WindowRef {
                pid: std::process::id() as i32,
                window_id: 1,
            },
            app_name: "TextEdit".into(),
            bundle_id: "com.apple.TextEdit".into(),
            title: "notes.txt".into(),
            frame: Default::default(),
            on_screen: true,
            focused: false,
        };
        // Refused before any Apple Event or permission check.
        assert!(!may_set_font_size(&win));
        assert!(matches!(
            set_font_size(&win, 14, Duration::from_millis(10)),
            Err(DriverError::NotFound(_))
        ));
        win.bundle_id = "com.apple.Preview".into();
        win.title = "scan.png".into();
        assert!(!may_set_font_size(&win));
    }
}
