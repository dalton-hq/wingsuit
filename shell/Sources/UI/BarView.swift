import SwiftUI

// The bar: a 36 pt pill, one quiet color and one motion per state (PDF page 2).
//   idle       a dot with the chevron, still
//   listening  gray chevron, a breathing waveform, the last few words, a caret
//   thinking   a spinning ring, muted text
//   acting     a static sage chevron, the step, "1 / 3", Stop
//   agents     sage chevron, one dot per agent, the joint summary, Stop
//   waiting    a hollow dot, the question in bold, the choices muted
//   confirm    the sand countdown ring, the action, a sand Stop button
//   paused     pause bars, "Agent A paused in Mail", a sage Resume button

/// Pure text helpers, so the copy rules are testable.
enum BarText {
    /// "Which column? 1 or 2" → ("Which column?", "1 or 2"). No "?" → the whole text is the question.
    static func waitingParts(_ text: String) -> (question: String, choices: String) {
        guard let q = text.lastIndex(of: "?") else { return (text, "") }
        let question = String(text[...q])
        let choices = text[text.index(after: q)...].trimmingCharacters(in: .whitespaces)
        return (question, choices)
    }

    /// The Waiting bar: the core's `bar_waiting` sends the question in `text` and the hint in `detail`
    /// ("Which column?" / "1 or 2"). Without a detail the text is the whole question: a system note
    /// may hold a "?" that is not a question.
    static func waitingLine(_ state: BarState) -> (question: String, hint: String) {
        (state.text, state.detail ?? "")
    }
}

/// The button at the bar's right end. A confirm always has its sand Stop, whatever `button` says.
enum BarTrailing: Equatable {
    case sandStop, resume, roundStop

    static func of(kind: BarKind, button: BarButton?) -> BarTrailing? {
        switch (kind, button) {
        case (.confirm, _): return .sandStop
        case (_, .resume?): return .resume
        case (_, .stop?), (.agents, nil): return .roundStop
        default: return nil
        }
    }
}

/// Whether views animate. Snapshots turn it off to get one still, deterministic frame.
private struct MotionKey: EnvironmentKey { static let defaultValue = true }
/// Snapshot rendering: AppKit-backed controls (text fields, menus) draw a static stand-in.
private struct SnapshotKey: EnvironmentKey { static let defaultValue = false }

extension EnvironmentValues {
    var motion: Bool {
        get { self[MotionKey.self] }
        set { self[MotionKey.self] = newValue }
    }
    var snapshot: Bool {
        get { self[SnapshotKey.self] }
        set { self[SnapshotKey.self] = newValue }
    }
}

struct BarView: View {
    var state: BarState
    /// The confirm ring's countdown (`barCountdown`); nil draws it still.
    var countdown: Countdown? = nil
    var onTap: () -> Void = {}
    var onButton: (BarButton) -> Void = { _ in }

    var body: some View {
        Group {
            if state.kind == .idle {
                Circle()
                    .fill(Theme.pill)
                    .overlay(Circle().strokeBorder(Theme.line, lineWidth: 1))
                    .overlay(Chevron().fill(Theme.faint).frame(width: 10, height: 9))
                    .frame(width: 28, height: 28)
                    .shadow(color: Theme.shadow, radius: 6, y: 2)
            } else {
                content
                    .padding(.leading, Theme.barPadding)
                    .padding(.trailing, hasTrailingButton ? 4 : Theme.barPadding)
                    .frame(height: Theme.barHeight)
                    .background(Capsule().fill(Theme.pill))
                    .overlay(Capsule().strokeBorder(border, lineWidth: 1))
                    .shadow(color: Theme.shadow, radius: 8, y: 3)
            }
        }
        .frame(height: Theme.barHeight)
        .contentShape(Capsule())
        .onTapGesture { onTap() }
        // .contain, not .combine: Stop and Resume stay their own VoiceOver elements.
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Wingsuit")
    }

    private var hasTrailingButton: Bool {
        BarTrailing.of(kind: state.kind, button: state.button) != nil
    }

    private var border: Color {
        switch state.kind {
        case .acting, .agents: return Theme.sageLine
        case .waiting: return Theme.lineStrong
        case .confirm: return Theme.sandLine
        default: return Theme.line
        }
    }

    @ViewBuilder private var content: some View {
        HStack(spacing: 9) {
            switch state.kind {
            case .idle:
                EmptyView()
            case .listening:
                Chevron().fill(Theme.faint).frame(width: 12, height: 11)
                Waveform().frame(width: 19, height: 14)
                HStack(spacing: 7) {  // the PDF leaves a space before the caret
                    label(state.text, truncation: .head)
                    Rectangle().fill(Theme.ink).frame(width: 1.5, height: 15)
                }
            case .thinking:
                Spinner().frame(width: 13, height: 13)
                label(state.text, color: Theme.muted)
            case .acting:
                Chevron().fill(Theme.sage).frame(width: 12, height: 11)
                label(state.text)
                if let detail = state.detail { label(detail, color: Theme.muted).layoutPriority(1) }
                trailingButton
            case .agents:
                Chevron().fill(Theme.sage).frame(width: 12, height: 11)
                AgentDots(agents: state.agents)
                label(state.text)
                trailingButton
            case .waiting:
                Circle().strokeBorder(Theme.faint, lineWidth: 1.5).frame(width: 9, height: 9)
                let line = BarText.waitingLine(state)
                HStack(spacing: 7) {
                    label(line.question, weight: .semibold)
                    // The hint is lighter: regular weight, muted (PDF page 2, "1 or 2").
                    if !line.hint.isEmpty { label(line.hint, color: Theme.muted).layoutPriority(1) }
                }
            case .confirm:
                // The ring restarts on each show of the confirm mark (`barCountdown`), not on new text.
                CountdownRing(totalMs: countdown?.totalMs ?? state.countdownMs ?? 3000, startNs: countdown?.startNs)
                    .frame(width: 17, height: 17)
                label(state.text)
                trailingButton
            case .paused:
                PauseBars().frame(width: 7, height: 9)
                label(state.text)
                trailingButton
            }
        }
    }

    private func label(_ text: String, color: Color = Theme.ink, weight: Font.Weight = .regular,
                       truncation: Text.TruncationMode = .tail) -> some View {
        Text(text)
            .font(.system(size: Theme.fontSize, weight: weight))
            .foregroundStyle(color)
            .lineLimit(1)
            .truncationMode(truncation)
            .frame(maxWidth: 420, alignment: .leading)
            .fixedSize(horizontal: true, vertical: false)
    }

    @ViewBuilder private var trailingButton: some View {
        switch BarTrailing.of(kind: state.kind, button: state.button) {
        case .sandStop?:
            PillButton(title: "Stop", fill: Theme.sand, ink: Theme.sandInk) { onButton(.stop) }
        case .resume?:
            PillButton(title: "Resume", fill: Theme.sageWash, ink: Theme.sageInk) { onButton(.resume) }
        case .roundStop?:
            StopButton { onButton(.stop) }
        case nil:
            EmptyView()
        }
    }
}

// MARK: - Pieces

/// The Wingsuit chevron: an arrowhead with a notched base.
struct Chevron: Shape {
    func path(in r: CGRect) -> Path {
        var p = Path()
        p.move(to: CGPoint(x: r.midX, y: r.minY))
        p.addLine(to: CGPoint(x: r.maxX, y: r.maxY))
        p.addLine(to: CGPoint(x: r.midX, y: r.minY + r.height * 0.72))
        p.addLine(to: CGPoint(x: r.minX, y: r.maxY))
        p.closeSubpath()
        return p
    }
}

/// Five soft bars. While listening they breathe; still otherwise.
struct Waveform: View {
    @Environment(\.motion) private var motion
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private let base: [CGFloat] = [0.4, 0.75, 1.0, 0.65, 0.4]

    var body: some View {
        if motion && !reduceMotion {
            TimelineView(.animation) { ctx in bars(t: ctx.date.timeIntervalSinceReferenceDate) }
        } else {
            bars(t: nil)
        }
    }

    private func bars(t: Double?) -> some View {
        GeometryReader { geo in
            HStack(alignment: .center, spacing: 2.2) {
                ForEach(0..<base.count, id: \.self) { i in
                    let breath = t.map { 0.7 + 0.3 * sin($0 * 2 * .pi * 0.9 + Double(i) * 1.1) } ?? 1
                    Capsule()
                        .fill(Theme.faint)
                        .frame(width: 2, height: max(3, geo.size.height * base[i] * breath))
                }
            }
            .frame(width: geo.size.width, height: geo.size.height)
        }
    }
}

/// A light track with a darker quarter arc, spinning.
struct Spinner: View {
    @Environment(\.motion) private var motion
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        if motion && !reduceMotion {
            TimelineView(.animation) { ctx in
                ring.rotationEffect(.degrees(ctx.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 0.9) / 0.9 * 360))
            }
        } else {
            ring.rotationEffect(.degrees(-40))
        }
    }

    private var ring: some View {
        ZStack {
            Circle().stroke(Theme.faint.opacity(0.28), lineWidth: 2)
            Circle().trim(from: 0, to: 0.28).stroke(Theme.faint, style: StrokeStyle(lineWidth: 2, lineCap: .round))
        }
    }
}

/// The confirm countdown: the sand arc empties over `totalMs` from `startNs` (the confirm mark's show,
/// CLOCK_UPTIME_RAW), so a redraw starts it over. Without a start it is drawn still.
///
/// Reduce Motion does not stop it, unlike the waveform and the spinner: the ring carries information
/// (how long is left to say stop), and it empties steadily without any bounce or flashing.
struct CountdownRing: View {
    var totalMs: UInt32
    var startNs: UInt64?
    @Environment(\.motion) private var motion

    var body: some View {
        if motion, let startNs {
            TimelineView(.animation) { _ in
                ring(remaining: Countdown(totalMs: totalMs, startNs: startNs).remaining(atNs: nowNs()))
            }
        } else {
            ring(remaining: 0.75)
        }
    }

    private func ring(remaining: Double) -> some View {
        ZStack {
            Circle().stroke(Theme.sandRing.opacity(0.22), lineWidth: 2.5)
            Circle()
                .trim(from: 0, to: remaining)
                .stroke(Theme.sandRing, style: StrokeStyle(lineWidth: 2.5, lineCap: .round))
                .rotationEffect(.degrees(-90))
        }
    }
}

/// One dot per agent, colored by its state.
struct AgentDots: View {
    var agents: [AgentDot]

    var body: some View {
        HStack(spacing: 3) {
            ForEach(Array(agents.enumerated()), id: \.offset) { _, dot in
                AgentDotView(state: dot.state).frame(width: 8, height: 8)
            }
        }
    }
}

struct AgentDotView: View {
    var state: AgentState

    var body: some View {
        switch state {
        case .waiting:
            Circle().strokeBorder(Theme.faint, lineWidth: 1.2)
        case .confirm:
            Circle().fill(Theme.sandRing)
        case .paused:
            Circle().fill(Theme.faint)
        case .failed:
            Circle().fill(Theme.sandInk)
        case .working, .done:
            Circle().fill(Theme.sage)
        }
    }
}

struct PauseBars: View {
    var body: some View {
        HStack(spacing: 2.5) {
            RoundedRectangle(cornerRadius: 0.8).fill(Theme.faint).frame(width: 2.2)
            RoundedRectangle(cornerRadius: 0.8).fill(Theme.faint).frame(width: 2.2)
        }
    }
}

/// The round Stop well with a small square, as in Acting and Two agents.
struct StopButton: View {
    var action: () -> Void

    var body: some View {
        Button(action: action) {
            Circle()
                .fill(Theme.stopWell)
                .overlay(RoundedRectangle(cornerRadius: 2).fill(Theme.stopGlyph).frame(width: 9, height: 9))
                .frame(width: 28, height: 28)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Stop")
    }
}

/// A filled capsule button with a word: sand Stop, sage Resume.
struct PillButton: View {
    var title: String
    var fill: Color
    var ink: Color
    var height: CGFloat = 28
    var action: () -> Void

    static let hPadding: CGFloat = 13

    /// The width a button with this title takes: it hugs its word.
    static func width(_ title: String) -> CGFloat {
        TextMetrics.width(title, weight: .semibold) + 2 * hPadding
    }

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(Theme.fontStrong)
                .foregroundStyle(ink)
                .lineLimit(1)
                .fixedSize()
                .padding(.horizontal, PillButton.hPadding)
                .frame(minWidth: height)
                .frame(height: height)
                .background(Capsule().fill(fill))
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
    }
}
