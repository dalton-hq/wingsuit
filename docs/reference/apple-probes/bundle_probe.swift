// Runs inside Wingsuit.app (LSUIElement) to report identity, permission states and whether
// SpeechTranscriber works for this bundle without Speech Recognition authorization.
// Never prompts: only preflight/status calls (no tapCreate, no mic start, no requestAuthorization).
import AppKit
import Speech
import AVFoundation
import ApplicationServices
import Security

@main
struct BundleProbe {
    @MainActor static func main() async {
        setvbuf(stdout, nil, _IONBF, 0)
        _ = NSApplication.shared
        print("bundle id:", Bundle.main.bundleIdentifier ?? "nil", "| activationPolicy:", NSApp.activationPolicy().rawValue, "(1 = accessory via LSUIElement)")
        print("LSUIElement:", Bundle.main.object(forInfoDictionaryKey: "LSUIElement") ?? "nil")
        var code: SecCode?
        SecCodeCopySelf([], &code)
        var staticCode: SecStaticCode?
        if let code { SecCodeCopyStaticCode(code, [], &staticCode) }
        var info: CFDictionary?
        if let staticCode { SecCodeCopySigningInformation(staticCode, SecCSFlags(rawValue: kSecCSSigningInformation | kSecCSRequirementInformation), &info) }
        let d = (info as? [String: Any]) ?? [:]
        print("signing identifier:", d[kSecCodeInfoIdentifier as String] ?? "nil", "| team:", d[kSecCodeInfoTeamIdentifier as String] ?? "none")
        if let req = d[kSecCodeInfoDesignatedRequirement as String] {
            var s: CFString?; SecRequirementCopyString(req as! SecRequirement, [], &s); print("designated requirement:", (s as String?) ?? "?")
        }
        print("AXIsProcessTrusted:", AXIsProcessTrusted(), "| ListenEvent:", CGPreflightListenEventAccess(), "| PostEvent:", CGPreflightPostEventAccess(),
              "| ScreenCapture:", CGPreflightScreenCaptureAccess())
        print("speech auth:", SFSpeechRecognizer.authorizationStatus().rawValue, "| mic auth:", AVCaptureDevice.authorizationStatus(for: .audio).rawValue)
        // Child process (stand-in for the Rust core / cua-driver): whose TCC grants does it use?
        let helper = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/wingsuit-core")
        if FileManager.default.isExecutableFile(atPath: helper.path) {
            let p = Process(); p.executableURL = helper
            let pipe = Pipe(); p.standardOutput = pipe
            try? p.run(); p.waitUntilExit()
            let out = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
            print("child wingsuit-core says:\n" + out.split(separator: "\n").map { "   " + $0 }.joined(separator: "\n"))
        }
        guard let url = Bundle.main.url(forResource: "x", withExtension: "wav") else { print("no x.wav"); exit(1) }
        do {
            let t = SpeechTranscriber(locale: Locale(identifier: "en-US"), preset: .progressiveTranscription)
            print("asset status:", await AssetInventory.status(forModules: [t]))
            if let r = try await AssetInventory.assetInstallationRequest(supporting: [t]) { try await r.downloadAndInstall(); print("assets installed") }
            let file = try AVAudioFile(forReading: url)
            let analyzer = SpeechAnalyzer(modules: [t])
            let collect = Task { var out = ""; for try await r in t.results where r.isFinal { out += String(r.text.characters) }; return out }
            if let last = try await analyzer.analyzeSequence(from: file) { try await analyzer.finalizeAndFinish(through: last) } else { await analyzer.cancelAndFinishNow() }
            print("transcript:", try await collect.value)
        } catch { print("transcription error:", error) }
        print("speech auth after:", SFSpeechRecognizer.authorizationStatus().rawValue)
        exit(0)
    }
}
