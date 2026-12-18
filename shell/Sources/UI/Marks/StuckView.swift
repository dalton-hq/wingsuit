import SwiftUI

// Stuck (PDF page 3): after a loop Wingsuit stops, says so, and asks for a pointer.
// "I tried twice and can't find Save." / "Point at it, or tell me where it is." · Show me · Skip

struct StuckCard: View {
    var title: String
    var subtitle: String
    var onShowMe: () -> Void = {}
    var onSkip: () -> Void = {}
    /// false in its click panel: the overlay draws the shadow there, so the panel is the card's size.
    var shadow = true

    static let height: CGFloat = 58
    static let cornerRadius: CGFloat = 12

    static func size(title: String, subtitle: String) -> CGSize {
        let text = max(TextMetrics.width(title, weight: .semibold), TextMetrics.width(subtitle))
        let buttons = PillButton.width(OverlayCopy.showMe) + 8 + PillButton.width(OverlayCopy.skip)
        return CGSize(width: 16 + text + 32 + buttons + 11, height: height)
    }

    /// Beside its anchor when it has one, else it opens from the pill.
    static func frame(anchor: CGRect?, title: String, subtitle: String = "", screen: CGRect,
                      pill: CGRect? = nil) -> CGRect {
        let size = StuckCard.size(title: title, subtitle: subtitle)
        guard let anchor else { return OverlayLayout.unanchoredFrame(size: size, screen: screen, pill: pill) }
        return OverlayLayout.sideCardFrame(target: anchor, size: size, screen: screen)
    }

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 1) {
                Text(title).font(Theme.fontStrong).foregroundStyle(Theme.text).lineLimit(1).fixedSize()
                Text(subtitle).font(Theme.font).foregroundStyle(Theme.secondary).lineLimit(1).fixedSize()
            }
            Spacer(minLength: 32)
            HStack(spacing: 8) {
                PillButton(title: OverlayCopy.showMe, fill: Theme.accentWash, ink: Theme.text, height: 34,
                           action: onShowMe)
                PillButton(title: OverlayCopy.skip, fill: Theme.fieldFill, ink: Theme.text, height: 34, action: onSkip)
            }
        }
        .padding(.leading, 16)
        .padding(.trailing, 11)
        .frame(height: StuckCard.height)
        .glass(cornerRadius: StuckCard.cornerRadius, elevation: .card)
        .environment(\.glassShadow, shadow)
    }
}
