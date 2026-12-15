import AVFoundation
import Foundation

// `Wingsuit --transcribe-file <wav> [--realtime]`: streams a WAV through the same Transcriber the mic
// uses, in 32 ms chunks of 16 kHz PCM16, and prints one JSON line per result:
//   {"final":false,"t_ms":731,"text":"open the Q4"}
// `t_ms` is milliseconds since the audio started streaming. The core's bench (`read_transcript`,
// Task 32) reads these lines. With --realtime, chunk k goes in at start + (k+1)·32 ms, like a mic
// buffer that just filled; without it the file goes in as fast as the analyzer takes it.
//
// --no-install never downloads the speech model: a missing model exits 1 with "not installed".
// --finalize-at <ms> sends a turn end through <ms> of file time once that much audio is fed, the way
// the core's stt.finalize does, so one run covers two utterances on one analyzer.

enum FileTranscriber {
    private struct Line: Encodable {
        let final: Bool
        let t_ms: UInt64
        let text: String
    }

    /// One output line, keys sorted, no trailing newline.
    static func line(tMs: UInt64, text: String, final: Bool) -> String {
        let enc = JSONEncoder()
        enc.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        guard let data = try? enc.encode(Line(final: final, t_ms: tMs, text: text)) else { return "{}" }
        return String(decoding: data, as: UTF8.self)
    }

    /// When chunk `k` is fed in realtime mode.
    static func deadlineNs(chunk k: Int, startNs: UInt64) -> UInt64 {
        startNs + UInt64(k + 1) * Chunker.chunkNs
    }

    /// Reads `path` as 16 kHz mono PCM16, in 512-sample chunks (the last one padded with silence).
    static func chunks(path: String) throws -> [[Int16]] {
        let file = try AVAudioFile(forReading: URL(fileURLWithPath: path))
        let format = file.processingFormat
        guard let all = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(file.length)) else {
            throw PCMError.allocation
        }
        try file.read(into: all)
        guard let conv = PCMConverter(from: format, to: PCMConverter.pcm16k) else { throw PCMError.unsupportedFormat }
        let samples = int16Samples(try conv.convert(all)) + int16Samples(try conv.flush())
        var chunker = Chunker()
        var out = chunker.push(samples, firstSampleNs: 0).map(\.samples)
        if let last = chunker.finish() { out.append(last.samples) }
        return out
    }

    /// Runs the whole file and returns the exit code.
    /// The command-line options after the file path.
    struct Options: Equatable {
        var realtime = false
        var install = true
        var finalizeAtMs: [UInt64] = []

        init(realtime: Bool = false, install: Bool = true, finalizeAtMs: [UInt64] = []) {
            self.realtime = realtime
            self.install = install
            self.finalizeAtMs = finalizeAtMs
        }

        init(arguments args: [String]) {
            realtime = args.contains("--realtime")
            install = !args.contains("--no-install")
            for (i, a) in args.enumerated() where a == "--finalize-at" && i + 1 < args.count {
                if let v = UInt64(args[i + 1]) { finalizeAtMs.append(v) }
            }
            finalizeAtMs.sort()
        }
    }

    /// The chunk after which a turn end through `ms` of file time is sent: the first chunk whose
    /// audio reaches past it.
    static func finalizeChunk(atMs ms: UInt64) -> Int {
        Int((ms * 1_000_000 + Chunker.chunkNs - 1) / Chunker.chunkNs) - 1
    }

    static func run(path: String, options: Options) async -> Int32 {
        let realtime = options.realtime
        setvbuf(stdout, nil, _IOLBF, 0)  // one line at a time, even into a pipe
        let chunks: [[Int16]]
        do {
            chunks = try self.chunks(path: path)
        } catch {
            FileHandle.standardError.write(Data("cannot read \(path): \(error)\n".utf8))
            return 1
        }
        let output = DispatchQueue(label: "dev.wingsuit.transcribe-file")
        let transcriber = Transcriber(callbackQueue: output)
        await transcriber.warm(install: options.install)
        if case let .failed(why) = transcriber.currentStatus {
            FileHandle.standardError.write(Data("transcriber unavailable: \(why)\n".utf8))
            return 1
        }
        let start = nowNs()
        func ms() -> UInt64 { (nowNs() - start) / 1_000_000 }
        transcriber.onPartial = { _, text in print(line(tMs: ms(), text: text, final: false)) }
        transcriber.onFinal = { _, text in print(line(tMs: ms(), text: text, final: true)) }
        for (k, chunk) in chunks.enumerated() {
            if realtime {
                let due = deadlineNs(chunk: k, startNs: start)
                let now = nowNs()
                if due > now { try? await Task.sleep(nanoseconds: due - now) }
            }
            transcriber.feed(chunk, tNs: UInt64(k) * Chunker.chunkNs)
            for ms in options.finalizeAtMs where finalizeChunk(atMs: ms) == k {
                transcriber.finalize(throughNs: ms * 1_000_000, utterance: 0)
            }
        }
        await transcriber.finishAndWait()
        fflush(stdout)
        return 0
    }
}
