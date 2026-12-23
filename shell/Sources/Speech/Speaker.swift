import AVFoundation
import Foundation

// Speaks the core's `speak` lines ("Sending in three seconds.") when Settings › Voice › "Speak
// confirms" is on. One synthesizer stays alive so the voice is warm (reference §5.9). Speech stops the
// moment the user starts talking (barge-in).

final class Speaker {
    /// `general.speak_confirms`, off by default.
    static func enabled(_ settings: [String: JSONValue]) -> Bool {
        settings["general.speak_confirms"]?.boolValue ?? false
    }

    private let synth = AVSpeechSynthesizer()
    private let voice = AVSpeechSynthesisVoice(language: "en-US")

    /// Whether `bar` says the user is talking over the voice. Only with echo cancellation: without
    /// it the words can be the voice's own.
    static func interrupted(by bar: BarState, echoCancelled: Bool) -> Bool {
        echoCancelled && bar.kind == .listening && !bar.text.isEmpty
    }

    /// Says `text` if the setting is on, cutting off anything still being said.
    func speak(_ text: String, settings: [String: JSONValue]) {
        guard Self.enabled(settings), !text.isEmpty else { return }
        if synth.isSpeaking { synth.stopSpeaking(at: .immediate) }
        let u = AVSpeechUtterance(string: text)
        u.voice = voice
        synth.speak(u)
    }

    /// Barge-in: the user is talking.
    func stop() {
        if synth.isSpeaking { synth.stopSpeaking(at: .immediate) }
    }
}
