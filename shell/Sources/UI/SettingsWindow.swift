import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// The settings window, "Wingsuit settings". The user opens it from the menu, so bringing it forward is
/// user-initiated. Wingsuit never opens it on its own.
final class SettingsWindow: NSWindow {
    let model: SettingsModel

    init(model: SettingsModel) {
        self.model = model
        super.init(contentRect: NSRect(origin: .zero, size: SettingsView.size),
                   styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
                   backing: .buffered, defer: true)
        title = "Wingsuit settings"
        isReleasedWhenClosed = false
        minSize = NSSize(width: 760, height: 520)
        // Glass: the view draws the material and tint, so the window itself is clear.
        titlebarAppearsTransparent = true
        isOpaque = false
        backgroundColor = .clear
        // The glass reaches under the transparent title bar; the pages stay below it.
        contentView = NSHostingView(rootView: SettingsView(model: model, pickApp: AppPicker.pick).glass(Rectangle()))
        center()
    }

    /// Shows the window in front, at `section` when given. Called only from the user's own click
    /// (Settings… in the menu, the dock's or the panel's gear, a toast's "Fix it"): a normal window,
    /// so it may activate Wingsuit.
    func show(section: SettingsSection? = nil) {
        model.opened(at: section)
        makeKeyAndOrderFront(nil)
        NSApp.activate()
    }

    /// Show changes immediately when returning from System Settings.
    override func becomeKey() {
        super.becomeKey()
        // Other sections never need macOS permission checks.
        if model.section == .privacy { model.permissions.refresh() }
    }

    /// The close button or ⌘W: the page stops asking the core until it opens again.
    override func close() {
        model.closed()
        super.close()
    }
}

/// "+ Add app": an open panel on /Applications that returns the chosen app's bundle id.
enum AppPicker {
    static func pick(title: String) -> String? {
        let panel = panel(title: title)
        guard panel.runModal() == .OK, let url = panel.url else { return nil }
        return Bundle(url: url)?.bundleIdentifier
    }

    /// The panel, titled for the list the app goes on.
    static func panel(title: String) -> NSOpenPanel {
        let panel = NSOpenPanel()
        panel.title = title
        panel.prompt = "Add"
        panel.directoryURL = URL(fileURLWithPath: "/Applications", isDirectory: true)
        panel.allowedContentTypes = [.application]
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        return panel
    }
}

// MARK: - Snapshots (PDF page 5)

enum SettingsSamples {
    /// Page 5's settings: a big Mac whose user chose Voxtral.
    static let values: [String: JSONValue] = [
        "general.listen_mode": .string("hold"),
        "general.microphone_uid": .string(""),
        "general.speak_confirms": .bool(false),
        "general.training_log": .bool(false),
        "models.stt": .string("voxtral"),
        "models.end_of_turn": .string("smart_turn_v3"),
        "models.picker_endpoint": .string("http://localhost:8080/v1/systemone"),
        "models.picker_model": .string("jaredpalmer/kev-4b"),
        "models.quick_endpoint": .string(SettingsOptions.layaEndpoint),
        "models.quick_model": .string("jaredpalmer/kev-4b"),
        "models.decide_timeout_ms": .int(1500),
        "models.ollama_url": .string("http://127.0.0.1:11434"),
        "models.llm_plan": .string("claude-haiku-5-5"),
        "models.llm_deep": .string("claude-haiku-5-5"),
        "models.llm_reason": .string("claude-opus-5-5"),
        "models.local_plan": .string("qwen3.5:9b"),
        "models.local_deep": .string("hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M"),
        "models.local_reason": .string(""),
        "safety.countdown_ms": .int(3000),
        "safety.confirm_send": .bool(true),
        "safety.confirm_delete": .bool(true),
        "safety.confirm_pay": .bool(true),
        "safety.confirm_post": .bool(true),
        "safety.always_allow_mouse_keyboard": .bool(false),
        "safety.capture_only_leased": .bool(true),
        "safety.blackout": .array(["com.1password.1password", "com.agilebits.onepassword7", "com.bitwarden.desktop", "com.apple.keychainaccess", "com.apple.Passwords"]
            .map(JSONValue.string)),
        "safety.sensitive_apps": .array(["com.apple.systempreferences", "com.apple.keychainaccess", "com.apple.Passwords", "com.apple.Terminal", "com.apple.ActivityMonitor"]
            .map(JSONValue.string)),
        "privacy.local_only": .bool(true),
        "privacy.cloud_consent": .bool(false),
        "bar.corner": .string("bottom_center"),
        "bar.orientation": .string("horizontal"),
        "bar.cursor_speed_ms": .int(180),
        "bar.mark_ttl_ms": .int(4000),
        "agents.max_agents": .int(4),
        "agents.loop_limit": .int(3),
        "evals.mail_test_address": .string(""),
        "instructions.custom": .string(""),
    ]

    static let latency = [
        LatencyRow(metric: "speech_to_first_action", n: 24, p50Ms: 812.5, p95Ms: 1490, targetMs: 1000),
        LatencyRow(metric: "end_of_turn", n: 31, p50Ms: 180, p95Ms: 240, targetMs: 300),
        LatencyRow(metric: "picker", n: 58, p50Ms: 96, p95Ms: 170, targetMs: 250),
        LatencyRow(metric: "capture", n: 120, p50Ms: 38, p95Ms: 71.5, targetMs: nil),
    ]

    /// What the core reports with Ollama serving the two defaults and a Claude sign-in that works.
    static let report = ModelsReport(id: 1, claude: .ready, ollamaRunning: true, ollamaModels: [
        OllamaModel(name: "qwen3.5:9b", vision: true),
        OllamaModel(name: "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M", vision: true),
    ], providers: providers)

    /// OpenRouter and Groq connected, Gemini's key saved, the rest waiting to be added.
    static let providers: [CloudProvider] = {
        func p(_ name: String, _ label: String, _ state: ProviderState = .noKey, _ models: [CloudModel] = []) -> CloudProvider {
            CloudProvider(name: name, label: label, keysURL: "https://example.com/keys", state: state, models: models)
        }
        return [
            p("openrouter", "OpenRouter", .ready, [
                CloudModel(id: "anthropic/claude-sonnet-5.5", name: "Anthropic: Claude Sonnet 5.5", vision: true),
                CloudModel(id: "google/gemini-3.5-flash", name: "Google: Gemini 3.5 Flash", vision: true),
                CloudModel(id: "google/gemini-3.5-flash-lite", name: "Google: Gemini 3.5 Flash Lite", vision: true),
                CloudModel(id: "openai/gpt-oss-120b", name: "OpenAI: gpt-oss-120b", vision: false),
                CloudModel(id: "x-ai/grok-5-fast", name: "xAI: Grok 5 Fast", vision: true),
            ]),
            p("xai", "xAI Grok"),
            p("gemini", "Google Gemini", .unchecked),
            p("openai", "OpenAI"),
            p("groq", "Groq", .ready, [
                CloudModel(id: "llama-4-scout", name: "Llama 4 Scout", vision: true),
                CloudModel(id: "gpt-oss-120b", name: "gpt-oss-120b", vision: false),
            ]),
            p("cerebras", "Cerebras"),
            p("mistral", "Mistral"),
            p("deepseek", "DeepSeek"),
            p("together", "Together AI"),
            p("fireworks", "Fireworks"),
            p("deepinfra", "DeepInfra"),
            p("sambanova", "SambaNova"),
            p("moonshot", "Moonshot Kimi"),
            p("zai", "Z.ai GLM"),
            p("hyperbolic", "Hyperbolic"),
        ]
    }()

    /// One PNG per settings page, in a window frame like page 5, then Models from the Claude side, with
    /// the consent prompt open, and in trouble: no Claude sign-in, and an Ollama with nothing installed.
    static func views() -> [(String, AnyView)] {
        var claude = values
        claude["privacy.local_only"] = .bool(false)
        claude["privacy.cloud_consent"] = .bool(true)
        var mixed = claude
        mixed["models.llm_reason"] = .string("openrouter:google/gemini-3.5-flash")
        var signedOut = report
        signedOut.claude = .signedOut
        var empty = report
        empty.ollamaModels = []
        var one = claude
        for key in ["models.llm_plan", "models.llm_deep", "models.llm_reason"] {
            one[key] = .string("openrouter:google/gemini-3.5-flash")
        }
        var external = values
        external["general.microphone_uid"] = .string("usb")
        var unavailable = values
        unavailable["general.microphone_uid"] = .string("headset")
        return SettingsSection.allCases.map { ("settings-\($0.rawValue)", page($0)) } + [
            ("settings-voice-external", page(.voice, values: external)),
            ("settings-voice-unavailable", page(.voice, values: unavailable)),
            ("settings-models-claude", page(.models, values: claude)),
            ("settings-models-advanced", page(.models, unfolded: ["Advanced"])),
            ("settings-models-consent", page(.models, prompt: .ask)),
            ("settings-models-signed-out", page(.models, values: claude, report: signedOut)),
            ("settings-models-no-models", page(.models, report: empty)),
            ("settings-models-providers", page(.models, values: mixed)),
            ("settings-models-slots", page(.models, values: one)),
            ("settings-models-add-provider", page(.models, values: one, adding: .choosing)),
            ("settings-models-connect", page(.models, values: one, adding: .key("cerebras"))),
            ("settings-model-browser", browser(current: "openrouter:google/gemini-3.5-flash", slot: .fast)),
            ("settings-model-search", browser(current: "", slot: .see, query: "gemini")),
        ]
    }

    private static func browser(current: String, slot: ModelSlot, query: String = "") -> AnyView {
        let model = SettingsModel(values: values)
        model.report = report
        return AnyView(ModelBrowserView(model: model, current: current, slot: slot, query: query) { _ in }
            .glass(cornerRadius: 12)
            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            .padding(48)
            .background(SnapshotCanvas()))
    }

    private static func page(_ section: SettingsSection, values: [String: JSONValue] = values,
                             report: ModelsReport = report, prompt: ConsentPrompt? = nil,
                             adding: AddProvider? = nil, unfolded: Set<String> = []) -> AnyView {
        let model = SettingsModel(values: values, latency: latency)
        if section == .voice {
            model.inputs = MicInputs(devices: [
                MicDevice(id: 1, uid: "built-in", name: "MacBook Pro Microphone"),
                MicDevice(id: 2, uid: "usb", name: "USB Studio Microphone"),
            ], defaultID: 1)
        }
        model.section = section
        model.report = report
        model.prompt = prompt
        model.adding = adding
        model.unfolded = unfolded
        return AnyView(SettingsSnapshotFrame { SettingsView(model: model) })
    }
}

/// A window frame around the settings view, for snapshots: title bar, traffic lights, shadow.
private struct SettingsSnapshotFrame<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                ForEach(0..<3, id: \.self) { _ in Circle().fill(Theme.secondary.opacity(0.45)).frame(width: 12, height: 12) }
                Text("Wingsuit settings").font(.system(size: 13)).foregroundStyle(Theme.secondary).padding(.leading, 18)
                Spacer()
            }
            .padding(.horizontal, 16)
            .frame(height: 38)
            content.frame(width: SettingsView.size.width).frame(minHeight: SettingsView.size.height - 38)
        }
        .glass(cornerRadius: 12)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .padding(48)
        .background(SnapshotCanvas())
    }
}
