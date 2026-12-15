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

// MARK: - Options (an ask about things with no place on screen)

/// An ask about choices with no on-screen frame (apps): the card lists them as numbered lines under the
/// question, and sits by the bar instead of at a window corner. Each line takes clicks in its own panel.
enum OptionsCard {
    static let rowHeight: CGFloat = 28
    static let padding: CGFloat = 12
    static let questionHeight: CGFloat = 20
    static let hintHeight: CGFloat = 18
    static let gap: CGFloat = 6
    static let discSize: CGFloat = 20

    static func size(question: String, hint: String, options: [String]) -> CGSize {
        let line = options.map { discSize + 8 + TextMetrics.width($0) }.max() ?? 0
        let w = max(TextMetrics.width(question, weight: .semibold), TextMetrics.width(hint), line)
        let rows = CGFloat(options.count) * rowHeight
        return CGSize(width: max(w + 30, 248),
                      height: padding + questionHeight + gap + rows + gap + hintHeight + padding)
    }

    /// Beside a real anchor; with an empty one, bottom centre above the bar.
    static func frame(anchor: CGRect, question: String, hint: String, options: [String], screen: CGRect) -> CGRect {
        let size = size(question: question, hint: hint, options: options)
        guard anchor.width > 0, anchor.height > 0 else { return OverlayLayout.unanchoredFrame(size: size, screen: screen) }
        return OverlayLayout.sideCardFrame(target: anchor, size: size, screen: screen)
    }

    /// Line `i` (from 0) inside `card`.
    static func rowFrame(_ i: Int, card: CGRect) -> CGRect {
        CGRect(x: card.minX + padding - 4, y: card.minY + padding + questionHeight + gap + CGFloat(i) * rowHeight,
               width: card.width - 2 * (padding - 4), height: rowHeight)
    }
}

/// One numbered line: a tap answers with its number.
struct OptionRow: View {
    var n: UInt32
    var label: String
    var onTap: () -> Void = {}

    var body: some View {
        Button(action: onTap) {
            HStack(spacing: 8) {
                NumberDisc(n: n, size: OptionsCard.discSize)
                Text(label).font(Theme.font).foregroundStyle(Theme.ink).lineLimit(1)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 4)
            .frame(height: OptionsCard.rowHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Choice \(n), \(label)")
    }
}

struct OptionsMark: View {
    var badges: [Badge]
    var options: [String]
    var question: String
    var hint: String
    /// The region the choices are in, in this screen's top-left space; `.zero` puts the card by the bar.
    var anchor: CGRect
    var space: MarkSpace
    /// False on the click-through layer: the lines are drawn by their clickable panels.
    var drawRows: Bool
    var onBadge: (UInt32) -> Void = { _ in }

    var body: some View {
        let card = OptionsCard.frame(anchor: anchor, question: question, hint: hint, options: options,
                                     screen: space.bounds)
        ZStack(alignment: .topLeading) {
            VStack(alignment: .leading, spacing: 0) {
                Text(question).font(Theme.fontStrong).foregroundStyle(Theme.ink).lineLimit(1)
                    .frame(height: OptionsCard.questionHeight)
                Spacer(minLength: 0)
                Text(hint).font(Theme.font).foregroundStyle(Theme.muted).lineLimit(1)
                    .frame(height: OptionsCard.hintHeight)
            }
            .padding(OptionsCard.padding)
            .frame(width: card.width, height: card.height, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 10).fill(Theme.pill).shadow(color: Theme.shadow, radius: 8, y: 3))
            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Theme.line, lineWidth: 1))
            .placed(in: card)
            .allowsHitTesting(false)
            if drawRows {
                ForEach(Array(zip(badges, options).enumerated()), id: \.offset) { i, pair in
                    OptionRow(n: pair.0.n, label: pair.1) { onBadge(pair.0.n) }
                        .placed(in: OptionsCard.rowFrame(i, card: card))
                }
            }
        }
    }
}
