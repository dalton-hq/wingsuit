import Darwin

// The one clock: CLOCK_UPTIME_RAW nanoseconds, the same as the core's `wingsuit_proto::clock::now_ns()`.
// It equals mach_absolute_time() scaled by the timebase, and CGEvent.timestamp uses the same base.

/// Nanoseconds from `CLOCK_UPTIME_RAW` (does not advance during sleep).
func nowNs() -> UInt64 {
    clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
}

private let timebase: mach_timebase_info_data_t = {
    var tb = mach_timebase_info_data_t()
    mach_timebase_info(&tb)
    return tb
}()

/// Converts mach host ticks (`AVAudioTime.hostTime`, `mach_absolute_time()`) to nanoseconds on the same clock.
func hostTimeToNs(_ ticks: UInt64) -> UInt64 {
    let tb = timebase
    if tb.numer == tb.denom { return ticks }
    // 128-bit multiply so long uptimes cannot overflow before the divide.
    let wide = ticks.multipliedFullWidth(by: UInt64(tb.numer))
    return UInt64(tb.denom).dividingFullWidth((high: wide.high, low: wide.low)).quotient
}
