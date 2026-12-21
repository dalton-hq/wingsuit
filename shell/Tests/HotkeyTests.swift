import AVFoundation
import CoreGraphics
import Foundation

// ⌥Space hold/tap, Esc Esc, the listening modes (spec §7.4), the activity throttle and the bar's
// buttons. All pure: no event tap, no Carbon hotkey, no mic.

private let ms: UInt64 = 1_000_000
private let esc: Int64 = 53  // kVK_Escape
private let space: Int64 = 49  // kVK_Space

func hotkeyTests() {
    // MARK: HotkeyRecognizer

    test("long press is ptt") {
        var r = HotkeyRecognizer()
        expectEqual(r.feed(.optionSpaceDown(tNs: 1000 * ms)), [])
        expectEqual(r.feed(.tick(tNs: 1100 * ms)), [])  // still undecided at 100 ms
        expectEqual(r.feed(.tick(tNs: 1250 * ms)), [.pttDown])  // held for 250 ms
        expectEqual(r.feed(.tick(tNs: 1400 * ms)), [])  // only once
        expectEqual(r.feed(.optionSpaceUp(tNs: 2000 * ms)), [.pttUp])
        expectEqual(r.pressedAtNs, nil)
    }

    test("long press with no tick in between still gives ptt down then up") {
        var r = HotkeyRecognizer()
        _ = r.feed(.optionSpaceDown(tNs: 0))
        expectEqual(r.feed(.optionSpaceUp(tNs: 400 * ms)), [.pttDown, .pttUp])
    }

    test("short press is toggle") {
        var r = HotkeyRecognizer()
        expectEqual(r.feed(.optionSpaceDown(tNs: 5000 * ms)), [])
        expectEqual(r.pressedAtNs, 5000 * ms)
        expectEqual(r.feed(.tick(tNs: 5100 * ms)), [])
        expectEqual(r.feed(.optionSpaceUp(tNs: 5180 * ms)), [.toggle])
    }

    test("a repeated press while held is ignored") {
        var r = HotkeyRecognizer()
        _ = r.feed(.optionSpaceDown(tNs: 0))
        expectEqual(r.feed(.optionSpaceDown(tNs: 200 * ms)), [])  // auto-repeat must not restart the hold
        expectEqual(r.feed(.tick(tNs: 260 * ms)), [.pttDown])
        expectEqual(r.feed(.optionSpaceUp(tNs: 300 * ms)), [.pttUp])
        expectEqual(r.feed(.optionSpaceUp(tNs: 310 * ms)), [])  // a stray release does nothing
    }

    test("the hold deadline is 250 ms after the press") {
        var r = HotkeyRecognizer()
        expectEqual(r.holdDeadlineNs, nil)
        _ = r.feed(.optionSpaceDown(tNs: 7 * ms))
        expectEqual(r.holdDeadlineNs, 257 * ms)
        _ = r.feed(.tick(tNs: 257 * ms))
        expectEqual(r.holdDeadlineNs, nil)  // decided
    }

    test("double esc within 400ms") {
        var r = HotkeyRecognizer()
        expectEqual(r.feed(.keyDown(keycode: esc, isRepeat: false, tNs: 1000 * ms)), [])
        expectEqual(r.feed(.keyDown(keycode: esc, isRepeat: false, tNs: 1300 * ms)), [.escEsc])
        // A third press starts a new pair; it is not a second esc_esc.
        expectEqual(r.feed(.keyDown(keycode: esc, isRepeat: false, tNs: 1450 * ms)), [])
        expectEqual(r.feed(.keyDown(keycode: esc, isRepeat: false, tNs: 1700 * ms)), [.escEsc])
        // Exactly 400 ms counts.
        expectEqual(r.feed(.keyDown(keycode: esc, isRepeat: false, tNs: 3000 * ms)), [])
        expectEqual(r.feed(.keyDown(keycode: esc, isRepeat: false, tNs: 3400 * ms)), [.escEsc])
    }

    test("esc esc 500ms apart is nothing") {
        var r = HotkeyRecognizer()
        expectEqual(r.feed(.keyDown(keycode: esc, isRepeat: false, tNs: 1000 * ms)), [])
        expectEqual(r.feed(.keyDown(keycode: esc, isRepeat: false, tNs: 1500 * ms)), [])
    }

    test("auto-repeat and other keys do not make esc esc") {
        var r = HotkeyRecognizer()
        _ = r.feed(.keyDown(keycode: esc, isRepeat: false, tNs: 0))
        expectEqual(r.feed(.keyDown(keycode: esc, isRepeat: true, tNs: 100 * ms)), [])  // holding Esc
        _ = r.feed(.keyDown(keycode: esc, isRepeat: false, tNs: 1000 * ms))
        _ = r.feed(.keyDown(keycode: space, isRepeat: false, tNs: 1100 * ms))  // any other key resets
        expectEqual(r.feed(.keyDown(keycode: esc, isRepeat: false, tNs: 1200 * ms)), [])
    }

    // MARK: ListenSession (spec §7.4)

    test("hold opens the mic at the press and closes and finalizes on release") {
        var s = ListenSession(mode: .hold)
        expectEqual(s.pressed(tNs: 0), [.openMic])  // before we know it is a hold: the first word is not lost
        expect(s.micOpen, "mic open while undecided")
        expectEqual(s.hotkey(.pttDown, tNs: 250 * ms), [.send(.pttDown)])
        expectEqual(s.hotkey(.pttUp, tNs: 900 * ms), [.send(.pttUp), .closeMic, .micClosed, .finalize])
        expect(!s.micOpen, "mic closed after release")
    }

    test("tap starts a hands-free session that ends after 30 s of quiet") {
        var s = ListenSession(mode: .hold)
        _ = s.pressed(tNs: 0)
        expectEqual(s.hotkey(.toggle, tNs: 100 * ms), [.send(.toggle)])
        expect(s.handsFree && s.micOpen, "hands-free with the mic open")
        expectEqual(s.tick(tNs: 20_000 * ms), [])
        s.heard(tNs: 20_000 * ms)  // speech pushes the quiet deadline out
        expectEqual(s.tick(tNs: 30_100 * ms), [])
        expectEqual(s.quietDeadlineNs, 50_000 * ms)
        // 30 s after the last speech: the session ends as if tapped again, so the core's toggles stay paired.
        expectEqual(s.tick(tNs: 50_000 * ms), [.send(.toggle), .closeMic, .micClosed, .finalize])
        expect(!s.handsFree && !s.micOpen, "session over")
        expectEqual(s.quietDeadlineNs, nil)
    }

    test("another tap ends the hands-free session") {
        var s = ListenSession(mode: .hold)
        _ = s.pressed(tNs: 0)
        _ = s.hotkey(.toggle, tNs: 100 * ms)
        expectEqual(s.pressed(tNs: 5000 * ms), [])  // already open
        expectEqual(s.hotkey(.toggle, tNs: 5100 * ms), [.send(.toggle), .closeMic, .micClosed, .finalize])
        expect(!s.handsFree && !s.micOpen, "session over")
    }

    test("tap mode treats a long press as a tap") {
        var s = ListenSession(mode: .tap)
        _ = s.pressed(tNs: 0)
        expectEqual(s.hotkey(.pttDown, tNs: 250 * ms), [])
        expectEqual(s.hotkey(.pttUp, tNs: 600 * ms), [.send(.toggle)])
        expect(s.handsFree && s.micOpen, "a long press started the session")
        _ = s.pressed(tNs: 1000 * ms)
        expectEqual(s.hotkey(.toggle, tNs: 1100 * ms), [.send(.toggle), .closeMic, .micClosed, .finalize])
    }

    test("always on keeps the mic open and finalizes on release without closing") {
        var s = ListenSession(mode: .hold)
        expectEqual(s.setMode(.always), [.openMic])
        expect(s.micOpen, "always on")
        expectEqual(s.pressed(tNs: 0), [])
        _ = s.hotkey(.pttDown, tNs: 250 * ms)
        expectEqual(s.hotkey(.pttUp, tNs: 900 * ms), [.send(.pttUp), .finalize])
        expect(s.micOpen, "still open")
        expectEqual(s.setMode(.hold), [.closeMic, .micClosed, .finalize])
        expect(!s.micOpen, "closed when always is turned off")
    }

    test("esc esc is sent and leaves listening alone") {
        var s = ListenSession(mode: .hold)
        _ = s.pressed(tNs: 0)
        _ = s.hotkey(.toggle, tNs: 100 * ms)
        expectEqual(s.hotkey(.escEsc, tNs: 2000 * ms), [.send(.escEsc)])
        expect(s.handsFree, "still hands-free")
    }

    test("listen mode parses the setting and defaults to hold") {
        expectEqual(ListenMode(setting: .string("always")), .always)
        expectEqual(ListenMode(setting: .string("tap")), .tap)
        expectEqual(ListenMode(setting: .string("nonsense")), .hold)
        expectEqual(ListenMode(setting: nil), .hold)
    }

    // Verify that a voice shortcut cannot trigger a permission prompt.
    test("the mic opens only when granted, and never asks macOS itself") {
        expectEqual(MicGate.decide(.authorized, userInitiated: false), .open)
        expectEqual(MicGate.decide(.authorized, userInitiated: true), .open)
        // Not asked yet, denied or restricted: the user's own press gets the bar note naming the
        // Microphone and pointing to Privacy. Only Allow asks macOS.
        // Use the same warning as the panel so its Privacy link can be recognized.
        let note = SetupActions.offNote(.microphone)
        for status in [AVAuthorizationStatus.notDetermined, .denied, .restricted] {
            expectEqual(MicGate.decide(status, userInitiated: true), .note(note), "\(status.rawValue), pressed")
            expectEqual(MicGate.decide(status, userInitiated: false), .wait, "\(status.rawValue), not pressed")
        }
    }

    // MARK: ActivityThrottle

    test("activity is sent at most once per 100 ms per window and kind") {
        var t = ActivityThrottle()
        let a = WindowRef(pid: 10, windowId: 1)
        let b = WindowRef(pid: 10, windowId: 2)
        for kind in ActivityKind.allCases {
            expect(t.allow(a, kind: kind, tNs: 1000 * ms), "first event")
            expect(!t.allow(a, kind: kind, tNs: 1050 * ms), "50 ms later: dropped")
            expect(t.allow(b, kind: kind, tNs: 1050 * ms), "another window has its own budget")
            expect(!t.allow(a, kind: kind, tNs: 1099 * ms), "99 ms after the last sent")
            expect(t.allow(a, kind: kind, tNs: 1100 * ms), "100 ms after the last sent")
        }
    }

    test("activity from a wheel or trackpad never spends the click or keyboard budget") {
        let window = WindowRef(pid: 42, windowId: 71)
        for realInput: ActivityKind in [.mouseDown, .keyDown] {
            var t = ActivityThrottle()
            expect(t.allow(window, kind: .scroll, tNs: 1000 * ms), "first wheel tick")
            expect(t.allow(window, kind: realInput, tNs: 1001 * ms), "takeover immediately after scroll")
            expect(!t.allow(window, kind: .scroll, tNs: 1002 * ms), "momentum still coalesces")
            expect(t.allow(window, kind: .scroll, tNs: 1100 * ms), "next viewport sample")
            expect(t.allow(window, kind: realInput, tNs: 1101 * ms), "a second takeover is never masked")
            var reverse = ActivityThrottle()
            expect(reverse.allow(window, kind: realInput, tNs: 1000 * ms), "manual input")
            expect(reverse.allow(window, kind: .scroll, tNs: 1001 * ms), "new viewport immediately after input")
        }
    }

    test("activity over an external window still reports viewport changes while the pill has focus") {
        expect(ActivityFilter.shouldReport(targetPid: 7, ownPid: 42, ownPanelIsKey: true, kind: .scroll),
               "a scroll follows the pointer, even if Wingsuit still has keyboard focus")
        expect(!ActivityFilter.shouldReport(targetPid: 42, ownPid: 42, ownPanelIsKey: true, kind: .scroll),
               "scrolls in our panel stay local")
        expect(!ActivityFilter.shouldReport(targetPid: 7, ownPid: 42, ownPanelIsKey: true, kind: .keyDown),
               "editing in the pill stays local")
    }

    test("a first external click signals takeover while Ask or Settings still has keyboard focus") {
        let own: Int32 = 42, app: Int32 = 7
        let window = WindowRef(pid: app, windowId: 10)
        func click(_ pid: Int32, owner: Int32?, fallback: WindowRef?) -> WindowRef? {
            guard let win = TakeoverWindow.resolve(targetPid: pid, underPointer: 10,
                                                   owner: { _ in owner }, fallback: { fallback }),
                  ActivityFilter.shouldReport(targetPid: win.pid, ownPid: own,
                                              ownPanelIsKey: true, kind: .mouseDown) else { return nil }
            return win
        }
        expectEqual(click(app, owner: app, fallback: nil), window)
        expectEqual(click(app, owner: own, fallback: window), window, "click-through overlay")
        expectEqual(click(own, owner: own, fallback: window), nil, "local button")
        expectEqual(click(own, owner: nil, fallback: window), nil, "no hit through an unrecognized panel")
        expectEqual(click(0, owner: app, fallback: window), nil, "no identified click target")
        expectEqual(TakeoverWindow.resolve(targetPid: 0, underPointer: 0, kind: .scroll,
                                           owner: { _ in nil }, fallback: { window }), window,
                    "a wheel observation can still use the window at the pointer")
        expectEqual(click(app, owner: nil, fallback: WindowRef(pid: 8, windowId: 20)), nil,
                    "a window from a different process cannot receive the click")
    }

    test("a key-down for an app in the background is a program's, never the person typing") {
        // Live 2026-12-18: the agent's own cmd+i to TextEdit in the background read as a
        // takeover, and the run waited 49 s for the person to finish.
        let own: Int32 = 42
        expect(ActivityFilter.personTyped(targetPid: 7, frontPid: 7, ownPid: own), "typing in the front app")
        expect(!ActivityFilter.personTyped(targetPid: 7, frontPid: 9, ownPid: own),
               "a key posted to a background app")
        expect(ActivityFilter.personTyped(targetPid: own, frontPid: 9, ownPid: own),
               "typing in Wingsuit's own panel, which never takes the front, counts for Esc Esc")
        expect(ActivityFilter.personTyped(targetPid: 7, frontPid: nil, ownPid: own),
               "with no front app known, a key still counts")
        expect(ActivityFilter.personTyped(targetPid: 0, frontPid: 9, ownPid: own),
               "a key with no known target still counts")
    }

    test("activity for a scroll wheel, including momentum, is separate from takeover gestures") {
        expectEqual(ActivityFilter.kind(for: .scrollWheel), .scroll)
        for type: CGEventType in [.leftMouseDown, .rightMouseDown, .otherMouseDown] {
            expectEqual(ActivityFilter.kind(for: type), .mouseDown)
        }
        expectEqual(ActivityFilter.kind(for: .keyDown), .keyDown)
        expectEqual(ActivityFilter.kind(for: .mouseMoved), nil)
    }

    test("activity during trackpad momentum limits window server queries and notices a new target") {
        var hit = ScrollTarget()
        var lookups = 0
        let a = WindowRef(pid: 7, windowId: 80), b = WindowRef(pid: 7, windowId: 81)
        func scroll(_ win: WindowRef, x: Double, at t: UInt64) -> WindowRef? {
            hit.resolve(pid: win.pid, underPointer: 0, point: CGPoint(x: x, y: 10), tNs: t * ms) {
                lookups += 1
                return win
            }
        }
        for tick in stride(from: UInt64(1000), to: UInt64(1100), by: 4) {
            expectEqual(scroll(a, x: -60, at: tick), a)
        }
        expectEqual(lookups, 1, "stationary wheel samples use one hit-test per interval")
        expectEqual(scroll(a, x: -60, at: 1100), a)
        expectEqual(lookups, 2, "the hit-test expires even during momentum")
        expectEqual(scroll(b, x: 30, at: 1101), b)
        expectEqual(lookups, 3, "moving onto another window rechecks the pointer immediately")
        expectEqual(hit.resolve(pid: 7, underPointer: 80, point: CGPoint(x: 30, y: 10),
                                tNs: 1102 * ms) { a }, a, "an event naming another window invalidates the cache")
        expectEqual(hit.resolve(pid: 8, underPointer: 0, point: CGPoint(x: 30, y: 10),
                                tNs: 1103 * ms) { a }, nil, "never report a window belonging to a different process")
    }

    test("the shell ignores only its current core's embedded driver pid") {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: dir) }
        let pid = getpid()
        let file = dir.appendingPathComponent("cua.pid")
        func driver(_ core: Int32? = getppid()) -> Int32? {
            ActivityFilter.driverPid(home: dir.path, corePid: core)
        }
        try Data("\(pid)".utf8).write(to: dir.appendingPathComponent("cua-doctor.pid"))
        expectEqual(driver(), nil, "no embedded driver")
        for text in ["\(pid)\n", "{\"pid\":\(pid),\"extra\":1}"] {
            try Data(text.utf8).write(to: file)
            expectEqual(driver(), pid)
            expectEqual(driver(nil), nil, "disconnected")
            expectEqual(driver(pid), nil, "an old core's pid file")
        }
        for text in ["", "0", "-1", "2147483648", "{\"pid\":", "{\"pid\":\"\(pid)\"}"] {
            try Data(text.utf8).write(to: file)
            expectEqual(driver(), nil)
        }
    }

    test("a background wheel with no window id cannot pause the window covering its target") {
        let cover = WindowRef(pid: 87, windowId: 42)
        var throttle = ActivityThrottle()
        func delivers(_ source: Int32, _ target: Int32) -> Bool {
            guard !ActivityFilter.fromDriver(sourcePid: source, driverPid: 500),
                  let win = TakeoverWindow.resolve(targetPid: target, underPointer: 0,
                                                   owner: { _ in nil }, fallback: { cover }) else { return false }
            return throttle.allow(win, kind: .scroll, tNs: 1_000 * ms)
        }
        expect(!delivers(500, 77), "the driver's scroll went to the background app")
        expect(delivers(0, 87), "a real scroll at the same time still reports the new viewport")
        expect(!ActivityFilter.fromDriver(sourcePid: 501, driverPid: 500), "another input source")
        expect(!ActivityFilter.fromDriver(sourcePid: 0, driverPid: 0), "unknown is never our driver")
        expect(!ActivityFilter.fromDriver(sourcePid: 500, driverPid: nil), "missing pid file")
    }

    test("activity from Wingsuit itself and typing while its panel is key are ignored") {
        for kind in ActivityKind.allCases {
            expect(!ActivityFilter.shouldReport(targetPid: 42, ownPid: 42, ownPanelIsKey: false, kind: kind), "own window")
            expect(!ActivityFilter.shouldReport(targetPid: 0, ownPid: 42, ownPanelIsKey: false, kind: kind), "no target")
            expect(ActivityFilter.shouldReport(targetPid: 7, ownPid: 42, ownPanelIsKey: false, kind: kind), "someone else's window")
        }
        expect(!ActivityFilter.shouldReport(targetPid: 7, ownPid: 42, ownPanelIsKey: true, kind: .keyDown), "panel is key")
    }

    // MARK: Hotkeys wrapper (injected clock and timer)

    /// A timer that fires only when the test says so.
    final class FakeTimers {
        var scheduled: [(delay: Double, body: () -> Void, cancelled: Bool)] = []
        func schedule(_ delay: Double, _ body: @escaping () -> Void) -> () -> Void {
            scheduled.append((delay, body, false))
            let i = scheduled.count - 1
            return { [unowned self] in self.scheduled[i].cancelled = true }
        }
        var live: [Int] { scheduled.indices.filter { !scheduled[$0].cancelled } }
    }

    test("a fresh press opens the mic at the press time and arms the hold timer from one clock read") {
        var now: UInt64 = 1_100 * ms
        var reads = 0
        let timers = FakeTimers()
        let h = Hotkeys(clock: { reads += 1; return now }, schedule: timers.schedule)
        var presses: [UInt64] = []
        h.onPress = { presses.append($0) }
        h.press(1_000 * ms)
        expectEqual(presses, [1_000 * ms])
        expectEqual(timers.live.count, 1)
        expectEqual(timers.scheduled[0].delay, 0.15, accuracy: 1e-9, "250 ms deadline, 100 ms already gone")
        expectEqual(reads, 1, "the clock is read once")
        // The deadline already passed while onPress ran: no trap, the timer fires at once.
        now = 1_400 * ms
        reads = 0
        let late = Hotkeys(clock: { reads += 1; return now }, schedule: timers.schedule)
        late.press(1_000 * ms)
        expectEqual(timers.scheduled.last!.delay, 0.0, accuracy: 0, "a passed deadline fires now")
        expectEqual(reads, 1, "the clock is read once")
    }

    test("ptt down carries the press time; ptt up and toggle carry their own") {
        var now: UInt64 = 0
        let timers = FakeTimers()
        let h = Hotkeys(clock: { now }, schedule: timers.schedule)
        var actions: [HotkeyAction] = []
        var times: [UInt64] = []
        h.onAction = { actions.append($0); times.append($1) }
        h.press(1_000 * ms)
        now = 1_260 * ms
        timers.scheduled[0].body()  // the hold timer fires at 1.26 s
        expectEqual(actions, [.pttDown])
        expectEqual(times, [1_000 * ms], "ptt_down is stamped with the press")
        h.release(2_000 * ms)
        expectEqual(actions, [.pttDown, .pttUp])
        expectEqual(times.last, 2_000 * ms)
        expect(timers.scheduled[0].cancelled, "release disarms the hold timer")
        h.press(3_000 * ms)
        h.release(3_100 * ms)
        expectEqual(actions.last, .toggle)
        expectEqual(times.last, 3_100 * ms, "toggle carries the release time")
        expect(timers.scheduled[1].cancelled, "a decided press cancels its hold timer")
    }

    test("a repeat press while held does not reopen the mic or rearm the timer") {
        let timers = FakeTimers()
        let h = Hotkeys(clock: { 0 }, schedule: timers.schedule)
        var presses = 0
        h.onPress = { _ in presses += 1 }
        h.press(0)
        h.press(100 * ms)
        h.press(200 * ms)
        expectEqual(presses, 1)
        expectEqual(timers.scheduled.count, 1)
    }

    // MARK: Listening effects run in order

    test("release closes the mic, which flushes its tail, before the finalize") {
        var log: [String] = []
        let sink = ListenSink(
            openMic: { _ in log.append("open") },
            closeMic: { log.append("close"); log.append("flush tail") },
            finalize: { log.append("finalize") },
            send: { action, _, _ in log.append("send \(action)") })
        var session = ListenSession(mode: .hold)
        _ = ListenSink.run(session.pressed(tNs: 0), tNs: 0, userInitiated: true, on: sink)
        _ = ListenSink.run(session.hotkey(.pttDown, tNs: 0), tNs: 0, userInitiated: true, on: sink)
        log = []
        let opened = ListenSink.run(session.hotkey(.pttUp, tNs: 500 * ms), tNs: 500 * ms, userInitiated: true, on: sink)
        expect(!opened, "release opens nothing")
        let close = log.firstIndex(of: "close"), flush = log.firstIndex(of: "flush tail"),
            fin = log.firstIndex(of: "finalize")
        expect(close != nil && fin != nil && flush! < fin!, "close and flush before finalize: \(log)")
        expect(log.contains("send pttUp"), "the core hears ptt_up: \(log)")
    }

    test("release sends ptt_up, then the mic's flushed tail, then mic.closed, then finalizes") {
        // The core ends the turn on mic.closed, so it must come after the last chunk of audio.
        var log: [String] = []
        let sink = ListenSink(
            openMic: { _ in log.append("open") },
            closeMic: { log.append("tail chunk") },
            finalize: { log.append("finalize") },
            send: { action, _, _ in log.append("send \(action)") },
            micClosed: { log.append("mic.closed") })
        var session = ListenSession(mode: .hold)
        _ = ListenSink.run(session.pressed(tNs: 0), tNs: 0, userInitiated: true, on: sink)
        _ = ListenSink.run(session.hotkey(.pttDown, tNs: 0), tNs: 0, userInitiated: true, on: sink)
        log = []
        _ = ListenSink.run(session.hotkey(.pttUp, tNs: 500 * ms), tNs: 500 * ms, userInitiated: true, on: sink)
        expectEqual(log, ["send pttUp", "tail chunk", "mic.closed", "finalize"])
    }

    test("always on says nothing about the mic on release: it stays open") {
        var log: [String] = []
        let sink = ListenSink(
            openMic: { _ in log.append("open") },
            closeMic: { log.append("tail chunk") },
            finalize: { log.append("finalize") },
            send: { action, _, _ in log.append("send \(action)") },
            micClosed: { log.append("mic.closed") })
        var session = ListenSession(mode: .always)
        _ = ListenSink.run(session.pressed(tNs: 0), tNs: 0, userInitiated: true, on: sink)
        _ = ListenSink.run(session.hotkey(.pttDown, tNs: 0), tNs: 0, userInitiated: true, on: sink)
        log = []
        _ = ListenSink.run(session.hotkey(.pttUp, tNs: 500 * ms), tNs: 500 * ms, userInitiated: true, on: sink)
        expectEqual(log, ["send pttUp", "finalize"])
    }

    test("the run reports when the mic was opened") {
        let sink = ListenSink(openMic: { _ in }, closeMic: {}, finalize: {}, send: { _, _, _ in })
        var session = ListenSession(mode: .hold)
        expect(ListenSink.run(session.pressed(tNs: 0), tNs: 0, userInitiated: true, on: sink), "a press opens the mic")
    }

    test("a hands-free session that times out while the core is down puts nothing on the bar") {
        var bars: [BarState] = []
        var sent: [(HotkeyAction, Bool)] = []
        let sink = ListenSink(openMic: { _ in }, closeMic: {}, finalize: {}, send: { action, t, user in
            sent.append((action, user))
            // The core is down: nothing is delivered.
            if let bar = ConnectionNotice.bar(after: .hotkey(action: action, tNs: t), delivered: false,
                                              userInitiated: user) { bars.append(bar) }
        })
        var session = ListenSession(mode: .tap)
        let start: UInt64 = 1_000 * ms
        _ = ListenSink.run(session.hotkey(.pttUp, tNs: start), tNs: start, userInitiated: true, on: sink)
        expectEqual(bars.count, 1, "the tap the user made says the core is down")
        bars = []
        sent = []
        let late = start + ListenSession.quietNs
        let effects = session.tick(tNs: late)
        expect(effects.contains(.send(.toggle)), "the timeout sends a toggle: \(effects)")
        _ = ListenSink.run(effects, tNs: late, userInitiated: false, on: sink)
        expectEqual(sent.map(\.1), [false], "the session's own toggle is not the user's")
        expectEqual(bars, [], "nothing on the bar for what the user didn't do")
    }

    // MARK: Takeover window

    test("a mouse-down over Wingsuit's overlay names the app window below, not the overlay") {
        let own: Int32 = 50, app: Int32 = 77
        let owners: [UInt32: Int32] = [900: own, 12: app]
        let below = WindowRef(pid: app, windowId: 12)
        var fellBack = false
        let win = TakeoverWindow.resolve(targetPid: app, underPointer: 900, owner: { owners[$0] },
                                         fallback: { fellBack = true; return below })
        expectEqual(win, below)
        expect(fellBack, "the owner pid did not match: look the window up by point")
    }

    test("a mouse-down on the target's own window keeps the event's window") {
        let win = TakeoverWindow.resolve(targetPid: 77, underPointer: 12, owner: { $0 == 12 ? 77 : nil },
                                         fallback: { nil })
        expectEqual(win, WindowRef(pid: 77, windowId: 12))
        let none = TakeoverWindow.resolve(targetPid: 77, underPointer: 0, owner: { _ in 77 },
                                          fallback: { WindowRef(pid: 77, windowId: 3) })
        expectEqual(none, WindowRef(pid: 77, windowId: 3), "no window in the event: by point")
        let unknown = TakeoverWindow.resolve(targetPid: 77, underPointer: 12, owner: { _ in nil },
                                             fallback: { WindowRef(pid: 77, windowId: 4) })
        expectEqual(unknown, WindowRef(pid: 77, windowId: 4), "owner unknown: by point")
    }

    // MARK: ⌥Space taken

    test("a failed ⌥Space registration shows on the bar") {
        expectEqual(HotkeyNotice.bar(registered: true), nil)
        let bar = HotkeyNotice.bar(registered: false)
        expectEqual(bar?.text, "⌥Space is taken by another app. Change it in Settings.")
        expectEqual(bar?.kind, .waiting)
        expect(!ConnectionNotice.isNotice(bar!), "a reconnect does not take it down")
    }

    test("the ⌥Space notice comes back on an idle bar until it was seen with the core connected") {
        let s: UInt64 = 1_000_000_000
        let idle = BarState(kind: .idle, text: "")
        let listening = BarState(kind: .listening, text: "Listening")
        let notice = HotkeyNotice.bar(registered: false)!
        var shelf = HotkeyNoticeShelf(registered: false)
        expectEqual(shelf.shown(idle), notice, "it stands in for an idle bar")
        expectEqual(shelf.shown(listening), listening, "what the core says wins")
        // Time with the core down doesn't count.
        shelf.drew(idle, connected: false, nowNs: 0)
        shelf.drew(listening, connected: false, nowNs: 10 * s)
        expectEqual(shelf.shown(idle), notice, "back on idle after a disconnected stretch")
        // Connected, but the next bar.state wipes it within a second: not seen yet.
        shelf.drew(idle, connected: true, nowNs: 11 * s)
        shelf.drew(listening, connected: true, nowNs: 11 * s + s / 2)
        expectEqual(shelf.shown(idle), notice, "wiped too soon: it comes back on idle")
        // On screen 4 s with the core connected: seen. It never vanishes from under the user.
        shelf.drew(idle, connected: true, nowNs: 20 * s)
        shelf.drew(idle, connected: true, nowNs: 25 * s)
        expectEqual(shelf.shown(idle), notice, "still on screen until something replaces it")
        shelf.drew(listening, connected: true, nowNs: 26 * s)
        expectEqual(shelf.shown(idle), idle, "seen once: idle is idle again")
    }

    test("a disconnect never pulls the ⌥Space notice from the idle bar") {
        let s: UInt64 = 1_000_000_000
        let idle = BarState(kind: .idle, text: "")
        let listening = BarState(kind: .listening, text: "Listening")
        let notice = HotkeyNotice.bar(registered: false)!
        var shelf = HotkeyNoticeShelf(registered: false)
        shelf.drew(idle, connected: true, nowNs: 0)
        // Seen long enough, then the core drops: the bar is still idle and still shows the notice.
        shelf.drew(idle, connected: false, nowNs: 10 * s)
        expect(shelf.pending, "nothing replaced it")
        expectEqual(shelf.shown(idle), notice, "still on screen")
        shelf.drew(idle, connected: false, nowNs: 20 * s)
        expectEqual(shelf.shown(idle), notice)
        // Something else replaces it: it was seen.
        shelf.drew(listening, connected: false, nowNs: 21 * s)
        expectEqual(shelf.shown(idle), idle, "seen once: not shown again")

        // Under 4 s with the core connected: time after the drop doesn't count.
        var short = HotkeyNoticeShelf(registered: false)
        short.drew(idle, connected: true, nowNs: 0)
        short.drew(idle, connected: false, nowNs: s)
        short.drew(listening, connected: false, nowNs: 30 * s)
        expectEqual(short.shown(idle), notice, "not seen yet")
    }

    test("opening Setup counts as seeing the ⌥Space notice") {
        let idle = BarState(kind: .idle, text: "")
        var shelf = HotkeyNoticeShelf(registered: false)
        expectEqual(shelf.shown(idle), HotkeyNotice.bar(registered: false)!)
        shelf.setupOpened()
        expectEqual(shelf.shown(idle), idle, "Setup shows it instead")
        expectEqual(HotkeyNoticeShelf(registered: true).shown(idle), idle, "registered: nothing to say")
    }

    // MARK: Bar buttons

    test("bar buttons map to stop, confirm stop and resume") {
        let agents = BarState(kind: .agents, text: "2 agents", agents: [AgentDot(agent: "a", state: .working)],
                              button: .stop)
        expectEqual(BarActions.message(for: .stop, bar: agents, tNs: 9), .uiStop(agent: nil, tNs: 9))
        let confirm = BarState(kind: .confirm, text: "Sending", agents: [AgentDot(agent: "b", state: .confirm)],
                               button: .stop)
        expectEqual(BarActions.message(for: .stop, bar: confirm, tNs: 9), .uiStop(agent: "b", tNs: 9))
        let paused = BarState(kind: .paused, text: "Agent A paused in Mail",
                              agents: [AgentDot(agent: "a", state: .working), AgentDot(agent: "c", state: .paused)],
                              button: .resume)
        let request = ShellMsg.uiResume(agent: "c", pausedOnly: true)
        expectEqual(BarActions.message(for: .resume, bar: paused, tNs: 9), request)
        var borrow = paused
        borrow.text = "Mail needs the screen for a moment. Say yes or tap Resume."
        expectEqual(BarActions.message(for: .resume, bar: borrow, tNs: 9), request,
                    "the old English wording is not permission")
        let nobody = BarState(kind: .paused, text: "", button: .resume)
        expectEqual(BarActions.message(for: .resume, bar: nobody, tNs: 9), nil)
    }

    test("only a current, explicit foreground request can turn a tap into Allow") {
        let paused = BarState(kind: .paused, text: "Mail", agents: [AgentDot(agent: "A", state: .paused)],
                              button: .resume)
        var ask = paused
        ask.borrowId = 123
        var later = ask
        later.borrowId = 124
        var actions = BarActions()
        func click(_ tapped: BarState, _ current: BarState, pressed: BarState? = nil) -> ShellMsg? {
            actions.tap(.resume, tapped: tapped, current: current, pressed: pressed, tNs: 9)
        }
        expectEqual(BarText.resumeTitle(paused), "Resume")
        expectEqual(BarText.resumeTitle(ask), "Allow")
        expectEqual(click(ask, later), nil, "a stale SwiftUI callback")
        expectEqual(click(later, later, pressed: ask), nil, "another request appeared during a click")
        expectEqual(click(ask, ask, pressed: paused), nil, "a Resume press cannot become permission")
        expectEqual(click(ask, paused), nil, "the borrower was paused by the user")
        expectEqual(click(ask, ask, pressed: ask), .uiAllowForeground(agent: "A", borrowId: 123))
        expectEqual(click(ask, ask), nil, "do not send two approvals while the core catches up")
        expectEqual(click(later, later), .uiAllowForeground(agent: "A", borrowId: 124))
        expectEqual(click(paused, paused), .uiResume(agent: "A", pausedOnly: true))
        var ambiguous = ask
        ambiguous.agents.append(AgentDot(agent: "B", state: .paused))
        expectEqual(click(ambiguous, ambiguous), nil)
        var wrongKind = ask
        wrongKind.kind = .acting
        expectEqual(click(wrongKind, wrongKind), nil)
    }

    test("the status menu identifies both packaged binaries even for builds with the same version") {
        let info = ["CFBundleShortVersionString": "0.1.0", "WingsuitBuildID": "61b2e0159c"]
        expectEqual(StatusTitle.build(info), "Wingsuit 0.1.0 · 61b2e0159c")
        expectEqual(StatusTitle.build(["CFBundleShortVersionString": "0.1.0"]), "Wingsuit 0.1.0")
        expectEqual(StatusTitle.build(nil), "Wingsuit")
    }

    test("the menu-bar title shows the agent count and a mic dot") {
        expectEqual(StatusTitle.text(activeAgents: 0, micOpen: false), "")
        expectEqual(StatusTitle.text(activeAgents: 2, micOpen: false), " 2")
        expectEqual(StatusTitle.text(activeAgents: 0, micOpen: true), " ●")
        expectEqual(StatusTitle.text(activeAgents: 3, micOpen: true), " 3 ●")
        let panel = PanelState(youSaid: "", agents: [
            AgentCard(agent: "a", app: "Mail", win: nil, title: "", state: .working, steps: [], question: nil),
            AgentCard(agent: "b", app: "Mail", win: nil, title: "", state: .done, steps: [], question: nil),
            AgentCard(agent: "c", app: "Mail", win: nil, title: "", state: .failed, steps: [], question: nil),
            AgentCard(agent: "d", app: "Mail", win: nil, title: "", state: .paused, steps: [], question: nil),
        ], footer: "")
        expectEqual(StatusTitle.activeAgents(panel), 2)  // done and failed are not active
        expectEqual(StatusTitle.activeAgents(nil), 0)
    }

    test("panel Stop controls and the active count exclude finished jobs") {
        let active: Set<AgentState> = [.working, .paused, .waiting, .confirm]
        expectEqual(Set(AgentState.allCases.filter { $0.canStop }), active)
        let history = PanelState(youSaid: "", agents: [AgentState.done, .failed].map { state in
            AgentCard(agent: state.rawValue, app: "", win: nil, title: "", state: state, steps: [], question: nil)
        }, footer: "")
        expectEqual(StatusTitle.activeAgents(history), 0)
        expectEqual(PanelText.status(agents: StatusTitle.activeAgents(history)), "· ready")
    }
}
