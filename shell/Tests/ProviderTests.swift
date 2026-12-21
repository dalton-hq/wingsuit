import Foundation

// The provider switch on Settings › Models and safety (docs/superpowers/specs/2026-12-17-provider-switch-design.md):
// one switch picks where the LLM jobs run, each job row offers that provider's models, a status line
// says whether it works, and an inline prompt asks for consent before Claude.

private let holo = "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M"
private let qwen = OllamaModel(name: "qwen3.5:9b", vision: false)
private let holoModel = OllamaModel(name: holo, vision: true)

private func report(id: UInt64 = 1, claude: ClaudeState = .ready, running: Bool = true,
                    models: [OllamaModel] = [qwen, holoModel]) -> ModelsReport {
    ModelsReport(id: id, claude: claude, ollamaRunning: running, ollamaModels: models)
}

private func saved(localOnly: Bool, consent: Bool) -> [String: JSONValue] {
    ["privacy.local_only": .bool(localOnly), "privacy.cloud_consent": .bool(consent),
     "models.ollama_url": .string("http://127.0.0.1:11434"), "safety.countdown_ms": .int(3000)]
}

private func state(_ settings: [String: JSONValue], _ models: ModelsReport? = nil,
                   connected: Bool = true) -> UIState {
    var s = UIState()
    s.settings = settings
    s.models = models
    s.connected = connected
    return s
}

private func labels(_ options: [SettingsOption]) -> [String] { options.map(\.label) }
private func ids(_ options: [SettingsOption]) -> [String] { options.compactMap(\.value.stringValue) }

/// A settings model that records what it sends.
private final class Recorder {
    var sent: [ShellMsg] = []
    lazy var model = SettingsModel(values: [:]) { [unowned self] in self.sent.append($0) }

    init(_ values: [String: JSONValue], report: ModelsReport? = nil, visible: Bool = false) {
        model.values = values
        model.report = report
        model.visible = visible
    }

    /// What was sent since the last call.
    func take() -> [ShellMsg] {
        defer { sent = [] }
        return sent
    }
}

private func localOnly(_ on: Bool) -> ShellMsg { .settingsSet(key: "privacy.local_only", value: .bool(on)) }
/// On this Mac withdraws consent: the core turns local only on and keeps nothing pointed off the Mac.
private let withdraw = ShellMsg.uiConsent(cloud: false)

func providerTests() {
    test("provider: the switch shows the saved local-only setting") {
        expectEqual(Provider.current([:]), .local)
        expectEqual(Provider.current(saved(localOnly: true, consent: true)), .local)
        expectEqual(Provider.current(saved(localOnly: false, consent: true)), .claude)
    }

    test("provider: the same four slots on this Mac and in the cloud") {
        expectEqual(ModelSlot.allCases.map(\.title), ["Fast", "Think", "Sees the screen", "Backup"])
        expectEqual(ModelSlot.allCases.map { $0.control(.claude) }, [.llmPlan, .llmReason, .llmDeep, nil])
        expectEqual(ModelSlot.allCases.map { $0.control(.local) }, [.localPlan, .localReason, .localDeep, nil])
        expectEqual(settingsKey(for: .localReason), "models.local_reason")
        // The backup only stands in for cloud models (wingsuit-llm's router).
        expectEqual(ModelSlot.think.localNote, nil)
        expectEqual(ModelSlot.backup.localNote, "Only used with cloud models")
        expectEqual(ModelSlot.allCases.filter { $0.localNote != nil }, [.backup])
    }

    test("provider: the Claude models are Claude ids, Opus Fast marked for its pricing") {
        expectEqual(ModelCatalog.claude.map(\.id),
                    ["claude-haiku-5-5", "claude-sonnet-5-5", "claude-opus-5-5", "claude-opus-5-5:fast",
                     "claude-fable-5-2"])
        expectEqual(ModelCatalog.claude[3].detail, "Claude · smartest, quicker · premium pricing")
    }

    test("provider: every local slot lists the same installed Ollama models with readable labels") {
        let tags = ["qwen3.5:4b", "qwen3.5:4b-q4_K_M", "lfm3:1.7b-q4_K_M", holo, "mystery/llama4:8b"]
        let installed = report(models: tags.map { OllamaModel(name: $0, vision: $0 == holo || $0.hasPrefix("qwen")) })
        let names = ["Qwen 3.5 4B", "Qwen 3.5 4B · Q4_K_M", "LFM3 1.7B · Q4_K_M", "Holo 3.1 9B · Q4_K_M", "mystery/llama4:8b"]
        // Variants of one model must never share a label.
        expectEqual(Set(names).count, names.count)
        let fast = ModelOptions.ollama(.fast, current: "qwen3.5:4b", report: installed)
        expectEqual(ids(fast), tags)
        expectEqual(labels(fast), names)
        let think = ModelOptions.ollama(.think, current: "qwen3.5:4b", report: installed)
        expectEqual(ids(think), [""] + tags)
        expectEqual(labels(think), ["Same as Fast"] + names)
        let see = ModelOptions.ollama(.see, current: holo, report: installed)
        expectEqual(ids(see), tags)
        expectEqual(labels(see), ["Qwen 3.5 4B · sees the screen", "Qwen 3.5 4B · Q4_K_M · sees the screen", "LFM3 1.7B · Q4_K_M · text only",
                                  "Holo 3.1 9B · Q4_K_M · sees the screen", "mystery/llama4:8b · text only"])
        // A saved model that isn't installed stays first, marked, with its raw value.
        let missing = ModelOptions.ollama(.fast, current: "qwen3.5:9b", report: installed)
        expectEqual(ids(missing), ["qwen3.5:9b"] + tags)
        expectEqual(labels(missing).first, "Qwen 3.5 9B · not installed")
        expectEqual(labels(ModelOptions.ollama(.fast, current: "custom:1b", report: installed)).first, "custom:1b · not installed")
        // With nothing known: only the saved model, never made-up defaults.
        expectEqual(ids(ModelOptions.ollama(.fast, current: "llama4", report: nil)), ["llama4"])
        expectEqual(ids(ModelOptions.ollama(.fast, current: "", report: nil)), [])
        let down = report(running: false, models: [])
        expectEqual(labels(ModelOptions.ollama(.see, current: holo, report: down)), ["Holo 3.1 9B · Q4_K_M"])
        expectEqual(ModelOptions.other, "Other…")
        // Unknown tags keep the full name so the user sees what Ollama has.
        expectEqual(ModelOptions.label("hf.co/a/b/c:Q8_0"), "hf.co/a/b/c:Q8_0")
        expectEqual(ModelOptions.label("qwen3.5:9b"), "Qwen 3.5 9B")
    }

    test("provider: local Think offers Same as Fast first, then installed models with memory") {
        let fits = ModelMemory(estimateMib: 6144, limitMib: 12288, fits: true)
        let big = ModelMemory(estimateMib: 20480, limitMib: 12288, fits: false)
        let r = report(models: [OllamaModel(name: "qwen3.5:9b", vision: false, memory: fits),
                                OllamaModel(name: "qwen3.5:27b", vision: false, memory: big)])
        let think = ModelOptions.ollama(.think, current: "", report: r)
        expectEqual(think.first, ModelOptions.sameAsFast)
        expectEqual(think.first?.value, .string(""))
        expectEqual(labels(think), ["Same as Fast", "Qwen 3.5 9B", "qwen3.5:27b · too large"])
        // Fast and Sees the screen never offer it.
        expect(!ModelOptions.ollama(.fast, current: "", report: r).contains(ModelOptions.sameAsFast), "Fast has no follow item")
        expect(!ModelOptions.ollama(.see, current: "", report: r).contains(ModelOptions.sameAsFast), "Sees has no follow item")
        // With nothing known it still comes first.
        expectEqual(ids(ModelOptions.ollama(.think, current: "", report: nil)), [""])
        expectEqual(ModelPicker.menu(think, editing: false).last?.value, .null)
        expectEqual(SettingsOptions.label(for: .string(""), in: think), "Same as Fast")

        var settings = saved(localOnly: true, consent: false)
        settings["models.local_plan"] = .string("qwen3.5:9b")
        settings["models.local_deep"] = .string("qwen3.5:9b")
        settings["models.local_reason"] = .string("")
        let row = SettingsSection.models.rows.first { $0.slot == .think }
        // Following Fast: no memory line or pull hint of its own, and the status line stays green.
        expectEqual(row?.memory(settings, report: r), nil)
        expectEqual(row?.hint(settings, report: r), nil)
        expect(!ModelJobs.models(settings, provider: .local).contains { $0.0 == .think }, "an empty Think is checked as Fast")
        let recorder = Recorder(settings, report: r)
        expectEqual(recorder.model.statusLine.tone, .ok)
        // Picking its own model shows its memory and checks it.
        recorder.model.pick(.localReason, .string("qwen3.5:27b"))
        expectEqual(recorder.take(), [.settingsSet(key: "models.local_reason", value: .string("qwen3.5:27b"))])
        expectEqual(row?.memory(recorder.model.values, report: r)?.tone, .warn)
        expectEqual(recorder.model.statusLine.text, "Choose a smaller model for Think to stay within Wingsuit’s memory limit.")
        recorder.model.pick(.localReason, .string("missing:1b"))
        _ = recorder.take()
        expectEqual(row?.hint(recorder.model.values, report: r), "Run ollama pull missing:1b")
        expectEqual(recorder.model.statusLine.text, "Install or select a local model for Think.")
        // Same as Fast saves the empty string, not "Other…".
        recorder.model.pick(.localReason, .string(""))
        expectEqual(recorder.take(), [.settingsSet(key: "models.local_reason", value: .string(""))])
        expectEqual(recorder.model.editing, nil)
        expectEqual(recorder.model.statusLine.tone, .ok)
        // The cloud Think is unchanged.
        settings["privacy.local_only"] = .bool(false)
        expectEqual(row?.visible(settings), [.llmReason])
        expectEqual(row?.memory(settings, report: r), nil)
    }

    test("provider: a bare saved name matches its latest tag") {
        let latest = report(models: [OllamaModel(name: "llama4:latest", vision: false)])
        expect(ModelOptions.installed("llama4", in: latest), "llama4 is llama4:latest")
        expect(!ModelOptions.installed("llama4:8b", in: latest), "a tagged name matches only itself")
        expect(!ModelOptions.installed("llama4", in: nil), "nothing is installed while nothing is known")
        expectEqual(ModelOptions.pullHint("llama4", report: latest), nil)
        expectEqual(labels(ModelOptions.ollama(.fast, current: "llama4", report: latest)), ["llama4:latest"])
        expectEqual(ModelOptions.pullHint("qwen3.5:4b", report: latest), "Run ollama pull qwen3.5:4b")
        // Down or unknown: the status line speaks, not every row.
        expectEqual(ModelOptions.pullHint("qwen3.5:4b", report: report(running: false, models: [])), nil)
        expectEqual(ModelOptions.pullHint("qwen3.5:4b", report: nil), nil)
    }

    test("provider: the status line says whether the provider works") {
        func line(_ p: Provider, _ r: ModelsReport?, _ url: String = "http://127.0.0.1:11434") -> StatusLine {
            ProviderStatus.line(p, report: r, ollamaURL: url)
        }
        expectEqual(line(.local, nil), StatusLine(tone: .plain, text: "Checking Ollama…", checkAgain: false))
        expectEqual(line(.local, report()),
                    StatusLine(tone: .ok, text: "2 models installed in Ollama.", checkAgain: true))
        expectEqual(line(.local, report(models: [qwen])).text, "1 model installed in Ollama.")
        expectEqual(line(.local, report(models: [qwen, holoModel, qwen])).text,
                    "3 models installed in Ollama.")
        expectEqual(line(.local, report(models: [])),
                    StatusLine(tone: .warn, text: "Ollama has no models yet. Run ollama pull qwen3.5:4b in Terminal, then Check again.",
                               checkAgain: true))
        expectEqual(line(.local, report(running: false, models: [])),
                    StatusLine(tone: .warn, text: "Ollama isn't answering at 127.0.0.1:11434. Start it with ollama serve, or get it at ollama.com.",
                               checkAgain: true))
        expectEqual(line(.local, report(running: false, models: []), "http://localhost:9000/").text,
                    "Ollama isn't answering at localhost:9000. Start it with ollama serve, or get it at ollama.com.")
        expectEqual(line(.local, report(running: false, models: []), "not a url").text,
                    "Ollama isn't answering at not a url. Start it with ollama serve, or get it at ollama.com.")
        expectEqual(line(.claude, nil), StatusLine(tone: .plain, text: "Checking cloud accounts…", checkAgain: false))
        expectEqual(line(.claude, report(claude: .ready)), StatusLine(tone: .ok, text: "Using Claude", checkAgain: false))
        expectEqual(line(.claude, report(claude: .found)),
                    StatusLine(tone: .warn, text: "Your Claude sign-in didn't work, so everything runs on this Mac. Run ant auth login in Terminal, then Check again.",
                               checkAgain: true))
        expectEqual(line(.claude, report(claude: .signedOut)),
                    StatusLine(tone: .warn, text: "Not signed in, so everything runs on this Mac. Run ant auth login in Terminal, then Check again.",
                               checkAgain: true))
        // Apps opened from Finder never see shell variables: no line suggests one.
        for p in [Provider.local, .claude] {
            for c in ClaudeState.allCases {
                for r in [report(claude: c), report(claude: c, running: false, models: [])] {
                    expect(!line(p, r).text.contains("ANTHROPIC_API_KEY"), line(p, r).text)
                }
            }
        }
    }

    test("provider: the switch asks the core and moves only with its snapshot") {
        // Cloud → this Mac withdraws consent, so Cloud asks again next time.
        let claude = Recorder(saved(localOnly: false, consent: true))
        claude.model.choose(.local)
        expectEqual(claude.take(), [withdraw])
        expectEqual(claude.model.values, saved(localOnly: false, consent: true))
        // This Mac → Claude, with consent.
        let consented = Recorder(saved(localOnly: true, consent: true))
        consented.model.choose(.claude)
        expectEqual(consented.take(), [localOnly(false)])
        expectEqual(consented.model.values, saved(localOnly: true, consent: true))
        expectEqual(consented.model.prompt, nil)
        // This Mac → Claude, without consent: only a question to the core, and the prompt.
        let asking = Recorder(saved(localOnly: true, consent: false))
        asking.model.choose(.claude)
        expectEqual(asking.take(), [.modelsRequest(id: 1)])
        expectEqual(asking.model.prompt, .ask)
        let signedOut = Recorder(saved(localOnly: true, consent: false), report: report(claude: .signedOut))
        signedOut.model.choose(.claude)
        expectEqual(signedOut.take(), [.modelsRequest(id: 1)])
        expectEqual(signedOut.model.prompt, .signIn)
        // The provider already shown sends nothing.
        claude.model.choose(.claude)
        consented.model.choose(.local)
        expectEqual(claude.take() + consented.take(), [])
        // And picking this Mac again closes an open prompt without answering it.
        asking.model.choose(.local)
        expectEqual(asking.take(), [])
        expectEqual(asking.model.prompt, nil)
    }

    test("provider: the consent prompt follows the core's answers") {
        let r = Recorder(saved(localOnly: true, consent: false))
        r.model.choose(.claude)
        expectEqual(r.take(), [.modelsRequest(id: 1)])
        expectEqual(r.model.prompt, .ask)
        // The answer to the question arrives: no sign-in, so the prompt says how to sign in.
        r.model.update(from: state(saved(localOnly: true, consent: false), report(id: 1, claude: .signedOut)))
        expectEqual(r.model.prompt, .signIn)
        // "Check again" only asks again; a sign-in on disk turns it back into the question.
        r.model.press(.checkAgain)
        expectEqual(r.take(), [.modelsRequest(id: 2)])
        expectEqual(r.model.prompt, .signIn)
        r.model.update(from: state(saved(localOnly: true, consent: false), report(id: 2, claude: .found)))
        expectEqual(r.model.prompt, .ask)
        // "Use Claude": consent, then a question whose answer settles it.
        r.model.press(.useClaude)
        expectEqual(r.take(), [.uiConsent(cloud: true), .modelsRequest(id: 3)])
        expectEqual(r.model.prompt, .checking)
        // An older answer settles nothing.
        r.model.update(from: state(saved(localOnly: true, consent: false), report(id: 2, claude: .found)))
        expectEqual(r.model.prompt, .checking)
        // The answer to this question, with local-only still on: it didn't work.
        r.model.update(from: state(saved(localOnly: true, consent: false), report(id: 3, claude: .found)))
        expectEqual(r.model.prompt, .failed)
        // "Try again" is "Use Claude" again, and the snapshot with Claude on closes the prompt.
        r.model.press(.tryAgain)
        expectEqual(r.take(), [.uiConsent(cloud: true), .modelsRequest(id: 4)])
        expectEqual(r.model.prompt, .checking)
        r.model.update(from: state(saved(localOnly: false, consent: true), report(id: 3, claude: .found)))
        expectEqual(r.model.prompt, nil)
        // "Stay local" answers the question and closes the prompt.
        let local = Recorder(saved(localOnly: true, consent: false))
        local.model.choose(.claude)
        _ = local.take()
        local.model.press(.stayLocal)
        expectEqual(local.take(), [.uiConsent(cloud: false)])
        expectEqual(local.model.prompt, nil)
    }

    test("provider: a lost connection ends checking") {
        let r = Recorder(saved(localOnly: true, consent: false), report: report(claude: .found))
        r.model.choose(.claude)
        r.model.press(.useClaude)
        expectEqual(r.model.prompt, .checking)
        r.model.update(from: state(saved(localOnly: true, consent: false), report(claude: .found), connected: false))
        expectEqual(r.model.prompt, .away)
        // The consent had landed before the core went: back, its snapshot says Claude, and the prompt closes.
        r.model.update(from: state(saved(localOnly: false, consent: true), report(claude: .found)))
        expectEqual(r.model.prompt, nil)
    }

    test("provider: Use Claude pressed while the core is away says so at once") {
        let found = report(claude: .found)
        // The page already knows the core is away: nothing will answer, so no Checking.
        let away = Recorder(saved(localOnly: true, consent: false), report: found)
        away.model.update(from: state(saved(localOnly: true, consent: false), found, connected: false))
        away.model.choose(.claude)
        away.model.press(.useClaude)
        expectEqual(away.model.prompt, .away)
        // The core comes back: the prompt waits for the user, not for an answer to a lost question.
        away.model.update(from: state(saved(localOnly: true, consent: false), found))
        expectEqual(away.model.prompt, .away)
        // The send itself finds the core gone, and the app renders at once.
        var model: SettingsModel!
        model = SettingsModel(values: saved(localOnly: true, consent: false)) { msg in
            if case .uiConsent = msg {
                model.update(from: state(saved(localOnly: true, consent: false), found, connected: false))
            }
        }
        model.report = found
        model.choose(.claude)
        model.press(.useClaude)
        expectEqual(model.prompt, .away)
    }

    test("provider: picking this Mac while Use Claude is checking keeps this Mac") {
        let r = Recorder(saved(localOnly: true, consent: false), report: report(claude: .found))
        r.model.choose(.claude)
        r.model.press(.useClaude)
        expectEqual(r.model.prompt, .checking)
        _ = r.take()
        // The consent already sent may still turn the cloud on: withdraw it after.
        r.model.choose(.local)
        expectEqual(r.take(), [withdraw])
        expectEqual(r.model.prompt, nil)
    }

    test("provider: the page asks the core only while Models is on screen") {
        let hidden = Recorder(saved(localOnly: true, consent: false))
        hidden.model.show(.models)
        expectEqual(hidden.take(), [])
        let r = Recorder(saved(localOnly: true, consent: false), visible: true)
        r.model.show(.general)
        expectEqual(r.take(), [])
        expectEqual(r.model.section, .general)
        r.model.show(.models)
        r.model.requestModels()
        expectEqual(r.take(), [.modelsRequest(id: 1), .modelsRequest(id: 2)])
        // A snapshot that changes what the page can offer asks again; others don't.
        r.model.update(from: state(saved(localOnly: true, consent: true)))
        expectEqual(r.take(), [.modelsRequest(id: 3)])
        var countdown = saved(localOnly: true, consent: true)
        countdown["safety.countdown_ms"] = .int(5000)
        r.model.update(from: state(countdown))
        expectEqual(r.take(), [])
        var url = countdown
        url["models.ollama_url"] = .string("http://127.0.0.1:11435")
        r.model.update(from: state(url))
        expectEqual(r.take(), [.modelsRequest(id: 4)])
        var claude = url
        claude["privacy.local_only"] = .bool(false)
        r.model.update(from: state(claude))
        expectEqual(r.take(), [.modelsRequest(id: 5)])
        // Off the page, or off screen: quiet.
        r.model.show(.voice)
        r.model.update(from: state(url))
        r.model.show(.models)
        _ = r.take()
        r.model.visible = false
        r.model.update(from: state(claude))
        expectEqual(r.take(), [])
    }

    test("provider: an Ollama address typed on the page is checked once the core has it") {
        let r = Recorder(saved(localOnly: true, consent: false), visible: true)
        r.model.show(.models)
        expectEqual(r.take(), [.modelsRequest(id: 1)])
        let url = JSONValue.string("http://127.0.0.1:11435")
        r.model.set(.ollamaURL, url)
        expectEqual(r.take(), [.settingsSet(key: "models.ollama_url", value: url)])
        // The core saves it and echoes the snapshot: now ask what that address has.
        var next = saved(localOnly: true, consent: false)
        next["models.ollama_url"] = url
        r.model.update(from: state(next))
        expectEqual(r.take(), [.modelsRequest(id: 2)])
        // The same snapshot again asks nothing.
        r.model.update(from: state(next))
        expectEqual(r.take(), [])
    }

    test("provider: the page asks again when the core comes back") {
        let r = Recorder(saved(localOnly: true, consent: false), visible: true)
        r.model.show(.models)
        expectEqual(r.take(), [.modelsRequest(id: 1)])
        // The core goes away before it answers, then comes back with the same settings: ask again.
        r.model.update(from: state(saved(localOnly: true, consent: false), connected: false))
        expectEqual(r.take(), [])
        r.model.update(from: state(saved(localOnly: true, consent: false)))
        expectEqual(r.take(), [.modelsRequest(id: 2)])
        r.model.update(from: state(saved(localOnly: true, consent: false)))
        expectEqual(r.take(), [])
        // Off the page, its return asks nothing: the page asks when it comes up.
        r.model.show(.general)
        r.model.update(from: state(saved(localOnly: true, consent: false), connected: false))
        r.model.update(from: state(saved(localOnly: true, consent: false)))
        expectEqual(r.take(), [])
    }

    test("provider: an Other… field closes when the switch moves") {
        let r = Recorder(saved(localOnly: true, consent: true))
        r.model.editing = .localPlan  // "Other…" on Fast, on this Mac
        r.model.update(from: state(saved(localOnly: true, consent: true)))
        expectEqual(r.model.editing, .localPlan)
        // The row now shows Claude's menu, and flipping back must not bring back a field that takes
        // the keyboard.
        r.model.update(from: state(saved(localOnly: false, consent: true)))
        expectEqual(r.model.editing, nil)
        r.model.update(from: state(saved(localOnly: true, consent: true)))
        expectEqual(r.model.editing, nil)
    }

    test("provider: Other… saves the id without spaces, and an empty one not at all") {
        let r = Recorder(saved(localOnly: true, consent: true))
        r.model.editing = .localPlan
        r.model.setTyped(.localPlan, "  qwen3.5:4b \n")
        expectEqual(r.take(), [.settingsSet(key: settingsKey(for: .localPlan), value: .string("qwen3.5:4b"))])
        // Cleared, or only spaces: the row keeps its model.
        r.model.setTyped(.localPlan, "")
        r.model.setTyped(.localPlan, "   ")
        expectEqual(r.take(), [])
        expectEqual(r.model.value(.localPlan), .string("qwen3.5:4b"))
    }

    test("provider: a closed Other… field saves nothing, so a late save can't undo a pick") {
        let r = Recorder(saved(localOnly: true, consent: true))
        r.model.pick(.localPlan, .null)
        r.model.pick(.localPlan, .string("qwen3.5:9b"))  // from the field's menu: the field closes
        _ = r.take()
        r.model.setTyped(.localPlan, "qwen3.5:4b")  // the field's text, arriving as it goes
        expectEqual(r.take(), [])
        expectEqual(r.model.value(.localPlan), .string("qwen3.5:9b"))
    }

    test("provider: right after a flip to Claude, the old report doesn't read as a failure") {
        let r = Recorder(saved(localOnly: true, consent: false), visible: true)
        r.model.show(.models)
        // Before consent the core only sees the sign-in on disk: found.
        r.model.update(from: state(saved(localOnly: true, consent: false), report(id: 1, claude: .found)))
        r.model.choose(.claude)
        r.model.press(.useClaude)
        _ = r.take()
        // Consent lands and the switch flips. Report 1 answered for this Mac, so Claude is unknown yet.
        r.model.update(from: state(saved(localOnly: false, consent: true), report(id: 1, claude: .found)))
        expectEqual(r.model.prompt, nil)
        expectEqual(r.model.statusLine, StatusLine(tone: .plain, text: "Checking cloud accounts…", checkAgain: false))
        // A report asked before the flip that lands after it doesn't count either.
        r.model.update(from: state(saved(localOnly: false, consent: true), report(id: 2, claude: .found)))
        expectEqual(r.model.statusLine.text, "Checking cloud accounts…")
        // The answer for Claude.
        let asked = r.take()
        guard case let .modelsRequest(id)? = asked.last else { return expect(false, "asks again: \(asked)") }
        r.model.update(from: state(saved(localOnly: false, consent: true), report(id: id, claude: .ready)))
        expectEqual(r.model.statusLine, StatusLine(tone: .ok, text: "Using Claude", checkAgain: false))
        // Check again with the same settings keeps the answer up while it asks.
        r.model.press(.checkAgain)
        expectEqual(r.model.statusLine.text, "Using Claude")
    }

    test("provider: an Other… field's menu leads back: a listed model closes it, the same one saves nothing") {
        let r = Recorder(saved(localOnly: true, consent: true), visible: true)
        r.model.show(.models)
        _ = r.take()
        r.model.pick(.localPlan, .null)  // "Other…"
        expectEqual(r.model.editing, .localPlan)
        expectEqual(r.take(), [])
        // The field's menu, picking the model the row already had: back to the menu, nothing sent.
        r.model.values[settingsKey(for: .localPlan)] = .string("qwen3.5:9b")
        r.model.pick(.localPlan, .string("qwen3.5:9b"))
        expectEqual(r.model.editing, nil)
        expectEqual(r.take(), [])
        // Another listed model: saved, and the field closes.
        r.model.pick(.localPlan, .null)
        r.model.pick(.localPlan, .string("qwen3.5:4b"))
        expectEqual(r.model.editing, nil)
        expectEqual(r.take(), [.settingsSet(key: settingsKey(for: .localPlan), value: .string("qwen3.5:4b"))])
    }

    test("provider: the menu offers Other… until the field is open, then only the models") {
        let models = [SettingsOption(label: "Qwen 3.5 9B", value: .string("qwen3.5:9b"))]
        expectEqual(ModelPicker.menu(models, editing: false).map(\.label), ["Qwen 3.5 9B", ModelOptions.other])
        expectEqual(ModelPicker.menu(models, editing: true).map(\.label), ["Qwen 3.5 9B"])
    }

    test("provider: an Other… field closes when its page or the window does") {
        let r = Recorder(saved(localOnly: true, consent: true), visible: true)
        r.model.show(.models)
        r.model.editing = .localPlan
        r.model.show(.models)  // the same page again (a Fix it toast): the field stays
        expectEqual(r.model.editing, .localPlan)
        r.model.show(.general)
        expectEqual(r.model.editing, nil)
        r.model.show(.models)
        r.model.editing = .localPlan
        r.model.closed()
        expectEqual(r.model.editing, nil)
    }

    test("provider: after the core comes back, its old answer reads as Checking until the new one") {
        let claude = saved(localOnly: false, consent: true)
        let r = Recorder(claude, visible: true)
        r.model.show(.models)
        r.model.update(from: state(claude, report(id: 1, claude: .ready)))
        expectEqual(r.model.statusLine.text, "Using Claude")
        // Away: the page shows what it knew.
        r.model.update(from: state(claude, report(id: 1, claude: .ready), connected: false))
        expectEqual(r.model.statusLine.text, "Using Claude")
        // Back, maybe as a new process: the old answer doesn't count.
        r.model.update(from: state(claude, report(id: 1, claude: .ready)))
        expectEqual(r.model.statusLine, StatusLine(tone: .plain, text: "Checking cloud accounts…", checkAgain: false))
        expectEqual(r.model.ollamaReport, nil)
        r.model.update(from: state(claude, report(id: 2, claude: .signedOut)))
        expectEqual(r.model.statusLine.tone, .warn)
        expectEqual(r.model.ollamaReport?.id, 2)
    }

    test("provider: a flip keeps Ollama's answer, and a new Ollama address checks again everywhere") {
        let r = Recorder(saved(localOnly: false, consent: true), visible: true)
        r.model.show(.models)
        r.model.update(from: state(saved(localOnly: false, consent: true), report(id: 1, models: [qwen])))
        // To this Mac: the address is the same, so Ollama's answer holds and shows at once.
        r.model.update(from: state(saved(localOnly: true, consent: true), report(id: 1, models: [qwen])))
        expectEqual(r.model.statusLine.text, "1 model installed in Ollama.")
        expectEqual(r.model.ollamaReport?.id, 1)
        // A new address: that answer was about the old one, for the line and the rows' menus alike.
        var moved = saved(localOnly: true, consent: true)
        moved["models.ollama_url"] = .string("http://127.0.0.1:11435")
        r.model.update(from: state(moved, report(id: 1, models: [qwen])))
        expectEqual(r.model.statusLine, StatusLine(tone: .plain, text: "Checking Ollama…", checkAgain: false))
        expectEqual(r.model.ollamaReport, nil)
        // One asked before the change that lands after it doesn't count; the one asked after does.
        expectEqual(r.take(), [.modelsRequest(id: 1), .modelsRequest(id: 2), .modelsRequest(id: 3)])
        r.model.update(from: state(moved, report(id: 2, models: [qwen])))
        expectEqual(r.model.ollamaReport, nil)
        r.model.update(from: state(moved, report(id: 3, models: [])))
        expectEqual(r.model.statusLine.tone, .warn)
        expectEqual(r.model.ollamaReport?.id, 3)
    }

    test("provider: a late report never replaces a newer one") {
        var s = UIState()
        reduce(&s, .modelsReport(report(id: 5, claude: .ready)), nowNs: 0)
        reduce(&s, .modelsReport(report(id: 4, claude: .signedOut)), nowNs: 0)
        expectEqual(s.models?.id, 5)
        expectEqual(s.models?.claude, .ready)
        reduce(&s, .modelsReport(report(id: 6, claude: .found)), nowNs: 0)
        expectEqual(s.models?.claude, .found)
        // A dropped connection keeps the last answer: the page still shows what it knew.
        disconnected(&s)
        expectEqual(s.models?.id, 6)
    }

    test("provider: the prompt's words and buttons") {
        expectEqual(ConsentPrompt.ask.text, ConsentCopy.text)
        expectEqual(ConsentPrompt.ask.buttons, [.stayLocal, .useClaude])
        expectEqual(ConsentPrompt.signIn.text, "Connect a provider in Settings → Models to use cloud models.")
        expectEqual(ConsentPrompt.signIn.buttons, [.stayLocal, .checkAgain])
        expectEqual(ConsentPrompt.checking.text, "Checking…")
        expectEqual(ConsentPrompt.checking.buttons, [])
        // The same failure message works for every provider.
        expectEqual(ConsentPrompt.failed.text,
                    "Connect a provider in Settings → Models, then try again.")
        expectEqual(ConsentPrompt.failed.buttons, [.stayLocal, .tryAgain])
        // The core went away: say so, not that the sign-in failed.
        expectEqual(ConsentPrompt.away.text, "Wingsuit isn't working right now, so that didn't go through. Try again once it's back.")
        expectEqual(ConsentPrompt.away.buttons, [.stayLocal, .tryAgain])
        expectEqual([PromptButton.stayLocal, .useClaude, .checkAgain, .tryAgain].map(\.title),
                    ["Stay local", "Use cloud", "Check again", "Try again"])
    }

    test("provider: local rows show the core's memory fit") {
        let wire = try ProtoCoding.decode(CoreMsg.self, from: Data(
            #"{"type":"models.report","id":1,"claude":"ready","ollama_running":true,"ollama_models":[{"name":"qwen3.5:9b","vision":false,"memory":{"estimate_mib":6144,"limit_mib":12288,"fits":true}},{"name":"big","vision":true}]}"#.utf8))
        let fits = ModelMemory(estimateMib: 6144, limitMib: 12288, fits: true)
        expectEqual(wire, .modelsReport(report(models: [OllamaModel(name: "qwen3.5:9b", vision: false, memory: fits),
                                                        OllamaModel(name: "big", vision: true)])))
        let tooBig = OllamaModel(name: holo, vision: true, memory: ModelMemory(estimateMib: 20480, limitMib: 12288, fits: false))
        let r = report(models: [OllamaModel(name: "qwen3.5:9b", vision: false, memory: fits), tooBig])
        expectEqual(ModelOptions.memoryLine("qwen3.5:9b", report: r)?.text, "Fits · Est. 6.0 GiB · Limit 12.0 GiB")
        expectEqual(ModelOptions.memoryLine(holo, report: r),
                    StatusLine(tone: .warn, text: "Over limit · Est. 20.0 GiB · Limit 12.0 GiB", checkAgain: false))
        // No check from the core is not a pass.
        expectEqual(ModelOptions.memoryLine(holo, report: report())?.tone, .plain)
        expectEqual(ModelOptions.memoryLine(holo, report: report(running: false)), nil)
        expectEqual(ModelOptions.memoryLine("missing:1b", report: r), nil)
        // Menus mark a model that does not fit, in every slot.
        expectEqual(labels(ModelOptions.ollama(.see, current: holo, report: r)),
                    ["Qwen 3.5 9B · text only", "Holo 3.1 9B · Q4_K_M · sees the screen · too large"])
        expectEqual(labels(ModelOptions.ollama(.fast, current: holo, report: r)),
                    ["Qwen 3.5 9B", "Holo 3.1 9B · Q4_K_M · too large"])
        var settings = saved(localOnly: true, consent: false)
        settings["models.local_plan"] = .string("qwen3.5:9b")
        settings["models.local_deep"] = .string(holo)
        let recorder = Recorder(settings, report: r)
        let model = recorder.model
        let screen = SettingsSection.models.rows.first { $0.slot == .see }
        expectEqual(screen?.memory(settings, report: r)?.tone, .warn)
        expectEqual(model.statusLine.tone, .warn)
        expectEqual(model.statusLine.text, "Choose a smaller model for Sees the screen to stay within Wingsuit’s memory limit.")
        // The status line must reflect the model saved for the job.
        model.values["models.local_deep"] = .string("qwen3.5:9b")
        expectEqual(model.statusLine.tone, .ok)
        model.values["models.local_deep"] = .string("missing:1b")
        expectEqual(model.statusLine.tone, .warn)
        // Cloud rows never show a local memory line.
        settings["privacy.local_only"] = .bool(false)
        expectEqual(screen?.memory(settings, report: r), nil)
    }
}
