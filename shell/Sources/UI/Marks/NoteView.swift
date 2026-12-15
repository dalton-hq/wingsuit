import SwiftUI

// Note: a short card beside a target ("Click here to add a mask", "Typed from your words, not
// rewritten"). Drawn on the click-through layer.

struct NoteMark: View {
    var anchor: CGRect
    var text: String
    var screen: CGRect

    var body: some View {
        NoteCard(text: text)
            .placed(in: OverlayLayout.sideCardFrame(target: anchor, size: NoteCard.size(text), screen: screen, gap: 24))
            .allowsHitTesting(false)
    }
}
