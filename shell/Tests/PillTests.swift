import AppKit
import CoreGraphics
import Foundation
import SwiftUI

// The one pill (.superpowers one-pill brief): the idle circle and the dock are one movable pill.
// Pure geometry first (drag, snap, the saved spot, where attached cards go, the morph), then the view.
// AppKit coordinates (bottom-left origin): a 1440×900 screen, an 80 pt Dock, a 25 pt menu bar.

private let screen = CGRect(x: 0, y: 0, width: 1440, height: 900)
private let visible = CGRect(x: 0, y: 80, width: 1440, height: 795)
private let idle = DockLayout.size

private func pill(at origin: CGPoint, size: CGSize = DockLayout.size) -> CGRect {
    CGRect(origin: origin, size: size)
}

/// A UserDefaults stand-in for the saved spots.
final class MemoryPillDefaults: PillDefaults {
    var values: [String: Any] = [:]
    func object(forKey key: String) -> Any? { values[key] }
    func set(_ value: Any?, forKey key: String) { values[key] = value }
}

func pillTests() {
    // MARK: Drag

    test("a press that moves more than 4 pt is a drag; less is a click") {
        let o = CGPoint(x: 100, y: 100)
        expect(!PillDrag.isDrag(from: o, to: CGPoint(x: 103, y: 102)), "3.6 pt is a click")
        expect(!PillDrag.isDrag(from: o, to: CGPoint(x: 104, y: 100)), "exactly 4 pt is a click")
        expect(PillDrag.isDrag(from: o, to: CGPoint(x: 104, y: 101)), "4.1 pt is a drag")
        expect(PillDrag.isDrag(from: o, to: CGPoint(x: 100, y: 95)), "5 pt down is a drag")
        expectEqual(PillDrag.threshold, 4)
    }

    test("a drop is clamped into the visible frame") {
        expectEqual(PillDrag.clamp(pill(at: CGPoint(x: -50, y: 400)), into: visible).origin, CGPoint(x: 0, y: 400))
        expectEqual(PillDrag.clamp(pill(at: CGPoint(x: 1400, y: 890)), into: visible).origin,
                    CGPoint(x: 1440 - idle.width, y: 875 - idle.height))
        expectEqual(PillDrag.clamp(pill(at: CGPoint(x: 600, y: 20)), into: visible).origin, CGPoint(x: 600, y: 80))
        let inside = pill(at: CGPoint(x: 600, y: 400))
        expectEqual(PillDrag.clamp(inside, into: visible), inside)
    }

    test("the snap zones: within 24 pt of an edge's resting spot it snaps there") {
        // Left edge: rests 16 pt in; a pill 30 pt in is within 24 pt of that, 60 pt in is not.
        expectEqual(PillSnap.snap(pill(at: CGPoint(x: 30, y: 400)), in: visible).origin, CGPoint(x: 16, y: 400))
        expectEqual(PillSnap.snap(pill(at: CGPoint(x: 60, y: 400)), in: visible).origin, CGPoint(x: 60, y: 400))
        // Right edge.
        expectEqual(PillSnap.snap(pill(at: CGPoint(x: 1440 - idle.width - 5, y: 400)), in: visible).minX,
                    1440 - 16 - idle.width)
        // Top edge.
        expectEqual(PillSnap.snap(pill(at: CGPoint(x: 600, y: 875 - idle.height - 30)), in: visible).maxY, 875 - 16)
        // The bottom rests 28 pt above the Dock, like the starting corners.
        expectEqual(PillSnap.snap(pill(at: CGPoint(x: 600, y: 90)), in: visible).minY, 108)
        expectEqual(PillSnap.snap(pill(at: CGPoint(x: 600, y: 140)), in: visible).minY, 140)
        // The middle of the screen stays where it was dropped.
        let middle = pill(at: CGPoint(x: 900, y: 450))
        expectEqual(PillSnap.snap(middle, in: visible), middle)
    }

    test("a corner snap lands exactly on the starting corner's spot") {
        for corner in BarCorner.allCases {
            let spot = barOrigin(corner: corner, size: idle, visible: visible)
            let near = pill(at: CGPoint(x: spot.x + 9, y: spot.y - 7))
            expectEqual(PillSnap.snap(near, in: visible).origin, spot, corner.rawValue)
        }
    }

    test("near the bottom middle it snaps to the centre") {
        let near = pill(at: CGPoint(x: 720 - idle.width / 2 + 15, y: 100))
        expectEqual(PillSnap.snap(near, in: visible).origin, barOrigin(corner: .bottomCenter, size: idle, visible: visible))
        // Off the centre line by more than 24 pt: it stays.
        let off = pill(at: CGPoint(x: 720 - idle.width / 2 + 60, y: 100))
        expectEqual(PillSnap.snap(off, in: visible).minX, off.minX)
    }

    test("a release carries the pill a little along its velocity, then clamps and snaps") {
        let drop = pill(at: CGPoint(x: 600, y: 400))
        // 1000 pt/s for 80 ms of carry: 80 pt further.
        expectEqual(PillDrag.settle(dropped: drop, velocity: CGVector(dx: 1000, dy: 0), visible: visible).minX, 680)
        // A fling carries at most 120 pt.
        expectEqual(PillDrag.settle(dropped: pill(at: CGPoint(x: 300, y: 400)), velocity: CGVector(dx: 5000, dy: 0),
                                    visible: visible).minX, 420)
        // A fling toward the right edge: clamped, then snapped to the edge's resting spot.
        let flung = PillDrag.settle(dropped: pill(at: CGPoint(x: 1250, y: 400)), velocity: CGVector(dx: 5000, dy: 0),
                                    visible: visible)
        expectEqual(flung.maxX, 1440 - 16)
        // Still: it stays where it was dropped.
        expectEqual(PillDrag.settle(dropped: drop, velocity: .zero, visible: visible), drop)
    }

    test("the drop screen is the one holding the pill's centre, else the nearest") {
        let frames = [screen, CGRect(x: 1440, y: -147, width: 2560, height: 1440)]
        expectEqual(PillDrag.screenIndex(for: pill(at: CGPoint(x: 2000, y: 300)), frames: frames), 1)
        expectEqual(PillDrag.screenIndex(for: pill(at: CGPoint(x: 100, y: 300)), frames: frames), 0)
        // In the gap above the first screen, nearer it than the second.
        expectEqual(PillDrag.screenIndex(for: pill(at: CGPoint(x: 300, y: 1000)), frames: frames), 0)
        expectEqual(PillDrag.screenIndex(for: pill(at: CGPoint(x: 300, y: 1000)), frames: []), nil)
    }

    // MARK: Display changes

    test("following the pointer ignores brief crossings, gaps and presses") {
        let left = CGRect(x: -1920, y: -350, width: 1920, height: 1080)
        let frames = [screen, left]
        let home = pill(at: CGPoint(x: 600, y: 300))
        var follow = PillFollow()
        func sample(_ x: CGFloat, _ y: CGFloat = 300, pressed: Bool = false) -> Bool {
            follow.shouldMove(pointer: CGPoint(x: x, y: y), home: home, frames: frames, pressed: pressed)
        }
        expect(!sample(-1), "just over the seam")
        expect(!sample(0), "back on the original display")
        expect(!sample(-1), "start again")
        expect(!sample(-1, 800), "in a gap between displays")
        expect(!sample(-500), "a gap resets the pending move")
        expect(!sample(-500, pressed: true), "a drag takes precedence")
        expect(!sample(-500, pressed: true), "no transfer during a press")
        for _ in 1..<PillFollow.samples { expect(!sample(-500), "an agent's click leaves the pill alone") }
        expect(sample(-250, left.maxY), "still on that screen, even over its menu bar")
        let moved = pill(at: CGPoint(x: -500, y: 0))
        expect(!follow.shouldMove(pointer: CGPoint(x: -100, y: -345), home: moved, frames: frames,
                                  pressed: false), "stays still on the same display")
    }

    test("following waits over the projected microphone or panel and resumes on clear space") {
        let other = screen.offsetBy(dx: screen.width, dy: 0)
        let room = visible.offsetBy(dx: screen.width, dy: 0)
        let frames = [screen, other]
        let store = PillPositions(defaults: MemoryPillDefaults())
        let home = store.home(frames: frames, visibles: [visible, room], main: 0, size: idle)
        let target = store.home(frames: frames, visibles: [visible, room], main: 1, size: idle)
        let mic = CGPoint(x: room.midX, y: room.minY + barDockGap + DockLayout.height / 2)
        let panel = PillFollow.Card(size: CGSize(width: 360, height: 280), panelSide: .above)
        var follow = PillFollow()
        func sample(_ p: CGPoint, cards: [PillFollow.Card] = [], pressed: Bool = false) -> Bool {
            follow.shouldMove(pointer: p, home: home, frames: frames, pressed: pressed)
                && PillFollow.clears(p, pill: target, visible: room, cards: cards)
        }
        func stay(_ p: CGPoint, cards: [PillFollow.Card] = []) -> Bool {
            (0..<PillFollow.samples).map { _ in sample(p, cards: cards) }.last ?? false
        }
        expect(!stay(mic), "the dock must not put Talk under a stationary pointer")
        let inPanel = CGPoint(x: target.midX + 100, y: target.maxY + 60)
        expect(!stay(inPanel, cards: [panel]), "Ask would cover the pointer")
        let clear = CGPoint(x: room.minX + 90, y: room.midY)
        expect(!sample(clear, cards: [panel], pressed: true), "a drag still suppresses following")
        expect(stay(clear, cards: [panel]), "it follows onto clear space")
        expectEqual(store.saved(for: frames), nil, "previewing the destination never changes the saved spot")
    }

    test("follow checks the wide bar, attached cards and only the clickable overlays moving with them") {
        struct Display: ScreenLike { var frame: CGRect }
        let screens = [Display(frame: screen)]
        let dock = pill(at: barOrigin(corner: .bottomCenter, size: idle, visible: visible))
        let wide = PillMorph.frame(home: dock, width: 512, visible: visible)
        let edge = CGPoint(x: wide.maxX - 12, y: wide.midY)
        expect(!PillFollow.clears(edge, pill: wide, visible: visible, cards: []), "bar button")
        expect(PillFollow.clears(edge, pill: dock, visible: visible, cards: []), "outside the idle dock")
        let toast = PillFollow.Card(size: CGSize(width: 260, height: 60))
        let panel = PillFollow.Card(size: CGSize(width: 360, height: 250), panelSide: .above)
        let stack = PillAttach.stack([toast.size, panel.size], pill: wide, visible: visible)
        let cards = [toast, panel]
        for item in stack {
            let p = CGPoint(x: item.frame.midX, y: item.frame.maxY - 8)
            expect(!PillFollow.clears(p, pill: wide, visible: visible, cards: cards), "inside an attached card")
        }
        let nowhere = Rect(x: 0, y: 0, w: 0, h: 0)
        let choices = LiveMark(mark: .badges(agent: "A", badges: [Badge(n: 1, rect: nowhere)], question: "Where?",
                                             hint: "", anchor: nowhere, options: ["Mail"]), expiresAtNs: nil)
        // A point on the options card's line, where it opens beyond the attached cards (top-left space).
        let occupied = stack.reduce(wide) { $0.union($1.frame) }
        let fromTL = CGRect(x: occupied.minX, y: screen.height - occupied.maxY, width: occupied.width,
                            height: occupied.height)
        let line = OverlayLayout.interactiveFrames([1: choices], screens: screens, pill: fromTL)["1.option.1"] ?? .zero
        let p = CGPoint(x: line.midX, y: screen.height - line.midY)
        expect(!PillFollow.clears(p, pill: wide, visible: visible, cards: cards, marks: [1: choices], screens: screens),
               "inside a moving question")
        let rect = Rect(x: p.x, y: screen.height - p.y, w: 50, h: 20)
        let anchored = LiveMark(mark: .badges(agent: "B", badges: [Badge(n: 1, rect: rect)],
                                               question: "Which?", hint: "", anchor: rect), expiresAtNs: nil)
        expect(PillFollow.clears(p, pill: wide, visible: visible, cards: cards, marks: [2: anchored], screens: screens),
               "a fixed badge already on this display does not move with the pill")
    }

    test("follow checks room for activity to grow before a tall panel changes sides") {
        let dock = pill(at: barOrigin(corner: .bottomCenter, size: idle, visible: visible))
        let size = CGSize(width: 360, height: 480)
        let panel = PillFollow.Card(size: size, panelSide: .above, panelLimit: 500)
        let point = CGPoint(x: dock.midX, y: visible.maxY - 75)
        expect(!PillAttach.place(size: size, pill: dock, visible: visible).frame.contains(point), "before expansion")
        expect(!PillFollow.clears(point, pill: dock, visible: visible, cards: [panel]), "room for more activity")
        expect(PillFollow.clears(CGPoint(x: visible.maxX - 10, y: point.y),
                                pill: dock, visible: visible, cards: [panel]), "clear of the larger panel")
    }

    test("following the pointer selects the destination in AppKit coordinates") {
        let upper = CGRect(x: 0, y: 900, width: 1920, height: 1080)
        let frames = [screen, upper]
        expectEqual(PillFollow.screen(at: CGPoint(x: 500, y: 900), frames: frames), 0)
        expectEqual(PillFollow.screen(at: CGPoint(x: 500, y: 901), frames: frames), 1)
        expectEqual(PillFollow.screen(at: CGPoint(x: 500, y: upper.maxY), frames: frames), 1)
        expectEqual(PillFollow.screen(at: CGPoint(x: -20, y: 70), frames: frames), nil)
        expectEqual(PillFollow.screen(at: .zero, frames: []), nil)
    }

    // MARK: The saved spot

    test("the saved spot is keyed by the screen arrangement") {
        let one = [screen]
        let two = [screen, CGRect(x: 1440, y: 0, width: 1920, height: 1080)]
        expect(PillPositions.arrangementKey(one) != PillPositions.arrangementKey(two), "different arrangements")
        expectEqual(PillPositions.arrangementKey(one), PillPositions.arrangementKey([screen]))
        let store = PillPositions(defaults: MemoryPillDefaults())
        store.save(CGPoint(x: 300, y: 500), for: one)
        expectEqual(store.saved(for: one), CGPoint(x: 300, y: 500))
        expectEqual(store.saved(for: two), nil)
        store.save(CGPoint(x: 2000, y: 600), for: two)
        expectEqual(store.saved(for: one), CGPoint(x: 300, y: 500), "each arrangement keeps its own")
        expectEqual(PillPositions(defaults: store.defaults).saved(for: two), CGPoint(x: 2000, y: 600), "remembered")
    }

    test("a new arrangement starts at bar.corner, bottom centre when unset") {
        let defaults = MemoryPillDefaults()
        let store = PillPositions(defaults: defaults)
        let home = store.home(frames: [screen], visibles: [visible], main: 0, size: idle)
        expectEqual(home.origin, barOrigin(corner: .bottomCenter, size: idle, visible: visible))
        defaults.set("top_left", forKey: PillPositions.cornerKey)
        expectEqual(PillPositions.cornerKey, "bar.corner")
        expectEqual(store.home(frames: [screen], visibles: [visible], main: 0, size: idle).origin,
                    barOrigin(corner: .topLeft, size: idle, visible: visible))
        // A saved spot wins for its arrangement only.
        store.save(CGPoint(x: 500, y: 300), for: [screen])
        expectEqual(store.home(frames: [screen], visibles: [visible], main: 0, size: idle).origin, CGPoint(x: 500, y: 300))
        let second = CGRect(x: 1440, y: 0, width: 1920, height: 1080)
        let secondVisible = CGRect(x: 1440, y: 0, width: 1920, height: 1055)
        expectEqual(store.home(frames: [screen, second], visibles: [visible, secondVisible], main: 0, size: idle).origin,
                    barOrigin(corner: .topLeft, size: idle, visible: visible))
    }

    test("a saved spot that no longer fits is clamped onto its screen") {
        let store = PillPositions(defaults: MemoryPillDefaults())
        store.save(CGPoint(x: 1400, y: 20), for: [screen])  // the Dock grew over it
        let home = store.home(frames: [screen], visibles: [visible], main: 0, size: idle)
        expectEqual(home.origin, CGPoint(x: 1440 - idle.width, y: 80))
    }

    test("following the pointer keeps the dragged spot on differently sized displays without drift") {
        let left = CGRect(x: -2560, y: -350, width: 2560, height: 1440)
        let leftVisible = CGRect(x: -2480, y: -350, width: 2480, height: 1415)
        let frames = [screen, left]
        let store = PillPositions(defaults: MemoryPillDefaults())
        func home(_ index: Int) -> CGRect {
            store.home(frames: frames, visibles: [visible, leftVisible], main: index, size: idle)
        }
        for corner in BarCorner.allCases {
            let spot = barOrigin(corner: corner, size: idle, visible: visible)
            store.save(spot, for: frames)
            expectEqual(home(1).origin, barOrigin(corner: corner, size: idle, visible: leftVisible))
            expectEqual(home(0).origin, spot)
        }
        let dragged = CGPoint(x: -2000, y: 670)
        store.save(dragged, for: frames)
        let moved = home(0)
        expect(visible.contains(moved), "comes back to the smaller display")
        expect(moved.midX < visible.midX && moved.midY > visible.midY, "keeps the same quadrant")
        expectEqual(home(1).origin, dragged)
        expectEqual(store.saved(for: frames), dragged, "following never writes the saved spot")
    }

    test("a new starting corner moves the pill there and forgets this arrangement's spot") {
        let defaults = MemoryPillDefaults()
        let store = PillPositions(defaults: defaults)
        // The first snapshot from the core only records the corner.
        expect(!store.cornerChanged(to: .bottomCenter, frames: [screen]), "first snapshot")
        store.save(CGPoint(x: 500, y: 300), for: [screen])
        expect(!store.cornerChanged(to: .bottomCenter, frames: [screen]), "same corner")
        expectEqual(store.saved(for: [screen]), CGPoint(x: 500, y: 300))
        expect(store.cornerChanged(to: .topRight, frames: [screen]), "the user picked a new corner")
        expectEqual(store.saved(for: [screen]), nil)
        expectEqual(store.corner, .topRight)
    }

    // MARK: Attached cards

    let card = CGSize(width: 360, height: 300)

    test("activity moves clear of a target and stays put in the gap between two glides") {
        let dock = pill(at: CGPoint(x: visible.midX - idle.width / 2, y: 104))
        let first = PillAttach.place(size: card, pill: dock, visible: visible)
        let target = CGRect(x: first.frame.midX - 30, y: first.frame.midY, width: 60, height: 24)
        func choose(_ targets: [CGRect], side: AttachSide?, pointer: CGPoint = .zero, busy: Bool = false) -> (frame: CGRect, side: AttachSide) {
            PillAttach.clearPanel(size: card, anchor: dock, visible: visible, preferred: side,
                                  targets: targets, pointer: pointer, busy: busy, margin: 40)
        }
        let side = choose([target], side: first.side)
        expectEqual(side.side, .left)
        expect(!side.frame.insetBy(dx: -40, dy: -40).intersects(target), "the target and panel window should be disjoint")
        expectEqual(choose([], side: side.side).frame, side.frame)
        expectEqual(choose([target], side: .above, busy: true).frame, first.frame)
        expectEqual(choose([target], side: .above,
                           pointer: CGPoint(x: side.frame.midX, y: side.frame.midY)).side, .right)
        expectEqual(choose([target, side.frame], side: .above).side, .right)
        expectEqual(choose([visible], side: .left).frame, side.frame)
        expectEqual(choose([target.offsetBy(dx: 2000, dy: 0)], side: .above).side, .above)
    }

    test("only intended endpoints on the correct display can displace activity") {
        struct Display: ScreenLike { var frame: CGRect }
        let screens = [Display(frame: screen), Display(frame: screen.offsetBy(dx: -1440, dy: 200))]
        let marks: [Mark] = [
            .ghostCursor(agent: "A", x: -210, y: -43, label: "Click", state: .working),
            .ghostCursor(agent: "B", x: 100, y: 110, label: "Wait", state: .paused),
            .circle(rect: Rect(x: 241, y: 250, w: 66, h: 16))
        ]
        let areas = PanelTargets.protectedAreas(marks, screens: screens)
        expectEqual(areas, [CGRect(x: -242, y: 921, width: 64, height: 44),
                            CGRect(x: 241, y: 634, width: 66, height: 16)])
    }
    let spots: [(String, CGRect)] = BarCorner.allCases.map {
        ($0.rawValue, pill(at: barOrigin(corner: $0, size: idle, visible: visible)))
    } + [("middle", pill(at: CGPoint(x: 720 - idle.width / 2, y: 460)))]

    test("an attached card opens on the side with room: above, below, left, right") {
        let expected: [String: AttachSide] = [
            "bottom_center": .above, "bottom_left": .above, "bottom_right": .above,
            "top_left": .below, "top_right": .below, "middle": .above,
        ]
        for (name, p) in spots {
            let placed = PillAttach.place(size: card, pill: p, visible: visible)
            expectEqual(placed.side, expected[name]!, name)
            expect(visible.insetBy(dx: PillAttach.margin, dy: PillAttach.margin).contains(placed.frame),
                   "\(name) on screen: \(placed.frame)")
            expect(!placed.frame.intersects(p), "\(name) clear of the pill")
        }
    }

    test("a tall card goes left of a pill in the middle, right of one at the left edge") {
        let tall = CGSize(width: 360, height: 500)
        let middle = pill(at: CGPoint(x: 720 - idle.width / 2, y: 460))
        let left = PillAttach.place(size: tall, pill: middle, visible: visible)
        expectEqual(left.side, .left)
        expectEqual(left.frame.maxX, middle.minX - PillAttach.gap)
        expectEqual(left.frame.midY, middle.midY)
        let edge = pill(at: CGPoint(x: 16, y: 460))
        let right = PillAttach.place(size: tall, pill: edge, visible: visible)
        expectEqual(right.side, .right)
        expectEqual(right.frame.minX, edge.maxX + PillAttach.gap)
    }

    test("an attached card sits a gap from the pill, centred on it, kept on screen") {
        let p = pill(at: CGPoint(x: 700, y: 108))
        let above = PillAttach.place(size: card, pill: p, visible: visible).frame
        expectEqual(above.minY, p.maxY + PillAttach.gap)
        expectEqual(above.midX, p.midX)
        let corner = pill(at: barOrigin(corner: .bottomLeft, size: idle, visible: visible))
        expectEqual(PillAttach.place(size: card, pill: corner, visible: visible).frame.minX, visible.minX + PillAttach.margin)
        let top = pill(at: barOrigin(corner: .topRight, size: idle, visible: visible))
        let below = PillAttach.place(size: card, pill: top, visible: visible).frame
        expectEqual(below.maxY, top.minY - PillAttach.gap)
        expectEqual(below.maxX, visible.maxX - PillAttach.margin)
    }

    test("cards follow the pill's frame") {
        let p = pill(at: CGPoint(x: 600, y: 300))
        let a = PillAttach.place(size: card, pill: p, visible: visible).frame
        let b = PillAttach.place(size: card, pill: p.offsetBy(dx: 140, dy: 60), visible: visible).frame
        expectEqual(b.origin, CGPoint(x: a.minX + 140, y: a.minY + 60))
    }

    test("stacked cards: the toast nearest the pill, the panel beyond it") {
        let p = pill(at: barOrigin(corner: .bottomCenter, size: idle, visible: visible))
        let toast = CGSize(width: 160, height: 30)
        let placed = PillAttach.stack([toast, card], pill: p, visible: visible)
        expectEqual(placed.count, 2)
        expectEqual(placed[0].side, .above)
        expectEqual(placed[0].frame.minY, p.maxY + PillAttach.gap)
        expectEqual(placed[1].side, .above)
        expectEqual(placed[1].frame.minY, placed[0].frame.maxY + PillAttach.gap)
        expectEqual(placed[1].frame.midX, p.midX)
        // At the top the stack grows downward.
        let top = pill(at: barOrigin(corner: .topRight, size: idle, visible: visible))
        let down = PillAttach.stack([toast, card], pill: top, visible: visible)
        expectEqual(down[0].frame.maxY, top.minY - PillAttach.gap)
        expectEqual(down[1].frame.maxY, down[0].frame.minY - PillAttach.gap)
    }

    test("in a top-left space (the overlay's) the card still opens toward the room") {
        // The overlay lays out top-left: y grows down. A pill near the top opens below it.
        let bounds = CGRect(x: 0, y: 0, width: 1440, height: 900)
        let topPill = CGRect(x: 600, y: 40, width: idle.width, height: idle.height)
        let f = PillAttach.placeTopLeft(size: card, pill: topPill, bounds: bounds)
        expectEqual(f.minY, topPill.maxY + PillAttach.gap)
        let lowPill = CGRect(x: 600, y: 800, width: idle.width, height: idle.height)
        expectEqual(PillAttach.placeTopLeft(size: card, pill: lowPill, bounds: bounds).maxY, lowPill.minY - PillAttach.gap)
    }

    // MARK: The morph

    test("the pill widens from the side it is nearest") {
        let leftHome = pill(at: CGPoint(x: 16, y: 108))
        let rightHome = pill(at: CGPoint(x: 1440 - 16 - idle.width, y: 108))
        let centreHome = pill(at: barOrigin(corner: .bottomCenter, size: idle, visible: visible))
        expectEqual(PillMorph.anchor(home: leftHome, visible: visible), .leading)
        expectEqual(PillMorph.anchor(home: rightHome, visible: visible), .trailing)
        expectEqual(PillMorph.anchor(home: centreHome, visible: visible), .center)
        expectEqual(PillMorph.frame(home: leftHome, width: 300, visible: visible), CGRect(x: 16, y: 108, width: 300, height: idle.height))
        expectEqual(PillMorph.frame(home: rightHome, width: 300, visible: visible).maxX, rightHome.maxX)
        expectEqual(PillMorph.frame(home: centreHome, width: 300, visible: visible).midX, centreHome.midX)
        // Idle is the home itself.
        expectEqual(PillMorph.frame(home: centreHome, width: idle.width, visible: visible), centreHome)
    }

    test("the home comes back from a wide pill's frame") {
        for home in [pill(at: CGPoint(x: 16, y: 300)), pill(at: CGPoint(x: 1315, y: 300)), pill(at: CGPoint(x: 660, y: 300))] {
            let wide = PillMorph.frame(home: home, width: 340, visible: visible)
            expectEqual(PillMorph.home(shown: wide, idleWidth: idle.width, visible: visible), home)
        }
    }

    test("Setup leaves work, Stop and agent questions visible while hiding the idle dock") {
        let dock = BarState(kind: .idle, text: "")
        expect(PillVisibility.shown(setupOpen: false, bar: dock), "shown")
        expect(!PillVisibility.shown(setupOpen: true, bar: dock), "setup open")
        for kind in [BarKind.acting, .thinking, .agents, .confirm, .paused] {
            expect(PillVisibility.shown(setupOpen: true, bar: BarState(kind: kind, text: "Working")), kind.rawValue)
        }
        let ask = BarState(kind: .waiting, text: "Which one?", agents: [AgentDot(agent: "A", state: .waiting)])
        expect(PillVisibility.shown(setupOpen: true, bar: ask), "agent waiting")
        expect(!PillVisibility.shown(setupOpen: true, bar: LinkWatch.downBar), "Setup handles system notices")
    }

    // MARK: Springs

    test("the snap spring starts at rest, settles, and barely overshoots") {
        let s = PillSpring.snap
        expectEqual(s.response, 0.38)
        expect((0.35...0.42).contains(s.response), "the brief's range")
        expectEqual(Double(s.progress(at: 0)), 0, accuracy: 1e-9)
        expectEqual(Double(s.progress(at: s.settle)), 1, accuracy: 0.003)
        let peak = stride(from: 0.0, through: s.settle, by: 0.005).map { s.progress(at: $0) }.max()!
        expect(peak < 1.04, "overshoot \(peak)")
        expect(s.progress(at: s.response / 2) > 0.3, "moves at once")
        expectEqual(s.progress(at: s.settle + 1), 1)
    }

    test("spring frames move from one rect to another") {
        let a = CGRect(x: 0, y: 0, width: 100, height: 34)
        let b = CGRect(x: 200, y: 100, width: 300, height: 34)
        let s = PillSpring.snap
        expectEqual(s.frame(from: a, to: b, at: 0), a)
        expectEqual(s.frame(from: a, to: b, at: s.settle + 0.1), b)
    }

    // MARK: The pill

    test("confirmation text only separates the core's matching countdown suffix") {
        let save = "Saving 2 action items from standup-notes.txt to WingsuitTests/todo.txt"
        let short = ConfirmationText("Sending to Dana in 3 s", totalMs: 3000)
        expectEqual(short.action, "Sending to Dana")
        expectEqual(short.seconds, 3)
        let long = ConfirmationText(save + " in 3 s", totalMs: 3000)
        expectEqual(long.action, save)
        expectEqual(long.seconds, 3)
        let tricky = "Saving notes in 2 s in 3 s"
        expectEqual(ConfirmationText(tricky, totalMs: 2500).action, "Saving notes in 2 s")
        for ms in [nil, UInt32(2000)] {
            let other = ConfirmationText(tricky, totalMs: ms)
            expectEqual(other.action, tricky)
            expectEqual(other.seconds, nil, "do not remove anything inside a filename")
        }
        expectEqual(ConfirmationText("Saving slides in 3 seconds", totalMs: 3000).action, "Saving slides in 3 seconds")
    }

    test("confirmation seconds fall at exact boundaries and stay at zero after expiry") {
        let c = Countdown(totalMs: 5000, startNs: 200)
        expectEqual(c.secondsLeft(atNs: 0), 5)
        expectEqual(c.secondsLeft(atNs: 200 + 999_999_999), 5)
        expectEqual(c.secondsLeft(atNs: 200 + 1_000_000_000), 4)
        expectEqual(c.secondsLeft(atNs: 200 + 4_999_999_999), 1)
        expectEqual(c.secondsLeft(atNs: 200 + 5_000_000_000), 0)
        expectEqual(c.secondsLeft(atNs: UInt64.max), 0)
        expectEqual(Countdown(totalMs: 0, startNs: 1).secondsLeft(atNs: 1), 0)
    }

    test("confirmation keeps Stop, the complete review and one width throughout the countdown") {
        MainActor.assumeIsolated {
            for action in ["Sending to Dana",
                           "Saving 2 action items from standup-notes.txt to WingsuitTests/todo.txt",
                           "Saving " + String(repeating: "long notes ", count: 80) + "to WingsuitTests/todo.txt"] {
                let state = BarState(kind: .confirm, text: action + " in 3 s",
                                     agents: [AgentDot(agent: "A", state: .confirm)], button: .stop, countdownMs: 3000)
                let width = PillMetrics.width(for: state)
                expect(width <= 490, "compact even with long filenames")
                expectEqual(PanelReadout(state)?.text, state.text, "the expanded pill retains every word")
                expectEqual(PanelReadout(state)?.confirmingAgent, "A", "the review follows the same deadline")
                expectEqual(BarTrailing.of(kind: state.kind, button: state.button), .sandStop)
                let agentStop = BarActions.message(for: .stop, bar: state, tNs: 42)
                expectEqual(agentStop, .uiStop(agent: "A", tNs: 42))
                for elapsed in [0, 1000, 2000, 3000] {
                    let c = Countdown(totalMs: 3000, startNs: nowNs() - UInt64(elapsed) * 1_000_000)
                    let live = BarContent(state: state, countdown: c)
                    let actual = renderedSize(live)
                    expectEqual(actual, CGSize(width: width, height: DockLayout.height), "no layout shift on a tick")
                }
            }
        }
    }

    test("idle is exactly the three-button pill") {
        MainActor.assumeIsolated {
            let idleState = BarState(kind: .idle, text: "")
            expectEqual(PillMetrics.width(for: idleState), DockLayout.size.width)
            expectEqual(PillMetrics.height, DockLayout.height)
            expectEqual(renderedSize(PillView(state: idleState)), DockLayout.size)
        }
    }

    test("each bar state's width is its content's, measured before the pill animates to it") {
        MainActor.assumeIsolated {
            for sample in SnapshotSamples.bars where sample.state.kind != .idle {
                let w = PillMetrics.width(for: sample.state)
                expect(w > DockLayout.size.width, "\(sample.name) widens: \(w)")
                expectEqual(w, w.rounded(.up), "\(sample.name) whole points")
                let natural = renderedSize(BarContent(state: sample.state)).width
                expect(natural <= w && w - natural < 1, "\(sample.name): content \(natural), pill \(w)")
                expectEqual(renderedSize(PillView(state: sample.state, width: w)),
                            CGSize(width: w, height: DockLayout.height), sample.name)
            }
        }
    }

    test("longer words make a wider pill, up to the label's cap") {
        MainActor.assumeIsolated {
            @MainActor func width(_ text: String) -> CGFloat {
                PillMetrics.width(for: BarState(kind: .paused, text: text, button: .stop))
            }
            let short = width("Paused"), long = width("Agent A paused in Numbers")
            expect(long > short, "\(long) > \(short)")
            let huge = width(String(repeating: "word ", count: 80))
            // The words' cap, the glyph box, two gaps, the Stop and the padding around them.
            let cap = 380 + BarContent.glyph + 2 * BarContent.spacing + 26 + Theme.barPadding + BarContent.buttonInset
            expect(huge <= cap + 1, "capped: \(huge)")
        }
    }

    test("a pill at work keeps one width, and Stop stays in place whatever the step says") {
        MainActor.assumeIsolated {
            let long = String(repeating: "word ", count: 80)
            for kind in [BarKind.thinking, .acting] {
                for text in ["Clicking", "Checking the page controls in Numbers", long] {
                    let state = BarState(kind: kind, text: text, button: .stop)
                    expectEqual(PillMetrics.width(for: state), PillMetrics.workWidth)
                    expectEqual(renderedSize(BarContent(state: state, workStartedNs: 1)),
                                CGSize(width: PillMetrics.workWidth, height: DockLayout.height), text)
                }
            }
            @MainActor func draw(_ text: String) -> NSBitmapImageRep? {
                let state = BarState(kind: .acting, text: text, button: .stop)
                return ImageRenderer(content: BarContent(state: state).environment(\.motion, false)).cgImage
                    .map { NSBitmapImageRep(cgImage: $0) }
            }
            guard let a = draw("Clicking"), let b = draw(long) else { return expect(false, "drew the pill") }
            func alpha(_ image: NSBitmapImageRep, _ x: Int, _ y: Int) -> CGFloat {
                image.colorAt(x: x, y: y)?.alphaComponent ?? 0
            }
            let stop = Int(PillMetrics.workWidth - BarContent.buttonInset) - 26
            let rows = 0..<Int(DockLayout.height)
            expect(rows.contains { alpha(a, stop + 13, $0) > 0 }, "Stop is there")
            expect(rows.allSatisfy { y in (stop..<stop + 26).allSatisfy { alpha(a, $0, y) == alpha(b, $0, y) } },
                   "the same Stop")
            expect(rows.allSatisfy { y in (stop - 28..<stop).allSatisfy { alpha(b, $0, y) == 0 } },
                   "long words end before the seconds and Stop")
        }
    }

    test("the seconds appear after three seconds of work") {
        MainActor.assumeIsolated {
            let start: UInt64 = 5_000_000_000
            expectEqual(WorkClock.text(since: nil, now: start), nil)
            expectEqual(WorkClock.text(since: start, now: start - 1), nil)
            expectEqual(WorkClock.text(since: start, now: start + 2_999_999_999), nil)
            expectEqual(WorkClock.text(since: start, now: start + 3_000_000_000), "0:03")
        }
    }

    test("VoiceOver hears each phase once, then how the request ended") {
        var voice = PhaseVoice()
        let clicking = BarState(kind: .acting, text: "Clicking", button: .stop)
        expectEqual(voice.next(BarState(kind: .thinking, text: "Planning the next step")), "Planning the next step")
        expectEqual(voice.next(clicking), "Clicking")
        expectEqual(voice.next(BarState(kind: .acting, text: "Clicking", detail: "2 / 3", button: .stop)), nil,
                    "the same phase")
        expectEqual(voice.next(BarState(kind: .idle, text: PillNote.done)), "Done")
        expectEqual(voice.next(BarState(kind: .idle, text: "")), nil)
        expectEqual(voice.next(clicking), "Clicking", "the next request")
        expectEqual(voice.next(BarState(kind: .listening, text: "my words")), nil, "never the person's speech")
        expectEqual(voice.next(BarState(kind: .listening, text: "", detail: PillNote.done)), "Done")
    }

    test("there is no separate idle-circle window: the pill is the one always-present window") {
        let ui = repoRoot.appendingPathComponent("shell/Sources/UI")
        let files = (try? FileManager.default.contentsOfDirectory(atPath: ui.path)) ?? []
        let source = files.filter { $0.hasSuffix(".swift") }
            .compactMap { try? String(contentsOf: ui.appendingPathComponent($0), encoding: .utf8) }
            .joined(separator: "\n")
        expect(!source.contains("class BarWindow"), "BarWindow is gone")
        expect(!source.contains("class DockWindow"), "DockWindow is gone")
        expect(source.contains("final class PillWindow: NSPanel"), "PillWindow")
        let app = (try? String(contentsOf: repoRoot.appendingPathComponent("shell/Sources/App/AppController.swift"),
                               encoding: .utf8)) ?? ""
        expect(app.contains("PillWindow()"), "the app makes the pill")
        expect(!app.contains("BarWindow") && !app.contains("DockWindow"), "and nothing else")
    }

    test("the pill's buttons and its states take clicks as before") {
        expectEqual(DockActions.action(for: .panel, tNs: 5), .togglePanel)
        expectEqual(DockActions.action(for: .mic, tNs: 5), .send(.hotkey(action: .toggle, tNs: 5)))
        expectEqual(DockActions.action(for: .settings, tNs: 5), .openSettings(nil))
    }

    // MARK: Motion of attached cards

    test("an attached card grows out of the pill from the side it opens on") {
        expectEqual(PanelMotion.anchor(for: .above), .bottom)
        expectEqual(PanelMotion.anchor(for: .below), .top)
        expectEqual(PanelMotion.anchor(for: .left), .trailing)
        expectEqual(PanelMotion.anchor(for: .right), .leading)
        let open = PanelMotion.open(reduceMotion: false)
        expectEqual(open.hidden(toward: .above).offsetY, 6)
        expectEqual(open.hidden(toward: .below).offsetY, -6)
        expectEqual(open.hidden(toward: .left).offsetX, 6)
        expectEqual(open.hidden(toward: .left).offsetY, 0)
        expectEqual(open.hidden(toward: .right).offsetX, -6)
        // Reduce Motion: a fade from wherever it is.
        let fade = PanelMotion.open(reduceMotion: true)
        for side in AttachSide.allCases {
            expectEqual(fade.hidden(toward: side), PanelMotion.Pose(scale: 1, offsetY: 0, opacity: 0, blur: 0))
        }
    }

    test("the morph is a spring in the brief's range; Reduce Motion only fades") {
        let change = BarMotion.change(reduceMotion: false)
        expect((0.35...0.42).contains(change.widthSpring ?? 0), "width spring \(String(describing: change.widthSpring))")
        expectEqual(BarMotion.change(reduceMotion: true).widthSpring, nil)
        expectEqual(PillMotion.snap(reduceMotion: false), PillSpring.snap)
        expectEqual(PillMotion.snap(reduceMotion: true), nil)
    }


    // MARK: Overlay cards with no target

    test("the options card opens from the pill, and follows it") {
        struct OneScreen: ScreenLike { var frame: CGRect }
        let screens: [any ScreenLike] = [OneScreen(frame: screen)]
        func live(_ m: Mark) -> LiveMark { LiveMark(mark: m, expiresAtNs: nil) }
        let marks: [UInt64: LiveMark] = [
            4: live(.badges(agent: "A", badges: [Badge(n: 1, rect: Rect(x: 0, y: 0, w: 0, h: 0)),
                                                Badge(n: 2, rect: Rect(x: 0, y: 0, w: 0, h: 0))],
                            question: "Which one?", hint: "Say 1 or 2", anchor: Rect(x: 0, y: 0, w: 0, h: 0),
                            options: ["Mail", "Notes"])),
        ]
        // The pill top right, in global top-left coordinates: the cards open below it.
        let top = CGRect(x: 1300, y: 41, width: idle.width, height: idle.height)
        let a = OverlayLayout.interactiveFrames(marks, screens: screens, pill: top)
        let option = a["4.option.1"] ?? .zero
        expect(option.minY > top.maxY, "the options card is below the pill: \(option)")
        expect(option.maxX <= 1440 - PillAttach.margin, "on the screen: \(option)")
        // Drag the pill down the left side: it follows.
        let moved = CGRect(x: 16, y: 500, width: idle.width, height: idle.height)
        let b = OverlayLayout.interactiveFrames(marks, screens: screens, pill: moved)
        let followed = b["4.option.2"] ?? .zero
        expect(followed.maxY < moved.minY, "above the moved pill: \(followed)")
        expect(followed.minX >= PillAttach.margin, "on the screen: \(followed)")
        // Targets keep their marks: a badge on an element stays on it, wherever the pill is.
        let badge = Badge(n: 1, rect: Rect(x: 200, y: 300, w: 80, h: 30))
        let onTarget: [UInt64: LiveMark] = [5: live(.badges(agent: "A", badges: [badge], question: "Which one?",
                                                             hint: "", anchor: Rect(x: 200, y: 300, w: 80, h: 30)))]
        expectEqual(OverlayLayout.interactiveFrames(onTarget, screens: screens, pill: top)["5.badge.1"],
                    OverlayLayout.badgeFrame(for: badge.rect.cgRect))
    }

    test("following the pointer brings the wide pill and panel together, leaving target badges in place") {
        struct Display: ScreenLike { var frame: CGRect }
        let left = CGRect(x: -1280, y: 240, width: 1280, height: 800)
        let leftVisible = CGRect(x: -1280, y: 280, width: 1280, height: 735)
        let frames = [screen, left]
        let displays = frames.map { Display(frame: $0) }
        let pointer = CGPoint(x: -400, y: 1030)
        let destination = PillFollow.screen(at: pointer, frames: frames) ?? 0
        let store = PillPositions(defaults: MemoryPillDefaults())
        let home = store.home(frames: frames, visibles: [visible, leftVisible], main: destination, size: idle)
        let wide = PillMorph.frame(home: home, width: 512, visible: leftVisible)
        let panel = PillAttach.stack([CGSize(width: 420, height: 280)], pill: wide, visible: leftVisible)[0].frame
        expect(leftVisible.contains(home) && leftVisible.contains(wide.union(panel)), "on the pointer display")

        // The overlay receives the union of all attached windows in global top-left coordinates.
        let attached = wide.union(panel)
        let anchor = CGRect(x: attached.minX, y: screen.height - attached.maxY,
                            width: attached.width, height: attached.height)
        let badge = Badge(n: 1, rect: Rect(x: 200, y: 300, w: 80, h: 30))
        let marks: [UInt64: LiveMark] = [
            1: LiveMark(mark: .badges(agent: "A", badges: [Badge(n: 1, rect: Rect(x: 0, y: 0, w: 0, h: 0))],
                                      question: "Which one?", hint: "", anchor: Rect(x: 0, y: 0, w: 0, h: 0),
                                      options: ["Mail"]), expiresAtNs: nil),
            2: LiveMark(mark: .badges(agent: "B", badges: [badge], question: "Here?", hint: "", anchor: badge.rect),
                        expiresAtNs: nil),
        ]
        let cards = OverlayLayout.interactiveFrames(marks, screens: displays, pill: anchor)
        expect((cards["1.option.1"] ?? .zero).maxX < 0, "the question moves with the pill")
        expectEqual(cards["2.badge.1"], OverlayLayout.badgeFrame(for: badge.rect.cgRect))
    }

    // MARK: Settings

    test("the dock toggle is gone; bar.corner is the starting corner") {
        let all = SettingsSection.allCases.flatMap(\.rows)
        expect(!all.contains { $0.title == "Show the dock" }, "no Show the dock")
        let corner = all.first { $0.controls == [.barCorner] }
        expectEqual(corner?.title, "Starting corner")
        expectEqual(settingsKey(for: .barCorner), "bar.corner")
    }

    // MARK: Snapshots

    test("snapshots render the pill in every state and the cards attached in several spots") {
        let names = MainActor.assumeIsolated { Snapshot.plannedNames() }
        let wanted = BarKind.allCases.map { "pill-\($0.rawValue)" }
            + ["pills", "pill-mic-open", "pill-confirm-file", "attached-bottom-center", "attached-top-right", "attached-left"]
        for name in wanted {
            expect(names.contains("\(name)-dark"), "\(name)-dark")
            expect(names.contains("\(name)-light"), "\(name)-light")
        }
        expect(!names.contains { $0.hasPrefix("bar-") || $0.hasPrefix("dock") }, "no idle circle or dock snapshots")
    }
}

/// The size a view renders at, in points.
@MainActor
func renderedSize<V: View>(_ view: V) -> CGSize {
    let renderer = ImageRenderer(content: view.environment(\.motion, false).environment(\.snapshot, true))
    renderer.scale = 1
    guard let image = renderer.cgImage else { return .zero }
    return CGSize(width: image.width, height: image.height)
}
