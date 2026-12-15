//! Validates the evaluation datasets under `evals/`: they parse, and they meet the counts
//! and invariants the eval runners rely on.

use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;

fn evals_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../evals")
}

fn read_jsonl(rel: &str) -> Vec<Value> {
    let path = evals_dir().join(rel);
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(i, l)| {
            serde_json::from_str(l).unwrap_or_else(|e| panic!("{rel}:{}: bad json: {e}", i + 1))
        })
        .collect()
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key]
        .as_str()
        .unwrap_or_else(|| panic!("missing string field `{key}` in {v}"))
}

fn words(text: &str) -> usize {
    text.split_whitespace().count()
}

// ---------------------------------------------------------------- Task 25

#[test]
fn audio_specs_valid() {
    let specs = read_jsonl("audio/specs.jsonl");
    assert_eq!(specs.len(), 60, "audio/specs.jsonl must have 60 lines");

    let mut ids = HashSet::new();
    let mut counts = std::collections::HashMap::<String, usize>::new();
    let mut voices = std::collections::HashMap::<String, usize>::new();

    for spec in &specs {
        let id = s(spec, "id").to_string();
        assert!(ids.insert(id.clone()), "duplicate id {id}");

        let voice = s(spec, "voice").to_string();
        assert!(
            ["Samantha", "Daniel", "Karen"].contains(&voice.as_str()),
            "{id}: unknown voice {voice}"
        );
        *voices.entry(voice).or_default() += 1;

        let category = s(spec, "category").to_string();
        assert!(
            ["complete", "pause", "filler", "dictation"].contains(&category.as_str()),
            "{id}: unknown category {category}"
        );
        *counts.entry(category.clone()).or_default() += 1;

        let segments = spec["segments"].as_array().expect("segments array");
        assert!(!segments.is_empty(), "{id}: no segments");
        let ends: Vec<usize> = spec["turn_ends_after"]
            .as_array()
            .expect("turn_ends_after array")
            .iter()
            .map(|v| v.as_u64().expect("index") as usize)
            .collect();
        for &e in &ends {
            assert!(e < segments.len(), "{id}: turn_ends_after {e} out of range");
        }
        let last = segments.len() - 1;

        for (i, seg) in segments.iter().enumerate() {
            assert!(!s(seg, "text").trim().is_empty(), "{id}: empty segment");
            let pause = seg["pause_after_ms"].as_u64().expect("pause_after_ms");
            if i < last {
                // every pause between segments is a mid-turn pause unless it ends the turn
                assert!(!ends.contains(&i), "{id}: turn ends mid-list at {i}");
                assert!(
                    (400..=900).contains(&pause),
                    "{id}: mid-turn pause {pause} outside 400-900 ms"
                );
            } else if ends.contains(&i) {
                assert_eq!(
                    pause, 0,
                    "{id}: closing segment of a finished turn has no pause"
                );
            } else {
                assert!(
                    pause >= 1000,
                    "{id}: trailing silence after a filler must be >= 1000 ms"
                );
            }
        }

        let total_words: usize = segments.iter().map(|g| words(s(g, "text"))).sum();
        match category.as_str() {
            "complete" => {
                assert_eq!(segments.len(), 1, "{id}");
                assert_eq!(ends, vec![0], "{id}");
            }
            "pause" => {
                assert_eq!(segments.len(), 2, "{id}");
                assert_eq!(ends, vec![1], "{id}");
            }
            "filler" => {
                assert!(ends.is_empty(), "{id}: filler turns never end");
                let tail = s(segments.last().unwrap(), "text").to_lowercase();
                let tail = tail.trim_end_matches(|c: char| !c.is_alphanumeric());
                let last_word = tail.split_whitespace().last().unwrap_or("");
                assert!(
                    [
                        "um", "uh", "and", "so", "like", "but", "or", "then", "er", "uhm"
                    ]
                    .contains(&last_word),
                    "{id}: filler turn ends in `{last_word}`"
                );
            }
            "dictation" => {
                assert_eq!(ends, vec![last], "{id}");
                assert!(
                    total_words >= 20,
                    "{id}: dictation has only {total_words} words"
                );
            }
            _ => unreachable!(),
        }
    }

    assert_eq!(counts["complete"], 20);
    assert_eq!(counts["pause"], 20);
    assert_eq!(counts["filler"], 10);
    assert_eq!(counts["dictation"], 10);
    assert_eq!(voices.len(), 3, "all three voices must be used");
    for (v, n) in &voices {
        assert!(*n >= 10, "voice {v} used only {n} times");
    }
}

#[test]
fn quick_valid() {
    let rows = read_jsonl("quick/quick.jsonl");
    assert_eq!(rows.len(), 150, "quick/quick.jsonl must have 150 lines");

    let kinds = ["command", "dictation", "edit", "question", "chatter"];
    let mut texts = HashSet::new();
    let (mut side, mut edits, mut questions, mut unfinished, mut risky) = (0, 0, 0, 0, 0);
    let mut commands = 0;
    let mut dictations = 0;

    for row in &rows {
        let text = s(row, "text");
        assert!(!text.trim().is_empty());
        assert!(texts.insert(text.to_string()), "duplicate line: {text}");
        let kind = s(row, "kind");
        assert!(kinds.contains(&kind), "unknown kind {kind}");
        let for_me = row["for_me"].as_bool().expect("for_me");
        let still = row["still_talking"].as_bool().expect("still_talking");
        let risk = row["risk"].as_u64().expect("risk");
        assert!((1..=5).contains(&risk), "risk out of range for {text}");

        if !for_me {
            side += 1;
            assert_eq!(kind, "chatter", "side conversation must be chatter: {text}");
            assert!(risk <= 2, "side conversation can't be risky: {text}");
        } else {
            assert_ne!(kind, "chatter", "chatter must have for_me=false: {text}");
        }
        if kind == "edit" {
            edits += 1;
        }
        if kind == "question" {
            questions += 1;
        }
        if kind == "command" {
            commands += 1;
        }
        if kind == "dictation" {
            dictations += 1;
        }
        if still {
            unfinished += 1;
        }
        if risk >= 4 {
            risky += 1;
            assert!(for_me, "risky lines are addressed to Wingsuit: {text}");
        }
    }

    assert!(side >= 30, "side conversations: {side}");
    assert!(edits >= 20, "edits: {edits}");
    assert!(questions >= 20, "questions: {questions}");
    assert!(unfinished >= 20, "unfinished: {unfinished}");
    assert!(risky >= 25, "risky: {risky}");
    assert!(commands >= 20, "commands: {commands}");
    assert!(dictations >= 10, "dictations: {dictations}");
}

#[test]
fn spans_valid() {
    let rows = read_jsonl("spans/spans.jsonl");
    assert_eq!(rows.len(), 80, "spans/spans.jsonl must have 80 lines");

    let mut texts = HashSet::new();
    let mut labels = HashSet::new();
    for row in &rows {
        let text = s(row, "text");
        assert!(
            texts.insert(text.to_string()),
            "duplicate utterance: {text}"
        );
        let spans = row["spans"].as_array().expect("spans array");
        assert!(!spans.is_empty(), "no spans for {text}");
        let hay = text.to_lowercase();
        let mut from = 0;
        for span in spans {
            let label = s(span, "label");
            assert!(
                ["command", "dictation", "edit"].contains(&label),
                "bad label {label} in {text}"
            );
            labels.insert(label.to_string());
            let span_text = s(span, "text");
            assert!(!span_text.trim().is_empty(), "empty span in {text}");
            let found = hay[from..].find(&span_text.to_lowercase());
            let at = found
                .unwrap_or_else(|| panic!("span `{span_text}` not found in order in `{text}`"));
            from += at + span_text.len();
        }
    }
    assert_eq!(labels.len(), 3, "all three labels must appear");

    // The two examples pinned in Task 17.
    let pinned = |text: &str, expect: &[(&str, &str)]| {
        let row = rows
            .iter()
            .find(|r| s(r, "text") == text)
            .unwrap_or_else(|| panic!("pinned utterance missing: {text}"));
        let got: Vec<(&str, &str)> = row["spans"]
            .as_array()
            .unwrap()
            .iter()
            .map(|sp| (s(sp, "label"), s(sp, "text")))
            .collect();
        assert_eq!(got, expect, "pinned spans for `{text}`");
    };
    pinned(
        "Write to Dana that I'm late, and then send it",
        &[
            ("command", "Write to Dana"),
            ("dictation", "I'm late"),
            ("command", "send it"),
        ],
    );
    pinned(
        "reply to Dana that I'm in and send it, then update the Q4 totals",
        &[
            ("command", "reply to Dana"),
            ("dictation", "I'm in"),
            ("command", "send it"),
            ("command", "update the Q4 totals"),
        ],
    );
}
