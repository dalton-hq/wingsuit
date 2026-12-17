import Combine
import Foundation

/// A single smoothed loudness value for the pill. No audio leaves the callback.
struct MicEnvelope {
    private var listening = false
    private var lastNs: UInt64 = 0
    private var level = 0.0
    private var drawing = false

    mutating func setEnabled(_ enabled: Bool, atNs ns: UInt64) {
        guard enabled != listening else { return }
        listening = enabled
        lastNs = ns
        level = 0
        // A pending draw still belongs to us. It will read the new level or stop.
    }

    /// Every 32 ms from the mic. Returns true only for the first draw after silence.
    mutating func push(_ samples: [Int16], atNs ns: UInt64) -> Bool {
        guard listening, ns >= lastNs, !samples.isEmpty else { return false }
        lastNs = ns
        let sum = samples.reduce(0.0) { $0 + Double($1) * Double($1) }
        let power = sum / (Double(samples.count) * 32768 * 32768)
        // Map -50…-14 dBFS to the available height. Silence and low input noise rest at zero.
        let target = power <= 1e-5 ? 0 : min(1, (10 * log10(power) + 50) / 36)
        level += (target - level) * (target > level ? 0.72 : 0.48)
        if level < 0.015 { level = 0 }
        guard level > 0, !drawing else { return false }
        drawing = true
        return true
    }

    /// Some devices stop sending buffers entirely on mute or disconnect.
    mutating func read(atNs ns: UInt64) -> Double {
        if ns >= lastNs, ns - lastNs >= 192_000_000 { level = 0 }
        if level == 0 { drawing = false }
        return level
    }
}

/// The audio thread only touches the locked envelope. Only the waveform observes
/// the published level. Draw immediately, then at most once per two mic buffers.
final class MicMeter: ObservableObject, @unchecked Sendable {
    @Published private(set) var level = 0.0
    private let envelope = Locked(MicEnvelope())

    func feed(_ samples: [Int16], atNs ns: UInt64) {
        if envelope.with({ $0.push(samples, atNs: ns) }) {
            DispatchQueue.main.async { [weak self] in self?.draw() }
        }
    }

    func setEnabled(_ enabled: Bool) {
        envelope.with { $0.setEnabled(enabled, atNs: nowNs()) }
        if !enabled, level != 0 { level = 0 }
    }

    private func draw() {
        let next = envelope.with { $0.read(atNs: nowNs()) }
        if next != level { level = next }
        guard next > 0 else { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(64)) { [weak self] in self?.draw() }
    }
}
