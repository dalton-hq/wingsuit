// Swift 6 runtime isolation check: an AVAudioNode tap block written inside a @MainActor type
// is called on the audio render thread. Does it trap?
import AVFoundation

@MainActor final class Capture {
    let engine = AVAudioEngine()
    var count = 0
    func run(isolatedClosure: Bool) throws {
        let fmt = AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1)!
        let player = AVAudioPlayerNode()
        engine.attach(player)
        engine.connect(player, to: engine.mainMixerNode, format: fmt)
        try engine.enableManualRenderingMode(.offline, format: fmt, maximumFrameCount: 4096)
        if isolatedClosure {
            // Closure formed in a @MainActor method -> MainActor-isolated in Swift 6.
            engine.mainMixerNode.installTap(onBus: 0, bufferSize: 1024, format: nil) { buf, when in
                print("tap (isolated closure) frames=\(buf.frameLength) main=\(Thread.isMainThread)")
            }
        } else {
            engine.mainMixerNode.installTap(onBus: 0, bufferSize: 1024, format: nil, block: Capture.makeTap())
        }
        let b = AVAudioPCMBuffer(pcmFormat: fmt, frameCapacity: 48000)!; b.frameLength = 48000
        player.scheduleBuffer(b)
        try engine.start(); player.play()
        let out = AVAudioPCMBuffer(pcmFormat: engine.manualRenderingFormat, frameCapacity: 4096)!
        let e = engine
        let t = Thread { for _ in 0..<12 { _ = try? e.renderOffline(4096, to: out) } }   // render on a non-main thread
        t.start()
    }
    /// A nonisolated factory: the closure it returns has no actor isolation, so it is safe on any thread.
    nonisolated static func makeTap() -> AVAudioNodeTapBlock {
        { buf, _ in print("tap (nonisolated closure) frames=\(buf.frameLength) main=\(Thread.isMainThread)") }
    }
}

@main struct M {
    @MainActor static func main() async throws {
        let c = Capture()
        try c.run(isolatedClosure: CommandLine.arguments.contains("--isolated"))
        try await Task.sleep(for: .milliseconds(800))
        print("done")
    }
}
