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

/// The pointer: tip at the top-left of its frame. A slimmer, modern take on the classic arrow; drawn
/// with round joins so its corners read soft at overlay size.
struct CursorArrow: Shape {
    /// The outline in a 12 × 19 box, tip at the origin.
    static let points: [(CGFloat, CGFloat)] = [(0, 0), (0, 16.4), (4.1, 12.9), (6.7, 18.9), (9.3, 17.8),
                                               (6.8, 11.9), (12, 11.9)]

    func path(in r: CGRect) -> Path {
        var p = Path()
        for (i, pt) in CursorArrow.points.enumerated() {
            let point = CGPoint(x: r.minX + pt.0 / 12 * r.width, y: r.minY + pt.1 / 18.9 * r.height)
            if i == 0 { p.move(to: point) } else { p.addLine(to: point) }
        }
        p.closeSubpath()
        return p
    }
}

/// Local to the display containing the tip. The tag tucks in at the pointer's tail, like a
/// collaborator's cursor, and moves only as far as it must to stay on screen without covering the
/// pointer. The arrow turns around only when the arrow itself would be clipped.
struct GhostCursorLayout {
    static let arrowSize = CGSize(width: 15, height: 23)
    static let tagHeight: CGFloat = 20
    /// Where the tag's near corner sits, from the tip: past the tail and under the wing, 2 pt clear of both.
    static let tuck = CGVector(dx: 14, dy: 21)

    let tip: CGPoint
    let arrow: CGRect
    let tag: CGRect
    /// The arrow turned left or up, near the right or bottom edge.
    let flipX: Bool
    let flipY: Bool

    init?(tip: CGPoint, in screen: CGRect, tagWidth: CGFloat) {
        guard screen.contains(tip) else { return nil }
        self.tip = tip
        let w = GhostCursorLayout.arrowSize.width, h = GhostCursorLayout.arrowSize.height
        flipX = tip.x + w > screen.maxX
        flipY = tip.y + h > screen.maxY
        arrow = CGRect(x: flipX ? tip.x - w : tip.x, y: flipY ? tip.y - h : tip.y, width: w, height: h)
        let safe = screen.insetBy(dx: OverlayLayout.screenMargin, dy: OverlayLayout.screenMargin)
        let width = min(tagWidth, 300, safe.width)
        let height = GhostCursorLayout.tagHeight
        let sx: CGFloat = flipX ? -1 : 1
        let sy: CGFloat = flipY ? -1 : 1
        // Tucked in at the tail, growing away from the tip.
        let near = CGPoint(x: tip.x + sx * GhostCursorLayout.tuck.dx, y: tip.y + sy * GhostCursorLayout.tuck.dy)
        var x = flipX ? near.x - width : near.x
        var y = flipY ? near.y - height : near.y
        // Tag width on screen beats the tuck: slide it along x.
        x = min(max(x, safe.minX), safe.maxX - width)
        let slid = flipX ? x + width > near.x : x < near.x
        if slid {
            // Slid back over the pointer's column: drop it clear of the whole arrow instead.
            y = flipY ? arrow.minY - 3 - height : arrow.maxY + 3
        }
        if y + height > safe.maxY || y < safe.minY {
            // No room on the tail's side: the other side of the arrow.
            y = flipY ? arrow.maxY + 3 : arrow.minY - 3 - height
        }
        y = min(max(y, safe.minY), safe.maxY - height)
        tag = CGRect(x: x, y: y, width: width, height: height)
    }

    /// The pointer as drawn, in the same space as `tip`.
    var pointer: Path {
        let base = CursorArrow().path(in: CGRect(origin: .zero, size: arrow.size))
        let t = CGAffineTransform(translationX: arrow.minX + (flipX ? arrow.width : 0),
                                  y: arrow.minY + (flipY ? arrow.height : 0))
            .scaledBy(x: flipX ? -1 : 1, y: flipY ? -1 : 1)
        return base.applying(t)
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

    /// What the tag says after its agent disc: the label without the "A · " it starts with, in
    /// sentence case.
    static func tagLabel(agent: String, text: String) -> String {
        let prefix = "\(agent) · "
        if text == agent { return "" }
        let label = text.hasPrefix(prefix) ? String(text.dropFirst(prefix.count)) : text
        return label.prefix(1).uppercased() + label.dropFirst()
    }

    private var tint: AgentColor { AgentColor.forAgent(agent) }

    var body: some View {
        let pointer = layout.pointer
        let label = GhostCursorView.tagLabel(agent: agent, text: text)
        ZStack(alignment: .topLeading) {
            // The pointer, built like the system's: a dark hairline outside a white edge, so the
            // agent's color holds on white pages as well as dark ones, and a soft lift.
            ZStack {
                pointer.stroke(Color.black.opacity(0.4), style: StrokeStyle(lineWidth: 3.5, lineJoin: .round))
                pointer.fill(tint.dark.color)
                pointer.stroke(Color.white, style: StrokeStyle(lineWidth: 1.5, lineJoin: .round))
            }
            .shadow(color: .black.opacity(0.25), radius: 1.5, x: 0, y: 1)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            CursorTag(agent: agent, label: label, state: state, tint: tint)
                .frame(width: layout.tag.width, height: layout.tag.height)
                .offset(x: layout.tag.minX, y: layout.tag.minY)
        }
        .accessibilityLabel("Agent \(text)")
    }
}

/// The name tag: a solid capsule in the agent's color, the agent's letter in a small ink disc that
/// also shows its state, then what it is doing.
struct CursorTag: View {
    var agent: String
    var label: String
    var state: AgentState
    var tint: AgentColor

    static let font = Font.system(size: 12, weight: .semibold)
    /// The agent's disc, 3 pt in from the tag's edge.
    static let disc: CGFloat = 14
    static let inset: CGFloat = 3
    /// The disc, the gap after it and the side padding: the tag's width beyond its words.
    static let chrome: CGFloat = inset + disc + 6 + 10

    static func width(label: String) -> CGFloat {
        label.isEmpty ? disc + 2 * inset : TextMetrics.width(label, size: 12, weight: .semibold) + chrome + 2
    }

    var body: some View {
        let ink = Accent.onAccent.color
        HStack(spacing: 6) {
            StateDisc(agent: agent, state: state, tint: tint)
                .frame(width: CursorTag.disc, height: CursorTag.disc)
            if !label.isEmpty {
                Text(verbatim: label)
                    .font(CursorTag.font)
                    .foregroundStyle(ink)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
        }
        .padding(.leading, CursorTag.inset)
        .padding(.trailing, label.isEmpty ? CursorTag.inset : 10)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .background(Capsule().fill(tint.dark.color))
        .overlay(Capsule().strokeBorder(Color.black.opacity(0.12), lineWidth: 0.5))
        .shadow(color: .black.opacity(0.18), radius: 2, x: 0, y: 1)
    }
}

/// The agent's letter on an ink disc, swapped for its state when it is not simply working.
struct StateDisc: View {
    var agent: String
    var state: AgentState
    var tint: AgentColor

    var body: some View {
        let ink = Accent.onAccent.color
        let glyph = Font.system(size: 8, weight: .heavy)
        ZStack {
            switch state {
            case .working:
                Circle().fill(ink)
                Text(verbatim: agent).font(.system(size: 9, weight: .bold, design: .rounded))
                    .foregroundStyle(tint.dark.color)
            case .waiting:
                Circle().strokeBorder(ink, lineWidth: 1.5)
                Text(verbatim: agent).font(.system(size: 9, weight: .bold, design: .rounded)).foregroundStyle(ink)
            case .done:
                Circle().fill(ink)
                Image(systemName: "checkmark").font(glyph).foregroundStyle(tint.dark.color)
            case .paused:
                Circle().fill(ink)
                Image(systemName: "pause.fill").font(.system(size: 6.5, weight: .heavy)).foregroundStyle(tint.dark.color)
            case .confirm:
                Circle().fill(Theme.amber)
                Text(verbatim: agent).font(.system(size: 9, weight: .bold, design: .rounded)).foregroundStyle(ink)
            case .failed:
                Circle().fill(Theme.error)
                Image(systemName: "exclamationmark").font(glyph).foregroundStyle(ink)
            }
        }
    }
}

/// The trail behind a gliding cursor: a contrail that fades out toward where it came from.
struct CursorTrail: View {
    var points: [CGPoint]
    var tint: AgentColor
    var bounds: CGSize

    var body: some View {
        if let first = points.first, let last = points.last, points.count > 1, bounds.width > 0, bounds.height > 0 {
            let path = Path { p in p.addLines(points) }
            let gradient = LinearGradient(
                colors: [tint.dark.alpha(0).color, tint.dark.mixed(with: .black, 0.12).alpha(0.8).color],
                startPoint: UnitPoint(x: first.x / bounds.width, y: first.y / bounds.height),
                endPoint: UnitPoint(x: last.x / bounds.width, y: last.y / bounds.height))
            path.stroke(gradient, style: StrokeStyle(lineWidth: 3.5, lineCap: .round, lineJoin: .round))
        }
    }
}

/// Where a click lands: one ring that grows out of the tip and fades.
struct LandingPulse: View {
    var at: CGPoint
    var progress: Double
    var tint: AgentColor

    var body: some View {
        let t = CGFloat(easeOut(progress))
        let r = 4 + 16 * t
        Circle()
            .stroke(tint.dark.color, lineWidth: 2.5 * (1 - t) + 0.5)
            .frame(width: 2 * r, height: 2 * r)
            .opacity(0.85 * (1 - progress))
            .offset(x: at.x - r, y: at.y - r)
    }
}

/// Only travel between targets and a click's pulse need animation. The tag shows the agent's state.
struct GhostCursorMark: View {
    var agent: String
    var label: String
    var state: AgentState
    /// In global top-left coordinates.
    var glide: Glide
    var space: MarkSpace
    /// Changes when glides settle so even a busy agent stops its timeline.
    var settleTick = 0
    /// A fixed moment to draw (snapshots of a glide in flight); nil draws now.
    var frozenNs: UInt64? = nil
    @Environment(\.motion) private var motion
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let text = GhostCursorView.tagText(agent: agent, label: label)
        // Measure outside the animation loop.
        let width = CursorTag.width(label: GhostCursorView.tagLabel(agent: agent, text: text))
        if let frozenNs {
            frame(at: frozenNs, text: text, width: width)
        } else if glide.animates(at: nowNs(), motion: motion, reduceMotion: reduceMotion) {
            TimelineView(.animation(minimumInterval: 1.0 / 60)) { _ in
                frame(at: nowNs(), text: text, width: width)
            }
        } else {
            cursor(at: glide.to, text: text, width: width)
        }
    }

    @ViewBuilder private func frame(at now: UInt64, text: String, width: CGFloat) -> some View {
        let tint = AgentColor.forAgent(agent)
        ZStack(alignment: .topLeading) {
            CursorTrail(points: glide.trail(at: now).map { space.local(x: $0.x, y: $0.y) }, tint: tint,
                        bounds: space.bounds.size)
            if let landing = glide.landing(at: now) {
                LandingPulse(at: space.local(x: glide.to.x, y: glide.to.y), progress: landing, tint: tint)
            }
            cursor(at: glide.position(at: now), text: text, width: width)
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
