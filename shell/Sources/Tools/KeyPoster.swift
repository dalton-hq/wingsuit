import AppKit
import ApplicationServices
import Foundation

// key-poster esc-esc [--gap-ms 120] --expect-frontmost BUNDLE_ID
// key-poster type TEXT [--interval-ms 30] --expect-frontmost BUNDLE_ID
//
// Posts synthetic key events at the HID level, so they reach the frontmost app the way the
// user's own keys would, through every event tap (Wingsuit's Esc Esc tap included). Only the
// e2e tests run it, and only into an app they made frontmost on purpose (Stickies):
// - It refuses to start unless BUNDLE_ID is the frontmost app (exit 3).
// - It checks again before every key and stops the moment another app is frontmost (exit 4),
//   so it never types into an app it was not meant for. That also means focus moved.
// - Posting needs Accessibility for the process that runs it (the terminal). Without it macOS
//   drops the events silently, so it checks first, without prompting, and exits 5.
// Prints `{t_ns} esc` for each Esc key-down, or `{t_ns} typed {n}` at the end, on CLOCK_UPTIME_RAW.

@main
enum KeyPoster {
    static func main() {
        let command: KeyCommand
        do {
            command = try parseKeyPosterArgs(Array(CommandLine.arguments.dropFirst()))
        } catch {
            fail("\(error)", code: 2)
        }
        setvbuf(stdout, nil, _IOLBF, 0)
        guard AXIsProcessTrusted() else {
            fail("this process may not post keys: give the app that runs it (your terminal) Accessibility "
                + "in System Settings > Privacy & Security > Accessibility", code: 5)
        }
        guard let source = CGEventSource(stateID: .hidSystemState) else {
            fail("no event source", code: 1)
        }
        switch command {
        case let .escEsc(gapMs, expect):
            guardFrontmost(expect, done: 0)
            press(.keycode(escKeycode), source: source)
            print("\(now()) esc")
            sleepMs(gapMs)
            guardFrontmost(expect, done: 1)
            press(.keycode(escKeycode), source: source)
            print("\(now()) esc")
        case let .type(text, intervalMs, expect):
            var n = 0
            for stroke in keyStrokes(for: text) {
                guardFrontmost(expect, done: n)
                press(stroke, source: source)
                n += 1
                sleepMs(intervalMs)
            }
            print("\(now()) typed \(n)")
        }
        exit(0)
    }

    /// Exits 3 (before the first key) or 4 (after `done` keys) unless `bundleId` is frontmost.
    static func guardFrontmost(_ bundleId: String, done: Int) {
        // frontmostApplication is refreshed by workspace notifications on this run loop.
        RunLoop.current.run(until: Date())
        let front = NSWorkspace.shared.frontmostApplication?.bundleIdentifier ?? "-"
        guard front != bundleId else { return }
        if done == 0 {
            fail("\(bundleId) is not the frontmost app (\(front) is): posted nothing", code: 3)
        }
        fail("the frontmost app changed to \(front) after \(done) keys: stopped", code: 4)
    }

    /// Key down then key up.
    static func press(_ stroke: KeyStroke, source: CGEventSource) {
        for down in [true, false] {
            let event: CGEvent?
            switch stroke {
            case let .keycode(code):
                event = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)
            case let .unicode(units):
                event = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: down)
                units.withUnsafeBufferPointer { buf in
                    event?.keyboardSetUnicodeString(stringLength: buf.count, unicodeString: buf.baseAddress)
                }
            }
            event?.post(tap: .cghidEventTap)
            usleep(2_000)
        }
    }

    static func now() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }

    static func sleepMs(_ ms: Int) {
        if ms > 0 { usleep(useconds_t(ms) * 1_000) }
    }

    static func fail(_ message: String, code: Int32) -> Never {
        FileHandle.standardError.write(Data("key-poster: \(message)\n".utf8))
        exit(code)
    }
}
