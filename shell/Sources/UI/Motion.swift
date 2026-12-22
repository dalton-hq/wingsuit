import AppKit
import SwiftUI

// Motion (glass doc § Motion). Each choice is a plain value so tests can check it; `.animation`
// turns it into SwiftUI's. With Reduce Motion on, everything is a 0.15 s fade: no scale, blur or spring.

/// Whether the system asks for reduced motion. Read at the moment something animates.
enum SystemMotion {
    static var reduce: Bool { NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }
}

enum MotionCurve: Equatable {
    case spring(response: Double, damping: Double)
    case easeIn(Double)
    case fade(Double)

    var animation: Animation {
        switch self {
        case let .spring(response, damping): return .spring(response: response, dampingFraction: damping)
        case let .easeIn(d): return .easeIn(duration: d)
        case let .fade(d): return .easeInOut(duration: d)
        }
    }

    /// How long until it has settled, for ordering a window out after a close.
    var duration: Double {
        switch self {
        case let .spring(response, _): return response * 1.5
        case let .easeIn(d), let .fade(d): return d
        }
    }
}

/// The panel (and every card attached to the pill) growing out of the pill: from `hidden` to `shown`,
/// anchored at the edge that faces the pill.
struct PanelMotion: Equatable {
    struct Pose: Equatable {
        var scale: CGFloat
        var offsetY: CGFloat
        var opacity: Double
        var blur: CGFloat
        var offsetX: CGFloat = 0
    }

    var curve: MotionCurve
    /// The closed pose: where an open starts and a close ends.
    var hidden: Pose

    static let shown = Pose(scale: 1, offsetY: 0, opacity: 1, blur: 0)

    /// The edge facing the pill: a card above the pill grows from its bottom edge.
    static func anchor(for side: AttachSide) -> UnitPoint {
        switch side {
        case .above: return .bottom
        case .below: return .top
        case .left: return .trailing
        case .right: return .leading
        }
    }

    /// `hidden` (drawn for a card above the pill) turned toward the pill on `side` (SwiftUI's y grows down).
    func hidden(toward side: AttachSide) -> Pose {
        var p = hidden
        let d = hidden.offsetY
        switch side {
        case .above: (p.offsetX, p.offsetY) = (0, d)
        case .below: (p.offsetX, p.offsetY) = (0, -d)
        case .left: (p.offsetX, p.offsetY) = (d, 0)
        case .right: (p.offsetX, p.offsetY) = (-d, 0)
        }
        return p
    }
    /// A small, calm entrance: native popovers grow a little and fade, they don't blur or bounce.
    private static let away = Pose(scale: 0.97, offsetY: 6, opacity: 0, blur: 0)
    private static let faded = Pose(scale: 1, offsetY: 0, opacity: 0, blur: 0)

    static func open(reduceMotion: Bool) -> PanelMotion {
        reduceMotion ? PanelMotion(curve: .fade(0.15), hidden: faded)
            : PanelMotion(curve: .spring(response: 0.42, damping: 0.9), hidden: away)
    }

    static func close(reduceMotion: Bool) -> PanelMotion {
        reduceMotion ? PanelMotion(curve: .fade(0.15), hidden: faded) : PanelMotion(curve: .easeIn(0.22), hidden: away)
    }

    var duration: Double { curve.duration }
}

/// The pill's state changes (the morph): a cross-fade, and the width follows with a spring (under
/// Reduce Motion it fades and the width changes at once).
struct BarMotion: Equatable {
    /// The step words' cross-fade while one agent works.
    static let wordsFade = 0.12

    var fade: Double
    var widthSpring: Double?

    static func change(reduceMotion: Bool) -> BarMotion {
        reduceMotion ? BarMotion(fade: 0.15, widthSpring: nil) : BarMotion(fade: 0.18, widthSpring: 0.35)
    }

    /// Enough damping that the width settles without a wobble.
    static let widthDamping = 0.88

    var fadeAnimation: Animation { .easeInOut(duration: fade) }
    /// nil under Reduce Motion: the width changes at once, only the content fades.
    var widthAnimation: Animation? {
        widthSpring.map { .spring(response: $0, dampingFraction: BarMotion.widthDamping) }
    }
}

/// The pill's own moves: the snap after a drop and the cards following it. None under Reduce Motion.
enum PillMotion {
    static func snap(reduceMotion: Bool) -> PillSpring? {
        reduceMotion ? nil : .snap
    }
}

/// The pill's buttons: the hover fill fades in, a press scales down (not under Reduce Motion).
struct DockMotion: Equatable {
    var hoverFade: Double
    var pressScale: CGFloat

    static func of(reduceMotion: Bool) -> DockMotion {
        reduceMotion ? DockMotion(hoverFade: 0.15, pressScale: 1) : DockMotion(hoverFade: 0.12, pressScale: 0.94)
    }
}

extension View {
    /// Applies a panel pose, scaling from the edge that faces the pill.
    func pose(_ p: PanelMotion.Pose, side: AttachSide = .above) -> some View {
        scaleEffect(p.scale, anchor: PanelMotion.anchor(for: side))
            .offset(x: p.offsetX, y: p.offsetY)
            .opacity(p.opacity)
            .blur(radius: p.blur)
    }
}
