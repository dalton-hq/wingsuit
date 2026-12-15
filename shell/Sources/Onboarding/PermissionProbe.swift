import AVFoundation
import AppKit
import ApplicationServices
import CoreGraphics

// The only place the shell asks macOS for a permission (docs/reference/apple-shell-apis.md §6).
// `snapshot()` makes only the silent checks and is safe to call every second. `perform` makes the
// prompt calls, and only ever runs because the user pressed a button in the setup window. Tests,
// snapshots and dev runs never call either.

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

    /// Starts a fresh copy of the app, then quits this one. Only from the user's "Relaunch Wingsuit".
    static func relaunch() {
        let open = Process()
        open.executableURL = URL(fileURLWithPath: "/usr/bin/open")
        open.arguments = ["-n", Bundle.main.bundlePath]
        do {
            try open.run()
        } catch {
            Log("setup").error("relaunch failed: \(error)")
            return
        }
        NSApp.terminate(nil)
    }
}
