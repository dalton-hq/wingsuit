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

    test("the pill hides only while Setup is open") {
        expect(PillVisibility.shown(setupOpen: false), "shown")
        expect(!PillVisibility.shown(setupOpen: true), "setup open")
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
}
