import AppKit
import CoreGraphics
import Foundation
import QuartzCore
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

/// `view` laid out in a window that is never shown.
@MainActor private func offscreen(_ view: some View) -> (NSWindow, NSView) {
    let window = NSWindow(contentRect: CGRect(x: 0, y: 0, width: 40, height: 40), styleMask: .borderless,
                          backing: .buffered, defer: true)
    window.isReleasedWhenClosed = false
    let host = NSHostingView(rootView: view)
    window.contentView = host
    host.layoutSubtreeIfNeeded()
    return (window, host)
}

/// The views under `view` whose layer runs a loop.
@MainActor private func loopingViews(in view: NSView) -> [NSView] {
    view.subviews.flatMap { ($0.layer?.animation(forKey: MarkLoop.key) == nil ? [] : [$0]) + loopingViews(in: $0) }
}

func polishTests() {
    test("agent colors are distinct for all eight Settings slots and follow names across reordering") {
        let names = "ABCDEFGH".map(String.init)
        let colors = names.map(AgentColor.forAgent)
        for (idx, color) in colors.enumerated() {
            expect(!colors.prefix(idx).contains { $0.dark == color.dark || $0.light == color.light },
                   "duplicate identity for \(names[idx])")
            expect(color.dark != Accent.amber && color.dark != Accent.error, "reserve signal colors")
        }
        for (idx, name) in names.enumerated().reversed() {
            expectEqual(AgentColor.forAgent(name).dark, colors[idx].dark)
        }
        expectEqual(AgentColor.forAgent("").dark, colors[0].dark)
        expect(AgentColor.forAgent("AA").dark != AgentColor.forAgent("AB").dark, "multi-letter agents")
    }

    test("agent names and lettered pills hold 4.5:1 on dark and light glass at both wallpaper extremes") {
        for name in "ABCDEFGH" {
            let color = AgentColor.forAgent(String(name))
            for appearance in [Appearance.dark, .light] {
                for wall in [black, white] {
                    let ink = appearance == .dark ? color.dark : color.light
                    expect(ratio(ink, on: nil, appearance, over: wall) >= 4.5, "name \(name)")
                }
            }
            expect(Contrast.ratio(Accent.onAccent, color.dark) >= 4.5, "letter \(name)")
        }
    }

    test("mic meter runs only for a visible listening pill with motion allowed") {
        func enabled(_ kind: BarKind, open: Bool = true, visible: Bool = true, reduced: Bool = false) -> Bool {
            WaveformStyle.live(kind: kind, micOpen: open, visible: visible, reduceMotion: reduced)
        }
        expect(enabled(.listening), "live microphone")
        expect(!enabled(.listening, open: false), "mic closed before the last transcript")
        expect(!enabled(.listening, visible: false), "hidden pill")
        expect(!enabled(.listening, reduced: true), "Reduce Motion")
        for kind in [BarKind.idle, .thinking, .acting, .waiting, .paused, .confirm, .agents] {
            expect(!enabled(kind), "no waveform updates for other states")
        }
    }

    test("mic meter silence draws five small dots, speech stays inside the old waveform frame") {
        func heights(_ level: Double) -> [CGFloat] {
            (0..<5).map { WaveformStyle.height(index: $0, level: level, in: 12) }
        }
        expectEqual(heights(0), [3, 3, 3, 3, 3])
        expect(heights(0.6)[2] > heights(0.2)[2], "voice changes height")
        expectEqual(heights(1)[2], 12)
        expect(heights(1)[1] > heights(1)[0], "the five bars keep their silhouette")
        expect(heights(1).allSatisfy { (3...12).contains($0) }, "do not resize the pill")
    }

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

    test("a fast open stays readable on the idle pill, even if the core repeats its rest bar") {
        var note = PillNote()
        let acting = BarState(kind: .acting, text: "Open Wordle", detail: "1 / 1", button: .stop)
        let idle = BarState(kind: .idle, text: "")
        note.barChanged(from: acting, to: idle, nowNs: 100, quietMarks: true, failedAgents: [])
        expectEqual(note.shown(idle, nowNs: 100), BarState(kind: .idle, text: "Last step · Open Wordle"))
        note.barChanged(from: idle, to: idle, nowNs: 200, quietMarks: true, failedAgents: [])
        expectEqual(note.shown(idle, nowNs: 100 + PillNote.showNs - 1).text, "Last step · Open Wordle")
        expectEqual(note.shown(idle, nowNs: 100 + PillNote.showNs), idle, "then the three buttons")
        expectEqual(note.dueNs(nowNs: 100), 100 + PillNote.showNs)
        expectEqual(note.dueNs(nowNs: 100 + PillNote.showNs), nil)
    }

    test("a fast open in hands-free mode keeps the mic and shows the last step separately from speech") {
        var note = PillNote()
        let acting = BarState(kind: .acting, text: "Open Notes", button: .stop)
        let listening = BarState(kind: .listening, text: "")
        note.barChanged(from: acting, to: listening, nowNs: 100, quietMarks: true, failedAgents: [])
        let line = note.shown(listening, nowNs: 101)
        expectEqual(line, BarState(kind: .listening, text: "", detail: "Last step · Open Notes"))
        expectEqual(BarTrailing.of(kind: line.kind, button: line.button), .mic)
        expectEqual(note.shown(listening, nowNs: 100 + PillNote.showNs), listening)
        let speech = BarState(kind: .listening, text: "next")
        note.barChanged(from: listening, to: speech, nowNs: 102, quietMarks: true, failedAgents: [])
        expectEqual(note.shown(speech, nowNs: 103), speech)
        expectEqual(note.shown(listening, nowNs: 104), listening)
    }

    test("the core's own words on an idle bar show for a moment too (Stopped)") {
        var note = PillNote()
        let thinking = BarState(kind: .thinking, text: "Finding Q4 totals")
        let stopped = BarState(kind: .idle, text: "Stopped")
        note.barChanged(from: thinking, to: stopped, nowNs: 0, quietMarks: true, failedAgents: [])
        expectEqual(note.shown(stopped, nowNs: 1), stopped)
        let idle = BarState(kind: .idle, text: "")
        note.barChanged(from: stopped, to: idle, nowNs: 2, quietMarks: true, failedAgents: [])
        expectEqual(note.shown(idle, nowNs: 3), stopped, "a rest tick cannot swallow Stopped")
        expectEqual(note.shown(stopped, nowNs: PillNote.showNs), BarState(kind: .idle, text: ""))
    }

    test("a confirmed request ends on Done with its check, also beside the microphone") {
        let acting = BarState(kind: .acting, text: "Checking the result", agents: [AgentDot(agent: "A", state: .working)])
        for end in [BarState(kind: .idle, text: PillNote.done),
                    BarState(kind: .listening, text: "", detail: PillNote.done)] {
            var s = UIState()
            reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 1)
            reduce(&s, .bar(acting), nowNs: 2)
            reduce(&s, .bar(end), nowNs: 3)
            expect(PillNote.saysDone(end), "drawn with the check")
            expectEqual(s.displayBar(nowNs: 4), end)
            expectEqual(s.displayBar(nowNs: 3 + PillNote.showNs), BarState(kind: end.kind, text: ""), "then it rests")
            var failed = crowdedPanel(1)
            failed.agents[0].state = .failed
            reduce(&s, .panel(failed), nowNs: 5)
            expectEqual(s.displayBar(nowNs: 6), BarState(kind: end.kind, text: ""), "a late failure takes it back")
            var note = PillNote()
            note.barChanged(from: acting, to: end, nowNs: 0, quietMarks: true, failedAgents: ["A"])
            expectEqual(note.dueNs(nowNs: 1), nil, "a failed agent is never done")
        }
    }

    test("a fast parallel action names the work instead of guessing it succeeded") {
        let idle = BarState(kind: .idle, text: "")
        let agents = BarState(kind: .agents, text: "A Opening · B Reading",
                              agents: [AgentDot(agent: "A", state: .working), AgentDot(agent: "B", state: .working)])
        var note = PillNote()
        note.barChanged(from: agents, to: idle, nowNs: 0, quietMarks: true, failedAgents: [])
        expectEqual(note.shown(idle, nowNs: 1).text, "Last step · A Opening · B Reading")
    }

    test("no Done when the work didn't run, ended on a question, or left a card up") {
        let idle = BarState(kind: .idle, text: "")
        var a = PillNote()
        a.barChanged(from: BarState(kind: .listening, text: "open"), to: idle, nowNs: 0, quietMarks: true, failedAgents: [])
        expectEqual(a.shown(idle, nowNs: 1), idle, "listening that ended is not work done")
        var b = PillNote()
        b.barChanged(from: BarState(kind: .acting, text: "Clicking Save", button: .stop), to: idle, nowNs: 0,
                     quietMarks: false, failedAgents: [])
        expectEqual(b.shown(idle, nowNs: 1), idle, "a question is up: not done")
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
        expectEqual(note.shown(idle, nowNs: 1), idle, "the end of a countdown is not evidence the action landed")
        var panel = PanelSamples.panel
        panel.agents[0].state = .done
        panel.agents[1].state = .failed
        note.reconcile(panel)
        expectEqual(note.shown(idle, nowNs: 1).text, PillNote.done, "another agent's old failure doesn't count")
    }

    test("a late failure retires the fast step and never turns into Done on the next task") {
        let idle = BarState(kind: .idle, text: "")
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 1)
        let acting = BarState(kind: .acting, text: "Open Notes", agents: [AgentDot(agent: "A", state: .working)])
        reduce(&s, .bar(acting), nowNs: 2)
        reduce(&s, .bar(idle), nowNs: 3)
        expectEqual(s.note.shown(idle, nowNs: 4).text, "Last step · Open Notes")
        var p = PanelSamples.panel
        p.agents[0].state = .failed
        reduce(&s, .panel(p), nowNs: 5)
        expectEqual(s.note.shown(idle, nowNs: 6), idle)
        p.agents[0].state = .done
        reduce(&s, .panel(p), nowNs: 7)
        expectEqual(s.note.shown(idle, nowNs: 8), idle)
    }

    test("panel-only progress is readable after a fast action and cleared on disconnect") {
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 1)
        var p = crowdedPanel(1)
        p.agents[0].steps = [StepLine(text: "Opening", status: .active)]
        reduce(&s, .panel(p), nowNs: 2)
        p.agents[0].state = .done
        p.agents[0].steps = [StepLine(text: "Opening", status: .done)]
        reduce(&s, .panel(p), nowNs: 3)
        expectEqual(s.note.shown(s.activityBar, nowNs: 4).text, "Last step · Opening · Notes")
        disconnected(&s)
        expectEqual(s.note.shown(s.activityBar, nowNs: 5).text, "")
    }

    test("a previous task's finished card cannot acknowledge a new confirmation") {
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 1)
        var p = crowdedPanel(1)
        p.agents[0].state = .done
        reduce(&s, .panel(p), nowNs: 2)
        let confirm = BarState(kind: .confirm, text: "Sending in 3 s",
                               agents: [AgentDot(agent: "A", state: .confirm)], button: .stop, countdownMs: 3000)
        reduce(&s, .bar(confirm), nowNs: 3)
        reduce(&s, .bar(BarState(kind: .idle, text: "")), nowNs: 4)
        expectEqual(s.note.shown(s.activityBar, nowNs: 5).text, "")
        p.agents[0].state = .failed
        reduce(&s, .panel(p), nowNs: 6)
        expectEqual(s.note.shown(s.activityBar, nowNs: 7).text, "")
    }

    test("a new panel task after Stop cannot be hidden behind the old idle message") {
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 1)
        let stopped = BarState(kind: .idle, text: "Stopped")
        reduce(&s, .bar(stopped), nowNs: 2)
        reduce(&s, .panel(crowdedPanel(0)), nowNs: 3)
        expectEqual(s.note.shown(s.activityBar, nowNs: 4), stopped)
        var p = crowdedPanel(1)
        p.agents[0].steps = [StepLine(text: "Reading", status: .active)]
        reduce(&s, .panel(p), nowNs: 5 + PillNote.showNs)
        expectEqual(s.note.shown(s.activityBar, nowNs: 6 + PillNote.showNs).text, "Reading · Notes")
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

    test("the acting mark breathes slowly and softly") {
        let breath = MarkLoop.breath.animation(at: 0)
        expectEqual(breath.keyPath, "opacity")
        expectEqual(breath.fromValue as? Double, 1)
        let low = breath.toValue as? Double ?? 0
        expect(low >= 0.55 && low < 0.8, "never fades out: \(low)")
        expect(breath.autoreverses, "back up as softly as down")
        expect(MarkLoop.breath.cycle >= 1.6 && MarkLoop.breath.cycle <= 3, "slow: \(MarkLoop.breath.cycle) s")
        expectEqual(breath.duration * 2, MarkLoop.breath.cycle, accuracy: 0.001)
    }

    test("a loop never ends and picks up where the clock is, so a redraw does not jump") {
        for loop in [MarkLoop.breath, .spin] {
            let start = loop.animation(at: 0)
            expectEqual(start.repeatCount, .infinity)
            expect(!start.isRemovedOnCompletion, "survives a hidden window")
            expectEqual(start.timeOffset, 0, accuracy: 0.001)
            expectEqual(loop.animation(at: loop.cycle * 7.25).timeOffset, loop.cycle / 4, accuracy: 0.001)
        }
        let spin = MarkLoop.spin.animation(at: 0)
        expectEqual(spin.duration, MarkLoop.spin.cycle, accuracy: 0.001)
        // A layer's y axis points up, so a clockwise turn is a negative one.
        expectEqual((spin.toValue as? Double ?? 0) - (spin.fromValue as? Double ?? 0), -2 * .pi, accuracy: 0.001)
    }

    test("a looping mark turns about its middle, fills its frame and lets clicks through to the pill") {
        MainActor.assumeIsolated {
            for side in [13.0, 20.0] {
                let (window, host) = offscreen(LoopingMark(loop: .spin) { Circle() }.frame(width: side, height: side))
                guard let turning = loopingViews(in: host).first, let layer = turning.layer,
                      let drawn = turning.subviews.first else {
                    return expect(false, "no looping view at \(side) pt")
                }
                expectEqual(drawn.frame.size, CGSize(width: side, height: side))
                func middle() -> CGPoint {
                    drawn.layer!.convert(CGPoint(x: drawn.bounds.midX, y: drawn.bounds.midY), to: host.layer)
                }
                let still = middle()
                // In a window on screen AppKit moves a layer's anchor back to its corner.
                for anchor in [CGPoint(x: 0, y: 0), CGPoint(x: 0.5, y: 0.5), CGPoint(x: 1, y: 1)] {
                    layer.anchorPoint = anchor
                    layer.transform = CATransform3DMakeRotation(1, 0, 0, 1)
                    expectEqual(middle().x, still.x, accuracy: 0.01)
                    expectEqual(middle().y, still.y, accuracy: 0.01)
                    layer.transform = CATransform3DIdentity
                }
                expect(host.hitTest(CGPoint(x: host.bounds.midX, y: host.bounds.midY)).map { $0 === host } ?? true,
                       "clicks reach the pill")
                window.contentView = nil
            }
        }
    }

    test("the spinner and the acting mark stand still in snapshots, and move on their own otherwise") {
        MainActor.assumeIsolated {
            for mark in [AnyView(Spinner()), AnyView(ActingMark())] {
                let still = offscreen(mark.frame(width: 13, height: 13).environment(\.motion, false))
                expect(loopingViews(in: still.1).isEmpty, "a still mark has no loop")
                guard !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion else { continue }
                let moving = offscreen(mark.frame(width: 13, height: 13))
                expectEqual(loopingViews(in: moving.1).count, 1)
            }
        }
    }

    // MARK: Spacing on the 4 pt grid

    test("the pill's padding and gaps sit on the 4 pt grid") {
        for v in [Theme.barPadding, BarContent.spacing, PillAttach.gap, PillAttach.margin, PillSnap.side, PillSnap.top] {
            expectEqual(v.truncatingRemainder(dividingBy: 4), 0, "\(v)")
        }
        expectEqual(BarContent.buttonInset, 4, "a 26 pt button centred in the 34 pt pill")
    }
}
