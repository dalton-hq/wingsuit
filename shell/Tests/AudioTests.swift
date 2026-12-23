import AVFoundation
import AppKit
import CoreGraphics
import Foundation

// Audio conversion, chunking and capture times; transcript assembly; the --transcribe-file line format;
// and the pure parts of the OCR and speech services. Nothing here opens the mic, plays sound or uses
// the network. AVAudioConverter and Vision run on in-memory data and a temp PNG only.

private let ms: UInt64 = 1_000_000

/// A mono Float32 buffer at `rate` holding `samples`.
private func floatBuffer(_ samples: [Float], rate: Double, channels: AVAudioChannelCount = 1) -> AVAudioPCMBuffer {
    let fmt = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: rate, channels: channels, interleaved: false)!
    let buf = AVAudioPCMBuffer(pcmFormat: fmt, frameCapacity: AVAudioFrameCount(samples.count))!
    buf.frameLength = AVAudioFrameCount(samples.count)
    for ch in 0..<Int(channels) {
        samples.withUnsafeBufferPointer { buf.floatChannelData![ch].update(from: $0.baseAddress!, count: samples.count) }
    }
    return buf
}

/// Splits `samples` into tap-sized buffers of `size` frames.
private func tapBuffers(_ samples: [Float], rate: Double, size: Int = 1024,
                        channels: AVAudioChannelCount = 1) -> [AVAudioPCMBuffer] {
    stride(from: 0, to: samples.count, by: size).map {
        floatBuffer(Array(samples[$0..<min($0 + size, samples.count)]), rate: rate, channels: channels)
    }
}

private func int16Count(_ b: AVAudioPCMBuffer) -> Int { Int(b.frameLength) }

/// `count` samples of a sine at `freq` Hz, sampled at `rate`.
private func tone(count: Int, freq: Double, rate: Double, amp: Float = 0.5) -> [Float] {
    var out = [Float](repeating: 0, count: count)
    let step = 2 * Double.pi * freq / rate
    for i in 0..<count { out[i] = Float(sin(Double(i) * step)) * amp }
    return out
}

func audioTests() {
    test("microphone follows the saved UID across disconnect and a new hardware ID") {
        let builtIn = MicDevice(id: 1, uid: "local", name: "Built-in")
        let headset = MicDevice(id: 2, uid: "usb", name: "Headset")
        var inputs = MicInputs(devices: [builtIn, headset], defaultID: 1)
        var opened: [UInt32?] = []
        func open(_ uid: String) throws {
            try inputs.route(uid).open { opened.append($0) }
        }
        try open("usb")
        try open("")
        inputs.devices = [builtIn]
        try open("usb")
        inputs.devices.append(MicDevice(id: 7, uid: "usb", name: "New name"))
        try open("usb")
        expectEqual(opened, [2, nil, nil, 7], "nil lets the engine follow System Default")
    }

    test("microphone falls back once if the preferred input fails to start") {
        let inputs = MicInputs(devices: [MicDevice(id: 2, uid: "usb", name: "Headset")], defaultID: 1)
        var attempts: [UInt32?] = []
        let actual = try inputs.route("usb").open { id in
            attempts.append(id)
            if id != nil { throw MicError.noInputDevice }
        }
        expectEqual(attempts, [2, nil])
        expectEqual(actual, 1)
        do {
            try MicInputs().route("usb").open { _ in expect(false, "no hardware to open") }
            expect(false, "no input should fail cleanly")
        } catch MicError.noInputDevice {}
    }

    // MARK: Local mic meter

    test("mic meter rests on silence, ignores low noise and handles full-scale negative PCM") {
        var level = MicEnvelope()
        let loud = [Int16](repeating: .min, count: 512)
        expect(!level.push(loud, atNs: 0), "no capture before listening")
        level.setEnabled(true, atNs: 0)
        expect(!level.push([], atNs: 0), "no samples")
        expect(!level.push([0, 0], atNs: 32 * ms), "mute")
        expect(!level.push([-20, 20], atNs: 64 * ms), "noise floor")
        expectEqual(level.read(atNs: 96 * ms), 0)
        expect(level.push(loud, atNs: 96 * ms), "first sound wakes the view")
        let first = level.read(atNs: 128 * ms)
        expect(first > 0.5 && first < 1, "attack is fast but smoothed")
        for i in 4...12 {
            expect(!level.push(loud, atNs: UInt64(i) * 32 * ms), "coalesce while a draw is pending")
        }
        let high = level.read(atNs: 400 * ms)
        expect(high > first && high <= 1, "bounded under sustained clipping")
    }

    test("mic meter follows loudness, decays to exact silence and wakes on the next word") {
        var level = MicEnvelope()
        level.setEnabled(true, atNs: 0)
        expect(level.push([-300, 300], atNs: 0), "quiet speech")
        let soft = level.read(atNs: 32 * ms)
        expect(!level.push([-6000, 6000], atNs: 32 * ms), "still drawing")
        let loud = level.read(atNs: 64 * ms)
        expect(soft > 0 && loud > soft, "soft and loud have different heights")
        expect(!level.push([0, 0], atNs: 64 * ms), "first muted buffer")
        let falling = level.read(atNs: 96 * ms)
        expect(falling > 0 && falling < loud, "a word does not blink off between sounds")
        for i in 3...11 { _ = level.push([0, 0], atNs: UInt64(i) * 32 * ms) }
        expectEqual(level.read(atNs: 384 * ms), 0)
        expect(!level.push([0], atNs: 384 * ms), "silence schedules nothing")
        expect(level.push([2000], atNs: 416 * ms), "resume after silence")
    }

    test("mic meter forgets stalled, cancelled and pre-wake samples") {
        var level = MicEnvelope()
        level.setEnabled(true, atNs: 10 * ms)
        expect(level.push([8000], atNs: 32 * ms), "cold start needs no transcript")
        expectEqual(level.read(atNs: 300 * ms), 0, "no input callbacks after mute")
        expect(level.push([8000], atNs: 320 * ms), "device resumed")
        level.setEnabled(false, atNs: 360 * ms)
        expect(!level.push([8000], atNs: 370 * ms), "disabled")
        level.setEnabled(true, atNs: 400 * ms)
        expect(!level.push([8000], atNs: 380 * ms), "late chunk from the last hold")
        expectEqual(level.read(atNs: 420 * ms), 0, "old scheduled draw cannot replay a level")
        expect(level.push([8000], atNs: 430 * ms), "new samples wake the meter")
        level.setEnabled(true, atNs: 440 * ms)
        expect(level.read(atNs: 450 * ms) > 0, "new partials must not clear the level")
    }

    // MARK: Resampler

    test("resampler 48k to 16k keeps duration") {
        let input = tone(count: 48_000, freq: 440, rate: 48_000)
        let fmt = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 48_000, channels: 1, interleaved: false)!
        guard let conv = PCMConverter(from: fmt, to: PCMConverter.pcm16k) else {
            expect(false, "no converter"); return
        }
        var total = 0
        for b in tapBuffers(input, rate: 48_000) { total += int16Count(try conv.convert(b)) }
        total += int16Count(try conv.flush())
        expect(abs(total - 16_000) <= 1, "48000 samples at 48 kHz gave \(total) at 16 kHz")
    }

    test("resampler downmixes stereo 44.1k to mono 16k and keeps duration") {
        let input = tone(count: 44_100, freq: 300, rate: 44_100)
        let fmt = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 44_100, channels: 2, interleaved: false)!
        guard let conv = PCMConverter(from: fmt, to: PCMConverter.pcm16k) else {
            expect(false, "no converter"); return
        }
        var total = 0
        var peak: Int16 = 0
        for b in tapBuffers(input, rate: 44_100, channels: 2) {
            let out = try conv.convert(b)
            total += int16Count(out)
            for i in 0..<Int(out.frameLength) { peak = max(peak, abs(out.int16ChannelData![0][i])) }
        }
        total += int16Count(try conv.flush())
        expect(abs(total - 16_000) <= 1, "1 s of 44.1 kHz stereo gave \(total) at 16 kHz")
        expect(peak > 8_000, "the tone survived the downmix (peak \(peak))")
    }

    // MARK: Capture time

    test("capture time converts the tap's host time to CLOCK_UPTIME_RAW ns") {
        let ticks = AVAudioTime.hostTime(forSeconds: 1.5)
        let ns = captureTimeNs(hostTime: ticks, hostTimeValid: true, fallbackNs: 7)
        expect(abs(Int64(ns) - 1_500_000_000) <= 1_000, "1.5 s of host ticks is \(ns) ns")
        expectEqual(captureTimeNs(hostTime: ticks, hostTimeValid: false, fallbackNs: 7), 7)
        // On the same clock as nowNs(): a host time read now converts to now.
        let now = nowNs()
        let fromHost = captureTimeNs(hostTime: mach_absolute_time(), hostTimeValid: true, fallbackNs: 0)
        expect(fromHost >= now && fromHost - now < 5 * ms, "host time \(fromHost) vs now \(now)")
        // And through AVAudioTime, as the tap delivers it.
        let when = AVAudioTime(hostTime: ticks)
        expectEqual(captureTimeNs(of: when, fallbackNs: 7), ns)
    }

    test("conversion clock backs the stamp off by the audio the converter still holds") {
        var c = ConversionClock(inRate: 48_000, outRate: 16_000)
        expectEqual(c.firstOutputNs(bufferCaptureNs: 1_000 * ms), 1_000 * ms)  // nothing held yet
        c.advance(inFrames: 1024, outFrames: 336)  // 21.333 ms in, 21.0 ms out
        expectEqual(c.heldNs, 333_333)
        expectEqual(c.firstOutputNs(bufferCaptureNs: 1_021 * ms + 333_333), 1_021 * ms)
        c.advance(inFrames: 512, outFrames: 176)  // 1536 in = 32 ms, 512 out = 32 ms
        expectEqual(c.heldNs, 0)
        expectEqual(c.firstOutputNs(bufferCaptureNs: 1_032 * ms), 1_032 * ms)
    }

    // MARK: Chunker

    test("chunker emits 512 sample chunks with advancing timestamps") {
        var k = Chunker()
        let t0: UInt64 = 5_000 * ms
        var chunks: [AudioChunk] = []
        var at = t0
        // Tap-like buffers of 341 samples (1024 frames at 48 kHz), stamped from their own capture time.
        for i in 0..<9 {
            let samples = [Int16](repeating: Int16(i), count: 341)
            chunks += k.push(samples, firstSampleNs: at)
            at += 341 * Chunker.sampleNs
        }
        expectEqual(chunks.count, (9 * 341) / 512)
        expect(chunks.allSatisfy { $0.samples.count == 512 }, "every chunk is 512 samples")
        expectEqual(chunks.first?.tNs, t0)
        for (a, b) in zip(chunks, chunks.dropFirst()) { expectEqual(b.tNs - a.tNs, 32_000_000) }
        expectEqual(k.pendingCount, 9 * 341 - chunks.count * 512)
    }

    test("a chunk is stamped from the buffer that holds its first sample") {
        var k = Chunker()
        // 600 samples at t = 0, then 600 more whose capture time is 1 µs later than the count says
        // (clock drift): the second chunk starts inside the second buffer, so it takes that buffer's time.
        _ = k.push([Int16](repeating: 1, count: 600), firstSampleNs: 0)
        let second = 600 * Chunker.sampleNs + 1_000
        let out = k.push([Int16](repeating: 2, count: 600), firstSampleNs: second)
        expectEqual(out.count, 1)
        expectEqual(out.first?.tNs, 512 * Chunker.sampleNs)  // second chunk: sample 512, still in buffer 1
        let more = k.push([Int16](repeating: 3, count: 512), firstSampleNs: second + 600 * Chunker.sampleNs)
        expectEqual(more.count, 1)
        expectEqual(more.first?.tNs, second + (1024 - 600) * Chunker.sampleNs)  // sample 1024 is in buffer 2
    }

    test("a gap in capture time drops the partial chunk so the core sees the gap") {
        var k = Chunker()
        _ = k.push([Int16](repeating: 1, count: 300), firstSampleNs: 0)
        // The next buffer starts 100 ms late: the engine lost audio.
        let late: UInt64 = 300 * Chunker.sampleNs + 100 * ms
        let out = k.push([Int16](repeating: 2, count: 512), firstSampleNs: late)
        expectEqual(out.count, 1)
        expectEqual(out.first?.tNs, late)
        expectEqual(out.first?.samples.first, 2)
    }

    test("mic pipeline stamps chunks with the capture time of their first sample") {
        // A 48 kHz stream whose tone starts exactly 0.5 s in. The chunk timestamps plus the sample index
        // must put the onset at 0.5 s after the first buffer's capture time, within 1 ms.
        let rate = 48_000.0
        // cos starts at full amplitude, so the onset is a sharp edge.
        var input = [Float](repeating: 0, count: 48_000)
        for i in 24_000..<48_000 { input[i] = Float(cos(Double(i - 24_000) * 2 * .pi * 1000 / rate)) * 0.8 }
        let fmt = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: rate, channels: 1, interleaved: false)!
        guard let p = MicPipeline(inputFormat: fmt) else { expect(false, "no pipeline"); return }
        let t0: UInt64 = 10_000 * ms
        var chunks: [AudioChunk] = []
        var frames = 0
        for b in tapBuffers(input, rate: rate) {
            let capture = t0 + UInt64(Double(frames) / rate * 1e9)
            chunks += try p.process(b, captureNs: capture)
            frames += Int(b.frameLength)
        }
        chunks += try p.flush()
        expect(chunks.count >= 31, "about 1 s of 32 ms chunks, got \(chunks.count)")
        for (a, b) in zip(chunks, chunks.dropFirst()) { expectEqual(b.tNs - a.tNs, 32_000_000) }
        var onset: UInt64?
        for c in chunks where onset == nil {
            if let i = c.samples.firstIndex(where: { abs(Int32($0)) > 13_000 }) {
                onset = c.tNs + UInt64(i) * Chunker.sampleNs
            }
        }
        guard let onset else { expect(false, "no onset found"); return }
        let error = Int64(onset) - Int64(t0 + 500 * ms)
        expect(abs(error) <= 1_000_000, "onset stamped \(Double(error) / 1e6) ms from the truth")
    }

    // MARK: Echo cancellation

    test("a voice-processed mic keeps the cleaned channel and never the speaker's sound") {
        // Channel 0 is the user, quiet; the other eight are Wingsuit's own voice, loud.
        let rate = 48_000.0
        let layout = AVAudioChannelLayout(layoutTag: kAudioChannelLayoutTag_DiscreteInOrder | 9)!
        let user = tone(count: 48_000, freq: 440, rate: rate, amp: 0.1)
        let own = tone(count: 48_000, freq: 1000, rate: rate, amp: 0.8)
        func hear(_ interleaved: Bool) throws -> [Int16] {
            let fmt = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: rate, interleaved: interleaved,
                                    channelLayout: layout)
            guard let p = MicPipeline(inputFormat: fmt, voiceProcessed: true) else {
                expect(false, "no pipeline")
                return []
            }
            var chunks: [AudioChunk] = []
            for start in stride(from: 0, to: user.count, by: 1024) {
                let n = min(1024, user.count - start)
                let buf = AVAudioPCMBuffer(pcmFormat: fmt, frameCapacity: AVAudioFrameCount(n))!
                buf.frameLength = AVAudioFrameCount(n)
                for ch in 0..<9 {
                    for i in 0..<n {
                        buf.floatChannelData![ch][i * buf.stride] = ch == 0 ? user[start + i] : own[start + i]
                    }
                }
                chunks += try p.process(buf, captureNs: UInt64(Double(start) / rate * 1e9))
            }
            return (chunks + (try p.flush())).flatMap(\.samples)
        }
        guard let mono = MicPipeline(inputFormat: floatBuffer([0], rate: rate).format) else { return }
        let alone = (try mono.process(floatBuffer(user, rate: rate), captureNs: 0) + (try mono.flush())).flatMap(\.samples)
        for interleaved in [false, true] {
            let heard = try hear(interleaved)
            expectEqual(heard.count, alone.count)
            // The same as a mic that heard the user alone.
            let worst = zip(heard, alone).map { abs(Int($0) - Int($1)) }.max() ?? .max
            expect(worst <= 40, "interleaved \(interleaved): off by \(worst)")
        }
    }

    test("a mic whose devices refuse echo cancellation still opens") {
        var tries: [Bool] = []
        expect(try startCancellingEcho(true) { tries.append($0) }, "it runs")
        expect(!(try startCancellingEcho(true) {
            tries.append($0)
            if $0 { throw MicError.noInputDevice }
        }), "refused: the plain mic")
        expect(!(try startCancellingEcho(false) { tries.append($0) }), "not asked for")
        expectEqual(tries, [true, true, false, false])
    }

    test("the device voice processing makes is never offered as a microphone") {
        expect(MicInputs.isVoiceProcessing("VPAUAggregateAudioDevice-0x600002d1c0a0"), "macOS's own")
        expect(!MicInputs.isVoiceProcessing("BuiltInMicrophoneDevice"), "a real one")
    }

    // MARK: Transcript assembly

    test("apple's transcriber runs only while the core's stt.engine says apple") {
        var sw = SttSwitch()
        expect(!sw.appleActive, "nothing runs before the core says which engine")
        expectEqual(sw.set(.voxtral), nil, "voxtral first: apple never started, nothing to stop")
        expectEqual(sw.set(.apple), .start)
        expect(sw.appleActive, "apple runs")
        expectEqual(sw.set(.apple), nil, "said again: already running")
        expectEqual(sw.set(.voxtral), .stop)
        expect(!sw.appleActive, "apple stopped")
        expectEqual(sw.set(.voxtral), nil)
        expectEqual(sw.set(.apple), .start, "back to apple: it starts again")
    }

    test("stt switches run one after another, in the order they came") {
        // apple → voxtral → apple: the session's end (slow) must finish before the warm-up, or
        // the transcriber ends up cold while the mic feeds it.
        let jobs = SerialTasks()
        let log = Locked<[String]>([])
        let done = DispatchSemaphore(value: 0)
        jobs.run {
            try? await Task.sleep(nanoseconds: 50 * ms)
            log.with { $0.append("finishAndWait") }
        }
        jobs.run { log.with { $0.append("warm") } }
        jobs.run { done.signal() }
        expect(done.wait(timeout: .now() + 10) == .success, "the jobs ran")
        expectEqual(log.with { $0 }, ["finishAndWait", "warm"])
    }

    test("partials carry the whole utterance and the final closes it") {
        var a = TranscriptAssembler()
        expectEqual(a.result(text: "open", isFinal: false, endSec: 0.4), .partial(utterance: 1, text: "open"))
        expectEqual(a.result(text: "open the", isFinal: false, endSec: 0.6), .partial(utterance: 1, text: "open the"))
        // A finalized segment, then volatile text after it.
        expectEqual(a.result(text: "Open the Q4 sheet", isFinal: true, endSec: 1.2),
                    .partial(utterance: 1, text: "Open the Q4 sheet"))
        expectEqual(a.result(text: "and update", isFinal: false, endSec: 1.6),
                    .partial(utterance: 1, text: "Open the Q4 sheet and update"))
        expectEqual(a.result(text: " and update the totals", isFinal: true, endSec: 2.4),
                    .partial(utterance: 1, text: "Open the Q4 sheet and update the totals"))
        expectEqual(a.finish(boundarySec: 2.5), .final(utterance: 1, text: "Open the Q4 sheet and update the totals"))
        expectEqual(a.utterance, 2)
        expectEqual(a.result(text: "stop", isFinal: false, endSec: 3.0), .partial(utterance: 2, text: "stop"))
    }

    test("an empty volatile result revokes the volatile text") {
        var a = TranscriptAssembler()
        _ = a.result(text: "uh", isFinal: false, endSec: 0.3)
        expectEqual(a.result(text: "", isFinal: false, endSec: 0.3), .partial(utterance: 1, text: ""))
        expectEqual(a.result(text: "", isFinal: false, endSec: 0.4), nil)  // no change, nothing to send
        expectEqual(a.finish(boundarySec: 0.5), nil)  // nothing heard: no final, the number stays
        expectEqual(a.utterance, 1)
    }

    test("results for a closed utterance are dropped") {
        var a = TranscriptAssembler()
        _ = a.result(text: "hello", isFinal: false, endSec: 0.5)
        _ = a.finish(boundarySec: 0.8)
        // A late final for audio before the boundary belongs to utterance 1, which is already sent.
        expectEqual(a.result(text: "hello", isFinal: true, endSec: 0.6), nil)
        expectEqual(a.result(text: "next", isFinal: false, endSec: 1.4), .partial(utterance: 2, text: "next"))
    }

    test("a new analyzer's timeline starts over, but utterance numbers go on") {
        var a = TranscriptAssembler()
        _ = a.result(text: "open notes", isFinal: false, endSec: 120)
        expectEqual(a.finish(boundarySec: 121), .final(utterance: 1, text: "open notes"))
        _ = a.result(text: "and wr", isFinal: false, endSec: 122)
        a.newTimeline()  // the analyzer failed and a fresh one starts at 0 s
        expectEqual(a.result(text: "hello", isFinal: false, endSec: 0.5), .partial(utterance: 2, text: "hello"))
        expectEqual(a.finish(boundarySec: 0.6), .final(utterance: 2, text: "hello"))
    }

    // MARK: Finalize by time (stt.finalize carries the turn end's capture time)

    // Chunks of 32 ms captured back to back from 10 s, fed to an analyzer at 16 kHz.
    func timeline(chunks: Int, from t0: UInt64 = 10_000 * ms) -> AudioTimeline {
        var tl = AudioTimeline()
        for k in 0..<chunks { tl.append(captureNs: t0 + UInt64(k) * 32 * ms, frames: 512, rate: 16_000) }
        return tl
    }

    test("speech input keeps the start of a cold command in capture order") {
        var pending = StartupAudio()
        let first = AudioChunk(tNs: 12 * ms, samples: [1, 2, 3])
        let next = AudioChunk(tNs: 44 * ms, samples: [4, 5, 6])
        pending.push(first)
        pending.push(next)
        expectEqual(pending.take(), [first, next])
        expectEqual(pending.take(), [], "a second warmup never replays speech")
        expect(!pending.discard(), "everything reached the analyzer")
    }

    test("speech input drops the whole cold command on overflow instead of replaying a suffix") {
        var pending = StartupAudio()
        let c = AudioChunk(tNs: 0, samples: [Int16](repeating: 1, count: Chunker.size))
        for _ in 0...(StartupAudio.limit / Chunker.size) { pending.push(c) }
        expect(pending.overflow, "the startup queue is bounded")
        pending.push(c)
        expectEqual(pending.take(), [], "no clipped words on warmup")
        expect(pending.discard(), "the caller can tell the user to repeat it")
        pending.push(c)
        expectEqual(pending.take(), [c], "the following command starts clean")
    }

    test("speech input release and cancellation clear warming audio before the next turn") {
        let t = Transcriber()
        t.feed([1, 2], tNs: 2 * ms)
        expect(t.finalize(), "signal a command that ended before readiness")
        expect(!t.finalize(), "a duplicate release sees no audio")
        t.feed([3, 4], tNs: 5 * ms)
        t.cancel()
        expect(!t.finalize(), "stop discarded the queued audio")
        t.feed([5, 6], tNs: 7 * ms)
        expect(t.finalize(throughNs: 8 * ms, utterance: 1), "an early turn end drops pending input too")
        expect(!t.finalize(), "turn end cannot leak into the next hold")
    }

    test("speech input cancellation retires a partial and late callbacks cannot reuse its number") {
        var a = TranscriptAssembler()
        expectEqual(a.result(text: "open", isFinal: false, endSec: 0.1), .partial(utterance: 1, text: "open"))
        a.cancel()
        a.cancel()
        expectEqual(a.finish(boundarySec: 0), nil)
        expectEqual(a.result(text: "scroll", isFinal: false, endSec: 0.1), .partial(utterance: 2, text: "scroll"))
    }

    test("speech input closes file-like holds but keeps hands-free audio streaming") {
        var p = FinalizePlanner()
        p.timeline = timeline(chunks: 10)
        let release = p.plan(micClosed: true, throughNs: nil)
        expectEqual(release?.endInput, true, "without a next frame timed finalize can hang")
        expectEqual(release?.through ?? -1, 0.32, accuracy: 1e-9)
        expect(p.plan(micClosed: false, throughNs: 10_320 * ms) == nil, "same audio")
        p.finished(sec: 0.32)
        p.timeline.append(captureNs: 12_000 * ms, frames: 512, rate: 16_000)
        let held = p.plan(micClosed: false, throughNs: nil)
        expectEqual(held?.endInput, false, "always-on still captures after a hold")
        expectEqual(held?.through ?? -1, 0.352, accuracy: 1e-9)
    }

    test("speech input never closes streaming audio at a timed turn end") {
        var p = FinalizePlanner()
        p.timeline = timeline(chunks: 10)
        let turn = p.plan(micClosed: false, throughNs: 10_200 * ms)
        expectEqual(turn?.through ?? -1, 0.2, accuracy: 1e-9)
        expectEqual(turn?.endInput, false)
        p.finished(sec: 0.2)
        expectEqual(p.release() ?? -1, 0.32, accuracy: 1e-9)
    }

    test("speech input mic close supersedes a timed request for its very last frame") {
        var p = FinalizePlanner()
        p.timeline = timeline(chunks: 10)
        let turn = p.plan(micClosed: false, throughNs: 10_320 * ms)
        expectEqual(turn?.endInput, false)
        expect(p.plan(micClosed: false, throughNs: 10_320 * ms) == nil, "duplicate timestamp")
        let release = p.plan(micClosed: true, throughNs: nil)
        expectEqual(release?.endInput, true, "the timed call cannot wait for the next press")
        expectEqual(release?.through ?? -1, 0.32, accuracy: 1e-9)
    }

    test("speech input drops an expired turn end instead of cancelling the next cold request") {
        let t = Transcriber()
        t.feed([1, 2], tNs: 10 * ms)
        expect(!t.finalize(throughNs: 8 * ms, utterance: 1), "the previous turn already closed")
        expect(t.finalize(), "the new turn was still queued")
    }

    test("speech input forgets the old engine during sleep, disconnect and cancellation") {
        var sw = SttSwitch()
        expectEqual(sw.set(.apple), .start)
        expectEqual(sw.suspend(true), .stop)
        expect(!sw.appleActive, "no warmup during sleep")
        expectEqual(sw.set(.apple), nil)
        expectEqual(sw.suspend(false), .start)
        expectEqual(sw.set(nil), .stop)
        expectEqual(sw.suspend(true), nil)
        expectEqual(sw.suspend(false), nil, "wait for the new connection's engine")
        expectEqual(sw.set(.voxtral), nil)
        expectEqual(sw.suspend(true), nil)
        expectEqual(sw.set(.apple), nil)
        expectEqual(sw.suspend(false), .start)
    }

    test("the audio timeline maps capture time to analyzer seconds across a gap") {
        var tl = timeline(chunks: 10)  // 10.000–10.320 s captured, 0–0.32 s analyzed
        expectEqual(tl.spans.count, 1, "back-to-back chunks merge")
        tl.append(captureNs: 20_000 * ms, frames: 512, rate: 16_000)  // the mic reopened 10 s later
        expectEqual(tl.spans.count, 2)
        expectEqual(tl.endSec, 0.352, accuracy: 1e-9)
        expectEqual(tl.seconds(atCaptureNs: 10_100 * ms), 0.1, accuracy: 1e-9)
        expectEqual(tl.seconds(atCaptureNs: 15_000 * ms), 0.32, accuracy: 1e-9, "a gap maps to the next span")
        expectEqual(tl.seconds(atCaptureNs: 20_016 * ms), 0.336, accuracy: 1e-9)
        expectEqual(tl.seconds(atCaptureNs: 99_000 * ms), 0.352, accuracy: 1e-9, "past the end: the end")
        expectEqual(tl.captureNs(atSec: 0.1), 10_100 * ms)
        expectEqual(tl.captureNs(atSec: 0.32), 20_000 * ms, "the first sample at or after")
        expect(tl.captureNs(atSec: 0.352) == nil, "nothing fed after the end")
        tl.prune(before: 0.32)
        expectEqual(tl.spans.count, 1, "spans wholly before the boundary go")
        expectEqual(tl.seconds(atCaptureNs: 20_016 * ms), 0.336, accuracy: 1e-9)
    }

    test("a turn end before the next utterance's first partial finalizes that utterance") {
        // Always on: utterance 1 was finalized through 0.32 s; utterance 2 is being spoken but no
        // partial has arrived, so the core's stt.finalize still names utterance 1.
        var p = FinalizePlanner()
        p.timeline = timeline(chunks: 40)  // 10.000–11.280 s
        let first = p.release()
        expectEqual(first ?? -1, 1.28, accuracy: 1e-9)
        p.finished(sec: 1.28)
        for k in 40..<80 { p.timeline.append(captureNs: 10_000 * ms + UInt64(k) * 32 * ms, frames: 512, rate: 16_000) }
        // The turn end at 12.000 s capture time: after utterance 2's first sample (11.280 s).
        let through = p.turnEnd(throughNs: 12_000 * ms)
        expectEqual(through ?? -1, 2.0, accuracy: 1e-9, "finalize through the turn end's audio time")
    }

    test("a turn end for audio a ⌥Space release already finalized is dropped") {
        var p = FinalizePlanner()
        p.timeline = timeline(chunks: 40)
        _ = p.release()
        p.finished(sec: 1.28)
        // Hold mode: the mic closed at release; nothing new was fed.
        expect(p.turnEnd(throughNs: 11_200 * ms) == nil, "hold: nothing open")
        // Always on: silence keeps flowing after the release, but the turn end is before it.
        for k in 40..<50 { p.timeline.append(captureNs: 10_000 * ms + UInt64(k) * 32 * ms, frames: 512, rate: 16_000) }
        expect(p.turnEnd(throughNs: 11_200 * ms) == nil, "always on: the turn end is in closed audio")
    }

    test("a turn end while a release's finalize is in flight joins it") {
        var p = FinalizePlanner()
        p.timeline = timeline(chunks: 40)
        expect(p.release() != nil, "release starts a finalize")
        expect(p.turnEnd(throughNs: 11_200 * ms) == nil, "the turn end is inside the finalize in flight")
        expect(p.release() == nil, "nothing new fed: no second finalize")
        p.finished(sec: 1.28)
        expect(p.release() == nil, "still nothing new")
    }

    test("a turn end in a capture gap finalizes through the audio before the gap") {
        var p = FinalizePlanner()
        p.timeline = timeline(chunks: 10)  // 10.000–10.320 s
        p.timeline.append(captureNs: 20_000 * ms, frames: 512, rate: 16_000)
        let through = p.turnEnd(throughNs: 15_000 * ms)
        expectEqual(through ?? -1, 0.32, accuracy: 1e-9)
    }

    test("nothing fed means nothing to finalize") {
        var p = FinalizePlanner()
        expect(p.release() == nil, "release")
        expect(p.turnEnd(throughNs: 1) == nil, "turn end")
    }

    test("finalize gives up on a stalled analyzer after its timeout") {
        func run(_ ns: UInt64, _ body: @escaping @Sendable () async throws -> Void) -> (Bool, UInt64) {
            let out = Locked<Bool>(false)
            let done = DispatchSemaphore(value: 0)
            let t0 = nowNs()
            Task.detached {
                let ok = await Transcriber.withTimeout(ns: ns, body)
                out.with { $0 = ok }
                done.signal()
            }
            done.wait()
            return (out.with { $0 }, (nowNs() - t0) / ms)
        }
        let (fast, _) = run(500 * ms) { try await Task.sleep(nanoseconds: 5 * ms) }
        expect(fast, "a quick finalize finishes")
        let (failed, _) = run(500 * ms) { throw TranscriberError.noModel }
        expect(!failed, "a failed finalize is not ok")
        // A body that never returns (it ignores cancellation) must not hold the caller.
        // A body that ignores cancellation; it stops once the test is done with it.
        let stop = Locked(false)
        let (stalled, took) = run(50 * ms) {
            while !stop.with({ $0 }) { try? await Task.sleep(nanoseconds: 10 * ms) }
        }
        stop.with { $0 = true }
        expect(!stalled, "stalled")
        expect(took < 400, "returned after \(took) ms")
    }

    // MARK: --transcribe-file

    test("transcribe-file prints the core's transcript line format") {
        let line = FileTranscriber.line(tMs: 731, text: "open the \"Q4\" sheet", final: false)
        expectEqual(line, #"{"final":false,"t_ms":731,"text":"open the \"Q4\" sheet"}"#)
        let obj = try JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any]
        expectEqual(obj?["t_ms"] as? Int, 731)
        expectEqual(obj?["final"] as? Bool, false)
    }

    test("transcribe-file paces chunk k at start plus (k+1) x 32 ms in realtime") {
        expectEqual(FileTranscriber.deadlineNs(chunk: 0, startNs: 1_000), 1_000 + 32 * ms)
        expectEqual(FileTranscriber.deadlineNs(chunk: 9, startNs: 1_000), 1_000 + 320 * ms)
    }

    test("transcribe-file reads its options") {
        expectEqual(FileTranscriber.Options(arguments: []), FileTranscriber.Options())
        let o = FileTranscriber.Options(arguments: ["--realtime", "--finalize-at", "2400", "--no-install",
                                                    "--finalize-at", "900"])
        expectEqual(o, FileTranscriber.Options(realtime: true, install: false, finalizeAtMs: [900, 2400]))
    }

    test("transcribe-file sends a turn end after the chunk that reaches its time") {
        expectEqual(FileTranscriber.finalizeChunk(atMs: 32), 0)
        expectEqual(FileTranscriber.finalizeChunk(atMs: 33), 1)
        expectEqual(FileTranscriber.finalizeChunk(atMs: 2400), 74)
    }

    // MARK: OCR

    test("ocr boxes become global top-left points from the capture origin") {
        // A 2x capture (1600x1200 px) of an 800x600 pt window at (100, 50).
        let origin = Rect(x: 100, y: 50, w: 800, h: 600)
        let r = OCRGeometry.globalRect(pixel: CGRect(x: 200, y: 240, width: 320, height: 120),
                                       imageSize: CGSize(width: 1600, height: 1200), origin: origin)
        expectEqual(r, Rect(x: 200, y: 170, w: 160, h: 60))
    }

    test("ocr reads a rendered PNG and answers with global boxes") {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("wingsuit-ocr-\(getpid())")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let png = dir.appendingPathComponent("q4.png")
        try renderTextPNG("Q4 totals", size: CGSize(width: 600, height: 160), at: CGPoint(x: 40, y: 50), to: png)
        let origin = Rect(x: 1000, y: 300, w: 300, h: 80)  // a 2x image of a 300x80 pt window
        let reply = OCR.recognizeBlocking(request: 9, pngPath: png.path, origin: origin)
        guard case let .ocrResult(request, boxes) = reply else { expect(false, "not an ocr.result"); return }
        expectEqual(request, 9)
        let hit = boxes.first { $0.text.contains("totals") }
        expect(hit != nil, "found the text, got \(boxes.map(\.text))")
        if let f = hit?.frame {
            // Drawn at (40, 50) px from the top-left of a 2x image: (1020, 325) pt, give or take the glyph box.
            expect(f.x > 1010 && f.x < 1035, "x \(f.x)")
            expect(f.y > 310 && f.y < 340, "y \(f.y)")
            expect(f.x + f.w < 1300 && f.y + f.h < 380, "inside the window: \(f)")
        }
    }

    // MARK: Speaker

    test("speak confirms follows the setting, off by default") {
        expect(!Speaker.enabled([:]), "off by default")
        expect(Speaker.enabled(["general.speak_confirms": .bool(true)]), "on")
        expect(!Speaker.enabled(["general.speak_confirms": .bool(false)]), "off")
    }

    test("the user's words stop the voice, and its own words never do") {
        let stop = BarState(kind: .listening, text: "stop")
        expect(Speaker.interrupted(by: stop, echoCancelled: true), "said over the voice")
        expect(!Speaker.interrupted(by: stop, echoCancelled: false), "it may be hearing itself")
        expect(!Speaker.interrupted(by: BarState(kind: .listening, text: ""), echoCancelled: true), "a noise")
        expect(!Speaker.interrupted(by: BarState(kind: .waiting, text: "It is 44."), echoCancelled: true), "the answer")
    }
}

/// Draws `text` in black on white into a PNG, with its top-left at `at` (pixels, top-left origin).
private func renderTextPNG(_ text: String, size: CGSize, at: CGPoint, to url: URL) throws {
    let cs = CGColorSpaceCreateDeviceRGB()
    guard let ctx = CGContext(data: nil, width: Int(size.width), height: Int(size.height), bitsPerComponent: 8,
                              bytesPerRow: 0, space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
    else { throw NSError(domain: "test", code: 1) }
    ctx.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
    ctx.fill(CGRect(origin: .zero, size: size))
    let font = NSFont.systemFont(ofSize: 48, weight: .medium)
    let str = NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: NSColor.black])
    let line = CTLineCreateWithAttributedString(str)
    // CG is bottom-left: baseline = height - top - ascent.
    ctx.textPosition = CGPoint(x: at.x, y: size.height - at.y - font.ascender)
    CTLineDraw(line, ctx)
    guard let image = ctx.makeImage(),
          let dest = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil)
    else { throw NSError(domain: "test", code: 2) }
    CGImageDestinationAddImage(dest, image, nil)
    guard CGImageDestinationFinalize(dest) else { throw NSError(domain: "test", code: 3) }
}
