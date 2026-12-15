//! The bench: ground-truth layout, silence concatenation, the early cut-in rate, and the
//! runner (`bench_run`) on scripted ears, a fake driver and a fake decider.

use serde_json::json;
use std::path::PathBuf;
use wingsuit_core::bench::{
    Spec, SpecSegment, Truth, concat_with_silence, early_cut_in_rate, gen_audio, load_specs,
    truth_marks,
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

#[test]
fn cut_in_filler_never_ends_so_any_turn_end_in_its_silence_is_early() {
    let s = spec(&[("scroll down and", 1200)], &[]);
    let mut spans = marks(&s, &[900], 0);
    spans.push(turn_end(1200 + 1500)); // inside the pause
    assert_eq!(early_cut_in_rate(&spans), (1, 1));
    // no turn end at all: the model correctly waited
    assert_eq!(early_cut_in_rate(&marks(&s, &[900], 0)), (0, 1));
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
    self, BenchOpts, SttChoice, bench_run, latest_bench_run, report_rows, transcript_marks,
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
    })
    .await
    .unwrap();
    assert!(run_id.starts_with(run::RUN_PREFIX), "{run_id}");

    let db = home.path().join("traces.db");
    let spans = wingsuit_trace::sqlite::load(&db, Some(&run_id)).unwrap();
    assert!(spans.iter().all(|s| s.run == run_id));
    let rows = report_rows(&spans);

    let eot = row(&rows, "end_of_turn").expect("an end_of_turn row");
    assert_eq!(eot.n, 1, "{rows:?}");
    assert!(eot.p50_ms >= 0.0 && eot.p50_ms < 500.0, "{eot:?}");

    let cut = row(&rows, "early_cut_in").expect("an early_cut_in row");
    assert_eq!((cut.n, cut.p50_ms, cut.target_ms), (1, 0.0, Some(5.0)));
    assert_eq!(rows.last().unwrap().metric, "early_cut_in", "appended last");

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
    let click = row(&rows, "typed_click").expect("a typed_click row");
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
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("gen-audio"), "{err:#}");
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

#[test]
fn report_appends_early_cut_in_as_a_percentage() {
    let a = spec(&[("a", 0)], &[0]);
    let mut spans = marks(&a, &[500], 0); // ends at 800
    spans.extend(marks(&a, &[500], 5_000)); // ends at 5_800
    spans.extend(marks(&a, &[500], 10_000)); // ends at 10_800
    spans.extend(marks(&a, &[500], 15_000)); // ends at 15_800
    spans.push(turn_end(900));
    spans.push(turn_end(5_500)); // 300 ms early
    spans.push(turn_end(10_850));
    spans.push(turn_end(15_810));
    let rows = report_rows(&spans);
    let cut = rows.last().unwrap();
    assert_eq!(cut.metric, "early_cut_in");
    assert_eq!(cut.n, 4);
    assert_eq!((cut.p50_ms, cut.p95_ms), (25.0, 25.0));
    assert_eq!(cut.target_ms, Some(5.0));
    // no truth, no row
    assert!(row(&report_rows(&[turn_end(1)]), "early_cut_in").is_none());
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
    let rows = report_rows(&spans);
    let click = row(&rows, "typed_click").unwrap();
    assert_eq!(click.n, 2);
    assert_eq!((click.p50_ms, click.p95_ms), (10.0, 40.0));
}

#[test]
fn transcript_lines_become_stt_spans() {
    let lines = vec![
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
