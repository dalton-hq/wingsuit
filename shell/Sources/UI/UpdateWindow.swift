import AppKit
import SwiftUI

/// Only the menu opens this window. A background check never takes focus.
final class UpdateWindow: NSWindow {
    private let updater: AppUpdater

    init(updater: AppUpdater) {
        self.updater = updater
        super.init(contentRect: NSRect(x: 0, y: 0, width: UpdatePrompt.width, height: 120),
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

    static let width: CGFloat = 396

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            AppIcon.Tile(side: 52).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 12) {
                UpdateStatus(version: version, phase: phase, blocker: blocker)
                    .frame(minHeight: 48, alignment: .top)
                HStack(spacing: 8) {
                    Spacer(minLength: 0)
                    switch phase {
                    case .current:
                        PillButton.primary("Done", font: Theme.font, minWidth: 68, action: close)
                            .keyboardShortcut(.defaultAction)
                    case .checking, .updating:
                        cancel
                    case .available:
                        PillButton.secondary("Later", font: Theme.font, action: close).keyboardShortcut(.cancelAction)
                        PillButton.primary("Update and Restart", font: Theme.font, action: perform)
                            .disabled(blocker != nil).opacity(blocker == nil ? 1 : 0.55)
                    case .failed, .idle:
                        cancel
                        PillButton.primary(phase == .idle ? "Check for Updates" : "Try Again",
                                           font: Theme.font, action: perform)
                    }
                }
            }
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 16)
        .frame(width: Self.width)
    }

    private var cancel: some View {
        PillButton.secondary("Cancel", font: Theme.font, action: close).keyboardShortcut(.cancelAction)
    }

    static func samples() -> [(String, AnyView)] {
        let release = AppRelease(version: "1.1.0", tag: "v1.1.0")
        let transfer = DownloadProgress(received: 3_425_740, total: 7_966_838, bytesPerSecond: 1_240_000)
        let states: [(String, AppUpdater.Phase)] = [
            ("update-available", .available(release)),
            ("update-download", .updating(release, .downloading(transfer))),
            ("update-preparing", .updating(release, .preparing)),
            ("update-current", .current),
        ]
        return states.map { name, phase in
            let view = UpdatePrompt(version: "1.0.0", phase: phase, blocker: nil, perform: {}, close: {})
            return (name, AnyView(view.background(Color(nsColor: .windowBackgroundColor))))
        }
    }
}

extension DownloadProgress {
    var detail: String {
        func size(_ count: Int) -> String {
            ByteCountFormatter.string(fromByteCount: Int64(count), countStyle: .file)
        }
        if received == 0 { return total.map(size) ?? "" }
        let amount = total.map { "\(size(received)) of \(size($0))" } ?? size(received)
        guard let bytesPerSecond, bytesPerSecond > 0 else { return amount }
        return "\(amount) · \(size(bytesPerSecond))/s"
    }
}

/// The menu window and Settings show the same transfer, including when the size is unknown.
struct UpdateStatus: View {
    let version: String
    let phase: AppUpdater.Phase
    let blocker: String?

    var headline: String {
        switch phase {
        case .idle: return "Wingsuit \(version)"
        case .checking: return "Checking for updates…"
        case .current: return "Wingsuit is up to date"
        case let .available(release): return "Wingsuit \(release.version) is available"
        case .updating(_, .downloading(_, full: true)): return "Downloading the full update"
        case let .updating(release, .downloading): return "Downloading Wingsuit \(release.version)"
        case let .updating(release, .preparing): return "Preparing Wingsuit \(release.version)…"
        case .failed: return "Couldn’t update Wingsuit"
        }
    }

    var detail: String {
        let installed = "You’re using version \(version)."
        switch phase {
        case .idle: return "Check for a newer version."
        case .checking, .current: return installed
        case .available: return blocker ?? installed
        case .updating(_, .preparing): return blocker ?? "Verifying the downloaded files."
        case .updating(_, .downloading): return transfer?.detail ?? ""
        case .failed(let message): return message
        }
    }

    private var transfer: DownloadProgress? {
        if case let .updating(_, .downloading(value, _)) = phase { return value }
        return nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Text(headline).font(.system(size: Ramp.body, weight: .medium)).foregroundStyle(Theme.text)
                Spacer(minLength: 0)
                if let fraction = transfer?.fraction {
                    Text(fraction, format: .percent.precision(.fractionLength(0)).rounded(rule: .down))
                        .foregroundStyle(Theme.secondary)
                } else if phase.inProgress {
                    Spinner().frame(width: 12, height: 12).accessibilityHidden(true)
                }
            }
            if let fraction = transfer?.fraction {
                GeometryReader { proxy in
                    Capsule().fill(Theme.secondary.opacity(0.18))
                    Capsule().fill(Theme.accentInk).frame(width: proxy.size.width * fraction)
                }
                .frame(height: 4)
            }
            Text(detail).foregroundStyle(Theme.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .font(.system(size: Ramp.footnote).monospacedDigit())
        .accessibilityElement(children: .combine)
    }
}
