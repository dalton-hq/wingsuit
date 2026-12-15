//! The one clock: `CLOCK_UPTIME_RAW` nanoseconds.

unsafe extern "C" {
    // Declared here because the `libc` crate exposes `CLOCK_UPTIME_RAW` but not
    // this function. It lives in libSystem (macOS 10.12+), already linked.
    fn clock_gettime_nsec_np(clock_id: libc::clockid_t) -> u64;
}

/// Nanoseconds from `CLOCK_UPTIME_RAW` (does not advance during sleep).
/// Swift uses `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)`, so both sides agree.
pub fn now_ns() -> u64 {
    // SAFETY: plain libc call taking and returning integers.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
}
