import SwiftUI

// Toasts (glass doc § Sizes): a 30 pt glass capsule with a dot, the message and an optional action
// link. They open from the pill (the first card in its stack) and follow it. The only one today is the picker being down: the core's
// `copy::missing` waiting bar ("Kev isn't running. Run wingsuit models up."). Its "Fix it" opens
// Settings at the Models section; it never starts a process.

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

enum ToastAction: Equatable {
    case fixIt

    var title: String {
        switch self {
        case .fixIt: return "Fix it"
        }
    }

    var effect: ShellAction {
        switch self {
        case .fixIt: return .openSettings(.models)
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
    /// The tail of the core's picker-down note (`copy::missing(name, MODELS_UP)`).
    static let pickerDown = " isn't running. Run wingsuit models up."

    static func from(bar: BarState) -> Toast? {
        guard bar.kind == .waiting, bar.text.hasSuffix(pickerDown) else { return nil }
        let name = String(bar.text.dropLast(pickerDown.count))
        guard !name.isEmpty else { return nil }
        return Toast(message: "\(name) isn't running", level: .warning, action: .fixIt)
    }
}

struct ToastView: View {
    var toast: Toast
    var onAction: (ToastAction) -> Void = { _ in }

    var body: some View {
        HStack(spacing: 8) {
            let dot = toast.level == .warning ? Theme.amber : Theme.error
            Circle().fill(dot).frame(width: ToastMetrics.dot, height: ToastMetrics.dot)
                .shadow(color: dot, radius: 4)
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
        .glass(Capsule())
        .accessibilityElement(children: .contain)
    }
}
