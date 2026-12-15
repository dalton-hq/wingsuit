import Foundation

/// The harness must catch failures, or every other test is meaningless.
func harnessTests() {
    test("expect(false) records a failure with its message") {
        let before = Harness.current.count
        expect(false, "boom")
        let recorded = Harness.current.count - before
        let message = Harness.current.last?.message
        Harness.current.removeLast(recorded)  // keep this test itself green
        expectEqual(recorded, 1)
        expectEqual(message, "boom")
    }

    test("expectEqual on different values records both") {
        let before = Harness.current.count
        expectEqual("a", "b")
        let recorded = Harness.current.count - before
        let message = Harness.current.last?.message
        Harness.current.removeLast(recorded)
        expectEqual(recorded, 1)
        expectEqual(message, "expected a == b")
    }

    test("passing expectations record nothing") {
        let before = Harness.current.count
        expect(true, "never shown")
        expectEqual(3, 3)
        expectEqual(Harness.current.count, before)
    }
}
