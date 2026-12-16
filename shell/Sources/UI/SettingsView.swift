import AppKit
import SwiftUI

// The settings window (PDF page 5). Every control edits one key of the core's config.toml through
// `settings.set { key, value }` with the dotted key from wingsuit-core's `config::KEYS`; the core
// owns the file and answers with `settings.snapshot`. Controls are drawn in SwiftUI (accent checks,
// an accent-wash segmented control, an accent slider) on glass, so snapshots can render them too.
// Shell-only settings (`ShellSetting`, such as Show the dock) live in the shell's UserDefaults.

// MARK: - Controls and keys

/// One settable thing in the window. Exactly one control per config key.
enum SettingsControl: String, CaseIterable {
    case listenMode, speakConfirms, trainingLog
    case stt, endOfTurn, pickerEndpoint, pickerModel, quickEndpoint, quickModel, decideTimeout, ollamaURL
    case llmCompose, llmPlan, llmDeep, localCompose, localPlan, localDeep
    case safeThreshold, stateThreshold, askThreshold, riskyScore, countdown
    case confirmSend, confirmDelete, confirmPay, confirmPost, captureOnlyLeased, blackout
    case localOnly, cloudConsent
    case barCorner, cursorSpeed, markTtl, maxAgents, loopLimit
    case mailTestAddress, customInstructions
}

extension SettingsControl {
    /// Core config keys with no control. `privacy.cloud_consent_asked` records that the consent
    /// question was answered; the consent card, Setup and the General checkbox set it through the core.
    static let coreOnlyKeys: Set<String> = ["privacy.cloud_consent_asked"]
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
        case .speakConfirms, .trainingLog, .captureOnlyLeased, .localOnly, .cloudConsent:
            return .checkbox(label: "On")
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
        case .llmPlan:
            // models.llm_plan is always the Anthropic model of the plan pair (core convert.rs). Local plans
            // are privacy.local_only (General), which picks models.local_plan; no on-device entry here.
            return .choice(options([("Claude Opus 5.5", "claude-opus-5-5"), ("Claude Fable 5.2", "claude-fable-5-2"),
                                    ("Claude Haiku 5.5", "claude-haiku-5-5")]))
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
            return .text(placeholder: "http://127.0.0.1:11434", monospaced: true)
        case .pickerModel, .quickModel:
            return .text(placeholder: "jaredpalmer/kev-0.8b", monospaced: false)
        case .llmCompose, .llmDeep:
            return .text(placeholder: "claude-…", monospaced: false)
        case .localCompose, .localPlan, .localDeep:
            return .text(placeholder: "an Ollama model", monospaced: false)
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
    /// A shell-only toggle in place of core controls.
    var shell: ShellSetting? = nil
}

struct SettingsGroup: Equatable {
    var heading: String
    var rows: [SettingsRow]
}

private func row(_ title: String, _ subtitle: String, _ controls: SettingsControl...) -> SettingsRow {
    SettingsRow(title: title, subtitle: subtitle, controls: controls)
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
                SettingsGroup(heading: "Dock", rows: [
                    SettingsRow(title: "Show the dock", subtitle: "The panel, the mic and Settings, one click away",
                                controls: [], shell: .showDock),
                ]),
                SettingsGroup(heading: "Agents", rows: [
                    row("Agents at once", "How many can work at the same time", .maxAgents),
                    row("Tries before asking", "It stops and asks after this many loops", .loopLimit),
                    row("Training log", "Keeps your sessions on this Mac to improve Wingsuit", .trainingLog),
                ]),
                SettingsGroup(heading: "Privacy", rows: [
                    row("Local only", "Nothing leaves this Mac", .localOnly),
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
                SettingsGroup(heading: "Models", rows: [
                    row("Speech to text", "Streams words as you talk", .stt),
                    row("End of turn", "Knows a pause from a finish", .endOfTurn),
                    row("Quick questions", "For me? Still talking? Risky?", .quickEndpoint),
                    row("Picker endpoint", "Any /v1/systemone server: Kev, Laya, Jev", .pickerEndpoint),
                    row("LLM for plans and text", "Only when the picker is unsure", .llmPlan),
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
                    row("Ollama", "Local models, used in local-only mode", .ollamaURL),
                    row("Writing", "Cloud model for short text", .llmCompose),
                    row("Deep think", "Cloud model for hard screens", .llmDeep),
                    row("Local writing", "On-device model for short text", .localCompose),
                    row("Local plans", "On-device model for plans", .localPlan),
                    row("Local deep think", "On-device model for hard screens", .localDeep),
                ]),
            ]
        case .bar:
            return [
                SettingsGroup(heading: "Bar and overlay", rows: [
                    row("Bar position", "Or drag the bar to any corner", .barCorner),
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
    /// Settings only the shell keeps (UserDefaults).
    let shell: ShellSettings
    var send: (ShellMsg) -> Void

    init(values: [String: JSONValue] = [:], latency: [LatencyRow] = [],
         shell: ShellSettings = ShellSettings(defaults: MemoryBoolDefaults()),
         send: @escaping (ShellMsg) -> Void = { _ in }) {
        self.values = values
        self.latency = latency
        self.shell = shell
        self.send = send
    }

    func value(_ c: SettingsControl) -> JSONValue? { values[settingsKey(for: c)] }

    func set(_ c: SettingsControl, _ v: JSONValue) {
        let key = settingsKey(for: c)
        guard values[key] != v else { return }
        values[key] = v
        send(.settingsSet(key: key, value: v))
    }

    /// Takes the core's latest snapshot and timings.
    func update(from state: UIState) {
        if values != state.settings { values = state.settings }
        if latency != state.latency { latency = state.latency }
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
                Button { model.section = s } label: {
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
                    VStack(alignment: .leading, spacing: 18) {
                        ForEach(group.rows, id: \.title) { row in
                            SettingsRowView(row: row, model: model, pickApp: pickApp)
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
        HStack(alignment: .top, spacing: 16) {
            VStack(alignment: .leading, spacing: 2) {
                Text(row.title).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                Text(row.subtitle).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(width: SettingsView.titleColumn, alignment: .leading)
            HStack(spacing: row.controls.count > 1 ? 24 : 10) {
                ForEach(row.controls, id: \.self) { control in
                    SettingsControlView(control: control, model: model, pickApp: pickApp)
                }
                if let setting = row.shell {
                    ShellToggle(setting: setting, settings: model.shell)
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
            let locked = control == .localOnly && value?.boolValue == true
                && !SettingsOptions.canTurnOffLocalOnly(model.values)
            CheckBox(label: label, isOn: value?.boolValue ?? false, enabled: !locked) {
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
        }
    }
}

// MARK: - Drawn controls

/// A shell-only setting's checkbox.
struct ShellToggle: View {
    var setting: ShellSetting
    @ObservedObject var settings: ShellSettings

    var body: some View {
        CheckBox(label: "On", isOn: settings.value(setting)) { settings.toggle(setting) }
    }
}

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
            ClosureMenu.popUp(options.map { o in (o.label, { onSelect(o.value) }) })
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
}

/// A text field that sends its value on Return or when it loses focus. Snapshots draw its text.
struct CommitField: View {
    var text: String
    var placeholder: String
    var monospaced = false
    var onCommit: (String) -> Void
    @State private var draft: String?
    @FocusState private var focused: Bool
    @Environment(\.snapshot) private var snapshot

    private var font: Font { monospaced ? .system(size: 13, design: .monospaced) : .system(size: 14) }

    var body: some View {
        Group {
            if snapshot {
                Text(text.isEmpty ? placeholder : text).font(font)
                    .foregroundStyle(text.isEmpty ? Theme.secondary : Theme.text).lineLimit(1)
            } else {
                TextField(placeholder, text: Binding(get: { draft ?? text }, set: { draft = $0 }))
                    .textFieldStyle(.plain)
                    .font(font)
                    .foregroundStyle(Theme.text)
                    .focused($focused)
                    .onSubmit(commit)
                    .onChange(of: focused) { _, now in if !now { commit() } }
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
