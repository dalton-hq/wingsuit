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

    /// The fraction left at `nowNs`, 1 → 0.
    func remaining(atNs nowNs: UInt64) -> Double {
        guard totalMs > 0 else { return 0 }
        let elapsedMs = nowNs > startNs ? Double(nowNs - startNs) / 1_000_000 : 0
        return max(0, 1 - elapsedMs / Double(totalMs))
    }
}

struct UIState {
    var bar = BarState(kind: .idle, text: "")
    var marks: [UInt64: LiveMark] = [:]
    var panel: PanelState?
    var connected = false
    /// The core's config, flattened to dotted keys (`safety.countdown_ms`), from `settings.snapshot`.
    var settings: [String: JSONValue] = [:]
    /// The latest `latency.update` rows, for Settings › Latency.
    var latency: [LatencyRow] = []
    /// The text of a pending `consent.request`, until the user answers.
    var consent: String?
    /// When the bar last turned into a confirm: its countdown's start when no confirm mark is drawn.
    var barConfirmSinceNs: UInt64 = 0
}

/// The fade-out default for marks that fade. Badges, confirm and stuck persist until answered.
let defaultMarkTtlMs: UInt32 = 4000

/// The one TTL rule. Badges, confirm and stuck persist until answered, whatever the core sends.
/// Other marks fade after the core's `sent` ttl, else the `bar.mark_ttl_ms` setting, else 4000 ms.
/// nil: it never expires.
func markTtlMs(_ mark: Mark, sent: UInt32?, setting: UInt32?) -> UInt32? {
    switch mark {
    case .badges, .confirm, .stuck:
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
        if bar.kind == .confirm && s.bar.kind != .confirm { s.barConfirmSinceNs = nowNs }
        s.bar = bar
    case let .overlayDraw(id, mark, ttlMs):
        let setting = s.settings["bar.mark_ttl_ms"]?.intValue.map { UInt32(clamping: $0) }
        let ttl = markTtlMs(mark, sent: ttlMs, setting: setting)
        s.marks[id] = LiveMark(mark: mark, expiresAtNs: ttl.map { nowNs &+ UInt64($0) * 1_000_000 }, shownAtNs: nowNs)
    case let .overlayClear(id):
        if let id { s.marks[id] = nil } else { s.marks.removeAll() }
    case let .panel(panel):
        s.panel = panel
    case let .settings(settings):
        s.settings = flattenSettings(settings)
    case let .latency(rows):
        s.latency = rows
    case let .consentRequest(text):
        s.consent = text
    case .speak, .ocrRequest, .sttFinalize, .sttEngine, .doctor:
        break  // side effects only; AppController handles them
    }
}

/// The core went away: nothing it drew is current any more.
func disconnected(_ s: inout UIState) {
    s.connected = false
    s.marks.removeAll()
    s.bar = BarState(kind: .idle, text: "")
}

/// A confirm mark's countdown, from its own `countdown_ms` and its last show.
func countdown(of live: LiveMark) -> Countdown? {
    guard case let .confirm(_, _, _, _, countdownMs) = live.mark else { return nil }
    return Countdown(totalMs: countdownMs, startNs: live.shownAtNs)
}

/// Each confirming agent's countdown (its most recently shown confirm mark), for the panel and the bar.
func confirmCountdowns(_ s: UIState) -> [String: Countdown] {
    var out: [String: Countdown] = [:]
    for live in s.marks.values {
        guard case let .confirm(agent, _, _, _, _) = live.mark, let c = countdown(of: live) else { continue }
        if let had = out[agent], had.startNs >= c.startNs { continue }
        out[agent] = c
    }
    return out
}

/// The bar's countdown: the confirming agent's mark, else the newest confirm mark, else from when the
/// bar turned into a confirm. Keyed on the mark's show, never the bar's text. nil unless confirming.
func barCountdown(_ s: UIState) -> Countdown? {
    guard s.bar.kind == .confirm else { return nil }
    let all = confirmCountdowns(s)
    if let agent = s.bar.agents.first(where: { $0.state == .confirm })?.agent, let c = all[agent] { return c }
    if let newest = all.values.max(by: { $0.startNs < $1.startNs }) { return newest }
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
