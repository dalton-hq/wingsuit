//! Messages exchanged between the Swift shell and the Rust core over the socket.
//!
//! Wire conventions (the Swift mirror relies on these):
//! - Enums are internally tagged: `ShellMsg` / `CoreMsg` with `"type"`, `Mark` with `"kind"`.
//! - Unit enums are `snake_case` strings.
//! - `Option` fields are always present; `None` serializes as `null` (no `skip_serializing_if`).

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::ProtoError;
use crate::frame::{Frame, encode};
use crate::screen::{Rect, WindowRef};

pub const PROTOCOL_VERSION: u32 = 1;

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
    #[serde(rename = "ui.resume")]
    UiResume { agent: String },
    #[serde(rename = "ui.stuck")]
    UiStuck { agent: String, reply: StuckReply },
    #[serde(rename = "ui.consent")]
    UiConsent { cloud: bool },
    #[serde(rename = "settings.set")]
    SettingsSet {
        key: String,
        value: serde_json::Value,
    },
    #[serde(rename = "ocr.result")]
    OcrResult { request: u64, boxes: Vec<TextBox> },
    /// Asks the core to run its doctor checks; the answer is a `doctor.report`.
    #[serde(rename = "doctor.request")]
    DoctorRequest {},
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyAction {
    PttDown,
    PttUp,
    Toggle,
    EscEsc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    MouseDown,
    KeyDown,
    Scroll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StuckReply {
    ShowMe,
    Skip,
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
    /// The doctor's checks, answering a `doctor.request` (the setup window shows them).
    #[serde(rename = "doctor.report")]
    Doctor { checks: Vec<DoctorCheckMsg> },
}

/// One doctor check. `id` is stable (`cua_driver`, `cua_permissions`, `picker`, ...); `name`
/// is for people. `required: false` means a failure never blocks setup.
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
    },
    /// `agent` is the agent counting down: the toast's Stop stops it.
    Confirm {
        agent: String,
        rect: Rect,
        title: String,
        subtitle: String,
        countdown_ms: u32,
    },
    Stuck {
        agent: String,
        anchor: Option<Rect>,
        title: String,
        subtitle: String,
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
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentCard {
    pub agent: String,
    pub app: String,
    pub win: Option<WindowRef>,
    pub title: String,
    pub state: AgentState,
    pub steps: Vec<StepLine>,
    pub question: Option<PanelQuestion>,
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
