import Foundation

// Shell-only settings: things the core never reads, kept in the shell's UserDefaults next to
// `setup.completed` and `bar.corner` (the core owns config.toml; the shell never writes it).

/// A setting only the shell keeps. Settings shows each as a row with no core key.
enum ShellSetting: CaseIterable {
    case showDock
}

/// A BoolDefaults in memory, for tests and snapshots.
final class MemoryBoolDefaults: BoolDefaults {
    private var values: [String: Bool] = [:]
    func bool(forKey key: String) -> Bool { values[key] ?? false }
    func set(_ value: Bool, forKey key: String) { values[key] = value }
}

final class ShellSettings: ObservableObject {
    /// Stored inverted, so a fresh install (no key) shows the dock.
    static let dockHiddenKey = "dock.hidden"

    private let defaults: BoolDefaults
    /// Called after a change, with the new settings.
    var onChange: (ShellSettings) -> Void = { _ in }

    @Published var showDock: Bool {
        didSet {
            guard showDock != oldValue else { return }
            defaults.set(!showDock, forKey: Self.dockHiddenKey)
            onChange(self)
        }
    }

    init(defaults: BoolDefaults = UserDefaults.standard) {
        self.defaults = defaults
        showDock = !defaults.bool(forKey: Self.dockHiddenKey)
    }

    func value(_ setting: ShellSetting) -> Bool {
        switch setting {
        case .showDock: return showDock
        }
    }

    func toggle(_ setting: ShellSetting) {
        switch setting {
        case .showDock: showDock.toggle()
        }
    }
}
