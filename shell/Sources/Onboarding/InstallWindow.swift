import AppKit
import SwiftUI

/// A user opened the download directly. Keep the core, hotkeys, models and all
/// permission requests out of this process. Only an installed app starts them.
enum InstallPrompt: Equatable {
    case install, open, alreadyRunning, working, failed(String)

    static func action(existing: Bool, running: Bool) -> Self {
        if running { return .alreadyRunning }
        return existing ? .open : .install
    }

    var title: String {
        switch self {
        case .install: return "Install Wingsuit?"
        case .open: return "Wingsuit is already installed"
        case .alreadyRunning: return "Wingsuit is running"
        case .working: return "Getting Wingsuit ready…"
        case .failed: return "Couldn’t open Wingsuit"
        }
    }

    var detail: String {
        switch self {
        case .install: return "Wingsuit will copy itself to Applications and open Setup on this Mac."
        case .open: return "Open your installed copy and choose Check for Updates… in the Wingsuit menu."
        case .alreadyRunning: return "Use the Wingsuit icon in the menu bar to open Setup… or Check for Updates…"
        case .working: return "Checking the app before opening it."
        case .failed(let message): return message
        }
    }
}

final class InstallWindow: NSWindow {
    private let plan: DiskInstall
    private var running: Bool {
        NSRunningApplication.runningApplications(withBundleIdentifier: "dev.wingsuit.app")
            .contains { $0.processIdentifier != ProcessInfo.processInfo.processIdentifier && !$0.isTerminated }
    }

    init(plan: DiskInstall) {
        self.plan = plan
        super.init(contentRect: NSRect(x: 0, y: 0, width: 420, height: 158),
                   styleMask: [.titled, .closable], backing: .buffered, defer: true)
        title = "Wingsuit"
        isReleasedWhenClosed = false
        display(.action(existing: plan.existing, running: running))
        center()
    }

    private func display(_ prompt: InstallPrompt) {
        standardWindowButton(.closeButton)?.isEnabled = prompt != .working
        contentView = NSHostingView(rootView: InstallView(prompt: prompt, proceed: { [weak self] in
            self?.proceed()
        }))
    }

    override func close() {
        super.close()
        NSApp.terminate(nil)
    }

    private func proceed() {
        guard !running else { display(.alreadyRunning); return }
        display(.working)
        Task { @MainActor [plan] in
            let url: URL
            do {
                url = try await Task.detached(priority: .userInitiated) {
                    try plan.existing ? plan.openExisting() : plan.install()
                }.value
            } catch {
                display(.failed(plan.existing
                    ? "The copy in Applications couldn’t be verified. It was left untouched. Check it in Finder before replacing it."
                    : "Check free space and access to Applications. You can also drag Wingsuit to Applications in Finder."))
                return
            }
            guard !running else { display(.alreadyRunning); return }
            let config = NSWorkspace.OpenConfiguration()
            // Launch Services would otherwise reuse this installer process.
            config.createsNewApplicationInstance = true
            config.arguments = ["--installed"]
            do {
                _ = try await NSWorkspace.shared.openApplication(at: url, configuration: config)
                NSApp.terminate(nil)
            } catch {
                display(.failed("Wingsuit is in Applications. Open it there to continue. " + error.localizedDescription))
            }
        }
    }
}

struct InstallView: View {
    let prompt: InstallPrompt
    let proceed: () -> Void

    var body: some View {
        VStack(spacing: 16) {
            HStack(spacing: 14) {
                AppIcon.Tile(side: 68).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 5) {
                    Text(prompt.title).font(.system(size: Ramp.title, weight: .semibold)).foregroundStyle(Theme.text)
                    Text(prompt.detail).font(.system(size: 13)).foregroundStyle(Theme.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }.frame(maxWidth: .infinity, alignment: .leading)
            }
            HStack(spacing: 10) {
                Spacer()
                switch prompt {
                case .working: Spinner(ink: Theme.accentInk).frame(width: 20, height: 20)
                case .install, .open:
                    PillButton.secondary("Cancel") { NSApp.terminate(nil) }.keyboardShortcut(.cancelAction)
                    PillButton.primary(prompt == .install ? "Install & Open" : "Open Wingsuit", action: proceed)
                        .keyboardShortcut(.defaultAction)
                case .failed, .alreadyRunning:
                    PillButton.primary("Close") { NSApp.terminate(nil) }.keyboardShortcut(.defaultAction)
                }
            }
        }
        .padding(.horizontal, 22).padding(.vertical, 16).frame(width: 420)
    }

    static func samples() -> [(String, AnyView)] {
        [("install", AnyView(InstallView(prompt: .install, proceed: {})
            .background(Color(nsColor: .windowBackgroundColor))))]
    }
}
