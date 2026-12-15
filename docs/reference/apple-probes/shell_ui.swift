// WARNING: --selftest posts synthetic F19 and ⌥Space key events. ⌥Space was NOT caught by the Carbon
// hotkey when synthetic (modifier matching ignores posted flags), so it reached the frontmost app.
// Prefer hotkey_f19.swift for an automated hotkey check.
// Wingsuit probe: menu-bar app shell pieces.
//  - NSStatusItem, no Dock icon (.accessory policy here; LSUIElement in the bundle)
//  - non-activating NSPanel above all apps on all Spaces that can become key for a SwiftUI TextField
//  - click-through overlay window per screen (ignoresMouseEvents)
//  - listen-only CGEventTap: mouse-down / key-down with target pid and window under pointer
//  - Carbon global hotkey ⌥Space with press/release (hold vs tap)
//  - double-Esc detector logic (tested on F19 so we never send Esc to the user's apps)
// Run: ./shell_ui [--selftest]   (--selftest posts harmless synthetic events and quits after ~3 s)
import AppKit
import SwiftUI
import Carbon.HIToolbox
import ApplicationServices

@inline(__always) func uptimeNs() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }
// Gotcha: with -parse-as-library, globals are initialized lazily on first use, so `t0` must be read
// before `uptimeNs()` is evaluated (otherwise now - t0 underflows and traps).
let t0 = uptimeNs()
func log(_ s: String) { let base = t0; print(String(format: "[%8.1f ms] ", Double(uptimeNs() - base) / 1e6) + s); fflush(stdout) }

// MARK: - Panel

/// Non-activating panel that can still become key (so a text field takes typing)
/// without activating Wingsuit or deactivating the user's app.
final class KeyablePanel: NSPanel {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
}

struct PanelView: View {
    @State private var text = ""
    @FocusState private var focused: Bool
    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("You said").font(.caption).foregroundStyle(.secondary)
            Text("open the Q4 sheet and update the totals").font(.body)
            TextField("Type, or hold ⌥ Space to talk", text: $text)
                .textFieldStyle(.roundedBorder)
                .focused($focused)
                .onSubmit { log("panel submit: \(text)") }
        }
        .padding(14)
        .frame(width: 360)
        .onAppear { focused = true }
    }
}

@MainActor func makePanel() -> KeyablePanel {
    let p = KeyablePanel(contentRect: NSRect(x: 0, y: 0, width: 360, height: 120),
                         styleMask: [.nonactivatingPanel, .titled, .fullSizeContentView, .utilityWindow],
                         backing: .buffered, defer: false)
    p.isFloatingPanel = true
    p.level = .statusBar                      // above normal & floating app windows
    p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
    p.hidesOnDeactivate = false               // we are never active; don't hide
    p.titleVisibility = .hidden
    p.titlebarAppearsTransparent = true
    p.isMovableByWindowBackground = true
    p.becomesKeyOnlyIfNeeded = false
    p.worksWhenModal = true
    let host = NSHostingView(rootView: PanelView())
    p.contentView = host
    p.setContentSize(host.fittingSize)
    if let s = NSScreen.main { p.setFrameOrigin(NSPoint(x: s.visibleFrame.midX - 180, y: s.visibleFrame.minY + 80)) }
    return p
}

// MARK: - Overlay

struct OverlayView: View {
    var body: some View {
        GeometryReader { g in
            Circle().stroke(Color.orange, lineWidth: 4)
                .frame(width: 120, height: 120)
                .position(x: g.size.width / 2, y: g.size.height / 2)
        }
    }
}

@MainActor func makeOverlay(for screen: NSScreen) -> NSWindow {
    let w = NSWindow(contentRect: screen.frame, styleMask: [.borderless], backing: .buffered, defer: false)
    w.setFrame(screen.frame, display: false)   // exact screen frame (incl. menu bar & Dock areas)
    w.isOpaque = false
    w.backgroundColor = .clear
    w.hasShadow = false
    w.ignoresMouseEvents = true                // click-through
    w.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.overlayWindow)))  // above apps, menus
    w.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]
    w.isReleasedWhenClosed = false
    w.contentView = NSHostingView(rootView: OverlayView())
    return w
}

// MARK: - Event tap (listen-only)

struct TapEvent { let type: CGEventType; let pid: Int64; let winUnder: Int64; let winHandles: Int64; let keycode: Int64; let ts: UInt64 }
nonisolated(unsafe) var tapEvents: [TapEvent] = []
nonisolated(unsafe) var eventTap: CFMachPort?

/// Double-Esc detector: two key-downs of `keycode` within `window` ns (repeats ignored).
struct DoubleTapDetector {
    let keycode: Int64; let window: UInt64
    var last: UInt64 = 0
    mutating func feed(keycode k: Int64, isRepeat: Bool, at t: UInt64) -> Bool {
        guard k == keycode, !isRepeat else { if k != keycode { last = 0 }; return false }
        defer { last = t }
        if last != 0 && t - last <= window { last = 0; return true }
        return false
    }
}
nonisolated(unsafe) var escDetector = DoubleTapDetector(keycode: Int64(kVK_Escape), window: 400_000_000)
nonisolated(unsafe) var f19Detector = DoubleTapDetector(keycode: Int64(kVK_F19), window: 400_000_000)

func installEventTap() -> Bool {
    var mask: CGEventMask = 0
    for t: CGEventType in [.leftMouseDown, .rightMouseDown, .otherMouseDown, .keyDown, .mouseMoved] { mask |= 1 << CGEventMask(t.rawValue) }
    let cb: CGEventTapCallBack = { _, type, event, _ in
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            if let tap = eventTap { CGEvent.tapEnable(tap: tap, enable: true) }   // re-arm
            return Unmanaged.passUnretained(event)
        }
        let e = TapEvent(type: type,
                         pid: event.getIntegerValueField(.eventTargetUnixProcessID),
                         winUnder: event.getIntegerValueField(.mouseEventWindowUnderMousePointer),
                         winHandles: event.getIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent),
                         keycode: event.getIntegerValueField(.keyboardEventKeycode),
                         ts: event.timestamp)   // event.timestamp is mach_absolute_time-based ns since boot
        tapEvents.append(e)
        if type == .keyDown {
            let rep = event.getIntegerValueField(.keyboardEventAutorepeat) != 0
            if escDetector.feed(keycode: e.keycode, isRepeat: rep, at: uptimeNs()) { log("ESC ESC -> stop all") }
            if f19Detector.feed(keycode: e.keycode, isRepeat: rep, at: uptimeNs()) { log("double F19 detected (stand-in for Esc Esc)") }
        }
        if type != .mouseMoved {
            log("tap \(type.rawValue) pid=\(e.pid) winUnder=\(e.winUnder) winCanHandle=\(e.winHandles) key=\(e.keycode) evts=\(e.ts) now=\(uptimeNs())")
        }
        return Unmanaged.passUnretained(event)
    }
    guard let tap = CGEvent.tapCreate(tap: .cgSessionEventTap, place: .headInsertEventTap, options: .listenOnly,
                                      eventsOfInterest: mask, callback: cb, userInfo: nil) else { return false }
    eventTap = tap
    let src = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0)
    CFRunLoopAddSource(CFRunLoopGetMain(), src, .commonModes)
    CGEvent.tapEnable(tap: tap, enable: true)
    return true
}

// MARK: - Carbon hotkey ⌥Space (press + release)

nonisolated(unsafe) var hotkeyDownAt: UInt64 = 0
nonisolated(unsafe) var hotkeyLog: [String] = []
func registerOptionSpace() -> OSStatus {
    var spec = [EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed)),
                EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyReleased))]
    let handler: EventHandlerUPP = { _, event, _ in
        guard let event else { return OSStatus(eventNotHandledErr) }
        let kind = GetEventKind(event)
        let now = uptimeNs()
        if kind == UInt32(kEventHotKeyPressed) {
            hotkeyDownAt = now; hotkeyLog.append("pressed"); log("⌥Space pressed -> start listening (PTT down)")
        } else if kind == UInt32(kEventHotKeyReleased) {
            let held = Double(now - hotkeyDownAt) / 1e6
            let what = held < 300 ? "TAP -> toggle hands-free" : "HOLD released -> PTT up"
            hotkeyLog.append("released"); log(String(format: "⌥Space released after %.0f ms: %@", held, what))
        }
        return noErr
    }
    var st = InstallEventHandler(GetApplicationEventTarget(), handler, 2, &spec, nil, nil)
    guard st == noErr else { return st }
    var ref: EventHotKeyRef?
    let id = EventHotKeyID(signature: OSType(0x57_53_55_54) /* 'WSUT' */, id: 1)
    st = RegisterEventHotKey(UInt32(kVK_Space), UInt32(optionKey), id, GetApplicationEventTarget(), 0, &ref)
    return st
}

// MARK: - App

/// Swift 6: DispatchQueue.main.asyncAfter takes a @Sendable closure, so capturing `self` or a
/// CGEventSource is an error. A MainActor Task keeps everything on the main actor instead.
@MainActor func after(_ seconds: Double, _ body: @escaping @MainActor () -> Void) {
    Task { @MainActor in try? await Task.sleep(for: .seconds(seconds)); body() }
}

@MainActor final class AppDelegate: NSObject, NSApplicationDelegate {
    var status: NSStatusItem?
    var panel: KeyablePanel?
    var overlays: [NSWindow] = []
    let selftest = CommandLine.arguments.contains("--selftest")

    func applicationDidFinishLaunching(_ n: Notification) {
        let front = NSWorkspace.shared.frontmostApplication
        log("frontmost before: \(front?.localizedName ?? "?") pid=\(front?.processIdentifier ?? 0)")
        log("AX trusted=\(AXIsProcessTrusted()) listenAccess=\(CGPreflightListenEventAccess()) postAccess=\(CGPreflightPostEventAccess())")

        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        item.button?.image = NSImage(systemSymbolName: "chevron.up", accessibilityDescription: "Wingsuit")
        item.button?.title = " 2"
        let menu = NSMenu()
        menu.addItem(withTitle: "Open panel", action: nil, keyEquivalent: "")
        menu.addItem(.separator())
        menu.addItem(withTitle: "Quit Wingsuit", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        item.menu = menu
        status = item
        log("status item installed: \(item.button != nil)")

        for s in NSScreen.screens {
            let w = makeOverlay(for: s); w.orderFrontRegardless(); overlays.append(w)
            log("overlay on screen \(s.localizedName) frame=\(s.frame) win#=\(w.windowNumber) level=\(w.level.rawValue)")
        }

        let p = makePanel()
        p.makeKeyAndOrderFront(nil)   // no NSApp.activate: stays non-activating
        panel = p
        log("hotkey ⌥Space register status=\(registerOptionSpace()) (0 ok, -9878 taken by another app)")
        log("event tap installed=\(installEventTap())")

        after(0.6) { [self] in
            let fr = NSWorkspace.shared.frontmostApplication
            log("after panel: NSApp.isActive=\(NSApp.isActive) panel.isKeyWindow=\(p.isKeyWindow) firstResponder=\(String(describing: type(of: p.firstResponder!))) frontmost=\(fr?.localizedName ?? "?")")
            if selftest { runSelfTest() }
        }
    }

    func runSelfTest() {
        let src = CGEventSource(stateID: .hidSystemState)
        // 1. Mouse moved at current position, over the overlay: is the overlay hit-testable?
        let loc = CGEvent(source: nil)!.location
        CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: loc, mouseButton: .left)?.post(tap: .cghidEventTap)
        // 2. F19 twice (harmless key, stands in for Esc Esc; never post Esc into the user's apps)
        for i in 0..<2 {
            after(0.2 + Double(i) * 0.15) {
                CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(kVK_F19), keyDown: true)?.post(tap: .cghidEventTap)
                CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(kVK_F19), keyDown: false)?.post(tap: .cghidEventTap)
            }
        }
        // 3. ⌥Space hold (600 ms) then tap (80 ms). Consumed by our hotkey, so no NBSP reaches other apps.
        func optSpace(down: Bool) {
            let e = CGEvent(keyboardEventSource: src, virtualKey: CGKeyCode(kVK_Space), keyDown: down)
            e?.flags = .maskAlternate; e?.post(tap: .cghidEventTap)
        }
        after(0.8) { optSpace(down: true) }
        after(1.4) { optSpace(down: false) }
        after(1.7) { optSpace(down: true) }
        after(1.78) { optSpace(down: false) }
        after(2.6) { [self] in
            let overlayNums = Set(overlays.map { Int64($0.windowNumber) })
            if let mm = tapEvents.first(where: { $0.type == .mouseMoved }) {
                log("mouseMoved: winUnder=\(mm.winUnder) winCanHandle=\(mm.winHandles) overlay#s=\(overlayNums) -> click-through=\(!overlayNums.contains(mm.winHandles))")
            } else { log("no mouseMoved seen") }
            log("hotkey events: \(hotkeyLog)")
            log("NSApp.isActive at end=\(NSApp.isActive), frontmost=\(NSWorkspace.shared.frontmostApplication?.localizedName ?? "?")")
            NSApp.terminate(nil)
        }
    }
}

@main
struct ShellProbe {
    @MainActor static func main() {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)   // no Dock icon, no menu bar takeover (LSUIElement equivalent)
        let d = AppDelegate()
        app.delegate = d
        withExtendedLifetime(d) { app.run() }
    }
}
