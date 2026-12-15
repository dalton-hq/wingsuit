// Does a .nonactivatingPanel that becomes key steal activation from the user's app?
import AppKit
import SwiftUI

final class KeyablePanel: NSPanel { override var canBecomeKey: Bool { true } }
struct V: View { @State var t = ""; @FocusState var f: Bool
    var body: some View { TextField("Type here", text: $t).focused($f).padding().frame(width: 320).onAppear { f = true } } }

@MainActor final class D: NSObject, NSApplicationDelegate {
    var panel: KeyablePanel?
    func state(_ tag: String, _ other: NSRunningApplication?) {
        let ws = NSWorkspace.shared
        print("\(tag): NSApp.isActive=\(NSApp.isActive) frontmost=\(ws.frontmostApplication?.localizedName ?? "-") menuBarOwner=\(ws.menuBarOwningApplication?.localizedName ?? "-") \(other?.localizedName ?? "-").isActive=\(other?.isActive ?? false) panel.isKey=\(panel?.isKeyWindow ?? false) firstResponder=\(panel?.firstResponder.map { String(describing: type(of: $0)) } ?? "-")")
        fflush(stdout)
    }
    func applicationDidFinishLaunching(_ n: Notification) {
        let other = NSWorkspace.shared.frontmostApplication
        state("launch", other)
        let p = KeyablePanel(contentRect: NSRect(x: 200, y: 200, width: 320, height: 60),
                             styleMask: [.nonactivatingPanel, .titled, .fullSizeContentView], backing: .buffered, defer: false)
        p.isFloatingPanel = true; p.level = .statusBar; p.hidesOnDeactivate = false
        p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        p.titleVisibility = .hidden; p.titlebarAppearsTransparent = true
        p.contentView = NSHostingView(rootView: V())
        panel = p
        let mode = CommandLine.arguments.dropFirst().first ?? "makeKey"
        if mode == "orderFront" { p.orderFrontRegardless() } else { p.makeKeyAndOrderFront(nil) }
        Task { @MainActor in
            for i in 1...3 { try? await Task.sleep(for: .milliseconds(300)); state("t+\(i * 300)ms [\(mode)]", other) }
            NSApp.terminate(nil)
        }
    }
}
@main struct M { @MainActor static func main() { let a = NSApplication.shared; a.setActivationPolicy(.accessory); let d = D(); a.delegate = d; withExtendedLifetime(d) { a.run() } } }
