import AppKit
import SwiftUI

// The overlay kit (PDF page 3): light marks on a click-through layer, one borderless transparent
// window per screen, plus small non-activating panels for the only marks that take clicks
// (badges, confirm, stuck). Marks arrive in global top-left coordinates (Accessibility, cua-driver).

// MARK: - Coordinates

/// Anything with a frame in AppKit global coordinates. NSScreen conforms; tests use fakes.
protocol ScreenLike {
    var frame: CGRect { get }
}

extension NSScreen: ScreenLike {}

/// The primary screen (the one with the menu bar, first in `NSScreen.screens`) sets the flip height.
func primaryHeight(_ screens: [any ScreenLike]) -> CGFloat {
    screens.first?.frame.height ?? 0
}

/// Global top-left (AX, cua-driver, CGEvent) → AppKit global bottom-left.
func toAppKit(_ r: Rect, screens: [any ScreenLike]) -> CGRect {
    CGRect(x: r.x, y: primaryHeight(screens) - (r.y + r.h), width: r.w, height: r.h)
}

enum PanelTargets {
    static func protectedAreas(_ marks: [Mark], screens: [any ScreenLike]) -> [CGRect] {
        marks.compactMap { mark in
            let area: Rect
            switch mark {
            case let .ghostCursor(_, x, y, _, .working):
                area = Rect(x: x - 32, y: y - 22, w: 64, h: 44)
            case let .confirm(_, rect, _, _, _), let .arrowNote(rect, _), let .circle(rect):
                area = rect
            default: return nil
            }
            return toAppKit(area, screens: screens)
        }
    }
}

/// Global top-left → top-left coordinates inside one screen (what SwiftUI uses in that screen's overlay).
func localRect(_ r: Rect, screenFrame: CGRect, primaryHeight: CGFloat) -> CGRect {
    let screenTop = primaryHeight - screenFrame.maxY  // the screen's top edge in global top-left y
    return CGRect(x: r.x - screenFrame.minX, y: r.y - screenTop, width: r.w, height: r.h)
}

/// The global top-left frame of the screen holding the centre of `rect`, or of the primary screen.
func screenFrameTL(containing rect: CGRect?, screens: [any ScreenLike]) -> CGRect {
    let height = primaryHeight(screens)
    let frames = screens.map { s in
        CGRect(x: s.frame.minX, y: height - s.frame.maxY, width: s.frame.width, height: s.frame.height)
    }
    if let rect, let hit = frames.first(where: { $0.contains(CGPoint(x: rect.midX, y: rect.midY)) }) { return hit }
    return frames.first ?? CGRect(x: 0, y: 0, width: 1440, height: 900)
}

extension Rect {
    var cgRect: CGRect { CGRect(x: x, y: y, width: w, height: h) }
}

// MARK: - Layout (all in one screen's top-left space)

enum OverlayLayout {
    static let badgeSize: CGFloat = 20
    static let gap: CGFloat = 12
    static let screenMargin: CGFloat = 8

    /// A number badge sits on the target's top-left corner (PDF page 3, "Ask with badges"), 2 pt in:
    /// a rounded control leaves its bounding box's corner empty.
    static let badgeInset: CGFloat = 2
    static func badgeFrame(for target: CGRect) -> CGRect {
        CGRect(x: target.minX + badgeInset - badgeSize / 2, y: target.minY + badgeInset - badgeSize / 2,
               width: badgeSize, height: badgeSize)
    }

    /// A card beside its target: to the right with a 12 pt gap, vertically centred; to the left when
    /// that runs off the screen; below (or above) when neither side fits. Always kept on screen.
    static func sideCardFrame(target: CGRect, size: CGSize, screen: CGRect, gap: CGFloat = gap) -> CGRect {
        let m = screenMargin
        func clampY(_ y: CGFloat) -> CGFloat { min(max(y, screen.minY + m), screen.maxY - m - size.height) }
        func clampX(_ x: CGFloat) -> CGFloat { min(max(x, screen.minX + m), screen.maxX - m - size.width) }
        let midY = clampY(target.midY - size.height / 2)
        let right = target.maxX + gap
        if right + size.width <= screen.maxX - m {
            return CGRect(x: right, y: midY, width: size.width, height: size.height)
        }
        let left = target.minX - gap - size.width
        if left >= screen.minX + m {
            return CGRect(x: left, y: midY, width: size.width, height: size.height)
        }
        let x = clampX(target.midX - size.width / 2)
        let below = target.maxY + gap
        if below + size.height <= screen.maxY - m {
            return CGRect(x: x, y: below, width: size.width, height: size.height)
        }
        return CGRect(x: x, y: clampY(target.minY - gap - size.height), width: size.width, height: size.height)
    }

    /// A card under its target, left-aligned (highlight captions, step strips).
    static func belowFrame(target: CGRect, size: CGSize, screen: CGRect, gap: CGFloat = 10) -> CGRect {
        let m = screenMargin
        let x = min(max(target.minX, screen.minX + m), screen.maxX - m - size.width)
        var y = target.maxY + gap
        if y + size.height > screen.maxY - m { y = max(screen.minY + m, target.minY - gap - size.height) }
        return CGRect(x: x, y: y, width: size.width, height: size.height)
    }

    /// Where a card with no anchor goes: it opens from the pill (`pill`, in the same top-left space as
    /// `screen`) on the side with room, and follows it. Without a pill (it is hidden while Setup is
    /// open), bottom centre. Kept on screen.
    static func unanchoredFrame(size: CGSize, screen: CGRect, pill: CGRect? = nil) -> CGRect {
        if let pill { return PillAttach.placeTopLeft(size: size, pill: pill, bounds: screen) }
        return CGRect(x: screen.midX - size.width / 2,
                      y: max(screen.minY + screenMargin, screen.maxY - 96 - Theme.barHeight - size.height),
                      width: size.width, height: size.height)
    }

    /// A card's panel is the card itself, so only the card takes clicks: the soft shadow around it is
    /// drawn by the click-through layer underneath (`CardShadow`), never by the panel.
    static func panelFrame(card: CGRect) -> CGRect {
        card
    }

    /// Every clickable piece of the live marks, keyed `<mark id>.badge.<n>`, `<id>.confirm` or `<id>.stuck`,
    /// with its card frame in global top-left coordinates. Cards with no target open from `pill` (the
    /// pill and the cards already attached to it, global top-left) on its screen.
    static func interactivePieces(_ marks: [UInt64: LiveMark], screens: [any ScreenLike],
                                  pill: CGRect? = nil) -> [String: (frame: CGRect, piece: InteractivePiece)] {
        var out: [String: (frame: CGRect, piece: InteractivePiece)] = [:]
        for (id, live) in marks {
            switch live.mark {
            case let .badges(agent, badges, question, hint, anchor, options) where !options.isEmpty:
                // Choices with no place on screen: one clickable line each, in a card by the pill.
                let anchored = anchor.w > 0 && anchor.h > 0
                let screen = screenFrameTL(containing: anchored ? anchor.cgRect : pill, screens: screens)
                let card = OptionsCard.frame(anchor: anchor.cgRect, question: question, hint: hint, options: options,
                                             screen: screen, pill: pill)
                for (i, (badge, label)) in zip(badges, options).enumerated() {
                    out["\(id).option.\(badge.n)"] = (OptionsCard.rowFrame(i, card: card),
                                                       .option(n: badge.n, label: label, agent: agent, markId: id))
                }
            case let .badges(agent, badges, _, _, _, _):
                for badge in badges {
                    out["\(id).badge.\(badge.n)"] = (badgeFrame(for: badge.rect.cgRect),
                                                     .badge(n: badge.n, agent: agent, markId: id))
                }
            case let .confirm(agent, rect, title, subtitle, countdownMs):
                let screen = screenFrameTL(containing: rect.cgRect, screens: screens)
                let frame = sideCardFrame(target: rect.cgRect, size: ConfirmCard.size(title: title, subtitle: subtitle),
                                          screen: screen)
                out["\(id).confirm"] = (frame, .confirm(agent: agent, title: title, subtitle: subtitle,
                                                        countdown: Countdown(totalMs: countdownMs, startNs: live.shownAtNs)))
            case let .stuck(agent, anchor, title, subtitle):
                let screen = screenFrameTL(containing: anchor?.cgRect ?? pill, screens: screens)
                let frame = StuckCard.frame(anchor: anchor?.cgRect, title: title, subtitle: subtitle, screen: screen,
                                            pill: pill)
                out["\(id).stuck"] = (frame, .stuck(agent: agent, title: title, subtitle: subtitle))
            case .ghostCursor, .circle, .arrowNote, .highlight, .steps, .note:
                break
            }
        }
        return out
    }

    static func interactiveFrames(_ marks: [UInt64: LiveMark], screens: [any ScreenLike],
                                  pill: CGRect? = nil) -> [String: CGRect] {
        interactivePieces(marks, screens: screens, pill: pill).mapValues(\.frame)
    }
}

/// One clickable piece of an interactive mark, hosted in its own small panel. Each carries the agent of
/// its mark, so a click reaches that agent whatever the panel or bar show.
enum InteractivePiece: Equatable {
    case badge(n: UInt32, agent: String, markId: UInt64)
    /// One line of an options card: answers exactly as its badge would.
    case option(n: UInt32, label: String, agent: String, markId: UInt64)
    /// `countdown` starts at the mark's last show, so a redraw under the same id starts it over.
    case confirm(agent: String, title: String, subtitle: String, countdown: Countdown)
    case stuck(agent: String, title: String, subtitle: String)
}

// MARK: - Ghost cursor motion

func easeOut(_ t: Double) -> Double {
    let c = min(max(t, 0), 1)
    return 1 - pow(1 - c, 3)
}

/// One glide of a ghost cursor from `from` to `to`, over `durationMs`, with an ease-out curve. It flies
/// a gentle arc, like a glide, not a ruler line; a short trail follows it, and a pulse marks where it
/// lands, where the action happens.
struct Glide: Equatable {
    var from: CGPoint
    var to: CGPoint
    var startNs: UInt64
    var durationMs: Double

    /// How long the landing pulse lasts after arrival.
    static let landingMs: Double = 420
    /// The arc's rise, as a share of the trip, and its cap in points.
    static let bow: CGFloat = 0.16
    static let maxBow: CGFloat = 56
    /// How far behind the cursor the trail starts, as a share of the trip's progress.
    static let trailLag: Double = 0.32

    var settledNs: UInt64 { startNs &+ UInt64(max(durationMs, 0) * 1_000_000) }
    /// Whether it travels at all: a jump or a stay has no arc, trail or pulse.
    var travels: Bool { durationMs > 0 && from != to }
    /// When the last of its motion (the landing pulse) ends.
    var endNs: UInt64 { travels ? settledNs &+ UInt64(Glide.landingMs * 1_000_000) : settledNs }

    func animates(at nowNs: UInt64, motion: Bool, reduceMotion: Bool) -> Bool {
        motion && !reduceMotion && from != to && nowNs < endNs
    }

    /// The arc's control point: off the middle of the trip, up for a sideways trip, sideways for a
    /// vertical one.
    private var control: CGPoint {
        let dx = to.x - from.x, dy = to.y - from.y
        let length = hypot(dx, dy)
        guard length > 0 else { return from }
        var nx = dy / length, ny = -dx / length  // a unit normal
        if ny > 0 || (ny == 0 && nx < 0) { (nx, ny) = (-nx, -ny) }  // the one pointing up (or right)
        let rise = min(length * Glide.bow, Glide.maxBow) * 2  // a quadratic peaks at half its control's offset
        return CGPoint(x: (from.x + to.x) / 2 + nx * rise, y: (from.y + to.y) / 2 + ny * rise)
    }

    /// The point `u` (0…1) of the way along the arc.
    private func point(_ u: Double) -> CGPoint {
        let t = CGFloat(min(max(u, 0), 1)), c = control
        let a = (1 - t) * (1 - t), b = 2 * (1 - t) * t, d = t * t
        return CGPoint(x: a * from.x + b * c.x + d * to.x, y: a * from.y + b * c.y + d * to.y)
    }

    private func progress(at nowNs: UInt64) -> Double {
        guard durationMs > 0 else { return 1 }
        return Double(nowNs &- startNs) / (durationMs * 1_000_000)
    }

    func position(at nowNs: UInt64) -> CGPoint {
        guard durationMs > 0, nowNs < settledNs, nowNs >= startNs else { return nowNs < startNs ? from : to }
        return point(easeOut(progress(at: nowNs)))
    }

    /// The trail's points, from behind the cursor up to it, while it travels; empty otherwise.
    func trail(at nowNs: UInt64, samples: Int = 10) -> [CGPoint] {
        guard travels, nowNs > startNs, nowNs < settledNs else { return [] }
        let head = easeOut(progress(at: nowNs))
        let tail = max(0, head - Glide.trailLag)
        guard head > tail else { return [] }
        var points = (0..<samples).map { i in point(tail + (head - tail) * Double(i) / Double(samples)) }
        points.append(position(at: nowNs))
        return points
    }

    /// The landing pulse's progress (0…1) after arrival, or nil outside it.
    func landing(at nowNs: UInt64) -> Double? {
        guard travels, nowNs >= settledNs, nowNs < endNs else { return nil }
        return Double(nowNs - settledNs) / (Glide.landingMs * 1_000_000)
    }

    /// Milliseconds until the last of `glides` ends its motion, or nil when all have. The overlay
    /// redraws then, so every cursor stops its animation timeline.
    static func settleDelayMs(_ glides: [Glide], nowNs: UInt64) -> Double? {
        guard let last = glides.map(\.endNs).max(), last > nowNs else { return nil }
        return Double(last - nowNs) / 1_000_000
    }

    /// A new glide from wherever the cursor is now. The same target keeps the current glide.
    func retargeted(to target: CGPoint, nowNs: UInt64, durationMs: Double) -> Glide {
        // Fractional frame rounding on a fresh AX read is still the same target.
        if hypot(target.x - to.x, target.y - to.y) < 1 { return self }
        return Glide(from: position(at: nowNs), to: target, startNs: nowNs, durationMs: durationMs)
    }
}

// MARK: - Click actions (pure, so they are testable)

enum OverlayActions {
    /// The click on a badge or a confirm toast's Stop, from the mark alone: a badge answers its mark's
    /// agent with its number (the question id is the mark id; the core goes by the agent), and Stop
    /// stops the mark's agent. The stuck card has two buttons, see `stuck`.
    static func message(for piece: InteractivePiece, tNs: UInt64) -> ShellMsg? {
        switch piece {
        case let .badge(n, agent, markId), let .option(n, _, agent, markId):
            return .uiAnswer(agent: agent, question: markId, choice: n)
        case let .confirm(agent, _, _, _): return .uiStop(agent: agent, tNs: tNs)
        case .stuck: return nil
        }
    }

    static func stuck(agent: String, reply: StuckReply) -> ShellMsg {
        .uiStuck(agent: agent, reply: reply)
    }
}

/// How marks come and go.
enum OverlayMotion {
    /// A ghost cursor is drawn just before an action lands, so it appears at full opacity at once:
    /// a fade-in would leave it half visible when the click lands. Every other mark fades in.
    static func fadesIn(_ mark: Mark) -> Bool {
        if case .ghostCursor = mark { return false }
        return true
    }

    static func transition(for mark: Mark) -> AnyTransition {
        fadesIn(mark) ? .opacity : .asymmetric(insertion: .identity, removal: .opacity)
    }
}

/// The soft shadow of an interactive card, drawn on the click-through layer under the card's panel.
/// Only the shadow: the card's glass is translucent, so nothing may be drawn under it.
struct CardShadow: View {
    var cornerRadius: CGFloat
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        let shadow = Palette.of(Appearance(scheme)).cardShadow
        let shape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
        shape.fill(Color.black)
            .shadow(color: shadow.color.color, radius: shadow.radius, y: shadow.y)
            .compositingGroup()
            .mask {
                ZStack {
                    Rectangle().padding(-120)
                    shape.blendMode(.destinationOut)
                }
                .compositingGroup()
            }
    }
}

/// Fixed overlay copy (PDF page 3). The stuck card's "Show me" reads "I'll point": the user points,
/// and the reply on the wire is still `show_me`.
enum OverlayCopy {
    static let stop = "Stop"
    static let showMe = "I'll point"
    static let skip = "Skip"
    static let confirmSubtitle = "Say stop to cancel"
}

// MARK: - Model and views

/// The core clears marks by id, but the same agent keeps its cursor across actions.
final class OverlayModel: ObservableObject {
    struct Drawing: Identifiable, Equatable {
        enum ID: Hashable { case cursor(String), mark(UInt64) }
        let id: ID
        let mark: Mark
        var glide: Glide?
        var shownAtNs: UInt64?
    }
    @Published private(set) var drawings: [Drawing] = []
    /// Bumped when glides settle: a changed input makes SwiftUI re-run the cursor bodies.
    @Published var settleTick = 0
    /// Where cards with no target open from: the pill and its attached cards, global top-left.
    @Published var pill: CGRect?

    /// A TTL refresh changes expiry in UIState without restarting travel or rebuilding the tag.
    func update(_ marks: [UInt64: LiveMark], nowNs: UInt64, durationMs: Double) -> Double? {
        let next = marks.sorted { $0.key < $1.key }.map { id, live -> Drawing in
            guard case let .ghostCursor(agent, x, y, _, _) = live.mark else {
                return Drawing(id: .mark(id), mark: live.mark, shownAtNs: live.shownAtNs)
            }
            let target = CGPoint(x: x, y: y)
            let old = drawings.first { $0.id == .cursor(agent) }?.glide
            let glide = old?.retargeted(to: target, nowNs: nowNs, durationMs: durationMs)
                ?? Glide(from: target, to: target, startNs: nowNs, durationMs: 0)
            return Drawing(id: .cursor(agent), mark: live.mark, glide: glide)
        }
        guard drawings != next else { return nil }
        let glides = next.compactMap(\.glide)
        let changed = glides != drawings.compactMap(\.glide)
        drawings = next
        return changed ? Glide.settleDelayMs(glides, nowNs: nowNs) : nil
    }
}

/// Everything one mark needs to place itself inside one screen.
struct MarkSpace {
    var screenFrame: CGRect  // AppKit global
    var primaryHeight: CGFloat
    /// The pill (and its attached cards) in this screen's top-left space; nil while it is hidden.
    var pill: CGRect? = nil
    /// Targets a ring is drawn around (global top-left): a note on one stands off the ring.
    var rings: Set<Rect> = []
    var size: CGSize { screenFrame.size }
    var bounds: CGRect { CGRect(origin: .zero, size: screenFrame.size) }

    func local(_ r: Rect) -> CGRect { localRect(r, screenFrame: screenFrame, primaryHeight: primaryHeight) }

    /// `space` with the pill given in global top-left coordinates.
    func with(pill global: CGRect?) -> MarkSpace {
        var s = self
        s.pill = global.map { local(Rect(x: $0.minX, y: $0.minY, w: $0.width, h: $0.height)) }
        return s
    }

    /// `space` knowing which targets `marks` circle.
    func with(marks: [Mark]) -> MarkSpace {
        var s = self
        s.rings = Set(marks.compactMap { mark -> Rect? in
            if case let .circle(rect) = mark { return rect }
            return nil
        })
        return s
    }

    func isRinged(_ target: Rect) -> Bool { rings.contains(target) }

    /// Whether this screen draws cards with no target: the one holding the pill (every screen when
    /// there is no pill, as before).
    var drawsUnanchored: Bool {
        guard let pill else { return true }
        return bounds.contains(CGPoint(x: pill.midX, y: pill.midY))
    }
    func local(x: Double, y: Double) -> CGPoint {
        local(Rect(x: x, y: y, w: 0, h: 0)).origin
    }
}

/// The click-through layer for one screen. Interactive marks are drawn by their panels instead.
struct OverlayRootView: View {
    @ObservedObject var model: OverlayModel
    var space: MarkSpace

    var body: some View {
        ZStack(alignment: .topLeading) {
            Color.clear
            ForEach(model.drawings) { drawing in
                MarkView(mark: drawing.mark, glide: drawing.glide,
                         space: space.with(pill: model.pill).with(marks: model.drawings.map(\.mark)),
                         interactiveInPanels: true, settleTick: model.settleTick, shownAtNs: drawing.shownAtNs)
                    .transition(OverlayMotion.transition(for: drawing.mark))
            }
        }
        .frame(width: space.size.width, height: space.size.height, alignment: .topLeading)
        .animation(.easeOut(duration: 0.25), value: model.drawings.map(\.id))
    }
}

/// Draws one mark in a screen's space. With `interactiveInPanels`, the clickable parts of badges,
/// confirm and stuck are left to their panels (only the non-clickable parts are drawn here).
struct MarkView: View {
    var mark: Mark
    var glide: Glide?
    var space: MarkSpace
    var interactiveInPanels = false
    var settleTick = 0
    /// When the core last drew this mark (a confirm's countdown starts there).
    var shownAtNs: UInt64? = nil
    var actions = MarkActions()

    var body: some View {
        switch mark {
        case let .ghostCursor(agent, x, y, label, state):
            let here = CGPoint(x: x, y: y)  // glides are in global top-left coordinates
            GhostCursorMark(agent: agent, label: label, state: state,
                            glide: glide ?? Glide(from: here, to: here, startNs: 0, durationMs: 0), space: space,
                            settleTick: settleTick)
        case let .circle(rect):
            CircleMark(target: space.local(rect))
        case let .arrowNote(target, text):
            ArrowNoteMark(target: space.local(target), text: text, screen: space.bounds)
        case let .highlight(rect, caption):
            HighlightMark(target: space.local(rect), caption: caption, screen: space.bounds)
        case let .steps(steps):
            StepsMark(steps: steps, space: space)
        case let .badges(_, _, _, _, anchor, options) where !options.isEmpty && !(anchor.w > 0 && anchor.h > 0)
            && !space.drawsUnanchored:
            EmptyView()  // the options card opens from the pill, on its screen
        case let .badges(_, badges, question, hint, anchor, options) where !options.isEmpty:
            OptionsMark(badges: badges, options: options, question: question, hint: hint,
                        anchor: anchor.w > 0 && anchor.h > 0 ? space.local(anchor) : .zero, space: space,
                        drawRows: !interactiveInPanels, onBadge: actions.badge)
        case let .badges(_, badges, question, hint, anchor, _):
            BadgesMark(badges: badges, question: question, hint: hint, anchor: space.local(anchor), space: space,
                       drawBadges: !interactiveInPanels, onBadge: actions.badge)
        case let .confirm(agent, rect, title, subtitle, countdownMs):
            let frame = OverlayLayout.sideCardFrame(target: space.local(rect),
                                                    size: ConfirmCard.size(title: title, subtitle: subtitle),
                                                    screen: space.bounds)
            if interactiveInPanels {
                CardShadow(cornerRadius: ConfirmCard.cornerRadius).placed(in: frame)  // the panel draws the card
            } else {
                ConfirmCard(agent: agent, title: title, subtitle: subtitle, countdownMs: countdownMs, startNs: shownAtNs,
                            onStop: actions.stop)
                    .placed(in: frame)
            }
        case .stuck(_, nil, _, _) where !space.drawsUnanchored:
            EmptyView()  // the stuck card opens from the pill, on its screen
        case let .stuck(agent, anchor, title, subtitle):
            let frame = StuckCard.frame(anchor: anchor.map(space.local), title: title, subtitle: subtitle,
                                        screen: space.bounds, pill: space.pill)
            if interactiveInPanels {
                CardShadow(cornerRadius: StuckCard.cornerRadius).placed(in: frame)  // the panel draws the card
            } else {
                StuckCard(title: title, subtitle: subtitle,
                          onShowMe: { actions.stuck(agent, .showMe) }, onSkip: { actions.stuck(agent, .skip) })
                    .placed(in: frame)
            }
        case let .note(anchor, text):
            NoteMark(anchor: space.local(anchor), text: text, screen: space.bounds, ringed: space.isRinged(anchor))
        }
    }
}

/// Click handlers for the interactive marks.
struct MarkActions {
    var badge: (UInt32) -> Void = { _ in }
    var stop: () -> Void = {}
    var stuck: (String, StuckReply) -> Void = { _, _ in }
}

extension View {
    /// Pins a view to `frame` inside a top-leading ZStack.
    func placed(in frame: CGRect) -> some View {
        self.frame(width: frame.width, height: frame.height).offset(x: frame.minX, y: frame.minY)
    }
}

// MARK: - Windows

/// A borderless, transparent, click-through window covering one screen.
final class OverlayWindow: NSWindow {
    /// Overlay level from the reference (CGWindowLevelForKey(.overlayWindow), 102): above apps and the bar.
    static let overlayLevel = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.overlayWindow)))

    init(screen: NSScreen, model: OverlayModel, primaryHeight: CGFloat) {
        super.init(contentRect: screen.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        // AppKit's opening zoom moves even a stationary tip by scaling the
        // entire display. Only the cursor's own glide should move a target.
        animationBehavior = .none
        setFrame(screen.frame, display: false)
        isOpaque = false
        backgroundColor = .clear
        hasShadow = false
        ignoresMouseEvents = true
        level = OverlayWindow.overlayLevel
        collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]
        isReleasedWhenClosed = false
        contentView = NSHostingView(rootView: OverlayRootView(
            model: model, space: MarkSpace(screenFrame: screen.frame, primaryHeight: primaryHeight)))
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }
}

/// A small non-activating panel that takes clicks for one interactive mark. Never key.
final class MarkPanel: NSPanel {
    init<V: View>(frame: CGRect, content: V) {
        super.init(contentRect: frame, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        // Keep Stop and each numbered hit target aligned from the first frame.
        animationBehavior = .none
        isFloatingPanel = true
        level = NSWindow.Level(rawValue: OverlayWindow.overlayLevel.rawValue + 1)
        collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]
        hidesOnDeactivate = false
        isOpaque = false
        backgroundColor = .clear
        hasShadow = false
        ignoresMouseEvents = false
        isReleasedWhenClosed = false
        contentView = FirstClickHostingView(rootView: AnyView(content))
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    func update<V: View>(frame: CGRect, content: V) {
        (contentView as? FirstClickHostingView<AnyView>)?.rootView = AnyView(content)
        setFrame(frame, display: true)
    }
}

// MARK: - Controller

/// Owns the per-screen overlay windows and the interactive panels, and keeps them in step with UIState.
final class OverlayController {
    /// Sends a message to the core (ui.answer, ui.stop, ui.stuck).
    var send: (ShellMsg) -> Void
    private let model = OverlayModel()
    private var windows: [OverlayWindow] = []
    private var panels: [String: MarkPanel] = [:]
    private var lastState = UIState()
    private var observer: NSObjectProtocol?

    init(send: @escaping (ShellMsg) -> Void) {
        self.send = send
        rebuildWindows()
        observer = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main
        ) { [weak self] _ in self?.rebuildWindows() }
    }

    deinit {
        if let observer { NotificationCenter.default.removeObserver(observer) }
    }

    /// Cursor glide time from `bar.cursor_speed_ms` (default 180).
    private var cursorSpeedMs: Double {
        lastState.settings["bar.cursor_speed_ms"]?.doubleValue ?? 180
    }

    /// The pill and the cards attached to it (AppKit coordinates), or nil while it is hidden: cards with
    /// no target open from it and follow it.
    func setPill(_ appKit: CGRect?) {
        let screens = NSScreen.screens
        let tl = appKit.map { CGRect(x: $0.minX, y: primaryHeight(screens) - $0.maxY, width: $0.width, height: $0.height) }
        guard tl != model.pill else { return }
        model.pill = tl
        if !lastState.marks.isEmpty { syncPanels(lastState) }
    }

    func update(_ state: UIState, nowNs: UInt64 = nowNs()) {
        lastState = state
        if let delay = model.update(state.marks, nowNs: nowNs, durationMs: cursorSpeedMs) {
            DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(Int(delay) + 20)) { [weak self] in
                self?.model.settleTick += 1
            }
        }
        let anyVisible = !state.marks.isEmpty
        for w in windows where w.isVisible != anyVisible {
            if anyVisible { w.orderFrontRegardless() } else { w.orderOut(nil) }
        }
        syncPanels(state)
    }

    private func rebuildWindows() {
        windows.forEach { $0.orderOut(nil) }
        let screens = NSScreen.screens
        let height = primaryHeight(screens)
        windows = screens.map { OverlayWindow(screen: $0, model: model, primaryHeight: height) }
        update(lastState)
    }

    /// One panel per clickable piece: each badge, each confirm toast, each stuck card.
    private func syncPanels(_ state: UIState) {
        let screens = NSScreen.screens
        let pieces = OverlayLayout.interactivePieces(state.marks, screens: screens, pill: model.pill)
        for (key, panel) in panels where pieces[key] == nil {
            panel.orderOut(nil)
            panels[key] = nil
        }
        for (key, (cardTL, piece)) in pieces {
            let (frameTL, view) = panelContent(piece, card: cardTL)
            let frame = toAppKit(Rect(x: frameTL.minX, y: frameTL.minY, w: frameTL.width, h: frameTL.height),
                                 screens: screens)
            if let panel = panels[key] {
                panel.update(frame: frame, content: view)
            } else {
                let panel = MarkPanel(frame: frame, content: view)
                panels[key] = panel
                panel.orderFrontRegardless()  // shows without activating Wingsuit
            }
        }
    }

    /// The panel frame (global top-left) and view for one clickable piece.
    private func panelContent(_ piece: InteractivePiece, card: CGRect) -> (CGRect, AnyView) {
        let click = { [weak self] in
            if let msg = OverlayActions.message(for: piece, tNs: nowNs()) { self?.send(msg) }
        }
        switch piece {
        case let .badge(n, _, _):
            return (card, AnyView(BadgeCircle(n: n, onTap: click)))
        case let .option(n, label, _, _):
            return (card, AnyView(OptionRow(n: n, label: label, onTap: click)))
        case let .confirm(agent, title, subtitle, countdown):
            let view = ConfirmCard(agent: agent, title: title, subtitle: subtitle, countdownMs: countdown.totalMs,
                                   startNs: countdown.startNs, shadow: false, onStop: click)
            return (OverlayLayout.panelFrame(card: card), AnyView(view))
        case let .stuck(agent, title, subtitle):
            let view = StuckCard(title: title, subtitle: subtitle,
                                 onShowMe: { [weak self] in self?.send(OverlayActions.stuck(agent: agent, reply: .showMe)) },
                                 onSkip: { [weak self] in self?.send(OverlayActions.stuck(agent: agent, reply: .skip)) },
                                 shadow: false)
            return (OverlayLayout.panelFrame(card: card), AnyView(view))
        }
    }
}
