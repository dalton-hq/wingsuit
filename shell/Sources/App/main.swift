import AppKit

// The menu-bar app. It must not ask for any permission at launch: no microphone, no event tap,
// no accessibility. LSUIElement in Info.plist makes it an accessory app (no Dock icon).
// AppController does the wiring; this file only picks the mode.

@main
final class WingsuitApp: NSObject, NSApplicationDelegate {
    private var controller: AppController?
    private var installer: InstallWindow?

    static func main() {
        // Command-line modes run and exit before any app setup: no status item, no window, no activation.
        let args = CommandLine.arguments
        if args.dropFirst().first == "--relaunch-update" {
            exit(UpdateInstaller.relaunch(args))
        }
        if let i = args.firstIndex(of: "--snapshot") {
            let out = i + 1 < args.count ? args[i + 1] : "build/snapshots"
            NSApplication.shared.setActivationPolicy(.prohibited)
            do {
                let files = try MainActor.assumeIsolated { try Snapshot.run(outDir: URL(fileURLWithPath: out)) }
                for file in files { print(file.path) }
                exit(0)
            } catch {
                FileHandle.standardError.write(Data("snapshot failed: \(error)\n".utf8))
                exit(1)
            }
        }
        if let i = args.firstIndex(of: "--app-icon") {
            // The iconset for AppIcon.icns, from the mark's one vector source (`make -C shell icon`).
            let out = i + 1 < args.count ? args[i + 1] : "build/AppIcon.iconset"
            NSApplication.shared.setActivationPolicy(.prohibited)
            do {
                let files = try MainActor.assumeIsolated { try AppIcon.writeIconset(to: URL(fileURLWithPath: out)) }
                for file in files { print(file.path) }
                exit(0)
            } catch {
                FileHandle.standardError.write(Data("app icon failed: \(error)\n".utf8))
                exit(1)
            }
        }
        if let i = args.firstIndex(of: "--transcribe-file") {
            guard i + 1 < args.count else {
                FileHandle.standardError.write(Data(
                    "usage: Wingsuit --transcribe-file <wav> [--realtime] [--no-install] [--finalize-at <ms>]\n".utf8))
                exit(2)
            }
            let path = args[i + 1]
            let options = FileTranscriber.Options(arguments: Array(args[(i + 2)...]))
            NSApplication.shared.setActivationPolicy(.prohibited)
            Task.detached {
                let code = await FileTranscriber.run(path: path, options: options)
                exit(code)
            }
            dispatchMain()
        }

        let app = NSApplication.shared
        let delegate = WingsuitApp()
        app.delegate = delegate
        app.setActivationPolicy(.accessory)
        app.mainMenu = EditMenu.make()  // ⌘V and the rest in Settings' fields
        withExtendedLifetime(delegate) { app.run() }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        if !CommandLine.arguments.contains("--installed"), let plan = DiskInstall.current() {
            let window = InstallWindow(plan: plan)
            installer = window
            window.makeKeyAndOrderFront(nil)
            NSApp.activate()
            return
        }
        let controller = AppController()
        self.controller = controller
        controller.start()
    }

    func applicationWillTerminate(_ notification: Notification) {
        controller?.stop()
    }
}
