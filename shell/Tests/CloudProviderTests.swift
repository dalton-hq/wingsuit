import Foundation

// Cloud providers besides Claude on Settings › Models and safety: each job's menu offers Claude's
// models and every keyed provider's own list (OpenRouter's by vendor), the status line names the
// providers the jobs use, and an API keys group takes a key without ever showing it again.

private let gemini = CloudModel(id: "google/gemini-3.5-flash", name: "Google: Gemini 3.5 Flash", vision: true)
private let oss = CloudModel(id: "openai/gpt-oss-120b", name: "OpenAI: gpt-oss-120b", vision: false)

private func provider(_ name: String, _ label: String, _ state: ProviderState,
                      _ models: [CloudModel] = []) -> CloudProvider {
    CloudProvider(name: name, label: label, keysURL: "https://example.com/keys", state: state, models: models)
}

private func cloudReport(id: UInt64 = 1, claude: ClaudeState = .ready,
                         providers: [CloudProvider]) -> ModelsReport {
    ModelsReport(id: id, claude: claude, ollamaRunning: false, ollamaModels: [], providers: providers)
}

private let keyed = [
    provider("openrouter", "OpenRouter", .ready, [gemini, oss]),
    provider("xai", "xAI Grok", .noKey),
    provider("groq", "Groq", .failed),
    provider("cerebras", "Cerebras", .ready, [CloudModel(id: "gpt-oss-120b", name: "gpt-oss-120b", vision: false)]),
]

private func cloudValues(reason: String = "claude-opus-5-5", plan: String = "claude-haiku-5-5")
    -> [String: JSONValue] {
    ["privacy.local_only": .bool(false), "privacy.cloud_consent": .bool(true),
     "models.ollama_url": .string("http://127.0.0.1:11434"),
     "models.llm_compose": .string("claude-haiku-5-5"), "models.llm_plan": .string(plan),
     "models.llm_deep": .string("claude-haiku-5-5"), "models.llm_reason": .string(reason)]
}

private final class Sent {
    var msgs: [ShellMsg] = []
    lazy var model = SettingsModel(values: [:]) { [unowned self] in self.msgs.append($0) }
}

func cloudProviderTests() {
    test("cloud: each job's menu lists Claude, then each ready provider's models under its name") {
        let options = ModelOptions.cloud(.plans, report: cloudReport(providers: keyed))
        let claude = options.filter { $0.group.isEmpty }
        expectEqual(claude.compactMap(\.value.stringValue).filter { !$0.hasPrefix("claude-") }, [])
        expectEqual(claude.count, 5)
        let routed = options.filter { $0.group.first == "OpenRouter" }
        // OpenRouter's hundreds of models sit under their vendor.
        expectEqual(routed.map(\.group), [["OpenRouter", "google"], ["OpenRouter", "openai"]])
        expectEqual(routed.compactMap(\.value.stringValue),
                    ["openrouter:google/gemini-3.5-flash", "openrouter:openai/gpt-oss-120b"])
        expectEqual(routed.map(\.label), ["Gemini 3.5 Flash", "gpt-oss-120b"])
        let cerebras = options.filter { $0.group == ["Cerebras"] }
        expectEqual(cerebras.compactMap(\.value.stringValue), ["cerebras:gpt-oss-120b"])
    }

    test("cloud: a provider without a working key says what it needs, and can't be picked") {
        let options = ModelOptions.cloud(.plans, report: cloudReport(providers: keyed))
        let xai = options.filter { $0.group == ["xAI Grok"] }
        expectEqual(xai.map(\.label), ["Add a key under API keys"])
        expectEqual(xai.map(\.enabled), [false])
        expectEqual(options.filter { $0.group == ["Groq"] }.map(\.label), ["Its key didn't work"])
        let unchecked = ModelOptions.cloud(.plans, report: cloudReport(providers: [provider("xai", "xAI Grok", .unchecked)]))
        expectEqual(unchecked.filter { $0.group == ["xAI Grok"] }.map(\.label), ["Lists its models once the cloud is on"])
        // No report yet: Claude only.
        expectEqual(ModelOptions.cloud(.plans, report: nil).count, 5)
    }

    test("cloud: deep think marks the models that take images") {
        let options = ModelOptions.cloud(.deepThink, report: cloudReport(providers: keyed))
        expectEqual(options.filter { $0.group.first == "OpenRouter" }.map(\.label),
                    ["Gemini 3.5 Flash · vision", "gpt-oss-120b"])
    }

    test("cloud: the menu shows the picked model with its provider") {
        let r = cloudReport(providers: keyed)
        expectEqual(ModelOptions.shown("openrouter:google/gemini-3.5-flash", job: .plans, report: r),
                    "Gemini 3.5 Flash · OpenRouter")
        expectEqual(ModelOptions.shown("xai:grok-fast", job: .plans, report: r), "grok-fast · xAI Grok")
        expectEqual(ModelOptions.shown("claude-opus-5-5", job: .hardSteps, report: r),
                    "Claude Opus 5.5 · Medium effort")
        expectEqual(ModelOptions.shown("mystery", job: .plans, report: r), "mystery")
    }

    test("cloud: a menu with groups becomes submenus, in order") {
        let options = [
            SettingsOption(label: "A", value: .string("a")),
            SettingsOption(label: "B", value: .string("b"), group: ["P", "v1"]),
            SettingsOption(label: "C", value: .string("c"), group: ["P", "v2"]),
            SettingsOption(label: "D", value: .string("d"), group: ["P", "v1"]),
            SettingsOption(label: "E", value: .string("e"), group: ["Q"], enabled: false),
        ]
        expectEqual(MenuTree.build(options).map(\.title), ["A", "P", "Q"])
        let p = MenuTree.build(options)[1]
        expectEqual(p.children.map(\.title), ["v1", "v2"])
        expectEqual(p.children[0].children.map(\.title), ["B", "D"])
        expectEqual(MenuTree.build(options)[2].children.map(\.enabled), [false])
    }

    test("cloud: the status line names the providers the jobs use") {
        func line(_ values: [String: JSONValue], _ r: ModelsReport?) -> StatusLine {
            ProviderStatus.line(.claude, report: r, ollamaURL: "", models: CloudJobs.models(values))
        }
        let r = cloudReport(providers: keyed)
        expectEqual(line(cloudValues(reason: "openrouter:google/gemini-3.5-flash"), r),
                    StatusLine(tone: .ok, text: "Using Claude · OpenRouter", checkAgain: false))
        expectEqual(line(cloudValues(reason: "cerebras:gpt-oss-120b", plan: "cerebras:gpt-oss-120b"), r).text,
                    "Using Claude · Cerebras")
        expectEqual(line(cloudValues(reason: "xai:grok-fast"), r),
                    StatusLine(tone: .warn,
                               text: "xAI Grok has no key, so Hard steps runs on this Mac. Add one under API keys.",
                               checkAgain: false))
        expectEqual(line(cloudValues(reason: "groq:m", plan: "groq:m"), r),
                    StatusLine(tone: .warn,
                               text: "Groq didn't take its key, so Plans and Hard steps run on this Mac. Check the key under API keys, then Check again.",
                               checkAgain: true))
        // Only Claude: the words it always had.
        expectEqual(line(cloudValues(), cloudReport(claude: .signedOut, providers: keyed)).text,
                    "Not signed in, so everything runs on this Mac. Run ant auth login in Terminal, then Check again.")
        // Claude signed out while another provider works: only Claude's jobs stay home.
        expectEqual(line(cloudValues(reason: "openrouter:google/gemini-3.5-flash"),
                         cloudReport(claude: .signedOut, providers: keyed)).text,
                    "Not signed in to Claude, so Writing, Plans and Deep think run on this Mac. Run ant auth login in Terminal, then Check again.")
        expectEqual(line(cloudValues(), nil), StatusLine(tone: .plain, text: "Checking your Claude sign-in…", checkAgain: false))
    }

    test("cloud: a key goes to the core once, trimmed, and the page asks again") {
        let s = Sent()
        s.model.visible = true
        s.model.saveKey("openrouter", "  sk-or-1\n")
        expectEqual(s.msgs.first, .keysSet(provider: "openrouter", key: "sk-or-1"))
        expect(s.msgs.contains { if case .modelsRequest = $0 { return true } else { return false } }, "asks again")
        s.msgs = []
        s.model.saveKey("openrouter", "   ")
        expectEqual(s.msgs, [])
        s.model.removeKey("openrouter")
        expectEqual(s.msgs.first, .keysSet(provider: "openrouter", key: nil))
    }

    test("cloud: each provider's key row says where it stands") {
        expectEqual(ProviderKeys.status(provider("xai", "xAI Grok", .noKey)),
                    StatusLine(tone: .plain, text: "No key", checkAgain: false))
        expectEqual(ProviderKeys.status(provider("xai", "xAI Grok", .unchecked)),
                    StatusLine(tone: .plain, text: "Key saved · checked once the cloud is on", checkAgain: false))
        expectEqual(ProviderKeys.status(provider("o", "O", .ready, [gemini, oss])),
                    StatusLine(tone: .ok, text: "Key works · 2 models", checkAgain: false))
        expectEqual(ProviderKeys.status(provider("o", "O", .ready, [gemini])).text, "Key works · 1 model")
        expectEqual(ProviderKeys.status(provider("g", "Groq", .failed)),
                    StatusLine(tone: .warn, text: "That key didn't work", checkAgain: true))
        expect(ProviderKeys.hasKey(provider("g", "Groq", .failed)), "a failed key is still a key")
        expect(!ProviderKeys.hasKey(provider("g", "Groq", .noKey)), "no key")
    }

    test("cloud: a provider key is enough to skip the Claude sign-in prompt") {
        let s = Sent()
        s.model.values = cloudValues().merging(["privacy.local_only": .bool(true), "privacy.cloud_consent": .bool(false)]) { $1 }
        s.model.report = cloudReport(claude: .signedOut, providers: [provider("groq", "Groq", .unchecked)])
        s.model.choose(.claude)
        expectEqual(s.model.prompt, .ask)
        s.model.report = cloudReport(claude: .signedOut, providers: [provider("groq", "Groq", .noKey)])
        s.model.prompt = nil
        s.model.choose(.claude)
        expectEqual(s.model.prompt, .signIn)
    }

    test("cloud: the switch says Cloud, and consent names the providers") {
        expectEqual(ProviderControl.options.map(\.label), ["On this Mac", "Cloud"])
        expectEqual(ConsentCopy.text,
                    "Use cloud models for hard steps? Text and, for deep think, screenshots of the window an agent is working in will be sent to Claude or the provider you pick.")
        expectEqual(ConsentCopy.useClaude, "Use cloud")
        expectEqual(ConsentPrompt.signIn.text,
                    "Sign in to Claude first (run ant auth login in Terminal), or add a key under API keys.")
    }

    test("cloud: the API keys group sits right after the models, with no config key of its own") {
        let groups = SettingsSection.models.groups
        expectEqual(groups.map(\.heading).prefix(2), ["Provider and models", "API keys"])
        expect(groups[1].keys, "the keys group")
        expectEqual(groups[1].rows, [])
    }
}
