import Foundation

func localModelTests() {
    let base: [String: JSONValue] = [
        "privacy.local_only": .bool(true), "models.ollama_url": .string(LocalPlan.endpoint),
        "models.local_plan": .string("qwen3.5:4b"), "models.local_deep": .string("qwen3.5:4b")
    ]
    test("model readiness waits for settings and the bundled download, leaving other providers alone") {
        func ready(_ settings: [String: JSONValue], _ phase: LocalModels.Phase) -> Bool {
            LocalPlan.readyForSetup(settings: settings, bundled: true, phase: phase)
        }
        expect(!ready([:], .hidden), "the core did not report its configuration yet")
        expect(!ready(base, .starting), "checking the model")
        expect(!ready(base, .missing(["qwen3.5:4b"])), "no model installed")
        expect(!ready(base, .pulling("qwen3.5:4b", 0.95)), "still downloading")
        expect(!ready(base, .failed("Offline")), "offer retry")
        expect(ready(base, .ready), "the model is installed")
        expect(ready(["privacy.local_only": .bool(false)], .hidden), "another provider")
        expect(LocalPlan.readyForSetup(settings: base, bundled: false, phase: .hidden), "source install")
    }
    test("local setup ignores incomplete, cloud and custom configurations") {
        expect(LocalPlan([:]) == nil, "leave unmanaged connections alone")
        var settings = base
        settings["privacy.local_only"] = .bool(false)
        expect(LocalPlan(settings) == nil, "leave unmanaged connections alone")
        settings = base
        settings["models.ollama_url"] = .string("http://127.0.0.1:11380")
        expect(LocalPlan(settings) == nil, "leave unmanaged connections alone")
    }
    test("local setup reuses the same model and only offers missing tags") {
        let plan = LocalPlan(base)
        expectEqual(plan?.missing(from: []), ["qwen3.5:4b"])
        expectEqual(plan?.missing(from: ["qwen3.5:4b"]), [])
        var settings = base
        settings["models.local_deep"] = .string("other")
        expectEqual(LocalPlan(settings)?.missing(from: ["other:latest"]), ["qwen3.5:4b"])
        expectEqual(LocalPlan(settings)?.missing(from: ["qwen3.5:4b"]), ["other"])
        // A distinct Think model is part of the download plan.
        settings["models.local_reason"] = .string("think:4b")
        expectEqual(LocalPlan(settings)?.missing(from: ["qwen3.5:4b", "other:latest"]), ["think:4b"])
        // An empty or shared Think adds no download.
        for choice in ["", "qwen3.5:4b", "other"] {
            settings["models.local_reason"] = .string(choice)
            expectEqual(LocalPlan(settings)?.models, ["qwen3.5:4b", "other"])
        }
    }
    test("local setup downloads only the chosen preset and switches both jobs after installation") {
        let plan = LocalPlan(base)!
        let compact = "qwen3.5:2b-q4_K_M"
        expectEqual(plan.preset, .standard)
        expectEqual(plan.step(choosing: nil, installed: []), .download(["qwen3.5:4b"]))
        expectEqual(plan.step(choosing: .compact, installed: ["qwen3.5:4b", "qwen3.5:2b"]), .download([compact]))
        expectEqual(plan.step(choosing: .compact, installed: [compact]),
                    .use(.modelsUseLocal(current: "qwen3.5:4b", model: compact)))
        expectEqual(plan.step(choosing: nil, installed: ["qwen3.5:4b"]), .ready)
        var saved = base
        saved["models.local_plan"] = .string(compact)
        saved["models.local_deep"] = .string(compact)
        expectEqual(LocalPlan(saved)?.step(choosing: nil, installed: [compact]), .ready)
        expectEqual(LocalPlan(saved)?.step(choosing: .standard, installed: []), .download(["qwen3.5:4b"]))
        expectEqual(LocalPlan.size([compact]), "about 1.9 GB")
    }
    test("local setup protects custom models even when only one standard tag is missing") {
        var settings = base
        settings["models.local_deep"] = .string("custom")
        expectEqual(LocalPlan(settings)?.preset, nil)
        expectEqual(LocalPlan(settings)?.step(choosing: .compact, installed: ["custom:latest"]),
                    .download(["qwen3.5:4b"]))
        settings["models.local_plan"] = .string("custom")
        expectEqual(LocalPlan(settings)?.preset, nil)
        expectEqual(LocalPlan(settings)?.step(choosing: .compact, installed: []), .download(["custom"]))
    }
    test("local setup offers the large model on big Macs or when already selected") {
        expectEqual(LocalPreset.standard.options(ram: 16 << 30), [.compact, .standard])
        expectEqual(LocalPreset.compact.options(ram: 32 << 30), [.compact, .standard, .large])
        expectEqual(LocalPreset.large.options(ram: 16 << 30), [.compact, .standard, .large])
    }
    test("local setup shows bounded progress even without a total") {
        let partial = LocalModels.Pull(status: nil, error: nil, total: 100, completed: 56)
        expectEqual(partial.fraction, 0.56)
        expectEqual(LocalModels.Pull(status: nil, error: nil, total: 0, completed: 56).fraction, nil)
        expectEqual(LocalModels.Pull(status: nil, error: nil, total: 50, completed: 56).fraction, 1)
    }
    test("local setup counts each Ollama layer once and keeps progress across layers") {
        var meter = LocalModels.Transfer(model: "qwen3.5:2b-q4_K_M")
        func row(_ id: String?, _ done: Int64?) -> LocalModels.Pull {
            LocalModels.Pull(status: nil, error: nil, total: 1_300_000_000, completed: done, digest: id)
        }
        expectEqual(meter.record(row(nil, nil)), nil)
        let first = meter.record(row("vision", 671_372_768)) ?? 0
        expect(first > 0.33 && first < 0.36, "the vision layer is only a third of the model")
        expectEqual(meter.record(row("vision", 671_372_768)), first)
        expectEqual(meter.record(row("weights", nil)), first)
        expect((meter.record(row("weights", 750_000_000)) ?? 0) > 0.70, "includes the vision layer")
        expectEqual(meter.record(row("weights", 1_300_000_000)), 0.99)
        expectEqual(meter.record(row(nil, nil)), 0.99)
    }
}
