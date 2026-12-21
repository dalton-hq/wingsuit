import AppKit
import CoreGraphics
import Foundation
import SwiftUI

// The Glass redesign (docs/superpowers/specs/2026-12-16-glass-redesign-design.md): tokens, the mark,
// motion, the dock row and the toast. All pure.

func glassTests() {
    // MARK: Tokens

    test("glass tokens are the doc's, per appearance") {
        let d = Palette.of(.dark), l = Palette.of(.light)
        expectEqual(d.tint.rgb, RGBA(28, 30, 38).rgb)
        // The doc's tints, raised by its own rule until every word holds 4.5:1 (PolishTests).
        expectEqual(l.tint.rgb, RGBA(246, 246, 248).rgb)
        expect(l.tint.a >= 0.62 && d.tint.a >= 0.52, "raised, never lowered")
        expectEqual(d.border, RGBA(255, 255, 255, 0.14))
        expectEqual(l.border, RGBA(0, 0, 0, 0.08))
        expectEqual(d.highlight, RGBA(255, 255, 255, 0.12))
        expectEqual(l.highlight, RGBA(255, 255, 255, 0.7))
        expectEqual(d.shadow, GlassShadow(color: RGBA(0, 0, 0, 0.35), y: 18, blur: 50))
        expectEqual(l.shadow, GlassShadow(color: RGBA(30, 35, 45, 0.18), y: 16, blur: 40))
    }

    test("text and field tokens are the doc's table") {
        let d = Palette.of(.dark), l = Palette.of(.light)
        expectEqual(d.text, RGBA(255, 255, 255, 0.92))
        expectEqual(l.text, RGBA(hex: 0x1F2328))
        // Secondary is darker than the doc's (0.55, #6b7079) so it holds 4.5:1 on any wallpaper.
        expectEqual(d.secondary, RGBA(255, 255, 255, 0.68))
        expectEqual(l.secondary, RGBA(hex: 0x575B63))
        expectEqual(d.fieldFill, RGBA(255, 255, 255, 0.07))
        expectEqual(l.fieldFill, RGBA(255, 255, 255, 0.6))
        expectEqual(d.fieldBorder, RGBA(255, 255, 255, 0.08))
        expectEqual(l.fieldBorder, RGBA(0, 0, 0, 0.06))
        expectEqual(d.hoverFill, RGBA(255, 255, 255, 0.10))
        expectEqual(l.hoverFill, RGBA(0, 0, 0, 0.05))
        expectEqual(d.kbdFill, RGBA(255, 255, 255, 0.10))
        expectEqual(d.kbdText, RGBA(255, 255, 255, 0.75))
        expectEqual(l.kbdFill, RGBA(0, 0, 0, 0.06))
        expectEqual(l.kbdText, RGBA(hex: 0x4B5058))
    }

    test("the appearance follows the color scheme") {
        expectEqual(Appearance(.dark), .dark)
        expectEqual(Appearance(.light), .light)
        expectEqual(Appearance(NSAppearance(named: .darkAqua)!), .dark)
        expectEqual(Appearance(NSAppearance(named: .aqua)!), .light)
        expectEqual(Appearance(NSAppearance(named: .vibrantDark)!), .dark)
    }

    test("the accent is the sky gradient, with a solid for strokes and text") {
        expectEqual(Accent.start, RGBA(hex: 0x7DD3FC))
        expectEqual(Accent.end, RGBA(hex: 0xA78BFA))
        expectEqual(Accent.solid, RGBA(hex: 0x93C5FD))
        expectEqual(Accent.onAccent, RGBA(hex: 0x10131C))
        expectEqual(Accent.amber, RGBA(hex: 0xFBBF24))
        expectEqual(Accent.error, RGBA(hex: 0xF87171))
        expectEqual(Accent.washOpacity, 0.15)
        expectEqual(Accent.markStroke, RGBA(hex: 0x7EE0FF))
        expectEqual(Accent.markMid, RGBA(hex: 0x8EC0FF))
        expectEqual(Accent.markDot, RGBA(hex: 0xA6AEFF))
    }

    test("primary text holds 4.5:1 on the glass over pure white and pure black") {
        let white = RGBA(255, 255, 255), black = RGBA(0, 0, 0)
        for appearance in [Appearance.dark, .light] {
            let p = Palette.of(appearance)
            for (name, wall) in [("white", white), ("black", black)] {
                let surface = Contrast.over(p.tint, wall)
                let ratio = Contrast.ratio(Contrast.over(p.text, surface), surface)
                expect(ratio >= 4.5, "\(appearance) over \(name): \(ratio)")
            }
        }
        // The doc's starting alpha fails over white in dark, so the tint was raised, never lowered.
        let doc = Contrast.over(RGBA(28, 30, 38, 0.52), white)
        expect(Contrast.ratio(Contrast.over(Palette.of(.dark).text, doc), doc) < 4.5, "0.52 should fail")
        expect(Palette.of(.dark).tint.a > 0.52, "raised: \(Palette.of(.dark).tint.a)")
    }

    test("contrast math matches WCAG on known pairs") {
        expectEqual(Contrast.ratio(RGBA(0, 0, 0), RGBA(255, 255, 255)), 21, accuracy: 0.01)
        expectEqual(Contrast.ratio(RGBA(255, 255, 255), RGBA(255, 255, 255)), 1, accuracy: 0.001)
        expectEqual(Contrast.ratio(RGBA(hex: 0x777777), RGBA(255, 255, 255)), 4.48, accuracy: 0.01)
        let half = Contrast.over(RGBA(255, 255, 255, 0.5), RGBA(0, 0, 0))
        expectEqual(half.r, 127.5, accuracy: 0.01)
        expectEqual(half.a, 1)
    }

    test("theme metrics are the glass doc's") {
        expectEqual(Theme.barHeight, 32)
        expectEqual(Theme.cornerRadius, 16)
        expectEqual(Theme.barFontSize, 12)
        expectEqual(PanelView.width, 360)
        expectEqual(PanelMetrics.cornerRadius, 16)
        expectEqual(PanelMetrics.padding, 12)
        expectEqual(PanelMetrics.fieldHeight, 38)
        expectEqual(PanelMetrics.fieldRadius, 11)
        expectEqual(PanelMetrics.micSize, 28)
        expectEqual(PanelMetrics.micRadius, 8)
        expectEqual(PanelMetrics.headerHeight, 26)
        expectEqual(ToastMetrics.height, 30)
    }

    // MARK: Mark

    test("the mark is the flyer from docs/design/logo/wingsuit-mark.svg") {
        expectEqual(GlideMarkGeometry.viewBox, CGRect(x: 303, y: 303, width: 470, height: 470))
        expectEqual(GlideMarkGeometry.corners, [
            CGPoint(x: 412, y: 412), CGPoint(x: 785, y: 295), CGPoint(x: 595, y: 515), CGPoint(x: 685, y: 585),
            CGPoint(x: 612, y: 612), CGPoint(x: 585, y: 685), CGPoint(x: 515, y: 595), CGPoint(x: 295, y: 785),
        ])
        expectEqual(GlideMarkGeometry.cornerRadius, 12)
        expectEqual(GlideMarkGeometry.headCenter, CGPoint(x: 364, y: 364))
        expectEqual(GlideMarkGeometry.headRadius, 45)
        // In the 470-unit box: the head reaches 319 - 303 = 16; the rounded body spans 307.07…760.35.
        let b = GlideMarkGeometry.filled(in: CGRect(x: 0, y: 0, width: 470, height: 470)).boundingRect
        expectEqual(Double(b.minX), 4.07, accuracy: 0.1)
        expectEqual(Double(b.maxX), 457.35, accuracy: 0.1)
        expectEqual(Double(b.minY), 4.07, accuracy: 0.1)
        expectEqual(Double(b.maxY), 457.35, accuracy: 0.1)
        // Scaled into a 16 pt box it shrinks with it.
        let s = GlideMarkGeometry.filled(in: CGRect(x: 0, y: 0, width: 16, height: 16)).boundingRect
        expectEqual(Double(s.maxX), 457.35 * 16 / 470, accuracy: 0.02)
    }

    test("the head never touches the body, and the menu-bar glyph gives it a wider gap") {
        // The gap along the diagonal, from the head's edge to the body's nearest point, in svg units.
        func gap(template: Bool) -> Double {
            let box = template ? GlideMarkGeometry.templateViewBox : GlideMarkGeometry.viewBox
            let rect = CGRect(origin: .zero, size: box.size)
            let head = GlideMarkGeometry.head(in: rect, viewBox: box,
                                              center: template ? GlideMarkGeometry.templateHeadCenter
                                                               : GlideMarkGeometry.headCenter)
            let body = GlideMarkGeometry.body(in: rect, viewBox: box)
            var lastHead = 0.0, firstBody = 0.0, t = 0.0
            while t < 200 {
                let p = CGPoint(x: t, y: t)
                if head.contains(p) { lastHead = t }
                if firstBody == 0, body.contains(p) { firstBody = t }
                t += 0.25
            }
            return (firstBody - lastHead) * 2.0.squareRoot()
        }
        expect(gap(template: false) > 20, "the mark's head stands clear of its body: \(gap(template: false))")
        expectEqual(GlideMarkGeometry.templateViewBox, CGRect(x: 300, y: 300, width: 464, height: 464))
        expectEqual(GlideMarkGeometry.templateHeadCenter, CGPoint(x: 348, y: 348))
        // The head moves 16 units out on each axis: 16√2 along the diagonal.
        expectEqual(gap(template: true) - gap(template: false), 16 * 2.0.squareRoot(), accuracy: 0.8)
        let t = GlideMarkGeometry.filled(in: CGRect(x: 0, y: 0, width: 464, height: 464), template: true).boundingRect
        expectEqual(Double(t.minX), 3, accuracy: 0.1)
        expectEqual(Double(t.maxX), 460.35, accuracy: 0.1)
    }

    test("the Dock shows Wingsuit with its bundled app icon") {
        let url = repoRoot.appendingPathComponent("shell/Resources/Info.plist")
        let info = try PropertyListSerialization.propertyList(from: Data(contentsOf: url), format: nil) as? [String: Any]
        expect(info?["LSUIElement"] as? Bool != true, "menu-bar agents are hidden from the Dock")
        expect(info?["LSBackgroundOnly"] as? Bool != true, "background apps are hidden from the Dock")
        expectEqual(info?["CFBundleIconFile"] as? String, "AppIcon")
    }

    test("the app icon is the flyer on a flat #17191F tile, set off-centre as in the svg") {
        expectEqual(AppIcon.tileColor, RGBA(hex: 0x17191F))
        expectEqual(Double(AppIcon.markFraction), 470 / 804.7, accuracy: 0.0005)
        expectEqual(Double(AppIcon.markOffset), 14 / 804.7, accuracy: 0.0005)
    }

    test("the menu-bar icon is a 16 pt template of the mark") {
        let image = MenuBarIcon.image()
        expect(image.isTemplate, "template, so macOS tints it")
        expectEqual(image.size, CGSize(width: 16, height: 16))
        expectEqual(image.accessibilityDescription, "Wingsuit")
    }

    test("the app icon renders every iconset size from one vector source") {
        expectEqual(AppIcon.iconsetEntries.map(\.name), [
            "icon_16x16.png", "icon_16x16@2x.png", "icon_32x32.png", "icon_32x32@2x.png",
            "icon_128x128.png", "icon_128x128@2x.png", "icon_256x256.png", "icon_256x256@2x.png",
            "icon_512x512.png", "icon_512x512@2x.png",
        ])
        expectEqual(AppIcon.iconsetEntries.map(\.pixels), [16, 32, 32, 64, 128, 256, 256, 512, 512, 1024])
        let image = MainActor.assumeIsolated { AppIcon.render(pixels: 64) }
        expectEqual(image?.width, 64)
        expectEqual(image?.height, 64)
    }

    // MARK: Motion

    test("the panel opens from the pill with a calm spring: a small scale, no bounce, no blur") {
        let open = PanelMotion.open(reduceMotion: false)
        expectEqual(open.curve, .spring(response: 0.42, damping: 0.9))
        expectEqual(open.hidden, PanelMotion.Pose(scale: 0.97, offsetY: 6, opacity: 0, blur: 0))
        expectEqual(PanelMotion.shown, PanelMotion.Pose(scale: 1, offsetY: 0, opacity: 1, blur: 0))
        expectEqual(PanelMotion.anchor(for: .above), .bottom)
        let close = PanelMotion.close(reduceMotion: false)
        expectEqual(close.curve, .easeIn(0.22))
        expectEqual(close.hidden, open.hidden)
        expectEqual(close.duration, 0.22, accuracy: 0.0001)
    }

    test("reduce motion only fades, 0.15 s each way") {
        for motion in [PanelMotion.open(reduceMotion: true), PanelMotion.close(reduceMotion: true)] {
            expectEqual(motion.curve, .fade(0.15))
            expectEqual(motion.hidden, PanelMotion.Pose(scale: 1, offsetY: 0, opacity: 0, blur: 0))
            expectEqual(motion.duration, 0.15, accuracy: 0.0001)
        }
        expectEqual(BarMotion.change(reduceMotion: false), BarMotion(fade: 0.18, widthSpring: 0.35))
        expectEqual(BarMotion.change(reduceMotion: true), BarMotion(fade: 0.15, widthSpring: nil))
        expectEqual(BarMotion.widthDamping, 0.88, "the pill's width settles without a wobble")
        expectEqual(DockMotion.of(reduceMotion: false), DockMotion(hoverFade: 0.12, pressScale: 0.94))
        expectEqual(DockMotion.of(reduceMotion: true), DockMotion(hoverFade: 0.15, pressScale: 1))
    }

    // MARK: Dock

    test("the dock is a 34 pt pill of three 30×26 buttons and a separator") {
        expectEqual(DockLayout.height, 34)
        expectEqual(DockLayout.radius, 17)
        expectEqual(DockLayout.button, CGSize(width: 30, height: 26))
        expectEqual(DockLayout.buttonRadius, 13)
        expectEqual(DockLayout.separator, CGSize(width: 1, height: 14))
        // 4 + 30 + 2 + (2 + 1 + 2) + 2 + 30 + 2 + 30 + 4
        expectEqual(DockLayout.size, CGSize(width: 109, height: 34))
        expectEqual(DockButton.allCases, [.panel, .mic, .settings])
        expectEqual(DockButton.allCases.map(\.label), ["Open Wingsuit", "Talk", "Settings"])
    }

    // MARK: Toast

    test("Always listening being down becomes a toast whose Fix it opens Settings › Voice") {
        let bar = BarState(kind: .waiting, text: ToastRules.alwaysDown,
                           agents: [AgentDot(agent: "A", state: .failed)], feedback: .problem)
        let toast = ToastRules.from(bar: bar)
        expectEqual(toast, Toast(message: "Always listening isn't working", level: .warning, action: .fixIt(.voice)))
        expectEqual(ToastAction.fixIt(.voice).title, "Fix it")
        expectEqual(ToastAction.fixIt(.voice).effect, .openSettings(.voice))
        // The core's words, wingsuit-pilot's copy::ALWAYS_DOWN.
        let rust = try String(contentsOf: repoRoot.appendingPathComponent("crates/pilot/src/copy.rs"), encoding: .utf8)
        let escaped = ToastRules.alwaysDown.replacingOccurrences(of: "\u{203a}", with: "\\u{203a}")
        expect(rust.contains("pub const ALWAYS_DOWN: &str = \"\(escaped)\";"), "copy::ALWAYS_DOWN is \(ToastRules.alwaysDown)")
    }

    test("other bars make no toast") {
        expectEqual(ToastRules.from(bar: BarState(kind: .idle, text: "")), nil)
        expectEqual(ToastRules.from(bar: BarState(kind: .waiting, text: "Which column?", detail: "1 or 2")), nil)
        expectEqual(ToastRules.from(bar: BarState(kind: .waiting, text: "Kev is slow to answer right now. Try again.")), nil)
        expectEqual(ToastRules.from(bar: BarState(kind: .waiting, text: "Numbers isn't open. Say \"open Numbers\" first.")), nil)
        expectEqual(ToastRules.from(bar: BarState(kind: .thinking, text: ToastRules.alwaysDown)), nil)
        // The old picker-down note is gone from the core; nothing reads it as a toast.
        expectEqual(ToastRules.from(bar: BarState(kind: .waiting, text: "Kev isn't running. Run wingsuit models up.")), nil)
    }

    // MARK: Settings

    test("Settings can open at a section") {
        let model = SettingsModel()
        expectEqual(model.section, .models)
        model.section = .general
        expectEqual(model.section, .general)
    }

    // MARK: Snapshots

    test("snapshots cover the pill, the toast and both appearances") {
        let names = MainActor.assumeIsolated { Snapshot.plannedNames() }
        for name in ["pill-idle", "pill-allow", "panel", "panel-parallel", "panel-reply", "toast", "settings-general",
                     "mark-badges", "setup-fresh"] {
            expect(names.contains("\(name)-dark"), "\(name)-dark")
            expect(names.contains("\(name)-light"), "\(name)-light")
        }
        expect(names.contains("app-icon"), "app-icon")
        expectEqual(Set(names).count, names.count)
    }
}
