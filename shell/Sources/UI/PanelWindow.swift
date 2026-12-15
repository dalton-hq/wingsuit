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
}

final class PanelModel: ObservableObject {
    @Published var panel: PanelState?
    @Published var countdowns: [String: Countdown] = [:]
}

private struct PanelRoot: View {
    @ObservedObject var model: PanelModel
    var send: (ShellMsg) -> Void
    var jump: (WindowRef) -> Void

    var body: some View {
        PanelView(panel: model.panel, countdowns: model.countdowns, send: send, jump: jump)
            .padding(Theme.shadowMargin + 6)  // room for the shadow inside the window
            .fixedSize()
    }
}

final class PanelWindow: NSPanel {
    let model = PanelModel()
    var send: (ShellMsg) -> Void
    private var host: NSHostingView<PanelRoot>!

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
        hasShadow = false  // SwiftUI draws it
        isReleasedWhenClosed = false
        host = NSHostingView(rootView: PanelRoot(
            model: model,
            send: { [weak self] in self?.send($0) },
            jump: { WindowJump.raise($0) }))
        contentView = host
    }

    /// Key for typing; never main, so Wingsuit never becomes the active app.
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }

    /// Esc closes the panel.
    override func cancelOperation(_ sender: Any?) { close() }

    /// Opens beside the bar, or closes when open. The bar's click calls this.
    func toggle(barFrame: CGRect, screen: NSScreen?) {
        if isVisible { orderOut(nil) } else { show(barFrame: barFrame, screen: screen) }
    }

    func show(barFrame: CGRect, screen: NSScreen?) {
        let visible = (screen ?? NSScreen.main)?.visibleFrame ?? CGRect(x: 0, y: 0, width: 1440, height: 900)
        setFrame(PanelPlacement.frame(size: host.fittingSize, barFrame: barFrame, visible: visible), display: true)
        makeKeyAndOrderFront(nil)  // a non-activating panel: the user's app stays frontmost
    }

    func update(_ panel: PanelState?, countdowns: [String: Countdown] = [:]) {
        if model.countdowns != countdowns { model.countdowns = countdowns }
        guard model.panel != panel else { return }
        model.panel = panel
        if isVisible {
            // Grow or shrink with the content, keeping the edge nearest the bar in place.
            let size = host.fittingSize
            var f = frame
            if f.minY > (screen?.visibleFrame.midY ?? 0) { f.origin.y = f.maxY - size.height }
            f.size = size
            setFrame(f, display: true)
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

    /// The index of the best candidate: same title first, then the nearest frame.
    static func best(_ target: Info, in candidates: [Info]) -> Int? {
        func distance(_ a: CGRect, _ b: CGRect) -> CGFloat {
            abs(a.minX - b.minX) + abs(a.minY - b.minY) + abs(a.width - b.width) + abs(a.height - b.height)
        }
        return candidates.indices.min { i, j in
            let si = (candidates[i].title == target.title ? 0 : 100_000) + distance(candidates[i].frame, target.frame)
            let sj = (candidates[j].title == target.title ? 0 : 100_000) + distance(candidates[j].frame, target.frame)
            return si < sj
        }
    }
}

/// "Jump to window": a click by the user, so raising another app's window here is allowed.
/// Uses Accessibility (granted at setup); without it this does nothing and never prompts.
enum WindowJump {
    static func raise(_ win: WindowRef) {
        let app = AXUIElementCreateApplication(pid_t(win.pid))
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &value) == .success,
              let windows = value as? [AXUIElement], !windows.isEmpty else {
            NSRunningApplication(processIdentifier: pid_t(win.pid))?.activate()
            return
        }
        let target = cgInfo(win.windowId)
        let infos = windows.map(axInfo)
        let index = target.flatMap { WindowMatch.best($0, in: infos) } ?? 0
        AXUIElementPerformAction(windows[index], kAXRaiseAction as CFString)
        AXUIElementSetAttributeValue(windows[index], kAXMainAttribute as CFString, kCFBooleanTrue)
        NSRunningApplication(processIdentifier: pid_t(win.pid))?.activate()
    }

    /// The window's title and frame (global top-left) from the window server.
    private static func cgInfo(_ id: UInt32) -> WindowMatch.Info? {
        guard let list = CGWindowListCopyWindowInfo([.optionIncludingWindow], CGWindowID(id)) as? [[String: Any]],
              let info = list.first,
              let boundsDict = info[kCGWindowBounds as String] as? NSDictionary,
              let bounds = CGRect(dictionaryRepresentation: boundsDict) else { return nil }
        return WindowMatch.Info(title: info[kCGWindowName as String] as? String ?? "", frame: bounds)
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
