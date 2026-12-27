import SwiftUI

// The agents panel (PDF page 4). Clicking the bar opens it: everything Wingsuit is doing, in one place.
// Each agent shows its steps and can be stopped alone; questions can be answered here or out loud;
// Requests from the Ask field retain task intent even when the wording is unfamiliar.

// MARK: - Pure pieces

enum PanelText {
    static let youSaid = "You said"
    static let stopAll = "Stop all"
    static let jump = "Jump to window"
    static let stop = "Stop"
    static let pause = "Pause"
    static let resume = "Resume"
    /// `changesTask`: text typed now joins the user's running task instead of queuing as another.
    static func prompt(active: Bool, readout: PanelReadout?, changesTask: Bool = false) -> String {
        if readout?.asksForReply == true { return "Type your reply…" }
        if readout?.problem == true { return "Try another approach…" }
        if changesTask { return "Change this task…" }
        return active ? "Add another task…" : "Ask Wingsuit…"
    }

    static func elapsed(since start: UInt64, now: UInt64) -> String {
        let total = now > start ? (now - start) / 1_000_000_000 : 0
        func padded(_ value: UInt64) -> String { value < 10 ? "0\(value)" : "\(value)" }
        let minutes = total / 60
        let time = minutes < 60 ? "\(minutes)" : "\(minutes / 60):\(padded(minutes % 60))"
        return "\(time):\(padded(total % 60))"
    }

    static func agentsChip(_ n: Int) -> String { n == 1 ? "1 agent" : "\(n) agents" }
    static func agentName(_ agent: String) -> String { "Agent \(agent)" }

    static func goal(_ card: AgentCard) -> String? {
        guard card.state.canStop, let goal = card.goal else { return nil }
        let line = goal.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        return line.isEmpty ? nil : line
    }

    /// History may end with a spinner from before the agent paused or asked a question.
    /// Keep completed steps, but only show live indicators for the current activity.
    static func steps(_ card: AgentCard) -> [StepLine] {
        var rows: [StepLine] = []
        for (index, step) in card.steps.enumerated() {
            guard !step.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { continue }
            let current = index == card.steps.count - 1
            switch step.status {
            case .done: break
            case .failed:
                // Separate attempts may have the same privacy-filtered description.
                if rows.last == step { continue }
            case .active: guard current && card.state == .working else { continue }
            case .countdown: guard current && card.state == .confirm else { continue }
            case .question: guard current && card.state == .waiting && card.question == nil else { continue }
            }
            rows.append(step)
        }
        return rows
    }

    /// Some privacy-filtered cards intentionally have no current step. A colored dot alone
    /// cannot tell the user what an agent is doing or why it stopped.
    static func stateLine(_ card: AgentCard) -> String? {
        stateLine(card, last: steps(card).last?.status)
    }

    private static func stateLine(_ card: AgentCard, last: StepStatus?) -> String? {
        switch card.state {
        case .working: return last == .active ? nil : "Working"
        case .waiting: return last == .question || card.question != nil ? nil : "Waiting for you"
        case .paused: return "Paused"
        case .confirm: return last == .countdown ? nil : "Confirming"
        case .done: return last == .done ? nil : "Finished"
        case .failed: return last == .failed ? nil : "Couldn’t finish"
        }
    }

    struct CardLines {
        var steps: [StepLine]
        var state: String?
        var question: String?
        var compactFailure = false
    }

    /// A visible message may already explain this card. Keep useful history,
    /// question options and all controls independent of the text we fold.
    static func lines(_ card: AgentCard, visible: PanelReadout?, onlyCard: Bool) -> CardLines {
        let history = steps(card)
        var lines = CardLines(steps: history, state: stateLine(card, last: history.last?.status),
                              question: card.state == .waiting ? card.question?.text : nil)
        guard let visible, visible.agent == card.agent || (onlyCard && visible.unscoped) else { return lines }
        if card.state == .failed, visible.problem, visible.isReceipt {
            // A completed action separates an older failure from the current one.
            let start = history.lastIndex(where: { $0.status == .done }).map { $0 + 1 } ?? 0
            let current = history[start...].filter { step in
                step.text != visible.text && step.text != visible.detail
                    && step.text != "Couldn’t finish this step" && step.text != "Couldn’t finish"
            }
            lines.steps = Array(history[..<start]) + current
            lines.state = nil
            lines.compactFailure = current.isEmpty
        } else if card.state == .waiting, visible.asksForReply {
            lines.steps.removeAll { step in
                step.status == .question && (step.text == visible.text || step.text == "Waiting for you")
            }
            lines.state = nil
            if lines.question == visible.text { lines.question = nil }
        }
        return lines
    }

    /// The muted tail after a step's text: a countdown can still be stopped by voice.
    static func stepTail(_ status: StepStatus) -> String? {
        status == .countdown ? "· say stop to cancel" : nil
    }
}

/// The complete current pill message. Never copy a transcript, window title or a previous request
/// into activity. A short result and a question use the same waiting bar on the wire.
struct PanelReadout: Equatable {
    let text: String
    /// Permission notices offer a direct route to the affected row.
    let permission: SetupItem?
    let detail: String?
    let agent: String?
    let unscoped: Bool
    let confirmingAgent: String?
    let foregroundAgent: String?
    let canStop: Bool
    let asksForReply: Bool
    let canDismissQuestion: Bool

    let problem: Bool
    let projectsCards: Bool
    let isReceipt: Bool

    /// Turn a visible bar message into panel text and an optional permission link.
    init?(_ bar: BarState, tone: PillTone = .normal, projectsCards: Bool = false, idle: Bool = false) {
        guard bar.kind != .listening, !bar.text.isEmpty else { return nil }
        permission = SetupActions.permission(for: bar)
        text = bar.text
        self.projectsCards = projectsCards
        problem = tone == .problem || PillTone.of(bar, failedAgents: []) == .problem
        detail = bar.detail.flatMap { $0.isEmpty ? nil : $0 }
        agent = bar.agents.count == 1 ? bar.agents.first?.agent : nil
        unscoped = bar.agents.isEmpty
        confirmingAgent = bar.confirmingAgent
        foregroundAgent = bar.foregroundAgent
        canStop = bar.button == .stop || [.thinking, .acting, .agents, .confirm, .paused].contains(bar.kind)
        // Only legacy bars need the punctuation heuristic. A clarification may
        // be an imperative, and a quoted question may be the requested answer.
        let asks = bar.feedback.map { $0 == .question }
            ?? bar.text.trimmingCharacters(in: .whitespacesAndNewlines).hasSuffix("?")
        asksForReply = bar.kind == .waiting && asks
        let passive = bar.kind == .waiting && !projectsCards && !canStop
            && bar.button == nil && bar.borrowId == nil && bar.countdownMs == nil && !ConnectionNotice.isNotice(bar)
        isReceipt = passive && !asksForReply
        canDismissQuestion = idle && passive && asksForReply && bar.agents.count <= 1
            && bar.agents.allSatisfy { $0.state == .waiting }
    }

    /// Only a successful result can outlast the pill while the panel stays open.
    /// Failure details follow the same deadline and dismissal as the pill.
    static func displayed(_ incoming: Self?, previous: Self?, restingOpen: Bool) -> Self? {
        guard incoming == nil, restingOpen, previous?.isReceipt == true,
              previous?.problem == false else { return incoming }
        return previous
    }

    var receiptText: String? {
        guard isReceipt else { return nil }
        return [text, detail].compactMap { $0 }.joined(separator: "\n")
    }

    struct Receipt: Hashable {
        let text: String
        let problem: Bool

        func copyLabel(copied: Bool) -> String {
            if problem { return copied ? "Details copied" : "Copy details" }
            return copied ? "Result copied" : "Copy result"
        }
    }

    var receipt: Receipt? { receiptText.map { Receipt(text: $0, problem: problem) } }

    /// Only fold a verbatim duplicate. An answer, warning, detail or approval must
    /// always be visible, even if the user has hidden individual steps.
    func duplicates(_ panel: PanelState?) -> Bool {
        guard !problem, detail == nil, confirmingAgent == nil, foregroundAgent == nil,
              let cards = panel?.agents, !cards.isEmpty else { return false }
        if projectsCards { return true }
        guard let card = cards.first(where: { $0.agent == agent }) else { return false }
        if card.state == .waiting, card.question?.text == text { return true }
        return card.state == .working && PanelText.steps(card).last?.text == text
    }
}

/// What the panel's readout is, shown as one symbol on its first line (no coloured side bar).
enum Callout: Equatable {
    case result, question, warning, working, note

    static let size: CGFloat = 13
    static let gap: CGFloat = 7

    static func of(_ r: PanelReadout) -> Callout {
        if r.problem || r.confirmingAgent != nil { return .warning }
        if r.asksForReply { return .question }
        if r.isReceipt { return .result }
        return r.canStop ? .working : .note
    }

    /// nil: a spinner, while an agent works.
    var symbol: String? {
        switch self {
        case .result: return "checkmark.circle.fill"
        case .question: return "questionmark.circle.fill"
        case .warning: return "exclamationmark.triangle.fill"
        case .working: return nil
        case .note: return "info.circle.fill"
        }
    }

    func ink(agent: String?) -> Color {
        switch self {
        case .warning: return Theme.amberInk
        case .question, .working: return agent.map { AgentColor.forAgent($0).ink } ?? Theme.accentInk
        case .result, .note: return Theme.accentInk
        }
    }
}

enum PanelActions {
    static func stop(agent: String, tNs: UInt64) -> ShellMsg { .uiStop(agent: agent, tNs: tNs) }
    static func stopAll(tNs: UInt64) -> ShellMsg { .uiStop(agent: nil, tNs: tNs) }

    /// Only an agent at work can be paused. One that waits for the user is already still.
    static func pause(_ card: AgentCard) -> ShellMsg? {
        guard card.state == .working, let seat = card.seat else { return nil }
        return .uiPause(agent: card.agent, seat: seat)
    }

    static func resume(_ card: AgentCard, readout: PanelReadout? = nil) -> ShellMsg? {
        guard card.state == .paused, card.agent != readout?.foregroundAgent else { return nil }
        return .uiResume(agent: card.agent, pausedOnly: true)
    }

    /// Option `index` (0-based) of the card's open question. Choices are numbered from 1, as spoken.
    static func answer(_ card: AgentCard, option index: Int) -> ShellMsg? {
        guard card.state == .waiting, let q = card.question, q.options.indices.contains(index) else { return nil }
        return .uiAnswer(agent: card.agent, question: q.id, choice: UInt32(index + 1))
    }

    /// Keep the legacy typed channel distinct from the explicit Ask field.
    static func typed(_ text: String, tNs: UInt64, asTask: Bool = false) -> ShellMsg? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty else { return nil }
        return asTask ? .userTask(text: t, tNs: tNs) : .userTyped(text: t, tNs: tNs)
    }

    /// A disconnected core does not own the draft. Keep the user's text for a deliberate retry.
    static func submit(_ draft: String, tNs: UInt64, deliver: (ShellMsg) -> Bool) -> String {
        guard let request = typed(draft, tNs: tNs, asTask: true), deliver(request) else { return draft }
        return ""
    }

    /// The mic button works like a tap on ⌥ Space.
    static func mic(tNs: UInt64) -> ShellMsg { .hotkey(action: .toggle, tNs: tNs) }

    /// The panel opened: the user is about to ask, so the core may warm the picker up.
    static func opened(tNs: UInt64) -> ShellMsg { .uiIntent(kind: .panelOpen, tNs: tNs) }

    static func dismissed(tNs: UInt64) -> ShellMsg { .userDismiss(tNs: tNs) }

    /// A late click must never dismiss another prompt or turn into Stop.
    static func dismissQuestion(_ expected: PanelReadout, current: PanelReadout?, panel: PanelState?,
                                tNs: UInt64) -> ShellMsg? {
        guard expected.canDismissQuestion, expected == current, StatusTitle.activeAgents(panel) == 0,
              panel?.agents.contains(where: { $0.question != nil }) != true else { return nil }
        return dismissed(tNs: tNs)
    }

    /// The first key into the empty field says the same. Later keys and clearing say nothing.
    static func typing(from old: String, to new: String, tNs: UInt64) -> ShellMsg? {
        old.isEmpty && !new.isEmpty ? .uiIntent(kind: .panelTyping, tNs: tNs) : nil
    }
}

enum StepGlyph: Equatable {
    case check, spinner, countdown, hollow, cross

    init(_ status: StepStatus) {
        switch status {
        case .done: self = .check
        case .active: self = .spinner
        case .countdown: self = .countdown
        case .question: self = .hollow
        case .failed: self = .cross
        }
    }
}

// MARK: - Views

/// The glass panel's sizes (glass doc § Sizes).
enum PanelMetrics {
    static let cornerRadius: CGFloat = 16
    static let padding: CGFloat = 12
    static let fieldHeight: CGFloat = 38
    static let fieldRadius: CGFloat = 11
    static let micSize: CGFloat = 28
    static let micRadius: CGFloat = 8
    static let headerHeight: CGFloat = 26
    /// Header icon buttons: circles as tall as `SmallButton`, so one row holds one button shape.
    static let iconButton: CGFloat = 24
    static let iconRadius: CGFloat = iconButton / 2
    /// An agent card's hanging indent. The initial and every step glyph sit in a column as wide as
    /// the initial; the app name, title, steps and options all start at `textIndent`.
    static let textIndent: CGFloat = 24
    static let glyphColumn: CGFloat = 16
    static let glyphGap: CGFloat = textIndent - glyphColumn
    /// The app name is a hover button: its inset plus this gap put its words on the indent.
    static let nameInset: CGFloat = 5
    static let nameGap: CGFloat = textIndent - glyphColumn - nameInset
    /// Everything but the activity: padding, header, input row, hints and a footer line. The
    /// activity scrolls in what is left under a cap.
    static let chrome: CGFloat = 150
    /// The activity never shrinks below this, however small the screen.
    static let minActivity: CGFloat = 80
    /// Room in the panel's window for its shadow (blur 50, y 18).
    static let windowMargin: CGFloat = 40
}

extension PanelText {
    /// "· ready", or the running agents.
    static func status(agents n: Int) -> String { n > 0 ? "· \(agentsChip(n))" : "· ready" }
    static func headerStatus(_ link: String?, agents n: Int, readout: PanelReadout?) -> String {
        let label = link ?? status(agents: n)
        guard n == 0, label == status(agents: 0), let readout else { return label }
        if readout.problem { return "· needs attention" }
        if readout.asksForReply { return "· waiting" }
        return readout.canStop ? "· working" : label
    }
    static let hints: [(key: String, word: String)] = [("⌥ Space", "talk"), ("Esc Esc", "stop all")]
}

/// Keep the current agent message and its available actions together.
struct PanelView: View {
    var panel: PanelState?
    /// Each confirming agent's countdown (`confirmCountdowns`): the ring uses the mark's countdown_ms.
    var countdowns: [String: Countdown] = [:]
    var send: (ShellMsg) -> Void = { _ in }
    var sendTyped: ((ShellMsg) -> Bool)? = nil
    /// Brings an agent's window forward (the user clicked "Jump to window").
    var jump: (WindowRef) -> Void = { _ in }
    /// The gear reopens Settings and a warning selects Privacy.
    var openSettings: (SettingsSection?) -> Void = { _ in }
    var dismissQuestion: (PanelReadout) -> Void = { _ in }
    /// The tallest the panel may be (the screen's room); the activity scrolls past it. nil: no cap.
    var maxHeight: CGFloat? = nil
    /// The header's status (`LinkWatch.panelStatus`); nil reads only the agents.
    var status: String? = nil
    var readout: PanelReadout? = nil
    var workStartedNs: UInt64? = nil
    var jumpProblem: WindowRef? = nil
    var relayout: () -> Void = {}
    var draftChanged: (Bool) -> Void = { _ in }
    /// Activity (the list button) shows or hides what was said and the agents.
    @State var showActivity = true

    static let width: CGFloat = 360

    private var running: Bool { StatusTitle.activeAgents(panel) > 0 || readout?.canStop == true }
    private var hasActivity: Bool {
        panel?.agents.isEmpty == false || panel?.youSaid.isEmpty == false
    }
    private var compactGoals: [AgentCard] {
        guard !showActivity else { return [] }
        return panel?.agents.filter { PanelText.goal($0) != nil } ?? []
    }
    private var visibleReadout: PanelReadout? {
        if showActivity, readout?.duplicates(panel) == true { return nil }
        return readout
    }

    /// Show the relevant fix next to a permission warning.
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header.padding(.horizontal, 4).padding(.top, 2).padding(.bottom, 10)
            if (showActivity && hasActivity) || !compactGoals.isEmpty || visibleReadout != nil {
                if let maxHeight {
                    ScrollView {
                        VStack(alignment: .leading, spacing: 0) { activity }
                    }
                    .scrollIndicators(.automatic)
                    .frame(maxHeight: max(PanelMetrics.minActivity, maxHeight - PanelMetrics.chrome))
                } else {
                    activity
                }
            }
            InputRow(send: send, sendTyped: sendTyped,
                     prompt: PanelText.prompt(active: running, readout: readout, changesTask: panel?.changesTask == true),
                     draftChanged: draftChanged)
            hints.padding(.horizontal, 4).padding(.top, 8)
            if let footer = panel?.footer, !footer.isEmpty {
                Text(footer).font(.system(size: 11)).foregroundStyle(Theme.secondary).lineLimit(2)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 4).padding(.top, 6)
            }
        }
        .padding(PanelMetrics.padding)
        .frame(width: PanelView.width, alignment: .leading)
        .glass(cornerRadius: PanelMetrics.cornerRadius)
        .onChange(of: showActivity) { relayout() }
    }

    @ViewBuilder private var activity: some View {
        ForEach(compactGoals, id: \.agent) { card in
            if let goal = PanelText.goal(card) {
                HStack(spacing: PanelMetrics.glyphGap) {
                    AgentInitial(dot: AgentDot(agent: card.agent, state: card.state))
                    GoalLine(text: goal)
                }
                .padding(.horizontal, 4).padding(.bottom, 8)
            }
        }
        if let readout = visibleReadout {
            let kind = Callout.of(readout)
            VStack(alignment: .leading, spacing: 4) {
                if let agent = readout.agent, (panel?.agents.count ?? 0) > 1 {
                    Text(PanelText.agentName(agent)).font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(AgentColor.forAgent(agent).ink)
                        .padding(.leading, Callout.size + Callout.gap)
                }
                HStack(alignment: .firstTextBaseline, spacing: Callout.gap) {
                    calloutGlyph(kind, ink: kind.ink(agent: readout.agent))
                    VStack(alignment: .leading, spacing: 4) {
                        ConfirmationLine(title: readout.text,
                                         countdown: readout.confirmingAgent.flatMap { countdowns[$0] })
                            .font(.system(size: 13, weight: .medium)).foregroundStyle(Theme.text)
                        if let detail = readout.detail {
                            Text(detail).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                        }
                        // Keep the fix reachable when the panel covers the compact bar.
                        if readout.permission != nil {
                            Button(ToastAction.fixIt(.privacy).title) { openSettings(.privacy) }
                                .buttonStyle(.link).font(.system(size: 12, weight: .medium))
                        }
                    }
                }
            }
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 4).padding(.top, 2).padding(.bottom, 12)
        }
        if showActivity { cards }
    }

    @ViewBuilder private var cards: some View {
        if let panel, !panel.youSaid.isEmpty {
            Text(PanelText.youSaid)
                .font(.system(size: Ramp.caption, weight: .semibold)).foregroundStyle(Theme.secondary)
                .padding(.horizontal, 4).padding(.bottom, 3)
            Text(panel.youSaid).font(.system(size: 13)).foregroundStyle(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 4).padding(.bottom, 10)
        }
        if let agents = panel?.agents, !agents.isEmpty {
            VStack(spacing: 8) {
                ForEach(agents, id: \.agent) { card in
                    let lines = PanelText.lines(card, visible: visibleReadout, onlyCard: agents.count == 1)
                    AgentCardView(card: card, lines: lines, countdown: countdowns[card.agent], send: send, jump: jump,
                                  jumpFailed: jumpProblem != nil && jumpProblem == card.win, readout: readout,
                                  relayout: relayout)
                }
            }
            .padding(.bottom, 10)
        }
    }

    /// The readout's symbol, centred on the first line's capitals.
    private func calloutGlyph(_ kind: Callout, ink: Color) -> some View {
        Group {
            if let symbol = kind.symbol {
                Image(systemName: symbol).font(.system(size: Callout.size, weight: .medium)).foregroundStyle(ink)
            } else {
                Spinner(ink: ink).frame(width: 10, height: 10)
            }
        }
        .frame(width: Callout.size, height: Callout.size)
        .alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 4.5 }
        .accessibilityHidden(true)
    }

    /// Offer general settings access even when no permission is missing.
    private var header: some View {
        let n = StatusTitle.activeAgents(panel)
        return HStack(spacing: 8) {
            GlideMark().frame(width: 16, height: 16)
            Text("Wingsuit").font(.system(size: 13, weight: .semibold)).tracking(0.1).foregroundStyle(Theme.text)
            Text(PanelText.headerStatus(status, agents: n, readout: readout))
                .font(.system(size: Ramp.caption)).foregroundStyle(readout?.problem == true ? Theme.amberInk : Theme.secondary)
                .lineLimit(1)
                .padding(.leading, -2)
            Spacer(minLength: 6)
            if let receipt = readout?.receipt {
                CopyReceipt(receipt: receipt).id(receipt)
            }
            if running {
                SmallButton(title: PanelText.stopAll) { send(PanelActions.stopAll(tNs: nowNs())) }
            } else if let readout, readout.canDismissQuestion {
                SmallButton(title: "Dismiss") { dismissQuestion(readout) }
                    .keyboardShortcut(.cancelAction)
                    .accessibilityLabel("Dismiss question")
                    .accessibilityHint("Leaves Ask open for another request.")
                    .help("Dismiss question (Esc)")
            }
            if hasActivity {
                iconButton("list.bullet", label: showActivity ? "Hide steps" : "Show steps", on: showActivity) {
                    showActivity.toggle()
                }
            }
            // A gear click leaves the choice of page to Settings.
            iconButton("gearshape", label: "Settings", on: false, action: { openSettings(nil) })
        }
        .frame(height: PanelMetrics.headerHeight)
    }

    private func iconButton(_ symbol: String, label: String, on: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            // On reads as an accent glyph, the way a toolbar toggle does, not a stuck hover.
            Image(systemName: symbol).font(.system(size: 12, weight: .medium))
                .foregroundStyle(on ? Theme.accentInk : Theme.secondary)
                .frame(width: PanelMetrics.iconButton, height: PanelMetrics.iconButton)
        }
        .buttonStyle(HoverButtonStyle(radius: PanelMetrics.iconRadius))
        .accessibilityAddTraits(on ? .isSelected : [])
        .accessibilityLabel(label)
        .help(label)
    }

    private var hints: some View {
        HStack(spacing: 12) {
            let keys = running ? PanelText.hints : [PanelText.hints[0], (key: "↩", word: "send")]
            ForEach(keys, id: \.key) { hint in
                HStack(spacing: 4) {
                    Kbd(text: hint.key)
                    Text(hint.word)
                }
            }
            Spacer(minLength: 4)
            if running, let origin = workStartedNs {
                TimelineView(.periodic(from: .now, by: 1)) { _ in
                    let elapsed = PanelText.elapsed(since: origin, now: nowNs())
                    Text(verbatim: elapsed).monospacedDigit()
                        .accessibilityLabel("Elapsed time \(elapsed)")
                }
            }
        }
        .font(.system(size: 11))
        .foregroundStyle(Theme.secondary)
    }
}

/// Only an explicit click puts a result on the system clipboard.
private struct CopyReceipt: View {
    let receipt: PanelReadout.Receipt
    @State private var copied = false

    var body: some View {
        Button {
            let board = NSPasteboard.general
            board.clearContents()
            copied = board.setString(receipt.text, forType: .string)
        } label: {
            Image(systemName: copied ? "checkmark" : "doc.on.doc")
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(copied ? Theme.accentInk : Theme.secondary)
                .frame(width: PanelMetrics.iconButton, height: PanelMetrics.iconButton)
        }
        .buttonStyle(HoverButtonStyle(radius: PanelMetrics.iconRadius))
        .accessibilityLabel(receipt.copyLabel(copied: copied))
        .help(receipt.copyLabel(copied: copied))
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .milliseconds(1400))
            if !Task.isCancelled { copied = false }
        }
    }
}

/// A key chip: `⌥ Space`.
struct Kbd: View {
    var text: String

    var body: some View {
        Text(text).font(.system(size: Ramp.caption)).foregroundStyle(Theme.kbdText)
            .padding(.horizontal, 5).padding(.vertical, 1)
            .background(RoundedRectangle(cornerRadius: 4).fill(Theme.kbdFill))
    }
}

/// A small word button on the glass: field fill, hover fill on top.
struct SmallButton: View {
    var title: String
    var height: CGFloat = 24
    var action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(title).font(.system(size: Ramp.footnote, weight: .medium)).foregroundStyle(Theme.text).fixedSize()
                .padding(.horizontal, 9).frame(height: height)
                .background(Capsule().fill(Theme.fieldFill))
                .overlay(Capsule().strokeBorder(Theme.fieldBorder, lineWidth: 1))
        }
        .buttonStyle(HoverButtonStyle(radius: height / 2))
    }
}

private struct GoalLine: View {
    let text: String

    var body: some View {
        Text(verbatim: text)
            .font(.system(size: Ramp.body, weight: .semibold)).foregroundStyle(Theme.text)
            .lineLimit(1).truncationMode(.tail)
            .accessibilityLabel("Goal, \(text)")
    }
}

struct AgentCardView: View {
    var card: AgentCard
    var lines: PanelText.CardLines
    var countdown: Countdown? = nil
    var send: (ShellMsg) -> Void
    var jump: (WindowRef) -> Void
    var jumpFailed = false
    var readout: PanelReadout?
    var relayout: () -> Void = {}
    @State private var expanded = false

    var body: some View {
        let question = card.state == .waiting ? card.question : nil
        let goal = PanelText.goal(card)
        let hasBody = goal != nil || !card.title.isEmpty || !lines.steps.isEmpty
            || lines.state != nil || jumpFailed || lines.question != nil
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: PanelMetrics.nameGap) {
                AgentInitial(dot: AgentDot(agent: card.agent, state: card.state))
                if let win = card.win {
                    Button { jump(win) } label: {
                        HStack(spacing: 6) {
                            appName
                            Image(systemName: "arrow.up.right")
                                .font(.system(size: 10, weight: .semibold)).foregroundStyle(Theme.secondary)
                        }
                        .padding(.horizontal, PanelMetrics.nameInset).frame(height: 24).contentShape(Rectangle())
                    }
                    .buttonStyle(HoverButtonStyle(radius: 6))
                    .accessibilityLabel([PanelText.jump, PanelText.agentName(card.agent), card.app]
                        .filter { !$0.isEmpty }.joined(separator: ", "))
                    .help(card.app.isEmpty ? PanelText.jump : "Show \(card.app)")
                } else {
                    // AgentInitial already announces the name and current state.
                    appName.padding(.horizontal, PanelMetrics.nameInset).frame(height: 24)
                        .accessibilityHidden(card.app.isEmpty)
                }
                Spacer(minLength: 4)
                if lines.compactFailure {
                    Text("Failed").font(.system(size: 12, weight: .medium)).foregroundStyle(Theme.errorInk)
                        .accessibilityHidden(true)
                }
                if card.retryable == true && card.state == .working {
                    SmallButton(title: "Retry now") { send(.uiRetryModel(agent: card.agent)) }
                }
                // Pause and Resume share one place: a card shows at most one of them.
                if let pause = PanelActions.pause(card) {
                    SmallButton(title: PanelText.pause) { send(pause) }
                        .accessibilityLabel("Pause \(PanelText.agentName(card.agent))")
                }
                if let resume = PanelActions.resume(card, readout: readout) {
                    SmallButton(title: PanelText.resume) { send(resume) }
                        .accessibilityLabel("Resume \(PanelText.agentName(card.agent))")
                }
                if card.state.canStop {
                    SmallButton(title: PanelText.stop) { send(PanelActions.stop(agent: card.agent, tNs: nowNs())) }
                        .accessibilityLabel("Stop \(PanelText.agentName(card.agent))")
                }
            }
            .padding(.bottom, hasBody ? 8 : 0)
            if let goal {
                GoalLine(text: goal)
                    .padding(.leading, PanelMetrics.textIndent).padding(.bottom, 6)
            }
            if !card.title.isEmpty {
                Text(card.title).font(.system(size: Ramp.body, weight: .semibold)).foregroundStyle(Theme.text)
                    .padding(.leading, PanelMetrics.textIndent).padding(.bottom, 6)
            }
            VStack(alignment: .leading, spacing: 6) {
                let history = lines.steps
                let earlier = max(0, history.prefix { $0.status == .done }.count - 2)
                if earlier > 0 {
                    Button {
                        expanded.toggle()
                    } label: {
                        HStack(spacing: PanelMetrics.glyphGap) {
                            Image(systemName: expanded ? "chevron.up" : "chevron.down")
                                .font(.system(size: 9, weight: .semibold)).frame(width: PanelMetrics.glyphColumn)
                            Text(expanded ? "Hide earlier steps" : "\(earlier) earlier \(earlier == 1 ? "step" : "steps")")
                                .font(.system(size: Ramp.footnote, weight: .medium))
                        }.foregroundStyle(Theme.secondary).frame(minHeight: 18)
                    }
                    .buttonStyle(HoverButtonStyle(radius: 4))
                }
                ForEach(Array(history.enumerated().dropFirst(expanded ? 0 : earlier)), id: \.offset) { _, step in
                    StepRow(step: step, countdown: countdown, ink: AgentColor.forAgent(card.agent).ink)
                }
                if let line = lines.state {
                    if card.state == .paused {
                        HStack(spacing: PanelMetrics.glyphGap) {
                            PauseBars().frame(width: 7, height: 9).frame(width: PanelMetrics.glyphColumn)
                            Text(line).font(.system(size: 12, weight: .medium)).foregroundStyle(Theme.secondary)
                        }
                    } else {
                        Text(line).font(.system(size: 12, weight: .medium))
                            .foregroundStyle(card.state == .failed ? Theme.errorInk : Theme.secondary)
                            .padding(.leading, PanelMetrics.textIndent)
                    }
                }
                if jumpFailed {
                    Text(WindowJump.unavailable).font(.system(size: 12)).foregroundStyle(Theme.errorInk)
                        .padding(.leading, PanelMetrics.textIndent)
                }
                if let text = lines.question {
                    StepRow(step: StepLine(text: text, status: .question), ink: AgentColor.forAgent(card.agent).ink)
                }
            }
            if let q = question, !q.options.isEmpty {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 6) { options(q) }.fixedSize()
                    VStack(alignment: .leading, spacing: 6) { options(q) }
                }
                .padding(.leading, PanelMetrics.textIndent).padding(.top, 8)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: PanelMetrics.fieldRadius, style: .continuous).fill(Theme.fieldFill))
        .overlay(RoundedRectangle(cornerRadius: PanelMetrics.fieldRadius, style: .continuous)
            .strokeBorder(question != nil ? Theme.accentLine : Theme.fieldBorder, lineWidth: 1))
        .onChange(of: expanded) { relayout() }
        .onChange(of: card.win) { expanded = false }
    }

    private var appName: some View {
        Text(card.app.isEmpty ? PanelText.agentName(card.agent) : card.app)
            .font(.system(size: Ramp.body, weight: .semibold))
            .foregroundStyle(AgentColor.forAgent(card.agent).ink)
            .lineLimit(1).truncationMode(.tail)
    }

    private func options(_ q: PanelQuestion) -> some View {
        ForEach(Array(q.options.enumerated()), id: \.offset) { i, option in
            Button {
                if let msg = PanelActions.answer(card, option: i) { send(msg) }
            } label: {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Text("\(i + 1)").font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(AgentColor.forAgent(card.agent).ink)
                    Text(option).font(.system(size: 12)).foregroundStyle(Theme.text)
                        .multilineTextAlignment(.leading).fixedSize(horizontal: false, vertical: true)
                }
                .padding(.horizontal, 10).padding(.vertical, 5).frame(minHeight: 26)
                .background(RoundedRectangle(cornerRadius: 13).fill(Theme.fieldFill))
                .overlay(RoundedRectangle(cornerRadius: 13).strokeBorder(Theme.fieldBorder, lineWidth: 1))
            }
            .buttonStyle(HoverButtonStyle(radius: 13))
            .accessibilityLabel("\(i + 1), \(option)")
        }
    }
}

struct StepRow: View {
    var step: StepLine
    var countdown: Countdown? = nil
    var ink = Theme.accentInk

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: PanelMetrics.glyphGap) {
            glyph.frame(width: PanelMetrics.glyphColumn, height: 12)
                .alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 4 }
            HStack(spacing: 6) {
                ConfirmationLine(title: step.text, countdown: step.status == .countdown ? countdown : nil)
                    .font(.system(size: 12, weight: step.status == .question ? .semibold : .regular))
                    .foregroundStyle(step.status == .done ? Theme.secondary : Theme.text)
                if let tail = PanelText.stepTail(step.status) {
                    Text(tail).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                }
            }
        }
    }

    @ViewBuilder private var glyph: some View {
        switch StepGlyph(step.status) {
        case .check:
            Image(systemName: "checkmark").font(.system(size: 9.5, weight: .bold)).foregroundStyle(ink)
        case .spinner:
            Spinner(ink: ink).frame(width: 10, height: 10)
        case .countdown:
            if let countdown {
                CountdownRing(totalMs: countdown.totalMs, startNs: countdown.startNs).frame(width: 11, height: 11)
            } else {
                Circle().strokeBorder(ink, lineWidth: 1.4).frame(width: 10, height: 10)
            }
        case .hollow:
            Circle().strokeBorder(ink, lineWidth: 1.4).frame(width: 10, height: 10)
        case .cross:
            Image(systemName: "xmark").font(.system(size: 9, weight: .bold)).foregroundStyle(Theme.errorInk)
        }
    }
}

/// Keyboard and pointer submission share the same validation and event.
struct InputRow: View {
    var send: (ShellMsg) -> Void
    var sendTyped: ((ShellMsg) -> Bool)? = nil
    var prompt = "Ask Wingsuit…"
    var draftChanged: (Bool) -> Void = { _ in }
    @State private var text = ""
    @FocusState private var focused: Bool
    @Environment(\.snapshot) private var snapshot

    private func submit() {
        text = PanelActions.submit(text, tNs: nowNs()) { msg in
            if let sendTyped { return sendTyped(msg) }
            send(msg)
            return true
        }
        focused = true
    }

    var body: some View {
        HStack(spacing: 8) {
            Group {
                if snapshot {
                    Text(prompt).font(.system(size: 13)).foregroundStyle(Theme.secondary)
                } else {
                    TextField(prompt, text: $text)
                        .accessibilityLabel("Ask Wingsuit")
                        .help("Describe a task. Start with “Type” to dictate exact text.")
                        .textFieldStyle(.plain)
                        .font(.system(size: 13))
                        .foregroundStyle(Theme.text)
                        .focused($focused)
                        .onChange(of: text) { old, new in
                            if old.isEmpty != new.isEmpty { draftChanged(!new.isEmpty) }
                            if let msg = PanelActions.typing(from: old, to: new, tNs: nowNs()) { send(msg) }
                        }
                        .onSubmit(submit)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Button(action: submit) {
                    Image(systemName: "arrow.up.circle.fill")
                        .font(.system(size: 20, weight: .medium)).foregroundStyle(Theme.accentInk)
                        .frame(width: PanelMetrics.micSize, height: PanelMetrics.micSize)
                }
                .buttonStyle(HoverButtonStyle(radius: PanelMetrics.micRadius))
                .accessibilityLabel("Send request").help("Send request (Return)")
            }
            Button { send(PanelActions.mic(tNs: nowNs())) } label: {
                Image(systemName: "mic.fill").font(.system(size: 12, weight: .semibold)).foregroundStyle(Theme.onAccent)
                    .frame(width: PanelMetrics.micSize, height: PanelMetrics.micSize)
                    .background(RoundedRectangle(cornerRadius: PanelMetrics.micRadius, style: .continuous)
                        .fill(Accent.gradient))
                    .contentShape(RoundedRectangle(cornerRadius: PanelMetrics.micRadius))
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Talk").help("Talk (Option Space)")
        }
        .padding(.leading, 12)
        .padding(.trailing, 5)
        .frame(height: PanelMetrics.fieldHeight)
        .background(RoundedRectangle(cornerRadius: PanelMetrics.fieldRadius, style: .continuous).fill(Theme.fieldFill))
        .overlay(RoundedRectangle(cornerRadius: PanelMetrics.fieldRadius, style: .continuous)
            .strokeBorder(focused ? Theme.accentLine : Theme.fieldBorder, lineWidth: 1))
        .onAppear { focused = true }
    }
}

// MARK: - Snapshots (PDF page 4)

enum PanelSamples {
    static let idleReply = PanelReadout(BarState(kind: .waiting,
        text: "The meeting moved to Thursday at 10. Which note should I update?",
        detail: "1. Project schedule\n2. Weekly agenda"), idle: true)

    static let failedPanel = PanelState(youSaid: "", agents: [
        AgentCard(agent: "A", app: "Safari", win: WindowRef(pid: 412, windowId: 9001), title: "",
                  state: .failed, steps: [
                      StepLine(text: "Opened the page", status: .done),
                      StepLine(text: "Couldn’t finish this step", status: .failed),
                      StepLine(text: "Couldn’t finish this step", status: .failed),
                  ], question: nil),
    ], footer: "")
    static let issue = PanelReadout(BarState(kind: .waiting,
        text: "A pop-up is covering the page. I couldn’t verify the close button.",
        detail: "Close the pop-up and ask me to try again.", agents: [AgentDot(agent: "A", state: .failed)]))

    static let panel = PanelState(
        youSaid: "reply to Dana that I'm in and send it, then update the Q4 totals",
        agents: [
            AgentCard(agent: "A", app: "Mail", win: WindowRef(pid: 412, windowId: 9001), title: "Replying to Dana",
                      state: .confirm, steps: [
                          StepLine(text: "Opened the thread", status: .done),
                          StepLine(text: "Typed your words", status: .done),
                          StepLine(text: "Sending in 3 s", status: .countdown),
                      ], question: nil),
            AgentCard(agent: "B", app: "Sheets", win: WindowRef(pid: 530, windowId: 9107), title: "Updating Q4 totals",
                      state: .waiting, steps: [
                          StepLine(text: "Opened Q4 totals", status: .done),
                          StepLine(text: "Which column should I update?", status: .question),
                      ], question: PanelQuestion(id: 3, text: "Which column should I update?",
                                                 options: ["Revenue", "Costs"])),
        ],
        footer: "1 request queued")

    static func views() -> [(String, AnyView)] {
        let progress = PanelState(youSaid: "", agents: [
            AgentCard(agent: "A", app: "Safari", win: WindowRef(pid: 412, windowId: 9001), title: "",
                      state: .working, steps: [StepLine(text: "Opened", status: .done),
                                               StepLine(text: "Planning the next step", status: .active)], question: nil,
                      goal: "Summarize a page", seat: 1),
            AgentCard(agent: "B", app: "Notes", win: WindowRef(pid: 530, windowId: 9107), title: "",
                      state: .paused, steps: [StepLine(text: "Typed", status: .done)], question: nil,
                      goal: "Update a note"),
        ], footer: "")
        let result = PanelReadout(BarState(kind: .waiting,
            text: "I saved the revised schedule. Both source documents are unchanged."))
        return [
            ("panel-problem", AnyView(PanelView(panel: failedPanel, readout: issue).padding(48).background(SnapshotCanvas()))),
            ("panel-result", AnyView(PanelView(panel: nil, readout: result).padding(48).background(SnapshotCanvas()))),
            ("panel", AnyView(PanelView(panel: panel).padding(48).background(SnapshotCanvas()))),
            ("panel-parallel", AnyView(PanelView(panel: progress).padding(48).background(SnapshotCanvas()))),
            ("panel-reply", AnyView(PanelView(panel: nil, readout: idleReply).padding(48).background(SnapshotCanvas()))),
            ("panel-empty", AnyView(PanelView(panel: nil).padding(48).background(SnapshotCanvas()))),
            ("consent", AnyView(ConsentView(text: ConsentCopy.text).padding(40).background(SnapshotCanvas()))),
        ]
    }
}

// MARK: - Snapshots: the pill with the mic open, the toast, and cards attached to the pill

enum PillSamples {
    static let toast = ToastRules.from(bar: BarState(kind: .waiting, text: ToastRules.alwaysDown))!
    /// A small screen for the attached scenes: no menu bar or Dock, the visible frame is all of it.
    static let screen = CGRect(x: 0, y: 0, width: 980, height: 640)

    static func views() -> [(String, AnyView)] {
        [
            ("pill-mic-open", AnyView(PillView(state: BarState(kind: .idle, text: ""), micOpen: true)
                .padding(40).background(SnapshotCanvas()))),
            // Standing: the three buttons stacked, idle and with the mic open.
            ("pill-vertical", AnyView(HStack(alignment: .top, spacing: 28) {
                PillView(state: BarState(kind: .idle, text: ""), orientation: .vertical)
                PillView(state: BarState(kind: .idle, text: ""), micOpen: true, orientation: .vertical)
            }.padding(40).background(SnapshotCanvas()))),
            ("toast", AnyView(ToastView(toast: toast).padding(40).background(SnapshotCanvas()))),
            // The panel and the toast open above a pill at the bottom...
            ("attached-bottom-center", AnyView(AttachedScene(
                pill: CGRect(origin: barOrigin(corner: .bottomCenter, size: DockLayout.size, visible: screen),
                             size: DockLayout.size),
                state: BarState(kind: .idle, text: ""), panel: nil, toast: true))),
            // ...below one dragged to the top right...
            ("attached-top-right", AnyView(AttachedScene(
                pill: CGRect(origin: barOrigin(corner: .topRight, size: DockLayout.size, visible: screen),
                             size: DockLayout.size),
                state: BarState(kind: .idle, text: ""), panel: nil, toast: true))),
            // ...and to the left of one at the right edge, where neither above nor below has room.
            ("attached-left", AnyView(AttachedScene(
                pill: CGRect(x: screen.maxX - PillSnap.side - DockLayout.size.width, y: 300,
                             width: DockLayout.size.width, height: DockLayout.size.height),
                state: SnapshotSamples.bars.first { $0.state.kind == .acting }!.state,
                panel: PanelSamples.panel, toast: false))),
            // A standing pill resting in the middle of the left edge opens the panel beside it...
            ("attached-vertical", AnyView(AttachedScene(
                pill: CGRect(x: screen.minX + PillSnap.side, y: screen.midY - DockLayout.size(.vertical).height / 2,
                             width: DockLayout.size(.vertical).width, height: DockLayout.size(.vertical).height),
                state: BarState(kind: .idle, text: ""), orientation: .vertical,
                panel: PanelSamples.panel, toast: false))),
            // ...and shows its words sideways from where it stands.
            ("attached-vertical-acting", AnyView(AttachedScene(
                pill: CGRect(x: screen.minX + PillSnap.side, y: screen.midY - DockLayout.size(.vertical).height / 2,
                             width: DockLayout.size(.vertical).width, height: DockLayout.size(.vertical).height),
                state: SnapshotSamples.bars.first { $0.state.kind == .acting }!.state, orientation: .vertical,
                panel: nil, toast: true))),
        ]
    }
}

/// A small screen with the pill on it and the cards attached to it, placed by the app's own geometry
/// (`PillMorph`, `PillAttach`), so the snapshot shows where they really open.
struct AttachedScene: View {
    var pill: CGRect
    var state: BarState
    var orientation: PillOrientation = .horizontal
    var panel: PanelState?
    var toast: Bool

    var body: some View {
        let screen = PillSamples.screen
        let size = MainActor.assumeIsolated { PillMetrics.size(for: state, orientation: orientation) }
        let shown = PillMorph.frame(home: pill, size: size, visible: screen)
        let anchor = PillMorph.anchor(home: pill, visible: screen)
        let vAnchor = PillMorph.vAnchor(home: pill, visible: screen)
        var sizes: [CGSize] = []
        if toast { sizes.append(measure(ToastView(toast: PillSamples.toast))) }
        sizes.append(measure(PanelView(panel: panel)))
        let placed = PillAttach.stack(sizes, pill: shown, visible: screen)
        func tl(_ r: CGRect) -> CGRect { CGRect(x: r.minX, y: screen.maxY - r.maxY, width: r.width, height: r.height) }
        return ZStack(alignment: .topLeading) {
            SnapshotCanvas()
            if toast { ToastView(toast: PillSamples.toast).placed(in: tl(placed[0].frame)) }
            PanelView(panel: panel).placed(in: tl(placed[placed.count - 1].frame))
            PillView(state: state, orientation: orientation, width: shown.width, height: shown.height,
                     anchor: anchor, vAnchor: vAnchor).placed(in: tl(shown))
        }
        .frame(width: screen.width, height: screen.height, alignment: .topLeading)
    }

    private func measure<V: View>(_ view: V) -> CGSize {
        MainActor.assumeIsolated { NSHostingView(rootView: view.environment(\.snapshot, true)).fittingSize }
    }
}
