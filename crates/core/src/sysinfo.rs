//! Facts about this Mac that pick defaults.

use std::ffi::CStr;

/// Physical memory in bytes (`sysctlbyname("hw.memsize")`). 0 if the call fails,
/// which makes every RAM-aware default fall back to the small-Mac choice.
pub fn total_ram_bytes() -> u64 {
    const NAME: &CStr = c"hw.memsize";
    let mut value: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: `NAME` is NUL-terminated, `value` is a valid u64 buffer of `len` bytes,
    // and no new value is set (null pointer, length 0).
    let rc = unsafe {
        libc::sysctlbyname(
            NAME.as_ptr(),
            (&raw mut value).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || len != std::mem::size_of::<u64>() {
        return 0;
    }
    value
}
