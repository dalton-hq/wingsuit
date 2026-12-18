import SwiftUI

// Soft confirm (PDF page 3): send, delete, pay, post. A toast next to the target counts down:
// "Deleting old drafts in 3 s", "Say stop to cancel", and an amber Stop button.

struct ConfirmCard: View {
    var agent: String? = nil
    var title: String
    var subtitle: String = OverlayCopy.confirmSubtitle
    var countdownMs: UInt32
    /// When the confirm mark was last shown: the ring starts over from full there.
    var startNs: UInt64? = nil
    /// false in its click panel: the overlay draws the shadow there, so the panel is the card's size.
    var shadow = true
    var onStop: () -> Void = {}

    static let height: CGFloat = 52
    static let cornerRadius: CGFloat = 12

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
            CountdownRing(totalMs: countdownMs, startNs: startNs, agent: agent).frame(width: 20, height: 20)
            VStack(alignment: .leading, spacing: 1) {
                ConfirmationLine(title: title, countdown: startNs.map { Countdown(totalMs: countdownMs, startNs: $0) })
                    .font(Theme.fontStrong).foregroundStyle(Theme.text).lineLimit(1).fixedSize()
                Text(ConfirmCard.shown(subtitle)).font(Theme.font).foregroundStyle(Theme.secondary).lineLimit(1).fixedSize()
            }
            .padding(.leading, 12)
            Spacer(minLength: 16)
            PillButton(title: OverlayCopy.stop, fill: Theme.amberWash, ink: Theme.amberInk, height: 34, action: onStop)
        }
        .padding(.leading, 12)
        .padding(.trailing, 9)
        .frame(height: ConfirmCard.height)
        .glass(cornerRadius: ConfirmCard.cornerRadius, border: Theme.amberLine, elevation: .card)
        .environment(\.glassShadow, shadow)
    }
}
