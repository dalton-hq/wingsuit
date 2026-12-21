import Foundation
import Security

/// A launch from the download should install the app before asking for any Mac permissions.
/// Planning is read-only. Only the explicit Install action writes to Applications.
struct DiskInstall {
    private let app: URL
    private let originalInfo: Data?
    let destination: URL
    let existing: Bool

    static func current(app: URL = Bundle.main.bundleURL,
                        system: URL = URL(fileURLWithPath: "/Applications"),
                        user: URL = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Applications"))
        -> DiskInstall? {
        guard app.lastPathComponent == "Wingsuit.app",
              let volume = try? app.resourceValues(forKeys: [.volumeURLKey, .volumeIsReadOnlyKey]),
              let root = volume.volume, isInstaller(app: app, root: root, readOnly: volume.volumeIsReadOnly == true),
              FileManager.default.isExecutableFile(atPath: app.appendingPathComponent("Contents/Helpers/ollama").path)
        else { return nil }
        return DiskInstall(app: app, system: system, user: user)
    }

    static func isInstaller(app: URL, root: URL, readOnly: Bool) -> Bool {
        guard readOnly else { return false }
        // macOS may isolate a downloaded app on its own read-only mount without its siblings.
        if app.pathComponents.contains("AppTranslocation") { return true }
        let parent = app.deletingLastPathComponent()
        guard parent.path == root.path else { return false }
        let link = parent.appendingPathComponent("Applications")
        return (try? FileManager.default.destinationOfSymbolicLink(atPath: link.path)) == "/Applications"
    }

    init(app: URL, system: URL, user: URL) {
        self.app = app
        originalInfo = try? Data(contentsOf: app.appendingPathComponent("Contents/Info.plist"))
        let fs = FileManager.default
        let personal = user.appendingPathComponent("Wingsuit.app")
        let shared = system.appendingPathComponent("Wingsuit.app")
        if let installed = [personal, shared].first(where: { fs.fileExists(atPath: $0.path) }) {
            destination = installed
            existing = true
        } else {
            destination = fs.isWritableFile(atPath: system.path) ? shared : personal
            existing = false
        }
    }

    /// Match the running download's designated requirement, not just the name on disk.
    /// For Developer ID this permits a different version from the same Apple team.
    private func verify(_ relative: String, in fd: Int32) throws {
        for name in ["Wingsuit", "wingsuit-core"] {
            let path = relative + "/Contents/MacOS/" + name
            guard faccessat(fd, path, X_OK, AT_SYMLINK_NOFOLLOW_ANY | AT_RESOLVE_BENEATH) == 0
            else { throw CocoaError(.executableNotLoadable) }
        }
        let candidate = destination.deletingLastPathComponent().appendingPathComponent(relative)
        let plist = try Data(contentsOf: candidate.appendingPathComponent("Contents/Info.plist"))
        var source: SecStaticCode?
        var copy: SecStaticCode?
        var requirement: SecRequirement?
        let flags = SecCSFlags(rawValue: kSecCSStrictValidate | kSecCSCheckAllArchitectures | kSecCSCheckNestedCode)
        guard existing || plist == originalInfo,
              SecStaticCodeCreateWithPath(app as CFURL, [], &source) == errSecSuccess, let source,
              SecCodeCopyDesignatedRequirement(source, [], &requirement) == errSecSuccess, let requirement,
              SecStaticCodeCreateWithPath(candidate as CFURL, [], &copy) == errSecSuccess, let copy,
              SecStaticCodeCheckValidity(copy, flags, requirement) == errSecSuccess,
              let info = try PropertyListSerialization.propertyList(from: plist, format: nil) as? [String: Any],
              info["CFBundleIdentifier"] as? String == "dev.wingsuit.app",
              info["CFBundleExecutable"] as? String == "Wingsuit",
              info["CFBundleShortVersionString"] is String, info["WingsuitBuildID"] is String
        else { throw CocoaError(.executableNotLoadable) }
    }

    func openExisting() throws -> URL {
        guard existing else { throw CocoaError(.fileNoSuchFile) }
        let fd = open(destination.deletingLastPathComponent().path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW)
        guard fd >= 0 else { throw CocoaError(.fileReadNoPermission) }
        defer { close(fd) }
        try verify(destination.lastPathComponent, in: fd)
        return destination
    }

    func install() throws -> URL {
        guard !existing else { throw CocoaError(.fileWriteFileExists) }
        let fs = FileManager.default
        let folder = destination.deletingLastPathComponent()
        if !fs.fileExists(atPath: folder.path) {
            try fs.createDirectory(at: folder, withIntermediateDirectories: false)
        }
        let fd = open(folder.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW)
        guard fd >= 0 else { throw CocoaError(.fileWriteNoPermission) }
        defer { close(fd) }
        let stage = folder.appendingPathComponent(".wingsuit-install-\(UUID())")
        try fs.createDirectory(at: stage, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        defer { try? fs.removeItem(at: stage) }
        let candidate = stage.appendingPathComponent("Wingsuit.app")
        // Keep the app's metadata, including extended attributes and quarantine.
        let copy = Process()
        copy.executableURL = URL(fileURLWithPath: "/usr/bin/ditto")
        copy.arguments = ["--rsrc", "--extattr", "--qtn", app.path, candidate.path]
        copy.environment = ["PATH": "/usr/bin:/bin"]
        try copy.run()
        copy.waitUntilExit()
        guard copy.terminationStatus == 0 else { throw CocoaError(.fileWriteUnknown) }
        let relative = stage.lastPathComponent + "/Wingsuit.app"
        try verify(relative, in: fd)
        // An app appearing after the initial check must never be replaced.
        guard renameatx_np(fd, relative, fd, destination.lastPathComponent,
                           UInt32(RENAME_EXCL | RENAME_NOFOLLOW_ANY | RENAME_RESOLVE_BENEATH)) == 0
        else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
        return destination
    }
}
