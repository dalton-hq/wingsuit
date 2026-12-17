import AppKit
import SwiftUI

// Ghost cursors (PDF page 3): one per agent, a colored arrow with a pill name tag and its state
// ("A · replying" with a dot, a hollow dot when waiting, ✓ when done). The cursor glides to new
// positions with an ease-out curve and stays still between targets.

/// Text sizes for cards whose frame must be known before they are drawn (placement, panels).
enum TextMetrics {
    static func size(_ text: String, size: CGFloat = Theme.fontSize, weight: NSFont.Weight = .regular,
                     maxWidth: CGFloat = .greatestFiniteMagnitude) -> CGSize {
        let font = NSFont.systemFont(ofSize: size, weight: weight)
        let rect = (text as NSString).boundingRect(
            with: CGSize(width: maxWidth, height: .greatestFiniteMagnitude),
            options: [.usesLineFragmentOrigin, .usesFontLeading], attributes: [.font: font])
        return CGSize(width: ceil(rect.width), height: ceil(rect.height))
    }

    static func width(_ text: String, size: CGFloat = Theme.fontSize, weight: NSFont.Weight = .regular) -> CGFloat {
        self.size(text, size: size, weight: weight).width
    }
}

/// The classic pointer: tip at the top-left of its frame.
struct CursorArrow: Shape {
    func path(in r: CGRect) -> Path {
        // A 12×19 pointer, scaled to the frame.
        let pts: [(CGFloat, CGFloat)] = [(0, 0), (0, 16.2), (3.9, 12.6), (6.6, 18.8), (9.2, 17.7),
                                         (6.5, 11.6), (11.6, 11.6)]
        var p = Path()
        for (i, pt) in pts.enumerated() {
            let point = CGPoint(x: r.minX + pt.0 / 11.6 * r.width, y: r.minY + pt.1 / 18.8 * r.height)
            if i == 0 { p.move(to: point) } else { p.addLine(to: point) }
        }
        p.closeSubpath()
        return p
    }
}

/// Local to the display containing the tip. Pin the label to the right margin as it
/// approaches the edge. Only reverse the arrow when the arrow itself would be clipped.
struct GhostCursorLayout {
    let tip: CGPoint
    let arrow: CGRect
    let tag: CGRect

    init?(tip: CGPoint, in screen: CGRect, tagWidth: CGFloat) {
        guard screen.contains(tip) else { return nil }
        self.tip = tip
        let w: CGFloat = 14, h: CGFloat = 22
        arrow = CGRect(x: tip.x + w <= screen.maxX ? tip.x : tip.x - w,
                       y: tip.y + h <= screen.maxY ? tip.y : tip.y - h, width: w, height: h)
        let safe = screen.insetBy(dx: OverlayLayout.screenMargin, dy: OverlayLayout.screenMargin)
        let width = min(tagWidth, 300, safe.width)
        let height: CGFloat = 25
        let x = min(tip.x + w + 4, safe.maxX - width)
        let below = tip.y + h + 4
        let y = below + height <= safe.maxY ? below : max(safe.minY, tip.y - h - 4 - height)
        tag = CGRect(x: x, y: y, width: width, height: height)
    }
}

/// Both pieces share one coordinate space, even when the label sits above the tip.
struct GhostCursorView: View {
    var agent: String
    var text: String
    var state: AgentState
    var layout: GhostCursorLayout

    static func tagText(agent: String, label: String) -> String {
        if label.isEmpty || label == agent { return agent }
        let prefix = "\(agent) · "
        return label.hasPrefix(prefix) ? label : prefix + label
    }

    private var tint: AgentColor { AgentColor.forAgent(agent) }

    var body: some View {
        ZStack(alignment: .topLeading) {
            CursorArrow()
                .fill(tint.dark.color)
                .overlay(CursorArrow().stroke(Accent.onAccent.color,
                                              style: StrokeStyle(lineWidth: 1.2, lineJoin: .round)))
                .scaleEffect(x: layout.arrow.minX < layout.tip.x ? -1 : 1,
                             y: layout.arrow.minY < layout.tip.y ? -1 : 1)
                .placed(in: layout.arrow)
            tag.placed(in: layout.tag)
        }
        .accessibilityLabel("Agent \(text)")
    }

    private var tag: some View {
        HStack(spacing: 6) {
            AgentDotView(agent: agent, state: state)
                .frame(width: 8, height: 8).frame(width: 10, height: 10)
            Text("\(Text(verbatim: agent).foregroundStyle(tint.ink))\(Text(verbatim: String(text.dropFirst(agent.count))))")
                .font(.system(size: Theme.fontSize, weight: .medium))
                .foregroundStyle(Theme.text)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .padding(.horizontal, 10)
        .frame(width: layout.tag.width, height: layout.tag.height)
        .glass(Capsule(), border: tint.ink.opacity(0.48))
    }
}

/// Only travel between targets needs animation. The tag shows the agent's state.
struct GhostCursorMark: View {
    var agent: String
    var label: String
    var state: AgentState
    /// In global top-left coordinates.
    var glide: Glide
    var space: MarkSpace
    /// Changes when glides settle so even a busy agent stops its timeline.
    var settleTick = 0
    @Environment(\.motion) private var motion
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let text = GhostCursorView.tagText(agent: agent, label: label)
        // Measure outside the animation loop. Glyph, gap, padding and rounding allowance.
        let width = TextMetrics.width(text, weight: .medium) + 10 + 6 + 20 + 2
        if glide.animates(at: nowNs(), motion: motion, reduceMotion: reduceMotion) {
            TimelineView(.animation(minimumInterval: 1.0 / 60)) { _ in
                cursor(at: glide.position(at: nowNs()), text: text, width: width)
            }
        } else {
            cursor(at: glide.to, text: text, width: width)
        }
    }

    @ViewBuilder private func cursor(at p: CGPoint, text: String, width: CGFloat) -> some View {
        let local = space.local(x: p.x, y: p.y)
        if let layout = GhostCursorLayout(tip: local, in: space.bounds, tagWidth: width) {
            GhostCursorView(agent: agent, text: text, state: state, layout: layout)
                .transaction { $0.animation = nil }  // other marks fading must not animate the tip or tag
        }
    }
}
