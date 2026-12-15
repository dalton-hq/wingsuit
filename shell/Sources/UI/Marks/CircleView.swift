import SwiftUI

// Circle (PDF page 3, teach mode): a sage ring with a soft wash halo around where to click.

struct CircleMark: View {
    /// The target, in this screen's top-left space.
    var target: CGRect

    /// The ring sits a little outside the target, taller than wide like the PDF's.
    static func ringFrame(for target: CGRect) -> CGRect {
        target.insetBy(dx: -7, dy: -11)
    }

    var body: some View {
        let ring = CircleMark.ringFrame(for: target)
        let radius = ring.height * 0.45
        ZStack {
            RoundedRectangle(cornerRadius: radius + 3)
                .stroke(Theme.accentWash, lineWidth: 6)
                .padding(-3)
            RoundedRectangle(cornerRadius: radius)
                .stroke(Theme.accent, lineWidth: 2.5)
        }
        .placed(in: ring)
        .allowsHitTesting(false)
    }
}
