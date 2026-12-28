import AppKit
import QuartzCore
import SwiftUI

// The small marks that move for as long as Wingsuit works: the spinner and the acting mark's breath.
//
// Core Animation runs them, in the render server. Redrawing them from SwiftUI on every frame
// (`TimelineView(.animation)`) took 9–14% of a CPU core for a 13 pt glyph; this takes 0.02%.

/// A movement that repeats until the mark goes away.
enum MarkLoop {
    /// A slow, soft fall and rise of the opacity: a pill at work looks alive without moving.
    case breath
    /// One clockwise turn after another.
    case spin

    /// The loop's key on its layer.
    static let key = "wingsuit.loop"

    /// Seconds until the loop is back where it began.
    var cycle: Double {
        switch self {
        case .breath: return 2.2
        case .spin: return 0.9
        }
    }

    /// The endless animation as it stands at `time` (seconds on the uptime clock), so a mark that is
    /// drawn again carries on instead of starting over.
    func animation(at time: Double) -> CABasicAnimation {
        let loop: CABasicAnimation
        switch self {
        case .breath:
            loop = CABasicAnimation(keyPath: "opacity")
            loop.fromValue = 1.0
            loop.toValue = 0.6
            loop.autoreverses = true
            loop.duration = cycle / 2
            loop.timingFunction = CAMediaTimingFunction(controlPoints: 0.37, 0, 0.63, 1)  // a sine
        case .spin:
            loop = CABasicAnimation(keyPath: "transform.rotation.z")
            loop.fromValue = 0.0
            loop.toValue = -2 * Double.pi  // clockwise: a layer's y axis points up
            loop.duration = cycle
        }
        loop.repeatCount = .infinity
        loop.timeOffset = time.truncatingRemainder(dividingBy: cycle)
        loop.isRemovedOnCompletion = false
        return loop
    }
}

/// `content`, looping. Give it a frame: it fills what it is offered. `ImageRenderer` cannot draw it,
/// so snapshots (`\.motion` off) use the still content.
struct LoopingMark<Content: View>: NSViewRepresentable {
    var loop: MarkLoop
    @ViewBuilder var content: Content

    func makeNSView(context: Context) -> LoopingView {
        LoopingView(loop: loop, content: NSHostingView(rootView: AnyView(content)))
    }

    func updateNSView(_ view: LoopingView, context: Context) { view.content.rootView = AnyView(content) }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: LoopingView, context: Context) -> CGSize? {
        proposal.replacingUnspecifiedDimensions()
    }
}

/// Draws the content once and leaves the movement to a layer.
///
/// The layer that moves belongs to a view without a size, at the middle of the mark. AppKit keeps a
/// view's layer anchored at its corner, and a mark turned about its corner circles around it. With no
/// size, the corner is the middle.
final class LoopingView: NSView {
    let content: NSHostingView<AnyView>
    private let pivot = NSView(frame: .zero)
    private let loop: MarkLoop

    init(loop: MarkLoop, content: NSHostingView<AnyView>) {
        self.loop = loop
        self.content = content
        super.init(frame: .zero)
        content.sizingOptions = []
        pivot.wantsLayer = true
        pivot.addSubview(content)
        addSubview(pivot)
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not used") }

    /// The pill under the mark takes the clicks and the drags.
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        run()
    }

    override func layout() {
        super.layout()
        pivot.frame = CGRect(x: bounds.midX, y: bounds.midY, width: 0, height: 0)
        content.frame = CGRect(x: -bounds.width / 2, y: -bounds.height / 2, width: bounds.width, height: bounds.height)
        run()
    }

    private func run() {
        guard window != nil, let layer = pivot.layer, layer.animation(forKey: MarkLoop.key) == nil else { return }
        layer.add(loop.animation(at: CACurrentMediaTime()), forKey: MarkLoop.key)
    }
}
