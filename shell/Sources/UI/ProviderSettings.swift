import Foundation

// Settings › Models and safety: one switch picks where the LLM jobs run (Claude, or Ollama on this
// Mac), each job row offers the chosen provider's models, a status line says whether that provider
// works, and an inline prompt asks for cloud consent before Claude. These are the pure helpers; the
// views live in SettingsView.swift. Spec: docs/superpowers/specs/2026-12-17-provider-switch-design.md.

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

/// An LLM job: a Claude slot, and an Ollama slot for this Mac.
enum ModelJob: CaseIterable {
    case writing, plans, deepThink, hardSteps

    var title: String {
        switch self {
        case .writing: return "Writing"
        case .plans: return "Plans"
        case .deepThink: return "Deep think"
        case .hardSteps: return "Hard steps"
        }
    }

    var subtitle: String {
        switch self {
        case .writing: return "Short text typed into fields"
        case .plans: return "Splits requests, helps when unsure"
        case .deepThink: return "Reads the screen when stuck"
        case .hardSteps: return "Thinks harder after a failure or before asking you"
        }
    }

    var cloud: SettingsControl {
        switch self {
        case .writing: return .llmCompose
        case .plans: return .llmPlan
        case .deepThink: return .llmDeep
        case .hardSteps: return .llmReason
        }
    }

    /// Nil for hard steps: on this Mac they run on the Plans model (wingsuit-core `convert.rs`).
    var local: SettingsControl? {
        switch self {
        case .writing: return .localCompose
        case .plans: return .localPlan
        case .deepThink: return .localDeep
        case .hardSteps: return nil
        }
    }

    /// What the row says on this Mac in place of a model of its own.
    var localNote: String? { self == .hardSteps ? "Uses the Plans model" : nil }

    /// The control the row shows for `p`, if it has one.
    func control(_ p: Provider) -> SettingsControl? { p == .claude ? cloud : local }
}

enum ModelOptions {
    /// The menu's last item: it swaps the menu for a text field.
    static let other = "Other…"
    /// The core's Ollama defaults (`config.rs`): the writing and plans model, then deep think's.
    static let localDefaults = ["qwen3.5:9b", "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M"]

    /// The Claude models for a job, every value a `claude-…` id. Every label names the effort the job
    /// runs that model at: writing and plans at low for every model (wingsuit-pilot `compose.rs`,
    /// `plan.rs`), deep think Haiku at low and the rest at high (wingsuit-llm `deep_effort`), hard
    /// steps at medium (the task loop).
    static func claude(_ job: ModelJob) -> [SettingsOption] {
        func effort(_ model: String) -> String {
            switch job {
            case .writing, .plans: return " · Low effort"
            case .deepThink: return model == "haiku" ? " · Low effort" : " · High effort"
            case .hardSteps: return " · Medium effort"
            }
        }
        return [
            SettingsOption(label: "Claude Haiku 5.5" + effort("haiku"), value: .string("claude-haiku-5-5")),
            SettingsOption(label: "Claude Sonnet 5.5" + effort("sonnet"), value: .string("claude-sonnet-5-5")),
            SettingsOption(label: "Claude Opus 5.5" + effort("opus"), value: .string("claude-opus-5-5")),
            SettingsOption(label: "Claude Opus 5.5 Fast" + effort("opus") + " · Premium API pricing",
                           value: .string("claude-opus-5-5:fast")),
            SettingsOption(label: "Claude Fable 5.2" + effort("fable"), value: .string("claude-fable-5-2")),
        ]
    }

    /// The Ollama models for a job: what Ollama has, in its order, with deep think's vision models
    /// marked. A saved model it doesn't have stays first, marked. With nothing known (no report yet,
    /// or Ollama down), the saved model and the defaults. Labels are short names; values are full tags.
    static func ollama(_ job: ModelJob, current: String, report: ModelsReport?) -> [SettingsOption] {
        guard let report, report.ollamaRunning else {
            var names = current.isEmpty ? [] : [current]
            for name in localDefaults where !names.contains(name) { names.append(name) }
            return names.map { SettingsOption(label: label($0), value: .string($0)) }
        }
        var out: [SettingsOption] = []
        if !current.isEmpty, !installed(current, in: report) {
            out.append(SettingsOption(label: "\(label(current)) · not installed", value: .string(current)))
        }
        for model in report.ollamaModels {
            let vision = job == .deepThink && model.vision ? " · vision" : ""
            out.append(SettingsOption(label: label(model.name) + vision, value: .string(model.name)))
        }
        return out
    }

    /// Whether Ollama has `tag`. A bare name means its `:latest` tag, as `ollama pull` and the
    /// doctor's `ollama_has` read it.
    static func installed(_ tag: String, in report: ModelsReport?) -> Bool {
        guard let report else { return false }
        return report.ollamaModels.contains { $0.name == tag || (!tag.contains(":") && $0.name == tag + ":latest") }
    }

    /// The row's subtitle when Ollama answers without the saved model. Nil while nothing is known:
    /// the status line speaks for a missing Ollama, not every row.
    static func pullHint(_ current: String, report: ModelsReport?) -> String? {
        guard let report, report.ollamaRunning, !current.isEmpty, !installed(current, in: report) else { return nil }
        return "Run ollama pull \(current)"
    }

    /// The cloud models for a job: Claude's, then each provider the core listed, under its name.
    /// A ready provider offers what it lists for its key, by vendor when its ids have one
    /// ("google/…"); any other says what it needs, and can't be picked. Values carry the provider's
    /// prefix (`openrouter:google/gemini-3.5-flash`).
    static func cloud(_ job: ModelJob, report: ModelsReport?) -> [SettingsOption] {
        var out = claude(job)
        for p in report?.providers ?? [] {
            switch p.state {
            case .ready:
                for m in p.models {
                    let vendor = m.id.split(separator: "/", maxSplits: 1).count == 2
                        ? [String(m.id.split(separator: "/")[0])] : []
                    let vision = job == .deepThink && m.vision ? " · vision" : ""
                    out.append(SettingsOption(label: modelName(m) + vision, value: .string("\(p.name):\(m.id)"),
                                              group: [p.label] + vendor))
                }
            case .noKey, .unchecked, .failed:
                out.append(SettingsOption(label: needs(p.state), value: .string(""), group: [p.label], enabled: false))
            }
        }
        return out
    }

    /// What a provider that can't list its models needs.
    private static func needs(_ state: ProviderState) -> String {
        switch state {
        case .noKey: return "Add a key under API keys"
        case .unchecked: return "Lists its models once the cloud is on"
        case .failed: return "Its key didn't work"
        case .ready: return ""
        }
    }

    /// "Google: Gemini 3.5 Flash" → "Gemini 3.5 Flash": OpenRouter's names lead with the vendor,
    /// which the menu already shows.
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

    /// The menu's label for the saved cloud model: Claude's own label, a listed model's name with
    /// its provider, else the id with its provider, else the id.
    static func shown(_ id: String, job: ModelJob, report: ModelsReport?) -> String {
        if let o = claude(job).first(where: { $0.value == .string(id) }) { return o.label }
        guard let (p, model) = cloudProvider(id, report: report) else { return id }
        let name = p.models.first { $0.id == model }.map(modelName) ?? model
        return "\(name) · \(p.label)"
    }

    /// A tag's short name, the text after the last "/":
    /// "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M" → "Holo-3.1-9B-GGUF:Q4_K_M".
    static func label(_ tag: String) -> String {
        tag.split(separator: "/").last.map(String.init) ?? tag
    }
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

/// The cloud model each job uses, from the saved settings.
enum CloudJobs {
    static func models(_ values: [String: JSONValue]) -> [(ModelJob, String)] {
        ModelJob.allCases.compactMap { job in
            values[settingsKey(for: job.cloud)]?.stringValue.map { (job, $0) }
        }
    }
}

enum ProviderStatus {
    /// "Plans", "Plans and Hard steps", "Writing, Plans and Deep think".
    private static func list(_ jobs: [ModelJob]) -> String {
        let names = jobs.map(\.title)
        guard names.count > 1 else { return names.first ?? "" }
        return names.dropLast().joined(separator: ", ") + " and " + names.last!
    }

    private static func run(_ jobs: [ModelJob]) -> String {
        "\(list(jobs)) \(jobs.count == 1 ? "runs" : "run") on this Mac"
    }

    /// The cloud line when a job uses a provider besides Claude: the first provider that can't
    /// take its jobs, and which ones stay on this Mac; else every provider in use. Nil when every
    /// job is on Claude (Claude's own words say it).
    private static func cloudLine(_ report: ModelsReport, models: [(ModelJob, String)]) -> StatusLine? {
        var order: [String] = []
        var jobs: [String: [ModelJob]] = [:]
        var named: [String: CloudProvider] = [:]
        for (job, id) in models {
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
                return StatusLine(tone: .warn, text: "\(p.label) has no key, so \(run(these)). Add one under API keys.",
                                  checkAgain: false)
            case .failed:
                return StatusLine(tone: .warn,
                                  text: "\(p.label) didn't take its key, so \(run(these)). Check the key under API keys, then Check again.",
                                  checkAgain: true)
            case .unchecked:
                return StatusLine(tone: .plain, text: "Checking \(p.label)…", checkAgain: false)
            }
        }
        let labels = order.map { named[$0]?.label ?? "Claude" }
        return StatusLine(tone: .ok, text: "Using " + labels.joined(separator: " · "), checkAgain: false)
    }

    static func line(_ p: Provider, report: ModelsReport?, ollamaURL: String,
                     models: [(ModelJob, String)] = []) -> StatusLine {
        switch p {
        case .local:
            guard let report else { return StatusLine(tone: .plain, text: "Checking Ollama…", checkAgain: false) }
            guard report.ollamaRunning else {
                return StatusLine(
                    tone: .warn,
                    text: "Ollama isn't answering at \(host(ollamaURL)). Start it with ollama serve, or get it at ollama.com.",
                    checkAgain: true)
            }
            let n = report.ollamaModels.count
            guard n > 0 else {
                return StatusLine(tone: .warn,
                                  text: "Ollama has no models yet. Run ollama pull qwen3.5:9b in Terminal, then Check again.",
                                  checkAgain: true)
            }
            return StatusLine(tone: .ok, text: "Nothing leaves this Mac · Ollama has \(n) \(n == 1 ? "model" : "models")",
                              checkAgain: false)
        case .claude:
            guard let report else {
                return StatusLine(tone: .plain, text: "Checking your Claude sign-in…", checkAgain: false)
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

/// The inline consent prompt under the switch, opened by picking Claude before consent.
enum ConsentPrompt: Equatable {
    /// The consent question: a sign-in is in sight.
    case ask
    /// No sign-in in sight.
    case signIn
    /// "Use cloud" was pressed; waiting for the core's answer.
    case checking
    /// The core answered and Claude is still off.
    case failed
    /// The core went away before it answered (or was away when the button was pressed).
    case away

    var text: String {
        switch self {
        case .ask: return ConsentCopy.text
        case .signIn: return "Sign in to Claude first (run ant auth login in Terminal), or add a key under API keys."
        case .checking: return "Checking your Claude sign-in…"
        case .failed: return "Your Claude sign-in didn't work. Run ant auth login in Terminal, then try again."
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

/// A provider's row under API keys.
enum ProviderKeys {
    /// Whether the core holds a key for `p`.
    static func hasKey(_ p: CloudProvider) -> Bool { p.state != .noKey }

    static func status(_ p: CloudProvider) -> StatusLine {
        switch p.state {
        case .noKey: return StatusLine(tone: .plain, text: "No key", checkAgain: false)
        case .unchecked:
            return StatusLine(tone: .plain, text: "Key saved · checked once the cloud is on", checkAgain: false)
        case .ready:
            let n = p.models.count
            return StatusLine(tone: .ok, text: "Key works · \(n) \(n == 1 ? "model" : "models")", checkAgain: false)
        case .failed: return StatusLine(tone: .warn, text: "That key didn't work", checkAgain: true)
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
