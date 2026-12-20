import Foundation
import Combine

/// Shared by the menu and Settings. Only a direct click can download or install an update.
/// A background check can change the menu title, never open a window or interrupt a task.
final class AppUpdater: ObservableObject {
    enum Phase: Equatable {
        case idle, checking, current, available(AppRelease), failed(String)
        case downloading(AppRelease, Double?), installing(AppRelease)

        var menuTitle: String {
            switch self {
            case .checking: return "Checking for Updates…"
            case .downloading, .installing: return "Updating Wingsuit…"
            case let .available(release): return "Update to \(release.version) and Restart"
            default: return "Check for Updates…"
            }
        }

        var inProgress: Bool {
            switch self {
            case .checking, .downloading, .installing: return true
            default: return false
            }
        }
    }

    let version: String
    @Published private(set) var phase: Phase = .idle {
        didSet {
            if oldValue.menuTitle != phase.menuTitle { onChange(menuTitle, phase.inProgress) }
        }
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
    typealias Progress = @MainActor @Sendable (Double?) -> Void
    typealias Restart = @MainActor () throws -> Void
    var prepare: @MainActor (AppRelease, @escaping Progress) async throws -> Restart = { _, _ in
        throw UpdateInstaller.Problem.location
    }

    private var timer: Timer?
    private var operation: Task<Void, Never>?
    private var downloadID: UUID?
    /// Owned only while the same offer is visible. A fresh click is required after a busy task.
    private var preparedRestart: Restart?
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
        downloadID = nil
        preparedRestart = nil
        background = false
        switch phase {
        case .checking: phase = .idle
        case let .downloading(release, _), let .installing(release): phase = .available(release)
        default: break
        }
    }

    func perform() {
        switch phase {
        case .checking, .downloading, .installing: break
        case let .available(release): install(release)
        default: check(automatically: false)
        }
    }

    private func check(automatically: Bool) {
        guard !phase.inProgress else { return }
        preparedRestart = nil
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
        let id = UUID()
        downloadID = id
        phase = preparedRestart == nil ? .downloading(release, nil) : .installing(release)
        operation = Task { @MainActor in
            do {
                try Task.checkCancellation()
                let restart: Restart
                if let preparedRestart {
                    restart = preparedRestart
                } else {
                    restart = try await prepare(release) { [weak self] fraction in
                        // A queued callback may arrive during a retry of the same version.
                        guard let self, self.downloadID == id, case .downloading = self.phase else { return }
                        self.phase = fraction.map { .downloading(release, $0) } ?? .installing(release)
                    }
                }
                guard !Task.isCancelled else { return }
                downloadID = nil
                operation = nil
                guard blocker == nil else {
                    preparedRestart = restart
                    phase = .available(release)
                    return
                }
                preparedRestart = nil
                try restart()
            } catch {
                guard !Task.isCancelled else { return }
                downloadID = nil
                operation = nil
                phase = .failed(error.localizedDescription)
            }
        }
    }
}
