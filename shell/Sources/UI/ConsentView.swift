import AppKit
import SwiftUI

// The cloud consent (spec §7.8). A fresh install is local-only; cloud models turn on only after the
// user says yes here, in Setup or under Settings › Models › Runs on. Shown on `consent.request`; the
// answer goes back as `ui.consent`. The words are wingsuit-pilot's `copy::CONSENT`.

enum ConsentCopy {
    static let text = "Use cloud models? Wingsuit sends your request, window text and, when needed, a picture of the window to your provider. If a model fails, Wingsuit may send the same data through any connected account. Apps on your Never look at list are never sent."
    static let useClaude = "Use cloud"
    static let stayLocal = "Stay local"

    /// The question and its details, as the card shows them.
    static var question: String { BarText.waitingParts(text).question }
    static var details: String { BarText.waitingParts(text).choices }

    /// The core's text when it sends one, else the spec's.
    static func shown(_ text: String) -> String { text.isEmpty ? self.text : text }
}

enum ConsentActions {
    static func answer(useClaude: Bool) -> ShellMsg { .uiConsent(cloud: useClaude) }
}

struct ConsentView: View {
    var text: String
    var onAnswer: (Bool) -> Void = { _ in }

    static let width: CGFloat = 420
    /// Both answers are as wide as the wider one, and neither is primary: a privacy question must not
    /// push one answer.
    static var buttonWidth: CGFloat {
        max(PillButton.width(ConsentCopy.stayLocal), PillButton.width(ConsentCopy.useClaude))
    }

    var body: some View {
        let parts = BarText.waitingParts(ConsentCopy.shown(text))  // the question, then the details
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                GlideMark().frame(width: 15, height: 15)
                Text(parts.question).font(.system(size: Ramp.body, weight: .semibold)).foregroundStyle(Theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !parts.choices.isEmpty {
                Text(parts.choices).font(.system(size: Ramp.footnote)).foregroundStyle(Theme.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 6)
                    .padding(.leading, 25)
            }
            HStack(spacing: 8) {
                Spacer()
                PillButton.secondary(ConsentCopy.stayLocal, minWidth: ConsentView.buttonWidth) { onAnswer(false) }
                PillButton.secondary(ConsentCopy.useClaude, minWidth: ConsentView.buttonWidth) { onAnswer(true) }
            }
            .padding(.top, 16)
        }
        .padding(16)
        .frame(width: ConsentView.width, alignment: .leading)
        .glass(cornerRadius: 16)
    }
}

/// The consent card: a question with no on-screen target, so it opens from the pill and follows it.
/// A non-activating panel that never becomes key.
final class ConsentWindow: CardPanel {
    var send: (ShellMsg) -> Void

    init(send: @escaping (ShellMsg) -> Void) {
        self.send = send
        super.init()
    }

    /// Shows `text` beside the pill until answered.
    func show(text: String) {
        present(ConsentView(text: text) { [weak self] useClaude in
            self?.send(ConsentActions.answer(useClaude: useClaude))
            self?.dismiss()
        })
    }
}
