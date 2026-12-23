import SwiftUI

// The bar's states, drawn inside the pill (Pill.swift): one quiet color and one motion per state (PDF
// page 2's states, in the glass doc's colors and sizes). Idle is the pill's three buttons, not drawn here.
//   listening  a quiet mark, the mic level, the last few words, a caret
//   thinking   a spinning ring, the words, the seconds, Stop
//   acting     the accent mark, the step, "1 / 3", the seconds, Stop
//   agents     the accent mark, colored initials, the joint summary, Stop
//   waiting    a hollow dot, the question in bold, the choices secondary
//   confirm    the amber countdown ring, the action, an amber Stop button
//   paused     pause bars, "Agent A paused in Mail", an accent Resume button

/// Pure text helpers, so the copy rules are testable.
enum BarText {
    static func resumeTitle(_ state: BarState) -> String {
        state.foregroundAgent == nil ? "Resume" : "Allow"
    }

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

    /// The pilot lists the agents in the same order in both fields. Keep the
    /// original summary intact if a label contains a separator or the order differs.
    static func agentSteps(_ text: String, _ agents: [AgentDot]) -> [String]? {
        let parts = text.components(separatedBy: " · ")
        guard !agents.isEmpty, parts.count == agents.count else { return nil }
        var steps: [String] = []
        for (part, dot) in zip(parts, agents) {
            let prefix = dot.agent + " "
            guard !dot.agent.isEmpty, part == dot.agent || part.hasPrefix(prefix) else { return nil }
            steps.append(String(part.dropFirst(prefix.count)))
        }
        return steps
    }
}

/// Split only the exact suffix added by the pilot's confirm_title. A filename
/// can itself contain "in 3 s". Leave all other titles intact.
struct ConfirmationText {
    let action: String
    let seconds: UInt32?

    init(_ title: String, totalMs: UInt32?) {
        if let totalMs {
            let initial = Countdown(totalMs: totalMs, startNs: 0).secondsLeft(atNs: 0)
            let suffix = " in \(initial) s"
            if title.hasSuffix(suffix), title.count > suffix.count {
                action = String(title.dropLast(suffix.count))
                seconds = initial
                return
            }
        }
        action = title
        seconds = nil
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
private struct MicMeterKey: EnvironmentKey { static let defaultValue: MicMeter? = nil }
/// Snapshot rendering: AppKit-backed controls (text fields, menus) draw a static stand-in.
private struct SnapshotKey: EnvironmentKey { static let defaultValue = false }

extension EnvironmentValues {
    var micMeter: MicMeter? {
        get { self[MicMeterKey.self] }
        set { self[MicMeterKey.self] = newValue }
    }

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
    /// When the running work began (shell clock), for the seconds beside its words.
    var workStartedNs: UInt64? = nil
    var onButton: (BarButton) -> Void = { _ in }
    /// The listening pill's mic: the same as the idle pill's (a tap of ⌥Space).
    var onMic: () -> Void = {}
    @Environment(\.motion) private var motion

    /// Around a trailing button: centred in the pill's height.
    static let buttonInset: CGFloat = (DockLayout.height - 26) / 2
    /// Between the glyph, the words and the button.
    static let spacing: CGFloat = 8

    var body: some View {
        content
            .padding(.leading, Theme.barPadding)
            .padding(.trailing, hasTrailingButton ? BarContent.buttonInset : Theme.barPadding)
            .frame(width: state.isWork ? PillMetrics.workWidth : nil, height: DockLayout.height)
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
                restGlyph(done: PillNote.saysDone(state))
                label(state.text)
            case .listening:
                restGlyph(done: PillNote.saysDone(state))
                Waveform().frame(width: 17, height: 12)
                if state.text.isEmpty, let note = state.detail {
                    label(note, color: Theme.secondary)
                } else {
                    HStack(spacing: 6) {  // the PDF leaves a space before the caret
                        label(state.text, truncation: .head)
                        Rectangle().fill(Theme.accentInk).frame(width: 1.5, height: 13)
                    }
                }
                trailingButton
            case .thinking, .acting:
                glyph {
                    if state.kind == .thinking {
                        Spinner().frame(width: 13, height: 13)
                    } else {
                        ActingMark(agent: state.agents.count == 1 ? state.agents.first?.agent : nil)
                            .frame(width: 13, height: 13)
                    }
                }
                workWords(state.text)
                if let detail = state.detail { label(detail, color: Theme.secondary).layoutPriority(1) }
                WorkClock(startNs: workStartedNs)
                trailingButton
            case .agents:
                glyph { ActingMark().frame(width: 13, height: 13) }
                if let steps = BarText.agentSteps(state.text, state.agents), steps.count <= 4 {
                    HStack(spacing: 12) {
                        ForEach(Array(state.agents.enumerated()), id: \.offset) { index, dot in
                            HStack(spacing: 5) {
                                AgentInitial(dot: dot)
                                if !steps[index].isEmpty {
                                    label(steps[index], maxWidth: 310 / CGFloat(steps.count))
                                        .help(steps[index])
                                }
                            }
                        }
                    }
                } else {
                    HStack(spacing: 3) {
                        ForEach(Array(state.agents.prefix(8).enumerated()), id: \.offset) { _, dot in
                            AgentInitial(dot: dot)
                        }
                    }
                    label(state.text, maxWidth: 240).help(state.text)
                }
                trailingButton
            case .waiting:
                glyph { WaitingDot(tone: tone).frame(width: 8, height: 8) }
                let line = BarText.waitingLine(state)
                HStack(spacing: 6) {
                    label(line.question, weight: .semibold, maxWidth: line.hint.isEmpty ? 380 : 250)
                    // The hint is lighter: regular weight, secondary (PDF page 2, "1 or 2").
                    if !line.hint.isEmpty { label(line.hint, color: Theme.secondary, maxWidth: 130) }
                }
                .help([line.question, line.hint].filter { !$0.isEmpty }.joined(separator: "\n"))
                Image(systemName: "chevron.up.chevron.down").font(.system(size: 9, weight: .medium))
                    .foregroundStyle(Theme.secondary).accessibilityHidden(true)
                trailingButton
            case .confirm:
                // The ring restarts on each show of the confirm mark (`barCountdown`), not on new text.
                glyph {
                    CountdownRing(totalMs: countdown?.totalMs ?? state.countdownMs ?? 3000,
                                  startNs: countdown?.startNs, agent: state.confirmingAgent)
                }
                let title = ConfirmationText(state.text, totalMs: state.countdownMs ?? countdown?.totalMs)
                HStack(spacing: 4) {
                    label(title.action, maxWidth: title.seconds == nil ? 380 : 340)
                        .accessibilityLabel(title.action)
                        .help(title.action)
                    if let initial = title.seconds {
                        // The original slot fixes the pill width and Stop hit target across ticks.
                        Text(verbatim: "in \(initial) s")
                            .monospacedDigit().fixedSize().hidden()
                            .overlay { ConfirmationClock(initial: initial, countdown: countdown).fixedSize() }
                            .font(.system(size: Theme.barFontSize))
                            .foregroundStyle(Theme.text)
                    }
                }
                trailingButton
            case .paused:
                glyph { PauseBars().frame(width: 7, height: 9) }
                label(state.text)
                trailingButton
            }
        }
    }

    /// The box every leading glyph sits in, whatever its own size, so the words start at one place.
    static let glyph: CGFloat = 15

    private func glyph<G: View>(@ViewBuilder _ content: () -> G) -> some View {
        content().frame(width: BarContent.glyph, height: BarContent.glyph)
    }

    /// The mark of a pill at rest: a check only when the request is confirmed.
    private func restGlyph(done: Bool) -> some View {
        glyph {
            if done {
                DoneCheck().frame(width: 13, height: 13)
            } else {
                GlideMark(style: .mono(Theme.secondary)).frame(width: 13, height: 13)
            }
        }
    }

    /// The words of the running step, cross-fading in place.
    /// They truncate inside the pill's one width.
    /// In the text ink: grey would read as disabled.
    private func workWords(_ text: String) -> some View {
        ZStack(alignment: .leading) {
            Text(text)
                .font(.system(size: Theme.barFontSize))
                .foregroundStyle(Theme.text)
                .lineLimit(1)
                .truncationMode(.tail)
                .id(text)
                .transition(.opacity.animation(motion ? Animation.easeInOut(duration: BarMotion.wordsFade) : nil))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func label(_ text: String, color: Color = Theme.text, weight: Font.Weight = .regular,
                       truncation: Text.TruncationMode = .tail, maxWidth: CGFloat = 380) -> some View {
        Text(text)
            .font(.system(size: Theme.barFontSize, weight: weight))
            .foregroundStyle(color)
            .lineLimit(1)
            .truncationMode(truncation)
            .frame(maxWidth: maxWidth, alignment: .leading)
            .fixedSize(horizontal: true, vertical: false)
    }

    @ViewBuilder private var trailingButton: some View {
        switch BarTrailing.of(kind: state.kind, button: state.button) {
        case .sandStop?:
            PillButton(title: "Stop", fill: Theme.amberWash, ink: Theme.amberInk, height: 26, font: Theme.barFontStrong) {
                onButton(.stop)
            }
        case .resume?:
            PillButton.primary(BarText.resumeTitle(state), height: 26, font: Theme.barFontStrong) {
                onButton(.resume)
            }
            .id(state.borrowId)
            .disabled(state.pausedAgent == nil)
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

/// How long the request has run, small and quiet. VoiceOver skips it.
struct WorkClock: View {
    /// When the work began (shell clock), or nil with no work running.
    var startNs: UInt64?
    @Environment(\.motion) private var motion

    /// A shorter wait needs no number.
    static let afterNs: UInt64 = 3_000_000_000

    /// The time to show, or nil while it is too early for one.
    static func text(since start: UInt64?, now: UInt64) -> String? {
        guard let start, now >= start, now - start >= afterNs else { return nil }
        return PanelText.elapsed(since: start, now: now)
    }

    var body: some View {
        // Reduce Motion and snapshots get no ticking clock.
        if motion, startNs != nil {
            TimelineView(.periodic(from: .now, by: 1)) { _ in label }
        } else {
            label
        }
    }

    /// The empty slot keeps the words in place when the seconds appear.
    private var label: some View {
        let text = WorkClock.text(since: startNs, now: nowNs())
        return Text(verbatim: text ?? "0:00")
            .font(.system(size: 11))
            .monospacedDigit()
            .foregroundStyle(Theme.secondary)
            .fixedSize()
            .opacity(text == nil ? 0 : 1)
            .accessibilityHidden(true)
    }
}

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
    var agent: String? = nil
    @Environment(\.motion) private var motion
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var mark: GlideMark {
        GlideMark(style: agent.map { .mono(AgentColor.forAgent($0).ink) } ?? .accent)
    }

    var body: some View {
        if motion && !reduceMotion {
            TimelineView(.animation) { ctx in
                mark.opacity(Breath.opacity(at: ctx.date.timeIntervalSinceReferenceDate))
            }
        } else {
            mark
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

enum WaveformStyle {
    private static let shape: [CGFloat] = [0.4, 0.75, 1.0, 0.65, 0.4]

    static func live(kind: BarKind, micOpen: Bool, visible: Bool, reduceMotion: Bool) -> Bool {
        kind == .listening && micOpen && visible && !reduceMotion
    }

    static func height(index: Int, level: Double, in height: CGFloat) -> CGFloat {
        3 + max(0, height * shape[index] - 3) * CGFloat(level)
    }
}

/// Only the five bars observe live input. A snapshot or Reduce Motion uses the still glyph.
struct Waveform: View {
    @Environment(\.motion) private var motion
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.micMeter) private var meter

    var body: some View {
        if motion, !reduceMotion, let meter {
            LiveWaveform(meter: meter)
        } else {
            WaveformBars(level: 1)
        }
    }
}

private struct LiveWaveform: View {
    @ObservedObject var meter: MicMeter

    var body: some View {
        WaveformBars(level: meter.level)
    }
}

private struct WaveformBars: View {
    let level: Double

    var body: some View {
        GeometryReader { geo in
            HStack(alignment: .center, spacing: 2.2) {
                ForEach(0..<5, id: \.self) { i in
                    Capsule()
                        .fill(Theme.secondary)
                        .frame(width: 2, height: WaveformStyle.height(index: i, level: level, in: geo.size.height))
                }
            }
            .frame(width: geo.size.width, height: geo.size.height)
        }
        .accessibilityHidden(true)
    }
}

/// A light track with a darker quarter arc, spinning.
struct Spinner: View {
    var ink = Theme.accentInk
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
            Circle().trim(from: 0, to: 0.28).stroke(ink, style: StrokeStyle(lineWidth: 1.8, lineCap: .round))
        }
    }
}

/// The full review in Activity and in the target's card shares the pill's clock.
struct ConfirmationLine: View {
    var title: String
    var countdown: Countdown?

    var body: some View {
        let parts = ConfirmationText(title, totalMs: countdown?.totalMs)
        if let initial = parts.seconds {
            ConfirmationClock(initial: initial, countdown: countdown, prefix: parts.action + " ")
        } else {
            Text(verbatim: title)
        }
    }
}

/// Read the same monotonic clock as the ring. Reduce Motion keeps the changing
/// time, with no digit transition or spring.
private struct ConfirmationClock: View {
    var initial: UInt32
    var countdown: Countdown?
    var prefix = ""
    @Environment(\.motion) private var motion

    var body: some View {
        if motion, let countdown {
            TimelineView(.periodic(from: .now, by: 0.1)) { _ in
                label(countdown.secondsLeft(atNs: nowNs()))
            }
        } else {
            label(countdown?.secondsLeft(atNs: nowNs()) ?? initial)
        }
    }

    private func label(_ seconds: UInt32) -> some View {
        Text(verbatim: "\(prefix)in \(seconds) s")
            .monospacedDigit()
            .accessibilityLabel("\(prefix)\(seconds) \(seconds == 1 ? "second" : "seconds") remaining")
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
    var agent: String? = nil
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
            if let agent {
                Text(verbatim: agent).font(.system(size: 9, weight: .bold, design: .rounded))
                    .foregroundStyle(AgentColor.forAgent(agent).ink)
                    .lineLimit(1).minimumScaleFactor(0.65)
                    .accessibilityLabel(PanelText.agentName(agent))
            }
        }
    }
}

/// Identity survives a reorder. The letter also distinguishes agents without color.
struct AgentInitial: View {
    var dot: AgentDot

    var body: some View {
        let tint = AgentColor.forAgent(dot.agent)
        let hollow = dot.state == .paused || dot.state == .waiting
        Text(verbatim: dot.agent)
            .font(.system(size: 10, weight: .bold, design: .rounded))
            .lineLimit(1).minimumScaleFactor(0.7)
            .frame(width: 16, height: 16)
            .foregroundStyle(hollow ? tint.ink : Theme.onAccent)
            .background(Circle().fill(hollow ? Color.clear : tint.dark.color))
            .overlay(Circle().strokeBorder(hollow ? tint.ink : tint.ink.opacity(0.28), lineWidth: 1))
            .accessibilityLabel("\(PanelText.agentName(dot.agent)), \(dot.state.rawValue)")
            .help("\(PanelText.agentName(dot.agent)) · \(dot.state.rawValue)")
    }
}

struct AgentDotView: View {
    var agent: String
    var state: AgentState

    var body: some View {
        let ink = AgentColor.forAgent(agent).ink
        switch state {
        case .waiting:
            Circle().strokeBorder(ink, lineWidth: 1.2)
        case .confirm:
            Circle().fill(Theme.amber)
        case .paused:
            Image(systemName: "pause.fill").resizable().scaledToFit().foregroundStyle(ink)
        case .failed:
            Circle().fill(Theme.error)
        case .working:
            Circle().fill(ink)
        case .done:
            Image(systemName: "checkmark").resizable().bold().scaledToFit().foregroundStyle(ink)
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

/// A filled capsule button with a word: the amber Stop, a solid primary (Resume, Done), a quiet secondary.
struct PillButton: View {
    var title: String
    var fill: Color
    var ink: Color
    var height: CGFloat = 28
    /// The overlay cards' 13 pt by default: their sizes are computed from it (`width`).
    var font: Font = Theme.fontStrong
    /// At least this wide (two answers side by side, equal).
    var minWidth: CGFloat? = nil
    var action: () -> Void

    /// The one thing to do next: a solid accent.
    static func primary(_ title: String, height: CGFloat = 28, font: Font = Theme.fontStrong,
                        minWidth: CGFloat? = nil, action: @escaping () -> Void) -> PillButton {
        PillButton(title: title, fill: Theme.accentInk, ink: Theme.onPrimary, height: height, font: font,
                   minWidth: minWidth, action: action)
    }

    /// Everything else: a field-filled capsule.
    static func secondary(_ title: String, height: CGFloat = 28, font: Font = Theme.fontStrong,
                          minWidth: CGFloat? = nil, action: @escaping () -> Void) -> PillButton {
        PillButton(title: title, fill: Theme.fieldFill, ink: Theme.text, height: height, font: font,
                   minWidth: minWidth, action: action)
    }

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
                .frame(minWidth: minWidth ?? height)
                .frame(height: height)
                .background(Capsule().fill(fill))
                .contentShape(Capsule())
        }
        .buttonStyle(HoverButtonStyle(radius: height / 2))
    }
}

/// A text-only button in the secondary ink, for an action that should not draw the eye (Remove).
struct QuietButton: View {
    var title: String
    var height: CGFloat = 28
    var action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(Theme.secondary)
                .lineLimit(1)
                .fixedSize()
                .padding(.horizontal, 8)
                .frame(height: height)
                .contentShape(Rectangle())
        }
        .buttonStyle(HoverButtonStyle(radius: 6))
    }
}
