import AppKit
import ApplicationServices
import SwiftUI

// The panel's window: a non-activating panel that can become key, so the input row takes typing
// without activating Wingsuit or taking the menu bar from the user's app (apple-shell-apis.md §5.1).

/// Where the panel opens: above a bar at the bottom, below a bar at the top, centred on it, on screen.
enum PanelPlacement {
    static let gap: CGFloat = 8
    static let margin: CGFloat = 8

    /// All rects in AppKit coordinates. `visible` is the bar's screen's `visibleFrame`.
    static func frame(size: CGSize, barFrame: CGRect, visible: CGRect) -> CGRect {
        let x = min(max(barFrame.midX - size.width / 2, visible.minX + margin), visible.maxX - margin - size.width)
        let barIsLow = barFrame.midY < visible.midY
        var y = barIsLow ? barFrame.maxY + gap : barFrame.minY - gap - size.height
        y = min(max(y, visible.minY + margin), visible.maxY - margin - size.height)
        return CGRect(x: x, y: y, width: size.width, height: size.height)
    }

    /// Above the dock, centred on it: the visible panel (the window less `margin` of shadow room on
    /// each side) sits `gap` above the dock, and stays inside `visible`.
    static func aboveDock(windowSize: CGSize, margin: CGFloat, dock: CGRect, visible: CGRect) -> CGRect {
        // The visible panel keeps `self.margin` from the visible frame's edges; its window may overhang.
        let lowX = visible.minX + self.margin - margin
        let highX = visible.maxX - self.margin + margin - windowSize.width
        let x = min(max(dock.midX - windowSize.width / 2, lowX), highX)
        let y = min(dock.maxY + gap - margin, visible.maxY - self.margin + margin - windowSize.height)
        return CGRect(x: x, y: y, width: windowSize.width, height: windowSize.height)
    }

    /// Above the dock when it is shown, else beside the bar as before.
    static func anchored(windowSize: CGSize, margin: CGFloat, dock: CGRect?, bar: CGRect, visible: CGRect) -> CGRect {
        if let dock { return aboveDock(windowSize: windowSize, margin: margin, dock: dock, visible: visible) }
        return frame(size: windowSize, barFrame: bar, visible: visible)
    }

    /// The open panel resized to `size`: the edge nearest the bar stays put (the bottom edge when the
    /// panel sits in the lower half), then the frame is kept inside `visible`.
    static func grown(_ frame: CGRect, to size: CGSize, visible: CGRect) -> CGRect {
        var f = frame
        if f.minY > visible.midY { f.origin.y = f.maxY - size.height }  // below a top bar: keep the top
        f.size = size
        f.size.height = min(f.height, visible.height - 2 * margin)
        f.origin.y = min(max(f.minY, visible.minY + margin), visible.maxY - margin - f.height)
        return f
    }
}

final class PanelModel: ObservableObject {
    @Published var panel: PanelState?
    @Published var countdowns: [String: Countdown] = [:]
    /// Where the open/close motion is.
    @Published var pose = PanelMotion.shown
}

private struct PanelRoot: View {
    @ObservedObject var model: PanelModel
    var send: (ShellMsg) -> Void
    var jump: (WindowRef) -> Void
    var openSettings: () -> Void

    var body: some View {
        PanelView(panel: model.panel, countdowns: model.countdowns, send: send, jump: jump, openSettings: openSettings)
            .pose(model.pose)
            .padding(PanelMetrics.windowMargin)  // room for the shadow inside the window
            .fixedSize()
    }
}

final class PanelWindow: NSPanel {
    let model = PanelModel()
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

    /// Opens above the dock (or beside the bar when the dock is hidden), or closes when open.
    func toggle(dock: CGRect?, barFrame: CGRect, screen: NSScreen?) {
        if isOpen { hide() } else { show(dock: dock, barFrame: barFrame, screen: screen) }
    }

    func show(dock: CGRect?, barFrame: CGRect, screen: NSScreen?) {
        let visible = (screen ?? NSScreen.main)?.visibleFrame ?? CGRect(x: 0, y: 0, width: 1440, height: 900)
        generation += 1
        closing = false
        let motion = PanelMotion.open(reduceMotion: SystemMotion.reduce)
        model.pose = motion.hidden
        setFrame(PanelPlacement.anchored(windowSize: host.fittingSize, margin: PanelMetrics.windowMargin,
                                         dock: dock, bar: barFrame, visible: visible), display: true)
        makeKeyAndOrderFront(nil)  // a non-activating panel: the user's app stays frontmost
        DispatchQueue.main.async { [weak self] in
            withAnimation(motion.curve.animation) { self?.model.pose = PanelMotion.shown }
        }
        send(PanelActions.opened(tNs: nowNs()))
    }

    /// Closes with the reverse motion, then orders out.
    func hide() {
        guard isVisible, !closing else { return }
        closing = true
        generation += 1
        let mine = generation
        let motion = PanelMotion.close(reduceMotion: SystemMotion.reduce)
        withAnimation(motion.curve.animation) { model.pose = motion.hidden }
        DispatchQueue.main.asyncAfter(deadline: .now() + motion.duration) { [weak self] in
            guard let self, generation == mine else { return }
            closing = false
            orderOut(nil)
            model.pose = PanelMotion.shown
        }
    }

    func update(_ panel: PanelState?, countdowns: [String: Countdown] = [:]) {
        if model.countdowns != countdowns { model.countdowns = countdowns }
        guard model.panel != panel else { return }
        model.panel = panel
        if isVisible {
            // Grow or shrink with the content, keeping the edge nearest the bar in place, on screen.
            let visible = (screen ?? NSScreen.main)?.visibleFrame ?? frame
            setFrame(PanelPlacement.grown(frame, to: host.fittingSize, visible: visible), display: true)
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
