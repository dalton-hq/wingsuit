import AVFoundation
import AudioToolbox
import Foundation

// Mic → 16 kHz mono Int16 → 512-sample chunks (32 ms), each stamped with the capture time of its
// first sample on CLOCK_UPTIME_RAW. The core's ears gap detector compares consecutive stamps, so a
// stamp must come from the tap's host time (when the audio was captured), never from when the
// buffer happened to be delivered, and never from a running sample count alone.
//
// The pieces below are pure or in-memory so they can be tested without a mic: `captureTimeNs`,
// `ConversionClock`, `PCMConverter`, `Chunker` and `MicPipeline`. `MicCapture` is the AVAudioEngine
// wrapper; it is a plain (non-isolated) class so the tap block it creates may run on the audio thread
// (reference §9).

/// 32 ms of 16 kHz mono PCM16 and the capture time of its first sample.
struct AudioChunk: Equatable {
    var tNs: UInt64
    var samples: [Int16]
}

/// The capture time of a tap buffer's first sample, in `CLOCK_UPTIME_RAW` ns. `hostTime` is in mach
/// ticks (`AVAudioTime.hostTime`). Only when the host time is invalid does it fall back to `fallbackNs`.
func captureTimeNs(hostTime: UInt64, hostTimeValid: Bool, fallbackNs: UInt64) -> UInt64 {
    hostTimeValid ? hostTimeToNs(hostTime) : fallbackNs
}

/// `captureTimeNs` for the `AVAudioTime` an input tap hands over with each buffer.
func captureTimeNs(of when: AVAudioTime, fallbackNs: @autoclosure () -> UInt64) -> UInt64 {
    when.isHostTimeValid ? hostTimeToNs(when.hostTime) : fallbackNs()
}

/// Tracks how much input the sample-rate converter has taken but not yet given back (its filter
/// tail, ~13 ms at 48 kHz). The first sample out of a conversion is that much older than the buffer
/// that went in, so its capture time is the buffer's capture time minus `heldNs`.
struct ConversionClock {
    let inRate: Double
    let outRate: Double
    private(set) var inFrames: Int64 = 0
    private(set) var outFrames: Int64 = 0

    init(inRate: Double, outRate: Double) {
        self.inRate = inRate
        self.outRate = outRate
    }

    /// Input duration taken minus output duration given, in ns.
    var heldNs: Int64 {
        Int64(((Double(inFrames) / inRate - Double(outFrames) / outRate) * 1e9).rounded())
    }

    /// The capture time of the first sample the converter will emit for a buffer captured at
    /// `bufferCaptureNs`. Call before `advance` for that buffer.
    func firstOutputNs(bufferCaptureNs: UInt64) -> UInt64 {
        let t = Int64(bitPattern: bufferCaptureNs) - heldNs
        return t > 0 ? UInt64(t) : 0
    }

    mutating func advance(inFrames n: Int, outFrames m: Int) {
        inFrames += Int64(n)
        outFrames += Int64(m)
    }
}

/// Converts PCM between formats with AVAudioConverter's block API, which is the one that resamples
/// (reference §5.7). `primeMethod = .none` keeps output aligned with input; the filter tail stays
/// inside until `flush()`. Multi-channel input is mixed down to mono.
final class PCMConverter {
    /// What the core and the transcriber take: 16 kHz, mono, Int16.
    static let pcm16k = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16_000, channels: 1, interleaved: true)!

    let converter: AVAudioConverter
    let inFormat: AVAudioFormat
    let outFormat: AVAudioFormat
    /// Frames in and out since the stream started, to trim the flushed tail.
    private var framesIn: Int64 = 0
    private var framesOut: Int64 = 0

    init?(from inFormat: AVAudioFormat, to outFormat: AVAudioFormat) {
        guard let c = AVAudioConverter(from: inFormat, to: outFormat) else { return nil }
        c.primeMethod = .none
        c.downmix = true
        converter = c
        self.inFormat = inFormat
        self.outFormat = outFormat
    }

    /// Converts one buffer. The output may be a few ms short: the converter keeps its filter tail.
    func convert(_ input: AVAudioPCMBuffer) throws -> AVAudioPCMBuffer {
        let ratio = outFormat.sampleRate / input.format.sampleRate
        let cap = AVAudioFrameCount((Double(input.frameLength) * ratio).rounded(.up)) + 32
        guard let out = AVAudioPCMBuffer(pcmFormat: outFormat, frameCapacity: cap) else { throw PCMError.allocation }
        let fed = Flag()
        var err: NSError?
        let status = converter.convert(to: out, error: &err) { _, outStatus in
            if fed.isSet { outStatus.pointee = .noDataNow; return nil }
            fed.isSet = true
            outStatus.pointee = .haveData
            return input
        }
        if status == .error { throw err ?? PCMError.conversion }
        framesIn += Int64(input.frameLength)
        framesOut += Int64(out.frameLength)
        return out
    }

    /// Drains the filter tail at the end of a stream, then resets the converter for the next one.
    /// The tail is cut where the input ends: the filter rings on for ~0.7 ms past the last sample,
    /// and that would be audio stamped after capture stopped.
    func flush() throws -> AVAudioPCMBuffer {
        guard let out = AVAudioPCMBuffer(pcmFormat: outFormat, frameCapacity: 4096) else { throw PCMError.allocation }
        var err: NSError?
        let status = converter.convert(to: out, error: &err) { _, outStatus in
            outStatus.pointee = .endOfStream
            return nil
        }
        converter.reset()
        let expected = Int64((Double(framesIn) * outFormat.sampleRate / inFormat.sampleRate).rounded())
        let keep = max(0, expected - framesOut)
        framesIn = 0
        framesOut = 0
        if status == .error { throw err ?? PCMError.conversion }
        out.frameLength = AVAudioFrameCount(min(Int64(out.frameLength), keep))
        return out
    }
}

enum PCMError: Error {
    case allocation, conversion, unsupportedFormat
}

/// A one-way flag the converter's input block can set (the block is `@Sendable`).
private final class Flag: @unchecked Sendable {
    var isSet = false
}

/// The Int16 samples of a mono Int16 buffer.
func int16Samples(_ buffer: AVAudioPCMBuffer) -> [Int16] {
    guard let data = buffer.int16ChannelData, buffer.frameLength > 0 else { return [] }
    return Array(UnsafeBufferPointer(start: data[0], count: Int(buffer.frameLength)))
}

/// Cuts a stream of 16 kHz samples into 512-sample chunks. Each chunk is stamped with the capture time
/// of its first sample, taken from the buffer that sample arrived in. A buffer whose capture time does
/// not continue the samples before it (the engine lost audio) drops the unfinished chunk, so the
/// core sees the gap instead of audio glued across it.
struct Chunker {
    static let size = 512
    static let sampleNs: UInt64 = 62_500  // 1 s / 16 000
    static let chunkNs: UInt64 = 32_000_000  // 512 × 62 500

    /// How far a buffer's capture time may sit from where the samples before it end (clock jitter
    /// and converter rounding) before it counts as a gap.
    var gapToleranceNs: UInt64 = 2_000_000

    private var pending: [Int16] = []
    /// For each buffer with samples still pending: where its first sample sits in `pending` (negative
    /// when that sample was already sent) and its capture time.
    private var anchors: [(offset: Int, ns: UInt64)] = []

    var pendingCount: Int { pending.count }

    mutating func push(_ samples: [Int16], firstSampleNs t: UInt64) -> [AudioChunk] {
        guard !samples.isEmpty else { return [] }
        if !pending.isEmpty, let last = anchors.last {
            let expected = last.ns + UInt64(pending.count - last.offset) * Self.sampleNs
            let off = t > expected ? t - expected : expected - t
            if off > gapToleranceNs {
                pending.removeAll()
                anchors.removeAll()
            }
        }
        anchors.append((pending.count, t))
        pending += samples
        var out: [AudioChunk] = []
        while pending.count >= Self.size {
            out.append(AudioChunk(tNs: timeOfPending(0), samples: Array(pending[0..<Self.size])))
            pending.removeFirst(Self.size)
            anchors = anchors.map { ($0.offset - Self.size, $0.ns) }
            if let keep = anchors.lastIndex(where: { $0.offset <= 0 }), keep > 0 { anchors.removeFirst(keep) }
        }
        if pending.isEmpty { anchors.removeAll() }
        return out
    }

    /// Pads the unfinished chunk with silence and returns it (end of capture), or nil when empty.
    mutating func finish() -> AudioChunk? {
        guard !pending.isEmpty else { return nil }
        let chunk = AudioChunk(tNs: timeOfPending(0),
                               samples: pending + [Int16](repeating: 0, count: Self.size - pending.count))
        pending.removeAll()
        anchors.removeAll()
        return chunk
    }

    private func timeOfPending(_ i: Int) -> UInt64 {
        guard let a = anchors.last(where: { $0.offset <= i }) else { return 0 }
        return a.ns + UInt64(i - a.offset) * Self.sampleNs
    }
}

/// The first channel of a float buffer as a mono buffer of its own. Voice processing puts the
/// cleaned voice there; its other channels can still hold the sound of the speaker.
func firstChannel(of buffer: AVAudioPCMBuffer) throws -> AVAudioPCMBuffer {
    guard let source = buffer.floatChannelData,
          let mono = AVAudioFormat(standardFormatWithSampleRate: buffer.format.sampleRate, channels: 1),
          let out = AVAudioPCMBuffer(pcmFormat: mono, frameCapacity: buffer.frameLength),
          let target = out.floatChannelData else { throw PCMError.unsupportedFormat }
    out.frameLength = buffer.frameLength
    for i in 0..<Int(buffer.frameLength) { target[0][i] = source[0][i * buffer.stride] }
    return out
}

/// One capture stream: converter, conversion clock and chunker together. Not thread-safe; the mic
/// serializes calls.
final class MicPipeline {
    private let converter: PCMConverter
    private let voiceProcessed: Bool
    private var clock: ConversionClock
    private var chunker = Chunker()
    /// The capture time just past the last input sample, for stamping the flushed tail.
    private var endNs: UInt64 = 0

    /// `voiceProcessed`: the input comes from Apple's voice processing (see `firstChannel`).
    init?(inputFormat: AVAudioFormat, voiceProcessed: Bool = false) {
        let mono = AVAudioFormat(standardFormatWithSampleRate: inputFormat.sampleRate, channels: 1)
        guard inputFormat.sampleRate > 0, inputFormat.channelCount > 0,
              let taken = voiceProcessed ? mono : inputFormat,
              let c = PCMConverter(from: taken, to: PCMConverter.pcm16k) else { return nil }
        converter = c
        self.voiceProcessed = voiceProcessed
        clock = ConversionClock(inRate: inputFormat.sampleRate, outRate: 16_000)
    }

    /// Converts a tap buffer captured at `captureNs` and returns the chunks it completes.
    func process(_ buffer: AVAudioPCMBuffer, captureNs: UInt64) throws -> [AudioChunk] {
        let first = clock.firstOutputNs(bufferCaptureNs: captureNs)
        let out = try converter.convert(voiceProcessed ? firstChannel(of: buffer) : buffer)
        clock.advance(inFrames: Int(buffer.frameLength), outFrames: Int(out.frameLength))
        endNs = captureNs + UInt64((Double(buffer.frameLength) / clock.inRate * 1e9).rounded())
        return chunker.push(int16Samples(out), firstSampleNs: first)
    }

    /// End of capture: the converter's tail plus the last chunk padded with silence.
    func flush() throws -> [AudioChunk] {
        let first = clock.firstOutputNs(bufferCaptureNs: endNs)
        let tail = try converter.flush()
        clock.advance(inFrames: 0, outFrames: Int(tail.frameLength))
        var chunks = chunker.push(int16Samples(tail), firstSampleNs: first)
        if let last = chunker.finish() { chunks.append(last) }
        return chunks
    }
}

enum MicError: Error {
    case noInputDevice
    case selectDevice(OSStatus)
}

/// Starts with echo cancellation when `wanted`, and without it when macOS refuses it for these
/// devices: the user is heard either way. Returns whether it runs.
func startCancellingEcho(_ wanted: Bool, _ start: (Bool) throws -> Void) throws -> Bool {
    if wanted {
        do {
            try start(true)
            return true
        } catch {
            Log("mic").notice("no echo cancellation on these devices: \(error)")
        }
    }
    try start(false)
    return false
}

/// The microphone. `start()` never asks for permission itself: the caller checks `permission` (a
/// silent check) first, and onboarding asks. `onChunk(tNs, samples)` runs on the audio thread with
/// 512 samples of 16 kHz mono PCM16; `tNs` is the capture time of the first sample.
final class MicCapture {
    var onChunk: (UInt64, [Int16]) -> Void = { _, _ in }
    var onConfigurationChange: () -> Void = {}

    private let log = Log("mic")
    private var engine: AVAudioEngine?
    private let lock = NSLock()
    private var pipeline: MicPipeline?
    private var observer: NSObjectProtocol?
    private(set) var deviceID: AudioDeviceID?
    var isRunning: Bool { deviceID != nil }
    /// Whether what the Mac plays, Wingsuit's own voice included, is taken out of the open mic.
    private(set) var cancelsEcho = false

    /// The silent microphone permission check. Never prompts.
    static var permission: AVAuthorizationStatus { AVCaptureDevice.authorizationStatus(for: .audio) }

    deinit {
        if let observer { NotificationCenter.default.removeObserver(observer) }
    }

    /// Opens the mic. Call only when `permission == .authorized`, or it prompts.
    func start(route: MicRoute, cancelEcho: Bool) throws {
        guard !isRunning else { return }
        deviceID = try route.open { id in
            cancelsEcho = try startCancellingEcho(cancelEcho) { try openEngine(id, cancelEcho: $0) }
        }
    }

    private func openEngine(_ id: AudioDeviceID?, cancelEcho: Bool) throws {
        // A fresh engine for each route, so System Default cannot inherit a previous binding.
        let engine = AVAudioEngine()
        let input = engine.inputNode
        if cancelEcho {
            // Before the device and the format are read: it replaces the node's audio unit.
            try input.setVoiceProcessingEnabled(true)
            // Other apps' sound is lowered as little as macOS allows, and only while someone speaks.
            input.voiceProcessingOtherAudioDuckingConfiguration = .init(enableAdvancedDucking: true, duckingLevel: .min)
        }
        if var id {
            guard let unit = input.audioUnit else { throw MicError.noInputDevice }
            // The voice processing unit has two devices: 1 is its input, 0 the speaker it listens to.
            let status = AudioUnitSetProperty(unit, kAudioOutputUnitProperty_CurrentDevice,
                                              kAudioUnitScope_Global, cancelEcho ? 1 : 0, &id,
                                              UInt32(MemoryLayout<AudioDeviceID>.size))
            guard status == noErr else { throw MicError.selectDevice(status) }
        }
        // The selected hardware determines the tap's channel count and sample rate.
        let format = cancelEcho ? input.outputFormat(forBus: 0) : input.inputFormat(forBus: 0)
        guard let p = MicPipeline(inputFormat: format, voiceProcessed: cancelEcho) else { throw MicError.noInputDevice }
        lock.lock()
        pipeline = p
        lock.unlock()
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { [weak self] buffer, when in
            self?.handle(buffer, when, from: p)
        }
        engine.prepare()
        do {
            try engine.start()
        } catch {
            input.removeTap(onBus: 0)
            lock.lock()
            pipeline = nil
            lock.unlock()
            throw error
        }
        self.engine = engine
        // Never tear down an engine inside its notification callback. Ignore stale notifications
        // from an earlier route, including when the user has since stopped listening.
        observer = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil
        ) { [weak self, weak engine] _ in
            DispatchQueue.main.async {
                guard let self, let engine, self.engine === engine, !engine.isRunning else { return }
                self.onConfigurationChange()
            }
        }
        log.info("mic open: \(format.sampleRate) Hz, \(format.channelCount) ch\(cancelEcho ? ", no echo" : "")")
    }

    /// Closes the mic. The converter's tail and the last (padded) chunk go out through `onChunk`
    /// before this returns, so a finalize after it covers every word.
    func stop() {
        guard let engine else { return }
        if let observer { NotificationCenter.default.removeObserver(observer) }
        observer = nil
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        self.engine = nil
        deviceID = nil
        cancelsEcho = false
        lock.lock()
        let p = pipeline
        pipeline = nil
        if let p {
            do {
                for c in try p.flush() { onChunk(c.tNs, c.samples) }
            } catch {
                log.error("flush failed: \(error)")
            }
        }
        lock.unlock()
        log.info("mic closed")
    }

    private func handle(_ buffer: AVAudioPCMBuffer, _ when: AVAudioTime, from p: MicPipeline) {
        let t = captureTimeNs(of: when, fallbackNs: nowNs())
        lock.lock()
        defer { lock.unlock() }
        guard pipeline === p else { return }
        do {
            for c in try p.process(buffer, captureNs: t) { onChunk(c.tNs, c.samples) }
        } catch {
            log.error("conversion failed: \(error)")
        }
    }
}
