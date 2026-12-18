import CoreGraphics

// Where the pill starts (`bar.corner`), before the user has dragged it. AppKit coordinates
// (bottom-left origin). Bottom center by default, 28 pt above the Dock. PillGeometry.swift snaps a
// dropped pill to these same spots.

/// Raw values are the core config's `bar.corner` strings.
enum BarCorner: String, Codable, CaseIterable {
    case bottomCenter = "bottom_center"
    case bottomLeft = "bottom_left"
    case bottomRight = "bottom_right"
    case topLeft = "top_left"
    case topRight = "top_right"
}

/// Which way the pill lies (`bar.orientation`): its buttons side by side, or stacked to rest along a
/// side of the screen. Raw values are the core config's strings.
enum PillOrientation: String, CaseIterable, Equatable {
    case horizontal
    case vertical

    /// The setting's value; anything else lies across.
    init(setting: JSONValue?) {
        self = setting?.stringValue.flatMap(PillOrientation.init(rawValue:)) ?? .horizontal
    }
}

/// Gap between the pill and the top of the Dock (the bottom of the visible frame).
let barDockGap: CGFloat = 28

/// The pill's origin for `corner` inside `visible` (the screen's visibleFrame, Dock and menu bar excluded).
func barOrigin(corner: BarCorner, size: CGSize, visible: CGRect, inset: CGFloat = 16) -> CGPoint {
    let bottom = visible.minY + barDockGap
    let top = visible.maxY - inset - size.height
    let left = visible.minX + inset
    let right = visible.maxX - inset - size.width
    switch corner {
    case .bottomCenter: return CGPoint(x: visible.midX - size.width / 2, y: bottom)
    case .bottomLeft: return CGPoint(x: left, y: bottom)
    case .bottomRight: return CGPoint(x: right, y: bottom)
    case .topLeft: return CGPoint(x: left, y: top)
    case .topRight: return CGPoint(x: right, y: top)
    }
}
