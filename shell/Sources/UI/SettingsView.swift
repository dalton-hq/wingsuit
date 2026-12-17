import AppKit
import SwiftUI

// The settings window (PDF page 5). Every control edits one key of the core's config.toml through
// `settings.set { key, value }` with the dotted key from wingsuit-core's `config::KEYS`; the core
// owns the file and answers with `settings.snapshot`. Controls are drawn in SwiftUI (accent checks,
// an accent-wash segmented control, an accent slider) on glass, so snapshots can render them too.

// MARK: - Controls and keys

/// One settable thing in the window. Exactly one control per config key.
enum SettingsControl: String, CaseIterable {
    case listenMode, speakConfirms, trainingLog
    case stt, endOfTurn, pickerEndpoint, pickerModel, quickEndpoint, quickModel, decideTimeout, ollamaURL
    case llmCompose, llmPlan, llmDeep, llmReason, localCompose, localPlan, localDeep
    case safeThreshold, stateThreshold, askThreshold, riskyScore, countdown
    case confirmSend, confirmDelete, confirmPay, confirmPost, captureOnlyLeased, blackout
    case localOnly, cloudConsent
    case barCorner, cursorSpeed, markTtl, maxAgents, loopLimit
    case mailTestAddress, customInstructions
}

extension SettingsControl {
    /// Core config keys with no control. `privacy.cloud_consent_asked` records that the consent
    /// question was answered; the consent card, Setup and the General checkbox set it through the core.
    /// The two model deadlines are tuning knobs, set in config.toml.
    static let coreOnlyKeys: Set<String> = [
        "privacy.cloud_consent_asked",
        "models.llm_pick_timeout_ms",
        "models.vision_timeout_ms",
    ]
}

/// The core config key a control edits (wingsuit-core `config::KEYS`).
func settingsKey(for control: SettingsControl) -> String {
    switch control {
    case .listenMode: return "general.listen_mode"
    case .speakConfirms: return "general.speak_confirms"
    case .trainingLog: return "general.training_log"
    case .stt: return "models.stt"
    case .endOfTurn: return "models.end_of_turn"
    case .pickerEndpoint: return "models.picker_endpoint"
    case .pickerModel: return "models.picker_model"
    case .quickEndpoint: return "models.quick_endpoint"
    case .quickModel: return "models.quick_model"
    case .decideTimeout: return "models.decide_timeout_ms"
    case .ollamaURL: return "models.ollama_url"
    case .llmCompose: return "models.llm_compose"
    case .llmPlan: return "models.llm_plan"
    case .llmDeep: return "models.llm_deep"
    case .llmReason: return "models.llm_reason"
    case .localCompose: return "models.local_compose"
    case .localPlan: return "models.local_plan"
    case .localDeep: return "models.local_deep"
    case .safeThreshold: return "safety.safe_threshold"
    case .stateThreshold: return "safety.state_threshold"
    case .askThreshold: return "safety.ask_threshold"
    case .riskyScore: return "safety.risky_score"
    case .countdown: return "safety.countdown_ms"
    case .confirmSend: return "safety.confirm_send"
    case .confirmDelete: return "safety.confirm_delete"
    case .confirmPay: return "safety.confirm_pay"
    case .confirmPost: return "safety.confirm_post"
    case .captureOnlyLeased: return "safety.capture_only_leased"
    case .blackout: return "safety.blackout"
    case .localOnly: return "privacy.local_only"
    case .cloudConsent: return "privacy.cloud_consent"
    case .barCorner: return "bar.corner"
    case .cursorSpeed: return "bar.cursor_speed_ms"
    case .markTtl: return "bar.mark_ttl_ms"
    case .maxAgents: return "agents.max_agents"
    case .loopLimit: return "agents.loop_limit"
    case .mailTestAddress: return "evals.mail_test_address"
    case .customInstructions: return "instructions.custom"
    }
}

struct SettingsOption: Equatable {
    var label: String
    var value: JSONValue
    /// The submenus it sits in, outermost first ("OpenRouter", "google"). Empty: the top menu.
    var group: [String] = []
    /// False for a line that only says something ("Add a key under API keys").
    var enabled = true
}

/// How a control is drawn.
enum ControlKind: Equatable {
    /// A sage check with a word ("Send", "On").
    case checkbox(label: String)
    /// A dropdown. A value that matches no option shows as itself.
    case choice([SettingsOption])
    case segments([SettingsOption])
    case text(placeholder: String, monospaced: Bool)
    case stepper(min: Int, max: Int, step: Int, unit: String)
    /// A 0–1 confidence slider in 0.05 steps.
    case threshold
    /// Bundle-id chips with "+ Add app".
    case apps
    case longText
    /// The provider switch (`privacy.local_only`): "On this Mac | Claude", then the status line or the
    /// consent prompt.
    case provider
    /// A job's model on one provider: the provider's list and "Other…". The row shows it only while
    /// the switch is on that provider.
    case model(ModelJob, Provider)
}

private func options(_ pairs: [(String, String)]) -> [SettingsOption] {
    pairs.map { SettingsOption(label: $0.0, value: .string($0.1)) }
}

private func intOptions(_ pairs: [(String, Int64)]) -> [SettingsOption] {
    pairs.map { SettingsOption(label: $0.0, value: .int($0.1)) }
}

extension SettingsControl {
    var kind: ControlKind {
        switch self {
        case .listenMode:
            return .segments(options([("Hold", "hold"), ("Tap", "tap"), ("Always", "always")]))
        case .speakConfirms, .trainingLog, .captureOnlyLeased, .cloudConsent:
            return .checkbox(label: "On")
        case .localOnly:
            return .provider
        case .confirmSend: return .checkbox(label: "Send")
        case .confirmDelete: return .checkbox(label: "Delete")
        case .confirmPay: return .checkbox(label: "Pay")
        case .confirmPost: return .checkbox(label: "Post")
        case .stt:
            return .choice(options([("Apple · on device", "apple"), ("Voxtral Realtime · on device", "voxtral")]))
        case .endOfTurn:
            return .choice(options([("Smart Turn v3 · on device", "smart_turn_v3")]))
        case .quickEndpoint:
            return kind(with: [:])
        case .llmCompose: return .model(.writing, .claude)
        case .llmPlan: return .model(.plans, .claude)
        case .llmDeep: return .model(.deepThink, .claude)
        case .llmReason: return .model(.hardSteps, .claude)
        case .localCompose: return .model(.writing, .local)
        case .localPlan: return .model(.plans, .local)
        case .localDeep: return .model(.deepThink, .local)
        case .barCorner:
            return .choice(options([("Bottom center", "bottom_center"), ("Bottom left", "bottom_left"),
                                    ("Bottom right", "bottom_right"), ("Top left", "top_left"),
                                    ("Top right", "top_right")]))
        case .countdown:
            return .segments(intOptions([("2 s", 2000), ("3 s", 3000), ("5 s", 5000)]))
        case .riskyScore:
            return .segments(intOptions((1...5).map { ("\($0)", Int64($0)) }))
        case .cursorSpeed:
            return .segments(intOptions([("Instant", 0), ("Fast", 120), ("Normal", 180), ("Slow", 300)]))
        case .markTtl:
            return .segments(intOptions([("2 s", 2000), ("4 s", 4000), ("8 s", 8000)]))
        case .pickerEndpoint:
            return .text(placeholder: SettingsOptions.kevEndpoint, monospaced: true)
        case .ollamaURL:
            return .text(placeholder: SettingsOptions.ollamaURL, monospaced: true)
        case .pickerModel, .quickModel:
            return .text(placeholder: "jaredpalmer/kev-0.8b", monospaced: false)
        case .mailTestAddress:
            return .text(placeholder: "you+wingsuit@example.com", monospaced: false)
        case .decideTimeout:
            return .stepper(min: 250, max: 10000, step: 250, unit: "ms")
        case .maxAgents:
            return .stepper(min: 1, max: 8, step: 1, unit: "")
        case .loopLimit:
            return .stepper(min: 1, max: 10, step: 1, unit: "")
        case .safeThreshold, .stateThreshold, .askThreshold:
            return .threshold
        case .blackout:
            return .apps
        case .customInstructions:
            return .longText
        }
    }
}

extension SettingsControl {
    /// The control's kind with the current settings: the quick-questions dropdown's second entry is
    /// the configured picker endpoint, not a hard-coded port.
    func kind(with values: [String: JSONValue]) -> ControlKind {
        guard self == .quickEndpoint else { return kind }
        let picker = values[settingsKey(for: .pickerEndpoint)]?.stringValue ?? SettingsOptions.kevEndpoint
        return .choice([
            SettingsOption(label: "Laya · on device · CPU", value: .string(SettingsOptions.layaEndpoint)),
            SettingsOption(label: SettingsOptions.pickerServerLabel(picker), value: .string(picker)),
        ])
    }
}

// MARK: - Pages

struct SettingsRow: Equatable {
    var title: String
    var subtitle: String
    var controls: [SettingsControl]

    /// The controls drawn with these settings. A job row holds both providers' models and shows the
    /// switch's; every other row shows all it has.
    func visible(_ values: [String: JSONValue]) -> [SettingsControl] {
        let shown = Provider.current(values)
        return controls.filter { c in
            guard case let .model(_, provider) = c.kind else { return true }
            return provider == shown
        }
    }

    /// What a job row says where its model would be, when the provider has none for it (hard steps
    /// on this Mac).
    func note(_ values: [String: JSONValue]) -> String? {
        guard visible(values).isEmpty, case let .model(job, _)? = controls.first?.kind else { return nil }
        return job.localNote
    }

    /// The subtitle's stand-in when the row's Ollama model isn't installed: how to pull it.
    func hint(_ values: [String: JSONValue], report: ModelsReport?) -> String? {
        for c in visible(values) {
            guard case .model(_, .local) = c.kind else { continue }
            if let hint = ModelOptions.pullHint(values[settingsKey(for: c)]?.stringValue ?? "", report: report) {
                return hint
            }
        }
        return nil
    }
}

struct SettingsGroup: Equatable {
    var heading: String
    var rows: [SettingsRow]
    /// The API keys group: one row per cloud provider, drawn from the core's report. Keys are not
    /// settings: they never reach the config or the snapshot.
    var keys = false
}

private func row(_ title: String, _ subtitle: String, _ controls: SettingsControl...) -> SettingsRow {
    SettingsRow(title: title, subtitle: subtitle, controls: controls)
}

/// A job's row: its Claude model, then its Ollama model when it has one.
private func jobRow(_ job: ModelJob) -> SettingsRow {
    SettingsRow(title: job.title, subtitle: job.subtitle, controls: [job.cloud] + [job.local].compactMap { $0 })
}

/// The sidebar pages, in the PDF's order.
enum SettingsSection: String, CaseIterable {
    case general, voice, models, bar, instructions, latency

    static let modelsAndSafety = SettingsSection.models

    var title: String {
        switch self {
        case .general: return "General"
        case .voice: return "Voice"
        case .models: return "Models and safety"
        case .bar: return "Bar and overlay"
        case .instructions: return "Custom instructions"
        case .latency: return "Latency"
        }
    }

    var groups: [SettingsGroup] {
        switch self {
        case .general:
            return [
                SettingsGroup(heading: "Agents", rows: [
                    row("Agents at once", "How many can work at the same time", .maxAgents),
                    row("Tries before asking", "It stops and asks after this many loops", .loopLimit),
                    row("Training log", "Keeps your sessions on this Mac to improve Wingsuit", .trainingLog),
                ]),
                SettingsGroup(heading: "Privacy", rows: [
                    // Local only is the provider switch on Models and safety; consent is withdrawn here.
                    row(ConsentCopy.question, ConsentCopy.details, .cloudConsent),
                ]),
                SettingsGroup(heading: "Evals", rows: [
                    row("Mail test address", "Where the live mail evals send. Stays in your config", .mailTestAddress),
                ]),
            ]
        case .voice:
            return [
                SettingsGroup(heading: "Voice", rows: [
                    row("Talk with ⌥ Space", "Hold to talk, tap to start and stop, or always listen", .listenMode),
                    row("Say confirms out loud", "Speaks the countdown before send, delete, pay, post", .speakConfirms),
                ]),
            ]
        case .models:
            return [
                SettingsGroup(heading: "Provider and models", rows: [
                    row("Provider", "Runs writing, plans, deep think and hard steps", .localOnly),
                ] + ModelJob.allCases.map(jobRow)),
                SettingsGroup(heading: "API keys", rows: [], keys: true),
                SettingsGroup(heading: "Speech and picker", rows: [
                    row("Speech to text", "Streams words as you talk", .stt),
                    row("End of turn", "Knows a pause from a finish", .endOfTurn),
                    row("Quick questions", "For me? Still talking? Risky?", .quickEndpoint),
                    row("Picker endpoint", "Any /v1/systemone server: Kev, Laya, Jev", .pickerEndpoint),
                ]),
                SettingsGroup(heading: "Safety and privacy", rows: [
                    row("Confirm before", "Shows a countdown first", .confirmSend, .confirmDelete, .confirmPay, .confirmPost),
                    row("Countdown", "Time to say stop", .countdown),
                    row("Ask when unsure", "Numbered badges below this confidence", .askThreshold),
                    row("Capture only leased windows", "Never the whole desktop", .captureOnlyLeased),
                    row("Never look at", "Blacked out on this Mac, before anything leaves it", .blackout),
                ]),
                SettingsGroup(heading: "Advanced", rows: [
                    row("Picker model", "What the picker endpoint serves", .pickerModel),
                    row("Quick questions model", "What the quick questions endpoint serves", .quickModel),
                    row("Picker timeout", "The LLM takes over after this", .decideTimeout),
                    row("Act without asking", "Confidence for safe actions", .safeThreshold),
                    row("Act on changes", "Confidence for actions that change things", .stateThreshold),
                    row("Risky from score", "Risk scores at or above this always confirm", .riskyScore),
                    row("Ollama address", "Where local models run, on this Mac", .ollamaURL),
                ]),
            ]
        case .bar:
            return [
                SettingsGroup(heading: "Bar and overlay", rows: [
                    row("Starting corner", "Where the pill starts. Drag it anywhere", .barCorner),
                    row("Cursor speed", "How fast ghost cursors glide", .cursorSpeed),
                    row("Marks fade after", "Badges, confirm and stuck stay until answered", .markTtl),
                ]),
            ]
        case .instructions:
            return [
                SettingsGroup(heading: "Custom instructions", rows: [
                    row("Instructions", "Given to the LLM with every plan", .customInstructions),
                ]),
            ]
        case .latency:
            return []
        }
    }

    var rows: [SettingsRow] { groups.flatMap(\.rows) }
}

// MARK: - Pure helpers

enum SettingsOptions {
    static let kevEndpoint = "http://127.0.0.1:8080/v1/systemone"
    static let layaEndpoint = "http://127.0.0.1:8081/v1/systemone"
    /// The core's default `models.ollama_url`.
    static let ollamaURL = "http://127.0.0.1:11434"

    /// "Kev · the picker's server · 127.0.0.1:8080": the quick-questions entry that reuses the picker.
    static func pickerServerLabel(_ endpoint: String) -> String {
        let url = URL(string: endpoint)
        let host = url?.host.map { h in url?.port.map { "\(h):\($0)" } ?? h } ?? endpoint
        return "Kev · the picker's server · \(host)"
    }

    /// Confidence sliders move in 0.05 steps between 0 and 1.
    static func snapThreshold(_ v: Double) -> Double {
        let snapped = (min(max(v, 0), 1) * 20).rounded() / 20
        return (snapped * 100).rounded() / 100
    }

    /// "jaredpalmer/kev-4b" → "Kev 4B": the detected-model chip beside the picker endpoint.
    static func modelChip(_ model: String) -> String? {
        let name = model.split(separator: "/").last.map(String.init) ?? model
        guard !name.isEmpty else { return nil }
        let parts = name.split(separator: "-").map(String.init)
        guard parts.count >= 2 else { return name.prefix(1).uppercased() + name.dropFirst() }
        let family = parts[0].prefix(1).uppercased() + parts[0].dropFirst()
        return ([family] + parts.dropFirst().map { $0.uppercased() }).joined(separator: " ")
    }

    /// The core keeps local-only mode on until the user has consented to the cloud.
    static func canTurnOffLocalOnly(_ values: [String: JSONValue]) -> Bool {
        values[settingsKey(for: .cloudConsent)]?.boolValue == true
    }

    static func label(for value: JSONValue?, in options: [SettingsOption]) -> String {
        if let value, let hit = options.first(where: { $0.value == value }) { return hit.label }
        switch value {
        case let .string(s)?: return s
        case let .int(i)?: return "\(i)"
        case let .double(d)?: return String(format: "%.2f", d)
        default: return "–"
        }
    }
}

/// The never-look-at list (`safety.blackout`): bundle ids.
enum Blackout {
    static let knownNames = [
        "com.1password.1password": "1Password",
        "com.agilebits.onepassword7": "1Password 7",
        "com.bitwarden.desktop": "Bitwarden",
        "com.apple.keychainaccess": "Keychain Access",
        "com.apple.Passwords": "Passwords",
    ]

    static func adding(_ id: String, to list: [String]) -> [String] {
        list.contains(id) ? list : list + [id]
    }

    static func removing(_ id: String, from list: [String]) -> [String] {
        list.filter { $0 != id }
    }

    /// The app's own name when installed, else a known name, else the bundle id's last part.
    static func label(bundleId: String, appName: String?) -> String {
        if let appName, !appName.isEmpty { return appName }
        if let known = knownNames[bundleId] { return known }
        return bundleId.split(separator: ".").last.map(String.init) ?? bundleId
    }

    /// Installed names, looked up once per bundle id (a LaunchServices call each).
    static let names = AppNameCache(lookup: Blackout.installedName)

    /// The installed app's display name, read without launching anything.
    static func installedName(_ bundleId: String) -> String? {
        guard let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: bundleId) else { return nil }
        return FileManager.default.displayName(atPath: url.path).replacingOccurrences(of: ".app", with: "")
    }
}

/// Remembers one lookup per key, misses included. Main thread only (SwiftUI bodies).
final class AppNameCache {
    private let lookup: (String) -> String?
    private var cache: [String: String?] = [:]

    init(lookup: @escaping (String) -> String?) {
        self.lookup = lookup
    }

    func name(_ bundleId: String) -> String? {
        if let hit = cache[bundleId] { return hit }
        let found = lookup(bundleId)
        cache[bundleId] = found
        return found
    }
}

enum LatencyText {
    static func overTarget(_ row: LatencyRow) -> Bool {
        guard let target = row.targetMs else { return false }
        return row.p95Ms > target
    }

    /// "speech_to_first_action" → "Speech to first action".
    static func metric(_ m: String) -> String {
        let words = m.replacingOccurrences(of: "_", with: " ")
        return words.prefix(1).uppercased() + words.dropFirst()
    }

    static func ms(_ v: Double?) -> String {
        guard let v else { return "–" }
        return "\(Int(v.rounded())) ms"
    }
}

// MARK: - Model

/// What the window shows: the core's settings, flattened to dotted keys, and the latency rows.
/// A change shows at once and goes to the core as `settings.set`.
final class SettingsModel: ObservableObject {
    @Published var values: [String: JSONValue]
    @Published var latency: [LatencyRow]
    /// The page shown. Models and safety first, as on page 5; "Fix it" on a toast opens it too.
    @Published var section: SettingsSection = .models
    /// The core's latest `models.report`: whether Claude works, and what Ollama has.
    @Published var report: ModelsReport?
    /// The consent prompt under the provider switch, while open.
    @Published var prompt: ConsentPrompt?
    /// The model row whose menu was swapped for a text field ("Other…").
    @Published var editing: SettingsControl?
    /// The window is on screen (the window says so). Only then does the page ask the core anything.
    var visible = false
    var send: (ShellMsg) -> Void
    /// The last `models.request` id; they rise from 1.
    private var lastRequest: UInt64 = 0
    /// The request "Use cloud" waits on: its answer, with Claude still off, means it didn't work.
    private var consentRequest: UInt64?
    /// Whether the core was there at the last snapshot. Without it, nothing will answer.
    private var connected = true
    /// A report's Claude answer depends on these settings, and its Ollama answer on the address.
    private static let claudeAsks = ["privacy.local_only", "privacy.cloud_consent"]
    private static let ollamaAsks = ["models.ollama_url"]
    /// What the page can offer depends on all of them.
    private static let asks = claudeAsks + ollamaAsks
    /// Those settings as the last `models.request` went out: a snapshot that differs asks again.
    private var askedWith: [String: JSONValue] = [:]
    /// The first request that went out with the Claude settings in effect now, and the first with
    /// the Ollama address in effect now. A report older than one answered that part for other settings.
    private var claudeAsk: UInt64 = 0
    private var ollamaAsk: UInt64 = 0

    init(values: [String: JSONValue] = [:], latency: [LatencyRow] = [],
         send: @escaping (ShellMsg) -> Void = { _ in }) {
        self.values = values
        self.latency = latency
        self.send = send
    }

    func value(_ c: SettingsControl) -> JSONValue? { values[settingsKey(for: c)] }

    func set(_ c: SettingsControl, _ v: JSONValue) {
        let key = settingsKey(for: c)
        guard values[key] != v else { return }
        values[key] = v
        send(.settingsSet(key: key, value: v))
    }

    /// What "Other…" typed, as the row's model, without the spaces around it. A cleared field keeps
    /// the model the row had, and a field already closed (a pick from its menu, the switch, the page)
    /// saves nothing: its text can arrive as it goes.
    func setTyped(_ c: SettingsControl, _ typed: String) {
        let id = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard editing == c, !id.isEmpty else { return }
        set(c, .string(id))
    }

    /// A pick from a model row's menu. "Other…" swaps the menu for a text field; a listed model saves
    /// and closes that field, which is how an open field leads back to the list.
    func pick(_ c: SettingsControl, _ v: JSONValue) {
        if v == .null { editing = c; return }
        if editing == c { editing = nil }
        set(c, v)
    }

    /// A key typed under API keys: sent to the core once, without the spaces around it, and never
    /// kept here. The page asks again, so the row says whether it works.
    func saveKey(_ provider: String, _ typed: String) {
        let key = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty else { return }
        send(.keysSet(provider: provider, key: key))
        requestModels()
    }

    func removeKey(_ provider: String) {
        send(.keysSet(provider: provider, key: nil))
        requestModels()
    }

    /// Whether consent can work without a Claude sign-in: some provider has a key.
    private var anyKey: Bool { report?.providers.contains(where: ProviderKeys.hasKey) ?? false }

    /// The line under the switch, for the provider the core saved. A report asked for before that
    /// provider's settings changed (the switch moved, consent landed, a new Ollama address) answered
    /// for the old ones, so the line says Checking until the new answer comes.
    var statusLine: StatusLine {
        let p = Provider.current(values)
        return ProviderStatus.line(p, report: p == .claude ? claudeReport : ollamaReport,
                                   ollamaURL: value(.ollamaURL)?.stringValue ?? SettingsOptions.ollamaURL,
                                   models: CloudJobs.models(values))
    }

    /// The report, if its Claude answer is for the privacy settings in effect now.
    private var claudeReport: ModelsReport? { report.flatMap { $0.id >= claudeAsk ? $0 : nil } }

    /// The report, if its Ollama answer is for the address in effect now: the rows' menus and hints
    /// use it too.
    var ollamaReport: ModelsReport? { report.flatMap { $0.id >= ollamaAsk ? $0 : nil } }

    /// Takes the core's latest snapshot, timings and models report, and moves the consent prompt
    /// with them.
    func update(from state: UIState) {
        let cameBack = !connected && state.connected
        connected = state.connected
        if values != state.settings { values = state.settings }
        if latency != state.latency { latency = state.latency }
        if report != state.models { report = state.models }
        // An "Other…" field stays open only while its row shows it: the switch moving closes it.
        if let open = editing, !ModelJob.allCases.contains(where: { $0.control(Provider.current(values)) == open }) {
            editing = nil
        }
        if cameBack {
            // Maybe a new core: what the old one said doesn't count, so the next request's answer does.
            claudeAsk = lastRequest + 1
            ollamaAsk = lastRequest + 1
        }
        settlePrompt()
        // Ask again while the page is on screen: when the core comes back (a restart, or a question
        // lost while it was away), and once the core has a change. A change is compared with the
        // last request, not the last snapshot: an address typed here is already in `values`.
        if visible, section == .models, cameBack || Self.asks.contains(where: { askedWith[$0] != values[$0] }) {
            requestModels()
        }
    }

    /// Asks the core for a fresh `models.report`.
    func requestModels() {
        lastRequest += 1
        let now = values.filter { Self.asks.contains($0.key) }
        if Self.claudeAsks.contains(where: { now[$0] != askedWith[$0] }) { claudeAsk = lastRequest }
        if Self.ollamaAsks.contains(where: { now[$0] != askedWith[$0] }) { ollamaAsk = lastRequest }
        askedWith = now
        send(.modelsRequest(id: lastRequest))
    }

    /// The window came on screen, at `section` or where it was. Models asks the core at once.
    func opened(at section: SettingsSection?) {
        visible = true
        show(section ?? self.section)
    }

    /// The window closed: the page asks the core nothing until it opens again, and an "Other…" field
    /// closes.
    func closed() {
        visible = false
        editing = nil
    }

    /// Shows a page. The Models page asks the core what it can offer each time it comes up.
    func show(_ s: SettingsSection) {
        if s != section { editing = nil }  // an "Other…" field closes with its page
        section = s
        if visible, s == .models { requestModels() }
    }

    /// The user picked a provider. The switch shows what the core saved, so nothing changes here
    /// until its snapshot: this only asks for the change, or opens the consent prompt.
    func choose(_ p: Provider) {
        guard p != Provider.current(values) else {
            guard p == .local else { return }
            if prompt == .checking {
                // "Use cloud" is on its way and may still turn Claude on: ask for this Mac after it.
                consentRequest = nil
                send(.settingsSet(key: settingsKey(for: .localOnly), value: .bool(true)))
            }
            prompt = nil  // back to this Mac: the prompt closes, unanswered
            return
        }
        switch p {
        case .local:
            prompt = nil
            send(.settingsSet(key: settingsKey(for: .localOnly), value: .bool(true)))
        case .claude:
            if SettingsOptions.canTurnOffLocalOnly(values) {
                send(.settingsSet(key: settingsKey(for: .localOnly), value: .bool(false)))
            } else {
                prompt = report?.claude == .signedOut && !anyKey ? .signIn : .ask
                requestModels()
            }
        }
    }

    /// A button in the consent prompt, or the status line's "Check again".
    func press(_ b: PromptButton) {
        switch b {
        case .stayLocal:
            prompt = nil
            consentRequest = nil
            send(.uiConsent(cloud: false))
        case .useClaude, .tryAgain:
            send(.uiConsent(cloud: true))
            requestModels()
            // Checked after sending: a send that finds the core gone renders at once.
            if connected {
                consentRequest = lastRequest
                prompt = .checking
            } else {
                consentRequest = nil
                prompt = .away  // nothing will answer
            }
        case .checkAgain:
            requestModels()
        }
    }

    /// Claude on closes the prompt. While checking, the answer to "Use cloud"'s request with Claude
    /// still off means it didn't work, and a lost connection means no answer is coming. Otherwise
    /// the latest report picks between asking and asking to sign in first.
    private func settlePrompt() {
        guard let open = prompt else { return }
        var next: ConsentPrompt? = open
        if Provider.current(values) == .claude {
            next = nil
        } else {
            switch open {
            case .checking:
                let answered = consentRequest.map { want in (report?.id ?? 0) >= want } ?? true
                if !connected {
                    next = .away
                } else if answered {
                    next = .failed
                }
            case .ask, .signIn:
                if let report { next = report.claude == .signedOut && !anyKey ? .signIn : .ask }
            case .failed, .away:
                break
            }
        }
        if next != .checking { consentRequest = nil }
        if next != prompt { prompt = next }  // update(from:) runs on every render: publish changes only
    }
}

/// Where a message from the Settings page goes. The app runs the effects in order.
enum SettingsActions {
    enum Effect: Equatable {
        /// The provider switch's consent prompt answers as the pill's card does, so a pending card
        /// closes too (AppController.answerConsent).
        case answerConsent(cloud: Bool)
        /// Picking a starting corner, even the one already set, sends the pill back to it.
        case movePill(BarCorner)
        /// To the core.
        case send(ShellMsg)
    }

    static func effects(of msg: ShellMsg) -> [Effect] {
        if case let .uiConsent(cloud) = msg { return [.answerConsent(cloud: cloud)] }
        if case let .settingsSet(key, value) = msg, key == PillPositions.cornerKey,
           let corner = value.stringValue.flatMap(BarCorner.init(rawValue:)) {
            return [.movePill(corner), .send(msg)]
        }
        return [.send(msg)]
    }
}

// MARK: - Views

struct SettingsView: View {
    @ObservedObject var model: SettingsModel
    /// Shows the app chooser and returns the picked app's bundle id (the window supplies it).
    var pickApp: () -> String? = { nil }
    @Environment(\.snapshot) private var snapshot

    private var section: SettingsSection { model.section }

    static let size = CGSize(width: 980, height: 680)
    static let sidebarWidth: CGFloat = 220
    static let titleColumn: CGFloat = 250

    var body: some View {
        HStack(spacing: 0) {
            sidebar
            Rectangle().fill(Theme.glassBorder).frame(width: 1)
            if snapshot {
                page.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            } else {
                ScrollView { page.frame(maxWidth: .infinity, alignment: .topLeading) }
            }
        }
    }

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 9) {
                GlideMark().frame(width: 18, height: 18)
                Text("Wingsuit").font(.system(size: 16, weight: .semibold)).foregroundStyle(Theme.text)
            }
            .padding(.leading, 14)
            .padding(.bottom, 18)
            ForEach(SettingsSection.allCases, id: \.self) { s in
                Button { model.show(s) } label: {
                    Text(s.title)
                        .font(.system(size: 13, weight: s == section ? .semibold : .regular))
                        .foregroundStyle(s == section ? Theme.text : Theme.secondary)
                        .padding(.horizontal, 14)
                        .frame(maxWidth: .infinity, minHeight: 32, alignment: .leading)
                        .background(RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(s == section ? Theme.accentWash : .clear))
                        .contentShape(Rectangle())
                }
                .buttonStyle(HoverButtonStyle(radius: 8))
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 10)
        .padding(.top, 24)
        .frame(width: SettingsView.sidebarWidth)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Theme.fieldFill.opacity(0.5))
    }

    @ViewBuilder private var page: some View {
        VStack(alignment: .leading, spacing: 0) {
            if section == .latency {
                LatencyTable(rows: model.latency)
            } else {
                ForEach(Array(section.groups.enumerated()), id: \.offset) { i, group in
                    if i > 0 { Rectangle().fill(Theme.fieldBorder).frame(height: 1).padding(.vertical, 24) }
                    Text(group.heading).font(.system(size: 17, weight: .bold)).foregroundStyle(Theme.text)
                        .padding(.bottom, 16)
                    if group.keys {
                        ApiKeysView(model: model)
                    } else {
                        VStack(alignment: .leading, spacing: 18) {
                            ForEach(group.rows, id: \.title) { row in
                                SettingsRowView(row: row, model: model, pickApp: pickApp)
                            }
                        }
                    }
                }
            }
        }
        .padding(.horizontal, 44)
        .padding(.vertical, 36)
    }
}

/// A title and subtitle on the left, the controls on the right.
struct SettingsRowView: View {
    var row: SettingsRow
    @ObservedObject var model: SettingsModel
    var pickApp: () -> String?

    var body: some View {
        let shown = row.visible(model.values)
        let hint = row.hint(model.values, report: model.ollamaReport)
        HStack(alignment: .top, spacing: 16) {
            VStack(alignment: .leading, spacing: 2) {
                Text(row.title).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                Text(hint ?? row.subtitle).font(.system(size: 12))
                    .foregroundStyle(hint == nil ? Theme.secondary : Theme.amberInk)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(width: SettingsView.titleColumn, alignment: .leading)
            HStack(spacing: shown.count > 1 ? 24 : 10) {
                ForEach(shown, id: \.self) { control in
                    SettingsControlView(control: control, model: model, pickApp: pickApp)
                }
                if let note = row.note(model.values) {
                    Text(note).font(.system(size: 13)).foregroundStyle(Theme.secondary)
                        .frame(minHeight: 32, alignment: .leading)
                }
                if row.controls == [.pickerEndpoint],
                   let chip = SettingsOptions.modelChip(model.value(.pickerModel)?.stringValue ?? "") {
                    Text(chip)
                        .font(.system(size: 12.5, weight: .semibold))
                        .foregroundStyle(Theme.text)
                        .fixedSize()
                        .padding(.horizontal, 11)
                        .frame(height: 28)
                        .background(Capsule().fill(Theme.accentWash))
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

/// Draws one control by its kind and sends its changes.
struct SettingsControlView: View {
    var control: SettingsControl
    @ObservedObject var model: SettingsModel
    var pickApp: () -> String?

    var body: some View {
        let value = model.value(control)
        switch control.kind(with: model.values) {
        case let .checkbox(label):
            CheckBox(label: label, isOn: value?.boolValue ?? false) {
                model.set(control, .bool(!(value?.boolValue ?? false)))
            }
        case let .choice(options):
            Dropdown(label: SettingsOptions.label(for: value, in: options), options: options) { model.set(control, $0) }
        case let .segments(options):
            Segmented(options: options, selected: value) { model.set(control, $0) }
        case let .text(placeholder, monospaced):
            CommitField(text: value?.stringValue ?? "", placeholder: placeholder, monospaced: monospaced) {
                model.set(control, .string($0))
            }
        case let .stepper(min, max, step, unit):
            NumberStepper(value: value?.intValue ?? min, range: min...max, step: step, unit: unit) {
                model.set(control, .int(Int64($0)))
            }
        case .threshold:
            ThresholdSlider(value: value?.doubleValue ?? 0.45) { model.set(control, .double($0)) }
        case .apps:
            let ids = value?.arrayValue?.compactMap(\.stringValue) ?? []
            AppChips(ids: ids,
                     onAdd: {
                         if let id = pickApp() {
                             model.set(control, .array(Blackout.adding(id, to: ids).map(JSONValue.string)))
                         }
                     },
                     onRemove: { id in
                         model.set(control, .array(Blackout.removing(id, from: ids).map(JSONValue.string)))
                     })
        case .longText:
            LongTextField(text: value?.stringValue ?? "") { model.set(control, .string($0)) }
        case .provider:
            ProviderControl(model: model)
        case let .model(job, provider):
            ModelPicker(control: control, job: job, provider: provider, model: model)
        }
    }
}

// MARK: - Provider and models

/// The provider switch, then the status line, or the consent prompt while it's open. The switch
/// shows what the core saved; a click only asks (`SettingsModel.choose`).
struct ProviderControl: View {
    @ObservedObject var model: SettingsModel

    static let options = [SettingsOption(label: "On this Mac", value: .bool(true)),
                          SettingsOption(label: "Cloud", value: .bool(false))]

    var body: some View {
        let current = Provider.current(model.values)
        VStack(alignment: .leading, spacing: 10) {
            Segmented(options: ProviderControl.options, selected: .bool(current == .local)) { v in
                model.choose(v == .bool(false) ? .claude : .local)
            }
            if let prompt = model.prompt {
                ConsentPromptView(prompt: prompt) { model.press($0) }
            } else {
                StatusLineView(line: model.statusLine) { model.press(.checkAgain) }
            }
        }
    }
}

/// The line under the switch: a dot, sky when the provider works and amber when it doesn't, then
/// the words. "Check again" in them is a link that asks the core again.
struct StatusLineView: View {
    var line: StatusLine
    var checkAgain: () -> Void

    private static let checkAgainURL = URL(string: "wingsuit-settings:check-again")!

    /// The words, with "Check again" as a link: the one they end with, or one added after them.
    static func text(_ line: StatusLine) -> AttributedString {
        var s = AttributedString(line.text)
        guard line.checkAgain else { return s }
        let words = PromptButton.checkAgain.title
        if s.range(of: words) == nil { s += AttributedString(" " + words) }
        if let r = s.range(of: words, options: .backwards) { s[r].link = checkAgainURL }
        return s
    }

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Circle().fill(dot).frame(width: 7, height: 7).padding(.top, 4.5)
            Text(StatusLineView.text(line))
                .font(.system(size: 12))
                .foregroundStyle(line.tone == .warn ? Theme.amberInk : Theme.secondary)
                .tint(Theme.accentInk)
                .fixedSize(horizontal: false, vertical: true)
                .environment(\.openURL, OpenURLAction { _ in
                    checkAgain()
                    return .handled
                })
        }
        .frame(maxWidth: 420, alignment: .leading)
    }

    private var dot: Color {
        switch line.tone {
        case .ok: return Theme.accentInk  // the theme has no green; this sky holds 3:1 on glass in light too
        case .warn: return Theme.amber
        case .plain: return Theme.secondary.opacity(0.5)
        }
    }
}

/// The consent prompt under the switch: the consent card's question, or what to do first, and its
/// buttons in the card's order.
struct ConsentPromptView: View {
    var prompt: ConsentPrompt
    var press: (PromptButton) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if prompt == .ask {
                Text(ConsentCopy.question).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
                Text(ConsentCopy.details).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 4)
            } else {
                Text(prompt.text).font(.system(size: 12.5))
                    .foregroundStyle(prompt == .failed || prompt == .away ? Theme.amberInk : Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !prompt.buttons.isEmpty {
                HStack(spacing: 8) {
                    ForEach(prompt.buttons, id: \.self) { b in
                        PillButton(title: b.title, fill: b == .stayLocal ? Theme.fieldFill : Theme.accentWash,
                                   ink: Theme.text, height: 28) { press(b) }
                    }
                }
                .padding(.top, 12)
            }
        }
        .padding(14)
        .frame(maxWidth: 420, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(Theme.fieldFill))
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
    }
}

/// API keys: one row per cloud provider besides Claude, in the core's order. Each says where its key
/// stands, takes a key in a field that never shows one, and offers Remove once it has one, or
/// where to get one. The key goes to the core, which keeps it in keys.toml.
struct ApiKeysView: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        let providers = model.report?.providers ?? []
        VStack(alignment: .leading, spacing: 18) {
            if providers.isEmpty {
                Text("Checking which providers have a key…").font(.system(size: 13)).foregroundStyle(Theme.secondary)
            }
            ForEach(providers, id: \.name) { p in
                let has = ProviderKeys.hasKey(p)
                HStack(alignment: .top, spacing: 16) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(p.label).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                        StatusLineView(line: ProviderKeys.status(p)) { model.press(.checkAgain) }
                    }
                    .frame(width: SettingsView.titleColumn, alignment: .leading)
                    HStack(spacing: 10) {
                        CommitField(text: "", placeholder: has ? "Paste a new key to replace it" : "Paste a key",
                                    secure: true) { model.saveKey(p.name, $0) }
                        if has {
                            PillButton(title: "Remove", fill: Theme.fieldFill, ink: Theme.text, height: 28) {
                                model.removeKey(p.name)
                            }
                        } else if let url = URL(string: p.keysURL) {
                            // Opens the provider's page in the browser, on this click only.
                            Button { NSWorkspace.shared.open(url) } label: {
                                Text("Get a key").font(.system(size: 13)).foregroundStyle(Theme.accentInk).fixedSize()
                            }
                            .buttonStyle(.plain)
                            .help(p.keysURL)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }
}

/// A job's model: a menu of the provider's models and "Other…", which swaps the menu for a text field
/// holding the current id. The core checks what is typed, as for any setting. The full id shows on
/// hover.
struct ModelPicker: View {
    var control: SettingsControl
    var job: ModelJob
    var provider: Provider
    @ObservedObject var model: SettingsModel

    /// The menu's items: the provider's models, and "Other…" while the menu shows. An open field
    /// keeps the menu's arrows with only the models, so a pick there leads back.
    static func menu(_ models: [SettingsOption], editing: Bool) -> [SettingsOption] {
        editing ? models : models + [SettingsOption(label: ModelOptions.other, value: .null)]
    }

    var body: some View {
        let current = model.value(control)?.stringValue ?? ""
        let options = provider == .claude
            ? ModelOptions.cloud(job, report: model.report)
            : ModelOptions.ollama(job, current: current, report: model.ollamaReport)
        let label = provider == .claude
            ? ModelOptions.shown(current, job: job, report: model.report)
            : SettingsOptions.label(for: model.value(control), in: options)
        if model.editing == control {
            CommitField(text: current, placeholder: provider == .claude ? "claude-… or openrouter:…" : "an Ollama model",
                        autofocus: true,
                        options: Self.menu(options, editing: true),
                        onPick: { model.pick(control, $0) },
                        onEnd: { if model.editing == control { model.editing = nil } }) {
                model.setTyped(control, $0)
            }
        } else {
            Dropdown(label: label, options: Self.menu(options, editing: false)) { model.pick(control, $0) }
                .help(current)
        }
    }
}

// MARK: - Drawn controls

struct CheckBox: View {
    var label: String
    var isOn: Bool
    var enabled = true
    var toggle: () -> Void

    var body: some View {
        Button(action: toggle) {
            HStack(spacing: 10) {
                RoundedRectangle(cornerRadius: 5, style: .continuous)
                    .fill(isOn ? AnyShapeStyle(Accent.gradient) : AnyShapeStyle(Theme.fieldFill))
                    .overlay(RoundedRectangle(cornerRadius: 5, style: .continuous)
                        .strokeBorder(isOn ? Color.clear : Theme.secondary.opacity(0.6), lineWidth: 1))
                    .overlay(Image(systemName: "checkmark").font(.system(size: 10, weight: .bold))
                        .foregroundStyle(Theme.onAccent).opacity(isOn ? 1 : 0))
                    .frame(width: 17, height: 17)
                Text(label).font(.system(size: 13)).foregroundStyle(Theme.text).fixedSize()
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.6)
        .accessibilityLabel(label)
        .accessibilityValue(isOn ? "on" : "off")
    }
}

struct Segmented: View {
    var options: [SettingsOption]
    var selected: JSONValue?
    var onSelect: (JSONValue) -> Void

    var body: some View {
        HStack(spacing: 0) {
            ForEach(Array(options.enumerated()), id: \.offset) { i, option in
                if i > 0 { Rectangle().fill(Theme.fieldBorder).frame(width: 1) }
                let on = option.value == selected
                Button { onSelect(option.value) } label: {
                    Text(option.label)
                        .font(.system(size: 13, weight: on ? .semibold : .regular))
                        .foregroundStyle(on ? Theme.text : Theme.secondary)
                        .fixedSize()
                        .padding(.horizontal, 14)
                        .frame(minWidth: 54, maxHeight: .infinity)
                        .background(on ? Theme.accentWash : Color.clear)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        .frame(height: 32)
        .background(Theme.fieldFill)
        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
        .fixedSize()
    }
}

/// A field-shaped dropdown. A click opens an AppKit menu of the options at the pointer.
struct Dropdown: View {
    var label: String
    var options: [SettingsOption]
    var onSelect: (JSONValue) -> Void

    var body: some View {
        Button {
            ClosureMenu.popUp(MenuTree.build(options), onSelect: onSelect)
        } label: {
            HStack {
                Text(label).font(.system(size: 13)).foregroundStyle(Theme.text).lineLimit(1)
                Spacer(minLength: 8)
                Image(systemName: "chevron.up.chevron.down").font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(Theme.text)
            }
            .padding(.horizontal, 14)
            .frame(height: 32)
            .frame(maxWidth: 420)
            .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Theme.fieldFill))
            .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// An NSMenu whose items run closures, shown at the mouse.
final class ClosureMenu: NSObject {
    private var actions: [() -> Void] = []

    static func popUp(_ items: [(String, () -> Void)]) {
        let target = ClosureMenu()
        let menu = NSMenu()
        for (i, item) in items.enumerated() {
            let mi = NSMenuItem(title: item.0, action: #selector(run(_:)), keyEquivalent: "")
            mi.target = target
            mi.tag = i
            menu.addItem(mi)
            target.actions.append(item.1)
        }
        // The items' target is weak: keep it alive until the menu closes (popUp is modal).
        withExtendedLifetime(target) {
            _ = menu.popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)
        }
    }

    @objc private func run(_ sender: NSMenuItem) { actions[sender.tag]() }

    /// A menu of `tree`, its groups as submenus; a pick runs `onSelect` with the item's value.
    static func popUp(_ tree: [MenuTree], onSelect: @escaping (JSONValue) -> Void) {
        let target = ClosureMenu()
        let menu = NSMenu()
        menu.autoenablesItems = false
        target.add(tree, to: menu, onSelect: onSelect)
        withExtendedLifetime(target) {
            _ = menu.popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)
        }
    }

    private func add(_ nodes: [MenuTree], to menu: NSMenu, onSelect: @escaping (JSONValue) -> Void) {
        for node in nodes {
            let mi = NSMenuItem(title: node.title, action: nil, keyEquivalent: "")
            if node.children.isEmpty {
                if let value = node.value, node.enabled {
                    mi.action = #selector(run(_:))
                    mi.target = self
                    mi.tag = actions.count
                    actions.append { onSelect(value) }
                } else {
                    mi.isEnabled = false
                }
            } else {
                let sub = NSMenu(title: node.title)
                sub.autoenablesItems = false
                add(node.children, to: sub, onSelect: onSelect)
                mi.submenu = sub
            }
            menu.addItem(mi)
        }
    }
}

/// A text field that sends its value on Return or when it loses focus. Snapshots draw its text.
struct CommitField: View {
    var text: String
    var placeholder: String
    var monospaced = false
    /// Takes the keyboard when it appears ("Other…" swapped it in).
    var autofocus = false
    /// Items for arrows at the field's end, as a Dropdown has ("Other…" lists the models there).
    var options: [SettingsOption]? = nil
    var onPick: (JSONValue) -> Void = { _ in }
    /// Dots for a secret (an API key); snapshots draw only the placeholder.
    var secure = false
    /// Runs after Return, Escape, or when the field loses focus, saved or not.
    var onEnd: (() -> Void)? = nil
    var onCommit: (String) -> Void
    @State private var draft: String?
    @FocusState private var focused: Bool
    @Environment(\.snapshot) private var snapshot

    private var font: Font { monospaced ? .system(size: 13, design: .monospaced) : .system(size: 14) }

    var body: some View {
        HStack(spacing: 0) {
            if snapshot {
                Text(text.isEmpty || secure ? placeholder : text).font(font)
                    .foregroundStyle(text.isEmpty || secure ? Theme.secondary : Theme.text).lineLimit(1)
            } else if secure {
                SecureField(placeholder, text: Binding(get: { draft ?? text }, set: { draft = $0 }))
                    .textFieldStyle(.plain)
                    .font(font)
                    .foregroundStyle(Theme.text)
                    .focused($focused)
                    .onSubmit { commit(); onEnd?() }
                    .onChange(of: focused) { _, now in if !now { commit(); onEnd?() } }
            } else {
                TextField(placeholder, text: Binding(get: { draft ?? text }, set: { draft = $0 }))
                    .textFieldStyle(.plain)
                    .font(font)
                    .foregroundStyle(Theme.text)
                    .focused($focused)
                    .onSubmit { commit(); onEnd?() }
                    // Escape drops the edit, in fields that end ("Other…"): nothing is sent.
                    .onExitCommand(perform: onEnd.map { end in { draft = nil; end() } })
                    .onChange(of: focused) { _, now in if !now { commit(); onEnd?() } }
                    .onAppear { if autofocus { DispatchQueue.main.async { focused = true } } }
            }
            if let options {
                Spacer(minLength: 8)
                // A pick closes the field, dropping what was typed; a menu closed without one keeps it.
                Button { ClosureMenu.popUp(MenuTree.build(options), onSelect: onPick) } label: {
                    Image(systemName: "chevron.up.chevron.down").font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(Theme.text)
                        .frame(width: 20, height: 28)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Pick from the list")
            }
        }
        .padding(.horizontal, 14)
        .frame(maxWidth: 420, minHeight: 32, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Theme.fieldFill))
        .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
    }

    private func commit() {
        guard let draft else { return }
        self.draft = nil
        if draft != text { onCommit(draft) }
    }
}

struct NumberStepper: View {
    var value: Int
    var range: ClosedRange<Int>
    var step: Int
    var unit: String
    var onChange: (Int) -> Void

    var body: some View {
        HStack(spacing: 0) {
            stepButton("minus", to: value - step)
            Text(unit.isEmpty ? "\(value)" : "\(value) \(unit)")
                .font(.system(size: 14, weight: .medium)).foregroundStyle(Theme.text).monospacedDigit()
                .frame(minWidth: 72)
            stepButton("plus", to: value + step)
        }
        .frame(height: 32)
        .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Theme.fieldFill))
        .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
        .fixedSize()
    }

    private func stepButton(_ symbol: String, to next: Int) -> some View {
        Button { onChange(min(max(next, range.lowerBound), range.upperBound)) } label: {
            Image(systemName: symbol).font(.system(size: 11, weight: .semibold)).foregroundStyle(Theme.text)
                .frame(width: 32, height: 32).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!range.contains(next))
    }
}

/// The slider: the accent up to the value, a quiet track after it, a light knob, the value beside it.
struct ThresholdSlider: View {
    var value: Double
    var onChange: (Double) -> Void
    @State private var dragging: Double?

    static let width: CGFloat = 230

    var body: some View {
        let shown = dragging ?? value
        HStack(spacing: 22) {
            ZStack(alignment: .leading) {
                Capsule().fill(Theme.secondary.opacity(0.35)).frame(height: 6)
                Capsule().fill(Accent.gradient).frame(width: ThresholdSlider.width * shown, height: 6)
                Circle().fill(Color.white)
                    .overlay(Circle().strokeBorder(Accent.solid.color, lineWidth: 2))
                    .shadow(color: .black.opacity(0.25), radius: 2, y: 1)
                    .frame(width: 18, height: 18)
                    .offset(x: ThresholdSlider.width * shown - 9)
            }
            .frame(width: ThresholdSlider.width, height: 22)
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 0)
                .onChanged { g in dragging = SettingsOptions.snapThreshold(g.location.x / ThresholdSlider.width) }
                .onEnded { g in
                    let v = SettingsOptions.snapThreshold(g.location.x / ThresholdSlider.width)
                    dragging = nil
                    onChange(v)
                })
            Text(String(format: "%.2f", shown))
                .font(.system(size: 15, weight: .semibold)).foregroundStyle(Theme.text).monospacedDigit()
        }
        .accessibilityElement()
        .accessibilityValue(String(format: "%.2f", shown))
        .accessibilityAdjustableAction { dir in
            onChange(SettingsOptions.snapThreshold(value + (dir == .increment ? 0.05 : -0.05)))
        }
    }
}

/// Never-look-at chips, each removable, and "+ Add app".
struct AppChips: View {
    var ids: [String]
    var onAdd: () -> Void
    var onRemove: (String) -> Void

    var body: some View {
        FlowLayout(spacing: 10) {
            ForEach(ids, id: \.self) { id in
                HStack(spacing: 7) {
                    Text(Blackout.label(bundleId: id, appName: Blackout.names.name(id)))
                        .font(.system(size: 13)).foregroundStyle(Theme.text).fixedSize()
                    Button { onRemove(id) } label: {
                        Image(systemName: "xmark").font(.system(size: 9, weight: .semibold)).foregroundStyle(Theme.secondary)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Remove \(id)")
                }
                .padding(.horizontal, 14)
                .frame(height: 30)
                .background(Capsule().fill(Theme.fieldFill))
                .overlay(Capsule().strokeBorder(Theme.fieldBorder, lineWidth: 1))
                .help(id)
            }
            Button(action: onAdd) {
                Text("+ Add app").font(.system(size: 13)).foregroundStyle(Theme.secondary).fixedSize()
                    .padding(.horizontal, 14)
                    .frame(height: 30)
                    .overlay(Capsule().strokeBorder(Theme.secondary.opacity(0.6), style: StrokeStyle(lineWidth: 1, dash: [4, 3])))
                    .contentShape(Capsule())
            }
            .buttonStyle(.plain)
        }
        .frame(maxWidth: 440, alignment: .leading)
    }
}

/// Custom instructions: a multi-line editor with a Save button.
struct LongTextField: View {
    var text: String
    var onSave: (String) -> Void
    @State private var draft: String?
    @Environment(\.snapshot) private var snapshot

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Group {
                if snapshot {
                    Text(text.isEmpty ? "Say how you like things done. For example: sign emails \"Thanks, Dana\"." : text)
                        .font(.system(size: 13)).foregroundStyle(text.isEmpty ? Theme.secondary : Theme.text)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                } else {
                    TextEditor(text: Binding(get: { draft ?? text }, set: { draft = $0 }))
                        .font(.system(size: 13))
                        .foregroundStyle(Theme.text)
                        .scrollContentBackground(.hidden)
                }
            }
            .padding(12)
            .frame(maxWidth: 420, minHeight: 180)
            .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Theme.fieldFill))
            .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
            PillButton(title: "Save", fill: Theme.accentWash, ink: Theme.text, height: 30) {
                if let draft, draft != text { onSave(draft) }
                draft = nil
            }
            .disabled(draft == nil)
        }
    }
}

/// Settings › Latency: the core's p50/p95 per metric. A p95 over its target is red.
struct LatencyTable: View {
    var rows: [LatencyRow]
    static let over = Theme.error

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Latency").font(.system(size: 17, weight: .bold)).foregroundStyle(Theme.text).padding(.bottom, 6)
            Text("Timings from this Mac, updated as you use Wingsuit.")
                .font(.system(size: 13)).foregroundStyle(Theme.secondary).padding(.bottom, 20)
            if rows.isEmpty {
                Text("No timings yet.").font(.system(size: 13)).foregroundStyle(Theme.secondary)
            } else {
                Grid(alignment: .leading, horizontalSpacing: 28, verticalSpacing: 0) {
                    GridRow {
                        ForEach(["Metric", "Samples", "p50", "p95", "Target"], id: \.self) { h in
                            Text(h).font(.system(size: 12, weight: .semibold)).foregroundStyle(Theme.secondary)
                        }
                    }
                    .padding(.bottom, 10)
                    ForEach(Array(rows.enumerated()), id: \.offset) { _, r in
                        Rectangle().fill(Theme.fieldBorder).frame(height: 1).gridCellUnsizedAxes(.horizontal)
                        GridRow {
                            Text(LatencyText.metric(r.metric)).foregroundStyle(Theme.text)
                            Text("\(r.n)").foregroundStyle(Theme.secondary).monospacedDigit()
                            Text(LatencyText.ms(r.p50Ms)).foregroundStyle(Theme.text).monospacedDigit()
                            Text(LatencyText.ms(r.p95Ms))
                                .fontWeight(LatencyText.overTarget(r) ? .semibold : .regular)
                                .foregroundStyle(LatencyText.overTarget(r) ? LatencyTable.over : Theme.text)
                                .monospacedDigit()
                            Text(LatencyText.ms(r.targetMs)).foregroundStyle(Theme.secondary).monospacedDigit()
                        }
                        .font(.system(size: 13))
                        .padding(.vertical, 10)
                    }
                }
            }
        }
    }
}

/// Lays children out left to right, wrapping to new lines.
struct FlowLayout: Layout {
    var spacing: CGFloat = 8

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache _: inout ()) -> CGSize {
        let rows = arrange(width: proposal.width ?? .infinity, subviews: subviews)
        let width = rows.map { $0.width }.max() ?? 0
        let height = rows.reduce(0) { $0 + $1.height } + spacing * CGFloat(max(rows.count - 1, 0))
        return CGSize(width: width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache _: inout ()) {
        var y = bounds.minY
        for row in arrange(width: bounds.width, subviews: subviews) {
            var x = bounds.minX
            for i in row.items {
                let size = subviews[i].sizeThatFits(.unspecified)
                subviews[i].place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
                x += size.width + spacing
            }
            y += row.height + spacing
        }
    }

    private func arrange(width: CGFloat, subviews: Subviews) -> [(items: [Int], width: CGFloat, height: CGFloat)] {
        var rows: [(items: [Int], width: CGFloat, height: CGFloat)] = []
        var current: (items: [Int], width: CGFloat, height: CGFloat) = ([], 0, 0)
        for i in subviews.indices {
            let size = subviews[i].sizeThatFits(.unspecified)
            let next = current.items.isEmpty ? size.width : current.width + spacing + size.width
            if next > width, !current.items.isEmpty {
                rows.append(current)
                current = ([i], size.width, size.height)
            } else {
                current = (current.items + [i], next, max(current.height, size.height))
            }
        }
        if !current.items.isEmpty { rows.append(current) }
        return rows
    }
}
