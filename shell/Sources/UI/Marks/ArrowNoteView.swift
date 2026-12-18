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
            .foregroundStyle(Theme.text)
            .lineSpacing(2)
            .frame(maxWidth: NoteCard.maxTextWidth, alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
            .padding(NoteCard.padding)
            .glass(cornerRadius: 10)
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

    @Environment(\.motion) private var motion
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var drawn: CGFloat = 0

    var body: some View {
        let l = ArrowNoteMark.layout(target: target, text: text, screen: screen)
        let leader = Leader(from: l.from, to: l.to)
        let animated = motion && !reduceMotion
        let p = animated ? drawn : 1
        let w = max(screen.width, 1), h = max(screen.height, 1)
        let fade = LinearGradient(colors: [Accent.markStart.color, Accent.markEnd.color],
                                  startPoint: UnitPoint(x: (l.from.x - screen.minX) / w, y: (l.from.y - screen.minY) / h),
                                  endPoint: UnitPoint(x: (l.to.x - screen.minX) / w, y: (l.to.y - screen.minY) / h))
        let anchor = CGRect(x: l.from.x - 3.5, y: l.from.y - 3.5, width: 7, height: 7)
        ZStack(alignment: .topLeading) {
            // The white rim and its shadow, under the line, its start dot and its head.
            ZStack(alignment: .topLeading) {
                LeaderLine(leader: leader, progress: p)
                    .stroke(Color.white, style: StrokeStyle(lineWidth: 5.5, lineCap: .round))
                Path(ellipseIn: anchor.insetBy(dx: -1.5, dy: -1.5)).fill(Color.white)
                LeaderHead(leader: leader, progress: p)
                    .stroke(Color.white, style: StrokeStyle(lineWidth: 3.5, lineJoin: .round))
            }
            .shadow(color: .black.opacity(0.28), radius: 2.5, x: 0, y: 1.2)
            LeaderLine(leader: leader, progress: p)
                .stroke(fade, style: StrokeStyle(lineWidth: 2.5, lineCap: .round))
            // Where it leaves the note: the mark's dot, small.
            Path(ellipseIn: anchor).fill(Accent.markStart.color)
            // The head rides the line out and lands on the field.
            LeaderHead(leader: leader, progress: p)
                .fill(Accent.markEnd.color)
                .overlay(LeaderHead(leader: leader, progress: p)
                    .stroke(Accent.markEnd.color, style: StrokeStyle(lineWidth: 1, lineJoin: .round)))
            NoteCard(text: text).placed(in: l.card)
        }
        .allowsHitTesting(false)
        .onAppear {
            guard animated else { return }
            withAnimation(.timingCurve(0.3, 0.7, 0.2, 1, duration: 0.5)) { drawn = 1 }
        }
    }
}

/// A gentle curve from `from` to `to`: it rises off the note and comes down into the target, like
/// a hand pointing, not a ruler.
struct Leader: Equatable {
    var from: CGPoint
    var to: CGPoint

    var control: CGPoint {
        let dx = to.x - from.x, dy = to.y - from.y
        let length = hypot(dx, dy)
        guard length > 0 else { return from }
        var nx = dy / length, ny = -dx / length
        if ny > 0 || (ny == 0 && nx < 0) { (nx, ny) = (-nx, -ny) }  // bow up, or right when vertical
        let bend = min(length * 0.42, 40)
        return CGPoint(x: (from.x + to.x) / 2 + nx * bend, y: (from.y + to.y) / 2 + ny * bend)
    }

    func point(at t: CGFloat) -> CGPoint {
        let t = min(max(t, 0), 1), c = control
        let a = (1 - t) * (1 - t), b = 2 * (1 - t) * t, d = t * t
        return CGPoint(x: a * from.x + b * c.x + d * to.x, y: a * from.y + b * c.y + d * to.y)
    }

    /// The unit direction of travel at `t`.
    func direction(at t: CGFloat) -> CGVector {
        let t = min(max(t, 0), 1), c = control
        let dx = 2 * (1 - t) * (c.x - from.x) + 2 * t * (to.x - c.x)
        let dy = 2 * (1 - t) * (c.y - from.y) + 2 * t * (to.y - c.y)
        let l = max(hypot(dx, dy), 0.0001)
        return CGVector(dx: dx / l, dy: dy / l)
    }

    /// The curve from its start to `t`, stopping short of the head so the line never pokes past it.
    func path(to t: CGFloat, shortBy gap: CGFloat = 0) -> Path {
        let steps = 32
        let length = hypot(to.x - from.x, to.y - from.y)
        let end = max(0, t - (length > 0 ? gap / length : 0))
        var p = Path()
        guard end > 0 else { return p }
        p.move(to: from)
        for i in 1...steps { p.addLine(to: point(at: end * CGFloat(i) / CGFloat(steps))) }
        return p
    }
}

struct LeaderLine: Shape {
    var leader: Leader
    var progress: CGFloat
    var animatableData: CGFloat {
        get { progress }
        set { progress = newValue }
    }

    func path(in _: CGRect) -> Path { leader.path(to: progress, shortBy: 6) }
}

/// A solid arrowhead with a notched back, its tip at the leader's point for `progress`.
struct LeaderHead: Shape {
    var leader: Leader
    var progress: CGFloat
    var length: CGFloat = 12.5
    var width: CGFloat = 11.5
    var animatableData: CGFloat {
        get { progress }
        set { progress = newValue }
    }

    func path(in _: CGRect) -> Path {
        let tip = leader.point(at: progress), d = leader.direction(at: progress)
        let n = CGVector(dx: -d.dy, dy: d.dx)
        func at(_ back: CGFloat, _ side: CGFloat) -> CGPoint {
            CGPoint(x: tip.x - d.dx * back + n.dx * side, y: tip.y - d.dy * back + n.dy * side)
        }
        var p = Path()
        p.move(to: tip)
        p.addLine(to: at(length, width / 2))
        p.addLine(to: at(length * 0.72, 0))
        p.addLine(to: at(length, -width / 2))
        p.closeSubpath()
        return p
    }
}
