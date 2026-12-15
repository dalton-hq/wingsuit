// Posts mouseMoved events at the current cursor position (no visible effect) for a tap test.
import CoreGraphics
import Foundation
let src = CGEventSource(stateID: .hidSystemState)
for _ in 0..<10 {
    let loc = CGEvent(source: nil)!.location
    CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: loc, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(100_000)
}
