import SwiftUI

struct UpdateControls: View {
    @ObservedObject var updater: AppUpdater

    private var status: String {
        switch updater.phase {
        case .idle: return ""
        case .checking: return "Checking for updates…"
        case .current: return "You’re up to date."
        case let .available(release):
            return ["Version \(release.version) is available.", updater.blocker].compactMap { $0 }.joined(separator: " ")
        case .downloading: return "Downloading update…"
        case .installing: return "Installing update…"
        case let .failed(message): return message
        }
    }

    private var available: Bool {
        if case .available = updater.phase { return true }
        return false
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text("Software updates").font(.system(size: Ramp.title, weight: .semibold)).foregroundStyle(Theme.text)
            HStack(spacing: 16) {
                label("Wingsuit \(updater.version)", status)
                if updater.phase.inProgress {
                    UpdateProgress(phase: updater.phase).frame(maxWidth: 160, alignment: .leading)
                    Button("Cancel", action: updater.cancel).buttonStyle(.plain)
                } else {
                    Button(action: updater.perform) {
                        Text(available ? "Update and Restart" : "Check for Updates")
                            .font(.system(size: 13, weight: .medium))
                            .foregroundStyle(available ? Theme.onAccent : Theme.text)
                            .padding(.horizontal, 13)
                            .frame(height: 28)
                            .background {
                                if available { Capsule().fill(Accent.gradient) }
                                else { Capsule().fill(Theme.fieldFill).overlay(Capsule().strokeBorder(Theme.fieldBorder)) }
                            }
                            .contentShape(Capsule())
                    }
                    .buttonStyle(HoverButtonStyle(radius: 14))
                    .disabled(available && updater.blocker != nil)
                    .opacity(available && updater.blocker != nil ? 0.55 : 1)
                }
            }
            HStack(spacing: 16) {
                label("Check automatically", updater.backgroundAllowed
                      ? "Check once a day. You choose when to install."
                      : "Local mode only checks when you ask.")
                SwitchToggle(label: "Check for updates automatically", isOn: updater.automatic,
                             enabled: updater.backgroundAllowed || updater.automatic) {
                    updater.automatic.toggle()
                }
            }
        }
    }

    private func label(_ title: String, _ detail: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
            if !detail.isEmpty {
                Text(detail).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .frame(width: SettingsView.titleColumn, alignment: .leading)
    }
}
