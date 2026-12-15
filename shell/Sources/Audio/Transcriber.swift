import AVFoundation
import Foundation
import Speech

// Streaming speech to text with Apple's DictationTranscriber (reference §0.1, §2): word-by-word
// partials about every 240 ms, the first ~730 ms after speech starts, and it hears "Q4". It never
// finalizes on its own while silence flows, so the shell finalizes on ⌥Space release, at the end of a
// hands-free session, and when the core sends `stt.finalize` (its end-of-turn).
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

    /// Whether the core's `stt.finalize` for `utterance` applies. The core echoes the number from the
    /// shell's latest `transcript.partial`; a number below the current one names an utterance that is
    /// already final (⌥Space was released first), so it is stale.
    func acceptsFinalize(utterance u: UInt64) -> Bool { u >= utterance }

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
    /// Audio handed to the analyzer so far, in analyzer-format frames: the analyzer's timeline.
    private let fed = Locked<(frames: Int64, rate: Double)>((0, 16_000))

    /// The end of the audio fed so far, in seconds and as the analyzer's time.
    private var fedEnd: (seconds: Double, time: CMTime) {
        fed.with { f in (Double(f.frames) / f.rate, CMTime(value: f.frames, timescale: CMTimeScale(f.rate))) }
    }

    /// How long a finalize may take before the utterance is closed with what has arrived. The verified
    /// figure is 56–240 ms (reference §3); this only guards against a stalled analyzer.
    static let finalizeTimeoutNs: UInt64 = 1_500_000_000

    init(callbackQueue: DispatchQueue = .main) {
        self.callbackQueue = callbackQueue
    }

    var currentStatus: Status { status.with { $0 } }

    /// Installs the locale's model on first run, then prepares one analyzer so the first utterance
    /// is fast. Safe to call again after a failure.
    func warm() async {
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
            if await AssetInventory.status(forModules: [module]) != .installed,
               let request = try await AssetInventory.assetInstallationRequest(supporting: [module]) {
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
            engine.with { $0 = Engine(analyzer: analyzer, input: input, format: format, adapter: adapter, reader: reader) }
            fed.with { $0 = (0, format.sampleRate) }
            status.with { $0 = .ready }
            log.info("transcriber ready: \(locale.identifier), \(format)")
        } catch {
            fail("warm-up failed: \(error)")
        }
    }

    /// Feeds 16 kHz mono PCM16 (a mic chunk). Thread-safe; dropped until the transcriber is ready.
    func feed(_ samples: [Int16]) {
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
        fed.with { $0.frames += Int64(buffer.frameLength) }
        e.input.yield(AnalyzerInput(buffer: buffer))
    }

    /// Finalizes the current utterance (⌥Space released, session over, end of a file).
    func finalize() {
        Task { await finalizeAndWait() }
    }

    /// The core's `stt.finalize`: finalizes unless that utterance is already final.
    func finalize(utterance: UInt64) {
        callbackQueue.async { [self] in
            guard assembler.acceptsFinalize(utterance: utterance) else {
                log.debug("stale stt.finalize for utterance \(utterance)")
                return
            }
            finalize()
        }
    }

    /// Finalizes and returns after `onFinal` has run (or after deciding there was nothing to send).
    func finalizeAndWait() async {
        let (boundary, through) = fedEnd
        if let analyzer = engine.with({ $0?.analyzer }) {
            // Through the last sample fed, not just what the analyzer has taken so far: the mic's last
            // chunks were queued a moment ago and hold the end of the last word.
            let ok = await Self.withTimeout(ns: Self.finalizeTimeoutNs) {
                try await analyzer.finalize(through: through)
            }
            if !ok { log.error("finalize did not finish within \(Self.finalizeTimeoutNs / 1_000_000) ms") }
            // finalize returns once the finals are published; give the reader a moment to hand them over.
            try? await Task.sleep(nanoseconds: 30_000_000)
        }
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            callbackQueue.async { [self] in
                if case let .final(u, text)? = assembler.finish(boundarySec: boundary) { onFinal(u, text) }
                done.resume()
            }
        }
    }

    /// End of input (the file is done): finishes the session through the last sample fed, the verified
    /// path for a stream that stops (reference §2), and returns after `onFinal`. The transcriber is
    /// cold afterwards.
    func finishAndWait() async {
        let boundary = fedEnd.seconds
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
}
