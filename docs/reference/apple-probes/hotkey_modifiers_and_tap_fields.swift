// WARNING: posts synthetic ⌃⌥⌘ modifier key events. Do not run while someone is typing: the
// modifiers can combine with real keystrokes. Result on this Mac: Carbon hotkeys with modifiers did
// NOT fire for synthetic events (3 variants); the annotated session tap fills window-under-pointer.
// Focused test: does a Carbon RegisterEventHotKey hotkey fire for synthetic CGEvents, and which
// event-tap location fills in the window-under-pointer fields? Uses ⌃⌥⌘F19 so a miss types nothing.
import AppKit
import Carbon.HIToolbox

let t0 = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
func log(_ s: String) { let b = t0; print(String(format: "[%7.1f] ", Double(clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - b) / 1e6) + s); fflush(stdout) }
nonisolated(unsafe) var fired: [String] = []
nonisolated(unsafe) var taps: [CFMachPort] = []

func register(_ key: Int, _ mods: Int, id: UInt32, target: EventTargetRef) -> (OSStatus, EventHotKeyRef?) {
    var ref: EventHotKeyRef?
    let st = RegisterEventHotKey(UInt32(key), UInt32(mods), EventHotKeyID(signature: OSType(0x5753_5554), id: id), target, 0, &ref)
    return (st, ref)
}

func addTap(_ loc: CGEventTapLocation, name: String) {
    let mask: CGEventMask = (1 << CGEventType.mouseMoved.rawValue) | (1 << CGEventType.keyDown.rawValue)
    let cb: CGEventTapCallBack = { _, type, event, refcon in
        let name = refcon.map { Unmanaged<NSString>.fromOpaque($0).takeUnretainedValue() as String } ?? "?"
        log("\(name): type=\(type.rawValue) key=\(event.getIntegerValueField(.keyboardEventKeycode)) pid=\(event.getIntegerValueField(.eventTargetUnixProcessID)) winUnder=\(event.getIntegerValueField(.mouseEventWindowUnderMousePointer)) winCanHandle=\(event.getIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent))")
        return Unmanaged.passUnretained(event)
    }
    let ref = Unmanaged.passRetained(name as NSString).toOpaque()
    guard let tap = CGEvent.tapCreate(tap: loc, place: .headInsertEventTap, options: .listenOnly, eventsOfInterest: mask, callback: cb, userInfo: ref) else { log("tap \(name) failed"); return }
    CFRunLoopAddSource(CFRunLoopGetMain(), CFMachPortCreateRunLoopSource(nil, tap, 0), .commonModes)
    CGEvent.tapEnable(tap: tap, enable: true); taps.append(tap)
}

@MainActor final class D: NSObject, NSApplicationDelegate {
    var overlay: NSWindow?
    func applicationDidFinishLaunching(_ n: Notification) {
        log("launch: NSApp.isActive=\(NSApp.isActive) current.isActive=\(NSRunningApplication.current.isActive) frontmost=\(NSWorkspace.shared.frontmostApplication?.localizedName ?? "?")")
        var spec = [EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed)),
                    EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyReleased))]
        let h: EventHandlerUPP = { _, ev, _ in
            var hk = EventHotKeyID()
            GetEventParameter(ev, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID), nil, MemoryLayout<EventHotKeyID>.size, nil, &hk)
            let k = GetEventKind(ev) == UInt32(kEventHotKeyPressed) ? "pressed" : "released"
            fired.append("id\(hk.id) \(k)"); log("HOTKEY id=\(hk.id) \(k)")
            return noErr
        }
        log("InstallEventHandler(app target)=\(InstallEventHandler(GetApplicationEventTarget(), h, 2, &spec, nil, nil))")
        let (s1, r1) = register(kVK_Space, optionKey, id: 1, target: GetApplicationEventTarget())
        log("register ⌥Space status=\(s1)")
        if let r1 { UnregisterEventHotKey(r1) }  // only checking availability; never post ⌥Space
        let (s2, _) = register(kVK_F19, controlKey | optionKey | cmdKey, id: 2, target: GetApplicationEventTarget())
        log("register ⌃⌥⌘F19 status=\(s2)")
        addTap(.cgSessionEventTap, name: "session")
        addTap(.cgAnnotatedSessionEventTap, name: "annotated")

        let s = NSScreen.main!
        let w = NSWindow(contentRect: s.frame, styleMask: .borderless, backing: .buffered, defer: false)
        w.isOpaque = false; w.backgroundColor = NSColor.red.withAlphaComponent(0.04); w.ignoresMouseEvents = true
        w.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.overlayWindow)))
        w.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]
        w.orderFrontRegardless(); overlay = w
        log("overlay win#=\(w.windowNumber)")

        let src = CGEventSource(stateID: .hidSystemState)
        let mods: CGEventFlags = [.maskControl, .maskAlternate, .maskCommand]
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(400))
            let p = NSEvent.mouseLocation
            log("NSWindow.windowNumber(at: mouse) = \(NSWindow.windowNumber(at: p, belowWindowWithWindowNumber: 0)) (overlay is \(w.windowNumber))")
            let loc = CGEvent(source: nil)!.location
            CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: loc, mouseButton: .left)?.post(tap: .cghidEventTap)
            try? await Task.sleep(for: .milliseconds(300))
            // A: flags only on the key event
            let d = CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(kVK_F19), keyDown: true)!; d.flags = mods; d.post(tap: .cghidEventTap)
            try? await Task.sleep(for: .milliseconds(150))
            let u = CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(kVK_F19), keyDown: false)!; u.flags = mods; u.post(tap: .cghidEventTap)
            try? await Task.sleep(for: .milliseconds(400))
            log("after A (flags on key event only): \(fired)")
            // B: real modifier key-downs first (flagsChanged), as a physical keyboard does
            for (k, f) in [(kVK_Control, CGEventFlags.maskControl), (kVK_Option, .maskAlternate), (kVK_Command, .maskCommand)] {
                let e = CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(k), keyDown: true)!; e.flags = f; e.post(tap: .cghidEventTap)
            }
            let d2 = CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(kVK_F19), keyDown: true)!; d2.flags = mods; d2.post(tap: .cghidEventTap)
            try? await Task.sleep(for: .milliseconds(150))
            let u2 = CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(kVK_F19), keyDown: false)!; u2.flags = mods; u2.post(tap: .cghidEventTap)
            for k in [kVK_Command, kVK_Option, kVK_Control] {
                let e = CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(k), keyDown: false)!; e.flags = []; e.post(tap: .cghidEventTap)
            }
            try? await Task.sleep(for: .milliseconds(400))
            log("after B (with modifier key events): \(fired)")
            // C: post at session tap instead of HID tap
            let d3 = CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(kVK_F19), keyDown: true)!; d3.flags = mods; d3.post(tap: .cgSessionEventTap)
            let u3 = CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(kVK_F19), keyDown: false)!; u3.flags = mods; u3.post(tap: .cgSessionEventTap)
            try? await Task.sleep(for: .milliseconds(400))
            log("after C (posted at session tap): \(fired)")
            log("end: NSApp.isActive=\(NSApp.isActive) current.isActive=\(NSRunningApplication.current.isActive) frontmost=\(NSWorkspace.shared.frontmostApplication?.localizedName ?? "?")")
            NSApp.terminate(nil)
        }
    }
}

@main struct M { @MainActor static func main() { let a = NSApplication.shared; a.setActivationPolicy(.accessory); let d = D(); a.delegate = d; withExtendedLifetime(d) { a.run() } } }
