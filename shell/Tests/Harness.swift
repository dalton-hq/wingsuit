import Foundation

// A tiny test harness: XCTest and SwiftPM are unusable with the Command Line Tools on this Mac,
// so `make -C shell test` builds the shell sources plus Tests/*.swift into one plain executable.
//
// Writing tests: put them in a `func fooTests()` in Tests/FooTests.swift, call `test(...)` inside it,
// and add `fooTests()` to the suite list in Tests/main.swift.

/// The repository root, passed by the Makefile as `argv[1]`. Falls back to the current directory.
let repoRoot: URL = {
    let args = CommandLine.arguments
    let path = args.count > 1 ? args[1] : FileManager.default.currentDirectoryPath
    return URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL
}()

/// A failed expectation inside the test that is running.
struct Failure {
    let message: String
    let file: StaticString
    let line: UInt
}

/// Results of the run so far. Tests run one at a time on the main thread.
enum Harness {
    static var passed = 0
    static var failed: [String] = []
    static var skipped = 0
    /// Failures recorded by `expect` while the current test body runs.
    static var current: [Failure] = []
    /// Only tests whose name contains this run (`make -C shell test FILTER=…`).
    static let filter: String? = ProcessInfo.processInfo.environment["SHELL_TEST_FILTER"].flatMap {
        $0.isEmpty ? nil : $0
    }

    /// Prints the summary and returns the process exit code: 0 only if nothing failed.
    static func finish() -> Int32 {
        print("\n\(passed) passed, \(failed.count) failed, \(skipped) skipped")
        for name in failed { print("  FAILED: \(name)") }
        return failed.isEmpty ? 0 : 1
    }
}

/// Runs `body` as one named test. A thrown error or any failed `expect` fails the test.
func test(_ name: String, _ body: () throws -> Void) {
    if let filter = Harness.filter, !name.contains(filter) { return }
    Harness.current = []
    var thrown: Error?
    do { try body() } catch { thrown = error }
    if let thrown {
        Harness.current.append(Failure(message: "threw \(thrown)", file: #file, line: #line))
    }
    if Harness.current.isEmpty {
        Harness.passed += 1
        print("ok    \(name)")
    } else {
        Harness.failed.append(name)
        print("FAIL  \(name)")
        for f in Harness.current { print("      \(f.file):\(f.line): \(f.message)") }
    }
    Harness.current = []
}

/// Records a test that was not run, with the reason.
func skip(_ name: String, because reason: String) {
    if let filter = Harness.filter, !name.contains(filter) { return }
    Harness.skipped += 1
    print("skip  \(name) (\(reason))")
}

/// Fails the running test with `msg` when `cond` is false.
func expect(_ cond: Bool, _ msg: @autoclosure () -> String, file: StaticString = #file, line: UInt = #line) {
    if !cond { Harness.current.append(Failure(message: msg(), file: file, line: line)) }
}

/// Fails the running test when `a != b`, showing both values.
func expectEqual<T: Equatable>(_ a: T, _ b: T, file: StaticString = #file, line: UInt = #line) {
    if a != b { Harness.current.append(Failure(message: "expected \(a) == \(b)", file: file, line: line)) }
}

/// `expectEqual` with a note on what is being compared.
func expectEqual<T: Equatable>(_ a: T, _ b: T, _ msg: String, file: StaticString = #file, line: UInt = #line) {
    if a != b { Harness.current.append(Failure(message: "\(msg): expected \(a) == \(b)", file: file, line: line)) }
}

/// Fails the running test when `a` and `b` differ by more than `accuracy`.
func expectEqual(_ a: Double, _ b: Double, accuracy: Double, _ msg: String = "",
                 file: StaticString = #file, line: UInt = #line) {
    if !(abs(a - b) <= accuracy) {
        Harness.current.append(Failure(message: "\(msg.isEmpty ? "" : msg + ": ")expected \(a) ≈ \(b)", file: file, line: line))
    }
}

/// SplitMix64: a seeded generator, so a random test that fails can be replayed with its seed.
struct SeededGenerator: RandomNumberGenerator {
    private var state: UInt64

    init(seed: UInt64) {
        state = seed
    }

    mutating func next() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }
}

/// The seed for a random test: `SHELL_TEST_SEED` when set, else a fresh one. Print it on failure.
func testSeed() -> UInt64 {
    if let s = ProcessInfo.processInfo.environment["SHELL_TEST_SEED"], let seed = UInt64(s) { return seed }
    return UInt64.random(in: 0...UInt64.max)
}
