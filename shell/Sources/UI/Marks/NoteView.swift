import SwiftUI

// Note: a short card beside a target ("Add a mask here", "Typed from your words, not rewritten").
// Drawn on the click-through layer. When the same target is circled, the note stands off the ring.

struct NoteMark: View {
    var anchor: CGRect
    var text: String
    var screen: CGRect
    /// The target is circled too: the note keeps its gap from the ring, not from the target.
    var ringed = false

    static let gap: CGFloat = 10

    static func frame(anchor: CGRect, text: String, screen: CGRect, ringed: Bool) -> CGRect {
        OverlayLayout.sideCardFrame(target: ringed ? CircleMark.ringFrame(for: anchor) : anchor,
                                    size: NoteCard.size(text), screen: screen, gap: gap)
    }

    var body: some View {
        NoteCard(text: text)
            .placed(in: NoteMark.frame(anchor: anchor, text: text, screen: screen, ringed: ringed))
            .allowsHitTesting(false)
    }
}
