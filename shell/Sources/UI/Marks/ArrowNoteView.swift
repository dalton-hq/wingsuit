import SwiftUI

// Arrow and note (PDF page 3): a short sage arrow pointing at a field, from a note card saying what
// goes in it.

/// A quiet card with one or two lines of text. Also the Note mark and the arrow's note.
struct NoteCard: View {
    var text: String
    static let maxTextWidth: CGFloat = 180
    static let padding = EdgeInsets(top: 9, leading: 13, bottom: 9, trailing: 13)

    static func size(_ text: String) -> CGSize {
        let t = TextMetrics.size(text, maxWidth: maxTextWidth)
        return CGSize(width: t.width + padding.leading + padding.trailing, height: t.height + padding.top + padding.bottom)
    }

    var body: some View {
        Text(text)
            .font(Theme.font)
            .foregroundStyle(Theme.ink)
            .lineSpacing(2)
            .frame(maxWidth: NoteCard.maxTextWidth, alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
            .padding(NoteCard.padding)
            .background(RoundedRectangle(cornerRadius: 10).fill(Theme.pill).shadow(color: Theme.shadow, radius: 8, y: 3))
            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Theme.line, lineWidth: 1))
    }
}

struct ArrowNoteMark: View {
    var target: CGRect
    var text: String
    var screen: CGRect

    static let arrowLength: CGFloat = 56
    static let arrowGap: CGFloat = 12

    /// The note card's frame and the arrow's start and end (the end touches near the target).
    static func layout(target: CGRect, text: String, screen: CGRect) -> (card: CGRect, from: CGPoint, to: CGPoint) {
        let size = NoteCard.size(text)
        let card = OverlayLayout.sideCardFrame(target: target, size: size, screen: screen,
                                               gap: arrowLength + 2 * arrowGap)
        if card.minX >= target.maxX {
            return (card, CGPoint(x: card.minX - arrowGap, y: target.midY), CGPoint(x: target.maxX + arrowGap, y: target.midY))
        }
        if card.maxX <= target.minX {
            return (card, CGPoint(x: card.maxX + arrowGap, y: target.midY), CGPoint(x: target.minX - arrowGap, y: target.midY))
        }
        if card.minY >= target.maxY {
            return (card, CGPoint(x: target.midX, y: card.minY - arrowGap), CGPoint(x: target.midX, y: target.maxY + 4))
        }
        return (card, CGPoint(x: target.midX, y: card.maxY + arrowGap), CGPoint(x: target.midX, y: target.minY - 4))
    }

    var body: some View {
        let l = ArrowNoteMark.layout(target: target, text: text, screen: screen)
        ZStack(alignment: .topLeading) {
            Arrow(from: l.from, to: l.to)
                .stroke(Theme.sage, style: StrokeStyle(lineWidth: 2, lineCap: .round, lineJoin: .round))
            NoteCard(text: text).placed(in: l.card)
        }
        .allowsHitTesting(false)
    }
}

/// A straight arrow with an open head at `to`, in absolute coordinates of its container.
struct Arrow: Shape {
    var from: CGPoint
    var to: CGPoint
    var head: CGFloat = 9

    func path(in _: CGRect) -> Path {
        var p = Path()
        p.move(to: from)
        p.addLine(to: to)
        let angle = Double(atan2(to.y - from.y, to.x - from.x))
        for side in [-1.0, 1.0] {
            let a = angle + .pi - side * .pi / 4
            p.move(to: to)
            p.addLine(to: CGPoint(x: to.x + head * CGFloat(cos(a)), y: to.y + head * CGFloat(sin(a))))
        }
        return p
    }
}
