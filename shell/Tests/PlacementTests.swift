import CoreGraphics
import AppKit
import Foundation
import SwiftUI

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
        let json = #"{"type":"bar.state","kind":"waiting","text":"Which column?","detail":"1 or 2","#
            + #""agents":[{"agent":"B","state":"waiting"}],"button":null,"countdown_ms":null}"#
        guard case let .bar(state) = try ProtoCoding.decode(CoreMsg.self, from: Data(json.utf8)) else {
            return expect(false, "not a bar.state")
        }
        let line = BarText.waitingLine(state)
        expectEqual(line.question, "Which column?")
        expectEqual(line.hint, "1 or 2")  // fails if detail is ignored
        // No detail: the text is the question, never split (a system note may hold a "?").
        let note = BarText.waitingLine(BarState(kind: .waiting, text: "Can't reach http://x/?a=1 now"))
        expectEqual(note.question, "Can't reach http://x/?a=1 now")
        expectEqual(note.hint, "")
        let waiting = SnapshotSamples.bars.first { $0.state.kind == .waiting }?.state
        expectEqual(waiting?.text, "Which column?")
        expectEqual(waiting?.detail, "1 or 2")
        // bar_agents sends a Stop button.
        expectEqual(SnapshotSamples.bars.first { $0.state.kind == .agents }?.state.button, .stop)
    }

    test("a confirm bar always has its trailing Stop, so the padding is right") {
        expectEqual(BarTrailing.of(kind: .confirm, button: nil), .sandStop)
        expectEqual(BarTrailing.of(kind: .confirm, button: .stop), .sandStop)
        expectEqual(BarTrailing.of(kind: .paused, button: .resume), .resume)
        expectEqual(BarTrailing.of(kind: .acting, button: .stop), .roundStop)
        expectEqual(BarTrailing.of(kind: .agents, button: nil), .roundStop)
        expectEqual(BarTrailing.of(kind: .thinking, button: nil), nil)
        expectEqual(BarTrailing.of(kind: .waiting, button: nil), nil)
    }

    test("stop well and glyph are the PDF's colors") {
        // Sampled from docs/design/wingsuit-overlay-designs.pdf page 2 (the Acting and Two agents Stop).
        func hex(_ c: Color) -> UInt32 {
            let n = NSColor(c).usingColorSpace(.sRGB)!
            return UInt32((n.redComponent * 255).rounded()) << 16 | UInt32((n.greenComponent * 255).rounded()) << 8
                | UInt32((n.blueComponent * 255).rounded())
        }
        expectEqual(String(hex(Theme.stopWell), radix: 16), "f0f3f4")
        expectEqual(String(hex(Theme.stopGlyph), radix: 16), "59606b")
    }

    test("every snapshot renders offscreen") {
        let dir = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("ws-snap-\(getpid())")
        defer { try? FileManager.default.removeItem(at: dir) }
        let files = try MainActor.assumeIsolated { try Snapshot.run(outDir: dir) }
        expect(files.count >= SnapshotSamples.bars.count + 1, "\(files.count) files")
        for file in files {
            let size = (try? FileManager.default.attributesOfItem(atPath: file.path)[.size] as? Int) ?? 0
            expect(size > 1000, "\(file.lastPathComponent) is \(size) bytes")
        }
    }
}
