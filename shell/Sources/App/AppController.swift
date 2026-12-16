import AVFoundation
import AppKit

// Wires the shell together: core connection → UI state → the pill, overlay, panel, settings, consent
// and the menu-bar icon; ⌥Space and Esc Esc → listening session → mic → (core audio frames + transcriber)
// → transcript messages; the event tap → user.activity; ocr.request → Vision; speak → speech.
//
// Nothing here asks for a permission. The mic opens only when the microphone is already authorized
// and the tap starts only when Input Monitoring is. Only the setup window's Grant buttons ask macOS
// (Onboarding/PermissionProbe.swift): it opens on first launch and from Setup… in the menu.

// MARK: - Listening modes (spec §7.4), pure

/// `general.listen_mode`: what ⌥Space does.
enum ListenMode: String {
    /// Hold to talk; a tap starts a hands-free session.
    case hold
    /// Every press starts or ends a hands-free session, however long it is held.
    case tap
    /// The mic stays open (the menu-bar icon shows a mic dot). ⌥Space still holds or taps.
    case always

    init(setting: JSONValue?) {
        self = setting?.stringValue.flatMap(ListenMode.init(rawValue:)) ?? .hold
    }
}

/// The listening state: decides when the mic opens and closes and when to finalize the transcript.
/// The mic opens on the press itself, before a hold and a tap can be told apart, so the first word is
/// never cut. A hands-free session ends after 30 s with nothing heard, or on another tap.
struct ListenSession {
    enum Effect: Equatable {
        case openMic
        /// Close the mic (its tail is flushed to the transcriber first).
        case closeMic
        /// Tell the core the mic closed. Always right after `closeMic`, so it follows the flushed
        /// tail: the core ends the open turn on it (`ptt_up` comes before the tail and can't).
        case micClosed
        /// End the utterance now.
        case finalize
        case send(HotkeyAction)
    }

    static let quietNs: UInt64 = 30_000_000_000

    private(set) var mode: ListenMode
    private(set) var handsFree = false
    private(set) var holding = false
    private var pressPending = false
    private var lastHeardNs: UInt64 = 0

    init(mode: ListenMode = .hold) {
        self.mode = mode
    }

    var micOpen: Bool { mode == .always || handsFree || holding || pressPending }

    /// When the hands-free session ends unless something is heard first.
    var quietDeadlineNs: UInt64? { handsFree ? lastHeardNs + Self.quietNs : nil }

    /// ⌥Space went down.
    mutating func pressed(tNs: UInt64) -> [Effect] {
        let was = micOpen
        pressPending = true
        return micEffects(was: was, finalize: false)
    }

    mutating func hotkey(_ action: HotkeyAction, tNs: UInt64) -> [Effect] {
        let was = micOpen
        var out: [Effect] = []
        var finalize = false
        switch action {
        case .pttDown:
            guard mode != .tap else { return [] }  // tap mode: wait for the release, it is a tap
            holding = true
            out.append(.send(.pttDown))
        case .pttUp:
            pressPending = false
            if mode == .tap {
                finalize = toggleSession(tNs: tNs)
                out.append(.send(.toggle))
            } else {
                holding = false
                finalize = true
                out.append(.send(.pttUp))
            }
        case .toggle:
            pressPending = false
            finalize = toggleSession(tNs: tNs)
            out.append(.send(.toggle))
        case .escEsc:
            out.append(.send(.escEsc))
        }
        return out + micEffects(was: was, finalize: finalize)
    }

    /// The transcriber heard words: the hands-free quiet clock starts over.
    mutating func heard(tNs: UInt64) {
        lastHeardNs = max(lastHeardNs, tNs)
    }

    /// Ends a hands-free session after 30 s of quiet. It ends as a tap would (a `toggle` goes to the
    /// core), so the core's toggles stay paired.
    mutating func tick(tNs: UInt64) -> [Effect] {
        guard let deadline = quietDeadlineNs, tNs >= deadline else { return [] }
        let was = micOpen
        handsFree = false
        return [.send(.toggle)] + micEffects(was: was, finalize: true)
    }

    mutating func setMode(_ m: ListenMode) -> [Effect] {
        guard m != mode else { return [] }
        let was = micOpen
        let leavingAlways = mode == .always
        mode = m
        return micEffects(was: was, finalize: leavingAlways)
    }

    /// Starts or ends the hands-free session; true when it ended (finalize).
    private mutating func toggleSession(tNs: UInt64) -> Bool {
        if handsFree {
            handsFree = false
            return true
        }
        handsFree = true
        lastHeardNs = tNs
        return false
    }

    private func micEffects(was: Bool, finalize: Bool) -> [Effect] {
        var e: [Effect] = []
        if was && !micOpen { e += [.closeMic, .micClosed] }
        if !was && micOpen { e.append(.openMic) }
        if finalize { e.append(.finalize) }
        return e
    }
}

/// Where a listening session's effects land, run strictly in the order the session lists them.
struct ListenSink {
    var openMic: (_ userInitiated: Bool) -> Void
    /// Closes the mic; its tail is flushed to the transcriber before this returns.
    var closeMic: () -> Void
    var finalize: () -> Void
    /// Sends to the core; the flag says whether the user made it (a press) or the session did (a
    /// hands-free timeout).
    var send: (_ action: HotkeyAction, _ tNs: UInt64, _ userInitiated: Bool) -> Void
    /// Sends `mic.closed` to the core, after the tail `closeMic` flushed.
    var micClosed: () -> Void = {}

    /// Runs `effects` in order. True when one opened the mic.
    @discardableResult
    static func run(_ effects: [ListenSession.Effect], tNs: UInt64, userInitiated: Bool, on sink: ListenSink) -> Bool {
        var opened = false
        for effect in effects {
            switch effect {
            case .openMic:
                sink.openMic(userInitiated)
                opened = true
            case .closeMic: sink.closeMic()
            case .micClosed: sink.micClosed()
            case .finalize: sink.finalize()
            case let .send(action): sink.send(action, tNs, userInitiated)
            }
        }
        return opened
    }
}

/// Whether opening the mic may go ahead. It never asks macOS: the microphone prompt comes only from
/// the Grant button in Setup (SetupState's `.requestMicrophone`).
enum MicGate {
    enum Decision: Equatable {
        case open
        /// Not granted (not asked yet, denied or restricted) and the user pressed: put this on the bar.
        /// It names the Microphone and points to Setup….
        case note(BarState)
        /// Not granted, and nobody pressed (launch, a settings snapshot): stay quiet.
        case wait
    }

    static func decide(_ permission: AVAuthorizationStatus, userInitiated: Bool) -> Decision {
        if permission == .authorized { return .open }
        return userInitiated ? .note(SetupActions.offNote(.microphone)) : .wait
    }
}

// MARK: - Bar and menu bar, pure

enum BarActions {
    /// The bar's Stop and Resume buttons. Stop on a confirm bar stops the confirming agent; elsewhere
    /// it stops every agent. Resume resumes the paused agent.
    static func message(for button: BarButton, bar: BarState, tNs: UInt64) -> ShellMsg? {
        switch button {
        case .stop:
            if bar.kind == .confirm {
                return .uiStop(agent: bar.agents.first { $0.state == .confirm }?.agent, tNs: tNs)
            }
            return .uiStop(agent: nil, tNs: tNs)
        case .resume:
            guard let agent = bar.agents.first(where: { $0.state == .paused })?.agent else { return nil }
            return .uiResume(agent: agent)
        }
    }
}

enum StatusTitle {
    /// The text beside the menu-bar icon: the number of active agents and a dot while the mic is open.
    static func text(activeAgents: Int, micOpen: Bool) -> String {
        var parts: [String] = []
        if activeAgents > 0 { parts.append(String(activeAgents)) }
        if micOpen { parts.append("●") }
        return parts.isEmpty ? "" : " " + parts.joined(separator: " ")
    }

    /// Agents still running or waiting on the user (not done, not failed).
    static func activeAgents(_ panel: PanelState?) -> Int {
        panel?.agents.filter { $0.state != .done && $0.state != .failed }.count ?? 0
    }
}

// MARK: - The controller

final class AppController: NSObject {
    private let log = Log("app")
    private let connection = CoreConnection()
    private let launcher = CoreLauncher()
    private var state = UIState()

    private var statusItem: NSStatusItem?
    /// The one always-present surface: the three buttons when idle, the bar's states otherwise. The
    /// user drags it anywhere; the panel, toasts and cards with no target open from it.
    private var pill: PillWindow!
    private var toast: ToastWindow!
    private var overlay: OverlayController!
    private var panel: PanelWindow!
    private var consent: ConsentWindow!
    private var settingsModel: SettingsModel!
    private var settingsWindow: SettingsWindow?
    private let setupStore = SetupStore()
    private var setupWindow: SetupWindow?
    /// ⌥Space could not be registered: the setup window says so too.
    private var hotkeyTaken = false
    /// The ⌥Space notice, shown on an idle bar until the user has seen it.
    private var hotkeyNotice = HotkeyNoticeShelf(registered: true)

    private let mic = MicCapture()
    private let transcriber = Transcriber()
    /// Which engine transcribes (the core's `stt.engine`). Apple's runs only while it says apple.
    private var stt = SttSwitch()
    /// `stt.appleActive`, for the audio thread: the mic feeds Apple's transcriber only while set.
    private let feedApple = Locked(false)
    /// Warming and ending Apple's transcriber, in the order they were asked for.
    private let sttJobs = SerialTasks()
    private let hotkeys = Hotkeys()
    private let inputTap = InputTap()
    private let speaker = Speaker()
    private var session = ListenSession()

    private var expiryTimer: Timer?
    private var quietTimer: Timer?
    /// Who shows the pending consent request: the bar's card or the setup window.
    private var consentRoute = ConsentRoute()
    /// Whether the core is connected, for the setup window; nil until the first connection state.
    private var coreUp: Bool?
    /// A connection problem only the user can fix (a core of another version): it stays on the bar.
    private var linkProblem: BarState?
    /// The link as the user sees it: the panel's status, and the pill when the core is away.
    private var link = LinkWatch(nowNs: nowNs())
    /// Renders when the core has been away long enough to say so, or when a note ends.
    private var linkTimer: Timer?
    /// "Done" (or the core's "Stopped") on the pill for a moment after work ends.
    private var note = PillNote()

    func start() {
        buildStatusItem()

        pill = PillWindow()
        pill.onTap = { [weak self] in self?.togglePanel() }
        pill.onBar = { [weak self] button in
            guard let self, let msg = BarActions.message(for: button, bar: state.bar, tNs: nowNs()) else { return }
            send(msg)
        }
        pill.onDock = { [weak self] in self?.perform(DockActions.action(for: $0, tNs: nowNs())) }
        // Dragged or snapping: the cards move with it; a morph: they spring to their new places.
        pill.onMove = { [weak self] _, rigid in self?.layoutAttached(animated: !rigid) }
        toast = ToastWindow()
        toast.onAction = { [weak self] in self?.perform($0) }
        toast.onLayout = { [weak self] in self?.layoutAttached(animated: true) }
        overlay = OverlayController(send: { [weak self] in self?.sendFromUI($0) })
        panel = PanelWindow(send: { [weak self] in self?.sendFromUI($0) })
        panel.onWindowGone = { [weak self] in
            self?.state.bar = WindowJump.goneBar
            self?.render()
        }
        panel.onOpenSettings = { [weak self] in self?.perform(.openSettings(nil)) }
        panel.onLayout = { [weak self] in self?.layoutAttached(animated: false) }
        consent = ConsentWindow(send: { [weak self] msg in
            guard let self else { return }
            if case let .uiConsent(cloud) = msg { answerConsent(cloud) } else { send(msg) }
        })
        consent.onLayout = { [weak self] in self?.layoutAttached(animated: true) }
        settingsModel = SettingsModel(send: { [weak self] msg in
            guard let self else { return }
            // Picking a starting corner (even the one already set) sends the pill back to it.
            if case let .settingsSet(key, value) = msg, key == PillPositions.cornerKey,
               let corner = value.stringValue.flatMap(BarCorner.init(rawValue:)) {
                pill.cornerPicked(corner)
            }
            send(msg)
        })

        connection.onState = { [weak self] in self?.connectionChanged($0) }
        connection.onMessage = { [weak self] in self?.handle($0) }

        mic.onChunk = { [connection, transcriber, feedApple] tNs, samples in
            connection.sendAudio(tNs: tNs, samples: samples)
            if feedApple.with({ $0 }) { transcriber.feed(samples, tNs: tNs) }
        }
        transcriber.onPartial = { [weak self] utterance, text in
            guard let self else { return }
            let t = nowNs()
            if !text.isEmpty { session.heard(tNs: t) }
            send(.transcriptPartial(utterance: utterance, text: text, tNs: t))
        }
        transcriber.onFinal = { [weak self] utterance, text in
            guard let self else { return }
            let t = nowNs()
            session.heard(tNs: t)
            send(.transcriptFinal(utterance: utterance, text: text, tNs: t))
        }

        hotkeys.onPress = { [weak self] t in
            guard let self else { return }
            speaker.stop()  // barge-in
            apply(session.pressed(tNs: t), tNs: t, userInitiated: true)
        }
        hotkeys.onAction = { [weak self] action, t in
            guard let self else { return }
            apply(session.hotkey(action, tNs: t), tNs: t, userInitiated: true)
        }
        let registered = hotkeys.start()
        hotkeyTaken = !registered
        hotkeyNotice = HotkeyNoticeShelf(registered: registered)

        inputTap.onKeyDown = { [weak self] keycode, isRepeat, t in
            self?.hotkeys.keyDown(keycode: keycode, isRepeat: isRepeat, tNs: t)
        }
        inputTap.onActivity = { [weak self] in self?.send($0) }
        inputTap.ownPanelIsKey = { [weak self] in
            guard let self else { return false }
            return panel.isKeyWindow || (settingsWindow?.isKeyWindow ?? false)
        }
        inputTap.start()

        render()
        connection.connect()
        launcher.launchIfNoCore(connection)
        if shouldShowOnLaunch(completed: setupStore.completed) {
            showSetup()  // first launch: the user just opened the app
        } else if let note = SetupActions.missingNote(PermissionProbe.snapshot()) {
            state.bar = note  // a grant was revoked: say so on the bar, never reopen setup
            render()
        }
        log.info("started")
    }

    func stop() {
        mic.stop()
        hotkeys.stop()
        inputTap.stop()
        connection.close()
        launcher.terminate()
    }

    /// The setup window, in front. Only on first launch and from Setup… in the menu: both are the
    /// user's own action. Core messages only update it (`routeToSetup`).
    @objc func showSetup() {
        let window: SetupWindow
        if let setupWindow {
            window = setupWindow
        } else {
            window = SetupWindow(store: setupStore, send: { [weak self] in self?.send($0) },
                                 onConsent: { [weak self] cloud in self?.answerConsent(cloud) })
            window.onClose = { [weak self] in
                guard let self else { return }
                route(consentRoute.setupClosed())
                // The pill comes back. windowWillClose runs while the window is still visible: wait a turn.
                DispatchQueue.main.async { [weak self] in self?.render() }
            }
            setupWindow = window
            if hotkeyTaken { window.feed(.hotkeyTaken) }
        }
        // Everything it shows is current before `present()` (where it asks the doctor): the settings
        // with the consent, an answer given on the card, the pending question, the core link.
        route(consentRoute.setupOpened(settings: SetupActions.settingsEvent(state.settings)))
        if let coreUp { window.feed(.link(up: coreUp, nowNs: nowNs())) }
        window.present()
        if hotkeyNotice.pending {
            hotkeyNotice.setupOpened()  // the window says it too
        }
        render()  // the pill steps aside while setup is open
    }

    /// Use Claude / Stay local, from the card or the setup window.
    private func answerConsent(_ cloud: Bool) {
        state.consent = nil
        route(consentRoute.answered(cloud: cloud))
        send(ConsentActions.answer(useClaude: cloud))
    }

    /// Runs ConsentRoute's effects. Never brings a window forward: the card is a non-activating panel.
    private func route(_ effects: [ConsentRoute.Effect]) {
        for effect in effects {
            switch effect {
            case let .showCard(text): consent.show(text: text)
            case .hideCard: consent.dismiss()
            case let .feedSetup(event): setupWindow?.feed(event)
            }
        }
    }

    /// Core messages the setup window and the consent card care about. Never brings anything forward.
    private func routeToSetup(_ msg: CoreMsg) {
        switch msg {
        case let .doctor(checks):
            if let setup = setupWindow, setup.isOpen { setup.feed(.doctor(checks, nowNs: nowNs())) }
        case .settings:
            if let event = SetupActions.settingsEvent(state.settings) { route(consentRoute.settings(event)) }
        case let .consentRequest(text):
            route(consentRoute.requested(text))
        default:
            break
        }
    }

    @objc private func showSettingsFromMenu() {
        showSettings(section: nil)
    }

    /// The user clicked Settings… (the menu, the pill's or the panel's gear, a toast's Fix it):
    /// bringing it forward, and activating Wingsuit for it, is theirs to ask.
    private func showSettings(section: SettingsSection?) {
        if settingsWindow == nil { settingsWindow = SettingsWindow(model: settingsModel) }
        settingsWindow?.show(section: section)
    }

    /// A click on the pill's buttons, a toast or the panel's header.
    private func perform(_ action: ShellAction) {
        switch action {
        case .togglePanel: togglePanel()
        case let .send(msg): sendFromUI(msg)
        case let .openSettings(section): showSettings(section: section)
        }
    }

    // MARK: Core

    /// Sends to the core. A message the user made that can't go out (the core isn't connected) says so
    /// on the bar; a stop is held for the next connection instead (CoreConnection). `userInitiated` is
    /// false for what the app sends on its own (a hands-free session's timeout): that never says so.
    @discardableResult
    private func send(_ msg: ShellMsg, userInitiated: Bool = true) -> Bool {
        let delivered = connection.send(msg)
        if linkProblem == nil,
           let notice = ConnectionNotice.bar(after: msg, delivered: delivered, userInitiated: userInitiated) {
            state.bar = notice
            render()
        }
        return delivered
    }

    /// Messages from the bar, overlay and panel. The panel's mic button is a tap of ⌥Space.
    private func sendFromUI(_ msg: ShellMsg) {
        if case let .hotkey(.toggle, t) = msg {
            apply(session.pressed(tNs: t), tNs: t, userInitiated: true)
            apply(session.hotkey(.toggle, tNs: t), tNs: t, userInitiated: true)
            return
        }
        send(msg)
    }

    private func connectionChanged(_ link: CoreConnection.State) {
        log.info("core link: \(link)")
        launcher.linkChanged(link)
        self.link.changed(link, nowNs: nowNs())
        let up = link == .connected
        coreUp = up
        if let setup = setupWindow, setup.isOpen { setup.feed(.link(up: up, nowNs: nowNs())) }
        switch link {
        case .connected:
            linkProblem = nil
            if ConnectionNotice.isNotice(state.bar) { state.bar = BarState(kind: .idle, text: "") }
        case .disconnected:
            disconnected(&state)  // nothing the core drew is current any more
        case .mismatch, .failed:
            disconnected(&state)
            linkProblem = ConnectionNotice.bar(for: link)
            if let linkProblem { state.bar = linkProblem }
        }
        render()
    }

    private func handle(_ msg: CoreMsg) {
        let now = nowNs()
        let before = state.bar
        reduce(&state, msg, nowNs: now)
        if case .bar = msg {
            let waitingOnUser = state.marks.values.contains { live in
                switch live.mark {
                case .stuck, .badges, .confirm: return true
                default: return false
                }
            }
            note.barChanged(from: before, to: state.bar, nowNs: now, quietMarks: !waitingOnUser,
                            failedAgents: PillTone.failedAgents(state.panel))
        }
        switch msg {
        case let .speak(text):
            speaker.speak(text, settings: state.settings)
        case let .ocrRequest(request, pngPath, origin):
            OCR.recognize(request: request, pngPath: pngPath, origin: origin) { [weak self] reply in
                self?.send(reply)
            }
        case let .sttFinalize(utterance, throughNs):
            if stt.appleActive { transcriber.finalize(throughNs: throughNs, utterance: utterance) }
        case let .sttEngine(engine):
            switchStt(to: engine)
        case .settings:
            // bar.corner is where the pill starts; a new one picked in Settings moves it there.
            if let corner = state.settings["bar.corner"]?.stringValue.flatMap(BarCorner.init(rawValue:)) {
                pill.startingCorner(corner)
            }
            let mode = ListenMode(setting: state.settings["general.listen_mode"])
            // Always on from a snapshot opens the mic only if it is already granted: no prompt here.
            if mode != session.mode { apply(session.setMode(mode), tNs: now, userInitiated: false) }
        default:
            break
        }
        routeToSetup(msg)
        render()
    }

    // MARK: Listening

    private func apply(_ effects: [ListenSession.Effect], tNs: UInt64, userInitiated: Bool) {
        let opened = ListenSink.run(effects, tNs: tNs, userInitiated: userInitiated, on: listenSink)
        // The session already counted the mic as open (always on before the mic was granted): the
        // user's press is the moment to try again.
        if userInitiated, !opened, session.micOpen, !mic.isRunning { openMic(userInitiated: true) }
        updateQuietTimer()
        updateStatusTitle()
    }

    /// Where listening effects land. The mic closes (flushing its tail to the transcriber) before a
    /// finalize, because the session lists them in that order and `ListenSink.run` keeps it.
    private lazy var listenSink = ListenSink(
        openMic: { [weak self] in self?.openMic(userInitiated: $0) },
        closeMic: { [weak self] in self?.mic.stop() },
        finalize: { [weak self] in
            guard let self, stt.appleActive else { return }
            transcriber.finalize()
        },
        send: { [weak self] action, t, user in self?.send(.hotkey(action: action, tNs: t), userInitiated: user) },
        // Queued behind the tail chunks `closeMic` just sent: one write queue, in order.
        micClosed: { [weak self] in self?.send(.micClosed(tNs: nowNs()), userInitiated: false) })

    private func openMic(userInitiated: Bool) {
        switch MicGate.decide(MicCapture.permission, userInitiated: userInitiated) {
        case .open:
            do { try mic.start() } catch { log.error("mic failed to open: \(error)") }
            if stt.appleActive, transcriber.currentStatus != .ready {
                sttJobs.run { [transcriber] in await transcriber.warm() }
            }
        case let .note(note):
            // Say where to turn it on; never ask macOS here, and never raise a window over the user.
            state.bar = note
            render()
        case .wait:
            log.notice("microphone not authorized (\(MicCapture.permission.rawValue)); waiting for setup")
        }
    }

    /// The core's `stt.engine`: Apple's transcriber warms (so the first word is fast) and hears the mic
    /// only while the core says apple. On voxtral it stops hearing and its session ends; the core
    /// ignores any transcript it still sends.
    private func switchStt(to engine: SttEngine) {
        switch stt.set(engine) {
        case .start?:
            log.info("speech to text: apple")
            feedApple.with { $0 = true }
            sttJobs.run { [transcriber] in await transcriber.warm() }
        case .stop?:
            log.info("speech to text: \(engine.rawValue), apple's transcriber stops")
            feedApple.with { $0 = false }
            sttJobs.run { [transcriber] in await transcriber.finishAndWait() }
        case nil:
            break
        }
    }

    private func updateQuietTimer() {
        guard session.handsFree else {
            quietTimer?.invalidate()
            quietTimer = nil
            return
        }
        guard quietTimer == nil else { return }
        quietTimer = mainTimer(after: 1, repeats: true) { [weak self] in
            guard let self else { return }
            let t = nowNs()
            apply(session.tick(tNs: t), tNs: t, userInitiated: false)
        }
    }

    // MARK: UI

    private func render() {
        let now = nowNs()
        // A core that is away says so on an idle pill, after a short grace.
        let bar = link.shown(note.shown(state.bar, nowNs: now), nowNs: now)
        let shown = hotkeyNotice.shown(bar)
        pill.show(shown, countdown: barCountdown(state), micOpen: mic.isRunning,
                  tone: PillTone.of(shown, failedAgents: PillTone.failedAgents(state.panel)))
        hotkeyNotice.drew(bar, connected: state.connected, nowNs: now)
        pill.setShown(PillVisibility.shown(setupOpen: setupWindow?.isOpen ?? false))
        overlay.update(state)
        panel.update(state.panel, countdowns: confirmCountdowns(state),
                     status: link.panelStatus(agents: state.panel?.agents.count ?? 0, nowNs: now))
        scheduleLinkNotice(nowNs: now)
        let setupOpen = setupWindow?.isOpen ?? false
        toast.update(PillVisibility.cardsShown(setupOpen: setupOpen) ? ToastRules.from(bar: state.bar) : nil)
        layoutAttached(animated: true)
        settingsModel.update(from: state)
        updateStatusTitle()
        scheduleExpiry()
    }

    /// Opens the panel from the pill, on the side with room, or closes it.
    private func togglePanel() {
        panel.toggle()
    }

    /// Stacks the cards attached to the pill (the toast, the consent card, the panel, nearest first) on
    /// the side of the pill with room, and tells the overlay where its cards with no target go: beyond
    /// them. `animated`: cards spring to new places; otherwise they move with the pill at once.
    private func layoutAttached(animated: Bool) {
        guard let pill else { return }
        let anchor = pill.pillFrame
        let visible = PillWindow.visibleFrame(for: anchor)
        panel.setMaxHeight(PillAttach.maxCardHeight(in: visible))
        let cards: [PillAttached] = ([toast, consent, panel] as [PillAttached?]).compactMap { $0 }.filter(\.isAttached)
        let placed = PillAttach.stack(cards.map(\.cardSize), pill: anchor, visible: visible)
        for (card, p) in zip(cards, placed) { card.attach(card: p.frame, side: p.side, animated: animated) }
        overlay?.setPill(pill.isVisible ? placed.reduce(anchor) { $0.union($1.frame) } : nil)
    }

    /// Renders again when a core that is away has been away long enough to say so, or a note ends.
    private func scheduleLinkNotice(nowNs now: UInt64) {
        linkTimer?.invalidate()
        linkTimer = nil
        guard let due = [link.noticeDueNs(nowNs: now), note.dueNs(nowNs: now)].compactMap({ $0 }).min() else { return }
        linkTimer = mainTimer(after: Double(due - now) / 1e9 + 0.01, repeats: false) { [weak self] in
            self?.render()
        }
    }

    /// Fades marks when their time is up.
    private func scheduleExpiry() {
        expiryTimer?.invalidate()
        expiryTimer = nil
        guard let due = nextExpiry(state) else { return }
        let now = nowNs()
        let delay = due > now ? Double(due - now) / 1e9 : 0
        expiryTimer = mainTimer(after: delay, repeats: false) { [weak self] in
            guard let self else { return }
            expire(&state, nowNs: nowNs())
            render()
        }
    }

    private func buildStatusItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        item.button?.image = MenuBarIcon.image()  // a template: macOS tints it
        item.button?.imagePosition = .imageLeading
        let menu = NSMenu()
        let settings = NSMenuItem(title: "Settings…", action: #selector(showSettingsFromMenu), keyEquivalent: ",")
        settings.target = self
        menu.addItem(settings)
        let setup = NSMenuItem(title: "Setup…", action: #selector(showSetup), keyEquivalent: "")
        setup.target = self
        menu.addItem(setup)
        menu.addItem(.separator())
        menu.addItem(NSMenuItem(title: "Quit Wingsuit", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q"))
        item.menu = menu
        statusItem = item
    }

    private func updateStatusTitle() {
        let title = StatusTitle.text(activeAgents: StatusTitle.activeAgents(state.panel), micOpen: mic.isRunning)
        if statusItem?.button?.title != title { statusItem?.button?.title = title }
        pill?.setMicOpen(mic.isRunning)
    }
}

/// A main-run-loop timer in the common modes, so it also fires while a menu is open.
func mainTimer(after seconds: TimeInterval, repeats: Bool, _ body: @escaping () -> Void) -> Timer {
    let t = Timer(timeInterval: max(0, seconds), repeats: repeats) { _ in body() }
    RunLoop.main.add(t, forMode: .common)
    return t
}
