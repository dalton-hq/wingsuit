import AppKit
import SwiftUI

// `Wingsuit --snapshot <outdir>` renders every bar state (and, from later tasks, every overlay mark,
// the panel and settings) to PNGs, then exits. It draws offscreen with ImageRenderer: no window is
// shown, nothing is activated, no permission is touched. Compare the PNGs with the PDF pages.
// AppKit-backed controls (text fields, menus) can't be drawn by ImageRenderer, so views check
// `\.snapshot` and draw a static stand-in for those.

struct SnapshotSample {
    let name: String
    let state: BarState
}

/// The PDF's example copy for each state (page 2), using the same shapes the core's bar builders send.
enum SnapshotSamples {
    static let bars: [SnapshotSample] = [
        SnapshotSample(name: "bar-idle", state: BarState(kind: .idle, text: "")),
        SnapshotSample(name: "bar-listening", state: BarState(kind: .listening, text: "open the Q4 sheet and")),
        SnapshotSample(name: "bar-thinking", state: BarState(kind: .thinking, text: "Finding Q4 totals")),
        SnapshotSample(name: "bar-acting", state: BarState(
            kind: .acting, text: "Opening Q4 totals", detail: "1 / 3",
            agents: [AgentDot(agent: "A", state: .working)], button: .stop)),
        SnapshotSample(name: "bar-agents", state: BarState(
            kind: .agents, text: "Replying, updating Q4",
            agents: [AgentDot(agent: "A", state: .working), AgentDot(agent: "B", state: .working)])),
        SnapshotSample(name: "bar-waiting", state: BarState(
            kind: .waiting, text: "Which column? 1 or 2", agents: [AgentDot(agent: "B", state: .waiting)])),
        SnapshotSample(name: "bar-confirm", state: BarState(
            kind: .confirm, text: "Sending to Dana in 3 s", agents: [AgentDot(agent: "A", state: .confirm)],
            button: .stop, countdownMs: 3000)),
        SnapshotSample(name: "bar-paused", state: BarState(
            kind: .paused, text: "Agent A paused in Mail", agents: [AgentDot(agent: "A", state: .paused)],
            button: .resume)),
    ]
}

enum SnapshotError: Error {
    case renderFailed(String)
}

enum Snapshot {
    /// Pieces from later tasks register here (overlay marks, panel, settings).
    /// Each returns (file name, view) pairs.
    static var extraSections: [() -> [(String, AnyView)]] = []

    /// Renders every sample into `outDir` and returns the files written.
    @MainActor
    static func run(outDir: URL) throws -> [URL] {
        try FileManager.default.createDirectory(at: outDir, withIntermediateDirectories: true)
        var written: [URL] = []
        for sample in SnapshotSamples.bars {
            let view = BarView(state: sample.state)
                .padding(Theme.shadowMargin + 8)
                .background(Theme.canvas)
            written.append(try render(view, name: sample.name, in: outDir))
        }
        written.append(try render(barSheet, name: "bars", in: outDir))
        for section in extraSections {
            for (name, view) in section() {
                written.append(try render(view, name: name, in: outDir))
            }
        }
        return written
    }

    /// All eight states stacked, like PDF page 2.
    @MainActor
    private static var barSheet: some View {
        VStack(alignment: .leading, spacing: 12) {
            ForEach(SnapshotSamples.bars, id: \.name) { sample in
                HStack {
                    BarView(state: sample.state)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 18)
                .frame(width: 560, height: 60)
                .background(RoundedRectangle(cornerRadius: 14).fill(Theme.canvas))
            }
        }
        .padding(24)
        .background(Theme.paper)
    }

    /// Renders `view` at 2× with motion off and snapshot stand-ins on, as `<name>.png`.
    @MainActor
    static func render<V: View>(_ view: V, name: String, in dir: URL, scale: CGFloat = 2) throws -> URL {
        let renderer = ImageRenderer(content: view
            .environment(\.motion, false)
            .environment(\.snapshot, true)
            .environment(\.colorScheme, .light))
        renderer.scale = scale
        guard let image = renderer.cgImage else { throw SnapshotError.renderFailed(name) }
        let rep = NSBitmapImageRep(cgImage: image)
        guard let png = rep.representation(using: .png, properties: [:]) else { throw SnapshotError.renderFailed(name) }
        let url = dir.appendingPathComponent(name + ".png")
        try png.write(to: url)
        return url
    }
}
