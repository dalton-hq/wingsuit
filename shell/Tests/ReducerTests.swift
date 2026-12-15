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
        expectEqual(s.marks[103], LiveMark(mark: .arrowNote(target: rect, text: "Send"), expiresAtNs: 3_500 * ms,
                                           shownAtNs: 1_000 * ms))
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
        expectEqual(s.marks[1], LiveMark(mark: moved, expiresAtNs: 4_100 * ms, shownAtNs: 100 * ms))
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

    test("the ttl rule: badges, confirm and stuck persist whatever the core sends") {
        expectEqual(markTtlMs(confirm, sent: 100, setting: nil), nil)
        expectEqual(markTtlMs(badges, sent: nil, setting: 6000), nil)
        expectEqual(markTtlMs(stuck, sent: 5, setting: 5), nil)
        expectEqual(markTtlMs(.circle(rect: rect), sent: 2500, setting: 6000), 2500)
        expectEqual(markTtlMs(.circle(rect: rect), sent: nil, setting: 6000), 6000)
        expectEqual(markTtlMs(.circle(rect: rect), sent: nil, setting: nil), 4000)
    }

    test("a confirm redrawn under the same id restarts its countdown from full") {
        var s = UIState()
        reduce(&s, draw(7, confirm), nowNs: 100 * ms)
        expectEqual(confirmCountdowns(s)["A"], Countdown(totalMs: 3000, startNs: 100 * ms))
        // The pilot pauses and redraws the confirm under the same id: the ring starts over.
        reduce(&s, draw(7, confirm), nowNs: 2_500 * ms)
        expectEqual(confirmCountdowns(s)["A"], Countdown(totalMs: 3000, startNs: 2_500 * ms))
        expectEqual(confirmCountdowns(s)["A"]?.remaining(atNs: 2_500 * ms), 1)
        expectEqual(confirmCountdowns(s)["A"]?.remaining(atNs: 4_000 * ms), 0.5)
    }

    test("two confirms with identical text each start from full, on the bar too") {
        var s = UIState()
        let bar = BarState(kind: .confirm, text: "Sending in 3 s", agents: [AgentDot(agent: "A", state: .confirm)],
                           button: .stop, countdownMs: 3000)
        reduce(&s, draw(7, confirm), nowNs: 100 * ms)
        reduce(&s, .bar(bar), nowNs: 100 * ms)
        expectEqual(barCountdown(s), Countdown(totalMs: 3000, startNs: 100 * ms))
        reduce(&s, .overlayClear(id: 7), nowNs: 3_100 * ms)
        reduce(&s, draw(8, confirm), nowNs: 5_000 * ms)
        reduce(&s, .bar(bar), nowNs: 5_000 * ms)  // the same text
        expectEqual(barCountdown(s), Countdown(totalMs: 3000, startNs: 5_000 * ms))
        // With no confirm mark, the bar counts from when it turned into a confirm.
        var bare = UIState()
        reduce(&bare, .bar(bar), nowNs: 40 * ms)
        reduce(&bare, .bar(bar), nowNs: 90 * ms)
        expectEqual(barCountdown(bare), Countdown(totalMs: 3000, startNs: 40 * ms))
        reduce(&bare, .bar(BarState(kind: .idle, text: "")), nowNs: 100 * ms)
        expectEqual(barCountdown(bare), nil)
    }

    test("the countdown follows countdown_ms 5000 on the bar, the panel and the toast") {
        var s = UIState()
        let five = Mark.confirm(agent: "B", rect: rect, title: "Paying in 5 s", subtitle: "Say stop to cancel",
                                countdownMs: 5000)
        reduce(&s, draw(9, five), nowNs: 0)
        reduce(&s, .bar(BarState(kind: .confirm, text: "Paying in 5 s",
                                 agents: [AgentDot(agent: "B", state: .confirm)], button: .stop, countdownMs: 5000)),
               nowNs: 0)
        expectEqual(confirmCountdowns(s)["B"], Countdown(totalMs: 5000, startNs: 0))
        expectEqual(barCountdown(s), Countdown(totalMs: 5000, startNs: 0))
        expectEqual(s.marks[9].flatMap(countdown(of:)), Countdown(totalMs: 5000, startNs: 0))
        expectEqual(barCountdown(s)?.remaining(atNs: 2_500 * ms), 0.5)
    }

    test("a lost connection clears the marks and the bar") {
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "0.1.0"), nowNs: 0)
        reduce(&s, draw(1, cursor), nowNs: 0)
        reduce(&s, draw(2, confirm), nowNs: 0)
        reduce(&s, .bar(BarState(kind: .acting, text: "Opening", button: .stop)), nowNs: 0)
        disconnected(&s)
        expect(!s.connected, "not connected")
        expect(s.marks.isEmpty, "marks cleared")
        expectEqual(s.bar, BarState(kind: .idle, text: ""))
    }

    test("settings keep empty nested objects") {
        let flat = flattenSettings(.object([
            "instructions": .object([:]),
            "bar": .object(["corner": .string("bottom_center")]),
        ]))
        expectEqual(flat["instructions"], .object([:]))
        expectEqual(flat["bar.corner"], .string("bottom_center"))
        expectEqual(flat.count, 2)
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
