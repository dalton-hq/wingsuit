import AppKit
import SwiftUI

/// Holds the setup state for the window and runs each event's effects.
final class SetupModel: ObservableObject {
    @Published private(set) var state: SetupState
    /// Runs one effect (the window: the probe, the core, the store, closing).
    var perform: (SetupEffect) -> Void

    init(state: SetupState, perform: @escaping (SetupEffect) -> Void = { _ in }) {
        self.state = state
        self.perform = perform
    }

    func send(_ event: SetupEvent) {
        var next = state
        let effects = reduce(&next, event)
        state = next
        effects.forEach(perform)
    }
}

/// Re-renders SetupView when the model changes.
private struct SetupRoot: View {
    @ObservedObject var model: SetupModel

    var body: some View {
        SetupView(state: model.state) { [model] in model.send($0) }
    }
}

/// "Set up Wingsuit": one titled, closable window with the live checklist. While it is visible a 1 s
/// timer feeds the silent permission checks in; the timer stops when it closes.
///
/// It comes to the front only from `present()`, which AppController calls on first launch (the user
/// just opened the app) and from Setup… in the menu. Core messages, polls and reconnects only update it.
final class SetupWindow: NSWindow, NSWindowDelegate {
    let model: SetupModel
    private let store: SetupStore
    private let send: (ShellMsg) -> Void
    private let onConsent: (Bool) -> Void
    /// The window closed (its close button or Done): AppController brings an unanswered consent back.
    var onClose: () -> Void = {}
    private var poll: Timer?

    /// `send` goes to the core; `onConsent` answers the consent request (AppController clears its own
    /// pending consent and sends `ui.consent`).
    init(store: SetupStore, send: @escaping (ShellMsg) -> Void, onConsent: @escaping (Bool) -> Void) {
        self.store = store
        self.send = send
        self.onConsent = onConsent
        self.model = SetupModel(state: SetupState(completed: store.completed))
        super.init(contentRect: NSRect(origin: .zero, size: SetupView.size),
                   styleMask: [.titled, .closable], backing: .buffered, defer: true)
        appearance = Theme.appearance
        title = SetupCopy.windowTitle
        isReleasedWhenClosed = false
        delegate = self
        contentView = NSHostingView(rootView: SetupRoot(model: model))
        model.perform = { [weak self] in self?.run($0) }
        center()
    }

    var isOpen: Bool { isVisible }

    /// Shows the window in front and starts polling. Only for the user's own action: first launch or
    /// Setup… in the menu.
    func present() {
        let wasOpen = isVisible
        makeKeyAndOrderFront(nil)
        NSApp.activate()
        guard !wasOpen else { return }
        model.send(.polled(PermissionProbe.snapshot(), nowNs: nowNs()))
        model.send(.opened(nowNs: nowNs()))
        startPolling()
    }

    /// Hands the window a core-side event (a doctor report, settings, a consent request). Never raises it.
    func feed(_ event: SetupEvent) {
        model.send(event)
    }

    private func startPolling() {
        poll?.invalidate()
        poll = mainTimer(after: 1, repeats: true) { [weak self] in
            self?.model.send(.polled(PermissionProbe.snapshot(), nowNs: nowNs()))
        }
    }

    func windowWillClose(_ notification: Notification) {
        poll?.invalidate()
        poll = nil
        onClose()
    }

    private func run(_ effect: SetupEffect) {
        switch effect {
        case .requestMicrophone, .requestAccessibility, .requestInputMonitoring, .requestScreenRecording,
             .openPane, .relaunch:
            PermissionProbe.perform(effect)
        case .sendDoctorRequest:
            send(.doctorRequest)
        case let .sendConsent(cloud):
            onConsent(cloud)
        case .persistCompleted:
            store.completed = true
        case .close:
            close()
        }
    }
}

// MARK: - Snapshots

/// Three fixed states for `Wingsuit --snapshot`: fresh, part-granted with the relaunch offered, all
/// green. Built from SetupState values; the probe is never called.
enum SetupSamples {
    private static func check(_ id: String, ok: Bool, required: Bool = true, fix: String? = nil) -> DoctorCheckMsg {
        DoctorCheckMsg(id: id, name: id, ok: ok, required: required, detail: "", fix: fix)
    }

    static var fresh: SetupState { SetupState() }

    static var partial: SetupState {
        var s = SetupState()
        _ = reduce(&s, .polled(PermissionSnapshot(mic: .authorized, accessibility: true, inputMonitoring: false,
                                                  screenRecording: false), nowNs: 1))
        s.requested = [.microphone, .accessibility, .inputMonitoring, .screenRecording]
        _ = reduce(&s, .doctor([
            check("cua_driver", ok: true),
            check("cua_permissions", ok: false,
                  fix: "Open Wingsuit.app and grant Accessibility and Screen Recording when it asks (docs/onboarding.md)."),
            check("anthropic", ok: true, required: false, fix: "Optional: run ant auth login, or set ANTHROPIC_API_KEY."),
        ], nowNs: 2))
        return s
    }

    static var done: SetupState {
        var s = SetupState()
        _ = reduce(&s, .polled(PermissionSnapshot(mic: .authorized, accessibility: true, inputMonitoring: true,
                                                  screenRecording: true), nowNs: 1))
        _ = reduce(&s, .doctor([check("cua_driver", ok: true), check("cua_permissions", ok: true),
                                check("anthropic", ok: true, required: false)], nowNs: 2))
        _ = reduce(&s, .settings(cloudConsent: true))
        return s
    }

    static func views() -> [(String, AnyView)] {
        [("setup-fresh", fresh), ("setup-partial", partial), ("setup-done", done)].map { name, state in
            (name, AnyView(SetupSnapshotFrame { SetupView(state: state) }))
        }
    }
}

/// A window frame around the setup view, for snapshots, like the settings frame.
private struct SetupSnapshotFrame<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 0) {
            ZStack {
                HStack(spacing: 8) {
                    ForEach(0..<3, id: \.self) { _ in Circle().fill(Color(hex: 0xDCDFE1)).frame(width: 12, height: 12) }
                    Spacer()
                }
                Text(SetupCopy.windowTitle).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.muted)
            }
            .padding(.horizontal, 16)
            .frame(height: 38)
            .background(Theme.paper)
            Rectangle().fill(Theme.line).frame(height: 1)
            content
        }
        .frame(width: SetupView.size.width)
        .clipShape(RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Theme.line, lineWidth: 1))
        .background(RoundedRectangle(cornerRadius: 12).fill(Color.white).shadow(color: Theme.shadow, radius: 18, y: 8))
        .padding(40)
        .background(Theme.canvas)
    }
}
