// Wingsuit probe: non-UI services the shell needs.
//   vision   – VNRecognizeTextRequest and Swift RecognizeTextRequest on a PNG, with boxes
//   tts      – AVSpeechSynthesizer rendered to buffers (silent) + time to first audio
//   socket   – Unix domain socket: NWConnection(.unix) client and POSIX client vs a POSIX echo server
//   clock    – CLOCK_UPTIME_RAW vs mach_absolute_time / AVAudioTime.hostTime
//   convert  – 48 kHz Float32 (typical mic) -> 16 kHz mono Int16 with AVAudioConverter
//   mic      – AVAudioEngine input tap (only with --mic: triggers the microphone TCC prompt)
import Foundation
import AppKit
import Vision
import AVFoundation
import Network

@inline(__always) func uptimeNs() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }
func msSince(_ t: UInt64) -> Double { Double(uptimeNs() - t) / 1e6 }

// MARK: clock
func hostTimeToNs(_ hostTime: UInt64) -> UInt64 {
    var tb = mach_timebase_info_data_t(); mach_timebase_info(&tb)
    return hostTime * UInt64(tb.numer) / UInt64(tb.denom)
}
func probeClock() {
    var tb = mach_timebase_info_data_t(); mach_timebase_info(&tb)
    let a = uptimeNs(), m = mach_absolute_time(), b = uptimeNs()
    print("clock: timebase \(tb.numer)/\(tb.denom); uptime_raw=\(a) mach_abs->ns=\(hostTimeToNs(m)) (diff \(Int64(hostTimeToNs(m)) - Int64(a)) ns, bracket \(b - a) ns)")
    print("clock: AVAudioTime.hostTime(forSeconds:1)=\(AVAudioTime.hostTime(forSeconds: 1)) ticks -> \(hostTimeToNs(AVAudioTime.hostTime(forSeconds: 1))) ns")
    let cont = clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW)
    print("clock: CLOCK_MONOTONIC_RAW - CLOCK_UPTIME_RAW = \(Double(cont - a) / 1e9) s (time spent asleep since boot)")
}

// MARK: vision
func makeTextPNG(_ url: URL) throws -> CGSize {
    let size = CGSize(width: 900, height: 260)
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size.width), pixelsHigh: Int(size.height), bitsPerSample: 8,
                               samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    NSColor.white.setFill(); NSRect(origin: .zero, size: size).fill()
    let attrs: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: 34), .foregroundColor: NSColor.black]
    ("Q4 Totals" as NSString).draw(at: NSPoint(x: 40, y: 170), withAttributes: attrs)
    ("Export as PDF" as NSString).draw(at: NSPoint(x: 40, y: 100), withAttributes: attrs)
    ("Send   Cancel" as NSString).draw(at: NSPoint(x: 520, y: 30), withAttributes: attrs)
    NSGraphicsContext.restoreGraphicsState()
    try rep.representation(using: .png, properties: [:])!.write(to: url)
    return size
}
func probeVision() async throws {
    let url = URL(fileURLWithPath: "ocr_test.png")
    let size = try makeTextPNG(url)
    // Legacy API (macOS 10.15+), synchronous.
    for level in [VNRequestTextRecognitionLevel.fast, .accurate] {
        let t = uptimeNs()
        let req = VNRecognizeTextRequest()
        req.recognitionLevel = level
        req.usesLanguageCorrection = level == .accurate
        try VNImageRequestHandler(url: url).perform([req])
        let obs = req.results ?? []
        print(String(format: "vision VNRecognizeTextRequest %@: %.0f ms, %d lines", level == .fast ? "fast" : "accurate", msSince(t), obs.count))
        for o in obs {
            let c = o.topCandidates(1).first!
            // boundingBox is normalized, origin bottom-left. Convert to pixel rect (top-left origin for screen use).
            let r = VNImageRectForNormalizedRect(o.boundingBox, Int(size.width), Int(size.height))
            print(String(format: "   %-16@ conf %.2f  px x=%.0f y(top)=%.0f w=%.0f h=%.0f", c.string, c.confidence, r.minX, size.height - r.maxY, r.width, r.height))
        }
    }
    // Swift Vision API (macOS 15+), async.
    var req = RecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.recognitionLanguages = [Locale.Language(identifier: "en-US")]
    let t = uptimeNs()
    let obs = try await req.perform(on: url)
    print(String(format: "vision RecognizeTextRequest accurate: %.0f ms, %d lines", msSince(t), obs.count))
    for o in obs {
        let r = o.boundingBox.toImageCoordinates(size, origin: .upperLeft)
        print(String(format: "   %-16@ conf %.2f  px x=%.0f y(top)=%.0f w=%.0f h=%.0f", o.topCandidates(1).first?.string ?? "", o.confidence, r.minX, r.minY, r.width, r.height))
    }
}

// MARK: tts
final class Box<T>: @unchecked Sendable { var v: T; init(_ v: T) { self.v = v } }
@MainActor func probeTTS() async { await ttsOnce(); await ttsOnce() }
@MainActor func ttsOnce() async {
    let voices = AVSpeechSynthesisVoice.speechVoices().filter { $0.language.hasPrefix("en") }
    print("tts: \(voices.count) English voices; default en-US: \(AVSpeechSynthesisVoice(language: "en-US")?.name ?? "nil")")
    let synth = AVSpeechSynthesizer()
    let u = AVSpeechUtterance(string: "Sending in three seconds.")
    u.voice = AVSpeechSynthesisVoice(language: "en-US")
    let start = uptimeNs()
    let first = Box<UInt64>(0), frames = Box<Int>(0), fmt = Box<String>(""), done = Box(false)
    await withCheckedContinuation { (k: CheckedContinuation<Void, Never>) in
        // write(_:toBufferCallback:) renders without playing; the last callback has frameLength 0.
        synth.write(u) { buf in
            guard let pcm = buf as? AVAudioPCMBuffer else { return }
            // Gotcha: more than one empty (end) buffer can arrive; resume exactly once.
            if pcm.frameLength == 0 { if !done.v { done.v = true; k.resume() }; return }
            if first.v == 0 { first.v = uptimeNs(); fmt.v = "\(pcm.format)" }
            frames.v += Int(pcm.frameLength)
        }
    }
    print(String(format: "tts: first audio buffer after %.0f ms, total %.0f ms, %d frames, format %@",
                 Double(first.v - start) / 1e6, msSince(start), frames.v, fmt.v))
    // Speaking aloud is just: synth.speak(u)  (kept out of the probe so it stays silent)
}

// MARK: socket
// Gotcha: sockaddr_un.sun_path is 104 bytes on macOS (103 usable). Longer paths are silently
// truncated by bind/connect, and NWEndpoint.unix(path:) traps. Keep the socket path short.
let sockPath = CommandLine.arguments.first(where: { $0.hasPrefix("--sock=") }).map { String($0.dropFirst(7)) } ?? "p.sock"
func checkSockPath() throws {
    guard sockPath.utf8.count < MemoryLayout.size(ofValue: sockaddr_un().sun_path) else {
        throw NSError(domain: "sock", code: Int(ENAMETOOLONG), userInfo: [NSLocalizedDescriptionKey: "socket path too long: \(sockPath.utf8.count) bytes"])
    }
}
/// Frame: u32 BE length (of kind+payload), u8 kind, payload. kind 1 = JSON, kind 2 = u64 BE capture ns + PCM16LE.
func frame(kind: UInt8, payload: [UInt8]) -> [UInt8] {
    let n = UInt32(payload.count + 1).bigEndian
    return withUnsafeBytes(of: n) { Array($0) } + [kind] + payload
}
func startEchoServer() throws -> Int32 {
    try checkSockPath()
    unlink(sockPath)
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    var addr = sockaddr_un(); addr.sun_family = sa_family_t(AF_UNIX)
    withUnsafeMutableBytes(of: &addr.sun_path) { p in _ = sockPath.utf8CString.withUnsafeBytes { memcpy(p.baseAddress!, $0.baseAddress!, min($0.count, p.count - 1)) } }
    let len = socklen_t(MemoryLayout<sockaddr_un>.size)
    guard withUnsafePointer(to: &addr, { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(fd, $0, len) } }) == 0, listen(fd, 4) == 0 else {
        throw NSError(domain: "sock", code: Int(errno))
    }
    Thread.detachNewThread {
        while true {
            let c = accept(fd, nil, nil); if c < 0 { return }
            Thread.detachNewThread {
                var buf = [UInt8](repeating: 0, count: 65536)
                while true { let n = read(c, &buf, buf.count); if n <= 0 { close(c); return }; _ = write(c, buf, n) }
            }
        }
    }
    return fd
}
func probePosixClient() throws {
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    var addr = sockaddr_un(); addr.sun_family = sa_family_t(AF_UNIX)
    withUnsafeMutableBytes(of: &addr.sun_path) { p in _ = sockPath.utf8CString.withUnsafeBytes { memcpy(p.baseAddress!, $0.baseAddress!, min($0.count, p.count - 1)) } }
    guard withUnsafePointer(to: &addr, { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) } }) == 0 else {
        throw NSError(domain: "sock", code: Int(errno))
    }
    defer { close(fd) }
    let pcm = [UInt8](repeating: 0, count: 1024)  // 512 samples = 32 ms
    var ts = uptimeNs().bigEndian
    let f = frame(kind: 2, payload: withUnsafeBytes(of: &ts) { Array($0) } + pcm)
    var rtts: [Double] = []
    var buf = [UInt8](repeating: 0, count: f.count)
    for _ in 0..<200 {
        let t = uptimeNs()
        _ = f.withUnsafeBytes { write(fd, $0.baseAddress!, f.count) }
        var got = 0; while got < f.count { let n = buf.withUnsafeMutableBytes { read(fd, $0.baseAddress! + got, f.count - got) }; if n <= 0 { break }; got += n }
        rtts.append(msSince(t))
    }
    rtts.sort()
    print(String(format: "socket POSIX client: audio frame %d B echo RTT p50 %.3f ms p95 %.3f ms", f.count, rtts[100], rtts[190]))
}
func probeNWClient() async throws {
    let conn = NWConnection(to: .unix(path: sockPath), using: .tcp)   // stream socket over AF_UNIX
    let q = DispatchQueue(label: "nw")
    try await withCheckedThrowingContinuation { (k: CheckedContinuation<Void, Error>) in
        let done = Box(false)
        conn.stateUpdateHandler = { st in
            switch st {
            case .ready: if !done.v { done.v = true; k.resume() }
            case .failed(let e), .waiting(let e): if !done.v { done.v = true; k.resume(throwing: e) }
            default: break
            }
        }
        conn.start(queue: q)
    }
    let json = Array(#"{"type":"transcript.partial","text":"open the"}"#.utf8)
    let f = frame(kind: 1, payload: json)
    var rtts: [Double] = []
    for _ in 0..<200 {
        let t = uptimeNs()
        try await withCheckedThrowingContinuation { (k: CheckedContinuation<Void, Error>) in
            conn.send(content: Data(f), completion: .contentProcessed { e in if let e { k.resume(throwing: e) } else { k.resume() } })
        }
        let data: Data = try await withCheckedThrowingContinuation { k in
            conn.receive(minimumIncompleteLength: f.count, maximumLength: f.count) { d, _, _, e in
                if let e { k.resume(throwing: e) } else { k.resume(returning: d ?? Data()) }
            }
        }
        precondition(data.count == f.count)
        rtts.append(msSince(t))
    }
    rtts.sort()
    print(String(format: "socket NWConnection(.unix) client: JSON frame %d B echo RTT p50 %.3f ms p95 %.3f ms", f.count, rtts[100], rtts[190]))
    conn.cancel()
}

// MARK: convert (mic format -> 16 kHz Int16)
final class PCMConverter {
    let converter: AVAudioConverter; let outFormat: AVAudioFormat
    init?(from: AVAudioFormat, to: AVAudioFormat) {
        guard let c = AVAudioConverter(from: from, to: to) else { return nil }
        c.primeMethod = .none; converter = c; outFormat = to
    }
    func convert(_ input: AVAudioPCMBuffer) throws -> AVAudioPCMBuffer {
        let cap = AVAudioFrameCount((Double(input.frameLength) * outFormat.sampleRate / input.format.sampleRate).rounded(.up)) + 16
        let out = AVAudioPCMBuffer(pcmFormat: outFormat, frameCapacity: cap)!
        nonisolated(unsafe) let input = input          // Swift 6: the input block is @Sendable
        let fed = Box(false)
        var err: NSError?
        let st = converter.convert(to: out, error: &err) { _, s in
            if fed.v { s.pointee = .noDataNow; return nil }
            fed.v = true; s.pointee = .haveData; return input
        }
        if st == .error { throw err! }
        return out
    }
}
let pcm16k = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16000, channels: 1, interleaved: true)!
func probeConvert() throws {
    let micFmt = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1)!   // Float32 deinterleaved
    let conv = PCMConverter(from: micFmt, to: pcm16k)!
    var total = 0
    for k in 0..<50 {     // 50 x 4800 frames (100 ms) of a 440 Hz tone
        let b = AVAudioPCMBuffer(pcmFormat: micFmt, frameCapacity: 4800)!; b.frameLength = 4800
        for i in 0..<4800 { b.floatChannelData![0][i] = 0.5 * sin(2 * .pi * 440 * Float(k * 4800 + i) / 48000) }
        let o = try conv.convert(b); total += Int(o.frameLength)
    }
    print("convert: 48k Float32 5.000 s -> \(total) frames of 16 kHz Int16 (expected 80000)")
}

// MARK: mic (AVAudioEngine)
final class Mic {
    let engine = AVAudioEngine()
    /// Installs a tap on the input node and emits 512-sample (32 ms) Int16 16 kHz frames with a
    /// CLOCK_UPTIME_RAW capture timestamp derived from AVAudioTime.hostTime.
    func start(onFrame: @escaping @Sendable (_ captureNs: UInt64, _ samples: [Int16]) -> Void) throws {
        let input = engine.inputNode
        let inFmt = input.outputFormat(forBus: 0)          // e.g. 48 kHz Float32, 1+ channels
        let mono = AVAudioFormat(standardFormatWithSampleRate: inFmt.sampleRate, channels: 1)!
        guard let conv = PCMConverter(from: inFmt.channelCount == 1 ? inFmt : mono, to: pcm16k) else { throw NSError(domain: "mic", code: 1) }
        let pending = Box<[Int16]>([]), pendingStart = Box<UInt64>(0)
        input.installTap(onBus: 0, bufferSize: 1024, format: inFmt.channelCount == 1 ? inFmt : nil) { buf, when in
            // `when.hostTime` is mach_absolute_time ticks for the first sample of `buf`.
            let captureNs = when.isHostTimeValid ? hostTimeToNs(when.hostTime) : uptimeNs()
            guard let out = try? conv.convert(buf) else { return }
            let p = out.int16ChannelData![0]
            if pending.v.isEmpty { pendingStart.v = captureNs }
            pending.v.append(contentsOf: UnsafeBufferPointer(start: p, count: Int(out.frameLength)))
            while pending.v.count >= 512 {
                onFrame(pendingStart.v, Array(pending.v.prefix(512)))
                pending.v.removeFirst(512)
                pendingStart.v += 32_000_000
            }
        }
        engine.prepare()
        try engine.start()
    }
}

@main
struct Services {
    @MainActor static func main() async {
        setvbuf(stdout, nil, _IONBF, 0)
        let args = Set(CommandLine.arguments.dropFirst().filter { !$0.hasPrefix("--sock=") })
        let all = args.isEmpty
        do {
            if all || args.contains("clock") { probeClock() }
            if all || args.contains("convert") { try probeConvert() }
            if all || args.contains("vision") { try await probeVision() }
            if all || args.contains("tts") { await probeTTS() }
            if all || args.contains("socket") {
                let fd = try startEchoServer(); defer { close(fd); unlink(sockPath) }
                try probePosixClient()
                try await probeNWClient()
            }
            if args.contains("--mic") {
                let mic = Mic()
                print("mic: input format \(mic.engine.inputNode.outputFormat(forBus: 0)) auth=\(AVCaptureDevice.authorizationStatus(for: .audio).rawValue)")
                let n = Box(0)
                try mic.start { ts, s in n.v += 1; if n.v % 31 == 1 { print("mic frame \(n.v) capture=\(ts) lag=\(Double(uptimeNs() - ts) / 1e6) ms peak=\(s.map { abs(Int($0)) }.max() ?? 0)") } }
                try await Task.sleep(for: .seconds(3))
                mic.engine.stop()
            }
        } catch { print("ERROR:", error); exit(1) }
    }
}
