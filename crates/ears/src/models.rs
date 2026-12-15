//! Model file locations and the process-wide ONNX Runtime environment.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::{AutoDevicePolicy, GraphOptimizationLevel};

use crate::EarsError;

/// Silero VAD v6.3 file name (as in `scripts/fetch-models.sh`).
pub const SILERO_FILE: &str = "silero_vad.onnx";
/// Smart Turn v3.2 int8 file name (the default `scripts/fetch-models.sh` download).
pub const SMART_TURN_FILE: &str = "smart-turn-v3.2-cpu.onnx";
/// Smart Turn v3.2 fp32 file name (`scripts/fetch-models.sh --fp32`).
pub const SMART_TURN_FP32_FILE: &str = "smart-turn-v3.2-gpu.onnx";

/// Homebrew's ONNX Runtime, used when `ORT_DYLIB_PATH` is not set.
pub const HOMEBREW_ORT_DYLIB: &str = "/opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib";

/// The models cache: `$WINGSUIT_MODELS_DIR` if set (as `fetch-models.sh`
/// honors it), else `~/Library/Caches/Wingsuit/models`.
pub fn model_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("WINGSUIT_MODELS_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join("Library/Caches/Wingsuit/models")
}

/// Path of the Silero VAD model.
pub fn silero_path() -> PathBuf {
    model_dir().join(SILERO_FILE)
}

/// Path of the Smart Turn int8 model.
pub fn smart_turn_path() -> PathBuf {
    model_dir().join(SMART_TURN_FILE)
}

/// Path of the Smart Turn fp32 model (only present after `fetch-models.sh --fp32`).
pub fn smart_turn_fp32_path() -> PathBuf {
    model_dir().join(SMART_TURN_FP32_FILE)
}

/// Voxtral Realtime's directory in the models cache (`scripts/fetch-voxtral.sh`).
pub const VOXTRAL_DIR: &str = "voxtral";
/// The `voxtral.c` binary's name in [`VOXTRAL_DIR`].
pub const VOXTRAL_BINARY: &str = "voxtral";
/// The files a complete Voxtral model directory holds (what the fetch script downloads).
pub const VOXTRAL_MODEL_FILES: [&str; 3] =
    ["consolidated.safetensors", "params.json", "tekken.json"];

/// The Voxtral Realtime model directory under the models cache `models`: `voxtral/model`.
pub fn voxtral_model_in(models: &Path) -> PathBuf {
    models.join(VOXTRAL_DIR).join("model")
}

/// The `voxtral.c` binary: `voxtral/voxtral` under `models`, if it is an executable file.
/// Nothing on `PATH` counts: any program called `voxtral` could be there.
pub fn voxtral_binary_in(models: &Path) -> Option<PathBuf> {
    let ours = models.join(VOXTRAL_DIR).join(VOXTRAL_BINARY);
    is_executable(&ours).then_some(ours)
}

/// The [`VOXTRAL_MODEL_FILES`] missing (or empty: a download that never finished) from the
/// model directory `model`.
pub fn voxtral_model_missing(model: &Path) -> Vec<&'static str> {
    VOXTRAL_MODEL_FILES
        .into_iter()
        .filter(|f| !std::fs::metadata(model.join(f)).is_ok_and(|m| m.is_file() && m.len() > 0))
        .collect()
}

/// Voxtral can run from the models cache `models`: the binary and every model file are there.
/// The runtime, the doctor and the RAM-aware defaults all ask this.
pub fn voxtral_installed_in(models: &Path) -> bool {
    voxtral_binary_in(models).is_some()
        && voxtral_model_missing(&voxtral_model_in(models)).is_empty()
}

/// [`voxtral_model_in`] the models cache ([`model_dir`]).
pub fn voxtral_model() -> PathBuf {
    voxtral_model_in(&model_dir())
}

/// [`voxtral_binary_in`] the models cache.
pub fn voxtral_binary() -> Option<PathBuf> {
    voxtral_binary_in(&model_dir())
}

/// [`voxtral_installed_in`] the models cache.
pub fn voxtral_installed() -> bool {
    voxtral_installed_in(&model_dir())
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The ONNX Runtime dylib: `$ORT_DYLIB_PATH` if set, else Homebrew's.
pub fn ort_dylib_path() -> PathBuf {
    std::env::var_os("ORT_DYLIB_PATH")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(HOMEBREW_ORT_DYLIB))
}

/// Loads ONNX Runtime once per process (`ort::init_from`) and returns the
/// shared environment. A failure is remembered and returned on every call.
pub(crate) fn ort_env() -> Result<&'static Environment, EarsError> {
    static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| {
        let path = ort_dylib_path();
        ort::init_from(&path)
            .map_err(|e| e.to_string())?
            .with_name("wingsuit-ears")
            .build()
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(|e| EarsError::Runtime(e.clone()))
}

/// Opens a single-threaded, CPU-only session. `PreferCPU` matters: `ort`
/// rc.15 otherwise attaches CoreML on macOS and the outputs drift
/// (reference §0.1).
pub(crate) fn cpu_session(path: &Path) -> Result<Session, EarsError> {
    if !path.exists() {
        return Err(EarsError::ModelMissing(path.to_path_buf()));
    }
    let env = ort_env()?;
    let session = Session::builder(env)?
        .with_auto_device(AutoDevicePolicy::PreferCPU)?
        .with_optimization_level(GraphOptimizationLevel::All)?
        .with_intra_threads(1)?
        .with_inter_threads(1)?
        .commit_from_file(path)?;
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_paths_use_fetch_script_names() {
        assert_eq!(silero_path(), model_dir().join("silero_vad.onnx"));
        assert_eq!(
            smart_turn_path(),
            model_dir().join("smart-turn-v3.2-cpu.onnx")
        );
        assert_eq!(
            smart_turn_fp32_path(),
            model_dir().join("smart-turn-v3.2-gpu.onnx")
        );
    }

    #[test]
    fn model_dir_defaults_to_caches() {
        if std::env::var_os("WINGSUIT_MODELS_DIR").is_some() {
            // Mutating the environment would race with the other tests, so skip loudly.
            eprintln!("skipping: WINGSUIT_MODELS_DIR is set, so the default is not in effect");
            return;
        }
        assert!(model_dir().ends_with("Library/Caches/Wingsuit/models"));
    }

    #[test]
    fn missing_model_is_reported_without_touching_ort() {
        let err = cpu_session(Path::new("/nonexistent/wingsuit/model.onnx")).unwrap_err();
        assert!(matches!(err, EarsError::ModelMissing(_)), "{err:?}");
    }
}
