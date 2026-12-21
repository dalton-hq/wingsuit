import Foundation
import SwiftUI

final class KevModel: ObservableObject {
    static let shared = KevModel()
    enum Phase: Equatable {
        case hidden, checking, missing, stopped, installing, ready, failed(String)
    }

    @Published private(set) var phase: Phase = .hidden
    var onDownloadChange: () -> Void = {}
    var busy: Bool { installer != nil }
    private var installer: Process?
    private var model: String?
    private var check: Task<Void, Never>?
    private let session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.connectionProxyDictionary = [:]
        config.urlCache = nil
        return URLSession(configuration: config, delegate: LoopbackOnly(), delegateQueue: nil)
    }()

    static func selected(_ settings: [String: JSONValue]) -> String? {
        for role in ["quick", "picker"] {
            guard settings["models.\(role)_endpoint"]?.stringValue == "http://127.0.0.1:8080/v1/systemone",
                  let name = settings["models.\(role)_model"]?.stringValue,
                  ["jaredpalmer/kev-0.8b", "jaredpalmer/kev-4b"].contains(name) else { continue }
            return name
        }
        return nil
    }

    static func serving(_ model: String, data: Data) -> Bool {
        struct Inventory: Decodable {
            struct Item: Decodable { let name: String; let run: String? }
            let models: [Item]
        }
        let inventory = try? JSONDecoder().decode(Inventory.self, from: data)
        return inventory?.models.contains { $0.name == "kev-latest" && $0.run == model } == true
    }

    func configure(_ settings: [String: JSONValue]) {
        let next = Self.selected(settings)
        guard next != model else { return }
        model = next
        refresh()
    }

    func refresh(afterInstall: Bool = false) {
        guard !busy else { return }
        check?.cancel()
        guard let model else { phase = .hidden; return }
        phase = .checking
        check = Task { @MainActor in
            let url = URL(string: "http://127.0.0.1:8080/v1/models")!
            var request = URLRequest(url: url, timeoutInterval: 3)
            if let key = ProcessInfo.processInfo.environment["KEV_API_KEY"], !key.isEmpty {
                request.setValue("Bearer " + key, forHTTPHeaderField: "Authorization")
            }
            do {
                let (data, response) = try await session.data(for: request)
                try Task.checkCancellation()
                guard (response as? HTTPURLResponse)?.statusCode == 200,
                      Self.serving(model, data: data) else {
                    phase = .failed("Couldn’t confirm Kev on port 8080. Check the server in Advanced.")
                    return
                }
                phase = .ready
            } catch {
                guard !Task.isCancelled else { return }
                guard !afterInstall, (error as? URLError)?.code == .cannotConnectToHost else {
                    phase = .failed("Kev didn’t respond. Check the server and try again.")
                    return
                }
                let home = ProcessInfo.processInfo.environment["KEV_HOME"] ?? Paths.home() + "/kev"
                phase = FileManager.default.isExecutableFile(atPath: home + "/.venv/bin/python") ? .stopped : .missing
            }
        }
    }

    var size: String { model == "jaredpalmer/kev-4b" ? "11 GB" : "3 GB" }

    func install() {
        guard !busy, let model else { return }
        guard let script = Bundle.main.url(forResource: "kev", withExtension: "sh", subdirectory: "models") else {
            phase = .failed("This copy of Wingsuit is missing the Kev installer.")
            return
        }
        let child = Process()
        child.executableURL = URL(fileURLWithPath: "/bin/bash")
        child.arguments = [script.path, "8080"]
        var env = ProcessInfo.processInfo.environment
        env["PATH"] = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:" + (env["PATH"] ?? "")
        env["KEV_MODEL"] = model
        env["WINGSUIT_INSTALL_UV"] = "1"
        env["KEV_UPDATE"] = "0"
        child.environment = env
        child.standardInput = FileHandle.nullDevice
        child.standardOutput = FileHandle.nullDevice
        child.standardError = FileHandle.nullDevice
        child.terminationHandler = { child in
            Task { @MainActor in
                guard self.installer === child else { return }
                self.installer = nil
                self.onDownloadChange()
                if child.terminationStatus == 0 || self.model != model {
                    self.refresh(afterInstall: true)
                } else {
                    self.phase = .failed("Kev setup failed. Check your connection, free space and Homebrew, then try again.")
                }
            }
        }
        do {
            try child.run()
            installer = child
            phase = .installing
            onDownloadChange()
        } catch {
            phase = .failed("Couldn’t open the Kev installer.")
        }
    }
}

struct KevCard: View {
    @ObservedObject var kev = KevModel.shared

    private var detail: String {
        switch kev.phase {
        case .hidden: return ""
        case .checking: return "Checking Kev…"
        case .missing: return "Kev is missing. Always listening needs it to tell when you’re talking to Wingsuit. Download about \(kev.size), plus the setup tool uv if needed."
        case .stopped: return "Kev is installed but stopped. Start it to use Always listening."
        case .installing: return "Setting up Kev… The first download can take several minutes."
        case .ready: return "Kev is running on this Mac."
        case let .failed(message): return message
        }
    }

    var body: some View {
        Group {
            if kev.phase != .hidden {
                ModelDownloadCard(title: "Always listening · Kev", detail: detail, ready: kev.phase == .ready) {
                    if kev.busy { ProgressView().progressViewStyle(.linear) }
                } action: {
                    switch kev.phase {
                    case .missing: PillButton.primary("Download") { kev.install() }
                    case .stopped: PillButton.primary("Start") { kev.install() }
                    case .failed: PillButton.secondary("Check again") { kev.refresh() }
                    case .checking, .installing: Spinner().frame(width: 14, height: 14)
                    case .ready, .hidden: EmptyView()
                    }
                }
            }
        }
        .onAppear { kev.refresh() }
    }
}
