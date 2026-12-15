import SwiftUI

// Highlight (PDF page 3): marks the words Wingsuit read, so you can check them, with an optional
// caption chip under them ("Copied to the Q4 sheet"). Over another app's text we can't restyle the
// words, so it is a translucent sage wash with a sage underline.

/// A one-line chip: the highlight caption.
struct CaptionChip: View {
    var text: String

    static func size(_ text: String) -> CGSize {
        CGSize(width: TextMetrics.width(text) + 24, height: 28)
    }

    var body: some View {
        Text(text)
            .font(Theme.font)
            .foregroundStyle(Theme.ink)
            .lineLimit(1)
            .fixedSize()
            .padding(.horizontal, 12)
            .frame(height: 28)
            .background(Capsule().fill(Theme.pill).shadow(color: Theme.shadow, radius: 5, y: 2))
            .overlay(Capsule().strokeBorder(Theme.line, lineWidth: 1))
    }
}

struct HighlightMark: View {
    var target: CGRect
    var caption: String?
    var screen: CGRect

    var body: some View {
        let wash = target.insetBy(dx: -3, dy: -2)
        ZStack(alignment: .topLeading) {
            ZStack(alignment: .bottom) {
                RoundedRectangle(cornerRadius: 4).fill(Theme.sage.opacity(0.16))
                Rectangle().fill(Theme.sage).frame(height: 2.5)
            }
            .clipShape(RoundedRectangle(cornerRadius: 4))
            .placed(in: wash)
            if let caption, !caption.isEmpty {
                CaptionChip(text: caption)
                    .placed(in: OverlayLayout.belowFrame(target: wash, size: CaptionChip.size(caption), screen: screen))
            }
        }
        .allowsHitTesting(false)
    }
}
