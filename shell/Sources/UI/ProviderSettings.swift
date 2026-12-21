import Foundation

// Settings › Models: one switch picks where the LLM jobs run (the cloud, or Ollama on this Mac), a
// status line says whether that works, and an inline prompt asks for cloud consent first. These are
// the pure helpers; the cloud's model list is in ModelChoice.swift and the views in SettingsView.swift.
// Specs: docs/superpowers/specs/2026-12-17-provider-switch-design.md, 2026-12-17-cloud-providers-design.md.

/// Where the LLM jobs run. It is `privacy.local_only`: on is this Mac, off is the cloud (`claude`:
/// Claude, and any other provider a job's model names, `openrouter:…`).
enum Provider: Equatable {
    case local, claude

    /// What the core saved: `local` unless `privacy.local_only` is false. The switch never shows a
    /// choice the core hasn't taken.
    static func current(_ values: [String: JSONValue]) -> Provider {
        values[settingsKey(for: .localOnly)]?.boolValue == false ? .claude : .local
    }
}

enum ModelOptions {
    /// The menu's last item: it swaps the menu for a text field.
    static let other = "Other…"
    /// Think's first item on this Mac: an empty model follows Fast's.
    static let sameAsFast = SettingsOption(label: "Same as Fast", value: .string(""))
    /// Only show installed models and the saved choice when it is missing.
    static func ollama(_ slot: ModelSlot, current: String, report: ModelsReport?) -> [SettingsOption] {
        var out = slot == .think ? [sameAsFast] : []
        // Keep the saved choice visible while Ollama is offline.
        guard let report, report.ollamaRunning else {
            if !current.isEmpty { out.append(SettingsOption(label: label(current), value: .string(current))) }
            return out
        }
        // A removed tag stays selected until the user picks a replacement.
        if !current.isEmpty, !installed(current, in: report) {
            out.append(SettingsOption(label: "\(label(current)) · not installed", value: .string(current)))
        }
        // Keep Ollama’s order across all three menus.
        for model in report.ollamaModels {
            var text = label(model.name)
            // Text-only models stay visible so every menu matches the installed list.
            if slot == .see { text += model.vision ? " · sees the screen" : " · text only" }
            // Warn only when the core has enough information to reject a model.
            if model.memory?.fits == false { text += " · too large" }
            out.append(SettingsOption(label: text, value: .string(model.name)))
        }
        return out
    }

    /// Whether Ollama has `tag`. A bare name means its `:latest` tag, as `ollama pull` and the
    /// doctor's `ollama_has` read it.
    static func installed(_ tag: String, in report: ModelsReport?) -> Bool {
        model(tag, in: report) != nil
    }

    /// The installed entry for `tag`, with the same `:latest` rule as `installed`.
    static func model(_ tag: String, in report: ModelsReport?) -> OllamaModel? {
        report?.ollamaModels.first { $0.name == tag || (!tag.contains(":") && $0.name == tag + ":latest") }
    }

    /// Show the memory estimate only for a confirmed installation.
    static func memoryLine(_ tag: String, report: ModelsReport?) -> StatusLine? {
        guard let report, report.ollamaRunning, let entry = model(tag, in: report) else { return nil }
        // Unknown model sizes need a neutral status.
        guard let memory = entry.memory else {
            return StatusLine(tone: .plain, text: "Memory estimate unavailable", checkAgain: false)
        }
        let status = memory.fits ? "Fits" : "Over limit"
        let text = "\(status) · Est. \(gib(memory.estimateMib)) · Limit \(gib(memory.limitMib))"
        return StatusLine(tone: memory.fits ? .ok : .warn, text: text, checkAgain: false)
    }

    /// Convert the core’s MiB values to GiB for display.
    private static func gib(_ mib: UInt64) -> String { String(format: "%.1f GiB", Double(mib) / 1024) }

    /// The row's subtitle when Ollama answers without the saved model. Nil while nothing is known:
    /// the status line speaks for a missing Ollama, not every row.
    static func pullHint(_ current: String, report: ModelsReport?) -> String? {
        guard let report, report.ollamaRunning, !current.isEmpty, !installed(current, in: report) else { return nil }
        if LocalModels.shared.isBundled { return "\(current) isn’t installed on the selected server." }
        return "Run ollama pull \(current)"
    }

    /// "Google: Gemini 3.5 Flash" → "Gemini 3.5 Flash": OpenRouter's names lead with the vendor,
    /// which the provider line already says.
    static func modelName(_ m: CloudModel) -> String {
        guard let r = m.name.range(of: ": ") else { return m.name }
        let rest = m.name[r.upperBound...]
        return rest.isEmpty ? m.name : String(rest)
    }

    /// The provider a cloud model id names (`openrouter` in `openrouter:google/…`), when the core
    /// listed it. Claude ids, whose suffixes also use ":", name none.
    static func cloudProvider(_ id: String, report: ModelsReport?) -> (CloudProvider, String)? {
        guard !id.hasPrefix("claude-"), let colon = id.firstIndex(of: ":") else { return nil }
        let name = String(id[..<colon])
        guard let p = report?.provider(name) else { return nil }
        return (p, String(id[id.index(after: colon)...]))
    }

    /// Keep the quantization visible to distinguish variants of the same model.
    static let names = [
        "qwen3.5:2b-q4_K_M": "Qwen 3.5 2B · Q4_K_M",
        "qwen3.5:4b": "Qwen 3.5 4B",
        "qwen3.5:4b-q4_K_M": "Qwen 3.5 4B · Q4_K_M",
        "qwen3.5:9b": "Qwen 3.5 9B",
        "lfm3:1.7b-q4_K_M": "LFM3 1.7B · Q4_K_M",
        "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M": "Holo 3.1 9B · Q4_K_M",
    ]

    /// A tag's menu label: its readable name, or the full tag as `ollama list` prints it.
    static func label(_ tag: String) -> String { names[tag] ?? tag }
}

/// The line under the switch: a dot, then text.
struct StatusLine: Equatable {
    enum Tone: Equatable {
        /// Green: the provider works.
        case ok
        /// Amber: it doesn't.
        case warn
        /// Unknown yet.
        case plain
    }

    var tone: Tone
    var text: String
    /// "Check again" follows the text.
    var checkAgain: Bool
}

/// The model each slot uses for the selected provider.
enum ModelJobs {
    /// Return only jobs that need an independent provider check.
    static func models(_ values: [String: JSONValue], provider: Provider) -> [(ModelSlot, String)] {
        ModelSlot.allCases.compactMap { slot in
            // Skip slots without a control for this provider, such as local Backup.
            guard let control = slot.control(provider), let name = values[settingsKey(for: control)]?.stringValue else { return nil }
            // A local Think that follows Fast is checked as Fast.
            if provider == .local, slot == .think, name.isEmpty { return nil }
            return (slot, name)
        }
    }
}

enum ProviderStatus {
    /// "Fast", "Fast and Think", "Fast, Think and Sees the screen".
    private static func list(_ jobs: [ModelSlot]) -> String {
        let names = jobs.map(\.title)
        guard names.count > 1 else { return names.first ?? "" }
        return names.dropLast().joined(separator: ", ") + " and " + names.last!
    }

    private static func run(_ jobs: [ModelSlot]) -> String {
        "\(list(jobs)) \(jobs.count == 1 ? "runs" : "run") on this Mac"
    }

    /// The cloud line when a job uses a provider besides Claude: the first provider that can't
    /// take its jobs, and which ones stay on this Mac; else every provider in use. Nil when every
    /// job is on Claude (Claude's own words say it).
    private static func cloudLine(_ report: ModelsReport, models: [(ModelSlot, String)]) -> StatusLine? {
        var order: [String] = []
        var jobs: [String: [ModelSlot]] = [:]
        var named: [String: CloudProvider] = [:]
        for (job, id) in models {
            // Empty or missing accounts run locally, without a Claude prompt.
            if !id.hasPrefix("claude-"), ModelOptions.cloudProvider(id, report: report) == nil {
                return StatusLine(tone: .plain, text: "\(job.title) runs on this Mac. Pick a cloud model below.", checkAgain: false)
            }
            var key = "claude"
            if let (p, _) = ModelOptions.cloudProvider(id, report: report) {
                key = p.name
                named[key] = p
            }
            if jobs[key] == nil { order.append(key) }
            jobs[key, default: []].append(job)
        }
        guard !named.isEmpty else { return nil }
        for key in order {
            let these = jobs[key] ?? []
            guard let p = named[key] else {
                switch report.claude {
                case .ready: continue
                case .found:
                    return StatusLine(tone: .warn, text: "Your Claude sign-in didn't work, so \(run(these)). Run ant auth login in Terminal, then Check again.",
                                      checkAgain: true)
                case .signedOut:
                    return StatusLine(tone: .warn, text: "Not signed in to Claude, so \(run(these)). Run ant auth login in Terminal, then Check again.",
                                      checkAgain: true)
                }
            }
            switch p.state {
            case .ready: continue
            case .noKey:
                return StatusLine(tone: .warn, text: "\(p.title) has no key, so \(run(these)). Add one under Providers.",
                                  checkAgain: false)
            case .failed:
                return StatusLine(tone: .warn,
                                  text: "\(p.title) didn't take its key, so \(run(these)). Check the key under Providers, then Check again.",
                                  checkAgain: true)
            case .unchecked:
                return StatusLine(tone: .plain, text: "Checking \(p.title)…", checkAgain: false)
            }
        }
        let labels = order.map { named[$0]?.title ?? "Claude" }
        return StatusLine(tone: .ok, text: "Using " + labels.joined(separator: " · "), checkAgain: false)
    }

    static func line(_ p: Provider, report: ModelsReport?, ollamaURL: String,
                     models: [(ModelSlot, String)] = []) -> StatusLine {
        switch p {
        case .local:
            guard let report else { return StatusLine(tone: .plain, text: "Checking Ollama…", checkAgain: false) }
            // Wingsuit can start its bundled server without help from the user.
            if LocalModels.shared.isBundled, ollamaURL == LocalPlan.endpoint,
               !report.ollamaRunning || report.ollamaModels.isEmpty {
                let text = report.ollamaRunning ? "No models installed in Ollama." : "Waiting for Ollama."
                return StatusLine(tone: .plain, text: text, checkAgain: true)
            }
            guard report.ollamaRunning else {
                return StatusLine(
                    tone: .warn,
                    text: "Ollama isn't answering at \(host(ollamaURL)). Start it with ollama serve, or get it at ollama.com.",
                    checkAgain: true)
            }
            let n = report.ollamaModels.count
            guard n > 0 else {
                return StatusLine(tone: .warn,
                                  text: "Ollama has no models yet. Run ollama pull qwen3.5:4b in Terminal, then Check again.",
                                  checkAgain: true)
            }
            let overLimit = models.filter { ModelOptions.model($0.1, in: report)?.memory?.fits == false }.map(\.0)
            // Show the memory warning first because another download cannot fix it.
            if !overLimit.isEmpty {
                let text = "Choose a smaller model for \(list(overLimit)) to stay within Wingsuit’s memory limit."
                return StatusLine(tone: .warn, text: text, checkAgain: true)
            }
            let missing = models.filter { !ModelOptions.installed($0.1, in: report) }.map(\.0)
            // A job without an installed model cannot run, so the line stays a warning.
            if !missing.isEmpty {
                let text = "Install or select a local model for \(list(missing))."
                return StatusLine(tone: .warn, text: text, checkAgain: true)
            }
            return StatusLine(tone: .ok, text: "\(n) \(n == 1 ? "model" : "models") installed in Ollama.",
                              checkAgain: true)
        case .claude:
            guard let report else {
                return StatusLine(tone: .plain, text: "Checking cloud accounts…", checkAgain: false)
            }
            if let line = cloudLine(report, models: models) { return line }
            switch report.claude {
            case .ready:
                return StatusLine(tone: .ok, text: "Using Claude", checkAgain: false)
            case .found:
                return StatusLine(
                    tone: .warn,
                    text: "Your Claude sign-in didn't work, so everything runs on this Mac. Run ant auth login in Terminal, then Check again.",
                    checkAgain: true)
            case .signedOut:
                return StatusLine(
                    tone: .warn,
                    text: "Not signed in, so everything runs on this Mac. Run ant auth login in Terminal, then Check again.",
                    checkAgain: true)
            }
        }
    }

    /// "127.0.0.1:11434": the address's host and port, or the setting as typed when it isn't a URL.
    private static func host(_ raw: String) -> String {
        guard let url = URL(string: raw), let host = url.host, !host.isEmpty else { return raw }
        return url.port.map { "\(host):\($0)" } ?? host
    }
}

/// Models and Privacy share this prompt, but only Models lists the accounts.
enum ConsentPrompt: Equatable {
    /// The consent question: a sign-in is in sight.
    case ask
    /// No sign-in in sight.
    case signIn
    /// "Use cloud" was pressed; waiting for the core's answer.
    case checking
    /// The core answered and cloud access is still off.
    case failed
    /// The core went away before it answered (or was away when the button was pressed).
    case away

    var text: String {
        switch self {
        case .ask: return ConsentCopy.text
        case .signIn: return "Connect a provider in Settings → Models to use cloud models."
        case .checking: return "Checking…"
        // The core turns the cloud on with a Claude sign-in or any provider key.
        case .failed:
            return "Connect a provider in Settings → Models, then try again."
        case .away: return "\(ConnectionNotice.notConnected). Try again once it's back."
        }
    }

    var buttons: [PromptButton] {
        switch self {
        case .ask: return [.stayLocal, .useClaude]
        case .signIn: return [.stayLocal, .checkAgain]
        case .checking: return []
        case .failed, .away: return [.stayLocal, .tryAgain]
        }
    }
}

enum PromptButton: Equatable {
    case stayLocal, useClaude, checkAgain, tryAgain

    var title: String {
        switch self {
        case .stayLocal: return ConsentCopy.stayLocal
        case .useClaude: return ConsentCopy.useClaude
        case .checkAgain: return "Check again"
        case .tryAgain: return "Try again"
        }
    }
}

/// A provider's row under Providers.
enum ProviderKeys {
    /// Whether the core holds a key for `p`.
    static func hasKey(_ p: CloudProvider) -> Bool { p.state != .noKey }

    static func status(_ p: CloudProvider) -> StatusLine {
        switch p.state {
        case .noKey: return StatusLine(tone: .plain, text: "Not connected", checkAgain: false)
        case .unchecked: return StatusLine(tone: .plain, text: "Key saved · used once Cloud is on", checkAgain: false)
        case .ready:
            let n = p.models.count
            return StatusLine(tone: .ok, text: "Connected · \(n) \(n == 1 ? "model" : "models")", checkAgain: false)
        case .failed: return StatusLine(tone: .warn, text: "That key didn't work", checkAgain: true)
        }
    }

    /// Claude uses the external sign-in instead of a saved key.
    static func claude(_ state: ClaudeState?, cloudOn: Bool) -> StatusLine {
        switch state {
        case nil: return StatusLine(tone: .plain, text: "Checking…", checkAgain: false)
        case .ready: return StatusLine(tone: .ok, text: "Signed in", checkAgain: false)
        case .found where !cloudOn:
            return StatusLine(tone: .plain, text: "Signed in · checked once Cloud is on", checkAgain: false)
        case .found:
            return StatusLine(tone: .warn, text: "The sign-in didn't work. Run ant auth login in Terminal", checkAgain: true)
        case .signedOut:
            return StatusLine(tone: .plain, text: "Not signed in. Run ant auth login in Terminal to use it", checkAgain: true)
        }
    }
}

/// A menu whose grouped options become submenus: one node per first group, in the order they
/// first appear, holding the rest.
struct MenuTree: Equatable {
    var title: String
    var value: JSONValue?
    var enabled = true
    var children: [MenuTree] = []

    static func build(_ options: [SettingsOption]) -> [MenuTree] {
        var out: [MenuTree] = []
        for o in options {
            insert(o, path: o.group[...], into: &out)
        }
        return out
    }

    private static func insert(_ o: SettingsOption, path: ArraySlice<String>, into nodes: inout [MenuTree]) {
        guard let head = path.first else {
            nodes.append(MenuTree(title: o.label, value: o.value, enabled: o.enabled))
            return
        }
        if let i = nodes.firstIndex(where: { $0.value == nil && $0.title == head }) {
            insert(o, path: path.dropFirst(), into: &nodes[i].children)
        } else {
            var node = MenuTree(title: head, value: nil)
            insert(o, path: path.dropFirst(), into: &node.children)
            nodes.append(node)
        }
    }
}
