import AppKit
import CoreGraphics
import Foundation

/// Task 28's `wingsuit_core::config::KEYS`, copied by hand: the settings window must offer exactly these.
private let coreConfigKeys = [
    "general.listen_mode",
    "general.microphone_uid",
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
    "models.claude_enabled",
    "models.llm_plan",
    "models.llm_deep",
    "models.llm_reason",
    "models.llm_reason_sees",
    "models.llm_backup",
    "models.local_plan",
    "models.local_reason",
    "models.local_deep",
    "safety.countdown_ms",
    "safety.confirm_send",
    "safety.confirm_delete",
    "safety.confirm_pay",
    "safety.confirm_post",
    "safety.always_allow_mouse_keyboard",
    "safety.capture_only_leased",
    "safety.blackout",
    "safety.sensitive_apps",
    "privacy.local_only",
    "privacy.cloud_consent",
    "privacy.cloud_consent_asked",
    "privacy.connected_provider_consent",
    "bar.corner",
    "bar.orientation",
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
        // Consent and the record that it was answered have no control: the consent card, Setup and
        // the Runs on switch answer it through the core. The mail evals' address is a config.toml
        // knob. Whether Think's model sees is saved with Think's pick.
        expectEqual(
            SettingsControl.coreOnlyKeys,
            ["privacy.cloud_consent", "privacy.cloud_consent_asked", "privacy.connected_provider_consent",
             "models.llm_reason_sees", "models.claude_enabled",
             "models.llm_backup", "evals.mail_test_address", "safety.countdown_ms", "safety.confirm_send",
             "safety.confirm_delete", "safety.confirm_pay", "safety.confirm_post"])
        expectEqual(Set(keys).union(SettingsControl.coreOnlyKeys), Set(coreConfigKeys))
        expectEqual(keys.count + SettingsControl.coreOnlyKeys.count, coreConfigKeys.count)  // none twice
        // Every control is on some page, once.
        let placed = SettingsSection.allCases.flatMap { $0.rows.flatMap(\.controls) }
        expectEqual(Set(placed), Set(SettingsControl.allCases))
        expectEqual(placed.count, SettingsControl.allCases.count)
    }

    test("every model control is one slot's model for one provider") {
        // The lists themselves (Claude ids with effort labels, what Ollama has) are ProviderTests'.
        for slot in ModelSlot.allCases {
            if let cloud = slot.cloud { expectEqual(cloud.kind, .model(slot, .claude)) }
            if let local = slot.local { expectEqual(local.kind, .model(slot, .local)) }
        }
        expectEqual(ModelSlot.fast.control(.claude)?.kind, .model(.fast, .claude))
        expectEqual(ModelSlot.see.control(.local)?.kind, .model(.see, .local))
    }

    test("picking a model sends that model only, and privacy stays as it was") {
        for role in ["plan", "deep"] {
            expectEqual(SettingsSamples.values["models.llm_" + role], .string("claude-haiku-5-5"))
        }
        let fast = "claude-opus-5-5:fast"
        var messages: [ShellMsg] = []
        let model = SettingsModel(values: SettingsSamples.values) { messages.append($0) }
        model.set(.llmPlan, .string(fast))
        expectEqual(messages, [.settingsSet(key: "models.llm_plan", value: .string(fast))])
        expectEqual(model.value(.localPlan), SettingsSamples.values["models.local_plan"])
        expectEqual(model.value(.localOnly), .bool(true))
        expectEqual(model.values["privacy.cloud_consent"], .bool(false))
    }

    test("slot rows show the active provider's control") {
        let rows = SettingsSection.models.rows
        func row(_ title: String) -> SettingsRow? { rows.first { $0.title == title } }
        let local: [String: JSONValue] = ["privacy.local_only": .bool(true)]
        let claude: [String: JSONValue] = ["privacy.local_only": .bool(false)]
        // Backup belongs to the cloud panel only.
        let group = SettingsSection.models.groups[0]
        expectEqual(group.localModelRows.map(\.title), ["Fast", "Think", "Sees the screen"])
        expectEqual(group.localModelRows.flatMap { $0.visible(local) }, [.localPlan, .localReason, .localDeep])
        // Both slots stay in the row, so each control is still placed once; one is shown.
        expectEqual(row("Fast")?.controls, [.llmPlan, .localPlan])
        expectEqual(row("Fast")?.visible(local), [.localPlan])
        expectEqual(row("Fast")?.visible(claude), [.llmPlan])
        expectEqual(row("Fast")?.visible([:]), [.localPlan])  // no snapshot yet reads as this Mac
        expectEqual(row("Sees the screen")?.visible(local), [.localDeep])
        expectEqual(row("Sees the screen")?.visible(claude), [.llmDeep])
        // Think has its own Ollama model on this Mac; empty follows Fast.
        expectEqual(row("Think")?.controls, [.llmReason, .localReason])
        expectEqual(row("Think")?.visible(local), [.localReason])
        expectEqual(row("Think")?.note(local), nil)
        expectEqual(row("Think")?.visible(claude), [.llmReason])
        expectEqual(row("Think")?.note(claude), nil)
        expectEqual(row("Fast")?.note(local), nil)
        // The backup is picked from the cloud list (models.llm_backup), and only stands in for cloud models.
        expectEqual(row("Backup")?.controls, [])
        expectEqual(row("Backup")?.note(local), "Only used with cloud models")
        // Every other row shows all it has, on either side.
        for other in rows where !ModelSlot.allCases.map(\.title).contains(other.title) {
            expectEqual(other.visible(local), other.controls)
            expectEqual(other.visible(claude), other.controls)
            expectEqual(other.note(local), nil)
        }
    }

    test("local only is the provider switch, at the top of Models") {
        expectEqual(SettingsControl.localOnly.kind, .provider)
        let first = SettingsSection.models.rows.first
        expectEqual(first?.title, "Runs on")
        expectEqual(first?.controls, [.localOnly])
        expect(!SettingsSection.general.rows.contains { $0.controls.contains(.localOnly) }, "General has no Local only")
        // It is the one cloud control: no second switch for consent anywhere. On this Mac withdraws
        // consent; Cloud asks for it again.
        expect(!SettingsSection.general.groups.contains { $0.heading == "Privacy" }, "no Privacy group on General")
        expect(!SettingsControl.allCases.contains { settingsKey(for: $0) == "privacy.cloud_consent" },
               "no control of its own for consent")
        expectEqual(first?.subtitle, "On this Mac uses Ollama. Cloud asks you first.")
    }

    test("Advanced keeps the picker's knobs and the Ollama address, folded until opened") {
        let advanced = SettingsSection.models.groups.first { $0.heading == "Advanced" }
        let titles = advanced?.rows.map(\.title) ?? []
        expectEqual(titles, ["Quick questions", "Quick questions model", "Picker server", "Picker model", "Picker timeout", "Ollama address"])
        expectEqual(advanced?.folded, true)
        expect(SettingsSection.allCases.allSatisfy { $0.groups.filter(\.folded).map(\.heading) == ($0 == .models ? ["Advanced"] : []) },
               "only Advanced folds")
        let picker = advanced?.rows.first { $0.controls == [.pickerEndpoint] }
        expectEqual(picker?.subtitle, "A /v1/systemone server on this Mac, such as Kev or Laya")
        let quick = advanced?.rows.first { $0.controls == [.quickEndpoint] }
        expectEqual(quick?.subtitle, "Always listening asks it whether words are for Wingsuit")
        let timeout = advanced?.rows.first { $0.controls == [.decideTimeout] }
        expectEqual(timeout?.subtitle, "How long Wingsuit waits for its answer")
        for gone in ["Writing", "Deep think", "Local writing", "Local deep think", "Hard steps", "Ollama"] {
            expect(!titles.contains(gone), "\(gone) left Advanced")
        }
        let ollama = advanced?.rows.first { $0.controls == [.ollamaURL] }
        expectEqual(ollama?.title, "Ollama address")
        expectEqual(ollama?.subtitle, "Where local models run, on this Mac")
    }

    test("a slot row says how to pull a saved Ollama model that isn't installed") {
        let plans = SettingsSection.models.rows.first { $0.title == "Fast" }
        let running = ModelsReport(id: 1, claude: .signedOut, ollamaRunning: true,
                                   ollamaModels: [OllamaModel(name: "qwen3.5:9b", vision: false)])
        var values: [String: JSONValue] = ["privacy.local_only": .bool(true),
                                           "models.local_plan": .string("qwen3.5:4b"),
                                           "models.llm_plan": .string("claude-haiku-5-5")]
        expectEqual(plans?.hint(values, report: running), "Run ollama pull qwen3.5:4b")
        expectEqual(plans?.hint(values, report: nil), nil)  // nothing known yet
        values["models.local_plan"] = .string("qwen3.5:9b")
        expectEqual(plans?.hint(values, report: running), nil)  // installed
        values["models.local_plan"] = .string("qwen3.5:4b")
        values["privacy.local_only"] = .bool(false)
        expectEqual(plans?.hint(values, report: running), nil)  // on Claude, Ollama's models don't matter
        let speech = SettingsSection.voice.rows.first { $0.title == "Speech to text" }
        expectEqual(speech?.hint(values, report: running), nil)
    }

    test("the status line's Check again is one link, added when the words don't say it") {
        func links(_ s: AttributedString) -> [String] {
            s.runs.compactMap { run in run.link == nil ? nil : String(s[run.range].characters) }
        }
        let down = ProviderStatus.line(.local, report: ModelsReport(id: 1, claude: .signedOut, ollamaRunning: false,
                                                                   ollamaModels: []),
                                       ollamaURL: "http://127.0.0.1:11434")
        let downText = StatusLineView.text(down)
        expectEqual(String(downText.characters), down.text + " Check again")
        expectEqual(links(downText), ["Check again"])
        let signedOut = ProviderStatus.line(.claude, report: ModelsReport(id: 1, claude: .signedOut,
                                                                          ollamaRunning: true, ollamaModels: []),
                                            ollamaURL: "")
        let signedOutText = StatusLineView.text(signedOut)
        expectEqual(String(signedOutText.characters), signedOut.text)  // "…then Check again." is the link
        expectEqual(links(signedOutText), ["Check again"])
        let ready = ProviderStatus.line(.claude, report: ModelsReport(id: 1, claude: .ready, ollamaRunning: true,
                                                                      ollamaModels: []), ollamaURL: "")
        expectEqual(links(StatusLineView.text(ready)), [])
        // The link never reads as a command's last word: a sentence ends before it, or "then" leads into it.
        let ollama: [(Bool, [OllamaModel])] = [(true, []), (false, []), (true, [OllamaModel(name: "qwen3.5:9b", vision: false)])]
        for p in [Provider.local, .claude] {
            for c in ClaudeState.allCases {
                for (running, models) in ollama {
                    let s = StatusLineView.text(ProviderStatus.line(
                        p, report: ModelsReport(id: 1, claude: c, ollamaRunning: running, ollamaModels: models),
                        ollamaURL: "http://127.0.0.1:11434"))
                    guard let link = s.runs.first(where: { $0.link != nil }) else { continue }
                    let before = String(s[s.startIndex..<link.range.lowerBound].characters)
                    expect(before.hasSuffix(". ") || before.hasSuffix(", then "), "\(before)[Check again]")
                }
            }
        }
    }

    test("opening Settings on Models asks the core, and a closed window asks nothing") {
        var sent: [ShellMsg] = []
        let model = SettingsModel(values: [:]) { sent.append($0) }
        model.section = .general
        model.opened(at: nil)  // where it was: General
        expectEqual(sent, [])
        expect(model.visible, "on screen")
        model.opened(at: .models)
        expectEqual(sent, [.modelsRequest(id: 1)])
        expectEqual(model.section, .models)
        model.closed()
        expect(!model.visible, "off screen")
        model.show(.models)
        model.update(from: {
            var s = UIState()
            s.settings = ["privacy.local_only": .bool(false)]
            return s
        }())
        expectEqual(sent.count, 1)
        model.opened(at: nil)  // back where it was, Models: asks again
        expectEqual(sent.last, .modelsRequest(id: 2))
    }

    test("the provider row shows the consent prompt in place of the status line") {
        MainActor.assumeIsolated {
            let model = SettingsModel(values: SettingsSamples.values)
            guard let row = SettingsSection.models.rows.first else { return expect(false, "a provider row") }
            let status = renderedSize(SettingsRowView(row: row, model: model, pickApp: { _ in nil }))
            model.prompt = .ask
            let ask = renderedSize(SettingsRowView(row: row, model: model, pickApp: { _ in nil }))
            model.prompt = .checking
            let checking = renderedSize(SettingsRowView(row: row, model: model, pickApp: { _ in nil }))
            expect(ask.height > status.height + 30, "the question, details and buttons: \(ask) vs \(status)")
            expect(checking.height < ask.height, "no buttons while checking: \(checking) vs \(ask)")
        }
    }

    test("a consent answer from Settings is answered as the pill's card does, never sent straight to the core") {
        // AppController runs .answerConsent through answerConsent, which also closes a pending card.
        expectEqual(SettingsActions.effects(of: .uiConsent(cloud: true)), [.answerConsent(cloud: true)])
        expectEqual(SettingsActions.effects(of: .uiConsent(cloud: false)), [.answerConsent(cloud: false)])
    }

    test("Settings sends the pill to a picked corner, and everything else to the core") {
        let corner = ShellMsg.settingsSet(key: PillPositions.cornerKey, value: .string(BarCorner.bottomCenter.rawValue))
        expectEqual(SettingsActions.effects(of: corner), [.movePill(.bottomCenter), .send(corner)])
        let speed = ShellMsg.settingsSet(key: "bar.cursor_speed_ms", value: .int(120))
        expectEqual(SettingsActions.effects(of: speed), [.send(speed)])
        expectEqual(SettingsActions.effects(of: .modelsRequest(id: 1)), [.send(.modelsRequest(id: 1))])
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

    test("the consent card asks, then says what is sent, as the core's copy does") {
        expectEqual(ConsentCopy.question, "Use cloud models?")
        expectEqual(ConsentCopy.question + " " + ConsentCopy.details, ConsentCopy.text)
        // The core sends its own text; the card's fallback must be the same words.
        let rust = try String(contentsOf: repoRoot.appendingPathComponent("crates/pilot/src/copy.rs"), encoding: .utf8)
        let line = rust.split(separator: "\n").first { $0.hasPrefix("pub const CONSENT: &str = ") }
        expectEqual(line.map(String.init), "pub const CONSENT: &str = \"\(ConsentCopy.text)\";")
    }

    test("Voice holds how you talk and how Wingsuit hears you") {
        expectEqual(SettingsSection.voice.rows.map(\.title),
                    ["Microphone", "Talk with ⌥ Space", "Read answers aloud", "Speech to text", "End of turn"])
        expectEqual(SettingsSection.voice.rows.flatMap(\.controls), [.microphone, .listenMode, .speakConfirms, .stt, .endOfTurn])
    }

    test("microphone menu distinguishes matching names and saves only the stable UID") {
        var sent: [ShellMsg] = []
        let model = SettingsModel(values: SettingsSamples.values) { sent.append($0) }
        model.inputs = MicInputs(devices: [
            MicDevice(id: 4, uid: "usb-A", name: "Desk Mic"),
            MicDevice(id: 9, uid: "usb-B", name: "Desk Mic"),
        ], defaultID: 4)
        let menu = model.microphone
        expectEqual(menu.options.map(\.value), [.string(""), .string("usb-A"), .string("usb-B")])
        expect(menu.label.contains("System Default") && menu.label.contains("Desk Mic"), menu.label)
        expect(menu.options[1].label != menu.options[2].label, "two identical mics must be distinguishable")
        model.set(.microphone, menu.options[2].value)
        expectEqual(model.microphone.label, menu.options[2].label)
        model.inputs = MicInputs()
        expect(model.microphone.hint != nil, "explain when no input is available")
        expect(!model.microphone.label.contains("usb-B"), "never show raw UIDs")
        model.set(.microphone, menu.options[0].value)
        expectEqual(sent, [.settingsSet(key: "general.microphone_uid", value: .string("usb-B")),
                           .settingsSet(key: "general.microphone_uid", value: .string(""))])
    }

    test("what Settings shows unfolded names no internal servers or protocols") {
        for section in SettingsSection.allCases {
            for group in section.groups where !group.folded {
                for row in group.rows {
                    let words = (row.title + " " + row.subtitle).lowercased()
                    for jargon in ["kev", "laya", "jev", "picker", "systemone", "/v1/"] {
                        expect(!words.contains(jargon), "\(section) › \(row.title): \(jargon)")
                    }
                }
            }
        }
    }

    test("Advanced opens and closes on its heading, and stays as left across snapshots") {
        let model = SettingsModel(values: [:]) { _ in }
        let advanced = SettingsSection.models.groups.first { $0.heading == "Advanced" }!
        let providers = SettingsSection.models.groups.first { $0.heading == "Providers" }!
        expect(!model.isOpen(advanced), "folded at first")
        expect(model.isOpen(providers), "other groups are always open")
        model.toggleFold(advanced)
        expect(model.isOpen(advanced), "opened")
        model.update(from: UIState())
        expect(model.isOpen(advanced), "a snapshot leaves it open")
        model.toggleFold(advanced)
        expect(!model.isOpen(advanced), "closed again")
    }

    test("Settings shows no developer-only rows") {
        let titles = SettingsSection.allCases.flatMap { $0.rows.map(\.title) }
        expect(!titles.contains("Mail test address"), "the live mail evals' address stays in config.toml")
        expect(!SettingsSection.general.groups.contains { $0.heading == "Evals" }, "no Evals group")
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

    test("both app lists are chips, and adding to one says which") {
        for control in [SettingsControl.blackout, .sensitiveApps] { expectEqual(control.kind, .apps) }
        let row = SettingsSection.safety.rows.first { $0.controls == [.sensitiveApps] }!
        expectEqual(row.title, "Sensitive apps")
        expectEqual(AppPicker.panel(title: row.title).title, "Sensitive apps")
    }

    test("jump to window does nothing when the window is gone") {
        let target = WindowMatch.Info(title: "Q4 totals", frame: CGRect(x: 100, y: 100, width: 800, height: 600))
        let one = [WindowMatch.Info(title: "Inbox", frame: CGRect(x: 0, y: 0, width: 300, height: 300))]
        expectEqual(WindowJump.choose(target: nil, candidates: one), nil)  // not in the window list any more
        expectEqual(WindowJump.choose(target: target, candidates: []), nil)
        expectEqual(WindowJump.choose(target: target, candidates: one + [target]), 1)
        expectEqual(WindowJump.unavailable, "I couldn’t bring this window forward.")
    }

    test("Safety explains automatic approval without offering a timer") {
        let notice = SettingsSection.safety.rows.first { $0.title == "Automatic approval" }
        expectEqual(notice?.controls, [])
        expect(notice?.subtitle.contains("without a countdown") == true, "no timed prompt")
        expect(notice?.subtitle.contains("mouse") == false, "input permission has its own switch")
    }

    test("Safety lets you opt in to mouse and keyboard control and revoke it") {
        let row = SettingsSection.safety.rows.first { $0.title == "Always allow mouse and keyboard" }
        expect(row?.subtitle.contains("interrupt") == true, "warn about interrupting the user's work")
        expectEqual(row?.controls.count, 1)
        guard let control = row?.controls.first else { return }
        expectEqual(control.kind, .toggle)
        var sent: [ShellMsg] = []
        let model = SettingsModel(values: SettingsSamples.values) { sent.append($0) }
        expectEqual(model.value(control), .bool(false))
        model.set(control, .bool(true))
        model.set(control, .bool(false))
        expectEqual(sent, [
            .settingsSet(key: "safety.always_allow_mouse_keyboard", value: .bool(true)),
            .settingsSet(key: "safety.always_allow_mouse_keyboard", value: .bool(false)),
        ])
    }

    // Check the sidebar order users see when looking for Privacy.
    test("settings pages: Models splits from Safety") {
        expectEqual(SettingsSection.allCases.map(\.title),
                    ["General", "Voice", "Models", "Privacy", "Safety", "Bar and overlay", "Custom instructions", "Latency"])
        // One provider switch, then a row per model slot, then the folded Advanced knobs.
        let rows = SettingsSection.models.rows.map(\.title)
        expectEqual(Array(rows.prefix(7)), [
            "Runs on", "Fast", "Think", "Sees the screen", "Backup", "Quick questions", "Quick questions model",
        ])
        expectEqual(SettingsSection.models.rows.first?.subtitle, "On this Mac uses Ollama. Cloud asks you first.")
        expectEqual(SettingsSection.modelsAndSafety, .models)
    }

    test("a change sends settings.set with the dotted key and a typed value") {
        var sent: [ShellMsg] = []
        let model = SettingsModel(values: ["bar.mark_ttl_ms": .int(4000)]) { sent.append($0) }
        model.set(.markTtl, .int(2000))
        model.set(.sensitiveApps, .array([.string("com.example.bank")]))
        model.set(.speakConfirms, .bool(true))
        model.set(.pickerEndpoint, .string("http://localhost:8080/v1/systemone"))
        expectEqual(sent, [
            .settingsSet(key: "bar.mark_ttl_ms", value: .int(2000)),
            .settingsSet(key: "safety.sensitive_apps", value: .array([.string("com.example.bank")])),
            .settingsSet(key: "general.speak_confirms", value: .bool(true)),
            .settingsSet(key: "models.picker_endpoint", value: .string("http://localhost:8080/v1/systemone")),
        ])
        expectEqual(model.values["bar.mark_ttl_ms"], .int(2000))  // shown right away
        model.set(.markTtl, .int(2000))
        expectEqual(sent.count, 4)  // no change, nothing sent
    }

    // Cover mixed setups where only one role uses a local Kev server.
    test("Kev setup works in cloud mode and leaves custom servers alone") {
        // Simulate a cloud user who still relies on Kev for Always listening.
        var settings: [String: JSONValue] = [
            // Allow cloud requests for other tasks.
            "privacy.local_only": .bool(false),
            // Use the server address managed by the bundled installer.
            "models.quick_endpoint": .string("http://127.0.0.1:8080/v1/systemone"),
            // Start with the smaller supported model.
            "models.quick_model": .string("jaredpalmer/kev-0.8b"),
        ]
        expectEqual(KevModel.selected(settings), "jaredpalmer/kev-0.8b")
        // A custom server must remain under the user's control.
        settings["models.quick_endpoint"] = .string("http://localhost:8090/v1/systemone")
        expectEqual(KevModel.selected(settings), nil)
        // The picker can still use local Kev independently.
        settings["models.picker_endpoint"] = .string("http://127.0.0.1:8080/v1/systemone")
        // Give the picker a distinct model so the test detects the wrong choice.
        settings["models.picker_model"] = .string("jaredpalmer/kev-4b")
        expectEqual(KevModel.selected(settings), "jaredpalmer/kev-4b")
    }

    // A running server alone cannot prove the requested model is ready.
    test("Kev must report the selected model before it is ready") {
        // Simulate the shared alias pointing to the smaller model.
        let data = Data(#"{"models":[{"name":"kev-latest","run":"jaredpalmer/kev-0.8b"}]}"#.utf8)
        expect(KevModel.serving("jaredpalmer/kev-0.8b", data: data), "matching Kev")
        expect(!KevModel.serving("jaredpalmer/kev-4b", data: data), "wrong model")
        expect(!KevModel.serving("jaredpalmer/kev-0.8b", data: Data()), "no response")
    }

    // Kev holds about 1.5 GB, and only Always listening asks it anything.
    test("Kev runs only while Always listening is on, and never downloads by itself") {
        MainActor.assumeIsolated {
            // A stand-in script and server: a file says whether Kev runs, another records each call.
            let dir = FileManager.default.temporaryDirectory.appendingPathComponent("kev-\(UUID().uuidString)")
            try! FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: dir) }
            let (log, up, script) = (dir.appendingPathComponent("calls"), dir.appendingPathComponent("up"), dir.appendingPathComponent("kev.sh"))
            try! """
            if [ "$1" = stop ]; then echo "stop $2" >> "\(log.path)"; rm -f "\(up.path)"; exit 0; fi
            echo "start $1 $KEV_MODEL offline=$HF_HUB_OFFLINE$UV_OFFLINE uv=$WINGSUIT_INSTALL_UV" >> "\(log.path)"
            [ -e "\(dir.path)/broken" ] && exit 1
            touch "\(up.path)"
            """.write(to: script, atomically: true, encoding: .utf8)
            func running() -> Bool { FileManager.default.fileExists(atPath: up.path) }
            /// The calls since the last look.
            func calls() -> [String] {
                defer { try? FileManager.default.removeItem(at: log) }
                return ((try? String(contentsOf: log, encoding: .utf8)) ?? "").split(separator: "\n").map(String.init)
            }
            // Checks and exits arrive on the main thread. Settled means nothing changes for a moment.
            func settle(_ kev: KevModel, _ phase: KevModel.Phase, line: UInt = #line) {
                let end = Date().addingTimeInterval(5)
                var calm = 0
                while calm < 10, Date() < end {
                    RunLoop.main.run(until: Date().addingTimeInterval(0.01))
                    calm = kev.phase == phase && !kev.busy ? calm + 1 : 0
                }
                expectEqual(kev.phase, phase, line: line)
            }
            func settings(_ mode: String, custom: Bool = false) -> [String: JSONValue] {
                ["general.listen_mode": .string(mode),
                 "models.quick_endpoint": .string("http://127.0.0.1:\(custom ? 8090 : 8080)/v1/systemone"),
                 "models.quick_model": .string("jaredpalmer/kev-0.8b")]
            }
            func model() -> KevModel { KevModel(look: { _, _ in running() ? .ready : .stopped }, script: { script }) }
            let start = "start 8080 jaredpalmer/kev-0.8b offline=11 uv="

            let kev = model()
            kev.configure(settings("hold"))
            settle(kev, .stopped)
            expectEqual(calls(), [], "Hold never asks Kev")
            kev.configure(settings("always"))
            settle(kev, .ready)
            expectEqual(calls(), [start], "started once, without the network")
            kev.configure(settings("tap"))
            settle(kev, .stopped)
            expectEqual(calls(), ["stop 8080"], "nothing asks it any more")

            // Changing your mind while it loads ends in the mode you chose last.
            kev.configure(settings("always"))
            while !kev.busy { RunLoop.main.run(until: Date().addingTimeInterval(0.001)) }
            kev.configure(settings("hold"))
            settle(kev, .stopped)
            expectEqual(calls(), [start, "stop 8080"])

            // One left over from before Wingsuit opened goes too.
            FileManager.default.createFile(atPath: up.path, contents: nil)
            let opened = model()
            opened.configure(settings("hold"))
            settle(opened, .stopped)
            expectEqual(calls(), ["stop 8080"])

            // A download outside Always ends with Kev on disk, not in memory.
            opened.install()
            settle(opened, .stopped)
            expectEqual(calls(), ["start 8080 jaredpalmer/kev-0.8b offline= uv=1", "stop 8080"])

            // Quitting and choosing another server both leave Kev unused.
            kev.configure(settings("always"))
            settle(kev, .ready)
            kev.quit()
            expectEqual(calls(), [start, "stop 8080"], "stopped before the app is gone")
            FileManager.default.createFile(atPath: up.path, contents: nil)
            kev.configure(settings("always", custom: true))
            settle(kev, .hidden)
            expectEqual(calls(), ["stop 8080"])
            kev.quit()
            expectEqual(calls(), [], "a custom server is the user's own")

            // A server the script did not start answers on. Ask once, then leave it.
            var asked = 0
            let theirs = KevModel(look: { _, _ in asked += 1; return .ready }, script: { script })
            theirs.configure(settings("hold"))
            settle(theirs, .ready)
            expectEqual(calls(), ["stop 8080"])
            expect(asked <= 3, "no loop: \(asked)")

            // A missing Kev waits for the user's click on Download.
            let missing = KevModel(look: { _, _ in .missing }, script: { script })
            missing.configure(settings("always"))
            settle(missing, .missing)
            expectEqual(calls(), [])

            // A start that fails leaves the Start button, which may use the network.
            FileManager.default.createFile(atPath: dir.path + "/broken", contents: nil)
            let broken = model()
            broken.configure(settings("always"))
            while !broken.busy { RunLoop.main.run(until: Date().addingTimeInterval(0.001)) }
            settle(broken, .stopped)
            expectEqual(calls(), [start], "one try, no loop")
        }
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
        let question = PanelReadout(BarState(kind: .waiting, text: "Which column?", detail: "1 or 2"))
        let result = PanelReadout(BarState(kind: .waiting, text: "The total is 42."))
        expectEqual(PanelText.headerStatus(nil, agents: 0, readout: question), "· waiting")
        expectEqual(PanelText.headerStatus(nil, agents: 0, readout: result), "· ready")
        expectEqual(PanelText.headerStatus(nil, agents: 2, readout: question), "· 2 agents")
        expectEqual(PanelText.headerStatus("· reconnecting", agents: 0, readout: question), "· reconnecting")
    }

    test("bar feedback distinguishes a declarative question, a refusal and a quoted answer without cards") {
        let prompt = BarState(kind: .waiting, text: "Please name one calendar.", feedback: .question)
        guard let ask = PanelReadout(prompt, idle: true) else { return expect(false, "missing prompt") }
        expectEqual(PanelText.headerStatus(nil, agents: 0, readout: ask), "· waiting")
        expectEqual(ask.receipt, nil)
        expectEqual(PanelActions.dismissQuestion(ask, current: ask, panel: nil, tNs: 42), .userDismiss(tNs: 42))
        expectEqual(PanelReadout(prompt, idle: false)?.canDismissQuestion, false)
        let failure = PanelReadout(BarState(kind: .waiting, text: "Access was refused.", feedback: .problem), idle: true)
        expectEqual(PanelText.headerStatus(nil, agents: 0, readout: failure), "· needs attention")
        expectEqual(failure?.receipt?.copyLabel(copied: false), "Copy details")
        expectEqual(failure?.canDismissQuestion, false)
        let answer = PanelReadout(BarState(kind: .waiting, text: "What happens next?", feedback: .answer), idle: true)
        expectEqual(PanelText.headerStatus(nil, agents: 0, readout: answer), "· ready")
        expectEqual(answer?.receipt?.copyLabel(copied: false), "Copy result")
        expectEqual(answer?.canDismissQuestion, false)
        let legacy = PanelReadout(BarState(kind: .waiting, text: "Which day?"), idle: true)
        expectEqual(legacy?.canDismissQuestion, true)
    }

    test("bar feedback survives a quick rest without defeating countdowns or user decisions") {
        let idle = BarState(kind: .idle, text: "")
        for feedback in BarFeedback.allCases {
            var s = UIState()
            let dot = AgentDot(agent: "B", state: feedback == .problem ? .failed : .waiting)
            let prompt = BarState(kind: .waiting, text: "Please choose a day.", agents: [dot], feedback: feedback)
            reduce(&s, .hello(protocol: 1, coreVersion: "test"), nowNs: 1)
            reduce(&s, .bar(prompt), nowNs: 2)
            reduce(&s, .bar(idle), nowNs: 3)
            expectEqual(s.displayBar(nowNs: 4), prompt)
            let review = BarState(kind: .confirm, text: "Review",
                                  agents: [AgentDot(agent: "B", state: .confirm)], button: .stop, countdownMs: 4700)
            reduce(&s, .bar(review), nowNs: 5)
            expectEqual(s.displayBar(nowNs: 6), review)
            expectEqual(barCountdown(s), Countdown(totalMs: 4700, startNs: 5))
            expectEqual(PanelReadout(review, idle: true)?.canDismissQuestion, false)
            expectEqual(PanelReadout(review, idle: true)?.receipt, nil)
        }
        for guarded in [BarState(kind: .waiting, text: "Decide.", button: .stop, feedback: .question),
                        BarState(kind: .waiting, text: "Decide.", countdownMs: 4000, feedback: .question),
                        BarState(kind: .waiting, text: "Decide.", borrowId: 55, feedback: .question)] {
            expectEqual(PanelReadout(guarded, idle: true)?.canDismissQuestion, false)
        }
    }

    test("the expanded and compact pill agree on failures and give actionable context") {
        let reason = BarState(kind: .waiting, text: "I couldn’t finish that edit.")
        let issue = PanelReadout(reason, tone: .problem)
        expectEqual(PanelText.headerStatus(nil, agents: 0, readout: issue), "· needs attention")
        expectEqual(PanelText.headerStatus("· reconnecting", agents: 0, readout: issue), "· reconnecting")
        expectEqual(PanelText.prompt(active: false, readout: issue), "Try another approach…")
        let blocked = BarState(kind: .waiting, text: "Blocked: an approval is required.")
        expectEqual(PillTone.of(blocked, failedAgents: []), .problem)
        expectEqual(PanelReadout(blocked)?.problem, true)
        expectEqual(PanelText.prompt(active: false, readout: nil), "Ask Wingsuit…")
        expectEqual(PanelText.prompt(active: true, readout: nil), "Add another task…")
        let reply = PanelReadout(BarState(kind: .waiting, text: "Which file?"))
        expectEqual(PanelText.prompt(active: true, readout: reply), "Type your reply…")
    }

    test("the Ask field says typed text changes the running task when it will") {
        expectEqual(PanelText.prompt(active: true, readout: nil, changesTask: true), "Change this task…")
        expectEqual(PanelText.prompt(active: true, readout: nil, changesTask: false), "Add another task…")
        // A reply to a question still answers it first.
        let reply = PanelReadout(BarState(kind: .waiting, text: "Which file?"))
        expectEqual(PanelText.prompt(active: true, readout: reply, changesTask: true), "Type your reply…")
    }

    test("the goal stays on one line with steps shown or hidden and never takes over the pill") {
        var card = AgentCard(agent: "A", app: "", win: nil, title: "", state: .working,
                             steps: [StepLine(text: "Planning the next step", status: .active)], question: nil)
        let panel = { PanelState(youSaid: "", agents: [card], footer: "") }
        let readout = PanelReadout(BarState(kind: .thinking, text: "Planning"))
        MainActor.assumeIsolated {
            for expanded in [true, false] {
                let size = { renderedSize(PanelView(panel: panel(), readout: readout, showActivity: expanded)) }
                card.goal = nil
                let before = size()
                card.goal = "Update a note"
                let withGoal = size()
                expect(withGoal.height > before.height, "the goal has its own line")
                card.goal = String(repeating: "Update a note\n", count: 30)
                expectEqual(size(), withGoal)
            }
        }
        var ui = UIState()
        reduce(&ui, .hello(protocol: 1, coreVersion: "test"), nowNs: 1)
        reduce(&ui, .panel(panel()), nowNs: 2)
        expectEqual(ui.activityBar.text, "Planning the next step")
        for state in AgentState.allCases {
            card.state = state
            expectEqual(PanelText.goal(card) != nil, state.canStop)
        }
        card.state = .working
        card.goal = "  \n"
        expectEqual(PanelText.goal(card), nil)
    }

    test("duplicate panel summaries fold while warnings and requested details remain readable") {
        let panel = samplePanel()
        let summary = BarState(kind: .agents, text: "Two tasks", button: .stop)
        expectEqual(PanelReadout(summary, projectsCards: true)?.duplicates(panel), true)
        expectEqual(PanelReadout(summary, projectsCards: true)?.duplicates(nil), false)
        expectEqual(PanelReadout(summary, tone: .problem, projectsCards: true)?.duplicates(panel), false)
        let details = BarState(kind: .waiting, text: "Which window?", detail: "1. Work")
        expectEqual(PanelReadout(details, projectsCards: true)?.duplicates(panel), false)
    }

    test("elapsed time includes overlapping work without wrapping on clock skew") {
        expectEqual(PanelText.elapsed(since: 1, now: 0), "0:00")
        expectEqual(PanelText.elapsed(since: 0, now: 89_000_000_000), "1:29")
        expectEqual(PanelText.elapsed(since: 0, now: 3_732_000_000_000), "1:02:12")
        var ui = UIState()
        reduce(&ui, .bar(BarState(kind: .thinking, text: "Planning")), nowNs: 4)
        reduce(&ui, .panel(samplePanel()), nowNs: 8)
        reduce(&ui, .bar(BarState(kind: .idle, text: "")), nowNs: 14)
        expectEqual(ui.workStartedNs, 4)
        reduce(&ui, .panel(PanelState(youSaid: "", agents: [], footer: "")), nowNs: 17)
        expectEqual(ui.workStartedNs, nil)
        reduce(&ui, .bar(BarState(kind: .acting, text: "Checking")), nowNs: 21)
        expectEqual(ui.workStartedNs, 21)
        disconnected(&ui)
        expectEqual(ui.workStartedNs, nil)
    }

    test("long messages give readers more time but never restore a control") {
        expectEqual(PillNote.readingNs("Saved"), PillNote.showNs)
        expectEqual(PillNote.readingNs(String(repeating: "q", count: 108)), 6_000_000_000)
        expectEqual(PillNote.readingNs(String(repeating: "q", count: 2000)), 12_000_000_000)
        var note = PillNote()
        let dot = AgentDot(agent: "A", state: .waiting)
        let report = BarState(kind: .waiting, text: String(repeating: "Q", count: 140), agents: [dot])
        let idle = BarState(kind: .idle, text: "")
        note.barChanged(from: idle, to: report, nowNs: 0, quietMarks: true, failedAgents: [])
        note.barChanged(from: report, to: idle, nowNs: 1, quietMarks: true, failedAgents: [])
        expectEqual(note.shown(idle, nowNs: 6_000_000_000).text, report.text)
        expectEqual(note.shown(idle, nowNs: 6_000_000_000).button, nil)
        note.barChanged(from: idle, to: BarState(kind: .listening, text: "new"),
                        nowNs: 7_000_000_000, quietMarks: true, failedAgents: [])
        expectEqual(note.shown(idle, nowNs: 7_000_000_001), idle)
    }

    test("the panel keeps a result while it is being read, never a stale decision") {
        let result = PanelReadout(BarState(kind: .waiting, text: "The quote is ready.", detail: "Delivery tomorrow."))
        expectEqual(result?.receiptText, "The quote is ready.\nDelivery tomorrow.")
        expectEqual(PanelReadout.displayed(nil, previous: result, restingOpen: true), result)
        expectEqual(PanelReadout.displayed(nil, previous: result, restingOpen: false), nil)
        for bar in [
            BarState(kind: .waiting, text: "Which file?"),
            BarState(kind: .waiting, text: "Pick one", button: .stop),
            BarState(kind: .confirm, text: "Saving"),
            BarState(kind: .paused, text: "Waiting"),
            BarState(kind: .acting, text: "Editing"),
            BarState(kind: .listening, text: "Not a receipt"),
        ] {
            let transient = PanelReadout(bar)
            expectEqual(transient?.receiptText, nil)
            expectEqual(PanelReadout.displayed(nil, previous: transient, restingOpen: true), nil)
            if transient != nil {
                expectEqual(PanelReadout.displayed(transient, previous: result, restingOpen: true), transient)
            }
        }
    }

    test("an undelivered draft stays intact and is never replayed automatically") {
        var calls = [ShellMsg]()
        let draft = "  Read both notes.  "
        let retained = PanelActions.submit(draft, tNs: 8) { calls.append($0); return false }
        expectEqual(retained, draft)
        expectEqual(calls, [.userTask(text: "Read both notes.", tNs: 8)])
        expectEqual(PanelActions.submit(retained, tNs: 9) { calls.append($0); return true }, "")
        expectEqual(calls.count, 2)
        expectEqual(PanelActions.submit(" ", tNs: 10) { calls.append($0); return true }, " ")
        expectEqual(calls.count, 2)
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

    test("Pause is offered only for an agent at work") {
        var card = samplePanel().agents[0]
        card.seat = 4
        // Every other state is still already, waits for the user or is over.
        for state in AgentState.allCases {
            card.state = state
            expectEqual(PanelActions.pause(card), state == .working ? .uiPause(agent: "A", seat: 4) : nil)
        }
        // An agent that has not started has nothing to pause.
        card.state = .working
        card.seat = nil
        expectEqual(PanelActions.pause(card), nil)
    }

    test("Resume targets one held agent and cannot grant a foreground request") {
        var card = samplePanel().agents[0]
        for state in AgentState.allCases {
            card.state = state
            let expected: ShellMsg? = state == .paused ? .uiResume(agent: "A", pausedOnly: true) : nil
            expectEqual(PanelActions.resume(card), expected)
        }
        card.state = .paused
        let ask = BarState(kind: .paused, text: "Mail", agents: [AgentDot(agent: "A", state: .paused)],
                           button: .resume, borrowId: 64)
        expectEqual(PanelActions.resume(card, readout: PanelReadout(ask)), nil, "the panel cannot grant access")
        card.agent = "B"
        expectEqual(PanelActions.resume(card, readout: PanelReadout(ask)), .uiResume(agent: "B", pausedOnly: true))
    }

    test("an empty activity card still says what the agent needs, without inventing a deadline") {
        var card = AgentCard(agent: "B", app: "Notes", win: nil, title: "", state: .working,
                             steps: [], question: nil)
        for (state, label) in [(AgentState.working, "Working"), (.waiting, "Waiting for you"),
                               (.paused, "Paused"), (.confirm, "Confirming"), (.done, "Finished"),
                               (.failed, "Couldn’t finish")] {
            card.state = state
            expectEqual(PanelText.stateLine(card), label)
        }
        card.state = .working
        card.steps = [StepLine(text: "Reading", status: .active)]
        expectEqual(PanelText.stateLine(card), nil, "an active step already explains the work")
    }

    test("an old Working spinner cannot survive a question, pause, confirmation or result") {
        MainActor.assumeIsolated {
            var card = AgentCard(agent: "A", app: "Safari", win: nil, title: "", state: .waiting,
                                 steps: [StepLine(text: "Opening", status: .done)], question: nil)
            for state in [AgentState.waiting, .paused, .confirm, .failed, .done] {
                card.state = state
                let clean = PanelState(youSaid: "", agents: [card], footer: "")
                var stale = clean
                stale.agents[0].steps.append(StepLine(text: "Working", status: .active))
                expectEqual(renderedSize(PanelView(panel: stale)), renderedSize(PanelView(panel: clean)),
                            "stale spinner on \(state)")
            }
        }
    }

    test("an empty line cannot hide a question or failure status") {
        var card = AgentCard(agent: "A", app: "Safari", win: nil, title: "", state: .waiting,
                             steps: [StepLine(text: " ", status: .question)], question: nil)
        expectEqual(PanelText.stateLine(card), "Waiting for you")
        card.state = .failed
        card.steps = [StepLine(text: "", status: .failed)]
        expectEqual(PanelText.stateLine(card), "Couldn’t finish")
    }

    test("panel card lines fold adjacent failures without erasing completed actions") {
        var card = PanelSamples.failedPanel.agents[0]
        let failure = StepLine(text: "Couldn’t finish this step", status: .failed)
        let action = StepLine(text: "Scrolled down", status: .done)
        card.steps = [failure, failure, action, action, failure, failure]
        expectEqual(PanelText.steps(card), [failure, action, action, failure])
        let lines = PanelText.lines(card, visible: PanelSamples.issue, onlyCard: true)
        expectEqual(lines.steps, [failure, action, action])
        expectEqual(lines.state, nil)
        expect(lines.compactFailure, "the matching explanation leaves a compact failure status")
        expectEqual(PanelSamples.issue?.receipt?.copyLabel(copied: false), "Copy details")
        let withoutMessage = PanelText.lines(card, visible: nil, onlyCard: true)
        expectEqual(withoutMessage.steps, [failure, action, action, failure])
        expectEqual(withoutMessage.compactFailure, false)
    }

    test("panel card lines keep useful failure details and respect agent identity") {
        var card = PanelSamples.failedPanel.agents[0]
        let explicit = StepLine(text: "Couldn’t verify the edit", status: .failed)
        let generic = StepLine(text: "Couldn’t finish this step", status: .failed)
        card.steps = [generic, explicit, explicit]
        let lines = PanelText.lines(card, visible: PanelSamples.issue, onlyCard: false)
        expectEqual(lines.steps, [explicit])
        expectEqual(lines.compactFailure, false)
        let reason = PanelReadout(BarState(kind: .waiting, text: "Blocked: no permission.", detail: explicit.text))
        expectEqual(PanelText.lines(card, visible: reason, onlyCard: true).steps, [])
        expectEqual(PanelText.lines(card, visible: reason, onlyCard: false).steps, [generic, explicit])
        card.agent = "R"
        expectEqual(PanelText.lines(card, visible: PanelSamples.issue, onlyCard: true).steps, [generic, explicit])
        let unrelated = PanelReadout(BarState(kind: .waiting, text: "Saved."))
        expectEqual(PanelText.lines(card, visible: unrelated, onlyCard: true).steps, [generic, explicit])
        card.steps = []
        expectEqual(PanelText.lines(card, visible: nil, onlyCard: true).state, "Couldn’t finish")
    }

    test("panel card lines show a question once and retain its answer controls") {
        var card = samplePanel().agents[1]
        let message = PanelReadout(BarState(kind: .waiting, text: "Which column should I update?",
                                             detail: "Choose one", agents: [AgentDot(agent: "B", state: .waiting)]))
        let lines = PanelText.lines(card, visible: message, onlyCard: false)
        expectEqual(lines.question, nil)
        expectEqual(PanelActions.answer(card, option: 1), .uiAnswer(agent: "B", question: 3, choice: 2))
        expectEqual(PanelText.lines(card, visible: nil, onlyCard: false).question, card.question?.text)
        card.question = nil
        card.steps = [StepLine(text: "Waiting for you", status: .question)]
        expectEqual(PanelText.lines(card, visible: message, onlyCard: false).steps, [])
        expectEqual(PanelText.lines(card, visible: nil, onlyCard: false).steps, card.steps)
        expectEqual(PanelSamples.idleReply?.canDismissQuestion, true)
        expectEqual(PanelSamples.idleReply?.receipt, nil)
    }

    test("the current question replaces the generic step and old answers retire with it") {
        var card = samplePanel().agents[1]
        let history = StepLine(text: "Opening", status: .done)
        card.steps = [history, StepLine(text: "Working", status: .active),
                      StepLine(text: "Waiting for you", status: .question)]
        expectEqual(PanelText.steps(card), [history], "the real question is shown separately")
        expectEqual(PanelText.stateLine(card), nil)
        card.state = .failed
        expectEqual(PanelActions.answer(card, option: 0), nil)
        expectEqual(PanelText.steps(card), [history])
        card.state = .working
        card.steps = [history, StepLine(text: "Confirming", status: .countdown)]
        expectEqual(PanelText.steps(card), [history])
        card.state = .confirm
        expectEqual(PanelText.steps(card), card.steps)
    }

    test("a failed Jump stays in the matching agent card alongside the current question") {
        MainActor.assumeIsolated {
            let panel = PanelSamples.panel
            let message = PanelReadout(BarState(kind: .waiting, text: "Which one?"))
            let before = renderedSize(PanelView(panel: panel, readout: message))
            let failed = renderedSize(PanelView(panel: panel, readout: message, jumpProblem: panel.agents[1].win))
            let stale = renderedSize(PanelView(panel: panel, readout: message,
                                               jumpProblem: WindowRef(pid: 12, windowId: 8)))
            expect(failed.height > before.height, "the failure gets its own line")
            expectEqual(stale, before, "a previous window's problem cannot cover new activity")
        }
    }

    test("an expanded pill shows questions, hints and results in full without transcribing a live mic") {
        let question = String(repeating: "Which window should I use? ", count: 8)
        let hint = "1. Revenue estimates\n2. Projected costs"
        let waiting = BarState(kind: .waiting, text: question, detail: hint)
        let message = PanelReadout(waiting)
        expectEqual(message?.text, question)
        expectEqual(message?.detail, hint)
        expectEqual(PanelReadout(BarState(kind: .listening, text: "private transcript")), nil)
        expectEqual(PanelReadout(BarState(kind: .idle, text: "")), nil)
        MainActor.assumeIsolated {
            let expanded = renderedSize(PanelView(panel: nil, readout: message))
            let empty = renderedSize(PanelView(panel: nil))
            expect(expanded.height > empty.height + 40, "the reply wraps")
            let compact = renderedSize(PanelView(panel: nil, maxHeight: 260, readout: message))
            expect(compact.height <= 260, "the input stays on screen")
        }
    }

    test("the panel tells the core the user is about to ask, so it can warm the picker") {
        expectEqual(PanelActions.opened(tNs: 4), .uiIntent(kind: .panelOpen, tNs: 4))
        expectEqual(PanelActions.dismissed(tNs: 5), .userDismiss(tNs: 5))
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

    test("jump refuses conflicting titles and ambiguous overlapping windows") {
        let frame = CGRect(x: 100, y: 100, width: 800, height: 600)
        let target = WindowMatch.Info(title: "Mail", frame: frame)
        let wrong = WindowMatch.Info(title: "Inbox", frame: frame)
        let blank = WindowMatch.Info(title: "", frame: frame)
        expectEqual(WindowMatch.best(target, in: [wrong]), nil, "the same frame is not enough")
        expectEqual(WindowMatch.best(target, in: [target, target]), nil)
        expectEqual(WindowMatch.best(blank, in: [wrong, target]), nil)
    }

    test("Jump checks the owning process and exact window number before considering titles") {
        let frame = CGRect(x: 100, y: 100, width: 800, height: 600)
        let target = WindowMatch.Info(title: "Mail", frame: frame, windowId: 7)
        let twin = WindowMatch.Info(title: "Mail", frame: frame, windowId: 8)
        let info: [String: Any] = [kCGWindowNumber as String: 7, kCGWindowOwnerPID as String: 12,
                                   kCGWindowLayer as String: 0, kCGWindowName as String: "Mail",
                                   kCGWindowBounds as String: frame.dictionaryRepresentation]
        expectEqual(WindowJump.serverInfo(info, for: WindowRef(pid: 12, windowId: 7)), target)
        expectEqual(WindowJump.serverInfo(info, for: WindowRef(pid: 13, windowId: 7)), nil)
        expectEqual(WindowJump.serverInfo(info, for: WindowRef(pid: 12, windowId: 8)), nil)
        expectEqual(WindowMatch.best(target, in: [twin]), nil)
        expectEqual(WindowMatch.best(target, in: [twin, target]), 1)
        expectEqual(WindowMatch.best(target, in: [target, target]), nil)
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
        expectEqual(ConsentCopy.useClaude, "Use cloud")
        expectEqual(ConsentCopy.stayLocal, "Stay local")
        expectEqual(ConsentCopy.text, "Use cloud models? Wingsuit sends your request, window text and, when needed, a picture of the window to your provider. If a model fails, Wingsuit may send the same data through any connected account. Apps on your Never look at list are never sent.")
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
        // The Models page from the Claude side, and with the consent prompt open.
        expect(names.contains("settings-models-claude"), "settings-models-claude: \(names)")
        expect(names.contains("settings-models-consent"), "settings-models-consent: \(names)")
        // The panel sample's footer is one the core sends (wingsuit-pilot status.rs), not jargon.
        expectEqual(PanelSamples.panel.footer, "1 request queued")
        // And with Advanced opened, since the page shows it folded.
        expect(names.contains("settings-models-advanced"), "settings-models-advanced: \(names)")
    }
}

/// Pasting a key into Settings relies on the main menu's Paste item.
func editMenuTests() {
    test("the app has an Edit menu, so ⌘V pastes, ⌘C copies, ⌘A selects all in every field") {
        MainActor.assumeIsolated {
            let menu = EditMenu.make()
            let edit = menu.items.compactMap(\.submenu).first { $0.title == "Edit" }
            guard let edit else { return expect(false, "an Edit menu: \(menu.items.map(\.title))") }
            func item(_ action: String) -> NSMenuItem? { edit.items.first { $0.action == NSSelectorFromString(action) } }
            expectEqual(item("paste:")?.keyEquivalent, "v")
            expectEqual(item("copy:")?.keyEquivalent, "c")
            expectEqual(item("cut:")?.keyEquivalent, "x")
            expectEqual(item("selectAll:")?.keyEquivalent, "a")
            expectEqual(item("undo:")?.keyEquivalent, "z")
            expectEqual(item("redo:")?.keyEquivalent, "z")
            expectEqual(item("redo:")?.keyEquivalentModifierMask, [.command, .shift])
            // Sent to whatever field has the keyboard.
            expect(edit.items.allSatisfy { $0.isSeparatorItem || $0.target == nil }, "first responder")
        }
    }
}
