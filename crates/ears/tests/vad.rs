//! Silero VAD golden tests and the `ScriptedVad` fake.
//!
//! The model tests read `silero_vad.onnx` from the models cache and skip with a
//! printed note when it (or the ONNX Runtime dylib) is missing.

use std::path::{Path, PathBuf};
use std::time::Instant;

use wingsuit_ears::models;
use wingsuit_ears::pcm::i16_to_f32;
use wingsuit_ears::{EarsError, ScriptedVad, SileroVad, Vad};

const CHUNK: usize = 512;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn read_wav(name: &str) -> Vec<f32> {
    let mut reader = hound::WavReader::open(fixtures().join(name)).expect("open wav");
    let pcm: Vec<i16> = reader
        .samples::<i16>()
        .collect::<Result<_, _>>()
        .expect("read samples");
    i16_to_f32(&pcm)
}

/// Splits audio into 512-sample chunks, zero-padding the tail (as the fixtures do).
fn chunks(audio: &[f32]) -> Vec<Vec<f32>> {
    audio
        .chunks(CHUNK)
        .map(|c| {
            let mut v = c.to_vec();
            v.resize(CHUNK, 0.0);
            v
        })
        .collect()
}

fn golden() -> serde_json::Value {
    let text = std::fs::read_to_string(fixtures().join("silero_vad_probs.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Loads Silero, or returns `None` after printing why the test is skipped.
fn load_silero() -> Option<SileroVad> {
    let path = models::silero_path();
    if !path.exists() {
        eprintln!(
            "skipping: {} not found (run scripts/fetch-models.sh)",
            path.display()
        );
        return None;
    }
    let dylib = models::ort_dylib_path();
    if !dylib.exists() {
        eprintln!(
            "skipping: ONNX Runtime not found at {} (set ORT_DYLIB_PATH)",
            dylib.display()
        );
        return None;
    }
    Some(SileroVad::load(&path).expect("load silero"))
}

#[test]
fn silero_matches_golden_probs() {
    let Some(mut vad) = load_silero() else { return };
    let golden = golden();
    let mut worst = 0f32;
    for (name, entry) in golden["files"].as_object().unwrap() {
        vad.reset();
        let want: Vec<f32> = entry["probs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap() as f32)
            .collect();
        let got: Vec<f32> = chunks(&read_wav(name))
            .iter()
            .map(|c| vad.prob(c).unwrap())
            .collect();
        assert_eq!(got.len(), entry["num_chunks"].as_u64().unwrap() as usize);
        for (i, (g, w)) in got.iter().zip(&want).enumerate() {
            let d = (g - w).abs();
            worst = worst.max(d);
            assert!(d <= 0.02, "{name} chunk {i}: got {g}, want {w}");
        }
    }
    eprintln!("silero vs golden: max abs diff {worst:e}");
}

#[test]
fn silero_reset_clears_state() {
    let Some(mut vad) = load_silero() else { return };
    let dana = chunks(&read_wav("dana.wav"));
    let fresh: Vec<f32> = dana[..3].iter().map(|c| vad.prob(c).unwrap()).collect();

    // Without a reset, the carried state and context change the result.
    let carried = vad.prob(&dana[0]).unwrap();
    assert!(
        (carried - fresh[0]).abs() > 1e-3,
        "state should carry over: {carried} vs {}",
        fresh[0]
    );

    vad.reset();
    let again: Vec<f32> = dana[..3].iter().map(|c| vad.prob(c).unwrap()).collect();
    assert_eq!(again, fresh);
}

#[test]
fn silero_rejects_wrong_frame_size() {
    let Some(mut vad) = load_silero() else { return };
    let err = vad.prob(&[0.0; 576]).unwrap_err();
    assert!(
        matches!(
            err,
            EarsError::BadFrame {
                expected: 512,
                got: 576
            }
        ),
        "{err:?}"
    );
}

#[test]
fn scripted_vad_repeats_last() {
    let mut vad = ScriptedVad::new(vec![0.1, 0.9, 0.3]);
    let frame = [0.0f32; CHUNK];
    let got: Vec<f32> = (0..5).map(|_| vad.prob(&frame).unwrap()).collect();
    assert_eq!(got, vec![0.1, 0.9, 0.3, 0.3, 0.3]);
}

#[test]
fn scripted_vad_reset_counts_but_does_not_rewind() {
    let mut vad = ScriptedVad::new(vec![0.1, 0.9]);
    let frame = [0.0f32; CHUNK];
    assert_eq!(vad.prob(&frame).unwrap(), 0.1);
    vad.reset();
    assert_eq!(vad.prob(&frame).unwrap(), 0.9);
    assert_eq!(vad.resets(), 1);
    assert_eq!(vad.calls(), 2);
}

#[test]
fn scripted_vad_checks_frame_size_and_handles_empty_script() {
    let mut vad = ScriptedVad::new(vec![]);
    assert_eq!(vad.prob(&[0.0; CHUNK]).unwrap(), 0.0);
    assert!(matches!(
        vad.prob(&[0.0; 10]),
        Err(EarsError::BadFrame {
            expected: 512,
            got: 10
        })
    ));
}

#[test]
fn vad_is_object_safe_and_send() {
    fn assert_send<T: Send>(_: &T) {}
    let boxed: Box<dyn Vad> = Box::new(ScriptedVad::new(vec![0.5]));
    assert_send(&boxed);
}

/// Per-call latency, median of 20 after 5 warm-ups.
/// Run with `cargo test -p wingsuit-ears --release --test vad -- --ignored --nocapture`.
#[test]
#[ignore = "latency measurement; run explicitly in release mode"]
fn silero_latency() {
    let Some(mut vad) = load_silero() else { return };
    let dana = chunks(&read_wav("dana.wav"));
    for c in dana.iter().take(5) {
        vad.prob(c).unwrap();
    }
    let mut times: Vec<f64> = dana
        .iter()
        .cycle()
        .take(20)
        .map(|c| {
            let t = Instant::now();
            vad.prob(c).unwrap();
            t.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    times.sort_by(f64::total_cmp);
    let median = (times[9] + times[10]) / 2.0;
    eprintln!("silero per-call median of 20: {median:.3} ms");
}
