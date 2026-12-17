import Foundation

// What the shell knows about its core, said plainly: the panel's status reads the link, and a
// core that is down (or never came up) says so on the pill after a short grace, so a relaunch
// never flashes a warning. A version mismatch or a socket that can't work keep their own bar
// (`ConnectionNotice`); the core's own reasons (a missing driver) come as its waiting bar.

enum LinkStatus: Equatable {
    /// No connection yet since the app started.
    case starting
    case up
    /// A connection that was up dropped; the launcher retries.
    case down
    case mismatch
    case failed

    init(_ state: CoreConnection.State) {
        switch state {
        case .connected: self = .up
        case .disconnected: self = .down
        case .mismatch: self = .mismatch
        case .failed: self = .failed
        }
    }
}

struct LinkWatch: Equatable {
    /// At launch the core takes a moment to start (and the launcher waits a second before it looks).
    static let startGraceNs: UInt64 = 6_000_000_000
    /// After a drop the launcher relaunches within a couple of seconds.
    static let dropGraceNs: UInt64 = 4_000_000_000

    /// The pill's words for a core that isn't there.
    static let downBar = BarState(kind: .waiting, text: "Wingsuit's core isn't running.", detail: "Run wingsuit doctor")

    private(set) var status: LinkStatus = .starting
    /// When `status` last changed.
    private(set) var sinceNs: UInt64

    init(nowNs: UInt64) {
        sinceNs = nowNs
    }

    mutating func changed(_ state: CoreConnection.State, nowNs: UInt64) {
        let new = LinkStatus(state)
        guard new != status else { return }
        status = new
        sinceNs = nowNs
    }

    /// When a core that is away should be said to be down; nil when it is up or has its own bar.
    private var dueNs: UInt64? {
        switch status {
        case .starting: return sinceNs &+ Self.startGraceNs
        case .down: return sinceNs &+ Self.dropGraceNs
        case .up, .mismatch, .failed: return nil
        }
    }

    private func isOverdue(_ nowNs: UInt64) -> Bool {
        dueNs.map { nowNs >= $0 } ?? false
    }

    /// The pill's bar for a core that is away, past the grace. nil otherwise.
    func notice(nowNs: UInt64) -> BarState? {
        isOverdue(nowNs) ? Self.downBar : nil
    }

    /// When `notice` turns on, to render then. nil when it already has or never will.
    func noticeDueNs(nowNs: UInt64) -> UInt64? {
        guard let due = dueNs, nowNs < due else { return nil }
        return due
    }

    /// `bar`, or the notice in place of an idle pill. Whatever the core or the app said stays.
    func shown(_ bar: BarState, nowNs: UInt64) -> BarState {
        guard bar.kind == .idle, let notice = notice(nowNs: nowNs) else { return bar }
        return notice
    }

    /// The panel header's status after "Wingsuit": "· ready", the agents, or what is wrong.
    func panelStatus(agents n: Int, nowNs: UInt64) -> String {
        if isOverdue(nowNs) { return "· core not running" }
        switch status {
        case .up: return n > 0 ? "· \(PanelText.agentsChip(n))" : "· ready"
        case .starting: return "· starting"
        case .down: return "· reconnecting"
        case .mismatch: return "· needs a reinstall"
        case .failed: return "· can't connect"
        }
    }
}

/// How the pill draws a waiting bar: a question (a hollow ring) or a problem only the user can fix
/// (a filled warning dot). The words are the core's; the tone comes from what the shell knows.
enum PillTone: Equatable {
    case normal
    case problem

    /// Fix-it lines name a command ("Run wingsuit models up", "Run wingsuit doctor").
    static let fixItMarker = "Run wingsuit"

    /// `failedAgents`: the panel's agents whose state is failed.
    static func of(_ bar: BarState, failedAgents: Set<String>) -> PillTone {
        guard bar.kind == .waiting else { return .normal }
        // An explicit message kind belongs to this request. A panel update
        // from the previous request may still have the same agent name.
        if let feedback = bar.feedback {
            return feedback == .problem || bar.agents.contains(where: { $0.state == .failed }) ? .problem : .normal
        }
        if bar.text.contains(fixItMarker) || (bar.detail ?? "").contains(fixItMarker) { return .problem }
        if bar.text.hasPrefix("Blocked: ") { return .problem }
        if ConnectionNotice.isNotice(bar) { return .problem }
        if bar.agents.contains(where: { $0.state == .failed || failedAgents.contains($0.agent) }) { return .problem }
        return .normal
    }

    /// The failed agents in `panel`.
    static func failedAgents(_ panel: PanelState?) -> Set<String> {
        Set(panel?.agents.filter { $0.state == .failed }.map(\.agent) ?? [])
    }
}
