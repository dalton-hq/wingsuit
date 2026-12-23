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
/// snaps to the centre line, and along a side edge to the middle (where a standing pill rests).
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
        let onSide = f.minX == visible.minX + side || f.maxX == visible.maxX - side
        if onSide, !onTopOrBottom, abs(f.midY - visible.midY) <= zone {
            f.origin.y = visible.midY - f.height / 2
        }
        return f
    }
}

// MARK: - Following the pointer

/// Use the full display for hit testing, including the menu bar and Dock. AppKit mouse points
/// include the top and left edges of a screen (the first row and column of pixels).
struct PillFollow {
    /// Samples in a row on another display before the pill goes there: longer than an agent keeps the pointer for a click.
    static let samples = 8
    private var pending: (frame: CGRect, seen: Int)?

    static func screen(at point: CGPoint, frames: [CGRect]) -> Int? {
        frames.firstIndex { NSMouseInRect(point, $0, false) }
    }

    /// Wait for `samples` on the same other display.
    /// A short trip across a seam, an agent's click or a drag leaves the pill alone.
    /// Check its home, which stays put while the window morphs.
    mutating func shouldMove(pointer: CGPoint, home: CGRect, frames: [CGRect], pressed: Bool) -> Bool {
        guard !pressed, let index = Self.screen(at: pointer, frames: frames),
              !frames[index].contains(CGPoint(x: home.midX, y: home.midY)) else {
            pending = nil
            return false
        }
        // Another display starts the count again.
        let seen = (pending?.frame == frames[index] ? pending?.seen ?? 0 : 0) + 1
        pending = seen < Self.samples ? (frames[index], seen) : nil
        return seen >= Self.samples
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
    /// The core's `bar.orientation`, mirrored so the pill starts in its shape before the core says.
    static let orientationKey = "bar.orientation"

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

    var orientation: PillOrientation {
        PillOrientation(setting: (defaults.object(forKey: Self.orientationKey) as? String).map(JSONValue.string))
    }

    /// The core's `bar.orientation` arrived. When it is new, the idle pill at `home` turns on the
    /// edges it rests on (`PillMorph.turn`) and that is returned; a spot the user dragged it to in this
    /// arrangement turns with it. nil when nothing changes.
    func turn(to new: PillOrientation, home: CGRect, frames: [CGRect], visible: CGRect) -> CGRect? {
        guard new != orientation else { return nil }
        defaults.set(new.rawValue, forKey: Self.orientationKey)
        let next = PillMorph.turn(home, to: DockLayout.size(new), visible: visible)
        if saved(for: frames) != nil { save(next.origin, for: frames) }
        return next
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

/// Cards not tied to an on-screen target (the panel, toasts, the options card,
/// questions) open from the pill on the first side with room, in the order above, below, left, right;
/// beside a standing pill (taller than wide) first, right then left, then above and below.
/// They are centred on the pill along that side, or lined up with its outer edge when the pill sits
/// at a screen edge, and kept on screen.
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
        let order: [AttachSide] = pill.height > pill.width ? [.right, .left, .above, .below] : AttachSide.allCases
        let side = preferred.flatMap { room($0) >= 0 ? $0 : nil }
            ?? order.first { room($0) >= 0 }
            ?? order.max { room($0) < room($1) }!
        func clampX(_ x: CGFloat) -> CGFloat { min(max(x, inner.minX), inner.maxX - size.width) }
        func clampY(_ y: CGFloat) -> CGFloat { min(max(y, inner.minY), inner.maxY - size.height) }
        // Along the pill: lined up with its outer edge when it sits at a screen edge, else centred.
        var alongX: CGFloat {
            if visible.maxX - pill.maxX <= PillSnap.side { return pill.maxX - size.width }
            if pill.minX - visible.minX <= PillSnap.side { return pill.minX }
            return pill.midX - size.width / 2
        }
        var alongY: CGFloat {
            if visible.maxY - pill.maxY <= PillSnap.top { return pill.maxY - size.height }
            if pill.minY - visible.minY <= PillSnap.bottom { return pill.minY }
            return pill.midY - size.height / 2
        }
        let origin: CGPoint
        switch side {
        case .above: origin = CGPoint(x: clampX(alongX), y: clampY(pill.maxY + gap))
        case .below: origin = CGPoint(x: clampX(alongX), y: clampY(pill.minY - gap - size.height))
        case .left: origin = CGPoint(x: clampX(pill.minX - gap - size.width), y: clampY(alongY))
        case .right: origin = CGPoint(x: clampX(pill.maxX + gap), y: clampY(alongY))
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

/// Which edge stays put while the pill grows or shrinks in height: a standing pill shows its words
/// from its bottom, middle or top.
enum PillVAnchor: Equatable {
    case bottom, center, top
}

enum PillMorph {
    /// By the third of the screen the idle pill is in.
    static func anchor(home: CGRect, visible: CGRect) -> PillAnchor {
        let third = visible.width / 3
        if home.midX < visible.minX + third { return .leading }
        if home.midX > visible.maxX - third { return .trailing }
        return .center
    }

    /// By the third of the screen's height the idle pill is in.
    static func vAnchor(home: CGRect, visible: CGRect) -> PillVAnchor {
        let third = visible.height / 3
        if home.midY < visible.minY + third { return .bottom }
        if home.midY > visible.maxY - third { return .top }
        return .center
    }

    /// The pill `width` wide, grown from `home` (the idle pill lying across) at its anchor, kept on
    /// screen.
    static func frame(home: CGRect, width: CGFloat, visible: CGRect) -> CGRect {
        frame(home: home, size: CGSize(width: width, height: home.height), visible: visible)
    }

    /// The pill at `size`, grown from `home` (the idle pill, lying or standing) at its anchors, kept
    /// on screen.
    static func frame(home: CGRect, size: CGSize, visible: CGRect) -> CGRect {
        let x = place(home, anchor(home: home, visible: visible), size.width)
        let y = place(home, vAnchor(home: home, visible: visible), size.height)
        return PillDrag.clamp(CGRect(x: x, y: y, width: size.width, height: size.height), into: visible)
    }

    /// The idle pill a shown frame grew from: the inverse of `frame`.
    static func home(shown: CGRect, idleWidth: CGFloat, visible: CGRect) -> CGRect {
        home(shown: shown, idle: CGSize(width: idleWidth, height: shown.height), visible: visible)
    }

    /// The idle pill (`idle` big) a shown frame grew from: the inverse of `frame`.
    static func home(shown: CGRect, idle: CGSize, visible: CGRect) -> CGRect {
        func probe(x: CGFloat = 0, y: CGFloat = 0) -> CGRect { CGRect(x: x, y: y, width: idle.width, height: idle.height) }
        let xs = [PillAnchor.leading, .center, .trailing]
        let x = xs.first { anchor(home: probe(x: place(shown, $0, idle.width)), visible: visible) == $0 }
            .map { place(shown, $0, idle.width) } ?? place(shown, PillAnchor.center, idle.width)
        let ys = [PillVAnchor.bottom, .center, .top]
        let y = ys.first { vAnchor(home: probe(y: place(shown, $0, idle.height)), visible: visible) == $0 }
            .map { place(shown, $0, idle.height) } ?? place(shown, PillVAnchor.center, idle.height)
        return CGRect(x: x, y: y, width: idle.width, height: idle.height)
    }

    /// The idle pill turned to `size` (lying across or standing) on the edges it rests on: a pill at a
    /// side keeps that side, one at the bottom or top keeps it, one in the middle keeps its middle.
    static func turn(_ home: CGRect, to size: CGSize, visible: CGRect) -> CGRect {
        frame(home: home, size: size, visible: visible)
    }

    /// Where a span `length` long starts when it keeps `rect`'s edge (or centre) at `anchor`.
    private static func place(_ rect: CGRect, _ anchor: PillAnchor, _ length: CGFloat) -> CGFloat {
        switch anchor {
        case .leading: return rect.minX
        case .center: return rect.midX - length / 2
        case .trailing: return rect.maxX - length
        }
    }

    private static func place(_ rect: CGRect, _ anchor: PillVAnchor, _ length: CGFloat) -> CGFloat {
        switch anchor {
        case .bottom: return rect.minY
        case .center: return rect.midY - length / 2
        case .top: return rect.maxY - length
        }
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
