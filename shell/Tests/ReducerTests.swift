import Foundation

private let rect = Rect(x: 10, y: 20, w: 30, h: 40)
private let ms: UInt64 = 1_000_000

private func draw(_ id: UInt64, _ mark: Mark, ttl: UInt32? = nil) -> CoreMsg {
    .overlayDraw(id: id, mark: mark, ttlMs: ttl)
}

private let badges = Mark.badges(agent: "A", badges: [Badge(n: 1, rect: rect)], question: "Which one?",
                                 hint: "Say 1 or 2, or click one", anchor: rect)
private let confirm = Mark.confirm(agent: "A", rect: rect, title: "Sending in 3 s", subtitle: "Say stop to cancel", countdownMs: 3000)
private let stuck = Mark.stuck(agent: "A", anchor: nil, title: "I tried twice and can't find Save.",
                               subtitle: "Point at it, or tell me where it is.")
private let cursor = Mark.ghostCursor(agent: "A", x: 1, y: 2, label: "replying", state: .working)

func reducerTests() {
    test("initial state is idle and disconnected") {
        let s = UIState()
        expectEqual(s.bar.kind, .idle)
        expect(s.marks.isEmpty && s.panel == nil && !s.connected, "empty initial state")
    }

    test("bar.state replaces bar") {
        var s = UIState()
        let bar = BarState(kind: .acting, text: "Opening Q4 totals", detail: "1 / 3",
                           agents: [AgentDot(agent: "A", state: .working)], button: .stop)
        reduce(&s, .bar(bar), nowNs: 0)
        expectEqual(s.bar, bar)
        reduce(&s, .bar(BarState(kind: .idle, text: "")), nowNs: 0)
        expectEqual(s.bar, BarState(kind: .idle, text: ""))
    }

    test("overlay.draw adds mark with ttl") {
        var s = UIState()
        reduce(&s, draw(103, .arrowNote(target: rect, text: "Send"), ttl: 2500), nowNs: 1_000 * ms)
        expectEqual(s.marks[103], LiveMark(mark: .arrowNote(target: rect, text: "Send"), expiresAtNs: 3_500 * ms))
    }

    test("overlay.draw with null ttl uses the 4000 ms default for fading kinds") {
        let fading: [Mark] = [
            cursor, .circle(rect: rect), .arrowNote(target: rect, text: "t"), .highlight(rect: rect, caption: nil),
            .steps(steps: [Step(n: 1, label: "File", rect: nil)]), .note(anchor: rect, text: "n"),
        ]
        for (i, mark) in fading.enumerated() {
            var s = UIState()
            reduce(&s, draw(UInt64(i), mark), nowNs: 10 * ms)
            expect(s.marks[UInt64(i)]?.expiresAtNs == 4_010 * ms, "\(mark.kindName): \(String(describing: s.marks[UInt64(i)]))")
        }
        expectEqual(defaultTtlMs(for: cursor), 4000)
    }

    test("the bar.mark_ttl_ms setting changes the default") {
        var s = UIState()
        reduce(&s, .settings(settings: .object(["bar": .object(["mark_ttl_ms": .int(6000)])])), nowNs: 0)
        reduce(&s, draw(1, .circle(rect: rect)), nowNs: 0)
        expectEqual(s.marks[1]?.expiresAtNs, 6_000 * ms)
    }

    test("expire removes after ttl") {
        var s = UIState()
        reduce(&s, draw(1, .circle(rect: rect), ttl: 4000), nowNs: 0)
        reduce(&s, draw(2, .note(anchor: rect, text: "later"), ttl: 4000), nowNs: 1_000 * ms)
        expire(&s, nowNs: 3_999 * ms)
        expectEqual(Set(s.marks.keys), [1, 2])
        expire(&s, nowNs: 4_000 * ms)
        expectEqual(Set(s.marks.keys), [2])
        expire(&s, nowNs: 5_000 * ms)
        expect(s.marks.isEmpty, "both gone")
    }

    test("badges never expire") {
        var s = UIState()
        reduce(&s, draw(6, badges), nowNs: 0)
        reduce(&s, draw(7, confirm, ttl: 100), nowNs: 0)  // a ttl from the core is ignored for these
        reduce(&s, draw(8, stuck), nowNs: 0)
        for id: UInt64 in [6, 7, 8] { expectEqual(s.marks[id]?.expiresAtNs, nil) }
        expire(&s, nowNs: UInt64.max)
        expectEqual(Set(s.marks.keys), [6, 7, 8])
        expectEqual(defaultTtlMs(for: badges), nil)
    }

    test("overlay.draw with the same id replaces the mark") {
        var s = UIState()
        reduce(&s, draw(1, cursor), nowNs: 0)
        let moved = Mark.ghostCursor(agent: "A", x: 50, y: 60, label: "replying", state: .working)
        reduce(&s, draw(1, moved), nowNs: 100 * ms)
        expectEqual(s.marks.count, 1)
        expectEqual(s.marks[1], LiveMark(mark: moved, expiresAtNs: 4_100 * ms))
    }

    test("overlay.clear id removes one, nil clears all") {
        var s = UIState()
        reduce(&s, draw(1, cursor), nowNs: 0)
        reduce(&s, draw(2, badges), nowNs: 0)
        reduce(&s, draw(3, confirm), nowNs: 0)
        reduce(&s, .overlayClear(id: 2), nowNs: 0)
        expectEqual(Set(s.marks.keys), [1, 3])
        reduce(&s, .overlayClear(id: nil), nowNs: 0)
        expect(s.marks.isEmpty, "overlay.clear nil clears all")
    }

    test("panel.update sets panel") {
        var s = UIState()
        let panel = PanelState(youSaid: "reply to Dana", agents: [
            AgentCard(agent: "A", app: "Mail", win: WindowRef(pid: 412, windowId: 9001), title: "Re: Q4",
                      state: .working, steps: [StepLine(text: "Opened the reply", status: .done)], question: nil),
        ], footer: "Speech: Apple Speech, on device")
        reduce(&s, .panel(panel), nowNs: 0)
        expectEqual(s.panel, panel)
    }

    test("settings.snapshot flattens to dotted keys") {
        var s = UIState()
        reduce(&s, .settings(settings: .object([
            "privacy": .object(["local_only": .bool(true), "cloud_consent": .bool(false)]),
            "safety": .object(["countdown_ms": .int(3000), "blackout": .array([.string("com.bitwarden.desktop")])]),
        ])), nowNs: 0)
        expectEqual(s.settings["privacy.local_only"], .bool(true))
        expectEqual(s.settings["safety.countdown_ms"], .int(3000))
        expectEqual(s.settings["safety.blackout"], .array([.string("com.bitwarden.desktop")]))
        expectEqual(s.settings.count, 4)
    }

    test("hello marks connected, latency and consent are kept") {
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "0.1.0"), nowNs: 0)
        expect(s.connected, "hello means connected")
        let rows = [LatencyRow(metric: "capture", n: 1, p50Ms: 1, p95Ms: 2, targetMs: nil)]
        reduce(&s, .latency(rows: rows), nowNs: 0)
        expectEqual(s.latency, rows)
        reduce(&s, .consentRequest(text: "Use Claude?"), nowNs: 0)
        expectEqual(s.consent, "Use Claude?")
    }

    test("the next expiry is the earliest fading mark") {
        var s = UIState()
        expectEqual(nextExpiry(s), nil)
        reduce(&s, draw(1, .circle(rect: rect), ttl: 4000), nowNs: 0)
        reduce(&s, draw(2, .circle(rect: rect), ttl: 1000), nowNs: 0)
        reduce(&s, draw(3, badges), nowNs: 0)
        expectEqual(nextExpiry(s), 1_000 * ms)
    }
}
