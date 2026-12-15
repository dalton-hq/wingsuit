import AppKit

// The menu-bar app. It must not ask for any permission at launch: no microphone, no event tap,
// no accessibility. LSUIElement in Info.plist makes it an accessory app (no Dock icon).

@main
final class WingsuitApp: NSObject, NSApplicationDelegate {
    private let log = Log("app")
    private var statusItem: NSStatusItem?
    private let connection = CoreConnection()
    private let launcher = CoreLauncher()

    static func main() {
        // Command-line modes run and exit before any app setup: no status item, no window, no activation.
        let args = CommandLine.arguments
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

        let app = NSApplication.shared
        let delegate = WingsuitApp()
        app.delegate = delegate
        app.setActivationPolicy(.accessory)
        app.run()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        item.button?.image = NSImage(systemSymbolName: "chevron.up", accessibilityDescription: "Wingsuit")
        let menu = NSMenu()
        menu.addItem(NSMenuItem(title: "Quit Wingsuit", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q"))
        item.menu = menu
        statusItem = item
        log.info("status item shown")

        connection.onState = { [log] up in log.info(up ? "core connected" : "core disconnected") }
        connection.connect()
        launcher.launchIfNoCore(connection)
    }

    func applicationWillTerminate(_ notification: Notification) {
        connection.close()
        launcher.terminate()
    }
}
