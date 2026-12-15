//! The turn state machine and barge-in, driven by scripted fakes.
//!
//! Hermetic: `ScriptedVad` and `ScriptedTurn` stand in for Silero and Smart
//! Turn, scripted per 512-sample frame. No model files are needed.

use std::sync::{Arc, Mutex};

use serde_json::json;
use wingsuit_ears::turn::{EarEvent, Ears, TurnConfig};
use wingsuit_ears::{EarsError, ScriptedTurn, ScriptedVad, TurnModel, Vad};
use wingsuit_proto::frame::AudioChunk;
use wingsuit_trace::{MemorySink, Tracer, names};

/// Samples per frame (32 ms at 16 kHz).
const FRAME: usize = 512;
/// One sample at 16 kHz.
const SAMPLE_NS: u64 = 62_500;
/// One frame.
const FRAME_NS: u64 = FRAME as u64 * SAMPLE_NS;
/// An arbitrary `CLOCK_UPTIME_RAW` time for the first frame.
const T0: u64 = 7_000_000_000_000;

const VOICE: f32 = 0.9;
const QUIET: f32 = 0.02;

/// `n` voiced frames.
fn voiced(n: usize) -> Vec<f32> {
    vec![VOICE; n]
}

/// `n` unvoiced frames.
fn silent(n: usize) -> Vec<f32> {
    vec![QUIET; n]
}

fn script(parts: &[Vec<f32>]) -> Vec<f32> {
    parts.concat()
}

/// Start time of frame `i` when frames are contiguous from `T0`.
fn t(i: usize) -> u64 {
    T0 + i as u64 * FRAME_NS
}

fn ears_with(vad: Vec<f32>, turn: Vec<f32>, cfg: TurnConfig) -> (Ears, Arc<MemorySink>) {
    let sink = Arc::new(MemorySink::new());
    let tracer = Tracer::new("test", sink.clone());
    let ears = Ears::new(
        Box::new(ScriptedVad::new(vad)),
        Box::new(ScriptedTurn::new(turn)),
        cfg,
        tracer,
    );
    (ears, sink)
}

fn ears(vad: Vec<f32>, turn: Vec<f32>) -> Ears {
    ears_with(vad, turn, TurnConfig::default()).0
}

/// A 512-sample chunk for frame `i`, every sample set to `i + 1` so tests can
/// tell which frames reached the turn model.
fn frame_chunk(i: usize) -> AudioChunk {
    AudioChunk {
        t_ns: t(i),
        samples: vec![(i + 1) as i16; FRAME],
    }
}

/// Pushes frames `from..to`, one chunk each, and returns every event with the
/// index of the frame whose push produced it.
fn feed(ears: &mut Ears, from: usize, to: usize) -> Vec<(usize, EarEvent)> {
    let mut out = vec![];
    for i in from..to {
        for e in ears.push(&frame_chunk(i)) {
            out.push((i, e));
        }
    }
    out
}

fn events(tagged: &[(usize, EarEvent)]) -> Vec<EarEvent> {
    tagged.iter().map(|(_, e)| e.clone()).collect()
}

#[test]
fn turn_config_defaults() {
    let cfg = TurnConfig::default();
    assert_eq!(cfg.vad_threshold, 0.5);
    assert_eq!(cfg.min_speech_ms, 250);
    assert_eq!(cfg.pause_ms, 200);
    assert_eq!(cfg.turn_threshold, 0.5);
    assert_eq!(cfg.max_silence_ms, 1500);
    assert_eq!(cfg.max_turn_audio_s, 8.0);
}

#[test]
fn ears_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<Ears>();
}

#[test]
fn short_blip_ignored() {
    // 5 voiced frames = 160 ms < 250 ms.
    let mut e = ears(script(&[voiced(5), silent(1)]), vec![0.9]);
    let got = feed(&mut e, 0, 60);
    assert_eq!(events(&got), vec![]);
    assert_eq!(e.utterance(), 0);
}

#[test]
fn speech_start_needs_min_speech_ms() {
    // 7 frames = 224 ms is not enough; the 8th (256 ms) starts speech, stamped
    // with the first voiced frame.
    let mut e = ears(script(&[silent(3), voiced(30)]), vec![0.9]);
    let got = feed(&mut e, 0, 3 + 7);
    assert_eq!(events(&got), vec![]);
    let got = feed(&mut e, 3 + 7, 3 + 8);
    assert_eq!(got, vec![(10, EarEvent::SpeechStart { t_ns: t(3) })]);
}

#[test]
fn speech_then_complete_turn() {
    let mut e = ears(script(&[voiced(20), silent(1)]), vec![0.9]);
    let got = feed(&mut e, 0, 60);

    let last_voiced_end = t(20);
    assert_eq!(
        got,
        vec![
            (7, EarEvent::SpeechStart { t_ns: t(0) }),
            (
                26,
                EarEvent::SpeechPause {
                    t_ns: last_voiced_end
                }
            ),
            (
                26,
                EarEvent::TurnEnd {
                    t_ns: t(27),
                    prob: 0.9,
                    forced: false
                }
            ),
        ]
    );
    // The pause (and the end) land on the 7th silent frame: 224 ms >= 200 ms.
    let EarEvent::TurnEnd { t_ns, .. } = got[2].1 else {
        unreachable!()
    };
    assert!(t_ns - last_voiced_end <= 7 * FRAME_NS);
}

#[test]
fn thinking_pause_continues() {
    // 600 ms of silence is 19 frames (608 ms); the turn model says "not done".
    let mut e = ears(script(&[voiced(20), silent(19), voiced(1)]), vec![0.1]);
    let got = feed(&mut e, 0, 120);
    assert_eq!(
        events(&got),
        vec![
            EarEvent::SpeechStart { t_ns: t(0) },
            EarEvent::SpeechPause { t_ns: t(20) },
            EarEvent::SpeechResume { t_ns: t(39) },
        ]
    );
}

#[test]
fn resumed_speech_can_pause_and_end_again() {
    // First pause: "not done". Voice resumes, pauses again: "done".
    let mut e = ears(
        script(&[voiced(20), silent(10), voiced(10), silent(1)]),
        vec![0.1, 0.8],
    );
    let got = feed(&mut e, 0, 80);
    assert_eq!(
        events(&got),
        vec![
            EarEvent::SpeechStart { t_ns: t(0) },
            EarEvent::SpeechPause { t_ns: t(20) },
            EarEvent::SpeechResume { t_ns: t(30) },
            EarEvent::SpeechPause { t_ns: t(40) },
            EarEvent::TurnEnd {
                t_ns: t(47),
                prob: 0.8,
                forced: false
            },
        ]
    );
}

#[test]
fn forced_end_after_max_silence() {
    // 1.6 s of silence = 50 frames; 1500 ms is reached on the 47th (1504 ms).
    let mut e = ears(script(&[voiced(20), silent(1)]), vec![0.1]);
    let got = feed(&mut e, 0, 20 + 50);
    assert_eq!(
        events(&got),
        vec![
            EarEvent::SpeechStart { t_ns: t(0) },
            EarEvent::SpeechPause { t_ns: t(20) },
            EarEvent::TurnEnd {
                t_ns: t(20 + 47),
                prob: 0.1,
                forced: true
            },
        ]
    );
    assert_eq!(got[2].0, 20 + 46);
}

#[test]
fn turn_end_returns_to_idle() {
    // After the end, silence stays quiet and new speech is a new utterance.
    let mut e = ears(
        script(&[voiced(20), silent(30), voiced(20), silent(1)]),
        vec![0.9],
    );
    let got = feed(&mut e, 0, 100);
    assert_eq!(
        events(&got),
        vec![
            EarEvent::SpeechStart { t_ns: t(0) },
            EarEvent::SpeechPause { t_ns: t(20) },
            EarEvent::TurnEnd {
                t_ns: t(27),
                prob: 0.9,
                forced: false
            },
            EarEvent::SpeechStart { t_ns: t(50) },
            EarEvent::SpeechPause { t_ns: t(70) },
            EarEvent::TurnEnd {
                t_ns: t(77),
                prob: 0.9,
                forced: false
            },
        ]
    );
}

#[test]
fn barge_in_when_busy() {
    let mut e = ears(
        script(&[voiced(20), silent(30), voiced(20), silent(1)]),
        vec![0.9],
    );
    e.set_busy(true);
    let first = feed(&mut e, 0, 50);
    assert_eq!(
        first[..2],
        [
            (7, EarEvent::SpeechStart { t_ns: t(0) }),
            (7, EarEvent::BargeIn { t_ns: t(0) }),
        ]
    );

    // Not busy any more: speech is just speech.
    e.set_busy(false);
    let second = feed(&mut e, 50, 100);
    assert!(
        !second
            .iter()
            .any(|(_, ev)| matches!(ev, EarEvent::BargeIn { .. })),
        "{second:?}"
    );
    assert_eq!(second[0], (57, EarEvent::SpeechStart { t_ns: t(50) }));
}

#[test]
fn no_barge_in_on_resume() {
    // Busy only matters when a new utterance starts from idle.
    let mut e = ears(script(&[voiced(20), silent(10), voiced(1)]), vec![0.1]);
    feed(&mut e, 0, 25);
    e.set_busy(true);
    let got = feed(&mut e, 25, 40);
    assert_eq!(
        events(&got),
        vec![
            EarEvent::SpeechPause { t_ns: t(20) },
            EarEvent::SpeechResume { t_ns: t(30) },
        ]
    );
}

#[test]
fn utterance_increments() {
    let mut e = ears(
        script(&[
            voiced(20),
            silent(10), // pause, turn says "not done"
            voiced(10), // resume: same utterance
            silent(10), // pause, turn says "done"
            voiced(20), // a new utterance
            silent(1),
        ]),
        vec![0.1, 0.9],
    );
    assert_eq!(e.utterance(), 0);
    feed(&mut e, 0, 8);
    assert_eq!(e.utterance(), 1);
    feed(&mut e, 8, 50);
    assert_eq!(e.utterance(), 1, "a resume is not a new utterance");
    feed(&mut e, 50, 57);
    assert_eq!(e.utterance(), 1, "not yet 250 ms of speech");
    feed(&mut e, 57, 58);
    assert_eq!(e.utterance(), 2);
}

#[test]
fn traces_speech_end_and_turn_end() {
    let (mut e, sink) = ears_with(
        script(&[voiced(20), silent(1)]),
        vec![0.9],
        TurnConfig::default(),
    );
    feed(&mut e, 0, 40);

    let spans = sink.spans();
    let find = |name: &str| {
        let found: Vec<_> = spans.iter().filter(|s| s.name == name).collect();
        assert_eq!(found.len(), 1, "{name}: {spans:?}");
        found[0].clone()
    };

    let start = find(names::VAD_SPEECH_START);
    assert_eq!((start.start_ns, start.end_ns), (t(0), t(0)));
    assert_eq!(start.utterance, Some(1));

    let end = find(names::VAD_SPEECH_END);
    assert_eq!((end.start_ns, end.end_ns), (t(20), t(20)));
    assert_eq!(end.utterance, Some(1));

    let turn = find(names::TURN_END);
    assert_eq!((turn.start_ns, turn.end_ns), (t(27), t(27)));
    assert_eq!(turn.utterance, Some(1));
    assert_eq!(turn.attrs, json!({ "prob": 0.9_f32, "forced": false }));
    assert!(spans.iter().all(|s| s.run == "test"));
}

#[test]
fn forced_turn_end_is_traced_as_forced() {
    let (mut e, sink) = ears_with(
        script(&[voiced(20), silent(1)]),
        vec![0.1],
        TurnConfig::default(),
    );
    feed(&mut e, 0, 80);
    let turns: Vec<_> = sink
        .spans()
        .into_iter()
        .filter(|s| s.name == names::TURN_END)
        .collect();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].start_ns, t(67));
    assert_eq!(turns[0].attrs, json!({ "prob": 0.1_f32, "forced": true }));
}

#[test]
fn chunks_of_any_length_are_framed_at_512() {
    // The same audio as `speech_then_complete_turn`, pushed in 700-sample
    // chunks. ScriptedVad rejects anything but 512 samples, so a bad split
    // would show up as silence and no events.
    let mut e = ears(script(&[voiced(20), silent(1)]), vec![0.9]);
    let total = 40 * FRAME;
    let mut got = vec![];
    let mut off = 0;
    while off < total {
        let n = 700.min(total - off);
        let chunk = AudioChunk {
            t_ns: T0 + off as u64 * SAMPLE_NS,
            samples: vec![100; n],
        };
        got.extend(e.push(&chunk));
        off += n;
    }
    assert_eq!(
        got,
        vec![
            EarEvent::SpeechStart { t_ns: t(0) },
            EarEvent::SpeechPause { t_ns: t(20) },
            EarEvent::TurnEnd {
                t_ns: t(27),
                prob: 0.9,
                forced: false
            },
        ]
    );
}

#[test]
fn tiny_and_empty_chunks_accumulate() {
    let mut e = ears(script(&[voiced(20), silent(1)]), vec![0.9]);
    let mut got = vec![];
    got.extend(e.push(&AudioChunk {
        t_ns: T0,
        samples: vec![],
    }));
    // 100-sample chunks: frame k starts at sample 512·k.
    for c in 0..(10 * FRAME / 100) {
        got.extend(e.push(&AudioChunk {
            t_ns: T0 + (c * 100) as u64 * SAMPLE_NS,
            samples: vec![100; 100],
        }));
    }
    assert_eq!(got, vec![EarEvent::SpeechStart { t_ns: t(0) }]);
}

#[test]
fn frame_time_comes_from_chunk_t_ns() {
    // A gap between chunks (dropped audio): frames in the second chunk are
    // timed from its own t_ns, not from the first chunk's timeline.
    let mut e = ears(script(&[silent(3), voiced(30)]), vec![0.9]);
    let first = e.push(&AudioChunk {
        t_ns: T0,
        samples: vec![0; 3 * FRAME],
    });
    assert_eq!(first, vec![]);
    let later = T0 + 5_000_000_000;
    let second = e.push(&AudioChunk {
        t_ns: later,
        samples: vec![100; 10 * FRAME],
    });
    assert_eq!(second, vec![EarEvent::SpeechStart { t_ns: later }]);
}

/// A turn model that records the audio it was given.
struct RecordingTurn {
    prob: f32,
    seen: Arc<Mutex<Vec<Vec<f32>>>>,
}

impl TurnModel for RecordingTurn {
    fn end_prob(&mut self, audio: &[f32]) -> Result<f32, EarsError> {
        self.seen.lock().unwrap().push(audio.to_vec());
        Ok(self.prob)
    }
}

fn recording(vad: Vec<f32>, cfg: TurnConfig) -> (Ears, Arc<Mutex<Vec<Vec<f32>>>>) {
    let seen = Arc::new(Mutex::new(vec![]));
    let ears = Ears::new(
        Box::new(ScriptedVad::new(vad)),
        Box::new(RecordingTurn {
            prob: 0.9,
            seen: seen.clone(),
        }),
        cfg,
        Tracer::noop(),
    );
    (ears, seen)
}

/// The f32 value `frame_chunk(i)` carries.
fn frame_value(i: usize) -> f32 {
    (i + 1) as f32 / 32768.0
}

#[test]
fn turn_model_sees_this_utterance_audio() {
    // Silence before the utterance is not part of it; the trailing pause is.
    let (mut e, seen) = recording(
        script(&[silent(5), voiced(20), silent(1)]),
        TurnConfig::default(),
    );
    feed(&mut e, 0, 40);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let audio = &seen[0];
    // 20 voiced frames plus the 7 silent frames that made the pause.
    assert_eq!(audio.len(), 27 * FRAME);
    assert_eq!(audio[0], frame_value(5));
    assert_eq!(audio[audio.len() - 1], frame_value(5 + 27 - 1));
}

#[test]
fn turn_model_audio_is_capped_at_max_turn_audio_s() {
    let cfg = TurnConfig {
        max_turn_audio_s: 1.0,
        ..TurnConfig::default()
    };
    // 3.2 s of speech, then a pause.
    let (mut e, seen) = recording(script(&[voiced(100), silent(1)]), cfg);
    feed(&mut e, 0, 120);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let audio = &seen[0];
    assert_eq!(audio.len(), 16_000);
    // The last 16 000 samples end with the 7th silent frame (frame 106).
    assert_eq!(audio[audio.len() - 1], frame_value(106));
    assert_eq!(audio[audio.len() - FRAME], frame_value(106));
    assert_eq!(audio[0], frame_value(107 - 32));
}

#[test]
fn next_utterance_starts_with_fresh_audio() {
    let (mut e, seen) = recording(
        script(&[voiced(20), silent(30), voiced(10), silent(1)]),
        TurnConfig::default(),
    );
    feed(&mut e, 0, 80);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].len(), 17 * FRAME);
    assert_eq!(seen[1][0], frame_value(50));
}

/// A VAD whose model call always fails.
struct FailingVad;

impl Vad for FailingVad {
    fn prob(&mut self, _frame: &[f32]) -> Result<f32, EarsError> {
        Err(EarsError::BadOutput("boom".into()))
    }
    fn reset(&mut self) {}
}

/// A turn model whose call always fails.
struct FailingTurn;

impl TurnModel for FailingTurn {
    fn end_prob(&mut self, _audio: &[f32]) -> Result<f32, EarsError> {
        Err(EarsError::BadOutput("boom".into()))
    }
}

#[test]
fn vad_error_counts_as_silence() {
    let mut e = Ears::new(
        Box::new(FailingVad),
        Box::new(ScriptedTurn::new(vec![0.9])),
        TurnConfig::default(),
        Tracer::noop(),
    );
    assert_eq!(events(&feed(&mut e, 0, 40)), vec![]);
}

#[test]
fn turn_model_error_waits_for_max_silence() {
    // No unforced end on a failed call; the max-silence end still fires.
    let mut e = Ears::new(
        Box::new(ScriptedVad::new(script(&[voiced(20), silent(1)]))),
        Box::new(FailingTurn),
        TurnConfig::default(),
        Tracer::noop(),
    );
    assert_eq!(
        events(&feed(&mut e, 0, 80)),
        vec![
            EarEvent::SpeechStart { t_ns: t(0) },
            EarEvent::SpeechPause { t_ns: t(20) },
            EarEvent::TurnEnd {
                t_ns: t(67),
                prob: 0.0,
                forced: true
            },
        ]
    );
}

#[test]
fn custom_thresholds_are_honored() {
    // A VAD at 0.6 is speech at the default 0.5 but not at 0.7.
    let cfg = TurnConfig {
        vad_threshold: 0.7,
        ..TurnConfig::default()
    };
    let (mut e, _) = ears_with(vec![0.6], vec![0.9], cfg);
    assert_eq!(events(&feed(&mut e, 0, 30)), vec![]);

    // Turn prob 0.6 completes at the default 0.5 but not at 0.7.
    let cfg = TurnConfig {
        turn_threshold: 0.7,
        ..TurnConfig::default()
    };
    let (mut e, _) = ears_with(script(&[voiced(20), silent(1)]), vec![0.6], cfg);
    let got = events(&feed(&mut e, 0, 40));
    assert!(
        !got.iter().any(|ev| matches!(ev, EarEvent::TurnEnd { .. })),
        "{got:?}"
    );
}
