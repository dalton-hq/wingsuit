import Foundation
import Speech
import AVFoundation

@main struct Misc {
    static func main() async {
        setvbuf(stdout, nil, _IONBF, 0)
        for id in ["he-IL"] { print("he-IL status:", await AssetInventory.status(forModules: [SpeechTranscriber(locale: Locale(identifier: id), preset: .transcription)])) }
        for id in ["en_IL"] {
            let st = await SpeechTranscriber.supportedLocale(equivalentTo: Locale(identifier: id))
            let dt = await DictationTranscriber.supportedLocale(equivalentTo: Locale(identifier: id))
            print("supportedLocale(equivalentTo: \(id)): SpeechTranscriber=\(st?.identifier ?? "nil") DictationTranscriber=\(dt?.identifier ?? "nil")")
        }
        // Feed the wrong format (Float32) to an analyzer whose module wants Int16.
        let t = SpeechTranscriber(locale: Locale(identifier: "en-US"), preset: .progressiveTranscription)
        if let r = try? await AssetInventory.assetInstallationRequest(supporting: [t]) { try? await r.downloadAndInstall() }
        let f32 = AVAudioFormat(standardFormatWithSampleRate: 16000, channels: 1)!
        let b = AVAudioPCMBuffer(pcmFormat: f32, frameCapacity: 512)!; b.frameLength = 512
        let (stream, cont) = AsyncStream.makeStream(of: AnalyzerInput.self)
        let analyzer = SpeechAnalyzer(modules: [t])
        let res = Task { do { for try await _ in t.results {} ; return "results ended" } catch { return "results threw: \(error)" } }
        do {
            print("start"); try await analyzer.start(inputSequence: stream)
            print("yield"); cont.yield(AnalyzerInput(buffer: b)); cont.finish()
            print("finalize")
            try await analyzer.finalizeAndFinishThroughEndOfInput()
            print("wrong format: no error from analyzer")
        } catch { let e = error as NSError; print("wrong format: analyzer threw \(e.domain) \(e.code): \(e.localizedDescription)") }
        print(await res.value)
    }
}
