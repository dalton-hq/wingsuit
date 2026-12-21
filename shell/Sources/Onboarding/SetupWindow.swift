import AppKit
import SwiftUI

/// Shares permission checks and request history between Setup and Privacy.
final class SetupModel: ObservableObject {
    @Published private(set) var state: SetupState
    /// Runs one effect (the window: the probe, the core, the store, closing).
    var perform: (SetupEffect) -> Void

    /// Allow previews to display saved state without contacting macOS.
    init(state: SetupState, perform: @escaping (SetupEffect) -> Void = { _ in }) {
        self.state = state
        self.perform = perform
    }

    /// Only Setup needs the background control checks.
    var setupVisible = false { didSet { updatePolling() } }
    /// Settings can stay open on another page without checking permissions.
    var privacyVisible = false { didSet { updatePolling() } }
    /// Only the running app supplies a live macOS probe.
    var snapshot: (() -> PermissionSnapshot)?
    /// Both windows use one timer.
    private var timer: Timer?
    /// Let the app remove a resolved warning without changing other messages.
    var checked: (PermissionSnapshot, PermissionSnapshot) -> Void = { _, _ in }

    /// Poll while either checklist is in use.
    private func updatePolling() {
        timer?.invalidate()
        // A closed window can keep its SwiftUI view alive.
        guard snapshot != nil, setupVisible || privacyVisible else { return }
        refresh()
        timer = mainTimer(after: 1, repeats: true) { [weak self] in self?.refresh() }
    }

    /// Privacy needs only silent macOS checks, without starting the driver.
    func refresh() {
        // Compare grants so a failed audio device is not retried every second.
        let previous: PermissionSnapshot = state.perms
        // Samples must never inspect the host Mac.
        guard let snapshot = snapshot?() else { return }
        // Setup also checks the core and saves first-run completion.
        if setupVisible {
            send(.polled(snapshot, nowNs: nowNs()))
        // Privacy skips the doctor's checks and completion rules.
        } else {
            // Update a copy so unchanged checks do not publish a view update.
            var next: SetupState = state
            next.observe(snapshot)
            // Avoid redrawing the cards on every timer tick.
            if next != state { state = next }
        }
        checked(previous, snapshot)
    }

    /// Apply a user action or a status update before running its effects.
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
/// timer feeds the silent permission checks to both windows.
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

    /// `send` goes to the core; `onConsent` answers the consent request (AppController clears its own
    /// pending consent and sends `ui.consent`).
    init(model: SetupModel, store: SetupStore, send: @escaping (ShellMsg) -> Void,
         onConsent: @escaping (Bool) -> Void) {
        self.store = store
        self.send = send
        self.onConsent = onConsent
        // Use the same request history when users move between the two windows.
        self.model = model
        super.init(contentRect: NSRect(origin: .zero, size: SetupView.size),
                   styleMask: [.titled, .closable], backing: .buffered, defer: true)
        title = SetupCopy.windowTitle
        titlebarAppearsTransparent = true
        isOpaque = false
        backgroundColor = .clear
        isReleasedWhenClosed = false
        delegate = self
        contentView = NSHostingView(rootView: SetupRoot(model: model).glass(Rectangle()))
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
        // Include the background control check while Setup is visible.
        model.setupVisible = true
        model.send(.opened(nowNs: nowNs()))
    }

    /// Hands the window a core-side event (a doctor report, settings, a consent request). Never raises it.
    func feed(_ event: SetupEvent) {
        model.send(event)
    }

    /// Keep polling if the user still has Privacy open.
    func windowWillClose(_ notification: Notification) {
        model.setupVisible = false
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
        var downloading = partial
        downloading.cloudReady = false
        let cases: [(String, SetupState, LocalModels.Phase)] = [
            ("setup-fresh", fresh, .missing(["qwen3.5:4b"])),
            ("setup-downloading", downloading, .pulling("qwen3.5:4b", 0.43)),
            ("setup-partial", partial, .ready),
            ("setup-done", done, .ready)
        ]
        return cases.map { name, state, phase in
            (name, AnyView(SetupSnapshotFrame { SetupView(state: state, local: LocalModels(phase: phase)) }))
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
                    ForEach(0..<3, id: \.self) { _ in Circle().fill(Theme.secondary.opacity(0.45)).frame(width: 12, height: 12) }
                    Spacer()
                }
                Text(SetupCopy.windowTitle).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.secondary)
            }
            .padding(.horizontal, 16)
            .frame(height: 38)
            content
        }
        .frame(width: SetupView.size.width)
        .glass(cornerRadius: 12)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .padding(48)
        .background(SnapshotCanvas())
    }
}
