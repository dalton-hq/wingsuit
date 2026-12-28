//! Voice activity detection: Silero VAD v6.3 through ONNX Runtime, and a
//! scripted fake for tests.
//!
//! The streaming procedure is `OnnxWrapper.__call__` from silero-vad v6.3,
//! as written up in `docs/reference/ears-models.md` §3.

use std::path::Path;

use ort::session::Session;
use ort::value::Tensor;

use crate::EarsError;
use crate::models::cpu_session;

/// Samples per VAD frame at 16 kHz (32 ms).
pub const FRAME: usize = 512;
/// Samples of the previous frame prepended to each call.
pub const CONTEXT: usize = 64;
/// Size of the recurrent state, `[2, 1, 128]`.
const STATE_LEN: usize = 2 * 128;
const SAMPLE_RATE: i64 = 16_000;

/// Per-frame speech probability.
pub trait Vad: Send {
    /// The speech probability of one 512-sample, 16 kHz frame in [-1, 1).
    fn prob(&mut self, frame: &[f32]) -> Result<f32, EarsError>;
    /// Forgets all streaming state.
    fn reset(&mut self);
    /// Gets a model that [`rest`](Vad::rest)ed ready again.
    fn wake(&mut self) -> Result<(), EarsError> {
        Ok(())
    }
    /// Gives back memory until the next [`wake`](Vad::wake) or frame (see [`crate::Resting`]).
    fn rest(&mut self) {}
}

fn check_frame(frame: &[f32]) -> Result<(), EarsError> {
    if frame.len() != FRAME {
        return Err(EarsError::BadFrame {
            expected: FRAME,
            got: frame.len(),
        });
    }
    Ok(())
}

/// Silero VAD v6.3 (`silero_vad.onnx`), streaming at 16 kHz. Carries the
/// recurrent state and the last 64 samples of the previous frame between calls.
pub struct SileroVad {
    session: Session,
    state: Vec<f32>,
    context: [f32; CONTEXT],
}

impl SileroVad {
    /// Loads the model on a single-threaded CPU session.
    pub fn load(path: &Path) -> Result<Self, EarsError> {
        Ok(Self {
            session: cpu_session(path)?,
            state: vec![0.0; STATE_LEN],
            context: [0.0; CONTEXT],
        })
    }
}

impl Vad for SileroVad {
    fn prob(&mut self, frame: &[f32]) -> Result<f32, EarsError> {
        check_frame(frame)?;
        let mut input = Vec::with_capacity(CONTEXT + FRAME);
        input.extend_from_slice(&self.context);
        input.extend_from_slice(frame);

        let outputs = self.session.run(ort::inputs![
            "input" => Tensor::from_array(([1usize, CONTEXT + FRAME], input))?,
            "state" => Tensor::from_array(([2usize, 1, 128], self.state.clone()))?,
            "sr" => Tensor::from_array(((), vec![SAMPLE_RATE]))?,
        ])?;
        let (_, p) = outputs["output"].try_extract_tensor::<f32>()?;
        let p = *p
            .first()
            .ok_or_else(|| EarsError::BadOutput("silero output is empty".into()))?;
        let (_, s) = outputs["stateN"].try_extract_tensor::<f32>()?;
        if s.len() != STATE_LEN {
            return Err(EarsError::BadOutput(format!(
                "silero stateN has {} values, expected {STATE_LEN}",
                s.len()
            )));
        }
        self.state.copy_from_slice(s);
        self.context.copy_from_slice(&frame[FRAME - CONTEXT..]);
        Ok(p)
    }

    fn reset(&mut self) {
        self.state.fill(0.0);
        self.context = [0.0; CONTEXT];
    }
}

/// A fake [`Vad`] for tests: returns the scripted probabilities in order, then
/// repeats the last one (0.0 for an empty script). Like the real model it
/// rejects frames that are not 512 samples. `reset` is counted but does not
/// rewind the script.
pub struct ScriptedVad {
    script: Vec<f32>,
    next: usize,
    calls: usize,
    resets: usize,
}

impl ScriptedVad {
    pub fn new(script: Vec<f32>) -> Self {
        Self {
            script,
            next: 0,
            calls: 0,
            resets: 0,
        }
    }

    /// How many frames were scored.
    pub fn calls(&self) -> usize {
        self.calls
    }

    /// How many times `reset` was called.
    pub fn resets(&self) -> usize {
        self.resets
    }
}

impl Vad for ScriptedVad {
    fn prob(&mut self, frame: &[f32]) -> Result<f32, EarsError> {
        check_frame(frame)?;
        self.calls += 1;
        Ok(next_scripted(&self.script, &mut self.next))
    }

    fn reset(&mut self) {
        self.resets += 1;
    }
}

/// The scripted value at `*next`, advancing until the last one sticks.
pub(crate) fn next_scripted(script: &[f32], next: &mut usize) -> f32 {
    let Some(last) = script.len().checked_sub(1) else {
        return 0.0;
    };
    let i = (*next).min(last);
    *next = i + 1;
    script[i]
}
