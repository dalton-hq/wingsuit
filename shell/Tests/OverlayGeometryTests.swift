import AppKit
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

/// Whether any point of `rect` (on a half-point grid) lies inside `shape`.
private func covers(_ rect: CGRect, _ shape: Path) -> Bool {
    var y = rect.minY
    while y <= rect.maxY {
        var x = rect.minX
        while x <= rect.maxX {
            if shape.contains(CGPoint(x: x, y: y)) { return true }
            x += 0.5
        }
        y += 0.5
    }
    return false
}

func overlayGeometryTests() {
    test("overlay windows and clickable marks never scale into place") {
        MainActor.assumeIsolated {
            // Construct the real surfaces without ordering them onto the desktop.
            _ = NSApplication.shared
            let panel = MarkPanel(frame: CGRect(x: 0, y: 0, width: 80, height: 30), content: Color.clear)
            expectEqual(panel.animationBehavior, .none)
            expect(!panel.isVisible, "a test panel stays offscreen")
            if let screen = NSScreen.screens.first {
                let window = OverlayWindow(screen: screen, model: OverlayModel(), primaryHeight: screen.frame.height)
                expectEqual(window.animationBehavior, .none)
                expect(!window.isVisible, "a test overlay stays offscreen")
            }
        }
    }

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

    test("a background pointer on the raised right display stays off the middle and left displays") {
        let left = FakeScreen(frame: CGRect(x: -1440, y: 0, width: 1440, height: 900))
        let right = FakeScreen(frame: CGRect(x: 1440, y: 0, width: 1920, height: 1080))
        let screens = [main1440, left, right]
        let height = primaryHeight(screens)
        let tips = screens.compactMap { screen -> CGPoint? in
            let space = MarkSpace(screenFrame: screen.frame, primaryHeight: height)
            let tip = space.local(x: 3200, y: -80)
            return GhostCursorLayout(tip: tip, in: space.bounds, tagWidth: 90)?.tip
        }
        expectEqual(tips, [CGPoint(x: 1760, y: 100)])
    }

    test("badge placement is top-left of target") {
        let target = CGRect(x: 420, y: 180, width: 120, height: 28)
        let badge = OverlayLayout.badgeFrame(for: target)
        expectEqual(badge.size, CGSize(width: OverlayLayout.badgeSize, height: OverlayLayout.badgeSize))
        expectEqual(CGPoint(x: badge.midX, y: badge.midY), CGPoint(x: 420 + OverlayLayout.badgeInset, y: 180 + OverlayLayout.badgeInset))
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

    test("the overlay redraws once when the last landing pulse ends, so idle cursors stop animating") {
        let a = Glide(from: .zero, to: CGPoint(x: 10, y: 0), startNs: 0, durationMs: 180, press: true)
        let b = Glide(from: .zero, to: CGPoint(x: 10, y: 0), startNs: 100 * ms, durationMs: 180, press: true)
        expectEqual(Glide.settleDelayMs([a, b], nowNs: 50 * ms), 230 + Glide.landingMs)
        expectEqual(Glide.settleDelayMs([a, b], nowNs: (280 + UInt64(Glide.landingMs)) * ms), nil)  // all settled
        expectEqual(Glide.settleDelayMs([], nowNs: 0), nil)
    }

    test("a ghost cursor flies a gentle arc that bows up, and lands exactly") {
        let glide = Glide(from: CGPoint(x: 0, y: 200), to: CGPoint(x: 300, y: 200), startNs: 0, durationMs: 180)
        let mid = glide.position(at: 60 * ms)
        expect(mid.y < 200 - 5, "the path rises off the straight line: \(mid)")
        expect(mid.y > 200 - 0.25 * 300, "but only gently: \(mid)")
        expectEqual(glide.position(at: 180 * ms), CGPoint(x: 300, y: 200))
        // A long trip arcs no higher than a short one would look silly at: the bow is capped.
        let far = Glide(from: CGPoint(x: 0, y: 500), to: CGPoint(x: 2000, y: 500), startNs: 0, durationMs: 180)
        expect(far.position(at: 60 * ms).y > 500 - Glide.maxBow - 1, "capped bow")
        // Straight up and down it still bows, sideways.
        let down = Glide(from: CGPoint(x: 100, y: 0), to: CGPoint(x: 100, y: 300), startNs: 0, durationMs: 180)
        expect(abs(down.position(at: 60 * ms).x - 100) > 5, "a vertical trip bows too")
    }

    test("the trail follows the cursor along its arc, from behind it to the tip") {
        let glide = Glide(from: CGPoint(x: 0, y: 200), to: CGPoint(x: 300, y: 200), startNs: 0, durationMs: 180)
        let trail = glide.trail(at: 60 * ms)
        expect(trail.count >= 4, "a smooth trail: \(trail.count) points")
        expectEqual(trail.last, glide.position(at: 60 * ms))
        expect(trail.first!.x < trail.last!.x, "it starts behind the cursor")
        expect(glide.trail(at: 0).isEmpty, "no trail before it moves")
        expect(glide.trail(at: 180 * ms).isEmpty, "no trail once it lands")
    }

    test("the landing pulse grows and fades out after arrival") {
        let glide = Glide(from: .zero, to: CGPoint(x: 10, y: 10), startNs: 0, durationMs: 180, press: true)
        expectEqual(glide.landing(at: 90 * ms), nil)
        let early = glide.landing(at: 200 * ms)!, late = glide.landing(at: (180 + UInt64(Glide.landingMs) - 20) * ms)!
        expect(late > early, "it grows: \(early) → \(late)")
        expectEqual(glide.landing(at: (180 + UInt64(Glide.landingMs)) * ms), nil)
        let typing = Glide(from: .zero, to: CGPoint(x: 10, y: 10), startNs: 0, durationMs: 180)
        expectEqual(typing.landing(at: 200 * ms), nil, "no pulse without a click")
        // A second click before the cursor arrives does not turn it back; later it pulses in place.
        let early2 = typing.pressedAgain(nowNs: 90 * ms), late2 = glide.pressedAgain(nowNs: 900 * ms)
        expectEqual(early2, glide)
        expectEqual(late2.position(at: 900 * ms), glide.to)
        expectEqual(late2.landing(at: 900 * ms), 0)
    }

    test("a click pulses once where it is made, and a second click there pulses again") {
        let model = OverlayModel()
        func draw(_ id: UInt64, _ when: UInt64, _ label: String = "A · Clicking Save") -> Double? {
            let mark = Mark.ghostCursor(agent: "A", x: 10, y: 42, label: label, state: .working)
            return model.update([id: LiveMark(mark: mark, expiresAtNs: nil)], nowNs: when * ms, durationMs: 180)
        }
        expectEqual(draw(1, 0), Glide.landingMs, "the first click")
        expectEqual(draw(1, 1_000), nil, "a redraw is the same click")
        expectEqual(draw(2, 2_000), Glide.landingMs, "the second click")
        expect(model.drawings.first?.glide?.landing(at: 2_100 * ms) != nil, "a ring at the target")
        expectEqual(draw(3, 3_000, "A · Typing in Save"), nil, "only a click pulses")
    }

    test("the pointer travels on from its last target during one request and starts in place in the next") {
        let model = OverlayModel()
        func draw(_ id: UInt64, _ x: Double, _ when: UInt64) -> CGPoint? {
            let mark = Mark.ghostCursor(agent: "A", x: x, y: 42, label: "A · Clicking", state: .working)
            _ = model.update([id: LiveMark(mark: mark, expiresAtNs: nil)], nowNs: when * ms, durationMs: 180,
                             working: true)
            return model.drawings.first?.glide?.from
        }
        expectEqual(draw(1, 10, 0), CGPoint(x: 10, y: 42))
        _ = model.update([:], nowNs: 5_000 * ms, durationMs: 180, working: true)
        expect(model.drawings.isEmpty, "the first mark faded")
        expectEqual(draw(2, 200, 6_000), CGPoint(x: 10, y: 42), "from where it last pointed")
        _ = model.update([:], nowNs: 11_000 * ms, durationMs: 180)
        expectEqual(draw(3, 10, 12_000), CGPoint(x: 10, y: 42), "nothing left of the first request")
    }

    test("the fastest cursor setting jumps instead of gliding") {
        let glide = Glide(from: .zero, to: CGPoint(x: 10, y: 10), startNs: 0, durationMs: 0)
        expectEqual(glide.position(at: 0), CGPoint(x: 10, y: 10))
    }

    test("cursor animation ends after its landing pulse and respects Reduce Motion") {
        let glide = Glide(from: .zero, to: CGPoint(x: 10, y: 10), startNs: 0, durationMs: 180, press: true)
        expect(glide.animates(at: 90 * ms, motion: true, reduceMotion: false), "travel")
        expect(glide.animates(at: 200 * ms, motion: true, reduceMotion: false), "the landing pulse")
        expect(!glide.animates(at: 90 * ms, motion: true, reduceMotion: true), "Reduce Motion")
        expect(!glide.animates(at: 90 * ms, motion: false, reduceMotion: false), "still snapshots")
        let end = 180 + UInt64(Glide.landingMs)
        for now in [end, end + 300, 950, 3_950] as [UInt64] {
            expect(!glide.animates(at: now * ms, motion: true, reduceMotion: false), "no idle timeline")
            expectEqual(glide.position(at: now * ms), glide.to)
        }
    }

    test("new action ids keep the live cursor in place, then glide once to a new target") {
        let model = OverlayModel()
        var state = UIState()
        func draw(_ id: UInt64, _ x: Double, _ when: UInt64, _ status: AgentState = .working) -> Double? {
            let mark = Mark.ghostCursor(agent: "A", x: x, y: 42, label: "Save", state: status)
            reduce(&state, .overlayDraw(id: id, mark: mark, ttlMs: 4000), nowNs: when * ms)
            return model.update(state.marks, nowNs: when * ms, durationMs: 180)
        }
        expectEqual(draw(1, 0, 0), nil)
        let first = model.drawings
        expectEqual(draw(2, 0, 500), nil)
        expectEqual(model.drawings, first)
        expectEqual(draw(3, 100, 600), 180)
        guard let moving = model.drawings.first?.glide else { return expect(false, "missing glide") }
        expectEqual(moving.from, CGPoint(x: 0, y: 42))
        expectEqual(moving.to, CGPoint(x: 100, y: 42))
        expectEqual(draw(4, 100, 630, .waiting), nil)
        expectEqual(draw(4, 100.25, 700), nil)
        expectEqual(draw(5, 100, 1_000, .done), nil)
        expectEqual(model.drawings.first?.glide, moving)
        expectEqual(model.drawings.first?.id, first.first?.id)
        expectEqual(model.drawings.count, 1)
        expectEqual(nextExpiry(state), 5_000 * ms)
        expire(&state, nowNs: 5_000 * ms)
        expectEqual(model.update(state.marks, nowNs: 5_000 * ms, durationMs: 180), nil)
        expect(model.drawings.isEmpty, "no old target reappears")
        expectEqual(draw(6, 40, 5_005), nil, "no travel from an expired cursor")
    }

    test("ghost cursor tag reads agent · label") {
        expectEqual(GhostCursorView.tagText(agent: "A", label: "replying"), "A · replying")
        expectEqual(GhostCursorView.tagText(agent: "A", label: "A · replying"), "A · replying")
        expectEqual(GhostCursorView.tagText(agent: "C", label: ""), "C")
    }

    test("ghost cursor geometry keeps the tip fixed and its bounded tag clear at every corner") {
        for size in [CGSize(width: 220, height: 112), screenTL.size] {
            let bounds = CGRect(origin: .zero, size: size)
            for x in [0, size.width / 2, size.width - 1] {
                for y in [0, size.height / 2, size.height - 1] {
                    let tip = CGPoint(x: x, y: y)
                    for width in [80, 3_000] as [CGFloat] {
                        guard let layout = GhostCursorLayout(tip: tip, in: bounds, tagWidth: width) else {
                            return expect(false, "expected an on-screen cursor")
                        }
                        expectEqual(layout.tip, tip)
                        expect(bounds.insetBy(dx: 8, dy: 8).contains(layout.tag), "whole tag on screen")
                        expectEqual(layout.tag.width, min(width, 300, bounds.width - 16))
                        expect(bounds.contains(layout.arrow), "arrow reaches the edge without clipping")
                        expect(!covers(layout.tag, layout.pointer), "the tag never hides the pointer at \(tip)")
                    }
                }
            }
        }
        // In open space the tag tucks in at the pointer's tail, Figma-close, not floating away.
        let middle = GhostCursorLayout(tip: CGPoint(x: 400, y: 200), in: screenTL, tagWidth: 90)
        expectEqual(middle?.tag, CGRect(x: 414, y: 221, width: 90, height: 20))
        expectEqual(GhostCursorLayout(tip: CGPoint(x: 1440, y: 20), in: screenTL, tagWidth: 90)?.tag, nil)
    }

    test("ghost cursor keeps a long action visible on just the display containing the tip") {
        MainActor.assumeIsolated {
            let label = "Clicking the international travel reimbursement instructions for December.pdf"
            // Two raised displays side by side. Their top-left in AX space is (-240, -28) and (0, -28).
            @MainActor func display(left: Int, tipY: Double) -> some View {
                let screen = CGRect(x: left, y: 0, width: 240, height: 128)
                let space = MarkSpace(screenFrame: screen, primaryHeight: 100)
                let mark = Mark.ghostCursor(agent: "A", x: -4, y: tipY, label: label, state: .working)
                return ZStack(alignment: .topLeading) {
                    Color.clear
                    MarkView(mark: mark, space: space)
                }.frame(width: 240, height: 128).clipped()
            }
            let renderer = ImageRenderer(content: HStack(spacing: 0) {
                display(left: -240, tipY: 96)  // four points from both edges
                display(left: 0, tipY: 0)      // the tip is just on the neighbouring display
            }.environment(\.motion, false).environment(\.snapshot, true))
            guard let image = renderer.cgImage else { return expect(false, "rendered the cursor mark") }
            let pixels = NSBitmapImageRep(cgImage: image)
            // Ignore the outer 8pt so the clipped arrow alone cannot pass as a tag.
            func hasTag(left: Int) -> Bool {
                for y in stride(from: 8, to: 120, by: 4) {
                    for x in stride(from: left + 8, to: left + 232, by: 4) {
                        if (pixels.colorAt(x: x, y: y)?.alphaComponent ?? 0) > 0.25 { return true }
                    }
                }
                return false
            }
            expect(hasTag(left: 0), "the action stays on the left display")
            expect(!hasTag(left: 240), "the action does not spill onto the next display")
        }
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

    test("overlay copy is the PDF's") {
        expectEqual(OverlayCopy.stop, "Stop")
        expectEqual(OverlayCopy.confirmSubtitle, "Say stop to cancel")
    }

    test("the confirm toast is sized for its own subtitle") {
        let short = ConfirmCard.size(title: "Sending in 3 s", subtitle: "Say stop to cancel")
        let long = ConfirmCard.size(title: "Sending in 3 s", subtitle: "Say stop, or press Escape twice, to cancel")
        expect(long.width > short.width, "\(long) > \(short)")
    }

    test("interactive panels: one per badge and confirm card, none for fading marks") {
        func live(_ m: Mark) -> LiveMark { LiveMark(mark: m, expiresAtNs: nil) }
        let save = Rect(x: 100, y: 200, w: 80, h: 30)
        let saveAs = Rect(x: 200, y: 200, w: 90, h: 30)
        let marks: [UInt64: LiveMark] = [
            1: live(.badges(agent: "A", badges: [Badge(n: 1, rect: save), Badge(n: 2, rect: saveAs)], question: "Which one?",
                            hint: "Say 1 or 2, or click it", anchor: Rect(x: 100, y: 200, w: 190, h: 30))),
            2: live(.confirm(agent: "A", rect: Rect(x: 300, y: 400, w: 60, h: 24), title: "Sending in 3 s",
                             subtitle: "Say stop to cancel", countdownMs: 3000)),
            4: live(.circle(rect: save)),
            5: live(.ghostCursor(agent: "A", x: 1, y: 2, label: "replying", state: .working)),
        ]
        let plan = OverlayLayout.interactiveFrames(marks, screens: [main1440])
        expectEqual(Set(plan.keys), ["1.badge.1", "1.badge.2", "2.confirm"])
        expectEqual(plan["1.badge.1"], OverlayLayout.badgeFrame(for: save.cgRect))
        expectEqual(plan["1.badge.2"], OverlayLayout.badgeFrame(for: saveAs.cgRect))
        expectEqual(plan["2.confirm"]?.minX, 360 + OverlayLayout.gap)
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
        // The click-through layer draws the shadow of each confirm card, under its panel.
        let confirm = LiveMark(mark: .confirm(agent: "A", rect: Rect(x: 300, y: 400, w: 60, h: 24),
                                              title: "Sending in 3 s", subtitle: "Say stop to cancel",
                                              countdownMs: 3000), expiresAtNs: nil)
        let pieces = OverlayLayout.interactivePieces([2: confirm], screens: [main1440])
        expectEqual(pieces["2.confirm"]?.frame.size, ConfirmCard.size(title: "Sending in 3 s"))
    }

    test("the ring hugs its target and draws itself from the top-right corner, its dot riding the head") {
        let target = CGRect(x: 113, y: 49, width: 105, height: 44)
        let ring = CircleMark.ringFrame(for: target)
        expectEqual(ring, target.insetBy(dx: -CircleMark.pad, dy: -CircleMark.pad))
        let r = RingGeometry(ring: ring)
        expect(r.radius <= ring.height / 2 && r.radius <= RingGeometry.maxRadius, "a soft corner: \(r.radius)")
        let start = r.head(at: 0), end = r.head(at: 1)
        expect(hypot(start.x - end.x, start.y - end.y) < 0.5, "a closed ring: \(start) \(end)")
        expect(start.x > ring.midX && start.y < ring.midY, "it starts at the top-right corner: \(start)")
        let quarter = r.head(at: 0.2)
        expect(quarter.y > start.y + 5, "and runs clockwise, down the right side first: \(quarter)")
        // A small square target still gets a round ring, never a pinched one.
        let dot = RingGeometry(ring: CircleMark.ringFrame(for: CGRect(x: 0, y: 0, width: 10, height: 10)))
        expectEqual(dot.radius, dot.ring.width / 2)
    }

    test("the arrow is a curve from the note to the field, its head on the end and pointing in") {
        let field = CGRect(x: 26, y: 56, width: 207, height: 44)
        let canvas = CGRect(x: 0, y: 0, width: 540, height: 142)
        let l = ArrowNoteMark.layout(target: field, text: "Paste the invoice number from the email here", screen: canvas)
        let leader = Leader(from: l.from, to: l.to)
        let mid = leader.point(at: 0.5)
        let straight = CGPoint(x: (l.from.x + l.to.x) / 2, y: (l.from.y + l.to.y) / 2)
        expect(hypot(mid.x - straight.x, mid.y - straight.y) > 3, "it curves: \(mid)")
        expectEqual(leader.point(at: 1), l.to)
        let d = leader.direction(at: 1)
        expect(d.dx < 0, "the head points left, into the field: \(d)")
    }

    test("the arrow runs from its note card to the field, right of it when there is room") {
        let field = CGRect(x: 26, y: 56, width: 207, height: 44)
        let canvas = CGRect(x: 0, y: 0, width: 540, height: 142)
        let l = ArrowNoteMark.layout(target: field, text: "Paste the invoice number from the email here", screen: canvas)
        expectEqual(l.card.minX, field.maxX + ArrowNoteMark.arrowLength + ArrowNoteMark.arrowGap)
        expectEqual(l.to, CGPoint(x: field.maxX + ArrowNoteMark.arrowGap, y: field.midY))
        expectEqual(l.from, CGPoint(x: l.card.minX, y: field.midY))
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
