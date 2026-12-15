import AppKit
import SwiftUI

// Ghost cursors (PDF page 3): one per agent, a sage arrow with a pill name tag and its state
// ("A · replying" with a dot, a hollow dot when waiting, ✓ when done). The cursor glides to new
// positions with an ease-out curve and wiggles ±2 pt while its agent works but has not moved.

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

/// The arrow and its name tag, drawn with the arrow's tip at the view's top-left corner.
struct GhostCursorView: View {
    var agent: String
    var label: String
    var state: AgentState

    static func tagText(agent: String, label: String) -> String {
        label.isEmpty ? agent : "\(agent) · \(label)"
    }

    private var done: Bool { state == .done }

    var body: some View {
        ZStack(alignment: .topLeading) {
            CursorArrow()
                .fill(done ? Color(hex: 0xE2E6E8) : Color(hex: 0x9ABDB1))
                .overlay(CursorArrow().stroke(done ? Theme.faint : Theme.sageInk,
                                              style: StrokeStyle(lineWidth: 1.2, lineJoin: .round)))
                .frame(width: 14, height: 22)
            tag.offset(x: 18, y: 26)
        }
        .fixedSize()
        .accessibilityLabel("Agent \(GhostCursorView.tagText(agent: agent, label: label))")
    }

    private var tag: some View {
        HStack(spacing: 6) {
            glyph
            Text(GhostCursorView.tagText(agent: agent, label: label))
                .font(.system(size: Theme.fontSize, weight: .medium))
                .foregroundStyle(Theme.ink)
                .lineLimit(1)
                .fixedSize()
        }
        .padding(.horizontal, 10)
        .frame(height: 25)
        .background(Capsule().fill(Theme.pill).shadow(color: Theme.shadow, radius: 5, y: 2))
        .overlay(Capsule().strokeBorder(Theme.line, lineWidth: 1))
    }

    @ViewBuilder private var glyph: some View {
        switch state {
        case .done:
            Image(systemName: "checkmark")
                .font(.system(size: 9, weight: .bold))
                .foregroundStyle(Theme.sage)
        case .waiting:
            Circle().strokeBorder(Theme.faint, lineWidth: 1.2).frame(width: 7, height: 7)
        default:
            AgentDotView(state: state).frame(width: 6, height: 6)
        }
    }
}

/// Places a ghost cursor in one screen's space, gliding and wiggling over time.
struct GhostCursorMark: View {
    var agent: String
    var label: String
    var state: AgentState
    /// In global top-left coordinates.
    var glide: Glide
    var space: MarkSpace
    /// Changes when glides settle, so this body runs again and stops the timeline of an idle cursor.
    var settleTick = 0
    @Environment(\.motion) private var motion
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        // The overlay redraws when a glide settles (OverlayController), so `idle` is fresh then.
        if motion && !(state != .working && nowNs() >= glide.settledNs) {
            TimelineView(.animation(minimumInterval: 1.0 / 60)) { _ in
                let now = nowNs()
                cursor(at: reduceMotion ? glide.to : glide.position(at: now),
                       wiggle: reduceMotion ? 0 : wiggleOffset(state: state, glide: glide, nowNs: now))
            }
        } else {
            cursor(at: glide.to, wiggle: 0)
        }
    }

    private func cursor(at p: CGPoint, wiggle: CGFloat) -> some View {
        let local = space.local(x: p.x, y: p.y)
        return GhostCursorView(agent: agent, label: label, state: state)
            .offset(x: local.x + wiggle, y: local.y)
    }
}
