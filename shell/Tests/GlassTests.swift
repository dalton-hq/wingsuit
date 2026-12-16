import AppKit
import CoreGraphics
import Foundation
import SwiftUI

// The Glass redesign (docs/superpowers/specs/2026-12-16-glass-redesign-design.md): tokens, the mark,
// motion, the dock, the toast and the shell-only "Show the dock" setting. All pure.

func glassTests() {
    // MARK: Tokens

    test("glass tokens are the doc's, per appearance") {
        let d = Palette.of(.dark), l = Palette.of(.light)
        expectEqual(d.tint.rgb, RGBA(28, 30, 38).rgb)
        expectEqual(l.tint, RGBA(246, 246, 248, 0.62))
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
        expectEqual(d.secondary, RGBA(255, 255, 255, 0.55))
        expectEqual(l.secondary, RGBA(hex: 0x6B7079))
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
        expectEqual(Accent.markStroke, RGBA(hex: 0x7DD3FC))
        expectEqual(Accent.markDot, RGBA(hex: 0xA5B4FC))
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
        expectEqual(PanelMetrics.iconButton, 26)
        expectEqual(ToastMetrics.height, 30)
    }

    // MARK: Mark

    test("the glide mark is mark.html's path in a 32 viewBox") {
        expectEqual(GlideMarkGeometry.viewBox, 32)
        expectEqual(GlideMarkGeometry.strokeWidth, 4.2)
        expectEqual(GlideMarkGeometry.dotCenter, CGPoint(x: 25, y: 7.5))
        expectEqual(GlideMarkGeometry.dotRadius, 3.6)
        let b = GlideMarkGeometry.filled(in: CGRect(x: 0, y: 0, width: 32, height: 32)).boundingRect
        // The stroke's round caps reach 2.1 past its ends; the dot spans 21.4…28.6 × 3.9…11.1.
        expectEqual(Double(b.minX), 2.4, accuracy: 0.05)
        expectEqual(Double(b.maxX), 28.6, accuracy: 0.05)
        expectEqual(Double(b.minY), 3.9, accuracy: 0.05)
        expectEqual(Double(b.maxY), 27.6, accuracy: 0.05)
        // Scaled into a 16 pt box it halves.
        let s = GlideMarkGeometry.filled(in: CGRect(x: 0, y: 0, width: 16, height: 16)).boundingRect
        expectEqual(Double(s.maxX), 14.3, accuracy: 0.05)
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
        expectEqual(Double(AppIcon.markFraction), 40.0 / 72.0, accuracy: 0.0001)
    }

    // MARK: Motion

    test("the panel opens with the doc's spring, from the bottom centre") {
        let open = PanelMotion.open(reduceMotion: false)
        expectEqual(open.curve, .spring(response: 0.42, damping: 0.78))
        expectEqual(open.hidden, PanelMotion.Pose(scale: 0.92, offsetY: 14, opacity: 0, blur: 4))
        expectEqual(PanelMotion.shown, PanelMotion.Pose(scale: 1, offsetY: 0, opacity: 1, blur: 0))
        expectEqual(PanelMotion.anchor, .bottom)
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

    test("the dock sits centred, 10 pt above the visible frame's bottom") {
        let visible = CGRect(x: 0, y: 80, width: 1440, height: 795)
        let f = DockPlacement.frame(size: DockLayout.size, visible: visible)
        expectEqual(f.midX, 720)
        expectEqual(f.minY, 90)
        expectEqual(f.size, DockLayout.size)
        // A second screen to the right, with its Dock elsewhere.
        let second = CGRect(x: 1440, y: -147, width: 2560, height: 1415)
        let g = DockPlacement.frame(size: DockLayout.size, visible: second)
        expectEqual(g.midX, 1440 + 1280)
        expectEqual(g.minY, -137)
    }

    test("the dock goes on the screen with the mouse, else the main screen") {
        let frames = [CGRect(x: 0, y: 0, width: 1440, height: 900), CGRect(x: 1440, y: 0, width: 2560, height: 1440)]
        expectEqual(DockPlacement.screenIndex(mouse: CGPoint(x: 2000, y: 500), frames: frames, main: 0), 1)
        expectEqual(DockPlacement.screenIndex(mouse: CGPoint(x: 100, y: 100), frames: frames, main: 1), 0)
        expectEqual(DockPlacement.screenIndex(mouse: CGPoint(x: -500, y: 100), frames: frames, main: 1), 1)
        expectEqual(DockPlacement.screenIndex(mouse: CGPoint(x: -500, y: 100), frames: frames, main: nil), 0)
        expectEqual(DockPlacement.screenIndex(mouse: .zero, frames: [], main: nil), nil)
    }

    test("the dock hides for setup, a confirm, or the setting off") {
        expect(DockVisibility.visible(setting: true, setupOpen: false, confirming: false), "shown")
        expect(!DockVisibility.visible(setting: false, setupOpen: false, confirming: false), "setting off")
        expect(!DockVisibility.visible(setting: true, setupOpen: true, confirming: false), "setup open")
        expect(!DockVisibility.visible(setting: true, setupOpen: false, confirming: true), "confirm")
    }

    test("a confirm bar or a confirm mark counts as confirming") {
        var s = UIState()
        expect(!DockVisibility.confirming(s), "idle")
        s.bar = BarState(kind: .confirm, text: "Sending in 3 s", button: .stop, countdownMs: 3000)
        expect(DockVisibility.confirming(s), "confirm bar")
        s.bar = BarState(kind: .idle, text: "")
        s.marks[7] = LiveMark(mark: .confirm(agent: "A", rect: Rect(x: 0, y: 0, w: 10, h: 10), title: "Deleting",
                                             subtitle: "", countdownMs: 3000), expiresAtNs: nil)
        expect(DockVisibility.confirming(s), "confirm mark")
    }

    test("the dock's buttons: the panel, the hotkey's toggle, Settings") {
        expectEqual(DockActions.action(for: .panel, tNs: 5), .togglePanel)
        expectEqual(DockActions.action(for: .mic, tNs: 5), .send(.hotkey(action: .toggle, tNs: 5)))
        expectEqual(DockActions.action(for: .settings, tNs: 5), .openSettings(nil))
    }

    test("the panel opens above the dock, centred on it, on screen") {
        let visible = CGRect(x: 0, y: 80, width: 1440, height: 795)
        let dock = DockPlacement.frame(size: DockLayout.size, visible: visible)
        let m: CGFloat = 30
        let window = CGSize(width: 360 + 2 * m, height: 200 + 2 * m)
        let f = PanelPlacement.aboveDock(windowSize: window, margin: m, dock: dock, visible: visible)
        expectEqual(f.midX, dock.midX)
        expectEqual(f.minY + m, dock.maxY + PanelPlacement.gap)  // the visible panel, not its shadow room
        // Near a screen edge it stays inside the visible frame.
        let edge = CGRect(x: 1300, y: dock.minY, width: dock.width, height: dock.height)
        let g = PanelPlacement.aboveDock(windowSize: window, margin: m, dock: edge, visible: visible)
        expect(g.maxX - m <= visible.maxX - PanelPlacement.margin, "kept on screen: \(g)")
    }

    test("with the dock shown the panel anchors to it; without, to the bar") {
        let visible = CGRect(x: 0, y: 80, width: 1440, height: 795)
        let dock = DockPlacement.frame(size: DockLayout.size, visible: visible)
        let bar = CGRect(x: 1100, y: 800, width: 240, height: 56)
        let window = CGSize(width: 420, height: 260)
        expectEqual(PanelPlacement.anchored(windowSize: window, margin: 30, dock: dock, bar: bar, visible: visible),
                    PanelPlacement.aboveDock(windowSize: window, margin: 30, dock: dock, visible: visible))
        expectEqual(PanelPlacement.anchored(windowSize: window, margin: 30, dock: nil, bar: bar, visible: visible),
                    PanelPlacement.frame(size: window, barFrame: bar, visible: visible))
    }

    // MARK: Toast

    test("the picker-down note becomes a toast whose Fix it opens Settings › Models") {
        let bar = BarState(kind: .waiting, text: "Kev isn't running. Run wingsuit models up.",
                           agents: [AgentDot(agent: "A", state: .waiting)])
        let toast = ToastRules.from(bar: bar)
        expectEqual(toast, Toast(message: "Kev isn't running", level: .warning, action: .fixIt))
        expectEqual(ToastAction.fixIt.title, "Fix it")
        expectEqual(ToastAction.fixIt.effect, .openSettings(.models))
        let laya = ToastRules.from(bar: BarState(kind: .waiting, text: "Laya isn't running. Run wingsuit models up."))
        expectEqual(laya?.message, "Laya isn't running")
    }

    test("other bars make no toast") {
        expectEqual(ToastRules.from(bar: BarState(kind: .idle, text: "")), nil)
        expectEqual(ToastRules.from(bar: BarState(kind: .waiting, text: "Which column?", detail: "1 or 2")), nil)
        expectEqual(ToastRules.from(bar: BarState(kind: .waiting, text: "Kev is slow to answer right now. Try again.")), nil)
        expectEqual(ToastRules.from(bar: BarState(kind: .waiting, text: "Numbers isn't open. Say \"open Numbers\" first.")), nil)
        expectEqual(ToastRules.from(bar: BarState(kind: .thinking, text: "Kev isn't running. Run wingsuit models up.")), nil)
    }

    // MARK: Settings

    test("Show the dock is a shell-only toggle in General, on by default") {
        let general = SettingsSection.general.rows
        let row = general.first { $0.shell == .showDock }
        expectEqual(row?.title, "Show the dock")
        expectEqual(row?.controls, [])
        let defaults = MemoryBoolDefaults()
        let shell = ShellSettings(defaults: defaults)
        expect(shell.showDock, "on by default")
        var changes: [Bool] = []
        shell.onChange = { changes.append($0.showDock) }
        shell.showDock = false
        expectEqual(defaults.bool(forKey: ShellSettings.dockHiddenKey), true)
        expect(!ShellSettings(defaults: defaults).showDock, "remembered")
        expectEqual(changes, [false])
    }

    test("Settings can open at a section") {
        let model = SettingsModel()
        expectEqual(model.section, .models)
        model.section = .general
        expectEqual(model.section, .general)
    }

    // MARK: Snapshots

    test("snapshots cover the dock, the toast and both appearances") {
        let names = MainActor.assumeIsolated { Snapshot.plannedNames() }
        for name in ["bar-idle", "panel", "dock", "toast", "dock-stack", "settings-general", "mark-badges", "setup-fresh"] {
            expect(names.contains("\(name)-dark"), "\(name)-dark")
            expect(names.contains("\(name)-light"), "\(name)-light")
        }
        expect(names.contains("app-icon"), "app-icon")
        expectEqual(Set(names).count, names.count)
    }
}
