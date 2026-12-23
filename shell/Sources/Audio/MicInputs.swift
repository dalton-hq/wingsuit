import CoreAudio
import Foundation

/// Only the UID survives a reconnect. The numeric ID belongs to this instance of the device.
struct MicDevice: Equatable {
    let id: AudioDeviceID
    let uid: String
    let name: String
}

struct MicInputs: Equatable {
    var devices: [MicDevice] = []
    var defaultID: AudioDeviceID?

    /// Reading the hardware inventory neither starts a stream nor requests recording permission.
    static func current() -> MicInputs {
        let system = AudioHardwareSystem.shared
        let devices = ((try? system.devices) ?? []).compactMap { device -> MicDevice? in
            guard (try? device.isAlive) == true, (try? device.isHidden) != true,
                  let buffers = try? device.inputStreamConfiguration,
                  buffers.contains(where: { $0.mNumberChannels > 0 }),
                  let uid = try? device.uid, !uid.isEmpty, !isVoiceProcessing(uid),
                  let name = try? device.name, !name.isEmpty else { return nil }
            return MicDevice(id: device.id, uid: uid, name: name)
        }.sorted {
            let order = $0.name.localizedStandardCompare($1.name)
            return order == .orderedSame ? $0.uid < $1.uid : order == .orderedAscending
        }
        return MicInputs(devices: devices, defaultID: try? system.defaultInputDevice?.id)
    }

    /// Voice processing joins the mic and the speaker in a device of its own, which is not a choice
    /// for the user.
    static func isVoiceProcessing(_ uid: String) -> Bool {
        uid.hasPrefix("VPAUAggregateAudioDevice")
    }

    func route(_ uid: String) -> MicRoute {
        MicRoute(preferredID: devices.first { $0.uid == uid }?.id, defaultID: defaultID)
    }
}

struct MicRoute {
    let preferredID: AudioDeviceID?
    let defaultID: AudioDeviceID?

    /// A device may vanish or refuse to start after enumeration. Try a fresh, unbound engine
    /// once in that case. The saved preference stays intact for the next connection.
    @discardableResult
    func open(_ start: (AudioDeviceID?) throws -> Void) throws -> AudioDeviceID {
        if let preferredID {
            do {
                try start(preferredID)
                return preferredID
            } catch {
                guard defaultID != nil else { throw error }
                Log("mic").notice("selected input failed to open, trying System Default")
            }
        }
        guard let defaultID, defaultID != kAudioObjectUnknown else { throw MicError.noInputDevice }
        try start(nil)
        return defaultID
    }
}

/// Device arrivals matter even when the engine is stopped or running on a fallback input.
final class MicInputMonitor {
    private let system = AudioObjectID(kAudioObjectSystemObject)
    private let listener: AudioObjectPropertyListenerBlock
    private let selectors = [kAudioHardwarePropertyDevices, kAudioHardwarePropertyDefaultInputDevice]

    init(onChange: @escaping () -> Void) {
        listener = { _, _ in onChange() }
        for selector in selectors {
            var address = address(selector)
            let status = AudioObjectAddPropertyListenerBlock(system, &address, .main, listener)
            if status != noErr { Log("mic").error("input listener failed: \(status)") }
        }
    }

    deinit {
        for selector in selectors {
            var address = address(selector)
            AudioObjectRemovePropertyListenerBlock(system, &address, .main, listener)
        }
    }

    private func address(_ selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal,
                                   mElement: kAudioObjectPropertyElementMain)
    }
}
