import Foundation

// The UI state is a pure reducer over core messages: (state, message) -> state.
// Everything the bar, overlay, panel and settings draw comes from here, so it is testable without drawing.

/// A mark on screen and when it fades. `expiresAtNs == nil` means it stays until cleared or answered.
/// `shownAtNs` is when the core last drew it (shell clock): a confirm's countdown starts there, so a
/// redraw under the same id starts it over.
struct LiveMark: Equatable {
    var mark: Mark
    var expiresAtNs: UInt64?
    var shownAtNs: UInt64 = 0
}

/// A confirm countdown as drawn: it runs from full at `startNs` to empty `totalMs` later.
struct Countdown: Equatable {
    var totalMs: UInt32
    var startNs: UInt64

    /// Round up just as the pilot does, without floating-point drift at a second boundary.
    func secondsLeft(atNs now: UInt64) -> UInt32 {
        let total = UInt64(totalMs) * 1_000_000
        let elapsed = now > startNs ? now - startNs : 0
        let left = total - min(total, elapsed)
        return UInt32((left + 999_999_999) / 1_000_000_000)
    }

    /// The fraction left at `nowNs`, 1 → 0.
    func remaining(atNs nowNs: UInt64) -> Double {
        guard totalMs > 0 else { return 0 }
        let elapsedMs = nowNs > startNs ? Double(nowNs - startNs) / 1_000_000 : 0
        return max(0, 1 - elapsedMs / Double(totalMs))
    }
}

struct UIState {
    /// Start of the current group of overlapping jobs. UI frames and agent handoffs
    /// must not restart the clock. Use the same monotonic source as countdowns.
    var workStartedNs: UInt64?
    var bar = BarState(kind: .idle, text: "")
    /// Briefly keep even a one-frame step legible when the core rests.
    var note = PillNote()
    /// One already-visible failure, with no controls or transcript. A redraw cannot
    /// extend its deadline. Keep the bar and panel on the same clock.
    private var failure: (message: BarState, untilNs: UInt64)?
    var failureDueNs: UInt64? { failure?.untilNs }
    var marks: [UInt64: LiveMark] = [:]
    var panel: PanelState?
    var connected = false
    /// The core's config, flattened to dotted keys (`safety.countdown_ms`), from `settings.snapshot`.
    var settings: [String: JSONValue] = [:]
    /// The latest `latency.update` rows, for Settings › Latency.
    var latency: [LatencyRow] = []
    /// The text of a pending `consent.request`, until the user answers.
    var consent: String?
    /// The latest `models.report` (the highest id), for Settings › Models and safety. A dropped
    /// connection keeps it: the page still shows what it knew.
    var models: ModelsReport?
    /// When the bar last turned into a confirm: its countdown's start when no confirm mark is drawn.
    var barConfirmSinceNs: UInt64 = 0

    /// A task can arrive from the CLI or keep working while the core rests its voice bar.
    /// Only the latest step and the projected app name qualify. Never replay a transcript,
    /// document title or earlier spinner, or cover a question or live mic turn.
    var activityBar: BarState {
        guard connected, bar.isEmptyRest, let panel else { return bar }
        let active = panel.agents.compactMap { card -> (dot: AgentDot, step: String, app: String)? in
            let step: String
            switch card.state {
            case .working:
                if let last = card.steps.last, last.status != .active { return nil }
                step = card.steps.last.flatMap { $0.text.isEmpty ? nil : $0.text } ?? "Working"
            case .paused: step = "Paused"
            case .waiting: step = "Waiting for you"
            case .confirm: step = "Confirming"
            case .done, .failed: return nil
            }
            return (AgentDot(agent: card.agent, state: card.state), step, card.app)
        }
        guard let first = active.first else { return bar }
        if active.count == 1 {
            if first.dot.state == .paused {
                let app = first.app.isEmpty ? "" : " in \(first.app)"
                return BarState(kind: .paused, text: "Agent \(first.dot.agent) paused\(app)",
                                agents: [first.dot], button: .resume)
            }
            let words = first.app.isEmpty ? first.step : "\(first.step) · \(first.app)"
            // Never start a guessed countdown. Only a real confirmation bar carries a deadline.
            return BarState(kind: first.dot.state == .waiting ? .waiting : .acting,
                            text: words, agents: [first.dot], button: .stop)
        }
        let words = active.map { dot, step, app in
            "\(dot.agent) \(step)" + (app.isEmpty ? "" : " in \(app)")
        }.joined(separator: " · ")
        return BarState(kind: .agents, text: words, agents: active.map(\.dot), button: .stop)
    }

    var waitingOnUser: Bool {
        marks.values.contains {
            switch $0.mark {
            case .badges, .confirm: return true
            default: return false
            }
        }
    }

    /// No decision or live activity can be hidden by a passive readout.
    var idleForReadout: Bool {
        connected && workStartedNs == nil && !waitingOnUser && consent == nil
            && panel?.agents.contains(where: { $0.state.canStop || $0.question != nil }) != true
    }

    /// Clear only the short visual echo. The actual bar stays until the core
    /// acknowledges user.dismiss by replacing it.
    mutating func dismissQuestionNote(nowNs: UInt64) -> Bool {
        let shown = note.shown(activityBar, nowNs: nowNs)
        guard PanelReadout(shown, idle: idleForReadout)?.canDismissQuestion == true else { return false }
        return note.dismissFeedback(shown)
    }

    mutating func displayBar(nowNs: UInt64) -> BarState {
        var current = note.shown(activityBar, nowNs: nowNs)
        let quiet = idleForReadout
        let failed = PillTone.failedAgents(panel)
        if let failure {
            let resting = current.kind == .idle && current.isEmptyRest
            if quiet, nowNs < failure.untilNs, current == failure.message || resting,
               PillTone.of(failure.message, failedAgents: failed) == .problem {
                return failure.message
            }
            dismissFailure()
            current = note.shown(activityBar, nowNs: nowNs)
        }
        // Use the existing receipt gate to exclude questions, countdowns, connection
        // notices and any decision. Never synthesize a reason from a title or step.
        if quiet, PillTone.of(current, failedAgents: failed) == .problem,
           PanelReadout(current, tone: .problem)?.isReceipt == true {
            failure = (current, nowNs &+ 30_000_000_000)
        }
        return current
    }

    @discardableResult
    mutating func dismissFailure(for message: ShellMsg? = nil) -> Bool {
        guard let failure else { return false }
        if let message {
            switch message {
            case .userDismiss, .userTask, .userTyped, .uiStop, .hotkey,
                 .uiIntent(.panelTyping, _): break
            default: return false
            }
        }
        self.failure = nil
        if bar == failure.message { bar = BarState(kind: .idle, text: "") }
        note.dismissFeedback(failure.message)
        return true
    }
}

extension BarState {
    var confirmingAgent: String? {
        kind == .confirm ? agents.first(where: { $0.state == .confirm })?.agent : nil
    }

    /// The same, unambiguous target drives both the button label and the action.
    var pausedAgent: String? {
        guard kind == .paused, button == .resume else { return nil }
        let paused = agents.filter { $0.state == .paused }
        guard paused.count == 1, !paused[0].agent.isEmpty else { return nil }
        return paused[0].agent
    }

    var foregroundAgent: String? { borrowId == nil ? nil : pausedAgent }

    /// The core rests on an empty listening bar in hands-free mode, or on an empty idle bar.
    var isEmptyRest: Bool {
        (kind == .idle || kind == .listening) && text.isEmpty && detail == nil && button == nil && agents.isEmpty
    }
}

extension AgentState {
    /// Completed cards remain in Activity after their controls and live count go away.
    var canStop: Bool { self != .done && self != .failed }
}

/// The fade-out default for marks that fade. Badges and confirm persist until answered.
let defaultMarkTtlMs: UInt32 = 4000

/// The one TTL rule. Badges and confirm persist until answered, whatever the core sends.
/// Other marks fade after the core's `sent` ttl, else the `bar.mark_ttl_ms` setting, else 4000 ms.
/// nil: it never expires.
func markTtlMs(_ mark: Mark, sent: UInt32?, setting: UInt32?) -> UInt32? {
    switch mark {
    case .badges, .confirm:
        return nil
    case .ghostCursor, .circle, .arrowNote, .highlight, .steps, .note:
        return sent ?? setting ?? defaultMarkTtlMs
    }
}

/// How long `mark` stays when the core sends no ttl. nil: it never expires.
func defaultTtlMs(for mark: Mark, setting: UInt32? = nil) -> UInt32? {
    markTtlMs(mark, sent: nil, setting: setting)
}

func reduce(_ s: inout UIState, _ m: CoreMsg, nowNs: UInt64) {
    switch m {
    case .hello:
        s.connected = true
    case let .bar(bar):
        if bar.kind == .confirm, s.bar.kind != .confirm || s.bar.confirmingAgent != bar.confirmingAgent {
            s.barConfirmSinceNs = nowNs
        }
        s.note.barChanged(from: s.bar, to: bar, nowNs: nowNs, quietMarks: !s.waitingOnUser,
                          failedAgents: PillTone.failedAgents(s.panel))
        // Without the core's Done, only a subsequent panel update can confirm completion.
        // The current board may still describe a previous task with the same agent name.
        // The note shows Done beside the microphone for its moment; the bar itself is at rest.
        s.bar = bar.kind == .listening && PillNote.saysDone(bar) ? BarState(kind: .listening, text: "") : bar
    case let .overlayDraw(id, mark, ttlMs):
        // Each action can have a fresh id, but an agent has only one visible pointer.
        // A late clear for its old id must leave the new one in place.
        if case let .ghostCursor(agent, _, _, _, _) = mark {
            s.marks = s.marks.filter { _, live in
                guard case let .ghostCursor(other, _, _, _, _) = live.mark else { return true }
                return other != agent
            }
        }
        let setting = s.settings["bar.mark_ttl_ms"]?.intValue.map { UInt32(clamping: $0) }
        let ttl = markTtlMs(mark, sent: ttlMs, setting: setting)
        s.marks[id] = LiveMark(mark: mark, expiresAtNs: ttl.map { nowNs &+ UInt64($0) * 1_000_000 }, shownAtNs: nowNs)
    case let .overlayClear(id):
        if let id { s.marks[id] = nil } else { s.marks.removeAll() }
    case let .panel(panel):
        // Stop leaves its note in the core's idle bar. A later panel-only task has no bar
        // message to clear it. Keep it over the cancelled task's last in-flight update.
        if s.bar.kind == .idle, !s.bar.text.isEmpty, panel.agents.contains(where: { $0.state.canStop }),
           s.note.dueNs(nowNs: nowNs) == nil || s.panel?.agents.contains(where: { $0.state.canStop }) == false {
            s.bar = BarState(kind: .idle, text: "")
        }
        let before = s.activityBar
        s.panel = panel
        if s.bar.isEmptyRest {
            let after = s.activityBar
            if !after.isEmptyRest, !s.note.matchesWaiting(after),
               before.isEmptyRest || s.note.matchesWaiting(before) {
                s.note = PillNote()
            } else if after.isEmptyRest, !before.isEmptyRest, s.note.dueNs(nowNs: nowNs) == nil,
                      before.agents.allSatisfy({ $0.state == .working }) {
                // A CLI job may only produce panel updates. Preserve its label on completion.
                s.note.barChanged(from: before, to: after, nowNs: nowNs, quietMarks: !s.waitingOnUser,
                                  failedAgents: PillTone.failedAgents(panel))
            }
        }
        s.note.reconcile(panel)
    case let .settings(settings):
        s.settings = flattenSettings(settings)
    case let .latency(rows):
        s.latency = rows
    case let .consentRequest(text):
        s.consent = text
    case let .modelsReport(report):
        // Answers can arrive out of order: an older one never replaces a newer one.
        if (s.models?.id ?? 0) <= report.id { s.models = report }
    case .speak, .ocrRequest, .sttFinalize, .sttEngine, .doctor:
        break  // side effects only; AppController handles them
    }
    switch m {
    case .panel, .bar:
        let active = s.panel?.agents.contains { $0.state.canStop } == true
            || s.bar.button == .stop || [.thinking, .acting, .agents, .confirm, .paused].contains(s.bar.kind)
        s.workStartedNs = active ? (s.workStartedNs ?? nowNs) : nil
    default: break
    }
}

/// The core went away: nothing it drew is current any more.
func disconnected(_ s: inout UIState) {
    s.dismissFailure()
    s.workStartedNs = nil
    s.connected = false
    s.marks.removeAll()
    s.panel = nil
    s.note = PillNote()
    s.bar = BarState(kind: .idle, text: "")
}

/// A confirm mark's countdown, from its own `countdown_ms` and its last show.
func countdown(of live: LiveMark) -> Countdown? {
    guard case let .confirm(_, _, _, _, countdownMs) = live.mark else { return nil }
    return Countdown(totalMs: countdownMs, startNs: live.shownAtNs)
}

/// Each agent's latest confirm mark. File saves have only a bar, so the panel needs its deadline too.
func confirmCountdowns(_ s: UIState) -> [String: Countdown] {
    var out: [String: Countdown] = [:]
    for live in s.marks.values {
        guard case let .confirm(agent, _, _, _, _) = live.mark, let c = countdown(of: live) else { continue }
        if let had = out[agent], had.startNs >= c.startNs { continue }
        out[agent] = c
    }
    if let agent = s.bar.confirmingAgent, let ms = s.bar.countdownMs, out[agent] == nil {
        out[agent] = Countdown(totalMs: ms, startNs: s.barConfirmSinceNs)
    }
    return out
}

/// Only an unscoped bar may use the newest mark from any agent.
func barCountdown(_ s: UIState) -> Countdown? {
    guard s.bar.kind == .confirm else { return nil }
    let all = confirmCountdowns(s)
    if let agent = s.bar.confirmingAgent {
        if let c = all[agent] { return c }
    } else if let newest = all.values.max(by: { $0.startNs < $1.startNs }) { return newest }
    return Countdown(totalMs: s.bar.countdownMs ?? 3000, startNs: s.barConfirmSinceNs)
}

/// Drops every mark whose time is up.
func expire(_ s: inout UIState, nowNs: UInt64) {
    s.marks = s.marks.filter { _, live in
        guard let at = live.expiresAtNs else { return true }
        return at > nowNs
    }
}

/// When the next mark fades, so the app can schedule one timer instead of polling.
func nextExpiry(_ s: UIState) -> UInt64? {
    s.marks.values.compactMap(\.expiresAtNs).min()
}

/// Flattens a nested settings object to dotted leaf keys. Arrays are leaves (`safety.blackout`), and so
/// is an empty object, so it isn't lost.
func flattenSettings(_ value: JSONValue, prefix: String = "") -> [String: JSONValue] {
    guard case let .object(fields) = value, !(fields.isEmpty && !prefix.isEmpty) else {
        return prefix.isEmpty ? [:] : [prefix: value]
    }
    var out: [String: JSONValue] = [:]
    for (key, child) in fields {
        let path = prefix.isEmpty ? key : "\(prefix).\(key)"
        out.merge(flattenSettings(child, prefix: path)) { _, new in new }
    }
    return out
}
