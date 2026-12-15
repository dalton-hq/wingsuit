//! Task 29: file sources (WAV audio and `--transcribe-file` JSONL transcripts).

use std::path::Path;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio::time::timeout;
use wingsuit_core::sources::{
    SourceError, TranscriptLine, play_audio, play_transcript, read_transcript, read_wav_chunks,
};
use wingsuit_proto::frame::AudioChunk;
use wingsuit_proto::messages::ShellMsg;

const T: Duration = Duration::from_secs(3);
const MS: u64 = 1_000_000;

fn write_wav(path: &Path, rate: u32, channels: u16, bits: u16, n: usize) {
    let spec = hound::WavSpec {
        channels,
        sample_rate: rate,
        bits_per_sample: bits,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..n * channels as usize {
        if bits == 16 {
            w.write_sample((i % 1000) as i16 - 500).unwrap();
        } else {
            w.write_sample((i % 1000) as i32 - 500).unwrap();
        }
    }
    w.finalize().unwrap();
}

async fn drain<X>(mut rx: mpsc::Receiver<X>) -> Vec<X> {
    let mut out = Vec::new();
    while let Some(x) = timeout(T, rx.recv()).await.expect("source stalled") {
        out.push(x);
    }
    out
}

#[tokio::test]
async fn wav_chunks_512_with_32ms_spacing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("speech.wav");
    let n = 512 * 3 + 100;
    write_wav(&path, 16_000, 1, 16, n);

    let base = 5_000 * MS;
    let chunks = read_wav_chunks(&path, base).unwrap();
    assert_eq!(chunks.len(), 4);
    for (k, c) in chunks.iter().enumerate() {
        assert_eq!(c.samples.len(), 512, "chunk {k}");
        assert_eq!(c.t_ns, base + k as u64 * 32 * MS, "chunk {k}");
    }
    // Samples keep their order; the last chunk is padded with silence.
    let flat: Vec<i16> = chunks.iter().flat_map(|c| c.samples.clone()).collect();
    for (i, s) in flat.iter().enumerate().take(n) {
        assert_eq!(*s, (i % 1000) as i16 - 500, "sample {i}");
    }
    assert!(flat[n..].iter().all(|&s| s == 0));

    // Played as fast as possible, every chunk arrives in order.
    let (tx, rx) = mpsc::channel(4);
    let player = tokio::spawn(play_audio(chunks.clone(), false, tx));
    assert_eq!(drain(rx).await, chunks);
    timeout(T, player).await.unwrap().unwrap();
}

#[tokio::test]
async fn play_audio_realtime_paces_like_a_mic() {
    let chunks: Vec<AudioChunk> = (0..4)
        .map(|k| AudioChunk {
            t_ns: k * 32 * MS,
            samples: vec![0; 512],
        })
        .collect();
    let (tx, mut rx) = mpsc::channel(8);
    let started = Instant::now();
    let player = tokio::spawn(play_audio(chunks, true, tx));
    let mut arrivals = Vec::new();
    while let Some(c) = timeout(T, rx.recv()).await.unwrap() {
        arrivals.push((c.t_ns, started.elapsed()));
    }
    timeout(T, player).await.unwrap().unwrap();
    assert_eq!(arrivals.len(), 4);
    // Each chunk arrives once its 32 ms have been "recorded".
    for (k, (_, at)) in arrivals.iter().enumerate() {
        let due = Duration::from_millis(32 * (k as u64 + 1));
        assert!(*at >= due, "chunk {k} at {at:?}, before {due:?}");
    }
    assert!(arrivals[3].1 < Duration::from_secs(2));

    // A dropped receiver stops the player.
    let (tx, rx) = mpsc::channel(1);
    drop(rx);
    let chunks = vec![
        AudioChunk {
            t_ns: 0,
            samples: vec![0; 512]
        };
        100
    ];
    timeout(T, play_audio(chunks, true, tx))
        .await
        .expect("player must stop when nobody listens");
}

#[test]
fn rejects_44k_wav() {
    let dir = tempfile::tempdir().unwrap();

    let p = dir.path().join("cd.wav");
    write_wav(&p, 44_100, 1, 16, 1000);
    assert!(matches!(
        read_wav_chunks(&p, 0),
        Err(SourceError::Format { .. })
    ));

    let p = dir.path().join("stereo.wav");
    write_wav(&p, 16_000, 2, 16, 1000);
    assert!(matches!(
        read_wav_chunks(&p, 0),
        Err(SourceError::Format { .. })
    ));

    let p = dir.path().join("pcm24.wav");
    write_wav(&p, 16_000, 1, 24, 1000);
    assert!(matches!(
        read_wav_chunks(&p, 0),
        Err(SourceError::Format { .. })
    ));

    let p = dir.path().join("missing.wav");
    assert!(read_wav_chunks(&p, 0).is_err());
}

const JSONL: &str = r#"{"t_ms": 0, "text": "open", "final": false}
{"t_ms": 240, "text": "open the", "final": false}

{"t_ms": 900, "text": "Open the Q4 sheet.", "final": true}
{"t_ms": 1500, "text": "update", "final": false, "words": []}
{"t_ms": 2100, "text": "Update the totals.", "final": true}
"#;

#[tokio::test]
async fn transcript_jsonl_parses_and_numbers_utterances() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    std::fs::write(&path, JSONL).unwrap();

    let lines = read_transcript(&path).unwrap();
    let line = |t_ms, text: &str, fin| TranscriptLine {
        t_ms,
        text: text.into(),
        r#final: fin,
    };
    assert_eq!(
        lines,
        vec![
            line(0, "open", false),
            line(240, "open the", false),
            line(900, "Open the Q4 sheet.", true),
            line(1500, "update", false),
            line(2100, "Update the totals.", true),
        ]
    );

    let base = 7_000 * MS;
    let (tx, rx) = mpsc::channel(2);
    let player = tokio::spawn(play_transcript(lines, base, false, tx));
    let msgs = drain(rx).await;
    timeout(T, player).await.unwrap().unwrap();

    let partial = |utterance, text: &str, t_ms: u64| ShellMsg::TranscriptPartial {
        utterance,
        text: text.into(),
        t_ns: base + t_ms * MS,
    };
    let fin = |utterance, text: &str, t_ms: u64| ShellMsg::TranscriptFinal {
        utterance,
        text: text.into(),
        t_ns: base + t_ms * MS,
    };
    assert_eq!(
        msgs,
        vec![
            partial(1, "open", 0),
            partial(1, "open the", 240),
            fin(1, "Open the Q4 sheet.", 900),
            partial(2, "update", 1500),
            fin(2, "Update the totals.", 2100),
        ]
    );
}

#[tokio::test]
async fn play_transcript_realtime_paces_by_t_ms() {
    let lines = vec![
        TranscriptLine {
            t_ms: 0,
            text: "a".into(),
            r#final: false,
        },
        TranscriptLine {
            t_ms: 60,
            text: "a b".into(),
            r#final: false,
        },
        TranscriptLine {
            t_ms: 120,
            text: "A b.".into(),
            r#final: true,
        },
    ];
    let (tx, mut rx) = mpsc::channel(8);
    let started = Instant::now();
    let player = tokio::spawn(play_transcript(lines, 0, true, tx));
    let mut at = Vec::new();
    while let Some(_m) = timeout(T, rx.recv()).await.unwrap() {
        at.push(started.elapsed());
    }
    timeout(T, player).await.unwrap().unwrap();
    assert_eq!(at.len(), 3);
    assert!(at[1] >= Duration::from_millis(60), "{at:?}");
    assert!(at[2] >= Duration::from_millis(120), "{at:?}");
    assert!(at[2] < Duration::from_secs(2), "{at:?}");
}

#[test]
fn bad_transcript_line_names_its_line() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    std::fs::write(
        &path,
        "{\"t_ms\": 0, \"text\": \"ok\", \"final\": false}\n{\"t_ms\": \"soon\"}\n",
    )
    .unwrap();
    match read_transcript(&path) {
        Err(SourceError::Json { line, .. }) => assert_eq!(line, 2),
        other => panic!("expected a line-2 JSON error, got {other:?}"),
    }
}
