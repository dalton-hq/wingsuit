//! Smart Turn v3.2 golden tests and the `ScriptedTurn` fake.
//!
//! The model tests read the Smart Turn ONNX files from the models cache and skip
//! with a printed note when a file (or the ONNX Runtime dylib) is missing.

use std::path::{Path, PathBuf};
use std::time::Instant;

use wingsuit_ears::mel::{MelExtractor, prepare_turn_audio};
use wingsuit_ears::models;
use wingsuit_ears::pcm::i16_to_f32;
use wingsuit_ears::{ScriptedTurn, SmartTurn, TurnModel};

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

fn golden() -> serde_json::Value {
    let text = std::fs::read_to_string(fixtures().join("smart_turn_probs.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn golden_prob(name: &str, key: &str) -> f32 {
    golden()["files"][name][key].as_f64().unwrap() as f32
}

fn golden_features() -> Vec<f32> {
    let bytes = std::fs::read(fixtures().join("dana_features.f32")).unwrap();
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// Loads Smart Turn from `path`, or returns `None` after printing why the test is skipped.
fn load(path: PathBuf) -> Option<SmartTurn> {
    if !path.exists() {
        eprintln!(
            "skipping: {} not found (run scripts/fetch-models.sh, --fp32 for the fp32 file)",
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
    Some(SmartTurn::load(&path).expect("load smart turn"))
}

#[test]
fn smart_turn_incomplete_low_complete_high() {
    let Some(mut st) = load(models::smart_turn_path()) else {
        return;
    };
    // int8 is only stable on these two fixtures (reference §6.4.4).
    let incomplete = st.end_prob(&read_wav("q4_and_um.wav")).unwrap();
    let complete = st.end_prob(&read_wav("dana.wav")).unwrap();
    let want_incomplete = golden_prob("q4_and_um.wav", "prob_int8");
    let want_complete = golden_prob("dana.wav", "prob_int8");
    eprintln!(
        "smart turn int8: incomplete {incomplete} (want {want_incomplete}), complete {complete} (want {want_complete})"
    );
    assert!((incomplete - want_incomplete).abs() <= 0.05);
    assert!((complete - want_complete).abs() <= 0.05);
    assert!(want_incomplete < 0.5 && want_complete > 0.5);
    assert!(incomplete < 0.5 && 0.5 < complete);
}

#[test]
fn smart_turn_golden_features_give_golden_prob() {
    // Isolates the ONNX call from the feature code (reference §6.4.3).
    let Some(mut st) = load(models::smart_turn_path()) else {
        return;
    };
    let p = st.end_prob_from_features(&golden_features()).unwrap();
    let want = golden()["golden_features"]["prob_int8"].as_f64().unwrap() as f32;
    assert!((p - want).abs() <= 1e-4, "got {p}, want {want}");
}

#[test]
fn smart_turn_fp32_matches_golden_on_every_wav() {
    let Some(mut st) = load(models::smart_turn_fp32_path()) else {
        return;
    };
    for name in ["q4_and.wav", "q4_and_um.wav", "dana.wav", "turn.wav"] {
        let p = st.end_prob(&read_wav(name)).unwrap();
        let want = golden_prob(name, "prob_fp32");
        assert!((p - want).abs() <= 1e-3, "{name}: got {p}, want {want}");
    }
}

#[test]
fn smart_turn_rejects_wrong_feature_size() {
    let Some(mut st) = load(models::smart_turn_path()) else {
        return;
    };
    assert!(st.end_prob_from_features(&[0.0; 100]).is_err());
}

#[test]
fn scripted_turn_repeats_last() {
    let mut t = ScriptedTurn::new(vec![0.2, 0.8]);
    let audio = [0.0f32; 16];
    let got: Vec<f32> = (0..4).map(|_| t.end_prob(&audio).unwrap()).collect();
    assert_eq!(got, vec![0.2, 0.8, 0.8, 0.8]);
    assert_eq!(t.calls(), 4);
    assert_eq!(ScriptedTurn::new(vec![]).end_prob(&audio).unwrap(), 0.0);
}

#[test]
fn turn_model_is_object_safe_and_send() {
    fn assert_send<T: Send>(_: &T) {}
    let boxed: Box<dyn TurnModel> = Box::new(ScriptedTurn::new(vec![0.5]));
    assert_send(&boxed);
}

/// Per-call latency, median of 20 after 5 warm-ups, for the features alone and
/// for a whole `end_prob` call. Run with
/// `cargo test -p wingsuit-ears --release --test turn_model -- --ignored --nocapture`.
#[test]
#[ignore = "latency measurement; run explicitly in release mode"]
fn smart_turn_latency() {
    fn median_ms(mut f: impl FnMut()) -> f64 {
        for _ in 0..5 {
            f();
        }
        let mut t: Vec<f64> = (0..20)
            .map(|_| {
                let s = Instant::now();
                f();
                s.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        t.sort_by(f64::total_cmp);
        (t[9] + t[10]) / 2.0
    }
    let audio = read_wav("dana.wav");
    let ex = MelExtractor::new();
    let feats = median_ms(|| {
        ex.compute(&prepare_turn_audio(&audio, 8.0));
    });
    eprintln!("mel features: median of 20 {feats:.3} ms");
    for (label, path) in [
        ("int8 cpu", models::smart_turn_path()),
        ("fp32 cpu", models::smart_turn_fp32_path()),
    ] {
        let Some(mut st) = load(path) else { continue };
        let total = median_ms(|| {
            st.end_prob(&audio).unwrap();
        });
        eprintln!("smart turn {label}: end_prob median of 20 {total:.3} ms");
    }
}
