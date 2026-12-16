import CoreGraphics
import Foundation
import SwiftUI

// The polish pass: text readable on any wallpaper, a stop on the pill whenever Wingsuit works,
// states a person reads at a glance (done, stopped), and the pill's spacing on the 4 pt grid.

private let white = RGBA(255, 255, 255), black = RGBA(0, 0, 0)

/// `ink` on `fill` (nil: the bare glass), on the glass of `appearance`, over `wall`.
private func ratio(_ ink: RGBA, on fill: RGBA?, _ appearance: Appearance, over wall: RGBA) -> Double {
    let glass = Contrast.over(Palette.of(appearance).tint, wall)
    let surface = fill.map { Contrast.over($0, glass) } ?? glass
    return Contrast.ratio(Contrast.over(ink, surface), surface)
}

func polishTests() {
    // MARK: Readable on any wallpaper

    test("every word on the pill and its cards holds 4.5:1 over white and black, light and dark") {
        for appearance in [Appearance.dark, .light] {
            let p = Palette.of(appearance)
            let pairs: [(String, RGBA, RGBA?)] = [
                ("text", p.text, nil),
                ("secondary (thinking, hints, the panel status)", p.secondary, nil),
                ("secondary on a field (placeholders)", p.secondary, p.fieldFill),
                ("text on a field", p.text, p.fieldFill),
                ("amber Stop on its wash", p.amberInk, Accent.amber.alpha(Accent.washOpacity)),
                ("Resume on the accent wash", p.text, Accent.solid.alpha(Accent.washOpacity)),
            ]
            for (name, wall) in [("white", white), ("black", black)] {
                for (what, ink, fill) in pairs {
                    let r = ratio(ink, on: fill, appearance, over: wall)
                    expect(r >= 4.5, "\(appearance) over \(name): \(what) \(String(format: "%.2f", r))")
                }
            }
        }
    }

    test("the amber ink is amber: the bright arc's own color in dark, a deep amber in light") {
        expectEqual(Palette.of(.dark).amberInk, RGBA(hex: 0xFCD34D))
        expectEqual(Palette.of(.light).amberInk, RGBA(hex: 0x92400E))
        expectEqual(Accent.amber, RGBA(hex: 0xFBBF24), "the arc and the dots keep the doc's amber")
    }

    test("the mark and the thin accent strokes hold 3:1 on the glass, light and dark") {
        for appearance in [Appearance.dark, .light] {
            let p = Palette.of(appearance)
            for (name, wall) in [("white", white), ("black", black)] {
                for (what, ink) in [("mark stroke", p.markStroke), ("mark dot", p.markDot), ("accent ink", p.accentInk)] {
                    let r = ratio(ink, on: nil, appearance, over: wall)
                    expect(r >= 3, "\(appearance) over \(name): \(what) \(String(format: "%.2f", r))")
                }
            }
        }
        // Dark keeps the doc's mark; the app icon's tile is always dark, so it keeps it too.
        expectEqual(Palette.of(.dark).markStroke, Accent.markStroke)
        expectEqual(Palette.of(.dark).markDot, Accent.markDot)
    }

    test("a card beside a corner pill lines up with the pill's outer edge") {
        let visible = CGRect(x: 0, y: 80, width: 1440, height: 795)
        let idle = DockLayout.size
        let topRight = CGRect(origin: barOrigin(corner: .topRight, size: idle, visible: visible), size: idle)
        let toast = PillAttach.place(size: CGSize(width: 180, height: 30), pill: topRight, visible: visible).frame
        expectEqual(toast.maxX, topRight.maxX, "right edges line up")
        let bottomLeft = CGRect(origin: barOrigin(corner: .bottomLeft, size: idle, visible: visible), size: idle)
        let panel = PillAttach.place(size: CGSize(width: 360, height: 300), pill: bottomLeft, visible: visible).frame
        expectEqual(panel.minX, bottomLeft.minX, "left edges line up")
    }

    // MARK: A stop whenever Wingsuit works

    test("thinking, acting and agents all carry a Stop on the pill") {
        expectEqual(BarTrailing.of(kind: .thinking, button: nil), .roundStop)
        expectEqual(BarTrailing.of(kind: .acting, button: .stop), .roundStop)
        expectEqual(BarTrailing.of(kind: .acting, button: nil), .roundStop)
        expectEqual(BarTrailing.of(kind: .agents, button: nil), .roundStop)
        expectEqual(BarTrailing.of(kind: .confirm, button: .stop), .sandStop)
        expectEqual(BarTrailing.of(kind: .paused, button: .resume), .resume)
        expectEqual(BarActions.message(for: .stop, bar: BarState(kind: .thinking, text: "Finding Q4 totals"), tNs: 7),
                    .uiStop(agent: nil, tNs: 7), "Stop while thinking stops everything")
    }

    test("listening carries the mic, so a click stops listening as it started it") {
        expectEqual(BarTrailing.of(kind: .listening, button: nil), .mic)
        expectEqual(DockActions.action(for: .mic, tNs: 3), .send(.hotkey(action: .toggle, tNs: 3)))
        expectEqual(BarTrailing.of(kind: .waiting, button: nil), nil, "a question has nothing to stop")
    }

    // MARK: Done and stopped, at a glance

    test("work that ends on an idle pill says Done for a moment, then the buttons come back") {
        var note = PillNote()
        let acting = BarState(kind: .acting, text: "Opening Q4 totals", detail: "1 / 3", button: .stop)
        let idle = BarState(kind: .idle, text: "")
        note.barChanged(from: acting, to: idle, nowNs: 100, quietMarks: true, failedAgents: [])
        expectEqual(note.shown(idle, nowNs: 100), BarState(kind: .idle, text: PillNote.done))
        expectEqual(note.shown(idle, nowNs: 100 + PillNote.showNs - 1).text, PillNote.done)
        expectEqual(note.shown(idle, nowNs: 100 + PillNote.showNs), idle, "then the three buttons")
        expectEqual(note.dueNs(nowNs: 100), 100 + PillNote.showNs)
        expectEqual(note.dueNs(nowNs: 100 + PillNote.showNs), nil)
    }

    test("the core's own words on an idle bar show for a moment too (Stopped)") {
        var note = PillNote()
        let thinking = BarState(kind: .thinking, text: "Finding Q4 totals")
        let stopped = BarState(kind: .idle, text: "Stopped")
        note.barChanged(from: thinking, to: stopped, nowNs: 0, quietMarks: true, failedAgents: [])
        expectEqual(note.shown(stopped, nowNs: 1), stopped)
        expectEqual(note.shown(stopped, nowNs: PillNote.showNs), BarState(kind: .idle, text: ""))
    }

    test("no Done when the work didn't run, ended on a question, or left a card up") {
        let idle = BarState(kind: .idle, text: "")
        var a = PillNote()
        a.barChanged(from: BarState(kind: .listening, text: "open"), to: idle, nowNs: 0, quietMarks: true, failedAgents: [])
        expectEqual(a.shown(idle, nowNs: 1), idle, "listening that ended is not work done")
        var b = PillNote()
        b.barChanged(from: BarState(kind: .acting, text: "Clicking Save", button: .stop), to: idle, nowNs: 0,
                     quietMarks: false, failedAgents: [])
        expectEqual(b.shown(idle, nowNs: 1), idle, "a stuck card or a question is up: not done")
        var c = PillNote()
        c.barChanged(from: BarState(kind: .acting, text: "Clicking Save", button: .stop), to: idle, nowNs: 0,
                     quietMarks: true, failedAgents: [])
        c.barChanged(from: idle, to: BarState(kind: .listening, text: ""), nowNs: 5, quietMarks: true, failedAgents: [])
        expectEqual(c.shown(BarState(kind: .listening, text: ""), nowNs: 6).kind, .listening, "a new state wins")
        expectEqual(c.shown(idle, nowNs: 7), idle, "and the note is gone")
    }

    test("no Done when the agent that was working was stopped or failed") {
        let idle = BarState(kind: .idle, text: "")
        let confirm = BarState(kind: .confirm, text: "Sending to Dana in 3 s",
                               agents: [AgentDot(agent: "A", state: .confirm)], button: .stop, countdownMs: 3000)
        var note = PillNote()
        note.barChanged(from: confirm, to: idle, nowNs: 0, quietMarks: true, failedAgents: ["A"])
        expectEqual(note.shown(idle, nowNs: 1), idle, "A's Stop: its card says failed, the pill says nothing")
        note.barChanged(from: confirm, to: idle, nowNs: 0, quietMarks: true, failedAgents: ["B"])
        expectEqual(note.shown(idle, nowNs: 1).text, PillNote.done, "another agent's old failure doesn't count")
    }

    test("an idle pill with words is a note: a check for Done, its words, no buttons") {
        MainActor.assumeIsolated {
            let done = BarState(kind: .idle, text: PillNote.done)
            let w = PillMetrics.width(for: done)
            expect(w > 60 && w < DockLayout.size.width + 40, "a short pill: \(w)")
            expectEqual(renderedSize(PillView(state: done, width: w)), CGSize(width: w, height: DockLayout.height))
            expectEqual(PillMetrics.width(for: BarState(kind: .idle, text: "")), DockLayout.size.width)
        }
    }

    // MARK: Alive, not busy

    test("the acting mark breathes slowly and softly; still under Reduce Motion or in snapshots") {
        let samples = stride(from: 0.0, through: 4.0, by: 0.01).map { Breath.opacity(at: $0) }
        expectEqual(samples.min()!, Breath.low, accuracy: 0.01)
        expectEqual(samples.max()!, 1, accuracy: 0.01)
        expect(Breath.low >= 0.55, "never fades out: \(Breath.low)")
        expect(Breath.period >= 1.6 && Breath.period <= 3, "slow: \(Breath.period) s")
        expectEqual(Breath.opacity(at: nil), 1, "still")
    }

    // MARK: Spacing on the 4 pt grid

    test("the pill's padding and gaps sit on the 4 pt grid") {
        for v in [Theme.barPadding, BarContent.spacing, PillAttach.gap, PillAttach.margin, PillSnap.side, PillSnap.top] {
            expectEqual(v.truncatingRemainder(dividingBy: 4), 0, "\(v)")
        }
        expectEqual(BarContent.buttonInset, 4, "a 26 pt button centred in the 34 pt pill")
    }
}
