import AppKit
import ApplicationServices
import SwiftUI

// The panel's window: a non-activating panel that can become key, so the input row takes typing
// without activating Wingsuit or taking the menu bar from the user's app (apple-shell-apis.md §5.1).
// It opens from the pill, on the side with room (PillAttach), grows out of the edge facing the pill
// and follows the pill while it is dragged.

final class PanelModel: ObservableObject {
    @Published var panel: PanelState?
    @Published var readout: PanelReadout?
    @Published var workStartedNs: UInt64?
    @Published var isPresented = false
    var draftChanged: (Bool) -> Void = { _ in }
    @Published var jumpProblem: WindowRef?
    @Published var countdowns: [String: Countdown] = [:]
    /// Where the open/close motion is.
    @Published var pose = PanelMotion.shown
    /// The side of the pill it opened on: it grows out of the edge facing the pill.
    @Published var side: AttachSide = .above
    /// The screen's room: past it the activity scrolls (`PillAttach.maxCardHeight`).
    @Published var maxHeight: CGFloat?
    /// The header's status: the link and the agents (`LinkWatch.panelStatus`).
    @Published var status: String?
}

/// Connect the floating panel to the app's navigation and input handlers.
private struct PanelRoot: View {
    @ObservedObject var model: PanelModel
    var send: (ShellMsg) -> Void
    var sendTyped: (ShellMsg) -> Bool
    var jump: (WindowRef) -> Void
    /// Forward the requested page from the panel.
    var openSettings: (SettingsSection?) -> Void
    var dismissQuestion: (PanelReadout) -> Void
    var relayout: () -> Void

    var body: some View {
        PanelView(panel: model.panel, countdowns: model.countdowns, send: send, sendTyped: sendTyped, jump: jump, openSettings: openSettings,
                  dismissQuestion: dismissQuestion, maxHeight: model.maxHeight, status: model.status, readout: model.readout,
                  workStartedNs: model.isPresented ? model.workStartedNs : nil,
                  jumpProblem: model.jumpProblem, relayout: relayout, draftChanged: model.draftChanged)
            .pose(model.pose, side: model.side)
            .padding(PanelMetrics.windowMargin)  // room for the shadow inside the window
            .fixedSize()
            .onHover { inside in if !inside { relayout() } }
    }
}

/// Host agent controls without taking focus from the target app on every update.
final class PanelWindow: NSPanel, PillAttached {
    let model = PanelModel()
    /// The app stacks the attached cards again: the panel opened, closed or changed size.
    var onLayout: () -> Void = {}
    private lazy var mover = WindowSpring(window: self)
    /// Opening: it takes its place in the stack before it orders front.
    private var opening = false
    var send: (ShellMsg) -> Void
    /// The user's gear or warning click may activate Settings.
    var onOpenSettings: (SettingsSection?) -> Void = { _ in }
    private var host: NSHostingView<PanelRoot>!
    /// Bumped by every show and close, so a close's delayed orderOut never hides a reopened panel.
    private var generation = 0
    private var latestReadout: PanelReadout?
    private var lastAvoidance: UInt64?
    /// Closing: still on screen while it animates out.
    private(set) var closing = false

    /// Connect panel actions to the app while keeping the window free to close.
    init(send: @escaping (ShellMsg) -> Void, sendTyped: ((ShellMsg) -> Bool)? = nil) {
        self.send = send
        super.init(contentRect: NSRect(x: 0, y: 0, width: PanelView.width, height: 400),
                   styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        isFloatingPanel = true
        level = .statusBar
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        hidesOnDeactivate = false
        isOpaque = false
        backgroundColor = .clear
        hasShadow = false  // SwiftUI draws it, so it moves with the open animation
        isReleasedWhenClosed = false
        host = NSHostingView(rootView: PanelRoot(
            model: model,
            send: { [weak self] message in
                guard let self else { return }
                // Only the pill showing the foreground request can approve it.
                if case .uiAllowForeground = message { return }
                if case let .uiResume(agent, _) = message {
                    guard let card = model.panel?.agents.first(where: { $0.agent == agent }),
                          PanelActions.resume(card, readout: model.readout) == message else { return }
                }
                send(message)
            },
            sendTyped: { message in
                guard case .userTask = message else { return false }
                if let sendTyped { return sendTyped(message) }
                send(message)
                return true
            },
            jump: { [weak self] win in
                guard let self, model.panel?.agents.contains(where: { $0.win == win }) == true else { return }
                // A failed Jump must never replace the current confirmation or another agent's question.
                model.jumpProblem = WindowJump.raise(win) ? nil : win
                onLayout()
            },
            // Forward the page selected by the gear or permission link.
            openSettings: { [weak self] in self?.onOpenSettings($0) },
            dismissQuestion: { [weak self] in self?.dismissQuestion($0) },
            relayout: { [weak self] in DispatchQueue.main.async { self?.onLayout() } }))
        contentView = host
    }

    /// Key for typing; never main, so Wingsuit never becomes the active app.
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }

    /// Keep the field and its draft open for the next request after an idle question.
    override func cancelOperation(_ sender: Any?) {
        if let readout = model.readout, readout.canDismissQuestion { dismissQuestion(readout) }
        else { hide() }
    }

    private func dismissQuestion(_ expected: PanelReadout) {
        guard isOpen, model.workStartedNs == nil,
              let message = PanelActions.dismissQuestion(expected, current: model.readout,
                                                         panel: model.panel, tNs: nowNs()) else { return }
        send(message)
    }

    var isOpen: Bool { isVisible && !closing }

    /// Opens from the pill, or closes when open.
    func toggle() {
        if isOpen { hide() } else { show() }
    }

    func show() {
        generation += 1
        closing = false
        model.readout = latestReadout
        model.isPresented = true
        lastAvoidance = nil
        opening = true
        onLayout()  // the app places it beside the pill (`attach`)
        opening = false
        let motion = PanelMotion.open(reduceMotion: SystemMotion.reduce)
        model.pose = motion.hidden(toward: model.side)
        makeKeyAndOrderFront(nil)  // a non-activating panel: the user's app stays frontmost
        DispatchQueue.main.async { [weak self] in
            withAnimation(motion.curve.animation) { self?.model.pose = PanelMotion.shown }
        }
        send(PanelActions.opened(tNs: nowNs()))
    }

    // MARK: PillAttached

    var isAttached: Bool { opening || isVisible }

    /// The field auto-focuses after submit. Only real editing, IME composing
    /// or interacting with the panel should pin it under the user's hand.
    func clearTargets(_ targets: [CGRect], anchor: CGRect, visible: CGRect, holdingPill: Bool)
        -> (frame: CGRect, side: AttachSide) {
        let pointer = NSEvent.mouseLocation
        let editor = firstResponder as? NSTextView
        let editing = editor.map { !$0.string.isEmpty || $0.hasMarkedText() } ?? false
        let now = nowNs()
        let cooling = lastAvoidance.map { now >= $0 && now - $0 < 1_200_000_000 } ?? false
        let busy = closing || cooling || holdingPill || NSEvent.pressedMouseButtons != 0 ||
            (isVisible && (frame.contains(pointer) || editing))
        let preferred = isVisible && !holdingPill ? model.side : nil
        let next = PillAttach.clearPanel(size: cardSize, anchor: anchor, visible: visible,
            preferred: preferred, targets: targets, pointer: pointer, busy: busy,
            margin: PanelMetrics.windowMargin)
        if !busy && !targets.isEmpty && next.side != model.side { lastAvoidance = now }
        return next
    }

    var cardSize: CGSize {
        let s = host.fittingSize
        let m = PanelMetrics.windowMargin
        return CGSize(width: s.width - 2 * m, height: s.height - 2 * m)
    }

    func attach(card: CGRect, side: AttachSide, animated: Bool) {
        if model.side != side { model.side = side }
        let m = PanelMetrics.windowMargin
        let f = card.insetBy(dx: -m, dy: -m)
        switch AttachMove.decide(current: frame, moving: mover.target, to: f, visible: isVisible, animated: animated) {
        case .stay: return
        case .jump:
            mover.stop()
            setFrame(f, display: true)
        case .spring:
            mover.move(to: f, spring: PillMotion.snap(reduceMotion: SystemMotion.reduce))
        }
    }

    /// Closes with the reverse motion, then orders out.
    func hide() {
        guard isVisible, !closing else { return }
        closing = true
        send(PanelActions.dismissed(tNs: nowNs()))
        generation += 1
        let mine = generation
        let motion = PanelMotion.close(reduceMotion: SystemMotion.reduce)
        withAnimation(motion.curve.animation) { model.pose = motion.hidden(toward: model.side) }
        DispatchQueue.main.asyncAfter(deadline: .now() + motion.duration) { [weak self] in
            guard let self, generation == mine else { return }
            closing = false
            model.isPresented = false
            orderOut(nil)
            model.readout = latestReadout
            model.pose = PanelMotion.shown
            onLayout()  // the cards it held apart close up
        }
    }

    /// The room the screen leaves it: past it the activity scrolls, so the input row stays on screen.
    func setMaxHeight(_ height: CGFloat) {
        if model.maxHeight != height { model.maxHeight = height }
    }

    func update(_ panel: PanelState?, readout: PanelReadout? = nil, countdowns: [String: Countdown] = [:],
                workStartedNs: UInt64? = nil, status: String? = nil, resting: Bool = false) {
        latestReadout = readout
        let readout = PanelReadout.displayed(readout, previous: model.readout, restingOpen: resting && isOpen)
        if model.workStartedNs != workStartedNs { model.workStartedNs = workStartedNs }
        if model.countdowns != countdowns { model.countdowns = countdowns }
        if model.status != status { model.status = status }
        guard model.panel != panel || model.readout != readout else { return }
        if model.panel != panel {
            if let failed = model.jumpProblem, panel?.agents.contains(where: { $0.win == failed }) != true {
                model.jumpProblem = nil
            }
            model.panel = panel
        }
        if model.readout != readout { model.readout = readout }
        if isVisible {
            onLayout()  // grow or shrink with the content, still beside the pill, on screen
        }
    }
}

// MARK: - Jump to window

/// Matches a window server entry to a single AX window in that process.
enum WindowMatch {
    struct Info: Equatable {
        var title: String
        var frame: CGRect
        var windowId: UInt32? = nil
    }

    /// How far each edge of a candidate may be from the target's for a frame match, in points.
    static let edgeTolerance: CGFloat = 24

    /// Prefer window numbers. Without those, use a unique title, then an unambiguous frame.
    /// A conflicting title or two overlapping candidates can never authorize a jump.
    /// `titleCount` is how many of the app's windows the window server lists with the target's title,
    /// on every Space; Accessibility lists only this Space's, so a twin here can't stand in for a
    /// target there. nil when none qualifies.
    static func best(_ target: Info, in candidates: [Info], titleCount: Int = 1) -> Int? {
        if let id = target.windowId, candidates.contains(where: { $0.windowId != nil }) {
            let exact = candidates.indices.filter { candidates[$0].windowId == id }
            return exact.count == 1 ? exact[0] : nil
        }
        func titleMatch(_ c: Info) -> Bool { !target.title.isEmpty && c.title == target.title }
        func frameMatch(_ c: Info) -> Bool {
            let a = c.frame, b = target.frame
            return abs(a.minX - b.minX) <= edgeTolerance && abs(a.maxX - b.maxX) <= edgeTolerance
                && abs(a.minY - b.minY) <= edgeTolerance && abs(a.maxY - b.maxY) <= edgeTolerance
        }
        let titles = candidates.indices.filter { titleMatch(candidates[$0]) }
        if titles.count == 1 && titleCount <= 1 { return titles[0] }
        let frames = candidates.indices.filter {
            let c = candidates[$0]
            return (c.title.isEmpty || target.title.isEmpty || titleMatch(c)) && frameMatch(c)
        }
        return frames.count == 1 ? frames[0] : nil
    }
}

/// "Jump to window": a click by the user, so raising another app's window here is allowed.
/// Uses Accessibility (granted at setup); without it this does nothing and never prompts. When the
/// window can't be found it does nothing: it never raises some other window of the app.
enum WindowJump {
    static let unavailable = "I couldn’t bring this window forward."

    /// The AX window to raise: the best match for the window server's window, or nil when that window
    /// is gone (not in the window list, or none of the app's AX windows matches it, as when it is on
    /// another Space).
    static func choose(target: WindowMatch.Info?, candidates: [WindowMatch.Info], titleCount: Int = 1) -> Int? {
        guard let target, !candidates.isEmpty else { return nil }
        return WindowMatch.best(target, in: candidates, titleCount: titleCount)
    }

    /// The same optional lookup used by hands/src/ax.rs. When unavailable, a single server
    /// window and a single matching AX window are required. Never pick the first of several.
    private typealias GetWindow = @convention(c) (AXUIElement, UnsafeMutablePointer<CGWindowID>) -> AXError
    private static let getWindow: GetWindow? = {
        let rtldDefault = UnsafeMutableRawPointer(bitPattern: -2)
        guard let symbol = dlsym(rtldDefault, "_AXUIElementGetWindow") else { return nil }
        return unsafeBitCast(symbol, to: GetWindow.self)
    }()

    /// Called only by a Jump button. A failed AX request must not trigger app-wide activation.
    @discardableResult
    static func raise(_ win: WindowRef) -> Bool {
        guard AXIsProcessTrusted(), let target = cgInfo(win),
              let running = NSRunningApplication(processIdentifier: pid_t(win.pid)) else { return false }
        let app = AXUIElementCreateApplication(pid_t(win.pid))
        AXUIElementSetMessagingTimeout(app, 0.12)
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &value) == .success,
              let windows = value as? [AXUIElement], !windows.isEmpty else { return false }
        let candidates: [WindowMatch.Info]
        if let getWindow {
            candidates = windows.map { w in
                var id: CGWindowID = 0
                let resolved = getWindow(w, &id) == .success && id != 0
                return WindowMatch.Info(title: "", frame: .zero, windowId: resolved ? id : nil)
            }
            guard candidates.contains(where: { $0.windowId == win.windowId }) else { return false }
        } else {
            guard windows.count == 1, onlyServerWindow(win) else { return false }
            AXUIElementSetMessagingTimeout(windows[0], 0.08)
            candidates = [axInfo(windows[0])]
        }
        guard let index = choose(target: target, candidates: candidates),
              cgInfo(win) != nil, !running.isTerminated else { return false }
        let window = windows[index]
        AXUIElementSetMessagingTimeout(window, 0.12)
        guard AXUIElementPerformAction(window, kAXRaiseAction as CFString) == .success,
              AXUIElementSetAttributeValue(window, kAXMainAttribute as CFString, kCFBooleanTrue) == .success,
              cgInfo(win) != nil else { return false }
        return running.isActive || running.activate()
    }

    /// The pure selection seam for tests. An uncertain target never reaches the action.
    static func perform(target: WindowMatch.Info?, candidates: [WindowMatch.Info], titleCount: Int = 1,
                        raise: (Int) -> Void) -> Bool {
        guard let index = choose(target: target, candidates: candidates, titleCount: titleCount) else { return false }
        raise(index)
        return true
    }

    /// The window's title and frame (global top-left) from the window server.
    private static func cgInfo(_ win: WindowRef) -> WindowMatch.Info? {
        guard let list = CGWindowListCopyWindowInfo([.optionIncludingWindow], win.windowId) as? [[String: Any]],
              let info = list.first else { return nil }
        return serverInfo(info, for: win)
    }

    static func serverInfo(_ info: [String: Any], for win: WindowRef) -> WindowMatch.Info? {
        guard win.pid > 0, win.windowId > 0,
              info[kCGWindowNumber as String] as? Int == Int(win.windowId),
              info[kCGWindowOwnerPID as String] as? Int == Int(win.pid),
              info[kCGWindowLayer as String] as? Int == 0,
              let boundsDict = info[kCGWindowBounds as String] as? NSDictionary,
              let bounds = CGRect(dictionaryRepresentation: boundsDict) else { return nil }
        return WindowMatch.Info(title: info[kCGWindowName as String] as? String ?? "", frame: bounds,
                                windowId: win.windowId)
    }

    private static func onlyServerWindow(_ win: WindowRef) -> Bool {
        guard let list = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]] else { return false }
        let windows = list.filter {
            $0[kCGWindowOwnerPID as String] as? Int == Int(win.pid)
                && ($0[kCGWindowLayer as String] as? Int) == 0
        }
        return windows.count == 1 && serverInfo(windows[0], for: win) != nil
    }

    private static func axInfo(_ w: AXUIElement) -> WindowMatch.Info {
        var title: CFTypeRef?
        var pos: CFTypeRef?
        var size: CFTypeRef?
        AXUIElementCopyAttributeValue(w, kAXTitleAttribute as CFString, &title)
        AXUIElementCopyAttributeValue(w, kAXPositionAttribute as CFString, &pos)
        AXUIElementCopyAttributeValue(w, kAXSizeAttribute as CFString, &size)
        var origin = CGPoint.zero
        var extent = CGSize.zero
        if let pos, CFGetTypeID(pos) == AXValueGetTypeID() { AXValueGetValue(pos as! AXValue, .cgPoint, &origin) }
        if let size, CFGetTypeID(size) == AXValueGetTypeID() { AXValueGetValue(size as! AXValue, .cgSize, &extent) }
        return WindowMatch.Info(title: title as? String ?? "", frame: CGRect(origin: origin, size: extent))
    }
}
