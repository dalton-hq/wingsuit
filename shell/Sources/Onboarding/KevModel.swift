// Kev helps Always listening decide when the user is talking to Wingsuit.
import Foundation
import SwiftUI

/// Track the selected local Kev model and run its installer on request.
final class KevModel: ObservableObject {
    /// Setup, Voice and Models share one download and one status.
    static let shared = KevModel()
    /// The phase tells each card which message and action to show.
    enum Phase: Equatable {
        // Distinguish a stopped server from a missing install so the user can choose Start.
        // Wingsuit starts and stops an installed Kev by itself, which never downloads anything.
        case hidden, checking, missing, stopped, starting, stopping, installing, ready, failed(String)
    }

    /// Only the model can publish a change to the cards.
    @Published private(set) var phase: Phase = .hidden
    /// Let the app block or allow a restart when installation starts or ends.
    var onDownloadChange: () -> Void = {}
    /// Keep restart and download buttons in sync with the running process.
    var busy: Bool { installer != nil }
    /// Keep the installer alive until it reports its exit status.
    private var installer: Process?
    /// A missing model ID means Wingsuit does not manage this server.
    private var model: String?
    /// Always listening is the only mode that asks Kev, so Kev runs only while it is on.
    private(set) var always = false
    /// Cancel outdated checks when the user changes models.
    private var check: Task<Void, Never>?
    /// Tests replace the server check and the installer script.
    private let look: (_ model: String, _ afterInstall: Bool) async -> Phase
    private let script: () -> URL?
    /// Keep requests on this Mac and reject redirects to other addresses.
    private static let session: URLSession = {
        // Avoid saved cookies and cached replies from earlier checks.
        let config = URLSessionConfiguration.ephemeral
        config.connectionProxyDictionary = [:]
        config.urlCache = nil
        return URLSession(configuration: config, delegate: LoopbackOnly(), delegateQueue: nil)
    }()

    /// Use the local server and the script inside the app unless a test says otherwise.
    init(look: @escaping (_ model: String, _ afterInstall: Bool) async -> Phase = KevModel.ask,
         script: @escaping () -> URL? = {
             Bundle.main.url(forResource: "kev", withExtension: "sh", subdirectory: "models")
         }) {
        self.look = look
        self.script = script
    }

    /// Find a supported Kev model in the saved settings, including in cloud mode.
    static func selected(_ settings: [String: JSONValue]) -> String? {
        // Give the Always listening choice priority over the picker.
        for role in ["quick", "picker"] {
            // Leave custom servers and unknown model names under the user's control.
            guard settings["models.\(role)_endpoint"]?.stringValue == "http://127.0.0.1:8080/v1/systemone",
                  // Match the model ID for the same role as the server address.
                  let name = settings["models.\(role)_model"]?.stringValue,
                  ["jaredpalmer/kev-0.8b", "jaredpalmer/kev-4b"].contains(name) else { continue }
            return name
        }
        return nil
    }

    /// Check that the server response lists the exact model the user selected.
    static func serving(_ model: String, data: Data) -> Bool {
        // Decode only the part of the server reply needed for readiness.
        struct Inventory: Decodable {
            // Each entry pairs the public name with the optional model ID in run.
            struct Item: Decodable { let name: String; let run: String? }
            // A server can list several models under different names.
            let models: [Item]
        }
        // An unreadable response cannot confirm that Kev is ready.
        let inventory = try? JSONDecoder().decode(Inventory.self, from: data)
        // The kev-latest name alone does not tell us which size is running.
        return inventory?.models.contains { $0.name == "kev-latest" && $0.run == model } == true
    }

    /// Follow model and listening changes reported by the core.
    func configure(_ settings: [String: JSONValue]) {
        // Resolve both roles before deciding whether the card needs a fresh check.
        let next = Self.selected(settings)
        let nowAlways = settings["general.listen_mode"]?.stringValue == "always"
        // Unrelated settings changes should not interrupt a check.
        guard next != model || nowAlways != always else { return }
        // Another server took over: the Kev we ran has nothing left to do.
        let dropped = next == nil && phase == .ready
        model = next
        always = nowAlways
        if dropped { run(.stopping) } else { refresh(settle: true) }
    }

    /// Check the local server and report startup failures after an install.
    /// With `settle`, start or stop Kev to match the listening mode.
    func refresh(afterInstall: Bool = false, settle: Bool = false) {
        // A check during installation could show a second Download button.
        guard !busy else { return }
        check?.cancel()
        // Hide the card when neither role uses a managed Kev model.
        guard let model else { phase = .hidden; return }
        phase = .checking
        // Publish the result on the main thread used by the cards.
        check = Task { @MainActor in
            let found = await look(model, afterInstall)
            // An older request must never overwrite a later result.
            guard !Task.isCancelled else { return }
            phase = found
            guard settle else { return }
            // Read the mode now: it may have changed during the check.
            if always, found == .stopped { run(.starting) }
            if !always, found == .ready { run(.stopping) }
        }
    }

    /// Ask the local server which model it runs, then check the disk if nothing answers.
    private static func ask(_ model: String, afterInstall: Bool) async -> Phase {
        // Ask the local server for its model list without sending a voice command.
        let url = URL(string: "http://127.0.0.1:8080/v1/models")!
        // Limit the wait when another process holds the port.
        var request = URLRequest(url: url, timeoutInterval: 3)
        // Some local servers require the API key supplied at launch.
        if let key = ProcessInfo.processInfo.environment["KEV_API_KEY"], !key.isEmpty {
            request.setValue("Bearer " + key, forHTTPHeaderField: "Authorization")
        }
        do {
            // The response gives the HTTP status and the data identifies the running model.
            let (data, response) = try await session.data(for: request)
            // Another service or a different Kev model may be listening on this port.
            guard (response as? HTTPURLResponse)?.statusCode == 200, serving(model, data: data) else {
                return .failed("Couldn’t confirm Kev on port 8080. Check the server in Advanced.")
            }
            return .ready
        // Separate a stopped server from a request that failed for another reason.
        } catch {
            // Check local files only when a regular check cannot connect to the server.
            guard !afterInstall, (error as? URLError)?.code == .cannotConnectToHost else {
                return .failed("Kev didn’t respond. Check the server and try again.")
            }
            // Follow the installer’s KEV_HOME override or use its default folder.
            let home = ProcessInfo.processInfo.environment["KEV_HOME"] ?? Paths.home() + "/kev"
            // The local Python executable lets us offer Start when setup already ran.
            return FileManager.default.isExecutableFile(atPath: home + "/.venv/bin/python") ? .stopped : .missing
        }
    }

    /// Estimate the download before the user commits to it.
    var size: String { model == "jaredpalmer/kev-4b" ? "11 GB" : "3 GB" }

    /// Use the bundled script for both Download and Start.
    func install() { run(.installing) }

    /// Stop Kev before the app is gone: nothing asks it then. Wait briefly, so a relaunch
    /// does not find the old server on its way out.
    func quit() {
        guard always, model != nil, phase == .ready || phase == .starting, let script = script() else { return }
        let child = command(script, .stopping)
        guard (try? child.run()) != nil else { return }
        let end = Date().addingTimeInterval(2)
        while child.isRunning, Date() < end { usleep(10_000) }
    }

    /// The script as a child process: a server on the port the status check uses, or its end.
    private func command(_ script: URL, _ step: Phase) -> Process {
        // Run setup outside the UI so the settings window stays responsive.
        let child = Process()
        child.executableURL = URL(fileURLWithPath: "/bin/bash")
        child.arguments = [script.path] + (step == .stopping ? ["stop"] : []) + ["8080"]
        // Limit setup options to the child process.
        var env = ProcessInfo.processInfo.environment
        // Apps opened from Finder may lack the Homebrew paths for Intel and Apple silicon.
        env["PATH"] = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:" + (env["PATH"] ?? "")
        // Install the model selected for the active role.
        env["KEV_MODEL"] = model
        if step != .installing {
            // Nobody asked for a download, and local-only mode allows no requests off this Mac.
            env["HF_HUB_OFFLINE"] = "1"
            env["UV_OFFLINE"] = "1"
        } else {
            // Allow the script to install the Python tool uv if it is missing.
            env["WINGSUIT_INSTALL_UV"] = "1"
        }
        // Reuse the local checkout when starting an existing installation.
        env["KEV_UPDATE"] = "0"
        child.environment = env
        // The installer runs without a terminal or an interactive prompt.
        child.standardInput = FileHandle.nullDevice
        child.standardOutput = FileHandle.nullDevice
        child.standardError = FileHandle.nullDevice
        return child
    }

    /// Run the script. `.starting` works offline and only brings back what is already on disk.
    private func run(_ step: Phase) {
        // Ignore repeated clicks. Stopping needs no model: another server may have replaced it.
        guard !busy, model != nil || step == .stopping else { return }
        // A missing script means this app cannot perform setup.
        guard let script = script() else {
            phase = .failed("This copy of Wingsuit is missing the Kev installer.")
            return
        }
        let (child, model) = (command(script, step), model)
        // Return to the UI thread before changing restart controls or card status.
        child.terminationHandler = { child in
            Task { @MainActor in
                // Ignore an exit from a process the card no longer tracks.
                guard self.installer === child else { return }
                self.installer = nil
                self.onDownloadChange()
                // Still answering after a stop: that server is not ours, so do not ask twice.
                if step == .stopping {
                    self.refresh(settle: self.always)
                // Verify successful starts and check the current choice if the user switched models.
                // The mode may have changed too, and a download outside Always ends on disk.
                } else if child.terminationStatus == 0 || self.model != model {
                    self.refresh(afterInstall: true, settle: true)
                // Leave Start on the card: a click may download what was missing.
                } else if step == .starting {
                    self.phase = .stopped
                // Show the failure only if it still applies to the selected model.
                } else {
                    self.phase = .failed("Kev setup failed. Check your connection, free space and Homebrew, then try again.")
                }
            }
        }
        do {
            try child.run()
            installer = child
            phase = step
            onDownloadChange()
        // Report a launch failure separately from an error inside the script.
        } catch {
            phase = .failed("Couldn’t open the Kev installer.")
        }
    }
}

/// Show the same Kev status and actions in Setup, Voice and Models.
struct KevCard: View {
    /// Follow progress even if another window started the download.
    @ObservedObject var kev = KevModel.shared

    /// Tell the user what they can do at each stage of setup.
    private var detail: String {
        // Match the explanation to the action available on the card.
        switch kev.phase {
        // Custom servers have no Wingsuit setup instructions.
        case .hidden: return ""
        // Wait for the server before suggesting a download.
        case .checking: return "Checking Kev…"
        // Disclose the download size and optional tool before installation.
        case .missing: return "Kev is missing. Always listening needs it to tell when you’re talking to Wingsuit. Download about \(kev.size), plus the setup tool uv if needed."
        // Always needs it, so offer Start. The other modes have nothing to fix.
        case .stopped: return kev.always ? "Kev is installed but stopped. Start it to use Always listening."
            : "Kev is installed. It runs only while Always listening is on."
        // Loading the model takes a few seconds and downloads nothing.
        case .starting: return "Starting Kev…"
        case .stopping: return "Stopping Kev…"
        // Set expectations while the script works without a progress estimate.
        case .installing: return "Setting up Kev… The first download can take several minutes."
        // Confirm the model is available locally.
        case .ready: return "Kev is running on this Mac."
        // Keep the specific recovery advice from the failed step.
        case let .failed(message): return message
        }
    }

    /// Use the shared model card so every page offers the same controls.
    var body: some View {
        Group {
            // Only show setup for a local Kev model Wingsuit can manage.
            if kev.phase != .hidden {
                ModelDownloadCard(title: "Always listening · Kev", detail: detail, ready: kev.phase == .ready) {
                    // The script reports no byte count, so show activity without a percentage.
                    if kev.busy { ProgressView().progressViewStyle(.linear) }
                } action: {
                    // Offer at most one action for the current state.
                    switch kev.phase {
                    // Start the download only after a click.
                    case .missing: PillButton.primary("Download") { kev.install() }
                    // Reuse the installed files to bring the server back up.
                    case .stopped where kev.always: PillButton.primary("Start") { kev.install() }
                    // Retry the check without running the installer again.
                    case .failed: PillButton.secondary("Check again") { kev.refresh() }
                    // Block repeated actions while work is in progress.
                    case .checking, .starting, .stopping, .installing: Spinner().frame(width: 14, height: 14)
                    // No user action is needed in these states.
                    case .ready, .stopped, .hidden: EmptyView()
                    }
                }
            }
        }
        // Pick up changes made outside Wingsuit while this page was closed.
        .onAppear { kev.refresh() }
    }
}
