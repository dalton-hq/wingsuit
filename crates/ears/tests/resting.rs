//! The speech models leave memory while nobody is talking, and come back unchanged.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use wingsuit_ears::{
    EarEvent, Ears, EarsError, Resting, ScriptedTurn, ScriptedVad, SileroVad, SmartTurn,
    TurnConfig, TurnModel, Vad, models,
};
use wingsuit_proto::frame::AudioChunk;
use wingsuit_trace::Tracer;

mod common;
use common::{models_available, read_wav};

const FRAME: usize = 512;
const FRAME_NS: u64 = 32_000_000;

fn chunk(i: u64) -> AudioChunk {
    AudioChunk {
        t_ns: 1_000_000_000 + i * FRAME_NS,
        samples: vec![1; FRAME],
    }
}

/// A VAD that hears `prob` on every frame, how often it was loaded, and a switch that breaks
/// the next load.
fn vad(prob: f32) -> (Resting<ScriptedVad>, Arc<AtomicUsize>, Arc<AtomicBool>) {
    let (loads, broken) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let (n, b) = (loads.clone(), broken.clone());
    let vad = Resting::load(move || {
        if b.load(Ordering::SeqCst) {
            return Err(EarsError::ModelMissing("silero_vad.onnx".into()));
        }
        n.fetch_add(1, Ordering::SeqCst);
        Ok(ScriptedVad::new(vec![prob]))
    })
    .expect("loads");
    (vad, loads, broken)
}

fn turn() -> (Resting<ScriptedTurn>, Arc<AtomicUsize>) {
    let loads = Arc::new(AtomicUsize::new(0));
    let n = loads.clone();
    let turn = Resting::load(move || {
        n.fetch_add(1, Ordering::SeqCst);
        Ok(ScriptedTurn::new(vec![0.9]))
    })
    .expect("loads");
    (turn, loads)
}

#[test]
fn a_missing_model_is_known_at_the_start() {
    let res = Resting::<ScriptedVad>::load(|| Err(EarsError::ModelMissing("x.onnx".into())));
    assert!(matches!(res, Err(EarsError::ModelMissing(_))));
}

#[test]
fn a_model_is_loaded_once_until_it_rests_and_again_on_the_next_frame() {
    let (mut vad, loads, _) = vad(0.7);
    let frame = [0.0; FRAME];
    assert_eq!(vad.prob(&frame).unwrap(), 0.7);
    vad.wake().unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    vad.rest();
    vad.rest();
    vad.reset(); // nothing to reset, and no reason to load it
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    assert_eq!(vad.prob(&frame).unwrap(), 0.7);
    assert_eq!(loads.load(Ordering::SeqCst), 2);
}

#[test]
fn a_model_that_will_not_come_back_says_so() {
    let (mut vad, _, broken) = vad(0.7);
    vad.rest();
    broken.store(true, Ordering::SeqCst);
    assert!(vad.wake().is_err());
    assert!(vad.prob(&[0.0; FRAME]).is_err());
    broken.store(false, Ordering::SeqCst);
    assert_eq!(vad.prob(&[0.0; FRAME]).unwrap(), 0.7);
}

#[test]
fn ears_rest_only_between_turns_and_hear_the_next_one() {
    let (vad, vad_loads, _) = vad(0.9);
    let (turn, turn_loads) = turn();
    let mut ears = Ears::new(
        Box::new(vad),
        Box::new(turn),
        TurnConfig::default(),
        Tracer::noop(),
    );
    let events: Vec<_> = (0..10).flat_map(|i| ears.push(&chunk(i))).collect();
    assert!(
        matches!(events[..], [EarEvent::SpeechStart { .. }]),
        "{events:?}"
    );
    assert!(!ears.rest(), "someone is talking");
    assert!(matches!(
        ears.end_of_audio()[..],
        [EarEvent::TurnEnd { .. }]
    ));

    assert!(ears.rest());
    assert_eq!(vad_loads.load(Ordering::SeqCst), 1);
    ears.wake().unwrap();
    ears.wake().unwrap();
    assert_eq!(vad_loads.load(Ordering::SeqCst), 2);
    assert_eq!(turn_loads.load(Ordering::SeqCst), 2);

    let events: Vec<_> = (100..110).flat_map(|i| ears.push(&chunk(i))).collect();
    assert!(
        matches!(events[..], [EarEvent::SpeechStart { .. }]),
        "{events:?}"
    );
    assert_eq!(ears.utterance(), 2, "utterances go on counting");
    assert_eq!(ears.vad_errors(), 0);
}

/// With the real models: the same answers after a rest, and how long coming back takes.
#[test]
fn real_models_come_back_unchanged() {
    let (silero, smart) = (models::silero_path(), models::smart_turn_path());
    if !models_available(&silero) || !models_available(&smart) {
        return;
    }
    let audio = read_wav("dana.wav");
    let first = Instant::now();
    let mut vad = Resting::load(move || SileroVad::load(&silero)).unwrap();
    let mut turn = Resting::load(move || SmartTurn::load(&smart)).unwrap();
    eprintln!("first load, with ONNX Runtime: {:?}", first.elapsed());
    let hear = |vad: &mut Resting<SileroVad>| -> Vec<f32> {
        let frames = audio.as_chunks::<FRAME>().0;
        frames.iter().map(|f| vad.prob(f).unwrap()).collect()
    };
    let (probs, end) = (hear(&mut vad), turn.end_prob(&audio).unwrap());
    vad.rest();
    turn.rest();
    let start = Instant::now();
    vad.wake().unwrap();
    let vad_ms = start.elapsed();
    turn.wake().unwrap();
    eprintln!("silero back in {vad_ms:?}, both in {:?}", start.elapsed());
    assert_eq!(hear(&mut vad), probs);
    assert_eq!(turn.end_prob(&audio).unwrap(), end);
}
