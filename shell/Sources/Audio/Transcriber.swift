import AppKit
import AVFoundation
import Foundation
import Speech

// Streaming speech to text with Apple's DictationTranscriber (reference §0.1, §2): word-by-word
// partials about every 240 ms, the first ~730 ms after speech starts, and it hears "Q4". It never
// finalizes on its own while silence flows, so the shell finalizes on ⌥Space release, at the end of a
// hands-free session, and when the core sends `stt.finalize` (its end-of-turn, carrying the turn end's
// capture time: the shell finalizes by time, never by utterance number).
//
// The model stays warm for the process lifetime. A continuous stream finalizes by capture
// time. Closing the mic ends its input sequence, drains all results and prepares the next
// stream. A timed finalize at the very last sample can wait for a buffer that never comes.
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

    /// Stop retires a partial the pilot may have already seen. A new
    /// utterance must not amend or execute the stopped one.
    mutating func cancel() {
        if lastSent != nil { utterance += 1 }
        newTimeline()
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

/// At launch the mic can beat the on-device analyzer. Keep the first three
/// seconds (96 kB of 16 kHz mono PCM16) in memory, in capture order. Dropping
/// a prefix could turn "don't send" into "send", so overflow silences the
/// entire utterance until release, cancellation or a turn boundary.
struct StartupAudio {
    static let limit = 3 * 16_000
    private var chunks: [AudioChunk] = []
    private var samples = 0
    private var firstNs: UInt64?
    private(set) var overflow = false

    mutating func push(_ chunk: AudioChunk) {
        guard !overflow, !chunk.samples.isEmpty else { return }
        if firstNs == nil { firstNs = chunk.tNs }
        guard chunk.samples.count <= Self.limit - samples else {
            chunks.removeAll()
            overflow = true
            return
        }
        chunks.append(chunk)
        samples += chunk.samples.count
    }

    mutating func take() -> [AudioChunk] {
        guard !overflow else { return [] }
        defer { self = StartupAudio() }
        return chunks
    }

    /// Ignore a stale turn-end receipt for an earlier hold.
    mutating func discard(throughNs: UInt64? = nil) -> Bool {
        if let throughNs, let firstNs, firstNs > throughNs { return false }
        let lost = overflow || !chunks.isEmpty
        self = StartupAudio()
        return lost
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

    private var suspended = false
    var appleActive: Bool { engine == .apple && !suspended }

    mutating func set(_ next: SttEngine?) -> Effect? {
        let was = appleActive
        engine = next
        return change(from: was)
    }

    mutating func suspend(_ value: Bool) -> Effect? {
        let was = appleActive
        suspended = value
        return change(from: was)
    }

    private func change(from was: Bool) -> Effect? {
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

    struct Plan {
        let through: Double
        let endInput: Bool
    }

    mutating func plan(micClosed: Bool, throughNs: UInt64?) -> Plan? {
        if let throughNs {
            return turnEnd(throughNs: throughNs).map { Plan(through: $0, endInput: false) }
        }
        // A turn-end can arrive just before release. The timed operation
        // cannot finish without another buffer, even at the same timestamp.
        if micClosed, let pendingSec, abs(pendingSec - timeline.endSec) <= AudioTimeline.epsilonSec {
            return Plan(through: pendingSec, endInput: true)
        }
        return release().map { Plan(through: $0, endInput: micClosed) }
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

    /// Only one stream can accept captured audio. Startup drain, normal feed,
    /// and finalization share a lock so a new chunk cannot overtake the queue.
    /// Session identity also guards callbacks already posted when Stop arrived.
    private struct Session {
        let id = UUID()
        var engine: Engine?
        var status: Status = .cold
        var startup = StartupAudio()
        var planner = FinalizePlanner()
        var lastFinalize: Task<Void, Never>?
    }
    private let session = Locked(Session())

    /// How long a finalize may take before the utterance is closed with what has arrived. The verified
    /// figure is 56–240 ms (reference §3); this only guards against a stalled analyzer.
    static let finalizeTimeoutNs: UInt64 = 1_500_000_000

    init(callbackQueue: DispatchQueue = .main) {
        self.callbackQueue = callbackQueue
    }

    var currentStatus: Status { session.with { $0.status } }

    /// Jobs queued before a switch, sleep or Stop belong to the old stream.
    func prepare(on jobs: SerialTasks) {
        let id = session.with { $0.id }
        jobs.run { [self] in await warm(install: true, ifCurrent: id) }
    }

    /// App names as people say them: "T3 Code (Beta)" is "T3 Code".
    static func spokenNames(_ apps: [String]) -> [String] {
        apps.map { $0.prefix { $0 != "(" }.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    }

    /// Installs the locale's model on first run (unless `install` is false: then a missing model is a
    /// failure), then prepares one analyzer so the first utterance is fast. Safe to call again after a
    /// failure.
    func warm(install: Bool = true) async {
        await warm(install: install, ifCurrent: nil)
    }

    private func warm(install: Bool, ifCurrent expected: UUID?) async {
        let id = session.with { s -> UUID? in
            if let expected, s.id != expected { return nil }
            if s.status == .warming || s.status == .ready { return nil }
            s.status = .warming
            return s.id
        }
        guard let id else { return }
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
            // An unusual app name ("T3 Code") is heard wrong unless the model is told to expect it.
            let context = AnalysisContext()
            let open = NSWorkspace.shared.runningApplications.filter { $0.activationPolicy == .regular }
            context.contextualStrings = [.general: Self.spokenNames(open.compactMap(\.localizedName))]
            // Speech still works without the names.
            try? await analyzer.setContext(context)
            try await analyzer.prepareToAnalyze(in: format)
            let (stream, input) = AsyncStream.makeStream(of: AnalyzerInput.self)
            let reader = Task { [weak self] in
                do {
                    for try await r in module.results {
                        let end = r.range.end
                        let endSec = end.isValid && end.isNumeric ? end.seconds : Double.infinity
                        self?.deliver(text: String(r.text.characters), isFinal: r.isFinal, endSec: endSec, id: id)
                    }
                } catch {
                    self?.fail("results ended: \(error)", id: id)
                }
            }
            try await analyzer.start(inputSequence: stream)
            let adapter = Self.isPCM16kMono(format) ? nil : PCMConverter(from: PCMConverter.pcm16k, to: format)
            // The new analyzer starts at 0 s. Do not revive a session that
            // was cancelled while the framework prepared its model.
            await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
                callbackQueue.async { [self] in
                    if session.with({ $0.id == id }) { assembler.newTimeline() }
                    done.resume()
                }
            }
            let e = Engine(analyzer: analyzer, input: input, format: format, adapter: adapter, reader: reader)
            let installedEngine = session.with { s -> Bool in
                guard s.id == id else { return false }
                s.engine = e
                for chunk in s.startup.take() { Self.submit(chunk, to: e, planner: &s.planner) }
                s.status = .ready
                return true
            }
            guard installedEngine else {
                input.finish()
                await analyzer.cancelAndFinishNow()
                return
            }
            log.info("transcriber ready: \(locale.identifier), \(format)")
        } catch {
            fail("warm-up failed: \(error)", id: id)
        }
    }

    /// Only the selected engine receives mic input. A file always warms first.
    func feed(_ samples: [Int16], tNs: UInt64) {
        guard !samples.isEmpty else { return }
        let chunk = AudioChunk(tNs: tNs, samples: samples)
        session.with { s in
            guard !s.startup.overflow else { return }
            if let e = s.engine {
                Self.submit(chunk, to: e, planner: &s.planner)
            } else if s.status == .cold || s.status == .warming {
                s.startup.push(chunk)
            }
        }
    }

    private static func submit(_ chunk: AudioChunk, to e: Engine, planner: inout FinalizePlanner) {
        let samples = chunk.samples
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
        planner.timeline.append(captureNs: chunk.tNs, frames: Int(buffer.frameLength), rate: e.format.sampleRate)
        e.input.yield(AnalyzerInput(buffer: buffer))
    }

    /// True when release beat warm-up and the user needs to repeat the command.
    /// Captured audio is never kept waiting for a model after listening ends.
    @discardableResult
    func finalize(micClosed: Bool = true) -> Bool { close(throughNs: nil, micClosed: micClosed) }

    /// The core's turn-end refers to the capture clock. The utterance number
    /// may still name the preceding command before the first words arrive.
    @discardableResult
    func finalize(throughNs: UInt64, utterance: UInt64) -> Bool { close(throughNs: throughNs) }

    private func close(throughNs: UInt64?, micClosed: Bool = false) -> Bool {
        session.with { s in
            if s.startup.discard(throughNs: throughNs) { return true }
            guard let e = s.engine else { return false }
            guard let plan = s.planner.plan(micClosed: micClosed, throughNs: throughNs) else { return false }
            let previous = s.lastFinalize
            let id = s.id
            if plan.endInput {
                // Stop accepting input on this stream synchronously. A new
                // press may arrive before the final result has been read.
                e.input.finish()
                s.engine = nil
                s.status = .warming
            }
            s.lastFinalize = Task { [self] in
                if plan.endInput {
                    // Closing the stream releases any timed call blocked on
                    // new input. Only the drain owns the final from here.
                    guard session.with({ $0.id == id }) else { return }
                    await drain(e, through: plan.through, id: id)
                } else {
                    await previous?.value
                    guard session.with({ $0.id == id && $0.engine != nil }) else { return }
                    await finalizeNow(e, through: plan.through, id: id)
                }
            }
            return false
        }
    }

    /// Wait for the callbacks scheduled by this release.
    func finalizeAndWait() async {
        finalize()
        await session.with({ $0.lastFinalize })?.value
    }

    /// No next buffer is coming. Use the same complete-input API as file
    /// replay and await the reader so even a final-only word is included.
    private func drain(_ e: Engine, through sec: Double, id: UUID) async {
        let ok = await Self.withTimeout(ns: Self.finalizeTimeoutNs) {
            try await e.analyzer.finalizeAndFinishThroughEndOfInput()
            await e.reader.value
        }
        guard session.with({ $0.id == id }) else { return }
        if ok {
            await complete(boundary: sec, id: id)
        } else {
            log.error("speech stream did not finish")
            Task { await e.analyzer.cancelAndFinishNow() }
        }
        let next = session.with { s -> UUID? in
            guard s.id == id else { return nil }
            if !ok { callbackQueue.async { [self] in assembler.cancel() } }
            s = Session(startup: s.startup)
            return s.id
        }
        if let next { Task { await warm(install: false, ifCurrent: next) } }
    }

    /// Hands-free listening continues on the current analyzer.
    private func finalizeNow(_ e: Engine, through sec: Double, id: UUID) async {
        let time = CMTime(value: CMTimeValue((sec * e.format.sampleRate).rounded()),
                          timescale: CMTimeScale(e.format.sampleRate))
        let ok = await Self.withTimeout(ns: Self.finalizeTimeoutNs) {
            try await e.analyzer.finalize(through: time)
        }
        guard session.with({ $0.id == id && $0.engine != nil }) else { return }
        guard ok else {
            fail("speech finalization failed or timed out", id: id)
            return
        }
        // The framework has published its finals. Let the reader enqueue them.
        try? await Task.sleep(nanoseconds: 30_000_000)
        await complete(boundary: sec, id: id, streaming: true)
    }

    private func complete(boundary: Double, id: UUID, streaming: Bool = false) async {
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            callbackQueue.async { [self] in
                defer { done.resume() }
                let current = session.with { s -> Bool in
                    guard s.id == id, !streaming || s.engine != nil else { return false }
                    s.planner.finished(sec: boundary)
                    return true
                }
                if current, case let .final(u, text)? = assembler.finish(boundarySec: boundary) { onFinal(u, text) }
            }
        }
    }

    /// File input has a real end. Finish it and await the reader before
    /// publishing the final. Stop and engine changes use cancel() instead.
    func finishAndWait() async {
        await session.with({ $0.lastFinalize })?.value
        let (id, e, boundary) = session.with { ($0.id, $0.engine, $0.planner.timeline.endSec) }
        if let e {
            e.input.finish()
            do {
                try await e.analyzer.finalizeAndFinishThroughEndOfInput()
            } catch {
                log.error("finish failed: \(error)")
            }
            await e.reader.value
        }
        await complete(boundary: boundary, id: id)
        session.with { if $0.id == id { $0 = Session() } }
    }

    private func deliver(text: String, isFinal: Bool, endSec: Double, id: UUID) {
        callbackQueue.async { [self] in
            guard session.with({ $0.id == id }) else { return }
            if case let .partial(u, t)? = assembler.result(text: text, isFinal: isFinal, endSec: endSec) {
                onPartial(u, t)
            }
        }
    }

    /// Discard pending input synchronously. Even a delayed warm-up, reader or
    /// finalize from this stream can no longer publish a command.
    func cancel() { invalidate() }

    private func fail(_ message: String, id: UUID) {
        log.error(message)
        invalidate(id: id, status: .failed(message))
    }

    private func invalidate(id: UUID? = nil, status: Status = .cold) {
        let old = session.with { s -> Engine? in
            if let id, s.id != id { return nil }
            let old = s.engine
            s.lastFinalize?.cancel()
            s = Session(status: status)
            callbackQueue.async { [self] in assembler.cancel() }
            return old
        }
        old?.input.finish()
        if let old { Task { await old.analyzer.cancelAndFinishNow() } }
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
