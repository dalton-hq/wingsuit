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
//!   the turn model about the last `max_turn_audio_s` of the utterance; if it
//!   says the turn is complete, emit [`EarEvent::TurnEnd`] and go to Idle.
//! - **Pause.** A voiced frame goes back to Speech
//!   ([`EarEvent::SpeechResume`]). Once the silence since the last voiced frame
//!   reaches `max_silence_ms`, emit a forced [`EarEvent::TurnEnd`] and go to
//!   Idle.
//!
//! All times come from the chunks (`CLOCK_UPTIME_RAW` ns): a frame's time is
//! the time of its first sample, its chunk's `t_ns` plus 62 500 ns per
//! sample. The state machine never reads a clock.

use std::collections::VecDeque;

use serde_json::{Value, json};
use wingsuit_proto::frame::AudioChunk;
use wingsuit_trace::{Tracer, names};

use crate::vad::FRAME;
use crate::{TurnModel, Vad};

const SAMPLE_RATE: usize = 16_000;
/// One sample at 16 kHz.
const SAMPLE_NS: u64 = 1_000_000_000 / SAMPLE_RATE as u64;
/// One 512-sample frame (32 ms).
const FRAME_NS: u64 = FRAME as u64 * SAMPLE_NS;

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
    /// Silence after the last voiced frame that ends the turn regardless.
    pub max_silence_ms: u32,
    /// How much of the utterance (the most recent part) the turn model sees.
    pub max_turn_audio_s: f32,
}

impl Default for TurnConfig {
    fn default() -> Self {
        Self {
            vad_threshold: 0.5,
            min_speech_ms: 250,
            pause_ms: 200,
            turn_threshold: 0.5,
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
    /// The user's turn is over; `t_ns` is the end of the frame that decided it.
    /// `prob` is the turn model's last answer for this utterance; `forced`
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
    /// In Idle, the time of the first frame of the current voiced run.
    run_start: Option<u64>,
    /// This utterance's audio (the voiced run, in Idle), at most
    /// `max_turn_audio_s` long.
    audio: VecDeque<f32>,
    audio_cap: usize,
    last_voiced_end: u64,
    last_prob: f32,
}

impl Ears {
    /// Starts Idle and not busy, at utterance 0. Spans go to `tracer`.
    pub fn new(
        vad: Box<dyn Vad>,
        turn: Box<dyn TurnModel>,
        cfg: TurnConfig,
        tracer: Tracer,
    ) -> Self {
        let audio_cap = (cfg.max_turn_audio_s.max(0.0) * SAMPLE_RATE as f32) as usize;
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
            audio: VecDeque::with_capacity(audio_cap),
            audio_cap,
            last_voiced_end: 0,
            last_prob: 0.0,
        }
    }

    /// Feeds 16 kHz PCM of any length. Samples are scored in 512-sample frames;
    /// a partial frame waits for the next chunk.
    pub fn push(&mut self, chunk: &AudioChunk) -> Vec<EarEvent> {
        let mut events = vec![];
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

    /// Whether the agent is acting or speaking. Speech that starts while busy
    /// also emits [`EarEvent::BargeIn`].
    pub fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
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
        // A failed VAD call counts as silence: it can never start a turn, and
        // max_silence_ms still ends one.
        let voiced = self.vad.prob(&self.frame).unwrap_or(0.0) >= self.cfg.vad_threshold;

        match self.state {
            State::Idle => {
                if !voiced {
                    self.run_start = None;
                    self.audio.clear();
                    return;
                }
                let start = *self.run_start.get_or_insert(t_ns);
                self.push_audio();
                if end.saturating_sub(start) >= ms_to_ns(self.cfg.min_speech_ms) {
                    self.start_speech(start, end, events);
                }
            }
            State::Speech => {
                self.push_audio();
                if voiced {
                    self.last_voiced_end = end;
                } else if self.silence(end) >= ms_to_ns(self.cfg.pause_ms) {
                    self.pause(end, events);
                }
            }
            State::Pause => {
                self.push_audio();
                if voiced {
                    self.state = State::Speech;
                    self.last_voiced_end = end;
                    events.push(EarEvent::SpeechResume { t_ns });
                } else {
                    self.check_max_silence(end, events);
                }
            }
        }
    }

    fn start_speech(&mut self, start: u64, end: u64, events: &mut Vec<EarEvent>) {
        self.state = State::Speech;
        self.utterance += 1;
        self.run_start = None;
        self.last_voiced_end = end;
        self.last_prob = 0.0;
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
        let speech_end = self.last_voiced_end;
        self.tracer.mark_at(
            names::VAD_SPEECH_END,
            speech_end,
            Some(self.utterance),
            None,
            Value::Null,
        );
        events.push(EarEvent::SpeechPause { t_ns: speech_end });

        // A failed call means "not done": the max-silence end still applies.
        let prob = self
            .turn
            .end_prob(self.audio.make_contiguous())
            .unwrap_or(0.0);
        self.last_prob = prob;
        if prob >= self.cfg.turn_threshold {
            self.end_turn(end, prob, false, events);
        } else {
            self.check_max_silence(end, events);
        }
    }

    fn check_max_silence(&mut self, end: u64, events: &mut Vec<EarEvent>) {
        if self.silence(end) >= ms_to_ns(self.cfg.max_silence_ms) {
            self.end_turn(end, self.last_prob, true, events);
        }
    }

    fn end_turn(&mut self, t_ns: u64, prob: f32, forced: bool, events: &mut Vec<EarEvent>) {
        self.state = State::Idle;
        self.audio.clear();
        self.tracer.mark_at(
            names::TURN_END,
            t_ns,
            Some(self.utterance),
            None,
            json!({ "prob": prob, "forced": forced }),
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
        let excess = self.audio.len().saturating_sub(self.audio_cap);
        self.audio.drain(..excess);
    }
}
