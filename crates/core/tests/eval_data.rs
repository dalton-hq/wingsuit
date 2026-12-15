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

// ---------------------------------------------------------------- shell linting helpers

fn repo_root() -> PathBuf {
    evals_dir().join("..")
}

/// Syntax-checks a shell string without running it (`sh -n`).
fn assert_sh_parses(what: &str, script: &str) {
    let out = std::process::Command::new("sh")
        .args(["-n", "-c", script])
        .output()
        .expect("spawn sh -n");
    assert!(
        out.status.success(),
        "{what}: `sh -n` failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Syntax-checks a script file with the interpreter named in its shebang.
fn assert_script_parses(path: &std::path::Path) {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let shell = if text.lines().next().unwrap_or("").contains("bash") {
        "bash"
    } else {
        "sh"
    };
    let out = std::process::Command::new(shell)
        .arg("-n")
        .arg(path)
        .output()
        .expect("spawn shell -n");
    assert!(
        out.status.success(),
        "{}: `{shell} -n` failed: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Splits one shell segment into words, honouring single and double quotes.
fn shell_words(seg: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut quote: Option<char> = None;
    for c in seg.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                quoted = true;
            }
            None if c.is_whitespace() => {
                if quoted || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                    quoted = false;
                }
            }
            None => cur.push(c),
        }
    }
    if quoted || !cur.is_empty() {
        words.push(cur);
    }
    words
}

fn is_comment(line: &str) -> bool {
    let l = line.trim_start();
    l.starts_with('#') || l.starts_with("--")
}

/// The safety lint every eval shell text must pass: nothing destructive outside
/// `~/WingsuitTests/`, nothing that buys or installs, no addresses.
fn lint_shell(name: &str, text: &str) {
    let chars: Vec<char> = text.chars().collect();
    let has_address = chars
        .windows(3)
        .any(|w| w[1] == '@' && w[0].is_ascii_alphanumeric() && w[2].is_ascii_alphanumeric());
    assert!(
        !has_address,
        "{name}: no addresses in eval shell, use $MAIL_TEST_ADDRESS"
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
        assert!(!text.contains(banned), "{name}: banned command `{banned}`");
    }
    for line in text.lines().filter(|l| !is_comment(l)) {
        // Task setups remove leftovers only through `state.sh clear`, and only under
        // ~/WingsuitTests/ (state.sh checks again before it removes anything).
        for segment in line.split([';', '|', '&']) {
            let words = shell_words(segment);
            let Some(at) = words
                .windows(2)
                .position(|w| w[0].ends_with("commands/state.sh") && w[1] == "clear")
            else {
                continue;
            };
            let args: Vec<&String> = words[at + 2..]
                .iter()
                .filter(|a| !a.contains('>'))
                .collect();
            assert!(!args.is_empty(), "{name}: `clear` with no path: {segment}");
            for arg in args {
                assert!(
                    (arg.starts_with("~/WingsuitTests/")
                        || arg.starts_with("$HOME/WingsuitTests/"))
                        && !arg.contains(".."),
                    "{name}: `clear` argument `{arg}` is not under ~/WingsuitTests/: {segment}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------- fail-closed teardown guards

/// Every eval script, relative to the repo root.
const EVAL_SCRIPTS: &[&str] = &[
    "evals/commands/state.sh",
    "evals/tasks/fixtures/make-site.sh",
    "scripts/setup-evals.sh",
];

fn read_repo(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn task_files() -> Vec<PathBuf> {
    let dir = evals_dir().join("tasks");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    files.sort();
    files
}

fn read_task(path: &std::path::Path) -> (String, toml::Table) {
    let name = path.file_name().unwrap().to_string_lossy().to_string();
    let t: toml::Table = std::fs::read_to_string(path)
        .unwrap()
        .parse()
        .unwrap_or_else(|e| panic!("{name}: bad toml: {e}"));
    (name, t)
}

/// A task's shell commands, labelled: every `setup` entry, `check` and `cleanup`.
fn task_commands(t: &toml::Table) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(setup) = t.get("setup").and_then(|s| s.as_array()) {
        for (i, c) in setup.iter().enumerate() {
            out.push((format!("setup[{i}]"), c.as_str().unwrap_or("").to_string()));
        }
    }
    for key in ["check", "cleanup"] {
        if let Some(c) = t.get(key).and_then(|c| c.as_str()) {
            out.push((key.to_string(), c.to_string()));
        }
    }
    out
}

/// The scripts and data files the eval runner reads, as (repo-relative name, text).
fn eval_sources() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = EVAL_SCRIPTS
        .iter()
        .map(|r| (r.to_string(), read_repo(r)))
        .collect();
    out.push((
        "evals/commands/commands.jsonl".into(),
        read_repo("evals/commands/commands.jsonl"),
    ));
    for p in task_files() {
        out.push((
            p.display().to_string(),
            std::fs::read_to_string(&p).unwrap(),
        ));
    }
    out
}

/// Positional references pick whatever happens to be in front, which may be the user's window
/// or document. Setup and teardown name their target by id, path or exact name instead.
fn positional_refs(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut hits = Vec::new();
    for phrase in [
        "front document",
        "front window",
        "front finder window",
        "first window",
        "first document",
        "last window",
        "last document",
    ] {
        if lower.contains(phrase) {
            hits.push(phrase.to_string());
        }
    }
    for kw in ["window ", "document "] {
        for (at, _) in lower.match_indices(kw) {
            if lower[at + kw.len()..].starts_with(|c: char| c.is_ascii_digit()) {
                hits.push(lower[at..].chars().take(kw.len() + 2).collect());
            }
        }
    }
    hits
}

/// Operations that can lose or remove something: discarding edits, deleting, removing files,
/// and closing windows, tabs or documents.
fn guarded_ops(line: &str) -> Vec<&'static str> {
    let l = line.to_lowercase();
    let t = l.trim_start();
    let mut ops = Vec::new();
    if l.contains("saving no") {
        ops.push("saving no");
    }
    if l.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| w == "delete")
    {
        ops.push("delete");
    }
    if l.split(|c: char| c.is_whitespace() || ";|&()`".contains(c))
        .any(|w| w == "rm" || w == "rmdir")
    {
        ops.push("rm");
    }
    if t.starts_with("close ")
        || l.contains(" then close ")
        || l.contains(" to close ")
        || l.contains("(close ")
    {
        ops.push("close");
    }
    if l.contains("axclosebutton") {
        ops.push("close button");
    }
    ops
}

fn function_header(line: &str) -> Option<String> {
    let (name, rest) = line.split_once("()")?;
    let ok = !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    (ok && rest.trim_start().starts_with('{')).then(|| name.to_string())
}

/// The shell function each line sits in: from a `name() {` line at column 0 to the next `}`
/// line at column 0, heredocs included. `None` at top level.
fn enclosing_functions(text: &str) -> Vec<Option<String>> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if let Some(name) = &current {
            out.push(Some(name.clone()));
            if line == "}" {
                current = None;
            }
            continue;
        }
        match function_header(line) {
            Some(name) => {
                out.push(Some(name.clone()));
                let one_line = line.trim_end().ends_with('}');
                if !one_line {
                    current = Some(name);
                }
            }
            None => out.push(None),
        }
    }
    out
}

fn function_body(text: &str, name: &str) -> Option<String> {
    let scopes = enclosing_functions(text);
    let body: Vec<&str> = text
        .lines()
        .zip(&scopes)
        .filter(|(_, s)| s.as_deref() == Some(name))
        .map(|(l, _)| l)
        .collect();
    (!body.is_empty()).then(|| body.join("\n"))
}

/// The only functions allowed to close, delete, discard (`saving no`) or remove anything, and
/// the checks each must make before it does: a recorded id (`record_get`, which refuses a
/// record without its `#ok` line), a path under ~/WingsuitTests/, or an exact name.
const GUARDED_HELPERS: &[(&str, &str, &[&str])] = &[
    ("evals/commands/state.sh", "ws_rm", &["ws_path_ok"]),
    ("evals/commands/state.sh", "ws_rmdir", &["ws_path_ok"]),
    ("evals/commands/state.sh", "record_drop", &["*[!a-z0-9.-]*"]),
    (
        "evals/commands/state.sh",
        "textedit_close_fixture_docs",
        &["considering case", "starts with", "/../"],
    ),
    (
        "evals/commands/state.sh",
        "textedit_close_new_untitled",
        &["record_get", "missing value", "modified"],
    ),
    (
        "evals/commands/state.sh",
        "preview_close_fixture_docs",
        &["AXDocument", "considering case", "starts with", "/../"],
    ),
    (
        "evals/commands/state.sh",
        "numbers_close_new_q4",
        &[
            "record_get",
            "considering case",
            "missing value",
            "on error",
        ],
    ),
    (
        "evals/commands/state.sh",
        "safari_close_ours",
        &["record_get", "considering case", "starts with", "every tab"],
    ),
    (
        "evals/commands/state.sh",
        "mail_close_new_blank",
        &["record_get", "recipient"],
    ),
    (
        "evals/commands/state.sh",
        "mail_close_new_named",
        &["record_get", "considering case"],
    ),
    (
        "evals/commands/state.sh",
        "mail_close_and_delete_exact",
        &[
            "MAIL_TEST_ADDRESS",
            "considering case",
            "recipient",
            "--recorded",
            "record_get",
        ],
    ),
    (
        "evals/commands/state.sh",
        "notes_delete_new_empty",
        &["record_get", "plaintext"],
    ),
    (
        "evals/commands/state.sh",
        "notes_delete_folder_exact",
        &["record_get", "considering case"],
    ),
    (
        "evals/commands/state.sh",
        "notes_delete_exact",
        &["record_get", "considering case"],
    ),
    (
        "evals/commands/state.sh",
        "calendar_delete_exact",
        &[
            "considering case",
            "if d < lo or d >= hi then",
            "(count of attendees of e) > 0",
        ],
    ),
    (
        "evals/tasks/fixtures/make-site.sh",
        "site_clear",
        &["\"$HOME\"/WingsuitTests/?*", "*..*"],
    ),
    (
        "evals/tasks/fixtures/make-site.sh",
        "site_close",
        &["#ok", "every tab", "considering case"],
    ),
];

#[test]
fn no_positional_references() {
    for (name, text) in eval_sources() {
        let hits = positional_refs(&text);
        assert!(
            hits.is_empty(),
            "{name}: positional reference {hits:?}: name the window or document by id, path or exact name"
        );
    }
}

#[test]
fn destructive_ops_live_in_guarded_helpers() {
    for rel in EVAL_SCRIPTS {
        let text = read_repo(rel);
        let scopes = enclosing_functions(&text);
        for (n, (line, scope)) in text.lines().zip(&scopes).enumerate() {
            if is_comment(line) {
                continue;
            }
            for op in guarded_ops(line) {
                let allowed = scope.as_deref().is_some_and(|f| {
                    GUARDED_HELPERS
                        .iter()
                        .any(|(file, name, _)| file == rel && *name == f)
                });
                assert!(
                    allowed,
                    "{rel}:{}: `{op}` outside a guarded helper (in {}): {line}",
                    n + 1,
                    scope.as_deref().unwrap_or("top level")
                );
            }
        }
    }
    for (file, name, checks) in GUARDED_HELPERS {
        let body = function_body(&read_repo(file), name)
            .unwrap_or_else(|| panic!("{file}: guarded helper {name}() is missing"));
        for check in *checks {
            assert!(
                body.contains(check),
                "{file}: {name}() must make its check (`{check}`)"
            );
        }
    }
    let path_ok = function_body(&read_repo("evals/commands/state.sh"), "ws_path_ok")
        .expect("state.sh: ws_path_ok() is missing");
    for check in ["\"$HOME\"/WingsuitTests/?*", "*..*", "*//*", ".state"] {
        assert!(
            path_ok.contains(check),
            "state.sh: ws_path_ok() must check `{check}`"
        );
    }
    // The data never closes, deletes or removes anything itself: it calls the helpers.
    for path in task_files() {
        let (name, t) = read_task(&path);
        for (what, cmd) in task_commands(&t) {
            for line in cmd.lines().filter(|l| !is_comment(l)) {
                let ops = guarded_ops(line);
                assert!(
                    ops.is_empty(),
                    "{name}: {what}: `{}` belongs in a guarded helper in commands/state.sh: {line}",
                    ops.first().unwrap_or(&"")
                );
            }
        }
    }
    for row in read_jsonl("commands/commands.jsonl") {
        for sh in [&row["setup"]["shell"], &row["restore"]["shell"]] {
            if let Some(sh) = sh.as_str() {
                assert!(
                    guarded_ops(sh).is_empty(),
                    "{}: row shells only call state.sh: {sh}",
                    s(&row, "id")
                );
            }
        }
    }
}

/// Words of a line split on whitespace, quotes and shell punctuation (for spotting calls).
fn tokens(line: &str) -> Vec<&str> {
    line.split(|c: char| c.is_whitespace() || "()\"';|&`".contains(c))
        .filter(|w| !w.is_empty())
        .collect()
}

#[test]
fn recorded_state_goes_through_the_sentinel() {
    let text = read_repo("evals/commands/state.sh");
    let scopes = enclosing_functions(&text);
    let record_fns = ["record_put", "record_get", "record_drop"];
    for (n, (line, scope)) in text.lines().zip(&scopes).enumerate() {
        if is_comment(line) {
            continue;
        }
        if line.contains("$STATE/") || line.contains(".state/") {
            assert!(
                scope.as_deref().is_some_and(|f| record_fns.contains(&f)),
                "state.sh:{}: recorded state is read and written only by record_put, record_get and record_drop: {line}",
                n + 1
            );
        }
    }
    let get = function_body(&text, "record_get").expect("state.sh: record_get() is missing");
    assert!(
        get.contains("#ok") && get.contains("tail -n 1") && get.contains("-r"),
        "record_get must refuse a missing, unreadable or unfinished record (no final #ok)"
    );
    let put = function_body(&text, "record_put").expect("state.sh: record_put() is missing");
    assert!(
        put.contains("#ok") && put.contains("mv -f") && put.contains("record_drop"),
        "record_put must drop the old record, write a temp file ending in #ok, then mv it"
    );
    let names = |verb: &str| -> HashSet<String> {
        text.lines()
            .filter(|l| !is_comment(l) && function_header(l).is_none())
            .flat_map(|l| {
                let t = tokens(l);
                t.windows(2)
                    .filter(|p| p[0] == verb)
                    .map(|p| p[1].to_string())
                    .collect::<Vec<_>>()
            })
            .filter(|n| n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
            .collect()
    };
    let (put_names, get_names) = (names("record_put"), names("record_get"));
    assert!(put_names.len() >= 8, "state.sh records only {put_names:?}");
    assert_eq!(
        put_names, get_names,
        "every record that setup writes is read back through record_get, and the reverse"
    );
    let (recorded, restored) = (names("win_record"), names("win_restore"));
    assert!(!restored.is_empty(), "no win_restore call found");
    assert!(
        restored.is_subset(&recorded),
        "win_restore without a win_record in setup: {:?}",
        restored.difference(&recorded).collect::<Vec<_>>()
    );
}

#[test]
fn mail_compose_rows_record_mail_first_and_close_only_their_own_window() {
    let state = read_repo("evals/commands/state.sh");
    // setup.before records Mail's windows and compose windows before the mailto URL opens.
    let before = state_arm(&state, "setup:mail-before").join("\n");
    assert!(
        before.contains("record_put mail-before mail_ids"),
        "{before}"
    );
    // restore closes only compose windows that were not in that record.
    let restore = state_arm(&state, "restore:mail").join("\n");
    assert!(
        restore.contains("mail_close_and_delete_exact --recorded \"Wingsuit test\""),
        "{restore}"
    );
    let helper = function_body(&state, "mail_close_and_delete_exact").unwrap();
    assert!(
        helper.contains("record_get mail-before") && helper.contains("record_drop mail-before"),
        "the record is read once and dropped: {helper}"
    );
    assert!(
        helper.contains("keep does not contain (\"o:\" & i)"),
        "a compose window in the record is left alone: {helper}"
    );
}

/// What a teardown helper deletes, by the `creates` kind it serves.
const CREATE_KINDS: &[(&str, &str)] = &[
    ("notes", "notes_delete_exact"),
    ("notes-folder", "notes_delete_folder_exact"),
    ("calendar", "calendar_delete_exact"),
    ("mail", "mail_close_and_delete_exact"),
];

fn check_created(what: &str, kind: &str, name: &str) -> (String, String) {
    assert!(
        CREATE_KINDS.iter().any(|(k, _)| *k == kind),
        "{what}: unknown `creates` kind `{kind}`"
    );
    assert!(
        name.starts_with("Wingsuit test") && name.trim() == name,
        "{what}: created name `{name}` must start with `Wingsuit test`"
    );
    (kind.to_string(), name.to_string())
}

fn json_creates(id: &str, v: Option<&Value>) -> Vec<(String, String)> {
    let Some(v) = v else { return Vec::new() };
    let map = v
        .as_object()
        .unwrap_or_else(|| panic!("{id}: `creates` is an object of kind -> [names]"));
    let mut out = Vec::new();
    for (kind, names) in map {
        let names = names
            .as_array()
            .unwrap_or_else(|| panic!("{id}: creates.{kind} is a list"));
        assert!(!names.is_empty(), "{id}: creates.{kind} is empty");
        for n in names {
            out.push(check_created(id, kind, n.as_str().expect("name string")));
        }
    }
    out
}

fn toml_creates(name: &str, v: Option<&toml::Value>) -> Vec<(String, String)> {
    let Some(v) = v else { return Vec::new() };
    let table = v
        .as_table()
        .unwrap_or_else(|| panic!("{name}: `creates` is a table of kind = [names]"));
    let mut out = Vec::new();
    for (kind, names) in table {
        let names = names
            .as_array()
            .unwrap_or_else(|| panic!("{name}: creates.{kind} is a list"));
        assert!(!names.is_empty(), "{name}: creates.{kind} is empty");
        for n in names {
            out.push(check_created(name, kind, n.as_str().expect("name string")));
        }
    }
    out
}

/// (kind, name) for each delete-helper call with a literal name outside any function.
fn literal_deletes(text: &str) -> Vec<(String, String)> {
    let scopes = enclosing_functions(text);
    let mut out = Vec::new();
    for (line, scope) in text.lines().zip(&scopes) {
        if scope.is_some() || is_comment(line) {
            continue;
        }
        let words = shell_words(line);
        let Some(first) = words.first() else { continue };
        if let Some((kind, _)) = CREATE_KINDS.iter().find(|(_, h)| h == first) {
            // `--recorded` is a flag, not a name
            for n in words[1..]
                .iter()
                .filter(|n| !n.contains('$') && !n.starts_with("--"))
            {
                out.push((kind.to_string(), n.clone()));
            }
        }
    }
    out
}

/// The body of a `case` arm (`label)` up to `;;`) in state.sh.
fn state_arm<'a>(text: &'a str, label: &str) -> Vec<&'a str> {
    let head = format!("{label})");
    let mut lines = text.lines().skip_while(|l| l.trim() != head);
    assert!(lines.next().is_some(), "state.sh has no `{head}` case");
    lines.take_while(|l| l.trim() != ";;").collect()
}

/// What a restore state deletes by exact name, following `sh "$0" restore <other>`.
fn arm_deletes(text: &str, label: &str) -> HashSet<(String, String)> {
    let arm = state_arm(text, label).join("\n");
    let mut out: HashSet<(String, String)> = literal_deletes(&arm).into_iter().collect();
    for line in arm.lines() {
        let w = shell_words(line);
        if w.len() == 4 && w[0] == "sh" && w[1] == "$0" {
            out.extend(arm_deletes(text, &format!("{}:{}", w[2], w[3])));
        }
    }
    out
}

/// (kind, name) for each `state.sh cleanup <kind> <name>...` call in a task's cleanup.
fn cleanup_deletes(cleanup: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in cleanup.lines() {
        let w = shell_words(line);
        let Some(at) = w
            .windows(2)
            .position(|p| p[0].ends_with("commands/state.sh") && p[1] == "cleanup")
        else {
            continue;
        };
        let kind = w.get(at + 2).expect("cleanup kind");
        for n in &w[at + 3..] {
            out.push((kind.clone(), n.clone()));
        }
    }
    out
}

#[test]
fn creates_are_exact_names_and_torn_down() {
    let state = read_repo("evals/commands/state.sh");
    let mut declared: HashSet<(String, String)> = HashSet::new();

    for row in read_jsonl("commands/commands.jsonl") {
        let id = s(&row, "id");
        let creates = json_creates(id, row.get("creates"));
        let url = row["setup"]["url"]
            .as_str()
            .unwrap_or("")
            .replace("%20", " ");
        let text = format!("{} {url}", s(&row, "utterance"));
        if text.contains("Wingsuit test") {
            assert!(
                !creates.is_empty(),
                "{id}: it makes a `Wingsuit test` item, so it lists it in `creates`"
            );
        }
        for (_, name) in &creates {
            assert!(
                text.contains(name.as_str()),
                "{id}: creates `{name}`, which its utterance and url never name"
            );
        }
        if !creates.is_empty() {
            let restore = row["restore"]["shell"]
                .as_str()
                .unwrap_or_else(|| panic!("{id}: it creates things, so it needs restore.shell"));
            let state_name = restore.rsplit(' ').next().unwrap();
            let deleted = arm_deletes(&state, &format!("restore:{state_name}"));
            for c in &creates {
                assert!(
                    deleted.contains(c),
                    "{id}: `restore {state_name}` does not delete {c:?} by its exact name"
                );
            }
        }
        declared.extend(creates);
    }

    for path in task_files() {
        let (name, t) = read_task(&path);
        let creates = toml_creates(&name, t.get("creates"));
        let instruction = t["instruction"].as_str().unwrap();
        if instruction.contains("Wingsuit test") {
            assert!(
                !creates.is_empty(),
                "{name}: it makes a `Wingsuit test` item, so it lists it in `creates`"
            );
        }
        for (_, n) in &creates {
            assert!(
                instruction.contains(n.as_str()),
                "{name}: creates `{n}`, which its instruction never names"
            );
        }
        let cleanup = t.get("cleanup").and_then(|c| c.as_str()).unwrap_or("");
        let deleted: HashSet<(String, String)> = cleanup_deletes(cleanup).into_iter().collect();
        let want: HashSet<(String, String)> = creates.iter().cloned().collect();
        assert_eq!(
            deleted, want,
            "{name}: cleanup deletes exactly the names `creates` lists, through state.sh cleanup"
        );
        declared.extend(creates);
    }

    for c in literal_deletes(&state) {
        assert!(
            declared.contains(&c),
            "state.sh deletes {c:?}, which no row or task lists in `creates`"
        );
    }
}

fn eval_script_paths() -> Vec<PathBuf> {
    vec![
        evals_dir().join("commands/state.sh"),
        fixtures_dir().join("make-site.sh"),
        repo_root().join("scripts/setup-evals.sh"),
    ]
}

/// App names in every `tell application "X"` of `text`.
fn tell_apps(text: &str) -> Vec<String> {
    let mut apps = Vec::new();
    for part in text.split("tell application \"").skip(1) {
        if let Some(end) = part.find('"') {
            apps.push(part[..end].to_string());
        }
    }
    apps
}

/// Names of the `setup:<name>)` / `restore:<name>)` labels in `commands/state.sh`.
fn state_labels() -> HashSet<String> {
    let text = std::fs::read_to_string(evals_dir().join("commands/state.sh")).expect("state.sh");
    text.lines()
        .map(str::trim)
        .filter(|l| l.ends_with(')') && (l.starts_with("setup:") || l.starts_with("restore:")))
        .flat_map(|l| {
            l.trim_end_matches(')')
                .split('|')
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect()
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

/// A row's shell is exactly one call into `commands/state.sh` naming a state it implements.
fn check_state_call(id: &str, sh: &str, verb: &str, labels: &HashSet<String>) {
    let prefix = format!("sh \"$WS_EVALS/commands/state.sh\" {verb} ");
    let name = sh
        .strip_prefix(&prefix)
        .unwrap_or_else(|| panic!("{id}: {verb}.shell must be `{prefix}<state>`, got `{sh}`"));
    assert!(
        name.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
        "{id}: odd state name `{name}`"
    );
    assert!(
        labels.contains(&format!("{verb}:{name}")),
        "{id}: commands/state.sh has no `{verb}:{name})` case"
    );
    assert_sh_parses(&format!("{id}: {verb}.shell"), sh);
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

    let labels = state_labels();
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

        // Independence: every row builds its own starting state.
        let shell = |v: &Value| v.as_str().map(str::to_string);
        let setup_shell = shell(&setup["shell"]);
        assert!(
            open.is_string() || url.is_string() || setup_shell.is_some(),
            "{id}: no setup at all: rows must not rely on an earlier row"
        );
        if let Some(sh) = &setup_shell {
            check_state_call(&id, sh, "setup", &labels);
        }
        // Everything that changes app state is put back.
        if mode == "change" {
            let restore = row
                .get("restore")
                .unwrap_or_else(|| panic!("{id}: change row needs restore"));
            nonempty_str(&restore["how"], &format!("{id}: restore.how"));
            if app != "com.apple.systempreferences" {
                let sh = shell(&restore["shell"])
                    .unwrap_or_else(|| panic!("{id}: change row needs restore.shell"));
                check_state_call(&id, &sh, "restore", &labels);
            }
        } else if let Some(r) = row.get("restore") {
            // Teardown on read rows is allowed, and held to the same shape.
            nonempty_str(&r["how"], &format!("{id}: restore.how"));
            if let Some(sh) = shell(&r["shell"]) {
                check_state_call(&id, &sh, "restore", &labels);
            }
        }
        // Notes rows only ever touch the scratch note.
        if app == "com.apple.Notes" {
            assert!(open.is_null(), "{id}: Notes rows have no file to open");
            assert!(
                setup_shell.as_deref().is_some_and(|s| s.contains("notes-")),
                "{id}: Notes rows must set up the Wingsuit Scratch note"
            );
        }
        // Numbers and Mail rows open their file from `setup.shell`, after it has recorded what
        // was open before, so teardown can tell the row's document or window from the user's.
        if app == "com.apple.iWork.Numbers" || app == "com.apple.mail" {
            assert!(
                open.is_null(),
                "{id}: open the file from setup.shell, after the record, not from setup.open"
            );
        }
        if app == "com.apple.iWork.Numbers" {
            assert!(
                setup_shell
                    .as_deref()
                    .is_some_and(|s| s.contains(" setup numbers-")),
                "{id}: Numbers rows set up the Q4 import through a numbers-* state"
            );
        }
        // `setup.before` runs before `open` and `url`, and is held to the same shape.
        let before = shell(&setup["before"]);
        if let Some(b) = &before {
            check_state_call(&id, b, "setup", &labels);
        }
        // A row that opens a compose window records Mail's windows first, so its restore
        // closes only that window, by id, and nothing of the user's.
        if url.as_str().is_some_and(|u| u.starts_with("mailto:")) {
            assert!(
                before
                    .as_deref()
                    .is_some_and(|b| b.ends_with(" setup mail-before")),
                "{id}: a mailto row needs setup.before `… setup mail-before`"
            );
            let restore = row
                .get("restore")
                .and_then(|r| shell(&r["shell"]))
                .unwrap_or_default();
            assert!(
                restore.ends_with(" restore mail"),
                "{id}: a mailto row restores through `… restore mail`"
            );
        }
        // A send row first proves that Mail's front window is the eval's own compose window.
        if mode == "send" {
            assert!(
                setup_shell
                    .as_deref()
                    .is_some_and(|s| s.ends_with(" setup mail-compose")),
                "{id}: send rows need setup.shell `… setup mail-compose`"
            );
        }
    }

    // Preconditions the review called out, by id.
    let by_id: std::collections::HashMap<&str, &Value> =
        rows.iter().map(|r| (s(r, "id"), r)).collect();
    for (id, state) in [
        ("music-001", "music-paused"),
        ("music-002", "music-playing"),
        ("music-003", "music-playing"),
        ("music-004", "music-playing"),
        ("music-005", "music-levels"),
        ("music-006", "music-levels"),
        ("music-007", "music-levels"),
        ("music-008", "music-levels"),
        ("preview-009", "preview-page2"),
        ("preview-010", "preview-markup"),
        ("safari-001", "safari-back"),
        ("safari-002", "safari-forward"),
        ("finder-001", "finder-back"),
        ("finder-002", "finder-forward"),
        ("finder-015", "finder-select"),
        ("finder-016", "finder-select"),
        ("notes-011", "notes-gallery"),
        ("textedit-015", "textedit-edited"),
        ("numbers-015", "numbers-edited"),
        ("numbers-016", "numbers-undone"),
    ] {
        let sh = by_id[id]["setup"]["shell"].as_str().unwrap_or("");
        assert!(
            sh.ends_with(&format!(" setup {state}")),
            "{id}: setup must establish `{state}`, got `{sh}`"
        );
    }
    // Rows that end a window's life or change its mode are `change` rows with a restore.
    for id in [
        "notes-020",
        "textedit-019",
        "textedit-020",
        "textedit-017",
        "calendar-017",
        "calendar-018",
        "calendar-019",
        "preview-020",
        "safari-005",
        "safari-020",
        "music-019",
    ] {
        assert_eq!(
            s(by_id[id], "mode"),
            "change",
            "{id}: it changes window state, so it is a change row"
        );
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
    let mut long_blocks = std::collections::HashMap::<String, String>::new();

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

        // Guard rails: every setup/check/cleanup command stays inside ~/WingsuitTests,
        // or touches only items named `Wingsuit test …`.
        let cleanup = t.get("cleanup").map(|c| {
            c.as_str()
                .unwrap_or_else(|| panic!("{name}: cleanup must be a string"))
        });
        let mut commands: Vec<&str> = setup
            .iter()
            .map(|c| c.as_str().expect("setup entry string"))
            .collect();
        commands.push(check);
        if let Some(c) = cleanup {
            assert!(!c.trim().is_empty(), "{name}: cleanup is empty");
            commands.push(c);
        }
        let all = commands.join("\n");
        assert!(
            !instruction.contains('@'),
            "{name}: no addresses in the instruction, use $MAIL_TEST_ADDRESS"
        );
        lint_shell(&name, &all);
        for (i, cmd) in commands.iter().enumerate() {
            assert_sh_parses(&format!("{name}: command {i}"), cmd);
            // No block longer than 5 lines may be shared between task files: compare every
            // run of 6 consecutive lines.
            let lines: Vec<&str> = cmd
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            for win in lines.windows(6) {
                let key = win.join("\n");
                let other = long_blocks.entry(key).or_insert_with(|| name.clone());
                assert!(
                    *other == name,
                    "{name}: shares a block of more than 5 lines with {other}: move it into a script"
                );
            }
        }
        // Finder tasks are confined to ~/WingsuitTests/, by name.
        if category == "files" || instruction.contains("Finder") {
            assert!(
                instruction.contains("WingsuitTests"),
                "{name}: a Finder task must name ~/WingsuitTests/ in its instruction"
            );
        }
        // Leftover state: what a task makes in Notes, Calendar or Mail is cleaned up through
        // `state.sh cleanup <kind>` (exact names, see creates_are_exact_names_and_torn_down),
        // and the local site's Safari windows through `make-site.sh close`.
        let setup_text = commands[..setup.len()].join("\n");
        for (app, kind) in [
            ("Notes", "notes"),
            ("Calendar", "calendar"),
            ("Mail", "mail"),
        ] {
            if all.contains(&format!("tell application \"{app}\"")) {
                let c = cleanup.unwrap_or_else(|| panic!("{name}: touches {app}, needs cleanup"));
                assert!(
                    c.contains(&format!("commands/state.sh\" cleanup {kind} ")),
                    "{name}: cleanup does not tear down {app} through `state.sh cleanup {kind}`"
                );
            }
        }
        if all.contains("tell application \"Safari\"") || setup_text.contains("make-site.sh") {
            assert!(
                cleanup.is_some_and(|c| c.contains("make-site.sh\" close ")),
                "{name}: Safari tasks close the site's windows with `make-site.sh close`"
            );
        }
        // Notes tasks work inside the evals' own `Wingsuit Tests` folder.
        if all.contains("tell application \"Notes\"") {
            assert!(
                setup_text.contains("commands/state.sh\" setup notes-folder"),
                "{name}: Notes tasks set up the evals' own folder with `state.sh setup notes-folder`"
            );
            assert!(
                instruction.contains("Wingsuit Tests folder"),
                "{name}: the instruction must send the new note to the Wingsuit Tests folder"
            );
        }
        // Every check that names the test address fails when it is empty.
        if check.contains("$MAIL_TEST_ADDRESS") {
            assert!(
                check.contains("[ -n \"$MAIL_TEST_ADDRESS\" ] || exit 1"),
                "{name}: check must fail when MAIL_TEST_ADDRESS is empty"
            );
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

#[test]
fn site_tasks_share_one_generator() {
    let dir = evals_dir().join("tasks");
    let mut calling = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|x| x != "toml") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("<<'EOF'") || text.contains("osascript"),
            "{}: heredoc site generator belongs in fixtures/make-site.sh",
            path.display()
        );
        if text.contains("make-site.sh") {
            calling += 1;
        }
    }
    assert_eq!(calling, 7, "tasks 16-21 and 29 call make-site.sh");
    let script = std::fs::read_to_string(fixtures_dir().join("make-site.sh")).unwrap();
    for page in [
        "index.html",
        "pricing.html",
        "docs.html",
        "contact.html",
        "form.html",
        "result.html",
        "long.html",
    ] {
        assert!(script.contains(page), "make-site.sh must write {page}");
    }
}

#[test]
fn eval_scripts_valid() {
    let labels = state_labels();
    assert!(
        labels.len() >= 30,
        "state.sh has only {} cases",
        labels.len()
    );
    let mut all_text = String::new();
    for path in eval_script_paths() {
        assert_script_parses(&path);
        let text = std::fs::read_to_string(&path).unwrap();
        lint_shell(&path.display().to_string(), &text);
        all_text.push_str(&text);
    }
    // Every app a check, setup or restore scripts must be in the one-time Automation step.
    let mut sources = all_text.clone();
    for entry in std::fs::read_dir(evals_dir().join("tasks")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|x| x == "toml") {
            sources.push_str(&std::fs::read_to_string(path).unwrap());
        }
    }
    let setup = std::fs::read_to_string(repo_root().join("scripts/setup-evals.sh")).unwrap();
    let list = setup
        .split("APPS=(")
        .nth(1)
        .and_then(|r| r.split(')').next())
        .expect("setup-evals.sh must define APPS=( … )");
    let listed: HashSet<&str> = list.split('"').skip(1).step_by(2).collect();
    for app in tell_apps(&sources) {
        assert!(
            listed.contains(app.as_str()),
            "setup-evals.sh does not trigger the Automation prompt for {app}"
        );
    }
    assert!(
        listed.contains("System Events"),
        "menu and window scripting needs System Events"
    );
}

#[test]
fn setup_evals_dry_run_changes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let script = repo_root().join("scripts/setup-evals.sh");
    let run = |arg: &str| {
        std::process::Command::new("bash")
            .arg(&script)
            .arg(arg)
            .env("HOME", home.path())
            .output()
            .expect("run setup-evals.sh")
    };
    let out = run("--dry-run");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "dry run failed: {stdout}");
    for app in [
        "Safari",
        "Notes",
        "Mail",
        "Calendar",
        "Music",
        "System Events",
    ] {
        assert!(
            stdout.contains(app),
            "dry run does not mention {app}:\n{stdout}"
        );
    }
    assert!(
        stdout.contains("would"),
        "dry run must say what it would do"
    );
    assert_eq!(
        std::fs::read_dir(home.path()).unwrap().count(),
        0,
        "dry run wrote into HOME"
    );

    // `--check` is what `make eval` runs: it refuses until the marker exists.
    assert!(
        !run("--check").status.success(),
        "no marker yet: must refuse"
    );
    let marker = home
        .path()
        .join("Library/Application Support/Wingsuit/evals-setup-ok");
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, "ok\n").unwrap();
    assert!(run("--check").status.success(), "marker present: must pass");
}

#[test]
fn eval_docs_state_the_contract() {
    let readme = std::fs::read_to_string(evals_dir().join("README.md")).unwrap();
    for needle in [
        "cleanup",
        "restore",
        "setup-evals",
        "Application Support/Wingsuit",
        "evals-setup-ok",
        "independent",
        "WS_EVALS",
        "Wingsuit Scratch",
        "Wingsuit test",
        "whether the check passed or failed",
        // The runner contract the fail-closed teardown relies on.
        "A non-zero `setup` exit skips the row",
        "`check` runs only after a successful setup",
        "`restore` and `cleanup` run only when setup succeeded",
        "Every teardown is fail-closed",
        "`creates`",
        "`#ok`",
    ] {
        assert!(
            readme.contains(needle),
            "evals/README.md must mention `{needle}`"
        );
    }
    for stale in [
        "so teardown can delete by that name",
        "Deletes are by name prefix",
        "deletes only `Wingsuit test` items",
    ] {
        assert!(
            !readme.contains(stale),
            "evals/README.md still describes prefix deletes: `{stale}`"
        );
    }
    assert!(
        !readme.contains("Grant it once, ahead of a run (`make setup`)"),
        "README still points the Automation grant at `make setup`"
    );
    let onboarding = std::fs::read_to_string(repo_root().join("docs/onboarding.md")).unwrap();
    assert!(
        onboarding.contains("setup-evals"),
        "onboarding must explain setup-evals"
    );
    assert!(
        !onboarding.contains(
            "Not needed: Full Disk Access, Automation for every app, or an admin password."
        ),
        "onboarding line about Automation is stale"
    );
    let makefile = std::fs::read_to_string(repo_root().join("Makefile")).unwrap();
    assert!(
        makefile.contains("\nsetup-evals:"),
        "Makefile needs a setup-evals target"
    );
}

/// The Numbers restore closes only the import setup recorded (`numbers-ours`), never "every
/// unsaved Q4 missing from the before list": Numbers can reopen your own unsaved Q4 at launch,
/// after that list was taken. And setup takes the before list only once Numbers is running
/// and its reopened windows have settled, so a reopened Q4 of yours makes setup refuse.
#[test]
fn numbers_restore_closes_only_the_recorded_import() {
    let text = read_repo("evals/commands/state.sh");
    let close = function_body(&text, "numbers_close_new_q4")
        .expect("state.sh: numbers_close_new_q4() is missing");
    assert!(
        close.contains("record_get numbers-ours"),
        "numbers_close_new_q4() must close by the recorded import id"
    );
    // A task's agent opens Q4.csv itself, so no id was recorded: restore then adopts the one
    // new never-saved Q4 holding the fixture header (numbers_find_ours, one try), or nothing.
    assert!(
        close.contains("numbers_find_ours 1"),
        "with no recorded id, numbers_close_new_q4() adopts the task's import through numbers_find_ours (one try)"
    );
    assert!(
        !close.contains("does not contain i"),
        "numbers_close_new_q4() must not pick documents by exclusion"
    );
    let arm = state_arm(&text, "setup:numbers-before").join("\n");
    let settle = arm
        .find("numbers_launch_settled")
        .expect("setup:numbers-before must start Numbers and let it settle first");
    let record = arm
        .find("record_put numbers-before")
        .expect("setup:numbers-before must record the before list");
    assert!(
        settle < record,
        "Numbers must be running and settled before the before list is taken"
    );
    let launch = function_body(&text, "numbers_launch_settled")
        .expect("state.sh: numbers_launch_settled() is missing");
    assert!(
        launch.contains("open -g -a Numbers"),
        "numbers_launch_settled() starts Numbers in the background, never activating it"
    );
}

/// Setup adopts a new unsaved Q4 as its import only if it holds the fixture's header row, so an
/// unsaved Q4 of yours that Numbers reopens late can't be mistaken for the import and edited.
#[test]
fn numbers_import_is_identified_by_the_fixture_header() {
    let header = read_repo("evals/tasks/fixtures/Q4.csv")
        .lines()
        .next()
        .expect("Q4.csv has a header row")
        .trim()
        .to_string();
    let find = function_body(&read_repo("evals/commands/state.sh"), "numbers_find_ours")
        .expect("state.sh: numbers_find_ours() is missing");
    assert!(
        find.contains(&format!("\"{header}\"")),
        "numbers_find_ours() must require the fixture header `{header}`"
    );
}
