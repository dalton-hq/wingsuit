//! Bench pieces that need no runtime: ground-truth layout, silence concatenation and the
//! early cut-in rate. (`bench_run` tests arrive with the runner.)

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
    assert_eq!(specs.len(), 60);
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
