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

    /// A number badge sits centred on the target's top-left corner (PDF page 3, "Ask with badges").
    static func badgeFrame(for target: CGRect) -> CGRect {
        CGRect(x: target.minX - badgeSize / 2, y: target.minY - badgeSize / 2, width: badgeSize, height: badgeSize)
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

    /// Where a card with no anchor goes: bottom centre, above where the bar sits. Kept on screen.
    static func unanchoredFrame(size: CGSize, screen: CGRect) -> CGRect {
        CGRect(x: screen.midX - size.width / 2,
               y: max(screen.minY + screenMargin, screen.maxY - 96 - Theme.barHeight - size.height),
               width: size.width, height: size.height)
    }

    /// A card's panel: the card plus room for its soft shadow. Badges have no shadow and get no margin,
    /// so their panels never cover more of the target than the disc itself.
    static func panelFrame(card: CGRect) -> CGRect {
        card.insetBy(dx: -Theme.shadowMargin, dy: -Theme.shadowMargin)
    }

    /// Every clickable piece of the live marks, keyed `<mark id>.badge.<n>`, `<id>.confirm` or `<id>.stuck`,
    /// with its card frame in global top-left coordinates.
    static func interactivePieces(_ marks: [UInt64: LiveMark],
                                  screens: [any ScreenLike]) -> [String: (frame: CGRect, piece: InteractivePiece)] {
        var out: [String: (frame: CGRect, piece: InteractivePiece)] = [:]
        for (id, live) in marks {
            switch live.mark {
            case let .badges(_, badges, question, _, _):
                for badge in badges {
                    out["\(id).badge.\(badge.n)"] = (badgeFrame(for: badge.rect.cgRect), .badge(n: badge.n, question: question))
                }
            case let .confirm(_, rect, title, subtitle, countdownMs):
                let screen = screenFrameTL(containing: rect.cgRect, screens: screens)
                let frame = sideCardFrame(target: rect.cgRect, size: ConfirmCard.size(title: title, subtitle: subtitle),
                                          screen: screen)
                out["\(id).confirm"] = (frame, .confirm(title: title, subtitle: subtitle,
                                                        countdown: Countdown(totalMs: countdownMs, startNs: live.shownAtNs)))
            case let .stuck(agent, anchor, title, subtitle):
                let screen = screenFrameTL(containing: anchor?.cgRect, screens: screens)
                let frame = StuckCard.frame(anchor: anchor?.cgRect, title: title, subtitle: subtitle, screen: screen)
                out["\(id).stuck"] = (frame, .stuck(agent: agent, title: title, subtitle: subtitle))
            case .ghostCursor, .circle, .arrowNote, .highlight, .steps, .note:
                break
            }
        }
        return out
    }

    static func interactiveFrames(_ marks: [UInt64: LiveMark], screens: [any ScreenLike]) -> [String: CGRect] {
        interactivePieces(marks, screens: screens).mapValues(\.frame)
    }
}

/// One clickable piece of an interactive mark, hosted in its own small panel.
enum InteractivePiece: Equatable {
    case badge(n: UInt32, question: String)
    /// `countdown` starts at the mark's last show, so a redraw under the same id starts it over.
    case confirm(title: String, subtitle: String, countdown: Countdown)
    case stuck(agent: String, title: String, subtitle: String)
}

// MARK: - Ghost cursor motion

func easeOut(_ t: Double) -> Double {
    let c = min(max(t, 0), 1)
    return 1 - pow(1 - c, 3)
}

/// One glide of a ghost cursor from `from` to `to`, over `durationMs`, with an ease-out curve.
struct Glide: Equatable {
    var from: CGPoint
    var to: CGPoint
    var startNs: UInt64
    var durationMs: Double

    var settledNs: UInt64 { startNs &+ UInt64(max(durationMs, 0) * 1_000_000) }

    func position(at nowNs: UInt64) -> CGPoint {
        guard durationMs > 0, nowNs < settledNs else { return to }
        let t = easeOut(Double(nowNs &- startNs) / (durationMs * 1_000_000))
        return CGPoint(x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t)
    }

    /// Milliseconds until the last of `glides` settles, or nil when all have. The overlay redraws then,
    /// so a cursor that is not working stops its animation timeline.
    static func settleDelayMs(_ glides: [Glide], nowNs: UInt64) -> Double? {
        guard let last = glides.map(\.settledNs).max(), last > nowNs else { return nil }
        return Double(last - nowNs) / 1_000_000
    }

    /// A new glide from wherever the cursor is now. The same target keeps the current glide.
    func retargeted(to target: CGPoint, nowNs: UInt64, durationMs: Double) -> Glide {
        if target == to { return self }
        return Glide(from: position(at: nowNs), to: target, startNs: nowNs, durationMs: durationMs)
    }
}

/// ±2 pt of horizontal life while an agent works and its cursor has not moved for 300 ms.
func wiggleOffset(state: AgentState, glide: Glide, nowNs: UInt64) -> CGFloat {
    guard state == .working else { return 0 }
    let still = nowNs &- glide.settledNs
    guard nowNs >= glide.settledNs, still >= 300_000_000 else { return 0 }
    let t = Double(still - 300_000_000) / 1e9
    return CGFloat(2 * sin(2 * .pi * 3.5 * t))
}

// MARK: - Click actions (pure, so they are testable)

enum OverlayActions {
    /// A badge tap answers with the badge number. The mark carries the question text only, so the
    /// agent and question id come from the panel: the card asking that question, or the only open one.
    static func badgeAnswer(badge n: UInt32, question: String, panel: PanelState?) -> ShellMsg? {
        let asking = panel?.agents.filter { $0.question != nil } ?? []
        let card = asking.first { $0.question?.text == question } ?? (asking.count == 1 ? asking[0] : nil)
        guard let card, let q = card.question else { return nil }
        return .uiAnswer(agent: card.agent, question: q.id, choice: n)
    }

    /// Stop on the confirm toast stops the agent that is confirming, or everything when unknown.
    static func confirmStop(_ state: UIState, tNs: UInt64) -> ShellMsg {
        let agent = state.panel?.agents.first { $0.state == .confirm }?.agent
            ?? state.bar.agents.first { $0.state == .confirm }?.agent
        return .uiStop(agent: agent, tNs: tNs)
    }

    static func stuck(agent: String, reply: StuckReply) -> ShellMsg {
        .uiStuck(agent: agent, reply: reply)
    }
}

/// Fixed overlay copy, exactly as on PDF page 3.
enum OverlayCopy {
    static let stop = "Stop"
    static let showMe = "Show me"
    static let skip = "Skip"
    static let confirmSubtitle = "Say stop to cancel"
}

// MARK: - Model and views

/// What every overlay window draws. Ghost cursor glides are kept per mark id.
final class OverlayModel: ObservableObject {
    @Published var marks: [UInt64: LiveMark] = [:]
    @Published var glides: [UInt64: Glide] = [:]
    /// Bumped when glides settle: a changed input makes SwiftUI re-run the cursor bodies.
    @Published var settleTick = 0
}

/// Everything one mark needs to place itself inside one screen.
struct MarkSpace {
    var screenFrame: CGRect  // AppKit global
    var primaryHeight: CGFloat
    var size: CGSize { screenFrame.size }
    var bounds: CGRect { CGRect(origin: .zero, size: screenFrame.size) }

    func local(_ r: Rect) -> CGRect { localRect(r, screenFrame: screenFrame, primaryHeight: primaryHeight) }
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
            ForEach(model.marks.keys.sorted(), id: \.self) { id in
                if let live = model.marks[id] {
                    MarkView(mark: live.mark, glide: model.glides[id], space: space, interactiveInPanels: true,
                             settleTick: model.settleTick, shownAtNs: live.shownAtNs)
                        .transition(.opacity)
                }
            }
        }
        .frame(width: space.size.width, height: space.size.height, alignment: .topLeading)
        .animation(.easeOut(duration: 0.25), value: model.marks.keys.sorted())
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
        case let .badges(_, badges, question, hint, anchor):
            BadgesMark(badges: badges, question: question, hint: hint, anchor: space.local(anchor), space: space,
                       drawBadges: !interactiveInPanels, onBadge: actions.badge)
        case let .confirm(_, rect, title, subtitle, countdownMs):
            if !interactiveInPanels {
                let frame = OverlayLayout.sideCardFrame(target: space.local(rect),
                                                        size: ConfirmCard.size(title: title, subtitle: subtitle),
                                                        screen: space.bounds)
                ConfirmCard(title: title, subtitle: subtitle, countdownMs: countdownMs, startNs: shownAtNs,
                            onStop: actions.stop)
                    .placed(in: frame)
            }
        case let .stuck(agent, anchor, title, subtitle):
            if !interactiveInPanels {
                StuckCard(title: title, subtitle: subtitle,
                          onShowMe: { actions.stuck(agent, .showMe) }, onSkip: { actions.stuck(agent, .skip) })
                    .placed(in: StuckCard.frame(anchor: anchor.map(space.local), title: title, subtitle: subtitle,
                                                screen: space.bounds))
            }
        case let .note(anchor, text):
            NoteMark(anchor: space.local(anchor), text: text, screen: space.bounds)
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

    func update(_ state: UIState, nowNs: UInt64 = nowNs()) {
        lastState = state
        var glides = model.glides.filter { state.marks[$0.key] != nil }
        for (id, live) in state.marks {
            guard case let .ghostCursor(_, x, y, _, _) = live.mark else { continue }
            // Glides live in global top-left coordinates; each screen maps them itself.
            let target = CGPoint(x: x, y: y)
            glides[id] = glides[id]?.retargeted(to: target, nowNs: nowNs, durationMs: cursorSpeedMs)
                ?? Glide(from: target, to: target, startNs: nowNs, durationMs: 0)
        }
        withAnimation(.easeOut(duration: 0.25)) {
            model.marks = state.marks
        }
        model.glides = glides
        if let delay = Glide.settleDelayMs(Array(glides.values), nowNs: nowNs) {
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
        let pieces = OverlayLayout.interactivePieces(state.marks, screens: screens)
        for (key, panel) in panels where pieces[key] == nil {
            panel.orderOut(nil)
            panels[key] = nil
        }
        for (key, (cardTL, piece)) in pieces {
            let (frameTL, view) = panelContent(piece, card: cardTL, panel: state.panel)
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
    private func panelContent(_ piece: InteractivePiece, card: CGRect, panel: PanelState?) -> (CGRect, AnyView) {
        switch piece {
        case let .badge(n, question):
            let msg = OverlayActions.badgeAnswer(badge: n, question: question, panel: panel)
            return (card, AnyView(BadgeCircle(n: n) { [weak self] in
                if let msg { self?.send(msg) }
            }))
        case let .confirm(title, subtitle, countdown):
            let view = ConfirmCard(title: title, subtitle: subtitle, countdownMs: countdown.totalMs,
                                   startNs: countdown.startNs) { [weak self] in
                guard let self else { return }
                self.send(OverlayActions.confirmStop(self.lastState, tNs: nowNs()))
            }
            return (OverlayLayout.panelFrame(card: card), AnyView(view.padding(Theme.shadowMargin)))
        case let .stuck(agent, title, subtitle):
            let view = StuckCard(title: title, subtitle: subtitle,
                                 onShowMe: { [weak self] in self?.send(OverlayActions.stuck(agent: agent, reply: .showMe)) },
                                 onSkip: { [weak self] in self?.send(OverlayActions.stuck(agent: agent, reply: .skip)) })
            return (OverlayLayout.panelFrame(card: card), AnyView(view.padding(Theme.shadowMargin)))
        }
    }
}
