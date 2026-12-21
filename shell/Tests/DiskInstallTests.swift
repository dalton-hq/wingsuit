import Foundation

func diskInstallTests() {
    let fs = FileManager.default
    func scratch() -> URL { fs.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent(UUID().uuidString) }

    test("disk install recognizes only the read-only image layout or a translocated download") {
        let root = scratch()
        defer { try? fs.removeItem(at: root) }
        try fs.createDirectory(at: root, withIntermediateDirectories: true)
        let app = root.appendingPathComponent("Wingsuit.app")
        let link = root.appendingPathComponent("Applications")
        try fs.createSymbolicLink(atPath: link.path, withDestinationPath: "/Applications")
        expect(DiskInstall.isInstaller(app: app, root: root, readOnly: true), "our image")
        expect(!DiskInstall.isInstaller(app: app, root: root, readOnly: false), "writable copy")
        expect(!DiskInstall.isInstaller(app: app, root: root.deletingLastPathComponent(), readOnly: true), "other mount")
        try fs.removeItem(at: link)
        try fs.createSymbolicLink(atPath: link.path, withDestinationPath: "/tmp")
        expect(!DiskInstall.isInstaller(app: app, root: root, readOnly: true), "unexpected link")
        let translocated = root.appendingPathComponent("AppTranslocation/\(UUID())")
        let isolated = translocated.appendingPathComponent("d/Wingsuit.app")
        expect(DiskInstall.isInstaller(app: isolated, root: translocated, readOnly: true), "isolated launch")
        expect(!DiskInstall.isInstaller(app: isolated, root: translocated, readOnly: false), "ordinary folder")
        expect(DiskInstall.current() == nil, "test binary must never enter the installer")
    }

    test("disk install stages and verifies a signed copy, respects an existing install and never replaces it") {
        let root = scratch()
        defer { try? fs.removeItem(at: root) }
        let app = root.appendingPathComponent("Install Wingsuit/Wingsuit.app")
        let system = root.appendingPathComponent("Applications")
        let alias = root.appendingPathComponent("alias")
        let home = alias.appendingPathComponent("Home/Applications")
        let mac = app.appendingPathComponent("Contents/MacOS")
        try fs.createDirectory(at: mac, withIntermediateDirectories: true)
        // Some system parents (e.g. /tmp) are aliases. Only Applications and its contents
        // must be free of symlinks.
        try fs.createSymbolicLink(at: alias, withDestinationURL: root)
        try fs.createDirectory(at: home.deletingLastPathComponent(), withIntermediateDirectories: true)
        for binary in ["Wingsuit", "wingsuit-core"] {
            try fs.copyItem(at: URL(fileURLWithPath: "/usr/bin/true"), to: mac.appendingPathComponent(binary))
        }
        func signBuild(_ id: String) throws {
            let info = ["CFBundleIdentifier": "dev.wingsuit.app", "CFBundleExecutable": "Wingsuit",
                        "CFBundleShortVersionString": "1.2.3", "LSMinimumSystemVersion": "26.0",
                        "WingsuitBuildID": id, "CFBundlePackageType": "APPL"]
            try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0)
                .write(to: app.appendingPathComponent("Contents/Info.plist"))
            let sign = Process()
            sign.executableURL = repoRoot.appendingPathComponent("shell/scripts/sign.sh")
            sign.arguments = [app.path, "dev.wingsuit.app"]
            sign.environment = ["WINGSUIT_AD_HOC": "1", "PATH": "/usr/bin:/bin", "HOME": root.path]
            try sign.run()
            sign.waitUntilExit()
            expectEqual(sign.terminationStatus, 0)
        }
        try signBuild("test")
        let attribute = "dev.wingsuit.install-test"
        var marker: UInt8 = 42
        expectEqual(setxattr(app.path, attribute, &marker, 1, 0, 0), 0)

        func plan() -> DiskInstall { DiskInstall(app: app, system: system, user: home) }
        let userInstall = plan()
        expectEqual(userInstall.destination.path, home.appendingPathComponent("Wingsuit.app").path)
        expect(!userInstall.existing && !fs.fileExists(atPath: home.path), "no writes before consent")
        try fs.createDirectory(at: system, withIntermediateDirectories: false)
        let global = plan()
        expectEqual(global.destination.path, system.appendingPathComponent("Wingsuit.app").path)
        let installed = try userInstall.install()
        expectEqual(installed.path, userInstall.destination.path)
        marker = 0
        expectEqual(getxattr(installed.path, attribute, &marker, 1, 0, 0), 1)
        expectEqual(marker, 42, "preserve extended attributes")
        expect(plan().existing, "find existing user copy even when system folder is writable")
        expectEqual(try plan().openExisting().path, installed.path)
        expect((try? userInstall.install()) == nil, "refuse late conflict")
        expectEqual(try fs.contentsOfDirectory(atPath: home.path), ["Wingsuit.app"])

        try Data("changed".utf8).write(to: installed.appendingPathComponent("Contents/MacOS/wingsuit-core"))
        expect((try? plan().openExisting()) == nil, "do not open a tampered app")
        try fs.removeItem(at: installed)
        try fs.createSymbolicLink(at: installed, withDestinationURL: app)
        expect((try? plan().openExisting()) == nil, "do not open a redirected app")
        try fs.removeItem(at: installed)
        try signBuild("other")
        expect((try? global.install()) == nil, "the user chose the original build")
        let newBuild = plan()
        try Data().write(to: mac.appendingPathComponent("wingsuit-core"))
        expect((try? newBuild.install()) == nil, "do not install a damaged app")
        expectEqual(try fs.contentsOfDirectory(atPath: system.path), [], "no partial files")
    }

    test("disk install will not redirect an install through a symbolic link") {
        let root = scratch()
        defer { try? fs.removeItem(at: root) }
        let target = root.appendingPathComponent("elsewhere")
        let home = root.appendingPathComponent("Applications")
        let system = root.appendingPathComponent("System")
        try fs.createDirectory(at: target, withIntermediateDirectories: true)
        try fs.createSymbolicLink(at: home, withDestinationURL: target)
        let plan = DiskInstall(app: root.appendingPathComponent("Wingsuit.app"), system: system, user: home)
        do {
            _ = try plan.install()
            expect(false, "refuse linked destination")
        } catch CocoaError.fileWriteNoPermission {}
        expectEqual(try fs.contentsOfDirectory(atPath: target.path), [])
    }
}
