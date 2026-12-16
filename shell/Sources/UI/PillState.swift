import CoreGraphics
import Foundation

// The pill's window behaviour as pure state, so the races are testable without showing a window:
// a card's open and close (CardLife), where an opening card starts (CardMotion), the press on the
// pill (PillPress) and how an attached card moves to its new place (AttachMove).

// MARK: - A card's life

/// A card attached to the pill (a toast, the consent card) opens and closes through this. A close
/// takes a moment (the fade); a show during it turns the card back from wherever it is, and the old
/// close's end is ignored, so a card shown again never stays invisible.
struct CardLife: Equatable {
    enum Effect: Equatable {
        /// Put the window on screen, drawn in its closed pose (transparent, a little toward the pill).
        case orderFront
        /// Animate to the shown pose from wherever it is now.
        case open
        /// Animate to the closed pose, then report `closed(generation:)`.
        case close(generation: Int)
        /// Take the window off screen.
        case orderOut
    }

    /// Shown or opening: it takes its place in the stack.
    private(set) var wanted = false
    /// The window is on screen (shown, or still fading out).
    private(set) var onScreen = false
    /// Bumped by every show and hide: a close's end counts only if nothing happened since.
    private(set) var generation = 0

    mutating func show() -> [Effect] {
        guard !wanted else { return [] }
        wanted = true
        generation += 1
        if onScreen { return [.open] }  // caught mid-fade: back to shown from where it is
        onScreen = true
        return [.orderFront, .open]
    }

    mutating func hide() -> [Effect] {
        guard wanted else { return [] }
        wanted = false
        generation += 1
        return [.close(generation: generation)]
    }

    /// The close animation `generation` ended.
    mutating func closed(generation g: Int) -> [Effect] {
        guard g == generation, !wanted, onScreen else { return [] }
        onScreen = false
        return [.orderOut]
    }
}

/// How a card opens from the pill: it fades in while it travels a few points away from the pill
/// along the side it opens on, on the snap spring. Under Reduce Motion it only fades.
enum CardMotion {
    /// How far toward the pill an opening card starts.
    static let travel: CGFloat = 8
    /// The fade in (and out).
    static func fade(reduceMotion: Bool) -> Double { reduceMotion ? 0.15 : 0.18 }
    static let fadeOut: Double = 0.15

    /// Where a card placed at `card` (AppKit coordinates) starts when it opens on `side` of the pill.
    static func start(of card: CGRect, side: AttachSide, reduceMotion: Bool) -> CGRect {
        guard !reduceMotion else { return card }
        switch side {
        case .above: return card.offsetBy(dx: 0, dy: -travel)
        case .below: return card.offsetBy(dx: 0, dy: travel)
        case .left: return card.offsetBy(dx: travel, dy: 0)
        case .right: return card.offsetBy(dx: -travel, dy: 0)
        }
    }
}

// MARK: - The press

/// A press on the pill, from mouse-down to mouse-up: a click on the button under it, or a drag.
/// AppKit coordinates.
struct PillPress: Equatable {
    enum Release: Equatable {
        /// A click. `resume`: the snap the press caught mid-flight (its window frame), to finish.
        case click(resume: CGRect?)
        /// The end of a drag: the pill drops where it is.
        case drop
    }

    /// Where the press started; nil when the mouse is up.
    private(set) var mouse: CGPoint?
    /// The window's origin at the press, kept in step with every refit since.
    private(set) var origin: CGPoint = .zero
    private(set) var dragging = false
    /// The snap this press stopped.
    private(set) var interrupted: CGRect?

    var isPressed: Bool { mouse != nil }

    mutating func down(at mouse: CGPoint, windowOrigin: CGPoint, snapTarget: CGRect?) {
        self.mouse = mouse
        origin = windowOrigin
        dragging = false
        interrupted = snapTarget
    }

    /// The window was refit while pressed (a morph widened it, or a late shrink): its origin moved by
    /// `delta`, the pill did not. The drag keeps the pill under the mouse.
    mutating func windowShifted(by delta: CGVector) {
        guard isPressed else { return }
        origin.x += delta.dx
        origin.y += delta.dy
    }

    /// The mouse moved to `now`. `origin`: where the window goes (nil while it is still a click);
    /// `began`: this move turned the press into a drag.
    mutating func moved(to now: CGPoint) -> (origin: CGPoint?, began: Bool) {
        guard let start = mouse else { return (nil, false) }
        var began = false
        if !dragging, PillDrag.isDrag(from: start, to: now) {
            dragging = true
            began = true
        }
        guard dragging else { return (nil, false) }
        return (CGPoint(x: origin.x + now.x - start.x, y: origin.y + now.y - start.y), began)
    }

    mutating func up() -> Release {
        let release: Release = dragging ? .drop : .click(resume: interrupted)
        mouse = nil
        dragging = false
        interrupted = nil
        return release
    }
}

// MARK: - Moving an attached card

/// How an attached card gets to its new place. One rule for every card (the panel, toasts, the
/// consent card).
enum AttachMove: Equatable {
    /// Already there, or already springing there.
    case stay
    /// Straight there: it isn't on screen yet, its size changed, or the pill is being dragged or is
    /// snapping (rigid: a card that sprang after a dragged pill would trail behind it).
    case jump
    /// Spring there: its place changed on its own (its side, or the pill's width).
    case spring

    /// `current` is the window's frame, `moving` the frame it is springing to (nil when still).
    static func decide(current: CGRect, moving: CGRect?, to target: CGRect, visible: Bool, animated: Bool) -> AttachMove {
        if target == (moving ?? current) { return .stay }
        guard visible, animated, target.size == current.size else { return .jump }
        return .spring
    }
}
