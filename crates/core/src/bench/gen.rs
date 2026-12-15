//! Synthetic speech: macOS `say` renders each segment, `afconvert` makes it 16 kHz mono
//! PCM16, and the segments are joined with exact silences so the truth offsets hold.

use super::truth::{LEAD_MS, Spec, TAIL_MS, Truth, load_specs};
use anyhow::{Context, Result, bail, ensure};
use std::path::Path;
use std::process::Command;

/// Samples per millisecond at the 16 kHz bench rate.
const SAMPLES_PER_MS: usize = 16;
const SAMPLE_RATE: u32 = 16_000;

/// Joins `segs` into one buffer: [`LEAD_MS`] of silence, each segment followed by
/// `pauses_ms[i]` of silence, then [`TAIL_MS`] of silence. 16 kHz mono, so a time of `t`
/// ms is sample `t * 16`.
///
/// # Panics
/// If `pauses_ms` does not have one entry per segment.
pub fn concat_with_silence(segs: &[Vec<i16>], pauses_ms: &[u32]) -> Vec<i16> {
    assert_eq!(segs.len(), pauses_ms.len(), "one pause per segment");
    let speech: usize = segs.iter().map(Vec::len).sum();
    let pauses: usize = pauses_ms.iter().map(|&p| p as usize * SAMPLES_PER_MS).sum();
    let mut out =
        Vec::with_capacity((LEAD_MS + TAIL_MS) as usize * SAMPLES_PER_MS + speech + pauses);
    out.resize(LEAD_MS as usize * SAMPLES_PER_MS, 0);
    for (seg, &pause) in segs.iter().zip(pauses_ms) {
        out.extend_from_slice(seg);
        out.resize(out.len() + pause as usize * SAMPLES_PER_MS, 0);
    }
    out.resize(out.len() + TAIL_MS as usize * SAMPLES_PER_MS, 0);
    out
}

/// Renders every spec in `specs` (a JSONL file) into `out`: `{id}.wav` (16 kHz mono i16)
/// and `{id}.truth.json`. Needs macOS `say` and `afconvert`; `say -o` writes a file and
/// plays nothing.
pub fn gen_audio(specs: &Path, out: &Path) -> Result<Vec<Truth>> {
    let specs = load_specs(specs)?;
    std::fs::create_dir_all(out).with_context(|| format!("create {}", out.display()))?;
    let scratch = out.join(format!(".gen-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    let result = specs
        .iter()
        .map(|spec| gen_one(spec, &scratch, out))
        .collect();
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

fn gen_one(spec: &Spec, scratch: &Path, out: &Path) -> Result<Truth> {
    let mut segs = Vec::with_capacity(spec.segments.len());
    for (i, seg) in spec.segments.iter().enumerate() {
        let aiff = scratch.join("seg.aiff");
        let wav = scratch.join("seg.wav");
        // text and voice are single argv elements, never a shell string
        run(
            Command::new("say")
                .args(["-v", &spec.voice, "-o"])
                .arg(&aiff)
                .arg("--")
                .arg(&seg.text),
            &format!("say ({} segment {i})", spec.id),
        )?;
        run(
            Command::new("afconvert")
                .args(["-f", "WAVE", "-d", "LEI16@16000", "-c", "1"])
                .arg(&aiff)
                .arg(&wav),
            &format!("afconvert ({} segment {i})", spec.id),
        )?;
        let mut samples = read_wav(&wav)?;
        // whole milliseconds, so truth offsets are exactly samples / 16
        samples.resize(samples.len().div_ceil(SAMPLES_PER_MS) * SAMPLES_PER_MS, 0);
        segs.push(samples);
    }
    let seg_ms: Vec<u64> = segs
        .iter()
        .map(|s| (s.len() / SAMPLES_PER_MS) as u64)
        .collect();
    let pauses: Vec<u32> = spec.segments.iter().map(|s| s.pause_after_ms).collect();
    let truth = Truth::from_durations(spec, &seg_ms);
    write_wav(
        &out.join(format!("{}.wav", spec.id)),
        &concat_with_silence(&segs, &pauses),
    )?;
    let json = serde_json::to_string_pretty(&truth)?;
    std::fs::write(out.join(format!("{}.truth.json", spec.id)), json)?;
    Ok(truth)
}

fn run(cmd: &mut Command, what: &str) -> Result<()> {
    let output = cmd.output().with_context(|| format!("start {what}"))?;
    if !output.status.success() {
        bail!(
            "{what} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn read_wav(path: &Path) -> Result<Vec<i16>> {
    let mut reader =
        hound::WavReader::open(path).with_context(|| format!("open {}", path.display()))?;
    let spec = reader.spec();
    ensure!(
        spec.channels == 1
            && spec.sample_rate == SAMPLE_RATE
            && spec.bits_per_sample == 16
            && spec.sample_format == hound::SampleFormat::Int,
        "{}: expected 16 kHz mono PCM16, got {spec:?}",
        path.display()
    );
    Ok(reader.samples::<i16>().collect::<Result<_, _>>()?)
}

fn write_wav(path: &Path, samples: &[i16]) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)
        .with_context(|| format!("create {}", path.display()))?;
    for &s in samples {
        writer.write_sample(s)?;
    }
    writer.finalize()?;
    Ok(())
}
