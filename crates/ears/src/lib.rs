//! VAD, end-of-turn detection and the turn state machine.

pub mod mel;

/// PCM sample conversions.
pub mod pcm {
    /// Converts signed 16-bit PCM to `f32` in [-1, 1) by dividing by 32768.
    pub fn i16_to_f32(samples: &[i16]) -> Vec<f32> {
        samples.iter().map(|&s| s as f32 / 32768.0).collect()
    }
}
