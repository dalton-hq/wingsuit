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

    test("live panel steps fill an empty pill and give way to speech, questions, confirms and stops") {
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "0.1.0"), nowNs: 0)
        func card(_ name: String, _ state: AgentState, _ text: String, _ step: StepStatus) -> AgentCard {
            AgentCard(agent: name, app: "", win: nil, title: "", state: state,
                      steps: [StepLine(text: text, status: step)], question: nil)
        }
        func panel(_ cards: [AgentCard]) -> CoreMsg {
            .panel(PanelState(youSaid: "private request", agents: cards, footer: ""))
        }
        let a = card("A", .working, "Opening", .active)
        reduce(&s, panel([a, card("B", .done, "Reading", .done)]), nowNs: 1)
        expectEqual(s.activityBar, BarState(kind: .acting, text: "Opening",
                                           agents: [AgentDot(agent: "A", state: .working)], button: .stop))
        expectEqual(s.bar.kind, .idle, "presenting progress leaves the core state untouched")
        reduce(&s, .bar(BarState(kind: .listening, text: "")), nowNs: 2)
        reduce(&s, panel([a, card("B", .working, "Reading", .active)]), nowNs: 3)
        expectEqual(s.activityBar.kind, .agents)
        expectEqual(s.activityBar.text, "A Opening · B Reading")
        expectEqual(s.activityBar.agents.map(\.agent), ["A", "B"])
        expectEqual(s.activityBar.button, .stop)
        for bar in [BarState(kind: .listening, text: "wait"), BarState(kind: .waiting, text: "Which one?"),
                    BarState(kind: .confirm, text: "Send?"), BarState(kind: .paused, text: "Paused"),
                    BarState(kind: .idle, text: "Stopped"), BarState(kind: .acting, text: "Opening Notes")] {
            reduce(&s, .bar(bar), nowNs: 4)
            expectEqual(s.activityBar, bar)
        }
        reduce(&s, .bar(BarState(kind: .idle, text: "")), nowNs: 5)
        reduce(&s, panel([card("A", .failed, "Clicking", .active), card("B", .working, "Reading", .done)]), nowNs: 6)
        expectEqual(s.activityBar, s.bar, "no phantom progress from old lines")
    }

    test("a short failure or question stays readable through a rapid return to rest") {
        for (state, reason) in [(AgentState.failed, "I couldn’t open that page."), (.waiting, "Which site?")] {
            var s = UIState()
            reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 0)
            let card = AgentCard(agent: "A", app: "Safari", win: nil, title: "private title", state: state,
                                 steps: [], question: nil)
            let prompt = BarState(kind: .waiting, text: reason, agents: [AgentDot(agent: "A", state: .waiting)])
            reduce(&s, .bar(prompt), nowNs: 1)
            reduce(&s, .panel(PanelState(youSaid: "private request", agents: [card], footer: "")), nowNs: 2)
            reduce(&s, .bar(BarState(kind: .idle, text: "")), nowNs: 3)
            let shown = s.note.shown(s.activityBar, nowNs: 4)
            expectEqual(PanelReadout(shown)?.text, reason)
            expectEqual(PanelReadout(shown)?.agent, "A")
            expectEqual(PillTone.of(shown, failedAgents: PillTone.failedAgents(s.panel)),
                        state == .failed ? .problem : .normal)
            expectEqual(shown.button, state == .waiting ? .stop : nil)
            expectEqual(s.note.shown(s.activityBar, nowNs: 1 + PillNote.showNs), s.activityBar)
            let next = BarState(kind: .thinking, text: "Opening Notes")
            reduce(&s, .bar(next), nowNs: 5)
            expectEqual(s.note.shown(s.activityBar, nowNs: 6), next)
        }
    }

    test("a blocked write carries a failure before any agent cards arrive") {
        let bar = BarState(kind: .waiting, text: "The document changed during review.",
                           agents: [AgentDot(agent: "A", state: .failed)])
        expectEqual(PillTone.of(bar, failedAgents: []), .problem)
        let readout = PanelReadout(bar, idle: true)
        expectEqual(readout?.receipt?.copyLabel(copied: false), "Copy details")
        expectEqual(readout?.canDismissQuestion, false)
    }

    test("failure details share a fixed deadline across the panel and pill") {
        let idle = BarState(kind: .idle, text: "")
        let issue = BarState(kind: .waiting, text: "Couldn’t read the selected range.",
                             agents: [AgentDot(agent: "R", state: .waiting)])
        let card = AgentCard(agent: "R", app: "Sheets", win: nil, title: "private title", state: .failed,
                             steps: [StepLine(text: "private step", status: .failed)], question: nil)
        let failed = CoreMsg.panel(PanelState(youSaid: "private request", agents: [card], footer: ""))
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 0)
        reduce(&s, .bar(issue), nowNs: 1)
        reduce(&s, failed, nowNs: 2)
        expectEqual(s.displayBar(nowNs: 2), issue)
        let due: UInt64 = 30_000_000_002
        expectEqual(s.failureDueNs, due)
        reduce(&s, .bar(idle), nowNs: 3)
        reduce(&s, failed, nowNs: 4)
        expectEqual(s.displayBar(nowNs: due - 1), issue)
        expectEqual(s.failureDueNs, due)
        let readout = PanelReadout(issue, tone: .problem)
        expectEqual(readout?.receiptText, issue.text)
        expectEqual(readout?.receipt?.copyLabel(copied: false), "Copy details")
        expectEqual(readout?.receipt?.copyLabel(copied: true), "Details copied")
        expectEqual(PanelReadout.displayed(nil, previous: readout, restingOpen: true), nil)
        expectEqual(s.displayBar(nowNs: due), idle)
        expectEqual(s.failureDueNs, nil)
        expectEqual(s.displayBar(nowNs: due + 1), idle)
        let success = PanelReadout(BarState(kind: .waiting, text: "Saved."))
        expectEqual(success?.receipt?.copyLabel(copied: false), "Copy result")
        expectEqual(success?.receipt?.copyLabel(copied: true), "Result copied")
    }

    test("failure details disappear on close, stop, disconnect, new input or new work") {
        let idle = BarState(kind: .idle, text: "")
        let issue = BarState(kind: .waiting, text: "Blocked: the selection is read-only.",
                             agents: [AgentDot(agent: "B", state: .waiting)])
        var original = UIState()
        reduce(&original, .hello(protocol: 1, coreVersion: "test"), nowNs: 0)
        reduce(&original, .bar(issue), nowNs: 1)
        expectEqual(original.displayBar(nowNs: 1), issue)
        expectEqual(original.dismissFailure(for: .uiIntent(kind: .panelOpen, tNs: 2)), false)
        for event in [ShellMsg.userDismiss(tNs: 2), .uiStop(agent: nil, tNs: 2),
                      .uiStop(agent: "B", tNs: 2), .hotkey(action: .escEsc, tNs: 2),
                      .userTask(text: "A new request", tNs: 2), .uiIntent(kind: .panelTyping, tNs: 2)] {
            var s = original
            reduce(&s, .bar(idle), nowNs: 2)
            expect(s.dismissFailure(for: event), "dismisses before the ordinary note expires")
            expectEqual(s.displayBar(nowNs: 3), idle)
            expectEqual(s.failureDueNs, nil)
        }
        for replacement in [BarState(kind: .idle, text: "Stopped"), BarState(kind: .listening, text: ""),
                            BarState(kind: .confirm, text: "Review"), BarState(kind: .waiting, text: "Which one?")] {
            var s = original
            reduce(&s, .bar(replacement), nowNs: 2)
            expectEqual(s.displayBar(nowNs: 3), replacement)
            expectEqual(s.failureDueNs, nil)
        }
        disconnected(&original)
        expectEqual(original.displayBar(nowNs: 5), idle)
        expectEqual(original.failureDueNs, nil)
    }

    test("failure details never retain a decision, permission or speech") {
        for message in [BarState(kind: .waiting, text: "Blocked: continue?", detail: "1 or 2"),
                        BarState(kind: .waiting, text: "Blocked: stop", button: .stop),
                        BarState(kind: .waiting, text: "Blocked: permission", borrowId: 8),
                        BarState(kind: .waiting, text: "Blocked: review", countdownMs: 1000),
                        BarState(kind: .waiting, text: "Success"),
                        BarState(kind: .listening, text: "private speech")] {
            var s = UIState()
            reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 0)
            reduce(&s, .bar(message), nowNs: 1)
            _ = s.displayBar(nowNs: 1)
            expectEqual(s.failureDueNs, nil)
        }
    }

    test("failure details yield to another task even if it reuses the same agent") {
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 0)
        let issue = BarState(kind: .waiting, text: "Blocked: no document.",
                             detail: "Choose a document and try again.", agents: [AgentDot(agent: "R", state: .waiting)])
        reduce(&s, .bar(issue), nowNs: 1)
        expectEqual(s.displayBar(nowNs: 1), issue)
        let deadline = s.failureDueNs
        expectEqual(s.displayBar(nowNs: 20_000_000_000), issue)
        expectEqual(s.failureDueNs, deadline)
        var expired = s
        expectEqual(expired.displayBar(nowNs: 30_000_000_001).kind, .idle)
        expectEqual(expired.failureDueNs, nil)
        let active = AgentCard(agent: "R", app: "", win: nil, title: "", state: .working,
                               steps: [], question: nil)
        reduce(&s, .panel(PanelState(youSaid: "", agents: [active], footer: "")), nowNs: 20_000_000_001)
        expectEqual(s.displayBar(nowNs: 20_000_000_002).kind, .acting)
        expectEqual(s.failureDueNs, nil)
    }

    test("dismiss question sends only user.dismiss for the current idle prompt") {
        let ask = BarState(kind: .waiting, text: "Which calendar?", detail: "Name the shared calendar.",
                           agents: [AgentDot(agent: "B", state: .waiting)])
        guard let shown = PanelReadout(ask, idle: true) else { return expect(false, "missing question") }
        expect(shown.canDismissQuestion, "the idle question can be dismissed")
        expectEqual(shown.receipt, nil)
        expectEqual(PanelActions.dismissQuestion(shown, current: shown, panel: nil, tNs: 17),
                    .userDismiss(tNs: 17))
        let newer = PanelReadout(BarState(kind: .waiting, text: "Which week?"), idle: true)
        expectEqual(PanelActions.dismissQuestion(shown, current: newer, panel: nil, tNs: 17), nil)
        expectEqual(PanelActions.dismissQuestion(shown, current: nil, panel: nil, tNs: 17), nil)
        for state in [AgentState.working, .waiting, .paused, .confirm] {
            let card = AgentCard(agent: "B", app: "", win: nil, title: "", state: state, steps: [], question: nil)
            let live = PanelState(youSaid: "", agents: [card], footer: "")
            expectEqual(PanelActions.dismissQuestion(shown, current: shown, panel: live, tNs: 17), nil)
        }
        expectEqual(PanelReadout(ask, idle: false)?.canDismissQuestion, false)
        expectEqual(PanelReadout(ask, projectsCards: true, idle: true)?.canDismissQuestion, false)
        for bar in [BarState(kind: .waiting, text: "Result"),
                    BarState(kind: .waiting, text: "Continue?", button: .stop),
                    BarState(kind: .waiting, text: "Continue?", button: .resume),
                    BarState(kind: .waiting, text: "Continue?", countdownMs: 1000),
                    BarState(kind: .waiting, text: "Allow?", borrowId: 1),
                    BarState(kind: .confirm, text: "Save?")] {
            expectEqual(PanelReadout(bar, idle: true)?.canDismissQuestion, false)
        }
    }

    test("dismiss question clears a visual echo only and waits for core acknowledgement") {
        var s = UIState()
        let idle = BarState(kind: .idle, text: "")
        let ask = BarState(kind: .waiting, text: "Which day?", agents: [AgentDot(agent: "Q", state: .waiting)])
        reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 0)
        reduce(&s, .bar(ask), nowNs: 1)
        expect(s.idleForReadout, "no active agents or decisions")
        var active = s
        reduce(&active, draw(9, badges), nowNs: 2)
        expectEqual(active.dismissQuestionNote(nowNs: 3), false)
        expectEqual(active.displayBar(nowNs: 4), ask)
        active = s
        reduce(&active, .consentRequest(text: "Permission"), nowNs: 2)
        expectEqual(active.dismissQuestionNote(nowNs: 3), false)
        expect(s.dismissQuestionNote(nowNs: 5), "retire the old note")
        expectEqual(s.displayBar(nowNs: 6), ask, "the core still owns the actual question")
        reduce(&s, .bar(idle), nowNs: 7)
        expectEqual(s.displayBar(nowNs: 8), idle, "the next request is free of the old question")
    }

    test("a cleared numbered choice or voice transcript never lingers as a result") {
        let agent = AgentDot(agent: "A", state: .waiting)
        let rest = BarState(kind: .idle, text: "")
        for bar in [BarState(kind: .waiting, text: "Which one?", detail: "1–4", agents: [agent]),
                    BarState(kind: .listening, text: "private transcript"),
                    BarState(kind: .waiting, text: "Stop?", agents: [agent], button: .stop)] {
            var s = UIState()
            reduce(&s, .bar(bar), nowNs: 1)
            reduce(&s, .bar(rest), nowNs: 2)
            expectEqual(s.note.shown(s.activityBar, nowNs: 3), rest)
        }
    }

    test("late activity can keep its own question, never another agent’s") {
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 0)
        let prompt = BarState(kind: .waiting, text: "Which site?", agents: [AgentDot(agent: "A", state: .waiting)])
        let mic = BarState(kind: .listening, text: "")
        reduce(&s, .bar(prompt), nowNs: 1)
        reduce(&s, .bar(mic), nowNs: 2)
        expectEqual(s.note.shown(s.activityBar, nowNs: 3), BarState(kind: .listening, text: "", detail: prompt.text))
        func waiting(_ name: String) -> CoreMsg {
            let card = AgentCard(agent: name, app: "Safari", win: nil, title: "", state: .waiting,
                                 steps: [], question: nil)
            return .panel(PanelState(youSaid: "", agents: [card], footer: ""))
        }
        reduce(&s, waiting("A"), nowNs: 4)
        expectEqual(s.note.shown(s.activityBar, nowNs: 5).text, prompt.text)
        reduce(&s, waiting("B"), nowNs: 6)
        expectEqual(s.note.shown(s.activityBar, nowNs: 7), s.activityBar)
        reduce(&s, waiting("A"), nowNs: 8)
        expectEqual(s.note.shown(s.activityBar, nowNs: 9), s.activityBar)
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

    test("live progress identifies each app and shows pauses between actions without leaking user text") {
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "0.1.0"), nowNs: 0)
        var a = AgentCard(agent: "A", app: "Safari", win: nil, title: "private document", state: .working,
                          steps: [StepLine(text: "Reading", status: .active)], question: nil)
        let b = AgentCard(agent: "B", app: "Notes", win: nil, title: "private request", state: .paused,
                          steps: [], question: nil)
        func panel(_ cards: [AgentCard]) -> CoreMsg {
            .panel(PanelState(youSaid: "private command", agents: cards, footer: ""))
        }
        reduce(&s, panel([a]), nowNs: 1)
        expectEqual(s.activityBar.text, "Reading · Safari")
        reduce(&s, panel([a, b]), nowNs: 2)
        expectEqual(s.activityBar.kind, .agents)
        expectEqual(s.activityBar.agents.map(\.state), [.working, .paused])
        expectEqual(s.activityBar.text, "A Reading in Safari · B Paused in Notes")
        expectEqual(s.activityBar.button, .stop)
        reduce(&s, panel([b]), nowNs: 3)
        expectEqual(s.activityBar, BarState(kind: .paused, text: "Agent B paused in Notes",
                                          agents: [AgentDot(agent: "B", state: .paused)], button: .resume))
        a.steps = []
        reduce(&s, panel([a]), nowNs: 4)
        expectEqual(s.activityBar.text, "Working · Safari")
        a.steps = [StepLine(text: "Reading", status: .active), StepLine(text: "Reading", status: .done)]
        reduce(&s, panel([a]), nowNs: 5)
        expectEqual(s.activityBar, s.bar, "a completed last step should not revive a previous spinner")
        disconnected(&s)
        expectEqual(s.activityBar, s.bar)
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

    test("each agent has one pointer and a late clear only removes the named mark") {
        var s = UIState()
        let other = Mark.ghostCursor(agent: "B", x: 50, y: 60, label: "typing", state: .working)
        reduce(&s, draw(1, cursor), nowNs: 0)
        reduce(&s, draw(2, other), nowNs: 0)
        reduce(&s, draw(3, badges), nowNs: 0)
        reduce(&s, draw(4, cursor, ttl: 200), nowNs: 100 * ms)
        expectEqual(Set(s.marks.keys), [2, 3, 4])
        reduce(&s, .overlayClear(id: 1), nowNs: 125 * ms)
        expectEqual(Set(s.marks.keys), [2, 3, 4])
        expire(&s, nowNs: 300 * ms)
        expectEqual(Set(s.marks.keys), [2, 3])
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

    test("a save confirmation without a mark never borrows another agent's time") {
        var s = UIState()
        reduce(&s, draw(7, confirm), nowNs: 100 * ms)
        reduce(&s, .bar(BarState(kind: .confirm, text: "Sending in 3 s",
                                 agents: [AgentDot(agent: "A", state: .confirm)], countdownMs: 3000)), nowNs: 100 * ms)
        let save = BarState(kind: .confirm, text: "Saving to todo.txt in 5 s",
                            agents: [AgentDot(agent: "B", state: .confirm)], countdownMs: 5000)
        reduce(&s, .bar(save), nowNs: 1500 * ms)
        reduce(&s, .bar(save), nowNs: 1900 * ms)
        let own = Countdown(totalMs: 5000, startNs: 1500 * ms)
        expectEqual(barCountdown(s), own)
        expectEqual(confirmCountdowns(s)["B"], own, "the expanded review follows the same deadline")
        expectEqual(confirmCountdowns(s)["A"], Countdown(totalMs: 3000, startNs: 100 * ms))
    }

    test("a lost connection clears the marks and the bar") {
        var s = UIState()
        reduce(&s, .hello(protocol: 1, coreVersion: "0.1.0"), nowNs: 0)
        reduce(&s, draw(1, cursor), nowNs: 0)
        reduce(&s, draw(2, confirm), nowNs: 0)
        reduce(&s, .bar(BarState(kind: .acting, text: "Opening", button: .stop)), nowNs: 0)
        reduce(&s, .panel(PanelState(youSaid: "", agents: [], footer: "")), nowNs: 0)
        disconnected(&s)
        expect(!s.connected, "not connected")
        expect(s.marks.isEmpty, "marks cleared")
        expectEqual(s.bar, BarState(kind: .idle, text: ""))
        expectEqual(s.panel, nil, "no live agent cards survive a lost connection")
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
