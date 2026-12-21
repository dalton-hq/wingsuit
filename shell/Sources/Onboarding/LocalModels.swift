import Foundation
import SwiftUI

/// Start only our own loopback service, and only for the default local configuration.
/// A source install, a custom server and a cloud-only setup manage their own models.
struct LocalPlan: Equatable {
    static let endpoint = "http://127.0.0.1:11434"
    let models: [String]

    init?(_ settings: [String: JSONValue]) {
        guard settings["privacy.local_only"]?.boolValue == true,
              settings["models.ollama_url"]?.stringValue == Self.endpoint,
              let fast = settings["models.local_plan"]?.stringValue, !fast.isEmpty,
              let vision = settings["models.local_deep"]?.stringValue, !vision.isEmpty else { return nil }
        models = fast == vision ? [fast] : [fast, vision]
    }

    func missing(from tags: [String]) -> [String] {
        models.filter { name in
            !tags.contains(name) && (name.contains(":") || !tags.contains(name + ":latest"))
        }
    }

    static func size(_ names: [String]) -> String {
        switch names {
        case ["qwen3.5:4b"]: return "about 4 GB"
        case ["qwen3.5:9b"]: return "about 8 GB"
        default: return "size varies by model"
        }
    }
}

/// Keep Kev and Ollama requests on this Mac by refusing HTTP redirects.
final class LoopbackOnly: NSObject, URLSessionTaskDelegate {
    /// Decline the proposed URL before the session can contact another server.
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

final class LocalModels: ObservableObject {
    static let shared = LocalModels()
    private let helper = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/ollama")
    var isBundled: Bool { FileManager.default.isExecutableFile(atPath: helper.path) }
    enum Phase: Equatable {
        case hidden, starting, missing([String]), pulling(String, Double?), ready, failed(String)
    }
    @Published private(set) var phase: Phase = .hidden {
        didSet {
            if phase.isPulling != oldValue.isPulling { onDownloadChange() }
        }
    }
    var downloading: Bool { phase.isPulling }
    var onDownloadChange: () -> Void = {}
    var onChange: () -> Void = {}
    var openSettings: () -> Void = {}
    private var plan: LocalPlan?
    private var work: Task<Void, Never>?
    private var server: Process?
    private let session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.connectionProxyDictionary = [:]
        config.urlCache = nil
        config.timeoutIntervalForResource = 6 * 3600
        return URLSession(configuration: config, delegate: LoopbackOnly(), delegateQueue: nil)
    }()

    func configure(settings: [String: JSONValue]) {
        guard isBundled else { return }
        let next = LocalPlan(settings)
        guard next != plan else { return }
        guard let next else { stop(); return }
        plan = next
        refresh()
    }

    func stop() {
        work?.cancel()
        work = nil
        plan = nil
        phase = .hidden
        if let server, server.isRunning { server.terminate() }
        server = nil
    }

    private func start() throws {
        if server?.isRunning == true { return }
        let child = Process()
        child.executableURL = helper
        child.arguments = ["serve"]
        var env = ProcessInfo.processInfo.environment
        env["OLLAMA_HOST"] = "127.0.0.1:11434"
        env["OLLAMA_NO_CLOUD"] = "1"
        env["OLLAMA_NOPRUNE"] = "1"
        env.removeValue(forKey: "OLLAMA_ORIGINS")
        child.environment = env
        child.standardOutput = FileHandle.nullDevice
        child.standardError = FileHandle.nullDevice
        child.terminationHandler = { [weak self] child in
            DispatchQueue.main.async {
                guard let self, self.server === child else { return }
                self.server = nil
                if self.phase == .ready || self.downloading || self.isAwaitingDownload {
                    self.refresh()
                }
            }
        }
        try child.run()
        server = child
    }

    private var isAwaitingDownload: Bool { if case .missing = phase { return true }; return false }

    private struct Inventory: Decodable {
        struct Item: Decodable { let name: String }
        let models: [Item]
    }

    private func installed() async throws -> [String] {
        let url = URL(string: LocalPlan.endpoint + "/api/tags")!
        let (data, response) = try await session.data(for: URLRequest(url: url, timeoutInterval: 2))
        guard (response as? HTTPURLResponse)?.statusCode == 200 else { throw URLError(.badServerResponse) }
        return try JSONDecoder().decode(Inventory.self, from: data).models.map(\.name)
    }

    func checkAgain() {
        if !downloading && phase != .starting { refresh() }
    }

    func refresh() {
        guard let plan else { return }
        work?.cancel()
        phase = .starting
        work = Task { @MainActor in
            do {
                var tags = try? await installed()
                try Task.checkCancellation()
                if tags == nil {
                    try start()
                    for _ in 0..<120 {
                        try await Task.sleep(nanoseconds: 250_000_000)
                        tags = try? await installed()
                        if tags != nil || server?.isRunning != true { break }
                    }
                }
                try Task.checkCancellation()
                guard let tags else { throw URLError(.cannotConnectToHost) }
                let missing = plan.missing(from: tags)
                phase = missing.isEmpty ? .ready : .missing(missing)
                onChange()
            } catch {
                if !Task.isCancelled { phase = .failed("Couldn’t start local models. Check that port 11434 is available.") }
            }
        }
    }

    struct Pull: Decodable {
        let status: String?
        let error: String?
        let total: Int64?
        let completed: Int64?
        var fraction: Double? {
            guard let total, total > 0, let completed else { return nil }
            return min(1, max(0, Double(completed) / Double(total)))
        }
    }

    private struct DownloadError: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }

    /// Only this explicit button action can send a pull. Never pull a newly edited model
    /// in response to a previous click. A settings change cancels the entire operation.
    func download() {
        guard let plan, case let .missing(names) = phase, let first = names.first else { return }
        work?.cancel()
        phase = .pulling(first, nil)
        work = Task { @MainActor in
            do {
                for model in names {
                    try Task.checkCancellation()
                    phase = .pulling(model, nil)
                    var request = URLRequest(url: URL(string: LocalPlan.endpoint + "/api/pull")!, timeoutInterval: 180)
                    request.httpMethod = "POST"
                    request.setValue("application/json", forHTTPHeaderField: "Content-Type")
                    request.httpBody = try JSONSerialization.data(withJSONObject: ["model": model, "stream": true])
                    let (bytes, response) = try await session.bytes(for: request)
                    guard (response as? HTTPURLResponse)?.statusCode == 200 else { throw URLError(.badServerResponse) }
                    var done = false
                    for try await line in bytes.lines {
                        try Task.checkCancellation()
                        let row = try JSONDecoder().decode(Pull.self, from: Data(line.utf8))
                        if let problem = row.error { throw DownloadError(message: String(problem.prefix(200))) }
                        if row.status == "success" { done = true; break }
                        let next = Phase.pulling(model, row.fraction)
                        if phase != next { phase = next }
                    }
                    guard done else { throw URLError(.networkConnectionLost) }
                }
                let tags = try await installed()
                try Task.checkCancellation()
                guard plan.missing(from: tags).isEmpty else { throw URLError(.resourceUnavailable) }
                phase = .ready
                onChange()
            } catch {
                if !Task.isCancelled { phase = .failed("Download interrupted. " + error.localizedDescription) }
            }
        }
    }
}

private extension LocalModels.Phase {
    var isPulling: Bool {
        if case .pulling = self { return true }
        return false
    }
}

struct LocalModelCard: View {
    @ObservedObject var local = LocalModels.shared
    var setup = false

    @ViewBuilder private var action: some View {
        switch local.phase {
        case .hidden, .ready: EmptyView()
        case .starting: Spinner().frame(width: 14, height: 14)
        case .missing: PillButton.primary("Download") { local.download() }
        case .pulling: PillButton.secondary("Cancel") { local.refresh() }
        case .failed: PillButton.secondary("Try again") { local.refresh() }
        }
    }

    private var detail: String {
        switch local.phase {
        case .hidden: return ""
        case .starting: return "Checking what’s already on this Mac…"
        case .ready: return "Ready to work on this Mac."
        case let .missing(models): return "Download \(models.joined(separator: " and ")) from Ollama (\(LocalPlan.size(models))) to run locally."
        case let .pulling(name, progress):
            return "Downloading \(name)" + (progress.map { " · \(Int($0 * 100))%" } ?? "…")
        case let .failed(reason): return reason
        }
    }

    /// Show the local model status and any setup alternatives.
    var body: some View {
        // Hide the download controls when local models are outside the current plan.
        if local.phase != .hidden {
            ModelDownloadCard(title: "Local models", detail: detail, ready: local.phase == .ready) {
                // Only show a percentage when the server reports progress.
                if case let .pulling(_, progress) = local.phase, let progress {
                    ProgressView(value: progress).progressViewStyle(.linear)
                }
                // Let users finish Setup with a different provider if a download is impractical.
                if setup && local.phase != .ready {
                    Button("Choose a different model or provider…", action: local.openSettings)
                        .buttonStyle(.plain).font(.system(size: 12)).foregroundStyle(Theme.accentInk)
                }
            } action: { action }
        }
    }
}

/// Give Kev and Ollama a common layout while each controls its own actions.
struct ModelDownloadCard<Extra: View, Action: View>: View {
    /// Name the feature that needs this download.
    let title: String
    /// Explain what is missing or running.
    let detail: String
    /// Use the checkmark only after the model passes its check.
    let ready: Bool
    /// Reserve space for progress or an alternative provider link.
    @ViewBuilder var extra: Extra
    /// Let each installer supply its own button or activity indicator.
    @ViewBuilder var action: Action

    /// Keep the action visible beside long status messages.
    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: ready ? "checkmark.circle.fill" : "arrow.down.circle")
                .font(.system(size: 14)).foregroundStyle(Theme.accentInk)
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                Text(detail).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                extra
            }.frame(maxWidth: .infinity, alignment: .leading)
            action
        }
        .padding(.horizontal, 13).padding(.vertical, 10)
        .background(RoundedRectangle(cornerRadius: 11).fill(Theme.fieldFill))
        .overlay(RoundedRectangle(cornerRadius: 11).strokeBorder(Theme.fieldBorder, lineWidth: 1))
    }
}
