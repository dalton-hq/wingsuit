import AppKit
import SwiftUI

// The glide mark (docs/design/2026-12-16-glass/mark.html, symbol #mark): one rising stroke, the flyer a
// dot at its head. Everything that shows the logo draws it from this one geometry: the panel header,
// the dock, the bar, Settings, the menu-bar template image and the app icon.

enum GlideMarkGeometry {
    static let viewBox: CGFloat = 32
    static let strokeWidth: CGFloat = 4.2
    static let dotCenter = CGPoint(x: 25, y: 7.5)
    static let dotRadius: CGFloat = 3.6

    /// `M4.5 25.5 C 12 25.5, 17.5 21, 21.5 13.5` in viewBox units (top-left origin).
    static func centerline(in rect: CGRect) -> Path {
        let s = rect.width / viewBox
        func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: rect.minX + x * s, y: rect.minY + y * s) }
        var path = Path()
        path.move(to: p(4.5, 25.5))
        path.addCurve(to: p(21.5, 13.5), control1: p(12, 25.5), control2: p(17.5, 21))
        return path
    }

    /// The stroke as a filled outline, round caps.
    static func stroke(in rect: CGRect) -> Path {
        let s = rect.width / viewBox
        return centerline(in: rect).strokedPath(StrokeStyle(lineWidth: strokeWidth * s, lineCap: .round))
    }

    static func dot(in rect: CGRect) -> Path {
        let s = rect.width / viewBox
        let c = CGPoint(x: rect.minX + dotCenter.x * s, y: rect.minY + dotCenter.y * s)
        let r = dotRadius * s
        return Path(ellipseIn: CGRect(x: c.x - r, y: c.y - r, width: 2 * r, height: 2 * r))
    }

    /// The whole mark as one fillable shape (the stroke and the dot do not overlap).
    static func filled(in rect: CGRect) -> Path {
        var path = stroke(in: rect)
        path.addPath(dot(in: rect))
        return path
    }

    /// A square of `rect`'s shorter side, centred in it.
    static func square(in rect: CGRect) -> CGRect {
        let side = min(rect.width, rect.height)
        return CGRect(x: rect.midX - side / 2, y: rect.midY - side / 2, width: side, height: side)
    }
}

struct GlideMarkShape: Shape {
    func path(in rect: CGRect) -> Path { GlideMarkGeometry.filled(in: GlideMarkGeometry.square(in: rect)) }
}

struct GlideStrokeShape: Shape {
    func path(in rect: CGRect) -> Path { GlideMarkGeometry.stroke(in: GlideMarkGeometry.square(in: rect)) }
}

struct GlideDotShape: Shape {
    func path(in rect: CGRect) -> Path { GlideMarkGeometry.dot(in: GlideMarkGeometry.square(in: rect)) }
}

/// The mark in the accent, or in one flat color. On glass (`.accent`) it takes the appearance's mark
/// colors (the doc's pastels in dark, deeper in light); on the always-dark app icon (`.bright`) it
/// is the doc's stroke #7dd3fc and dot #a5b4fc.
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
            ZStack {
                GlideStrokeShape().fill(Theme.markStroke)
                GlideDotShape().fill(Theme.markDot)
            }
        case .bright:
            ZStack {
                GlideStrokeShape().fill(Accent.markStroke.color)
                GlideDotShape().fill(Accent.markDot.color)
            }
        case let .mono(color):
            GlideMarkShape().fill(color)
        }
    }
}

/// The status item's image: the mark as a 16 pt template, so macOS tints it for the menu bar.
enum MenuBarIcon {
    static func image(size: CGFloat = 16) -> NSImage {
        let image = NSImage(size: NSSize(width: size, height: size), flipped: true) { rect in
            NSColor.black.setFill()
            let path = GlideMarkGeometry.filled(in: rect).cgPath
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

/// The app icon: the accent mark, 40/72 of the tile, on a rounded-square tile with a #2b2f3a → #14161b
/// gradient and an inner top highlight. `Wingsuit --app-icon <dir>` writes the iconset from this view;
/// `make -C shell icon` turns it into AppIcon.icns.
enum AppIcon {
    struct Entry: Equatable {
        var name: String
        var pixels: Int
    }

    static let markFraction: CGFloat = 40.0 / 72.0
    /// The tile's corner, as mark.html's 18 / 72.
    static let cornerFraction: CGFloat = 18.0 / 72.0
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
                shape.fill(LinearGradient(colors: [Color(hex: 0x2B2F3A), Color(hex: 0x14161B)],
                                          startPoint: UnitPoint(x: 0.3, y: 0), endPoint: UnitPoint(x: 0.7, y: 1)))
                shape.inset(by: max(0.5, tile / 144)).strokeBorder(
                    LinearGradient(stops: [.init(color: Color.white.opacity(0.12), location: 0),
                                           .init(color: .clear, location: 0.08)],
                                   startPoint: .top, endPoint: .bottom),
                    lineWidth: max(0.5, tile / 72))
                GlideMark(style: .bright).frame(width: tile * AppIcon.markFraction, height: tile * AppIcon.markFraction)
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
