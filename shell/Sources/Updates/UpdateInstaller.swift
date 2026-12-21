import CryptoKit
import Foundation
import Security

enum UpdateStep: Equatable, Sendable {
    case downloading(DownloadProgress?, full: Bool = false)
    case preparing
}

/// Both updater ZIPs produce the same signed app. Never run a downloaded installer.
enum UpdateInstaller {
    enum Problem: LocalizedError {
        case untrusted, invalid, location, signing, changed, swap, restore
        var errorDescription: String? {
            switch self {
            case .untrusted: return "Wingsuit couldn’t verify this download. Check for a newer release."
            case .invalid: return "This release doesn’t contain a compatible Wingsuit app."
            case .location: return "Open Wingsuit from a writable Applications folder to update."
            case .signing: return "This update couldn’t preserve Wingsuit’s signing identity. Your installed app hasn’t changed."
            case .changed: return "Wingsuit changed on disk. Reopen it and check again."
            case .swap: return "Couldn’t replace Wingsuit. Check the app folder’s permissions."
            case .restore: return "Couldn’t restore Wingsuit. Reinstall it from the latest release."
            }
        }
    }

    static func authenticate(_ archive: Data, signature: Data, publicKey: Data) throws {
        guard let key = try? Curve25519.Signing.PublicKey(rawRepresentation: publicKey),
              key.isValidSignature(signature, for: archive) else { throw Problem.untrusted }
    }

    static func accepts(_ info: [String: Any], version: String, key: Data, pinned: Data) -> Bool {
        guard info["CFBundleIdentifier"] as? String == "dev.wingsuit.app",
              info["CFBundleExecutable"] as? String == "Wingsuit",
              info["CFBundleShortVersionString"] as? String == version, key == pinned,
              let minimum = info["LSMinimumSystemVersion"] as? String else { return false }
        let os = ProcessInfo.processInfo.operatingSystemVersion
        let system = "\(os.majorVersion).\(os.minorVersion).\(os.patchVersion)"
        return minimum.compare(system, options: .numeric) != .orderedDescending
    }

    private static func key(in app: URL) throws -> Data {
        let file = app.appendingPathComponent("Contents/Resources/UpdateKey.pub")
        guard let text = try? String(contentsOf: file, encoding: .utf8),
              let bytes = Data(base64Encoded: text.trimmingCharacters(in: .newlines)), bytes.count == 32
        else { throw Problem.untrusted }
        return bytes
    }

    private static func run(_ tool: String, _ arguments: [String]) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: tool)
        process.arguments = arguments
        process.environment = ["PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": NSHomeDirectory()]
        try process.run()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else { throw Problem.invalid }
    }

    /// macOS tracks permissions by designated requirement. Developer ID certificates can
    /// renew while the bundle ID and team stay the same. Only a source build needs a local key.
    static func preserveIdentity(of app: URL, in next: URL, signLocally: () throws -> Void) throws {
        var code: SecStaticCode?
        var data: CFDictionary?
        guard SecStaticCodeCreateWithPath(app as CFURL, [], &code) == errSecSuccess, let code,
              SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &data) == errSecSuccess,
              let info = data as? [String: Any],
              let flags = info[kSecCodeInfoFlags as String] as? UInt32 else { throw Problem.signing }
        // An old ad-hoc download has only a build hash. Allow its first signed update.
        if SecCodeSignatureFlags(rawValue: flags).contains(.adhoc) { return }

        var requirement: SecRequirement?
        guard SecCodeCopyDesignatedRequirement(code, [], &requirement) == errSecSuccess, let requirement
        else { throw Problem.signing }
        let checks = SecCSFlags(rawValue: kSecCSStrictValidate | kSecCSCheckAllArchitectures | kSecCSCheckNestedCode)
        func matches(_ expected: SecRequirement, flags: SecCSFlags) throws -> Bool {
            var candidate: SecStaticCode?
            guard SecStaticCodeCreateWithPath(next as CFURL, [], &candidate) == errSecSuccess, let candidate
            else { throw Problem.signing }
            let result = SecStaticCodeCheckValidity(candidate, flags, expected)
            guard result == errSecSuccess || result == errSecCSReqFailed else { throw Problem.signing }
            return result == errSecSuccess
        }
        if try matches(requirement, flags: checks) { return }

        // Only the two self-issued identities have a fallback. Validate the installed
        // bundle before trusting either its signing scripts or its interim marker.
        var name: CFString?
        guard info[kSecCodeInfoTeamIdentifier as String] == nil,
              info[kSecCodeInfoIdentifier as String] as? String == "dev.wingsuit.app",
              let certs = info[kSecCodeInfoCertificates as String] as? [SecCertificate], certs.count == 1,
              let issuer = SecCertificateCopyNormalizedIssuerSequence(certs[0]),
              SecCertificateCopyNormalizedSubjectSequence(certs[0]) == issuer,
              SecCertificateCopyCommonName(certs[0], &name) == errSecSuccess, let name = name as String?,
              SecStaticCodeCheckValidity(code, checks, requirement) == errSecSuccess else { throw Problem.signing }
        if name == "Wingsuit Dev" {
            // A locally re-signed download may also carry the interim marker. Keep
            // the original designated requirement, which pins this Mac’s certificate.
            do { try signLocally() } catch { throw Problem.signing }
            guard try matches(requirement, flags: checks) else { throw Problem.signing }
            return
        }
        let marker = app.appendingPathComponent("Contents/Resources/InterimSigner.sha1")
        guard marker.resolvingSymlinksInPath().path == marker.path,
              try acceptsInterimMigration(name: name, leaf: SecCertificateCopyData(certs[0]) as Data,
                                          pin: try? Data(contentsOf: marker), matches: {
                  try matches($0, flags: checks.union(.noNetworkAccess))
              }) else { throw Problem.signing }
    }

    /// Only after ZIP authentication. The interim publisher predates our first Apple team.
    /// After migration, the Developer ID requirement above binds updates to that team.
    static func acceptsInterimMigration(name: String, leaf: Data, pin: Data?,
                                        matches: (SecRequirement) throws -> Bool) throws -> Bool {
        guard name == "Wingsuit Interim", let pin, pin.count == 41 else { return false }
        // Match the fingerprint format used by macOS for a self-signed certificate.
        let fingerprint = Insecure.SHA1.hash(data: leaf).map { String(format: "%02x", $0) }.joined()
        guard String(data: pin, encoding: .ascii)?.lowercased() == fingerprint + "\n" else { return false }
        let policy = """
            identifier "dev.wingsuit.app" and anchor apple generic and
            certificate 1[field.1.2.840.113635.100.6.2.6] exists and
            certificate leaf[field.1.2.840.113635.100.6.1.13] exists and notarized
            """
        var requirement: SecRequirement?
        guard SecRequirementCreateWithString(policy as CFString, [], &requirement) == errSecSuccess, let requirement
        else { throw Problem.signing }
        return try matches(requirement)
    }

    typealias Download = (URL, URL, (DownloadProgress) -> Void) async throws -> Data

    static func prepare(_ release: AppRelease,
                        progress: @escaping @Sendable (UpdateStep) -> Void = { _ in }) async throws -> StagedUpdate {
        try await prepare(release, app: Bundle.main.bundleURL,
                          runningBuild: Bundle.main.infoDictionary?["WingsuitBuildID"] as? String,
                          download: ReleaseFeed.download, progress: progress)
    }

    /// Only a mismatch with the local runtime warrants another download. A signature or
    /// bundle verification failure stops the update, as does cancelling either attempt.
    static func prepare(_ release: AppRelease, app: URL, runningBuild: String?, download: Download,
                        progress: @escaping @Sendable (UpdateStep) -> Void = { _ in }) async throws -> StagedUpdate {
        func attempt(compact: Bool, fallback: Bool = false) async throws -> StagedUpdate {
            try Task.checkCancellation()
            let stage = try StagedUpdate(app: app, runningBuild: runningBuild, version: release.version)
            if fallback { progress(.downloading(nil, full: true)) }
            let signature = try await download(release.archiveURL(compact: compact), stage.archive) {
                progress(.downloading($0, full: fallback))
            }
            try Task.checkCancellation()
            progress(.preparing)
            try unpack(stage, signature: signature, compact: compact)
            return stage
        }
        let shader = app.appendingPathComponent("Contents/Resources/mlx.metallib")
        if release.hasCompact, FileManager.default.fileExists(atPath: shader.path) {
            do { return try await attempt(compact: true) }
            catch RuntimeReuse.Mismatch.localFiles {
                return try await attempt(compact: false, fallback: true)
            }
        }
        return try await attempt(compact: false)
    }

    static func unpack(_ stage: StagedUpdate, signature: Data, compact: Bool = false) throws {
        let app = stage.app
        let pin = try key(in: app)
        let zip = stage.archive
        try authenticate(Data(contentsOf: zip, options: .mappedIfSafe), signature: signature, publicKey: pin)
        try run("/usr/bin/ditto", ["-x", "-k", zip.path, stage.folder.path])
        try FileManager.default.removeItem(at: zip)
        if compact { try RuntimeReuse.restore(stage) }
        try Task.checkCancellation()
        let next = stage.candidate
        let plist = next.appendingPathComponent("Contents/Info.plist")
        guard let info = try PropertyListSerialization.propertyList(from: Data(contentsOf: plist), format: nil)
                as? [String: Any], accepts(info, version: stage.version, key: try key(in: next), pinned: pin)
        else { throw Problem.invalid }
        for name in ["Wingsuit", "wingsuit-core"] {
            let binary = next.appendingPathComponent("Contents/MacOS/\(name)")
            guard binary.resolvingSymlinksInPath().path == binary.path,
                  FileManager.default.isExecutableFile(atPath: binary.path) else { throw Problem.invalid }
        }
        let verify = ["--verify", "--deep", "--strict", next.path]
        try run("/usr/bin/codesign", verify)
        try preserveIdentity(of: app, in: next) {
            let scripts = app.appendingPathComponent("Contents/Resources/UpdateSigning")
            try run("/bin/bash", [scripts.appendingPathComponent("sign.sh").path, next.path, "dev.wingsuit.app",
                                  scripts.appendingPathComponent("Wingsuit.entitlements").path])
            try run("/usr/bin/codesign", verify)
        }
    }

    /// Both directories are on the same volume. There is no interval without a working CLI or app.
    static func replace(_ app: URL, with candidate: URL, start: () throws -> Void) throws {
        try swap(app, candidate)
        do { try start() } catch {
            do { try swap(app, candidate) } catch { throw Problem.restore }
            throw error
        }
    }

    fileprivate static func swap(_ installed: URL, _ staged: URL) throws {
        // Anchor both paths in the same directory. System aliases such as /var can lead
        // to this directory, but no link inside it may redirect either side of the swap.
        let parent = installed.deletingLastPathComponent().path
        guard staged.path.hasPrefix(parent + "/") else { throw Problem.swap }
        let relative = String(staged.path.dropFirst(parent.count + 1))
        let fd = open(parent, O_RDONLY | O_DIRECTORY | O_NOFOLLOW)
        guard fd >= 0 else { throw Problem.swap }
        defer { close(fd) }
        guard renameatx_np(fd, installed.lastPathComponent, fd, relative,
                           UInt32(RENAME_SWAP | RENAME_NOFOLLOW_ANY | RENAME_RESOLVE_BENEATH)) == 0
        else { throw Problem.swap }
    }

    /// The old executable runs this mode from the private staging folder after the swap.
    /// Infer both paths from that bundle. No path to replace or remove comes from argv.
    static func relaunch(_ args: [String], oldBundle: URL = Bundle.main.bundleURL,
                         launch: (URL) throws -> Void = { try run("/usr/bin/open", ["-g", "-n", $0.path]) }) -> Int32 {
        let previous = oldBundle.resolvingSymlinksInPath()
        let folder = previous.deletingLastPathComponent().deletingLastPathComponent()
        let name = folder.lastPathComponent
        guard args.count == 4, let parent = pid_t(args[2]), parent > 1, let core = pid_t(args[3]), core >= 0,
              name.hasPrefix(StagedUpdate.prefix), UUID(uuidString: String(name.dropFirst(StagedUpdate.prefix.count))) != nil,
              previous.path == folder.appendingPathComponent(StagedUpdate.path).path else { return 1 }
        let app = folder.deletingLastPathComponent().appendingPathComponent("Wingsuit.app")
        let start = nowNs()
        while kill(parent, 0) == 0 || (core > 1 && kill(core, 0) == 0) {
            if nowNs() - start > 20_000_000_000 { return 1 }
            usleep(100_000)
        }
        do {
            do { try launch(app) } catch {
                try swap(app, previous)
                try launch(app)
            }
            try FileManager.default.removeItem(at: folder)
            return 0
        } catch { return 1 }
    }
}

/// Owns the uninstalled files until the relaunch process takes over. Cancellation or a busy
/// app releases them without leaving a waiting restart behind.
final class StagedUpdate {
    static let prefix = ".wingsuit-update-"
    static let path = "Wingsuit/Wingsuit.app"
    let app, folder: URL
    let version: String
    var archive: URL { folder.appendingPathComponent("update.zip") }
    var candidate: URL { folder.appendingPathComponent(Self.path) }
    private let original: Data
    private var handedOff = false

    init(app: URL, runningBuild: String?, version: String) throws {
        self.version = version
        self.app = app.resolvingSymlinksInPath()
        let parent = self.app.deletingLastPathComponent()
        guard self.app.lastPathComponent == "Wingsuit.app", !self.app.pathComponents.contains("AppTranslocation"),
              FileManager.default.isWritableFile(atPath: parent.path) else { throw UpdateInstaller.Problem.location }
        original = try Data(contentsOf: app.appendingPathComponent("Contents/Info.plist"))
        guard let runningBuild,
              let info = try PropertyListSerialization.propertyList(from: original, format: nil) as? [String: Any],
              info["WingsuitBuildID"] as? String == runningBuild,
              let installed = info["CFBundleShortVersionString"] as? String,
              try ReleaseFeed.newer(version, than: installed) else { throw UpdateInstaller.Problem.changed }
        folder = parent.appendingPathComponent(Self.prefix + UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700])
    }

    deinit {
        if !handedOff { try? FileManager.default.removeItem(at: folder) }
    }

    func install(core: pid_t?) throws {
        guard try Data(contentsOf: app.appendingPathComponent("Contents/Info.plist")) == original
        else { throw UpdateInstaller.Problem.changed }
        do {
            try UpdateInstaller.replace(app, with: candidate) {
                let helper = Process()
                helper.executableURL = candidate.appendingPathComponent("Contents/MacOS/Wingsuit")
                helper.arguments = ["--relaunch-update", String(getpid()), String(core ?? 0)]
                try helper.run()
            }
            handedOff = true
        } catch UpdateInstaller.Problem.restore {
            // The original is still in the staging directory. Keep it for recovery.
            handedOff = true
            throw UpdateInstaller.Problem.restore
        }
    }
}
