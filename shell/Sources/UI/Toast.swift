import SwiftUI

// Toasts (glass doc § Sizes): a 30 pt glass capsule with a dot, the message and an optional action
// link. They open from the pill (the first card in its stack) and follow it. Permission notices open Privacy.
// Always listening uses the core's `copy::ALWAYS_DOWN` waiting bar. Its "Fix it" opens
// Settings › Voice, where Hold or Tap work without it; it never starts a process.

enum ToastMetrics {
    static let height: CGFloat = 30
    static let dot: CGFloat = 7
}

/// What a click in the shell asks the app to do.
enum ShellAction: Equatable {
    case togglePanel
    case send(ShellMsg)
    /// Settings, at a section (nil: where it was).
    case openSettings(SettingsSection?)
}

/// Describe the action a user can take from a notice.
enum ToastAction: Equatable {
    /// Opens Settings at the page with the fix.
    case fixIt(SettingsSection)

    /// Name the destination when a permission needs attention.
    var title: String {
        switch self {
        // Distinguish Wingsuit settings from the macOS pane on the next screen.
        case .fixIt(.privacy): return "Open Privacy Settings"
        case .fixIt: return "Fix it"
        }
    }

    var effect: ShellAction {
        switch self {
        case let .fixIt(section): return .openSettings(section)
        }
    }
}

struct Toast: Equatable {
    enum Level: Equatable { case warning, error }

    var message: String
    var level: Level
    var action: ToastAction?
}

enum ToastRules {
    /// The core's words when Always listening can't check whether words are for Wingsuit
    /// (wingsuit-pilot `copy::ALWAYS_DOWN`).
    static let alwaysDown =
        "Always listening isn't working right now, so I let that go. Switch to Hold or Tap in Settings \u{203a} Voice."

    /// Offer fixes only for known Wingsuit warnings.
    static func from(bar: BarState) -> Toast? {
        // The pill has little room for instructions, so offer the fix beside it.
        if SetupActions.permission(for: bar) != nil {
            return Toast(message: bar.text, level: .warning, action: .fixIt(.privacy))
        }
        guard bar.kind == .waiting, bar.text == alwaysDown else { return nil }
        return Toast(message: "Always listening isn't working", level: .warning, action: .fixIt(.voice))
    }
}

struct ToastView: View {
    var toast: Toast
    var onAction: (ToastAction) -> Void = { _ in }

    var body: some View {
        HStack(spacing: 8) {
            let dot = toast.level == .warning ? Theme.amber : Theme.error
            Circle().fill(dot).frame(width: ToastMetrics.dot, height: ToastMetrics.dot)
            Text(toast.message).font(.system(size: 12)).foregroundStyle(Theme.text).lineLimit(1).fixedSize()
            if let action = toast.action {
                Text("·").font(.system(size: 12)).foregroundStyle(Theme.secondary)
                Button { onAction(action) } label: {
                    Text(action.title).font(.system(size: 12, weight: .medium)).underline()
                        .foregroundStyle(Theme.text).fixedSize()
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.leading, 10)
        .padding(.trailing, 12)
        .frame(height: ToastMetrics.height)
        .glass(Capsule(), elevation: .card)
        .accessibilityElement(children: .contain)
    }
}
