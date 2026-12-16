import SwiftUI

// The bar's states, drawn inside the pill (Pill.swift): one quiet color and one motion per state (PDF
// page 2's states, in the glass doc's colors and sizes). Idle is the pill's three buttons, not drawn here.
//   listening  a quiet mark, a breathing waveform, the last few words, a caret
//   thinking   a spinning ring, secondary text
//   acting     the accent mark, the step, "1 / 3", Stop
//   agents     the accent mark, one dot per agent, the joint summary, Stop
//   waiting    a hollow dot, the question in bold, the choices secondary
//   confirm    the amber countdown ring, the action, an amber Stop button
//   paused     pause bars, "Agent A paused in Mail", an accent Resume button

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

/// The button at the pill's right end. A confirm always has its amber Stop, whatever `button` says.
/// Whenever Wingsuit works (thinking, acting, agents) the pill carries a Stop, so the click that
/// stops everything is always where the user looks; while listening it carries the mic, so a click
/// ends listening as one started it.
enum BarTrailing: Equatable {
    case sandStop, resume, roundStop, mic

    static func of(kind: BarKind, button: BarButton?) -> BarTrailing? {
        switch (kind, button) {
        case (.confirm, _): return .sandStop
        case (_, .resume?): return .resume
        case (_, .stop?), (.agents, _), (.acting, _), (.thinking, _): return .roundStop
        case (.listening, _): return .mic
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

/// One non-idle state's content: its icon, its words and its trailing button, padded for the pill.
/// It has no glass of its own; the pill draws the glass and morphs its width to this content's.
struct BarContent: View {
    var state: BarState
    /// The confirm ring's countdown (`barCountdown`); nil draws it still.
    var countdown: Countdown? = nil
    /// A waiting bar that is a problem (not a question) draws a warm dot in place of the ring.
    var tone: PillTone = .normal
    var onButton: (BarButton) -> Void = { _ in }
    /// The listening pill's mic: the same as the idle pill's (a tap of ⌥Space).
    var onMic: () -> Void = {}

    /// Around a trailing button: centred in the pill's height.
    static let buttonInset: CGFloat = (DockLayout.height - 26) / 2
    /// Between the glyph, the words and the button.
    static let spacing: CGFloat = 8

    var body: some View {
        content
            .padding(.leading, Theme.barPadding)
            .padding(.trailing, hasTrailingButton ? BarContent.buttonInset : Theme.barPadding)
            .frame(height: DockLayout.height)
            .fixedSize()
    }

    private var hasTrailingButton: Bool {
        BarTrailing.of(kind: state.kind, button: state.button) != nil
    }

    /// A tinted border for acting and confirm; nil keeps the glass's own.
    static func border(for kind: BarKind) -> Color? {
        switch kind {
        case .acting, .agents: return Theme.accentLine
        case .confirm: return Theme.amberLine
        default: return nil
        }
    }

    @ViewBuilder private var content: some View {
        HStack(spacing: BarContent.spacing) {
            switch state.kind {
            case .idle:
                // A note for a moment (`PillNote`): Done, or the core's own words (Stopped).
                if state.text == PillNote.done {
                    DoneCheck().frame(width: 13, height: 13)
                } else {
                    GlideMark(style: .mono(Theme.secondary)).frame(width: 13, height: 13)
                }
                label(state.text)
            case .listening:
                GlideMark(style: .mono(Theme.secondary)).frame(width: 13, height: 13)
                Waveform().frame(width: 17, height: 12)
                HStack(spacing: 6) {  // the PDF leaves a space before the caret
                    label(state.text, truncation: .head)
                    Rectangle().fill(Theme.accentInk).frame(width: 1.5, height: 13)
                }
                trailingButton
            case .thinking:
                Spinner().frame(width: 13, height: 13)
                label(state.text, color: Theme.secondary)
                trailingButton
            case .acting:
                ActingMark().frame(width: 13, height: 13)
                label(state.text)
                if let detail = state.detail { label(detail, color: Theme.secondary).layoutPriority(1) }
                trailingButton
            case .agents:
                ActingMark().frame(width: 13, height: 13)
                AgentDots(agents: state.agents)
                label(state.text)
                trailingButton
            case .waiting:
                WaitingDot(tone: tone).frame(width: 8, height: 8)
                let line = BarText.waitingLine(state)
                HStack(spacing: 6) {
                    label(line.question, weight: .semibold)
                    // The hint is lighter: regular weight, secondary (PDF page 2, "1 or 2").
                    if !line.hint.isEmpty { label(line.hint, color: Theme.secondary).layoutPriority(1) }
                }
            case .confirm:
                // The ring restarts on each show of the confirm mark (`barCountdown`), not on new text.
                CountdownRing(totalMs: countdown?.totalMs ?? state.countdownMs ?? 3000, startNs: countdown?.startNs)
                    .frame(width: 15, height: 15)
                label(state.text)
                trailingButton
            case .paused:
                PauseBars().frame(width: 7, height: 9)
                label(state.text)
                trailingButton
            }
        }
    }

    private func label(_ text: String, color: Color = Theme.text, weight: Font.Weight = .regular,
                       truncation: Text.TruncationMode = .tail) -> some View {
        Text(text)
            .font(.system(size: Theme.barFontSize, weight: weight))
            .foregroundStyle(color)
            .lineLimit(1)
            .truncationMode(truncation)
            .frame(maxWidth: 380, alignment: .leading)
            .fixedSize(horizontal: true, vertical: false)
    }

    @ViewBuilder private var trailingButton: some View {
        switch BarTrailing.of(kind: state.kind, button: state.button) {
        case .sandStop?:
            PillButton(title: "Stop", fill: Theme.amberWash, ink: Theme.amberInk, height: 26, font: Theme.barFontStrong) {
                onButton(.stop)
            }
        case .resume?:
            PillButton(title: "Resume", fill: Theme.accentWash, ink: Theme.text, height: 26, font: Theme.barFontStrong) {
                onButton(.resume)
            }
        case .roundStop?:
            StopButton { onButton(.stop) }
        case .mic?:
            MicStopButton(action: onMic)
        case nil:
            EmptyView()
        }
    }
}

// MARK: - Pieces

/// The acting mark's breath: a slow, soft rise and fall of its opacity, so a pill at work looks
/// alive without moving. nil time (Reduce Motion, snapshots) holds it at full.
enum Breath {
    static let period: Double = 2.2
    static let low: Double = 0.6

    static func opacity(at t: Double?) -> Double {
        guard let t else { return 1 }
        let phase = (1 + cos(2 * .pi * t / period)) / 2  // 1 → 0 → 1
        return low + (1 - low) * phase
    }
}

/// The mark while Wingsuit acts: it breathes.
struct ActingMark: View {
    @Environment(\.motion) private var motion
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        if motion && !reduceMotion {
            TimelineView(.animation) { ctx in
                GlideMark().opacity(Breath.opacity(at: ctx.date.timeIntervalSinceReferenceDate))
            }
        } else {
            GlideMark()
        }
    }
}

/// The waiting bar's dot: a hollow ring for a question, a filled amber dot with a soft glow for a
/// problem only the user can fix (the toasts' warning dot).
struct WaitingDot: View {
    var tone: PillTone

    var body: some View {
        switch tone {
        case .normal:
            Circle().strokeBorder(Theme.secondary, lineWidth: 1.4)
        case .problem:
            Circle().fill(Theme.amber).padding(0.5).shadow(color: Theme.amber.opacity(0.8), radius: 3)
        }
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
                        .fill(Theme.secondary)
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
            Circle().stroke(Theme.secondary.opacity(0.35), lineWidth: 1.8)
            Circle().trim(from: 0, to: 0.28).stroke(Theme.accentInk, style: StrokeStyle(lineWidth: 1.8, lineCap: .round))
        }
    }
}

/// The confirm countdown: the amber arc empties over `totalMs` from `startNs` (the confirm mark's show,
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
            Circle().stroke(Theme.amber.opacity(0.22), lineWidth: 2.2)
            Circle()
                .trim(from: 0, to: remaining)
                .stroke(Theme.amber, style: StrokeStyle(lineWidth: 2.2, lineCap: .round))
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
            Circle().strokeBorder(Theme.secondary, lineWidth: 1.2)
        case .confirm:
            Circle().fill(Theme.amber)
        case .paused:
            Circle().fill(Theme.secondary)
        case .failed:
            Circle().fill(Theme.error)
        case .working, .done:
            Circle().fill(Accent.gradient)
        }
    }
}

struct PauseBars: View {
    var body: some View {
        HStack(spacing: 2.5) {
            RoundedRectangle(cornerRadius: 0.8).fill(Theme.secondary).frame(width: 2.2)
            RoundedRectangle(cornerRadius: 0.8).fill(Theme.secondary).frame(width: 2.2)
        }
    }
}

/// The round Stop well with a small square, as in Acting and Two agents.
struct StopButton: View {
    var action: () -> Void

    var body: some View {
        Button(action: action) {
            Circle()
                .fill(Theme.fieldFill)
                .overlay(Circle().strokeBorder(Theme.fieldBorder, lineWidth: 1))
                .overlay(RoundedRectangle(cornerRadius: 2).fill(Theme.text).frame(width: 8, height: 8))
                .frame(width: 26, height: 26)
        }
        .buttonStyle(HoverButtonStyle(radius: 13))
        .accessibilityLabel("Stop")
    }
}

/// The listening pill's mic: open (accent), round like Stop. A click ends listening.
struct MicStopButton: View {
    var action: () -> Void

    var body: some View {
        Button(action: action) {
            Circle()
                .fill(Accent.gradient)
                .overlay(Image(systemName: "mic.fill").font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(Theme.onAccent))
                .frame(width: 26, height: 26)
        }
        .buttonStyle(HoverButtonStyle(radius: 13))
        .accessibilityLabel("Stop listening")
        .help("Stop listening")
    }
}

/// Done: a check in the accent, drawn as one stroke so it is crisp at 13 pt.
struct DoneCheck: View {
    var body: some View {
        GeometryReader { g in
            let w = g.size.width, h = g.size.height
            Path { p in
                p.move(to: CGPoint(x: w * 0.16, y: h * 0.54))
                p.addLine(to: CGPoint(x: w * 0.40, y: h * 0.78))
                p.addLine(to: CGPoint(x: w * 0.86, y: h * 0.24))
            }
            .stroke(Theme.accentInkGradient, style: StrokeStyle(lineWidth: 2, lineCap: .round, lineJoin: .round))
        }
        .accessibilityHidden(true)
    }
}

/// A filled capsule button with a word: the amber Stop, the accent Resume.
struct PillButton: View {
    var title: String
    var fill: Color
    var ink: Color
    var height: CGFloat = 28
    /// The overlay cards' 13 pt by default: their sizes are computed from it (`width`).
    var font: Font = Theme.fontStrong
    var action: () -> Void

    static let hPadding: CGFloat = 13

    /// The width a button with this title takes: it hugs its word.
    static func width(_ title: String) -> CGFloat {
        TextMetrics.width(title, weight: .semibold) + 2 * hPadding
    }

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(font)
                .foregroundStyle(ink)
                .lineLimit(1)
                .fixedSize()
                .padding(.horizontal, PillButton.hPadding)
                .frame(minWidth: height)
                .frame(height: height)
                .background(Capsule().fill(fill))
                .contentShape(Capsule())
        }
        .buttonStyle(HoverButtonStyle(radius: height / 2))
    }
}
