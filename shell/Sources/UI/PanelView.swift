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

/// The glass panel's sizes (glass doc § Sizes).
enum PanelMetrics {
    static let cornerRadius: CGFloat = 16
    static let padding: CGFloat = 12
    static let fieldHeight: CGFloat = 38
    static let fieldRadius: CGFloat = 11
    static let micSize: CGFloat = 28
    static let micRadius: CGFloat = 8
    static let headerHeight: CGFloat = 26
    static let iconButton: CGFloat = 26
    static let iconRadius: CGFloat = 8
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
    static let hints: [(key: String, word: String)] = [("⌥ Space", "talk"), ("Esc Esc", "stop all")]
}

struct PanelView: View {
    var panel: PanelState?
    /// Each confirming agent's countdown (`confirmCountdowns`): the ring uses the mark's countdown_ms.
    var countdowns: [String: Countdown] = [:]
    var send: (ShellMsg) -> Void = { _ in }
    /// Brings an agent's window forward (the user clicked "Jump to window").
    var jump: (WindowRef) -> Void = { _ in }
    /// The header's gear.
    var openSettings: () -> Void = {}
    /// The tallest the panel may be (the screen's room); the activity scrolls past it. nil: no cap.
    var maxHeight: CGFloat? = nil
    /// The header's status (`LinkWatch.panelStatus`); nil reads only the agents.
    var status: String? = nil
    /// Activity (the list button) shows or hides what was said and the agents.
    @State var showActivity = true

    static let width: CGFloat = 360

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header.padding(.horizontal, 4).padding(.top, 2).padding(.bottom, 10)
            if showActivity {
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
            InputRow(send: send)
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
    }

    @ViewBuilder private var activity: some View {
        if let panel, !panel.youSaid.isEmpty {
            Text(PanelText.youSaid)
                .font(.system(size: 10, weight: .semibold)).tracking(0.6).foregroundStyle(Theme.secondary)
                .padding(.horizontal, 4).padding(.bottom, 3)
            Text(panel.youSaid).font(.system(size: 13)).foregroundStyle(Theme.text)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 4).padding(.bottom, 10)
        }
        if let agents = panel?.agents, !agents.isEmpty {
            VStack(spacing: 8) {
                ForEach(agents, id: \.agent) { card in
                    AgentCardView(card: card, countdown: countdowns[card.agent], send: send, jump: jump)
                }
            }
            .padding(.bottom, 10)
        } else {
            Text(PanelText.empty).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                .padding(.horizontal, 4).padding(.bottom, 10)
        }
    }

    private var header: some View {
        let n = panel?.agents.count ?? 0
        return HStack(spacing: 8) {
            GlideMark().frame(width: 16, height: 16)
            Text("Wingsuit").font(.system(size: 13, weight: .semibold)).tracking(0.1).foregroundStyle(Theme.text)
            Text(status ?? PanelText.status(agents: n)).font(.system(size: 11.5)).foregroundStyle(Theme.secondary)
                .padding(.leading, -2)
            Spacer(minLength: 6)
            if n > 0 {
                SmallButton(title: PanelText.stopAll) { send(PanelActions.stopAll(tNs: nowNs())) }
            }
            iconButton("list.bullet", label: "Activity", on: showActivity) { showActivity.toggle() }
            iconButton("gearshape", label: "Settings", on: false, action: openSettings)
        }
        .frame(height: PanelMetrics.headerHeight)
    }

    private func iconButton(_ symbol: String, label: String, on: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol).font(.system(size: 12, weight: .medium)).foregroundStyle(Theme.secondary)
                .frame(width: PanelMetrics.iconButton, height: PanelMetrics.iconButton)
        }
        .buttonStyle(HoverButtonStyle(radius: PanelMetrics.iconRadius, forceHover: on))
        .accessibilityLabel(label)
        .help(label)
    }

    private var hints: some View {
        HStack(spacing: 12) {
            ForEach(PanelText.hints, id: \.key) { hint in
                HStack(spacing: 4) {
                    Kbd(text: hint.key)
                    Text(hint.word)
                }
            }
        }
        .font(.system(size: 11))
        .foregroundStyle(Theme.secondary)
    }
}

/// A key chip: `⌥ Space`.
struct Kbd: View {
    var text: String

    var body: some View {
        Text(text).font(.system(size: 10.5)).foregroundStyle(Theme.kbdText)
            .padding(.horizontal, 5).padding(.vertical, 1)
            .background(RoundedRectangle(cornerRadius: 4).fill(Theme.kbdFill))
    }
}

/// A small word button on the glass: field fill, hover fill on top.
struct SmallButton: View {
    var title: String
    var height: CGFloat = 22
    var action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(title).font(.system(size: 11.5, weight: .medium)).foregroundStyle(Theme.text).fixedSize()
                .padding(.horizontal, 9).frame(height: height)
                .background(Capsule().fill(Theme.fieldFill))
                .overlay(Capsule().strokeBorder(Theme.fieldBorder, lineWidth: 1))
        }
        .buttonStyle(HoverButtonStyle(radius: height / 2))
    }
}

struct AgentCardView: View {
    var card: AgentCard
    var countdown: Countdown? = nil
    var send: (ShellMsg) -> Void
    var jump: (WindowRef) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 7) {
                AgentDotView(state: card.state).frame(width: 6, height: 6)
                Text(PanelText.agentName(card.agent)).font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(Theme.text)
                if !card.app.isEmpty {
                    Text(card.app).font(.system(size: 11)).foregroundStyle(Theme.kbdText)
                        .padding(.horizontal, 6).frame(height: 18)
                        .background(RoundedRectangle(cornerRadius: 5).fill(Theme.kbdFill))
                }
                Spacer(minLength: 6)
                if let win = card.win {
                    SmallButton(title: PanelText.jump) { jump(win) }
                }
                SmallButton(title: PanelText.stop) { send(PanelActions.stop(agent: card.agent, tNs: nowNs())) }
            }
            .padding(.bottom, 8)
            if !card.title.isEmpty {
                Text(card.title).font(.system(size: 12.5, weight: .semibold)).foregroundStyle(Theme.text)
                    .padding(.bottom, 6)
            }
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(card.steps.enumerated()), id: \.offset) { _, step in
                    StepRow(step: step, countdown: countdown)
                }
                if let q = card.question, !card.steps.contains(where: { $0.status == .question }) {
                    StepRow(step: StepLine(text: q.text, status: .question))
                }
            }
            if let q = card.question, !q.options.isEmpty {
                HStack(spacing: 6) {
                    ForEach(Array(q.options.enumerated()), id: \.offset) { i, option in
                        Button {
                            if let msg = PanelActions.answer(card, option: i) { send(msg) }
                        } label: {
                            HStack(spacing: 6) {
                                Text("\(i + 1)").font(.system(size: 12, weight: .semibold)).foregroundStyle(Theme.accentInk)
                                Text(option).font(.system(size: 12)).foregroundStyle(Theme.text)
                            }
                            .fixedSize()
                            .padding(.horizontal, 10).frame(height: 26)
                            .background(Capsule().fill(Theme.fieldFill))
                            .overlay(Capsule().strokeBorder(Theme.fieldBorder, lineWidth: 1))
                        }
                        .buttonStyle(HoverButtonStyle(radius: 13))
                        .accessibilityLabel("\(i + 1), \(option)")
                    }
                }
                .padding(.top, 8)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: PanelMetrics.fieldRadius, style: .continuous).fill(Theme.fieldFill))
        .overlay(RoundedRectangle(cornerRadius: PanelMetrics.fieldRadius, style: .continuous)
            .strokeBorder(card.question != nil ? Theme.accentLine : Theme.fieldBorder, lineWidth: 1))
    }
}

struct StepRow: View {
    var step: StepLine
    var countdown: Countdown? = nil

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            glyph.frame(width: 12, height: 12).alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 4 }
            HStack(spacing: 6) {
                Text(step.text)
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
            Image(systemName: "checkmark").font(.system(size: 9.5, weight: .bold)).foregroundStyle(Theme.accentInk)
        case .spinner:
            Spinner().frame(width: 10, height: 10)
        case .countdown:
            CountdownRing(totalMs: countdown?.totalMs ?? 3000, startNs: countdown?.startNs).frame(width: 11, height: 11)
        case .hollow:
            Circle().strokeBorder(Theme.secondary, lineWidth: 1.4).frame(width: 10, height: 10)
        case .cross:
            Image(systemName: "xmark").font(.system(size: 9, weight: .bold)).foregroundStyle(Theme.error)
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
        HStack(spacing: 8) {
            Group {
                if snapshot {
                    Text(PanelText.placeholder).font(.system(size: 13)).foregroundStyle(Theme.secondary)
                } else {
                    TextField(PanelText.placeholder, text: $text)
                        .textFieldStyle(.plain)
                        .font(.system(size: 13))
                        .foregroundStyle(Theme.text)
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
            .frame(maxWidth: .infinity, alignment: .leading)
            Button { send(PanelActions.mic(tNs: nowNs())) } label: {
                Image(systemName: "mic.fill").font(.system(size: 12, weight: .semibold)).foregroundStyle(Theme.onAccent)
                    .frame(width: PanelMetrics.micSize, height: PanelMetrics.micSize)
                    .background(RoundedRectangle(cornerRadius: PanelMetrics.micRadius, style: .continuous)
                        .fill(Accent.gradient))
                    .contentShape(RoundedRectangle(cornerRadius: PanelMetrics.micRadius))
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Talk")
        }
        .padding(.leading, 12)
        .padding(.trailing, 5)
        .frame(height: PanelMetrics.fieldHeight)
        .background(RoundedRectangle(cornerRadius: PanelMetrics.fieldRadius, style: .continuous).fill(Theme.fieldFill))
        .overlay(RoundedRectangle(cornerRadius: PanelMetrics.fieldRadius, style: .continuous)
            .strokeBorder(Theme.fieldBorder, lineWidth: 1))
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
            ("panel", AnyView(PanelView(panel: panel).padding(48).background(SnapshotCanvas()))),
            ("panel-empty", AnyView(PanelView(panel: nil).padding(48).background(SnapshotCanvas()))),
            ("consent", AnyView(ConsentView(text: ConsentCopy.text).padding(40).background(SnapshotCanvas()))),
        ]
    }
}

// MARK: - Snapshots: the pill with the mic open, the toast, and cards attached to the pill

enum PillSamples {
    static let toast = ToastRules.from(bar: BarState(kind: .waiting, text: "Kev isn't running. Run wingsuit models up."))!
    /// A small screen for the attached scenes: no menu bar or Dock, the visible frame is all of it.
    static let screen = CGRect(x: 0, y: 0, width: 980, height: 640)

    static func views() -> [(String, AnyView)] {
        [
            ("pill-mic-open", AnyView(PillView(state: BarState(kind: .idle, text: ""), micOpen: true)
                .padding(40).background(SnapshotCanvas()))),
            ("toast", AnyView(ToastView(toast: toast).padding(40).background(SnapshotCanvas()))),
            // The panel and the toast open above a pill at the bottom...
            ("attached-bottom-center", AnyView(AttachedScene(
                pill: CGRect(origin: barOrigin(corner: .bottomCenter, size: DockLayout.size, visible: screen),
                             size: DockLayout.size),
                state: BarState(kind: .idle, text: ""), panel: nil, toast: true, stuck: false))),
            // ...below one dragged to the top right, with the stuck card beyond them...
            ("attached-top-right", AnyView(AttachedScene(
                pill: CGRect(origin: barOrigin(corner: .topRight, size: DockLayout.size, visible: screen),
                             size: DockLayout.size),
                state: BarState(kind: .idle, text: ""), panel: nil, toast: true, stuck: true))),
            // ...and to the left of one at the right edge, where neither above nor below has room.
            ("attached-left", AnyView(AttachedScene(
                pill: CGRect(x: screen.maxX - PillSnap.side - DockLayout.size.width, y: 300,
                             width: DockLayout.size.width, height: DockLayout.size.height),
                state: SnapshotSamples.bars.first { $0.state.kind == .acting }!.state,
                panel: PanelSamples.panel, toast: false, stuck: false))),
        ]
    }
}

/// A small screen with the pill on it and the cards attached to it, placed by the app's own geometry
/// (`PillMorph`, `PillAttach`), so the snapshot shows where they really open.
struct AttachedScene: View {
    var pill: CGRect
    var state: BarState
    var panel: PanelState?
    var toast: Bool
    var stuck: Bool

    var body: some View {
        let screen = PillSamples.screen
        let shown = PillMorph.frame(home: pill, width: MainActor.assumeIsolated { PillMetrics.width(for: state) },
                                    visible: screen)
        let anchor = PillMorph.anchor(home: pill, visible: screen)
        var sizes: [CGSize] = []
        if toast { sizes.append(measure(ToastView(toast: PillSamples.toast))) }
        sizes.append(measure(PanelView(panel: panel)))
        let placed = PillAttach.stack(sizes, pill: shown, visible: screen)
        let stuckTitle = "I tried twice and can't find Save.", stuckSubtitle = "Point at it, or tell me where it is."
        let everything = placed.reduce(shown) { $0.union($1.frame) }
        let stuckFrame = PillAttach.place(size: StuckCard.size(title: stuckTitle, subtitle: stuckSubtitle),
                                          pill: everything, visible: screen).frame
        func tl(_ r: CGRect) -> CGRect { CGRect(x: r.minX, y: screen.maxY - r.maxY, width: r.width, height: r.height) }
        return ZStack(alignment: .topLeading) {
            SnapshotCanvas()
            if toast { ToastView(toast: PillSamples.toast).placed(in: tl(placed[0].frame)) }
            PanelView(panel: panel).placed(in: tl(placed[placed.count - 1].frame))
            if stuck { StuckCard(title: stuckTitle, subtitle: stuckSubtitle).placed(in: tl(stuckFrame)) }
            PillView(state: state, width: shown.width, anchor: anchor).placed(in: tl(shown))
        }
        .frame(width: screen.width, height: screen.height, alignment: .topLeading)
    }

    private func measure<V: View>(_ view: V) -> CGSize {
        MainActor.assumeIsolated { NSHostingView(rootView: view.environment(\.snapshot, true)).fittingSize }
    }
}
