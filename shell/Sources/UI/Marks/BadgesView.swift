import SwiftUI

// Ask with badges (PDF page 3): below the ask threshold Wingsuit numbers the choices and asks.
// Number discs sit on each target's top-left corner and take clicks (in their own small panels);
// the "Which one?" card beside them says how to answer (the core sends the hint).

/// A clickable number badge. A tap answers with its number.
struct BadgeCircle: View {
    var n: UInt32
    var onTap: () -> Void = {}

    var body: some View {
        Button(action: onTap) {
            NumberDisc(n: n, size: OverlayLayout.badgeSize)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Choice \(n)")
    }
}

/// The question card: bold question, muted hint.
struct QuestionCard: View {
    var question: String
    var hint: String

    static func size(question: String, hint: String) -> CGSize {
        let w = max(TextMetrics.width(question, weight: .semibold), TextMetrics.width(hint))
        return CGSize(width: max(w + 30, 248), height: 52)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(question).font(Theme.fontStrong).foregroundStyle(Theme.ink).lineLimit(1)
            Text(hint).font(Theme.font).foregroundStyle(Theme.muted).lineLimit(1)
        }
        .padding(.horizontal, 15)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 10).fill(Theme.pill).shadow(color: Theme.shadow, radius: 8, y: 3))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Theme.line, lineWidth: 1))
    }
}

struct BadgesMark: View {
    var badges: [Badge]
    var question: String
    var hint: String
    /// The region the choices are in, in this screen's top-left space.
    var anchor: CGRect
    var space: MarkSpace
    /// False on the click-through layer: the badges are drawn by their clickable panels.
    var drawBadges: Bool
    var onBadge: (UInt32) -> Void = { _ in }

    var body: some View {
        let card = OverlayLayout.sideCardFrame(target: anchor, size: QuestionCard.size(question: question, hint: hint),
                                               screen: space.bounds)
        ZStack(alignment: .topLeading) {
            QuestionCard(question: question, hint: hint).placed(in: card).allowsHitTesting(false)
            if drawBadges {
                ForEach(Array(badges.enumerated()), id: \.offset) { _, badge in
                    BadgeCircle(n: badge.n) { onBadge(badge.n) }
                        .placed(in: OverlayLayout.badgeFrame(for: space.local(badge.rect)))
                }
            }
        }
    }
}
