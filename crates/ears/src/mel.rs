//! Whisper-style log-mel features, as Smart Turn v3 expects them.
//!
//! This follows `transformers.WhisperFeatureExtractor(chunk_length=8)` on its
//! numpy path with `do_normalize=True`, exactly as described in
//! `docs/reference/ears-models.md` §4: zero-mean/unit-variance normalization,
//! reflect-padded STFT (periodic Hann, n_fft 400, hop 160), power spectrum,
//! an 80-filter Slaney mel bank, `log10`, a `max − 8` clamp and `(x + 4) / 4`.
//! The math is the standard librosa/Whisper definition.

use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

/// Sample rate the features are defined for.
pub const SAMPLE_RATE: u32 = 16_000;
/// FFT size (25 ms).
pub const N_FFT: usize = 400;
/// Hop between frames (10 ms).
pub const HOP: usize = 160;
/// Number of mel filters.
pub const N_MELS: usize = 80;
/// Number of rFFT bins (`N_FFT / 2 + 1`).
pub const N_BINS: usize = N_FFT / 2 + 1;

/// Epsilon inside the normalization square root.
const NORM_EPS: f64 = 1e-7;
/// Floor applied before `log10`.
const LOG_FLOOR: f32 = 1e-10;
/// Dynamic range kept below the global maximum, in log10 units.
const DYNAMIC_RANGE: f32 = 8.0;

/// Computes Whisper-style log-mel features. The filter bank, window and FFT
/// plan are built once in [`MelExtractor::new`].
pub struct MelExtractor {
    /// Dense filters, `[N_MELS][N_BINS]`.
    filters: Vec<Vec<f32>>,
    /// Inclusive non-zero bin range of each filter, for a sparse product.
    ranges: Vec<(usize, usize)>,
    /// Periodic Hann window of length `N_FFT`.
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
}

impl Default for MelExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl MelExtractor {
    /// Builds the extractor with the Smart Turn parameters.
    pub fn new() -> Self {
        let filters = slaney_mel_filters();
        let ranges = filters
            .iter()
            .map(|row| {
                let lo = row.iter().position(|&w| w != 0.0).unwrap_or(0);
                let hi = row.iter().rposition(|&w| w != 0.0).unwrap_or(0);
                (lo, hi)
            })
            .collect();
        let window = (0..N_FFT)
            .map(|i| {
                (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / N_FFT as f64).cos()) as f32
            })
            .collect();
        let fft = FftPlanner::<f32>::new().plan_fft_forward(N_FFT);
        Self {
            filters,
            ranges,
            window,
            fft,
        }
    }

    /// The weights of mel filter `m` over the `N_BINS` FFT bins.
    pub fn filter(&self, m: usize) -> &[f32] {
        &self.filters[m]
    }

    /// Computes features shaped `[N_MELS][frames]`, where
    /// `frames = samples.len() / HOP` (the trailing centered frame is dropped,
    /// as Whisper does). For Smart Turn, pass the output of
    /// [`prepare_turn_audio`], which yields 800 frames.
    pub fn compute(&self, samples: &[f32]) -> Vec<Vec<f32>> {
        let n = samples.len();
        let n_frames = n / HOP;
        let mut out: Vec<Vec<f32>> = (0..N_MELS).map(|_| Vec::with_capacity(n_frames)).collect();
        if n_frames == 0 {
            return out;
        }

        let y = normalize(samples);
        let pad = (N_FFT / 2) as isize;

        let mut buf = vec![Complex32::default(); N_FFT];
        let mut scratch = vec![Complex32::default(); self.fft.get_inplace_scratch_len()];
        let mut power = [0f32; N_BINS];
        let mut max_log = f32::NEG_INFINITY;

        for t in 0..n_frames {
            let start = (t * HOP) as isize - pad;
            for (i, c) in buf.iter_mut().enumerate() {
                let x = y[reflect(start + i as isize, n)];
                *c = Complex32::new(x * self.window[i], 0.0);
            }
            self.fft.process_with_scratch(&mut buf, &mut scratch);
            for (k, p) in power.iter_mut().enumerate() {
                *p = buf[k].norm_sqr();
            }
            for (m, row) in out.iter_mut().enumerate() {
                let (lo, hi) = self.ranges[m];
                let w = &self.filters[m];
                let mut acc = 0f32;
                for k in lo..=hi {
                    acc += w[k] * power[k];
                }
                let l = acc.max(LOG_FLOOR).log10();
                max_log = max_log.max(l);
                row.push(l);
            }
        }

        let floor = max_log - DYNAMIC_RANGE;
        for row in &mut out {
            for v in row.iter_mut() {
                *v = (v.max(floor) + 4.0) / 4.0;
            }
        }
        out
    }
}

/// The Smart Turn window: keep the last `max_s` seconds of `samples`, or, if
/// the audio is shorter, LEFT-pad it with zeros so the speech sits at the end.
pub fn prepare_turn_audio(samples: &[f32], max_s: f32) -> Vec<f32> {
    let window = (max_s * SAMPLE_RATE as f32).round().max(0.0) as usize;
    if samples.len() >= window {
        samples[samples.len() - window..].to_vec()
    } else {
        let mut out = vec![0.0; window - samples.len()];
        out.extend_from_slice(samples);
        out
    }
}

/// Zero-mean, unit-variance over all samples (population variance, sums in f64).
fn normalize(samples: &[f32]) -> Vec<f32> {
    let n = samples.len() as f64;
    let mean = samples.iter().map(|&x| x as f64).sum::<f64>() / n;
    let var = samples
        .iter()
        .map(|&x| (x as f64 - mean).powi(2))
        .sum::<f64>()
        / n;
    let scale = 1.0 / (var + NORM_EPS).sqrt();
    samples
        .iter()
        .map(|&x| ((x as f64 - mean) * scale) as f32)
        .collect()
}

/// numpy `mode="reflect"` index (the edge sample is not repeated), valid for
/// any offset, including pads longer than the signal.
fn reflect(i: isize, n: usize) -> usize {
    if n == 1 {
        return 0;
    }
    let period = 2 * (n as isize - 1);
    let j = i.rem_euclid(period);
    if j >= n as isize {
        (period - j) as usize
    } else {
        j as usize
    }
}

fn hz_to_mel(f: f64) -> f64 {
    if f < 1000.0 {
        3.0 * f / 200.0
    } else {
        15.0 + (f / 1000.0).ln() * 27.0 / 6.4f64.ln()
    }
}

fn mel_to_hz(m: f64) -> f64 {
    if m < 15.0 {
        200.0 * m / 3.0
    } else {
        1000.0 * (6.4f64.ln() / 27.0 * (m - 15.0)).exp()
    }
}

/// Slaney-scale, Slaney-normalized mel filters over 0–8000 Hz, computed in
/// f64 and stored as f32 (same as `librosa.filters.mel(sr=16000, n_fft=400,
/// n_mels=80)`).
fn slaney_mel_filters() -> Vec<Vec<f32>> {
    let max_mel = hz_to_mel(SAMPLE_RATE as f64 / 2.0);
    let pts: Vec<f64> = (0..N_MELS + 2)
        .map(|i| mel_to_hz(i as f64 * max_mel / (N_MELS + 1) as f64))
        .collect();
    let bin_hz = SAMPLE_RATE as f64 / N_FFT as f64;
    (0..N_MELS)
        .map(|m| {
            let enorm = 2.0 / (pts[m + 2] - pts[m]);
            (0..N_BINS)
                .map(|k| {
                    let f = bin_hz * k as f64;
                    let lower = (f - pts[m]) / (pts[m + 1] - pts[m]);
                    let upper = (pts[m + 2] - f) / (pts[m + 2] - pts[m + 1]);
                    (lower.min(upper).max(0.0) * enorm) as f32
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflect_matches_numpy() {
        // np.pad([0,1,2,3], 3, mode="reflect") -> [3,2,1,0,1,2,3,2,1,0]
        let got: Vec<usize> = (-3..7).map(|i| reflect(i, 4)).collect();
        assert_eq!(got, vec![3, 2, 1, 0, 1, 2, 3, 2, 1, 0]);
        assert_eq!(reflect(-5, 1), 0);
    }

    #[test]
    fn mel_scale_round_trips() {
        for f in [0.0, 500.0, 1000.0, 4000.0, 8000.0] {
            assert!((mel_to_hz(hz_to_mel(f)) - f).abs() < 1e-6);
        }
    }
}
