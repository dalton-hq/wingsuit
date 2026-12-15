// Inside Wingsuit.app with no TCC grants: can a listen-only tap for MOUSE events be created, and does it
// receive events? (Keyboard taps are not attempted: they would raise the Input Monitoring prompt.)
import AppKit
import ApplicationServices
nonisolated(unsafe) var n = 0
nonisolated(unsafe) var lastWin: Int64 = 0
@main struct BundleTap {
    @MainActor static func main() async {
        setvbuf(stdout, nil, _IONBF, 0)
        print("ListenEvent preflight:", CGPreflightListenEventAccess(), "AX:", AXIsProcessTrusted())
        let mask: CGEventMask = (1 << CGEventType.mouseMoved.rawValue) | (1 << CGEventType.leftMouseDown.rawValue)
        let tap = CGEvent.tapCreate(tap: .cgAnnotatedSessionEventTap, place: .headInsertEventTap, options: .listenOnly, eventsOfInterest: mask,
                                    callback: { _, _, e, _ in n += 1; lastWin = e.getIntegerValueField(.mouseEventWindowUnderMousePointer); return Unmanaged.passUnretained(e) }, userInfo: nil)
        print("mouse-only listen tap created:", tap != nil)
        if let tap {
            CFRunLoopAddSource(CFRunLoopGetMain(), CFMachPortCreateRunLoopSource(nil, tap, 0), .commonModes)
            CGEvent.tapEnable(tap: tap, enable: true)
            try? await Task.sleep(for: .seconds(4))
            print("mouse events seen in 4 s:", n, "last window under pointer:", lastWin)
        }
        exit(0)
    }
}
