//! Golden tests for the Whisper-style log-mel features (Smart Turn preprocessing).
//!
//! Fixtures and tolerances come from `docs/reference/ears-models.md` §4 and §6.

use std::path::{Path, PathBuf};

use wingsuit_ears::mel::{MelExtractor, prepare_turn_audio};
use wingsuit_ears::pcm::i16_to_f32;

const N_MELS: usize = 80;
const N_FRAMES: usize = 800;
const WINDOW_SAMPLES: usize = 128_000;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn read_wav(name: &str) -> Vec<f32> {
    let mut reader = hound::WavReader::open(fixtures().join(name)).expect("open wav");
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, 16_000);
    assert_eq!(spec.channels, 1);
    let pcm: Vec<i16> = reader
        .samples::<i16>()
        .collect::<Result<_, _>>()
        .expect("read samples");
    i16_to_f32(&pcm)
}

fn golden_json() -> serde_json::Value {
    let text = std::fs::read_to_string(fixtures().join("smart_turn_features.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn golden_matrix() -> Vec<f32> {
    let bytes = std::fs::read(fixtures().join("dana_features.f32")).unwrap();
    assert_eq!(bytes.len(), N_MELS * N_FRAMES * 4);
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

fn dana_features() -> Vec<Vec<f32>> {
    let audio = prepare_turn_audio(&read_wav("dana.wav"), 8.0);
    MelExtractor::new().compute(&audio)
}

fn as_f32_vec(v: &serde_json::Value) -> Vec<f32> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap() as f32)
        .collect()
}

#[test]
fn i16_to_f32_divides_by_32768() {
    assert_eq!(
        i16_to_f32(&[0, 16384, -32768, 32767]),
        vec![0.0, 0.5, -1.0, 32767.0 / 32768.0]
    );
}

#[test]
fn shape_matches() {
    let feats = dana_features();
    assert_eq!(feats.len(), N_MELS);
    for row in &feats {
        assert_eq!(row.len(), N_FRAMES);
    }
}

#[test]
fn first_frames_match_golden() {
    let feats = dana_features();
    let golden = golden_json();
    for frame in [0usize, 1, 2] {
        let want = as_f32_vec(&golden["dana"]["frames"][frame.to_string()]);
        assert_eq!(want.len(), N_MELS);
        for (mel, w) in want.iter().enumerate() {
            let got = feats[mel][frame];
            assert!(
                (got - w).abs() <= 1e-3,
                "frame {frame} mel {mel}: got {got}, want {w}"
            );
        }
    }
}

#[test]
fn speech_frames_match_golden() {
    // Frames 661–663 are the first above the clamp floor; 797–799 are the tail.
    let feats = dana_features();
    let golden = golden_json();
    for frame in [661usize, 662, 663, 797, 798, 799] {
        let want = as_f32_vec(&golden["dana"]["frames"][frame.to_string()]);
        for (mel, w) in want.iter().enumerate() {
            let got = feats[mel][frame];
            assert!(
                (got - w).abs() <= 1e-3,
                "frame {frame} mel {mel}: got {got}, want {w}"
            );
        }
    }
}

#[test]
fn mean_std_match_golden() {
    let feats = dana_features();
    let golden = golden_json();
    let stats = &golden["dana"]["stats"];
    let flat: Vec<f64> = feats.iter().flatten().map(|&x| x as f64).collect();
    let n = flat.len() as f64;
    let mean = flat.iter().sum::<f64>() / n;
    let std = (flat.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n).sqrt();
    let min = flat.iter().copied().fold(f64::INFINITY, f64::min);
    let max = flat.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    for (name, got) in [("mean", mean), ("std", std), ("min", min), ("max", max)] {
        let want = stats[name].as_f64().unwrap();
        assert!((got - want).abs() <= 1e-3, "{name}: got {got}, want {want}");
    }
}

#[test]
fn full_matrix_matches_golden_file() {
    // Reference §6.4.2: max abs ≤ 5e-5, mean abs ≤ 1e-6 against dana_features.f32.
    let feats = dana_features();
    let golden = golden_matrix();
    let mut max_abs = 0f32;
    let mut sum_abs = 0f64;
    for mel in 0..N_MELS {
        for frame in 0..N_FRAMES {
            let d = (feats[mel][frame] - golden[mel * N_FRAMES + frame]).abs();
            max_abs = max_abs.max(d);
            sum_abs += d as f64;
        }
    }
    let mean_abs = sum_abs / (N_MELS * N_FRAMES) as f64;
    eprintln!("dana features vs golden: max abs {max_abs:e}, mean abs {mean_abs:e}");
    assert!(max_abs <= 5e-5, "max abs diff {max_abs}");
    assert!(mean_abs <= 1e-6, "mean abs diff {mean_abs}");
}

#[test]
fn filter_bank_matches_golden_column_sums() {
    let ex = MelExtractor::new();
    let golden = golden_json();
    let sums = as_f32_vec(&golden["mel_filters"]["column_sums"]);
    let ranges = golden["mel_filters"]["nonzero_bins"].as_array().unwrap();
    for (m, want) in sums.iter().enumerate() {
        let row = ex.filter(m);
        let got: f32 = row.iter().sum();
        assert!(
            (got - want).abs() <= 1e-6,
            "filter {m}: sum {got}, want {want}"
        );
        let nz: Vec<usize> = (0..row.len()).filter(|&k| row[k] != 0.0).collect();
        let r = ranges[m].as_array().unwrap();
        let (lo, hi) = (
            r[0].as_u64().unwrap() as usize,
            r[1].as_u64().unwrap() as usize,
        );
        assert_eq!(
            (nz[0], *nz.last().unwrap()),
            (lo, hi),
            "filter {m} non-zero range"
        );
    }
}

#[test]
fn padding_frames_sit_at_clamp_floor_and_speech_starts_at_661() {
    let feats = dana_features();
    let golden = golden_json();
    let first_above = golden["dana"]["first_frame_above_floor"].as_u64().unwrap() as usize;
    let floor = golden["dana"]["stats"]["min"].as_f64().unwrap() as f32;
    let above = (0..N_FRAMES)
        .find(|&t| (0..N_MELS).any(|m| feats[m][t] > floor + 1e-5))
        .unwrap();
    assert_eq!(above, first_above);
}

#[test]
fn prepare_pads_short_and_truncates_long() {
    // Short: left-padded with zeros, speech at the end.
    let short: Vec<f32> = (1..=1000).map(|i| i as f32).collect();
    let out = prepare_turn_audio(&short, 8.0);
    assert_eq!(out.len(), WINDOW_SAMPLES);
    assert!(out[..WINDOW_SAMPLES - 1000].iter().all(|&x| x == 0.0));
    assert_eq!(&out[WINDOW_SAMPLES - 1000..], &short[..]);

    // Long: keep the last 8 s.
    let long: Vec<f32> = (0..WINDOW_SAMPLES + 5000).map(|i| i as f32).collect();
    let out = prepare_turn_audio(&long, 8.0);
    assert_eq!(out.len(), WINDOW_SAMPLES);
    assert_eq!(&out[..], &long[5000..]);

    // Exact length passes through.
    let exact = vec![0.25f32; WINDOW_SAMPLES];
    assert_eq!(prepare_turn_audio(&exact, 8.0), exact);

    // Other windows scale with max_s.
    assert_eq!(prepare_turn_audio(&short, 2.0).len(), 32_000);

    // The golden left-pad count for dana.wav.
    let dana = read_wav("dana.wav");
    let golden = golden_json();
    let pad = golden["dana"]["left_pad_samples"].as_u64().unwrap() as usize;
    assert_eq!(WINDOW_SAMPLES - dana.len(), pad);
}

#[test]
fn compute_handles_short_and_empty_input() {
    let ex = MelExtractor::new();
    let empty = ex.compute(&[]);
    assert_eq!(empty.len(), N_MELS);
    assert!(empty.iter().all(|r| r.is_empty()));

    // 1600 samples = 10 frames (one per hop; the trailing frame is dropped).
    let tone: Vec<f32> = (0..1600).map(|i| (i as f32 * 0.1).sin() * 0.3).collect();
    let feats = ex.compute(&tone);
    assert_eq!(feats.len(), N_MELS);
    assert!(feats.iter().all(|r| r.len() == 10));
    assert!(feats.iter().flatten().all(|x| x.is_finite()));

    // Shorter than the reflect pad still works.
    let tiny = ex.compute(&[0.1, -0.2, 0.3]);
    assert!(tiny.iter().flatten().all(|x| x.is_finite()));
}
