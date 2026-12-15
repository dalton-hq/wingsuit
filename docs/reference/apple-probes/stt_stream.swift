// Wingsuit probe: stream a WAV into SpeechAnalyzer + SpeechTranscriber in real-time-paced
// buffers and measure latency.
//
// Build (with the CLT overlay on this Mac):
//   swiftc -swift-version 6 -parse-as-library -O \
//     -vfsoverlay overlay.yaml -Xcc -ivfsoverlay -Xcc overlay.yaml stt_stream.swift -o stt_stream
// Run:
//   ./stt_stream x.wav [--context "Q4,totals"] [--lead 0.5] [--trail 0.0] [--chunk-ms 32] [--preset progressive|timeIndexedProgressive|custom|volatile|transcription]
//                      [--dictation] [--dual] [--no-prepare] [--finalize-at-speech-end] [--finalize-delay S] [--runs N] [--quiet]
import Foundation
import Speech
import AVFoundation

@inline(__always) func uptimeNs() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }
func ms(_ ns: UInt64, from base: UInt64) -> Double { Double(Int64(bitPattern: ns &- base)) / 1e6 }
func sec(_ t: CMTime) -> Double { t.isValid && t.isNumeric ? t.seconds : .nan }

/// Small lock box so tasks can share timing state in Swift 6 mode.
final class Locked<T>: @unchecked Sendable {
    private let lock = NSLock(); private var value: T
    init(_ v: T) { value = v }
    func with<R>(_ f: (inout T) -> R) -> R { lock.lock(); defer { lock.unlock() }; return f(&value) }
}

/// Converts arbitrary PCM buffers (e.g. 48 kHz Float32 mic, or file format) to the analyzer format.
/// Uses the block API so sample-rate conversion works; primeMethod = .none keeps CMTime sample-accurate.
final class PCMConverter {
    let converter: AVAudioConverter
    let outFormat: AVAudioFormat
    init?(from inFormat: AVAudioFormat, to outFormat: AVAudioFormat) {
        guard let c = AVAudioConverter(from: inFormat, to: outFormat) else { return nil }
        c.primeMethod = .none
        converter = c; self.outFormat = outFormat
    }
    func convert(_ input: AVAudioPCMBuffer) throws -> AVAudioPCMBuffer {
        let ratio = outFormat.sampleRate / input.format.sampleRate
        let cap = AVAudioFrameCount((Double(input.frameLength) * ratio).rounded(.up)) + 16
        guard let out = AVAudioPCMBuffer(pcmFormat: outFormat, frameCapacity: cap) else {
            throw NSError(domain: "probe", code: 1)
        }
        let fed = Locked(false)
        nonisolated(unsafe) let input = input   // Swift 6: AVAudioConverterInputBlock is @Sendable
        var err: NSError?
        let status = converter.convert(to: out, error: &err) { _, outStatus in
            if fed.with({ f in let was = f; f = true; return was }) { outStatus.pointee = .noDataNow; return nil }
            outStatus.pointee = .haveData; return input
        }
        if status == .error { throw err ?? NSError(domain: "probe", code: 2) }
        return out
    }
}

struct Options {
    var file = "x.wav"
    var lead = 0.5, trail = 0.0, chunkMs = 32.0
    var preset = "timeIndexedProgressive"
    var dictation = false, prepare = true, finalizeAtSpeechEnd = false, quiet = false
    var runs = 1
    var locale = "en-US"
    var context: [String] = []
    var dual = false
    var finalizeDelay = 0.0
}

func parseArgs() -> Options {
    var o = Options(); var a = Array(CommandLine.arguments.dropFirst())
    while !a.isEmpty {
        let k = a.removeFirst()
        switch k {
        case "--lead": o.lead = Double(a.removeFirst())!
        case "--trail": o.trail = Double(a.removeFirst())!
        case "--chunk-ms": o.chunkMs = Double(a.removeFirst())!
        case "--preset": o.preset = a.removeFirst()
        case "--dictation": o.dictation = true
        case "--dual": o.dual = true
        case "--finalize-delay": o.finalizeDelay = Double(a.removeFirst())!; o.finalizeAtSpeechEnd = true
        case "--no-prepare": o.prepare = false
        case "--finalize-at-speech-end": o.finalizeAtSpeechEnd = true
        case "--runs": o.runs = Int(a.removeFirst())!
        case "--locale": o.locale = a.removeFirst()
        case "--quiet": o.quiet = true
        case "--context": o.context = a.removeFirst().split(separator: ",").map(String.init)
        default: o.file = k
        }
    }
    return o
}

/// Load the file as mono Float32 samples at its own sample rate.
func loadSamples(_ path: String) throws -> (samples: [Float], format: AVAudioFormat) {
    let f = try AVAudioFile(forReading: URL(fileURLWithPath: path))
    let fmt = f.processingFormat // Float32, deinterleaved
    let buf = AVAudioPCMBuffer(pcmFormat: fmt, frameCapacity: AVAudioFrameCount(f.length))!
    try f.read(into: buf)
    let p = buf.floatChannelData![0]
    return (Array(UnsafeBufferPointer(start: p, count: Int(buf.frameLength))), fmt)
}

struct RunMetrics {
    var firstPartialMs: Double?      // speech onset -> first non-empty result (wall)
    var firstPartialText = ""
    var finalAfterEndMs: Double?     // end of fed audio -> last final result
    var finalizeReturnMs: Double?    // end of fed audio -> finalize call returned
    var finalAfterSpeechEndMs: Double?
    var prepareMs: Double = 0
    var finalText = ""
    var meanVolatileLagMs: Double?   // wall(result) - wall(audio range end) over volatile results
    var resultCount = 0, volatileCount = 0, finalCount = 0
}

func makeModule(_ o: Options, locale: Locale) -> (any SpeechModule, transcriber: SpeechTranscriber?, dictation: DictationTranscriber?) {
    if o.dictation {
        let d = DictationTranscriber(locale: locale, contentHints: [.shortForm], transcriptionOptions: [.punctuation],
                                     reportingOptions: [.volatileResults, .frequentFinalization], attributeOptions: [.audioTimeRange])
        return (d, nil, d)
    }
    let t: SpeechTranscriber
    switch o.preset {
    case "progressive": t = SpeechTranscriber(locale: locale, preset: .progressiveTranscription)
    case "transcription": t = SpeechTranscriber(locale: locale, preset: .transcription)
    case "custom": t = SpeechTranscriber(locale: locale, transcriptionOptions: [],
                                         reportingOptions: [.volatileResults, .fastResults],
                                         attributeOptions: [.audioTimeRange, .transcriptionConfidence])
    case "volatile": t = SpeechTranscriber(locale: locale, transcriptionOptions: [],
                                           reportingOptions: [.volatileResults],
                                           attributeOptions: [.audioTimeRange])
    default: t = SpeechTranscriber(locale: locale, preset: .timeIndexedProgressiveTranscription)
    }
    return (t, t, nil)
}

func ensureAssets(_ modules: [any SpeechModule]) async throws {
    let st = await AssetInventory.status(forModules: modules)
    print("asset status:", st)
    if st == .installed { return }
    if let req = try await AssetInventory.assetInstallationRequest(supporting: modules) {
        let t0 = uptimeNs()
        try await req.downloadAndInstall()
        print(String(format: "assets installed in %.0f ms", ms(uptimeNs(), from: t0)))
    }
}

struct Event: Sendable { let wall: UInt64; let isFinal: Bool; let start: Double; let end: Double; let finTime: Double; let text: String; let words: String }

func runOnce(_ o: Options, samples: [Float], srcFormat: AVAudioFormat, runIndex: Int) async throws -> RunMetrics {
    let locale = await SpeechTranscriber.supportedLocale(equivalentTo: Locale(identifier: o.locale)) ?? Locale(identifier: o.locale)
    let (module, transcriber, dictation) = makeModule(o, locale: locale)
    // --dual: add a second, non-volatile SpeechTranscriber whose finals are more accurate than fastResults finals.
    let accurate: SpeechTranscriber? = o.dual ? SpeechTranscriber(locale: locale, preset: .transcription) : nil
    var modules: [any SpeechModule] = [module]
    if let a = accurate { modules.append(a) }
    try await ensureAssets(modules)
    guard let fmt = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: modules) else {
        throw NSError(domain: "probe", code: 3, userInfo: [NSLocalizedDescriptionKey: "no format (assets missing)"])
    }
    if runIndex == 0 { print("analyzer format:", fmt) }
    let sr = srcFormat.sampleRate
    let lead = [Float](repeating: 0, count: Int(o.lead * sr)), trail = [Float](repeating: 0, count: Int(o.trail * sr))
    let all = lead + samples + trail
    let chunk = Int(o.chunkMs / 1000 * sr)
    // Speech onset/offset by energy (-45 dBFS RMS over 10 ms) in the padded signal.
    let win = Int(0.01 * sr); var onset: Double?, offset: Double?
    var i = 0
    while i + win <= all.count {
        var e: Float = 0; for j in i..<(i + win) { e += all[j] * all[j] }
        let db = 10 * log10(e / Float(win) + 1e-12)
        if db > -45 { if onset == nil { onset = Double(i) / sr }; offset = Double(i + win) / sr }
        i += win
    }
    guard let onsetS = onset, let offsetS = offset else { throw NSError(domain: "probe", code: 4) }

    let analyzer = SpeechAnalyzer(modules: modules, options: .init(priority: .userInitiated, modelRetention: .processLifetime))
    var m = RunMetrics()
    if !o.context.isEmpty {
        // Bias recognition toward on-screen vocabulary (e.g. element labels from the core).
        let ctx = AnalysisContext()
        ctx.contextualStrings = [.general: o.context]
        try await analyzer.setContext(ctx)
    }
    if o.prepare {
        let t0 = uptimeNs(); try await analyzer.prepareToAnalyze(in: fmt); m.prepareMs = ms(uptimeNs(), from: t0)
    }
    let (stream, cont) = AsyncStream.makeStream(of: AnalyzerInput.self)
    let audioStart = Locked<UInt64>(0)
    let events = Locked<[Event]>([])
    let quiet = o.quiet

    func record(_ isFinal: Bool, _ range: CMTimeRange, _ fin: CMTime, _ text: AttributedString, tag: String = "") {
        let wall = uptimeNs()
        var words: [String] = []
        for run in text.runs {
            if let tr = run.audioTimeRange {
                words.append(String(format: "%@[%.2f-%.2f]", String(text[run.range].characters), tr.start.seconds, tr.end.seconds))
            }
        }
        if !tag.isEmpty { if !quiet { print(String(format: "  +%7.1f ms %@ FINAL  \"%@\"", ms(wall, from: audioStart.with { $0 }), tag, String(text.characters))) }; return }
        let ev = Event(wall: wall, isFinal: isFinal, start: sec(range.start), end: sec(range.end), finTime: sec(fin),
                       text: String(text.characters), words: words.joined(separator: " "))
        events.with { $0.append(ev) }
        if !quiet {
            let rel = ms(wall, from: audioStart.with { $0 })
            print(String(format: "  +%7.1f ms %@ %@  range %.2f-%.2f s  fin@%.2f  \"%@\"", rel, tag, isFinal ? "FINAL   " : "volatile",
                         ev.start, ev.end, ev.finTime, ev.text))
            if !ev.words.isEmpty && isFinal { print("             words:", ev.words) }
        }
    }
    let resultsTask = Task {
        if let t = transcriber {
            for try await r in t.results { record(r.isFinal, r.range, r.resultsFinalizationTime, r.text) }
        } else if let d = dictation {
            for try await r in d.results { record(r.isFinal, r.range, r.resultsFinalizationTime, r.text) }
        }
    }
    let accurateTask = Task {
        if let a = accurate { for try await r in a.results { record(r.isFinal, r.range, r.resultsFinalizationTime, r.text, tag: "[accurate]") } }
    }
    try await analyzer.start(inputSequence: stream)

    // Feed in real time: chunk k is delivered at start + (k+1)*chunk, like a mic buffer that just filled.
    guard let conv = PCMConverter(from: srcFormat, to: fmt) else { throw NSError(domain: "probe", code: 5) }
    let clock = SuspendingClock()
    let t0 = clock.now
    let base = uptimeNs()
    audioStart.with { $0 = base }
    var k = 0, off = 0
    var finalizeTask: Task<UInt64, Error>?
    var speechEndWall: UInt64 = 0
    var finalizeCallWall: UInt64 = 0
    while off < all.count {
        let n = min(chunk, all.count - off)
        let b = AVAudioPCMBuffer(pcmFormat: srcFormat, frameCapacity: AVAudioFrameCount(n))!
        b.frameLength = AVAudioFrameCount(n)
        all.withUnsafeBufferPointer { src in b.floatChannelData![0].update(from: src.baseAddress! + off, count: n) }
        try await clock.sleep(until: t0 + .microseconds(Int64(Double(k + 1) * o.chunkMs * 1000)), tolerance: .zero)
        let converted = try conv.convert(b)
        cont.yield(AnalyzerInput(buffer: converted))
        off += n; k += 1
        let fedS = Double(off) / sr
        if speechEndWall == 0 && fedS >= offsetS { speechEndWall = uptimeNs() }
        if finalizeTask == nil && speechEndWall != 0 && fedS >= offsetS + o.finalizeDelay {
            // Stand-in for the core's end-of-turn signal: finalize everything taken so far.
            finalizeCallWall = uptimeNs()
            if o.finalizeAtSpeechEnd {
                let a = analyzer
                finalizeTask = Task { try await a.finalize(through: nil); return uptimeNs() }
            }
        }
    }
    let endWall = uptimeNs()
    cont.finish()
    try await analyzer.finalizeAndFinishThroughEndOfInput()
    let finRet = uptimeNs()
    _ = try await resultsTask.value
    _ = try await accurateTask.value
    let finAtSpeechEnd = try await finalizeTask?.value

    let ev = events.with { $0 }
    m.resultCount = ev.count
    m.volatileCount = ev.filter { !$0.isFinal }.count
    m.finalCount = ev.filter { $0.isFinal }.count
    let onsetWall = base + UInt64(onsetS * 1e9)
    if let first = ev.first(where: { !$0.text.trimmingCharacters(in: .whitespaces).isEmpty }) {
        m.firstPartialMs = ms(first.wall, from: onsetWall); m.firstPartialText = first.text
    }
    let finals = ev.filter { $0.isFinal && !$0.text.isEmpty }
    if let lastFinal = finals.last {
        m.finalAfterEndMs = ms(lastFinal.wall, from: endWall)
        m.finalAfterSpeechEndMs = ms(lastFinal.wall, from: speechEndWall)
    }
    m.finalizeReturnMs = ms(finRet, from: endWall)
    if let f = finAtSpeechEnd {
        let firstFinal = ev.first(where: { $0.isFinal && !$0.text.isEmpty })
        print(String(format: "  finalize(through:nil) called %.0f ms after speech end; returned after %.1f ms; first FINAL %.1f ms after the call",
                     ms(finalizeCallWall, from: speechEndWall), ms(f, from: finalizeCallWall), firstFinal.map { ms($0.wall, from: finalizeCallWall) } ?? .nan))
    }
    m.finalText = finals.map { $0.text }.joined()
    let lags = ev.filter { !$0.isFinal && !$0.text.isEmpty }.map { ms($0.wall, from: base + UInt64($0.end * 1e9)) }
    if !lags.isEmpty { m.meanVolatileLagMs = lags.reduce(0, +) / Double(lags.count) }
    print(String(format: "  speech onset %.3f s, offset %.3f s, fed %.3f s", onsetS, offsetS, Double(all.count) / sr))
    return m
}

@main
struct Probe {
    static func main() async {
        let o = parseArgs()
        print("SFSpeechRecognizer.authorizationStatus:", SFSpeechRecognizer.authorizationStatus().rawValue,
              "(0=notDetermined 1=denied 2=restricted 3=authorized)")
        print("SpeechTranscriber.isAvailable:", SpeechTranscriber.isAvailable)
        do {
            let (samples, fmt) = try loadSamples(o.file)
            print("file:", o.file, fmt, "frames", samples.count)
            var all: [RunMetrics] = []
            for r in 0..<o.runs {
                print("run \(r + 1)/\(o.runs) \(o.dictation ? "DictationTranscriber" : "SpeechTranscriber preset=\(o.preset)") prepare=\(o.prepare)")
                let m = try await runOnce(o, samples: samples, srcFormat: fmt, runIndex: r)
                all.append(m)
                func f(_ v: Double?) -> String { v.map { String(format: "%.0f", $0) } ?? "-" }
                print("  prepareToAnalyze \(f(m.prepareMs)) ms | onset->first partial \(f(m.firstPartialMs)) ms (\"\(m.firstPartialText)\")"
                      + " | end of audio->final \(f(m.finalAfterEndMs)) ms | end->finalize returned \(f(m.finalizeReturnMs)) ms"
                      + " | speech end->final \(f(m.finalAfterSpeechEndMs)) ms | mean volatile lag \(f(m.meanVolatileLagMs)) ms"
                      + " | results \(m.resultCount) (\(m.volatileCount) volatile, \(m.finalCount) final)")
                print("  final text: \"\(m.finalText)\"")
            }
        } catch {
            let e = error as NSError
            print("ERROR:", error, e.domain, e.code, e.userInfo)
            exit(1)
        }
    }
}
