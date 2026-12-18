import Foundation

// Settings › Models, made easy: three models, Fast, Think and Sees the screen, each picked from a
// list you can search with suggestions for that slot first, or all three at once with Pick for me;
// and providers connected one at a time, with only the connected ones listed.

private let gemini = CloudModel(id: "google/gemini-3.5-flash", name: "Google: Gemini 3.5 Flash", vision: true)
private let oss = CloudModel(id: "openai/gpt-oss-120b", name: "OpenAI: gpt-oss-120b", vision: false)
private let llama = CloudModel(id: "llama-4-scout", name: "Llama 4 Scout", vision: true)

private func provider(_ name: String, _ label: String, _ state: ProviderState,
                      _ models: [CloudModel] = []) -> CloudProvider {
    CloudProvider(name: name, label: label, keysURL: "https://example.com/keys", state: state, models: models)
}

private let providers = [
    provider("openrouter", "OpenRouter", .ready, [gemini, oss]),
    provider("xai", "xAI Grok", .noKey),
    provider("groq", "Groq", .ready, [llama]),
    provider("cerebras", "Cerebras", .failed),
    provider("gemini", "Google Gemini", .unchecked),
]

private func report(claude: ClaudeState = .ready, _ ps: [CloudProvider] = providers) -> ModelsReport {
    ModelsReport(id: 1, claude: claude, ollamaRunning: false, ollamaModels: [], providers: ps)
}

private func jobs(_ compose: String, _ plan: String, _ deep: String, _ reason: String) -> [String: JSONValue] {
    ["privacy.local_only": .bool(false), "privacy.cloud_consent": .bool(true),
     "models.llm_compose": .string(compose), "models.llm_plan": .string(plan),
     "models.llm_deep": .string(deep), "models.llm_reason": .string(reason)]
}

private final class Outbox {
    var msgs: [ShellMsg] = []
    lazy var model = SettingsModel(values: [:]) { [unowned self] in self.msgs.append($0) }
    var sets: [String] {
        msgs.compactMap { if case let .settingsSet(key, value) = $0 { return "\(key)=\(value.stringValue ?? "")" } else { return nil } }
    }
}

func modelChoiceTests() {
    test("models: the list holds Claude's models, then every connected provider's, each with its provider") {
        let all = ModelCatalog.entries(report: report())
        expectEqual(all.prefix(5).map(\.name),
                    ["Claude Haiku 5.5", "Claude Sonnet 5.5", "Claude Opus 5.5", "Claude Opus 5.5 Fast", "Claude Fable 5.2"])
        expect(all.prefix(5).allSatisfy { $0.provider == "Claude" && $0.vision == true }, "Claude sees the screen")
        expectEqual(all.dropFirst(5).map(\.id),
                    ["openrouter:google/gemini-3.5-flash", "openrouter:openai/gpt-oss-120b", "groq:llama-4-scout"])
        expectEqual(all.dropFirst(5).map(\.name), ["Gemini 3.5 Flash", "gpt-oss-120b", "Llama 4 Scout"])
        expectEqual(all.dropFirst(5).map(\.provider), ["OpenRouter", "OpenRouter", "Groq"])
        // Each line carries its provider's name too, for its mark.
        expectEqual(all.map(\.providerName), Array(repeating: "claude", count: 5) + ["openrouter", "openrouter", "groq"])
        // Before the core answers, Claude's models are still there to pick.
        expectEqual(ModelCatalog.entries(report: nil).count, 5)
    }

    test("models: each line says in plain words what the model is good for") {
        let all = ModelCatalog.entries(report: report())
        func detail(_ id: String) -> String { all.first { $0.id == id }?.detail ?? "missing" }
        expectEqual(detail("claude-haiku-5-5"), "Claude · fastest Claude")
        expectEqual(detail("claude-opus-5-5"), "Claude · smartest, slower")
        expectEqual(detail("openrouter:google/gemini-3.5-flash"), "OpenRouter · sees the screen")
        expectEqual(detail("openrouter:openai/gpt-oss-120b"), "OpenRouter · text only")
        // Groq, Cerebras and SambaNova run on chips made for speed.
        expectEqual(detail("groq:llama-4-scout"), "Groq · sees the screen · very fast host")
    }

    test("models: search matches every word, in names, ids and providers, any case") {
        let all = ModelCatalog.entries(report: report())
        expectEqual(ModelCatalog.search(all, "gem FLASH").map(\.id), ["openrouter:google/gemini-3.5-flash"])
        expectEqual(ModelCatalog.search(all, "openrouter").count, 2)
        expectEqual(ModelCatalog.search(all, "google/gemini").count, 1)
        expectEqual(ModelCatalog.search(all, "  ").count, all.count)
        expectEqual(ModelCatalog.search(all, "opus fast").map(\.id), ["claude-opus-5-5:fast"])
        expectEqual(ModelCatalog.search(all, "nothing-like-this"), [])
    }

    test("models: an id typed in the search can be used as it is, when it names a known provider") {
        let r = report()
        let all = ModelCatalog.entries(report: r)
        expectEqual(ModelCatalog.typed(" openrouter:meta/llama-5 ", entries: all, report: r), "openrouter:meta/llama-5")
        expectEqual(ModelCatalog.typed("claude-sonnet-6", entries: all, report: r), "claude-sonnet-6")
        expectEqual(ModelCatalog.typed("xai:grok-5", entries: all, report: r), "xai:grok-5")
        expectEqual(ModelCatalog.typed("gemini flash", entries: all, report: r), nil)
        expectEqual(ModelCatalog.typed("nope:thing", entries: all, report: r), nil)
        expectEqual(ModelCatalog.typed("claude-haiku-5-5", entries: all, report: r), nil)  // already listed
    }

    test("models: a model's title names it and its provider") {
        let r = report()
        expectEqual(ModelCatalog.title("claude-haiku-5-5", report: r), "Claude Haiku 5.5")
        expectEqual(ModelCatalog.title("openrouter:google/gemini-3.5-flash", report: r), "Gemini 3.5 Flash · OpenRouter")
        expectEqual(ModelCatalog.title("xai:grok-5", report: r), "grok-5 · xAI Grok")
        expectEqual(ModelCatalog.title("something-else", report: r), "something-else")
        expectEqual(ModelCatalog.title("", report: r), "Pick a model")
    }

    test("slots: Fast, Think and Sees the screen, each with the jobs it runs") {
        expectEqual(ModelSlot.allCases.map(\.title), ["Fast", "Think", "Sees the screen", "Backup"])
        expectEqual(ModelSlot.backup.cloud, [])
        expectEqual(ModelSlot.backup.key, "models.llm_backup")
        expectEqual(ModelSlot.fast.cloud, [.llmCompose, .llmPlan])
        expectEqual(ModelSlot.think.cloud, [.llmReason])
        expectEqual(ModelSlot.see.cloud, [.llmDeep])
        expectEqual(ModelSlot.fast.local, [.localCompose, .localPlan])
        expectEqual(ModelSlot.think.local, [])
        expectEqual(ModelSlot.see.local, [.localDeep])
    }

    test("slots: suggestions rank your models for each slot; Sees the screen only offers models that see") {
        let ps = [
            provider("openrouter", "OpenRouter", .ready, [
                gemini, oss,
                CloudModel(id: "anthropic/claude-opus-5.5", name: "Anthropic: Claude Opus 5.5", vision: true),
                CloudModel(id: "deepseek/deepseek-r2", name: "DeepSeek: R2", vision: false),
            ]),
            provider("groq", "Groq", .ready, [llama]),
        ]
        let all = ModelCatalog.entries(report: report(ps))
        let fast = ModelCatalog.ranked(.fast, all).map(\.id)
        expectEqual(fast.first, "groq:llama-4-scout")  // a fast host
        expect(fast.firstIndex(of: "claude-opus-5-5")! > fast.firstIndex(of: "claude-haiku-5-5")!, "Haiku before Opus")
        let think = ModelCatalog.ranked(.think, all).map(\.id)
        expect(["claude-opus-5-5", "openrouter:anthropic/claude-opus-5.5"].contains(think.first!), "\(think)")
        expect(think.firstIndex(of: "groq:llama-4-scout")! > think.firstIndex(of: "claude-sonnet-5-5")!, "\(think)")
        let see = ModelCatalog.ranked(.see, all)
        expect(see.allSatisfy(\.vision), "only models that see")
        expectEqual(see.first?.id, "openrouter:google/gemini-3.5-flash")
    }

    test("slots: a name's words count only where a word begins") {
        expect(ModelCatalog.startsWord("mini", in: "openai: gpt-5 mini"), "a word")
        expect(ModelCatalog.startsWord("mini", in: "gpt-5-mini"), "after a dash")
        expect(!ModelCatalog.startsWord("mini", in: "google: gemini 3.5 flash"), "inside gemini")
        expect(ModelCatalog.startsWord("-r1", in: "deepseek-r1"), "a dashed part")
    }

    test("slots: the backup sees, is set by its key, and comes from another provider than Fast") {
        let o = Outbox()
        o.model.values = jobs("claude-haiku-5-5", "claude-haiku-5-5", "claude-haiku-5-5", "claude-opus-5-5")
        o.model.report = report()
        o.model.choose(.backup, "openrouter:openai/gpt-oss-120b")
        expectEqual(o.msgs, [])  // text only: it couldn't stand in for Sees the screen
        o.model.choose(.backup, "openrouter:google/gemini-3.5-flash")
        expect(o.msgs == [.settingsSet(key: "models.llm_backup", value: .string("openrouter:google/gemini-3.5-flash"))],
               "\(o.msgs)")
        expectEqual(o.model.current(.backup), "openrouter:google/gemini-3.5-flash")
        expect(ModelCatalog.ranked(.backup, ModelCatalog.entries(report: report())).allSatisfy(\.vision), "sees")
        // Fast on Claude: the backup suggested is another provider's, so one outage can't stop both.
        expect(o.model.suggestion(.backup).map { $0.providerName != "claude" } ?? false,
               "\(String(describing: o.model.suggestion(.backup)))")
        o.model.choose(.fast, "openrouter:google/gemini-3.5-flash")
        expectEqual(o.model.suggestion(.backup)?.providerName, "claude")
    }

    test("slots: Claude is suggested only when signed in") {
        let all = ModelCatalog.entries(report: report(claude: .signedOut))
        for slot in ModelSlot.allCases {
            expect(ModelCatalog.ranked(slot, all, report: report(claude: .signedOut)).allSatisfy { $0.provider != "Claude" },
                   "\(slot)")
        }
        expect(ModelCatalog.ranked(.think, all, report: report()).contains { $0.provider == "Claude" }, "signed in")
    }

    test("slots: picking sets the slot's jobs; Think also saves whether it sees") {
        let o = Outbox()
        o.model.values = jobs("claude-haiku-5-5", "claude-haiku-5-5", "claude-haiku-5-5", "claude-opus-5-5")
        o.model.report = report()
        o.model.choose(.fast, "groq:llama-4-scout")
        expectEqual(o.sets, ["models.llm_compose=groq:llama-4-scout", "models.llm_plan=groq:llama-4-scout"])
        o.msgs = []
        o.model.choose(.think, "openrouter:openai/gpt-oss-120b")
        expectEqual(o.sets, ["models.llm_reason=openrouter:openai/gpt-oss-120b", "models.llm_reason_sees="])
        expect(o.msgs.contains(.settingsSet(key: "models.llm_reason_sees", value: .bool(false))), "text-only")
        o.msgs = []
        o.model.choose(.see, "openrouter:openai/gpt-oss-120b")
        expectEqual(o.msgs, [])  // a text-only model can't see the screen
        o.model.choose(.see, "openrouter:google/gemini-3.5-flash")
        expectEqual(o.sets, ["models.llm_deep=openrouter:google/gemini-3.5-flash"])
        expectEqual(o.model.current(.fast), "groq:llama-4-scout")
        expectEqual(o.model.current(.see), "openrouter:google/gemini-3.5-flash")
    }

    test("slots: Pick for me sets all three to the top suggestion") {
        let o = Outbox()
        o.model.values = jobs("claude-haiku-5-5", "claude-haiku-5-5", "claude-haiku-5-5", "claude-haiku-5-5")
        o.model.report = report()
        o.model.pickForMe()
        let all = ModelCatalog.entries(report: o.model.report)
        expectEqual(o.model.values["models.llm_plan"]?.stringValue, ModelCatalog.ranked(.fast, all, report: o.model.report).first?.id)
        expectEqual(o.model.values["models.llm_reason"]?.stringValue, ModelCatalog.ranked(.think, all, report: o.model.report).first?.id)
        expectEqual(o.model.values["models.llm_deep"]?.stringValue, ModelCatalog.ranked(.see, all, report: o.model.report).first?.id)
    }

    test("slots: each slot's list suggests its own top three, and Sees the screen lists only models that see") {
        let lite = CloudModel(id: "google/gemini-3.5-flash-lite", name: "Google: Gemini 3.5 Flash Lite", vision: true)
        var ps = providers
        ps[0].models.insert(lite, at: 0)
        let all = ModelCatalog.entries(report: report(ps))
        let see = ModelCatalog.sections(all, query: "", slot: .see, report: report(ps))
        expectEqual(see.first?.title, "Suggested")
        expect(see.flatMap(\.entries).allSatisfy(\.vision), "only models that see")
        // Reading the screen wants the sharper eye: Flash before Flash Lite.
        let seeing = see.first?.entries.map(\.id) ?? []
        expect(seeing.firstIndex(of: "openrouter:google/gemini-3.5-flash") ?? 9
               < seeing.firstIndex(of: "openrouter:google/gemini-3.5-flash-lite") ?? 9, "\(seeing)")
        let fast = ModelCatalog.sections(all, query: "", slot: .fast, report: report(ps))
        expectEqual(fast.first?.entries.first?.id, "groq:llama-4-scout")
        expect((fast.first?.entries.count ?? 0) <= 3, "three suggestions")
    }

    test("providers: only connected ones are listed; the rest wait under Add a provider, each with a line") {
        let r = report()
        expectEqual(ProviderDirectory.connected(r).map(\.name), ["openrouter", "groq", "cerebras", "gemini"])
        expectEqual(ProviderDirectory.addable(r).map(\.name), ["xai"])
        for name in ["openrouter", "xai", "gemini", "openai", "groq", "cerebras", "mistral", "deepseek", "together",
                     "fireworks", "deepinfra", "sambanova", "moonshot", "zai", "hyperbolic"] {
            expect(!ProviderDirectory.blurb(name).isEmpty, "\(name) has a line")
        }
        expectEqual(ProviderDirectory.blurb("openrouter"), "One key for hundreds of models from every lab")
        expectEqual(ProviderDirectory.blurb("unknown"), "")
    }

    test("providers: connecting one takes its key once, trimmed, then closes and asks again") {
        let o = Outbox()
        o.model.visible = true
        o.model.startAdding()
        expectEqual(o.model.adding, .choosing)
        o.model.chooseToAdd("groq")
        expectEqual(o.model.adding, .key("groq"))
        o.model.connect("groq", "   ")
        expectEqual(o.msgs, [])
        expectEqual(o.model.adding, .key("groq"))
        o.model.connect("groq", " gsk-1 \n")
        expectEqual(o.msgs.first, .keysSet(provider: "groq", key: "gsk-1"))
        expect(o.msgs.contains { if case .modelsRequest = $0 { return true } else { return false } }, "asks again")
        expectEqual(o.model.adding, nil)
        o.model.startAdding()
        o.model.cancelAdding()
        expectEqual(o.model.adding, nil)
    }

    test("providers: each connected one says where it stands") {
        expectEqual(ProviderKeys.status(provider("g", "Gemini", .unchecked)),
                    StatusLine(tone: .plain, text: "Key saved · used once Cloud is on", checkAgain: false))
        expectEqual(ProviderKeys.status(provider("o", "O", .ready, [gemini, oss])),
                    StatusLine(tone: .ok, text: "Connected · 2 models", checkAgain: false))
        expectEqual(ProviderKeys.status(provider("o", "O", .ready, [gemini])).text, "Connected · 1 model")
        expectEqual(ProviderKeys.status(provider("c", "Cerebras", .failed)),
                    StatusLine(tone: .warn, text: "That key didn't work", checkAgain: true))
    }

    test("providers: Claude leads the list, saying whether it's signed in") {
        expectEqual(ProviderKeys.claude(.ready, cloudOn: true),
                    StatusLine(tone: .ok, text: "Signed in", checkAgain: false))
        expectEqual(ProviderKeys.claude(.found, cloudOn: false),
                    StatusLine(tone: .plain, text: "Signed in · checked once Cloud is on", checkAgain: false))
        expectEqual(ProviderKeys.claude(.found, cloudOn: true),
                    StatusLine(tone: .warn, text: "The sign-in didn't work. Run ant auth login in Terminal", checkAgain: true))
        expectEqual(ProviderKeys.claude(.signedOut, cloudOn: true),
                    StatusLine(tone: .plain, text: "Not signed in. Run ant auth login in Terminal to use it", checkAgain: true))
        expectEqual(ProviderKeys.claude(nil, cloudOn: true),
                    StatusLine(tone: .plain, text: "Checking…", checkAgain: false))
    }

    test("pages: Models holds what thinks; Safety holds what asks first") {
        expectEqual(SettingsSection.allCases.map(\.title),
                    ["General", "Voice", "Models", "Safety", "Bar and overlay", "Custom instructions", "Latency"])
        let models = SettingsSection.models.groups
        expectEqual(models.map(\.heading), ["Model", "Providers", "Speech and picker", "Advanced"])
        expectEqual(models.map(\.kind), [.model, .providers, .rows, .rows])
        expectEqual(models[0].rows.map(\.title), ["Runs on", "Writing", "Plans", "Deep think", "Hard steps"])
        expectEqual(models[1].rows, [])
        expectEqual(models[3].rows.map(\.title), ["Picker model", "Quick questions model", "Picker timeout", "Ollama address"])
        let safety = SettingsSection.safety.groups
        expectEqual(safety.map(\.heading), ["Confirm and privacy", "Confidence"])
        expectEqual(safety[0].rows.map(\.title),
                    ["Confirm before", "Countdown", "Ask when unsure", "Only look at the window an agent is using",
                     "Never look at"])
        expectEqual(safety[1].rows.map(\.title), ["Act without asking", "Act on changes", "Risky from score"])
    }

    test("providers: every provider and Claude has a mark that draws") {
        MainActor.assumeIsolated {
            for name in ["claude", "openrouter", "xai", "gemini", "openai", "groq", "cerebras", "mistral", "deepseek",
                         "together", "fireworks", "deepinfra", "sambanova", "moonshot", "zai", "hyperbolic"] {
                let image = ProviderIcon.image(name)
                expect(image != nil, "\(name) has a mark")
                expect((image?.size.width ?? 0) > 0, "\(name)'s mark has a size")
            }
            expect(ProviderIcon.image("nobody") == nil, "no mark for an unknown provider")
        }
    }
}
