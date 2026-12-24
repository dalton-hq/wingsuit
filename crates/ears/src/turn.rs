//! The turn state machine and barge-in.
//!
//! Audio comes in as [`AudioChunk`]s of any length and is scored in 512-sample
//! (32 ms) frames:
//!
//! - **Idle.** After `min_speech_ms` of consecutive voiced frames, go to
//!   Speech and emit [`EarEvent::SpeechStart`] at the first voiced frame. If
//!   the agent is busy, also emit [`EarEvent::BargeIn`].
//! - **Speech.** After `pause_ms` of unvoiced frames, go to Pause and emit
//!   [`EarEvent::SpeechPause`] at the end of the last voiced frame. Then ask
//!   the turn model about the last `max_turn_audio_s` of the utterance (a
//!   *look*). A sure look (`p >= turn_threshold`) ends the turn, with a
//!   bounded chance to resume after a brief opening phrase.
//! - **Pause.** A voiced frame goes back to Speech
//!   ([`EarEvent::SpeechResume`]). An unsure look (`recheck_threshold <= p <
//!   turn_threshold`) is followed by a second look once `recheck_ms` more
//!   silence has passed, at most `max_rechecks` times per pause; the second
//!   look sees the new silence too. Once the silence since the last voiced
//!   frame reaches `max_silence_ms`, emit a forced [`EarEvent::TurnEnd`] and go
//!   to Idle.
//! - **End of audio** ([`Ears::end_of_audio`], the mic closed). Speech or Pause
//!   ends the turn at once ([`EarEvent::TurnEnd`], not forced, no look); Idle
//!   emits nothing.
//!
//! All times come from the chunks (`CLOCK_UPTIME_RAW` ns): a frame's time is
//! the time of its first sample, its chunk's `t_ns` plus 62 500 ns per
//! sample. The events and the state machine never read a clock.
//!
//! The one exception is the `turn.end` trace span. Its `start_ns` is the later
//! of the acoustic decision (look time plus measured inference time) and
//! the frame that released the opening guard. Its attrs
//! carry `audio_t_ns` (the event's time) and `infer_ms`.
//!
//! Every look is traced: the `vad.speech_end` mark carries the first look
//! (`prob`, `silence_ms`), and the `turn.end` span carries every look of the
//! deciding pause (`looks`: `[silence_ms, prob]` pairs) and the silence it
//! ended at (`silence_ms`).
//!
//! Model failures are absorbed (a VAD error is silence, a turn-model error is
//! p = 0) but counted: see [`Ears::vad_errors`] and [`Ears::turn_errors`].
//!
//! Other details:
//!
//! - The turn model's audio starts 200 ms before the first voiced frame of the
//!   current phrase (pre-speech context, `ears-models.md` §5.2). A long pause
//!   can separate phrases inside one utterance.
//! - The VAD is reset when the line has been quiet (`ears-models.md` §3,
//!   pipecat's rule): idle, 5 windows in a row below 0.1, and at least 2 s of
//!   audio since the last reset.
//! - A chunk whose `t_ns` is more than 100 ms past the end of the previous one
//!   is a gap in the audio. A partial frame is dropped and an unfinished voiced
//!   run in Idle is closed, so two bursts of speech are never joined across it.

mod cue;
pub use cue::OpeningCue;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wingsuit_proto::frame::AudioChunk;
use wingsuit_trace::{Tracer, names};

use crate::turn_model::WINDOW_SECONDS;
use crate::vad::FRAME;
use crate::{EarsError, TurnModel, Vad};

const SAMPLE_RATE: usize = 16_000;
/// One sample at 16 kHz.
const SAMPLE_NS: u64 = 1_000_000_000 / SAMPLE_RATE as u64;
/// One 512-sample frame (32 ms).
const FRAME_NS: u64 = FRAME as u64 * SAMPLE_NS;

/// Audio kept from before the first voiced frame (200 ms).
const PRE_SPEECH_SAMPLES: usize = SAMPLE_RATE / 5;
/// A chunk starting more than this past the end of the previous one is a gap.
const GAP_NS: u64 = 100_000_000;
/// A VAD score below this is "quiet" for the reset rule.
const QUIET_PROB: f32 = 0.1;
/// Quiet windows in a row needed for a VAD reset.
const QUIET_WINDOWS: u32 = 5;
/// Audio since the last reset needed for a VAD reset (2 s).
const RESET_AFTER_SAMPLES: usize = 2 * SAMPLE_RATE;

/// A short utterance like "can you" can sound conclusive. Only guard the
/// opening two seconds of a request. Single-syllable replies still go through.
const OPENING_NS: u64 = 2_000_000_000;
const SHORT_REPLY_NS: u64 = 480_000_000;
/// Two brief phrases separated by this much quiet have distinct cadence.
const PHRASE_BREAK_NS: u64 = 400_000_000;
/// A provisional command can end the opening guard only with strong acoustic
/// support. Allow three frames to correct it and 13 frames of quiet in all.
const CUE_CONFIDENCE: f32 = 0.8;
const CUE_STABILITY_NS: u64 = 3 * FRAME_NS;
const CUE_PAUSE_NS: u64 = 13 * FRAME_NS;

fn ms_to_ns(ms: u32) -> u64 {
    u64::from(ms) * 1_000_000
}

/// Turn-taking thresholds and timings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TurnConfig {
    /// A frame is voiced when the VAD probability is at least this.
    pub vad_threshold: f32,
    /// Consecutive voiced audio needed to start an utterance.
    pub min_speech_ms: u32,
    /// Unvoiced audio after speech that makes a pause.
    pub pause_ms: u32,
    /// The turn is complete when the turn model's probability is at least this.
    pub turn_threshold: f32,
    /// A look whose probability is at least this but under `turn_threshold`
    /// is unsure: the turn model looks again after `recheck_ms` more silence.
    /// At or above `turn_threshold`, there are no second looks.
    pub recheck_threshold: f32,
    /// More silence before each second look.
    pub recheck_ms: u32,
    /// Second looks per pause, at most.
    pub max_rechecks: u32,
    /// Silence to allow after a brief opening, at most. Zero disables the
    /// opening guard and preserves the whole audio across pauses.
    pub brief_pause_ms: u32,
    /// Silence after the last voiced frame that ends the turn regardless.
    pub max_silence_ms: u32,
    /// How much of the utterance (the most recent part) the turn model sees,
    /// pre-speech included. Values above 8 s are clamped to 8 s, which is all
    /// Smart Turn ever uses; negative and NaN values mean none.
    pub max_turn_audio_s: f32,
}

/// Tuned on the synthetic speech bench. The
/// first look at 300 ms of silence skips the short pauses inside a sentence.
/// Smart Turn says "complete" at most pauses in that speech, real mid-turn
/// pauses included, so a sure answer needs 0.7; an unsure one (0.3..0.7) gets
/// one more look 96 ms later, which lands at 416 ms of silence and so still
/// scores inside the 500 ms end-of-turn budget. The first pause of a short
/// turn can still be held while the VAD listens for a continuation.
impl Default for TurnConfig {
    fn default() -> Self {
        Self {
            vad_threshold: 0.5,
            min_speech_ms: 250,
            pause_ms: 300,
            turn_threshold: 0.7,
            recheck_threshold: 0.3,
            recheck_ms: 96,
            max_rechecks: 1,
            brief_pause_ms: 900,
            max_silence_ms: 1500,
            max_turn_audio_s: 8.0,
        }
    }
}

/// What the ears report. Every `t_ns` is `CLOCK_UPTIME_RAW` ns from the audio.
#[derive(Debug, Clone, PartialEq)]
pub enum EarEvent {
    /// A new utterance; `t_ns` is its first voiced frame.
    SpeechStart { t_ns: u64 },
    /// Speech stopped for `pause_ms`; `t_ns` is the end of the last voiced frame.
    SpeechPause { t_ns: u64 },
    /// Speech came back during a pause; `t_ns` is the voiced frame.
    SpeechResume { t_ns: u64 },
    /// The user's turn is over; `t_ns` is the end of the frame that decided it
    /// (audio time, so it does not include the turn model's inference time;
    /// the `turn.end` span does). `prob` is the turn model's last answer for this utterance; `forced`
    /// means `max_silence_ms` ran out rather than the model saying "done".
    TurnEnd { t_ns: u64, prob: f32, forced: bool },
    /// The user started speaking while the agent was busy (acting or
    /// speaking); `t_ns` matches the `SpeechStart` it comes with.
    BargeIn { t_ns: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Speech,
    Pause,
}

/// The turn state machine: a VAD, a turn model and the utterance audio.
pub struct Ears {
    vad: Box<dyn Vad>,
    turn: Box<dyn TurnModel>,
    cfg: TurnConfig,
    tracer: Tracer,
    busy: bool,
    utterance: u64,
    state: State,
    /// Samples waiting for a full frame, and the time of the first one.
    pending: Vec<i16>,
    pending_t_ns: u64,
    /// The current frame as f32.
    frame: Vec<f32>,
    /// In Idle, the time of the first frame of the current voiced run, and
    /// its length in samples.
    run_start: Option<u64>,
    run_samples: usize,
    /// This utterance's audio, at most `audio_cap` long. In Idle it holds the
    /// last 200 ms of pre-speech plus the voiced run so far.
    audio: VecDeque<f32>,
    audio_cap: usize,
    /// Start of the entire turn, including any resumed phrases.
    speech_start: u64,
    /// The agent can become idle as soon as it gets the barge-in event.
    interrupted: bool,
    /// A sure model result waiting for the end of the opening guard.
    pending_end: Option<(u64, Duration)>,
    /// The latest provisional cue, ordered by its receipt on the audio clock.
    cue: Option<(u64, OpeningCue)>,
    last_voiced_end: u64,
    last_prob: f32,
    /// This pause's looks so far: (silence in ms, probability).
    looks: Vec<(u64, f32)>,
    /// The silence (ns) at which the turn model looks again, when unsure.
    next_look_ns: Option<u64>,
    /// Second looks taken in this pause.
    rechecks: u32,
    /// Whether the turn model's latest call failed.
    last_model_error: bool,
    /// The time the previous chunk's samples ran to, for gap detection.
    expected_t_ns: Option<u64>,
    /// Audio scored since the last VAD reset, and the current run of quiet
    /// windows while idle.
    samples_since_reset: usize,
    quiet_windows: u32,
    vad_errors: u64,
    turn_errors: u64,
    in_vad_error_streak: bool,
}

impl Ears {
    /// Starts Idle and not busy, at utterance 0. Spans go to `tracer`.
    pub fn new(
        vad: Box<dyn Vad>,
        turn: Box<dyn TurnModel>,
        cfg: TurnConfig,
        tracer: Tracer,
    ) -> Self {
        let audio_cap =
            (cfg.max_turn_audio_s.clamp(0.0, WINDOW_SECONDS) * SAMPLE_RATE as f32) as usize;
        Self {
            vad,
            turn,
            cfg,
            tracer,
            busy: false,
            utterance: 0,
            state: State::Idle,
            pending: Vec::with_capacity(FRAME),
            pending_t_ns: 0,
            frame: Vec::with_capacity(FRAME),
            run_start: None,
            run_samples: 0,
            audio: VecDeque::new(),
            audio_cap,
            speech_start: 0,
            interrupted: false,
            pending_end: None,
            cue: None,
            last_voiced_end: 0,
            last_prob: 0.0,
            looks: Vec::new(),
            next_look_ns: None,
            rechecks: 0,
            last_model_error: false,
            expected_t_ns: None,
            samples_since_reset: 0,
            quiet_windows: 0,
            vad_errors: 0,
            turn_errors: 0,
            in_vad_error_streak: false,
        }
    }

    /// Lets the models leave memory. False (and nothing happens) while a turn is open.
    pub fn rest(&mut self) -> bool {
        if self.state != State::Idle {
            return false;
        }
        self.vad.rest();
        self.turn.rest();
        self.audio = VecDeque::new();
        // The VAD comes back without its streaming state, as after a reset.
        self.samples_since_reset = 0;
        self.quiet_windows = 0;
        true
    }

    /// Loads the models again after a [`rest`](Ears::rest), before the first frame needs them.
    pub fn wake(&mut self) -> Result<(), EarsError> {
        self.vad.wake()?;
        self.turn.wake()
    }

    /// Feeds 16 kHz PCM of any length. Samples are scored in 512-sample frames;
    /// a partial frame waits for the next chunk.
    pub fn push(&mut self, chunk: &AudioChunk) -> Vec<EarEvent> {
        let mut events = vec![];
        if chunk.samples.is_empty() {
            return events;
        }
        if self
            .expected_t_ns
            .is_some_and(|expected| chunk.t_ns > expected.saturating_add(GAP_NS))
        {
            self.on_gap();
        }
        self.expected_t_ns = Some(chunk.t_ns + chunk.samples.len() as u64 * SAMPLE_NS);
        let mut samples = &chunk.samples[..];
        let mut t_ns = chunk.t_ns;

        if !self.pending.is_empty() {
            let take = (FRAME - self.pending.len()).min(samples.len());
            self.pending.extend_from_slice(&samples[..take]);
            samples = &samples[take..];
            t_ns += take as u64 * SAMPLE_NS;
            if self.pending.len() == FRAME {
                let mut frame = std::mem::take(&mut self.pending);
                self.on_frame(&frame, self.pending_t_ns, &mut events);
                frame.clear();
                self.pending = frame;
            }
        }

        let (frames, rest) = samples.as_chunks::<FRAME>();
        for (k, frame) in frames.iter().enumerate() {
            self.on_frame(frame, t_ns + k as u64 * FRAME_NS, &mut events);
        }
        if !rest.is_empty() {
            self.pending_t_ns = t_ns + (samples.len() - rest.len()) as u64 * SAMPLE_NS;
            self.pending.extend_from_slice(rest);
        }
        events
    }

    /// The audio stopped for good: the mic closed (the talk key was let go, or a hands-free
    /// session ended). Call it after the last chunk. An open turn (Speech or Pause) ends now
    /// with a [`EarEvent::TurnEnd`] at the end of the last whole frame: the user said they were
    /// done, so the turn model is not asked again and no second look or `max_silence_ms` is
    /// waited for. `prob` is the turn model's last answer for this utterance (0 when it never
    /// looked), and `forced` is false. In Idle nothing is emitted: no speech, or the turn
    /// already ended. A partial frame and an unfinished voiced run are dropped, as at a gap.
    pub fn end_of_audio(&mut self) -> Vec<EarEvent> {
        let mut events = vec![];
        let end = self
            .expected_t_ns
            .map(|t| t.saturating_sub(self.pending.len() as u64 * SAMPLE_NS))
            .unwrap_or(self.last_voiced_end);
        self.on_gap();
        if self.state != State::Idle {
            if self.state == State::Speech {
                self.looks.clear();
            }
            self.end_turn(
                end,
                self.last_prob,
                false,
                true,
                Duration::ZERO,
                &mut events,
            );
        }
        events
    }

    /// Whether the agent is acting or speaking. Speech that starts while busy
    /// also emits [`EarEvent::BargeIn`].
    pub fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
    }

    /// Accept a hint for this VAD turn only. The speech recognizer has its own
    /// utterance numbers, so `vad` is the VAD id at receipt.
    /// A newer partial can retract an earlier cue until the decision fires.
    pub fn cue(&mut self, vad: u64, t_ns: u64, cue: OpeningCue) {
        if self.state != State::Idle
            && vad == self.utterance
            && t_ns >= self.last_voiced_end
            && self.cue.is_none_or(|(last, _)| t_ns >= last)
        {
            self.cue = Some((t_ns, cue));
        }
    }

    /// How many frames the VAD failed on. Each counts as silence.
    pub fn vad_errors(&self) -> u64 {
        self.vad_errors
    }

    /// How many turn-model calls failed. Each counts as p = 0.
    pub fn turn_errors(&self) -> u64 {
        self.turn_errors
    }

    /// The current utterance number: 0 before any speech, then incremented on
    /// each `SpeechStart` from Idle (not on a resume).
    pub fn utterance(&self) -> u64 {
        self.utterance
    }

    fn on_frame(&mut self, samples: &[i16], t_ns: u64, events: &mut Vec<EarEvent>) {
        let end = t_ns + FRAME_NS;
        self.frame.clear();
        self.frame
            .extend(samples.iter().map(|&s| f32::from(s) / 32768.0));
        let prob = self.score_frame();
        // A failed VAD call counts as silence: it can never start a turn, and
        // max_silence_ms still ends one.
        let voiced = prob.is_some_and(|p| p >= self.cfg.vad_threshold);
        self.maybe_reset_vad(prob);

        match self.state {
            State::Idle => {
                if voiced {
                    self.run_start.get_or_insert(t_ns);
                    self.run_samples += FRAME;
                } else {
                    self.run_start = None;
                    self.run_samples = 0;
                }
                self.audio.extend(&self.frame);
                // Keep the pre-speech context and the voiced run so far.
                self.trim_audio(PRE_SPEECH_SAMPLES + self.run_samples);
                if let Some(start) = self.run_start
                    && end.saturating_sub(start) >= ms_to_ns(self.cfg.min_speech_ms)
                {
                    self.start_speech(start, end, events);
                }
            }
            State::Speech => {
                self.push_audio();
                if voiced {
                    self.last_voiced_end = end;
                    self.cue = None;
                } else if self.silence(end) >= ms_to_ns(self.cfg.pause_ms) {
                    self.pause(end, events);
                }
            }
            State::Pause => {
                self.push_audio();
                if voiced {
                    // Keep the same utterance and all of its words. Only the
                    // acoustic model focuses on the new phrase after a break.
                    if self.cfg.brief_pause_ms > 0 && self.silence(t_ns) >= PHRASE_BREAK_NS {
                        self.trim_audio(PRE_SPEECH_SAMPLES + FRAME);
                    }
                    self.pending_end = None;
                    self.cue = None;
                    self.state = State::Speech;
                    self.last_voiced_end = end;
                    self.next_look_ns = None;
                    events.push(EarEvent::SpeechResume { t_ns });
                } else if self.pending_end.is_some() {
                    self.complete_if_ready(end, events);
                } else if self
                    .next_look_ns
                    .is_some_and(|due| self.silence(end) >= due)
                {
                    self.look(end, events);
                } else {
                    self.check_max_silence(end, events);
                }
            }
        }
    }

    /// Scores `self.frame`. A failure is counted and returns `None`; the first
    /// of a streak of failures is also logged.
    fn score_frame(&mut self) -> Option<f32> {
        match self.vad.prob(&self.frame) {
            Ok(p) => {
                self.in_vad_error_streak = false;
                Some(p)
            }
            Err(e) => {
                self.vad_errors += 1;
                if !self.in_vad_error_streak {
                    self.in_vad_error_streak = true;
                    eprintln!(
                        "wingsuit-ears: VAD call failed ({e}); counting frames as silence until it recovers"
                    );
                }
                None
            }
        }
    }

    /// Resets the VAD when the line has been quiet (`ears-models.md` §3):
    /// idle, the last 5 windows below 0.1, and at least 2 s of audio since the
    /// last reset. A failed call is not quiet.
    fn maybe_reset_vad(&mut self, prob: Option<f32>) {
        self.samples_since_reset += FRAME;
        let quiet = self.state == State::Idle && prob.is_some_and(|p| p < QUIET_PROB);
        self.quiet_windows = if quiet { self.quiet_windows + 1 } else { 0 };
        if self.quiet_windows >= QUIET_WINDOWS && self.samples_since_reset >= RESET_AFTER_SAMPLES {
            self.vad.reset();
            self.samples_since_reset = 0;
            self.quiet_windows = 0;
        }
    }

    /// Audio was lost between chunks: drop the partial frame and close the
    /// open voiced run, as an unvoiced frame would.
    fn on_gap(&mut self) {
        self.pending.clear();
        if self.state == State::Idle {
            self.run_start = None;
            self.run_samples = 0;
            self.audio.clear();
        }
    }

    fn start_speech(&mut self, start: u64, end: u64, events: &mut Vec<EarEvent>) {
        self.state = State::Speech;
        self.speech_start = start;
        self.interrupted = self.busy;
        self.cue = None;
        self.utterance += 1;
        self.run_start = None;
        self.run_samples = 0;
        self.trim_audio(self.audio_cap);
        self.last_voiced_end = end;
        self.last_prob = 0.0;
        self.last_model_error = false;
        self.tracer.mark_at(
            names::VAD_SPEECH_START,
            start,
            Some(self.utterance),
            None,
            Value::Null,
        );
        events.push(EarEvent::SpeechStart { t_ns: start });
        if self.busy {
            events.push(EarEvent::BargeIn { t_ns: start });
        }
    }

    fn pause(&mut self, end: u64, events: &mut Vec<EarEvent>) {
        self.state = State::Pause;
        self.looks.clear();
        self.rechecks = 0;
        let speech_end = self.last_voiced_end;
        events.push(EarEvent::SpeechPause { t_ns: speech_end });
        let (prob, infer) = self.ask_turn_model(end);
        // The first look's answer goes on the speech end, so every pause's
        // probability is in the trace, including pauses that resume.
        self.tracer.mark_at(
            names::VAD_SPEECH_END,
            speech_end,
            Some(self.utterance),
            None,
            json!({ "prob": prob, "silence_ms": self.silence(end) / 1_000_000 }),
        );
        self.decide(end, prob, infer, events);
    }

    /// A second look, after more silence.
    fn look(&mut self, end: u64, events: &mut Vec<EarEvent>) {
        self.rechecks += 1;
        let (prob, infer) = self.ask_turn_model(end);
        self.decide(end, prob, infer, events);
    }

    /// Runs the turn model on the utterance so far and records the look. A
    /// failed call means "not done" (p = 0): the max-silence end still
    /// applies. It is counted, and flagged on the turn.end span.
    fn ask_turn_model(&mut self, end: u64) -> (f32, Duration) {
        let started = Instant::now();
        let result = self.turn.end_prob(self.audio.make_contiguous());
        let infer = started.elapsed();
        self.last_model_error = result.is_err();
        if self.last_model_error {
            self.turn_errors += 1;
        }
        let prob = result.unwrap_or(0.0);
        self.last_prob = prob;
        self.looks.push((self.silence(end) / 1_000_000, prob));
        (prob, infer)
    }

    /// Ends the turn on a sure look; schedules another look on an unsure one
    /// while the pause has looks left; otherwise waits for `max_silence_ms`.
    fn decide(&mut self, end: u64, prob: f32, infer: Duration, events: &mut Vec<EarEvent>) {
        if prob >= self.cfg.turn_threshold {
            self.next_look_ns = None;
            self.pending_end = Some((end, infer));
            self.complete_if_ready(end, events);
            return;
        }
        let unsure = prob >= self.cfg.recheck_threshold;
        self.next_look_ns =
            (unsure && self.cfg.recheck_ms > 0 && self.rechecks < self.cfg.max_rechecks)
                .then(|| self.silence(end) + ms_to_ns(self.cfg.recheck_ms));
        self.check_max_silence(end, events);
    }

    /// Keep listening while the utterance is young, unless this is an
    /// interruption, a very short reply or a near-certain prediction.
    /// This uses the existing score. No more model calls are scheduled.
    fn complete_if_ready(&mut self, end: u64, events: &mut Vec<EarEvent>) {
        let voiced = self.last_voiced_end.saturating_sub(self.speech_start);
        let limit = ms_to_ns(self.cfg.brief_pause_ms.min(self.cfg.max_silence_ms));
        let mut guard = limit.min(OPENING_NS.saturating_sub(voiced));
        if let Some((t, cue)) = self.cue.filter(|(t, _)| *t <= end) {
            match cue {
                OpeningCue::Control => guard = 0,
                OpeningCue::Command
                    if self.last_prob >= CUE_CONFIDENCE && end - t >= CUE_STABILITY_NS =>
                {
                    guard = guard.min(CUE_PAUSE_NS)
                }
                _ => {}
            }
        }
        if !self.interrupted
            && voiced > SHORT_REPLY_NS
            && self.last_prob < 0.99
            && self.silence(end) < guard
        {
            return;
        }
        if let Some((_, infer)) = self.pending_end {
            self.end_turn(end, self.last_prob, false, false, infer, events);
        }
    }

    fn check_max_silence(&mut self, end: u64, events: &mut Vec<EarEvent>) {
        if self.silence(end) >= ms_to_ns(self.cfg.max_silence_ms) {
            // The decision is the silence running out: no inference was waited on.
            self.end_turn(end, self.last_prob, true, false, Duration::ZERO, events);
        }
    }

    /// Ends the turn. `t_ns` is the audio time of the deciding frame and
    /// `infer` is the time spent on the model. A hold overlaps inference,
    /// so the trace counts only the wait that extends beyond the hold.
    /// `released` marks the end of the audio ([`Ears::end_of_audio`]) on the span.
    fn end_turn(
        &mut self,
        t_ns: u64,
        prob: f32,
        forced: bool,
        released: bool,
        infer: Duration,
        events: &mut Vec<EarEvent>,
    ) {
        self.state = State::Idle;
        self.audio.clear();
        self.run_start = None;
        self.run_samples = 0;
        self.next_look_ns = None;
        let looks: Vec<Value> = self.looks.iter().map(|&(ms, p)| json!([ms, p])).collect();
        let mut attrs = json!({
            "prob": prob,
            "forced": forced,
            "infer_ms": infer.as_secs_f64() * 1e3,
            "audio_t_ns": t_ns,
            "silence_ms": self.silence(t_ns) / 1_000_000,
            "looks": looks,
        });
        if self.last_model_error {
            attrs["model_error"] = json!(true);
        }
        if released {
            attrs["released"] = json!(true);
        }
        let scored_at = self.pending_end.take().map_or(t_ns, |(at, _)| at);
        let decided_ns =
            t_ns.max(scored_at.saturating_add(u64::try_from(infer.as_nanos()).unwrap_or(u64::MAX)));
        self.tracer.mark_at(
            names::TURN_END,
            decided_ns,
            Some(self.utterance),
            None,
            attrs,
        );
        events.push(EarEvent::TurnEnd { t_ns, prob, forced });
    }

    /// Silence from the end of the last voiced frame to `end`.
    fn silence(&self, end: u64) -> u64 {
        end.saturating_sub(self.last_voiced_end)
    }

    /// Appends the current frame to the utterance audio, keeping the most
    /// recent `max_turn_audio_s`.
    fn push_audio(&mut self) {
        self.audio.extend(&self.frame);
        self.trim_audio(self.audio_cap);
    }

    /// Drops the oldest audio beyond `keep` samples (and beyond the cap).
    fn trim_audio(&mut self, keep: usize) {
        let excess = self.audio.len().saturating_sub(keep.min(self.audio_cap));
        self.audio.drain(..excess);
    }
}
