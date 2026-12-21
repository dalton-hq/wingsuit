import Foundation

// Settings › Models, made easy. The cloud side is one model for every job, picked from a list you
// can search with suggestions first; the jobs show one by one only when asked or when they differ.
// Providers are connected one at a time, and only connected ones are listed.

/// One model in the list: what it's called, whose it is, and whether it sees the screen.
struct ModelEntry: Equatable {
    var id: String
    var name: String
    /// The provider's label ("Claude", "OpenRouter").
    var provider: String
    /// The provider's name, for its mark: "claude", "openrouter".
    var providerName = "claude"
    var vision: Bool
    /// Hosted on chips made for speed.
    var fast = false
    /// Said instead of what the model sees (Claude's: "fastest Claude").
    var note: String? = nil

    /// Checks both id and display name, since aliases can hide the model family.
    var isGemini4: Bool { ModelCatalog.isGemini4(id) || ModelCatalog.isGemini4(name) }

    /// "OpenRouter · sees the screen · very fast host".
    var detail: String {
        var parts = [provider, note ?? (vision ? "sees the screen" : "text only")]
        if fast { parts.append("very fast host") }
        return parts.joined(separator: " · ")
    }
}

/// The three models Settings asks for. Wingsuit picks which runs each step: writing, plans and
/// simple steps go to Fast; hard steps (after a failure, before asking you) to Think; any step
/// with a picture of the screen to Sees the screen, unless Think can see.
enum ModelSlot: CaseIterable {
    case fast, think, see, backup

    var title: String {
        switch self {
        case .fast: return "Fast"
        case .think: return "Think"
        case .see: return "Sees the screen"
        case .backup: return "Backup"
        }
    }

    var subtitle: String {
        switch self {
        case .fast: return "Handles everyday requests and plans each step"
        case .think: return "Helps when a step fails or before Wingsuit asks you"
        case .see: return "Reads screenshots when text alone isn’t enough"
        case .backup: return "Preferred within its price group. Automatic retries skip Gemini 4."
        }
    }

    /// Its cloud model's control. The backup has none: it is picked from the cloud list
    /// (`key`).
    var cloud: SettingsControl? {
        switch self {
        case .fast: return .llmPlan
        case .think: return .llmReason
        case .see: return .llmDeep
        case .backup: return nil
        }
    }

    /// The config key a slot without a control of its own sets.
    var key: String? { self == .backup ? "models.llm_backup" : nil }

    /// Only models that see fill it: Sees the screen, and the backup, which stands in for it.
    var needsVision: Bool { self == .see || self == .backup }

    /// An empty local Think choice follows Fast.
    var local: SettingsControl? {
        switch self {
        case .fast: return .localPlan
        case .see: return .localDeep
        case .think: return .localReason
        case .backup: return nil
        }
    }

    /// What the row says on this Mac in place of a model of its own.
    var localNote: String? { self == .backup ? "Only used with cloud models" : nil }

    /// The control the row shows for `p`, if it has one.
    func control(_ p: Provider) -> SettingsControl? { p == .claude ? cloud : local }
}

enum ModelCatalog {
    /// Keep Gemini 4 available for explicit primary choices only.
    static func isGemini4(_ name: String) -> Bool {
        let normalized = name.lowercased().filter { !" -_".contains($0) }
        // Provider prefixes and separators vary across catalogs.
        guard let match = normalized.range(of: "gemini4") else { return false }
        // A following digit means another version, such as Gemini 40.
        return normalized[match.upperBound...].first?.isNumber != true
    }

    static let claude: [ModelEntry] = [
        ModelEntry(id: "claude-haiku-5-5", name: "Claude Haiku 5.5", provider: "Claude", vision: true,
                   note: "fastest Claude"),
        ModelEntry(id: "claude-sonnet-5-5", name: "Claude Sonnet 5.5", provider: "Claude", vision: true,
                   note: "fast and smart"),
        ModelEntry(id: "claude-opus-5-5", name: "Claude Opus 5.5", provider: "Claude", vision: true,
                   note: "smartest, slower"),
        ModelEntry(id: "claude-opus-5-5:fast", name: "Claude Opus 5.5 Fast", provider: "Claude", vision: true,
                   note: "smartest, quicker · premium pricing"),
        ModelEntry(id: "claude-fable-5-2", name: "Claude Fable 5.2", provider: "Claude", vision: true),
    ]

    /// Hosts that run models on chips made for speed.
    static let fastHosts: Set<String> = ["groq", "cerebras", "sambanova"]

    /// Only connected accounts contribute models to search and suggestions.
    static func entries(report: ModelsReport?) -> [ModelEntry] {
        // Claude models appear only while its sign-in is ready.
        var out = report?.claude == .ready ? claude : []
        for p in report?.providers ?? [] where p.state == .ready {
            for m in p.models {
                out.append(ModelEntry(id: "\(p.name):\(m.id)", name: ModelOptions.modelName(m), provider: p.title,
                                      providerName: p.vendor, vision: m.vision, fast: fastHosts.contains(p.vendor)))
            }
        }
        return out
    }

    /// The entries holding every word of `query` in their name, id or provider, any case.
    static func search(_ entries: [ModelEntry], _ query: String) -> [ModelEntry] {
        let words = query.lowercased().split(whereSeparator: \.isWhitespace)
        guard !words.isEmpty else { return entries }
        return entries.filter { e in
            let hay = "\(e.name) \(e.id) \(e.provider)".lowercased()
            return words.allSatisfy { hay.contains($0) }
        }
    }

    /// Words in a model's name or id, and what each says about it for a slot.
    private static let weights: [ModelSlot: [(String, Int)]] = [
        .fast: [("flash", 3), ("haiku", 3), ("instant", 2), ("mini", 2), ("fast", 2), ("lite", 1), ("turbo", 1),
                ("scout", 1), ("nano", 1), ("opus", -4), ("pro", -2), ("max", -2), ("405b", -3),
                ("reason", -3), ("thinking", -3), ("-r1", -3), ("-r2", -3)],
        .think: [("opus", 5), ("sonnet", 3), ("pro", 3), ("gpt-5", 3), ("grok-4", 3), ("grok-5", 3),
                 ("reason", 2), ("thinking", 2), ("-r1", 2), ("-r2", 2), ("k2", 2), ("glm", 1), ("qwen3", 1),
                 ("mini", -3), ("lite", -3), ("nano", -4), ("flash", -1), ("haiku", -2), ("scout", -2),
                 ("8b", -4), ("fast", -1), ("instant", -3)],
        .backup: [("haiku", 5), ("flash", 4), ("sonnet", 2), ("lite", -1), ("nano", -2), ("opus", -3),
                  ("pro", -1), ("preview", -2)],
        .see: [("flash", 4), ("sonnet", 3), ("haiku", 2), ("gpt-5", 2), ("pro", 1), ("opus", 1), ("lite", -1),
               ("nano", -2)],
    ]

    /// How well `e` suits `slot`: its name's words, plus a host made for speed for Fast, and
    /// seeing for Think (so pictures stay with it).
    static func score(_ e: ModelEntry, for slot: ModelSlot) -> Int {
        // A random account id can contain size hints such as "8b".
        let model = e.id.hasPrefix("claude-") ? e.id : String(e.id.drop { $0 != ":" })
        let words = "\(e.name) \(model)".lowercased()
        var score = (weights[slot] ?? []).reduce(0) { $0 + (startsWord($1.0, in: words) ? $1.1 : 0) }
        switch slot {
        case .fast: if e.fast { score += 4 }
        case .think: if e.vision { score += 1 }
        case .see: if e.fast { score += 1 }
        case .backup: break
        }
        return score
    }

    /// `part` begins a word of `text` ("mini" in "gpt-5-mini", not in "gemini"). A part that
    /// starts with a dash or digit may sit anywhere ("-r1" in "deepseek-r1").
    static func startsWord(_ part: String, in text: String) -> Bool {
        var from = text.startIndex
        while let r = text.range(of: part, range: from..<text.endIndex) {
            if part.first?.isLetter != true || r.lowerBound == text.startIndex
                || !text[text.index(before: r.lowerBound)].isLetter { return true }
            from = text.index(after: r.lowerBound)
        }
        return false
    }

    /// The entries that can fill `slot`, best first. Sees the screen takes only models that see;
    /// given a report, Claude counts only while signed in. Ties keep the list's order.
    static func ranked(_ slot: ModelSlot, _ entries: [ModelEntry], report: ModelsReport? = nil) -> [ModelEntry] {
        let claudeOut = report?.claude == .signedOut
        // Automatic picks skip Gemini 4 in every slot.
        return entries.enumerated()
            .filter { !$0.element.isGemini4 }
            .filter { !slot.needsVision || $0.element.vision }
            .filter { !(claudeOut && $0.element.provider == "Claude") }
            .sorted { a, b in
                let (sa, sb) = (score(a.element, for: slot), score(b.element, for: slot))
                return sa != sb ? sa > sb : a.offset < b.offset
            }
            .map(\.element)
    }

    /// The list as drawn for `slot`: its top three suggestions, then each provider's models; while
    /// searching, only matches. Sees the screen lists only models that see.
    static func sections(_ entries: [ModelEntry], query: String, slot: ModelSlot,
                         report: ModelsReport?) -> [(title: String, entries: [ModelEntry])] {
        // Backup never lists Gemini 4, because automatic retries must skip it.
        let usable = entries.filter { (slot != .see || $0.vision) && (slot != .backup || !$0.isGemini4) }
        let searching = !query.trimmingCharacters(in: .whitespaces).isEmpty
        var out: [(title: String, entries: [ModelEntry])] = []
        if !searching {
            let top = Array(ranked(slot, usable, report: report).prefix(3))
            if !top.isEmpty { out.append(("Suggested", top)) }
        }
        for e in search(usable, query) {
            if let i = out.firstIndex(where: { $0.title == e.provider && $0.title != "Suggested" }) {
                out[i].entries.append(e)
            } else {
                out.append((e.provider, [e]))
            }
        }
        return out
    }

    /// A model id typed in the search, usable as it is: one word, not listed, naming Claude or a
    /// provider the core knows.
    static func typed(_ query: String, entries: [ModelEntry], report: ModelsReport?, slot: ModelSlot = .fast) -> String? {
        let id = query.trimmingCharacters(in: .whitespacesAndNewlines)
        // A typed Backup follows the same Gemini 4 rule as the list.
        if slot == .backup && isGemini4(id) { return nil }
        guard !id.isEmpty, !id.contains(where: \.isWhitespace), !entries.contains(where: { $0.id == id }) else { return nil }
        // Manually typed ids obey the same connection rules as the list.
        if id.hasPrefix("claude-") { return report?.claude == .ready ? id : nil }
        // A removed or unavailable account cannot receive a custom model.
        guard let colon = id.firstIndex(of: ":"), id.index(after: colon) < id.endIndex,
              let account = report?.provider(String(id[..<colon])), account.state == .ready else { return nil }
        // An Anthropic API key serves only Claude models.
        if account.vendor == "anthropic-api", !id[id.index(after: colon)...].hasPrefix("claude-") { return nil }
        return id
    }

    /// "Claude Haiku 5.5", "Gemini 3.5 Flash · OpenRouter", "grok-5 · xAI Grok".
    static func title(_ id: String, report: ModelsReport?) -> String {
        if id.isEmpty { return "Pick a model" }
        if let e = entries(report: report).first(where: { $0.id == id }) {
            return e.provider == "Claude" ? e.name : "\(e.name) · \(e.provider)"
        }
        if let (p, model) = ModelOptions.cloudProvider(id, report: report) { return "\(model) · \(p.title)" }
        return id
    }

    /// Whether `id` sees the screen, when the list says.
    static func vision(_ id: String, report: ModelsReport?) -> Bool? {
        entries(report: report).first { $0.id == id }?.vision
    }
}

/// Where adding a provider is: picking which, then pasting its key.
enum AddProvider: Equatable {
    case choosing
    case key(String)
    /// Editing must never create a second key by accident.
    case edit(String)
}

/// Separate the provider's icon and capabilities from the selected account.
extension CloudProvider {
    /// The prefix before the optional account suffix.
    var vendor: String { String(name.prefix { $0 != "#" }) }

    /// Show the same account label in Settings, search results and model selections.
    var title: String { account.map { "\(label) · \($0)" } ?? label }
}

enum ProviderDirectory {
    private static let blurbs = [
        "claude": "Use your Claude sign-in",
        "anthropic-api": "Use an Anthropic Console API key",
        "openrouter": "One key for hundreds of models from every lab",
        "xai": "Grok models",
        "gemini": "Google's Gemini models, including Flash",
        "openai": "OpenAI's GPT models",
        "groq": "Open models on chips made for speed",
        "cerebras": "Open models on chips made for speed",
        "mistral": "Mistral's models",
        "deepseek": "DeepSeek's models",
        "together": "Many open models",
        "fireworks": "Many open models, served fast",
        "deepinfra": "Many open models, low prices",
        "sambanova": "Open models on chips made for speed",
        "moonshot": "Kimi models",
        "zai": "GLM models",
        "hyperbolic": "Open models, low prices",
    ]

    static func blurb(_ name: String) -> String { blurbs[name] ?? "" }

    /// Providers with a key, working or not, in the core's order.
    static func connected(_ report: ModelsReport?) -> [CloudProvider] {
        (report?.providers ?? []).filter { $0.state != .noKey }
    }

    /// Keep one tile per provider, including providers with saved keys.
    static func addable(_ report: ModelsReport?) -> [CloudProvider] {
        (report?.providers ?? []).filter { $0.name == $0.vendor }
    }
}
