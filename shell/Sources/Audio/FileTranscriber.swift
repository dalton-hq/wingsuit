import AVFoundation
import Foundation

// `Wingsuit --transcribe-file <wav> [--realtime]`: streams a WAV through the same Transcriber the mic
// uses, in 32 ms chunks of 16 kHz PCM16, and prints one JSON line per result:
//   {"final":false,"t_ms":731,"text":"open the Q4"}
// `t_ms` is milliseconds since the audio started streaming. The core's bench (`read_transcript`,
// Task 32) reads these lines. With --realtime, chunk k goes in at start + (k+1)·32 ms, like a mic
// buffer that just filled; without it the file goes in as fast as the analyzer takes it.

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
    static func run(path: String, realtime: Bool) async -> Int32 {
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
        await transcriber.warm()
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
            transcriber.feed(chunk)
        }
        await transcriber.finishAndWait()
        fflush(stdout)
        return 0
    }
}
