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

// MARK: - A note for a moment

/// A fast action can begin and end before the next frame. Keep its label readable for a moment
/// after the core rests, without leaving a Stop for work that is no longer running.
struct PillNote: Equatable {
    static let done = "Done"
    /// How long a note stays.
    static let showNs: UInt64 = 2_000_000_000

    /// A multi-line result needs more reading time than a one-word acknowledgement.
    /// Replacing the bar always wins, including speech and new work.
    static func readingNs(_ message: String) -> UInt64 {
        let length = UInt64(message.prefix(216).count)
        return min(12_000_000_000, max(showNs, length * 1_000_000_000 / 18))
    }

    /// The core's word that the final check confirmed the request: an idle bar's text, or beside the microphone in hands-free mode.
    static func saysDone(_ bar: BarState) -> Bool {
        bar.kind == .idle && bar.text == done
            || bar.kind == .listening && bar.text.isEmpty && bar.detail == done
    }

    private var text: String?
    private var untilNs: UInt64 = 0
    private var sources: Set<String> = []
    private var awaitingCompletion = false
    private var feedbackDot: AgentDot?
    private var feedback: BarFeedback?

    /// The bar went from `previous` to `next`. `quietMarks`: no card that waits on the user is up.
    /// `failedAgents`: the panel's failed (or stopped) agents; work by one of them isn't done.
    mutating func barChanged(from previous: BarState, to next: BarState, nowNs: UInt64, quietMarks: Bool,
                             failedAgents: Set<String>) {
        // The core also uses a waiting bar for a failure or short answer. A quick rest
        // must not erase it before the next frame. Never replay choices or controls.
        if next.kind == .waiting, quietMarks, next.detail == nil, next.button == nil,
           next.countdownMs == nil, next.borrowId == nil, !next.text.isEmpty,
           next.agents.count == 1, let dot = next.agents.first,
           dot.state == .waiting || (dot.state == .failed && next.feedback == .problem) {
            self = PillNote()
            feedbackDot = dot
            feedback = next.feedback
            text = next.text
            untilNs = nowNs &+ Self.readingNs(next.text)
            return
        }
        if feedbackDot != nil, next.isEmptyRest, quietMarks { return }
        // The final check confirmed the request, so Done shows for a moment.
        if Self.saysDone(next) {
            self = PillNote()
            // A request with a failed agent is never done.
            guard !previous.agents.contains(where: { failedAgents.contains($0.agent) }) else { return }
            text = Self.done
            sources = Set(previous.agents.map(\.agent))
            untilNs = nowNs &+ Self.showNs
            return
        }
        guard next.kind == .idle || next.isEmptyRest else {
            self = PillNote()
            return
        }
        if next.isEmptyRest, next.kind == previous.kind, quietMarks { return }
        self = PillNote()
        if !next.text.isEmpty {
            text = next.text
        } else if [.acting, .agents, .confirm].contains(previous.kind), quietMarks,
                  !previous.agents.contains(where: { failedAgents.contains($0.agent) }) {
            sources = Set(previous.agents.map(\.agent))
            if previous.kind != .confirm, !previous.text.isEmpty {
                text = "Last step · \(previous.text)"
            } else if !sources.isEmpty {
                // A countdown can expire, fail or be cancelled. Only the panel knows the outcome.
                awaitingCompletion = true
            }
        } else {
            return
        }
        untilNs = nowNs &+ Self.showNs
    }

    /// Panel updates may arrive after the bar rests. A late failure must retire the label,
    /// even if the next task immediately reuses the same agent name.
    mutating func reconcile(_ panel: PanelState) {
        guard !sources.isEmpty else { return }
        let matching = panel.agents.filter { sources.contains($0.agent) }
        if matching.contains(where: { $0.state == .failed }) {
            self = PillNote()
        } else if awaitingCompletion, Set(matching.filter { $0.state == .done }.map(\.agent)) == sources {
            text = Self.done
            awaitingCompletion = false
        }
    }

    /// Dismissing a question or failure also retires its brief original note,
    /// without discarding a newer message such as "Stopped".
    @discardableResult
    mutating func dismissFeedback(_ message: BarState) -> Bool {
        guard let feedbackDot, message.agents == [feedbackDot], text == message.text,
              feedback == message.feedback else { return false }
        self = PillNote()
        return true
    }

    /// Only replace the generic progress label from this same waiting card.
    func matchesWaiting(_ bar: BarState) -> Bool {
        guard let feedbackDot, bar.kind == .waiting, bar.button == .stop else { return false }
        return bar.agents == [feedbackDot]
    }

    /// In hands-free mode keep the mic and separate the note from live speech.
    func shown(_ bar: BarState, nowNs: UInt64) -> BarState {
        if let feedbackDot, let text, nowNs < untilNs,
           (bar.kind == .idle && bar.isEmptyRest) || matchesWaiting(bar) {
            // Keep the agent attribution so a failed task retains its error styling.
            return BarState(kind: .waiting, text: text, agents: [feedbackDot], button: bar.button, feedback: feedback)
        }
        if bar.kind == .listening, bar.isEmptyRest, let text, nowNs < untilNs {
            return BarState(kind: .listening, text: "", detail: text)
        }
        guard bar.kind == .idle else { return bar }
        if let text, nowNs < untilNs { return BarState(kind: .idle, text: text) }
        return BarState(kind: .idle, text: "")
    }

    /// When the note ends, to render then. nil when there is none.
    func dueNs(nowNs: UInt64) -> UInt64? {
        guard text != nil, nowNs < untilNs else { return nil }
        return untilNs
    }
}
