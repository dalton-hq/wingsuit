import Foundation

// Cloud providers besides Claude on Settings › Models: the status line names the providers the jobs
// use, a key goes to the core once, and consent works with any provider's key.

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
     "models.llm_plan": .string(plan),
     "models.llm_deep": .string("claude-haiku-5-5"), "models.llm_reason": .string(reason)]
}

private final class Sent {
    var msgs: [ShellMsg] = []
    lazy var model = SettingsModel(values: [:]) { [unowned self] in self.msgs.append($0) }
}

func cloudProviderTests() {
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
            ProviderStatus.line(.claude, report: r, ollamaURL: "", models: ModelJobs.models(values, provider: .claude))
        }
        let r = cloudReport(providers: keyed)
        expectEqual(line(cloudValues(reason: "openrouter:google/gemini-3.5-flash"), r),
                    StatusLine(tone: .ok, text: "Using Claude · OpenRouter", checkAgain: false))
        // In slot order: Fast and Think on Cerebras, then Sees the screen on Claude.
        expectEqual(line(cloudValues(reason: "cerebras:gpt-oss-120b", plan: "cerebras:gpt-oss-120b"), r).text,
                    "Using Cerebras · Claude")
        expectEqual(line(cloudValues(reason: "xai:grok-fast"), r),
                    StatusLine(tone: .warn,
                               text: "xAI Grok has no key, so Think runs on this Mac. Add one under Providers.",
                               checkAgain: false))
        expectEqual(line(cloudValues(reason: "groq:m", plan: "groq:m"), r),
                    StatusLine(tone: .warn,
                               text: "Groq didn't take its key, so Fast and Think run on this Mac. Check the key under Providers, then Check again.",
                               checkAgain: true))
        // Only Claude: the words it always had.
        expectEqual(line(cloudValues(), cloudReport(claude: .signedOut, providers: keyed)).text,
                    "Not signed in, so everything runs on this Mac. Run ant auth login in Terminal, then Check again.")
        // Claude signed out while another provider works: only Claude's jobs stay home.
        expectEqual(line(cloudValues(reason: "openrouter:google/gemini-3.5-flash"),
                         cloudReport(claude: .signedOut, providers: keyed)).text,
                    "Not signed in to Claude, so Fast and Sees the screen run on this Mac. Run ant auth login in Terminal, then Check again.")
        expectEqual(line(cloudValues(), nil), StatusLine(tone: .plain, text: "Checking cloud accounts…", checkAgain: false))
    }

    test("cloud: a key goes to the core once, trimmed, and the page asks again") {
        let s = Sent()
        s.model.visible = true
        s.model.connect("openrouter", "  sk-or-1\n")
        expectEqual(s.msgs.first, .keysSet(provider: "openrouter", key: "sk-or-1"))
        expect(s.msgs.contains { if case .modelsRequest = $0 { return true } else { return false } }, "asks again")
        s.msgs = []
        s.model.connect("openrouter", "   ")
        expectEqual(s.msgs, [])
        s.model.removeKey("openrouter")
        expectEqual(s.msgs.first, .keysSet(provider: "openrouter", key: nil))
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
                    "Use cloud models? Wingsuit sends your request, window text and, when needed, a picture of the window to your provider. If a model fails, Wingsuit may send the same data through any connected account. Apps on your Never look at list are never sent.")
        expectEqual(ConsentCopy.useClaude, "Use cloud")
        expectEqual(ConsentPrompt.signIn.text, "Connect a provider in Settings → Models to use cloud models.")
    }
}
