import Foundation

/// Proves the harness itself works and that `argv[1]` points at the repo root.
func smokeTests() {
    test("harness runs") {
        expectEqual(1 + 1, 2)
    }

    test("repo root is argv[1]") {
        let cargoToml = repoRoot.appendingPathComponent("Cargo.toml").path
        expect(FileManager.default.fileExists(atPath: cargoToml), "Cargo.toml at \(cargoToml)")
    }

    // proto/fixtures arrives with Task 3. Until it is in this checkout, skip instead of failing.
    let fixtures = repoRoot.appendingPathComponent("proto/fixtures").path
    if FileManager.default.fileExists(atPath: repoRoot.appendingPathComponent("proto").path) {
        test("repo root has proto fixtures") {
            expect(FileManager.default.fileExists(atPath: fixtures), "fixtures dir")
        }
    } else {
        skip("repo root has proto fixtures", because: "proto/ is not in this checkout yet (Task 3)")
    }
}
