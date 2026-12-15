import CoreGraphics

// Where the bar sits. All in AppKit coordinates (bottom-left origin).
// Bottom center by default, 28 pt above the Dock; drag it to a corner and it stays there (PDF page 2).

/// Raw values are the core config's `bar.corner` strings.
enum BarCorner: String, Codable, CaseIterable {
    case bottomCenter = "bottom_center"
    case bottomLeft = "bottom_left"
    case bottomRight = "bottom_right"
    case topLeft = "top_left"
    case topRight = "top_right"
}

/// Gap between the bar and the top of the Dock (the bottom of the visible frame).
let barDockGap: CGFloat = 28

/// The bar's origin for `corner` inside `visible` (the screen's visibleFrame, Dock and menu bar excluded).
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

/// The anchor nearest to `drop` (the bar's center where the drag ended): the four corners of
/// `screen` and the middle of its bottom edge.
func snapCorner(drop: CGPoint, in screen: CGRect) -> BarCorner {
    let anchors: [(BarCorner, CGPoint)] = [
        (.bottomCenter, CGPoint(x: screen.midX, y: screen.minY)),
        (.bottomLeft, CGPoint(x: screen.minX, y: screen.minY)),
        (.bottomRight, CGPoint(x: screen.maxX, y: screen.minY)),
        (.topLeft, CGPoint(x: screen.minX, y: screen.maxY)),
        (.topRight, CGPoint(x: screen.maxX, y: screen.maxY)),
    ]
    func distance(_ p: CGPoint) -> CGFloat { hypot(p.x - drop.x, p.y - drop.y) }
    return anchors.min { distance($0.1) < distance($1.1) }!.0
}
