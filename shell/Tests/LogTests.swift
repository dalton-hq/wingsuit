import Foundation

func logTests() {
    test("log subsystem is the bundle id") {
        expectEqual(Log.subsystem, "dev.wingsuit.app")
    }

    test("stderr line carries level, category and message") {
        expectEqual(Log.line(.info, category: "app", "started"), "wingsuit[app] info: started")
        expectEqual(Log.line(.error, category: "core", "socket closed"), "wingsuit[core] error: socket closed")
    }

    test("a Log keeps its category") {
        expectEqual(Log("ipc").category, "ipc")
    }
}
