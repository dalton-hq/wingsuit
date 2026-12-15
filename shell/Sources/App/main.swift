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
