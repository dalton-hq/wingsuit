import AppKit
import CoreGraphics
import Foundation
import SwiftUI

// The pill lies across (its three buttons side by side) or stands up (stacked, to rest along a side of
// the screen): `bar.orientation`. Standing, it still shows a state's words across, grown sideways from
// where it stands, and stands up again when idle. AppKit coordinates, PillTests' screen.

private let screen = CGRect(x: 0, y: 0, width: 1440, height: 900)
private let visible = CGRect(x: 0, y: 80, width: 1440, height: 795)
private let lying = DockLayout.size
private let standing = DockLayout.size(.vertical)

private func at(_ x: CGFloat, _ y: CGFloat, _ size: CGSize) -> CGRect {
    CGRect(origin: CGPoint(x: x, y: y), size: size)
}

func pillOrientationTests() {
    test("standing, the pill is the lying pill turned on its side, its buttons upright") {
        expectEqual(DockLayout.size(.horizontal), lying)
        expectEqual(standing, CGSize(width: lying.height, height: lying.width))
        MainActor.assumeIsolated {
            let idle = BarState(kind: .idle, text: "")
            expectEqual(PillMetrics.size(for: idle, orientation: .vertical), standing)
            expectEqual(PillMetrics.size(for: idle, orientation: .horizontal), lying)
            expectEqual(renderedSize(PillView(state: idle, orientation: .vertical)), standing)
            // Words always lie across: a state is as tall as the lying pill.
            let thinking = BarState(kind: .thinking, text: "Finding Q4 totals")
            expectEqual(PillMetrics.size(for: thinking, orientation: .vertical),
                        CGSize(width: PillMetrics.width(for: thinking), height: DockLayout.height))
        }
    }

    test("the setting's words are the config's") {
        expectEqual(PillOrientation.horizontal.rawValue, "horizontal")
        expectEqual(PillOrientation.vertical.rawValue, "vertical")
        expectEqual(PillOrientation(setting: .string("vertical")), .vertical)
        expectEqual(PillOrientation(setting: .string("horizontal")), .horizontal)
        expectEqual(PillOrientation(setting: .string("diagonal")), .horizontal)
        expectEqual(PillOrientation(setting: nil), .horizontal)
    }

    test("a standing pill grows its words sideways from where it stands") {
        let words = CGSize(width: 300, height: DockLayout.height)
        let leftMiddle = at(16, 400, standing)
        let shown = PillMorph.frame(home: leftMiddle, size: words, visible: visible)
        expectEqual(shown.minX, leftMiddle.minX)
        expectEqual(shown.midY, leftMiddle.midY)
        let topRight = at(1440 - 16 - standing.width, 875 - 16 - standing.height, standing)
        let fromTop = PillMorph.frame(home: topRight, size: words, visible: visible)
        expectEqual(fromTop.maxX, topRight.maxX)
        expectEqual(fromTop.maxY, topRight.maxY)
        let bottom = CGRect(origin: barOrigin(corner: .bottomCenter, size: standing, visible: visible), size: standing)
        let fromBottom = PillMorph.frame(home: bottom, size: words, visible: visible)
        expectEqual(fromBottom.midX, bottom.midX)
        expectEqual(fromBottom.minY, bottom.minY)
        // Idle is the home itself.
        expectEqual(PillMorph.frame(home: leftMiddle, size: standing, visible: visible), leftMiddle)
    }

    test("a lying pill morphs exactly as before") {
        for home in [at(16, 108, lying), at(1315, 300, lying), at(660, 108, lying), at(660, 875 - 16 - 34, lying)] {
            for width in [lying.width, 300, 512] {
                expectEqual(PillMorph.frame(home: home, size: CGSize(width: width, height: lying.height), visible: visible),
                            PillMorph.frame(home: home, width: width, visible: visible))
            }
        }
    }

    test("the standing home comes back from its shown frame") {
        let homes = [at(16, 400, standing), at(1440 - 16 - standing.width, 875 - 16 - standing.height, standing),
                     CGRect(origin: barOrigin(corner: .bottomCenter, size: standing, visible: visible), size: standing),
                     at(700, 450, standing), at(16, 108, standing)]
        for home in homes {
            let shown = PillMorph.frame(home: home, size: CGSize(width: 340, height: DockLayout.height), visible: visible)
            expectEqual(PillMorph.home(shown: shown, idle: standing, visible: visible), home)
        }
    }

    test("turning the pill keeps the edges it rests on, and turning it back puts it where it was") {
        let bottomCentre = CGRect(origin: barOrigin(corner: .bottomCenter, size: lying, visible: visible), size: lying)
        let up = PillMorph.turn(bottomCentre, to: standing, visible: visible)
        expectEqual(up.size, standing)
        expectEqual(up.midX, bottomCentre.midX)
        expectEqual(up.minY, bottomCentre.minY)
        let topRight = CGRect(origin: barOrigin(corner: .topRight, size: lying, visible: visible), size: lying)
        let upRight = PillMorph.turn(topRight, to: standing, visible: visible)
        expectEqual(upRight.maxX, topRight.maxX)
        expectEqual(upRight.maxY, topRight.maxY)
        let leftMiddle = at(16, 450, lying)
        let upLeft = PillMorph.turn(leftMiddle, to: standing, visible: visible)
        expectEqual(upLeft.minX, leftMiddle.minX)
        expectEqual(upLeft.midY, leftMiddle.midY)
        for home in [bottomCentre, topRight, leftMiddle] {
            expectEqual(PillMorph.turn(PillMorph.turn(home, to: standing, visible: visible), to: lying, visible: visible), home)
        }
        // Each starting corner turns into the same corner's spot for the standing pill.
        for corner in BarCorner.allCases {
            let home = CGRect(origin: barOrigin(corner: corner, size: lying, visible: visible), size: lying)
            expectEqual(PillMorph.turn(home, to: standing, visible: visible).origin,
                        barOrigin(corner: corner, size: standing, visible: visible), corner.rawValue)
        }
    }

    test("a pill dropped beside a side edge near its middle snaps to the middle") {
        let near = at(30, visible.midY - standing.height / 2 + 14, standing)
        let snapped = PillSnap.snap(near, in: visible)
        expectEqual(snapped.minX, visible.minX + PillSnap.side)
        expectEqual(snapped.midY, visible.midY)
        let far = at(30, 300, standing)
        expectEqual(PillSnap.snap(far, in: visible).minY, 300)
        let right = at(1440 - 30 - standing.width, visible.midY - standing.height / 2 - 10, standing)
        let snappedRight = PillSnap.snap(right, in: visible)
        expectEqual(snappedRight.maxX, visible.maxX - PillSnap.side)
        expectEqual(snappedRight.midY, visible.midY)
    }

    test("a standing pill opens its cards beside it, toward the room") {
        let card = CGSize(width: 300, height: 200)
        expectEqual(PillAttach.place(size: card, pill: at(16, 400, standing), visible: visible).side, .right)
        expectEqual(PillAttach.place(size: card, pill: at(1440 - 16 - standing.width, 400, standing),
                                     visible: visible).side, .left)
        // A lying pill still opens above, then below.
        let bottom = CGRect(origin: barOrigin(corner: .bottomCenter, size: lying, visible: visible), size: lying)
        expectEqual(PillAttach.place(size: card, pill: bottom, visible: visible).side, .above)
    }

    test("the orientation is kept on this Mac, and a saved spot turns with the pill") {
        let store = PillPositions(defaults: MemoryPillDefaults())
        expectEqual(store.orientation, .horizontal)
        let home = CGRect(origin: barOrigin(corner: .bottomCenter, size: lying, visible: visible), size: lying)
        let turned = store.turn(to: .vertical, home: home, frames: [screen], visible: visible)
        expectEqual(turned, PillMorph.turn(home, to: standing, visible: visible))
        expectEqual(store.orientation, .vertical)
        expectEqual(store.saved(for: [screen]), nil, "a corner start stays a corner start")
        expectEqual(store.turn(to: .vertical, home: turned ?? home, frames: [screen], visible: visible), nil,
                    "the same orientation moves nothing")

        let dragged = PillPositions(defaults: MemoryPillDefaults())
        let spot = at(16, 450, lying)
        dragged.save(spot.origin, for: [screen])
        let up = dragged.turn(to: .vertical, home: spot, frames: [screen], visible: visible)
        expectEqual(dragged.saved(for: [screen]), up?.origin)
    }

    test("Settings lays the pill across or stands it up") {
        let all = SettingsSection.allCases.flatMap(\.rows)
        let row = all.first { $0.controls == [.barOrientation] }
        expectEqual(row?.title, "Pill layout")
        expectEqual(settingsKey(for: .barOrientation), "bar.orientation")
        expectEqual(SettingsControl.barOrientation.kind, .segments([
            SettingsOption(label: "Horizontal", value: .string("horizontal")),
            SettingsOption(label: "Vertical", value: .string("vertical")),
        ]))
        let bar = SettingsSection.bar.groups.flatMap(\.rows).map(\.controls)
        expect(bar.contains([.barOrientation]), "on the Bar page")
    }

    test("snapshots show the standing pill") {
        let names = MainActor.assumeIsolated { Snapshot.plannedNames() }
        for name in ["pill-vertical-dark", "pill-vertical-light"] {
            expect(names.contains(name), name)
        }
    }
}
