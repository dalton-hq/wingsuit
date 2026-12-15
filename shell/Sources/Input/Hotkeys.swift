import Carbon.HIToolbox
import Foundation

// ⌥Space and Esc Esc.
//
// - ⌥Space is a Carbon hotkey (reference §5.5): it consumes the key, so the user's app never types a
//   space, and it needs no permission. A listen-only event tap cannot consume it, and an active tap
//   would need more permission than Wingsuit asks for, so this replaces the brief's "session event
//   tap" for this key. Held ≥ 250 ms: `ptt_down`, then `ptt_up` on release. Shorter: `toggle`.
// - Esc Esc comes from the listen-only session tap (ActivityTap), which never consumes Esc: two
//   key-downs within 400 ms send `esc_esc` (reference §5.6). Never post a synthetic Esc.
//
// `HotkeyRecognizer` holds all the timing and is pure; `Hotkeys` feeds it from Carbon, the tap and
// a timer.

/// What the recognizer sees. Times are `CLOCK_UPTIME_RAW` ns.
enum KeyEvent: Equatable {
    case optionSpaceDown(tNs: UInt64)
    case optionSpaceUp(tNs: UInt64)
    /// Any key-down from the event tap.
    case keyDown(keycode: Int64, isRepeat: Bool, tNs: UInt64)
    /// Time passes; fed at `holdDeadlineNs` so a hold is recognized while the key is still down.
    case tick(tNs: UInt64)
}

struct HotkeyRecognizer {
    static let holdNs: UInt64 = 250_000_000
    static let doubleEscNs: UInt64 = 400_000_000
    static let escKeycode = Int64(kVK_Escape)

    /// When ⌥Space went down, while it is down.
    private(set) var pressedAtNs: UInt64?
    private var pttSent = false
    private var lastEscNs: UInt64?

    /// When a still-undecided press becomes a hold: feed a `.tick` then.
    var holdDeadlineNs: UInt64? {
        guard let p = pressedAtNs, !pttSent else { return nil }
        return p + Self.holdNs
    }

    mutating func feed(_ e: KeyEvent) -> [HotkeyAction] {
        switch e {
        case let .optionSpaceDown(t):
            // A second Pressed while down is key repeat; it must not restart the hold.
            guard pressedAtNs == nil else { return [] }
            pressedAtNs = t
            pttSent = false
            return []
        case let .tick(t):
            guard let p = pressedAtNs, !pttSent, t >= p + Self.holdNs else { return [] }
            pttSent = true
            return [.pttDown]
        case let .optionSpaceUp(t):
            guard let p = pressedAtNs else { return [] }
            defer {
                pressedAtNs = nil
                pttSent = false
            }
            if pttSent { return [.pttUp] }
            return t >= p + Self.holdNs ? [.pttDown, .pttUp] : [.toggle]
        case let .keyDown(keycode, isRepeat, t):
            guard keycode == Self.escKeycode else {
                lastEscNs = nil  // any other key breaks the pair
                return []
            }
            guard !isRepeat else { return [] }  // holding Esc down is not a second press
            if let last = lastEscNs, t >= last, t - last <= Self.doubleEscNs {
                lastEscNs = nil
                return [.escEsc]
            }
            lastEscNs = t
            return []
        }
    }
}

/// The ⌥Space Carbon hotkey: press and release, on the main thread.
final class OptionSpaceHotkey {
    var onPress: (UInt64) -> Void = { _ in }
    var onRelease: (UInt64) -> Void = { _ in }

    private static let signature: OSType = 0x5753_5554  // 'WSUT'
    private var hotKey: EventHotKeyRef?
    private var handler: EventHandlerRef?
    private let log = Log("hotkeys")

    /// Registers ⌥Space. Returns false when another app already holds it (-9878).
    @discardableResult
    func register() -> Bool {
        guard hotKey == nil else { return true }
        var specs = [EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed)),
                     EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyReleased))]
        let me = Unmanaged.passUnretained(self).toOpaque()
        let callback: EventHandlerUPP = { _, event, userData in
            guard let event, let userData else { return OSStatus(eventNotHandledErr) }
            var id = EventHotKeyID()
            let got = GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID),
                                        nil, MemoryLayout<EventHotKeyID>.size, nil, &id)
            guard got == noErr, id.signature == OptionSpaceHotkey.signature else { return OSStatus(eventNotHandledErr) }
            let t = nowNs()
            let me = Unmanaged<OptionSpaceHotkey>.fromOpaque(userData).takeUnretainedValue()
            if GetEventKind(event) == UInt32(kEventHotKeyPressed) { me.onPress(t) } else { me.onRelease(t) }
            return noErr
        }
        var status = InstallEventHandler(GetApplicationEventTarget(), callback, specs.count, &specs, me, &handler)
        guard status == noErr else {
            log.error("InstallEventHandler failed: \(status)")
            return false
        }
        status = RegisterEventHotKey(UInt32(kVK_Space), UInt32(optionKey),
                                     EventHotKeyID(signature: Self.signature, id: 1),
                                     GetApplicationEventTarget(), 0, &hotKey)
        guard status == noErr else {
            log.error("⌥Space is taken by another app (\(status))")
            unregister()
            return false
        }
        log.info("⌥Space registered")
        return true
    }

    func unregister() {
        if let hotKey { UnregisterEventHotKey(hotKey) }
        if let handler { RemoveEventHandler(handler) }
        hotKey = nil
        handler = nil
    }

    deinit { unregister() }
}

/// ⌥Space hold/tap and Esc Esc, on the main thread.
final class Hotkeys {
    /// Schedules `body` after `seconds` on the main thread; the result cancels it.
    typealias Schedule = (_ seconds: Double, _ body: @escaping () -> Void) -> () -> Void

    /// ⌥Space went down (before hold or tap is known): open the mic now so the first word is kept.
    var onPress: (UInt64) -> Void = { _ in }
    /// A recognized action. `ptt_down` carries the time the key went down, the others their own time.
    var onAction: (HotkeyAction, UInt64) -> Void = { _, _ in }

    private var recognizer = HotkeyRecognizer()
    private let optionSpace = OptionSpaceHotkey()
    private let clock: () -> UInt64
    private let schedule: Schedule
    private var cancelHold: (() -> Void)?

    /// `clock` and `schedule` are the real clock and a main run-loop timer, except in tests.
    init(clock: @escaping () -> UInt64 = nowNs,
         schedule: @escaping Schedule = { seconds, body in
             let t = mainTimer(after: seconds, repeats: false, body)
             return { t.invalidate() }
         }) {
        self.clock = clock
        self.schedule = schedule
    }

    /// Registers ⌥Space. False when another app holds it (`HotkeyNotice` says so).
    @discardableResult
    func start() -> Bool {
        optionSpace.onPress = { [weak self] t in self?.press(t) }
        optionSpace.onRelease = { [weak self] t in self?.release(t) }
        return optionSpace.register()
    }

    func stop() {
        disarm()
        optionSpace.unregister()
    }

    /// A key-down from the listen-only tap (for Esc Esc).
    func keyDown(keycode: Int64, isRepeat: Bool, tNs: UInt64) {
        feed(.keyDown(keycode: keycode, isRepeat: isRepeat, tNs: tNs), at: tNs)
    }

    /// ⌥Space went down at `t`. A repeat while held changes nothing.
    func press(_ t: UInt64) {
        let fresh = recognizer.pressedAtNs == nil
        feed(.optionSpaceDown(tNs: t), at: t)
        guard fresh else { return }
        onPress(t)
        if let deadline = recognizer.holdDeadlineNs {
            disarm()
            let now = clock()  // once: onPress may have blocked past the deadline
            let delay = Double(deadline > now ? deadline - now : 0) / 1e9
            cancelHold = schedule(delay) { [weak self] in
                guard let self else { return }
                feed(.tick(tNs: clock()), at: nil)
            }
        }
    }

    /// ⌥Space came up at `t`.
    func release(_ t: UInt64) {
        feed(.optionSpaceUp(tNs: t), at: t)
    }

    private func disarm() {
        cancelHold?()
        cancelHold = nil
    }

    private func feed(_ e: KeyEvent, at t: UInt64?) {
        let pressedAt = recognizer.pressedAtNs
        for action in recognizer.feed(e) {
            let when = action == .pttDown ? (pressedAt ?? t ?? clock()) : (t ?? clock())
            onAction(action, when)
        }
        if recognizer.pressedAtNs == nil { disarm() }
    }
}

/// What the user sees when ⌥Space could not be registered.
enum HotkeyNotice {
    static let taken = "⌥Space is taken by another app. Change it in Settings."

    static func bar(registered: Bool) -> BarState? {
        registered ? nil : BarState(kind: .waiting, text: taken)
    }
}

/// Keeps the ⌥Space notice in front of the user: it stands in for an idle bar until the user has
/// seen it once with the core connected, or opens Setup (which shows it too). Anything else on the bar
/// replaces it, and it comes back on the next idle bar. Seen means it stayed on screen for
/// `seenAfterNs` while the core was connected; it is never pulled from under the user (a disconnect
/// leaves it up), only not shown again once something else replaces it.
struct HotkeyNoticeShelf {
    static let seenAfterNs: UInt64 = 4_000_000_000

    private let notice: BarState?
    private(set) var pending: Bool
    /// On screen with the core connected since then.
    private var shownSinceNs: UInt64?
    /// Such a stretch lasted `seenAfterNs`: the next replacement is the last.
    private var seen = false

    init(registered: Bool) {
        notice = HotkeyNotice.bar(registered: registered)
        pending = notice != nil
    }

    /// The bar to draw for the core's (or the app's) `bar`.
    func shown(_ bar: BarState) -> BarState {
        guard pending, bar.kind == .idle, let notice else { return bar }
        return notice
    }

    /// `bar` (as given to `shown`) was drawn at `nowNs`.
    mutating func drew(_ bar: BarState, connected: Bool, nowNs: UInt64) {
        guard pending else { return }
        let onScreen = shown(bar) != bar
        if connected && onScreen {
            if shownSinceNs == nil { shownSinceNs = nowNs }
        } else if let since = shownSinceNs {
            if nowNs >= since &+ Self.seenAfterNs { seen = true }
            shownSinceNs = nil
        }
        if seen && !onScreen { pending = false }
    }

    mutating func setupOpened() {
        pending = false
        shownSinceNs = nil
    }
}
