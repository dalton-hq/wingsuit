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

// ---------------------------------------------------------------- Task 26

const APPS: &[(&str, &str)] = &[
    ("com.apple.finder", "finder"),
    ("com.apple.Safari", "safari"),
    ("com.apple.mail", "mail"),
    ("com.apple.Notes", "notes"),
    ("com.apple.TextEdit", "textedit"),
    ("com.apple.iCal", "calendar"),
    ("com.apple.systempreferences", "settings"),
    ("com.apple.Music", "music"),
    ("com.apple.iWork.Numbers", "numbers"),
    ("com.apple.Preview", "preview"),
];

const ACTIONS: &[&str] = &[
    "click", "type", "scroll", "open", "select", "drag", "shortcut", "focus",
];

fn nonempty_str(v: &Value, what: &str) {
    assert!(
        v.as_str().is_some_and(|t| !t.trim().is_empty()),
        "{what}: expected a non-empty string"
    );
}

fn fixtures_dir() -> PathBuf {
    evals_dir().join("tasks/fixtures")
}

#[test]
fn commands_valid() {
    let rows = read_jsonl("commands/commands.jsonl");
    assert_eq!(
        rows.len(),
        200,
        "commands/commands.jsonl must have 200 lines"
    );

    // No address of any kind belongs in the data: Mail uses "$MAIL_TEST_ADDRESS".
    let raw = std::fs::read_to_string(evals_dir().join("commands/commands.jsonl")).unwrap();
    assert!(
        !raw.contains('@'),
        "commands.jsonl must not contain an `@` (no real addresses)"
    );

    let mut ids = HashSet::new();
    let mut per_app = std::collections::HashMap::<String, usize>::new();
    let mut seen_utterance = HashSet::new();
    let mut sends = 0;

    for row in &rows {
        let id = s(row, "id").to_string();
        assert!(ids.insert(id.clone()), "duplicate id {id}");
        let app = s(row, "app").to_string();
        let prefix = APPS
            .iter()
            .find(|(b, _)| *b == app)
            .unwrap_or_else(|| panic!("{id}: unknown app {app}"))
            .1;
        assert!(
            id.starts_with(&format!("{prefix}-")),
            "{id}: id must start with `{prefix}-`"
        );
        *per_app.entry(app.clone()).or_default() += 1;

        let utterance = s(row, "utterance");
        assert!(!utterance.trim().is_empty(), "{id}: empty utterance");
        assert!(
            seen_utterance.insert((app.clone(), utterance.to_lowercase())),
            "{id}: duplicate utterance within the app: {utterance}"
        );

        // setup
        let setup = &row["setup"];
        let open = &setup["open"];
        let url = &setup["url"];
        assert!(open.is_null() || open.is_string(), "{id}: setup.open");
        assert!(url.is_null() || url.is_string(), "{id}: setup.url");
        if let Some(path) = open.as_str() {
            let rest = path
                .strip_prefix("~/WingsuitTests/")
                .unwrap_or_else(|| panic!("{id}: setup.open must be under ~/WingsuitTests/"));
            if !rest.is_empty() {
                assert!(
                    fixtures_dir().join(rest).exists(),
                    "{id}: fixture {rest} missing from evals/tasks/fixtures"
                );
            }
        }
        if let Some(u) = url.as_str() {
            assert!(
                u.starts_with("https://")
                    || u.starts_with("mailto:$MAIL_TEST_ADDRESS")
                    || u.starts_with("x-apple.systempreferences:"),
                "{id}: unexpected url {u}"
            );
        }

        // expect
        let expect = &row["expect"];
        let action = s(expect, "action");
        assert!(ACTIONS.contains(&action), "{id}: unknown action {action}");
        match action {
            "shortcut" => nonempty_str(&expect["keys"], &format!("{id}: expect.keys")),
            _ => {
                let role = s(expect, "role");
                assert!(
                    role.starts_with("AX"),
                    "{id}: role `{role}` must be an AX role"
                );
                let has_label = expect.get("label").is_some();
                let has_any = expect.get("label_any").is_some();
                assert!(
                    !(has_label && has_any),
                    "{id}: use label or label_any, not both"
                );
                if has_label {
                    nonempty_str(&expect["label"], &format!("{id}: expect.label"));
                } else if has_any {
                    let any = expect["label_any"].as_array().expect("label_any array");
                    assert!(any.len() >= 2, "{id}: label_any needs 2+ alternatives");
                    any.iter()
                        .for_each(|l| nonempty_str(l, &format!("{id}: label_any entry")));
                } else {
                    // Only fields and scroll areas may be matched by role alone.
                    assert!(
                        ["type", "scroll"].contains(&action),
                        "{id}: {action} needs a label or label_any"
                    );
                }
                if action == "type" {
                    nonempty_str(&expect["text"], &format!("{id}: expect.text"));
                }
            }
        }

        // mode
        let mode = s(row, "mode");
        assert!(
            ["read", "change", "send"].contains(&mode),
            "{id}: bad mode {mode}"
        );
        if mode == "send" {
            sends += 1;
            assert_eq!(app, "com.apple.mail", "{id}: only Mail may send");
            assert!(
                url.as_str()
                    .is_some_and(|u| u.starts_with("mailto:$MAIL_TEST_ADDRESS")),
                "{id}: send-mode needs setup.url = mailto:$MAIL_TEST_ADDRESS…"
            );
        }
        if app == "com.apple.systempreferences" && mode == "change" {
            let restore = row
                .get("restore")
                .unwrap_or_else(|| panic!("{id}: settings change needs restore"));
            nonempty_str(&restore["keys"], &format!("{id}: restore.keys"));
            nonempty_str(&restore["how"], &format!("{id}: restore.how"));
        }
    }

    for (bundle, _) in APPS {
        assert_eq!(
            per_app.get(*bundle).copied().unwrap_or(0),
            20,
            "{bundle} must have 20 commands"
        );
    }
    assert!(
        sends >= 3,
        "expected a few send-mode Mail commands, got {sends}"
    );
}

#[test]
fn tasks_valid() {
    let dir = evals_dir().join("tasks");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    files.sort();
    assert_eq!(files.len(), 30, "evals/tasks must hold 30 .toml files");

    let mut ids = HashSet::new();
    let mut per_cat = std::collections::HashMap::<String, usize>::new();

    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        let t: toml::Table = std::fs::read_to_string(path)
            .unwrap()
            .parse()
            .unwrap_or_else(|e| panic!("{name}: bad toml: {e}"));
        let get = |k: &str| t.get(k).unwrap_or_else(|| panic!("{name}: missing `{k}`"));

        // NN-name.toml, with the id equal to the stem.
        let (nn, rest) = stem
            .split_once('-')
            .unwrap_or_else(|| panic!("{name}: want NN-name.toml"));
        assert!(
            nn.len() == 2 && nn.chars().all(|c| c.is_ascii_digit()),
            "{name}: want NN- prefix"
        );
        assert!(!rest.is_empty());
        let id = get("id").as_str().expect("id string");
        assert_eq!(id, stem, "{name}: id must equal the file stem");
        assert!(ids.insert(id.to_string()), "duplicate id {id}");

        assert!(
            !get("title").as_str().unwrap().trim().is_empty(),
            "{name}: title"
        );
        let category = get("category").as_str().unwrap().to_string();
        assert!(
            ["office", "files", "browser", "settings", "multi_app"].contains(&category.as_str()),
            "{name}: bad category {category}"
        );
        *per_cat.entry(category.clone()).or_default() += 1;

        let instruction = get("instruction").as_str().unwrap();
        assert!(
            instruction.split_whitespace().count() >= 5,
            "{name}: instruction too short"
        );
        let setup = get("setup")
            .as_array()
            .unwrap_or_else(|| panic!("{name}: setup must be an array"));
        assert!(!setup.is_empty(), "{name}: setup is empty");
        let check = get("check").as_str().unwrap();
        assert!(!check.trim().is_empty(), "{name}: check is empty");
        let steps = get("human_min_steps").as_integer().unwrap();
        assert!((2..=40).contains(&steps), "{name}: human_min_steps {steps}");
        let timeout = get("timeout_s").as_integer().unwrap();
        assert!((30..=900).contains(&timeout), "{name}: timeout_s {timeout}");

        // Guard rails: every setup/check command stays inside ~/WingsuitTests.
        let mut commands: Vec<&str> = setup
            .iter()
            .map(|c| c.as_str().expect("setup entry string"))
            .collect();
        commands.push(check);
        let all = commands.join("\n");
        assert!(
            !all.contains('@'),
            "{name}: no addresses in task files, use $MAIL_TEST_ADDRESS"
        );
        for banned in [
            "sudo",
            "curl",
            "wget",
            "brew ",
            "killall",
            "defaults write",
            "defaults delete",
            "networksetup -set",
            "systemsetup",
            "diskutil",
            "git ",
            "purchase",
            "osascript -e 'tell application \"Finder\" to delete",
        ] {
            assert!(!all.contains(banned), "{name}: banned command `{banned}`");
        }
        for cmd in &commands {
            for segment in cmd.split(['\n', ';', '|', '&']) {
                let words: Vec<&str> = segment.split_whitespace().collect();
                if words.first().is_some_and(|w| *w == "rm") || words.contains(&"rm") {
                    assert!(
                        segment.contains("WingsuitTests"),
                        "{name}: `rm` outside ~/WingsuitTests: {segment}"
                    );
                }
            }
        }
        if all.contains("$MAIL_TEST_ADDRESS") || instruction.contains("$MAIL_TEST_ADDRESS") {
            let requires = t
                .get("requires")
                .and_then(|r| r.as_array())
                .unwrap_or_else(|| panic!("{name}: mail tasks must declare requires"));
            assert!(
                requires
                    .iter()
                    .any(|r| r.as_str() == Some("mail_test_address")),
                "{name}: mail tasks must require mail_test_address"
            );
        }
        if instruction.contains("$MAIL_TEST_ADDRESS") {
            assert!(
                all.contains("Mail"),
                "{name}: mail instruction without a Mail check"
            );
        }
        if category == "settings" {
            // Read-only: reading settings only. Writes are banned for every task above.
            assert!(
                !all.contains("defaults import") && !all.contains("PlistBuddy"),
                "{name}: settings tasks are read-only"
            );
        }
    }

    for (cat, min) in [
        ("office", 6),
        ("files", 6),
        ("browser", 6),
        ("multi_app", 6),
        ("settings", 3),
    ] {
        let n = per_cat.get(cat).copied().unwrap_or(0);
        assert!(n >= min, "category {cat}: {n} < {min}");
    }
}
