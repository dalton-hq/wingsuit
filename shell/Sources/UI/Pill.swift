import AppKit
import QuartzCore
import SwiftUI

// The pill: the one surface Wingsuit always shows. Idle, it is the three-button dock row (the panel,
// the mic, Settings). When the core shows a bar state (listening, thinking, acting, agents, waiting,
// confirm, paused) the same pill morphs: its width springs to the state's content and the content
// cross-fades; idle again, it shrinks back to the three buttons. One window, so it never jumps.
//
// The user drags it by any part: a press that moves more than 4 pt is a drag, less is a click on the
// button under it. A drop carries a little along the release velocity, is clamped into its screen's
// visible frame and snaps to an edge or corner when near one (PillGeometry.swift). The spot is saved
// per screen arrangement. Cards with no on-screen target open from the pill and follow it.
//
// The window is a non-activating panel that never becomes key: clicking or dragging the pill never
// activates Wingsuit or raises another app.

enum PillMetrics {
    static let height: CGFloat = DockLayout.height
    /// A hair of room around the pill inside its window, so the border is never clipped. The shadow is
    /// the window's.
    static let margin: CGFloat = 1
    /// The pill's one width while an agent works, so Stop stays in place between steps.
    static let workWidth: CGFloat = 304

    /// The pill's width for `state`, measured from its content before the pill animates to it: idle is
    /// exactly the three-button row; work has one width; every other state is its content's natural
    /// width, in whole points.
    @MainActor
    static func width(for state: BarState) -> CGFloat {
        guard !state.isDock else { return DockLayout.size.width }
        guard !state.isWork else { return workWidth }
        let host = NSHostingView(rootView: BarContent(state: state).environment(\.motion, false))
        return ceil(host.fittingSize.width)
    }

    /// The pill's size for `state`: idle is the three buttons lying across or standing; a state's
    /// words always lie across, one pill tall.
    @MainActor
    static func size(for state: BarState, orientation: PillOrientation) -> CGSize {
        guard !state.isDock else { return DockLayout.size(orientation) }
        return CGSize(width: width(for: state), height: height)
    }
}

extension BarState {
    /// Idle with nothing to say: the pill is the three buttons. Idle with words is a note.
    var isDock: Bool { kind == .idle && text.isEmpty }
    /// One agent at work, between or during its steps.
    var isWork: Bool { kind == .thinking || kind == .acting }
    /// What the pill cross-fades between: the dock, a note, the work, or a state.
    var faceKey: String { isDock ? "dock" : isWork ? "work" : kind.rawValue }
}

/// What VoiceOver hears of a request: each phase of the work once, then the note it ends on.
struct PhaseVoice {
    private var last: String?

    /// The words to announce for `state`; nil when there is nothing to say.
    mutating func next(_ state: BarState) -> String? {
        let words: String? = state.isWork || state.kind == .idle ? state.text
            : state.kind == .listening && state.text.isEmpty ? state.detail : nil
        defer { last = words }
        return words == last || words?.isEmpty == true ? nil : words
    }
}

extension PillAnchor {
    var alignment: Alignment {
        switch self {
        case .leading: return .leading
        case .center: return .center
        case .trailing: return .trailing
        }
    }

    /// With `v`: the pill's corner (or edge, or centre) that stays put.
    func alignment(_ v: PillVAnchor) -> Alignment {
        let vertical: VerticalAlignment
        switch v {
        case .bottom: vertical = .bottom
        case .center: vertical = .center
        case .top: vertical = .top
        }
        return Alignment(horizontal: alignment.horizontal, vertical: vertical)
    }
}

/// The pill in one state: the glass capsule `width` wide (its content's own width when nil) and
/// `height` tall (its shape's when nil), the content anchored at `anchor` and `vAnchor` so a size
/// change grows from those edges. Idle, it lies across or stands (`orientation`).
struct PillView: View {
    var state: BarState
    /// The confirm ring's countdown (`barCountdown`).
    var countdown: Countdown? = nil
    var micOpen = false
    var tone: PillTone = .normal
    var workStartedNs: UInt64? = nil
    var orientation: PillOrientation = .horizontal
    var width: CGFloat? = nil
    var height: CGFloat? = nil
    var anchor: PillAnchor = .center
    var vAnchor: PillVAnchor = .center
    var onDock: (DockButton) -> Void = { _ in }
    var onBar: (BarButton, BarState) -> Void = { _, _ in }
    /// A click on a state's body (not a button): the panel, as the bar did.
    var onTap: () -> Void = {}
    @Environment(\.motion) private var motion

    var body: some View {
        let fade = BarMotion.change(reduceMotion: SystemMotion.reduce).fadeAnimation
        ZStack(alignment: anchor.alignment(vAnchor)) {
            Group {
                if state.isDock {
                    DockRow(micOpen: micOpen, orientation: orientation, onButton: onDock)
                } else if BarTrailing.of(kind: state.kind, button: state.button) == nil {
                    // The status is the button. Expose the same action to
                    // VoiceOver that a pointer click on the text performs.
                    Button(action: onTap) {
                        BarContent(state: state, countdown: countdown, tone: tone)
                            .contentShape(Capsule())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Show activity and full message")
                    .accessibilityValue(Text([state.text, state.detail].compactMap { $0 }.joined(separator: " ")))
                    .help(state.text)
                } else {
                    BarContent(state: state, countdown: countdown, tone: tone, workStartedNs: workStartedNs,
                               onButton: { onBar($0, state) }, onMic: { onDock(.mic) })
                        .contentShape(Capsule())
                        .onTapGesture { onTap() }
                        .accessibilityAction(named: Text("Show activity")) { onTap() }
                        .accessibilityHint("Click to see full activity")
                        .help("Show activity and full message")
                }
            }
            .id(state.faceKey)
            .transition(.opacity.animation(motion ? fade : nil))
        }
        .frame(width: width,
               height: height ?? (state.isDock ? DockLayout.size(orientation).height : PillMetrics.height),
               alignment: anchor.alignment(vAnchor))
        .clipShape(Capsule())  // the incoming content never shows past the glass while it widens
        .glass(Capsule(), border: BarContent.border(for: state.kind), elevation: .card)
        // .contain, not .combine: the buttons, Stop and Resume stay their own VoiceOver elements.
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Wingsuit")
    }
}

/// Holds what the pill shows, so SwiftUI redraws without rebuilding the hosting view.
final class PillModel: ObservableObject {
    let micMeter = MicMeter()
    @Published var state = BarState(kind: .idle, text: "")
    @Published var countdown: Countdown?
    @Published var micOpen = false
    @Published var tone: PillTone = .normal
    @Published var workStartedNs: UInt64?
    @Published var orientation: PillOrientation = .horizontal
    @Published var width: CGFloat = DockLayout.size.width
    @Published var height: CGFloat = DockLayout.size.height
    @Published var anchor: PillAnchor = .center
    @Published var vAnchor: PillVAnchor = .center

    var size: CGSize { CGSize(width: width, height: height) }
}

private struct PillRoot: View {
    @ObservedObject var model: PillModel
    var onDock: (DockButton) -> Void
    var onBar: (BarButton, BarState) -> Void
    var onTap: () -> Void

    var body: some View {
        PillView(state: model.state, countdown: model.countdown, micOpen: model.micOpen, tone: model.tone,
                 workStartedNs: model.workStartedNs,
                 orientation: model.orientation, width: model.width, height: model.height,
                 anchor: model.anchor, vAnchor: model.vAnchor, onDock: onDock, onBar: onBar, onTap: onTap)
            .environment(\.micMeter, model.micMeter)
            .environment(\.glassShadow, false)  // the window's own shadow: it never takes clicks
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: model.anchor.alignment(model.vAnchor))
            .padding(PillMetrics.margin)
    }
}

/// An NSHostingView that takes the first click even though its window is never key.
final class FirstClickHostingView<Content: View>: NSHostingView<Content> {
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

// MARK: - Moving windows with a spring

/// Moves a window to a frame along `PillSpring`, one step per display frame. A new target starts
/// from wherever the window is, so a move can be retargeted mid-flight without a jump.
final class WindowSpring {
    private weak var window: NSWindow?
    private var timer: Timer?
    private var from: CGRect = .zero
    private(set) var target: CGRect?
    private var start: CFTimeInterval = 0
    private var spring = PillSpring.snap
    /// After each step, with the window's new frame.
    var onStep: (CGRect) -> Void = { _ in }

    init(window: NSWindow) {
        self.window = window
    }

    var isMoving: Bool { timer != nil }

    /// Springs to `frame`, or jumps there when `spring` is nil (Reduce Motion).
    func move(to frame: CGRect, spring: PillSpring?) {
        guard let window else { return }
        guard let spring else {
            stop()
            window.setFrame(frame, display: true)
            onStep(frame)
            return
        }
        if target == frame, isMoving { return }
        self.spring = spring
        from = window.frame
        target = frame
        start = CACurrentMediaTime()
        if timer == nil {
            timer = mainTimer(after: 1.0 / 120, repeats: true) { [weak self] in self?.step() }
        }
    }

    func stop() {
        timer?.invalidate()
        timer = nil
        target = nil
    }

    private func step() {
        guard let window, let target else { return stop() }
        let f = spring.frame(from: from, to: target, at: CACurrentMediaTime() - start)
        window.setFrame(f, display: true)
        onStep(f)
        if f == target { stop() }
    }
}

// MARK: - Cards attached to the pill

/// A window that opens from the pill: the panel, a toast, the consent card. The app stacks every shown
/// one with `PillAttach.stack` and calls `attach` on each.
protocol PillAttached: AnyObject {
    /// Shown or opening: it takes a place in the stack.
    var isAttached: Bool { get }
    /// The card itself, without the window's shadow room.
    var cardSize: CGSize { get }
    /// Puts the card at `card` (AppKit coordinates), opened on `side` of the pill. `animated` springs
    /// it there (its side or size changed); otherwise it moves with the pill at once.
    func attach(card: CGRect, side: AttachSide, animated: Bool)
}

/// A small non-activating card panel that never becomes key, attached to the pill: toasts and the
/// consent card. Its content is replaced with `present`. It opens from the pill (a fade while it
/// travels a few points away from the pill on the snap spring) and fades out; `CardLife` keeps a
/// card shown again mid-fade from staying invisible.
class CardPanel: NSPanel, PillAttached {
    /// Room around the card for its border. The shadow is the window's.
    let margin: CGFloat = 1
    private(set) var side: AttachSide = .above
    private lazy var mover = WindowSpring(window: self)
    private var host: FirstClickHostingView<AnyView>?
    /// The app stacks the attached cards again (this one was shown, hidden or resized).
    var onLayout: () -> Void = {}
    private var life = CardLife()
    /// The card's window frame from the last layout: where an opening card travels to.
    private var placed: CGRect?

    init() {
        super.init(contentRect: NSRect(x: 0, y: 0, width: 100, height: 30),
                   styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        isFloatingPanel = true
        level = .statusBar
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        hidesOnDeactivate = false
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true  // the system shadow follows the glass's shape
        isReleasedWhenClosed = false
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    var isAttached: Bool { life.wanted }

    var cardSize: CGSize {
        let s = host?.fittingSize ?? .zero
        return CGSize(width: max(0, s.width - 2 * margin), height: max(0, s.height - 2 * margin))
    }

    func attach(card: CGRect, side: AttachSide, animated: Bool) {
        self.side = side
        let f = card.insetBy(dx: -margin, dy: -margin)
        placed = f
        switch AttachMove.decide(current: frame, moving: mover.target, to: f, visible: isVisible, animated: animated) {
        case .stay: return
        case .jump:
            mover.stop()
            setFrame(f, display: true)
        case .spring:
            mover.move(to: f, spring: PillMotion.snap(reduceMotion: SystemMotion.reduce))
        }
        invalidateShadow()
    }

    /// Shows `view` from the pill: it takes its place in the stack, then opens.
    func present<V: View>(_ view: V) {
        let content = AnyView(view.environment(\.glassShadow, false).padding(margin).fixedSize())
        if let host { host.rootView = content } else {
            let h = FirstClickHostingView(rootView: content)
            host = h
            contentView = h
        }
        let effects = life.show()
        onLayout()  // placed (or resized) before it orders front
        run(effects)
    }

    /// Fades out, leaving the stack at once.
    func dismiss() {
        let effects = life.hide()
        guard !effects.isEmpty else { return }
        onLayout()  // the cards beyond it close up
        run(effects)
    }

    private func run(_ effects: [CardLife.Effect]) {
        let reduce = SystemMotion.reduce
        for effect in effects {
            switch effect {
            case .orderFront:
                alphaValue = 0
                if let placed { setFrame(CardMotion.start(of: placed, side: side, reduceMotion: reduce), display: false) }
                orderFrontRegardless()  // never activates the app
            case .open:
                if let placed, frame != placed {
                    mover.move(to: placed, spring: PillMotion.snap(reduceMotion: reduce))
                }
                NSAnimationContext.runAnimationGroup { ctx in
                    ctx.duration = CardMotion.fade(reduceMotion: reduce)
                    animator().alphaValue = 1
                }
            case let .close(generation):
                NSAnimationContext.runAnimationGroup({ ctx in
                    ctx.duration = CardMotion.fadeOut
                    animator().alphaValue = 0
                }, completionHandler: { [weak self] in
                    guard let self else { return }
                    run(life.closed(generation: generation))
                })
            case .orderOut:
                mover.stop()
                orderOut(nil)
                alphaValue = 1
            }
        }
    }
}

/// The toast (a picker that is down): a card attached to the pill.
final class ToastWindow: CardPanel {
    private(set) var toast: Toast?
    var onAction: (ShellAction) -> Void = { _ in }

    func update(_ new: Toast?) {
        guard new != toast else { return }
        toast = new
        if let new {
            present(ToastView(toast: new) { [weak self] in self?.onAction($0.effect) })
        } else {
            dismiss()
        }
    }
}

// MARK: - The window

extension PillFollow {
    struct Card {
        var size: CGSize
        var panelSide: AttachSide? = nil
        var panelLimit: CGFloat? = nil

        /// A scrolling panel can change height when the new display has a different cap.
        /// Include the last height that fits above or below before it switches sides.
        func panelSizes(around anchor: CGRect, visible: CGRect) -> [CGSize] {
            let limit = PillAttach.maxCardHeight(in: visible)
            guard let old = panelLimit, old != limit, size.height >= min(old, limit) - PanelMetrics.chrome
            else { return [size] }
            let inner = visible.insetBy(dx: PillAttach.margin, dy: PillAttach.margin)
            let above = inner.maxY - anchor.maxY - PillAttach.gap
            let below = anchor.minY - inner.minY - PillAttach.gap
            let low = max(0, size.height - max(0, old - limit))
            let high = min(limit, size.height + max(0, limit - old))
            return [size] + [above, below, high].filter { $0 >= low && $0 <= high && $0 > 0 && $0 != size.height }
                .map { CGSize(width: size.width, height: $0) }
        }
    }

    /// Preview a transfer without moving any windows, changing the panel's height
    /// limit or starting its avoidance cooldown. The next sample can try again.
    static func clears(_ pointer: CGPoint, pill: CGRect, visible: CGRect, cards: [Card],
                       marks: [UInt64: LiveMark] = [:], screens: [any ScreenLike] = []) -> Bool {
        func covers(_ frame: CGRect, margin: CGFloat = PillMetrics.margin) -> Bool {
            frame.insetBy(dx: -margin, dy: -margin).contains(pointer)
        }
        guard !covers(pill) else { return false }
        // Only unanchored choices move with us.
        let following = marks.filter { _, live in
            switch live.mark {
            case let .badges(_, _, _, _, anchor, options): return !options.isEmpty && (anchor.w <= 0 || anchor.h <= 0)
            default: return false
            }
        }
        func clearsOverlay(_ occupied: CGRect) -> Bool {
            guard !following.isEmpty else { return true }
            let height = primaryHeight(screens)
            let anchor = CGRect(x: occupied.minX, y: height - occupied.maxY,
                                width: occupied.width, height: occupied.height)
            let point = CGPoint(x: pointer.x, y: height - pointer.y)
            return !OverlayLayout.interactiveFrames(following, screens: screens, pill: anchor)
                .values.contains { $0.contains(point) }
        }

        var occupied = pill
        for card in cards {
            if let side = card.panelSide {
                // The panel is the last attached card.
                let targets = PanelTargets.protectedAreas(marks.values.map(\.mark), screens: screens)
                for size in card.panelSizes(around: occupied, visible: visible) {
                    // Either the panel keeps its side while busy, or it yields to a target.
                    for busy in (targets.isEmpty ? [true] : [true, false]) {
                        let place = PillAttach.clearPanel(size: size, anchor: occupied, visible: visible,
                            preferred: side, targets: targets, pointer: pointer, busy: busy,
                            margin: PanelMetrics.windowMargin)
                        guard !covers(place.frame, margin: PanelMetrics.windowMargin),
                              clearsOverlay(occupied.union(place.frame)) else { return false }
                    }
                }
                return true
            }
            let frame = PillAttach.place(size: card.size, pill: occupied, visible: visible).frame
            guard !covers(frame) else { return false }
            occupied = occupied.union(frame)
        }
        return clearsOverlay(occupied)
    }
}

final class PillWindow: NSPanel {
    let model = PillModel()
    var onDock: (DockButton) -> Void = { _ in }
    var onBar: (BarButton, BarState) -> Void = { _, _ in }
    var onTap: () -> Void = {}
    /// Attached cards move with the pill during drags, snaps and display changes. When only
    /// the width changes they spring to their new places.
    var onMove: (_ pill: CGRect, _ rigid: Bool) -> Void = { _, _ in }
    var followContext: () -> (cards: [PillFollow.Card], marks: [UInt64: LiveMark]) = { ([], [:]) }

    private let positions: PillPositions
    private var host: FirstClickHostingView<PillRoot>!
    /// The idle pill's frame: where it lives. Every state grows from it at its anchor.
    private(set) var home: CGRect = .zero
    private lazy var mover: WindowSpring = {
        let m = WindowSpring(window: self)
        m.onStep = { [weak self] _ in
            guard let self else { return }
            invalidateShadow()
            onMove(pillFrame, true)
        }
        return m
    }()
    private var voice = PhaseVoice()
    /// Bumped by each morph, so a late shrink of the window never undoes a newer one.
    private var morphGeneration = 0
    private var screenObserver: NSObjectProtocol?
    private var followTimer: Timer?

    // Drag tracking.
    private var press = PillPress()
    /// State on mouse down. A morph during a click must never turn a Resume press into Allow.
    private(set) var pressedBar: BarState?
    private var dragging: Bool { press.dragging }
    private var samples: [(t: CFTimeInterval, p: NSPoint)] = []

    init(positions: PillPositions = PillPositions()) {
        self.positions = positions
        let idle = DockLayout.size(positions.orientation)
        super.init(contentRect: NSRect(origin: .zero, size: idle),
                   styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        isFloatingPanel = true
        level = .statusBar
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle, .stationary]
        hidesOnDeactivate = false
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true  // the system shadow follows the glass's shape
        isMovable = false  // we move it ourselves, so clicks still reach the buttons
        isReleasedWhenClosed = false
        model.orientation = positions.orientation
        model.width = idle.width
        model.height = idle.height
        host = FirstClickHostingView(rootView: PillRoot(
            model: model,
            onDock: { [weak self] in self?.onDock($0) },
            onBar: { [weak self] in self?.onBar($0, $1) },
            onTap: { [weak self] in self?.onTap() }))
        host.sizingOptions = []  // the window sets its own size; the content aligns inside it
        contentView = host
        restoreHome(animated: false)
        screenObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main
        ) { [weak self] _ in
            guard let self, isVisible else { return }
            followDisplays()
        }
    }

    deinit {
        followTimer?.invalidate()
        if let screenObserver { NotificationCenter.default.removeObserver(screenObserver) }
    }

    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    /// The pill on screen (the capsule at its target width, without the window's margin), AppKit
    /// coordinates. Attached cards open from it.
    var pillFrame: CGRect {
        let inner = frame.insetBy(dx: PillMetrics.margin, dy: PillMetrics.margin)
        let w = model.width, h = model.height
        let x: CGFloat
        switch model.anchor {
        case .leading: x = inner.minX
        case .center: x = inner.midX - w / 2
        case .trailing: x = inner.maxX - w
        }
        let y: CGFloat
        switch model.vAnchor {
        case .bottom: y = inner.minY
        case .center: y = inner.midY - h / 2
        case .top: y = inner.maxY - h
        }
        return CGRect(x: x, y: y, width: w, height: h)
    }

    /// The idle pill's size: the three buttons lying across or standing.
    private var idleSize: CGSize { DockLayout.size(model.orientation) }

    /// The visible frame of the screen holding `rect`, else the main screen's.
    static func visibleFrame(for rect: CGRect) -> CGRect {
        let screens = NSScreen.screens
        let i = PillDrag.screenIndex(for: rect, frames: screens.map(\.frame))
        return (i.map { screens[$0] } ?? NSScreen.main)?.visibleFrame ?? CGRect(x: 0, y: 0, width: 1440, height: 900)
    }

    // MARK: Showing a state

    /// Shows `state`: the pill morphs to its measured size, growing from its anchors.
    func show(_ state: BarState, countdown: Countdown?, micOpen: Bool, tone: PillTone = .normal,
              workStartedNs: UInt64? = nil) {
        if model.micOpen != micOpen { model.micOpen = micOpen }
        if model.tone != tone { model.tone = tone }
        if model.countdown != countdown { model.countdown = countdown }
        if model.workStartedNs != workStartedNs { model.workStartedNs = workStartedNs }
        guard model.state != state else { return }
        if let words = voice.next(state) {
            NSAccessibility.post(element: self, notification: .announcementRequested, userInfo: [
                .announcement: words, .priority: NSAccessibilityPriorityLevel.medium.rawValue,
            ])
        }
        if dragging {  // the pill lives where the user holds it
            home = PillMorph.home(shown: pillFrame, idle: idleSize, visible: Self.visibleFrame(for: pillFrame))
        }
        morph(to: state, orientation: model.orientation)
    }

    /// The core's `bar.orientation` arrived: a new one turns the idle pill on the edges it rests on,
    /// its buttons gliding into their new row.
    func orientationChanged(_ orientation: PillOrientation) {
        guard orientation != model.orientation, !dragging else { return }
        let frames = NSScreen.screens.map(\.frame)
        let visible = Self.visibleFrame(for: home)
        home = positions.turn(to: orientation, home: home, frames: frames, visible: visible)
            ?? PillMorph.turn(home, to: DockLayout.size(orientation), visible: visible)
        setAnchorKeepingPlace(PillMorph.anchor(home: home, visible: visible),
                              PillMorph.vAnchor(home: home, visible: visible))
        morph(to: model.state, orientation: orientation)
    }

    /// The pill springs to `state`'s size in `orientation`, from `home` at its anchors.
    private func morph(to state: BarState, orientation: PillOrientation) {
        let size = PillMetrics.size(for: state, orientation: orientation)
        let visible = Self.visibleFrame(for: home)
        let target = PillMorph.frame(home: home, size: size, visible: visible)
        let current = pillFrame
        let change = BarMotion.change(reduceMotion: SystemMotion.reduce)
        morphGeneration += 1
        let mine = morphGeneration
        if mover.isMoving {
            // Snapping: the spring carries the new size along.
            mover.move(to: windowFrame(for: target), spring: PillMotion.snap(reduceMotion: SystemMotion.reduce))
        } else if dragging {
            setPillWindow(target)
        } else {
            // The window holds the old and the new pill while the width animates, so nothing jumps.
            setPillWindow(current.union(target))
        }
        withAnimation(change.widthAnimation) {
            model.state = state
            model.orientation = orientation
            model.width = size.width
            model.height = size.height
        }
        onMove(target, false)
        let settle = change.widthSpring.map { $0 * 1.5 } ?? 0
        DispatchQueue.main.asyncAfter(deadline: .now() + settle) { [weak self] in
            guard let self, morphGeneration == mine, !dragging, !mover.isMoving else { return }
            setPillWindow(target)
        }
    }

    func setMicOpen(_ open: Bool) {
        if model.micOpen != open { model.micOpen = open }
        model.micMeter.setEnabled(WaveformStyle.live(kind: model.state.kind, micOpen: open,
                                                     visible: isVisible, reduceMotion: SystemMotion.reduce))
    }

    func setShown(_ shown: Bool) {
        if shown, !isVisible {
            followDisplays()
            orderFrontRegardless()  // never activates the app
        } else if !shown, isVisible {
            followTimer?.invalidate()
            followTimer = nil
            orderOut(nil)
        }
    }

    /// Sample the system pointer only while visible with multiple displays. No event tap, no
    /// dependency on an agent's cursor, and no window work until the pointer changes screens.
    private func followDisplays() {
        followTimer?.invalidate()
        followTimer = nil
        let frames = NSScreen.screens.map(\.frame)
        if !press.isPressed { restoreHome(animated: false, following: true) }
        guard frames.count > 1 else { return }
        var follow = PillFollow()
        followTimer = mainTimer(after: 0.08, repeats: true) { [weak self] in
            guard let self, isVisible else { return }
            let pointer = NSEvent.mouseLocation
            if follow.shouldMove(pointer: pointer, home: home, frames: frames,
                                 pressed: press.isPressed || NSEvent.pressedMouseButtons != 0) {
                restoreHome(animated: false, pointer: pointer, following: true)
            }
        }
    }

    /// The core's `bar.corner` arrived: a new starting corner moves the pill there.
    func startingCorner(_ corner: BarCorner) {
        if positions.cornerChanged(to: corner, frames: NSScreen.screens.map(\.frame)) {
            restoreHome(animated: true)
        }
    }

    /// The user picked `corner` in Settings: the pill goes back to it, even if it already was the one.
    func cornerPicked(_ corner: BarCorner) {
        if positions.cornerPicked(corner, frames: NSScreen.screens.map(\.frame)) {
            restoreHome(animated: true)
        }
    }

    /// Place the existing windows without changing key status or interrupting text entry.
    private func restoreHome(animated: Bool, pointer: CGPoint = NSEvent.mouseLocation, following: Bool = false) {
        let screens = NSScreen.screens
        let frames = screens.map(\.frame)
        let main = PillFollow.screen(at: pointer, frames: frames)
            ?? NSScreen.main.flatMap { screens.firstIndex(of: $0) } ?? 0
        let sameScreen = PillDrag.screenIndex(for: home, frames: frames) == main
        let next = positions.home(frames: frames, visibles: screens.map(\.visibleFrame), main: main,
                                  size: idleSize)
        let visible = screens.indices.contains(main) ? screens[main].visibleFrame : Self.visibleFrame(for: next)
        let target = PillMorph.frame(home: next, size: model.size, visible: visible)
        // An explicit placement or a disconnected display must always leave the pill reachable.
        if following, !sameScreen, frames.contains(where: { $0.contains(home) }) {
            let context = followContext()
            guard PillFollow.clears(pointer, pill: target, visible: visible, cards: context.cards,
                                    marks: context.marks, screens: screens) else { return }
        }
        home = next
        morphGeneration += 1  // a pending width animation must never return us to the old display
        if animated && sameScreen {
            setAnchorKeepingPlace(PillMorph.anchor(home: home, visible: visible),
                                  PillMorph.vAnchor(home: home, visible: visible))
            mover.move(to: windowFrame(for: target), spring: PillMotion.snap(reduceMotion: SystemMotion.reduce))
        } else {
            mover.stop()
            model.anchor = PillMorph.anchor(home: home, visible: visible)
            model.vAnchor = PillMorph.vAnchor(home: home, visible: visible)
            setPillWindow(target)
            onMove(target, true)
        }
    }

    private func windowFrame(for pill: CGRect) -> CGRect {
        pill.insetBy(dx: -PillMetrics.margin, dy: -PillMetrics.margin)
    }

    /// Fits the window to `pill`. While the mouse is down the press keeps its origin in step, so a
    /// refit never moves the pill out from under the mouse.
    private func setPillWindow(_ pill: CGRect) {
        let before = frame.origin
        setFrame(windowFrame(for: pill), display: true)
        press.windowShifted(by: CGVector(dx: frame.minX - before.x, dy: frame.minY - before.y))
        invalidateShadow()
    }

    /// Changes the anchors with the window fitted to the pill, so the change moves nothing.
    private func setAnchorKeepingPlace(_ anchor: PillAnchor, _ vAnchor: PillVAnchor) {
        guard anchor != model.anchor || vAnchor != model.vAnchor else { return }
        let pill = pillFrame
        setPillWindow(pill)
        model.anchor = anchor
        model.vAnchor = vAnchor
    }

    // MARK: Drag, momentum and snap

    override func sendEvent(_ event: NSEvent) {
        switch event.type {
        case .leftMouseDown:
            pressedBar = model.state
            // Caught mid-snap: it stays under the mouse; a click (not a drag) finishes the snap.
            let snapping = mover.target
            mover.stop()
            // The window keeps any spare room a morph left: resizing it now would move the click.
            press.down(at: NSEvent.mouseLocation, windowOrigin: frame.origin, snapTarget: snapping)
            samples = [(CACurrentMediaTime(), NSEvent.mouseLocation)]
            super.sendEvent(event)
        case .leftMouseDragged:
            guard press.isPressed else { return super.sendEvent(event) }
            let now = NSEvent.mouseLocation
            let step = press.moved(to: now)
            if step.began { cancelPressedButton(like: event) }
            guard let origin = step.origin else { return super.sendEvent(event) }
            setFrameOrigin(origin)
            samples.append((CACurrentMediaTime(), now))
            if samples.count > 8 { samples.removeFirst(samples.count - 8) }
            onMove(pillFrame, true)
        case .leftMouseUp:
            defer { pressedBar = nil }
            let wasDragging = dragging
            switch press.up() {
            case .drop:
                finishDrag()
            case let .click(resume):
                if let resume { mover.move(to: resume, spring: PillMotion.snap(reduceMotion: SystemMotion.reduce)) }
            }
            if !wasDragging { super.sendEvent(event) }
        default:
            super.sendEvent(event)
        }
    }

    /// A drag that started on a button must not fire it: release the press far outside the window.
    private func cancelPressedButton(like event: NSEvent) {
        if let up = NSEvent.mouseEvent(with: .leftMouseUp, location: NSPoint(x: -10_000, y: -10_000),
                                       modifierFlags: [], timestamp: event.timestamp, windowNumber: windowNumber,
                                       context: nil, eventNumber: event.eventNumber, clickCount: 1, pressure: 0) {
            super.sendEvent(up)
        }
    }

    /// Points per second over the last 80 ms of the drag; still if the mouse rested before the release.
    private func releaseVelocity() -> CGVector {
        let now = CACurrentMediaTime()
        let recent = samples.filter { now - $0.t <= 0.08 }
        guard let first = recent.first, let last = recent.last, last.t - first.t > 0.005 else { return .zero }
        let dt = last.t - first.t
        return CGVector(dx: (last.p.x - first.p.x) / dt, dy: (last.p.y - first.p.y) / dt)
    }

    private func finishDrag() {
        morphGeneration += 1  // a drag can finish while an earlier width change is settling
        let screens = NSScreen.screens
        let frames = screens.map(\.frame)
        let dropped = pillFrame
        let visible = PillDrag.screenIndex(for: dropped, frames: frames).map { screens[$0].visibleFrame }
            ?? Self.visibleFrame(for: dropped)
        let settled = PillDrag.settle(dropped: dropped, velocity: releaseVelocity(), visible: visible)
        home = PillMorph.home(shown: settled, idle: idleSize, visible: visible)
        positions.save(home.origin, for: frames)
        setAnchorKeepingPlace(PillMorph.anchor(home: home, visible: visible),
                              PillMorph.vAnchor(home: home, visible: visible))
        let target = PillMorph.frame(home: home, size: model.size, visible: visible)
        mover.move(to: windowFrame(for: target), spring: PillMotion.snap(reduceMotion: SystemMotion.reduce))
    }
}
