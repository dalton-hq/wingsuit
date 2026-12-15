// Carbon hotkey: GetApplicationEventTarget vs GetEventDispatcherTarget, tested with plain F19
// (no modifiers, so a synthetic post can never combine with the user's real keystrokes).
import AppKit
import Carbon.HIToolbox

let t0 = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
func log(_ s: String) { let b = t0; print(String(format: "[%7.1f] ", Double(clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - b) / 1e6) + s); fflush(stdout) }
nonisolated(unsafe) var fired: [String] = []

@MainActor final class D: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ n: Notification) {
        let useDispatcher = CommandLine.arguments.contains("--dispatcher")
        let target = useDispatcher ? GetEventDispatcherTarget() : GetApplicationEventTarget()
        var spec = [EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed)),
                    EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyReleased))]
        let h: EventHandlerUPP = { _, ev, _ in
            let k = GetEventKind(ev) == UInt32(kEventHotKeyPressed) ? "pressed" : "released"
            fired.append(k); log("HOTKEY \(k)"); return noErr
        }
        log("target=\(useDispatcher ? "GetEventDispatcherTarget" : "GetApplicationEventTarget") install=\(InstallEventHandler(target, h, 2, &spec, nil, nil))")
        var ref: EventHotKeyRef?
        log("register F19 status=\(RegisterEventHotKey(UInt32(kVK_F19), 0, EventHotKeyID(signature: OSType(0x5753_5554), id: 7), target, 0, &ref))")
        let src = CGEventSource(stateID: .hidSystemState)
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(300))
            CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(kVK_F19), keyDown: true)?.post(tap: .cghidEventTap)
            try? await Task.sleep(for: .milliseconds(120))
            CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(kVK_F19), keyDown: false)?.post(tap: .cghidEventTap)
            try? await Task.sleep(for: .milliseconds(400))
            log("fired=\(fired)")
            NSApp.terminate(nil)
        }
    }
}
@main struct M { @MainActor static func main() { let a = NSApplication.shared; a.setActivationPolicy(.accessory); let d = D(); a.delegate = d; withExtendedLifetime(d) { a.run() } } }
