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

func providerTests() {
    test("provider: the switch shows the saved local-only setting") {
        expectEqual(Provider.current([:]), .local)
        expectEqual(Provider.current(saved(localOnly: true, consent: true)), .local)
        expectEqual(Provider.current(saved(localOnly: false, consent: true)), .claude)
    }

    test("provider: each job has a Claude slot, and an Ollama slot except hard steps") {
        expectEqual(ModelJob.allCases.map(\.title), ["Writing", "Plans", "Deep think", "Hard steps"])
        expectEqual(ModelJob.allCases.map(\.subtitle), [
            "Short text typed into fields", "Splits requests, helps when unsure", "Reads the screen when stuck",
            "Thinks harder after a failure or before asking you",
        ])
        expectEqual(ModelJob.allCases.map { $0.control(.claude) }, [.llmCompose, .llmPlan, .llmDeep, .llmReason])
        expectEqual(ModelJob.allCases.map { $0.control(.local) }, [.localCompose, .localPlan, .localDeep, nil])
        // On this Mac the task loop's hard steps run on the Plans model (wingsuit-core convert.rs).
        expectEqual(ModelJob.hardSteps.localNote, "Uses the Plans model")
        expectEqual(ModelJob.allCases.filter { $0.localNote != nil }, [.hardSteps])
    }

    test("provider: the Claude lists offer only Claude ids, labelled with each job's effort") {
        for job in ModelJob.allCases {
            expectEqual(ids(ModelOptions.claude(job)),
                        ["claude-haiku-5-5", "claude-sonnet-5-5", "claude-opus-5-5", "claude-opus-5-5:fast",
                         "claude-fable-5-2"])
        }
        let low = ["Claude Haiku 5.5 · Low effort", "Claude Sonnet 5.5 · Low effort", "Claude Opus 5.5",
                   "Claude Opus 5.5 Fast · Premium API pricing", "Claude Fable 5.2"]
        expectEqual(labels(ModelOptions.claude(.writing)), low)
        expectEqual(labels(ModelOptions.claude(.plans)), low)
        // Deep think runs Haiku at low effort and the rest at high (wingsuit-llm deep_effort).
        expectEqual(labels(ModelOptions.claude(.deepThink)),
                    ["Claude Haiku 5.5 · Low effort", "Claude Sonnet 5.5", "Claude Opus 5.5",
                     "Claude Opus 5.5 Fast · Premium API pricing", "Claude Fable 5.2"])
        // The task loop runs hard steps at medium effort, whatever the model.
        expectEqual(labels(ModelOptions.claude(.hardSteps)),
                    ["Claude Haiku 5.5 · Medium effort", "Claude Sonnet 5.5 · Medium effort",
                     "Claude Opus 5.5 · Medium effort", "Claude Opus 5.5 Fast · Medium effort · Premium API pricing",
                     "Claude Fable 5.2 · Medium effort"])
    }

    test("provider: Ollama lists show what is installed, by short name, vision marked for deep think") {
        let writing = ModelOptions.ollama(.writing, current: "qwen3.5:9b", report: report())
        expectEqual(ids(writing), ["qwen3.5:9b", holo])
        expectEqual(labels(writing), ["qwen3.5:9b", "Holo-3.1-9B-GGUF:Q4_K_M"])
        let deep = ModelOptions.ollama(.deepThink, current: holo, report: report())
        expectEqual(ids(deep), ["qwen3.5:9b", holo])
        expectEqual(labels(deep), ["qwen3.5:9b", "Holo-3.1-9B-GGUF:Q4_K_M · vision"])
        // A saved model that isn't installed stays first, marked.
        let missing = ModelOptions.ollama(.plans, current: "qwen3.5:4b", report: report())
        expectEqual(ids(missing), ["qwen3.5:4b", "qwen3.5:9b", holo])
        expectEqual(labels(missing), ["qwen3.5:4b · not installed", "qwen3.5:9b", "Holo-3.1-9B-GGUF:Q4_K_M"])
        // With nothing known: the saved model and the defaults, once each.
        expectEqual(ModelOptions.localDefaults, ["qwen3.5:9b", holo])
        expectEqual(ids(ModelOptions.ollama(.writing, current: "llama4", report: nil)), ["llama4", "qwen3.5:9b", holo])
        expectEqual(ids(ModelOptions.ollama(.writing, current: "qwen3.5:9b", report: nil)), ["qwen3.5:9b", holo])
        let down = report(running: false, models: [])
        expectEqual(ids(ModelOptions.ollama(.deepThink, current: holo, report: down)), [holo, "qwen3.5:9b"])
        expectEqual(ModelOptions.other, "Other…")
        expectEqual(ModelOptions.label("hf.co/a/b/c:Q8_0"), "c:Q8_0")
        expectEqual(ModelOptions.label("qwen3.5:9b"), "qwen3.5:9b")
    }

    test("provider: a bare saved name matches its latest tag") {
        let latest = report(models: [OllamaModel(name: "llama4:latest", vision: false)])
        expect(ModelOptions.installed("llama4", in: latest), "llama4 is llama4:latest")
        expect(!ModelOptions.installed("llama4:8b", in: latest), "a tagged name matches only itself")
        expect(!ModelOptions.installed("llama4", in: nil), "nothing is installed while nothing is known")
        expectEqual(ModelOptions.pullHint("llama4", report: latest), nil)
        expectEqual(labels(ModelOptions.ollama(.writing, current: "llama4", report: latest)), ["llama4:latest"])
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
                    StatusLine(tone: .ok, text: "Nothing leaves this Mac · Ollama has 2 models", checkAgain: false))
        expectEqual(line(.local, report(models: [qwen])).text, "Nothing leaves this Mac · Ollama has 1 model")
        expectEqual(line(.local, report(models: [qwen, holoModel, qwen])).text,
                    "Nothing leaves this Mac · Ollama has 3 models")
        expectEqual(line(.local, report(models: [])),
                    StatusLine(tone: .warn, text: "Ollama has no models yet. Run ollama pull qwen3.5:9b", checkAgain: true))
        expectEqual(line(.local, report(running: false, models: [])),
                    StatusLine(tone: .warn, text: "Ollama isn't answering at 127.0.0.1:11434. Start it with ollama serve, or get it at ollama.com.",
                               checkAgain: true))
        expectEqual(line(.local, report(running: false, models: []), "http://localhost:9000/").text,
                    "Ollama isn't answering at localhost:9000. Start it with ollama serve, or get it at ollama.com.")
        expectEqual(line(.local, report(running: false, models: []), "not a url").text,
                    "Ollama isn't answering at not a url. Start it with ollama serve, or get it at ollama.com.")
        expectEqual(line(.claude, nil), StatusLine(tone: .plain, text: "Checking your Claude sign-in…", checkAgain: false))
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
        // Claude → this Mac.
        let claude = Recorder(saved(localOnly: false, consent: true))
        claude.model.choose(.local)
        expectEqual(claude.take(), [localOnly(true)])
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
        // The consent already sent may still turn Claude on: ask for this Mac after it.
        r.model.choose(.local)
        expectEqual(r.take(), [localOnly(true)])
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
        expectEqual(ConsentPrompt.signIn.text, "Sign in to Claude first: run ant auth login in Terminal.")
        expectEqual(ConsentPrompt.signIn.buttons, [.stayLocal, .checkAgain])
        expectEqual(ConsentPrompt.checking.text, "Checking your Claude sign-in…")
        expectEqual(ConsentPrompt.checking.buttons, [])
        expectEqual(ConsentPrompt.failed.text,
                    "Your Claude sign-in didn't work. Run ant auth login in Terminal, then try again.")
        expectEqual(ConsentPrompt.failed.buttons, [.stayLocal, .tryAgain])
        // The core went away: say so, not that the sign-in failed.
        expectEqual(ConsentPrompt.away.text, "Not connected to the core. Try again once it's back.")
        expectEqual(ConsentPrompt.away.buttons, [.stayLocal, .tryAgain])
        expectEqual([PromptButton.stayLocal, .useClaude, .checkAgain, .tryAgain].map(\.title),
                    ["Stay local", "Use Claude", "Check again", "Try again"])
    }
}
