import AppKit
import SwiftUI

// The dock row (glass doc § Dock): the idle pill's three buttons, one click from the panel, the mic and
// Settings. The pill (Pill.swift) shows this row when idle and morphs into the bar's states otherwise.
// A click never activates Wingsuit or raises anything (only Settings may activate Wingsuit, as the user
// asked).

enum DockLayout {
    static let height: CGFloat = 34
    static let radius: CGFloat = 17
    static let button = CGSize(width: 30, height: 26)
    static let buttonRadius: CGFloat = 13
    static let separator = CGSize(width: 1, height: 14)
    static let separatorMargin: CGFloat = 2
    static let padding: CGFloat = 4
    static let gap: CGFloat = 2
    static var size: CGSize {
        let items = 3 * button.width + separator.width + 2 * separatorMargin
        return CGSize(width: 2 * padding + items + 3 * gap, height: height)
    }
}

enum DockButton: CaseIterable, Equatable {
    case panel, mic, settings

    var label: String {
        switch self {
        case .panel: return "Open Wingsuit"
        case .mic: return "Talk"
        case .settings: return "Settings"
        }
    }
}

enum DockActions {
    /// The mic button is the hotkey's tap, exactly as the panel's mic button.
    static func action(for button: DockButton, tNs: UInt64) -> ShellAction {
        switch button {
        case .panel: return .togglePanel
        case .mic: return .send(PanelActions.mic(tNs: tNs))
        case .settings: return .openSettings(nil)
        }
    }
}

// MARK: - Views

/// The three buttons, without glass: the pill draws it.
struct DockRow: View {
    var micOpen = false
    var onButton: (DockButton) -> Void = { _ in }

    var body: some View {
        HStack(spacing: DockLayout.gap) {
            button(.panel) { GlideMark().frame(width: 15, height: 15) }
            Rectangle().fill(Theme.separator)
                .frame(width: DockLayout.separator.width, height: DockLayout.separator.height)
                .padding(.horizontal, DockLayout.separatorMargin)
            button(.mic) {
                Image(systemName: micOpen ? "mic.fill" : "mic")
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(micOpen ? Theme.accentInk : Theme.text)
            }
            button(.settings) {
                Image(systemName: "gearshape").font(.system(size: 13, weight: .medium)).foregroundStyle(Theme.text)
            }
        }
        .padding(.horizontal, DockLayout.padding)
        .frame(height: DockLayout.height)
        .fixedSize()
    }

    private func button<L: View>(_ which: DockButton, @ViewBuilder label: () -> L) -> some View {
        Button { onButton(which) } label: {
            label().frame(width: DockLayout.button.width, height: DockLayout.button.height)
        }
        .buttonStyle(HoverButtonStyle(radius: DockLayout.buttonRadius))
        .accessibilityLabel(which.label)
        .help(which.label)
    }
}

/// A button with the glass hover fill and a small press: the pill's, and the panel's icon buttons.
struct HoverButtonStyle: ButtonStyle {
    var radius: CGFloat
    var forceHover = false

    func makeBody(configuration: Configuration) -> some View {
        HoverBody(configuration: configuration, radius: radius, forceHover: forceHover)
    }

    private struct HoverBody: View {
        let configuration: Configuration
        var radius: CGFloat
        var forceHover: Bool
        @State private var hovering = false

        var body: some View {
            let motion = DockMotion.of(reduceMotion: SystemMotion.reduce)
            configuration.label
                .background(RoundedRectangle(cornerRadius: radius, style: .continuous)
                    .fill(Theme.hoverFill).opacity(hovering || forceHover ? 1 : 0))
                .contentShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
                .scaleEffect(configuration.isPressed ? motion.pressScale : 1)
                .animation(.easeOut(duration: motion.hoverFade), value: hovering)
                .animation(.easeOut(duration: 0.08), value: configuration.isPressed)
                .onHover { hovering = $0 }
        }
    }
}
