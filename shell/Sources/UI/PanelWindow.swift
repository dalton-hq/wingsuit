import AppKit
import ApplicationServices
import SwiftUI

// The panel's window: a non-activating panel that can become key, so the input row takes typing
// without activating Wingsuit or taking the menu bar from the user's app (apple-shell-apis.md §5.1).
// It opens from the pill, on the side with room (PillAttach), grows out of the edge facing the pill
// and follows the pill while it is dragged.

final class PanelModel: ObservableObject {
    @Published var panel: PanelState?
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

private struct PanelRoot: View {
    @ObservedObject var model: PanelModel
    var send: (ShellMsg) -> Void
    var jump: (WindowRef) -> Void
    var openSettings: () -> Void

    var body: some View {
        PanelView(panel: model.panel, countdowns: model.countdowns, send: send, jump: jump, openSettings: openSettings,
                  maxHeight: model.maxHeight, status: model.status)
            .pose(model.pose, side: model.side)
            .padding(PanelMetrics.windowMargin)  // room for the shadow inside the window
            .fixedSize()
    }
}

final class PanelWindow: NSPanel, PillAttached {
    let model = PanelModel()
    /// The app stacks the attached cards again: the panel opened, closed or changed size.
    var onLayout: () -> Void = {}
    private lazy var mover = WindowSpring(window: self)
    /// Opening: it takes its place in the stack before it orders front.
    private var opening = false
    var send: (ShellMsg) -> Void
    /// Jump to window found no such window (it was closed): the app says so on the bar.
    var onWindowGone: () -> Void = {}
    /// The header's gear: Settings (the app may activate itself for it; the user asked).
    var onOpenSettings: () -> Void = {}
    private var host: NSHostingView<PanelRoot>!
    /// Bumped by every show and close, so a close's delayed orderOut never hides a reopened panel.
    private var generation = 0
    /// Closing: still on screen while it animates out.
    private(set) var closing = false

    init(send: @escaping (ShellMsg) -> Void) {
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
            send: { [weak self] in self?.send($0) },
            jump: { [weak self] win in
                if !WindowJump.raise(win) { self?.onWindowGone() }
            },
            openSettings: { [weak self] in self?.onOpenSettings() }))
        contentView = host
    }

    /// Key for typing; never main, so Wingsuit never becomes the active app.
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }

    /// Esc closes the panel.
    override func cancelOperation(_ sender: Any?) { hide() }

    var isOpen: Bool { isVisible && !closing }

    /// Opens from the pill, or closes when open.
    func toggle() {
        if isOpen { hide() } else { show() }
    }

    func show() {
        generation += 1
        closing = false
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
        generation += 1
        let mine = generation
        let motion = PanelMotion.close(reduceMotion: SystemMotion.reduce)
        withAnimation(motion.curve.animation) { model.pose = motion.hidden(toward: model.side) }
        DispatchQueue.main.asyncAfter(deadline: .now() + motion.duration) { [weak self] in
            guard let self, generation == mine else { return }
            closing = false
            orderOut(nil)
            model.pose = PanelMotion.shown
            onLayout()  // the cards it held apart close up
        }
    }

    /// The room the screen leaves it: past it the activity scrolls, so the input row stays on screen.
    func setMaxHeight(_ height: CGFloat) {
        if model.maxHeight != height { model.maxHeight = height }
    }

    func update(_ panel: PanelState?, countdowns: [String: Countdown] = [:], status: String? = nil) {
        if model.countdowns != countdowns { model.countdowns = countdowns }
        if model.status != status { model.status = status }
        guard model.panel != panel else { return }
        model.panel = panel
        if isVisible {
            onLayout()  // grow or shrink with the content, still beside the pill, on screen
        }
    }
}

// MARK: - Jump to window

/// Matches the core's window (from CGWindowList) to one of its app's AX windows by title and frame.
enum WindowMatch {
    struct Info: Equatable {
        var title: String
        var frame: CGRect
    }

    /// How far each edge of a candidate may be from the target's for a frame match, in points.
    static let edgeTolerance: CGFloat = 24

    /// The index of the best candidate that is the same window: a title match (same non-empty title)
    /// first, else a frame within `edgeTolerance` on each edge; the nearest frame breaks ties. A title
    /// that several windows have says nothing about which one it is: those need the frame too.
    /// `titleCount` is how many of the app's windows the window server lists with the target's title,
    /// on every Space; Accessibility lists only this Space's, so a twin here can't stand in for a
    /// target there. nil when none qualifies.
    static func best(_ target: Info, in candidates: [Info], titleCount: Int = 1) -> Int? {
        func distance(_ a: CGRect, _ b: CGRect) -> CGFloat {
            abs(a.minX - b.minX) + abs(a.minY - b.minY) + abs(a.width - b.width) + abs(a.height - b.height)
        }
        func titleMatch(_ c: Info) -> Bool { !target.title.isEmpty && c.title == target.title }
        func frameMatch(_ c: Info) -> Bool {
            let a = c.frame, b = target.frame
            return abs(a.minX - b.minX) <= edgeTolerance && abs(a.maxX - b.maxX) <= edgeTolerance
                && abs(a.minY - b.minY) <= edgeTolerance && abs(a.maxY - b.maxY) <= edgeTolerance
        }
        func score(_ c: Info) -> CGFloat { (titleMatch(c) ? 0 : 100_000) + distance(c.frame, target.frame) }
        let titleIsUnique = candidates.filter(titleMatch).count == 1 && titleCount <= 1
        return candidates.indices
            .filter { frameMatch(candidates[$0]) || (titleIsUnique && titleMatch(candidates[$0])) }
            .min { score(candidates[$0]) < score(candidates[$1]) }
    }
}

/// "Jump to window": a click by the user, so raising another app's window here is allowed.
/// Uses Accessibility (granted at setup); without it this does nothing and never prompts. When the
/// window can't be found it does nothing: it never raises some other window of the app.
enum WindowJump {
    static let goneBar = BarState(kind: .waiting, text: "That window is gone")

    /// The AX window to raise: the best match for the window server's window, or nil when that window
    /// is gone (not in the window list, or none of the app's AX windows matches it, as when it is on
    /// another Space).
    static func choose(target: WindowMatch.Info?, candidates: [WindowMatch.Info], titleCount: Int = 1) -> Int? {
        guard let target, !candidates.isEmpty else { return nil }
        return WindowMatch.best(target, in: candidates, titleCount: titleCount)
    }

    /// Raises the window. false when it is gone (nothing was raised or activated).
    @discardableResult
    static func raise(_ win: WindowRef) -> Bool {
        guard AXIsProcessTrusted() else { return true }  // no Accessibility: setup says so, nothing to add
        let app = AXUIElementCreateApplication(pid_t(win.pid))
        var value: CFTypeRef?
        let windows = AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &value) == .success
            ? (value as? [AXUIElement] ?? []) : []
        let target = cgInfo(win.windowId)
        let titleCount = target.map { serverTitleCount(pid: win.pid, title: $0.title) } ?? 1
        return perform(target: target, candidates: windows.map(axInfo), titleCount: titleCount) { index in
            AXUIElementPerformAction(windows[index], kAXRaiseAction as CFString)
            AXUIElementSetAttributeValue(windows[index], kAXMainAttribute as CFString, kCFBooleanTrue)
            NSRunningApplication(processIdentifier: pid_t(win.pid))?.activate()
        }
    }

    /// Raises the chosen candidate through `raise`. false: the window is gone and nothing was raised
    /// (the caller shows `goneBar`).
    static func perform(target: WindowMatch.Info?, candidates: [WindowMatch.Info], titleCount: Int = 1,
                        raise: (Int) -> Void) -> Bool {
        guard let index = choose(target: target, candidates: candidates, titleCount: titleCount) else { return false }
        raise(index)
        return true
    }

    /// The window's title and frame (global top-left) from the window server.
    private static func cgInfo(_ id: UInt32) -> WindowMatch.Info? {
        guard let list = CGWindowListCopyWindowInfo([.optionIncludingWindow], CGWindowID(id)) as? [[String: Any]],
              let info = list.first,
              let boundsDict = info[kCGWindowBounds as String] as? NSDictionary,
              let bounds = CGRect(dictionaryRepresentation: boundsDict) else { return nil }
        return WindowMatch.Info(title: info[kCGWindowName as String] as? String ?? "", frame: bounds)
    }

    /// How many of the app's normal windows (layer 0), on every Space, have `title`. Hidden windows
    /// may count too; that only makes the frame required.
    private static func serverTitleCount(pid: Int32, title: String) -> Int {
        guard !title.isEmpty,
              let list = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]] else { return 1 }
        return list.filter {
            ($0[kCGWindowOwnerPID as String] as? Int).map { Int32($0) } == pid
                && ($0[kCGWindowLayer as String] as? Int) == 0
                && ($0[kCGWindowName as String] as? String) == title
        }.count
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
