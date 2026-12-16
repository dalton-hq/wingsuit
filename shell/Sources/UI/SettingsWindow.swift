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
        if let section { model.section = section }
        makeKeyAndOrderFront(nil)
        NSApp.activate()
    }
}

/// "+ Add app": an open panel on /Applications that returns the chosen app's bundle id.
enum AppPicker {
    static func pick() -> String? {
        let panel = NSOpenPanel()
        panel.title = "Never look at"
        panel.prompt = "Add"
        panel.directoryURL = URL(fileURLWithPath: "/Applications", isDirectory: true)
        panel.allowedContentTypes = [.application]
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        guard panel.runModal() == .OK, let url = panel.url else { return nil }
        return Bundle(url: url)?.bundleIdentifier
    }
}

// MARK: - Snapshots (PDF page 5)

enum SettingsSamples {
    /// The core's defaults on a big Mac, with page 5's choices.
    static let values: [String: JSONValue] = [
        "general.listen_mode": .string("hold"),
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
        "models.llm_compose": .string("claude-haiku-5-5"),
        "models.llm_plan": .string("claude-opus-5-5"),
        "models.llm_deep": .string("claude-fable-5-2"),
        "models.local_compose": .string("qwen3.5:9b"),
        "models.local_plan": .string("qwen3.5:9b"),
        "models.local_deep": .string("hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M"),
        "safety.safe_threshold": .double(0.8),
        "safety.state_threshold": .double(0.7),
        "safety.ask_threshold": .double(0.45),
        "safety.risky_score": .int(4),
        "safety.countdown_ms": .int(3000),
        "safety.confirm_send": .bool(true),
        "safety.confirm_delete": .bool(true),
        "safety.confirm_pay": .bool(true),
        "safety.confirm_post": .bool(true),
        "safety.capture_only_leased": .bool(true),
        "safety.blackout": .array(["com.1password.1password", "com.bitwarden.desktop", "com.apple.Passwords"]
            .map(JSONValue.string)),
        "privacy.local_only": .bool(true),
        "privacy.cloud_consent": .bool(false),
        "bar.corner": .string("bottom_center"),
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

    /// One PNG per settings page, in a window frame like page 5.
    static func views() -> [(String, AnyView)] {
        SettingsSection.allCases.map { section in
            let model = SettingsModel(values: values, latency: latency)
            model.section = section
            return ("settings-\(section.rawValue)", AnyView(SettingsSnapshotFrame {
                SettingsView(model: model)
            }))
        }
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
