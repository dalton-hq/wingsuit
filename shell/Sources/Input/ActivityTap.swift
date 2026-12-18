import AppKit
import CoreGraphics
import Foundation

// The one listen-only session event tap (reference §5.4). It never consumes or changes an event.
// - Mouse-down and key-down signal manual takeover in the target window.
// - Wheel and trackpad scrolling report a changed viewport so the core can re-observe it.
// - Every key-down also goes to Hotkeys for Esc Esc.
// It needs Input Monitoring. `start()` creates the tap only when the silent check says it is granted;
// it never asks (onboarding does). Activity inside Wingsuit stays local.

/// A scroll cannot hide the next takeover, or the other way round.
struct ActivityThrottle {
    static let intervalNs: UInt64 = 100_000_000
    private struct Channel: Hashable {
        let win: WindowRef
        let kind: ActivityKind
    }
    private var lastSent: [Channel: UInt64] = [:]

    mutating func allow(_ win: WindowRef, kind: ActivityKind, tNs: UInt64) -> Bool {
        let channel = Channel(win: win, kind: kind)
        if let last = lastSent[channel], tNs >= last, tNs - last < Self.intervalNs { return false }
        lastSent[channel] = tNs
        if lastSent.count > 256 {  // forget windows not heard from in a second
            lastSent = lastSent.filter { tNs < $0.value || tNs - $0.value < 1_000_000_000 }
        }
        return true
    }
}

/// Avoid walking the window list for every momentum tick at a stationary pointer.
/// Cache only this scroll observation. A click or key never relies on this lookup.
struct ScrollTarget {
    private var last: (pid: Int32, number: UInt32, point: CGPoint, tNs: UInt64, win: WindowRef)?

    mutating func resolve(pid: Int32, underPointer number: UInt32, point: CGPoint, tNs: UInt64,
                          lookup: () -> WindowRef?) -> WindowRef? {
        if let last, last.pid == pid, last.number == number, last.point == point,
           tNs >= last.tNs, tNs - last.tNs < ActivityThrottle.intervalNs {
            return last.win
        }
        last = nil
        guard let win = lookup(), pid <= 0 || win.pid == pid else { return nil }
        last = (pid, number, point, tNs, win)
        return win
    }
}

enum ActivityFilter {
    /// All phases of a wheel gesture, including trackpad momentum, arrive as scrollWheel.
    static func kind(for type: CGEventType) -> ActivityKind? {
        switch type {
        case .keyDown: return .keyDown
        case .leftMouseDown, .rightMouseDown, .otherMouseDown: return .mouseDown
        case .scrollWheel: return .scroll
        default: return nil
        }
    }

    /// Mirrors hands::daemon::read_pid. If the core started without its driver, a
    /// previous run's pid file may still exist. Trust only this core's own child.
    static func driverPid(home: String, corePid: Int32?) -> Int32? {
        struct PidFile: Decodable { let pid: Int32 }
        let file = URL(fileURLWithPath: home).appendingPathComponent("cua.pid")
        guard let corePid, corePid > 1, let data = try? Data(contentsOf: file) else { return nil }
        let text = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        guard let pid = Int32(text) ?? (try? JSONDecoder().decode(PidFile.self, from: data).pid),
              pid > 1 else { return nil }
        var info = proc_bsdshortinfo()
        let size = Int32(MemoryLayout<proc_bsdshortinfo>.size)
        guard proc_pidinfo(pid, PROC_PIDT_SHORTBSDINFO, 0, &info, size) == size,
              info.pbsi_ppid == UInt32(corePid) else { return nil }
        return pid
    }

    /// A background wheel can carry a target pid but no window number. Hit testing
    /// its point would report the covering window, which another agent may hold.
    static func fromDriver(sourcePid: Int32, driverPid: Int32?) -> Bool {
        sourcePid > 1 && sourcePid == driverPid
    }

    /// The person's keys go to the front app. A key-down aimed at an app in the background was
    /// posted there by a program (the agent's own driver among them), so it is never a takeover
    /// or half of Esc Esc. Keys to Wingsuit's own panel count (it takes the keyboard without
    /// taking the front), and so does a key with no known target or no known front app.
    static func personTyped(targetPid: Int32, frontPid: Int32?, ownPid: Int32) -> Bool {
        targetPid <= 0 || targetPid == ownPid || (frontPid.map { $0 == targetPid } ?? true)
    }

    /// The first click into another app reaches the tap before Ask or Settings resigns key.
    /// Only keyboard activity depends on which window has focus.
    static func shouldReport(targetPid: Int32, ownPid: Int32, ownPanelIsKey: Bool, kind: ActivityKind) -> Bool {
        targetPid > 0 && targetPid != ownPid && (kind != .keyDown || !ownPanelIsKey)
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
    /// The front app's pid: where the person's keys go.
    var frontPid: () -> Int32? = { NSWorkspace.shared.frontmostApplication?.processIdentifier }

    // Updated off the event tap, once the core has started its embedded driver.
    var driverPid: Int32?

    private let log = Log("tap")
    private var tap: CFMachPort?
    private var source: CFRunLoopSource?
    private var throttle = ActivityThrottle()
    private var scrollTarget = ScrollTarget()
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
        scrollTarget = ScrollTarget()
        keyWindowCache = nil
        throttle = ActivityThrottle()
    }

    private func handle(_ type: CGEventType, _ event: CGEvent) {
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            if let tap { CGEvent.tapEnable(tap: tap, enable: true) }
            return
        }
        // Discard only our driver's input, before Esc Esc, hit testing and throttling.
        // A real event immediately following it must still reach the pilot.
        let sourcePid = Int32(truncatingIfNeeded: event.getIntegerValueField(.eventSourceUnixProcessID))
        guard !ActivityFilter.fromDriver(sourcePid: sourcePid, driverPid: driverPid) else { return }
        // event.timestamp is ns on the CLOCK_UPTIME_RAW base (reference §5.11).
        let t = event.timestamp > 0 ? UInt64(event.timestamp) : nowNs()
        guard let kind = ActivityFilter.kind(for: type) else { return }
        if kind == .keyDown {
            let target = Int32(truncatingIfNeeded: event.getIntegerValueField(.eventTargetUnixProcessID))
            guard ActivityFilter.personTyped(targetPid: target, frontPid: frontPid(), ownPid: ownPid) else { return }
        }
        if kind != .scroll { scrollTarget = ScrollTarget() }
        if kind == .keyDown {
            onKeyDown(event.getIntegerValueField(.keyboardEventKeycode),
                      event.getIntegerValueField(.keyboardEventAutorepeat) != 0, t)
        }
        guard let win = window(for: event, kind: kind, tNs: t),
              ActivityFilter.shouldReport(targetPid: win.pid, ownPid: ownPid, ownPanelIsKey: ownPanelIsKey(), kind: kind),
              throttle.allow(win, kind: kind, tNs: t) else { return }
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
        // Never hit-test through our own controls. A click needs an identified destination
        // before it can pause an agent or answer a Show Me request.
        guard pid != ownPid else { return nil }
        let n = UInt32(truncatingIfNeeded:
            event.getIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent))
        let point = event.location
        func lookup() -> WindowRef? {
            TakeoverWindow.resolve(targetPid: pid, underPointer: n, kind: kind, owner: WindowLookup.owner(of:),
                                   fallback: { WindowLookup.window(at: point) })
        }
        if kind == .scroll {
            return scrollTarget.resolve(pid: pid, underPointer: n, point: point, tNs: tNs, lookup: lookup)
        }
        return lookup()
    }
}

/// The window a mouse-down or wheel event lands in. Pure but for the injected lookups.
///
/// The event's window can be one that does not take the click, such as Wingsuit's own click-through
/// overlay while an agent acts. A window counts only when its owner (from the window list) is the
/// app the event goes to; otherwise the window is looked up by point among normal windows.
enum TakeoverWindow {
    static func resolve(targetPid: Int32, underPointer n: UInt32, kind: ActivityKind = .mouseDown,
                        owner: (UInt32) -> Int32?,
                        fallback: () -> WindowRef?) -> WindowRef? {
        guard targetPid > 0 || kind == .scroll else { return nil }
        if n != 0, targetPid > 0, owner(n) == targetPid { return WindowRef(pid: targetPid, windowId: n) }
        guard let win = fallback(), targetPid <= 0 || win.pid == targetPid else { return nil }
        return win
    }
}
