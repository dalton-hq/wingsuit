import CoreGraphics
import Foundation

// The pill's geometry, pure so it is testable: the drag, the snap, the saved spot per screen
// arrangement, where attached cards open, and the morph's width. All in AppKit coordinates
// (bottom-left origin) unless a name says top-left.

// MARK: - Drag

enum PillDrag {
    /// A press that moves more than this is a drag; anything less is a click on the button under it.
    static let threshold: CGFloat = 4
    /// The momentum ease: a release carries the pill this many seconds further along its velocity...
    static let carry: CGFloat = 0.08
    /// ...but never more than this far.
    static let maxCarry: CGFloat = 120

    static func isDrag(from start: CGPoint, to now: CGPoint) -> Bool {
        hypot(now.x - start.x, now.y - start.y) > threshold
    }

    /// `frame` moved inside `visible` (it is never bigger than a screen).
    static func clamp(_ frame: CGRect, into visible: CGRect) -> CGRect {
        var f = frame
        f.origin.x = min(max(f.minX, visible.minX), visible.maxX - f.width)
        f.origin.y = min(max(f.minY, visible.minY), visible.maxY - f.height)
        return f
    }

    /// Where a dropped pill comes to rest: carried a little along the release velocity (points per
    /// second), clamped into the visible frame, then snapped to an edge or corner when near one.
    static func settle(dropped: CGRect, velocity: CGVector, visible: CGRect) -> CGRect {
        var dx = velocity.dx * carry, dy = velocity.dy * carry
        let length = hypot(dx, dy)
        if length > maxCarry {
            dx *= maxCarry / length
            dy *= maxCarry / length
        }
        return PillSnap.snap(clamp(dropped.offsetBy(dx: dx, dy: dy), into: visible), in: visible)
    }

    /// The screen holding the pill's centre, else the nearest one. nil without screens.
    static func screenIndex(for frame: CGRect, frames: [CGRect]) -> Int? {
        let c = CGPoint(x: frame.midX, y: frame.midY)
        if let hit = frames.firstIndex(where: { $0.contains(c) }) { return hit }
        func distance(_ r: CGRect) -> CGFloat {
            hypot(max(r.minX - c.x, 0, c.x - r.maxX), max(r.minY - c.y, 0, c.y - r.maxY))
        }
        return frames.indices.min { distance(frames[$0]) < distance(frames[$1]) }
    }
}

// MARK: - Snap

/// Near an edge or a corner the pill snaps to that edge's resting spot: 16 pt in from the sides and
/// the top, 28 pt above the Dock at the bottom, the same spots as the starting corners (`barOrigin`).
/// "Near" is within `zone` of the resting spot, or past it. Along the top or bottom edge it also
/// snaps to the centre line.
enum PillSnap {
    static let zone: CGFloat = 24
    static let side: CGFloat = 16
    static let top: CGFloat = 16
    static let bottom: CGFloat = barDockGap

    static func snap(_ frame: CGRect, in visible: CGRect) -> CGRect {
        var f = frame
        if f.minY - visible.minY <= bottom + zone {
            f.origin.y = visible.minY + bottom
        } else if visible.maxY - f.maxY <= top + zone {
            f.origin.y = visible.maxY - top - f.height
        }
        let onTopOrBottom = f.minY == visible.minY + bottom || f.maxY == visible.maxY - top
        if f.minX - visible.minX <= side + zone {
            f.origin.x = visible.minX + side
        } else if visible.maxX - f.maxX <= side + zone {
            f.origin.x = visible.maxX - side - f.width
        } else if onTopOrBottom, abs(f.midX - visible.midX) <= zone {
            f.origin.x = visible.midX - f.width / 2
        }
        return f
    }
}

// MARK: - Following the pointer

/// Use the full display for hit testing, including the menu bar and Dock. AppKit mouse points
/// include the top and left edges of a screen (the first row and column of pixels).
struct PillFollow {
    private var pending: CGRect?

    static func screen(at point: CGPoint, frames: [CGRect]) -> Int? {
        frames.firstIndex { NSMouseInRect(point, $0, false) }
    }

    /// Wait for two samples on the same other display. A short trip across a seam or a drag
    /// leaves the pill alone. Check its home, which stays put while the window morphs.
    mutating func shouldMove(pointer: CGPoint, home: CGRect, frames: [CGRect], pressed: Bool) -> Bool {
        guard !pressed, let index = Self.screen(at: pointer, frames: frames),
              !frames[index].contains(CGPoint(x: home.midX, y: home.midY)) else {
            pending = nil
            return false
        }
        guard pending == frames[index] else {
            pending = frames[index]
            return false
        }
        pending = nil
        return true
    }
}

// MARK: - The saved spot

/// Where the saved spots live: UserDefaults, or a dictionary in tests.
protocol PillDefaults: AnyObject {
    func object(forKey key: String) -> Any?
    func set(_ value: Any?, forKey key: String)
}

extension UserDefaults: PillDefaults {}

/// The idle pill's origin, saved per screen arrangement (the screens' frames) in the shell's
/// UserDefaults. Before the user has dragged it in an arrangement, it starts at `bar.corner`.
final class PillPositions {
    /// One dictionary: arrangement key → [x, y].
    static let key = "pill.positions"
    /// The starting corner, the core's `bar.corner` value mirrored here.
    static let cornerKey = "bar.corner"

    let defaults: PillDefaults

    init(defaults: PillDefaults = UserDefaults.standard) {
        self.defaults = defaults
    }

    /// The screens' frames in order, rounded to whole points: "x,y,w,h|x,y,w,h".
    static func arrangementKey(_ frames: [CGRect]) -> String {
        frames.map { f in [f.minX, f.minY, f.width, f.height].map { String(Int($0.rounded())) }.joined(separator: ",") }
            .joined(separator: "|")
    }

    private var all: [String: [Double]] {
        defaults.object(forKey: Self.key) as? [String: [Double]] ?? [:]
    }

    func saved(for frames: [CGRect]) -> CGPoint? {
        guard let p = all[Self.arrangementKey(frames)], p.count == 2 else { return nil }
        return CGPoint(x: p[0], y: p[1])
    }

    func save(_ origin: CGPoint, for frames: [CGRect]) {
        var a = all
        a[Self.arrangementKey(frames)] = [Double(origin.x), Double(origin.y)]
        defaults.set(a, forKey: Self.key)
    }

    func forget(for frames: [CGRect]) {
        var a = all
        a[Self.arrangementKey(frames)] = nil
        defaults.set(a, forKey: Self.key)
    }

    var corner: BarCorner {
        (defaults.object(forKey: Self.cornerKey) as? String).flatMap(BarCorner.init(rawValue:)) ?? .bottomCenter
    }

    /// The starting corner before the core has said which: the default `bar.corner`.
    static let fallbackCorner = BarCorner.bottomCenter

    /// The core's `bar.corner` arrived. True when the pill must go there:
    /// - a new corner (the user picked one): this arrangement's saved spot is forgotten;
    /// - the first value seen, when it isn't where the pill already starts and the user hasn't
    ///   dragged it here (a hand-edited config, or one set by an older build), so the pill never
    ///   jumps at the next launch instead.
    func cornerChanged(to new: BarCorner, frames: [CGRect]) -> Bool {
        let old = (defaults.object(forKey: Self.cornerKey) as? String).flatMap(BarCorner.init(rawValue:))
        guard old != new else { return false }
        defaults.set(new.rawValue, forKey: Self.cornerKey)
        guard old != nil else { return saved(for: frames) == nil && new != Self.fallbackCorner }
        forget(for: frames)
        return true
    }

    /// The user picked `corner` in Settings (even the one already set): the pill goes back to it.
    func cornerPicked(_ corner: BarCorner, frames: [CGRect]) -> Bool {
        defaults.set(corner.rawValue, forKey: Self.cornerKey)
        forget(for: frames)
        return true
    }

    /// The idle pill on the requested display. Project a dragged spot between the two screens'
    /// resting corners so snapped edges keep their exact insets. Always start from the saved
    /// spot: travelling between displays never changes it.
    func home(frames: [CGRect], visibles: [CGRect], main: Int, size: CGSize) -> CGRect {
        let target = visibles.indices.contains(main) ? visibles[main] : (visibles.first ?? CGRect(x: 0, y: 0, width: 1440, height: 900))
        guard let spot = saved(for: frames) else {
            return CGRect(origin: barOrigin(corner: corner, size: size, visible: target), size: size)
        }
        let original = CGRect(origin: spot, size: size)
        guard let i = PillDrag.screenIndex(for: original, frames: frames), i != main,
              visibles.indices.contains(i) else { return PillDrag.clamp(original, into: target) }
        func travel(_ visible: CGRect) -> CGRect {
            let lo = barOrigin(corner: .bottomLeft, size: size, visible: visible)
            let hi = barOrigin(corner: .topRight, size: size, visible: visible)
            return CGRect(x: lo.x, y: lo.y, width: max(1, hi.x - lo.x), height: max(1, hi.y - lo.y))
        }
        let from = travel(visibles[i]), to = travel(target)
        let x = min(1, max(0, (spot.x - from.minX) / from.width))
        let y = min(1, max(0, (spot.y - from.minY) / from.height))
        let point = CGPoint(x: to.minX + x * to.width, y: to.minY + y * to.height)
        return PillDrag.clamp(CGRect(origin: point, size: size), into: target)
    }
}

// MARK: - Attached cards

/// Which side of the pill a card opens on.
enum AttachSide: CaseIterable, Equatable {
    case above, below, left, right
}

/// Cards not tied to an on-screen target (the panel, toasts, the options card, the stuck card,
/// questions) open from the pill on the first side with room, in the order above, below, left, right.
/// They are centred on the pill along that side and kept on screen.
enum PillAttach {
    /// Between the pill and a card, and between stacked cards.
    static let gap: CGFloat = 8
    /// From the visible frame's edges: the pill's own resting inset, so a card beside a corner pill
    /// lines up with the pill's outer edge.
    static let margin: CGFloat = PillSnap.side

    /// The tallest a card may be: the panel scrolls past it, so its input row stays on screen.
    static func maxCardHeight(in visible: CGRect) -> CGFloat {
        visible.insetBy(dx: margin, dy: margin).height
    }

    static func place(size wanted: CGSize, pill: CGRect, visible: CGRect,
                      preferred: AttachSide? = nil) -> (frame: CGRect, side: AttachSide) {
        let inner = visible.insetBy(dx: margin, dy: margin)
        let size = CGSize(width: min(wanted.width, inner.width), height: min(wanted.height, inner.height))
        func room(_ side: AttachSide) -> CGFloat {
            switch side {
            case .above: return inner.maxY - (pill.maxY + gap) - size.height
            case .below: return (pill.minY - gap) - inner.minY - size.height
            case .left: return (pill.minX - gap) - inner.minX - size.width
            case .right: return inner.maxX - (pill.maxX + gap) - size.width
            }
        }
        let side = preferred.flatMap { room($0) >= 0 ? $0 : nil }
            ?? AttachSide.allCases.first { room($0) >= 0 }
            ?? AttachSide.allCases.max { room($0) < room($1) }!
        func clampX(_ x: CGFloat) -> CGFloat { min(max(x, inner.minX), inner.maxX - size.width) }
        func clampY(_ y: CGFloat) -> CGFloat { min(max(y, inner.minY), inner.maxY - size.height) }
        let origin: CGPoint
        switch side {
        case .above: origin = CGPoint(x: clampX(pill.midX - size.width / 2), y: clampY(pill.maxY + gap))
        case .below: origin = CGPoint(x: clampX(pill.midX - size.width / 2), y: clampY(pill.minY - gap - size.height))
        case .left: origin = CGPoint(x: clampX(pill.minX - gap - size.width), y: clampY(pill.midY - size.height / 2))
        case .right: origin = CGPoint(x: clampX(pill.maxX + gap), y: clampY(pill.midY - size.height / 2))
        }
        return (CGRect(origin: origin, size: size), side)
    }

    /// Only the expanded panel yields to the work. Hold a usable side between
    /// actions, including when an agent temporarily clears its cursor.
    static func clearPanel(size: CGSize, anchor: CGRect, visible: CGRect, preferred: AttachSide?,
                           targets: [CGRect], pointer: CGPoint, busy: Bool, margin: CGFloat)
        -> (frame: CGRect, side: AttachSide) {
        let base = place(size: size, pill: anchor, visible: visible)
        func position(_ side: AttachSide) -> (frame: CGRect, side: AttachSide) {
            if base.side == side { return base }
            // The transparent padding is inside the NSPanel. Allow room
            // for it before declaring every alternative obstructed.
            let spaced = place(size: size, pill: anchor.insetBy(dx: -margin, dy: -margin),
                               visible: visible, preferred: side)
            if spaced.side == side { return spaced }
            return place(size: size, pill: anchor, visible: visible, preferred: side)
        }
        let current = preferred.map(position) ?? base
        func bounds(_ rect: CGRect) -> CGRect { rect.insetBy(dx: -margin, dy: -margin) }
        func blocked(_ frame: CGRect) -> Bool {
            targets.contains { $0.intersects(visible) && $0.intersects(bounds(frame)) }
        }
        guard !busy, blocked(current.frame) else { return current }
        for side in AttachSide.allCases where side != current.side {
            let candidate = position(side)
            guard candidate.side == side, !blocked(candidate.frame),
                  !bounds(candidate.frame).contains(pointer) else { continue }
            return candidate
        }
        return current
    }

    /// Several cards at once, in order: each opens from the pill and the cards before it, so the first
    /// sits nearest the pill (the toast, then the panel).
    static func stack(_ sizes: [CGSize], pill: CGRect, visible: CGRect) -> [(frame: CGRect, side: AttachSide)] {
        var anchor = pill
        return sizes.map { size in
            let placed = place(size: size, pill: anchor, visible: visible)
            anchor = anchor.union(placed.frame)
            return placed
        }
    }

    /// `place` in a top-left space (the overlay's), where y grows down. `bounds` is the screen.
    static func placeTopLeft(size: CGSize, pill: CGRect, bounds: CGRect) -> CGRect {
        func flip(_ r: CGRect) -> CGRect {
            CGRect(x: r.minX, y: bounds.minY + bounds.maxY - r.maxY, width: r.width, height: r.height)
        }
        return flip(place(size: size, pill: flip(pill), visible: bounds).frame)
    }
}

// MARK: - The morph

/// Which edge stays put while the pill widens or shrinks.
enum PillAnchor: Equatable {
    case leading, center, trailing
}

enum PillMorph {
    /// By the third of the screen the idle pill is in.
    static func anchor(home: CGRect, visible: CGRect) -> PillAnchor {
        let third = visible.width / 3
        if home.midX < visible.minX + third { return .leading }
        if home.midX > visible.maxX - third { return .trailing }
        return .center
    }

    /// The pill `width` wide, grown from `home` (the idle pill) at its anchor, kept on screen.
    static func frame(home: CGRect, width: CGFloat, visible: CGRect) -> CGRect {
        let x: CGFloat
        switch anchor(home: home, visible: visible) {
        case .leading: x = home.minX
        case .center: x = home.midX - width / 2
        case .trailing: x = home.maxX - width
        }
        return PillDrag.clamp(CGRect(x: x, y: home.minY, width: width, height: home.height), into: visible)
    }

    /// The idle pill a shown frame grew from: the inverse of `frame`.
    static func home(shown: CGRect, idleWidth: CGFloat, visible: CGRect) -> CGRect {
        func candidate(_ a: PillAnchor) -> CGRect {
            let x: CGFloat
            switch a {
            case .leading: x = shown.minX
            case .center: x = shown.midX - idleWidth / 2
            case .trailing: x = shown.maxX - idleWidth
            }
            return CGRect(x: x, y: shown.minY, width: idleWidth, height: shown.height)
        }
        for a in [PillAnchor.leading, .center, .trailing] where anchor(home: candidate(a), visible: visible) == a {
            return candidate(a)
        }
        return candidate(.center)
    }
}

enum PillVisibility {
    /// Setup has its own system notices. Keep actual work, agent questions and Stop in sight.
    static func shown(setupOpen: Bool, bar: BarState) -> Bool {
        guard setupOpen else { return true }
        switch bar.kind {
        case .idle, .listening: return !bar.isEmptyRest
        case .waiting: return !bar.agents.isEmpty
        case .acting, .agents, .thinking, .confirm, .paused: return true
        }
    }

    /// Setup continues to own the toasts and consent flow.
    static func cardsShown(setupOpen: Bool) -> Bool { !setupOpen }
}

// MARK: - Springs

/// An underdamped spring from 0 to 1, from rest: the snap after a drop and the cards following the
/// pill. Closed form, so the window animation is a pure function of time.
struct PillSpring: Equatable {
    var response: Double
    var damping: Double

    /// The Glass doc's damping, a response inside the brief's 0.35–0.42.
    static let snap = PillSpring(response: 0.38, damping: 0.78)

    private var omega: Double { 2 * .pi / response }

    /// When it has settled to within 0.2 % of the target.
    var settle: Double { -log(0.002) / (damping * omega) }

    func progress(at t: Double) -> CGFloat {
        guard t > 0 else { return 0 }
        guard t < settle else { return 1 }
        let w = omega, z = damping
        let wd = w * sqrt(1 - z * z)
        let envelope = exp(-z * w * t)
        return CGFloat(1 - envelope * (cos(wd * t) + z * w / wd * sin(wd * t)))
    }

    func frame(from a: CGRect, to b: CGRect, at t: Double) -> CGRect {
        let p = progress(at: t)
        guard p < 1 else { return b }
        func lerp(_ x: CGFloat, _ y: CGFloat) -> CGFloat { x + (y - x) * p }
        return CGRect(x: lerp(a.minX, b.minX), y: lerp(a.minY, b.minY),
                      width: lerp(a.width, b.width), height: lerp(a.height, b.height))
    }
}
