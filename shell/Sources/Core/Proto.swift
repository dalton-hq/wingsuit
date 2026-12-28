import Foundation

// The Swift mirror of crates/proto/src/{messages.rs, screen.rs}. The Rust crate is the source of truth.
// Wire conventions:
// - ShellMsg / CoreMsg are internally tagged with "type", Mark with "kind".
// - Unit enums are snake_case strings.
// - Optional account metadata may be absent. Other nil fields encode as explicit null.
// Field names are mapped with explicit coding keys (snake_case on the wire, lowerCamel in Swift).
// Tests/ProtoTests.swift round-trips every file in proto/fixtures and every value in enums.json.

let protocolVersion: UInt32 = 1

/// The one JSON encoder/decoder setup for the socket.
enum ProtoCoding {
    static func encode<T: Encodable>(_ value: T) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.withoutEscapingSlashes]
        return try encoder.encode(value)
    }

    static func decode<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
        try JSONDecoder().decode(type, from: data)
    }
}

/// A string coding key, for the tagged enums.
struct WireKey: CodingKey, ExpressibleByStringLiteral {
    let stringValue: String
    init(stringValue: String) { self.stringValue = stringValue }
    init(stringLiteral value: String) { self.stringValue = value }
    var intValue: Int? { nil }
    init?(intValue: Int) { nil }
}

extension KeyedEncodingContainer {
    /// Encodes `value`, or an explicit null when it is nil (Rust never skips `None`).
    mutating func encodeNullable<T: Encodable>(_ value: T?, forKey key: Key) throws {
        if let value { try encode(value, forKey: key) } else { try encodeNil(forKey: key) }
    }
}

// MARK: - Screen types (screen.rs)

/// A rectangle in global screen points, top-left origin (Accessibility / cua-driver coordinates).
struct Rect: Codable, Equatable, Hashable {
    var x: Double
    var y: Double
    var w: Double
    var h: Double
}

/// A window, identified by owning process and window id.
struct WindowRef: Codable, Equatable, Hashable {
    var pid: Int32
    var windowId: UInt32

    enum CodingKeys: String, CodingKey {
        case pid
        case windowId = "window_id"
    }
}

// MARK: - Arbitrary JSON (serde_json::Value)

/// A JSON value. Integers stay integers on the wire, so the core's typed config accepts them.
enum JSONValue: Codable, Equatable, Hashable {
    case null
    case bool(Bool)
    case int(Int64)
    case double(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() {
            self = .null
        } else if let b = try? c.decode(Bool.self) {
            self = .bool(b)
        } else if let i = try? c.decode(Int64.self) {
            self = .int(i)
        } else if let d = try? c.decode(Double.self) {
            self = .double(d)
        } else if let s = try? c.decode(String.self) {
            self = .string(s)
        } else if let a = try? c.decode([JSONValue].self) {
            self = .array(a)
        } else {
            self = .object(try c.decode([String: JSONValue].self))
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .null: try c.encodeNil()
        case let .bool(b): try c.encode(b)
        case let .int(i): try c.encode(i)
        case let .double(d): try c.encode(d)
        case let .string(s): try c.encode(s)
        case let .array(a): try c.encode(a)
        case let .object(o): try c.encode(o)
        }
    }

    var boolValue: Bool? { if case let .bool(b) = self { return b }; return nil }
    var stringValue: String? { if case let .string(s) = self { return s }; return nil }
    /// The number as a Double, for ints and doubles alike.
    var doubleValue: Double? {
        switch self {
        case let .int(i): return Double(i)
        case let .double(d): return d
        default: return nil
        }
    }
    /// The number as an Int, for ints and whole doubles.
    var intValue: Int? {
        switch self {
        case let .int(i): return Int(i)
        case let .double(d) where d.rounded() == d: return Int(d)
        default: return nil
        }
    }
    var arrayValue: [JSONValue]? { if case let .array(a) = self { return a }; return nil }
    var objectValue: [String: JSONValue]? { if case let .object(o) = self { return o }; return nil }
}

// MARK: - Unit enums

enum HotkeyAction: String, Codable, CaseIterable {
    case pttDown = "ptt_down"
    case pttUp = "ptt_up"
    case toggle
    case escEsc = "esc_esc"
}

enum ActivityKind: String, Codable, CaseIterable {
    case mouseDown = "mouse_down"
    case keyDown = "key_down"
    case scroll
}

/// A speech-to-text engine (`stt.engine`).
enum SttEngine: String, Codable, CaseIterable {
    /// Apple's transcriber, here in the shell.
    case apple
    /// Voxtral Realtime, in the core.
    case voxtral
}

/// What a `ui.intent` says the user just did: the core warms the picker up on it.
enum UiIntentKind: String, Codable, CaseIterable {
    case panelOpen = "panel_open"
    case panelTyping = "panel_typing"
}

enum BarKind: String, Codable, CaseIterable {
    case idle, listening, thinking, acting, agents, waiting, confirm, paused
}

enum BarButton: String, Codable, CaseIterable {
    case stop, resume
}

enum BarFeedback: String, Codable, CaseIterable {
    case answer, question, problem
}

enum AgentState: String, Codable, CaseIterable {
    case working, waiting, confirm, paused, done, failed
}

enum StepStatus: String, Codable, CaseIterable {
    case done, active, countdown, question, failed
}

// MARK: - Structs

struct TextBox: Codable, Equatable {
    var text: String
    var frame: Rect
    var confidence: Float
}

struct BarState: Codable, Equatable {
    var kind: BarKind
    var text: String
    var detail: String?
    var agents: [AgentDot]
    var button: BarButton?
    var countdownMs: UInt32?
    /// Present only while the core is asking for one use of the foreground.
    var borrowId: UInt64?
    /// Older cores leave the meaning of a waiting message unspecified.
    var feedback: BarFeedback?

    init(kind: BarKind, text: String, detail: String? = nil, agents: [AgentDot] = [],
         button: BarButton? = nil, countdownMs: UInt32? = nil, borrowId: UInt64? = nil,
         feedback: BarFeedback? = nil) {
        self.kind = kind
        self.text = text
        self.detail = detail
        self.agents = agents
        self.button = button
        self.countdownMs = countdownMs
        self.borrowId = borrowId
        self.feedback = feedback
    }

    enum CodingKeys: String, CodingKey {
        case kind, text, detail, agents, button, feedback
        case countdownMs = "countdown_ms"
        case borrowId = "borrow_id"
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(kind, forKey: .kind)
        try c.encode(text, forKey: .text)
        try c.encodeNullable(detail, forKey: .detail)
        try c.encode(agents, forKey: .agents)
        try c.encodeNullable(button, forKey: .button)
        try c.encodeNullable(countdownMs, forKey: .countdownMs)
        try c.encodeIfPresent(borrowId, forKey: .borrowId)
        try c.encodeIfPresent(feedback, forKey: .feedback)
    }
}

struct AgentDot: Codable, Equatable, Hashable {
    var agent: String
    var state: AgentState
}

struct Step: Codable, Equatable {
    var n: UInt32
    var label: String
    var rect: Rect?

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(n, forKey: .n)
        try c.encode(label, forKey: .label)
        try c.encodeNullable(rect, forKey: .rect)
    }
}

struct Badge: Codable, Equatable {
    var n: UInt32
    var rect: Rect
}

struct PanelState: Codable, Equatable {
    var youSaid: String
    var agents: [AgentCard]
    var footer: String
    /// Text typed now changes the user's running task instead of queuing as another. Off the wire when false.
    var changesTask = false

    enum CodingKeys: String, CodingKey {
        case youSaid = "you_said"
        case agents, footer
        case changesTask = "changes_task"
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(youSaid, forKey: .youSaid)
        try c.encode(agents, forKey: .agents)
        try c.encode(footer, forKey: .footer)
        if changesTask { try c.encode(changesTask, forKey: .changesTask) }
    }
}

// In an extension, so the memberwise initializer stays.
extension PanelState {
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        youSaid = try c.decode(String.self, forKey: .youSaid)
        agents = try c.decode([AgentCard].self, forKey: .agents)
        footer = try c.decode(String.self, forKey: .footer)
        changesTask = try c.decodeIfPresent(Bool.self, forKey: .changesTask) ?? false
    }
}

struct AgentCard: Codable, Equatable {
    var agent: String // agent letter: A, B, …
    var app: String // app it works in, empty when it may not be shown
    var win: WindowRef? // window it works in, for a jump to it
    var title: String // window title, empty when it may not be shown
    var state: AgentState // what it is doing now
    var steps: [StepLine] // what it did so far, oldest first
    var question: PanelQuestion? // open question to the user
    var retryable: Bool? = nil // waits for a busy model, which the user may retry
    var goal: String? = nil // short goal of the task
    /// The run of the agent this card stands for, which Pause names. None before it starts.
    var seat: UInt64? = nil

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(agent, forKey: .agent)
        try c.encode(app, forKey: .app)
        try c.encodeNullable(win, forKey: .win)
        try c.encode(title, forKey: .title)
        try c.encode(state, forKey: .state)
        try c.encode(steps, forKey: .steps)
        try c.encodeNullable(question, forKey: .question)
        try c.encodeIfPresent(retryable, forKey: .retryable)
        try c.encodeIfPresent(goal, forKey: .goal)
        try c.encodeIfPresent(seat, forKey: .seat)
    }
}

struct StepLine: Codable, Equatable {
    var text: String
    var status: StepStatus
}

struct PanelQuestion: Codable, Equatable {
    var id: UInt64
    var text: String
    var options: [String]
}

/// One doctor check (`doctor.report`). `id` is stable; `required: false` never blocks setup.
struct DoctorCheckMsg: Codable, Equatable {
    var id: String
    var name: String
    var ok: Bool
    var required: Bool
    var detail: String
    var fix: String?

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(id, forKey: .id)
        try c.encode(name, forKey: .name)
        try c.encode(ok, forKey: .ok)
        try c.encode(required, forKey: .required)
        try c.encode(detail, forKey: .detail)
        try c.encodeNullable(fix, forKey: .fix)
    }
}

/// The answer to a `models.request` (the fields sit beside "type"): whether Claude is usable and
/// which models the local Ollama has. `id` echoes the request's, so a late answer to an older
/// question can be dropped.
struct ModelsReport: Codable, Equatable {
    var id: UInt64
    var claude: ClaudeState
    /// Always false for an Ollama address off this Mac: the core never contacts one.
    var ollamaRunning: Bool
    var ollamaModels: [OllamaModel]
    /// Every cloud provider besides Claude, in the core's order. An older core sends none.
    var providers: [CloudProvider] = []

    enum CodingKeys: String, CodingKey {
        case id, claude, providers
        case ollamaRunning = "ollama_running"
        case ollamaModels = "ollama_models"
    }

    init(id: UInt64, claude: ClaudeState, ollamaRunning: Bool, ollamaModels: [OllamaModel],
         providers: [CloudProvider] = []) {
        self.id = id
        self.claude = claude
        self.ollamaRunning = ollamaRunning
        self.ollamaModels = ollamaModels
        self.providers = providers
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(UInt64.self, forKey: .id)
        claude = try c.decode(ClaudeState.self, forKey: .claude)
        ollamaRunning = try c.decode(Bool.self, forKey: .ollamaRunning)
        ollamaModels = try c.decode([OllamaModel].self, forKey: .ollamaModels)
        providers = try c.decodeIfPresent([CloudProvider].self, forKey: .providers) ?? []
    }

    /// The provider named `name` (`openrouter`), if the core listed it.
    func provider(_ name: String) -> CloudProvider? { providers.first { $0.name == name } }
}

/// A cloud provider besides Claude (`models.report`): whether it has a key, and what it lists.
struct CloudProvider: Codable, Equatable {
    /// The model id prefix: `openrouter` in `openrouter:google/gemini-3.5-flash`.
    var name: String
    var label: String
    /// Where to get a key.
    var keysURL: String
    var state: ProviderState
    /// Sorted by id; empty unless `ready`.
    var models: [CloudModel]
    /// Optional account label, separate from the stable model prefix.
    var account: String? = nil
    /// An environment variable owns this key.
    var managed: Bool? = nil

    enum CodingKeys: String, CodingKey {
        case name, label, state, models, account, managed
        case keysURL = "keys_url"
    }
}

/// Whether a cloud provider can take jobs.
enum ProviderState: String, Codable, CaseIterable {
    /// No key: its jobs run on this Mac.
    case noKey = "no_key"
    /// A key, not checked: before cloud consent nothing asks the provider.
    case unchecked
    /// It listed its models for the key.
    case ready
    /// It refused the key or didn't answer.
    case failed
}

/// One model a cloud provider lists. `id` has no provider prefix.
struct CloudModel: Codable, Equatable {
    var id: String
    var name: String
    var vision: Bool
    var manualOnly: Bool? = nil

    enum CodingKeys: String, CodingKey {
        case id, name, vision
        case manualOnly = "manual_only"
    }
}

/// Whether Claude jobs can go to Claude (`models.report`).
enum ClaudeState: String, Codable, CaseIterable {
    /// The core holds a working credential.
    case ready
    /// A sign-in looks present but the core has none that works: not checked yet before consent,
    /// a failed lookup after it.
    case found
    /// No credentials in sight.
    case signedOut = "signed_out"
}

/// One installed Ollama model. `name` is the full tag, as `ollama pull` takes it.
struct OllamaModel: Codable, Equatable {
    var name: String
    /// Ollama lists "vision" among the model's capabilities.
    var vision: Bool
    /// The core's memory check. Nil from an older core, or when it couldn't tell.
    var memory: ModelMemory? = nil
}

/// The core's estimate of whether an Ollama model fits Wingsuit's memory limit.
struct ModelMemory: Codable, Equatable {
    var estimateMib: UInt64  // MiB the model is expected to use when loaded.
    var limitMib: UInt64  // MiB Wingsuit allows a local model to use on this Mac.
    /// The core checks the limit before rounding.
    var fits: Bool

    /// The core sends snake_case keys.
    enum CodingKeys: String, CodingKey {
        case fits
        case estimateMib = "estimate_mib"
        case limitMib = "limit_mib"
    }
}

struct LatencyRow: Codable, Equatable {
    var metric: String
    var n: UInt32
    var p50Ms: Double
    var p95Ms: Double
    var targetMs: Double?

    enum CodingKeys: String, CodingKey {
        case metric, n
        case p50Ms = "p50_ms"
        case p95Ms = "p95_ms"
        case targetMs = "target_ms"
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(metric, forKey: .metric)
        try c.encode(n, forKey: .n)
        try c.encode(p50Ms, forKey: .p50Ms)
        try c.encode(p95Ms, forKey: .p95Ms)
        try c.encodeNullable(targetMs, forKey: .targetMs)
    }
}

// MARK: - Mark (tag "kind")

enum Mark: Codable, Equatable {
    case ghostCursor(agent: String, x: Double, y: Double, label: String, state: AgentState)
    case circle(rect: Rect)
    case arrowNote(target: Rect, text: String)
    case highlight(rect: Rect, caption: String?)
    case steps(steps: [Step])
    /// `agent` is the agent asking: a badge click answers it. `options` names each badge, index for
    /// index, when the choices have no place on screen (apps): the card lists them, and a line answers
    /// like a badge. Empty (and off the wire) when the badges sit on elements.
    case badges(agent: String, badges: [Badge], question: String, hint: String, anchor: Rect, options: [String] = [])
    /// `agent` is the agent counting down: the toast's Stop stops it.
    case confirm(agent: String, rect: Rect, title: String, subtitle: String, countdownMs: UInt32)
    case note(anchor: Rect, text: String)

    static let allKindNames = [
        "ghost_cursor", "circle", "arrow_note", "highlight", "steps", "badges", "confirm", "note",
    ]

    var kindName: String {
        switch self {
        case .ghostCursor: return "ghost_cursor"
        case .circle: return "circle"
        case .arrowNote: return "arrow_note"
        case .highlight: return "highlight"
        case .steps: return "steps"
        case .badges: return "badges"
        case .confirm: return "confirm"
        case .note: return "note"
        }
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: WireKey.self)
        let kind = try c.decode(String.self, forKey: "kind")
        switch kind {
        case "ghost_cursor":
            self = .ghostCursor(agent: try c.decode(String.self, forKey: "agent"),
                                x: try c.decode(Double.self, forKey: "x"),
                                y: try c.decode(Double.self, forKey: "y"),
                                label: try c.decode(String.self, forKey: "label"),
                                state: try c.decode(AgentState.self, forKey: "state"))
        case "circle":
            self = .circle(rect: try c.decode(Rect.self, forKey: "rect"))
        case "arrow_note":
            self = .arrowNote(target: try c.decode(Rect.self, forKey: "target"),
                              text: try c.decode(String.self, forKey: "text"))
        case "highlight":
            self = .highlight(rect: try c.decode(Rect.self, forKey: "rect"),
                              caption: try c.decodeIfPresent(String.self, forKey: "caption"))
        case "steps":
            self = .steps(steps: try c.decode([Step].self, forKey: "steps"))
        case "badges":
            self = .badges(agent: try c.decode(String.self, forKey: "agent"),
                           badges: try c.decode([Badge].self, forKey: "badges"),
                           question: try c.decode(String.self, forKey: "question"),
                           hint: try c.decode(String.self, forKey: "hint"),
                           anchor: try c.decode(Rect.self, forKey: "anchor"),
                           options: try c.decodeIfPresent([String].self, forKey: "options") ?? [])
        case "confirm":
            self = .confirm(agent: try c.decode(String.self, forKey: "agent"),
                            rect: try c.decode(Rect.self, forKey: "rect"),
                            title: try c.decode(String.self, forKey: "title"),
                            subtitle: try c.decode(String.self, forKey: "subtitle"),
                            countdownMs: try c.decode(UInt32.self, forKey: "countdown_ms"))
        case "note":
            self = .note(anchor: try c.decode(Rect.self, forKey: "anchor"),
                         text: try c.decode(String.self, forKey: "text"))
        default:
            throw DecodingError.dataCorruptedError(forKey: "kind", in: c, debugDescription: "unknown mark kind \(kind)")
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: WireKey.self)
        try c.encode(kindName, forKey: "kind")
        switch self {
        case let .ghostCursor(agent, x, y, label, state):
            try c.encode(agent, forKey: "agent")
            try c.encode(x, forKey: "x")
            try c.encode(y, forKey: "y")
            try c.encode(label, forKey: "label")
            try c.encode(state, forKey: "state")
        case let .circle(rect):
            try c.encode(rect, forKey: "rect")
        case let .arrowNote(target, text):
            try c.encode(target, forKey: "target")
            try c.encode(text, forKey: "text")
        case let .highlight(rect, caption):
            try c.encode(rect, forKey: "rect")
            try c.encodeNullable(caption, forKey: "caption")
        case let .steps(steps):
            try c.encode(steps, forKey: "steps")
        case let .badges(agent, badges, question, hint, anchor, options):
            try c.encode(agent, forKey: "agent")
            try c.encode(badges, forKey: "badges")
            try c.encode(question, forKey: "question")
            try c.encode(hint, forKey: "hint")
            try c.encode(anchor, forKey: "anchor")
            if !options.isEmpty { try c.encode(options, forKey: "options") }
        case let .confirm(agent, rect, title, subtitle, countdownMs):
            try c.encode(agent, forKey: "agent")
            try c.encode(rect, forKey: "rect")
            try c.encode(title, forKey: "title")
            try c.encode(subtitle, forKey: "subtitle")
            try c.encode(countdownMs, forKey: "countdown_ms")
        case let .note(anchor, text):
            try c.encode(anchor, forKey: "anchor")
            try c.encode(text, forKey: "text")
        }
    }
}

// MARK: - Shell → core (tag "type")

enum ShellMsg: Codable, Equatable {
    case hello(protocol: UInt32, appVersion: String)
    case transcriptPartial(utterance: UInt64, text: String, tNs: UInt64)
    case transcriptFinal(utterance: UInt64, text: String, tNs: UInt64)
    case userTyped(text: String, tNs: UInt64)
    /// The user asked the assistant to handle a task. Preserve explicit dictation commands.
    case userTask(text: String, tNs: UInt64)
    /// Forget the panel's outstanding follow-up, leaving active work running.
    case userDismiss(tNs: UInt64)
    case hotkey(action: HotkeyAction, tNs: UInt64)
    case userActivity(win: WindowRef, kind: ActivityKind, x: Double, y: Double, tNs: UInt64)
    case uiAnswer(agent: String, question: UInt64, choice: UInt32)
    /// `agent: nil` stops every agent.
    case uiStop(agent: String?, tNs: UInt64)
    case uiRetryModel(agent: String)
    /// Hold one agent until the user resumes it. A late tap names an old `seat` and does nothing.
    case uiPause(agent: String, seat: UInt64)
    /// New Resume taps always set pausedOnly. Old messages still decode without it.
    case uiResume(agent: String, pausedOnly: Bool = false)
    case uiAllowForeground(agent: String, borrowId: UInt64)
    case uiConsent(cloud: Bool)
    case settingsSet(key: String, value: JSONValue)
    case ocrResult(request: UInt64, boxes: [TextBox])
    /// Asks the core for a `doctor.report`.
    case doctorRequest
    /// Deletes every note Wingsuit saved about apps and sites.
    case memoryForget
    /// The user is about to ask through the panel; the core may warm the picker up.
    case uiIntent(kind: UiIntentKind, tNs: UInt64)
    /// The mic closed (the talk key let go, a hands-free session over). Sent after the last audio
    /// chunk: the core ends the open turn once it has heard it.
    case micClosed(tNs: UInt64)
    /// Asks which models the settings page can offer; the `models.report` echoes `id`.
    case modelsRequest(id: UInt64)
    /// Switch both local jobs together if they still share the expected model.
    case modelsUseLocal(current: String, model: String)
    /// Older cores treat a null key as removal, so renaming needs its own message.
    case keysRename(provider: String, label: String)
    /// Save a key with its optional label, or remove the account with a null key.
    case keysSet(provider: String, key: String?, label: String? = nil)

    static let allTypeNames = [
        "hello", "transcript.partial", "transcript.final", "user.typed", "user.task", "user.dismiss",
        "hotkey", "user.activity", "ui.answer",
        "ui.stop", "ui.pause", "ui.resume", "ui.allow_foreground", "ui.consent", "settings.set", "ocr.result", "doctor.request", "memory.forget",
        "ui.intent", "mic.closed", "models.request", "models.use_local", "keys.rename", "keys.set",
    ]

    var typeName: String {
        switch self {
        case .hello: return "hello"
        case .transcriptPartial: return "transcript.partial"
        case .transcriptFinal: return "transcript.final"
        case .userTyped: return "user.typed"
        case .userTask: return "user.task"
        case .userDismiss: return "user.dismiss"
        case .hotkey: return "hotkey"
        case .userActivity: return "user.activity"
        case .uiAnswer: return "ui.answer"
        case .uiStop: return "ui.stop"
        case .uiRetryModel: return "ui.retry_model"
        case .uiPause: return "ui.pause"
        case .uiResume: return "ui.resume"
        case .uiAllowForeground: return "ui.allow_foreground"
        case .uiConsent: return "ui.consent"
        case .settingsSet: return "settings.set"
        case .ocrResult: return "ocr.result"
        case .doctorRequest: return "doctor.request"
        case .memoryForget: return "memory.forget"
        case .uiIntent: return "ui.intent"
        case .micClosed: return "mic.closed"
        case .modelsRequest: return "models.request"
        case .modelsUseLocal: return "models.use_local"
        case .keysRename: return "keys.rename"
        case .keysSet: return "keys.set"
        }
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: WireKey.self)
        let type = try c.decode(String.self, forKey: "type")
        switch type {
        case "hello":
            self = .hello(protocol: try c.decode(UInt32.self, forKey: "protocol"),
                          appVersion: try c.decode(String.self, forKey: "app_version"))
        case "transcript.partial":
            self = .transcriptPartial(utterance: try c.decode(UInt64.self, forKey: "utterance"),
                                      text: try c.decode(String.self, forKey: "text"),
                                      tNs: try c.decode(UInt64.self, forKey: "t_ns"))
        case "transcript.final":
            self = .transcriptFinal(utterance: try c.decode(UInt64.self, forKey: "utterance"),
                                    text: try c.decode(String.self, forKey: "text"),
                                    tNs: try c.decode(UInt64.self, forKey: "t_ns"))
        case "user.task":
            self = .userTask(text: try c.decode(String.self, forKey: "text"),
                             tNs: try c.decode(UInt64.self, forKey: "t_ns"))
        case "user.dismiss":
            self = .userDismiss(tNs: try c.decode(UInt64.self, forKey: "t_ns"))
        case "user.typed":
            self = .userTyped(text: try c.decode(String.self, forKey: "text"),
                              tNs: try c.decode(UInt64.self, forKey: "t_ns"))
        case "hotkey":
            self = .hotkey(action: try c.decode(HotkeyAction.self, forKey: "action"),
                           tNs: try c.decode(UInt64.self, forKey: "t_ns"))
        case "user.activity":
            self = .userActivity(win: try c.decode(WindowRef.self, forKey: "win"),
                                 kind: try c.decode(ActivityKind.self, forKey: "kind"),
                                 x: try c.decode(Double.self, forKey: "x"),
                                 y: try c.decode(Double.self, forKey: "y"),
                                 tNs: try c.decode(UInt64.self, forKey: "t_ns"))
        case "ui.answer":
            self = .uiAnswer(agent: try c.decode(String.self, forKey: "agent"),
                             question: try c.decode(UInt64.self, forKey: "question"),
                             choice: try c.decode(UInt32.self, forKey: "choice"))
        case "ui.stop":
            self = .uiStop(agent: try c.decodeIfPresent(String.self, forKey: "agent"),
                           tNs: try c.decode(UInt64.self, forKey: "t_ns"))
        case "ui.retry_model":
            self = .uiRetryModel(agent: try c.decode(String.self, forKey: "agent"))
        case "ui.pause":
            self = .uiPause(agent: try c.decode(String.self, forKey: "agent"),
                            seat: try c.decode(UInt64.self, forKey: "seat"))
        case "ui.resume":
            self = .uiResume(agent: try c.decode(String.self, forKey: "agent"),
                             pausedOnly: try c.decodeIfPresent(Bool.self, forKey: "paused_only") ?? false)
        case "ui.allow_foreground":
            self = .uiAllowForeground(agent: try c.decode(String.self, forKey: "agent"),
                                      borrowId: try c.decode(UInt64.self, forKey: "borrow_id"))
        case "ui.consent":
            self = .uiConsent(cloud: try c.decode(Bool.self, forKey: "cloud"))
        case "settings.set":
            self = .settingsSet(key: try c.decode(String.self, forKey: "key"),
                                value: try c.decodeIfPresent(JSONValue.self, forKey: "value") ?? .null)
        case "ocr.result":
            self = .ocrResult(request: try c.decode(UInt64.self, forKey: "request"),
                              boxes: try c.decode([TextBox].self, forKey: "boxes"))
        case "doctor.request":
            self = .doctorRequest
        case "memory.forget":
            self = .memoryForget
        case "ui.intent":
            self = .uiIntent(kind: try c.decode(UiIntentKind.self, forKey: "kind"),
                             tNs: try c.decode(UInt64.self, forKey: "t_ns"))
        case "mic.closed":
            self = .micClosed(tNs: try c.decode(UInt64.self, forKey: "t_ns"))
        case "models.request":
            self = .modelsRequest(id: try c.decode(UInt64.self, forKey: "id"))
        case "models.use_local":
            self = .modelsUseLocal(current: try c.decode(String.self, forKey: "current"),
                                   model: try c.decode(String.self, forKey: "model"))
        case "keys.rename":
            self = .keysRename(provider: try c.decode(String.self, forKey: "provider"),
                               label: try c.decode(String.self, forKey: "label"))
        case "keys.set":
            self = .keysSet(provider: try c.decode(String.self, forKey: "provider"),
                            key: try c.decodeIfPresent(String.self, forKey: "key"),
                            label: try c.decodeIfPresent(String.self, forKey: "label"))
        default:
            throw DecodingError.dataCorruptedError(forKey: "type", in: c, debugDescription: "unknown shell message \(type)")
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: WireKey.self)
        try c.encode(typeName, forKey: "type")
        switch self {
        case let .hello(proto, appVersion):
            try c.encode(proto, forKey: "protocol")
            try c.encode(appVersion, forKey: "app_version")
        case let .transcriptPartial(utterance, text, tNs), let .transcriptFinal(utterance, text, tNs):
            try c.encode(utterance, forKey: "utterance")
            try c.encode(text, forKey: "text")
            try c.encode(tNs, forKey: "t_ns")
        case let .userTyped(text, tNs), let .userTask(text, tNs):
            try c.encode(text, forKey: "text")
            try c.encode(tNs, forKey: "t_ns")
        case let .userDismiss(tNs):
            try c.encode(tNs, forKey: "t_ns")
        case let .hotkey(action, tNs):
            try c.encode(action, forKey: "action")
            try c.encode(tNs, forKey: "t_ns")
        case let .userActivity(win, kind, x, y, tNs):
            try c.encode(win, forKey: "win")
            try c.encode(kind, forKey: "kind")
            try c.encode(x, forKey: "x")
            try c.encode(y, forKey: "y")
            try c.encode(tNs, forKey: "t_ns")
        case let .uiAnswer(agent, question, choice):
            try c.encode(agent, forKey: "agent")
            try c.encode(question, forKey: "question")
            try c.encode(choice, forKey: "choice")
        case let .uiStop(agent, tNs):
            try c.encodeNullable(agent, forKey: "agent")
            try c.encode(tNs, forKey: "t_ns")
        case let .uiRetryModel(agent):
            try c.encode(agent, forKey: "agent")
        case let .uiPause(agent, seat):
            try c.encode(agent, forKey: "agent")
            try c.encode(seat, forKey: "seat")
        case let .uiResume(agent, pausedOnly):
            try c.encode(agent, forKey: "agent")
            if pausedOnly { try c.encode(true, forKey: "paused_only") }
        case let .uiAllowForeground(agent, borrowId):
            try c.encode(agent, forKey: "agent")
            try c.encode(borrowId, forKey: "borrow_id")
        case let .uiConsent(cloud):
            try c.encode(cloud, forKey: "cloud")
        case let .settingsSet(key, value):
            try c.encode(key, forKey: "key")
            try c.encode(value, forKey: "value")
        case let .ocrResult(request, boxes):
            try c.encode(request, forKey: "request")
            try c.encode(boxes, forKey: "boxes")
        case .doctorRequest, .memoryForget:
            break
        case let .uiIntent(kind, tNs):
            try c.encode(kind, forKey: "kind")
            try c.encode(tNs, forKey: "t_ns")
        case let .micClosed(tNs):
            try c.encode(tNs, forKey: "t_ns")
        case let .modelsRequest(id):
            try c.encode(id, forKey: "id")
        case let .modelsUseLocal(current, model):
            try c.encode(current, forKey: "current")
            try c.encode(model, forKey: "model")
        case let .keysRename(provider, label):
            try c.encode(provider, forKey: "provider")
            try c.encode(label, forKey: "label")
        case let .keysSet(provider, key, label):
            try c.encodeIfPresent(label, forKey: "label")
            try c.encode(provider, forKey: "provider")
            try c.encodeNullable(key, forKey: "key")
        }
    }
}

// MARK: - Core → shell (tag "type")

enum CoreMsg: Codable, Equatable {
    case hello(protocol: UInt32, coreVersion: String)
    case bar(BarState)
    /// `ttlMs: nil` means the mark stays until cleared (or uses the shell's default for its kind).
    case overlayDraw(id: UInt64, mark: Mark, ttlMs: UInt32?)
    /// `id: nil` clears every mark.
    case overlayClear(id: UInt64?)
    case panel(PanelState)
    case speak(text: String)
    case ocrRequest(request: UInt64, pngPath: String, origin: Rect)
    case settings(settings: JSONValue)
    case latency(rows: [LatencyRow])
    case consentRequest(text: String)
    /// Finalize the transcript of `utterance` now: the core detected the end of the turn.
    /// Finalize the open utterance if its first sample was captured at or before `throughNs` (the
    /// turn end's audio time). `utterance` is for logs only.
    case sttFinalize(utterance: UInt64, throughNs: UInt64)
    /// Which engine transcribes: sent after the handshake and on every change. Apple's transcriber
    /// runs only while it says `apple`.
    case sttEngine(engine: SttEngine)
    /// The doctor's checks, answering `doctor.request`.
    case doctor(checks: [DoctorCheckMsg])
    /// The answer to a `models.request`.
    case modelsReport(ModelsReport)

    static let allTypeNames = [
        "hello", "bar.state", "overlay.draw", "overlay.clear", "panel.update", "speak", "ocr.request",
        "settings.snapshot", "latency.update", "consent.request", "stt.finalize", "stt.engine",
        "doctor.report", "models.report",
    ]

    var typeName: String {
        switch self {
        case .hello: return "hello"
        case .bar: return "bar.state"
        case .overlayDraw: return "overlay.draw"
        case .overlayClear: return "overlay.clear"
        case .panel: return "panel.update"
        case .speak: return "speak"
        case .ocrRequest: return "ocr.request"
        case .settings: return "settings.snapshot"
        case .latency: return "latency.update"
        case .consentRequest: return "consent.request"
        case .sttFinalize: return "stt.finalize"
        case .sttEngine: return "stt.engine"
        case .doctor: return "doctor.report"
        case .modelsReport: return "models.report"
        }
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: WireKey.self)
        let type = try c.decode(String.self, forKey: "type")
        switch type {
        case "hello":
            self = .hello(protocol: try c.decode(UInt32.self, forKey: "protocol"),
                          coreVersion: try c.decode(String.self, forKey: "core_version"))
        case "bar.state":
            self = .bar(try BarState(from: decoder))  // newtype variant: fields sit beside "type"
        case "overlay.draw":
            self = .overlayDraw(id: try c.decode(UInt64.self, forKey: "id"),
                                mark: try c.decode(Mark.self, forKey: "mark"),
                                ttlMs: try c.decodeIfPresent(UInt32.self, forKey: "ttl_ms"))
        case "overlay.clear":
            self = .overlayClear(id: try c.decodeIfPresent(UInt64.self, forKey: "id"))
        case "panel.update":
            self = .panel(try PanelState(from: decoder))
        case "speak":
            self = .speak(text: try c.decode(String.self, forKey: "text"))
        case "ocr.request":
            self = .ocrRequest(request: try c.decode(UInt64.self, forKey: "request"),
                               pngPath: try c.decode(String.self, forKey: "png_path"),
                               origin: try c.decode(Rect.self, forKey: "origin"))
        case "settings.snapshot":
            self = .settings(settings: try c.decodeIfPresent(JSONValue.self, forKey: "settings") ?? .null)
        case "latency.update":
            self = .latency(rows: try c.decode([LatencyRow].self, forKey: "rows"))
        case "consent.request":
            self = .consentRequest(text: try c.decode(String.self, forKey: "text"))
        case "stt.finalize":
            self = .sttFinalize(utterance: try c.decode(UInt64.self, forKey: "utterance"),
                                throughNs: try c.decode(UInt64.self, forKey: "through_ns"))
        case "stt.engine":
            self = .sttEngine(engine: try c.decode(SttEngine.self, forKey: "engine"))
        case "doctor.report":
            self = .doctor(checks: try c.decode([DoctorCheckMsg].self, forKey: "checks"))
        case "models.report":
            self = .modelsReport(try ModelsReport(from: decoder))  // newtype variant, like bar.state
        default:
            throw DecodingError.dataCorruptedError(forKey: "type", in: c, debugDescription: "unknown core message \(type)")
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: WireKey.self)
        try c.encode(typeName, forKey: "type")
        switch self {
        case let .hello(proto, coreVersion):
            try c.encode(proto, forKey: "protocol")
            try c.encode(coreVersion, forKey: "core_version")
        case let .bar(state):
            try state.encode(to: encoder)
        case let .overlayDraw(id, mark, ttlMs):
            try c.encode(id, forKey: "id")
            try c.encode(mark, forKey: "mark")
            try c.encodeNullable(ttlMs, forKey: "ttl_ms")
        case let .overlayClear(id):
            try c.encodeNullable(id, forKey: "id")
        case let .panel(state):
            try state.encode(to: encoder)
        case let .speak(text):
            try c.encode(text, forKey: "text")
        case let .ocrRequest(request, pngPath, origin):
            try c.encode(request, forKey: "request")
            try c.encode(pngPath, forKey: "png_path")
            try c.encode(origin, forKey: "origin")
        case let .settings(settings):
            try c.encode(settings, forKey: "settings")
        case let .latency(rows):
            try c.encode(rows, forKey: "rows")
        case let .consentRequest(text):
            try c.encode(text, forKey: "text")
        case let .sttFinalize(utterance, throughNs):
            try c.encode(utterance, forKey: "utterance")
            try c.encode(throughNs, forKey: "through_ns")
        case let .sttEngine(engine):
            try c.encode(engine, forKey: "engine")
        case let .doctor(checks):
            try c.encode(checks, forKey: "checks")
        case let .modelsReport(report):
            try report.encode(to: encoder)
        }
    }
}
