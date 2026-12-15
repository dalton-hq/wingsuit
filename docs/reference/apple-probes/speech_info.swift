import Foundation
import Speech
import AVFoundation

@main
struct Info {
    static func main() async {
        print("SFSpeechRecognizer.authorizationStatus =", SFSpeechRecognizer.authorizationStatus().rawValue)
        print("SpeechTranscriber.isAvailable =", SpeechTranscriber.isAvailable)
        let sup = await SpeechTranscriber.supportedLocales
        print("SpeechTranscriber.supportedLocales count =", sup.count, sup.map { $0.identifier(.bcp47) }.sorted().joined(separator: ","))
        let inst = await SpeechTranscriber.installedLocales
        print("SpeechTranscriber.installedLocales =", inst.map { $0.identifier(.bcp47) })
        let dsup = await DictationTranscriber.supportedLocales
        print("DictationTranscriber.supportedLocales count =", dsup.count)
        let dinst = await DictationTranscriber.installedLocales
        print("DictationTranscriber.installedLocales =", dinst.map { $0.identifier(.bcp47) })
        print("Locale.current =", Locale.current.identifier)
        let loc = await SpeechTranscriber.supportedLocale(equivalentTo: Locale(identifier: "en-US"))
        print("supportedLocale(equivalentTo: en-US) =", loc?.identifier ?? "nil")
        let t = SpeechTranscriber(locale: loc ?? Locale(identifier: "en-US"), preset: .timeIndexedProgressiveTranscription)
        let st = await AssetInventory.status(forModules: [t])
        print("AssetInventory.status =", st)
        print("maximumReservedLocales =", AssetInventory.maximumReservedLocales)
        print("reservedLocales =", await AssetInventory.reservedLocales.map { $0.identifier })
        let fmt = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [t])
        print("bestAvailableAudioFormat =", fmt.map { "\($0)" } ?? "nil")
        let nat = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16000, channels: 1, interleaved: true)!
        let fmt2 = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [t], considering: nat)
        print("bestAvailableAudioFormat(considering 16k Int16) =", fmt2.map { "\($0)" } ?? "nil")
        print("transcriber.availableCompatibleAudioFormats =", await t.availableCompatibleAudioFormats.map { "\($0)" })
        let d = DictationTranscriber(locale: Locale(identifier: "en-US"), preset: .progressiveShortDictation)
        print("Dictation status =", await AssetInventory.status(forModules: [d]))
        print("Dictation formats =", await d.availableCompatibleAudioFormats.map { "\($0)" })
        let det = SpeechDetector()
        print("SpeechDetector status =", await AssetInventory.status(forModules: [det]))
    }
}
