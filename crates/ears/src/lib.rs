//! VAD, end-of-turn detection, the turn state machine and the optional on-device speech to
//! text (Voxtral Realtime, behind the [`Stt`] trait).

pub mod error;
pub mod mel;
pub mod models;
pub mod resting;
pub mod stt;
pub mod turn;
pub mod turn_model;
pub mod vad;
pub mod voxtral;

pub use error::EarsError;
pub use resting::Resting;
pub use stt::{Stt, SttEvent};
pub use turn::{EarEvent, Ears, TurnConfig};
pub use turn_model::{ScriptedTurn, SmartTurn, TurnModel};
pub use vad::{ScriptedVad, SileroVad, Vad};

/// PCM sample conversions.
pub mod pcm {
    /// Converts signed 16-bit PCM to `f32` in [-1, 1) by dividing by 32768.
    pub fn i16_to_f32(samples: &[i16]) -> Vec<f32> {
        samples.iter().map(|&s| s as f32 / 32768.0).collect()
    }
}
