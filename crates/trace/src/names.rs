//! Span names, shared by every recorder and by the metrics.

pub const AUDIO_FRAME: &str = "audio.frame";
pub const VAD_SPEECH_START: &str = "vad.speech_start";
pub const VAD_SPEECH_END: &str = "vad.speech_end";
pub const STT_FIRST_PARTIAL: &str = "stt.first_partial";
pub const STT_PARTIAL: &str = "stt.partial";
pub const STT_FINAL: &str = "stt.final";
/// Voxtral could not run and Apple's transcriber took over; `reason` says why.
pub const STT_FALLBACK: &str = "stt.fallback";
/// Voxtral printed words after an utterance closed and before the next speech start: its slow
/// tail, dropped. `count` says how many; the words are never traced.
pub const STT_LATE_WORDS: &str = "stt.late_words";
/// Voxtral's audio queue was full (it was loading or fell behind) and `chunks` were dropped.
pub const STT_DROPPED: &str = "stt.dropped";
pub const TURN_END: &str = "turn.end";
pub const ACK_SHOWN: &str = "ack.shown";
/// One duration span: starts at the spec's `decide.request`, ends at `decide.response`.
pub const DECIDE: &str = "decide";
/// A step decided by a rule, with no model call: `rule` names it (`app_name`).
pub const DECIDE_RULE: &str = "decide.rule";
/// The Plan role's pick for an unsure step: `model`, `outcome` (`picked`, `none`) and `n`.
pub const DECIDE_LLM: &str = "decide.llm";
/// The Deep role's point before an ask: `model`, `outcome` (`element`, `point`, `none`,
/// `no_capture`) and `n` when it landed on a candidate.
pub const DECIDE_VISION: &str = "decide.vision";
/// An unsure, safe pick tried and checked rather than asked: `try`, `conf`, `n` and `outcome`
/// (`verified`, `no_change`, `unknown`).
pub const DECIDE_GUESS: &str = "decide.guess";
/// A warm-up bundle sent to the picker on intent ended; `ok`, `ms` and `cause` say how.
pub const PICKER_WARM: &str = "picker.warm";
/// Loading the local planner early ended; `ok`, `loaded`, `ms`, `model` and `cause` say how.
pub const MODEL_WARM: &str = "model.warm";
pub const CANDIDATES: &str = "candidates.built";
/// One read of a window. `ahead` says the first turn took it from [`SPEECH_LOOK`].
pub const DRIVER_SNAPSHOT: &str = "driver.snapshot";
/// The window in front was read while the user spoke. Attrs: `elements`, none when nothing was.
pub const SPEECH_LOOK: &str = "speech.look";
/// One capture of a window's pixels. Attr `ok`: whether a picture came back. Never the picture or the title.
pub const DRIVER_CAPTURE: &str = "driver.capture";
pub const OVERLAY_SHOWN: &str = "overlay.shown";
pub const DRIVER_ACTION: &str = "driver.action";
pub const VERIFY: &str = "verify.done";
pub const LLM_FIRST_TOKEN: &str = "llm.first_token";
pub const LLM_ATTEMPT: &str = "llm.attempt";
pub const LLM_DONE: &str = "llm.done";
/// A timed approval was granted automatically. Only the risk category is recorded.
pub const CONFIRM_AUTO: &str = "confirm.auto";
pub const CONFIRM_START: &str = "confirm.start";
/// A user event took a leased window back. Only the input kind, never keys or coordinates.
pub const TAKEOVER: &str = "agent.takeover";
pub const STOP_ALL_REQUESTED: &str = "stop_all.requested";
pub const STOP_ALL_DONE: &str = "stop_all.done";
pub const TRUTH_UTTERANCE_END: &str = "truth.utterance_end";
pub const TASK_START: &str = "task.start";
pub const TASK_DONE: &str = "task.done";
/// One turn of the task loop: observe, one model call, its actions. Attrs: `model`, `ms` (the
/// model call), `actions`, `done`, `turn`.
pub const DRIVE_TURN: &str = "drive.turn";
/// A page press that changed nothing, tried again at the element's centre. Attrs: `front` (the
/// user's own mouse, lent on their yes), `changed`.
pub const DRIVE_POINTER: &str = "drive.pointer";
/// The loop asked the person to lend their mouse for a window: `cause` (`asked`: the model
/// wanted it, seeing the window; `repeat`: a press that changed nothing was pressed again;
/// `ladder`: a page press and a background click at its point both changed nothing; `lent`) and
/// whether they said `yes`. Never the words of the window.
pub const DRIVE_MOUSE_ASK: &str = "drive.mouse_ask";
/// The agent's browser tab showed no document and was reloaded. Attrs: `attempt`, and whether a
/// page came `back`.
pub const DRIVE_PAGE_RECOVER: &str = "drive.page_recover";
/// Independent check before editing or sending.
/// Attrs: `decision`, `model`, `input_tokens`, `output_tokens`, and a rejection's `reason`, with the secrets typed in the run hidden.
pub const DRIVE_REVIEW: &str = "drive.review";
/// The second look at a loop's "done".
pub const DRIVE_VERIFY: &str = "drive.verify";
/// One action of the task loop. Attrs: `do`, `outcome`.
pub const DRIVE_ACTION: &str = "drive.action";
/// Words the user said or typed over their one running task loop joined its goal. Attr
/// `source` (`voice`, `typed`, `panel`); the words are never traced.
pub const CORRECTION_SENT: &str = "correction.sent";
/// The task loop took a correction into the goal it plans with next. Never the words.
pub const CORRECTION_READ: &str = "correction.read";
/// A correction the loop never planned with came back when it ended. Attr `outcome`: `request`
/// (it runs as a request of its own) or `dropped` (the user stopped the loop). Never the words.
pub const CORRECTION_RETURNED: &str = "correction.returned";
