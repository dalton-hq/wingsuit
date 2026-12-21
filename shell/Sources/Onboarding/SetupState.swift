import Foundation

// The first-run setup window's state (Task 43): a live checklist of every one-time step in
// docs/onboarding.md that the app can see. Pure: events in, effects out. PermissionProbe checks and
// asks; SetupWindow draws and feeds events. Speech Recognition is never a row: Apple's on-device
// transcriber works without it (docs/reference/apple-shell-apis.md, finding 2).

/// One row, in onboarding order (step 5's grants, then cua-driver and cloud models).
enum SetupItem: CaseIterable, Hashable {
    case microphone, accessibility, inputMonitoring, screenRecording, cuaDriver, cloud

    /// Every row but the cloud must be green for setup to be done.
    var required: Bool { self != .cloud }
}

enum MicStatus: Equatable {
    case notDetermined, denied, authorized
}

/// What the silent checks say (PermissionProbe.snapshot()).
struct PermissionSnapshot: Equatable {
    var mic: MicStatus
    var accessibility: Bool
    var inputMonitoring: Bool
    var screenRecording: Bool

    /// Only an actual grant can dismiss a permission warning.
    func allows(_ item: SetupItem) -> Bool {
        // Keep core checks and cloud consent outside the macOS list.
        switch item {
        // Only explicit approval lets Wingsuit hear commands.
        case .microphone: return mic == .authorized
        // App control depends on the Accessibility grant.
        case .accessibility: return accessibility
        // Global stop keys need permission to observe input.
        case .inputMonitoring: return inputMonitoring
        // Reading screen pixels needs a separate grant.
        case .screenRecording: return screenRecording
        // Neither item has a macOS permission switch.
        case .cloud, .cuaDriver: return false
        }
    }

    static let none = PermissionSnapshot(mic: .notDetermined, accessibility: false, inputMonitoring: false,
                                         screenRecording: false)
}

struct SetupState: Equatable {
    var perms = PermissionSnapshot.none
    /// Rows whose Grant was pressed in this process: the next press opens System Settings instead.
    var requested: Set<SetupItem> = []
    /// The latest `doctor.report`; nil until the first one.
    var doctor: [DoctorCheckMsg]?
    /// When the doctor was last asked or last answered.
    var lastDoctorNs: UInt64 = 0
    /// Some cloud provider can be used: a Claude sign-in (the doctor's `anthropic` check) or a
    /// provider key (`cloud_keys`). nil until a report has either.
    var cloudReady: Bool?
    /// `privacy.cloud_consent` from the latest `settings.snapshot`.
    var cloudConsent: Bool?
    /// `privacy.cloud_consent_asked`: the user answered, in this process or an earlier one. With no
    /// consent, that answer was "Stay local", which the core remembers across relaunches.
    var consentAsked = false
    /// The pending `consent.request` text.
    var consentText: String?
    /// The answer to the current consent request, once given here (nil: not answered).
    var consentAnswer: Bool?
    /// ⌥Space could not be registered: another app holds it.
    var hotkeyTaken = false
    /// The connection to the core, as far as the window has heard: true while it is up, false once it
    /// is down, nil before either.
    var linkUp: Bool?
    /// Since when the first report is awaited: the window last opened. nil before.
    var awaitingSinceNs: UInt64?
    /// No doctor report came within `setupDoctorIntervalNs` of that.
    var doctorOverdue = false
    /// A poll in this process saw Accessibility off. If it turns on, the embedded cua-driver, which
    /// reads its grants only at start, needs a relaunch.
    var accessibilitySeenOff = false
    /// Source builds and external providers manage their own models. For the bundled
    /// local plan, permissions alone must not mark a fresh install as complete.
    var modelReady = true
    /// Every required row was green once. Kept in UserDefaults as `setup.completed`.
    var completed = false

    /// Both checklists need the same relaunch history.
    mutating func observe(_ snapshot: PermissionSnapshot) {
        perms = snapshot
        // Remember if access was ever off so we can offer a relaunch.
        accessibilitySeenOff = accessibilitySeenOff || !snapshot.accessibility
    }

    init(completed: Bool = false) {
        self.completed = completed
    }
}

enum SetupEvent: Equatable {
    case opened(nowNs: UInt64)
    case polled(PermissionSnapshot, nowNs: UInt64)
    case doctor([DoctorCheckMsg], nowNs: UInt64)
    case settings(cloudConsent: Bool, asked: Bool = false)
    case consentRequested(String)
    /// The consent request was answered somewhere else (the bar's card).
    case consentAnswered(Bool)
    /// The connection to the core went down or came back.
    case link(up: Bool, nowNs: UInt64)
    case grantTapped(SetupItem)
    case checkAgainTapped
    case consentTapped(cloud: Bool)
    case relaunchTapped
    case doneTapped
    /// ⌥Space could not be registered.
    case hotkeyTaken
    case modelReady(Bool)
}

/// What the window does. None of them brings the window forward: only the user does that (first launch
/// or Setup…), never a poll, a report or a reconnect.
enum SetupEffect: Equatable {
    case requestMicrophone
    case requestAccessibility
    case requestInputMonitoring
    case requestScreenRecording
    case openPane(String)
    case sendDoctorRequest
    case sendConsent(Bool)
    case relaunch
    case persistCompleted
    case close
}

/// System Settings › Privacy & Security panes, exactly as docs/onboarding.md step 5 lists them.
enum SetupPanes {
    /// The same destinations serve Allow, Manage and warning links.
    static let permissions: [SetupItem: String] = [
        // Link voice and app control warnings to their own macOS panes.
        .microphone: microphone, .accessibility: accessibility,
        // Keep keyboard monitoring separate from screen capture.
        .inputMonitoring: inputMonitoring, .screenRecording: screenRecording,
    ]

    static let microphone = "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
    static let accessibility = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
    static let inputMonitoring = "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
    static let screenRecording = "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
}

/// The words on the window. Titles and why lines are docs/onboarding.md step 5's.
enum SetupCopy {
    static let windowTitle = "Set up Wingsuit"
    static let grant = "Allow…"
    /// Use this label when macOS requires a manual change.
    static let openSettings = "Open System Settings"
    static let checkAgain = "Check again"
    static let relaunchHint = "Turned it on? Relaunch to finish."
    static let checking = "Checking…"
    static let signedOut =
        "Optional. Add a provider key in Settings \u{203a} Models, or sign in to Claude with ant auth login in Terminal."
    static let usingCloud = "Using cloud models"
    static let stayingLocal = "Staying local"
    static let relaunch = "Relaunch Wingsuit"
    static let coreDown = "Wingsuit isn't working right now. Quit it from its menu bar icon, then open it again."
    /// A red background-control row whose check gave no fix.
    static let cuaFallback = "Background control didn't pass its check. Check again, and if it still fails, reinstall Wingsuit."

    /// A notice under the intro, when something outside the list stops Wingsuit from hearing you.
    static func notice(_ s: SetupState) -> String? {
        s.hotkeyTaken ? HotkeyNotice.taken : nil
    }
    static let done = "Done"

    /// The footer's note: what to do last, or that it's all set. Nothing while there is nothing to say.
    static func footer(_ s: SetupState) -> String? {
        if SetupChecklist(s).showRelaunch { return "If you’ve turned on access, relaunch once to finish." }
        if allRequiredGreen(s) { return s.hotkeyTaken ? "You can type in the Wingsuit panel." : "Hold ⌥ Space to talk, or type in the Wingsuit panel." }
        return nil
    }

    static func title(_ item: SetupItem) -> String {
        switch item {
        case .microphone: return "Microphone"
        case .accessibility: return "Accessibility"
        case .inputMonitoring: return "Input Monitoring"
        case .screenRecording: return "Screen & System Audio Recording"
        case .cuaDriver: return "Background control"
        case .cloud: return "Cloud models (optional)"
        }
    }

    /// Explain what each permission lets Wingsuit do in everyday terms.
    static func why(_ item: SetupItem) -> String {
        switch item {
        // All listening modes share the same microphone grant.
        case .microphone:
            return "to hear voice commands and use Always listening on this Mac"
        // Explain how access affects other apps.
        case .accessibility:
            return "to read controls, click buttons and type in other apps"
        // Name the safety shortcuts that depend on global input.
        case .inputMonitoring:
            return "to stop all agents when you press Esc twice and pause an agent when you take over"
        // Explain when the agent needs a picture of the window.
        case .screenRecording:
            return "to read text in windows that Accessibility cannot read"
        case .cuaDriver:
            return "how agents click and type in other apps without taking your cursor or focus; nothing to grant"
        case .cloud:
            return "a provider's models, used only after you agree; without them, everything runs on this Mac"
        }
    }
}

enum SetupDot: Equatable {
    case green, amber, red, gray
}

struct SetupRow: Equatable {
    var item: SetupItem
    var title: String
    var why: String
    var dot: SetupDot
    var detail: String?
    /// The row's button, if any.
    var button: String?
    /// A second button (the cloud consent: "Stay local" beside "Use cloud").
    var altButton: String?
}

/// The doctor is asked again after this long without a report, while the window polls.
let setupDoctorIntervalNs: UInt64 = 5_000_000_000
/// The same, once setup is completed and every required row is green.
let setupDoctorIdleIntervalNs: UInt64 = 30_000_000_000

// MARK: - Reducer

/// Update the checklist and return the actions the app should perform.
func reduce(_ s: inout SetupState, _ e: SetupEvent) -> [SetupEffect] {
    var out: [SetupEffect] = []
    switch e {
    case let .opened(now):
        s.lastDoctorNs = now
        s.awaitingSinceNs = now
        s.doctorOverdue = false  // an earlier opening's wait says nothing about this one
        out.append(.sendDoctorRequest)
    // Keep restart history consistent with checks made in Privacy.
    case let .polled(snapshot, now):
        let changed = snapshot != s.perms
        s.observe(snapshot)
        if s.doctor == nil, let since = s.awaitingSinceNs, now >= since &+ setupDoctorIntervalNs {
            s.doctorOverdue = true
        }
        // Once everything is done, the doctor (which starts a cua-driver each run) is asked rarely.
        let interval = s.completed && allRequiredGreen(s) ? setupDoctorIdleIntervalNs : setupDoctorIntervalNs
        if changed || now >= s.lastDoctorNs &+ interval {
            s.lastDoctorNs = now
            out.append(.sendDoctorRequest)
        }
    case let .doctor(checks, now):
        s.doctor = checks
        s.doctorOverdue = false
        s.lastDoctorNs = max(s.lastDoctorNs, now)
        // A warning (`ok` with a fix) is the doctor's "none": no sign-in, no key.
        let ready = checks.filter { $0.id == "anthropic" || $0.id == "cloud_keys" }.map { $0.ok && $0.fix == nil }
        s.cloudReady = ready.isEmpty ? nil : ready.contains(true)
    case let .settings(cloudConsent, asked):
        s.cloudConsent = cloudConsent
        s.consentAsked = asked
        // The core marks the question asked once it has an answer: from then on the snapshot is the
        // answer, newer than any given here. (A snapshot from before the answer leaves it alone.)
        if asked {
            s.consentAnswer = nil
            s.consentText = nil
        }
    case let .consentRequested(text):
        s.consentText = text
        s.consentAnswer = nil
    case let .consentAnswered(cloud):
        s.consentAnswer = cloud
        s.consentText = nil
    case let .link(up, now):
        let was = s.linkUp
        s.linkUp = up
        // Back (or up before the first report): ask now rather than at the next poll. Before the
        // window has opened there is nothing to ask for: `.opened` asks.
        if up && was != true && s.awaitingSinceNs != nil && (was == false || s.doctor == nil) {
            s.lastDoctorNs = now
            out.append(.sendDoctorRequest)
        }
    case let .grantTapped(item):
        out += grant(&s, item)
    case .checkAgainTapped:
        out.append(.sendDoctorRequest)
    case let .consentTapped(cloud):
        // One answer per request, but Use Claude after Stay local is a change of mind.
        let current = s.consentAnswer ?? (stayingLocal(s) ? false : nil)
        if current == nil || (current == false && cloud) {
            s.consentAnswer = cloud
            out.append(.sendConsent(cloud))
        }
    case .relaunchTapped:
        out.append(.relaunch)
    case .doneTapped:
        out.append(.close)
    case let .modelReady(ready):
        s.modelReady = ready
    case .hotkeyTaken:
        s.hotkeyTaken = true
    }
    if !s.completed && allRequiredGreen(s) {
        s.completed = true
        out.append(.persistCompleted)
    }
    return out
}

/// Grant: the first press asks macOS; later presses (and a denied mic, which macOS never asks about
/// again) open the pane.
private func grant(_ s: inout SetupState, _ item: SetupItem) -> [SetupEffect] {
    let first = !s.requested.contains(item)
    let effect: SetupEffect?
    switch item {
    case .microphone:
        switch s.perms.mic {
        case .authorized: effect = nil
        case .notDetermined: effect = first ? .requestMicrophone : .openPane(SetupPanes.microphone)
        case .denied: effect = .openPane(SetupPanes.microphone)
        }
    case .accessibility:
        effect = s.perms.accessibility ? nil : first ? .requestAccessibility : .openPane(SetupPanes.accessibility)
    case .inputMonitoring:
        effect = s.perms.inputMonitoring ? nil
            : first ? .requestInputMonitoring : .openPane(SetupPanes.inputMonitoring)
    case .screenRecording:
        effect = s.perms.screenRecording ? nil
            : first ? .requestScreenRecording : .openPane(SetupPanes.screenRecording)
    case .cuaDriver, .cloud:
        effect = nil  // these rows have Check again and the consent buttons instead
    }
    guard let effect else { return [] }
    s.requested.insert(item)
    return [effect]
}

// MARK: - Rows

func rows(_ s: SetupState) -> [SetupRow] {
    SetupItem.allCases.map { row($0, s) }
}

private func row(_ item: SetupItem, _ s: SetupState) -> SetupRow {
    var r = SetupRow(item: item, title: SetupCopy.title(item), why: SetupCopy.why(item), dot: .gray)
    switch item {
    case .microphone:
        switch s.perms.mic {
        case .authorized: r.dot = .green
        case .denied: r.dot = .red; r.button = SetupCopy.openSettings
        case .notDetermined: permission(&r, granted: false, requested: s.requested.contains(item))
        }
    case .accessibility:
        permission(&r, granted: s.perms.accessibility, requested: s.requested.contains(item))
    case .inputMonitoring:
        permission(&r, granted: s.perms.inputMonitoring, requested: s.requested.contains(item), relaunch: true)
    case .screenRecording:
        permission(&r, granted: s.perms.screenRecording, requested: s.requested.contains(item), relaunch: true)
    case .cuaDriver:
        // Down, or never heard from and no report in time. An up core with a slow doctor is running.
        if s.linkUp == false || (s.linkUp == nil && s.doctor == nil && s.doctorOverdue) {
            r.dot = .red
            r.detail = SetupCopy.coreDown
            break
        }
        guard let checks = s.doctor else {
            r.detail = SetupCopy.checking
            break
        }
        let cua = ["cua_driver", "cua_permissions"].map { id in checks.first { $0.id == id } }
        if cua.allSatisfy({ $0?.ok == true }) {
            r.dot = .green
        } else {
            r.dot = .red
            r.detail = cua.compactMap { $0 }.first { !$0.ok }?.fix ?? SetupCopy.cuaFallback
            r.button = SetupCopy.checkAgain
        }
    case .cloud:
        cloud(&r, s)
    }
    return r
}

private func permission(_ r: inout SetupRow, granted: Bool, requested: Bool, relaunch: Bool = false) {
    if granted {
        r.dot = .green
    } else if requested {
        r.dot = .amber
        r.button = SetupCopy.openSettings
        if relaunch { r.detail = SetupCopy.relaunchHint }
    } else {
        r.dot = .gray
        r.button = SetupCopy.grant
    }
}

private func cloud(_ r: inout SetupRow, _ s: SetupState) {
    guard s.doctor != nil else {
        r.detail = SetupCopy.checking
        return
    }
    guard s.cloudReady == true else {
        r.dot = .gray
        r.detail = SetupCopy.signedOut
        r.button = SetupCopy.checkAgain
        return
    }
    if s.cloudConsent == true || s.consentAnswer == true {
        r.dot = .green
        r.detail = SetupCopy.usingCloud
    } else if stayingLocal(s) {
        r.dot = .green
        r.detail = SetupCopy.stayingLocal
        r.button = ConsentCopy.useClaude  // the user can change their mind here
    } else {
        r.dot = .amber
        r.detail = ConsentCopy.shown(s.consentText ?? "")
        r.button = ConsentCopy.useClaude
        r.altButton = ConsentCopy.stayLocal
    }
}

/// Keep the normal checklist to the four permission prompts. Show a diagnostic only
/// when it adds information, and keep a genuine choice of cloud provider visible.
struct SetupChecklist {
    let permissions: [SetupRow]
    let extras: [SetupRow]
    let next: SetupItem?
    let showRelaunch: Bool
    var granted: Int { permissions.filter { $0.dot == .green }.count }

    init(_ state: SetupState) {
        let list = rows(state)
        let grants = list.filter { $0.item != .cuaDriver && $0.item != .cloud }
        permissions = grants
        // Some switches still read as off until the next launch. Keep their Settings
        // buttons available, while highlighting the next grant the user can start.
        next = SetupActions.primaryItem(grants.filter { !state.requested.contains($0.item) })
        showRelaunch = relaunchOffered(state) && state.perms.mic == .authorized
            && state.perms.accessibility && next == nil
        let waitingForAccess = !state.perms.accessibility || !state.perms.screenRecording
        let driverOK = state.doctor?.first { $0.id == "cua_driver" }?.ok == true
        extras = list.filter { row in
            switch row.item {
            case .cuaDriver:
                if row.dot == .green { return false }
                if row.detail == SetupCopy.coreDown { return true }
                if row.dot == .gray { return grants.allSatisfy { $0.dot == .green } }
                return !(waitingForAccess && driverOK)
            case .cloud:
                return state.cloudReady == true || state.consentText != nil
            default:
                return false
            }
        }
    }
}

// MARK: - Queries

/// "Stay local" was answered: here, or earlier and remembered by the core (no consent, asked), with no
/// newer request pending.
private func stayingLocal(_ s: SetupState) -> Bool {
    if s.cloudConsent == true { return false }
    if let answer = s.consentAnswer { return !answer }
    return s.consentText == nil && s.consentAsked
}

/// Input Monitoring and Screen Recording take effect only after a relaunch: offer one when either was
/// requested here and still reads off. Accessibility works for Wingsuit at once, but the embedded
/// cua-driver reads it only at start: offer one too when it turned on in this process.
func relaunchOffered(_ s: SetupState) -> Bool {
    (s.requested.contains(.inputMonitoring) && !s.perms.inputMonitoring)
        || (s.requested.contains(.screenRecording) && !s.perms.screenRecording)
        || (s.accessibilitySeenOff && s.perms.accessibility)
}

func allRequiredGreen(_ s: SetupState) -> Bool {
    s.modelReady && rows(s).allSatisfy { !$0.item.required || $0.dot == .green }
}

/// The window opens by itself only until setup was completed once. A grant revoked later doesn't
/// reopen it; Setup… in the menu does.
func shouldShowOnLaunch(completed: Bool) -> Bool {
    !completed
}

/// The two UserDefaults calls SetupStore makes, so tests can use a dictionary.
protocol BoolDefaults: AnyObject {
    func bool(forKey key: String) -> Bool
    func set(_ value: Bool, forKey key: String)
}

extension UserDefaults: BoolDefaults {}

/// `setup.completed` in UserDefaults.
final class SetupStore {
    static let key = "setup.completed"
    private let defaults: BoolDefaults

    init(defaults: BoolDefaults = UserDefaults.standard) {
        self.defaults = defaults
    }

    var completed: Bool {
        get { defaults.bool(forKey: Self.key) }
        set { defaults.set(newValue, forKey: Self.key) }
    }
}
