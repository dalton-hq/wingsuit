import AppKit
import SwiftUI

// The bar's window: a non-activating floating panel on every Space. It never becomes key, so a click
// on it never takes the keyboard from the user's app. Drag it anywhere; on release it snaps to the
// nearest corner (or bottom center) and remembers it in UserDefaults.

/// Holds what the bar shows, so SwiftUI redraws without rebuilding the hosting view.
final class BarModel: ObservableObject {
    @Published var state = BarState(kind: .idle, text: "")
    @Published var countdown: Countdown?
}

private struct BarRoot: View {
    @ObservedObject var model: BarModel
    var onTap: () -> Void
    var onButton: (BarButton) -> Void

    var body: some View {
        BarView(state: model.state, countdown: model.countdown, onTap: onTap, onButton: onButton)
            .environment(\.glassShadow, false)  // the window's own shadow: it never takes clicks
            .padding(BarWindow.margin)
            .fixedSize()
    }
}

/// An NSHostingView that takes the first click even though its window is never key.
final class FirstClickHostingView<Content: View>: NSHostingView<Content> {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

final class BarWindow: NSPanel {
    static let cornerDefaultsKey = "bar.corner"
    /// A hair of room around the pill so its border is never clipped. The shadow is the window's.
    static let margin: CGFloat = 1

    let model = BarModel()
    var onTap: () -> Void = {}
    var onButton: (BarButton) -> Void = { _ in }
    /// Called after a drag snaps the bar to a new corner (the app also sends `settings.set bar.corner`).
    var onCornerChange: (BarCorner) -> Void = { _ in }
    private(set) var corner: BarCorner
    private let defaults: UserDefaults
    private var host: FirstClickHostingView<BarRoot>!

    // Drag tracking.
    private var dragStartMouse: NSPoint?
    private var dragStartOrigin: NSPoint = .zero
    private var dragging = false

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        corner = defaults.string(forKey: BarWindow.cornerDefaultsKey).flatMap(BarCorner.init(rawValue:)) ?? .bottomCenter
        super.init(contentRect: NSRect(x: 0, y: 0, width: 60, height: 60),
                   styleMask: [.borderless, .nonactivatingPanel],
                   backing: .buffered, defer: false)
        isFloatingPanel = true
        level = .statusBar
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle, .stationary]
        hidesOnDeactivate = false
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true  // the system shadow follows the glass's shape
        isMovable = false  // we move it ourselves, so clicks still reach the buttons
        let root = BarRoot(model: model,
                           onTap: { [weak self] in self?.onTap() },
                           onButton: { [weak self] in self?.onButton($0) })
        host = FirstClickHostingView(rootView: root)
        contentView = host
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    /// Shows `state`, resizing around the content and keeping the bar anchored to its corner.
    func show(_ state: BarState, countdown: Countdown? = nil) {
        if model.state != state { model.state = state }
        if model.countdown != countdown { model.countdown = countdown }
        host.layoutSubtreeIfNeeded()
        place()
        if !isVisible { orderFrontRegardless() }  // never activates the app
    }

    /// Puts the window at its corner on its screen (or the main screen).
    func place() {
        guard let screen = screen ?? NSScreen.main ?? NSScreen.screens.first else { return }
        let size = host.fittingSize
        let m = BarWindow.margin
        let pill = CGSize(width: size.width - 2 * m, height: size.height - 2 * m)
        let origin = barOrigin(corner: corner, size: pill, visible: screen.visibleFrame)
        setFrame(NSRect(x: origin.x - m, y: origin.y - m, width: size.width, height: size.height), display: true)
        invalidateShadow()
    }

    func setCorner(_ new: BarCorner) {
        corner = new
        defaults.set(new.rawValue, forKey: BarWindow.cornerDefaultsKey)
        place()
    }

    // MARK: Drag and snap

    override func sendEvent(_ event: NSEvent) {
        switch event.type {
        case .leftMouseDown:
            dragStartMouse = NSEvent.mouseLocation
            dragStartOrigin = frame.origin
            dragging = false
            super.sendEvent(event)
        case .leftMouseDragged:
            guard let start = dragStartMouse else { return super.sendEvent(event) }
            let now = NSEvent.mouseLocation
            let dx = now.x - start.x, dy = now.y - start.y
            if !dragging && hypot(dx, dy) > 3 {
                dragging = true
                cancelPressedButton(like: event)
            }
            if dragging {
                setFrameOrigin(NSPoint(x: dragStartOrigin.x + dx, y: dragStartOrigin.y + dy))
            } else {
                super.sendEvent(event)
            }
        case .leftMouseUp:
            if dragging {
                finishDrag()
            } else {
                super.sendEvent(event)
            }
            dragStartMouse = nil
            dragging = false
        default:
            super.sendEvent(event)
        }
    }

    /// A drag that started on a button must not fire it: release the press far outside the window.
    private func cancelPressedButton(like event: NSEvent) {
        if let up = NSEvent.mouseEvent(with: .leftMouseUp, location: NSPoint(x: -10_000, y: -10_000),
                                       modifierFlags: [], timestamp: event.timestamp, windowNumber: windowNumber,
                                       context: nil, eventNumber: event.eventNumber, clickCount: 1, pressure: 0) {
            super.sendEvent(up)
        }
    }

    private func finishDrag() {
        let center = NSPoint(x: frame.midX, y: frame.midY)
        let target = NSScreen.screens.first { $0.frame.contains(center) } ?? screen ?? NSScreen.main
        guard let target else { return place() }
        let snapped = snapCorner(drop: center, in: target.frame)
        // Move onto the drop screen first, so place() uses its visible frame.
        setFrameOrigin(NSPoint(x: target.frame.midX, y: target.frame.midY))
        let changed = snapped != corner
        setCorner(snapped)
        if changed { onCornerChange(snapped) }
    }
}
