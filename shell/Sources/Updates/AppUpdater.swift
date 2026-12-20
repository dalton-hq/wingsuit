import Foundation
import Combine

/// Shared by the menu and Settings. Only a direct click can download or install an update.
/// A background check can change the menu title, never open a window or interrupt a task.
final class AppUpdater: ObservableObject {
    enum Phase: Equatable {
        case idle, checking, current, available(AppRelease), installing, failed(String)

        var menuTitle: String {
            switch self {
            case .checking: return "Checking for Updates…"
            case .installing: return "Updating Wingsuit…"
            case let .available(release): return "Update to \(release.version) and Restart"
            default: return "Check GitHub for Updates…"
            }
        }

        var inProgress: Bool { self == .checking || self == .installing }
    }

    let version: String
    @Published private(set) var phase: Phase = .idle {
        didSet { onChange(menuTitle, phase.inProgress) }
    }
    @Published var blocker: String? = "Waiting for Wingsuit to connect." {
        didSet { if case .available = phase { onChange(menuTitle, false) } }
    }
    var menuTitle: String {
        if case .available = phase, blocker != nil { return "View Update…" }
        return phase.menuTitle
    }
    @Published private(set) var backgroundAllowed = false
    @Published var automatic: Bool {
        didSet {
            savePreference(automatic)
            schedule()
        }
    }
    var onChange: (String, Bool) -> Void = { _, _ in }
    var savePreference: (Bool) -> Void = { _ in }
    var lookup: @MainActor (String) async throws -> AppRelease? = ReleaseFeed.latest
    var prepare: @MainActor (AppRelease) async throws -> @MainActor () throws -> Void = { _ in throw UpdateInstaller.Problem.location }

    private var timer: Timer?
    private var operation: Task<Void, Never>?
    private var background = false
    private var lastCheckNs: UInt64?

    init(version: String, automatic: Bool) {
        self.version = version
        self.automatic = automatic
    }

    static func restartBlocker(_ state: UIState, session: ListenSession, hasDraft: Bool) -> String? {
        if !state.connected { return "Waiting for Wingsuit to connect." }
        if hasDraft { return "Send or clear your draft in the panel first." }
        if session.inUse { return "Finish your voice session first." }
        guard state.idleForReadout,
              state.bar.kind == .idle || state.bar.isEmptyRest || PanelReadout(state.bar)?.isReceipt == true
        else { return "Finish active tasks before restarting." }
        return nil
    }

    /// Unknown, disconnected and local settings all suppress automatic GitHub traffic.
    func configure(settings: [String: JSONValue]) {
        let allowed = settings["privacy.local_only"] == .bool(false) && settings["privacy.cloud_consent"] == .bool(true)
        guard allowed != backgroundAllowed else { return }
        backgroundAllowed = allowed
        schedule()
    }

    private func schedule() {
        timer?.invalidate()
        timer = nil
        guard automatic && backgroundAllowed else {
            if background { cancel() }
            return
        }
        if lastCheckNs == nil || nowNs() - (lastCheckNs ?? 0) >= 86_400_000_000_000 {
            check(automatically: true)
        }
        timer = mainTimer(after: 24 * 60 * 60, repeats: true) { [weak self] in
            self?.check(automatically: true)
        }
    }

    func stop() {
        timer?.invalidate()
        timer = nil
        cancel()
    }

    func cancel() {
        operation?.cancel()
        operation = nil
        background = false
        if phase.inProgress { phase = .idle }
    }

    func perform() {
        switch phase {
        case .checking, .installing: break
        case let .available(release): install(release)
        default: check(automatically: false)
        }
    }

    private func check(automatically: Bool) {
        guard !phase.inProgress else { return }
        background = automatically
        phase = .checking
        operation = Task { @MainActor in
            do {
                try Task.checkCancellation()
                let release = try await lookup(version)
                guard !Task.isCancelled else { return }
                lastCheckNs = nowNs()
                phase = release.map(Phase.available) ?? .current
            } catch {
                guard !Task.isCancelled else { return }
                phase = .failed(error.localizedDescription)
            }
            background = false
            operation = nil
        }
    }

    private func install(_ release: AppRelease) {
        guard blocker == nil else { return }
        phase = .installing
        operation = Task { @MainActor in
            do {
                let restart = try await prepare(release)
                guard !Task.isCancelled else { return }
                operation = nil
                // Never schedule a surprise restart for later. A fresh click is required.
                guard blocker == nil else { phase = .available(release); return }
                try restart()
            } catch {
                guard !Task.isCancelled else { return }
                operation = nil
                phase = .failed(error.localizedDescription)
            }
        }
    }
}
