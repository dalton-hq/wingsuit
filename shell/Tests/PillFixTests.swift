import CoreGraphics
import Foundation

// The one-pill review's findings, as pure state (no window is shown in tests):
// I1 a card shown again during its fade, I2 the starting corner at first launch, and the press and
// attach fixes (M1, M2, M3, M5, M6, M7, M8).

private let screen = CGRect(x: 0, y: 0, width: 1440, height: 900)
private let visible = CGRect(x: 0, y: 80, width: 1440, height: 795)
private let idle = DockLayout.size

func pillFixTests() {
    // MARK: I1: a card shown again while it fades out

    test("a card shows: it orders front in its closed pose, then opens") {
        var life = CardLife()
        expect(!life.wanted && !life.onScreen, "starts hidden")
        expectEqual(life.show(), [.orderFront, .open])
        expect(life.wanted && life.onScreen, "shown")
        expectEqual(life.show(), [], "showing again changes nothing")
    }

    test("a card hides: it closes, then orders out when the close is done") {
        var life = CardLife()
        _ = life.show()
        let effects = life.hide()
        guard case let .close(generation)? = effects.first, effects.count == 1 else {
            return expect(false, "one close: \(effects)")
        }
        expect(!life.wanted && life.onScreen, "leaves the stack at once, still on screen while it fades")
        expectEqual(life.closed(generation: generation), [.orderOut])
        expect(!life.onScreen, "gone")
        expectEqual(life.hide(), [], "hiding a hidden card changes nothing")
    }

    test("a card shown again during its fade opens again from where it is, and stays (I1)") {
        var life = CardLife()
        _ = life.show()
        guard case let .close(first)? = life.hide().first else { return expect(false, "a close") }
        // The core sent thinking (the toast went), then the refused call brought it back.
        expectEqual(life.show(), [.open], "back to shown from mid-fade: no second orderFront")
        expect(life.wanted && life.onScreen, "shown")
        expectEqual(life.closed(generation: first), [], "the old fade's end never orders it out")
        expect(life.onScreen, "still on screen")
    }

    test("a stale fade's end never cuts a newer fade short") {
        var life = CardLife()
        _ = life.show()
        guard case let .close(first)? = life.hide().first else { return expect(false, "a close") }
        _ = life.show()
        guard case let .close(second)? = life.hide().first else { return expect(false, "a close") }
        expect(first != second, "each close has its own generation")
        expectEqual(life.closed(generation: first), [], "the first fade's end is stale")
        expect(life.onScreen, "the second fade is still running")
        expectEqual(life.closed(generation: second), [.orderOut])
    }

    test("a card opens from the pill's side: it starts a little toward the pill") {
        let card = CGRect(x: 500, y: 200, width: 160, height: 30)
        expectEqual(CardMotion.start(of: card, side: .above, reduceMotion: false), card.offsetBy(dx: 0, dy: -CardMotion.travel))
        expectEqual(CardMotion.start(of: card, side: .below, reduceMotion: false), card.offsetBy(dx: 0, dy: CardMotion.travel))
        expectEqual(CardMotion.start(of: card, side: .left, reduceMotion: false), card.offsetBy(dx: CardMotion.travel, dy: 0))
        expectEqual(CardMotion.start(of: card, side: .right, reduceMotion: false), card.offsetBy(dx: -CardMotion.travel, dy: 0))
        expectEqual(CardMotion.start(of: card, side: .above, reduceMotion: true), card, "Reduce Motion: a fade in place")
        expect(CardMotion.travel > 0 && CardMotion.travel <= 12, "a short travel: \(CardMotion.travel)")
    }

    // MARK: I2: the starting corner at first launch

    test("a non-default starting corner moves the pill at first launch (I2)") {
        let store = PillPositions(defaults: MemoryPillDefaults())
        // No local copy yet, no saved spot: the pill sits at the fallback (bottom centre).
        expect(store.cornerChanged(to: .topRight, frames: [screen]), "the pill goes to the core's corner now")
        expectEqual(store.corner, .topRight)
        expectEqual(store.home(frames: [screen], visibles: [visible], main: 0, size: idle).origin,
                    barOrigin(corner: .topRight, size: idle, visible: visible))
        // The next launch reads the same corner: nothing moves.
        expect(!store.cornerChanged(to: .topRight, frames: [screen]), "same corner at the next launch")
    }

    test("the default corner at first launch moves nothing, and a saved spot is kept") {
        let fresh = PillPositions(defaults: MemoryPillDefaults())
        expect(!fresh.cornerChanged(to: .bottomCenter, frames: [screen]), "already there")
        // A spot dragged before the first snapshot arrived (an old build) stays where the user put it.
        let defaults = MemoryPillDefaults()
        let dragged = PillPositions(defaults: defaults)
        dragged.save(CGPoint(x: 500, y: 300), for: [screen])
        expect(!dragged.cornerChanged(to: .topLeft, frames: [screen]), "the saved spot wins")
        expectEqual(dragged.saved(for: [screen]), CGPoint(x: 500, y: 300))
    }

    test("picking the starting corner again sends a dragged pill back to it (M10)") {
        let store = PillPositions(defaults: MemoryPillDefaults())
        _ = store.cornerChanged(to: .topRight, frames: [screen])
        store.save(CGPoint(x: 500, y: 300), for: [screen])
        expect(store.cornerPicked(.topRight, frames: [screen]), "the pill goes back to its corner")
        expectEqual(store.saved(for: [screen]), nil)
    }

    // MARK: M1, M2: the press

    test("a refit while pressed keeps the pill under the mouse (M1)") {
        var press = PillPress()
        press.down(at: CGPoint(x: 700, y: 120), windowOrigin: CGPoint(x: 660, y: 107), snapTarget: nil)
        // A partial transcript widens the window (its origin moves left 40 pt) before the 4 pt threshold.
        press.windowShifted(by: CGVector(dx: -40, dy: 0))
        expectEqual(press.moved(to: CGPoint(x: 702, y: 121)).origin, nil, "still a click")
        let step = press.moved(to: CGPoint(x: 720, y: 120))
        expect(step.began, "a drag now")
        expectEqual(step.origin, CGPoint(x: 640, y: 107), "the window moves by the mouse's 20 pt, from its refit origin")
    }

    test("a click during the snap resumes it (M2)") {
        var press = PillPress()
        let target = CGRect(x: 15, y: 107, width: idle.width + 2, height: idle.height + 2)
        press.down(at: CGPoint(x: 100, y: 200), windowOrigin: CGPoint(x: 90, y: 190), snapTarget: target)
        expectEqual(press.up(), .click(resume: target))
        // A press with no snap in flight resumes nothing.
        press.down(at: CGPoint(x: 100, y: 200), windowOrigin: CGPoint(x: 90, y: 190), snapTarget: nil)
        expectEqual(press.up(), .click(resume: nil))
        // A drag ends in a drop; the snap it caught is replaced by the drop's own.
        press.down(at: CGPoint(x: 100, y: 200), windowOrigin: CGPoint(x: 90, y: 190), snapTarget: target)
        _ = press.moved(to: CGPoint(x: 140, y: 200))
        expectEqual(press.up(), .drop)
        expect(!press.isPressed, "released")
    }

    // MARK: M3, M8: one attach rule for every card

    test("a card follows a dragged pill at once, and springs only when its place changes on its own (M3, M8)") {
        let at = CGRect(x: 100, y: 100, width: 200, height: 100)
        let next = at.offsetBy(dx: 30, dy: 0)
        expectEqual(AttachMove.decide(current: at, moving: nil, to: at, visible: true, animated: true), .stay)
        expectEqual(AttachMove.decide(current: at, moving: next, to: next, visible: true, animated: true), .stay,
                    "already springing there")
        expectEqual(AttachMove.decide(current: at, moving: nil, to: next, visible: true, animated: true), .spring)
        // Rigid (a drag or a snap): it jumps, even mid-spring, so it never trails behind.
        expectEqual(AttachMove.decide(current: at, moving: next, to: next.offsetBy(dx: 5, dy: 0), visible: true,
                                      animated: false), .jump)
        expectEqual(AttachMove.decide(current: at, moving: nil, to: next, visible: false, animated: true), .jump,
                    "not on screen yet")
        expectEqual(AttachMove.decide(current: at, moving: nil, to: CGRect(x: 100, y: 100, width: 200, height: 140),
                                      visible: true, animated: true), .jump, "a new size jumps")
    }

    // MARK: M5: Setup hides every card with the pill

    test("the cards hide with the pill while Setup is open (M5)") {
        expect(PillVisibility.cardsShown(setupOpen: false), "shown")
        expect(!PillVisibility.cardsShown(setupOpen: true), "hidden with the pill")
    }

    // MARK: M6: a card taller than the screen

    test("a card taller than the room is capped to the visible frame (M6)") {
        let tall = CGSize(width: 360, height: 1200)
        let p = CGRect(origin: barOrigin(corner: .bottomCenter, size: idle, visible: visible), size: idle)
        let placed = PillAttach.place(size: tall, pill: p, visible: visible)
        let inner = visible.insetBy(dx: PillAttach.margin, dy: PillAttach.margin)
        expect(inner.contains(placed.frame), "on screen: \(placed.frame)")
        expectEqual(PillAttach.maxCardHeight(in: visible), inner.height)
    }
}

/// The panel with many agents: taller than a laptop screen.
func crowdedPanel(_ n: Int) -> PanelState {
    PanelState(youSaid: "do all of it", agents: (0..<n).map { i in
        AgentCard(agent: String(UnicodeScalar(65 + i)!), app: "Notes", win: nil, title: "Task \(i)", state: .working,
                  steps: (1...4).map { StepLine(text: "Step \($0)", status: .done) }, question: nil)
    }, footer: "")
}

func panelCapTests() {
    test("long choices wrap inside the agent card and keep their full labels") {
        MainActor.assumeIsolated {
            var p = PanelSamples.panel
            let short = renderedSize(PanelView(panel: p))
            p.agents[1].question?.options = ["Revenue estimates for international accounts",
                                            "Operating costs for this quarter", "Current tax expenses"]
            let wrapped = renderedSize(PanelView(panel: p))
            expectEqual(wrapped.width, PanelView.width)
            expect(wrapped.height > short.height + 40, "the options need more than one row")
        }
    }

    test("long waiting text with a long hint still fits a narrow display") {
        MainActor.assumeIsolated {
            let state = BarState(kind: .waiting, text: String(repeating: "Which window ", count: 10) + "?",
                                 detail: String(repeating: "1 or 2 ", count: 16))
            let width = PillMetrics.width(for: state)
            expect(width <= 480, "waiting pill measures \(width) points")
        }
    }

    test("a panel with many agents scrolls inside its cap, so the input row stays on screen (M6)") {
        MainActor.assumeIsolated {
            let free = renderedSize(PanelView(panel: crowdedPanel(8)))
            expect(free.height > 600, "uncapped it is tall: \(free.height)")
            let capped = renderedSize(PanelView(panel: crowdedPanel(8), maxHeight: 500))
            expect(capped.height <= 500 && capped.height > 440, "capped: \(capped.height)")
            // A short panel is unchanged by the cap.
            let short = renderedSize(PanelView(panel: crowdedPanel(1)))
            expectEqual(renderedSize(PanelView(panel: crowdedPanel(1), maxHeight: 500)), short)
        }
    }
}
