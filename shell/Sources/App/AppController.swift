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

    var inUse: Bool { handsFree || holding || pressPending }
    var micOpen: Bool { mode == .always || inUse }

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
/// the Allow button in Setup or Privacy (SetupState's `.requestMicrophone`).
enum MicGate {
    enum Decision: Equatable {
        case open
        /// Not granted (not asked yet, denied or restricted) and the user pressed: put this on the bar.
        /// It names the Microphone and points to Privacy.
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

struct BarActions {
    private var lastAllowance: ShellMsg?

    /// A press, SwiftUI's callback and the current bar must all describe the same request.
    /// An accessibility action has no mouse-down. Stop stays available through every change.
    mutating func tap(_ button: BarButton, tapped: BarState, current: BarState, pressed: BarState?,
                      tNs: UInt64) -> ShellMsg? {
        if button == .resume, tapped != current || (pressed != nil && pressed != tapped) { return nil }
        guard let message = Self.message(for: button, bar: tapped, tNs: tNs) else { return nil }
        if case .uiAllowForeground = message {
            guard lastAllowance != message else { return nil }
            lastAllowance = message
        }
        return message
    }

    /// Stop on a confirm bar stops the confirming agent. Only an explicit request ID can grant
    /// foreground access. Every other Resume is scoped to the agent's existing pause.
    static func message(for button: BarButton, bar: BarState, tNs: UInt64) -> ShellMsg? {
        switch button {
        case .stop:
            if bar.kind == .confirm {
                return .uiStop(agent: bar.agents.first { $0.state == .confirm }?.agent, tNs: tNs)
            }
            return .uiStop(agent: nil, tNs: tNs)
        case .resume:
            guard let agent = bar.pausedAgent else { return nil }
            if let id = bar.borrowId { return .uiAllowForeground(agent: agent, borrowId: id) }
            return .uiResume(agent: agent, pausedOnly: true)
        }
    }
}

enum StatusTitle {
    /// Local builds often share the same release version. Include the packaged
    /// shell and core fingerprint so the user can identify the running pair.
    static func build(_ info: [String: Any]?) -> String {
        var title = "Wingsuit"
        if let version = info?["CFBundleShortVersionString"] as? String { title += " \(version)" }
        if let id = info?["WingsuitBuildID"] as? String { title += " · \(id)" }
        return title
    }

    /// The text beside the menu-bar icon: the number of active agents and a dot while the mic is open.
    static func text(activeAgents: Int, micOpen: Bool) -> String {
        var parts: [String] = []
        if activeAgents > 0 { parts.append(String(activeAgents)) }
        if micOpen { parts.append("●") }
        return parts.isEmpty ? "" : " " + parts.joined(separator: " ")
    }

    /// Agents still running or waiting on the user (not done, not failed).
    static func activeAgents(_ panel: PanelState?) -> Int {
        panel?.agents.filter { $0.state.canStop }.count ?? 0
    }
}

/// Launch and reopen events can arrive on either side of AppKit's activation callback.
struct AppOpen {
    enum Event { case activate(hasWindow: Bool), reopen(active: Bool), menu }
    enum Action { case focusSetup, focusPanel, openPanel }
    private enum Pending { case launch, reopen }
    private var pending: Pending? = .launch

    mutating func action(_ event: Event, setupOpen: Bool, panelOpen: Bool) -> Action? {
        switch event {
        case let .activate(hasWindow):
            guard let request = pending else { return nil }
            pending = nil
            // On launch, respect a window already chosen by the user or by first-run setup.
            if request == .launch && hasWindow { return nil }
        case .reopen(active: false):
            // A Dock click also activates the app. A background open (-g) must not take the keyboard.
            pending = .reopen
            return nil
        case .reopen(active: true), .menu:
            pending = nil
        }
        if setupOpen { return .focusSetup }
        return panelOpen ? .focusPanel : .openPanel
    }
}

// MARK: - The controller

final class AppController: NSObject {
    private let log = Log("app")
    private let connection = CoreConnection()
    private let launcher = CoreLauncher()
    private var state = UIState()

    private var statusItem: NSStatusItem?
    private let updateItem = NSMenuItem(title: AppUpdater.Phase.idle.menuTitle, action: nil, keyEquivalent: "")
    private var hasDraft = false
    /// The one always-present surface: the three buttons when idle, the bar's states otherwise. The
    /// user drags it anywhere; the panel, toasts and cards with no target open from it.
    private var pill: PillWindow!
    private var toast: ToastWindow!
    private var overlay: OverlayController!
    private var panel: PanelWindow!
    private var appOpen = AppOpen()
    private var consent: ConsentWindow!
    private var settingsModel: SettingsModel!
    private var settingsWindow: SettingsWindow?
    private var updateWindow: UpdateWindow?
    private let setupStore = SetupStore()
    private var setupWindow: SetupWindow?
    /// ⌥Space could not be registered: the setup window says so too.
    private var hotkeyTaken = false
    /// The ⌥Space notice, shown on an idle bar until the user has seen it.
    private var hotkeyNotice = HotkeyNoticeShelf(registered: true)

    private let mic = MicCapture()
    private var inputMonitor: MicInputMonitor?
    private var microphoneUID = ""
    /// `Speaker.enabled`: only then is there an own voice to take out of the mic.
    private var readsAloud = false
    private let transcriber = Transcriber()
    /// Which engine transcribes (the core's `stt.engine`). Apple's runs only while it says apple.
    private var stt = SttSwitch()
    /// `stt.appleActive`, for the audio thread: the mic feeds Apple's transcriber only while set.
    private let feedApple = Locked(false)
    /// Initial warm-ups are serialized. Stop invalidates even a queued warm-up.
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
    private var barActions = BarActions()

    /// Connect the shell, its shared settings and the core.
    func start() {
        buildStatusItem()

        pill = PillWindow()
        pill.onTap = { [weak self] in self?.togglePanel() }
        pill.onBar = { [weak self] button, tapped in
            guard let self, let msg = barActions.tap(button, tapped: tapped, current: state.activityBar,
                                                     pressed: pill.pressedBar, tNs: nowNs()) else { return }
            send(msg)
        }
        pill.onDock = { [weak self] in self?.perform(DockActions.action(for: $0, tNs: nowNs())) }
        // Dragged or snapping: the cards move with it; a morph: they spring to their new places.
        pill.onMove = { [weak self] _, rigid in self?.layoutAttached(animated: !rigid) }
        pill.followContext = { [weak self] in
            guard let self else { return ([], [:]) }
            let cards = self.attachedCards.map { card in
                let model = (card as? PanelWindow)?.model
                return PillFollow.Card(size: card.cardSize, panelSide: model?.side, panelLimit: model?.maxHeight)
            }
            return (cards, self.state.marks)
        }
        toast = ToastWindow()
        toast.onAction = { [weak self] in self?.perform($0) }
        toast.onLayout = { [weak self] in self?.layoutAttached(animated: true) }
        overlay = OverlayController(send: { [weak self] in self?.sendFromUI($0) })
        panel = PanelWindow(send: { [weak self] in self?.sendFromUI($0) },
                            sendTyped: { [weak self] in self?.send($0) ?? false })
        // Pass the warning destination through the same route as the Settings gear.
        panel.onOpenSettings = { [weak self] in self?.perform(.openSettings($0)) }
        panel.onLayout = { [weak self] in self?.layoutAttached(animated: false) }
        consent = ConsentWindow(send: { [weak self] msg in
            guard let self else { return }
            if case let .uiConsent(cloud) = msg { answerConsent(cloud) } else { send(msg) }
        })
        consent.onLayout = { [weak self] in self?.layoutAttached(animated: true) }
        settingsModel = SettingsModel(send: { [weak self] msg in
            guard let self else { return }
            for effect in SettingsActions.effects(of: msg) {
                switch effect {
                case let .answerConsent(cloud): answerConsent(cloud)
                case let .movePill(corner): pill.cornerPicked(corner)
                case let .send(msg): send(msg)
                }
            }
        })

        // Privacy works even when Setup has never opened in this process.
        let permissions: SetupModel = SetupModel(state: SetupState(completed: setupStore.completed),
                                     perform: PermissionProbe.perform)
        permissions.snapshot = PermissionProbe.snapshot
        // Compare consecutive checks so each permission change takes effect once.
        permissions.checked = { [weak self] previous, snapshot in
            // The timer must not retain the app controller.
            guard let self else { return }
            // Always listening may already be waiting for the first grant.
            if previous.mic != .authorized, snapshot.mic == .authorized, session.micOpen, !mic.isRunning {
                openMic(userInitiated: false)
            }
            // Clear only the notice whose grant has been confirmed.
            if let item = SetupActions.permission(for: state.bar), snapshot.allows(item) {
                state.bar = SetupActions.missingNote(snapshot) ?? BarState(kind: .idle, text: "")
                render()
            }
        }
        settingsModel.permissions = permissions
        configureUpdater()
        LocalModels.shared.useModel = { [weak self] in self?.send($0) ?? false }
        LocalModels.shared.openSettings = { [weak self] in self?.showSettings(section: .models) }
        // Refresh the restart button even when the installer finishes in another window.
        KevModel.shared.onDownloadChange = { [weak self] in self?.updateRestartAvailability() }
        LocalModels.shared.onDownloadChange = { [weak self] in self?.updateRestartAvailability() }
        LocalModels.shared.onChange = { [weak self] in
            self?.refreshSetupModel()
            if let model = self?.settingsModel, model.visible { model.requestModels() }
        }
        connection.onState = { [weak self] in self?.connectionChanged($0) }
        connection.onMessage = { [weak self] in self?.handle($0) }

        inputMonitor = MicInputMonitor { [weak self] in self?.refreshInputs() }
        settingsModel.inputs = MicInputs.current()
        mic.onConfigurationChange = { [weak self] in self?.refreshInputs(force: true) }
        mic.onChunk = { [connection, transcriber, feedApple, meter = pill.model.micMeter] tNs, samples in
            meter.feed(samples, atNs: tNs)
            connection.sendAudio(tNs: tNs, samples: samples)
            feedApple.with { if $0 { transcriber.feed(samples, tNs: tNs) } }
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
            return panel.isKeyWindow || settingsWindow?.isKeyWindow == true || updateWindow?.isKeyWindow == true
        }
        inputTap.start()

        let events = NSWorkspace.shared.notificationCenter
        events.addObserver(self, selector: #selector(sleeping), name: NSWorkspace.willSleepNotification, object: nil)
        events.addObserver(self, selector: #selector(woke), name: NSWorkspace.didWakeNotification, object: nil)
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
        LocalModels.shared.stop()
        settingsModel.updater.stop()
        NSWorkspace.shared.notificationCenter.removeObserver(self)
        pill.model.micMeter.setEnabled(false)
        switchStt(stt.set(nil))
        inputMonitor = nil
        mic.stop()
        hotkeys.stop()
        inputTap.stop()
        connection.close()
        launcher.terminate()
    }

    private func refreshSetupModel() {
        guard let setupWindow else { return }
        let local = LocalModels.shared
        let ready = LocalPlan.readyForSetup(settings: state.settings, bundled: local.isBundled, phase: local.phase)
        setupWindow.feed(.modelReady(ready))
    }

    /// The setup window, in front. Only on first launch and from Setup… in the menu: both are the
    /// user's own action. Core messages only update it (`routeToSetup`).
    @objc func showSetup() {
        let window: SetupWindow
        if let setupWindow {
            window = setupWindow
        } else {
            // Reuse the permission history collected while Privacy was open.
            window = SetupWindow(model: settingsModel.permissions, store: setupStore,
                                 send: { [weak self] in self?.send($0) },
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
        refreshSetupModel()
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
        if !cloud { settingsModel.updater.configure(settings: [:]) }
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
        // A warning targets its own row even when several permissions are missing.
        settingsModel.permissionFocus = section == .privacy ? SetupActions.permission(for: state.bar) : nil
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
        switch msg {
        case .hotkey(.escEsc, _), .uiStop(nil, _):
            // A global Stop discards a partial or pending voice command too.
            // Stopping one agent leaves the user's conversation intact.
            pill.model.micMeter.setEnabled(false)
            if stt.appleActive {
                feedApple.with { _ in transcriber.cancel() }
                transcriber.prepare(on: sttJobs)
            }
        default: break
        }
        let delivered = connection.send(msg)
        var dismissed = state.dismissFailure(for: msg)
        if delivered, case .userDismiss = msg {
            dismissed = state.dismissQuestionNote(nowNs: nowNs()) || dismissed
        }
        if linkProblem == nil,
           let notice = ConnectionNotice.bar(after: msg, delivered: delivered, userInitiated: userInitiated) {
            state.bar = notice
            render()
        } else if dismissed {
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
        if !up {
            settingsModel.updater.configure(settings: [:])
            switchStt(stt.set(nil))
            inputTap.driverPid = nil
            state.note = PillNote()
            barActions = BarActions()
        }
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

    /// Apply core messages to the app and keep the settings pages in sync.
    private func handle(_ msg: CoreMsg) {
        let now = nowNs()
        reduce(&state, msg, nowNs: now)
        switch msg {
        case let .speak(text):
            speaker.speak(text, settings: state.settings)
        case let .bar(bar):
            if Speaker.interrupted(by: bar, echoCancelled: mic.cancelsEcho) { speaker.stop() }
        case let .ocrRequest(request, pngPath, origin):
            OCR.recognize(request: request, pngPath: pngPath, origin: origin) { [weak self] reply in
                self?.send(reply)
            }
        case let .sttFinalize(utterance, throughNs):
            if stt.appleActive, transcriber.finalize(throughNs: throughNs, utterance: utterance) {
                missedSpeech()
            }
        case let .sttEngine(engine):
            switchStt(stt.set(engine))
        case .settings:
            LocalModels.shared.configure(settings: state.settings)
            refreshSetupModel()
            // Follow the local Kev choice even when cloud models handle other tasks.
            KevModel.shared.configure(state.settings)
            settingsModel.updater.configure(settings: state.settings)
            // The socket may connect before the driver starts. The initial settings
            // snapshot arrives after startup, including on a core restart.
            inputTap.driverPid = ActivityFilter.driverPid(home: Paths.home(), corePid: connection.peerPid)
            // bar.corner is where the pill starts; a new one picked in Settings moves it there.
            if let corner = state.settings["bar.corner"]?.stringValue.flatMap(BarCorner.init(rawValue:)) {
                pill.startingCorner(corner)
            }
            // bar.orientation lays the pill across or stands it up, on the edges it rests on.
            if state.settings["bar.orientation"] != nil {
                pill.orientationChanged(PillOrientation(setting: state.settings["bar.orientation"]))
            }
            let previousUID = microphoneUID
            let readAloud = readsAloud
            readsAloud = Speaker.enabled(state.settings)
            microphoneUID = state.settings[settingsKey(for: .microphone)]?.stringValue ?? ""
            let mode = ListenMode(setting: state.settings["general.listen_mode"])
            // Always on from a snapshot opens the mic only if it is already granted: no prompt here.
            let wasOpen = session.micOpen
            if mode != session.mode { apply(session.setMode(mode), tNs: now, userInitiated: false) }
            if previousUID != microphoneUID || readAloud != readsAloud, wasOpen { refreshInputs(force: true) }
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
            if transcriber.finalize(micClosed: !mic.isRunning) { missedSpeech() }
        },
        send: { [weak self] action, t, user in self?.send(.hotkey(action: action, tNs: t), userInitiated: user) },
        // Queued behind the tail chunks `closeMic` just sent: one write queue, in order.
        micClosed: { [weak self] in self?.send(.micClosed(tNs: nowNs()), userInitiated: false) })

    /// Switch only the audio source. Keep the current hold, hands-free session and transcriber.
    private func refreshInputs(force: Bool = false) {
        let inputs = MicInputs.current()
        settingsModel.inputs = inputs
        let route = inputs.route(microphoneUID)
        guard session.micOpen,
              force || !mic.isRunning || mic.deviceID != (route.preferredID ?? route.defaultID) else { return }
        mic.stop()
        openMic(userInitiated: false)
        updateStatusTitle()
    }

    private func openMic(userInitiated: Bool) {
        switch MicGate.decide(MicCapture.permission, userInitiated: userInitiated) {
        case .open:
            let route = settingsModel.inputs.route(microphoneUID)
            do {
                try mic.start(route: route, cancelEcho: readsAloud)
                let fellBack = route.preferredID != nil && mic.deviceID != route.preferredID
                settingsModel.failedInputUID = fellBack ? microphoneUID : nil
            } catch {
                log.error("mic failed to open: \(error)")
            }
            if stt.appleActive, transcriber.currentStatus != .ready {
                transcriber.prepare(on: sttJobs)
            }
        case let .note(note):
            // Say where to turn it on; never ask macOS here, and never raise a window over the user.
            state.bar = note
            render()
        case .wait:
            log.notice("microphone not authorized (\(MicCapture.permission.rawValue)); waiting for setup")
        }
    }

    private func missedSpeech() {
        state.bar = BarState(kind: .waiting, text: "Speech was still starting. Please say that again.")
        render()
    }

    @objc private func sleeping(_ note: Notification) {
        if state.dismissFailure() { render() }
        pill.model.micMeter.setEnabled(false)
        switchStt(stt.suspend(true))
    }

    @objc private func woke(_ note: Notification) {
        switchStt(stt.suspend(false))
        updateStatusTitle()
    }

    /// The core selects the engine again after each connection. Nothing
    /// captured before sleep or a switch can arrive in the new session.
    private func switchStt(_ effect: SttSwitch.Effect?) {
        switch effect {
        case .start?:
            log.info("speech to text: apple")
            feedApple.with { $0 = true }
            transcriber.prepare(on: sttJobs)
        case .stop?:
            log.info("apple's transcriber stops")
            feedApple.with { $0 = false }
            transcriber.cancel()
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
        let bar = link.shown(state.displayBar(nowNs: now), nowNs: now)
        let shown = hotkeyNotice.shown(bar)
        let tone = PillTone.of(shown, failedAgents: PillTone.failedAgents(state.panel))
        pill.show(shown, countdown: barCountdown(state), micOpen: mic.isRunning, tone: tone,
                  workStartedNs: state.workStartedNs)
        hotkeyNotice.drew(bar, connected: state.connected, nowNs: now)
        let setupOpen = setupWindow?.isOpen ?? false
        pill.setShown(PillVisibility.shown(setupOpen: setupOpen, bar: shown))
        overlay.update(state)
        let projected = state.bar.isEmptyRest && shown == state.activityBar && shown != state.bar
        let readout = PanelReadout(shown, tone: tone, projectsCards: projected, idle: state.idleForReadout)
        panel.update(state.panel, readout: readout, countdowns: confirmCountdowns(state),
                     workStartedNs: state.workStartedNs,
                     status: link.panelStatus(agents: StatusTitle.activeAgents(state.panel), nowNs: now),
                     resting: state.connected && shown.kind == .idle && shown.isEmptyRest
                        && state.workStartedNs == nil && !state.waitingOnUser)
        scheduleLinkNotice(nowNs: now)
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

    func didActivate() {
        let hasWindow = NSApp.keyWindow != nil || setupWindow?.isOpen == true
            || settingsWindow?.isVisible == true || updateWindow?.isVisible == true
        showWingsuit(.activate(hasWindow: hasWindow))
    }

    @objc private func showFromMenu() { showWingsuit(.menu) }

    /// The Dock and Show Wingsuit both reveal the existing UI, even on repeated clicks.
    func showWingsuit(_ event: AppOpen.Event) {
        switch appOpen.action(event, setupOpen: setupWindow?.isOpen == true, panelOpen: panel.isOpen) {
        case .focusSetup: setupWindow?.makeKeyAndOrderFront(nil)
        case .focusPanel: panel.makeKeyAndOrderFront(nil)
        case .openPanel: panel.show()
        case nil: break
        }
    }

    private var attachedCards: [PillAttached] {
        ([toast, consent, panel] as [PillAttached?]).compactMap { $0 }.filter(\.isAttached)
    }

    /// Stacks the cards attached to the pill (the toast, the consent card, the panel, nearest first) on
    /// the side of the pill with room, and tells the overlay where its cards with no target go: beyond
    /// them. `animated`: cards spring to new places; otherwise they move with the pill at once.
    private func layoutAttached(animated: Bool) {
        guard let pill else { return }
        let anchor = pill.pillFrame
        let visible = PillWindow.visibleFrame(for: anchor)
        panel.setMaxHeight(PillAttach.maxCardHeight(in: visible))
        var occupied = anchor
        for card in attachedCards {
            if card === panel {
                // Avoid destinations, not the interpolated points in a glide.
                let targets = PanelTargets.protectedAreas(state.marks.values.map(\.mark), screens: NSScreen.screens)
                let previous = panel.model.side
                let place = panel.clearTargets(targets, anchor: occupied, visible: visible,
                                               holdingPill: pill.pressedBar != nil)
                // A side-to-side spring would cross the control during preview.
                panel.attach(card: place.frame, side: place.side,
                             animated: animated && (targets.isEmpty || place.side == previous))
                occupied = occupied.union(place.frame)
            } else {
                let place = PillAttach.place(size: card.cardSize, pill: occupied, visible: visible)
                card.attach(card: place.frame, side: place.side, animated: animated)
                occupied = occupied.union(place.frame)
            }
        }
        overlay?.setPill(pill.isVisible ? occupied : nil)
    }

    /// Renders again when a core that is away has been away long enough to say so, or a note ends.
    private func scheduleLinkNotice(nowNs now: UInt64) {
        linkTimer?.invalidate()
        linkTimer = nil
        let deadlines = [link.noticeDueNs(nowNs: now), state.note.dueNs(nowNs: now), state.failureDueNs]
        guard let due = deadlines.compactMap({ $0 }).min() else { return }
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

    private func configureUpdater() {
        let updater = settingsModel.updater
        updater.savePreference = { UserDefaults.standard.set($0, forKey: "checkForUpdatesAutomatically") }
        updater.onChange = { [weak self] title, busy in
            self?.updateItem.title = title
            self?.updateItem.action = busy ? nil : #selector(AppController.updateFromMenu)
        }
        updater.prepare = { [weak self] release, progress in
            let stage = try await UpdateInstaller.prepare(release) { step in
                DispatchQueue.main.async { progress(step) }
            }
            return { [weak self] in
                try stage.install(core: self?.launcher.ownedPID)
                NSApp.terminate(nil)
            }
        }
        panel.model.draftChanged = { [weak self] hasText in
            self?.hasDraft = hasText
            self?.updateRestartAvailability()
        }
    }

    /// Explain why the user may need to wait before relaunching.
    private func updateRestartAvailability() {
        // Give the active Kev installer priority over the local model download message.
        let reason = KevModel.shared.busy ? "Wait for Kev to finish before restarting." : LocalModels.shared.downloading
            ? "Finish or cancel the model download before restarting."
            : AppUpdater.restartBlocker(state, session: session, hasDraft: hasDraft)
        if settingsModel.updater.blocker != reason { settingsModel.updater.blocker = reason }
    }

    @objc private func updateFromMenu() {
        let updater = settingsModel.updater
        updater.perform()
        if updateWindow == nil { updateWindow = UpdateWindow(updater: updater) }
        updateWindow?.show()
    }

    private func buildStatusItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        item.button?.image = MenuBarIcon.image()  // a template: macOS tints it
        item.button?.imagePosition = .imageLeading
        let menu = NSMenu()
        menu.addItem(NSMenuItem(title: StatusTitle.build(Bundle.main.infoDictionary), action: nil, keyEquivalent: ""))
        menu.addItem(.separator())
        let show = NSMenuItem(title: "Show Wingsuit", action: #selector(showFromMenu), keyEquivalent: "")
        show.target = self
        menu.addItem(show)
        let settings = NSMenuItem(title: "Settings…", action: #selector(showSettingsFromMenu), keyEquivalent: ",")
        settings.target = self
        menu.addItem(settings)
        let setup = NSMenuItem(title: "Setup…", action: #selector(showSetup), keyEquivalent: "")
        setup.target = self
        menu.addItem(setup)
        updateItem.target = self
        updateItem.action = #selector(updateFromMenu)
        menu.addItem(updateItem)
        menu.addItem(.separator())
        menu.addItem(NSMenuItem(title: "Quit Wingsuit", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q"))
        item.menu = menu
        statusItem = item
    }

    private func updateStatusTitle() {
        updateRestartAvailability()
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
