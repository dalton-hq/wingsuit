import SwiftUI

// Soft confirm (PDF page 3): send, delete, pay, post. A toast next to the target counts down:
// "Deleting old drafts in 3 s", "Say stop to cancel", and a sand Stop button.

struct ConfirmCard: View {
    var title: String
    var subtitle: String = OverlayCopy.confirmSubtitle
    var countdownMs: UInt32
    /// When the confirm mark was last shown: the ring starts over from full there.
    var startNs: UInt64? = nil
    /// false in its click panel: the overlay draws the shadow there, so the panel is the card's size.
    var shadow = true
    var onStop: () -> Void = {}

    static let height: CGFloat = 52
    static let cornerRadius: CGFloat = 14

    /// The core always sends the subtitle; an empty one falls back to the PDF's copy.
    static func shown(_ subtitle: String) -> String {
        subtitle.isEmpty ? OverlayCopy.confirmSubtitle : subtitle
    }

    static func size(title: String, subtitle: String = OverlayCopy.confirmSubtitle) -> CGSize {
        let text = max(TextMetrics.width(title, weight: .semibold), TextMetrics.width(shown(subtitle)))
        return CGSize(width: 12 + 20 + 12 + text + 16 + PillButton.width(OverlayCopy.stop) + 9, height: height)
    }

    var body: some View {
        HStack(spacing: 0) {
            CountdownRing(totalMs: countdownMs, startNs: startNs).frame(width: 20, height: 20)
            VStack(alignment: .leading, spacing: 1) {
                Text(title).font(Theme.fontStrong).foregroundStyle(Theme.ink).lineLimit(1).fixedSize()
                Text(ConfirmCard.shown(subtitle)).font(Theme.font).foregroundStyle(Theme.muted).lineLimit(1).fixedSize()
            }
            .padding(.leading, 12)
            Spacer(minLength: 16)
            PillButton(title: OverlayCopy.stop, fill: Theme.sand, ink: Theme.sandInk, height: 34, action: onStop)
        }
        .padding(.leading, 12)
        .padding(.trailing, 9)
        .frame(height: ConfirmCard.height)
        .background(RoundedRectangle(cornerRadius: ConfirmCard.cornerRadius).fill(Theme.pill)
            .shadow(color: shadow ? Theme.shadow : .clear, radius: 10, y: 4))
        .overlay(RoundedRectangle(cornerRadius: ConfirmCard.cornerRadius).strokeBorder(Theme.sandLine, lineWidth: 1))
    }
}
