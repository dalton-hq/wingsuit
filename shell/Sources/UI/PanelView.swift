import SwiftUI

// The agents panel (PDF page 4). Clicking the bar opens it: everything Wingsuit is doing, in one place.
// Each agent shows its steps and can be stopped alone; questions can be answered here or out loud;
// typing into the box takes the same path as speech (`user.typed`).

// MARK: - Pure pieces

enum PanelText {
    static let youSaid = "YOU SAID"
    static let stopAll = "Stop all"
    static let jump = "Jump to window"
    static let stop = "Stop"
    static let placeholder = "Type, or hold ⌥ Space to talk"
    static let empty = "Nothing running. Say what you want, or type it."

    static func agentsChip(_ n: Int) -> String { n == 1 ? "1 agent" : "\(n) agents" }
    static func agentName(_ agent: String) -> String { "Agent \(agent)" }

    /// The muted tail after a step's text: a countdown can still be stopped by voice.
    static func stepTail(_ status: StepStatus) -> String? {
        status == .countdown ? "· say stop to cancel" : nil
    }
}

enum PanelActions {
    static func stop(agent: String, tNs: UInt64) -> ShellMsg { .uiStop(agent: agent, tNs: tNs) }
    static func stopAll(tNs: UInt64) -> ShellMsg { .uiStop(agent: nil, tNs: tNs) }

    /// Option `index` (0-based) of the card's open question. Choices are numbered from 1, as spoken.
    static func answer(_ card: AgentCard, option index: Int) -> ShellMsg? {
        guard let q = card.question, q.options.indices.contains(index) else { return nil }
        return .uiAnswer(agent: card.agent, question: q.id, choice: UInt32(index + 1))
    }

    /// Return in the input row. Blank input sends nothing.
    static func typed(_ text: String, tNs: UInt64) -> ShellMsg? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return t.isEmpty ? nil : .userTyped(text: t, tNs: tNs)
    }

    /// The mic button works like a tap on ⌥ Space.
    static func mic(tNs: UInt64) -> ShellMsg { .hotkey(action: .toggle, tNs: tNs) }

    /// The panel opened: the user is about to ask, so the core may warm the picker up.
    static func opened(tNs: UInt64) -> ShellMsg { .uiIntent(kind: .panelOpen, tNs: tNs) }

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

struct PanelView: View {
    var panel: PanelState?
    /// Each confirming agent's countdown (`confirmCountdowns`): the ring uses the mark's countdown_ms.
    var countdowns: [String: Countdown] = [:]
    var send: (ShellMsg) -> Void = { _ in }
    /// Brings an agent's window forward (the user clicked "Jump to window").
    var jump: (WindowRef) -> Void = { _ in }

    static let width: CGFloat = 560

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header.padding(.bottom, 20)
            if let panel, !panel.youSaid.isEmpty {
                Text(PanelText.youSaid)
                    .font(.system(size: 11, weight: .semibold)).tracking(0.6).foregroundStyle(Theme.muted)
                    .padding(.bottom, 5)
                Text(panel.youSaid).font(.system(size: 15)).foregroundStyle(Theme.ink)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.bottom, 18)
            }
            if let agents = panel?.agents, !agents.isEmpty {
                VStack(spacing: 14) {
                    ForEach(agents, id: \.agent) { card in
                        AgentCardView(card: card, countdown: countdowns[card.agent], send: send, jump: jump)
                    }
                }
            } else {
                Text(PanelText.empty).font(.system(size: 14)).foregroundStyle(Theme.muted).padding(.vertical, 8)
            }
            InputRow(send: send).padding(.top, 18)
            if let footer = panel?.footer, !footer.isEmpty {
                Text(footer).font(.system(size: 12)).foregroundStyle(Theme.muted).lineLimit(1)
                    .padding(.top, 16)
            }
        }
        .padding(.horizontal, 22)
        .padding(.top, 20)
        .padding(.bottom, 22)
        .frame(width: PanelView.width, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 20).fill(Theme.pill).shadow(color: Theme.shadow, radius: 16, y: 6))
        .overlay(RoundedRectangle(cornerRadius: 20).strokeBorder(Theme.line, lineWidth: 1))
    }

    private var header: some View {
        HStack(spacing: 10) {
            Chevron().fill(Theme.sage).frame(width: 15, height: 13)
            Text("Wingsuit").font(.system(size: 16, weight: .semibold)).foregroundStyle(Theme.ink)
            if let n = panel?.agents.count, n > 0 {
                HStack(spacing: 6) {
                    Circle().fill(Theme.sage).frame(width: 6, height: 6)
                    Text(PanelText.agentsChip(n)).font(.system(size: 12.5)).foregroundStyle(Theme.sageInk)
                }
                .padding(.horizontal, 10)
                .frame(height: 24)
                .background(Capsule().fill(Theme.sageWash))
            }
            Spacer(minLength: 8)
            PillButton(title: PanelText.stopAll, fill: Theme.stopWell, ink: Theme.ink, height: 34) {
                send(PanelActions.stopAll(tNs: nowNs()))
            }
        }
    }
}

struct AgentCardView: View {
    var card: AgentCard
    var countdown: Countdown? = nil
    var send: (ShellMsg) -> Void
    var jump: (WindowRef) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 9) {
                AgentDotView(state: card.state).frame(width: 7, height: 7)
                Text(PanelText.agentName(card.agent)).font(.system(size: 15, weight: .semibold)).foregroundStyle(Theme.ink)
                if !card.app.isEmpty {
                    Text(card.app).font(.system(size: 12.5)).foregroundStyle(Theme.muted)
                        .padding(.horizontal, 8).frame(height: 22)
                        .background(RoundedRectangle(cornerRadius: 6).fill(Theme.stopWell))
                }
                Spacer(minLength: 8)
                if let win = card.win {
                    Button { jump(win) } label: {
                        Text(PanelText.jump).font(.system(size: 13.5)).foregroundStyle(Theme.ink).fixedSize()
                            .padding(.horizontal, 14).frame(height: 32)
                            .background(Capsule().fill(Color.white))
                            .overlay(Capsule().strokeBorder(Theme.line, lineWidth: 1))
                            .contentShape(Capsule())
                    }
                    .buttonStyle(.plain)
                }
                PillButton(title: PanelText.stop, fill: Theme.stopWell, ink: Theme.ink, height: 32) {
                    send(PanelActions.stop(agent: card.agent, tNs: nowNs()))
                }
            }
            .padding(.bottom, 14)
            if !card.title.isEmpty {
                Text(card.title).font(.system(size: 15, weight: .semibold)).foregroundStyle(Theme.ink)
                    .padding(.bottom, 9)
            }
            VStack(alignment: .leading, spacing: 9) {
                ForEach(Array(card.steps.enumerated()), id: \.offset) { _, step in
                    StepRow(step: step, countdown: countdown)
                }
                if let q = card.question, !card.steps.contains(where: { $0.status == .question }) {
                    StepRow(step: StepLine(text: q.text, status: .question))
                }
            }
            if let q = card.question, !q.options.isEmpty {
                HStack(spacing: 10) {
                    ForEach(Array(q.options.enumerated()), id: \.offset) { i, option in
                        Button {
                            if let msg = PanelActions.answer(card, option: i) { send(msg) }
                        } label: {
                            HStack(spacing: 8) {
                                Text("\(i + 1)").font(.system(size: 14, weight: .semibold)).foregroundStyle(Theme.sageInk)
                                Text(option).font(.system(size: 14)).foregroundStyle(Theme.ink)
                            }
                            .fixedSize()
                            .padding(.horizontal, 15).frame(height: 36)
                            .background(Capsule().fill(Color.white))
                            .overlay(Capsule().strokeBorder(Theme.line, lineWidth: 1))
                            .contentShape(Capsule())
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("\(i + 1), \(option)")
                    }
                }
                .padding(.top, 14)
            }
        }
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 14).fill(Theme.paper))
        .overlay(RoundedRectangle(cornerRadius: 14)
            .strokeBorder(card.question != nil ? Theme.lineStrong : Theme.line, lineWidth: 1))
    }
}

struct StepRow: View {
    var step: StepLine
    var countdown: Countdown? = nil

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            glyph.frame(width: 14, height: 14).alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 4 }
            HStack(spacing: 8) {
                Text(step.text)
                    .font(.system(size: 14.5, weight: step.status == .question ? .semibold : .regular))
                    .foregroundStyle(step.status == .done ? Theme.muted : Theme.ink)
                if let tail = PanelText.stepTail(step.status) {
                    Text(tail).font(.system(size: 14.5)).foregroundStyle(Theme.muted)
                }
            }
        }
    }

    @ViewBuilder private var glyph: some View {
        switch StepGlyph(step.status) {
        case .check:
            Image(systemName: "checkmark").font(.system(size: 11, weight: .semibold)).foregroundStyle(Theme.sage)
        case .spinner:
            Spinner().frame(width: 12, height: 12)
        case .countdown:
            CountdownRing(totalMs: countdown?.totalMs ?? 3000, startNs: countdown?.startNs).frame(width: 13, height: 13)
        case .hollow:
            Circle().strokeBorder(Theme.faint, lineWidth: 1.5).frame(width: 12, height: 12)
        case .cross:
            Image(systemName: "xmark").font(.system(size: 10, weight: .semibold)).foregroundStyle(Theme.sandInk)
        }
    }
}

/// "Type, or hold ⌥ Space to talk", Return sends; the mic button toggles listening.
struct InputRow: View {
    var send: (ShellMsg) -> Void
    @State private var text = ""
    @FocusState private var focused: Bool
    @Environment(\.snapshot) private var snapshot

    var body: some View {
        HStack(spacing: 12) {
            Group {
                if snapshot {
                    Text(PanelText.placeholder).font(.system(size: 14.5)).foregroundStyle(Theme.faint)
                } else {
                    TextField(PanelText.placeholder, text: $text)
                        .textFieldStyle(.plain)
                        .font(.system(size: 14.5))
                        .foregroundStyle(Theme.ink)
                        .focused($focused)
                        .onChange(of: text) { old, new in
                            if let msg = PanelActions.typing(from: old, to: new, tNs: nowNs()) { send(msg) }
                        }
                        .onSubmit {
                            if let msg = PanelActions.typed(text, tNs: nowNs()) {
                                send(msg)
                                text = ""
                            }
                        }
                }
            }
            .padding(.horizontal, 20)
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .background(Capsule().fill(Color.white))
            .overlay(Capsule().strokeBorder(Theme.line, lineWidth: 1))
            Button { send(PanelActions.mic(tNs: nowNs())) } label: {
                Image(systemName: "mic").font(.system(size: 15, weight: .medium)).foregroundStyle(Theme.sageInk)
                    .frame(width: 44, height: 44)
                    .background(Circle().fill(Theme.sageWash))
                    .overlay(Circle().strokeBorder(Theme.sageLine, lineWidth: 1))
                    .contentShape(Circle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Talk")
        }
        .onAppear { focused = true }
    }
}

// MARK: - Snapshots (PDF page 4)

enum PanelSamples {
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
        footer: "Speech: Voxtral Realtime, on device · Picker: Kev on /v1/systemone · LLM: your choice")

    static func views() -> [(String, AnyView)] {
        [
            ("panel", AnyView(PanelView(panel: panel).padding(40).background(Theme.canvas))),
            ("panel-empty", AnyView(PanelView(panel: nil).padding(40).background(Theme.canvas))),
            ("consent", AnyView(ConsentView(text: ConsentCopy.text).padding(40).background(Theme.canvas))),
        ]
    }
}
