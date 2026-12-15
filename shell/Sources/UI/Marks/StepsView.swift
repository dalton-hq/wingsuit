import SwiftUI

// Numbered steps (PDF page 3): the path before it is taken, "① File › ② Export › ③ PDF".
// Steps with a rect also get their number on the target itself.

/// A sage-wash number disc: steps and badges share it.
struct NumberDisc: View {
    var n: UInt32
    var size: CGFloat = 22

    var body: some View {
        Text("\(n)")
            .font(.system(size: size * 0.55, weight: .bold))
            .foregroundStyle(Theme.sageInk)
            .frame(width: size, height: size)
            .background(Circle().fill(Theme.sageWash))
            .overlay(Circle().strokeBorder(Theme.sageLine, lineWidth: 1))
    }
}

/// The breadcrumb strip in a quiet card.
struct StepsStrip: View {
    var steps: [Step]

    static func size(_ steps: [Step]) -> CGSize {
        let labels = steps.reduce(CGFloat(0)) { $0 + TextMetrics.width($1.label, size: 14) }
        let items = CGFloat(steps.count) * (22 + 8) + CGFloat(max(steps.count - 1, 0)) * (8 + 7 + 8)
        return CGSize(width: labels + items + 28, height: 40)
    }

    var body: some View {
        HStack(spacing: 8) {
            ForEach(Array(steps.enumerated()), id: \.offset) { i, step in
                if i > 0 {
                    Image(systemName: "chevron.right")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(Color(hex: 0xA3A7AA))
                        .frame(width: 7)
                }
                HStack(spacing: 8) {
                    NumberDisc(n: step.n)
                    Text(step.label)
                        .font(.system(size: 14))
                        .foregroundStyle(Theme.ink)
                        .lineLimit(1)
                        .fixedSize()
                }
            }
        }
        .padding(.horizontal, 14)
        .frame(height: 40)
        .background(Capsule().fill(Theme.pill).shadow(color: Theme.shadow, radius: 8, y: 3))
        .overlay(Capsule().strokeBorder(Theme.line, lineWidth: 1))
    }
}

struct StepsMark: View {
    var steps: [Step]
    var space: MarkSpace

    var body: some View {
        let size = StepsStrip.size(steps)
        let first = steps.compactMap(\.rect).first.map(space.local)
        let strip = first.map { OverlayLayout.belowFrame(target: $0, size: size, screen: space.bounds) }
            ?? OverlayLayout.unanchoredFrame(size: size, screen: space.bounds)
        ZStack(alignment: .topLeading) {
            ForEach(Array(steps.enumerated()), id: \.offset) { _, step in
                if let rect = step.rect {
                    NumberDisc(n: step.n).placed(in: OverlayLayout.badgeFrame(for: space.local(rect)).insetBy(dx: -1, dy: -1))
                }
            }
            StepsStrip(steps: steps).placed(in: strip)
        }
        .allowsHitTesting(false)
    }
}
