import AppKit
import SwiftUI

// The Glass tokens (docs/superpowers/specs/2026-12-16-glass-redesign-design.md). Surfaces are
// translucent and blurred, tinted on top, and follow the system appearance live: every color here
// is a dynamic NSColor that resolves per appearance, so `Theme.text` is right in light and dark
// without the views knowing which one they are in. The sky gradient is the app accent.

extension Color {
    /// An sRGB color from 0xRRGGBB.
    init(hex: UInt32, opacity: Double = 1) {
        self.init(.sRGB,
                  red: Double((hex >> 16) & 0xff) / 255,
                  green: Double((hex >> 8) & 0xff) / 255,
                  blue: Double(hex & 0xff) / 255,
                  opacity: opacity)
    }
}

/// A token's value: sRGB channels 0–255 and an alpha 0–1, as the doc writes them.
struct RGBA: Equatable, CustomStringConvertible {
    var r: Double
    var g: Double
    var b: Double
    var a: Double

    init(_ r: Double, _ g: Double, _ b: Double, _ a: Double = 1) {
        self.r = r
        self.g = g
        self.b = b
        self.a = a
    }

    init(hex: UInt32, a: Double = 1) {
        self.init(Double((hex >> 16) & 0xff), Double((hex >> 8) & 0xff), Double(hex & 0xff), a)
    }

    /// The same color at another alpha.
    func alpha(_ a: Double) -> RGBA { RGBA(r, g, b, a) }

    /// This color moved `t` (0…1) of the way toward `other`, keeping its own alpha.
    func mixed(with other: RGBA, _ t: Double) -> RGBA {
        RGBA(r + (other.r - r) * t, g + (other.g - g) * t, b + (other.b - b) * t, a)
    }

    static let white = RGBA(255, 255, 255)
    static let black = RGBA(0, 0, 0)

    /// The channels alone, for comparing colors whose alpha is tuned.
    var rgb: [Double] { [r, g, b] }

    var nsColor: NSColor { NSColor(srgbRed: r / 255, green: g / 255, blue: b / 255, alpha: a) }
    var color: Color { Color(.sRGB, red: r / 255, green: g / 255, blue: b / 255, opacity: a) }

    var description: String { "rgba(\(r), \(g), \(b), \(a))" }
}

/// Which set of tokens applies.
enum Appearance: Equatable {
    case dark, light

    init(_ scheme: ColorScheme) {
        self = scheme == .dark ? .dark : .light
    }

    init(_ appearance: NSAppearance) {
        let dark = appearance.bestMatch(from: [.aqua, .darkAqua, .vibrantLight, .vibrantDark,
                                               .accessibilityHighContrastAqua, .accessibilityHighContrastDarkAqua,
                                               .accessibilityHighContrastVibrantLight,
                                               .accessibilityHighContrastVibrantDark])
        switch dark {
        case .darkAqua?, .vibrantDark?, .accessibilityHighContrastDarkAqua?, .accessibilityHighContrastVibrantDark?:
            self = .dark
        default:
            self = .light
        }
    }
}

/// The shadow under a glass surface, as CSS writes it: `0 y blur color`.
struct GlassShadow: Equatable {
    var color: RGBA
    var y: CGFloat
    var blur: CGFloat

    /// SwiftUI's (and Core Animation's) shadow radius for a CSS blur.
    var radius: CGFloat { blur / 2 }
}

/// Every appearance-dependent token.
struct Palette: Equatable {
    /// The tint over the blur. The doc's tints (0.52 dark, 0.62 light) fail 4.5:1 for secondary text
    /// over a pure white or pure black wallpaper, so they are raised (the doc's rule; see the
    /// contrast tests): 0.84 in dark and 0.88 in light keep every word on the pill, its cards and
    /// the panel's fields at 4.5:1 or better over both.
    var tint: RGBA
    var border: RGBA
    /// The 1 px inner top highlight.
    var highlight: RGBA
    /// Under windows (the panel, Settings, consent): deep and wide.
    var shadow: GlassShadow
    /// Under small floating cards (the pill, the toast, overlay cards): close and soft.
    var cardShadow: GlassShadow
    var text: RGBA
    /// Secondary text, placeholders, hints, quiet glyphs. Darker than the doc's (0.55 white, #6b7079)
    /// so it holds 4.5:1 on the glass over any wallpaper.
    var secondary: RGBA
    /// Amber words (the confirm's Stop): the arc's bright amber fails 4.5:1 on light glass.
    var amberInk: RGBA
    /// Red words (Failed, can't jump, a row to fix): the doc's bright red fails 4.5:1 on light glass,
    /// and on dark glass over a white wallpaper, so both are moved until they hold it.
    var errorInk: RGBA
    /// The mark on glass: the doc's pastel stroke and dot in dark; deeper in light, where the
    /// pastels sink into the glass (they hold 3:1 there, as a glyph must).
    var markStroke: RGBA
    var markMid: RGBA
    var markDot: RGBA
    /// Thin accent strokes on glass: the spinner's arc, the caret, the Done check. Also the primary
    /// button's fill.
    var accentInk: RGBA
    /// Words on the primary button.
    var onPrimary: RGBA
    var fieldFill: RGBA
    var fieldBorder: RGBA
    var hoverFill: RGBA
    /// The selected segment's raised thumb.
    var thumbFill: RGBA
    var kbdFill: RGBA
    var kbdText: RGBA
    /// The dock's 1×14 separator.
    var separator: RGBA
    /// The backdrop snapshots draw behind the glass, standing in for a wallpaper.
    var canvasTop: RGBA
    var canvasBottom: RGBA
    /// The opaque surface: every glass under Reduce Transparency, and the stand-in app content behind
    /// overlay marks in snapshots.
    var appSurface: RGBA

    static let dark = Palette(
        tint: RGBA(28, 30, 38, 0.84),
        border: RGBA(255, 255, 255, 0.14),
        highlight: RGBA(255, 255, 255, 0.12),
        shadow: GlassShadow(color: RGBA(0, 0, 0, 0.35), y: 18, blur: 50),
        cardShadow: GlassShadow(color: RGBA(0, 0, 0, 0.32), y: 4, blur: 14),
        text: RGBA(255, 255, 255, 0.92),
        secondary: RGBA(255, 255, 255, 0.68),
        amberInk: RGBA(hex: 0xFCD34D),
        errorInk: RGBA(hex: 0xFCA5A5),
        markStroke: RGBA(hex: 0x7EE0FF),
        markMid: RGBA(hex: 0x8EC0FF),
        markDot: RGBA(hex: 0xA6AEFF),
        accentInk: RGBA(hex: 0x93C5FD),
        onPrimary: RGBA(hex: 0x10131C),
        fieldFill: RGBA(255, 255, 255, 0.07),
        fieldBorder: RGBA(255, 255, 255, 0.08),
        hoverFill: RGBA(255, 255, 255, 0.10),
        thumbFill: RGBA(255, 255, 255, 0.14),
        kbdFill: RGBA(255, 255, 255, 0.10),
        kbdText: RGBA(255, 255, 255, 0.75),
        separator: RGBA(255, 255, 255, 0.15),
        canvasTop: RGBA(hex: 0x2A3557),
        canvasBottom: RGBA(hex: 0x2A1F33),
        appSurface: RGBA(hex: 0x1E2027))

    static let light = Palette(
        tint: RGBA(246, 246, 248, 0.88),
        border: RGBA(0, 0, 0, 0.08),
        highlight: RGBA(255, 255, 255, 0.7),
        shadow: GlassShadow(color: RGBA(30, 35, 45, 0.18), y: 16, blur: 40),
        cardShadow: GlassShadow(color: RGBA(30, 35, 45, 0.14), y: 4, blur: 12),
        text: RGBA(hex: 0x1F2328),
        secondary: RGBA(hex: 0x575B63),
        amberInk: RGBA(hex: 0x92400E),
        errorInk: RGBA(hex: 0xB42318),
        markStroke: RGBA(hex: 0x0279BD),
        markMid: RGBA(hex: 0x326FD7),
        markDot: RGBA(hex: 0x6366F1),
        accentInk: RGBA(hex: 0x0279BD),
        onPrimary: RGBA(255, 255, 255),
        fieldFill: RGBA(255, 255, 255, 0.6),
        fieldBorder: RGBA(0, 0, 0, 0.06),
        hoverFill: RGBA(0, 0, 0, 0.05),
        thumbFill: RGBA(255, 255, 255),
        kbdFill: RGBA(0, 0, 0, 0.06),
        kbdText: RGBA(hex: 0x4B5058),
        separator: RGBA(0, 0, 0, 0.10),
        canvasTop: RGBA(hex: 0xD9DDE6),
        canvasBottom: RGBA(hex: 0xB9BFCA),
        appSurface: RGBA(hex: 0xFFFFFF))

    static func of(_ appearance: Appearance) -> Palette {
        appearance == .dark ? dark : light
    }
}

/// The one accent and the two signal colors. The same in both appearances.
enum Accent {
    /// The sky gradient, top-left to bottom-right.
    static let start = RGBA(hex: 0x7DD3FC)
    static let end = RGBA(hex: 0xA78BFA)
    /// Where a gradient can't be drawn: thin strokes and text.
    static let solid = RGBA(hex: 0x93C5FD)
    /// Text and glyphs on an accent fill.
    static let onAccent = RGBA(hex: 0x10131C)
    /// Confirm: the countdown arc, the confirm Stop, warning dots.
    static let amber = RGBA(hex: 0xFBBF24)
    static let error = RGBA(hex: 0xF87171)
    /// Selected rows, the Stop wash: the accent (or amber) at 15%.
    static let washOpacity = 0.15
    /// The mark (docs/design/logo): the body's gradient runs dot → mid → stroke; the head is the dot.
    static let markStroke = RGBA(hex: 0x7EE0FF)
    static let markMid = RGBA(hex: 0x8EC0FF)
    static let markDot = RGBA(hex: 0xA6AEFF)

    static var gradient: LinearGradient {
        LinearGradient(colors: [start.color, end.color], startPoint: .topLeading, endPoint: .bottomTrailing)
    }

    /// Marks drawn over other apps: the sky gradient one step deeper, so it holds on white pages as
    /// well as dark ones. Every mark wears it over a white rim with a soft shadow, like the cursor.
    static let markStart = RGBA(hex: 0x38BDF8)
    static let markEnd = RGBA(hex: 0x8B5CF6)
}

/// Agent identity is independent of task state, row order and display. The eight
/// slots match Settings. Use the bright fill against a dark pointer outline and
/// the appearance-specific ink on glass. Reserve amber and red for warnings.
struct AgentColor {
    let dark: RGBA
    let light: RGBA
    let ink: Color

    private init(_ bright: UInt32, _ deep: UInt32) {
        let d = RGBA(hex: bright), l = RGBA(hex: deep)
        dark = d
        light = l
        ink = Color(nsColor: NSColor(name: nil) { appearance in
            (Appearance(appearance) == .dark ? d : l).nsColor
        })
    }

    private static let palette = [
        AgentColor(0x73C9FF, 0x00588B), // A · sky
        AgentColor(0xD5A5FF, 0x7330A3), // B · orchid
        AgentColor(0x5EE1AD, 0x00613D), // C · mint
        AgentColor(0xFF9DCF, 0x9E185F), // D · rose
        AgentColor(0xC3E56A, 0x405B00), // E · lime
        AgentColor(0xA7B4FF, 0x3741A8), // F · iris
        AgentColor(0x5EE2E8, 0x006065), // G · turquoise
        AgentColor(0xFFAC8C, 0x98330D), // H · peach
    ]

    static func forAgent(_ name: String) -> AgentColor {
        // Invert the pilot's A…Z, AA… ordering, reducing as we go to avoid
        // overflow. A process-randomized String hash would change at launch.
        var n = 0
        for byte in name.utf8 {
            guard (65...90).contains(byte) else { return palette[0] }
            n = (26 * n + Int(byte) - 64) % palette.count
        }
        return name.isEmpty ? palette[0] : palette[(n + palette.count - 1) % palette.count]
    }
}

/// WCAG contrast, for the rule that primary text holds 4.5:1 on the glass.
enum Contrast {
    /// `top` composited over `bottom`; the result is opaque when `bottom` is.
    static func over(_ top: RGBA, _ bottom: RGBA) -> RGBA {
        let a = top.a + bottom.a * (1 - top.a)
        guard a > 0 else { return RGBA(0, 0, 0, 0) }
        func mix(_ t: Double, _ b: Double) -> Double { (t * top.a + b * bottom.a * (1 - top.a)) / a }
        return RGBA(mix(top.r, bottom.r), mix(top.g, bottom.g), mix(top.b, bottom.b), a)
    }

    static func luminance(_ c: RGBA) -> Double {
        func lin(_ v: Double) -> Double {
            let s = v / 255
            return s <= 0.04045 ? s / 12.92 : pow((s + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    static func ratio(_ a: RGBA, _ b: RGBA) -> Double {
        let la = luminance(a), lb = luminance(b)
        return (max(la, lb) + 0.05) / (min(la, lb) + 0.05)
    }
}

enum Theme {
    // MARK: Colors (dynamic: they resolve per appearance)

    static let text = dynamic(\.text)
    static let secondary = dynamic(\.secondary)
    static let amberInk = dynamic(\.amberInk)
    static let errorInk = dynamic(\.errorInk)
    static let markStroke = dynamic(\.markStroke)
    static let markMid = dynamic(\.markMid)
    static let markDot = dynamic(\.markDot)
    /// Thin accent strokes on glass (`Palette.accentInk`); `accent` stays for fills and dark-only places.
    static let accentInk = dynamic(\.accentInk)
    /// Words on a primary button, whose fill is `accentInk`.
    static let onPrimary = dynamic(\.onPrimary)
    /// The accent gradient for thin strokes on glass: the mark's two colors, per appearance.
    static var accentInkGradient: LinearGradient {
        LinearGradient(colors: [markStroke, markDot], startPoint: .topLeading, endPoint: .bottomTrailing)
    }
    static let fieldFill = dynamic(\.fieldFill)
    static let fieldBorder = dynamic(\.fieldBorder)
    static let hoverFill = dynamic(\.hoverFill)
    static let thumbFill = dynamic(\.thumbFill)
    static let kbdFill = dynamic(\.kbdFill)
    static let kbdText = dynamic(\.kbdText)
    static let separator = dynamic(\.separator)
    static let glassBorder = dynamic(\.border)
    static let appSurface = dynamic(\.appSurface)

    static let accent = Accent.solid.color
    static let accentWash = Accent.solid.alpha(Accent.washOpacity).color
    static let accentLine = Accent.solid.alpha(0.45).color
    static let onAccent = Accent.onAccent.color
    static let amber = Accent.amber.color
    static let amberWash = Accent.amber.alpha(Accent.washOpacity).color
    static let amberLine = Accent.amber.alpha(0.45).color
    static let error = Accent.error.color

    /// A color that resolves to `token` of the current appearance's palette.
    static func dynamic(_ token: KeyPath<Palette, RGBA>) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            Palette.of(Appearance(appearance))[keyPath: token].nsColor
        })
    }

    // MARK: Metrics

    /// The bar: 32 pt tall, a 16 pt radius, 12 pt type.
    static let barHeight: CGFloat = 32
    static let cornerRadius: CGFloat = 16
    static let barFontSize: CGFloat = 12
    static let barFontStrong = Font.system(size: 12, weight: .semibold)
    /// Padding inside the bar, left and right.
    static let barPadding: CGFloat = 12
    /// The overlay marks' type. Their geometry is unchanged by the redesign.
    static let fontSize: CGFloat = 13
    static let font = Font.system(size: 13)
    static let fontStrong = Font.system(size: 13, weight: .semibold)
}

/// The type ramp for the panel, setup, consent and Settings: every word there is one of these
/// sizes. The pill keeps its own 12 pt, and the overlay marks their 13 pt.
enum Ramp {
    static let caption: CGFloat = 11
    static let footnote: CGFloat = 12
    static let body: CGFloat = 13
    static let title: CGFloat = 17
}

// MARK: - Glass

/// Snapshot rendering can't capture a behind-window blur, so it draws only the tint (over the
/// snapshot canvas). Live windows get the real material under the tint.
struct VisualEffectBackground: NSViewRepresentable {
    var material: NSVisualEffectView.Material = .hudWindow
    var cornerRadius: CGFloat

    func makeNSView(context: Context) -> NSVisualEffectView {
        let v = NSVisualEffectView()
        v.material = material
        v.blendingMode = .behindWindow
        v.state = .active
        v.maskImage = VisualEffectBackground.mask(radius: cornerRadius)
        return v
    }

    func updateNSView(_ v: NSVisualEffectView, context: Context) {
        v.material = material
        v.maskImage = VisualEffectBackground.mask(radius: cornerRadius)
    }

    /// A stretchable rounded-rect mask: the corners keep their radius at any size.
    static func mask(radius: CGFloat) -> NSImage? {
        guard radius > 0 else { return nil }
        let edge = radius * 2 + 1
        let image = NSImage(size: NSSize(width: edge, height: edge), flipped: false) { rect in
            NSColor.black.setFill()
            NSBezierPath(roundedRect: rect, xRadius: radius, yRadius: radius).fill()
            return true
        }
        image.capInsets = NSEdgeInsets(top: radius, left: radius, bottom: radius, right: radius)
        image.resizingMode = .stretch
        return image
    }
}

/// Whether glass draws its own SwiftUI shadow. Windows that use the system's shadow turn it off.
private struct GlassShadowKey: EnvironmentKey { static let defaultValue = true }

extension EnvironmentValues {
    var glassShadow: Bool {
        get { self[GlassShadowKey.self] }
        set { self[GlassShadowKey.self] = newValue }
    }
}

/// How high a glass surface floats, which picks its shadow.
enum GlassElevation: Equatable {
    /// Small floating cards: the pill, the toast, the overlay's cards.
    case card
    /// Windows: the panel, Settings, consent.
    case window

    func shadow(_ p: Palette) -> GlassShadow {
        self == .card ? p.cardShadow : p.shadow
    }
}

/// The glass behind a surface: material, tint, 1 px border, 1 px inner top highlight, shadow.
/// Reduce Transparency makes it one opaque fill.
struct Glass<S: InsettableShape>: ViewModifier {
    var shape: S
    /// A tinted border in place of the plain one (acting, confirm).
    var border: Color?
    var elevation: GlassElevation = .window
    @Environment(\.colorScheme) private var scheme
    @Environment(\.snapshot) private var snapshot
    @Environment(\.glassShadow) private var drawsShadow
    @Environment(\.accessibilityReduceTransparency) private var opaque

    func body(content: Content) -> some View {
        let p = Palette.of(Appearance(scheme))
        let shadow = elevation.shadow(p)
        content
            .background {
                ZStack {
                    if !snapshot && !opaque {
                        GeometryReader { geo in
                            VisualEffectBackground(cornerRadius: Glass.radius(of: shape, in: geo.size))
                        }
                        .clipShape(shape)
                    }
                    shape.fill((opaque ? p.appSurface : p.tint).color)
                    GeometryReader { geo in
                        // The inner highlight: a 1 px line along the top, fading out down the sides.
                        shape.inset(by: 1).strokeBorder(
                            LinearGradient(stops: [.init(color: p.highlight.color, location: 0),
                                                   .init(color: .clear, location: min(1, 4 / max(geo.size.height, 1)))],
                                           startPoint: .top, endPoint: .bottom),
                            lineWidth: 1)
                    }
                    shape.strokeBorder(border ?? p.border.color, lineWidth: 1)
                }
                .compositingGroup()
                .shadow(color: drawsShadow ? shadow.color.color : .clear, radius: shadow.radius, y: shadow.y)
                .ignoresSafeArea()  // under a transparent title bar too
            }
    }

    /// The material's mask radius: a rounded rect's corner, or half the short side for a capsule or circle.
    private static func radius(of shape: S, in size: CGSize) -> CGFloat {
        if let r = shape as? RoundedRectangle { return r.cornerSize.width }
        if shape is Capsule || shape is Circle { return min(size.width, size.height) / 2 }
        return 0
    }
}

extension View {
    /// Glass in `shape`.
    func glass<S: InsettableShape>(_ shape: S, border: Color? = nil, elevation: GlassElevation = .window) -> some View {
        modifier(Glass(shape: shape, border: border, elevation: elevation))
    }

    func glass(cornerRadius: CGFloat, border: Color? = nil, elevation: GlassElevation = .window) -> some View {
        glass(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous), border: border, elevation: elevation)
    }
}

/// The wallpaper stand-in behind snapshots: a dark gradient for dark, a light one for light.
struct SnapshotCanvas: View {
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        let p = Palette.of(Appearance(scheme))
        ZStack {
            LinearGradient(colors: [p.canvasTop.color, p.canvasBottom.color],
                           startPoint: .topLeading, endPoint: .bottomTrailing)
            if scheme == .dark {
                RadialGradient(colors: [RGBA(hex: 0x7A3B5E).alpha(0.55).color, .clear],
                               center: UnitPoint(x: 0.9, y: 0.9), startRadius: 0, endRadius: 420)
            }
        }
    }
}
