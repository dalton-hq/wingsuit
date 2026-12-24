//! End-of-turn detection: Smart Turn v3.2 through ONNX Runtime, and a
//! scripted fake for tests.
//!
//! Preprocessing and I/O follow `docs/reference/ears-models.md` §2 and §4.

use std::path::Path;

use ort::session::Session;
use ort::value::Tensor;

use crate::EarsError;
use crate::mel::{MelExtractor, N_MELS, prepare_turn_audio};
use crate::models::cpu_session;
use crate::vad::next_scripted;

/// Smart Turn looks at the last 8 s of the turn.
pub const WINDOW_SECONDS: f32 = 8.0;
/// Feature frames in the 8 s window.
pub const N_FRAMES: usize = 800;

/// The probability that the user has finished their turn.
pub trait TurnModel: Send {
    /// `P(turn complete)` for the whole turn so far (16 kHz, [-1, 1)).
    /// `> 0.5` means complete.
    fn end_prob(&mut self, audio: &[f32]) -> Result<f32, EarsError>;
    /// Gets a model that [`rest`](TurnModel::rest)ed ready again.
    fn wake(&mut self) -> Result<(), EarsError> {
        Ok(())
    }
    /// Gives back memory until the next [`wake`](TurnModel::wake) or look (see
    /// [`crate::Resting`]).
    fn rest(&mut self) {}
}

/// Smart Turn v3.2. Works with either the int8 (`-cpu`) or the fp32 (`-gpu`)
/// file, on a single-threaded CPU session.
pub struct SmartTurn {
    session: Session,
    mel: MelExtractor,
}

impl SmartTurn {
    pub fn load(path: &Path) -> Result<Self, EarsError> {
        Ok(Self {
            session: cpu_session(path)?,
            mel: MelExtractor::new(),
        })
    }

    /// Runs the model on precomputed features: `[80, 800]` row-major
    /// (`index = mel * 800 + frame`). The output is already a probability.
    pub fn end_prob_from_features(&mut self, features: &[f32]) -> Result<f32, EarsError> {
        if features.len() != N_MELS * N_FRAMES {
            return Err(EarsError::BadFrame {
                expected: N_MELS * N_FRAMES,
                got: features.len(),
            });
        }
        let outputs = self.session.run(ort::inputs![
            "input_features" => Tensor::from_array(([1usize, N_MELS, N_FRAMES], features.to_vec()))?,
        ])?;
        let (_, logits) = outputs["logits"].try_extract_tensor::<f32>()?;
        logits
            .first()
            .copied()
            .ok_or_else(|| EarsError::BadOutput("smart turn logits are empty".into()))
    }
}

impl TurnModel for SmartTurn {
    fn end_prob(&mut self, audio: &[f32]) -> Result<f32, EarsError> {
        let window = prepare_turn_audio(audio, WINDOW_SECONDS);
        let rows = self.mel.compute(&window);
        let features: Vec<f32> = rows.into_iter().flatten().collect();
        self.end_prob_from_features(&features)
    }
}

/// A fake [`TurnModel`] for tests: returns the scripted probabilities in
/// order, then repeats the last one (0.0 for an empty script).
pub struct ScriptedTurn {
    script: Vec<f32>,
    next: usize,
    calls: usize,
}

impl ScriptedTurn {
    pub fn new(script: Vec<f32>) -> Self {
        Self {
            script,
            next: 0,
            calls: 0,
        }
    }

    /// How many times `end_prob` was called.
    pub fn calls(&self) -> usize {
        self.calls
    }
}

impl TurnModel for ScriptedTurn {
    fn end_prob(&mut self, _audio: &[f32]) -> Result<f32, EarsError> {
        self.calls += 1;
        Ok(next_scripted(&self.script, &mut self.next))
    }
}
