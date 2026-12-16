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

/// The panel growing out of the dock: from `hidden` to `shown`, anchored at the bottom centre.
struct PanelMotion: Equatable {
    struct Pose: Equatable {
        var scale: CGFloat
        var offsetY: CGFloat
        var opacity: Double
        var blur: CGFloat
    }

    var curve: MotionCurve
    /// The closed pose: where an open starts and a close ends.
    var hidden: Pose

    static let shown = Pose(scale: 1, offsetY: 0, opacity: 1, blur: 0)
    static let anchor = UnitPoint.bottom
    private static let away = Pose(scale: 0.92, offsetY: 14, opacity: 0, blur: 4)
    private static let faded = Pose(scale: 1, offsetY: 0, opacity: 0, blur: 0)

    static func open(reduceMotion: Bool) -> PanelMotion {
        reduceMotion ? PanelMotion(curve: .fade(0.15), hidden: faded)
            : PanelMotion(curve: .spring(response: 0.42, damping: 0.78), hidden: away)
    }

    static func close(reduceMotion: Bool) -> PanelMotion {
        reduceMotion ? PanelMotion(curve: .fade(0.15), hidden: faded) : PanelMotion(curve: .easeIn(0.22), hidden: away)
    }

    var duration: Double { curve.duration }
}

/// Bar state changes: a cross-fade, and the width follows with a spring (none under Reduce Motion).
struct BarMotion: Equatable {
    var fade: Double
    var widthSpring: Double?

    static func change(reduceMotion: Bool) -> BarMotion {
        reduceMotion ? BarMotion(fade: 0.15, widthSpring: nil) : BarMotion(fade: 0.18, widthSpring: 0.35)
    }

    var fadeAnimation: Animation { .easeInOut(duration: fade) }
    var widthAnimation: Animation { widthSpring.map { .spring(response: $0) } ?? .easeInOut(duration: fade) }
}

/// Dock buttons: the hover fill fades in, a press scales down (not under Reduce Motion).
struct DockMotion: Equatable {
    var hoverFade: Double
    var pressScale: CGFloat

    static func of(reduceMotion: Bool) -> DockMotion {
        reduceMotion ? DockMotion(hoverFade: 0.15, pressScale: 1) : DockMotion(hoverFade: 0.12, pressScale: 0.94)
    }
}

extension View {
    /// Applies a panel pose, scaling from the bottom centre.
    func pose(_ p: PanelMotion.Pose) -> some View {
        scaleEffect(p.scale, anchor: PanelMotion.anchor)
            .offset(y: p.offsetY)
            .opacity(p.opacity)
            .blur(radius: p.blur)
    }
}
