import AppKit
import CoreGraphics
import Foundation

// The one listen-only session event tap (reference §5.4). It never consumes or changes an event.
// - Mouse-down, key-down and scroll in other apps' windows become `user.activity`: the core pauses only
//   the agent leasing that window (takeover). At most one per 100 ms per window.
// - Every key-down also goes to Hotkeys for Esc Esc.
// It needs Input Monitoring. `start()` creates the tap only when the silent check says it is granted;
// it never asks (onboarding does). Events are ignored while Wingsuit's own panel or settings window is
// key, and for Wingsuit's own windows.

/// At most one report per window per 100 ms.
struct ActivityThrottle {
    static let intervalNs: UInt64 = 100_000_000
    private var lastSent: [WindowRef: UInt64] = [:]

    mutating func allow(_ win: WindowRef, tNs: UInt64) -> Bool {
        if let last = lastSent[win], tNs >= last, tNs - last < Self.intervalNs { return false }
        lastSent[win] = tNs
        if lastSent.count > 256 {  // forget windows not heard from in a second
            lastSent = lastSent.filter { tNs < $0.value || tNs - $0.value < 1_000_000_000 }
        }
        return true
    }
}

enum ActivityFilter {
    /// Only other apps' windows, and not while the user is typing into Wingsuit itself.
    static func shouldReport(targetPid: Int32, ownPid: Int32, ownPanelIsKey: Bool) -> Bool {
        targetPid > 0 && targetPid != ownPid && !ownPanelIsKey
    }
}

/// Window lookups from the window server.
enum WindowLookup {
    private static func onScreenWindows() -> [[String: Any]] {
        (CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
            as? [[String: Any]]) ?? []
    }

    /// The front-most normal (layer 0) window of `pid`: where a key-down goes.
    static func frontWindow(pid: Int32) -> UInt32? {
        for w in onScreenWindows() {
            guard (w[kCGWindowOwnerPID as String] as? Int32) == pid,
                  (w[kCGWindowLayer as String] as? Int) == 0,
                  let n = w[kCGWindowNumber as String] as? UInt32 else { continue }
            return n
        }
        return nil
    }

    /// The pid that owns window `n`, from the window list.
    static func owner(of n: UInt32) -> Int32? {
        let info = CGWindowListCopyWindowInfo([.optionIncludingWindow], CGWindowID(n)) as? [[String: Any]]
        return info?.first?[kCGWindowOwnerPID as String] as? Int32
    }

    /// The front-most normal window under `point` (global, top-left) and its owner.
    static func window(at point: CGPoint) -> WindowRef? {
        for w in onScreenWindows() {
            guard (w[kCGWindowLayer as String] as? Int) == 0,
                  let pid = w[kCGWindowOwnerPID as String] as? Int32,
                  let n = w[kCGWindowNumber as String] as? UInt32,
                  let b = w[kCGWindowBounds as String] as? [String: Any],
                  let rect = CGRect(dictionaryRepresentation: b as CFDictionary),
                  rect.contains(point) else { continue }
            return WindowRef(pid: pid, windowId: n)
        }
        return nil
    }
}

final class InputTap {
    /// Every key-down: keycode, auto-repeat, time. For Esc Esc.
    var onKeyDown: (Int64, Bool, UInt64) -> Void = { _, _, _ in }
    /// A `user.activity` message, already filtered and throttled.
    var onActivity: (ShellMsg) -> Void = { _ in }
    /// Whether one of Wingsuit's own windows has the keyboard (panel, settings).
    var ownPanelIsKey: () -> Bool = { false }

    private let log = Log("tap")
    private var tap: CFMachPort?
    private var source: CFRunLoopSource?
    private var throttle = ActivityThrottle()
    private let ownPid = ProcessInfo.processInfo.processIdentifier
    /// The last key-down's window, reused for typing in the same app for 100 ms.
    private var keyWindowCache: (pid: Int32, win: UInt32, tNs: UInt64)?

    /// The silent Input Monitoring check. Never prompts.
    static var permitted: Bool { CGPreflightListenEventAccess() }

    var isRunning: Bool { tap != nil }

    /// Creates the tap if Input Monitoring is granted. Returns false (and asks nothing) otherwise.
    @discardableResult
    func start() -> Bool {
        guard tap == nil else { return true }
        guard Self.permitted else {
            log.notice("no Input Monitoring yet: Esc Esc and takeover are off until setup grants it")
            return false
        }
        var mask: CGEventMask = 0
        for t: CGEventType in [.leftMouseDown, .rightMouseDown, .otherMouseDown, .keyDown, .scrollWheel] {
            mask |= 1 << CGEventMask(t.rawValue)
        }
        let me = Unmanaged.passUnretained(self).toOpaque()
        let callback: CGEventTapCallBack = { _, type, event, userInfo in
            if let userInfo {
                Unmanaged<InputTap>.fromOpaque(userInfo).takeUnretainedValue().handle(type, event)
            }
            return Unmanaged.passUnretained(event)
        }
        guard let port = CGEvent.tapCreate(tap: .cgAnnotatedSessionEventTap, place: .headInsertEventTap,
                                           options: .listenOnly, eventsOfInterest: mask,
                                           callback: callback, userInfo: me) else {
            log.error("could not create the event tap")
            return false
        }
        let src = CFMachPortCreateRunLoopSource(nil, port, 0)
        CFRunLoopAddSource(CFRunLoopGetMain(), src, .commonModes)
        CGEvent.tapEnable(tap: port, enable: true)
        tap = port
        source = src
        log.info("event tap on")
        return true
    }

    func stop() {
        if let tap { CGEvent.tapEnable(tap: tap, enable: false) }
        if let source { CFRunLoopRemoveSource(CFRunLoopGetMain(), source, .commonModes) }
        tap = nil
        source = nil
    }

    private func handle(_ type: CGEventType, _ event: CGEvent) {
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            if let tap { CGEvent.tapEnable(tap: tap, enable: true) }
            return
        }
        // event.timestamp is ns on the CLOCK_UPTIME_RAW base (reference §5.11).
        let t = event.timestamp > 0 ? UInt64(event.timestamp) : nowNs()
        let kind: ActivityKind
        switch type {
        case .keyDown:
            kind = .keyDown
            onKeyDown(event.getIntegerValueField(.keyboardEventKeycode),
                      event.getIntegerValueField(.keyboardEventAutorepeat) != 0, t)
        case .leftMouseDown, .rightMouseDown, .otherMouseDown:
            kind = .mouseDown
        case .scrollWheel:
            kind = .scroll
        default:
            return
        }
        guard let win = window(for: event, kind: kind, tNs: t),
              ActivityFilter.shouldReport(targetPid: win.pid, ownPid: ownPid, ownPanelIsKey: ownPanelIsKey()),
              throttle.allow(win, tNs: t) else { return }
        let p = event.location  // global, top-left origin
        onActivity(.userActivity(win: win, kind: kind, x: Double(p.x), y: Double(p.y), tNs: t))
    }

    /// The window the event lands in. Mouse events carry it on the annotated tap; key-downs carry only
    /// the target pid, so it is that app's front window.
    private func window(for event: CGEvent, kind: ActivityKind, tNs: UInt64) -> WindowRef? {
        let pid = Int32(truncatingIfNeeded: event.getIntegerValueField(.eventTargetUnixProcessID))
        if kind == .keyDown {
            guard pid > 0, pid != ownPid else { return nil }
            if let c = keyWindowCache, c.pid == pid, tNs >= c.tNs, tNs - c.tNs < ActivityThrottle.intervalNs {
                return WindowRef(pid: pid, windowId: c.win)
            }
            guard let n = WindowLookup.frontWindow(pid: pid) else { return nil }
            keyWindowCache = (pid, n, tNs)
            return WindowRef(pid: pid, windowId: n)
        }
        let n = UInt32(truncatingIfNeeded:
            event.getIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent))
        let point = event.location
        return TakeoverWindow.resolve(targetPid: pid, underPointer: n, owner: WindowLookup.owner(of:),
                                      fallback: { WindowLookup.window(at: point) })
    }
}

/// The window a mouse-down lands in, for takeover. Pure but for the injected lookups.
///
/// The event's window can be one that does not take the click, such as Wingsuit's own click-through
/// overlay while an agent acts. A window counts only when its owner (from the window list) is the
/// app the event goes to; otherwise the window is looked up by point among normal windows.
enum TakeoverWindow {
    static func resolve(targetPid: Int32, underPointer n: UInt32, owner: (UInt32) -> Int32?,
                        fallback: () -> WindowRef?) -> WindowRef? {
        if n != 0, targetPid > 0, owner(n) == targetPid { return WindowRef(pid: targetPid, windowId: n) }
        return fallback()
    }
}
