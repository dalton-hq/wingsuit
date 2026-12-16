import CoreGraphics
import Foundation
import SwiftUI

private struct FakeScreen: ScreenLike {
    var frame: CGRect
}

private let ms: UInt64 = 1_000_000
private let main1440 = FakeScreen(frame: CGRect(x: 0, y: 0, width: 1440, height: 900))
/// Top-left global coordinates of the main screen, as Accessibility and cua-driver use.
private let screenTL = CGRect(x: 0, y: 0, width: 1440, height: 900)

func overlayGeometryTests() {
    test("toAppKit flips y on main screen") {
        expectEqual(toAppKit(Rect(x: 10, y: 20, w: 30, h: 40), screens: [main1440]),
                    CGRect(x: 10, y: 840, width: 30, height: 40))
    }

    test("toAppKit uses the primary screen's height with a second screen") {
        // A taller display to the right, raised 147 pt (AppKit y = -147).
        let second = FakeScreen(frame: CGRect(x: 1440, y: -147, width: 2560, height: 1440))
        expectEqual(toAppKit(Rect(x: 1500, y: 1000, w: 100, h: 50), screens: [main1440, second]),
                    CGRect(x: 1500, y: -150, width: 100, height: 50))
        expectEqual(toAppKit(Rect(x: 0, y: 0, w: 1, h: 1), screens: []), CGRect(x: 0, y: -1, width: 1, height: 1))
    }

    test("localRect maps global top-left into a screen's top-left space") {
        let second = CGRect(x: 1440, y: -147, width: 2560, height: 1440)
        // That screen's top edge sits at global top-left y = 900 - (-147 + 1440) = -393.
        expectEqual(localRect(Rect(x: 1500, y: -393, w: 10, h: 10), screenFrame: second, primaryHeight: 900),
                    CGRect(x: 60, y: 0, width: 10, height: 10))
        expectEqual(localRect(Rect(x: 10, y: 20, w: 30, h: 40), screenFrame: screenTL, primaryHeight: 900),
                    CGRect(x: 10, y: 20, width: 30, height: 40))
    }

    test("badge placement is top-left of target") {
        let target = CGRect(x: 420, y: 180, width: 120, height: 28)
        let badge = OverlayLayout.badgeFrame(for: target)
        expectEqual(badge.size, CGSize(width: OverlayLayout.badgeSize, height: OverlayLayout.badgeSize))
        expectEqual(CGPoint(x: badge.midX, y: badge.midY), CGPoint(x: 420, y: 180))
    }

    test("confirm toast sits right of target with 12pt gap, flips left near screen edge") {
        let size = CGSize(width: 220, height: 52)
        let target = CGRect(x: 812, y: 112, width: 60, height: 24)
        let right = OverlayLayout.sideCardFrame(target: target, size: size, screen: screenTL)
        expectEqual(right.minX, target.maxX + 12)
        expectEqual(right.midY, target.midY)
        let nearEdge = CGRect(x: 1300, y: 400, width: 60, height: 24)
        let left = OverlayLayout.sideCardFrame(target: nearEdge, size: size, screen: screenTL)
        expectEqual(left.maxX, nearEdge.minX - 12)
        expectEqual(left.midY, nearEdge.midY)
    }

    test("a side card that fits neither side goes below, inside the screen") {
        let size = CGSize(width: 700, height: 52)
        let wide = CGRect(x: 300, y: 10, width: 840, height: 30)
        let below = OverlayLayout.sideCardFrame(target: wide, size: size, screen: screenTL)
        expectEqual(below.minY, wide.maxY + 12)
        expect(below.minX >= 0 && below.maxX <= 1440, "inside the screen: \(below)")
        // Near the top edge, the vertical centre is clamped into the screen.
        let top = OverlayLayout.sideCardFrame(target: CGRect(x: 100, y: 0, width: 40, height: 10),
                                              size: CGSize(width: 200, height: 60), screen: screenTL)
        expect(top.minY >= OverlayLayout.screenMargin, "clamped: \(top)")
    }

    test("ghost cursor glide eases out and lands on target") {
        let glide = Glide(from: CGPoint(x: 0, y: 0), to: CGPoint(x: 100, y: 0), startNs: 0, durationMs: 180)
        expectEqual(glide.position(at: 0), CGPoint(x: 0, y: 0))
        let half = glide.position(at: 90 * ms)
        expect(half.x > 50, "ease-out is past halfway at half time: \(half)")
        expectEqual(glide.position(at: 180 * ms), CGPoint(x: 100, y: 0))
        expectEqual(glide.position(at: 999 * ms), CGPoint(x: 100, y: 0))
        expectEqual(glide.settledNs, 180 * ms)
    }

    test("retargeting a glide starts from where the cursor is now") {
        let glide = Glide(from: CGPoint(x: 0, y: 0), to: CGPoint(x: 100, y: 0), startNs: 0, durationMs: 180)
        let next = glide.retargeted(to: CGPoint(x: 100, y: 100), nowNs: 90 * ms, durationMs: 180)
        expectEqual(next.from, glide.position(at: 90 * ms))
        expectEqual(next.startNs, 90 * ms)
        let same = next.retargeted(to: CGPoint(x: 100, y: 100), nowNs: 120 * ms, durationMs: 180)
        expectEqual(same, next)  // the same target does not restart the glide
    }

    test("the overlay redraws once when the last glide settles, so idle cursors stop animating") {
        let a = Glide(from: .zero, to: CGPoint(x: 10, y: 0), startNs: 0, durationMs: 180)
        let b = Glide(from: .zero, to: CGPoint(x: 10, y: 0), startNs: 100 * ms, durationMs: 180)
        expectEqual(Glide.settleDelayMs([a, b], nowNs: 50 * ms), 230)
        expectEqual(Glide.settleDelayMs([a, b], nowNs: 300 * ms), nil)  // all settled
        expectEqual(Glide.settleDelayMs([], nowNs: 0), nil)
    }

    test("the fastest cursor setting jumps instead of gliding") {
        let glide = Glide(from: .zero, to: CGPoint(x: 10, y: 10), startNs: 0, durationMs: 0)
        expectEqual(glide.position(at: 0), CGPoint(x: 10, y: 10))
    }

    test("wiggle only while working and still for 300 ms") {
        let glide = Glide(from: .zero, to: CGPoint(x: 10, y: 10), startNs: 0, durationMs: 180)
        // Moving, or settled under 300 ms: no wiggle.
        expectEqual(wiggleOffset(state: .working, glide: glide, nowNs: 100 * ms), 0)
        expectEqual(wiggleOffset(state: .working, glide: glide, nowNs: 470 * ms), 0)
        // Settled 300 ms or more: within ±2 pt and not always zero.
        let samples = (0..<40).map { wiggleOffset(state: .working, glide: glide, nowNs: (480 + UInt64($0) * 23) * ms) }
        expect(samples.allSatisfy { abs($0) <= 2 }, "±2 pt: \(samples)")
        expect(samples.contains { abs($0) > 0.5 }, "it moves: \(samples)")
        // Other states never wiggle.
        for state in [AgentState.waiting, .done, .paused, .confirm, .failed] {
            expectEqual(wiggleOffset(state: state, glide: glide, nowNs: 900 * ms), 0)
        }
    }

    test("ghost cursor tag reads agent · label") {
        expectEqual(GhostCursorView.tagText(agent: "A", label: "replying"), "A · replying")
        expectEqual(GhostCursorView.tagText(agent: "C", label: ""), "C")
    }

    test("a badge tap answers the mark's agent, from the core's real badges") {
        // The fixture is a Mark::Badges as the pilot emits it. The pilot's panel cards never carry a
        // question (status.rs), so the answer must come from the mark alone.
        let draw = try ProtoCoding.decode(CoreMsg.self, from: Data(contentsOf: repoRoot
            .appendingPathComponent("proto/fixtures/core/overlay.draw-badges.json")))
        var s = UIState()
        reduce(&s, .panel(PanelState(youSaid: "", agents: [
            AgentCard(agent: "A", app: "Numbers", win: nil, title: "", state: .waiting, steps: [], question: nil),
        ], footer: "")), nowNs: 0)
        reduce(&s, draw, nowNs: 0)
        let pieces = OverlayLayout.interactivePieces(s.marks, screens: [main1440])
        guard let piece = pieces["106.badge.2"]?.piece else {
            return expect(false, "no badge 2 piece: \(pieces.keys.sorted())")
        }
        expectEqual(OverlayActions.message(for: piece, tNs: 9), .uiAnswer(agent: "A", question: 106, choice: 2))
    }

    test("an ask with no frames lists its options by the bar, and a line answers like a badge") {
        let zero = Rect(x: 0, y: 0, w: 0, h: 0)
        let mark = Mark.badges(agent: "A", badges: [Badge(n: 1, rect: zero), Badge(n: 2, rect: zero)],
                               question: "Which one?", hint: "Say 1 or 2, or click one", anchor: zero,
                               options: ["Spotify", "Spotify Helper"])
        var s = UIState()
        reduce(&s, .overlayDraw(id: 7, mark: mark, ttlMs: nil), nowNs: 0)
        let pieces = OverlayLayout.interactivePieces(s.marks, screens: [main1440])
        expectEqual(Set(pieces.keys), ["7.option.1", "7.option.2"])
        guard let one = pieces["7.option.1"], let two = pieces["7.option.2"] else { return }
        expectEqual(one.piece, .option(n: 1, label: "Spotify", agent: "A", markId: 7))
        expectEqual(OverlayActions.message(for: two.piece, tNs: 3), .uiAnswer(agent: "A", question: 7, choice: 2))
        // One line under the other, inside one card at the bottom centre, above the bar.
        let card = OptionsCard.frame(anchor: .zero, question: "Which one?", hint: "Say 1 or 2, or click one",
                                     options: ["Spotify", "Spotify Helper"], screen: screenTL)
        expectEqual(card.midX, 720)
        expect(card.maxY < 900 - Theme.barHeight, "above the bar: \(card)")
        expect(card.contains(one.frame) && card.contains(two.frame), "lines in the card: \(card) \(one.frame) \(two.frame)")
        expectEqual(one.frame.height, OptionsCard.rowHeight)
        expectEqual(two.frame.minY, one.frame.maxY)
        expectEqual(one.frame.minX, two.frame.minX)
    }

    test("the options card fits its longest line and grows a row per option") {
        let short = OptionsCard.size(question: "Which one?", hint: "Say 1 or 2, or click one", options: ["Mail", "Notes"])
        let long = OptionsCard.size(question: "Which one?", hint: "Say 1 or 2, or click one",
                                    options: ["Mail", "A very long application name indeed, really"])
        let three = OptionsCard.size(question: "Which one?", hint: "Say a number, or click one",
                                     options: ["Mail", "Notes", "Safari"])
        expect(long.width > short.width, "\(long) > \(short)")
        expectEqual(three.height - short.height, OptionsCard.rowHeight)
        // An anchored card stays beside its anchor.
        let anchored = OptionsCard.frame(anchor: CGRect(x: 100, y: 100, width: 50, height: 20), question: "Which one?",
                                         hint: "h", options: ["Mail"], screen: screenTL)
        expectEqual(anchored.minX, 150 + OverlayLayout.gap)
    }

    test("Stop on a confirm toast stops the mark's agent") {
        let b = Mark.confirm(agent: "B", rect: Rect(x: 300, y: 400, w: 60, h: 24), title: "Sending in 3 s",
                             subtitle: "Say stop to cancel", countdownMs: 3000)
        var s = UIState()
        // Agent A is also confirming, first in the bar and the panel: Stop on B's toast still stops B.
        s.bar = BarState(kind: .confirm, text: "Sending in 3 s", agents: [AgentDot(agent: "A", state: .confirm)])
        reduce(&s, .overlayDraw(id: 4, mark: b, ttlMs: nil), nowNs: 0)
        guard let piece = OverlayLayout.interactivePieces(s.marks, screens: [main1440])["4.confirm"]?.piece else {
            return expect(false, "no confirm piece")
        }
        expectEqual(OverlayActions.message(for: piece, tNs: 7), .uiStop(agent: "B", tNs: 7))
    }

    test("a ghost cursor appears at full opacity at once; other marks fade in") {
        expect(!OverlayMotion.fadesIn(.ghostCursor(agent: "A", x: 1, y: 2, label: "", state: .working)), "cursor")
        expect(OverlayMotion.fadesIn(.circle(rect: Rect(x: 0, y: 0, w: 1, h: 1))), "circle fades")
        expect(OverlayMotion.fadesIn(.note(anchor: Rect(x: 0, y: 0, w: 1, h: 1), text: "n")), "note fades")
    }

    test("stuck buttons send ui.stuck") {
        expectEqual(OverlayActions.stuck(agent: "A", reply: .showMe), .uiStuck(agent: "A", reply: .showMe))
        expectEqual(OverlayActions.stuck(agent: "A", reply: .skip), .uiStuck(agent: "A", reply: .skip))
    }

    test("overlay copy is the PDF's") {
        expectEqual(OverlayCopy.stop, "Stop")
        expectEqual(OverlayCopy.showMe, "Show me")
        expectEqual(OverlayCopy.skip, "Skip")
        expectEqual(OverlayCopy.confirmSubtitle, "Say stop to cancel")
    }

    test("the confirm toast is sized for its own subtitle") {
        let short = ConfirmCard.size(title: "Sending in 3 s", subtitle: "Say stop to cancel")
        let long = ConfirmCard.size(title: "Sending in 3 s", subtitle: "Say stop, or press Escape twice, to cancel")
        expect(long.width > short.width, "\(long) > \(short)")
    }

    test("interactive panels: one per badge, confirm and stuck card, none for fading marks") {
        func live(_ m: Mark) -> LiveMark { LiveMark(mark: m, expiresAtNs: nil) }
        let save = Rect(x: 100, y: 200, w: 80, h: 30)
        let saveAs = Rect(x: 200, y: 200, w: 90, h: 30)
        let marks: [UInt64: LiveMark] = [
            1: live(.badges(agent: "A", badges: [Badge(n: 1, rect: save), Badge(n: 2, rect: saveAs)], question: "Which one?",
                            hint: "Say 1 or 2, or click it", anchor: Rect(x: 100, y: 200, w: 190, h: 30))),
            2: live(.confirm(agent: "A", rect: Rect(x: 300, y: 400, w: 60, h: 24), title: "Sending in 3 s",
                             subtitle: "Say stop to cancel", countdownMs: 3000)),
            3: live(.stuck(agent: "A", anchor: nil, title: "I tried twice and can't find Save.",
                           subtitle: "Point at it, or tell me where it is.")),
            4: live(.circle(rect: save)),
            5: live(.ghostCursor(agent: "A", x: 1, y: 2, label: "replying", state: .working)),
        ]
        let plan = OverlayLayout.interactiveFrames(marks, screens: [main1440])
        expectEqual(Set(plan.keys), ["1.badge.1", "1.badge.2", "2.confirm", "3.stuck"])
        expectEqual(plan["1.badge.1"], OverlayLayout.badgeFrame(for: save.cgRect))
        expectEqual(plan["1.badge.2"], OverlayLayout.badgeFrame(for: saveAs.cgRect))
        expectEqual(plan["2.confirm"]?.minX, 360 + OverlayLayout.gap)
        let stuck = plan["3.stuck"] ?? .zero
        expectEqual(stuck.midX, 720)  // unanchored: bottom centre, above the bar
        expect(stuck.maxY < 900 - Theme.barHeight, "above the bar: \(stuck)")
    }

    test("interactive cards land on the screen that holds their target") {
        let second = FakeScreen(frame: CGRect(x: 1440, y: -147, width: 2560, height: 1440))
        // Second screen's top-left space starts at (1440, -393).
        expectEqual(screenFrameTL(containing: CGRect(x: 2000, y: 100, width: 10, height: 10), screens: [main1440, second]),
                    CGRect(x: 1440, y: -393, width: 2560, height: 1440))
        expectEqual(screenFrameTL(containing: nil, screens: [main1440, second]), screenTL)
    }

    test("an interactive panel takes clicks on its card only; the shadow is drawn click-through") {
        let card = CGRect(x: 100, y: 100, width: 200, height: 52)
        expectEqual(OverlayLayout.panelFrame(card: card), card)
        // The click-through layer draws the shadow of each confirm and stuck card, under its panel.
        let confirm = LiveMark(mark: .confirm(agent: "A", rect: Rect(x: 300, y: 400, w: 60, h: 24),
                                              title: "Sending in 3 s", subtitle: "Say stop to cancel",
                                              countdownMs: 3000), expiresAtNs: nil)
        let pieces = OverlayLayout.interactivePieces([2: confirm], screens: [main1440])
        expectEqual(pieces["2.confirm"]?.frame.size, ConfirmCard.size(title: "Sending in 3 s"))
    }

    test("the arrow runs from its note card to the field, right of it when there is room") {
        let field = CGRect(x: 26, y: 56, width: 207, height: 44)
        let canvas = CGRect(x: 0, y: 0, width: 540, height: 142)
        let l = ArrowNoteMark.layout(target: field, text: "Paste the invoice number from the email here", screen: canvas)
        expectEqual(l.card.minX, field.maxX + ArrowNoteMark.arrowLength + 2 * ArrowNoteMark.arrowGap)
        expectEqual(l.to, CGPoint(x: field.maxX + ArrowNoteMark.arrowGap, y: field.midY))
        expectEqual(l.from, CGPoint(x: l.card.minX - ArrowNoteMark.arrowGap, y: field.midY))
        expect(l.card.width <= NoteCard.maxTextWidth + 26, "the note wraps: \(l.card)")
    }

    test("pill buttons hug their title (the bar does not stretch)") {
        MainActor.assumeIsolated {
            for kind in [BarKind.confirm, .paused] {
                guard let state = SnapshotSamples.bars.first(where: { $0.state.kind == kind })?.state else { continue }
                // Offered 600 pt, as a row in the snapshot sheet is, the bar still takes only what it needs.
                let renderer = ImageRenderer(content: BarContent(state: state).environment(\.motion, false))
                renderer.proposedSize = ProposedViewSize(width: 600, height: nil)
                let width = renderer.cgImage.map { CGFloat($0.width) } ?? 0
                let text = TextMetrics.width(state.text)
                let button = PillButton.width(state.button == .resume ? "Resume" : "Stop")
                expect(width > 0 && width <= text + button + 80, "\(kind) bar is \(width) wide for \(text) + \(button)")
            }
        }
        expectEqual(PillButton.width("Stop"), TextMetrics.width("Stop", weight: .semibold) + 26)
    }

    test("snapshot marks cover every mark kind") {
        expectEqual(Set(OverlaySamples.marks.map(\.mark.kindName)), Set(Mark.allKindNames))
    }
}
