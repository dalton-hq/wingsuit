import AppKit
import Foundation

// frontmost-sampler --interval-ms 10 --duration-ms N
//
// Prints one line, `{t_ns} {bundle_id}`, for the first sample and for each change of
// NSWorkspace.shared.frontmostApplication, for N ms, then exits 0. `t_ns` is CLOCK_UPTIME_RAW,
// the clock of every Wingsuit span. Lines are flushed as they are printed, so a sampler that is
// killed early has already printed everything it saw.
//
// It only observes: no window, no activation, no events, no permission needed. Used by the
// zero-stolen-focus e2e test (crates/core/tests/e2e_focus.rs).

@main
enum FrontmostSampler {
    static func main() {
        let opts: SamplerOptions
        do {
            opts = try parseSamplerArgs(Array(CommandLine.arguments.dropFirst()))
        } catch {
            FileHandle.standardError.write(Data("frontmost-sampler: \(error)\n".utf8))
            exit(2)
        }
        setvbuf(stdout, nil, _IOLBF, 0)

        let workspace = NSWorkspace.shared
        let interval = Double(opts.intervalMs) / 1000
        let end = Date().addingTimeInterval(Double(opts.durationMs) / 1000)
        var tracker = ChangeTracker()
        while true {
            // frontmostApplication is updated by workspace notifications on this run loop:
            // spinning it between samples is what keeps the answer current.
            let id = workspace.frontmostApplication?.bundleIdentifier
            if tracker.observe(id) {
                print(sampleLine(tNs: clock_gettime_nsec_np(CLOCK_UPTIME_RAW), bundleId: id))
            }
            let now = Date()
            if now >= end { break }
            RunLoop.current.run(until: min(end, now.addingTimeInterval(interval)))
        }
        exit(0)
    }
}
