//! Wingsuit works the same for every app and every site: nothing in its code is keyed on one.
//! What it knows about an app it reads from the app, from macOS or from the person's settings.
//!
//! This reads every crate's shipping source and fails when a string names an app, a site or a
//! bundle id. The few that must are listed in [`ALLOWED`], each with its reason. Tests, fakes
//! and comments may name what they like, and so may the examples in a prompt.

use std::path::{Path, PathBuf};

/// `(end of the file's path, text in the line, why)`.
const ALLOWED: &[(&str, &str, &str)] = &[
    (
        "eyes/src/blackout.rs",
        "\"com.",
        "the default Never look at list, editable in Settings",
    ),
    (
        "pilot/src/config.rs",
        "\"com.apple.",
        "the default ask-first list, editable in Settings",
    ),
    (
        "pilot/src/sysprompt.rs",
        "\"com.apple.",
        "macOS's own prompts, which are the person's to answer",
    ),
    (
        "pilot/src/files/",
        "com.apple.FinderInfo",
        "the name of a file attribute",
    ),
    ("llm/src/compat.rs", "", "the model providers"),
    (
        "core/src/runtime.rs",
        "ANTHROPIC_API",
        "a model provider's address",
    ),
    (
        "hands/src/ax.rs",
        "Cf::string(\"https://example.com/\")",
        "asks macOS which app opens links",
    ),
    (
        "core/src/runtime.rs",
        "ant auth login in Terminal",
        "help text",
    ),
    (
        "core/src/mcp_server.rs",
        "in the user's apps, like saying it to Wingsuit",
        "an example in a tool's description",
    ),
    // Named apps to test against: never part of what runs when someone asks for something.
    ("core/src/eval/", "", "evals"),
    ("core/src/e2e.rs", "", "end-to-end checks"),
];

/// Apps and sites a rule might be tempted to name.
const NAMES: &[&str] = &[
    "Safari",
    "Chrome",
    "Firefox",
    "Dia",
    "Arc",
    "Brave",
    "Edge",
    "Opera",
    "Vivaldi",
    "Spotify",
    "Slack",
    "Notion",
    "Gmail",
    "WhatsApp",
    "Telegram",
    "Discord",
    "Zoom",
    "Figma",
    "Finder",
    "TextEdit",
    "Calculator",
    "Numbers",
    "Pages",
    "Keynote",
    "Wikipedia",
    "Google",
    "Wordle",
    "Tango",
    "LinkedIn",
    "YouTube",
    "Reddit",
    "Twitter",
    "Outlook",
    "Excel",
    "Obsidian",
    "Xcode",
    "iTerm",
    "Terminal",
    "Music",
    "Calendar",
    "Reminders",
    "Photos",
    "Messages",
    "Contacts",
    "Mail",
    "Notes",
    "Preview",
    "Keychain",
    "1Password",
];

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read a source folder") {
        let path = entry.expect("entry").path();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if path.is_dir() {
            if name != "tests" {
                sources(&path, found);
            }
        } else if name.ends_with(".rs")
            && !matches!(name.as_str(), "fake.rs" | "testing.rs" | "tests.rs")
        {
            found.push(path);
        }
    }
}

/// The text inside a line's double quotes.
fn strings(line: &str) -> Vec<String> {
    let (mut out, mut cur, mut inside, mut escaped) = (Vec::new(), String::new(), false, false);
    for c in line.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' if inside => {
                out.push(std::mem::take(&mut cur));
                inside = false;
            }
            '"' => inside = true,
            _ if inside => cur.push(c),
            _ => {}
        }
    }
    out
}

/// A reverse-DNS name with at least three parts: "com.example.app".
fn bundle_id(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
        .any(|w| {
            let parts: Vec<&str> = w.split('.').filter(|p| !p.is_empty()).collect();
            parts.len() >= 3
                && matches!(
                    parts[0],
                    "com" | "org" | "net" | "io" | "app" | "company" | "us"
                )
        })
}

/// A web address on a named host: "https://example.com/a", not "https://" or a loopback one.
fn web_address(text: &str) -> bool {
    text.split("://").skip(1).any(|rest| {
        let host = rest.split(['/', ':', '?']).next().unwrap_or_default();
        host.contains('.') && !host.split('.').all(|l| l.parse::<u8>().is_ok())
    })
}

fn names_one(text: &str) -> bool {
    bundle_id(text)
        || web_address(text)
        || text
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| NAMES.contains(&w))
}

#[test]
fn no_rule_is_keyed_on_an_app_or_a_site() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()
        .expect("crates/");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&crates).expect("read crates/") {
        let src = entry.expect("entry").path().join("src");
        if src.is_dir() {
            sources(&src, &mut files);
        }
    }
    assert!(files.len() > 50, "only {} files read", files.len());
    let mut found = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(&path).expect("read a source file");
        // A file's own tests sit at its end, after the module's test marker.
        let code = text.split("\n#[cfg(test)]\nmod ").next().unwrap_or(&text);
        let shown = path.to_string_lossy();
        for (n, line) in code.lines().enumerate() {
            let line = line.trim();
            if line.starts_with("//") || !strings(line).iter().any(|s| names_one(s)) {
                continue;
            }
            let allowed = ALLOWED
                .iter()
                .any(|(file, part, _)| shown.contains(file) && line.contains(part));
            if !allowed {
                found.push(format!("{shown}:{}: {line}", n + 1));
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn the_scan_sees_names_and_ids() {
    assert!(names_one("com.example.app"));
    assert!(names_one("open Safari"));
    assert!(names_one("https://example.com/a"));
    assert!(!names_one("http://127.0.0.1:8080/v1"));
    assert!(!names_one("com.apple"));
    assert!(!names_one("a page with notes"));
    assert_eq!(
        strings(r#"if app == "Mail" || x == "a\"b" {"#),
        ["Mail", "ab"]
    );
}
