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
    var tone: PillTone = .normal
}

/// The PDF's example copy for each state (page 2), using the same shapes the core's bar builders send.
enum SnapshotSamples {
    static let bars: [SnapshotSample] = [
        SnapshotSample(name: "pill-idle", state: BarState(kind: .idle, text: "")),
        SnapshotSample(name: "pill-listening", state: BarState(kind: .listening, text: "open the Q4 sheet and")),
        SnapshotSample(name: "pill-thinking", state: BarState(kind: .thinking, text: "Finding Q4 totals")),
        // `copy::picker_still_working`: a slow model never leaves the pill silent.
        SnapshotSample(name: "pill-thinking-slow", state: BarState(
            kind: .thinking, text: "Kev is slow right now. Still working on it.")),
        SnapshotSample(name: "pill-acting", state: BarState(
            kind: .acting, text: "Opening Q4 totals", detail: "1 / 3",
            agents: [AgentDot(agent: "A", state: .working)], button: .stop)),
        SnapshotSample(name: "pill-agents", state: BarState(
            kind: .agents, text: "A replying · B updating Q4",
            agents: [AgentDot(agent: "A", state: .working), AgentDot(agent: "B", state: .working)], button: .stop)),
        SnapshotSample(name: "pill-waiting", state: BarState(
            kind: .waiting, text: "Which column?", detail: "1 or 2", agents: [AgentDot(agent: "B", state: .waiting)])),
        SnapshotSample(name: "pill-confirm", state: BarState(
            kind: .confirm, text: "Sending to Dana in 3 s", agents: [AgentDot(agent: "A", state: .confirm)],
            button: .stop, countdownMs: 3000)),
        SnapshotSample(name: "pill-confirm-file", state: BarState(
            kind: .confirm, text: "Saving 2 action items from standup-notes.txt to WingsuitTests/todo.txt in 3 s",
            agents: [AgentDot(agent: "B", state: .confirm)], button: .stop, countdownMs: 3000)),
        SnapshotSample(name: "pill-paused", state: BarState(
            kind: .paused, text: "Agent A paused in Mail", agents: [AgentDot(agent: "A", state: .paused)],
            button: .resume)),
        SnapshotSample(name: "pill-allow", state: BarState(
            kind: .paused, text: "Mail needs the screen for a moment. Say yes or tap Allow.",
            agents: [AgentDot(agent: "A", state: .paused)], button: .resume, borrowId: 123)),
        // Work that ended: Done for a moment, then the three buttons.
        SnapshotSample(name: "pill-done", state: BarState(kind: .idle, text: PillNote.done)),
        // A problem only the user can fix: the warm dot and the one fix.
        SnapshotSample(name: "pill-problem", state: LinkWatch.downBar, tone: .problem),
    ]
}

enum SnapshotError: Error {
    case renderFailed(String)
}

enum Snapshot {
    /// Pieces from later tasks register here (overlay marks, panel, settings).
    /// Each returns (file name, view) pairs.
    static var extraSections: [() -> [(String, AnyView)]] = [
        OverlaySamples.views, PanelSamples.views, PillSamples.views, SettingsSamples.views, SetupSamples.views,
    ]

    /// Every view, once per appearance: `<name>-dark.png` over a dark wallpaper stand-in and
    /// `<name>-light.png` over a light one.
    static let appearances: [(suffix: String, scheme: ColorScheme)] = [("dark", .dark), ("light", .light)]

    @MainActor
    private static var sections: [(String, AnyView)] {
        var all: [(String, AnyView)] = SnapshotSamples.bars.map { sample in
            (sample.name, AnyView(PillView(state: sample.state, tone: sample.tone).padding(28).background(SnapshotCanvas())))
        }
        all.append(("pills", AnyView(barSheet)))
        for section in extraSections { all += section() }
        return all
    }

    /// The file names `run` writes, without `.png`.
    @MainActor
    static func plannedNames() -> [String] {
        sections.flatMap { name, _ in appearances.map { "\(name)-\($0.suffix)" } } + ["app-icon"]
    }

    /// Renders every sample into `outDir` and returns the files written.
    @MainActor
    static func run(outDir: URL) throws -> [URL] {
        try FileManager.default.createDirectory(at: outDir, withIntermediateDirectories: true)
        var written: [URL] = []
        for (name, view) in sections {
            for appearance in appearances {
                written.append(try render(view, name: "\(name)-\(appearance.suffix)", in: outDir,
                                          scheme: appearance.scheme))
            }
        }
        written.append(try render(AppIcon.Tile(side: 256), name: "app-icon", in: outDir, scale: 2, scheme: .dark))
        return written
    }

    /// The pill in all eight states, stacked like PDF page 2.
    @MainActor
    private static var barSheet: some View {
        VStack(alignment: .leading, spacing: 14) {
            ForEach(SnapshotSamples.bars, id: \.name) { sample in
                HStack {
                    PillView(state: sample.state, tone: sample.tone)
                    Spacer(minLength: 0)
                }
                .frame(width: 520, height: 44)
            }
        }
        .padding(28)
        .background(SnapshotCanvas())
    }

    /// Renders `view` at 2× with motion off and snapshot stand-ins on, as `<name>.png`. Dynamic
    /// colors resolve in the drawing appearance, so it is set to match `scheme`.
    @MainActor
    static func render<V: View>(_ view: V, name: String, in dir: URL, scale: CGFloat = 2,
                                scheme: ColorScheme = .light) throws -> URL {
        let renderer = ImageRenderer(content: view
            .environment(\.motion, false)
            .environment(\.snapshot, true)
            .environment(\.colorScheme, scheme))
        renderer.scale = scale
        var image: CGImage?
        NSAppearance(named: scheme == .dark ? .darkAqua : .aqua)!.performAsCurrentDrawingAppearance {
            image = renderer.cgImage
        }
        guard let image else { throw SnapshotError.renderFailed(name) }
        let rep = NSBitmapImageRep(cgImage: image)
        guard let png = rep.representation(using: .png, properties: [:]) else { throw SnapshotError.renderFailed(name) }
        let url = dir.appendingPathComponent(name + ".png")
        try png.write(to: url)
        return url
    }
}

// MARK: - Overlay marks (PDF page 3)

/// One mark drawn in a named scene. Several marks can share a scene (three ghost cursors; circle and note).
struct OverlaySample {
    let name: String
    let mark: Mark
}

/// The PDF page 3 examples, laid out on 540 × 142 pt cards (the PDF's cards at screen scale) over
/// stand-ins for the app content they point at.
enum OverlaySamples {
    static let card = CGSize(width: 540, height: 142)

    // Stand-in targets, in each card's top-left space.
    static let brush = Rect(x: 26, y: 49, w: 69, h: 44)
    static let fill = Rect(x: 107, y: 49, w: 48, h: 44)
    static let layerMask = Rect(x: 167, y: 49, w: 105, h: 44)
    static let invoiceField = Rect(x: 26, y: 56, w: 207, h: 44)
    static let amount = Rect(x: 104, y: 60, w: 88, h: 20)
    static let save = Rect(x: 26, y: 49, w: 76, h: 44)
    static let saveAs = Rect(x: 117, y: 49, w: 97, h: 44)
    static let deleteDrafts = Rect(x: 26, y: 51, w: 112, h: 40)

    static let marks: [OverlaySample] = [
        OverlaySample(name: "mark-ghost-cursors",
                      mark: .ghostCursor(agent: "A", x: 35, y: 42, label: "replying", state: .working)),
        OverlaySample(name: "mark-ghost-cursors",
                      mark: .ghostCursor(agent: "B", x: 199, y: 42, label: "waiting for you", state: .waiting)),
        OverlaySample(name: "mark-ghost-cursors",
                      mark: .ghostCursor(agent: "C", x: 404, y: 42, label: "done", state: .done)),
        OverlaySample(name: "mark-circle", mark: .circle(rect: layerMask)),
        OverlaySample(name: "mark-circle", mark: .note(anchor: layerMask, text: "Add a mask here")),
        OverlaySample(name: "mark-arrow-note",
                      mark: .arrowNote(target: invoiceField, text: "Paste the invoice number from the email here")),
        OverlaySample(name: "mark-highlight", mark: .highlight(rect: amount, caption: "Copied to the Q4 sheet")),
        OverlaySample(name: "mark-steps", mark: .steps(steps: [
            Step(n: 1, label: "File", rect: nil), Step(n: 2, label: "Export", rect: nil), Step(n: 3, label: "PDF", rect: nil),
        ])),
        OverlaySample(name: "mark-badges", mark: .badges(
            agent: "A", badges: [Badge(n: 1, rect: save), Badge(n: 2, rect: saveAs)], question: "Which one?",
            hint: "Say 1 or 2, or click it", anchor: Rect(x: 26, y: 49, w: 188, h: 44))),
        OverlaySample(name: "mark-confirm", mark: .confirm(
            agent: "A", rect: deleteDrafts, title: "Deleting old drafts in 3 s", subtitle: OverlayCopy.confirmSubtitle,
            countdownMs: 3000)),
        OverlaySample(name: "mark-stuck", mark: .stuck(
            agent: "A", anchor: nil, title: "I tried twice and can't find Save.",
            subtitle: "Point at it, or tell me where it is.")),
    ]

    /// The scenes in order, with their titles from the PDF.
    static let scenes: [(name: String, title: String)] = [
        ("mark-ghost-cursors", "Ghost cursors"), ("mark-circle", "Circle"),
        ("mark-arrow-note", "Arrow and note"), ("mark-highlight", "Highlight"),
        ("mark-steps", "Numbered steps"), ("mark-badges", "Ask with badges"),
        ("mark-confirm", "Soft confirm"), ("mark-stuck", "Stuck"),
    ]

    static func marks(in scene: String) -> [Mark] {
        marks.filter { $0.name == scene }.map(\.mark)
    }

    /// One PNG per scene plus `overlay.png`, a sheet like page 3.
    static func views() -> [(String, AnyView)] {
        var out = scenes.map { scene in
            (scene.name, AnyView(OverlaySceneView(scene: scene.name).padding(16).background(SnapshotCanvas())))
        }
        out.append(("mark-cursor-flight", AnyView(CursorFlightScene().padding(16).background(SnapshotCanvas()))))
        out.append(("overlay", AnyView(sheet)))
        return out
    }

    private static var sheet: some View {
        let rows = stride(from: 0, to: scenes.count, by: 2).map { Array(scenes[$0..<min($0 + 2, scenes.count)]) }
        return VStack(alignment: .leading, spacing: 28) {
            ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                HStack(alignment: .top, spacing: 24) {
                    ForEach(row, id: \.name) { scene in
                        VStack(alignment: .leading, spacing: 10) {
                            Text(scene.title).font(.system(size: 15, weight: .semibold)).foregroundStyle(Theme.text)
                            OverlaySceneView(scene: scene.name)
                        }
                    }
                }
            }
        }
        .padding(32)
        .background(SnapshotCanvas())
    }
}

/// A ghost cursor caught mid-glide (its trail) and one just landed (its pulse), frozen for review.
struct CursorFlightScene: View {
    var body: some View {
        let size = OverlaySamples.card
        let space = MarkSpace(screenFrame: CGRect(origin: .zero, size: size), primaryHeight: size.height)
        let ms: UInt64 = 1_000_000
        let flying = Glide(from: CGPoint(x: 30, y: 110), to: CGPoint(x: 250, y: 70), startNs: 0, durationMs: 180)
        let landed = Glide(from: CGPoint(x: 260, y: 120), to: CGPoint(x: 400, y: 60), startNs: 0, durationMs: 180)
        return ZStack(alignment: .topLeading) {
            Theme.appSurface
            SceneBackdrop(scene: "mark-ghost-cursors")
            GhostCursorMark(agent: "A", label: "Clicking Layer mask", state: .working, glide: flying, space: space,
                            frozenNs: 70 * ms)
            GhostCursorMark(agent: "B", label: "Typing", state: .working, glide: landed, space: space,
                            frozenNs: 180 * ms + 110 * ms)
        }
        .frame(width: size.width, height: size.height, alignment: .topLeading)
        .clipShape(RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Theme.glassBorder, lineWidth: 1))
    }
}

/// One example card: white, the stand-in content, then the marks drawn as the overlay draws them
/// (interactive parts included, as their panels would show them).
struct OverlaySceneView: View {
    var scene: String

    var body: some View {
        let marks = OverlaySamples.marks(in: scene)
        let size = OverlaySamples.card
        // Unanchored cards (steps with no targets, stuck) sit bottom centre above the bar. The card
        // shows a 142 pt crop of a taller space so that spot lands mid-card, as on the PDF.
        let unanchoredHeight: CGFloat? = marks.lazy.compactMap { mark -> CGFloat? in
            switch mark {
            case let .steps(steps) where steps.allSatisfy({ $0.rect == nil }): return StepsStrip.size(steps).height
            case .stuck(_, nil, _, _): return StuckCard.height
            default: return nil
            }
        }.first
        let layoutHeight = unanchoredHeight.map { 96 + Theme.barHeight + size.height / 2 + $0 / 2 } ?? size.height
        let space = MarkSpace(screenFrame: CGRect(x: 0, y: 0, width: size.width, height: layoutHeight),
                              primaryHeight: layoutHeight).with(marks: marks)
        return ZStack(alignment: .topLeading) {
            Theme.appSurface
            SceneBackdrop(scene: scene)
            ForEach(Array(marks.enumerated()), id: \.offset) { _, mark in
                MarkView(mark: mark, space: space)
            }
        }
        .frame(width: size.width, height: layoutHeight, alignment: .topLeading)
        .frame(width: size.width, height: size.height, alignment: .top)
        .clipShape(RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Theme.glassBorder, lineWidth: 1))
    }
}

/// Stand-ins for the app content each example points at.
private struct SceneBackdrop: View {
    var scene: String

    var body: some View {
        ZStack(alignment: .topLeading) {
            switch scene {
            case "mark-circle":
                FakeButton(title: "Brush").placed(in: OverlaySamples.brush.cgRect)
                FakeButton(title: "Layer mask").placed(in: OverlaySamples.layerMask.cgRect)
                FakeButton(title: "Fill").placed(in: OverlaySamples.fill.cgRect)
            case "mark-arrow-note":
                Text("Invoice number").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.secondary)
                    .offset(x: 26, y: 32)
                RoundedRectangle(cornerRadius: 7).fill(Theme.fieldFill)
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Theme.secondary.opacity(0.5), lineWidth: 1))
                    .placed(in: OverlaySamples.invoiceField.cgRect)
            case "mark-highlight":
                Text("Invoice 4411 · due Jan 10").font(.system(size: 15)).foregroundStyle(Theme.secondary).offset(x: 26, y: 33)
                Text("Total due").font(.system(size: 15)).foregroundStyle(Theme.text).offset(x: 26, y: 60)
                Text("$12,480.00").font(.system(size: 15, weight: .semibold)).foregroundStyle(Theme.text)
                    .offset(x: OverlaySamples.amount.x + 3, y: 60)
            case "mark-badges":
                FakeButton(title: "Save").placed(in: OverlaySamples.save.cgRect)
                FakeButton(title: "Save as").placed(in: OverlaySamples.saveAs.cgRect)
            case "mark-confirm":
                FakeButton(title: "Delete drafts").placed(in: OverlaySamples.deleteDrafts.cgRect)
            default:
                EmptyView()
            }
        }
    }
}

private struct FakeButton: View {
    var title: String

    var body: some View {
        Text(title)
            .font(.system(size: 15))
            .foregroundStyle(Theme.text)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(RoundedRectangle(cornerRadius: 6).fill(Theme.hoverFill))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Theme.fieldBorder, lineWidth: 1))
    }
}
