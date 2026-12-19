import AppKit
import SwiftUI

// The flyer (docs/design/logo/wingsuit-mark.svg): a wingsuit flyer shaped like a cursor, diving up and to
// the right, with its head, a dot, just ahead of it. Everything that shows the logo draws it from this
// one geometry: the panel header, the dock, the bar, Settings, the menu-bar template image and the app icon.

enum GlideMarkGeometry {
    /// The mark's box, in the svg's units.
    static let viewBox = CGRect(x: 303, y: 303, width: 470, height: 470)
    /// The body's corners before rounding; it is symmetric about the diagonal.
    static let corners: [CGPoint] = [
        CGPoint(x: 412, y: 412), CGPoint(x: 785, y: 295), CGPoint(x: 595, y: 515), CGPoint(x: 685, y: 585),
        CGPoint(x: 612, y: 612), CGPoint(x: 585, y: 685), CGPoint(x: 515, y: 595), CGPoint(x: 295, y: 785),
    ]
    static let cornerRadius: CGFloat = 12
    static let headCenter = CGPoint(x: 364, y: 364)
    static let headRadius: CGFloat = 45
    /// The menu-bar glyph (docs/design/logo/wingsuit-menubar-template.svg) moves the head 16 units further
    /// out, so the gap between head and body survives at 16 pt.
    static let templateViewBox = CGRect(x: 300, y: 300, width: 464, height: 464)
    static let templateHeadCenter = CGPoint(x: 348, y: 348)
    /// The body's gradient runs from (360, 360) to (720, 720) in the svg's units.
    static let gradientStart = CGPoint(x: 360, y: 360)
    static let gradientEnd = CGPoint(x: 720, y: 720)
    /// Where the gradient's middle stop sits.
    static let gradientMid: CGFloat = 0.48

    private static func map(_ p: CGPoint, _ rect: CGRect, _ box: CGRect) -> CGPoint {
        let s = rect.width / box.width
        return CGPoint(x: rect.minX + (p.x - box.minX) * s, y: rect.minY + (p.y - box.minY) * s)
    }

    /// The body: the corners, each rounded with `cornerRadius`.
    static func body(in rect: CGRect, viewBox box: CGRect) -> Path {
        let pts = corners.map { map($0, rect, box) }
        let r = cornerRadius * rect.width / box.width
        var path = Path()
        let first = pts[0], last = pts[pts.count - 1]
        path.move(to: CGPoint(x: (first.x + last.x) / 2, y: (first.y + last.y) / 2))
        for i in pts.indices {
            path.addArc(tangent1End: pts[i], tangent2End: pts[(i + 1) % pts.count], radius: r)
        }
        path.closeSubpath()
        return path
    }

    static func head(in rect: CGRect, viewBox box: CGRect, center: CGPoint) -> Path {
        let c = map(center, rect, box)
        let r = headRadius * rect.width / box.width
        return Path(ellipseIn: CGRect(x: c.x - r, y: c.y - r, width: 2 * r, height: 2 * r))
    }

    /// The whole mark as one fillable shape (the head and the body do not overlap). `template` is the
    /// menu-bar glyph, with the wider gap.
    static func filled(in rect: CGRect, template: Bool = false) -> Path {
        let box = template ? templateViewBox : viewBox
        var path = body(in: rect, viewBox: box)
        path.addPath(head(in: rect, viewBox: box, center: template ? templateHeadCenter : headCenter))
        return path
    }

    /// The gradient's ends as unit points of the mark's box.
    static func gradientPoints(template: Bool = false) -> (start: UnitPoint, end: UnitPoint) {
        let box = template ? templateViewBox : viewBox
        func unit(_ p: CGPoint) -> UnitPoint {
            UnitPoint(x: (p.x - box.minX) / box.width, y: (p.y - box.minY) / box.height)
        }
        return (unit(gradientStart), unit(gradientEnd))
    }

    /// A square of `rect`'s shorter side, centred in it.
    static func square(in rect: CGRect) -> CGRect {
        let side = min(rect.width, rect.height)
        return CGRect(x: rect.midX - side / 2, y: rect.midY - side / 2, width: side, height: side)
    }
}

struct GlideMarkShape: Shape {
    var template = false
    func path(in rect: CGRect) -> Path {
        GlideMarkGeometry.filled(in: GlideMarkGeometry.square(in: rect), template: template)
    }
}

struct GlideBodyShape: Shape {
    func path(in rect: CGRect) -> Path {
        GlideMarkGeometry.body(in: GlideMarkGeometry.square(in: rect), viewBox: GlideMarkGeometry.viewBox)
    }
}

struct GlideHeadShape: Shape {
    func path(in rect: CGRect) -> Path {
        GlideMarkGeometry.head(in: GlideMarkGeometry.square(in: rect), viewBox: GlideMarkGeometry.viewBox,
                               center: GlideMarkGeometry.headCenter)
    }
}

/// The mark in the accent, or in one flat color. On glass (`.accent`) it takes the appearance's mark
/// colors (the svg's lavender-to-cyan in dark, deeper in light); on the always-dark app icon (`.bright`)
/// it is the svg's own colors. `.mono` is one color with the menu-bar glyph's wider gap, for small sizes.
struct GlideMark: View {
    enum Style {
        case accent
        case bright
        case mono(Color)
    }

    var style: Style = .accent

    var body: some View {
        switch style {
        case .accent:
            colored(dot: Theme.markDot, mid: Theme.markMid, end: Theme.markStroke)
        case .bright:
            colored(dot: Accent.markDot.color, mid: Accent.markMid.color, end: Accent.markStroke.color)
        case let .mono(color):
            GlideMarkShape(template: true).fill(color)
        }
    }

    private func colored(dot: Color, mid: Color, end: Color) -> some View {
        let g = GlideMarkGeometry.gradientPoints()
        return ZStack {
            GlideBodyShape().fill(LinearGradient(stops: [.init(color: dot, location: 0),
                                                         .init(color: mid, location: GlideMarkGeometry.gradientMid),
                                                         .init(color: end, location: 1)],
                                                 startPoint: g.start, endPoint: g.end))
            GlideHeadShape().fill(dot)
        }
    }
}

/// The status item's image: the mark as a 16 pt template, so macOS tints it for the menu bar.
enum MenuBarIcon {
    static func image(size: CGFloat = 16) -> NSImage {
        let image = NSImage(size: NSSize(width: size, height: size), flipped: true) { rect in
            NSColor.black.setFill()
            let path = GlideMarkGeometry.filled(in: rect, template: true).cgPath
            guard let ctx = NSGraphicsContext.current?.cgContext else { return false }
            ctx.addPath(path)
            ctx.fillPath()
            return true
        }
        image.isTemplate = true
        image.accessibilityDescription = "Wingsuit"
        return image
    }
}

/// The app icon (docs/design/logo/wingsuit-app-icon.svg): the bright mark on a flat #17191F rounded
/// square. `Wingsuit --app-icon <dir>` writes the iconset from this view; `make -C shell icon` turns it
/// into AppIcon.icns.
enum AppIcon {
    struct Entry: Equatable {
        var name: String
        var pixels: Int
    }

    static let tileColor = RGBA(hex: 0x17191F)
    /// The mark's box, 470 units on the svg's 804.7-unit tile.
    static let markFraction: CGFloat = 470.0 / 804.7
    /// The mark's box sits 14 units right of and below the tile's centre, which centres it by eye.
    static let markOffset: CGFloat = 14.0 / 804.7
    /// The tile's corner: the svg's rx 181 on 804.7.
    static let cornerFraction: CGFloat = 181.0 / 804.7
    /// The tile inside the canvas, as macOS icons leave room around the tile (824 / 1024).
    static let tileFraction: CGFloat = 824.0 / 1024.0

    static let iconsetEntries: [Entry] = [16, 32, 128, 256, 512].flatMap { pt in
        [Entry(name: "icon_\(pt)x\(pt).png", pixels: pt), Entry(name: "icon_\(pt)x\(pt)@2x.png", pixels: pt * 2)]
    }

    /// The icon at `side` points.
    struct Tile: View {
        var side: CGFloat

        var body: some View {
            let tile = side * AppIcon.tileFraction
            let shape = RoundedRectangle(cornerRadius: tile * AppIcon.cornerFraction, style: .continuous)
            ZStack {
                shape.fill(AppIcon.tileColor.color)
                GlideMark(style: .bright)
                    .frame(width: tile * AppIcon.markFraction, height: tile * AppIcon.markFraction)
                    .offset(x: tile * AppIcon.markOffset, y: tile * AppIcon.markOffset)
            }
            .frame(width: tile, height: tile)
            .frame(width: side, height: side)
        }
    }

    @MainActor
    static func render(pixels: Int) -> CGImage? {
        let renderer = ImageRenderer(content: Tile(side: CGFloat(pixels)))
        renderer.scale = 1
        return renderer.cgImage
    }

    /// Writes every iconset PNG into `dir` (an `.iconset` directory).
    @MainActor
    static func writeIconset(to dir: URL) throws -> [URL] {
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return try iconsetEntries.map { entry in
            guard let image = render(pixels: entry.pixels),
                  let png = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:])
            else { throw SnapshotError.renderFailed(entry.name) }
            let url = dir.appendingPathComponent(entry.name)
            try png.write(to: url)
            return url
        }
    }
}
