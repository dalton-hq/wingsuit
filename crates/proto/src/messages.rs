//! Messages exchanged between the Swift shell and the Rust core over the socket.
//!
//! Besides the shell, up to [`MAX_AGENT_CLIENTS`] agent clients (`wingsuit mcp` relaying through
//! a running core) may connect. They speak [`AgentMsg`] and hear [`AgentUpdate`], and never see
//! audio, overlay or bar messages. The shell never sees these, so they have no Swift mirror.
//!
//! Wire conventions (the Swift mirror relies on these):
//! - Enums are internally tagged: `ShellMsg` / `CoreMsg` with `"type"`, `Mark` with `"kind"`.
//! - Unit enums are `snake_case` strings.
//! - Optional fields use explicit nulls except for account metadata omitted by older peers.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::ProtoError;
use crate::frame::{Frame, encode};
use crate::screen::{Rect, WindowRef};

pub const PROTOCOL_VERSION: u32 = 1;
/// At most this many agent clients are connected at once.
pub const MAX_AGENT_CLIENTS: usize = 4;

// ---------------------------------------------------------------- shell -> core

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ShellMsg {
    #[serde(rename = "hello")]
    Hello { protocol: u32, app_version: String },
    #[serde(rename = "transcript.partial")]
    TranscriptPartial {
        utterance: u64,
        text: String,
        t_ns: u64,
    },
    #[serde(rename = "transcript.final")]
    TranscriptFinal {
        utterance: u64,
        text: String,
        t_ns: u64,
    },
    #[serde(rename = "user.typed")]
    UserTyped { text: String, t_ns: u64 },
    /// The Ask field requests a task. Unrecognized words are never implicit dictation.
    /// Older clients keep the speech-like behavior of user.typed.
    #[serde(rename = "user.task")]
    UserTask { text: String, t_ns: u64 },
    /// Drop the Ask field's optional follow-up. Never a cancellation.
    #[serde(rename = "user.dismiss")]
    UserDismiss { t_ns: u64 },
    #[serde(rename = "hotkey")]
    Hotkey { action: HotkeyAction, t_ns: u64 },
    #[serde(rename = "user.activity")]
    UserActivity {
        win: WindowRef,
        kind: ActivityKind,
        x: f64,
        y: f64,
        t_ns: u64,
    },
    #[serde(rename = "ui.answer")]
    UiAnswer {
        agent: String,
        question: u64,
        choice: u32,
    },
    #[serde(rename = "ui.stop")]
    UiStop { agent: Option<String>, t_ns: u64 },
    #[serde(rename = "ui.allow_foreground")]
    UiAllowForeground { agent: String, borrow_id: u64 },
    #[serde(rename = "ui.retry_model")]
    UiRetryModel { agent: String },
    /// The user paused one agent from the panel.
    #[serde(rename = "ui.pause")]
    UiPause {
        agent: String, // agent letter, as on its card
        seat: u64,     // the card's seat, so a late tap never pauses the next task
    },
    #[serde(rename = "ui.resume")]
    UiResume {
        agent: String,
        /// A tap on a pause can never grant foreground access if the UI changes in flight.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        paused_only: bool,
    },
    #[serde(rename = "ui.consent")]
    UiConsent { cloud: bool },
    #[serde(rename = "settings.set")]
    SettingsSet {
        key: String,
        value: serde_json::Value,
    },
    #[serde(rename = "ocr.result")]
    OcrResult { request: u64, boxes: Vec<TextBox> },
    /// Asks the core to run its doctor checks; the answer is a `doctor.report`. It takes no
    /// fields and refuses any, so an agent's `doctor.request` (which carries a `request` id)
    /// never parses as this one.
    #[serde(rename = "doctor.request")]
    DoctorRequest(NoFields),
    /// The user deletes every note Wingsuit saved about apps and sites.
    #[serde(rename = "memory.forget")]
    MemoryForget(NoFields),
    /// The user is about to ask through the panel (it opened, or the first key landed in its
    /// field). The core may warm the picker up; nothing else follows from it.
    #[serde(rename = "ui.intent")]
    UiIntent { kind: UiIntentKind, t_ns: u64 },
    /// The mic closed: the talk key was let go, or a hands-free session ended. Sent after the
    /// last audio chunk (the flushed tail), so the core ends the open turn once the ears have
    /// heard all of it. `ptt_up` comes before the tail and cannot end the turn itself. Not sent
    /// while the mic stays open (always on). `t_ns` is when the mic closed.
    #[serde(rename = "mic.closed")]
    MicClosed { t_ns: u64 },
    /// The settings page asks which models it can offer and whether Claude is usable. The
    /// answer is a `models.report` with the same `id`; ids rise, so the page keeps the answer
    /// with the highest one and drops a late answer to an older question.
    #[serde(rename = "models.request")]
    ModelsRequest { id: u64 },
    /// Switch both local roles together if they still use the model shown in setup.
    /// The core echoes a settings snapshot even if the choice is stale or saving fails.
    #[serde(rename = "models.use_local")]
    ModelsUseLocal { current: String, model: String },
    /// A distinct command keeps renames safe on cores where a null key means removal.
    #[serde(rename = "keys.rename")]
    KeysRename { provider: String, label: String },
    /// A cloud provider's API key, typed in Settings: the core keeps it in `keys.toml` and
    /// never sends it back. Without a label, a null key removes the account.
    #[serde(rename = "keys.set")]
    KeysSet {
        provider: String,
        /// A label without a key renames an account without reading its secret.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        key: Option<Secret>,
    },
}

/// A secret on the wire. Its `Debug` never prints it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// The body of a message that has no fields, and refuses any (`deny_unknown_fields`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoFields {}

/// What a `ui.intent` says the user just did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiIntentKind {
    PanelOpen,
    PanelTyping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyAction {
    PttDown,
    PttUp,
    Toggle,
    EscEsc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    MouseDown,
    KeyDown,
    Scroll,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextBox {
    pub text: String,
    pub frame: Rect,
    pub confidence: f32,
}

// ---------------------------------------------------------------- core -> shell

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum CoreMsg {
    #[serde(rename = "hello")]
    Hello { protocol: u32, core_version: String },
    #[serde(rename = "bar.state")]
    Bar(BarState),
    #[serde(rename = "overlay.draw")]
    OverlayDraw {
        id: u64,
        mark: Mark,
        ttl_ms: Option<u32>,
    },
    /// `id: None` clears every mark.
    #[serde(rename = "overlay.clear")]
    OverlayClear { id: Option<u64> },
    #[serde(rename = "panel.update")]
    Panel(PanelState),
    #[serde(rename = "speak")]
    Speak { text: String },
    #[serde(rename = "ocr.request")]
    OcrRequest {
        request: u64,
        png_path: String,
        origin: Rect,
    },
    #[serde(rename = "settings.snapshot")]
    Settings { settings: serde_json::Value },
    #[serde(rename = "latency.update")]
    Latency { rows: Vec<LatencyRow> },
    #[serde(rename = "consent.request")]
    ConsentRequest { text: String },
    /// Core asks the shell to finalize the transcript at turn end; Apple's
    /// transcribers do not finalize reliably on silence. `through_ns` is the turn
    /// end's audio time (`CLOCK_UPTIME_RAW`): the shell finalizes the open
    /// utterance when its first sample was captured at or before it. `utterance`
    /// is the shell's latest number the core saw, for logs only.
    #[serde(rename = "stt.finalize")]
    SttFinalize { utterance: u64, through_ns: u64 },
    /// Which engine transcribes speech. Sent right after the handshake and whenever it
    /// changes. The shell runs Apple's transcriber only while this says `apple`; while it says
    /// `voxtral` the core transcribes the audio itself and ignores the shell's transcripts.
    #[serde(rename = "stt.engine")]
    SttEngine { engine: SttEngine },
    /// The doctor's checks, answering a `doctor.request` (the setup window shows them).
    #[serde(rename = "doctor.report")]
    Doctor { checks: Vec<DoctorCheckMsg> },
    /// The answer to a `models.request`: whether Claude is usable and which models the local
    /// Ollama has, for the settings page's provider switch and model lists.
    #[serde(rename = "models.report")]
    ModelsReport(ModelsReport),
}

/// The body of a `models.report`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelsReport {
    /// The `id` of the `models.request` this answers.
    pub id: u64,
    /// What the LLM router can use right now, not a guess.
    pub claude: ClaudeState,
    /// Ollama answered `GET /api/tags` at `models.ollama_url`. Always false for an address
    /// off this Mac: the core never contacts one.
    pub ollama_running: bool,
    /// The installed models, in Ollama's order. Empty when Ollama is not running.
    pub ollama_models: Vec<OllamaModel>,
    /// Every cloud provider besides Claude, in the core's order. Older cores send none.
    #[serde(default)]
    pub providers: Vec<CloudProvider>,
}

/// A cloud provider besides Claude (`models.report`): whether it has a key, and its models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudProvider {
    /// The model id prefix (`openrouter` in `openrouter:google/gemini-3.5-flash`).
    pub name: String,
    /// The name Settings shows.
    pub label: String,
    /// The display name is independent of the account's model prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Environment keys can only be changed outside Wingsuit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub managed: bool,
    /// Where to get a key.
    pub keys_url: String,
    pub state: ProviderState,
    /// What the provider lists for its key, sorted by id. Empty unless `ready`.
    pub models: Vec<CloudModel>,
}

/// Whether a cloud provider can take jobs (`models.report`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderState {
    /// No key, so its jobs run on this Mac.
    NoKey,
    /// A key, not checked: before cloud consent nothing asks the provider.
    Unchecked,
    /// The provider listed its models for the key.
    Ready,
    /// The provider refused the key or didn't answer.
    Failed,
}

/// One model a cloud provider lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudModel {
    /// The core resolves aliases before presenting automatic choices.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub manual_only: bool,
    /// The id without the provider's prefix.
    pub id: String,
    /// A readable name, or the id.
    pub name: String,
    /// The provider says it takes images.
    pub vision: bool,
}

/// Whether Claude jobs can go to Claude (`models.report`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaudeState {
    /// The core holds a credential from the full lookup, so Claude jobs go to Claude whenever
    /// the provider switch is on Claude.
    Ready,
    /// No usable credential, but one looks present offline. Before consent this means "not
    /// checked yet" (nothing runs `ant` before consent); after it, the lookup failed (no `ant`
    /// program, or an expired login).
    Found,
    /// No credentials in sight.
    SignedOut,
}

/// One installed Ollama model (`models.report`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OllamaModel {
    /// The full tag, as `ollama pull` takes it (`qwen3.5:9b`).
    pub name: String,
    /// Ollama lists `"vision"` among the model's capabilities. False on older Ollama versions,
    /// which list none.
    pub vision: bool,
    /// Omitted for unknown sizes and for reports from older cores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<ModelMemory>,
}

/// A local model’s estimated size and the per-model budget on this Mac.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelMemory {
    /// Expected memory while running, including overhead.
    pub estimate_mib: u64,
    /// Wingsuit’s allowance for one model, independent of current free memory.
    pub limit_mib: u64,
    /// The runtime checks the unrounded estimate.
    pub fits: bool,
}

/// A speech-to-text engine (`stt.engine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttEngine {
    /// Apple's transcriber, in the shell.
    Apple,
    /// Voxtral Realtime, in the core.
    Voxtral,
}

/// One doctor check. `id` is stable (`cua_driver`, `cua_permissions`, `picker`, ...); `name`
/// is for people. `required: false` means a failure never blocks setup.
///
/// Three outcomes: a pass is `ok: true` with no `fix`; a failure is `ok: false` with a `fix`;
/// a **warning** is `ok: true` plus a `fix` (it never fails `wingsuit doctor`). For example,
/// `anthropic` with no credentials is a warning, and the setup window reads it as signed out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DoctorCheckMsg {
    pub id: String,
    pub name: String,
    pub ok: bool,
    pub required: bool,
    pub detail: String,
    pub fix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BarState {
    pub kind: BarKind,
    pub text: String,
    pub detail: Option<String>,
    pub agents: Vec<AgentDot>,
    pub button: Option<BarButton>,
    pub countdown_ms: Option<u32>,
    /// Only present while the named agent asks to borrow the foreground.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub borrow_id: Option<u64>,
    /// The meaning of a waiting message, independent of its words or agent cards.
    /// Older peers omit this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<BarFeedback>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarFeedback {
    Answer,
    Question,
    Problem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarKind {
    Idle,
    Listening,
    Thinking,
    Acting,
    Agents,
    Waiting,
    Confirm,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarButton {
    Stop,
    Resume,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentDot {
    pub agent: String,
    pub state: AgentState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Working,
    Waiting,
    Confirm,
    Paused,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Mark {
    GhostCursor {
        agent: String,
        x: f64,
        y: f64,
        label: String,
        state: AgentState,
    },
    Circle {
        rect: Rect,
    },
    ArrowNote {
        target: Rect,
        text: String,
    },
    Highlight {
        rect: Rect,
        caption: Option<String>,
    },
    Steps {
        steps: Vec<Step>,
    },
    /// `agent` is the agent asking: a badge click answers it.
    Badges {
        agent: String,
        badges: Vec<Badge>,
        question: String,
        hint: String,
        anchor: Rect,
        /// What each badge is, by name, index for index, when the choices have no place on
        /// screen (apps): the card lists them as numbered lines, and a click on a line answers
        /// like a badge. Empty (and left off the wire) when the badges sit on elements.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        options: Vec<String>,
    },
    /// `agent` is the agent counting down: the toast's Stop stops it.
    Confirm {
        agent: String,
        rect: Rect,
        title: String,
        subtitle: String,
        countdown_ms: u32,
    },
    Note {
        anchor: Rect,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub n: u32,
    pub label: String,
    pub rect: Option<Rect>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Badge {
    pub n: u32,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelState {
    pub you_said: String,
    pub agents: Vec<AgentCard>,
    pub footer: String,
    /// Text typed now changes the user's running task instead of queuing as another. Off the
    /// wire when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changes_task: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentCard {
    pub agent: String, // agent letter: A, B, …
    /// The run of the agent this card stands for, which Pause names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat: Option<u64>,
    pub app: String,            // app it works in, empty when it may not be shown
    pub win: Option<WindowRef>, // window it works in, for a jump to it
    pub title: String,          // window title, empty when it may not be shown
    /// A short, privacy-filtered goal independent of the current step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    pub state: AgentState,               // what it is doing now
    pub steps: Vec<StepLine>,            // what it did so far, oldest first
    pub question: Option<PanelQuestion>, // open question to the user
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retryable: bool, // waits for a busy model, which the user may retry
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepLine {
    pub text: String,
    pub status: StepStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Done,
    Active,
    Countdown,
    Question,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelQuestion {
    pub id: u64,
    pub text: String,
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LatencyRow {
    pub metric: String,
    pub n: u32,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub target_ms: Option<f64>,
}

// ---------------------------------------------------------------- agent clients

/// What an agent client (`wingsuit mcp`) sends the core. Its first message is `hello`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AgentMsg {
    /// Unlike the shell's hello it carries a `role`, so neither parses as the other.
    #[serde(rename = "hello")]
    Hello {
        protocol: u32,
        role: ClientRole,
        client: String,
    },
    /// A typed request with the client's own id and its own settings: they apply to this
    /// task only.
    #[serde(rename = "task.submit")]
    TaskSubmit {
        task: String,
        text: String,
        overrides: TaskOverrides,
        t_ns: u64,
    },
    /// `task`: cancel that task (stopped if it is running, dropped if it is queued).
    /// Otherwise the Stop button: every agent, or the named one.
    #[serde(rename = "task.stop")]
    TaskStop {
        task: Option<String>,
        agent: Option<String>,
        t_ns: u64,
    },
    /// Answered with `status` carrying the same `request`.
    #[serde(rename = "status.get")]
    StatusGet { request: u64 },
    /// Asks the running core for its doctor checks (`wingsuit doctor` reads Wingsuit.app's own
    /// permissions this way). Answered with `doctor.report` carrying the same `request`. Unlike
    /// the shell's `doctor.request` it carries a `request`, so neither parses as the other.
    #[serde(rename = "doctor.request")]
    DoctorRequest { request: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientRole {
    Agent,
}

/// Settings for one task. `None` keeps the pilot's own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskOverrides {
    pub dry_run: Option<bool>,
    /// Reveal the requested app or page, as a user typing in the pill would.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show: bool,
}

/// What the core sends an agent client after the core's `hello` ([`CoreMsg::Hello`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AgentUpdate {
    /// The client was taken; `client` is its number on this core.
    #[serde(rename = "agent.ready")]
    Ready {
        client: u64,
        /// Older cores silently discard unknown task overrides. Negotiate
        /// before a visible task can be submitted to one of them.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        supports_show: bool,
    },
    /// The client was not taken (too many agents, or a wrong protocol); the core hangs up.
    #[serde(rename = "agent.refused")]
    Refused { reason: String },
    /// One of this client's tasks changed. The last update of a task has `state: done`.
    #[serde(rename = "task.update")]
    TaskUpdate {
        task: String,
        state: TaskState,
        outcomes: Vec<OutcomeLine>,
        agents: Vec<AgentSummary>,
    },
    #[serde(rename = "status")]
    Status { request: u64, status: StatusReport },
    /// The core's doctor checks, answering this client's `doctor.request` (the same checks
    /// the shell's setup window shows).
    #[serde(rename = "doctor.report")]
    Doctor {
        request: String,
        checks: Vec<DoctorCheckMsg>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Waiting for the tasks before it.
    Queued,
    Running,
    /// Finished, stopped or dropped: no more updates follow.
    Done,
}

/// One step's outcome, in the shape `wingsuit do --json` prints (there, `None` fields are
/// left out).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutcomeLine {
    /// The step's text, as said.
    pub task: String,
    /// `done`, `would_do`, `blocked`, `cancelled`, …
    pub outcome: String,
    pub action: Option<String>,
    pub label: Option<String>,
    pub n: Option<u32>,
    pub changed: Option<bool>,
    pub reason: Option<String>,
    /// The answer to a question (`outcome: answered`). Left out when there is none, so a peer
    /// that predates it reads the line unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
}

/// An agent's card, without the window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSummary {
    pub name: String,
    pub app: String,
    pub title: String,
    pub state: AgentState,
    pub steps: Vec<StepLine>,
}

/// What the pilot is doing now.
///
/// To an agent client the core sends only that client's own work: `busy`, each agent's name
/// and state (no app, window title or steps), and its own `tasks`. `you_said` and `outcomes`
/// are then empty: they are the user's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StatusReport {
    pub busy: bool,
    #[serde(default)]
    pub you_said: String,
    pub agents: Vec<AgentSummary>,
    /// Every step of the current request.
    #[serde(default)]
    pub outcomes: Vec<OutcomeLine>,
    /// Tagged tasks, oldest first: to an agent client, only its own.
    #[serde(default)]
    pub tasks: Vec<TaskLine>,
}

/// One tagged task and its own steps' outcomes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskLine {
    /// The id its client gave it.
    pub task: String,
    pub state: TaskState,
    pub outcomes: Vec<OutcomeLine>,
}

// ---------------------------------------------------------------- helpers

/// Serializes `msg` as JSON and wraps it in a kind-1 frame, header included.
pub fn encode_msg<T: Serialize>(msg: &T) -> Vec<u8> {
    // Every message type here is plain data with string map keys, so this cannot fail.
    let json = serde_json::to_vec(msg).expect("protocol messages always serialize");
    encode(&Frame::Json(json))
}

/// Parses the payload of a JSON frame.
pub fn decode_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ProtoError> {
    serde_json::from_slice(bytes).map_err(|e| ProtoError::BadJson(e.to_string()))
}
