//! The bench: ground-truth layout, silence concatenation, the early cut-in rate, and the
//! runner (`bench_run`) on scripted ears, a fake driver and a fake decider.

use serde_json::json;
use std::path::PathBuf;
use wingsuit_core::bench::{
    Spec, SpecSegment, Truth, concat_with_silence, early_cut_in_rate, early_cut_in_rate_with,
    gen_audio, load_specs, truth_marks,
};
use wingsuit_trace::names;
use wingsuit_trace::span::Span;

const MS: u64 = 1_000_000;

fn spec(segs: &[(&str, u32)], ends: &[usize]) -> Spec {
    Spec {
        id: "x".into(),
        voice: "Samantha".into(),
        category: "pause".into(),
        segments: segs
            .iter()
            .map(|(t, p)| SpecSegment {
                text: (*t).into(),
                pause_after_ms: *p,
            })
            .collect(),
        turn_ends_after: ends.to_vec(),
    }
}

fn span(name: &str, start_ms: u64, end_ms: u64, attrs: serde_json::Value) -> Span {
    Span {
        run: "r".into(),
        name: name.into(),
        start_ns: start_ms * MS,
        end_ns: end_ms * MS,
        utterance: None,
        agent: None,
        attrs,
    }
}

fn turn_end(ms: u64) -> Span {
    span(names::TURN_END, ms, ms, serde_json::Value::Null)
}

/// Truth marks for one file whose audio starts at `base_ms`.
fn marks(spec: &Spec, seg_ms: &[u64], base_ms: u64) -> Vec<Span> {
    truth_marks(&Truth::from_durations(spec, seg_ms), "r", base_ms * MS)
}

#[test]
fn truth_layout_pins_offsets() {
    let s = spec(
        &[("open the Q4 sheet and", 700), ("update the totals", 0)],
        &[1],
    );
    let t = Truth::from_durations(&s, &[1000, 800]);
    assert_eq!(t.id, "x");
    assert_eq!(t.segments.len(), 2);
    assert_eq!((t.segments[0].start_ms, t.segments[0].end_ms), (300, 1300));
    assert_eq!((t.segments[1].start_ms, t.segments[1].end_ms), (2000, 2800));
    assert_eq!(t.segments[1].text, "update the totals");
    assert_eq!(t.turn_ends_ms, vec![2800]);
    assert_eq!(t.pauses_ms, vec![(1300, 2000)]);
}

#[test]
fn truth_for_single_complete_segment_has_no_pause() {
    let s = spec(&[("go back", 0)], &[0]);
    let t = Truth::from_durations(&s, &[500]);
    assert_eq!(t.turn_ends_ms, vec![800]);
    assert!(t.pauses_ms.is_empty());
}

#[test]
fn truth_for_filler_has_no_turn_end_and_pauses_through_the_trailing_silence() {
    // the speaker trails off and never finishes: the last pause runs to the end of the audio
    let s = spec(&[("scroll down and", 1200)], &[]);
    let t = Truth::from_durations(&s, &[900]);
    assert!(t.turn_ends_ms.is_empty());
    assert_eq!(t.pauses_ms, vec![(1200, 1200 + 1200 + 800)]);
}

#[test]
fn truth_serialises_to_json_and_back() {
    let s = spec(&[("a", 600), ("b", 0)], &[1]);
    let t = Truth::from_durations(&s, &[100, 100]);
    let json = serde_json::to_string(&t).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["id"], "x");
    assert_eq!(v["turn_ends_ms"], json!([1100]));
    assert_eq!(v["pauses_ms"], json!([[400, 1000]]));
    assert_eq!(v["segments"][0]["text"], "a");
    assert_eq!(serde_json::from_str::<Truth>(&json).unwrap(), t);
}

#[test]
fn real_specs_file_parses_and_lays_out() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../evals/audio/specs.jsonl");
    let specs = load_specs(&path).unwrap();
    assert!(!specs.is_empty());
    for sp in &specs {
        let t = Truth::from_durations(sp, &vec![1000; sp.segments.len()]);
        assert_eq!(t.turn_ends_ms.len(), sp.turn_ends_after.len(), "{}", sp.id);
        assert_eq!(t.segments.len(), sp.segments.len());
    }
    let t021 = specs.iter().find(|s| s.id == "t021").unwrap();
    assert_eq!(t021.voice, "Karen");
    assert_eq!(t021.segments[0].pause_after_ms, 700);
    assert_eq!(t021.turn_ends_after, vec![1]);
}

#[test]
fn concat_inserts_exact_silence() {
    let a = vec![7i16; 160]; // 10 ms
    let b = vec![9i16; 32]; // 2 ms
    let out = concat_with_silence(&[a, b], &[100, 0]);
    // 300 ms lead + 10 ms + 100 ms pause + 2 ms + 800 ms tail, all at 16 samples/ms
    assert_eq!(out.len(), (300 + 10 + 100 + 2 + 800) * 16);
    assert!(out[..300 * 16].iter().all(|&s| s == 0));
    assert!(out[300 * 16..310 * 16].iter().all(|&s| s == 7));
    assert!(out[310 * 16..410 * 16].iter().all(|&s| s == 0));
    assert!(out[410 * 16..412 * 16].iter().all(|&s| s == 9));
    assert!(out[412 * 16..].iter().all(|&s| s == 0));
}

#[test]
fn concat_offsets_match_the_truth_layout() {
    let s = spec(&[("a", 700), ("b", 0)], &[1]);
    let segs = vec![vec![5i16; 1000 * 16], vec![6i16; 800 * 16]];
    let out = concat_with_silence(&segs, &[700, 0]);
    let t = Truth::from_durations(&s, &[1000, 800]);
    for (seg, v) in t.segments.iter().zip([5i16, 6]) {
        let (a, b) = (seg.start_ms as usize * 16, seg.end_ms as usize * 16);
        assert_eq!(out[a], v);
        assert_eq!(out[b - 1], v);
        assert_eq!(out[a - 1], 0);
        assert_eq!(out[b], 0);
    }
    assert_eq!(out.len(), (t.turn_ends_ms[0] as usize + 800) * 16);
}

#[test]
fn cut_in_counts_turn_end_inside_pause() {
    let s = spec(
        &[("open the Q4 sheet and", 700), ("update the totals", 0)],
        &[1],
    );
    let mut spans = marks(&s, &[1000, 800], 10_000);
    // pause is 10_000 + (1300..2000); the turn model fires in the middle of it
    spans.push(turn_end(10_000 + 1600));
    assert_eq!(early_cut_in_rate(&spans), (1, 1));
}

#[test]
fn cut_in_ignores_late_turn_end() {
    let s = spec(
        &[("open the Q4 sheet and", 700), ("update the totals", 0)],
        &[1],
    );
    let mut spans = marks(&s, &[1000, 800], 10_000);
    // a turn end just after the speaker finished (2800) is correct
    spans.push(turn_end(10_000 + 3100));
    assert_eq!(early_cut_in_rate(&spans), (0, 1));
}

#[test]
fn cut_in_tolerates_100ms_before_the_final_end_but_not_more() {
    let s = spec(&[("go back", 0)], &[0]); // final end at 800
    let mut ok = marks(&s, &[500], 0);
    ok.push(turn_end(710)); // 90 ms early: fine
    assert_eq!(early_cut_in_rate(&ok), (0, 1));
    let mut early = marks(&s, &[500], 0);
    early.push(turn_end(690)); // 110 ms early
    assert_eq!(early_cut_in_rate(&early), (1, 1));
}

#[test]
fn cut_in_counts_an_utterance_once_however_many_early_ends() {
    let s = spec(&[("a", 700), ("b", 0)], &[1]);
    let mut spans = marks(&s, &[1000, 800], 0);
    spans.push(turn_end(1500));
    spans.push(turn_end(1800));
    spans.push(turn_end(2900));
    assert_eq!(early_cut_in_rate(&spans), (1, 1));
}

fn turn_end_with(ms: u64, attrs: serde_json::Value) -> Span {
    span(names::TURN_END, ms, ms, attrs)
}

#[test]
fn cut_in_filler_counts_only_a_model_end_before_the_forced_end() {
    // The speaker trails off after "scroll down and" (speech ends at 1200) and never
    // finishes, so the pause runs through the tail.
    let s = spec(&[("scroll down and", 1200)], &[]);

    // The ears' forced end at max_silence_ms is the turn ending on time, not a cut-in.
    let mut spans = marks(&s, &[900], 0);
    spans.push(turn_end_with(1200 + 1500, json!({"forced": true})));
    assert_eq!(early_cut_in_rate(&spans), (0, 1));

    // Without the attr, an end at max_silence_ms of silence counts as forced too.
    let mut spans = marks(&s, &[900], 0);
    spans.push(turn_end(1200 + 1500));
    assert_eq!(early_cut_in_rate(&spans), (0, 1));

    // Smart Turn ending the turn inside the pause, before the forced end, is early.
    let mut spans = marks(&s, &[900], 0);
    spans.push(turn_end_with(1200 + 600, json!({"forced": false})));
    assert_eq!(early_cut_in_rate(&spans), (1, 1));

    // No turn end at all: the model correctly waited.
    assert_eq!(early_cut_in_rate(&marks(&s, &[900], 0)), (0, 1));
}

#[test]
fn cut_in_skips_forced_ends_inside_a_pause() {
    // A mid-turn pause (1300..3500) longer than max_silence_ms: the forced end at 2800 is
    // the ears doing what they were told, whatever the truth says.
    let s = spec(&[("open the sheet and", 2200), ("update it", 0)], &[1]);
    let mut spans = marks(&s, &[1000, 800], 0);
    spans.push(turn_end_with(
        2_800,
        json!({"forced": true, "audio_t_ns": 2_800 * MS}),
    ));
    assert_eq!(early_cut_in_rate(&spans), (0, 1));
}

#[test]
fn cut_in_model_end_after_max_silence_is_not_early() {
    // Not forced, but it fired after max_silence_ms of silence: not a cut-in.
    let s = spec(&[("open the sheet and", 2200), ("update it", 0)], &[1]);
    let mut spans = marks(&s, &[1000, 800], 0);
    spans.push(turn_end_with(1300 + 1600, json!({"forced": false})));
    assert_eq!(early_cut_in_rate(&spans), (0, 1));
    // The limit is the caller's: with 2 s of max silence the same end is early.
    assert_eq!(early_cut_in_rate_with(&spans, 2_000 * MS), (1, 1));
}

#[test]
fn cut_in_silence_restarts_when_the_speaker_resumes() {
    // Speech 300..1300, pause 1300..2000, speech 2000..4800 (end of turn). A model end at
    // 4000 is mid-speech: 800 ms before the end and far from the last pause, still early.
    let s = spec(&[("a", 700), ("b", 0)], &[1]);
    let mut spans = marks(&s, &[1000, 2800], 0);
    spans.push(turn_end_with(4_000, json!({"forced": false})));
    assert_eq!(early_cut_in_rate(&spans), (1, 1));
}

#[test]
fn cut_in_assigns_turn_ends_to_their_own_file() {
    let a = spec(&[("go back", 0)], &[0]); // file 0 audio at 0, final end 800, 800 ms tail
    let b = spec(&[("x", 700), ("y", 0)], &[1]); // file 1 audio at 5_000
    let mut spans = marks(&a, &[500], 0);
    spans.extend(marks(&b, &[1000, 800], 5_000));
    spans.push(turn_end(900)); // file 0, on time
    spans.push(turn_end(5_000 + 1600)); // file 1, inside its pause
    spans.push(turn_end(5_000 + 2900)); // file 1, on time
    assert_eq!(early_cut_in_rate(&spans), (1, 2));
}

#[test]
fn cut_in_is_zero_of_zero_without_truth() {
    assert_eq!(early_cut_in_rate(&[turn_end(10)]), (0, 0));
    assert_eq!(early_cut_in_rate(&[]), (0, 0));
}

#[test]
fn cut_in_groups_by_wav_whatever_the_utterance_field_says() {
    // Two WAVs whose marks carry the same `utterance` (as if a caller tagged both with the
    // speech model's id): they are still two utterances, told apart by base_ns.
    let a = spec(&[("a", 0)], &[]);
    let b = spec(&[("b", 0)], &[]);
    let mut spans = marks(&a, &[500], 0);
    spans.extend(marks(&b, &[500], 5_000));
    for s in &mut spans {
        s.utterance = Some(7);
    }
    // on time for the first WAV, 400 ms early for the second
    spans.push(turn_end(1_600));
    spans.push(turn_end(5_000 + 1_200));
    assert_eq!(early_cut_in_rate(&spans), (1, 2));
}

#[test]
fn truth_marks_use_the_span_vocabulary() {
    let s = spec(&[("a", 700), ("b", 0)], &[1]);
    let m = marks(&s, &[1000, 800], 1_000);
    assert_eq!(m.len(), 2);
    assert!(m.iter().all(|x| x.attrs["base_ns"] == json!(1_000 * MS)));
    assert!(m.iter().all(|x| x.name == names::TRUTH_UTTERANCE_END));
    // `utterance` is the speech model's utterance id elsewhere in the trace
    // (metrics joins truth to actions by it), so truth marks never fill it with a file index.
    assert!(m.iter().all(|x| x.utterance.is_none()));
    let fin = m.iter().find(|x| x.attrs["final"] == json!(true)).unwrap();
    assert_eq!((fin.start_ns, fin.end_ns), (3_800 * MS, 3_800 * MS));
    let pause = m.iter().find(|x| x.attrs["final"] == json!(false)).unwrap();
    assert_eq!((pause.start_ns, pause.end_ns), (2_300 * MS, 3_000 * MS));
}

/// Needs macOS `say` and `afconvert`; `say -o` writes a file and plays nothing.
#[test]
#[ignore = "runs say and afconvert"]
fn gen_audio_with_say() {
    let dir = tempfile::tempdir().unwrap();
    let specs = dir.path().join("specs.jsonl");
    std::fs::write(
        &specs,
        concat!(
            r#"{"id":"g1","voice":"Samantha","category":"pause","segments":[{"text":"open the sheet and","pause_after_ms":700},{"text":"update the totals $(touch pwned) \"quoted\"","pause_after_ms":0}],"turn_ends_after":[1]}"#,
            "\n"
        ),
    )
    .unwrap();
    let out = dir.path().join("out");
    let truths = gen_audio(&specs, &out).unwrap();
    assert_eq!(truths.len(), 1);
    let t = &truths[0];
    assert_eq!(t.id, "g1");
    assert_eq!(t.segments.len(), 2);
    assert_eq!(t.segments[0].start_ms, 300);
    assert_eq!(t.pauses_ms.len(), 1);
    assert_eq!(t.pauses_ms[0].0, t.segments[0].end_ms);
    assert_eq!(t.pauses_ms[0].1, t.segments[1].start_ms);

    let mut reader = hound::WavReader::open(out.join("g1.wav")).unwrap();
    let wav = reader.spec();
    assert_eq!(
        (wav.channels, wav.sample_rate, wav.bits_per_sample),
        (1, 16_000, 16)
    );
    let samples: Vec<i16> = reader.samples::<i16>().map(|s| s.unwrap()).collect();
    assert_eq!(samples.len() as u64, (t.turn_ends_ms[0] + 800) * 16);
    // speech where the truth says speech, silence in the pause
    let loud = |a: u64, b: u64| {
        samples[(a * 16) as usize..(b * 16) as usize]
            .iter()
            .any(|s| s.unsigned_abs() > 500)
    };
    assert!(loud(t.segments[0].start_ms, t.segments[0].end_ms));
    assert!(!loud(t.pauses_ms[0].0, t.pauses_ms[0].1));
    assert!(loud(t.segments[1].start_ms, t.segments[1].end_ms));

    let json: Truth =
        serde_json::from_str(&std::fs::read_to_string(out.join("g1.truth.json")).unwrap()).unwrap();
    assert_eq!(&json, t);
    // the text went to say as data, not to a shell
    assert!(!std::path::Path::new("pwned").exists());
    // no scratch files left behind
    let mut names: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, vec!["g1.truth.json", "g1.wav"]);
}

// ---------------------------------------------------------------- part B: the runner

use std::path::Path;
use wingsuit_core::bench::run::{
    self, BenchOpts, SttChoice, bench_report, bench_run, latest_bench_run, transcript_marks,
};
use wingsuit_core::runtime::EarsChoice;
use wingsuit_core::sources::TranscriptLine;
use wingsuit_ears::{ScriptedTurn, ScriptedVad};
use wingsuit_trace::metrics::MetricRow;

/// `bench_run` reads `WINGSUIT_HOME`, which is process-wide.
static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Writes `{id}.wav` (300 ms silence, `speech_ms` of tone, 800 ms silence) and its truth.
fn fixture(dir: &Path, id: &str, text: &str, speech_ms: u64) -> Truth {
    let mut s = spec(&[(text, 0)], &[0]);
    s.id = id.into();
    let truth = Truth::from_durations(&s, &[speech_ms]);
    let tone: Vec<i16> = (0..speech_ms * 16)
        .map(|i| if i % 32 < 16 { 8_000 } else { -8_000 })
        .collect();
    let samples = concat_with_silence(&[tone], &[0]);
    let wav = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(dir.join(format!("{id}.wav")), wav).unwrap();
    for x in samples {
        w.write_sample(x).unwrap();
    }
    w.finalize().unwrap();
    std::fs::write(
        dir.join(format!("{id}.truth.json")),
        serde_json::to_string(&truth).unwrap(),
    )
    .unwrap();
    truth
}

fn row<'a>(rows: &'a [MetricRow], metric: &str) -> Option<&'a MetricRow> {
    rows.iter().find(|r| r.metric == metric)
}

#[tokio::test]
async fn bench_run_scripted_produces_end_of_turn_rows() {
    let _env = ENV.lock().await;
    let home = tempfile::tempdir().unwrap();
    // SAFETY: every test that touches the environment holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let fixtures = tempfile::tempdir().unwrap();
    fixture(fixtures.path(), "a1", "click the reply button", 800);
    std::fs::write(
        home.path().join("config.toml"),
        "[bar]\ncursor_speed_ms = 0\n",
    )
    .unwrap();

    // 300 ms of silence is frames 0..=9; the tone is voiced for 25 frames; then silence.
    // The turn model says "done" at the first pause.
    let mut vad = vec![0.0; 10];
    vad.extend([0.9; 25]);
    vad.push(0.0);
    let run_id = bench_run(BenchOpts {
        dir: fixtures.path().to_path_buf(),
        stt: SttChoice::None,
        realtime: false,
        decide: false,
        ears: EarsChoice::Scripted(
            Box::new(ScriptedVad::new(vad)),
            Box::new(ScriptedTurn::new(vec![1.0])),
        ),
        transcriber: None,
    })
    .await
    .unwrap();
    assert!(run_id.starts_with(run::RUN_PREFIX), "{run_id}");

    let db = home.path().join("traces.db");
    let spans = wingsuit_trace::sqlite::load(&db, Some(&run_id)).unwrap();
    assert!(spans.iter().all(|s| s.run == run_id));
    let report = bench_report(&spans);
    let rows = &report.latency;

    let eot = row(rows, "end_of_turn").expect("an end_of_turn row");
    assert_eq!(eot.n, 1, "{rows:?}");
    assert!(eot.p50_ms >= 0.0 && eot.p50_ms < 500.0, "{eot:?}");

    let cut = &report.rates[0];
    assert_eq!(cut.metric, "early_cut_in");
    assert_eq!((cut.n, cut.count, cut.pct), (1, 0, 0.0));
    assert_eq!(cut.target_pct, Some(5.0));

    // The truth is tied to the ears' utterance for that WAV.
    let fin = spans
        .iter()
        .find(|s| s.name == names::TRUTH_UTTERANCE_END && s.attrs["final"] == json!(true))
        .expect("a final truth mark");
    let start = spans
        .iter()
        .find(|s| s.name == names::VAD_SPEECH_START)
        .expect("vad.speech_start");
    assert_eq!(fin.utterance, start.utterance);
    assert!(fin.start_ns > start.start_ns);

    // The text went through the runtime as typed, and the fake driver acted on it.
    let typed = spans
        .iter()
        .filter(|s| s.name == run::TYPED_MARK)
        .collect::<Vec<_>>();
    assert_eq!(typed.len(), 1);
    assert_eq!(typed[0].attrs["text"], json!("click the reply button"));
    let click = row(rows, "typed_click").expect("a typed_click row");
    assert_eq!(click.n, 1);
    assert!(spans.iter().any(|s| s.name == names::DRIVER_ACTION));
    // How the run was made is on record.
    let meta = spans
        .iter()
        .find(|s| s.name == run::RUN_MARK)
        .expect("bench.run");
    assert_eq!(meta.attrs["stt"], json!("none"));
    assert_eq!(meta.attrs["decide"], json!(false));
    assert_eq!(meta.attrs["files"], json!(1));
    assert_eq!(meta.attrs["max_silence_ms"], json!(1500));
    // The glide is pinned to the built-in default whatever the user's config says (this
    // home's config sets 0), so typed_click is comparable across machines.
    assert_eq!(meta.attrs["cursor_speed_ms"], json!(180));
}

#[tokio::test]
async fn bench_run_lays_wavs_out_in_time_order_with_their_own_base() {
    let _env = ENV.lock().await;
    let home = tempfile::tempdir().unwrap();
    // SAFETY: every test that touches the environment holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let fixtures = tempfile::tempdir().unwrap();
    fixture(fixtures.path(), "b2", "go back", 500);
    fixture(fixtures.path(), "b1", "new tab", 500);
    let run_id = bench_run(BenchOpts {
        dir: fixtures.path().to_path_buf(),
        stt: SttChoice::None,
        realtime: false,
        decide: false,
        ears: EarsChoice::Off,
        transcriber: None,
    })
    .await
    .unwrap();
    let spans =
        wingsuit_trace::sqlite::load(&home.path().join("traces.db"), Some(&run_id)).unwrap();
    let finals: Vec<&Span> = spans
        .iter()
        .filter(|s| s.name == names::TRUTH_UTTERANCE_END)
        .collect();
    assert_eq!(finals.len(), 2);
    let bases: Vec<u64> = finals
        .iter()
        .map(|s| s.attrs["base_ns"].as_u64().unwrap())
        .collect();
    assert!(bases[0] < bases[1], "one base per WAV, in time order");
    // b1 sorts first; each WAV (1.6 s) and its silence padding end before the next starts
    assert!(bases[1] - bases[0] >= 1_600 * MS);
    let typed: Vec<_> = spans
        .iter()
        .filter(|s| s.name == run::TYPED_MARK)
        .map(|s| s.attrs["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(typed, ["new tab", "go back"]);
    // without ears there is nothing to cut in: no utterance has a turn.end, none is early
    assert_eq!(early_cut_in_rate(&spans), (0, 2));
}

#[tokio::test]
async fn bench_run_refuses_an_empty_dir() {
    let _env = ENV.lock().await;
    let home = tempfile::tempdir().unwrap();
    // SAFETY: every test that touches the environment holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let fixtures = tempfile::tempdir().unwrap();
    let err = bench_run(BenchOpts {
        dir: fixtures.path().to_path_buf(),
        stt: SttChoice::None,
        realtime: false,
        decide: false,
        ears: EarsChoice::Off,
        transcriber: None,
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("gen-audio"), "{err:#}");
}

/// Writes `{id}.wav` from tone segments separated by silences, and its truth.
fn two_part_fixture(dir: &Path, id: &str, seg_ms: [u64; 2], pause_ms: u32) -> Truth {
    let mut s = spec(&[("open the sheet and", pause_ms), ("update it", 0)], &[1]);
    s.id = id.into();
    let truth = Truth::from_durations(&s, &seg_ms);
    let tone = |ms: u64| -> Vec<i16> {
        (0..ms * 16)
            .map(|i| if i % 32 < 16 { 8_000 } else { -8_000 })
            .collect()
    };
    let samples = concat_with_silence(&[tone(seg_ms[0]), tone(seg_ms[1])], &[pause_ms, 0]);
    let wav = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(dir.join(format!("{id}.wav")), wav).unwrap();
    for x in samples {
        w.write_sample(x).unwrap();
    }
    w.finalize().unwrap();
    std::fs::write(
        dir.join(format!("{id}.truth.json")),
        serde_json::to_string(&truth).unwrap(),
    )
    .unwrap();
    truth
}

#[tokio::test]
async fn bench_run_ties_truth_to_each_utterance_of_a_split_wav() {
    let _env = ENV.lock().await;
    let home = tempfile::tempdir().unwrap();
    // SAFETY: every test that touches the environment holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let fixtures = tempfile::tempdir().unwrap();
    // speech 300..1100 (frames 9..34), pause 1100..1900, speech 1900..2700 (frames 59..84)
    two_part_fixture(fixtures.path(), "s1", [800, 800], 800);
    let mut vad = vec![0.0; 10];
    vad.extend([0.9; 25]);
    vad.extend([0.0; 25]);
    vad.extend([0.9; 25]);
    vad.push(0.0);
    // Smart Turn says "done" at the mid-turn pause: the WAV splits into two utterances.
    let run_id = bench_run(BenchOpts {
        dir: fixtures.path().to_path_buf(),
        stt: SttChoice::None,
        realtime: false,
        decide: false,
        ears: EarsChoice::Scripted(
            Box::new(ScriptedVad::new(vad)),
            Box::new(ScriptedTurn::new(vec![1.0])),
        ),
        transcriber: None,
    })
    .await
    .unwrap();
    let spans =
        wingsuit_trace::sqlite::load(&home.path().join("traces.db"), Some(&run_id)).unwrap();
    let starts: Vec<&Span> = spans
        .iter()
        .filter(|s| s.name == names::VAD_SPEECH_START)
        .collect();
    assert_eq!(starts.len(), 2, "two utterances in one WAV");
    let truth = |fin: bool| {
        spans
            .iter()
            .find(|s| s.name == names::TRUTH_UTTERANCE_END && s.attrs["final"] == json!(fin))
            .unwrap()
    };
    assert_eq!(truth(false).utterance, starts[0].utterance, "the pause");
    assert_eq!(truth(true).utterance, starts[1].utterance, "the true end");
    assert_eq!(bench_report(&spans).rates[0].count, 1, "a cut-in");
}

#[tokio::test]
async fn bench_run_turns_the_transcriber_output_into_stt_spans_on_the_wav_utterance() {
    let _env = ENV.lock().await;
    let home = tempfile::tempdir().unwrap();
    // SAFETY: every test that touches the environment holds `ENV`.
    unsafe { std::env::set_var("WINGSUIT_HOME", home.path()) };
    let fixtures = tempfile::tempdir().unwrap();
    fixture(fixtures.path(), "t1", "go back", 800);
    // A stand-in for `Wingsuit --transcribe-file`: prints JSONL and touches nothing.
    let bin = fixtures.path().join("transcriber.sh");
    std::fs::write(
        &bin,
        "#!/bin/sh\n\
         printf '%s\\n' '{\"t_ms\":500,\"text\":\"go\",\"final\":false}' \
                     '{\"t_ms\":1200,\"text\":\"go back\",\"final\":true}'\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(&bin).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&bin, perms).unwrap();
    let mut vad = vec![0.0; 10];
    vad.extend([0.9; 25]);
    vad.push(0.0);
    let run_id = bench_run(BenchOpts {
        dir: fixtures.path().to_path_buf(),
        stt: SttChoice::AppleFile,
        realtime: false,
        decide: false,
        ears: EarsChoice::Scripted(
            Box::new(ScriptedVad::new(vad)),
            Box::new(ScriptedTurn::new(vec![1.0])),
        ),
        transcriber: Some(bin),
    })
    .await
    .unwrap();
    let spans =
        wingsuit_trace::sqlite::load(&home.path().join("traces.db"), Some(&run_id)).unwrap();
    let start = spans
        .iter()
        .find(|s| s.name == names::VAD_SPEECH_START)
        .unwrap();
    let stt: Vec<&Span> = spans
        .iter()
        .filter(|s| s.name.starts_with("stt."))
        .collect();
    assert_eq!(stt.len(), 3, "first_partial, partial, final: {stt:?}");
    assert!(
        stt.iter().all(|s| s.utterance == start.utterance),
        "{stt:?}"
    );
    let base = spans
        .iter()
        .find(|s| s.name == names::TRUTH_UTTERANCE_END)
        .unwrap()
        .attrs["base_ns"]
        .as_u64()
        .unwrap();
    let fp = stt
        .iter()
        .find(|s| s.name == names::STT_FIRST_PARTIAL)
        .unwrap();
    assert_eq!(fp.start_ns, base + 500 * MS);
    let report = bench_report(&spans);
    assert!(
        row(&report.latency, "first_partial").is_some(),
        "{report:?}"
    );
}

#[test]
fn cut_in_times_turn_end_by_audio_time() {
    // The speaker pauses at 1300..2000. The decision landed at 2050 (after the pause, before
    // the 2800 end by 750 ms) but the audio it decided on is at 1500, inside the pause.
    let s = spec(&[("a", 700), ("b", 0)], &[1]);
    let mut spans = marks(&s, &[1000, 800], 0);
    let mut end = turn_end(2_750);
    end.attrs = json!({ "audio_t_ns": 1_500 * MS });
    spans.push(end);
    assert_eq!(early_cut_in_rate(&spans), (1, 1));
    // and a late decision on audio after the true end is on time
    let mut spans = marks(&s, &[1000, 800], 0);
    let mut end = turn_end(1_500);
    end.attrs = json!({ "audio_t_ns": 2_850 * MS });
    spans.push(end);
    assert_eq!(early_cut_in_rate(&spans), (0, 1));
}

/// Four one-segment WAVs, one of them cut 300 ms early: 25%.
fn quarter_early() -> Vec<Span> {
    let a = spec(&[("a", 0)], &[0]);
    let mut spans = marks(&a, &[500], 0); // ends at 800
    spans.extend(marks(&a, &[500], 5_000)); // ends at 5_800
    spans.extend(marks(&a, &[500], 10_000)); // ends at 10_800
    spans.extend(marks(&a, &[500], 15_000)); // ends at 15_800
    spans.push(turn_end(900));
    spans.push(turn_end(5_500)); // 300 ms early
    spans.push(turn_end(10_850));
    spans.push(turn_end(15_810));
    spans
}

#[test]
fn report_puts_early_cut_in_in_its_own_percent_section() {
    let report = bench_report(&quarter_early());
    assert!(
        row(&report.latency, "early_cut_in").is_none(),
        "a rate is never a latency row: {:?}",
        report.latency
    );
    let cut = report
        .rates
        .iter()
        .find(|r| r.metric == "early_cut_in")
        .expect("an early_cut_in rate");
    assert_eq!((cut.n, cut.count), (4, 1));
    assert_eq!(cut.pct, 25.0);
    assert_eq!(cut.target_pct, Some(5.0));
    // no truth, no rate
    assert!(bench_report(&[turn_end(1)]).rates.is_empty());
}

#[test]
fn report_json_carries_the_unit_of_every_row() {
    let mut spans = quarter_early();
    spans.push(span(run::TYPED_MARK, 0, 0, json!({})));
    let v = bench_report(&spans).to_json();
    let rates = v["rates"].as_array().expect("a rates array");
    let cut = rates
        .iter()
        .find(|r| r["metric"] == "early_cut_in")
        .expect("early_cut_in");
    assert_eq!(cut["pct"], 25.0);
    assert_eq!(cut["target_pct"], 5.0);
    assert!(
        rates
            .iter()
            .all(|r| r["unit"] == "pct" && r.get("p50_ms").is_none()),
        "every rate row says pct: {v}"
    );
    let latency = v["latency"].as_array().expect("a latency array");
    assert!(
        latency.iter().all(|r| r["unit"] == "ms"),
        "every latency row says ms: {v}"
    );
    assert!(latency.iter().all(|r| r["metric"] != "early_cut_in"), "{v}");
}

#[test]
fn report_table_and_dashboard_show_the_rate_as_a_percentage() {
    let report = bench_report(&quarter_early());
    let table = report.table();
    let line = table
        .lines()
        .find(|l| l.starts_with("early_cut_in"))
        .expect("an early_cut_in line");
    assert!(line.contains("25.0%") && line.contains("5.0%"), "{table}");
    let header = table
        .lines()
        .take_while(|l| !l.starts_with("early_cut_in"))
        .last()
        .unwrap();
    assert!(
        header.contains("pct") && !header.contains("_ms"),
        "the rate has its own header: {table}"
    );

    let html = report.dashboard_html("Wingsuit latency", "run r");
    let rate_table = &html[html.find("(%)").expect("a percent header")..];
    assert!(rate_table.contains("early_cut_in"), "{html}");
    assert!(rate_table.contains("25.0%"), "{html}");
    let ms_table = &html[..html.find("(%)").unwrap()];
    assert!(
        !ms_table.contains("early_cut_in"),
        "not in the ms table: {html}"
    );
    assert!(
        rate_table.contains("class=\"bad\""),
        "25% misses the 5% target"
    );
}

#[test]
fn report_drops_the_decision_row_when_the_decider_was_the_instant_fake() {
    let decide = |ms: u64| span(names::DECIDE, ms, ms, json!({}));
    let meta = |decide: bool| {
        span(
            run::RUN_MARK,
            0,
            0,
            json!({"stt": "none", "decide": decide, "realtime": false, "files": 1}),
        )
    };
    let report = bench_report(&[meta(false), decide(10), decide(20)]);
    assert!(row(&report.latency, "decision").is_none(), "{report:?}");
    assert!(
        report.notes.iter().any(|n| n.contains("decision")),
        "{:?}",
        report.notes
    );
    // a live decider's row stays
    let report = bench_report(&[meta(true), decide(10), decide(20)]);
    assert!(row(&report.latency, "decision").is_some(), "{report:?}");
    // and the table prints the notes
    let report = bench_report(&[meta(false), decide(10)]);
    assert!(report.table().contains("decision"), "{}", report.table());
}

#[test]
fn report_uses_the_max_silence_the_run_recorded() {
    // A model end 1600 ms into a pause: past the default 1500 ms (not early), inside a run
    // that recorded 2000 ms (early).
    let s = spec(&[("open the sheet and", 2200), ("update it", 0)], &[1]);
    let mut spans = marks(&s, &[1000, 800], 0);
    spans.push(turn_end_with(1300 + 1600, json!({"forced": false})));
    assert_eq!(bench_report(&spans).rates[0].count, 0);
    spans.push(span(run::RUN_MARK, 0, 0, json!({"max_silence_ms": 2000})));
    assert_eq!(bench_report(&spans).rates[0].count, 1);
}

#[test]
fn typed_click_runs_from_the_typed_mark_to_the_first_action_after_it() {
    let typed = |ms: u64| span(run::TYPED_MARK, ms, ms, json!({"text": "x"}));
    let action = |ms: u64| span(names::DRIVER_ACTION, ms, ms + 5, json!({}));
    let spans = vec![
        typed(1_000),
        action(1_040),
        action(1_090),
        typed(2_000), // no action before the next typed mark
        typed(3_000),
        action(3_010),
    ];
    let rows = bench_report(&spans).latency;
    let click = row(&rows, "typed_click").unwrap();
    assert_eq!(click.n, 2);
    assert_eq!((click.p50_ms, click.p95_ms), (10.0, 40.0));
}

#[test]
fn transcript_lines_become_stt_spans() {
    let lines = vec![
        TranscriptLine {
            t_ms: 30,
            text: "  ".into(),
            r#final: false,
        },
        TranscriptLine {
            t_ms: 400,
            text: "open".into(),
            r#final: false,
        },
        TranscriptLine {
            t_ms: 600,
            text: "open the sheet".into(),
            r#final: false,
        },
        TranscriptLine {
            t_ms: 1_300,
            text: "open the sheet".into(),
            r#final: true,
        },
    ];
    let spans = transcript_marks(&lines, "r", 10_000 * MS, Some(3));
    let names_at: Vec<(&str, u64)> = spans
        .iter()
        .map(|s| (s.name.as_str(), s.start_ns / MS))
        .collect();
    assert_eq!(
        names_at,
        [
            (names::STT_FIRST_PARTIAL, 10_400),
            (names::STT_PARTIAL, 10_400),
            (names::STT_PARTIAL, 10_600),
            (names::STT_FINAL, 11_300),
        ]
    );
    assert!(spans.iter().all(|s| s.utterance == Some(3) && s.run == "r"));
}

#[test]
fn latest_bench_run_skips_other_runs() {
    let runs = vec![
        ("bench-200".to_string(), 5),
        ("run-900".to_string(), 3),
        ("bench-1000".to_string(), 7),
        ("bench-30".to_string(), 1),
    ];
    assert_eq!(latest_bench_run(&runs).as_deref(), Some("bench-1000"));
    assert_eq!(latest_bench_run(&[("run-1".into(), 1)]), None);
}

// ---------------------------------------------------------------- true turn ends

use wingsuit_core::bench::{TrueEnd, true_ends};

fn forced_end(ms: u64) -> Span {
    turn_end_with(ms, json!({ "forced": true }))
}

#[test]
fn true_ends_time_the_first_turn_end_after_each_real_end() {
    // Pause at 1300..2000, true end at 2800. The cut-in at 1600 is not the
    // decision on the true end; the turn end at 3000 is, 200 ms late.
    let s = spec(&[("a", 700), ("b", 0)], &[1]);
    let mut spans = marks(&s, &[1000, 800], 0);
    spans.push(turn_end(1600));
    spans.push(turn_end(3000));
    spans.push(turn_end(3500));
    assert_eq!(
        true_ends(&spans),
        vec![TrueEnd {
            latency_ms: 200.0,
            forced: false
        }]
    );
}

#[test]
fn true_ends_use_the_decision_time_and_flag_forced_ends() {
    // The span start is when the decision was available (audio + inference);
    // a forced end is flagged.
    let s = spec(&[("go back", 0)], &[0]); // final end at 800
    let mut spans = marks(&s, &[500], 0);
    let mut end = forced_end(2_310);
    end.attrs["audio_t_ns"] = json!(2_304 * MS);
    spans.push(end);
    assert_eq!(
        true_ends(&spans),
        vec![TrueEnd {
            latency_ms: 1_510.0,
            forced: true
        }]
    );
}

#[test]
fn true_ends_accept_the_100ms_tolerance_and_skip_fillers_and_other_files() {
    // 90 ms before the true end counts as deciding it.
    let s = spec(&[("go back", 0)], &[0]);
    let mut spans = marks(&s, &[500], 0); // final end at 800
    spans.push(turn_end(710));
    assert_eq!(true_ends(&spans)[0].latency_ms, -90.0);

    // A filler has no true end; a turn end in the next file does not decide
    // this file's end.
    let filler = spec(&[("scroll down and", 1200)], &[]);
    let mut spans = marks(&filler, &[900], 0);
    spans.extend(marks(&s, &[500], 5_000)); // final end at 5_800
    spans.push(turn_end(2_700));
    spans.extend(marks(&s, &[500], 10_000));
    spans.push(turn_end(10_900)); // the third file's end
    let got = true_ends(&spans);
    assert_eq!(
        got,
        vec![TrueEnd {
            latency_ms: 100.0,
            forced: false
        }],
        "only the third file's end is decided"
    );
}

#[test]
fn report_has_true_end_latency_and_forced_true_end_rate() {
    let a = spec(&[("a", 0)], &[0]);
    let mut spans = marks(&a, &[500], 0); // ends at 800
    spans.extend(marks(&a, &[500], 5_000)); // ends at 5_800
    spans.push(turn_end(1_100));
    spans.push(forced_end(7_300));
    let report = bench_report(&spans);
    let r = row(&report.latency, "end_of_turn_true").expect("an end_of_turn_true row");
    assert_eq!(r.n, 2);
    assert_eq!(r.p50_ms, 300.0);
    assert_eq!(r.p95_ms, 1_500.0);
    assert_eq!(r.target_ms, Some(500.0));
    let forced = report
        .rates
        .iter()
        .find(|r| r.metric == "forced_true_end")
        .expect("a forced_true_end rate");
    assert_eq!((forced.n, forced.count, forced.pct), (2, 1, 50.0));
    assert_eq!(forced.target_pct, None);
}
