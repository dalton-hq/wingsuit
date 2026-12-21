import AVFoundation
import AppKit
import ApplicationServices
import CoreGraphics

// The only place the shell asks macOS for a permission (docs/reference/apple-shell-apis.md §6); a
// test checks that no other source file makes a prompting call. `snapshot()` makes only the silent
// checks and is safe to call every second. `perform` makes the prompt calls, and only ever runs
// because the user pressed a button in Setup or Privacy: ⌥Space and the panel's mic never ask, they
// put a note on the bar (MicGate). The local app built by make dev uses the same permission checks.

enum PermissionProbe {
    /// The silent checks: none of these prompts.
    static func snapshot() -> PermissionSnapshot {
        let mic: MicStatus
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized: mic = .authorized
        case .notDetermined: mic = .notDetermined
        default: mic = .denied  // denied or restricted: macOS won't ask again
        }
        return PermissionSnapshot(mic: mic,
                                  accessibility: AXIsProcessTrusted(),
                                  inputMonitoring: CGPreflightListenEventAccess(),
                                  screenRecording: CGPreflightScreenCaptureAccess())
    }

    /// The system call behind a request, pane or relaunch effect. Other effects are not the probe's.
    static func perform(_ effect: SetupEffect) {
        switch effect {
        case .requestMicrophone:
            AVCaptureDevice.requestAccess(for: .audio) { _ in }  // the window's poll sees the answer
        case .requestAccessibility:
            let prompt = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
            _ = AXIsProcessTrustedWithOptions([prompt: true] as CFDictionary)
        case .requestInputMonitoring:
            _ = CGRequestListenEventAccess()
        case .requestScreenRecording:
            _ = CGRequestScreenCaptureAccess()
        case let .openPane(url):
            if let url = URL(string: url) { NSWorkspace.shared.open(url) }
        case .relaunch:
            relaunch()
        case .sendDoctorRequest, .sendConsent, .persistCompleted, .close:
            break
        }
    }

    /// Starts a fresh copy of the app once this one has exited, then quits this one. Only from the
    /// user's "Relaunch Wingsuit". A detached shell waits for this pid to go, so the new copy never
    /// meets this one (its ⌥Space registration, its core).
    static func relaunch() {
        let sh = Process()
        let args = RelaunchCommand.arguments(waitingFor: ProcessInfo.processInfo.processIdentifier,
                                             bundlePath: Bundle.main.bundlePath)
        sh.executableURL = URL(fileURLWithPath: args[0])
        sh.arguments = Array(args.dropFirst())
        do {
            try sh.run()
        } catch {
            Log("setup").error("relaunch failed: \(error)")
            return
        }
        NSApp.terminate(nil)
    }
}

/// The relaunch's command line, pure: `/bin/sh -c` waits while the old pid lives, then opens a new
/// copy. The pid and the path are single-quoted for the shell.
enum RelaunchCommand {
    static func arguments(waitingFor pid: Int32, bundlePath: String) -> [String] {
        ["/bin/sh", "-c",
         "while kill -0 \(quote(String(pid))) 2>/dev/null; do sleep 0.1; done; exec /usr/bin/open -n \(quote(bundlePath))"]
    }

    /// `s` as one single-quoted shell word: each `'` becomes `'\''`.
    static func quote(_ s: String) -> String {
        "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }
}
