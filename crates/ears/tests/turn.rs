//! The turn state machine and barge-in, driven by scripted fakes.
//!
//! Hermetic: `ScriptedVad` and `ScriptedTurn` stand in for Silero and Smart
//! Turn, scripted per 512-sample frame. No model files are needed.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

/// The state machine's mechanics, pinned apart from the tuned defaults: one
/// look at 200 ms of silence, complete at 0.5, no second looks.
fn classic() -> TurnConfig {
    TurnConfig {
        pause_ms: 200,
        turn_threshold: 0.5,
        recheck_threshold: 0.5,
        recheck_ms: 0,
        max_rechecks: 0,
        brief_pause_ms: 0,
        ..TurnConfig::default()
    }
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
    ears_with(vad, turn, classic()).0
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
    // The first look is at
    // 300 ms of silence, sure at 0.7, and one second look 96 ms later while
    // unsure (0.3..0.7).
    let cfg = TurnConfig::default();
    assert_eq!(cfg.vad_threshold, 0.5);
    assert_eq!(cfg.min_speech_ms, 250);
    assert_eq!(cfg.pause_ms, 300);
    assert_eq!(cfg.turn_threshold, 0.7);
    assert_eq!(cfg.recheck_threshold, 0.3);
    assert_eq!(cfg.recheck_ms, 96);
    assert_eq!(cfg.max_rechecks, 1);
    assert_eq!(cfg.brief_pause_ms, 900);
    assert_eq!(cfg.max_silence_ms, 1500);
    assert_eq!(cfg.max_turn_audio_s, 8.0);
}

#[test]
fn the_default_config_looks_again_when_unsure() {
    // On a full utterance, 0.5 gets another look at 416 ms of silence. Its
    // sure answer is then held to 900 ms.
    let (mut e, lens) = counted(
        script(&[voiced(64), silent(1)]),
        vec![0.5, 0.75],
        TurnConfig::default(),
    );
    let got = feed(&mut e, 0, 100);
    assert_eq!(
        got.last(),
        Some(&(
            92,
            EarEvent::TurnEnd {
                t_ns: t(93),
                prob: 0.75,
                forced: false
            }
        ))
    );
    assert_eq!(lens.lock().unwrap().len(), 2);
}

#[test]
fn the_default_second_look_adds_no_wait() {
    // The second look must decide before the hold runs out, with room for
    // Smart Turn's inference (p95 about 60 ms on this Mac), so an unsure
    // voice waits no longer than a sure one.
    let cfg = TurnConfig::default();
    let frame_ms = 32;
    let first = cfg.pause_ms.div_ceil(frame_ms) * frame_ms;
    let second = (first + cfg.recheck_ms).div_ceil(frame_ms) * frame_ms;
    assert!(
        second + 60 < cfg.brief_pause_ms,
        "second look at {second} ms of silence"
    );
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
    let (mut e, sink) = ears_with(script(&[voiced(20), silent(1)]), vec![0.9], classic());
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

    // The span is stamped when the decision was available: the audio time of
    // the deciding frame plus the turn model's inference time.
    let turn = find(names::TURN_END);
    assert_eq!(turn.start_ns, turn.end_ns);
    assert!(turn.start_ns >= t(27), "{turn:?}");
    assert_eq!(turn.utterance, Some(1));
    assert_eq!(turn.attrs["prob"], json!(0.9_f32));
    assert_eq!(turn.attrs["forced"], json!(false));
    assert_eq!(turn.attrs["audio_t_ns"], json!(t(27)));
    assert!(turn.attrs["infer_ms"].is_f64(), "{turn:?}");
    assert!(turn.attrs.get("model_error").is_none(), "{turn:?}");
    assert!(spans.iter().all(|s| s.run == "test"));
}

#[test]
fn forced_turn_end_is_traced_as_forced() {
    let (mut e, sink) = ears_with(script(&[voiced(20), silent(1)]), vec![0.1], classic());
    feed(&mut e, 0, 80);
    let turns: Vec<_> = sink
        .spans()
        .into_iter()
        .filter(|s| s.name == names::TURN_END)
        .collect();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].start_ns, t(67));
    assert_eq!(turns[0].attrs["prob"], json!(0.1_f32));
    assert_eq!(turns[0].attrs["forced"], json!(true));
    assert_eq!(turns[0].attrs["audio_t_ns"], json!(t(67)));
    assert_eq!(turns[0].attrs["infer_ms"], json!(0.0));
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
fn turn_model_sees_pre_speech_audio() {
    // 10 silent frames (5120 samples) come before the utterance. The turn
    // model gets the last 200 ms of them (3200 samples) ahead of the speech,
    // and the trailing pause is part of the utterance too.
    let (mut e, seen) = recording(script(&[silent(10), voiced(20), silent(1)]), classic());
    feed(&mut e, 0, 50);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let audio = &seen[0];
    // 3200 pre-speech samples, 20 voiced frames, 7 silent frames of pause.
    assert_eq!(audio.len(), 3_200 + 27 * FRAME);
    assert_eq!(
        audio[0],
        frame_value(3),
        "pre-speech starts 3200 samples back"
    );
    assert_eq!(audio[3_200 - 1], frame_value(9));
    assert_eq!(audio[3_200], frame_value(10), "then the first voiced frame");
    assert_eq!(audio[audio.len() - 1], frame_value(10 + 27 - 1));
}

#[test]
fn short_pre_speech_is_all_kept() {
    // Only 5 frames (2560 samples) of lead-in exist; all of them are used.
    let (mut e, seen) = recording(script(&[silent(5), voiced(20), silent(1)]), classic());
    feed(&mut e, 0, 40);
    let seen = seen.lock().unwrap();
    let audio = &seen[0];
    assert_eq!(audio.len(), 32 * FRAME);
    assert_eq!(audio[0], frame_value(0));
}

#[test]
fn blip_before_speech_is_pre_speech_audio() {
    // A 3-frame blip (too short to start speech), then silence, then speech.
    // The blip is within the 200 ms before the speech, so it is kept.
    let (mut e, seen) = recording(
        script(&[voiced(3), silent(2), voiced(20), silent(1)]),
        classic(),
    );
    feed(&mut e, 0, 50);
    let seen = seen.lock().unwrap();
    let audio = &seen[0];
    // 5 frames (2560 samples) of lead-in, 20 voiced, 7 pause.
    assert_eq!(audio.len(), 32 * FRAME);
    assert_eq!(audio[0], frame_value(0));
}

#[test]
fn turn_model_audio_is_capped_at_max_turn_audio_s() {
    let cfg = TurnConfig {
        max_turn_audio_s: 1.0,
        ..classic()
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
        classic(),
    );
    feed(&mut e, 0, 80);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    // 3200 samples of pre-speech (the last 200 ms of the 23 quiet frames
    // since the first turn ended), then 10 voiced and 7 pause frames. Nothing
    // of the first utterance is left.
    assert_eq!(seen[1].len(), 3_200 + 17 * FRAME);
    assert_eq!(seen[1][0], frame_value(43));
    assert_eq!(seen[1][3_200], frame_value(50));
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
        classic(),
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
        classic(),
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
        ..classic()
    };
    let (mut e, _) = ears_with(vec![0.6], vec![0.9], cfg);
    assert_eq!(events(&feed(&mut e, 0, 30)), vec![]);

    // Turn prob 0.6 completes at the default 0.5 but not at 0.7.
    let cfg = TurnConfig {
        turn_threshold: 0.7,
        ..classic()
    };
    let (mut e, _) = ears_with(script(&[voiced(20), silent(1)]), vec![0.6], cfg);
    let got = events(&feed(&mut e, 0, 40));
    assert!(
        !got.iter().any(|ev| matches!(ev, EarEvent::TurnEnd { .. })),
        "{got:?}"
    );
}

/// A VAD that fails on the frames flagged in `fail` (by call index) and
/// otherwise answers like `ScriptedVad`.
struct FlakyVad {
    inner: ScriptedVad,
    fail: Vec<bool>,
    calls: usize,
}

impl Vad for FlakyVad {
    fn prob(&mut self, frame: &[f32]) -> Result<f32, EarsError> {
        let i = self.calls;
        self.calls += 1;
        let p = self.inner.prob(frame)?;
        if self.fail.get(i).copied().unwrap_or(false) {
            return Err(EarsError::BadOutput("flaky".into()));
        }
        Ok(p)
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
}

#[test]
fn vad_errors_are_counted() {
    let mut e = Ears::new(
        Box::new(FailingVad),
        Box::new(ScriptedTurn::new(vec![0.9])),
        classic(),
        Tracer::noop(),
    );
    assert_eq!((e.vad_errors(), e.turn_errors()), (0, 0));
    feed(&mut e, 0, 40);
    assert_eq!(e.vad_errors(), 40);
    assert_eq!(e.turn_errors(), 0);
}

#[test]
fn vad_errors_count_every_failed_frame_across_streaks() {
    // Two streaks (frames 2-4 and 10-11) among healthy frames: 5 errors. The
    // healthy frames in between are scored normally, so the speech still
    // starts after 250 ms of voiced audio once the failures are over.
    let mut fail = vec![false; 60];
    for i in [2, 3, 4, 10, 11] {
        fail[i] = true;
    }
    let mut e = Ears::new(
        Box::new(FlakyVad {
            inner: ScriptedVad::new(script(&[silent(20), voiced(20), silent(1)])),
            fail,
            calls: 0,
        }),
        Box::new(ScriptedTurn::new(vec![0.9])),
        classic(),
        Tracer::noop(),
    );
    let got = events(&feed(&mut e, 0, 60));
    assert_eq!(e.vad_errors(), 5);
    assert_eq!(got[0], EarEvent::SpeechStart { t_ns: t(20) });
}

#[test]
fn turn_model_errors_are_counted_and_flagged_on_the_span() {
    let sink = Arc::new(MemorySink::new());
    let mut e = Ears::new(
        Box::new(ScriptedVad::new(script(&[voiced(20), silent(1)]))),
        Box::new(FailingTurn),
        classic(),
        Tracer::new("test", sink.clone()),
    );
    feed(&mut e, 0, 80);
    assert_eq!(e.turn_errors(), 1);
    assert_eq!(e.vad_errors(), 0);
    let turns: Vec<_> = sink
        .spans()
        .into_iter()
        .filter(|s| s.name == names::TURN_END)
        .collect();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].attrs["model_error"], json!(true), "{turns:?}");
    assert_eq!(turns[0].attrs["forced"], json!(true));
    assert_eq!(turns[0].attrs["prob"], json!(0.0));
}

/// A turn model that fails the first call and then answers 0.9.
struct FailOnce {
    failed: bool,
}

impl TurnModel for FailOnce {
    fn end_prob(&mut self, _audio: &[f32]) -> Result<f32, EarsError> {
        if self.failed {
            Ok(0.9)
        } else {
            self.failed = true;
            Err(EarsError::BadOutput("once".into()))
        }
    }
}

#[test]
fn model_error_flag_follows_the_deciding_call() {
    // The first pause fails, speech resumes, the second pause succeeds and
    // ends the turn: the error is counted, but the span is not flagged.
    let sink = Arc::new(MemorySink::new());
    let mut e = Ears::new(
        Box::new(ScriptedVad::new(script(&[
            voiced(20),
            silent(10),
            voiced(10),
            silent(1),
        ]))),
        Box::new(FailOnce { failed: false }),
        classic(),
        Tracer::new("test", sink.clone()),
    );
    feed(&mut e, 0, 80);
    assert_eq!(e.turn_errors(), 1);
    let turn = sink
        .spans()
        .into_iter()
        .find(|s| s.name == names::TURN_END)
        .expect("turn.end");
    assert_eq!(turn.attrs["forced"], json!(false));
    assert!(turn.attrs.get("model_error").is_none(), "{turn:?}");
}

/// A turn model that takes `delay` to answer.
struct SlowTurn {
    delay: Duration,
}

impl TurnModel for SlowTurn {
    fn end_prob(&mut self, _audio: &[f32]) -> Result<f32, EarsError> {
        std::thread::sleep(self.delay);
        Ok(0.9)
    }
}

#[test]
fn turn_end_span_includes_inference_time() {
    let sink = Arc::new(MemorySink::new());
    let mut e = Ears::new(
        Box::new(ScriptedVad::new(script(&[voiced(20), silent(1)]))),
        Box::new(SlowTurn {
            delay: Duration::from_millis(20),
        }),
        classic(),
        Tracer::new("test", sink.clone()),
    );
    let got = feed(&mut e, 0, 40);
    // The event stays on the audio clock, so it is deterministic.
    let EarEvent::TurnEnd { t_ns, .. } = got.last().unwrap().1 else {
        panic!("{got:?}");
    };
    assert_eq!(t_ns, t(27));

    let turn = sink
        .spans()
        .into_iter()
        .find(|s| s.name == names::TURN_END)
        .expect("turn.end");
    assert_eq!(turn.attrs["audio_t_ns"], json!(t_ns));
    assert!(
        turn.start_ns >= t_ns + 20_000_000,
        "span starts {} ns after audio time",
        turn.start_ns - t_ns
    );
    let infer_ms = turn.attrs["infer_ms"].as_f64().unwrap();
    assert!(infer_ms >= 20.0, "{infer_ms}");
    // The span start is the audio time plus the measured time, to the ns.
    assert_eq!(turn.start_ns, t_ns + (infer_ms * 1e6).round() as u64);
}

/// A VAD that counts `reset` calls through a shared counter.
struct CountingVad {
    inner: ScriptedVad,
    resets: Arc<AtomicUsize>,
}

impl Vad for CountingVad {
    fn prob(&mut self, frame: &[f32]) -> Result<f32, EarsError> {
        self.inner.prob(frame)
    }
    fn reset(&mut self) {
        self.resets.fetch_add(1, Ordering::SeqCst);
    }
}

fn counting(vad: Vec<f32>) -> (Ears, Arc<AtomicUsize>) {
    let resets = Arc::new(AtomicUsize::new(0));
    let ears = Ears::new(
        Box::new(CountingVad {
            inner: ScriptedVad::new(vad),
            resets: resets.clone(),
        }),
        Box::new(ScriptedTurn::new(vec![0.9])),
        classic(),
        Tracer::noop(),
    );
    (ears, resets)
}

#[test]
fn vad_resets_after_two_quiet_seconds() {
    // ears-models §3 (pipecat): reset after at least 2 s since the last
    // reset, while idle and the last 5 windows all scored < 0.1. 2 s is 62.5
    // frames, so the first reset is on the 63rd frame; then every 63 frames.
    let (mut e, resets) = counting(silent(1000));
    feed(&mut e, 0, 62);
    assert_eq!(resets.load(Ordering::SeqCst), 0);
    feed(&mut e, 62, 63);
    assert_eq!(resets.load(Ordering::SeqCst), 1);
    feed(&mut e, 63, 63 + 62);
    assert_eq!(resets.load(Ordering::SeqCst), 1);
    feed(&mut e, 63 + 62, 63 + 63);
    assert_eq!(resets.load(Ordering::SeqCst), 2);
}

#[test]
fn vad_is_not_reset_during_speech() {
    // 5 s of speech: no reset, and none in the pause that follows it.
    let (mut e, resets) = counting(script(&[voiced(150), silent(1)]));
    feed(&mut e, 0, 150);
    assert_eq!(resets.load(Ordering::SeqCst), 0);
    let got = events(&feed(&mut e, 150, 160));
    assert!(got.iter().any(|ev| matches!(ev, EarEvent::TurnEnd { .. })));
    assert_eq!(resets.load(Ordering::SeqCst), 0);
}

#[test]
fn vad_is_not_reset_while_scores_are_not_quiet() {
    // 0.2 is below the speech threshold but not below 0.1: not quiet.
    let (mut e, resets) = counting(vec![0.2]);
    feed(&mut e, 0, 200);
    assert_eq!(resets.load(Ordering::SeqCst), 0);
}

#[test]
fn vad_reset_waits_for_five_quiet_windows() {
    // 2 s passes in a stretch of 0.2 scores; the reset comes on the fifth
    // quiet window after it, not before.
    let (mut e, resets) = counting(script(&[vec![0.2; 70], silent(100)]));
    feed(&mut e, 0, 70 + 4);
    assert_eq!(resets.load(Ordering::SeqCst), 0);
    feed(&mut e, 70 + 4, 70 + 5);
    assert_eq!(resets.load(Ordering::SeqCst), 1);
}

#[test]
fn gap_between_chunks_does_not_join_voiced_runs() {
    // 5 voiced frames (160 ms), 1 s of lost audio, 5 more voiced frames.
    // Neither run reaches 250 ms; bridging the gap would make one run that
    // does.
    let mut e = ears(voiced(100), vec![0.9]);
    let first = e.push(&AudioChunk {
        t_ns: T0,
        samples: vec![100; 5 * FRAME],
    });
    assert_eq!(first, vec![]);
    let second = e.push(&AudioChunk {
        t_ns: T0 + 5 * FRAME_NS + 1_000_000_000,
        samples: vec![100; 5 * FRAME],
    });
    assert_eq!(second, vec![]);
    assert_eq!(e.utterance(), 0);
}

#[test]
fn gap_drops_a_partial_frame() {
    // A partial frame (300 samples) is waiting when a chunk arrives after a
    // 1 s hole. The partial frame is dropped rather than completed with
    // audio from after the hole, and the new chunk is timed from its own
    // t_ns.
    let mut e = ears(voiced(100), vec![0.9]);
    e.push(&AudioChunk {
        t_ns: T0,
        samples: vec![100; 300],
    });
    let later = T0 + 1_000_000_000;
    let got = e.push(&AudioChunk {
        t_ns: later,
        samples: vec![100; 8 * FRAME],
    });
    assert_eq!(got, vec![EarEvent::SpeechStart { t_ns: later }]);
}

#[test]
fn small_timestamp_jitter_is_not_a_gap() {
    // 80 ms of slack in the chunk time stamps is within the 100 ms allowance:
    // the two runs still join.
    let mut e = ears(voiced(100), vec![0.9]);
    e.push(&AudioChunk {
        t_ns: T0,
        samples: vec![100; 5 * FRAME],
    });
    let got = e.push(&AudioChunk {
        t_ns: T0 + 5 * FRAME_NS + 80_000_000,
        samples: vec![100; 5 * FRAME],
    });
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(matches!(got[0], EarEvent::SpeechStart { .. }));
}

#[test]
fn huge_max_turn_audio_s_does_not_allocate_or_grow_without_bound() {
    // 1e9 s of turn audio would abort on an eager allocation. The turn model
    // never looks further back than 8 s, so the buffer is capped there.
    let cfg = TurnConfig {
        max_turn_audio_s: 1e9,
        ..classic()
    };
    let (mut e, seen) = recording(script(&[voiced(400), silent(1)]), cfg);
    feed(&mut e, 0, 420);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].len(), 8 * 16_000);
    assert_eq!(seen[0][seen[0].len() - 1], frame_value(406));
}

#[test]
fn nan_and_negative_max_turn_audio_s_give_an_empty_buffer() {
    for bad in [f32::NAN, -1.0] {
        let cfg = TurnConfig {
            max_turn_audio_s: bad,
            ..classic()
        };
        let (mut e, seen) = recording(script(&[voiced(20), silent(1)]), cfg);
        feed(&mut e, 0, 40);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].is_empty());
    }
}

// ---------------------------------------------------------------- second looks

/// A config that ends on a sure look (>= 0.9), looks again after 160 ms more
/// silence when unsure (0.5..0.9), at most `rechecks` times.
fn second_look(rechecks: u32) -> TurnConfig {
    TurnConfig {
        turn_threshold: 0.9,
        recheck_threshold: 0.5,
        recheck_ms: 160,
        max_rechecks: rechecks,
        ..classic()
    }
}

/// A turn model that records how much audio each call saw and answers from a
/// script, sharing both with the test.
struct CountingTurn {
    inner: ScriptedTurn,
    lens: Arc<Mutex<Vec<usize>>>,
}

impl TurnModel for CountingTurn {
    fn end_prob(&mut self, audio: &[f32]) -> Result<f32, EarsError> {
        self.lens.lock().unwrap().push(audio.len());
        self.inner.end_prob(audio)
    }
}

fn counted(vad: Vec<f32>, turn: Vec<f32>, cfg: TurnConfig) -> (Ears, Arc<Mutex<Vec<usize>>>) {
    let lens = Arc::new(Mutex::new(vec![]));
    let e = Ears::new(
        Box::new(ScriptedVad::new(vad)),
        Box::new(CountingTurn {
            inner: ScriptedTurn::new(turn),
            lens: lens.clone(),
        }),
        cfg,
        Tracer::noop(),
    );
    (e, lens)
}

#[test]
fn unsure_look_is_checked_again_after_more_silence() {
    // First look (224 ms of silence, frame 26): 0.7 is unsure. The second look
    // comes once the silence reaches 200 + 160 = 360 ms: frame 31 ends at
    // t(32), 384 ms after the last voiced frame. 0.95 is sure.
    let (mut e, lens) = counted(
        script(&[voiced(20), silent(1)]),
        vec![0.7, 0.95],
        second_look(1),
    );
    let got = feed(&mut e, 0, 80);
    assert_eq!(
        got,
        vec![
            (7, EarEvent::SpeechStart { t_ns: t(0) }),
            (26, EarEvent::SpeechPause { t_ns: t(20) }),
            (
                31,
                EarEvent::TurnEnd {
                    t_ns: t(32),
                    prob: 0.95,
                    forced: false
                }
            ),
        ]
    );
    // The second look sees the extra silence too: 5 more frames.
    let lens = lens.lock().unwrap().clone();
    assert_eq!(lens.len(), 2);
    assert_eq!(lens[1] - lens[0], 5 * FRAME);
}

#[test]
fn a_sure_first_look_still_ends_at_once() {
    let (mut e, lens) = counted(script(&[voiced(20), silent(1)]), vec![0.95], second_look(1));
    let got = feed(&mut e, 0, 80);
    assert_eq!(
        got.last(),
        Some(&(
            26,
            EarEvent::TurnEnd {
                t_ns: t(27),
                prob: 0.95,
                forced: false
            }
        ))
    );
    assert_eq!(lens.lock().unwrap().len(), 1);
}

#[test]
fn an_unsure_look_below_the_sure_threshold_does_not_end_the_turn() {
    // 0.7 would end the turn at the old 0.5 threshold; here it is only unsure,
    // and the second look (0.6) is unsure too, with no looks left: forced end.
    let (mut e, lens) = counted(
        script(&[voiced(20), silent(1)]),
        vec![0.7, 0.6],
        second_look(1),
    );
    let got = feed(&mut e, 0, 80);
    assert_eq!(
        events(&got),
        vec![
            EarEvent::SpeechStart { t_ns: t(0) },
            EarEvent::SpeechPause { t_ns: t(20) },
            EarEvent::TurnEnd {
                t_ns: t(67),
                prob: 0.6,
                forced: true
            },
        ]
    );
    assert_eq!(lens.lock().unwrap().len(), 2);
}

#[test]
fn a_low_look_is_not_checked_again() {
    // 0.3 is below the unsure band: no second look, the forced end decides.
    let (mut e, lens) = counted(
        script(&[voiced(20), silent(1)]),
        vec![0.3, 0.95],
        second_look(3),
    );
    let got = feed(&mut e, 0, 80);
    assert_eq!(
        got.last().map(|(_, ev)| ev.clone()),
        Some(EarEvent::TurnEnd {
            t_ns: t(67),
            prob: 0.3,
            forced: true
        })
    );
    assert_eq!(lens.lock().unwrap().len(), 1);
}

#[test]
fn looks_repeat_while_unsure_up_to_the_limit() {
    // Unsure, unsure, then sure on the second recheck: 360 ms and 520 ms of
    // silence, frames 31 and 36.
    let (mut e, lens) = counted(
        script(&[voiced(20), silent(1)]),
        vec![0.7, 0.8, 0.95],
        second_look(2),
    );
    let got = feed(&mut e, 0, 80);
    assert_eq!(
        got.last(),
        Some(&(
            36,
            EarEvent::TurnEnd {
                t_ns: t(37),
                prob: 0.95,
                forced: false
            }
        ))
    );
    assert_eq!(lens.lock().unwrap().len(), 3);
}

#[test]
fn speech_before_the_second_look_cancels_it() {
    // Voice comes back 3 frames after the pause, before the second look is due.
    let (mut e, lens) = counted(
        script(&[voiced(20), silent(9), voiced(10), silent(1)]),
        vec![0.7, 0.2],
        second_look(1),
    );
    let got = feed(&mut e, 0, 60);
    assert_eq!(
        events(&got)[..3],
        [
            EarEvent::SpeechStart { t_ns: t(0) },
            EarEvent::SpeechPause { t_ns: t(20) },
            EarEvent::SpeechResume { t_ns: t(29) },
        ]
    );
    // One look at the first pause, one at the second (which is 0.2: no recheck).
    assert_eq!(lens.lock().unwrap().len(), 2);
    assert!(
        !got.iter()
            .any(|(_, ev)| matches!(ev, EarEvent::TurnEnd { forced: false, .. })),
        "{got:?}"
    );
}

#[test]
fn the_recheck_budget_is_per_pause() {
    // Unsure at both pauses, sure on the second pause's recheck.
    let (mut e, lens) = counted(
        script(&[voiced(20), silent(12), voiced(10), silent(1)]),
        vec![0.7, 0.6, 0.7, 0.95],
        second_look(1),
    );
    let got = feed(&mut e, 0, 80);
    // first pause: looks at frames 26 and 31, resumes at 32; second pause:
    // last voiced end t(42), looks at frames 48 and 53
    assert_eq!(
        got.last(),
        Some(&(
            53,
            EarEvent::TurnEnd {
                t_ns: t(54),
                prob: 0.95,
                forced: false
            }
        ))
    );
    assert_eq!(lens.lock().unwrap().len(), 4);
}

#[test]
fn the_looks_are_traced() {
    let (mut e, sink) = ears_with(
        script(&[voiced(20), silent(1)]),
        vec![0.7, 0.95],
        second_look(1),
    );
    feed(&mut e, 0, 80);
    let spans = sink.spans();
    let end = spans
        .iter()
        .find(|s| s.name == names::VAD_SPEECH_END)
        .expect("vad.speech_end");
    // The first look's answer and how much silence it saw.
    assert_eq!(end.attrs["prob"], json!(0.7_f32));
    assert_eq!(end.attrs["silence_ms"], json!(224));
    let turn = spans
        .iter()
        .find(|s| s.name == names::TURN_END)
        .expect("turn.end");
    // Every look of the deciding pause: [silence_ms, prob].
    assert_eq!(
        turn.attrs["looks"],
        json!([[224, 0.7_f32], [384, 0.95_f32]])
    );
    assert_eq!(turn.attrs["silence_ms"], json!(384));
}

#[test]
fn a_forced_end_traces_its_looks_and_silence() {
    let (mut e, sink) = ears_with(script(&[voiced(20), silent(1)]), vec![0.1], classic());
    feed(&mut e, 0, 80);
    let turn = sink
        .spans()
        .into_iter()
        .find(|s| s.name == names::TURN_END)
        .expect("turn.end");
    assert_eq!(turn.attrs["looks"], json!([[224, 0.1_f32]]));
    assert_eq!(turn.attrs["silence_ms"], json!(1504));
}

#[test]
fn a_brief_opening_can_resume_even_after_a_confident_first_look() {
    // "Could you ... [the rest of the request]". Some voices have a falling
    // contour on the opening words despite the speaker still holding the floor.
    let vad = script(&[voiced(24), silent(25), voiced(40), silent(1)]);
    let (mut e, lens) = counted(vad, vec![0.98, 0.93], TurnConfig::default());
    let heard = events(&feed(&mut e, 0, 140));
    assert_eq!(
        heard,
        [
            EarEvent::SpeechStart { t_ns: t(0) },
            EarEvent::SpeechPause { t_ns: t(24) },
            EarEvent::SpeechResume { t_ns: t(49) },
            EarEvent::SpeechPause { t_ns: t(89) },
            EarEvent::TurnEnd {
                t_ns: t(118),
                prob: 0.93,
                forced: false
            },
        ]
    );
    // Keep one turn, but let the model judge the cadence of the latest
    // phrase, including 200 ms of pre-speech context.
    assert_eq!(*lens.lock().unwrap(), [34 * FRAME, 3200 + 50 * FRAME]);
}

/// Breaks if a long request is cut in two at a pause to think: the turn model
/// is just as sure there as at the real end.
#[test]
fn a_pause_to_think_late_in_a_long_request_does_not_end_it() {
    let vad = script(&[voiced(100), silent(25), voiced(100), silent(1)]);
    for busy in [false, true] {
        let (mut e, _) = ears_with(vad.clone(), vec![0.98], TurnConfig::default());
        e.set_busy(busy);
        let heard = events(&feed(&mut e, 0, 260));
        let ends: Vec<_> = heard
            .iter()
            .filter(|e| matches!(e, EarEvent::TurnEnd { .. }))
            .collect();
        assert_eq!(
            ends,
            [&EarEvent::TurnEnd {
                t_ns: t(225 + 29),
                prob: 0.98,
                forced: false
            }],
            "busy: {busy}"
        );
    }
}

#[test]
fn brief_opening_grace_expires_without_a_second_model_call() {
    let (mut e, lens) = counted(
        script(&[voiced(22), silent(1)]),
        vec![0.96],
        TurnConfig::default(),
    );
    let heard = feed(&mut e, 0, 80);
    assert!(matches!(heard.last(), Some((_, EarEvent::TurnEnd {
        t_ns, forced: false, ..
    })) if *t_ns > t(22 + 20) && *t_ns <= t(22 + 29)));
    assert_eq!(lens.lock().unwrap().len(), 1);
}

#[test]
fn a_barge_in_is_heard_at_once_and_a_mic_release_is_never_held() {
    let (mut e, _) = ears_with(
        script(&[voiced(22), silent(1)]),
        vec![0.96],
        TurnConfig::default(),
    );
    e.set_busy(true);
    let first = events(&feed(&mut e, 0, 8));
    assert!(first.contains(&EarEvent::BargeIn { t_ns: t(0) }));
    e.set_busy(false);
    assert!(events(&feed(&mut e, 8, 51)).contains(&EarEvent::TurnEnd {
        t_ns: t(51),
        prob: 0.96,
        forced: false,
    }));

    let (mut e, _) = ears_with(
        script(&[voiced(22), silent(1)]),
        vec![0.96],
        TurnConfig::default(),
    );
    feed(&mut e, 0, 33);
    assert_eq!(
        e.end_of_audio(),
        [EarEvent::TurnEnd {
            t_ns: t(33),
            prob: 0.96,
            forced: false,
        }]
    );
    assert!(e.end_of_audio().is_empty());
}

#[test]
fn an_old_or_revised_partial_never_releases_a_brief_opening() {
    use wingsuit_ears::turn::OpeningCue;
    for (vad_id, time, replacement, expect) in [
        (1, t(28), None, true),
        (0, t(28), None, false),
        (1, t(16), None, false),
        (1, t(28), Some((t(31), "Open music and")), false),
        (1, t(28), Some((t(27), "Open music and")), true),
    ] {
        let (mut e, _) = ears_with(
            script(&[voiced(22), silent(1)]),
            vec![0.96],
            TurnConfig::default(),
        );
        feed(&mut e, 0, 28);
        e.cue(vad_id, time, OpeningCue::from_partial("Open music"));
        let mut events = feed(&mut e, 28, 33);
        if let Some((ns, text)) = replacement {
            e.cue(1, ns, OpeningCue::from_partial(text));
        }
        events.extend(feed(&mut e, 33, 37));
        assert_eq!(
            events
                .iter()
                .any(|(_, e)| matches!(e, EarEvent::TurnEnd { .. })),
            expect,
            "{vad_id} {time} {replacement:?}"
        );
    }
}

#[test]
fn a_cue_never_overrides_an_incomplete_acoustic_decision() {
    use wingsuit_ears::turn::OpeningCue;
    let (mut e, _) = ears_with(
        script(&[voiced(22), silent(1)]),
        vec![0.02],
        TurnConfig::default(),
    );
    feed(&mut e, 0, 28);
    e.cue(1, t(28), OpeningCue::from_partial("Stop"));
    let heard = events(&feed(&mut e, 28, 80));
    assert!(matches!(
        heard.last(),
        Some(EarEvent::TurnEnd { forced: true, .. })
    ));
}

#[test]
fn a_barely_complete_score_cannot_use_a_provisional_command_to_cut_in() {
    use wingsuit_ears::turn::OpeningCue;
    for (words, completes) in [("Play a song", false), ("Stop", true)] {
        let (mut e, _) = ears_with(
            script(&[voiced(22), silent(1)]),
            vec![0.75],
            TurnConfig::default(),
        );
        feed(&mut e, 0, 28);
        e.cue(1, t(28), OpeningCue::from_partial(words));
        let heard = events(&feed(&mut e, 28, 37));
        assert_eq!(
            heard.iter().any(|e| matches!(e, EarEvent::TurnEnd { .. })),
            completes
        );
    }
}
