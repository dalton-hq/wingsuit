import Foundation
import SwiftUI

enum LocalPreset: String, CaseIterable {
    // The unqualified 2b tag can resolve to a substantially larger build.
    case compact = "qwen3.5:2b-q4_K_M"
    case standard = "qwen3.5:4b"
    case large = "qwen3.5:9b"

    var name: String {
        switch self {
        case .compact: return "Qwen 2B (experimental)"
        case .standard: return "Qwen 4B"
        case .large: return "Qwen 9B"
        }
    }

    var estimatedGB: Double {
        switch self {
        case .compact: return 1.946
        case .standard: return 4
        case .large: return 8
        }
    }

    var size: String { String(format: "about %.2g GB", estimatedGB) }

    func options(ram: UInt64) -> [LocalPreset] {
        Self.allCases.filter { $0 != .large || self == .large || ram >= 32 << 30 }
    }
}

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
        var selected = fast == vision ? [fast] : [fast, vision]  // Ollama tags to install, without repeats.
        // An empty Think follows Fast, so only its own distinct model adds a download.
        if let think = settings["models.local_reason"]?.stringValue, !think.isEmpty, !selected.contains(think) {
            selected.append(think)
        }
        models = selected
    }

    func missing(from tags: [String]) -> [String] {
        models.filter { name in
            !tags.contains(name) && (name.contains(":") || !tags.contains(name + ":latest"))
        }
    }

    static func readyForSetup(settings: [String: JSONValue], bundled: Bool, phase: LocalModels.Phase) -> Bool {
        guard bundled else { return true }
        guard settings["privacy.local_only"] != nil else { return false }
        return LocalPlan(settings) == nil || phase == .ready
    }

    var preset: LocalPreset? {
        models.count == 1 ? LocalPreset(rawValue: models[0]) : nil
    }

    enum Step: Equatable {
        case download([String]), use(ShellMsg), ready
    }

    /// Keep the saved model working until the selected replacement is on disk.
    func step(choosing choice: LocalPreset?, installed tags: [String]) -> Step {
        if let current = preset, let choice, current != choice {
            guard tags.contains(choice.rawValue) else { return .download([choice.rawValue]) }
            return .use(.modelsUseLocal(current: current.rawValue, model: choice.rawValue))
        }
        let missing = missing(from: tags)
        return missing.isEmpty ? .ready : .download(missing)
    }

    static func size(_ names: [String]) -> String {
        guard names.count == 1, let preset = LocalPreset(rawValue: names[0]) else { return "size varies by model" }
        return preset.size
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

    init(phase: Phase = .hidden) {
        self.phase = phase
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
    var useModel: (ShellMsg) -> Bool = { _ in false }
    @Published var choice: LocalPreset?
    private(set) var tags: [String] = []
    private var plan: LocalPlan?
    var preset: LocalPreset? { plan?.preset }
    var step: LocalPlan.Step {
        if let plan { return plan.step(choosing: choice, installed: tags) }
        if case let .missing(names) = phase { return .download(names) }
        return .ready
    }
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
        choice = nil
        refresh()
    }

    func stop() {
        work?.cancel()
        work = nil
        plan = nil
        choice = nil
        tags = []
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

    private func showInstalled(_ tags: [String], for plan: LocalPlan) {
        self.tags = tags
        let missing = plan.missing(from: tags)
        phase = missing.isEmpty ? .ready : .missing(missing)
        onChange()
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
                showInstalled(tags, for: plan)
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
        var digest: String?
        var fraction: Double? {
            guard let total, total > 0, let completed else { return nil }
            return min(1, max(0, Double(completed) / Double(total)))
        }
    }

    /// Ollama reports cumulative bytes for one layer at a time. The projector
    /// can finish before the weights even start. Reserve 100% for verification.
    struct Transfer {
        let model: String
        private var layers: [String: Double] = [:]
        private var bytes: Double = 0

        init(model: String) { self.model = model }

        mutating func record(_ row: Pull) -> Double? {
            guard let preset = LocalPreset(rawValue: model) else { return row.fraction }
            if let id = row.digest, let done = row.completed, let total = row.total {
                let previous = layers[id] ?? 0
                let next = max(previous, Double(min(done, total)))
                layers[id] = next
                bytes += next - previous
            }
            return bytes > 0 ? min(0.99, bytes / (preset.estimatedGB * 1e9)) : nil
        }
    }

    private struct DownloadError: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }

    /// Only this explicit button action can send a pull. Never pull a newly edited model
    /// in response to a previous click. A settings change cancels the entire operation.
    func installOrUse() {
        guard let plan, isAwaitingDownload || phase == .ready else { return }
        let choice = self.choice
        let names: [String]
        switch step {
        case .ready: return
        case let .download(missing): names = missing
        case .use: names = []
        }
        work?.cancel()
        phase = names.first.map { .pulling($0, nil) } ?? .starting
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
                    var transfer = Transfer(model: model)
                    for try await line in bytes.lines {
                        try Task.checkCancellation()
                        let row = try JSONDecoder().decode(Pull.self, from: Data(line.utf8))
                        if let problem = row.error { throw DownloadError(message: String(problem.prefix(200))) }
                        if row.status == "success" { done = true; break }
                        let next = Phase.pulling(model, transfer.record(row))
                        if phase != next { phase = next }
                    }
                    guard done else { throw URLError(.networkConnectionLost) }
                }
                let tags = try await installed()
                try Task.checkCancellation()
                switch plan.step(choosing: choice, installed: tags) {
                case .download: throw URLError(.resourceUnavailable)
                case let .use(message):
                    guard useModel(message) else { throw URLError(.cannotConnectToHost) }
                case .ready: break
                }
                // Only the core's settings echo can mark a replacement as active.
                showInstalled(tags, for: plan)
            } catch {
                if !Task.isCancelled { phase = .failed("Couldn’t set up the model. " + error.localizedDescription) }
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

/// Settings downloads only the models assigned to the three jobs.
struct OllamaDownloadControls: View {
    @ObservedObject var local = LocalModels.shared

    /// Keep downloads under Runs on without adding a second model picker.
    var body: some View {
        switch local.phase {
        // Keep setup controls hidden until a download needs attention.
        case .hidden, .ready, .starting:
            EmptyView()
        // A shared model needs only one download.
        case let .missing(names):
            let models = names.map(ModelOptions.label).joined(separator: ", ")
            Text("\(models) · not installed").font(.system(size: 12)).foregroundStyle(Theme.secondary)
                .fixedSize(horizontal: false, vertical: true)
            PillButton.secondary("Download") {
                // Clear the setup preset so Download uses the saved job choices.
                local.choice = nil
                local.installOrUse()
            }
        // Identify the active tag when several jobs need downloads.
        case let .pulling(name, progress):
            Text("Downloading \(ModelOptions.label(name))…").font(.system(size: 12))
            // Only show a percentage when the server reports progress.
            if let progress { ProgressView(value: progress).progressViewStyle(.linear) }
            // Refresh cancels the pull and reads what is installed again.
            PillButton.secondary("Cancel") { local.refresh() }
        // Show the reason and let the user check again.
        case let .failed(reason):
            Text(reason).font(.system(size: 12)).foregroundStyle(Theme.amberInk)
                .fixedSize(horizontal: false, vertical: true)
            PillButton.secondary("Try again") { local.refresh() }
        }
    }
}

/// First-time setup can assign a suggested model to several jobs at once.
struct LocalModelCard: View {
    @ObservedObject var local = LocalModels.shared
    @Environment(\.snapshot) private var snapshot

    private var current: LocalPreset? {
        switch local.phase {
        case let .missing(names):
            if snapshot, names.count == 1 { return LocalPreset(rawValue: names[0]) }
            return local.preset
        default: return nil
        }
    }

    private func label(_ item: LocalPreset) -> String {
        let size = local.tags.contains(item.rawValue) ? "installed" : item.size
        return "\(item.name) · \(size)"
    }

    @ViewBuilder private func picker(_ current: LocalPreset) -> some View {
        let selected = local.choice ?? current
        let options = current.options(ram: ProcessInfo.processInfo.physicalMemory).map {
            SettingsOption(label: label($0), value: .string($0.rawValue))
        }
        Dropdown(label: label(selected), options: options, selected: .string(selected.rawValue)) { value in
            local.choice = value.stringValue.flatMap(LocalPreset.init(rawValue:))
        }
        .accessibilityLabel("Local model from Ollama")
        .accessibilityValue(label(selected))
        .help("Ollama · \(selected.rawValue)")
        if selected == .compact {
            Text("May miss steps or type the same text repeatedly.")
                .font(.system(size: 12)).foregroundStyle(Theme.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    @ViewBuilder private var action: some View {
        switch local.phase {
        // Installed models need no action in the card.
        case .hidden, .ready: EmptyView()
        case .missing:
            switch local.step {
            case .ready: EmptyView()
            case .use: PillButton.primary("Use model") { local.installOrUse() }
            case .download: PillButton.primary("Download") { local.installOrUse() }
            }
        case .starting: Spinner().frame(width: 14, height: 14)
        case .pulling: PillButton.secondary("Cancel") { local.refresh() }
        case .failed: PillButton.secondary("Try again") { local.refresh() }
        }
    }

    private var detail: String {
        switch local.phase {
        case .hidden: return ""
        case .starting: return "Checking what’s already on this Mac…"
        case .ready: return "Local models installed."
        case let .missing(models):
            return "\(models.joined(separator: " and ")) · \(LocalPlan.size(models)) from Ollama"
        case let .pulling(name, progress):
            return "Downloading \(name)" + (progress.map { " · \(Int($0 * 100))%" } ?? "…")
        case let .failed(reason): return reason
        }
    }

    /// Show the local model status and any setup alternatives.
    var body: some View {
        // Hide the download controls when local models are outside the current plan.
        if local.phase != .hidden {
            ModelDownloadCard(title: "Run AI on this Mac",
                              detail: current == nil ? detail : nil, ready: local.phase == .ready) {
                if let current { picker(current) }
                // Only show a percentage when the server reports progress.
                if case let .pulling(_, progress) = local.phase, let progress {
                    ProgressView(value: progress).progressViewStyle(.linear)
                }
                // Let users finish Setup with a different provider if a download is impractical.
                if local.phase != .ready {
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
    let detail: String?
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
                if let detail {
                    Text(detail).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                extra
            }.frame(maxWidth: .infinity, alignment: .leading)
            action
        }
        .padding(.horizontal, 13).padding(.vertical, 10)
        .background(RoundedRectangle(cornerRadius: 11).fill(Theme.fieldFill))
        .overlay(RoundedRectangle(cornerRadius: 11).strokeBorder(Theme.fieldBorder, lineWidth: 1))
    }
}
