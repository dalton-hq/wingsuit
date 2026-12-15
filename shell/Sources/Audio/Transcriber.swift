import AVFoundation
import Foundation
import Speech

// Streaming speech to text with Apple's DictationTranscriber (reference §0.1, §2): word-by-word
// partials about every 240 ms, the first ~730 ms after speech starts, and it hears "Q4". It never
// finalizes on its own while silence flows, so the shell finalizes on ⌥Space release, at the end of a
// hands-free session, and when the core sends `stt.finalize` (its end-of-turn, carrying the turn end's
// capture time: the shell finalizes by time, never by utterance number).
//
// One analyzer lives for the whole process (`modelRetention: .processLifetime`), prepared at launch so
// the first utterance does not pay the 0.5–2.4 s cold start. Audio is fed only while the mic is open;
// the analyzer's timeline is the audio fed, back to back.
//
// No Speech Recognition permission is needed (reference §4); only the microphone is.

/// Turns the transcriber's results into Wingsuit's utterances. Pure.
///
/// - A result is either volatile (may still change) or final for its audio range. Finals arrive in
///   segments, so the utterance text is the finals so far plus the latest volatile text.
/// - Every change goes out as a partial carrying the whole utterance text so far.
/// - `finish` closes the utterance with a final and moves to the next number. Utterances count from 1,
///   like the core's transcript player. An utterance with no words ends without a final and keeps its
///   number.
/// - Results for audio before the last `finish` boundary belong to an utterance already sent; they are
///   dropped.
struct TranscriptAssembler {
    enum Event: Equatable {
        case partial(utterance: UInt64, text: String)
        case final(utterance: UInt64, text: String)
    }

    private(set) var utterance: UInt64 = 1
    private var committed = ""
    private var volatile = ""
    private var lastSent: String?
    private var closedThroughSec = -Double.infinity

    /// One transcriber result. `endSec` is where its audio range ends on the analyzer's timeline.
    mutating func result(text: String, isFinal: Bool, endSec: Double) -> Event? {
        if endSec <= closedThroughSec { return nil }
        if isFinal {
            committed = Self.join(committed, text)
            volatile = ""
        } else {
            volatile = text.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        let full = Self.join(committed, volatile)
        guard full != lastSent else { return nil }
        lastSent = full
        return .partial(utterance: utterance, text: full)
    }

    /// Ends the utterance: everything up to `boundarySec` (the audio fed so far) is final.
    mutating func finish(boundarySec: Double) -> Event? {
        let full = Self.join(committed, volatile)
        committed = ""
        volatile = ""
        lastSent = nil
        closedThroughSec = max(closedThroughSec, boundarySec)
        guard !full.isEmpty else { return nil }
        defer { utterance += 1 }
        return .final(utterance: utterance, text: full)
    }

    /// A fresh analyzer starts its timeline at 0 s. The text in progress belonged to the old one and
    /// is dropped; the utterance number goes on, so the core never sees a number twice.
    mutating func newTimeline() {
        committed = ""
        volatile = ""
        lastSent = nil
        closedThroughSec = -Double.infinity
    }

    /// Joins transcript segments with one space, but none before punctuation.
    static func join(_ a: String, _ b: String) -> String {
        let a = a.trimmingCharacters(in: .whitespacesAndNewlines)
        let b = b.trimmingCharacters(in: .whitespacesAndNewlines)
        if a.isEmpty { return b }
        if b.isEmpty { return a }
        if let c = b.first, ".,!?;:".contains(c) { return a + b }
        return a + " " + b
    }
}

/// Which engine transcribes, as the core's `stt.engine` says, and when Apple's transcriber starts or
/// stops. Pure. Nothing runs until the core has said: with Voxtral the core transcribes the audio
/// itself, so Apple's transcriber would only cost memory and CPU.
struct SttSwitch: Equatable {
    enum Effect: Equatable {
        /// Warm Apple's transcriber and feed it the mic.
        case start
        /// Stop feeding it and let it go cold.
        case stop
    }

    /// nil until the core says.
    private(set) var engine: SttEngine?

    var appleActive: Bool { engine == .apple }

    mutating func set(_ next: SttEngine) -> Effect? {
        let was = appleActive
        engine = next
        switch (was, appleActive) {
        case (false, true): return .start
        case (true, false): return .stop
        default: return nil
        }
    }
}

/// Where captured audio sits on the analyzer's timeline. Pure.
///
/// The analyzer's timeline is the audio fed, back to back, so a mic that was closed for a while leaves
/// no gap in it. Each span is a run of chunks captured back to back; inside one, a capture time maps
/// to analyzer seconds one to one.
struct AudioTimeline: Equatable {
    struct Span: Equatable {
        var captureNs: UInt64
        var startSec: Double
        var durationSec: Double
        var endCaptureNs: UInt64 { captureNs + UInt64((durationSec * 1e9).rounded()) }
    }

    /// Chunks closer than this to the previous span's end continue it.
    static let joinToleranceNs: UInt64 = 2_000_000
    /// Seconds closer than this are the same instant (sums of chunk lengths drift in the last bits).
    static let epsilonSec = 1e-6

    private(set) var spans: [Span] = []
    /// The end of the audio fed so far, in analyzer seconds.
    private(set) var endSec: Double = 0

    /// `frames` analyzer frames at `rate`, whose first sample was captured at `captureNs`.
    mutating func append(captureNs: UInt64, frames: Int, rate: Double) {
        guard frames > 0, rate > 0 else { return }
        let d = Double(frames) / rate
        if var last = spans.last {
            let end = last.endCaptureNs
            let gap = captureNs > end ? captureNs - end : end - captureNs
            if gap <= Self.joinToleranceNs {
                last.durationSec += d
                spans[spans.count - 1] = last
                endSec += d
                return
            }
        }
        spans.append(Span(captureNs: captureNs, startSec: endSec, durationSec: d))
        endSec += d
    }

    /// The analyzer time of capture time `ns`. A time in a gap (the mic was closed) maps to the start
    /// of the audio after it; a time past everything fed maps to the end.
    func seconds(atCaptureNs ns: UInt64) -> Double {
        for s in spans {
            if ns < s.captureNs { return s.startSec }
            if ns <= s.endCaptureNs {
                return min(s.startSec + Double(ns - s.captureNs) / 1e9, s.startSec + s.durationSec)
            }
        }
        return endSec
    }

    /// The capture time of the first sample at or after analyzer time `sec`; nil when nothing was fed
    /// from there on.
    func captureNs(atSec sec: Double) -> UInt64? {
        for s in spans where sec < s.startSec + s.durationSec - Self.epsilonSec {
            let into = max(0, sec - s.startSec)
            return s.captureNs + UInt64((into * 1e9).rounded())
        }
        return nil
    }

    /// Forgets spans that end at or before `sec` (audio already in a sent utterance).
    mutating func prune(before sec: Double) {
        spans.removeAll { $0.startSec + $0.durationSec <= sec + Self.epsilonSec }
    }
}

/// Decides how far each finalize goes. Pure.
///
/// - A release (⌥Space up, a hands-free session's end, the end of a file) finalizes all audio fed.
/// - The core's turn end finalizes the open utterance only if that utterance's first sample was
///   captured at or before the turn end; then it finalizes through the turn end's audio time. A turn
///   end for audio a release already finalized (or is finalizing) is dropped.
/// - A request whose audio is already covered by a finalize in flight joins it (returns nil).
struct FinalizePlanner: Equatable {
    var timeline = AudioTimeline()
    /// Audio before this is in an utterance already final.
    private(set) var closedThroughSec: Double = 0
    /// A finalize in flight through here.
    private(set) var pendingSec: Double?

    /// Where the open utterance starts on the analyzer's timeline.
    var openStartSec: Double { max(closedThroughSec, pendingSec ?? 0) }

    mutating func release() -> Double? {
        take(timeline.endSec)
    }

    mutating func turnEnd(throughNs: UInt64) -> Double? {
        let start = openStartSec
        guard let first = timeline.captureNs(atSec: start), first <= throughNs else { return nil }
        return take(min(timeline.seconds(atCaptureNs: throughNs), timeline.endSec))
    }

    /// A finalize through `sec` is done.
    mutating func finished(sec: Double) {
        closedThroughSec = max(closedThroughSec, sec)
        if let p = pendingSec, p <= closedThroughSec { pendingSec = nil }
        timeline.prune(before: closedThroughSec)
    }

    private mutating func take(_ target: Double) -> Double? {
        guard target > openStartSec + AudioTimeline.epsilonSec else { return nil }
        pendingSec = target
        return target
    }
}

/// A small lock for state shared between the audio thread, the result reader and the callback queue.
final class Locked<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: T
    init(_ value: T) { self.value = value }
    func with<R>(_ body: (inout T) -> R) -> R {
        lock.lock()
        defer { lock.unlock() }
        return body(&value)
    }
}

/// Runs async jobs one at a time, in the order they were given: each starts once the one before
/// it has finished. Starting and stopping Apple's transcriber go through one, so a quick
/// apple → voxtral → apple can't end the session after the warm-up.
final class SerialTasks: @unchecked Sendable {
    private let last = Locked<Task<Void, Never>?>(nil)

    func run(_ job: @escaping @Sendable () async -> Void) {
        last.with { last in
            let previous = last
            last = Task.detached {
                await previous?.value
                await job()
            }
        }
    }
}

/// A value handed across threads as is. Use only for values that one thread owns at a time.
struct Unchecked<T>: @unchecked Sendable {
    let value: T
}

/// The streaming transcriber. Callbacks run on `callbackQueue` (main by default).
///
/// Thread safety (hence `@unchecked Sendable`): `feed` runs on the audio thread, results arrive on a
/// task, and callbacks on `callbackQueue`. The assembler is only touched on `callbackQueue`; the engine,
/// status and fed-sample count sit behind locks; the callbacks are set once before audio flows.
final class Transcriber: @unchecked Sendable {
    /// The whole utterance text so far, each time it changes.
    var onPartial: (UInt64, String) -> Void = { _, _ in }
    /// The utterance's final text; the next utterance number follows.
    var onFinal: (UInt64, String) -> Void = { _, _ in }

    enum Status: Equatable { case cold, warming, ready, failed(String) }

    let callbackQueue: DispatchQueue
    private let log = Log("stt")
    /// Only touched on `callbackQueue`.
    private var assembler = TranscriptAssembler()

    private struct Engine {
        var analyzer: SpeechAnalyzer
        var input: AsyncStream<AnalyzerInput>.Continuation
        var format: AVAudioFormat
        /// Converts 16 kHz Int16 mono when the analyzer wants something else (feeding the wrong format
        /// crashes, reference §10.1).
        var adapter: PCMConverter?
        var reader: Task<Void, Never>
    }

    private let engine = Locked<Engine?>(nil)
    private let status = Locked<Status>(.cold)
    /// The analyzer's timeline and how far each finalize goes.
    private let planner = Locked(FinalizePlanner())
    /// The latest finalize; the next one waits for it, so finishes happen in order.
    private let lastFinalize = Locked<Task<Void, Never>?>(nil)

    /// How long a finalize may take before the utterance is closed with what has arrived. The verified
    /// figure is 56–240 ms (reference §3); this only guards against a stalled analyzer.
    static let finalizeTimeoutNs: UInt64 = 1_500_000_000

    init(callbackQueue: DispatchQueue = .main) {
        self.callbackQueue = callbackQueue
    }

    var currentStatus: Status { status.with { $0 } }

    /// Installs the locale's model on first run (unless `install` is false: then a missing model is a
    /// failure), then prepares one analyzer so the first utterance is fast. Safe to call again after a
    /// failure.
    func warm(install: Bool = true) async {
        let proceed = status.with { s -> Bool in
            if s == .warming || s == .ready { return false }
            s = .warming
            return true
        }
        guard proceed else { return }
        do {
            let locale = await DictationTranscriber.supportedLocale(equivalentTo: Locale.current)
                ?? Locale(identifier: "en-US")
            let module = DictationTranscriber(locale: locale, contentHints: [.shortForm],
                                              transcriptionOptions: [.punctuation],
                                              reportingOptions: [.volatileResults, .frequentFinalization],
                                              attributeOptions: [.audioTimeRange])
            let installed = await AssetInventory.status(forModules: [module]) == .installed
            if !installed && !install { throw TranscriberError.notInstalled }
            if !installed, let request = try await AssetInventory.assetInstallationRequest(supporting: [module]) {
                log.info("installing the speech model for \(locale.identifier)")
                try await request.downloadAndInstall()
            }
            guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [module]) else {
                throw TranscriberError.noModel
            }
            let analyzer = SpeechAnalyzer(modules: [module],
                                          options: .init(priority: .userInitiated, modelRetention: .processLifetime))
            try await analyzer.prepareToAnalyze(in: format)
            let (stream, input) = AsyncStream.makeStream(of: AnalyzerInput.self)
            let reader = Task { [weak self] in
                do {
                    for try await r in module.results {
                        let end = r.range.end
                        let endSec = end.isValid && end.isNumeric ? end.seconds : Double.infinity
                        self?.deliver(text: String(r.text.characters), isFinal: r.isFinal, endSec: endSec)
                    }
                } catch {
                    self?.fail("results ended: \(error)")
                }
            }
            try await analyzer.start(inputSequence: stream)
            let adapter = Self.isPCM16kMono(format) ? nil : PCMConverter(from: PCMConverter.pcm16k, to: format)
            // The new analyzer's timeline starts at 0 s: reset before any audio reaches it.
            planner.with { $0 = FinalizePlanner() }
            await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
                callbackQueue.async { [self] in
                    assembler.newTimeline()
                    done.resume()
                }
            }
            engine.with { $0 = Engine(analyzer: analyzer, input: input, format: format, adapter: adapter, reader: reader) }
            status.with { $0 = .ready }
            log.info("transcriber ready: \(locale.identifier), \(format)")
        } catch {
            fail("warm-up failed: \(error)")
        }
    }

    /// Feeds 16 kHz mono PCM16 (a mic chunk) whose first sample was captured at `tNs`. Thread-safe;
    /// dropped until the transcriber is ready.
    func feed(_ samples: [Int16], tNs: UInt64) {
        guard !samples.isEmpty, let e = engine.with({ $0 }) else { return }
        guard let pcm = AVAudioPCMBuffer(pcmFormat: PCMConverter.pcm16k, frameCapacity: AVAudioFrameCount(samples.count))
        else { return }
        pcm.frameLength = AVAudioFrameCount(samples.count)
        samples.withUnsafeBufferPointer { pcm.int16ChannelData![0].update(from: $0.baseAddress!, count: samples.count) }
        let buffer: AVAudioPCMBuffer
        if let adapter = e.adapter {
            guard let converted = try? adapter.convert(pcm) else { return }
            buffer = converted
        } else {
            buffer = pcm
        }
        planner.with { $0.timeline.append(captureNs: tNs, frames: Int(buffer.frameLength), rate: e.format.sampleRate) }
        e.input.yield(AnalyzerInput(buffer: buffer))
    }

    /// Finalizes the current utterance (⌥Space released, session over).
    func finalize() {
        guard let through = planner.with({ $0.release() }) else { return }
        run(through: through)
    }

    /// The core's `stt.finalize`: finalizes the open utterance through the turn end's capture time,
    /// unless that utterance started after the turn end (it is already final). `utterance` is the
    /// core's echo of the latest partial's number, for the log only.
    func finalize(throughNs: UInt64, utterance: UInt64) {
        guard let through = planner.with({ $0.turnEnd(throughNs: throughNs) }) else {
            log.debug("stt.finalize for utterance \(utterance) names audio already final")
            return
        }
        run(through: through)
    }

    /// Finalizes and returns after `onFinal` has run (or after deciding there was nothing to send).
    func finalizeAndWait() async {
        finalize()
        await lastFinalize.with({ $0 })?.value
    }

    /// Finalizes through `sec` after any finalize already running.
    private func run(through sec: Double) {
        lastFinalize.with { last in
            let previous = last
            last = Task { [self] in
                await previous?.value
                await finalizeNow(through: sec)
            }
        }
    }

    private func finalizeNow(through sec: Double) async {
        if let e = engine.with({ $0 }) {
            let time = CMTime(value: CMTimeValue((sec * e.format.sampleRate).rounded()),
                              timescale: CMTimeScale(e.format.sampleRate))
            let ok = await Self.withTimeout(ns: Self.finalizeTimeoutNs) {
                try await e.analyzer.finalize(through: time)
            }
            if !ok { log.error("finalize did not finish within \(Self.finalizeTimeoutNs / 1_000_000) ms") }
            // finalize returns once the finals are published; give the reader a moment to hand them over.
            try? await Task.sleep(nanoseconds: 30_000_000)
        }
        planner.with { $0.finished(sec: sec) }
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            callbackQueue.async { [self] in
                if case let .final(u, text)? = assembler.finish(boundarySec: sec) { onFinal(u, text) }
                done.resume()
            }
        }
    }

    /// End of input (the file is done): finishes the session through the last sample fed, the verified
    /// path for a stream that stops (reference §2), and returns after `onFinal`. The transcriber is
    /// cold afterwards.
    func finishAndWait() async {
        await lastFinalize.with({ $0 })?.value
        let boundary = planner.with { $0.timeline.endSec }
        let e = engine.with { e -> Engine? in
            let old = e
            e = nil
            return old
        }
        if let e {
            e.input.finish()
            do {
                try await e.analyzer.finalizeAndFinishThroughEndOfInput()
            } catch {
                log.error("finish failed: \(error)")
            }
            await e.reader.value  // the results stream ends with the session
        }
        status.with { $0 = .cold }
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            callbackQueue.async { [self] in
                if case let .final(u, text)? = assembler.finish(boundarySec: boundary) { onFinal(u, text) }
                done.resume()
            }
        }
    }

    private func deliver(text: String, isFinal: Bool, endSec: Double) {
        callbackQueue.async { [self] in
            if case let .partial(u, t)? = assembler.result(text: text, isFinal: isFinal, endSec: endSec) {
                onPartial(u, t)
            }
        }
    }

    /// An error from a module ends the session (reference §2): drop the engine so the next warm-up
    /// builds a new one.
    private func fail(_ message: String) {
        log.error(message)
        let old = engine.with { e -> Engine? in
            let old = e
            e = nil
            return old
        }
        old?.input.finish()
        status.with { $0 = .failed(message) }
    }

    /// Runs `body`, giving up after `ns`. True when it finished in time without throwing. Unstructured
    /// tasks, so a body that ignores cancellation cannot hold the caller past the timeout.
    static func withTimeout(ns: UInt64, _ body: @escaping @Sendable () async throws -> Void) async -> Bool {
        await withCheckedContinuation { (c: CheckedContinuation<Bool, Never>) in
            let pending = Locked<CheckedContinuation<Bool, Never>?>(c)
            let resume: @Sendable (Bool) -> Void = { ok in
                pending.with { p in
                    p?.resume(returning: ok)
                    p = nil
                }
            }
            Task { resume((try? await body()) != nil) }
            Task {
                try? await Task.sleep(nanoseconds: ns)
                resume(false)
            }
        }
    }

    static func isPCM16kMono(_ f: AVAudioFormat) -> Bool {
        f.commonFormat == .pcmFormatInt16 && f.sampleRate == 16_000 && f.channelCount == 1
    }
}

enum TranscriberError: Error {
    /// No audio format: the locale's model is not installed for this app.
    case noModel
    /// The locale's model is not installed and installing was not allowed.
    case notInstalled
}
