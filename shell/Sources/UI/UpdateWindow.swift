import AppKit
import SwiftUI

/// Only the menu opens this window. A background check never takes focus.
final class UpdateWindow: NSWindow {
    private let updater: AppUpdater

    init(updater: AppUpdater) {
        self.updater = updater
        super.init(contentRect: NSRect(x: 0, y: 0, width: 410, height: 144),
                   styleMask: [.titled, .closable], backing: .buffered, defer: true)
        title = "Software Update"
        isReleasedWhenClosed = false
        contentView = NSHostingView(rootView: UpdateWindowContent(updater: updater) { [weak self] in
            self?.close()
        })
        center()
    }

    func show() {
        makeKeyAndOrderFront(nil)
        NSApp.activate()
    }

    override func close() {
        // Cancel an active download. "Later" keeps a completed one for the next click.
        if updater.phase.inProgress { updater.cancel() }
        super.close()
    }
}

private struct UpdateWindowContent: View {
    @ObservedObject var updater: AppUpdater
    let close: () -> Void

    var body: some View {
        UpdatePrompt(version: updater.version, phase: updater.phase, blocker: updater.blocker,
                     perform: updater.perform, close: close)
    }
}

struct UpdatePrompt: View {
    let version: String
    let phase: AppUpdater.Phase
    let blocker: String?
    let perform: () -> Void
    let close: () -> Void

    private var headline: String {
        switch phase {
        case .idle: return "Wingsuit \(version)"
        case .checking: return "Checking for updates…"
        case .current: return "You’re up to date"
        case let .available(release): return "Wingsuit \(release.version) is available"
        case .downloading: return "Downloading update…"
        case .installing: return "Installing update…"
        case .failed: return "Couldn’t update Wingsuit"
        }
    }

    private var detail: String {
        switch phase {
        case .idle: return "Check for a newer version."
        case .checking: return "You’re using Wingsuit \(version)."
        case .current: return "Wingsuit \(version) is the latest version."
        case .available: return blocker ?? "You’re using version \(version)."
        case .downloading(let release, _), .installing(let release): return "Wingsuit \(release.version)"
        case .failed(let message): return message
        }
    }

    var body: some View {
        VStack(spacing: 18) {
            HStack(spacing: 14) {
                AppIcon.Tile(side: 68).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 5) {
                    Text(headline).font(.system(size: Ramp.title, weight: .semibold)).foregroundStyle(Theme.text)
                    Text(detail).font(.system(size: 13)).foregroundStyle(Theme.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            HStack(spacing: 10) {
                if phase.inProgress {
                    UpdateProgress(phase: phase)
                }
                Spacer(minLength: 0)
                switch phase {
                case .current:
                    PillButton.primary("Done", minWidth: 78, action: close).keyboardShortcut(.defaultAction)
                case .checking, .downloading, .installing:
                    PillButton.secondary("Cancel", action: close).keyboardShortcut(.cancelAction)
                case .available:
                    PillButton.secondary("Later", action: close).keyboardShortcut(.cancelAction)
                    PillButton.primary("Update and Restart", action: perform)
                        .disabled(blocker != nil).opacity(blocker == nil ? 1 : 0.55)
                case .failed, .idle:
                    PillButton.secondary("Cancel", action: close).keyboardShortcut(.cancelAction)
                    PillButton.primary(phase == .idle ? "Check for Updates" : "Try Again", action: perform)
                }
            }
        }
        .padding(.horizontal, 22)
        .padding(.vertical, 16)
        .frame(width: 410)
    }

    static func samples() -> [(String, AnyView)] {
        let release = AppRelease(version: "1.1.0", tag: "v1.1.0")
        let states: [(String, AppUpdater.Phase)] = [
            ("update-available", .available(release)), ("update-download", .downloading(release, 0.43)),
            ("update-current", .current),
        ]
        return states.map { name, phase in
            let view = UpdatePrompt(version: "1.0.0", phase: phase, blocker: nil, perform: {}, close: {})
            return (name, AnyView(view.background(Color(nsColor: .windowBackgroundColor))))
        }
    }
}

struct UpdateProgress: View {
    let phase: AppUpdater.Phase

    var body: some View {
        if case let .downloading(_, fraction?) = phase {
            HStack(spacing: 10) {
                GeometryReader { proxy in
                    Capsule().fill(Theme.fieldFill)
                    Capsule().fill(Accent.gradient).frame(width: proxy.size.width * fraction)
                }
                .frame(height: 6)
                Text(fraction, format: .percent.precision(.fractionLength(0)))
                    .font(.system(size: 12).monospacedDigit()).foregroundStyle(Theme.secondary)
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel("Downloading update")
            .accessibilityValue(Text(fraction, format: .percent.precision(.fractionLength(0))))
        } else {
            Spinner(ink: Theme.accentInk).frame(width: 16, height: 16)
        }
    }
}
