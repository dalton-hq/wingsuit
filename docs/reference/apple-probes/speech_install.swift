import Foundation
import Speech

@main
struct Install {
    static func main() async {
        let locale = Locale(identifier: "en-US")
        let t = SpeechTranscriber(locale: locale, preset: .timeIndexedProgressiveTranscription)
        print("status before =", await AssetInventory.status(forModules: [t]))
        do {
            let t0 = Date()
            if let req = try await AssetInventory.assetInstallationRequest(supporting: [t]) {
                print("got request; progress total =", req.progress.totalUnitCount)
                let obs = req.progress.observe(\.fractionCompleted) { p, _ in
                    print(String(format: "  progress %.1f%%", p.fractionCompleted * 100))
                }
                try await req.downloadAndInstall()
                obs.invalidate()
                print("downloadAndInstall done in", Date().timeIntervalSince(t0), "s")
            } else {
                print("no request needed (already installed)")
            }
        } catch {
            print("ERROR:", error, (error as NSError).domain, (error as NSError).code, (error as NSError).userInfo)
        }
        print("status after =", await AssetInventory.status(forModules: [t]))
        print("reservedLocales =", await AssetInventory.reservedLocales.map { $0.identifier })
        print("installedLocales =", await SpeechTranscriber.installedLocales.map { $0.identifier })
        print("bestAvailableAudioFormat =", await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [t]).map { "\($0)" } ?? "nil")
    }
}
