import Foundation

// The final review's I2, shell side: the panel's status reads the link, and a core that is down
// (or never came up) says so on the pill, after a short grace so a relaunch never flashes.

private let s: UInt64 = 1_000_000_000
private let idleBar = BarState(kind: .idle, text: "")

func linkStatusTests() {
    test("the link maps from the connection's state") {
        expectEqual(LinkStatus(.connected), .up)
        expectEqual(LinkStatus(.disconnected), .down)
        expectEqual(LinkStatus(.mismatch(coreProtocol: 9)), .mismatch)
        expectEqual(LinkStatus(.failed(.pathTooLong(200))), .failed)
    }

    test("at launch the panel says starting, then that the core isn't running") {
        let w = LinkWatch(nowNs: 10 * s)
        expectEqual(w.status, .starting)
        expectEqual(w.panelStatus(agents: 0, nowNs: 11 * s), "· starting")
        expectEqual(w.notice(nowNs: 11 * s), nil, "no flash while the core starts")
        let late = 10 * s + LinkWatch.startGraceNs
        expectEqual(w.panelStatus(agents: 0, nowNs: late), "· not working")
        expectEqual(w.notice(nowNs: late), LinkWatch.downBar)
        expectEqual(w.noticeDueNs(nowNs: 11 * s), late)
        expectEqual(w.noticeDueNs(nowNs: late), nil, "already showing")
    }

    test("connected, the panel says ready or the agents, and the pill says nothing") {
        var w = LinkWatch(nowNs: 0)
        w.changed(.connected, nowNs: 2 * s)
        expectEqual(w.panelStatus(agents: 0, nowNs: 3 * s), "· ready")
        expectEqual(w.panelStatus(agents: 2, nowNs: 3 * s), "· 2 agents")
        expectEqual(w.panelStatus(agents: 1, nowNs: 3 * s), "· 1 agent")
        expectEqual(w.notice(nowNs: 100 * s), nil)
        expectEqual(w.noticeDueNs(nowNs: 3 * s), nil)
    }

    test("a dropped core reconnects quietly, then says so on the pill") {
        var w = LinkWatch(nowNs: 0)
        w.changed(.connected, nowNs: 1 * s)
        w.changed(.disconnected, nowNs: 20 * s)
        expectEqual(w.panelStatus(agents: 0, nowNs: 21 * s), "· reconnecting")
        expectEqual(w.notice(nowNs: 21 * s), nil)
        let late = 20 * s + LinkWatch.dropGraceNs
        expectEqual(w.notice(nowNs: late), LinkWatch.downBar)
        expectEqual(w.panelStatus(agents: 3, nowNs: late), "· not working", "the agents it had are gone")
        w.changed(.connected, nowNs: late + s)
        expectEqual(w.notice(nowNs: late + 2 * s), nil, "back: the notice goes")
        expectEqual(w.panelStatus(agents: 0, nowNs: late + 2 * s), "· ready")
    }

    test("a version mismatch or a socket that can't work keep their own bar; the panel names them") {
        var w = LinkWatch(nowNs: 0)
        w.changed(.mismatch(coreProtocol: 2), nowNs: s)
        expectEqual(w.notice(nowNs: 100 * s), nil, "ConnectionNotice's bar says it")
        expectEqual(w.panelStatus(agents: 0, nowNs: 2 * s), "· needs a reinstall")
        w.changed(.failed(.pathTooLong(200)), nowNs: 3 * s)
        expectEqual(w.panelStatus(agents: 0, nowNs: 4 * s), "· can't connect")
    }

    test("the notice shows only on an idle pill: whatever the core or the app said stays") {
        let w = LinkWatch(nowNs: 0)
        let late = LinkWatch.startGraceNs
        expectEqual(w.shown(idleBar, nowNs: late), LinkWatch.downBar)
        expectEqual(w.shown(idleBar, nowNs: s), idleBar)
        let note = BarState(kind: .waiting, text: "Microphone is off. Turn it on in Setup.")
        expectEqual(w.shown(note, nowNs: late), note)
    }

    test("the core-down words are short, plain and point at the one fix") {
        expectEqual(LinkWatch.downBar.kind, .waiting)
        expectEqual(LinkWatch.downBar.text, "Wingsuit isn't working right now.")
        expectEqual(LinkWatch.downBar.detail, "Quit it from its menu bar icon, then open it again")
        expectEqual(LinkWatch.downBar.feedback, .problem)
        expect(PillTone.of(LinkWatch.downBar, failedAgents: []) == .problem, "drawn as a problem, not a question")
    }

    test("a problem is told by the bar's feedback or a failed agent, never by a command in its words") {
        let named = BarState(kind: .waiting, text: "Something broke.", detail: "Run wingsuit doctor")
        expectEqual(PillTone.of(named, failedAgents: []), .normal)
        var flagged = named
        flagged.feedback = .problem
        expectEqual(PillTone.of(flagged, failedAgents: []), .problem)
    }
}
