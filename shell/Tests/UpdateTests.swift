import CryptoKit
import Foundation
import Security

func updateTests() {
    test("update authenticates the entire archive before unpacking anything") {
        let key = Curve25519.Signing.PrivateKey()
        let bytes = Data("Wingsuit.zip".utf8)
        let signature = try key.signature(for: bytes)
        let pin = key.publicKey.rawRepresentation
        try UpdateInstaller.authenticate(bytes, signature: signature, publicKey: pin)
        for (data, sig, pub) in [(bytes + Data([0]), signature, pin), (bytes, Data(), pin),
                                 (bytes, signature, Curve25519.Signing.PrivateKey().publicKey.rawRepresentation),
                                 (bytes, signature, Data())] {
            do {
                try UpdateInstaller.authenticate(data, signature: sig, publicKey: pub)
                expect(false, "untrusted archive accepted")
            } catch {}
        }
    }

    test("update requires the expected app identity, executable, version and future update key") {
        let pin = Data(repeating: 42, count: 32)
        let info = ["CFBundleIdentifier": "dev.wingsuit.app", "CFBundleExecutable": "Wingsuit",
                    "CFBundleShortVersionString": "1.3.0", "LSMinimumSystemVersion": "26.0"]
        expect(UpdateInstaller.accepts(info, version: "1.3.0", key: pin, pinned: pin), "valid bundle")
        for (key, invalid) in [("CFBundleIdentifier", "org.example"), ("CFBundleExecutable", "../tool"),
                               ("CFBundleShortVersionString", "1.1.0"), ("LSMinimumSystemVersion", "9999.0")] {
            var wrong = info
            wrong[key] = invalid
            expect(!UpdateInstaller.accepts(wrong, version: "1.3.0", key: pin, pinned: pin), key)
        }
        expect(!UpdateInstaller.accepts(info, version: "1.3.0", key: Data(), pinned: pin), "changed pin")
    }

    test("update swaps complete bundles and undoes the swap if relaunch fails") {
        let fs = FileManager.default
        let root = fs.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent("Update test \(UUID())")
        defer { try? fs.removeItem(at: root) }
        let app = root.appendingPathComponent("Wingsuit.app")
        let staged = root.appendingPathComponent("New/Wingsuit.app")
        for (url, marker) in [(app, "old"), (staged, "new")] {
            try fs.createDirectory(at: url, withIntermediateDirectories: true)
            try Data().write(to: url.appendingPathComponent(marker))
        }
        var attempted = false
        do {
            try UpdateInstaller.replace(app, with: staged) {
                attempted = true
                expect(fs.fileExists(atPath: app.appendingPathComponent("new").path), "new app in place")
                throw CocoaError(.executableLoad)
            }
            expect(false, "relaunch failed")
        } catch {}
        expect(attempted, "reached the relaunch step")
        expectEqual(try fs.contentsOfDirectory(atPath: app.path), ["old"])
        try UpdateInstaller.replace(app, with: staged) {}
        expectEqual(try fs.contentsOfDirectory(atPath: app.path), ["new"])
        expectEqual(try fs.contentsOfDirectory(atPath: staged.path), ["old"])
    }

    test("update relaunch opens only the installed path and restores the old app if macOS refuses") {
        let fs = FileManager.default
        let root = fs.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? fs.removeItem(at: root) }
        let app = root.appendingPathComponent("Wingsuit.app")
        let folder = root.appendingPathComponent(StagedUpdate.prefix + UUID().uuidString)
        let old = folder.appendingPathComponent(StagedUpdate.path)
        for (dir, file) in [(app, "new"), (old, "previous")] {
            try fs.createDirectory(at: dir, withIntermediateDirectories: true)
            try Data().write(to: dir.appendingPathComponent(file))
        }
        let args = ["Wingsuit", "--relaunch-update", String(Int32.max), "0"]
        var attempts = 0
        func launch(_ url: URL) throws {
            attempts += 1
            expectEqual(url.path, app.resolvingSymlinksInPath().path)
            if attempts == 1 { throw CocoaError(.executableLoad) }
            expectEqual(try fs.contentsOfDirectory(atPath: url.path), ["previous"])
        }
        expectEqual(UpdateInstaller.relaunch(args, oldBundle: app, launch: launch), 1)
        expectEqual(attempts, 0)
        expectEqual(UpdateInstaller.relaunch(args, oldBundle: old, launch: launch), 0)
        expectEqual(attempts, 2)
        expect(!fs.fileExists(atPath: folder.path), "removed only our temporary folder")
    }

    func withPackages(_ body: (URL, URL, Curve25519.Signing.PrivateKey, Data) throws -> Void) throws {
        let fs = FileManager.default
        let root = fs.temporaryDirectory.appendingPathComponent("Wingsuit update \(UUID())")
        defer { try? fs.removeItem(at: root) }
        let app = root.appendingPathComponent("Wingsuit.app")
        let package = root.appendingPathComponent("Wingsuit")
        let next = package.appendingPathComponent("Wingsuit.app")
        let zip = root.appendingPathComponent("release.zip")
        let signer = Curve25519.Signing.PrivateKey()
        func run(_ path: String, _ args: [String]) throws {
            let tool = Process()
            tool.executableURL = URL(fileURLWithPath: path)
            tool.arguments = args
            tool.environment = ["WINGSUIT_AD_HOC": "1", "PATH": "/usr/bin:/bin", "HOME": root.path]
            try tool.run()
            tool.waitUntilExit()
            guard tool.terminationStatus == 0 else { throw CocoaError(.executableLoad) }
        }
        for (url, version) in [(app, "0.1.0"), (next, "0.2.0")] {
            let mac = url.appendingPathComponent("Contents/MacOS")
            let resources = url.appendingPathComponent("Contents/Resources")
            try fs.createDirectory(at: mac, withIntermediateDirectories: true)
            try fs.createDirectory(at: resources, withIntermediateDirectories: true)
            try Data("shader".utf8).write(to: resources.appendingPathComponent("mlx.metallib"))
            for name in ["Wingsuit", "wingsuit-core"] {
                try fs.copyItem(at: URL(fileURLWithPath: "/usr/bin/true"), to: mac.appendingPathComponent(name))
            }
            try signer.publicKey.rawRepresentation.base64EncodedData().write(to: resources.appendingPathComponent("UpdateKey.pub"))
            let info = ["CFBundleIdentifier": "dev.wingsuit.app", "CFBundleExecutable": "Wingsuit",
                        "CFBundleShortVersionString": version, "LSMinimumSystemVersion": "26.0",
                        "WingsuitBuildID": version, "CFBundlePackageType": "APPL"]
            try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0)
                .write(to: url.appendingPathComponent("Contents/Info.plist"))
            try run(repoRoot.appendingPathComponent("shell/scripts/sign.sh").path, [url.path, "dev.wingsuit.app"])
        }
        try run("/usr/bin/ditto", ["-c", "-k", "--keepParent", package.path, zip.path])
        try body(app, package, signer, Data(contentsOf: zip))
    }

    test("update checks the publisher's designated requirement and never re-signs a mismatch") {
        // These share a signing certificate but have distinct designated requirements.
        let original = URL(fileURLWithPath: "/usr/bin/true")
        let other = URL(fileURLWithPath: "/usr/bin/false")
        func mustNotSign() { expect(false, "used a local identity for a publisher-signed app") }
        try UpdateInstaller.preserveIdentity(of: original, in: original, signLocally: mustNotSign)
        try withPackages { legacy, _, _, _ in
            try UpdateInstaller.preserveIdentity(of: legacy, in: original, signLocally: mustNotSign)
            for candidate in [other, legacy] {
                do {
                    try UpdateInstaller.preserveIdentity(of: original, in: candidate, signLocally: mustNotSign)
                    expect(false, "accepted a different identity or ad-hoc downgrade")
                } catch UpdateInstaller.Problem.signing {}
            }
        }
    }

    test("update only migrates the pinned interim identity to notarized Developer ID") {
        let leaf = Data("abc".utf8)
        let hash = "A9993E364706816ABA3E25717850C26C9CD0D89D"
        let pin = Data((hash + "\n").utf8)
        func allowed(_ marker: Data?, name: String = "Wingsuit Interim", verified: Bool = true) throws -> Bool {
            try UpdateInstaller.acceptsInterimMigration(name: name, leaf: leaf, pin: marker) { requirement in
                var text: CFString?
                expectEqual(SecRequirementCopyString(requirement, [], &text), errSecSuccess)
                for term in ["identifier \"dev.wingsuit.app\"", "anchor apple generic", "notarized",
                             "certificate 1[field.1.2.840.113635.100.6.2.6]",
                             "certificate leaf[field.1.2.840.113635.100.6.1.13]"] {
                    expect((text as String?)?.contains(term) == true, "missing " + term)
                }
                return verified
            }
        }
        expect(try allowed(pin), "verified publisher transition")
        expect(try allowed(Data((hash.lowercased() + "\n").utf8)), "lowercase pin")
        expect(try !allowed(pin, verified: false), "a self-signed or unnotarized candidate cannot migrate")
        expect(try !allowed(pin, name: "Wingsuit Dev"), "local re-signing keeps its identity even with a marker")
        expect(try !allowed(pin, name: "Developer ID Application"), "no reverse migration")
        expect(try !allowed(nil), "missing pin")
        for bad in [hash, hash + "\r\n", hash + "\n\n", String(repeating: "a", count: 40) + "\n",
                    "g" + hash.dropFirst() + "\n"] {
            expect(try !allowed(Data(bad.utf8)), "invalid pin: " + bad)
        }
    }

    test("update stages a signed package in isolation and refuses to overwrite a different install") {
        try withPackages { app, _, signer, archive in
            let fs = FileManager.default
            let signature = try signer.signature(for: archive)
            do {
                let update = try StagedUpdate(app: app, runningBuild: "0.1.0", version: "0.2.0")
                try archive.write(to: update.archive)
                do {
                    try UpdateInstaller.unpack(update, signature: Data(repeating: 0, count: 64))
                    expect(false, "untrusted file accepted")
                } catch UpdateInstaller.Problem.untrusted {}
                expect(!fs.fileExists(atPath: update.candidate.path), "reject before extraction")
            }
            func stage(_ build: String) throws -> StagedUpdate {
                let update = try StagedUpdate(app: app, runningBuild: build, version: "0.2.0")
                try archive.write(to: update.archive)
                try UpdateInstaller.unpack(update, signature: signature)
                expect(!fs.fileExists(atPath: update.archive.path), "archive removed after verification and extraction")
                return update
            }
            expect((try? stage("other")) == nil, "changed before download started")
            var prepared: StagedUpdate? = try stage("0.1.0")
            let folder = prepared!.folder
            expect(fs.isExecutableFile(atPath: prepared!.candidate.appendingPathComponent("Contents/MacOS/wingsuit-core").path),
                   "CLI staged beside the matching app")
            try Data().write(to: app.appendingPathComponent("Contents/Info.plist"))
            do {
                try prepared!.install(core: nil)
                expect(false, "installed over an app that changed during staging")
            } catch UpdateInstaller.Problem.changed {}
            prepared = nil
            expect(!fs.fileExists(atPath: folder.path), "temporary files removed")
        }
    }

    test("compact update verifies reused bytes and falls back only for incompatible local files") {
        try withPackages { app, package, signer, full in
            let fs = FileManager.default
            let path = "Resources/mlx.metallib"
            let shader = app.appendingPathComponent("Contents/" + path)
            let bytes = try Data(contentsOf: shader)
            let hash = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
            try fs.removeItem(at: package.appendingPathComponent("Wingsuit.app/Contents/" + path))
            func makeCompact(_ relative: String) throws -> Data {
                try JSONEncoder().encode([relative: hash]).write(to: package.appendingPathComponent("Reuse.json"))
                let zip = package.deletingLastPathComponent().appendingPathComponent("\(UUID()).zip")
                let tool = Process()
                tool.executableURL = URL(fileURLWithPath: "/usr/bin/ditto")
                tool.arguments = ["-c", "-k", "--keepParent", package.path, zip.path]
                try tool.run()
                tool.waitUntilExit()
                return try Data(contentsOf: zip)
            }
            let compact = try makeCompact(path)
            let future = try makeCompact("Helpers/future-tool")
            let done = DispatchSemaphore(value: 0)
            Task.detached {
                defer { done.signal() }
                let release = AppRelease(version: "0.2.0", tag: "v0.2.0", hasCompact: true)
                func check(_ payload: Data, expected: [Bool], invalid: Bool = false) async throws {
                    let steps = Locked<[UpdateStep]>([])
                    var requests = [Bool]()
                    defer { expectEqual(requests, expected) }
                    do {
                        let stage = try await UpdateInstaller.prepare(release, app: app, runningBuild: "0.1.0",
                            download: { url, file, report in
                                let prior = steps.with { $0.last }
                                if !requests.isEmpty {
                                    expectEqual(prior, .downloading(nil, full: true), "explain the full download")
                                }
                                report(DownloadProgress(received: 3, total: 6))
                                let small = url.lastPathComponent.hasSuffix("-compact.zip")
                                requests.append(small)
                                let data = small ? payload : full
                                try data.write(to: file)
                                return try signer.signature(for: invalid ? Data() : data)
                            }, progress: { step in steps.with { $0.append(step) } })
                        expectEqual(steps.with { $0.last }, .preparing)
                        expect(!invalid, "bad signature accepted")
                        expectEqual(try Data(contentsOf: stage.candidate.appendingPathComponent("Contents/" + path)), bytes)
                    } catch UpdateInstaller.Problem.untrusted where invalid {
                        expectEqual(steps.with { $0.last }, .preparing, "stop reporting a download before verification")
                    }
                }
                do {
                    try await check(compact, expected: [true])
                    try await check(compact, expected: [true], invalid: true)
                    try await check(future, expected: [true, false])
                    try Data("edited".utf8).write(to: shader)
                    try await check(compact, expected: [true, false])
                    expectEqual(try Data(contentsOf: shader), Data("edited".utf8))
                    let other = package.deletingLastPathComponent().appendingPathComponent("other")
                    try bytes.write(to: other)
                    try fs.removeItem(at: shader)
                    try fs.createSymbolicLink(at: shader, withDestinationURL: other)
                    try await check(compact, expected: [true, false])
                    try fs.removeItem(at: shader)
                    try await check(compact, expected: [false])
                } catch { expect(false, "staging failed: \(error)") }
            }
            expect(done.wait(timeout: .now() + 15) == .success, "update timed out")
        }
    }
}

func updaterFlowTests() {
    test("update menu offers a simple check without naming the download service") {
        for phase in [AppUpdater.Phase.idle, .current, .failed("Offline")] {
            expectEqual(phase.menuTitle, "Check for Updates…")
        }
    }

    test("update blocks a restart during a task, decision, draft or voice turn") {
        var state = UIState()
        var session = ListenSession(mode: .always)
        var draft = false
        func ready() -> Bool { AppUpdater.restartBlocker(state, session: session, hasDraft: draft) == nil }
        expect(!ready(), "no core yet")
        state.connected = true
        expect(ready(), "always listening at rest")
        state.bar = BarState(kind: .idle, text: "Stopped")
        expect(ready(), "the stop acknowledgement may remain in raw state")
        state.workStartedNs = 1
        expect(!ready(), "in progress")
        state.workStartedNs = nil
        state.bar = BarState(kind: .waiting, text: "Which window?")
        expect(!ready(), "question")
        state.bar = BarState(kind: .waiting, text: "Copied.")
        expect(ready(), "passive receipt")
        state.bar = BarState(kind: .acting, text: "Sending")
        expect(!ready(), "activity before first agent")
        state.bar = BarState(kind: .idle, text: "")
        draft = true
        expect(!ready(), "unsent request")
        draft = false
        _ = session.pressed(tNs: 1)
        expect(!ready(), "pending press")
        _ = session.hotkey(.toggle, tNs: 2)
        expect(!ready(), "hands-free session")
    }

    test("update checks require opt-in and fresh cloud consent for background access") {
        let cloud: [String: JSONValue] = ["privacy.local_only": .bool(false), "privacy.cloud_consent": .bool(true)]
        let model = AppUpdater(version: "0.1.0", automatic: false)
        model.lookup = { _ in nil }
        model.configure(settings: cloud)
        expectEqual(model.phase, .idle)
        model.configure(settings: [:])
        model.automatic = true
        expectEqual(model.phase, .idle)
        model.configure(settings: ["privacy.local_only": .bool(false)])
        expectEqual(model.phase, .idle)
        model.configure(settings: SettingsSamples.values)
        expectEqual(model.phase, .idle)
        model.configure(settings: cloud)
        expectEqual(model.phase, .checking)
        model.configure(settings: [:])
        expectEqual(model.phase, .idle, "cancels a background check on disconnect")
        model.stop()
    }

    test("update check cancellation ignores stale results and lets the user retry") {
        let model = AppUpdater(version: "0.1.0", automatic: false)
        model.lookup = { _ in AppRelease(version: "0.2.0", tag: "v0.2.0") }
        model.perform()
        expectEqual(model.phase, .checking)
        model.cancel()
        expectEqual(model.phase, .idle)
        model.lookup = { _ in nil }
        model.perform()
        let start = nowNs()
        while model.phase == .checking, nowNs() - start < 2_000_000_000 {
            RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01))
        }
        expectEqual(model.phase, .current)
        model.stop()
    }

    test("update checks never install automatically and recheck activity after download") {
        let model = AppUpdater(version: "0.1.0", automatic: true)
        var checks = 0, downloads = 0, restarts = 0
        let release = AppRelease(version: "0.2.0", tag: "v0.2.0")
        model.lookup = { _ in checks += 1; return release }
        model.blocker = nil
        model.prepare = { _, _ in
            downloads += 1
            model.blocker = "Busy"
            return { restarts += 1 }
        }
        func waitForOffer() {
            let start = nowNs()
            while model.phase != .available(release), nowNs() - start < 2_000_000_000 {
                RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01))
            }
            expectEqual(model.phase, .available(release))
        }
        model.configure(settings: ["privacy.local_only": .bool(false), "privacy.cloud_consent": .bool(true)])
        model.perform()
        waitForOffer()
        expectEqual(checks, 1)
        expectEqual(downloads, 0)
        expectEqual(model.menuTitle, "Update to 0.2.0 and Restart")
        model.blocker = "Busy"
        expectEqual(model.menuTitle, "View Update…")
        model.perform()
        expectEqual(model.phase, .available(release))
        model.blocker = nil
        model.perform()
        model.perform()
        waitForOffer()
        expectEqual(downloads, 1)
        expectEqual(restarts, 0)
        model.blocker = nil
        model.perform()
        let start = nowNs()
        while restarts == 0, nowNs() - start < 2_000_000_000 {
            RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01))
        }
        expectEqual(restarts, 1)
        expectEqual(downloads, 1, "a task that started during the download should not force another download")
        model.stop()
    }

    test("update status names the version and explains a fallback without technical details") {
        let release = AppRelease(version: "1.0.1", tag: "v1.0.1")
        let bytes = DownloadProgress(received: 4_000_000, total: 8_000_000, bytesPerSecond: 1_000_000)
        func status(_ step: UpdateStep, blocker: String? = nil) -> UpdateStatus {
            UpdateStatus(version: "1.0.0", phase: .updating(release, step), blocker: blocker)
        }
        expectEqual(status(.downloading(bytes)).headline, "Downloading Wingsuit 1.0.1")
        expectEqual(status(.preparing).headline, "Preparing Wingsuit 1.0.1…")
        expectEqual(status(.preparing, blocker: "Finish your voice session first.").detail,
                    "Finish your voice session first.")
        expectEqual(status(.downloading(nil, full: true)).headline, "Downloading the full update")
        expectEqual(bytes.fraction, 0.5)
        expect(bytes.detail.contains(" of "), "show the amount downloaded and total")
        expect(bytes.detail.contains("/s"), "include measured speed")
        let unknown = DownloadProgress(received: 1024, total: nil)
        expect(!unknown.detail.contains(" of ") && !unknown.detail.contains("/s"), "omit unknown totals and rates")
    }

    test("update shows download progress, cancels cleanly and retries without another check") {
        let model = AppUpdater(version: "1.0.0", automatic: false)
        let release = AppRelease(version: "1.0.1", tag: "v1.0.1")
        var checks = 0, restarts = 0
        model.lookup = { _ in checks += 1; return release }
        model.blocker = nil
        func wait(for check: () -> Bool) {
            let start = nowNs()
            while !check(), nowNs() - start < 2_000_000_000 {
                RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01))
            }
            expect(check(), "timed out in \(model.phase)")
        }
        let bytes = DownloadProgress(received: 42, total: 100)
        var lateProgress: AppUpdater.Progress?
        model.prepare = { _, report in
            lateProgress = report
            report(.downloading(bytes))
            try await Task.sleep(nanoseconds: 5_000_000_000)
            return { restarts += 1 }
        }
        model.perform()
        wait { model.phase == .available(release) }
        model.perform()
        wait { model.phase == .updating(release, .downloading(bytes)) }
        model.cancel()
        expectEqual(model.phase, .available(release))
        model.prepare = { _, report in
            lateProgress?(.preparing)
            expectEqual(model.phase, .updating(release, .downloading(nil)), "ignore the previous download")
            report(.preparing)
            try await Task.sleep(nanoseconds: 5_000_000_000)
            return { restarts += 1 }
        }
        model.perform()
        wait { model.phase == .updating(release, .preparing) }
        model.cancel()
        expectEqual(checks, 1)
        expectEqual(restarts, 0)
        expectEqual(model.phase, .available(release))
    }
}
