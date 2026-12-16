import AppKit
import CoreGraphics
import Foundation

/// Task 28's `wingsuit_core::config::KEYS`, copied by hand: the settings window must offer exactly these.
private let coreConfigKeys = [
    "general.listen_mode",
    "general.speak_confirms",
    "general.training_log",
    "models.stt",
    "models.end_of_turn",
    "models.picker_endpoint",
    "models.picker_model",
    "models.quick_endpoint",
    "models.quick_model",
    "models.decide_timeout_ms",
    "models.ollama_url",
    "models.llm_compose",
    "models.llm_plan",
    "models.llm_deep",
    "models.local_compose",
    "models.local_plan",
    "models.local_deep",
    "safety.safe_threshold",
    "safety.state_threshold",
    "safety.ask_threshold",
    "safety.risky_score",
    "safety.countdown_ms",
    "safety.confirm_send",
    "safety.confirm_delete",
    "safety.confirm_pay",
    "safety.confirm_post",
    "safety.capture_only_leased",
    "safety.blackout",
    "privacy.local_only",
    "privacy.cloud_consent",
    "privacy.cloud_consent_asked",
    "bar.corner",
    "bar.cursor_speed_ms",
    "bar.mark_ttl_ms",
    "agents.max_agents",
    "agents.loop_limit",
    "evals.mail_test_address",
    "instructions.custom",
]

private func samplePanel() -> PanelState {
    PanelState(youSaid: "reply to Dana that I'm in and send it, then update the Q4 totals", agents: [
        AgentCard(agent: "A", app: "Mail", win: WindowRef(pid: 412, windowId: 9001), title: "Replying to Dana",
                  state: .confirm, steps: [StepLine(text: "Sending in 3 s", status: .countdown)], question: nil),
        AgentCard(agent: "B", app: "Sheets", win: nil, title: "Updating Q4 totals", state: .waiting,
                  steps: [StepLine(text: "Which column should I update?", status: .question)],
                  question: PanelQuestion(id: 3, text: "Which column should I update?", options: ["Revenue", "Costs"])),
    ], footer: "")
}

func settingsTests() {
    // MARK: Settings

    test("typed text is readable on its field in both appearances, over any wallpaper") {
        // The user's typing was once white on a white field: the Mac was in dark mode and the
        // fields drew a fixed light fill. Inputs now draw `Theme.text` on `Theme.fieldFill`, both
        // per appearance, and the windows follow the system.
        let white = RGBA(255, 255, 255), black = RGBA(0, 0, 0)
        for appearance in [Appearance.dark, .light] {
            let p = Palette.of(appearance)
            for (name, wall) in [("white", white), ("black", black)] {
                let field = Contrast.over(p.fieldFill, Contrast.over(p.tint, wall))
                let ratio = Contrast.ratio(Contrast.over(p.text, field), field)
                expect(ratio >= 4.5, "\(appearance) over \(name): \(ratio)")
            }
        }
        let settings = SettingsWindow(model: SettingsModel(values: [:]) { _ in })
        expect(settings.appearance == nil, "Settings follows the system appearance")
    }

    test("every control maps to a config key") {
        let keys = SettingsControl.allCases.map { settingsKey(for: $0) }
        // The core's record that consent was answered has no control: the consent card, Setup and
        // the General checkbox set it through the core.
        expectEqual(SettingsControl.coreOnlyKeys, ["privacy.cloud_consent_asked"])
        expectEqual(Set(keys).union(SettingsControl.coreOnlyKeys), Set(coreConfigKeys))
        expectEqual(keys.count + SettingsControl.coreOnlyKeys.count, coreConfigKeys.count)  // none twice
        // Every control is on some page, once.
        let placed = SettingsSection.allCases.flatMap { $0.rows.flatMap(\.controls) }
        expectEqual(Set(placed), Set(SettingsControl.allCases))
        expectEqual(placed.count, SettingsControl.allCases.count)
    }

    test("the LLM for plans offers only Anthropic ids") {
        guard case let .choice(options) = SettingsControl.llmPlan.kind else {
            return expect(false, "llm_plan is a dropdown")
        }
        expect(!options.isEmpty, "has options")
        for o in options {
            expect(o.value.stringValue?.hasPrefix("claude-") == true, "\(o.label) writes \(o.value)")
        }
    }

    test("quick questions' Kev entry is the configured picker endpoint") {
        let custom = "http://127.0.0.1:9090/v1/systemone"
        guard case let .choice(options) = SettingsControl.quickEndpoint.kind(with: [
            "models.picker_endpoint": .string(custom),
        ]) else { return expect(false, "a dropdown") }
        expectEqual(options.map(\.value), [.string(SettingsOptions.layaEndpoint), .string(custom)])
        expect(options[1].label.contains("127.0.0.1:9090"), options[1].label)
        guard case let .choice(defaults) = SettingsControl.quickEndpoint.kind(with: [:]) else {
            return expect(false, "a dropdown")
        }
        expectEqual(defaults.map(\.value), [.string(SettingsOptions.layaEndpoint), .string(SettingsOptions.kevEndpoint)])
    }

    test("the General consent row uses the consent card's words") {
        let rowForConsent = SettingsSection.general.rows.first { $0.controls == [.cloudConsent] }
        expectEqual(rowForConsent?.title, "Use Claude for hard steps?")
        expectEqual(rowForConsent?.subtitle,
                    "Text and, for deep think, screenshots of the window an agent is working in will be sent.")
        expectEqual(ConsentCopy.question + " " + ConsentCopy.details, ConsentCopy.text)
    }

    test("blackout names are looked up once per bundle id") {
        var lookups = 0
        let cache = AppNameCache { id in lookups += 1; return id == "com.bitwarden.desktop" ? "Bitwarden" : nil }
        expectEqual(cache.name("com.bitwarden.desktop"), "Bitwarden")
        expectEqual(cache.name("com.bitwarden.desktop"), "Bitwarden")
        expectEqual(cache.name("com.example.gone"), nil)
        expectEqual(cache.name("com.example.gone"), nil)
        expectEqual(lookups, 2)
    }

    test("a growing panel stays inside the visible frame") {
        let visible = CGRect(x: 0, y: 80, width: 1440, height: 795)
        // Above a bottom bar, its bottom edge stays put while it grows; it never runs off the top.
        let open = CGRect(x: 440, y: 130, width: 560, height: 400)
        let grown = PanelPlacement.grown(open, to: CGSize(width: 560, height: 900), visible: visible)
        expect(grown.maxY <= visible.maxY - PanelPlacement.margin, "top on screen: \(grown)")
        expect(grown.minY >= visible.minY + PanelPlacement.margin, "bottom on screen: \(grown)")
        let small = PanelPlacement.grown(open, to: CGSize(width: 560, height: 500), visible: visible)
        expectEqual(small, CGRect(x: 440, y: 130, width: 560, height: 500))
        // Below a top bar, the top edge stays put.
        let top = CGRect(x: 440, y: 500, width: 560, height: 300)  // in the upper half, under a top bar
        let down = PanelPlacement.grown(top, to: CGSize(width: 560, height: 350), visible: visible)
        expectEqual(down.maxY, top.maxY)
    }

    test("jump to window does nothing when the window is gone") {
        let target = WindowMatch.Info(title: "Q4 totals", frame: CGRect(x: 100, y: 100, width: 800, height: 600))
        let one = [WindowMatch.Info(title: "Inbox", frame: CGRect(x: 0, y: 0, width: 300, height: 300))]
        expectEqual(WindowJump.choose(target: nil, candidates: one), nil)  // not in the window list any more
        expectEqual(WindowJump.choose(target: target, candidates: []), nil)
        expectEqual(WindowJump.choose(target: target, candidates: one + [target]), 1)
        expectEqual(WindowJump.goneBar, BarState(kind: .waiting, text: "That window is gone"))
    }

    test("countdown segments are 2000 3000 5000") {
        guard case let .segments(options) = SettingsControl.countdown.kind else {
            return expect(false, "countdown is a segmented control")
        }
        expectEqual(options.map(\.value), [.int(2000), .int(3000), .int(5000)])
        expectEqual(options.map(\.label), ["2 s", "3 s", "5 s"])
    }

    test("settings pages are the PDF's sidebar") {
        expectEqual(SettingsSection.allCases.map(\.title),
                    ["General", "Voice", "Models and safety", "Bar and overlay", "Custom instructions", "Latency"])
        // Models and safety starts as on page 5.
        let rows = SettingsSection.modelsAndSafety.rows.map(\.title)
        expectEqual(Array(rows.prefix(10)), [
            "Speech to text", "End of turn", "Quick questions", "Picker endpoint", "LLM for plans and text",
            "Confirm before", "Countdown", "Ask when unsure", "Capture only leased windows", "Never look at",
        ])
    }

    test("a change sends settings.set with the dotted key and a typed value") {
        var sent: [ShellMsg] = []
        let model = SettingsModel(values: ["safety.countdown_ms": .int(3000)]) { sent.append($0) }
        model.set(.countdown, .int(2000))
        model.set(.askThreshold, .double(0.45))
        model.set(.confirmSend, .bool(false))
        model.set(.pickerEndpoint, .string("http://localhost:8080/v1/systemone"))
        expectEqual(sent, [
            .settingsSet(key: "safety.countdown_ms", value: .int(2000)),
            .settingsSet(key: "safety.ask_threshold", value: .double(0.45)),
            .settingsSet(key: "safety.confirm_send", value: .bool(false)),
            .settingsSet(key: "models.picker_endpoint", value: .string("http://localhost:8080/v1/systemone")),
        ])
        expectEqual(model.values["safety.countdown_ms"], .int(2000))  // shown right away
        model.set(.countdown, .int(2000))
        expectEqual(sent.count, 4)  // no change, nothing sent
    }

    test("the ask slider snaps to 0.05 and stays between 0 and 1") {
        expectEqual(SettingsOptions.snapThreshold(0.4549), 0.45)
        expectEqual(SettingsOptions.snapThreshold(0.476), 0.5)
        expectEqual(SettingsOptions.snapThreshold(-0.2), 0)
        expectEqual(SettingsOptions.snapThreshold(1.3), 1)
    }

    test("the detected model chip names the picker model") {
        expectEqual(SettingsOptions.modelChip("jaredpalmer/kev-4b"), "Kev 4B")
        expectEqual(SettingsOptions.modelChip("jaredpalmer/kev-0.8b"), "Kev 0.8B")
        expectEqual(SettingsOptions.modelChip("someone/laya-1b"), "Laya 1B")
        expectEqual(SettingsOptions.modelChip(""), nil)
    }

    test("local only can be turned off only after cloud consent") {
        expect(!SettingsOptions.canTurnOffLocalOnly(["privacy.cloud_consent": .bool(false)]), "no consent")
        expect(SettingsOptions.canTurnOffLocalOnly(["privacy.cloud_consent": .bool(true)]), "consented")
        expect(!SettingsOptions.canTurnOffLocalOnly([:]), "unknown")
    }

    test("never-look-at apps: add dedupes, labels read well") {
        expectEqual(Blackout.adding("com.bitwarden.desktop", to: ["com.bitwarden.desktop"]), ["com.bitwarden.desktop"])
        expectEqual(Blackout.adding("com.example.bank", to: ["com.bitwarden.desktop"]),
                    ["com.bitwarden.desktop", "com.example.bank"])
        expectEqual(Blackout.removing("com.example.bank", from: ["com.example.bank"]), [])
        expectEqual(Blackout.label(bundleId: "com.1password.1password", appName: nil), "1Password")
        expectEqual(Blackout.label(bundleId: "com.apple.keychainaccess", appName: nil), "Keychain Access")
        expectEqual(Blackout.label(bundleId: "com.example.bank", appName: "My Bank"), "My Bank")
        expectEqual(Blackout.label(bundleId: "com.example.bank", appName: nil), "bank")
    }

    test("latency rows: p95 over target is flagged, names read well") {
        let over = LatencyRow(metric: "speech_to_first_action", n: 24, p50Ms: 812.5, p95Ms: 1490, targetMs: 1000)
        let none = LatencyRow(metric: "capture", n: 120, p50Ms: 38, p95Ms: 71.5, targetMs: nil)
        expect(LatencyText.overTarget(over), "1490 > 1000")
        expect(!LatencyText.overTarget(none), "no target")
        expectEqual(LatencyText.metric("speech_to_first_action"), "Speech to first action")
        expectEqual(LatencyText.ms(812.5), "813 ms")
        expectEqual(LatencyText.ms(nil), "–")
    }

    // MARK: Panel

    test("panel header counts agents") {
        expectEqual(PanelText.agentsChip(2), "2 agents")
        expectEqual(PanelText.agentsChip(1), "1 agent")
        expectEqual(PanelText.agentName("A"), "Agent A")
    }

    test("panel buttons send stop, stop all, answers and typed text") {
        let panel = samplePanel()
        expectEqual(PanelActions.stop(agent: "A", tNs: 5), .uiStop(agent: "A", tNs: 5))
        expectEqual(PanelActions.stopAll(tNs: 5), .uiStop(agent: nil, tNs: 5))
        expectEqual(PanelActions.answer(panel.agents[1], option: 1), .uiAnswer(agent: "B", question: 3, choice: 2))
        expectEqual(PanelActions.answer(panel.agents[0], option: 0), nil)  // no open question
        expectEqual(PanelActions.typed("  open the Q4 sheet \n", tNs: 9), .userTyped(text: "open the Q4 sheet", tNs: 9))
        expectEqual(PanelActions.typed("   ", tNs: 9), nil)
        expectEqual(PanelActions.mic(tNs: 3), .hotkey(action: .toggle, tNs: 3))
    }

    test("the panel tells the core the user is about to ask, so it can warm the picker") {
        expectEqual(PanelActions.opened(tNs: 4), .uiIntent(kind: .panelOpen, tNs: 4))
        // Only the first key into an empty field; later keys and clearing send nothing.
        expectEqual(PanelActions.typing(from: "", to: "o", tNs: 6), .uiIntent(kind: .panelTyping, tNs: 6))
        expectEqual(PanelActions.typing(from: "o", to: "op", tNs: 7), nil)
        expectEqual(PanelActions.typing(from: "op", to: "", tNs: 8), nil)
        expectEqual(PanelActions.typing(from: "", to: "", tNs: 9), nil)
    }

    test("panel step glyphs follow step status") {
        expectEqual(StepGlyph(.done), .check)
        expectEqual(StepGlyph(.active), .spinner)
        expectEqual(StepGlyph(.countdown), .countdown)
        expectEqual(StepGlyph(.question), .hollow)
        expectEqual(StepGlyph(.failed), .cross)
        // A countdown step reads "Sending in 3 s · say stop to cancel", the tail muted.
        expectEqual(PanelText.stepTail(.countdown), "· say stop to cancel")
        expectEqual(PanelText.stepTail(.done), nil)
    }

    test("the panel opens above a bottom bar and below a top bar, on screen") {
        let visible = CGRect(x: 0, y: 70, width: 1440, height: 805)  // AppKit, Dock at the bottom
        let size = CGSize(width: 560, height: 500)
        let bottomBar = CGRect(x: 600, y: 98, width: 240, height: 60)
        let above = PanelPlacement.frame(size: size, barFrame: bottomBar, visible: visible)
        expectEqual(above.minY, bottomBar.maxY + PanelPlacement.gap)
        expectEqual(above.midX, bottomBar.midX)
        let topBar = CGRect(x: 1180, y: 800, width: 240, height: 60)
        let below = PanelPlacement.frame(size: size, barFrame: topBar, visible: visible)
        expectEqual(below.maxY, topBar.minY - PanelPlacement.gap)
        expect(below.maxX <= visible.maxX, "kept on screen: \(below)")
    }

    test("jump to window picks the AX window that matches the core's window") {
        let target = WindowMatch.Info(title: "Q4 totals", frame: CGRect(x: 100, y: 100, width: 800, height: 600))
        let candidates = [
            WindowMatch.Info(title: "Inbox", frame: CGRect(x: 100, y: 100, width: 800, height: 600)),
            WindowMatch.Info(title: "Q4 totals", frame: CGRect(x: 101, y: 99, width: 800, height: 600)),
        ]
        expectEqual(WindowMatch.best(target, in: candidates), 1)
        expectEqual(WindowMatch.best(target, in: []), nil)
    }

    test("jump to window never raises a different window of the app") {
        let target = WindowMatch.Info(title: "Q4 totals", frame: CGRect(x: 100, y: 100, width: 800, height: 600))
        // The target is on another Space: the app's AX windows hold only another of its windows.
        let other = [WindowMatch.Info(title: "Inbox", frame: CGRect(x: 300, y: 200, width: 800, height: 600))]
        var raised: [Int] = []
        let found = WindowJump.perform(target: target, candidates: other) { raised.append($0) }
        expect(!found, "the gone path runs")
        expectEqual(raised, [], "nothing is raised")
        // The target itself is there: that one is raised.
        expect(WindowJump.perform(target: target, candidates: other + [target]) { raised.append($0) }, "found")
        expectEqual(raised, [1])
    }

    test("a window matches by title, or by a frame within 24 pt on each edge") {
        func info(_ title: String, _ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat) -> WindowMatch.Info {
            WindowMatch.Info(title: title, frame: CGRect(x: x, y: y, width: w, height: h))
        }
        let target = info("Q4 totals", 100, 100, 800, 600)
        expectEqual(WindowMatch.best(target, in: [info("Q4 totals", 600, 400, 300, 200)]), 0, "same title, moved")
        expectEqual(WindowMatch.best(target, in: [info("", 76, 124, 824, 576)]), 0, "24 pt off on each edge")
        expectEqual(WindowMatch.best(target, in: [info("", 100, 100, 825, 600)]), nil, "25 pt off on the right")
        expectEqual(WindowMatch.best(target, in: [info("Inbox", 100, 75, 800, 600)]), nil, "25 pt off top and bottom")
        // An empty title (no Screen Recording, or an untitled window) is no title match.
        let untitled = info("", 100, 100, 800, 600)
        expectEqual(WindowMatch.best(untitled, in: [info("", 400, 300, 800, 600)]), nil, "empty titles don't match")
        // The title wins over a nearer frame.
        expectEqual(WindowMatch.best(target, in: [info("Inbox", 100, 100, 800, 600), info("Q4 totals", 500, 500, 800, 600)]),
                    1)
    }

    test("a title that windows share needs the frame as well") {
        func info(_ title: String, _ x: CGFloat, _ y: CGFloat) -> WindowMatch.Info {
            WindowMatch.Info(title: title, frame: CGRect(x: x, y: y, width: 800, height: 600))
        }
        let target = info("Downloads", 100, 100)
        // Two "Downloads" windows: only the one where the target is qualifies.
        expectEqual(WindowMatch.best(target, in: [info("Downloads", 500, 300), info("Downloads", 110, 90)]), 1)
        expectEqual(WindowMatch.best(target, in: [info("Downloads", 500, 300), info("Downloads", 125, 100)]), nil,
                    "neither is within 24 pt")
        // A title only one window has still matches on the title alone, whatever else is open.
        expectEqual(WindowMatch.best(target, in: [info("Inbox", 500, 300), info("Downloads", 700, 400)]), 1)
        // A frame within 24 pt still matches with no title, beside shared titles elsewhere.
        expectEqual(WindowMatch.best(target, in: [info("Downloads", 500, 300), info("Downloads", 700, 400),
                                                  info("", 100, 100)]), 2)
        var raised: [Int] = []
        let twins = [info("Downloads", 500, 300), info("Downloads", 700, 400)]
        expect(!WindowJump.perform(target: target, candidates: twins) { raised.append($0) }, "the gone path")
        expectEqual(raised, [])
    }

    test("a twin on this Space is not raised for a target on another Space") {
        func info(_ title: String, _ x: CGFloat, _ y: CGFloat) -> WindowMatch.Info {
            WindowMatch.Info(title: title, frame: CGRect(x: x, y: y, width: 800, height: 600))
        }
        let target = info("Downloads", 100, 100)
        // Accessibility lists only this Space's window; the window server knows two "Downloads".
        let here = [info("Downloads", 500, 300)]
        expectEqual(WindowMatch.best(target, in: here, titleCount: 2), nil, "the title is not unique")
        var raised: [Int] = []
        expect(!WindowJump.perform(target: target, candidates: here, titleCount: 2) { raised.append($0) }, "gone")
        expectEqual(raised, [])
        // Only one window has the title anywhere: the title alone still matches.
        expectEqual(WindowMatch.best(target, in: here, titleCount: 1), 0)
        // A twin within 24 pt is the target itself, wherever the other one is.
        expectEqual(WindowMatch.best(target, in: [info("Downloads", 110, 90)], titleCount: 2), 0)
    }

    // MARK: Consent

    test("consent buttons send ui.consent and the copy is the spec's") {
        expectEqual(ConsentCopy.useClaude, "Use Claude")
        expectEqual(ConsentCopy.stayLocal, "Stay local")
        expectEqual(ConsentCopy.text, "Use Claude for hard steps? Text and, for deep think, screenshots of the window an agent is working in will be sent.")
        expectEqual(ConsentActions.answer(useClaude: true), .uiConsent(cloud: true))
        expectEqual(ConsentActions.answer(useClaude: false), .uiConsent(cloud: false))
        // The core's text wins; an empty one falls back to the spec's copy.
        expectEqual(ConsentCopy.shown(""), ConsentCopy.text)
        expectEqual(ConsentCopy.shown("Send screen text?"), "Send screen text?")
    }

    test("snapshots cover the panel, every settings page and consent") {
        let names = Set((PanelSamples.views() + SettingsSamples.views()).map(\.0))
        expect(names.contains("panel"), "panel: \(names)")
        expect(names.contains("consent"), "consent: \(names)")
        for section in SettingsSection.allCases {
            expect(names.contains("settings-\(section.rawValue)"), "settings-\(section.rawValue): \(names)")
        }
    }
}
