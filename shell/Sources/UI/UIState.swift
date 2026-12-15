import Foundation

// The UI state is a pure reducer over core messages: (state, message) -> state.
// Everything the bar, overlay, panel and settings draw comes from here, so it is testable without drawing.

/// A mark on screen and when it fades. `expiresAtNs == nil` means it stays until cleared or answered.
struct LiveMark: Equatable {
    var mark: Mark
    var expiresAtNs: UInt64?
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
}

/// The fade-out default for marks that fade. Badges, confirm and stuck persist until answered.
let defaultMarkTtlMs: UInt32 = 4000

/// How long `mark` stays when the core sends no ttl. nil: it never expires.
func defaultTtlMs(for mark: Mark, setting: UInt32? = nil) -> UInt32? {
    switch mark {
    case .badges, .confirm, .stuck:
        return nil
    case .ghostCursor, .circle, .arrowNote, .highlight, .steps, .note:
        return setting ?? defaultMarkTtlMs
    }
}

func reduce(_ s: inout UIState, _ m: CoreMsg, nowNs: UInt64) {
    switch m {
    case .hello:
        s.connected = true
    case let .bar(bar):
        s.bar = bar
    case let .overlayDraw(id, mark, ttlMs):
        let setting = s.settings["bar.mark_ttl_ms"]?.intValue.map { UInt32(clamping: $0) }
        let ttl: UInt32?
        switch mark {
        case .badges, .confirm, .stuck: ttl = nil  // persist until answered, whatever the core says
        default: ttl = ttlMs ?? defaultTtlMs(for: mark, setting: setting)
        }
        s.marks[id] = LiveMark(mark: mark, expiresAtNs: ttl.map { nowNs &+ UInt64($0) * 1_000_000 })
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
    case .speak, .ocrRequest, .sttFinalize, .doctor:
        break  // side effects only; AppController handles them
    }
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

/// Flattens a nested settings object to dotted leaf keys. Arrays are leaves (`safety.blackout`).
func flattenSettings(_ value: JSONValue, prefix: String = "") -> [String: JSONValue] {
    guard case let .object(fields) = value else {
        return prefix.isEmpty ? [:] : [prefix: value]
    }
    var out: [String: JSONValue] = [:]
    for (key, child) in fields {
        let path = prefix.isEmpty ? key : "\(prefix).\(key)"
        out.merge(flattenSettings(child, prefix: path)) { _, new in new }
    }
    return out
}
