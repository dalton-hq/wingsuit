//! Helpers shared by the integration tests (`mod common;`).
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use wingsuit_ears::models;
use wingsuit_ears::pcm::i16_to_f32;

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Reads a 16 kHz mono 16-bit fixture as f32 samples in [-1, 1).
pub fn read_wav(name: &str) -> Vec<f32> {
    let mut reader = hound::WavReader::open(fixtures().join(name)).expect("open wav");
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, 16_000, "{name}: sample rate");
    assert_eq!(spec.channels, 1, "{name}: channels");
    let pcm: Vec<i16> = reader
        .samples::<i16>()
        .collect::<Result<_, _>>()
        .expect("read samples");
    i16_to_f32(&pcm)
}

/// True when the model at `model` and the ONNX Runtime dylib are both present. Otherwise prints
/// why the calling test is skipped and returns false.
pub fn models_available(model: &Path) -> bool {
    if !model.exists() {
        eprintln!(
            "skipping: {} not found (run scripts/fetch-models.sh, --fp32 for the fp32 file)",
            model.display()
        );
        return false;
    }
    let dylib = models::ort_dylib_path();
    if !dylib.exists() {
        eprintln!(
            "skipping: ONNX Runtime not found at {} (set ORT_DYLIB_PATH)",
            dylib.display()
        );
        return false;
    }
    true
}
