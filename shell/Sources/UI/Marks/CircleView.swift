import SwiftUI

// Circle (teach mode, and the agent's "look here"): a ring around where to click. It draws itself once,
// clockwise from the top-right corner, with the glide mark's dot riding the head of the stroke; the
// dot fades as the stroke closes, so the ring rests as a clean loop. A gradient stroke on a thin
// white rim with a tight shadow keeps it crisp over any app, light or dark, without covering the target.

/// A ring's shape: a rounded rectangle whose path starts and ends at its top-right corner.
struct RingGeometry {
    /// The ring stands 6 pt off its target, so a 12 pt corner follows a native control's 6 pt one.
    static let maxRadius: CGFloat = 12
    let ring: CGRect
    let radius: CGFloat

    init(ring: CGRect) {
        self.ring = ring
        radius = min(min(ring.width, ring.height) / 2, RingGeometry.maxRadius)
    }

    /// Clockwise on screen (y grows down), from halfway round the top-right corner back to it.
    var path: Path {
        let r = radius, f = ring
        let tr = CGPoint(x: f.maxX - r, y: f.minY + r), br = CGPoint(x: f.maxX - r, y: f.maxY - r)
        let bl = CGPoint(x: f.minX + r, y: f.maxY - r), tl = CGPoint(x: f.minX + r, y: f.minY + r)
        var p = Path()
        p.move(to: CGPoint(x: tr.x + r * cos(-.pi / 4), y: tr.y + r * sin(-.pi / 4)))
        p.addRelativeArc(center: tr, radius: r, startAngle: .degrees(-45), delta: .degrees(45))
        p.addLine(to: CGPoint(x: f.maxX, y: br.y))
        p.addRelativeArc(center: br, radius: r, startAngle: .degrees(0), delta: .degrees(90))
        p.addLine(to: CGPoint(x: bl.x, y: f.maxY))
        p.addRelativeArc(center: bl, radius: r, startAngle: .degrees(90), delta: .degrees(90))
        p.addLine(to: CGPoint(x: f.minX, y: tl.y))
        p.addRelativeArc(center: tl, radius: r, startAngle: .degrees(180), delta: .degrees(90))
        p.addLine(to: CGPoint(x: tr.x, y: f.minY))
        p.addRelativeArc(center: tr, radius: r, startAngle: .degrees(-90), delta: .degrees(45))
        return p
    }

    /// Where the stroke's head is when `progress` (0…1) of it is drawn.
    func head(at progress: CGFloat) -> CGPoint {
        let start = CGPoint(x: ring.maxX - radius + radius * cos(-.pi / 4),
                            y: ring.minY + radius + radius * sin(-.pi / 4))
        guard progress > 0 else { return start }
        return path.trimmedPath(from: 0, to: min(progress, 1)).currentPoint ?? start
    }
}

/// The drawn part of a ring, in its own frame.
struct RingStroke: Shape {
    var progress: CGFloat
    var animatableData: CGFloat {
        get { progress }
        set { progress = newValue }
    }

    func path(in rect: CGRect) -> Path {
        RingGeometry(ring: rect).path.trimmedPath(from: 0, to: progress)
    }
}

/// The dot at the ring's head.
struct RingHead: Shape {
    var progress: CGFloat
    var radius: CGFloat = 3.6
    var animatableData: CGFloat {
        get { progress }
        set { progress = newValue }
    }

    /// The dot is there while the stroke draws and fades over its last 15%.
    static func opacity(at progress: CGFloat) -> Double {
        let t = min(max((progress - 0.85) / 0.15, 0), 1)
        return Double(1 - t * t * (3 - 2 * t))
    }

    func path(in rect: CGRect) -> Path {
        let c = RingGeometry(ring: rect).head(at: progress)
        return Path(ellipseIn: CGRect(x: c.x - radius, y: c.y - radius, width: 2 * radius, height: 2 * radius))
    }
}

/// The dot's fade, read off the animated progress (not the target value), so it goes only at the end.
struct RingHeadFade: ViewModifier, Animatable {
    var progress: CGFloat
    var animatableData: CGFloat {
        get { progress }
        set { progress = newValue }
    }

    func body(content: Content) -> some View {
        content.opacity(RingHead.opacity(at: progress))
    }
}

struct CircleMark: View {
    /// The target, in this screen's top-left space.
    var target: CGRect

    /// How far the ring stands off the target.
    static let pad: CGFloat = 6
    static let drawSeconds = 0.62

    static func ringFrame(for target: CGRect) -> CGRect {
        target.insetBy(dx: -pad, dy: -pad)
    }

    @Environment(\.motion) private var motion
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var drawn: CGFloat = 0

    var body: some View {
        let ring = CircleMark.ringFrame(for: target)
        let animated = motion && !reduceMotion
        let p = animated ? drawn : 1
        let stroke = AngularGradient(colors: [Accent.markStart.color, Accent.markEnd.color, Accent.markStart.color],
                                     center: .center, startAngle: .degrees(-45), endAngle: .degrees(315))
        ZStack {
            // The white rim and its tight shadow: the edge every mark shares, so it holds on any content.
            ZStack {
                RingStroke(progress: p)
                    .stroke(Color.white, style: StrokeStyle(lineWidth: 5, lineCap: .round))
                RingHead(progress: p, radius: 5.5).fill(Color.white).modifier(RingHeadFade(progress: p))
            }
            .shadow(color: .black.opacity(0.22), radius: 1.5, x: 0, y: 0.5)
            RingStroke(progress: p)
                .stroke(stroke, style: StrokeStyle(lineWidth: 3, lineCap: .round))
            // The logo's dot rides the head while it draws, then fades out.
            RingHead(progress: p, radius: 4).fill(Accent.markEnd.color).modifier(RingHeadFade(progress: p))
        }
        .placed(in: ring)
        .allowsHitTesting(false)
        .onAppear {
            guard animated else { return }
            withAnimation(.timingCurve(0.22, 0.75, 0.2, 1, duration: CircleMark.drawSeconds)) { drawn = 1 }
        }
    }
}
