import AppKit
import SwiftUI

// The one-time cloud consent (spec §7.8). A fresh install is local-only; cloud LLM roles turn on only
// after the user says yes here. Shown on `consent.request`; the answer goes back as `ui.consent`.

enum ConsentCopy {
    static let text = "Use Claude for hard steps? Text and, for deep think, screenshots of the window an agent is working in will be sent."
    static let useClaude = "Use Claude"
    static let stayLocal = "Stay local"

    /// The question and its details, as the card shows them and the General checkbox reads them.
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

    var body: some View {
        let parts = BarText.waitingParts(ConsentCopy.shown(text))  // the question, then the details
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                Chevron().fill(Theme.sage).frame(width: 13, height: 11)
                Text(parts.question).font(.system(size: 15, weight: .semibold)).foregroundStyle(Theme.ink)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !parts.choices.isEmpty {
                Text(parts.choices).font(.system(size: 13.5)).foregroundStyle(Theme.muted)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 6)
                    .padding(.leading, 23)
            }
            HStack(spacing: 8) {
                Spacer()
                PillButton(title: ConsentCopy.stayLocal, fill: Theme.stopWell, ink: Theme.ink, height: 34) {
                    onAnswer(false)
                }
                PillButton(title: ConsentCopy.useClaude, fill: Theme.sageWash, ink: Theme.sageInk, height: 34) {
                    onAnswer(true)
                }
            }
            .padding(.top, 18)
        }
        .padding(20)
        .frame(width: ConsentView.width, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 16).fill(Theme.pill).shadow(color: Theme.shadow, radius: 14, y: 5))
        .overlay(RoundedRectangle(cornerRadius: 16).strokeBorder(Theme.line, lineWidth: 1))
    }
}

/// A small non-activating panel holding the consent card, above the bar. It never becomes key.
final class ConsentWindow: NSPanel {
    var send: (ShellMsg) -> Void

    init(send: @escaping (ShellMsg) -> Void) {
        self.send = send
        super.init(contentRect: NSRect(x: 0, y: 0, width: ConsentView.width, height: 160),
                   styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        appearance = Theme.appearance
        isFloatingPanel = true
        level = .statusBar
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        hidesOnDeactivate = false
        isOpaque = false
        backgroundColor = .clear
        hasShadow = false
        isReleasedWhenClosed = false
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    /// Shows `text` beside the bar until answered.
    func show(text: String, barFrame: CGRect, screen: NSScreen?) {
        let root = ConsentView(text: text) { [weak self] useClaude in
            self?.send(ConsentActions.answer(useClaude: useClaude))
            self?.orderOut(nil)
        }
        .padding(Theme.shadowMargin + 4)
        .fixedSize()
        let host = FirstClickHostingView(rootView: AnyView(root))
        contentView = host
        let visible = (screen ?? NSScreen.main)?.visibleFrame ?? CGRect(x: 0, y: 0, width: 1440, height: 900)
        setFrame(PanelPlacement.frame(size: host.fittingSize, barFrame: barFrame, visible: visible), display: true)
        orderFrontRegardless()
    }
}
