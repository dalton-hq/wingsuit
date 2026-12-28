import AppKit
import SwiftUI

// The settings window (PDF page 5). Every control edits one key of the core's config.toml through
// `settings.set { key, value }` with the dotted key from wingsuit-core's `config::KEYS`; the core
// owns the file and answers with `settings.snapshot`. Controls are drawn in SwiftUI (accent checks,
// an accent-wash segmented control, an accent slider) on glass, so snapshots can render them too.

// MARK: - Controls and keys

/// One settable thing in the window. Exactly one control per config key.
enum SettingsControl: String, CaseIterable {
    case listenMode, microphone, speakConfirms, trainingLog
    case stt, endOfTurn, pickerEndpoint, pickerModel, quickEndpoint, quickModel, decideTimeout, ollamaURL
    case llmPlan, llmDeep, llmReason, localPlan, localDeep, localReason
    case alwaysAllowMouseKeyboard, sensitiveApps, captureOnlyLeased, blackout
    case localOnly
    case barCorner, barOrientation, cursorSpeed, markTtl, maxAgents, loopLimit
    case customInstructions
}

extension SettingsControl {
    /// Core config keys with no control. Consent, and the record that it was answered, are set
    /// through the core by the consent card, Setup and the Runs on switch (`ui.consent`): one control.
    /// The mail evals' address is a developer's, set in config.toml.
    static let coreOnlyKeys: Set<String> = [
        "privacy.cloud_consent",
        "privacy.cloud_consent_asked",
        "privacy.connected_provider_consent",
        "evals.mail_test_address",
        // Retained in config.toml for other builds. This build skips all timed prompts.
        "safety.countdown_ms",
        "safety.confirm_send",
        "safety.confirm_delete",
        "safety.confirm_pay",
        "safety.confirm_post",
        // Set with Think's model, from whether it sees.
        "models.llm_reason_sees",
        // Managed by Add a provider and Remove.
        "models.claude_enabled",
        // Set by the Backup row.
        "models.llm_backup",
    ]
}

/// The core config key a control edits (wingsuit-core `config::KEYS`).
func settingsKey(for control: SettingsControl) -> String {
    switch control {
    case .listenMode: return "general.listen_mode"
    case .microphone: return "general.microphone_uid"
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
    case .llmPlan: return "models.llm_plan"
    case .llmDeep: return "models.llm_deep"
    case .llmReason: return "models.llm_reason"
    case .localPlan: return "models.local_plan"
    case .localDeep: return "models.local_deep"
    // An empty saved tag preserves the link to Fast.
    case .localReason: return "models.local_reason"
    case .alwaysAllowMouseKeyboard: return "safety.always_allow_mouse_keyboard"
    case .captureOnlyLeased: return "safety.capture_only_leased"
    case .blackout: return "safety.blackout"
    case .sensitiveApps: return "safety.sensitive_apps"
    case .localOnly: return "privacy.local_only"
    case .barCorner: return "bar.corner"
    case .barOrientation: return "bar.orientation"
    case .cursorSpeed: return "bar.cursor_speed_ms"
    case .markTtl: return "bar.mark_ttl_ms"
    case .maxAgents: return "agents.max_agents"
    case .loopLimit: return "agents.loop_limit"
    case .customInstructions: return "instructions.custom"
    }
}

struct SettingsOption: Equatable {
    var label: String
    var value: JSONValue
    /// The submenus it sits in, outermost first ("OpenRouter", "google"). Empty: the top menu.
    var group: [String] = []
    /// False for a line that only says something.
    var enabled = true
}

/// How a control is drawn.
enum ControlKind: Equatable {
    /// A switch, for a setting that is simply on or off.
    case toggle
    /// A dropdown. A value that matches no option shows as itself.
    case choice([SettingsOption])
    case microphone
    case segments([SettingsOption])
    case text(placeholder: String, monospaced: Bool)
    case stepper(min: Int, max: Int, step: Int, unit: String)
    /// Bundle-id chips with "+ Add app".
    case apps
    case longText
    /// The provider switch (`privacy.local_only`): "On this Mac | Claude", then the status line or the
    /// consent prompt.
    case provider
    /// A slot's model on one provider: the provider's list and "Other…". The row shows it only while
    /// the switch is on that provider.
    case model(ModelSlot, Provider)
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
        case .microphone:
            return .microphone
        case .speakConfirms, .trainingLog, .alwaysAllowMouseKeyboard, .captureOnlyLeased:
            return .toggle
        case .localOnly:
            return .provider
        case .stt:
            return .choice(options([("Apple · on device", "apple"), ("Voxtral Realtime · on device", "voxtral")]))
        case .endOfTurn:
            return .choice(options([("Smart Turn v3 · on device", "smart_turn_v3")]))
        case .quickEndpoint:
            return kind(with: [:])
        case .llmPlan: return .model(.fast, .claude)
        case .llmDeep: return .model(.see, .claude)
        case .llmReason: return .model(.think, .claude)
        case .localPlan: return .model(.fast, .local)
        case .localDeep: return .model(.see, .local)
        case .localReason: return .model(.think, .local)
        case .barCorner:
            return .choice(options([("Bottom center", "bottom_center"), ("Bottom left", "bottom_left"),
                                    ("Bottom right", "bottom_right"), ("Top left", "top_left"),
                                    ("Top right", "top_right")]))
        case .barOrientation:
            return .segments(options([("Horizontal", "horizontal"), ("Vertical", "vertical")]))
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
        case .decideTimeout:
            return .stepper(min: 250, max: 10000, step: 250, unit: "ms")
        case .maxAgents:
            return .stepper(min: 1, max: 8, step: 1, unit: "")
        case .loopLimit:
            return .stepper(min: 1, max: 10, step: 1, unit: "")
        case .blackout, .sensitiveApps:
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
    /// The model slot a Model row is for.
    var slot: ModelSlot? = nil

    /// The controls drawn with these settings. A slot row holds both providers' models and shows the
    /// switch's; every other row shows all it has.
    func visible(_ values: [String: JSONValue]) -> [SettingsControl] {
        let shown = Provider.current(values)
        return controls.filter { c in
            guard case let .model(_, provider) = c.kind else { return true }
            return provider == shown
        }
    }

    /// A slot without a local model, such as Backup, explains why in the row.
    func note(_ values: [String: JSONValue]) -> String? {
        guard let slot, visible(values).isEmpty, Provider.current(values) == .local else { return nil }
        return slot.localNote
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

    /// Think shares Fast’s memory estimate unless it has its own model.
    func memory(_ values: [String: JSONValue], report: ModelsReport?) -> StatusLine? {
        // Only rows with a local model, while running on this Mac, show a fit line.
        guard Provider.current(values) == .local, let control = slot?.local,
              let name = values[settingsKey(for: control)]?.stringValue else { return nil }
        return ModelOptions.memoryLine(name, report: report)
    }
}

struct SettingsGroup: Equatable {
    var heading: String
    var rows: [SettingsRow]
    var kind: Kind = .rows
    /// Closed until its heading is clicked: knobs most people never need.
    var folded = false

    /// The slot rows that have an Ollama model on this Mac.
    var localModelRows: [SettingsRow] { rows.filter { $0.slot?.local != nil } }

    enum Kind: Equatable {
        /// Its rows, one under the other.
        case rows
        /// The provider switch, then on the cloud side one model for every job, the jobs folded
        /// under it; on this Mac the jobs' own rows.
        case model
        /// Claude and the connected providers, and Add a provider. Keys are not settings: they never
        /// reach the config or the snapshot.
        case providers
    }
}

private func row(_ title: String, _ subtitle: String, _ controls: SettingsControl...) -> SettingsRow {
    SettingsRow(title: title, subtitle: subtitle, controls: controls)
}

/// A slot's row: its cloud model, then its Ollama model, as it has them.
private func slotRow(_ slot: ModelSlot) -> SettingsRow {
    SettingsRow(title: slot.title, subtitle: slot.subtitle, controls: [slot.cloud, slot.local].compactMap { $0 },
                slot: slot)
}

/// The sidebar pages, in the PDF's order.
/// Sidebar destinations shared by menu actions and in-app warnings.
enum SettingsSection: String, CaseIterable {
    // Declaration order sets the order of pages in the sidebar.
    case general, voice, models, privacy, safety, bar, instructions, latency

    static let modelsAndSafety = SettingsSection.models

    var title: String {
        switch self {
        case .general: return "General"
        case .voice: return "Voice"
        case .models: return "Models"
        // Keep macOS access separate from action rules.
        case .privacy: return "Privacy"
        case .safety: return "Safety"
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
            ]
        case .voice:
            return [
                SettingsGroup(heading: "Voice", rows: [
                    row("Microphone", "Changes the input for Wingsuit only", .microphone),
                    row("Talk with ⌥ Space", "Hold to talk, tap to start and stop, or always listen", .listenMode),
                    row("Read answers aloud", "Speaks the answer when you ask a question", .speakConfirms),
                    row("Speech to text", "Streams words as you talk", .stt),
                    row("End of turn", "Knows a pause from a finish", .endOfTurn),
                ]),
            ]
        case .models:
            return [
                SettingsGroup(heading: "Model", rows: [
                    row("Runs on", "On this Mac uses Ollama. Cloud asks you first.", .localOnly),
                ] + ModelSlot.allCases.map(slotRow), kind: .model),
                SettingsGroup(heading: "Providers", rows: [], kind: .providers),
                SettingsGroup(heading: "Advanced", rows: [
                    row("Quick questions", "Always listening asks it whether words are for Wingsuit", .quickEndpoint),
                    row("Quick questions model", "What that server runs", .quickModel),
                    row("Picker server", "A /v1/systemone server on this Mac, such as Kev or Laya", .pickerEndpoint),
                    row("Picker model", "What the picker server runs", .pickerModel),
                    row("Picker timeout", "How long Wingsuit waits for its answer", .decideTimeout),
                    row("Ollama address", "Where local models run, on this Mac", .ollamaURL),
                ], folded: true),
            ]
        case .privacy:
            return [
                SettingsGroup(heading: "Screen privacy", rows: [
                    row("Only look at the window an agent is using", "Never the whole desktop", .captureOnlyLeased),
                    row("Never look at", "Blacked out on this Mac, before anything leaves it", .blackout),
                ]),
            ]
        case .safety:
            return [
                SettingsGroup(heading: "Actions", rows: [
                    row("Automatic approval", "Send, delete, pay and post run without a countdown."),
                    row("Always allow mouse and keyboard",
                        "Wingsuit can bring apps forward, click and type without asking. This may interrupt your work.",
                        .alwaysAllowMouseKeyboard),
                    row("Sensitive apps", "Wingsuit must be open to launch or act in these apps", .sensitiveApps),
                ]),
            ]
        case .bar:
            return [
                SettingsGroup(heading: "Bar and overlay", rows: [
                    row("Starting corner", "Where the pill starts. Drag it anywhere", .barCorner),
                    row("Pill layout", "Vertical fits along a side", .barOrientation),
                    row("Cursor speed", "How fast ghost cursors glide", .cursorSpeed),
                    row("Marks fade after", "Numbered choices stay until answered", .markTtl),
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

    /// Only cloud consent is shared with Models.
    static var privacyChoices: [SettingsRow] {
        models.rows.filter { $0.controls == [.localOnly] } + privacy.rows
    }
}

// MARK: - Pure helpers

enum SettingsOptions {
    static let kevEndpoint = "http://127.0.0.1:8080/v1/systemone"
    static let layaEndpoint = "http://127.0.0.1:8081/v1/systemone"
    /// The core's default `models.ollama_url`.
    static let ollamaURL = LocalPlan.endpoint

    /// "Kev · the picker's server · 127.0.0.1:8080": the quick-questions entry that reuses the picker.
    static func pickerServerLabel(_ endpoint: String) -> String {
        let url = URL(string: endpoint)
        let host = url?.host.map { h in url?.port.map { "\(h):\($0)" } ?? h } ?? endpoint
        return "Kev · the picker's server · \(host)"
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
        values["privacy.cloud_consent"]?.boolValue == true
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

/// The app lists (`safety.blackout`, `safety.sensitive_apps`): bundle ids.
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

/// Keep a missing choice visible without exposing a hardware UID or overwriting it on unplug.
struct MicrophoneMenu {
    let options: [SettingsOption]
    let label: String
    let hint: String?

    init(inputs: MicInputs, uid: String, failed: Bool) {
        let counts = Dictionary(grouping: inputs.devices, by: \.name)
        var seen: [String: Int] = [:]
        var choices = [SettingsOption(label: "System Default", value: .string(""))]
        for device in inputs.devices {
            var name = device.name
            if (counts[name]?.count ?? 0) > 1 {
                seen[name, default: 0] += 1
                name += " (\(seen[name, default: 0]))"
            }
            if device.id == inputs.defaultID { choices[0].label += " · \(name)" }
            choices.append(SettingsOption(label: name, value: .string(device.uid)))
        }
        let selected = choices.first { $0.value == .string(uid) }
        label = selected?.label ?? "Saved microphone unavailable"
        if selected == nil {
            choices.append(SettingsOption(label: label, value: .string(uid), enabled: false))
        }
        options = choices
        if inputs.devices.isEmpty && inputs.defaultID == nil {
            hint = "No microphone connected"
        } else if uid.isEmpty && inputs.defaultID == nil {
            hint = "No default input. Choose a microphone."
        } else if selected == nil || failed {
            hint = inputs.defaultID == nil ? "Choose an available microphone" : "Using \(choices[0].label)"
        } else {
            hint = nil
        }
    }
}

/// What the window shows: the core's settings, flattened to dotted keys, and the latency rows.
/// A change shows at once and goes to the core as `settings.set`.
final class SettingsModel: ObservableObject {
    let updater = AppUpdater(version: Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "Development build",
                             automatic: UserDefaults.standard.bool(forKey: "checkForUpdatesAutomatically"))
    @Published var inputs = MicInputs()
    @Published var failedInputUID: String?
    var microphone: MicrophoneMenu {
        let uid = value(.microphone)?.stringValue ?? ""
        return MicrophoneMenu(inputs: inputs, uid: uid, failed: uid == failedInputUID)
    }

    @Published var values: [String: JSONValue]
    @Published var latency: [LatencyRow]
    /// The page shown. Models and safety first, as on page 5; "Fix it" on a toast opens it too.
    @Published var section: SettingsSection = .models
    /// Samples use an inert checklist until the app supplies its live model.
    var permissions = SetupModel(state: SetupState())
    /// The row that led here from the panel or pill.
    @Published var permissionFocus: SetupItem?
    /// The core's latest `models.report`: whether Claude works, and what Ollama has.
    @Published var report: ModelsReport?
    /// The consent prompt under the provider switch, while open.
    @Published var prompt: ConsentPrompt?
    /// The model row whose menu was swapped for a text field ("Other…").
    @Published var editing: SettingsControl?
    /// Adding a provider: picking which, then pasting its key.
    @Published var adding: AddProvider?
    /// The folded groups opened by their heading, by heading. Kept while the window lives.
    @Published var unfolded: Set<String> = []
    /// The window is on screen (the window says so). Only then does the page ask the core anything.
    var visible = false
    var send: (ShellMsg) -> Void
    /// A second Add must wait until the first key appears in the account list.
    @Published private var accountRequest: UInt64 = 0
    /// An out-of-date list cannot tell whether a provider already owns a key.
    var updatingAccounts: Bool { (report?.id ?? 0) < accountRequest }

    /// The last `models.request` id; they rise from 1.
    private var lastRequest: UInt64 = 0
    /// The request "Use cloud" waits on: its answer, with Claude still off, means it didn't work.
    private var consentRequest: UInt64?
    /// Whether the core was there at the last snapshot. Without it, nothing will answer.
    private var connected = true
    /// A report's Claude answer depends on these settings, and its Ollama answer on the address.
    private static let claudeAsks = ["privacy.local_only", "privacy.cloud_consent", "models.claude_enabled"]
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

    /// Whether a group's rows show: always, unless it folds and hasn't been opened.
    func isOpen(_ g: SettingsGroup) -> Bool { !g.folded || unfolded.contains(g.heading) }

    /// A click on a folded group's heading.
    func toggleFold(_ g: SettingsGroup) {
        guard g.folded else { return }
        if unfolded.contains(g.heading) { unfolded.remove(g.heading) } else { unfolded.insert(g.heading) }
    }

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

    /// The cloud model a slot uses now.
    func current(_ slot: ModelSlot) -> String {
        if let key = slot.key { return values[key]?.stringValue ?? "" }
        return slot.cloud.flatMap { value($0)?.stringValue } ?? ""
    }

    /// The slot's best model among those the providers list, if any. The backup's comes from
    /// another provider than Fast's when one can, so one provider's outage can't stop both.
    func suggestion(_ slot: ModelSlot) -> ModelEntry? {
        let ranked = ModelCatalog.ranked(slot, ModelCatalog.entries(report: report), report: report)
        guard slot == .backup else { return ranked.first }
        let fast = providerName(of: current(.fast))
        return ranked.first { providerName(of: $0.id) != fast } ?? ranked.first
    }

    /// "openrouter" for "openrouter:google/gemini-3.5-flash"; "claude" for Claude's.
    private func providerName(of id: String) -> String {
        guard let colon = id.firstIndex(of: ":"), !id.hasPrefix("claude-") else { return "claude" }
        let vendor = String(id[..<colon].prefix { $0 != "#" })  // Provider name without the account suffix.
        // The API key and the sign-in both reach Anthropic, so they count as one provider.
        return vendor == "anthropic-api" ? "claude" : vendor
    }

    /// `id` for `slot`. Sees the screen never takes a model the list says can't see;
    /// Think saves whether its model sees, so a text-only one hands pictures to Sees the screen.
    func choose(_ slot: ModelSlot, _ id: String) {
        // A picker opened before removal can still send its cached selection.
        guard !updatingAccounts else { return }
        let sees = ModelCatalog.vision(id, report: report) ?? true
        if slot.needsVision, !sees { return }
        if let key = slot.key { setKey(key, .string(id)) }
        if let c = slot.cloud { set(c, .string(id)) }
        if slot == .think { setKey("models.llm_reason_sees", .bool(sees)) }
    }

    /// All three slots at their best suggestion.
    func pickForMe() {
        for slot in ModelSlot.allCases {
            if let best = suggestion(slot) { choose(slot, best.id) }
        }
    }

    /// A core key with no control of its own.
    private func setKey(_ key: String, _ v: JSONValue) {
        guard values[key] != v else { return }
        values[key] = v
        send(.settingsSet(key: key, value: v))
    }

    func startAdding() { adding = .choosing }
    func chooseToAdd(_ provider: String) { adding = .key(provider) }
    func cancelAdding() { adding = nil }

    /// Existing installations keep their sign-in until the user disconnects it.
    var claudeEnabled: Bool { values["models.claude_enabled"]?.boolValue ?? (report != nil) }

    /// An external sign-in can be removed without logging out of Terminal.
    func setClaude(_ enabled: Bool) {
        // Wait for a report that reflects the updated sign-in.
        accountRequest = lastRequest + 1
        setKey("models.claude_enabled", .bool(enabled))
        adding = nil
        requestModels()
    }

    /// Find a free name even when an account in the middle was removed.
    func defaultLabel(_ vendor: String) -> String {
        // Connected accounts of this provider only.
        let accounts = ProviderDirectory.connected(report).filter { $0.vendor == vendor }
        // The first suggestion follows the existing account count.
        var number = accounts.count + 1
        // User labels can already occupy a suggested number.
        while accounts.contains(where: { $0.account?.caseInsensitiveCompare("Account \(number)") == .orderedSame }) { number += 1 }
        return "Account \(number)"
    }

    /// Add uses a fresh id when the provider already has a key. Edit keeps the selected id.
    func connect(_ provider: String, _ typed: String, label: String = "") {
        let key = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        // True when the card edits a saved account instead of adding one.
        let editing = adding == .edit(provider)
        // A blank key is valid only for a rename.
        guard editing || !key.isEmpty else { return }
        // The provider's primary account row, if the core listed one.
        let primary = report?.provider(provider)
        // The plain id belongs to the primary key, including environment keys.
        let extra = !editing && (primary.map(ProviderKeys.hasKey) == true || primary?.managed == true)
        // The label can change without breaking saved model choices.
        let id = extra ? provider + "#" + UUID().uuidString.lowercased() : provider
        // Clearing the primary name restores the provider label.
        var name = label.trimmingCharacters(in: .whitespacesAndNewlines)
        // Every additional account needs a distinct name in the picker.
        if name.isEmpty && id.contains("#") { name = defaultLabel(String(id.prefix { $0 != "#" })) }
        // The next report must include this account before Add is offered again.
        accountRequest = lastRequest + 1
        // Never send a removal command for a label-only edit.
        if key.isEmpty {
            send(.keysRename(provider: id, label: name))
        } else {
            send(.keysSet(provider: id, key: key, label: name.isEmpty && !editing ? nil : name))
        }
        adding = nil
        requestModels()
    }

    /// Include Backup even though it has no local model control.
    func jobs(using account: String) -> [ModelSlot] {
        ModelSlot.allCases.filter { slot in
            let id = current(slot)
            // Claude ids have no account prefix; API-key ids start with the full account id.
            return account == "claude" ? id.hasPrefix("claude-") : id.hasPrefix(account + ":")
        }
    }

    /// Clear only affected choices so a later account never inherits those jobs.
    func removeKey(_ provider: String) {
        adding = nil
        // The core clears Claude's slots in the same settings save.
        if provider == "claude" {
            setClaude(false)
            return
        }
        accountRequest = lastRequest + 1
        // The core owns the saved slots, including changes made after this dialog opened.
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
                                   models: ModelJobs.models(values, provider: p))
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
        if let open = editing, !ModelSlot.allCases.contains(where: { $0.control(Provider.current(values)) == open }) {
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
        if visible, section == .models || section == .privacy,
           cameBack || Self.asks.contains(where: { askedWith[$0] != values[$0] }) {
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

    /// Models and Privacy refresh provider status when opened.
    func opened(at section: SettingsSection?) {
        visible = true
        show(section ?? self.section)
    }

    /// Closing Settings ends live checks and clears temporary edits.
    func closed() {
        visible = false
        // Stop polling even if the window keeps its last page alive.
        permissions.privacyVisible = false
        permissionFocus = nil
        editing = nil
        // Reopening starts without a half-finished provider form.
        adding = nil
    }

    /// Keep background checks tied to the selected page.
    func show(_ s: SettingsSection) {
        if s != section {
            editing = nil  // an "Other…" field closes with its page, as does adding a provider
            adding = nil
        }
        section = s
        // Poll only while the user can see the permission rows.
        permissions.privacyVisible = visible && s == .privacy
        // A later sidebar visit should start with the whole list.
        if s != .privacy { permissionFocus = nil }
        // The shared cloud switch needs provider status on both pages.
        if visible, s == .models || s == .privacy {
            // Privacy does not need to check local downloads.
            if s == .models { LocalModels.shared.checkAgain() }
            requestModels()
        }
    }

    /// The user picked a provider. The switch shows what the core saved, so nothing changes here
    /// until its snapshot: this only asks for the change, or opens the consent prompt. It is the one
    /// cloud control: this Mac withdraws consent (the core turns local only on and points nothing off
    /// the Mac), so the cloud asks again before anything leaves.
    func choose(_ p: Provider) {
        guard p != Provider.current(values) else {
            guard p == .local else { return }
            if prompt == .checking {
                // "Use cloud" is on its way and may still turn the cloud on: withdraw it after.
                consentRequest = nil
                send(.uiConsent(cloud: false))
            }
            prompt = nil  // back to this Mac: the prompt closes, unanswered
            return
        }
        switch p {
        case .local:
            prompt = nil
            send(.uiConsent(cloud: false))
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
            LocalModels.shared.checkAgain()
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
    /// Asks for an app, under the row's title.
    var pickApp: (String) -> String? = { _ in nil }
    @Environment(\.snapshot) private var snapshot

    private var section: SettingsSection { model.section }

    static let size = CGSize(width: 980, height: 680)
    static let sidebarWidth: CGFloat = 220
    static let titleColumn: CGFloat = 250

    /// Show the selected page beside the settings sidebar.
    var body: some View {
        HStack(spacing: 0) {
            sidebar
            Rectangle().fill(Theme.glassBorder).frame(width: 1)
            if snapshot {
                page.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            } else {
                ScrollView { page.frame(maxWidth: .infinity, alignment: .topLeading) }
                    // Reset the scroll position when a warning points to a different row.
                    .id(model.permissionFocus)
            }
        }
    }

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 9) {
                GlideMark().frame(width: 18, height: 18)
                Text("Wingsuit").font(.system(size: Ramp.body, weight: .semibold)).foregroundStyle(Theme.text)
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

    /// Choose a custom page or build the controls from the section's groups.
    @ViewBuilder private var page: some View {
        VStack(alignment: .leading, spacing: 0) {
            // Keep the system grants above Wingsuit's own preferences.
            if section == .privacy {
                PrivacyPage(model: model, setup: model.permissions, pickApp: pickApp)
            // Keep timing data in its own table.
            } else if section == .latency {
                LatencyTable(rows: model.latency)
            // Other pages use the standard grouped controls.
            } else {
                ForEach(Array(section.groups.enumerated()), id: \.offset) { i, group in
                    if i > 0 { Rectangle().fill(Theme.fieldBorder).frame(height: 1).padding(.vertical, 24) }
                    let open = model.isOpen(group)
                    if group.folded {
                        Button { model.toggleFold(group) } label: {
                            HStack(spacing: 8) {
                                Text(group.heading).font(.system(size: Ramp.title, weight: .semibold))
                                    .foregroundStyle(Theme.text)
                                Image(systemName: open ? "chevron.down" : "chevron.right")
                                    .font(.system(size: 11, weight: .semibold)).foregroundStyle(Theme.secondary)
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityValue(open ? "Expanded" : "Collapsed")
                        .padding(.bottom, open ? 16 : 0)
                    } else {
                        Text(group.heading).font(.system(size: Ramp.title, weight: .semibold)).foregroundStyle(Theme.text)
                            .padding(.bottom, 16)
                    }
                    if open {
                        switch group.kind {
                        // Keep Kev visible beside model choices even in cloud mode.
                        case .model:
                            KevCard().padding(.bottom, 12)
                            ModelGroupView(group: group, model: model, pickApp: pickApp)
                        case .providers:
                            ProvidersView(model: model)
                        case .rows:
                            VStack(alignment: .leading, spacing: 18) {
                                // Show setup beside the listening mode that depends on Kev.
                                if section == .voice { KevCard() }
                                ForEach(group.rows, id: \.title) { row in
                                    SettingsRowView(row: row, model: model, pickApp: pickApp)
                                }
                            }
                        }
                    }
                }
                if section == .general {
                    Rectangle().fill(Theme.fieldBorder).frame(height: 1).padding(.vertical, 24)
                    UpdateControls(updater: model.updater)
                }
            }
        }
        .padding(.horizontal, 44)
        .padding(.vertical, 36)
    }
}

/// Use Setup's cards for macOS and the original controls for Wingsuit choices.
private struct PrivacyPage: View {
    /// Saved app choices come from the core.
    @ObservedObject var model: SettingsModel
    /// macOS grants can change while the window is open.
    @ObservedObject var setup: SetupModel
    /// Relaunch must wait for active downloads.
    @ObservedObject var local = LocalModels.shared
    /// Kev also installs inside the running app.
    @ObservedObject var kev = KevModel.shared
    /// Use the same app chooser as Safety.
    var pickApp: (String) -> String?
    /// Deleting the notes about apps can't be undone, so it asks first.
    @State private var forgetting = false

    /// Keep the affected permission in view even in a small window.
    var body: some View {
        // Skip the background driver and optional cloud check.
        let grants: [SetupRow] = rows(setup.state).filter { SetupPanes.permissions[$0.item] != nil }
        // Count confirmed grants only.
        let enabled: Int = grants.filter { $0.dot == .green }.count
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("macOS permissions").font(.system(size: Ramp.title, weight: .semibold))
                Spacer()
                Text("\(enabled) of \(grants.count) enabled").foregroundStyle(Theme.secondary)
                PillButton.secondary(SetupCopy.checkAgain) { setup.refresh() }
            }
            Text("In System Settings → Privacy & Security, choose the permission and turn on Wingsuit.")
                .foregroundStyle(Theme.secondary).padding(.bottom, 6)
            // A direct link moves only the selected row to the top.
            ForEach(grants.sorted { $0.item == model.permissionFocus && $1.item != model.permissionFocus }, id: \.item) { row in
                SetupRowView(manage: {
                    // Granted permissions can only be changed in macOS.
                    if let pane = SetupPanes.permissions[row.item] { setup.perform(.openPane(pane)) }
                }, row: row, primary: row.item == model.permissionFocus, onEvent: setup.send)
                .overlay(RoundedRectangle(cornerRadius: 11).strokeBorder(
                    row.item == model.permissionFocus ? Theme.accentInk : Color.clear, lineWidth: 1))
            }
            // Give the user one restart after all grants are set.
            if relaunchOffered(setup.state) {
                HStack {
                    Text(local.downloading || kev.busy ? "Finish downloading before restarting." :
                         "After changing access, relaunch once to apply it.").foregroundStyle(Theme.secondary)
                    Spacer()
                    PillButton.secondary(SetupCopy.relaunch) { setup.send(.relaunchTapped) }
                        .disabled(local.downloading || kev.busy)
                }
            }
            Button("Choose a microphone or listening mode in Voice") { model.show(.voice) }
                .buttonStyle(.link).padding(.top, 4)
            Divider().padding(.vertical, 12)
            Text("Wingsuit privacy choices").font(.system(size: Ramp.title, weight: .semibold))
            // Reuse the exact controls so consent and app lists have one owner.
            VStack(alignment: .leading, spacing: 18) {
                ForEach(SettingsSection.privacyChoices, id: \.title) { row in
                    SettingsRowView(row: row, model: model, pickApp: pickApp)
                }
                HStack(alignment: .top, spacing: 16) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("App memory").font(.system(size: 13, weight: .semibold))
                        Text("Short notes about how apps and sites work, saved on this Mac.")
                            .foregroundStyle(Theme.secondary).fixedSize(horizontal: false, vertical: true)
                    }
                    .frame(width: SettingsView.titleColumn, alignment: .leading)
                    PillButton.secondary("Forget all…") { forgetting = true }
                }
            }.padding(.top, 6)
        }
        .alert("Forget all app notes?", isPresented: $forgetting) {
            Button("Cancel", role: .cancel) {}
            Button("Forget all", role: .destructive) { model.send(.memoryForget) }
        } message: {
            Text("Wingsuit will learn about your apps from the start.")
        }
        .font(.system(size: 12)).foregroundStyle(Theme.text)
    }
}

/// A title and subtitle on the left, the controls on the right.
struct SettingsRowView: View {
    var row: SettingsRow
    @ObservedObject var model: SettingsModel
    var pickApp: (String) -> String?

    /// Display the current choice beside the control that changes it.
    var body: some View {
        let shown = row.visible(model.values)
        let hint = row.controls == [.microphone] ? model.microphone.hint
            : row.hint(model.values, report: model.ollamaReport)
        HStack(alignment: .top, spacing: 16) {
            VStack(alignment: .leading, spacing: 2) {
                Text(row.title).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                Text(hint ?? row.subtitle).font(.system(size: 12))
                    .foregroundStyle(hint == nil ? Theme.secondary : Theme.amberInk)
                    .fixedSize(horizontal: false, vertical: true)
                // Show the fit check under the subtitle when the core sent one.
                if let memory = row.memory(model.values, report: model.ollamaReport) {
                    StatusLineView(line: memory) {}
                }
            }
            .frame(width: row.controls.isEmpty ? nil : SettingsView.titleColumn, alignment: .leading)
            HStack(spacing: shown.count > 1 ? 24 : 10) {
                ForEach(shown, id: \.self) { control in
                    SettingsControlView(control: control, model: model, pickApp: pickApp, title: row.title)
                }
                if let note = row.note(model.values) {
                    Text(note).font(.system(size: 13)).foregroundStyle(Theme.secondary)
                        .frame(minHeight: 32, alignment: .leading)
                }
                if row.controls == [.pickerEndpoint],
                   let chip = SettingsOptions.modelChip(model.value(.pickerModel)?.stringValue ?? "") {
                    // Distinguish the saved choice from a model suggestion.
                    Text("Selected · " + chip)
                        .font(.system(size: Ramp.footnote, weight: .semibold))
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
    var pickApp: (String) -> String?
    /// The row's title: what a switch is called to VoiceOver.
    var title = ""

    var body: some View {
        let value = model.value(control)
        switch control.kind(with: model.values) {
        case .toggle:
            SwitchToggle(label: title, isOn: value?.boolValue ?? false) {
                model.set(control, .bool(!(value?.boolValue ?? false)))
            }
        case let .choice(options):
            Dropdown(label: SettingsOptions.label(for: value, in: options), options: options) { model.set(control, $0) }
        case .microphone:
            let menu = model.microphone
            Dropdown(label: menu.label, options: menu.options, selected: value ?? .string("")) { model.set(control, $0) }
                .accessibilityLabel(title)
                .accessibilityValue(menu.label)
                .help(menu.label)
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
        case .apps:
            let ids = value?.arrayValue?.compactMap(\.stringValue) ?? []
            AppChips(ids: ids,
                     onAdd: {
                         if let id = pickApp(title) {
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
        case let .model(slot, provider):
            ModelPicker(control: control, slot: slot, provider: provider, model: model)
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
                // Keep downloads next to the Ollama status so they use the selected jobs.
                if current == .local { OllamaDownloadControls() }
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
                Text(prompt.text).font(.system(size: Ramp.footnote))
                    .foregroundStyle(prompt == .failed || prompt == .away ? Theme.amberInk : Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !prompt.buttons.isEmpty {
                HStack(spacing: 8) {
                    ForEach(prompt.buttons, id: \.self) { b in
                        // Neither answer to the privacy question is pushed: all secondary.
                        PillButton.secondary(b.title) { press(b) }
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

/// A title and subtitle (or a status line) on the left, anything on the right, as rows have.
struct LabeledRow<Content: View>: View {
    var title: String
    /// A provider's mark before the title: its name and label.
    var mark: (name: String, label: String)? = nil
    var subtitle: String? = nil
    var status: StatusLine? = nil
    var checkAgain: () -> Void = {}
    @ViewBuilder var content: Content

    var body: some View {
        HStack(alignment: .top, spacing: 16) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 8) {
                    if let mark { ProviderMark(name: mark.name, label: mark.label, size: 20) }
                    Text(title).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                }
                if let subtitle {
                    Text(subtitle).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let status { StatusLineView(line: status, checkAgain: checkAgain) }
            }
            .frame(width: SettingsView.titleColumn, alignment: .leading)
            content.frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

/// The Model group. The switch first. In the cloud, the three models Wingsuit picks between, each
/// with its best suggestion, and Pick for me to take all three. On this Mac, the jobs' own rows.
struct ModelGroupView: View {
    var group: SettingsGroup
    @ObservedObject var model: SettingsModel
    var pickApp: (String) -> String?

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            if let first = group.rows.first { SettingsRowView(row: first, model: model, pickApp: pickApp) }
            if Provider.current(model.values) == .claude {
                ForEach(ModelSlot.allCases, id: \.self) { slot in slotRow(slot) }
                    .disabled(model.updatingAccounts)
                LabeledRow(title: "") {
                    HStack(spacing: 10) {
                        PillButton.secondary("Pick for me") { model.pickForMe() }
                            .disabled(model.updatingAccounts)
                        Text("The best of each from the models your providers list")
                            .font(.system(size: 12)).foregroundStyle(Theme.secondary)
                    }
                }
            } else {
                // Fast, Think and Sees the screen each pick from the same Ollama list.
                ForEach(group.localModelRows, id: \.title) {
                    SettingsRowView(row: $0, model: model, pickApp: pickApp)
                }
            }
        }
    }

    /// Show the saved model and any suggested alternative for this role.
    private func slotRow(_ slot: ModelSlot) -> some View {
        let current = model.current(slot)
        let best = model.suggestion(slot)
        return LabeledRow(title: slot.title, subtitle: slot.subtitle) {
            VStack(alignment: .leading, spacing: 6) {
                ModelButton(label: ModelCatalog.title(current, report: model.report), current: current, slot: slot,
                            model: model) { model.choose(slot, $0) }
                // Avoid suggesting the model the user already selected.
                if let best, best.id != current {
                    Button { model.choose(slot, best.id) } label: {
                        // Look up the model label so users can compare it with the current choice.
                        let title = ModelCatalog.title(best.id, report: model.report)
                        Text("Suggested: \(Text(title).foregroundStyle(Theme.accentInk))")
                            .foregroundStyle(Theme.secondary)
                            .font(.system(size: 12))
                            .lineLimit(1)
                    }
                    .buttonStyle(.plain)
                    .help("Use it for \(slot.title)")
                }
            }
        }
    }
}

/// A model's button: the model's name with its provider, opening the list to pick from.
struct ModelButton: View {
    var label: String
    var current: String
    var slot: ModelSlot
    @ObservedObject var model: SettingsModel
    var onPick: (String) -> Void
    @State private var open = false

    var body: some View {
        Button { open.toggle() } label: {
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
        .help(label)
        .popover(isPresented: $open, arrowEdge: .bottom) {
            ModelBrowserView(model: model, current: current, slot: slot) { id in
                open = false
                onPick(id)
            }
        }
    }
}

/// Every model you can use, to search: suggestions first, then each provider's, each line saying
/// whose it is and what it's good for. An id typed in full can be used as it is.
struct ModelBrowserView: View {
    @ObservedObject var model: SettingsModel
    var current: String
    var slot: ModelSlot
    var query = ""
    var onPick: (String) -> Void
    @State private var typed: String?
    @FocusState private var focused: Bool
    @Environment(\.snapshot) private var snapshot

    static let size = CGSize(width: 440, height: 480)

    init(model: SettingsModel, current: String, slot: ModelSlot, query: String = "",
         onPick: @escaping (String) -> Void) {
        self.model = model
        self.current = current
        self.slot = slot
        self.query = query
        self.onPick = onPick
    }

    private var text: String { typed ?? query }

    var body: some View {
        let entries = ModelCatalog.entries(report: model.report)
        let sections = ModelCatalog.sections(entries, query: text, slot: slot, report: model.report)
        let raw = ModelCatalog.typed(text, entries: entries, report: model.report, slot: slot)
        let more = ProviderDirectory.addable(model.report).filter { $0.state == .noKey }.count
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass").font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(Theme.secondary)
                if snapshot {
                    Text(text.isEmpty ? "Search \(entries.count) models" : text).font(.system(size: 13))
                        .foregroundStyle(text.isEmpty ? Theme.secondary : Theme.text)
                    Spacer(minLength: 0)
                } else {
                    TextField("Search \(entries.count) models", text: Binding(get: { text }, set: { typed = $0 }))
                        .textFieldStyle(.plain)
                        .font(.system(size: 13))
                        .focused($focused)
                        .onSubmit {
                            if let raw { onPick(raw) } else if let first = sections.first?.entries.first { onPick(first.id) }
                        }
                        .onAppear { DispatchQueue.main.async { focused = true } }
                }
            }
            .padding(.horizontal, 12)
            .frame(height: 34)
            .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Theme.fieldFill))
            .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
            .padding(12)
            Rectangle().fill(Theme.fieldBorder).frame(height: 1)
            if snapshot {
                // The list can be taller than the card: pinned to the top, cut at the bottom.
                Color.clear.overlay(alignment: .top) { list(sections, raw: raw) }.clipped()
            } else {
                ScrollView { list(sections, raw: raw) }
            }
            if more > 0 {
                Rectangle().fill(Theme.fieldBorder).frame(height: 1)
                Text("More models: connect \(more == 1 ? "another provider" : "one of \(more) more providers") under Providers")
                    .font(.system(size: Ramp.footnote)).foregroundStyle(Theme.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 14).padding(.vertical, 9)
            }
        }
        .frame(width: Self.size.width, height: Self.size.height)
    }

    private func list(_ sections: [(title: String, entries: [ModelEntry])], raw: String?) -> some View {
        LazyVStack(alignment: .leading, spacing: 1) {
            if let raw {
                line(title: "Use \(raw)", detail: "As typed", selected: false) { onPick(raw) }
            }
            ForEach(sections, id: \.title) { section in
                Text(section.title).font(.system(size: 11, weight: .semibold)).foregroundStyle(Theme.secondary)
                    .padding(.horizontal, 10).padding(.top, 10).padding(.bottom, 3)
                // A suggestion is also under its provider: each line's identity is its section's too.
                ForEach(section.entries.map { (key: section.title + "\u{0}" + $0.id, entry: $0) }, id: \.key) { item in
                    line(title: item.entry.name, detail: item.entry.detail, selected: item.entry.id == current,
                         mark: (item.entry.providerName, item.entry.provider)) {
                        onPick(item.entry.id)
                    }
                }
            }
            if sections.isEmpty, raw == nil {
                Text("No model matches “\(text.trimmingCharacters(in: .whitespaces))”. Type a full id, like openrouter:vendor/model, to use one that isn't listed.")
                    .font(.system(size: 12)).foregroundStyle(Theme.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(14)
            }
        }
        .padding(8)
    }

    private func line(title: String, detail: String, selected: Bool, mark: (String, String)? = nil,
                      pick: @escaping () -> Void) -> some View {
        Button(action: pick) {
            HStack(spacing: 10) {
                if let mark { ProviderMark(name: mark.0, label: mark.1, size: 24) }
                VStack(alignment: .leading, spacing: 1) {
                    Text(title).font(.system(size: 13, weight: selected ? .semibold : .regular))
                        .foregroundStyle(Theme.text).lineLimit(1)
                    Text(detail).font(.system(size: Ramp.caption)).foregroundStyle(Theme.secondary).lineLimit(1)
                }
                Spacer(minLength: 0)
                if selected {
                    Image(systemName: "checkmark").font(.system(size: 11, weight: .bold)).foregroundStyle(Theme.accentInk)
                }
            }
            .padding(.horizontal, 10).padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 7, style: .continuous).fill(selected ? Theme.accentWash : .clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(HoverButtonStyle(radius: 7))
    }
}

/// A provider's mark on a small white tile, or its initial for one without a mark.
struct ProviderMark: View {
    var name: String
    var label: String
    var size: CGFloat = 22

    var body: some View {
        RoundedRectangle(cornerRadius: size * 0.27, style: .continuous)
            .fill(Color.white)
            .overlay(RoundedRectangle(cornerRadius: size * 0.27, style: .continuous)
                .strokeBorder(Color.black.opacity(0.1), lineWidth: 0.5))
            .overlay {
                if let image = ProviderIcon.image(name) {
                    Image(nsImage: image).resizable().interpolation(.high).scaledToFit()
                        .padding(size * 0.18)
                } else {
                    Text(String(label.prefix(1))).font(.system(size: size * 0.5, weight: .bold))
                        .foregroundStyle(Color.black.opacity(0.7))
                }
            }
            .frame(width: size, height: size)
    }
}

/// Each account owns its status and actions, while the chooser lists each provider once.
struct ProvidersView: View {
    @ObservedObject var model: SettingsModel
    /// Keep the selected id while the confirmation is open, even across a report refresh.
    @State private var removal: CloudProvider?

    /// The external Claude login is independent of saved Claude API accounts.
    private let claude = CloudProvider(name: "claude", label: "Claude", keysURL: "", state: .noKey, models: [])

    /// Present the account list and the selected edit or connection card.
    var body: some View {
        let cloudOn = Provider.current(model.values) == .claude
        // Only the external login is limited to one connection.
        let addable = (model.claudeEnabled ? [] : [claude]) + ProviderDirectory.addable(model.report)
        VStack(alignment: .leading, spacing: 18) {
            // The login stays disconnected across refreshes and restarts.
            if model.claudeEnabled {
                LabeledRow(title: "Claude", mark: ("claude", "Claude"), status: ProviderKeys.claude(model.report?.claude, cloudOn: cloudOn),
                           checkAgain: { model.press(.checkAgain) }) {
                    QuietButton(title: "Remove") { removal = claude }
                }
            }
            // Account ids, unlike labels, survive renames.
            ForEach(ProviderDirectory.connected(model.report), id: \.name) { p in
                LabeledRow(title: p.title, mark: (p.vendor, p.label), status: ProviderKeys.status(p), checkAgain: { model.press(.checkAgain) }) {
                    HStack(spacing: 8) {
                        // Keys stay offline until cloud consent.
                        if p.state == .unchecked, !cloudOn {
                            PillButton.secondary("Turn on Cloud") { model.choose(.claude) }
                        }
                        // A file edit cannot change an environment variable.
                        if p.managed == true {
                            Text("From environment").font(.system(size: 12)).foregroundStyle(Theme.secondary)
                        // Saved accounts can be renamed without replacing their keys.
                        } else {
                            PillButton.secondary("Edit") { model.adding = .edit(p.name) }
                                .help("Rename this account or replace its key")
                            QuietButton(title: "Remove") { removal = p }
                        }
                    }
                }
                // Edit beside the selected account even when several share one provider.
                if model.adding == .edit(p.name) { KeyCard(provider: p, model: model).id(p.name) }
            }
            // Only one card may hold a typed secret at a time.
            switch model.adding {
            // Keep connected providers in the directory for additional keys.
            case .choosing:
                ProviderChooser(providers: addable, model: model)
            // A chosen tile supplies the provider's label and key URL.
            case let .key(name):
                // Adding a provider never opens an existing account for editing.
                if let p = addable.first(where: { $0.name == name }) {
                    KeyCard(provider: p, model: model).id(name)
                }
            // Edit lives beside its account and leaves the Add action available.
            case nil, .edit:
                // Wait for the core's catalog before offering a key form.
                if model.report != nil && !model.updatingAccounts {
                    AddButton(title: "Add a provider") { model.startAdding() }
                } else {
                    Text("Checking which providers are connected…").font(.system(size: 13)).foregroundStyle(Theme.secondary)
                }
            }
        }
        // Wait for saved labels and removals before offering another edit.
        .disabled(model.updatingAccounts)
        .alert("Remove \(removal?.title ?? "account")?", isPresented: Binding(
            get: { removal != nil }, set: { showing in
                // Dismissal must not leave a previously selected account armed for removal.
                if !showing { removal = nil }
            }
        ), presenting: removal) { account in
            Button("Cancel", role: .cancel) {}
            Button("Remove", role: .destructive) { model.removeKey(account.name) }
        } message: { account in
            // The job names that lose their model when this account goes.
            let jobs = model.jobs(using: account.name).map(\.title).joined(separator: ", ")
            // Claude keeps the Terminal login; API-key accounts lose their saved key.
            let action = account.name == "claude" ? "This won’t change your Terminal login." : "This deletes the saved key from Wingsuit."
            Text(jobs.isEmpty ? action : "\(action)\n\n\(jobs) will be cleared. Choose replacement models in Settings.")
        }
    }
}

/// The providers you can add, each with a line on what it offers.
struct ProviderChooser: View {
    var providers: [CloudProvider]
    @ObservedObject var model: SettingsModel

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Add a provider").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                Spacer()
                Button("Cancel") { model.cancelAdding() }.buttonStyle(.plain)
                    .font(.system(size: Ramp.body)).foregroundStyle(Theme.accentInk)
            }
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 8, alignment: .top), count: 3),
                      alignment: .leading, spacing: 8) {
                ForEach(providers, id: \.name) { p in
                    Button {
                        // Connecting Claude needs no pasted secret.
                        if p.name == "claude" { model.setClaude(true) }
                        // API-key providers share the same connection form.
                        else { model.chooseToAdd(p.name) }
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 7) {
                                ProviderMark(name: p.name, label: p.label, size: 18)
                                Text(p.label).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                            }
                            Text(ProviderKeys.hasKey(p) ? "Add another account" : ProviderDirectory.blurb(p.name)).font(.system(size: Ramp.caption)).foregroundStyle(Theme.secondary)
                                .lineLimit(2).fixedSize(horizontal: false, vertical: true)
                        }
                        .padding(.horizontal, 11).padding(.vertical, 9)
                        .frame(maxWidth: .infinity, minHeight: 58, alignment: .topLeading)
                        .background(RoundedRectangle(cornerRadius: 9, style: .continuous).fill(Theme.fieldFill))
                        .overlay(RoundedRectangle(cornerRadius: 9, style: .continuous)
                            .strokeBorder(Theme.fieldBorder, lineWidth: 1))
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(HoverButtonStyle(radius: 9))
                }
            }
        }
        .padding(14)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Theme.fieldFill.opacity(0.5)))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
    }
}

/// Connect or edit an account without ever loading the saved key into the UI.
struct KeyCard: View {
    var provider: CloudProvider
    @ObservedObject var model: SettingsModel
    /// A nil draft shows the saved label until the user edits it.
    @State private var draft: String?
    @State private var key = ""
    @FocusState private var focused: Bool
    @Environment(\.snapshot) private var snapshot

    /// A blank secret keeps the current key when renaming.
    var body: some View {
        // True when this card edits a saved account.
        let replacing = model.adding == .edit(provider.name)
        // The name field's text: the user's draft, else the saved name when editing.
        let name = draft ?? (replacing ? provider.account ?? "" : "")
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        // A second account shows the name Wingsuit will use if the field stays empty.
        let placeholder = replacing || !ProviderKeys.hasKey(provider) ? "Account name (optional)" : "Account name (optional) · " + model.defaultLabel(provider.vendor)
        // Duplicate labels would make the same model impossible to distinguish in search.
        let duplicate = !trimmed.isEmpty && ProviderDirectory.connected(model.report).contains {
            $0.vendor == provider.vendor && (!replacing || $0.name != provider.name)
                && $0.account?.caseInsensitiveCompare(trimmed) == .orderedSame
        }
        // Do not offer Save for an unchanged account.
        let renamed = replacing && trimmed != (provider.account ?? "")
        let canSave = !duplicate && (renamed || !key.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        let submit = {
            // Return and the button must enforce the same rules.
            guard canSave else { return }
            model.connect(provider.name, key, label: name)
            // Do not keep the secret in the field after it is sent.
            key = ""
        }
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 10) {
                ProviderMark(name: provider.vendor, label: provider.label, size: 30)
                VStack(alignment: .leading, spacing: 2) {
                    Text(replacing ? "Edit \(provider.title)" : "Connect \(provider.label)")
                        .font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                    Text(ProviderDirectory.blurb(provider.vendor)).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                }
                Spacer()
                Button("Cancel") { model.cancelAdding() }.buttonStyle(.plain)
                    .font(.system(size: Ramp.body)).foregroundStyle(Theme.accentInk)
            }
            TextField(placeholder, text: Binding(get: { name }, set: { draft = $0 }))
                .accessibilityLabel("Account name")
                .onSubmit(submit)
                .textFieldStyle(.plain)
                .font(.system(size: 13)).foregroundStyle(Theme.text)
                .padding(.horizontal, 12)
                .frame(height: 32)
                .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Theme.fieldFill))
                .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
            // Distinct names keep model choices clear within each provider.
            if duplicate {
                Text("Choose a different account name.").font(.system(size: 12)).foregroundStyle(Theme.secondary)
            }
            HStack(spacing: 8) {
                Group {
                    if snapshot {
                        Text("Paste your \(provider.label) key").foregroundStyle(Theme.secondary)
                    } else {
                        SecureField(replacing ? "Leave blank to keep your key" : "Paste your \(provider.label) key", text: $key)
                            .textFieldStyle(.plain)
                            .foregroundStyle(Theme.text)
                            .focused($focused)
                            .onSubmit(submit)
                            .onAppear { DispatchQueue.main.async { focused = true } }
                    }
                }
                .font(.system(size: 13))
                .padding(.horizontal, 12)
                .frame(maxWidth: .infinity, minHeight: 32, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Theme.fieldFill))
                .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
                PillButton.primary(replacing ? "Save" : "Connect", height: 32, action: submit)
                    .disabled(!canSave).opacity(canSave ? 1 : 0.55)
            }
            HStack(spacing: 4) {
                if let url = URL(string: provider.keysURL) {
                    // Opens the provider's page in the browser, on this click only.
                    Button { NSWorkspace.shared.open(url) } label: {
                        Text("Get a key ↗").font(.system(size: 12)).foregroundStyle(Theme.accentInk)
                    }
                    .buttonStyle(.plain)
                    .help(provider.keysURL)
                    Text("·").font(.system(size: 12)).foregroundStyle(Theme.secondary)
                }
                Text("Kept in a private file on this Mac, never shown again")
                    .font(.system(size: 12)).foregroundStyle(Theme.secondary)
            }
        }
        .padding(14)
        .frame(maxWidth: 560, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Theme.fieldFill.opacity(0.5)))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
    }
}

/// A slot's model. In the cloud, the model list to search. On this Mac, a menu of Ollama's models and
/// "Other…", which swaps the menu for a text field holding the current id. The core checks what is
/// typed, as for any setting. The full id shows on hover.
struct ModelPicker: View {
    var control: SettingsControl
    var slot: ModelSlot
    var provider: Provider
    @ObservedObject var model: SettingsModel

    /// The menu's items: the provider's models, and "Other…" while the menu shows. An open field
    /// keeps the menu's arrows with only the models, so a pick there leads back.
    static func menu(_ models: [SettingsOption], editing: Bool) -> [SettingsOption] {
        editing ? models : models + [SettingsOption(label: ModelOptions.other, value: .null)]
    }

    var body: some View {
        let current = model.value(control)?.stringValue ?? ""
        if provider == .claude {
            ModelButton(label: ModelCatalog.title(current, report: model.report), current: current, slot: slot,
                        model: model) {
                model.set(control, .string($0))
            }
        } else {
            let options = ModelOptions.ollama(slot, current: current, report: model.ollamaReport)
            if model.editing == control {
                CommitField(text: current, placeholder: "an Ollama model",
                            autofocus: true,
                            options: Self.menu(options, editing: true),
                            onPick: { model.pick(control, $0) },
                            onEnd: { if model.editing == control { model.editing = nil } }) {
                    model.setTyped(control, $0)
                }
            } else {
                // A bare saved name selects its installed tag, such as `:latest`.
                let installed = ModelOptions.model(current, in: model.ollamaReport)
                // An unset Think reads as following Fast.
                let saved = installed.map { JSONValue.string($0.name) } ?? model.value(control) ?? (slot == .think ? .string("") : nil)
                Dropdown(label: SettingsOptions.label(for: saved, in: options),
                         options: Self.menu(options, editing: false), selected: saved) { model.pick(control, $0) }
                    .help(current)
            }
        }
    }
}

// MARK: - Drawn controls

/// A switch like the system's: a 32 x 18 track, the accent when on, a white knob that slides.
/// VoiceOver reads it as a toggle with its row's title; Space and a click flip it.
struct SwitchToggle: View {
    var label: String
    var isOn: Bool
    var enabled = true
    var toggle: () -> Void

    static let track = CGSize(width: 32, height: 18)
    static let knob: CGFloat = 14
    static let inset: CGFloat = 2

    /// The knob's left edge inside the track.
    static func knobX(isOn: Bool) -> CGFloat {
        isOn ? track.width - knob - inset : inset
    }

    static func accessibilityValue(isOn: Bool) -> String { isOn ? "On" : "Off" }

    var body: some View {
        Button(action: toggle) {
            ZStack(alignment: .topLeading) {
                Capsule().fill(isOn ? Theme.accentInk : Theme.secondary.opacity(0.28))
                Circle().fill(Color.white)
                    .shadow(color: .black.opacity(0.2), radius: 1, y: 0.5)
                    .frame(width: SwitchToggle.knob, height: SwitchToggle.knob)
                    .offset(x: SwitchToggle.knobX(isOn: isOn), y: SwitchToggle.inset)
            }
            .frame(width: SwitchToggle.track.width, height: SwitchToggle.track.height)
            .animation(.easeOut(duration: 0.15), value: isOn)
            .frame(minHeight: 28)  // the row's control height, so it lines up with the title
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.6)
        .accessibilityLabel(label)
        .accessibilityValue(SwitchToggle.accessibilityValue(isOn: isOn))
        .accessibilityAddTraits(.isToggle)
    }
}

/// Add something to a list: a 28 pt field-filled capsule with a plus.
struct AddButton: View {
    var title: String
    var action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Image(systemName: "plus").font(.system(size: 10, weight: .semibold))
                Text(title).font(.system(size: 13, weight: .medium)).fixedSize()
            }
            .foregroundStyle(Theme.text)
            .padding(.leading, 11)
            .padding(.trailing, 13)
            .frame(height: 28)
            .background(Capsule().fill(Theme.fieldFill))
            .overlay(Capsule().strokeBorder(Theme.fieldBorder, lineWidth: 1))
            .contentShape(Capsule())
        }
        .buttonStyle(HoverButtonStyle(radius: 14))
    }
}

struct Segmented: View {
    var options: [SettingsOption]
    var selected: JSONValue?
    var onSelect: (JSONValue) -> Void

    var body: some View {
        HStack(spacing: 0) {
            ForEach(Array(options.enumerated()), id: \.offset) { _, option in
                let on = option.value == selected
                Button { onSelect(option.value) } label: {
                    // One weight for every segment, so a selection never shifts the widths.
                    Text(option.label)
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(on ? Theme.text : Theme.secondary)
                        .fixedSize()
                        .padding(.horizontal, 12)
                        .frame(minWidth: 52, maxHeight: .infinity)
                        .background {
                            if on {
                                RoundedRectangle(cornerRadius: 6, style: .continuous).fill(Theme.thumbFill)
                                    .shadow(color: .black.opacity(0.10), radius: 1, y: 0.5)
                            }
                        }
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
        .padding(2)
        .frame(height: 32)
        .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Theme.fieldFill))
        .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Theme.fieldBorder, lineWidth: 1))
        .fixedSize()
    }
}

/// A field-shaped dropdown. A click opens an AppKit menu of the options at the pointer.
struct Dropdown: View {
    var label: String
    var options: [SettingsOption]
    var selected: JSONValue? = nil
    var onSelect: (JSONValue) -> Void

    var body: some View {
        Button {
            ClosureMenu.popUp(MenuTree.build(options), selected: selected, onSelect: onSelect)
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
    static func popUp(_ tree: [MenuTree], selected: JSONValue? = nil, onSelect: @escaping (JSONValue) -> Void) {
        let target = ClosureMenu()
        let menu = NSMenu()
        menu.autoenablesItems = false
        target.add(tree, to: menu, selected: selected, onSelect: onSelect)
        withExtendedLifetime(target) {
            _ = menu.popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)
        }
    }

    private func add(_ nodes: [MenuTree], to menu: NSMenu, selected: JSONValue?, onSelect: @escaping (JSONValue) -> Void) {
        for node in nodes {
            let mi = NSMenuItem(title: node.title, action: nil, keyEquivalent: "")
            if node.children.isEmpty {
                if let selected, node.value == selected { mi.state = .on }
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
                add(node.children, to: sub, selected: selected, onSelect: onSelect)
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

    private var font: Font { .system(size: Ramp.body, design: monospaced ? .monospaced : .default) }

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
                .font(.system(size: Ramp.body, weight: .medium)).foregroundStyle(Theme.text).monospacedDigit()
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

/// An app list's chips, each removable, and Add app.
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
                .padding(.leading, 12)
                .padding(.trailing, 10)
                .frame(height: 28)
                .background(Capsule().fill(Theme.fieldFill))
                .overlay(Capsule().strokeBorder(Theme.fieldBorder, lineWidth: 1))
                .help(id)
            }
            AddButton(title: "Add app", action: onAdd)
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
            PillButton.primary("Save") {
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
    static let over = Theme.errorInk

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Latency").font(.system(size: Ramp.title, weight: .semibold)).foregroundStyle(Theme.text).padding(.bottom, 6)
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
