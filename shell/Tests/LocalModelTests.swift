import Foundation

func localModelTests() {
    let base: [String: JSONValue] = [
        "privacy.local_only": .bool(true), "models.ollama_url": .string(LocalPlan.endpoint),
        "models.local_plan": .string("qwen3.5:4b"), "models.local_deep": .string("qwen3.5:4b")
    ]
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
    }
    test("local setup shows bounded progress even without a total") {
        let partial = LocalModels.Pull(status: nil, error: nil, total: 100, completed: 56)
        expectEqual(partial.fraction, 0.56)
        expectEqual(LocalModels.Pull(status: nil, error: nil, total: 0, completed: 56).fraction, nil)
        expectEqual(LocalModels.Pull(status: nil, error: nil, total: 50, completed: 56).fraction, 1)
    }
}
