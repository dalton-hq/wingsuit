import CoreGraphics
import Foundation

// AppKit coordinates (bottom-left origin). A 1440×900 screen with an 80 pt Dock at the bottom
// and a 25 pt menu bar on top.
private let screen = CGRect(x: 0, y: 0, width: 1440, height: 900)
private let visible = CGRect(x: 0, y: 80, width: 1440, height: 795)
private let size = CGSize(width: 300, height: 36)

func placementTests() {
    test("bottom center is 28 above visible minY") {
        let origin = barOrigin(corner: .bottomCenter, size: size, visible: visible)
        expectEqual(origin, CGPoint(x: 570, y: 108))
    }

    test("corners sit inset from the visible frame, bottoms 28 above the Dock") {
        expectEqual(barOrigin(corner: .bottomLeft, size: size, visible: visible), CGPoint(x: 16, y: 108))
        expectEqual(barOrigin(corner: .bottomRight, size: size, visible: visible), CGPoint(x: 1124, y: 108))
        expectEqual(barOrigin(corner: .topLeft, size: size, visible: visible), CGPoint(x: 16, y: 823))
        expectEqual(barOrigin(corner: .topRight, size: size, visible: visible), CGPoint(x: 1124, y: 823))
        expectEqual(barOrigin(corner: .topRight, size: size, visible: visible, inset: 0), CGPoint(x: 1140, y: 839))
    }

    test("drop near top-left snaps top-left") {
        expectEqual(snapCorner(drop: CGPoint(x: 120, y: 840), in: screen), .topLeft)
    }

    test("drop near bottom middle snaps bottomCenter") {
        expectEqual(snapCorner(drop: CGPoint(x: 760, y: 140), in: screen), .bottomCenter)
    }

    test("drops snap to the nearest of the five anchors") {
        expectEqual(snapCorner(drop: CGPoint(x: 1400, y: 880), in: screen), .topRight)
        expectEqual(snapCorner(drop: CGPoint(x: 200, y: 60), in: screen), .bottomLeft)
        expectEqual(snapCorner(drop: CGPoint(x: 1300, y: 200), in: screen), .bottomRight)
        // Top middle has no anchor: it goes to the nearer top corner.
        expectEqual(snapCorner(drop: CGPoint(x: 700, y: 890), in: screen), .topLeft)
        // A second screen to the right works in its own frame.
        let second = CGRect(x: 1440, y: -147, width: 2560, height: 1440)
        expectEqual(snapCorner(drop: CGPoint(x: 1440 + 1280, y: -100), in: second), .bottomCenter)
    }

    test("corner raw values are the config's bar.corner strings") {
        expectEqual(BarCorner.allCases.map(\.rawValue),
                    ["bottom_center", "bottom_left", "bottom_right", "top_left", "top_right"])
        expectEqual(BarCorner(rawValue: "bottom_center"), .bottomCenter)
    }

    test("snapshot samples cover all eight bar kinds with PDF copy") {
        let samples = SnapshotSamples.bars
        expectEqual(samples.map(\.state.kind), BarKind.allCases)
        expectEqual(Set(samples.map(\.name)).count, samples.count)
        let confirm = samples.first { $0.state.kind == .confirm }?.state
        expectEqual(confirm?.text, "Sending to Dana in 3 s")
        expectEqual(confirm?.button, .stop)
        expectEqual(samples.first { $0.state.kind == .paused }?.state.button, .resume)
    }

    test("theme metrics are the PDF's") {
        expectEqual(Theme.barHeight, 36)
        expectEqual(Theme.cornerRadius, 18)
        expectEqual(Theme.fontSize, 13)
    }

    test("waiting text splits the question from the choices") {
        expectEqual(BarText.waitingParts("Which column? 1 or 2").question, "Which column?")
        expectEqual(BarText.waitingParts("Which column? 1 or 2").choices, "1 or 2")
        expectEqual(BarText.waitingParts("Which one? 1–4").choices, "1–4")
        expectEqual(BarText.waitingParts("Pick one").question, "Pick one")
        expectEqual(BarText.waitingParts("Pick one").choices, "")
    }

    test("waiting draws the core's detail as the lighter hint") {
        // bar_waiting("B", "Which column? 1 or 2") sends text "Which column?" and detail "1 or 2".
        let split = BarText.waitingParts("Which column?", detail: "1 or 2")
        expectEqual(split.question, "Which column?")
        expectEqual(split.choices, "1 or 2")
        // No detail: the old single-string shape still splits after the "?".
        expectEqual(BarText.waitingParts("Which one? 1–4", detail: nil).choices, "1–4")
        expectEqual(BarText.waitingParts("Pick one", detail: "").choices, "")
        let waiting = SnapshotSamples.bars.first { $0.state.kind == .waiting }?.state
        expectEqual(waiting?.text, "Which column?")
        expectEqual(waiting?.detail, "1 or 2")
        // bar_agents sends a Stop button.
        expectEqual(SnapshotSamples.bars.first { $0.state.kind == .agents }?.state.button, .stop)
    }
}
