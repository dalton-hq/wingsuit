import AppKit
import SwiftUI

// The dock (glass doc § Dock): a 34 pt glass pill just above the macOS Dock, with one-click access to
// the panel, the mic and Settings. A non-activating, borderless panel at the status-bar level: a click
// never activates Wingsuit or raises anything (only Settings may activate Wingsuit, as the user asked).
// Toasts sit just above it, in the same window.

enum DockLayout {
    static let height: CGFloat = 34
    static let radius: CGFloat = 17
    static let button = CGSize(width: 30, height: 26)
    static let buttonRadius: CGFloat = 13
    static let separator = CGSize(width: 1, height: 14)
    static let separatorMargin: CGFloat = 2
    static let padding: CGFloat = 4
    static let gap: CGFloat = 2
    /// Above the visible frame's bottom, clear of the macOS Dock.
    static let lift: CGFloat = 10
    /// Between a toast and the dock.
    static let toastGap: CGFloat = 10

    static var size: CGSize {
        let items = 3 * button.width + separator.width + 2 * separatorMargin
        return CGSize(width: 2 * padding + items + 3 * gap, height: height)
    }
}

enum DockButton: CaseIterable, Equatable {
    case panel, mic, settings

    var label: String {
        switch self {
        case .panel: return "Open Wingsuit"
        case .mic: return "Talk"
        case .settings: return "Settings"
        }
    }
}

enum DockActions {
    /// The mic button is the hotkey's tap, exactly as the panel's mic button.
    static func action(for button: DockButton, tNs: UInt64) -> ShellAction {
        switch button {
        case .panel: return .togglePanel
        case .mic: return .send(PanelActions.mic(tNs: tNs))
        case .settings: return .openSettings(nil)
        }
    }
}

enum DockPlacement {
    /// Centred on `visible` (the screen's visibleFrame, AppKit coordinates), `DockLayout.lift` above its bottom.
    static func frame(size: CGSize, visible: CGRect) -> CGRect {
        CGRect(x: visible.midX - size.width / 2, y: visible.minY + DockLayout.lift, width: size.width, height: size.height)
    }

    /// The screen holding the mouse, else the main one, else the first.
    static func screenIndex(mouse: CGPoint, frames: [CGRect], main: Int?) -> Int? {
        if let hit = frames.firstIndex(where: { $0.contains(mouse) }) { return hit }
        if let main, frames.indices.contains(main) { return main }
        return frames.isEmpty ? nil : 0
    }
}

enum DockVisibility {
    static func visible(setting: Bool, setupOpen: Bool, confirming: Bool) -> Bool {
        setting && !setupOpen && !confirming
    }

    /// A confirm countdown is on screen: the bar's or a confirm mark's.
    static func confirming(_ s: UIState) -> Bool {
        if s.bar.kind == .confirm { return true }
        return s.marks.values.contains { if case .confirm = $0.mark { return true } else { return false } }
    }
}

// MARK: - Views

final class DockModel: ObservableObject {
    @Published var toast: Toast?
    @Published var micOpen = false
}

struct DockView: View {
    var micOpen = false
    var onButton: (DockButton) -> Void = { _ in }

    var body: some View {
        HStack(spacing: DockLayout.gap) {
            button(.panel) { GlideMark().frame(width: 15, height: 15) }
            Rectangle().fill(Theme.separator)
                .frame(width: DockLayout.separator.width, height: DockLayout.separator.height)
                .padding(.horizontal, DockLayout.separatorMargin)
            button(.mic) {
                Image(systemName: micOpen ? "mic.fill" : "mic")
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(micOpen ? Theme.accent : Theme.text)
            }
            button(.settings) {
                Image(systemName: "gearshape").font(.system(size: 13, weight: .medium)).foregroundStyle(Theme.text)
            }
        }
        .padding(.horizontal, DockLayout.padding)
        .frame(height: DockLayout.height)
        .glass(Capsule())
    }

    private func button<L: View>(_ which: DockButton, @ViewBuilder label: () -> L) -> some View {
        Button { onButton(which) } label: {
            label().frame(width: DockLayout.button.width, height: DockLayout.button.height)
        }
        .buttonStyle(HoverButtonStyle(radius: DockLayout.buttonRadius))
        .accessibilityLabel(which.label)
        .help(which.label)
    }
}

/// A button with the glass hover fill and a small press: the dock's, and the panel's icon buttons.
struct HoverButtonStyle: ButtonStyle {
    var radius: CGFloat
    var forceHover = false

    func makeBody(configuration: Configuration) -> some View {
        HoverBody(configuration: configuration, radius: radius, forceHover: forceHover)
    }

    private struct HoverBody: View {
        let configuration: Configuration
        var radius: CGFloat
        var forceHover: Bool
        @State private var hovering = false

        var body: some View {
            let motion = DockMotion.of(reduceMotion: SystemMotion.reduce)
            configuration.label
                .background(RoundedRectangle(cornerRadius: radius, style: .continuous)
                    .fill(Theme.hoverFill).opacity(hovering || forceHover ? 1 : 0))
                .contentShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
                .scaleEffect(configuration.isPressed ? motion.pressScale : 1)
                .animation(.easeOut(duration: motion.hoverFade), value: hovering)
                .animation(.easeOut(duration: 0.08), value: configuration.isPressed)
                .onHover { hovering = $0 }
        }
    }
}

private struct DockRoot: View {
    @ObservedObject var model: DockModel
    var onAction: (ShellAction) -> Void

    var body: some View {
        VStack(spacing: DockLayout.toastGap) {
            if let toast = model.toast {
                ToastView(toast: toast) { onAction($0.effect) }
                    .transition(.opacity)
            }
            DockView(micOpen: model.micOpen) { onAction(DockActions.action(for: $0, tNs: nowNs())) }
        }
        .animation(.easeInOut(duration: 0.18), value: model.toast)
        .environment(\.glassShadow, false)  // the window's own shadow: it never takes clicks
        .fixedSize()
    }
}

final class DockWindow: NSPanel {
    let model = DockModel()
    var onAction: (ShellAction) -> Void = { _ in }
    private var host: FirstClickHostingView<DockRoot>!
    /// The dock pill's frame, for placing the panel and the toast.
    private(set) var dockFrame: CGRect = .zero
    private var screenObserver: NSObjectProtocol?

    init() {
        super.init(contentRect: NSRect(origin: .zero, size: DockLayout.size),
                   styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        isFloatingPanel = true
        level = .statusBar
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle, .stationary]
        hidesOnDeactivate = false
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true  // follows the glass's shape; unlike a drawn shadow it never takes clicks
        isMovable = false
        isReleasedWhenClosed = false
        host = FirstClickHostingView(rootView: DockRoot(model: model, onAction: { [weak self] in self?.onAction($0) }))
        contentView = host
        let launchScreen = DockPlacement.screenIndex(
            mouse: NSEvent.mouseLocation, frames: NSScreen.screens.map(\.frame),
            main: NSScreen.main.flatMap { m in NSScreen.screens.firstIndex(of: m) })
        place(on: launchScreen.map { NSScreen.screens[$0] })
        screenObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main
        ) { [weak self] _ in self?.place(on: NSScreen.main) }
    }

    deinit {
        if let screenObserver { NotificationCenter.default.removeObserver(screenObserver) }
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    /// The frame the panel opens above: the dock and any toast on it.
    var anchorFrame: CGRect { frame }

    func place(on screen: NSScreen?) {
        let visible = (screen ?? NSScreen.main ?? NSScreen.screens.first)?.visibleFrame
            ?? CGRect(x: 0, y: 0, width: 1440, height: 900)
        dockFrame = DockPlacement.frame(size: DockLayout.size, visible: visible)
        relayout()
    }

    /// Fits the window around the dock and any toast, the dock fixed in place.
    private func relayout() {
        host.layoutSubtreeIfNeeded()
        let size = host.fittingSize
        setFrame(NSRect(x: dockFrame.midX - size.width / 2, y: dockFrame.minY, width: size.width, height: size.height),
                 display: true)
        invalidateShadow()
    }

    func update(toast: Toast?, micOpen: Bool) {
        if model.micOpen != micOpen { model.micOpen = micOpen }
        guard model.toast != toast else { return }
        model.toast = toast
        relayout()
    }

    func setShown(_ shown: Bool) {
        if shown, !isVisible {
            relayout()
            orderFrontRegardless()  // never activates the app
        } else if !shown, isVisible {
            orderOut(nil)
        }
    }
}
