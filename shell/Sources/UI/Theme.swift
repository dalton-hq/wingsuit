import AppKit
import SwiftUI

// Colors and metrics sampled from docs/design/wingsuit-overlay-designs.pdf (pages rendered at 4×,
// solid areas read by pixel). "One quiet color per state": gray glyphs, sage when acting, sand only
// for confirm. Wingsuit has its own look; nothing here is copied from another product.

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

enum Theme {
    // MARK: Colors (the brief's tokens first)

    /// The bar and card fill: a warm near-white (#FCFCFA in the PDF).
    static let pill = Color(hex: 0xFCFCFA)
    /// Primary text.
    static let ink = Color(hex: 0x2B2F33)
    /// Secondary text: "1 / 3", "1 or 2", "Finding Q4 totals", subtitles.
    static let muted = Color(hex: 0x62666D)
    /// The acting accent and agent dots.
    static let sage = Color(hex: 0x6B9A8A)
    /// Sage fills: Resume, the "2 agents" chip, the selected settings row, badge circles.
    static let sageWash = Color(hex: 0xE7F0EB)
    /// The confirm background (Stop button, toast).
    static let sand = Color(hex: 0xF8EEE3)
    /// Confirm text ("Stop").
    static let sandInk = Color(hex: 0x8F5C34)
    /// Hairline borders.
    static let line = Color(hex: 0xDDE1E3)
    /// The desktop-like backdrop behind the bar in the PDF; also used for snapshots.
    static let canvas = Color(hex: 0xE3E7E9)

    // MARK: Colors (extra, also sampled)

    /// Quiet gray glyphs: the idle chevron, waveform, hollow dot, spinner, pause bars.
    static let faint = Color(hex: 0x868B90)
    /// Text on sage fills (Resume, badge numbers, the selected settings row).
    static let sageInk = Color(hex: 0x3E6455)
    /// The acting and agents border.
    static let sageLine = Color(hex: 0xBDD1C9)
    /// The countdown ring's arc.
    static let sandRing = Color(hex: 0xC68C56)
    /// The confirm border.
    static let sandLine = Color(hex: 0xE6D4C2)
    /// The waiting border, a touch darker than `line`.
    static let lineStrong = Color(hex: 0xC6CACC)
    /// The Stop button's round well and its square.
    static let stopWell = Color(hex: 0xF0F3F4)
    static let stopGlyph = Color(hex: 0x59606B)
    /// The page behind cards (panel and settings backgrounds).
    static let paper = Color(hex: 0xF6F6F4)
    /// Drop shadow under floating pills and cards.
    static let shadow = Color.black.opacity(0.10)

    // MARK: Appearance

    /// Every window draws this light palette, so every window is light whatever the Mac's mode.
    /// In dark mode a text field would otherwise draw white text on its white fill.
    static let appearance = NSAppearance(named: .aqua)!

    // MARK: Metrics

    static let barHeight: CGFloat = 36
    static let cornerRadius: CGFloat = 18
    static let fontSize: CGFloat = 13
    static let font = Font.system(size: 13)
    static let fontStrong = Font.system(size: 13, weight: .semibold)
    /// Padding inside the bar, left and right.
    static let barPadding: CGFloat = 14
    /// Room around a floating pill for its shadow, so the window does not clip it.
    static let shadowMargin: CGFloat = 12
}
