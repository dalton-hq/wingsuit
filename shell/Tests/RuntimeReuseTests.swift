import CryptoKit
import Foundation

func runtimeReuseTests() {
    let library = "Frameworks/libonnxruntime.dylib"
    let prefix = Data(repeating: 1, count: 1_048_577)
    let tail = Data(repeating: 2, count: 128 * 1024)
    let published = prefix + tail
    let local = prefix + Data(repeating: 3, count: tail.count)

    func restore(_ installed: Data, tail: Data?, linked: Bool = false) throws -> Data {
        let fs = FileManager.default
        let root = fs.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? fs.removeItem(at: root) }
        let app = root.appendingPathComponent("Wingsuit.app")
        let source = app.appendingPathComponent("Contents/" + library)
        try fs.createDirectory(at: source.deletingLastPathComponent(), withIntermediateDirectories: true)
        try installed.write(to: source)
        defer { expectEqual(try? Data(contentsOf: source), installed, "installed runtime changed") }
        let info = ["CFBundleShortVersionString": "1.0.0", "WingsuitBuildID": "local"]
        try PropertyListEncoder().encode(info).write(to: app.appendingPathComponent("Contents/Info.plist"))
        let stage = try StagedUpdate(app: app, runningBuild: "local", version: "1.0.1")
        let target = stage.candidate.appendingPathComponent("Contents/" + library)
        try fs.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
        let digest = SHA256.hash(data: published).map { String(format: "%02x", $0) }.joined()
        try JSONEncoder().encode([library: digest]).write(to: stage.folder.appendingPathComponent("Wingsuit/Reuse.json"))
        if let tail {
            let file = stage.folder.appendingPathComponent("Wingsuit/ONNX.tail")
            if linked {
                let other = root.appendingPathComponent("other")
                try tail.write(to: other)
                try fs.createSymbolicLink(at: file, withDestinationURL: other)
            } else {
                try tail.write(to: file)
            }
        }
        try RuntimeReuse.restore(stage)
        return try Data(contentsOf: target)
    }

    test("compact update restores the published ONNX signature only in staging") {
        expectEqual(try restore(local, tail: tail), published)
        expectEqual(try restore(published, tail: tail), published)
        expectEqual(try restore(published, tail: nil), published)
    }

    test("compact update still requires the entire ONNX digest and falls back on mismatches") {
        for (source, suffix) in [(local, nil), (Data([9]) + local.dropFirst(), tail),
                                 (local, Data(repeating: 3, count: tail.count)), (Data([1]), tail)] {
            do {
                _ = try restore(source, tail: suffix)
                expect(false, "accepted incompatible runtime")
            } catch RuntimeReuse.Mismatch.localFiles {}
        }
    }

    test("compact update rejects malformed or linked ONNX tails") {
        for (suffix, linked) in [(tail.dropLast(), false), (tail + Data([0]), false), (tail, true)] {
            do {
                _ = try restore(published, tail: suffix, linked: linked)
                expect(false, "accepted invalid runtime tail")
            } catch UpdateInstaller.Problem.invalid {}
        }
    }
}
