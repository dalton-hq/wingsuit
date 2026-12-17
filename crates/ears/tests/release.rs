//! The end of the audio ends the open turn: the shell's mic closed (the talk key was let go,
//! or a hands-free session ended) and nothing more will come (`ptt-release-brief.md`).
//!
//! Hermetic: `ScriptedVad` stands in for Silero, scripted per 512-sample frame, and a
//! counting turn model for Smart Turn. No model files are needed.

use std::sync::{Arc, Mutex};

use wingsuit_ears::turn::{EarEvent, Ears, TurnConfig};
use wingsuit_ears::{EarsError, ScriptedVad, TurnModel};
use wingsuit_proto::frame::AudioChunk;
use wingsuit_trace::{MemorySink, Tracer, names};

const FRAME: usize = 512;
const FRAME_NS: u64 = 32_000_000;
const T0: u64 = 7_000_000_000_000;
const VOICE: f32 = 0.9;
const QUIET: f32 = 0.02;

fn t(i: usize) -> u64 {
    T0 + i as u64 * FRAME_NS
}

/// A turn model that answers from a script (the last answer sticks) and counts its calls.
struct Counted {
    script: Vec<f32>,
    calls: Arc<Mutex<usize>>,
}

impl TurnModel for Counted {
    fn end_prob(&mut self, _audio: &[f32]) -> Result<f32, EarsError> {
        let mut calls = self.calls.lock().unwrap();
        let p = self
            .script
            .get(*calls)
            .or(self.script.last())
            .copied()
            .unwrap_or(0.0);
        *calls += 1;
        Ok(p)
    }
}

struct Rig {
    ears: Ears,
    looks: Arc<Mutex<usize>>,
    sink: Arc<MemorySink>,
}

fn rig(vad: Vec<f32>, turn: Vec<f32>, cfg: TurnConfig) -> Rig {
    let sink = Arc::new(MemorySink::new());
    let looks = Arc::new(Mutex::new(0));
    let ears = Ears::new(
        Box::new(ScriptedVad::new(vad)),
        Box::new(Counted {
            script: turn,
            calls: looks.clone(),
        }),
        cfg,
        Tracer::new("test", sink.clone()),
    );
    Rig { ears, looks, sink }
}

/// Pushes frames `from..to`, one chunk each, and returns every event.
fn feed(ears: &mut Ears, from: usize, to: usize) -> Vec<EarEvent> {
    (from..to)
        .flat_map(|i| {
            ears.push(&AudioChunk {
                t_ns: t(i),
                samples: vec![1; FRAME],
            })
        })
        .collect()
}

fn turn_ends(events: &[EarEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, EarEvent::TurnEnd { .. }))
        .count()
}

fn voiced(n: usize) -> Vec<f32> {
    vec![VOICE; n]
}

fn silent(n: usize) -> Vec<f32> {
    vec![QUIET; n]
}

#[test]
fn speech_then_the_end_of_audio_ends_the_turn_once() {
    // The user talks right up to the release: no trailing silence at all.
    let mut r = rig(voiced(1), vec![1.0], TurnConfig::default());
    let heard = feed(&mut r.ears, 0, 20);
    assert!(
        heard
            .iter()
            .any(|e| matches!(e, EarEvent::SpeechStart { .. })),
        "{heard:?}"
    );
    assert_eq!(turn_ends(&heard), 0, "still talking: {heard:?}");

    // The last chunk (the flushed tail) was frame 19: the turn ends where it ends.
    assert_eq!(
        r.ears.end_of_audio(),
        vec![EarEvent::TurnEnd {
            t_ns: t(20),
            prob: 0.0,
            forced: false
        }]
    );
    assert_eq!(
        *r.looks.lock().unwrap(),
        0,
        "the user said they were done: Smart Turn is not asked"
    );
    assert_eq!(r.ears.end_of_audio(), vec![], "one end per turn");
}

#[test]
fn the_end_of_audio_in_a_pause_skips_the_second_look() {
    // Unsure (0.5) at the first look, 320 ms into the pause (frame 29): a second look is due
    // at 416 ms. The mic closes before then.
    let mut vad = voiced(20);
    vad.extend(silent(1));
    let mut r = rig(vad, vec![0.5, 0.9], TurnConfig::default());
    let heard = feed(&mut r.ears, 0, 30);
    assert!(
        heard
            .iter()
            .any(|e| matches!(e, EarEvent::SpeechPause { .. })),
        "{heard:?}"
    );
    assert_eq!(turn_ends(&heard), 0, "{heard:?}");
    assert_eq!(*r.looks.lock().unwrap(), 1);

    assert_eq!(
        r.ears.end_of_audio(),
        vec![EarEvent::TurnEnd {
            t_ns: t(30),
            prob: 0.5,
            forced: false
        }]
    );
    assert_eq!(*r.looks.lock().unwrap(), 1, "no second look");
}

#[test]
fn the_end_of_audio_after_the_turn_ended_adds_nothing() {
    let mut vad = voiced(20);
    vad.extend(silent(1));
    let mut r = rig(vad, vec![0.9], TurnConfig::default());
    // Allow the opening guard to end before the user releases the key.
    let heard = feed(&mut r.ears, 0, 60);
    assert_eq!(turn_ends(&heard), 1, "a sure look ended it: {heard:?}");
    assert_eq!(r.ears.end_of_audio(), vec![]);
}

#[test]
fn the_end_of_audio_with_no_speech_emits_nothing() {
    let mut r = rig(silent(1), vec![1.0], TurnConfig::default());
    assert_eq!(r.ears.end_of_audio(), vec![], "no audio at all");
    assert_eq!(feed(&mut r.ears, 0, 10), vec![]);
    assert_eq!(r.ears.end_of_audio(), vec![], "silence only");
    assert_eq!(r.ears.utterance(), 0);
}

#[test]
fn a_voiced_run_too_short_to_start_speech_is_dropped_at_the_end_of_audio() {
    // 5 voiced frames (160 ms) is under min_speech_ms (250 ms): no turn was open.
    let mut r = rig(voiced(1), vec![1.0], TurnConfig::default());
    assert_eq!(feed(&mut r.ears, 0, 5), vec![]);
    assert_eq!(r.ears.end_of_audio(), vec![]);
    // The next session's audio is not joined to it: speech starts only after a whole new
    // 250 ms run (8 frames), even with no time gap between the chunks.
    let next = feed(&mut r.ears, 5, 12);
    assert_eq!(next, vec![], "joined across the end of audio: {next:?}");
    assert_eq!(
        feed(&mut r.ears, 12, 13),
        vec![EarEvent::SpeechStart { t_ns: t(5) }]
    );
}

#[test]
fn speech_after_the_end_of_audio_is_a_new_utterance() {
    let mut r = rig(voiced(1), vec![1.0], TurnConfig::default());
    feed(&mut r.ears, 0, 20);
    assert_eq!(turn_ends(&r.ears.end_of_audio()), 1);
    assert_eq!(r.ears.utterance(), 1);
    // The next press, a second later.
    let next = feed(&mut r.ears, 50, 70);
    assert_eq!(
        next.first(),
        Some(&EarEvent::SpeechStart { t_ns: t(50) }),
        "{next:?}"
    );
    assert_eq!(turn_ends(&next), 0, "{next:?}");
    assert_eq!(r.ears.utterance(), 2);
}

#[test]
fn the_end_of_audio_turn_end_is_traced_as_released() {
    let mut r = rig(voiced(1), vec![1.0], TurnConfig::default());
    feed(&mut r.ears, 0, 20);
    r.ears.end_of_audio();
    let spans = r.sink.spans();
    let end = spans
        .iter()
        .find(|s| s.name == names::TURN_END)
        .expect("a turn.end span");
    assert_eq!(end.attrs["released"], true, "{:?}", end.attrs);
    assert_eq!(end.attrs["forced"], false, "{:?}", end.attrs);
    assert_eq!(end.attrs["audio_t_ns"], t(20), "{:?}", end.attrs);
    assert_eq!(end.attrs["looks"], serde_json::json!([]), "{:?}", end.attrs);
    assert_eq!(end.utterance, Some(1));
}
