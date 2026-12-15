//! File sources that stand in for the shell's microphone and transcriber: a WAV file as
//! audio chunks, and the JSONL that `Wingsuit --transcribe-file` prints as transcript
//! messages. Used by tests, replay and the bench.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::ShellMsg;

pub const SAMPLE_RATE: u32 = 16_000;
/// Samples per chunk: 32 ms at 16 kHz, the size the shell sends and Silero takes.
pub const CHUNK_SAMPLES: usize = 512;
/// Spacing of chunk timestamps.
pub const CHUNK_NS: u64 = 32_000_000;

#[derive(Debug, Error)]
pub enum SourceError {
    #[error("{path}: need 16 kHz mono 16-bit PCM, got {got}")]
    Format { path: PathBuf, got: String },
    #[error("wav: {0}")]
    Wav(#[from] hound::Error),
    #[error("{path} line {line}: {reason}")]
    Json {
        path: PathBuf,
        line: usize,
        reason: String,
    },
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Reads a 16 kHz mono PCM16 WAV as 512-sample chunks. Chunk `k` has
/// `t_ns = base_t_ns + k × 32 ms` (the time of its first sample, as the shell stamps
/// them). The last chunk is padded with silence. Any other format is refused.
pub fn read_wav_chunks(path: &Path, base_t_ns: u64) -> Result<Vec<AudioChunk>, SourceError> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    if spec.sample_rate != SAMPLE_RATE
        || spec.channels != 1
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
    {
        return Err(SourceError::Format {
            path: path.to_path_buf(),
            got: format!(
                "{} Hz, {} channel(s), {}-bit {:?}",
                spec.sample_rate, spec.channels, spec.bits_per_sample, spec.sample_format
            ),
        });
    }
    let samples = reader.samples::<i16>().collect::<Result<Vec<_>, _>>()?;
    Ok(samples
        .chunks(CHUNK_SAMPLES)
        .enumerate()
        .map(|(k, part)| {
            let mut samples = part.to_vec();
            samples.resize(CHUNK_SAMPLES, 0);
            AudioChunk {
                t_ns: base_t_ns + k as u64 * CHUNK_NS,
                samples,
            }
        })
        .collect())
}

/// Sends `chunks` to `tx` in order. With `realtime`, each chunk goes out once its audio
/// would have been recorded (its offset from the first chunk plus 32 ms), as a microphone
/// delivers it; otherwise as fast as the receiver takes them. Stops early if the receiver
/// is dropped.
pub async fn play_audio(chunks: Vec<AudioChunk>, realtime: bool, tx: mpsc::Sender<AudioChunk>) {
    let start = Instant::now();
    let first = chunks.first().map_or(0, |c| c.t_ns);
    for chunk in chunks {
        if realtime {
            let offset = chunk.t_ns.saturating_sub(first) + CHUNK_NS;
            sleep_until(start + Duration::from_nanos(offset)).await;
        }
        if tx.send(chunk).await.is_err() {
            return;
        }
    }
}

/// One line of `Wingsuit --transcribe-file` output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptLine {
    /// Milliseconds since the start of the audio.
    pub t_ms: u64,
    pub text: String,
    pub r#final: bool,
}

/// Reads transcript JSONL. Blank lines and unknown fields are ignored.
pub fn read_transcript(path: &Path) -> Result<Vec<TranscriptLine>, SourceError> {
    let text = std::fs::read_to_string(path)?;
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, l)| {
            serde_json::from_str(l).map_err(|e| SourceError::Json {
                path: path.to_path_buf(),
                line: i + 1,
                reason: e.to_string(),
            })
        })
        .collect()
}

/// Sends `lines` as `transcript.partial` / `transcript.final` messages with
/// `t_ns = base_t_ns + t_ms`. Utterances are numbered from 1, and the number goes up after
/// each final. With `realtime`, each line goes out `t_ms` after the start. Stops early if
/// the receiver is dropped.
pub async fn play_transcript(
    lines: Vec<TranscriptLine>,
    base_t_ns: u64,
    realtime: bool,
    tx: mpsc::Sender<ShellMsg>,
) {
    let start = Instant::now();
    let mut utterance = 1;
    for line in lines {
        if realtime {
            sleep_until(start + Duration::from_millis(line.t_ms)).await;
        }
        let t_ns = base_t_ns + line.t_ms * 1_000_000;
        let msg = if line.r#final {
            ShellMsg::TranscriptFinal {
                utterance,
                text: line.text,
                t_ns,
            }
        } else {
            ShellMsg::TranscriptPartial {
                utterance,
                text: line.text,
                t_ns,
            }
        };
        if tx.send(msg).await.is_err() {
            return;
        }
        if line.r#final {
            utterance += 1;
        }
    }
}
