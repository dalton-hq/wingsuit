//! Shared by the live end-to-end tests (`crates/core/tests/e2e_*.rs`, Task 40).
//!
//! Everything here drives the real desktop, so only `#[ignore]` tests call it, through
//! `make e2e` with the user present. What the tests assert is decided by the pure, hermetically
//! tested checks in `wingsuit_core::e2e`.
//!
//! House rules, which every helper keeps:
//! - Files live under `~/WingsuitTests/`. Every item a test makes (a file, a TextEdit document,
//!   a note in the evals' own `Wingsuit Tests` Notes folder, a Stickies note, a Mail draft to
//!   the test address, a Numbers document) is recognised by its exact path, id or name, and
//!   only that item is closed or deleted afterwards.
//! - Apps open with `open -g` (no activation). The one exception is Stickies, which a test
//!   brings to the front on purpose: it stands in for the app the user is typing in.
//! - Keys are posted only by `key-poster`, only into Stickies, and it stops the moment
//!   anything else is frontmost.
//! - AppleScript goes to apps `make setup-evals` already raised the Automation prompt for
//!   (TextEdit, Notes, Mail, Numbers, System Events), never to a new one, so a run asks nothing.
#![allow(dead_code)] // each test binary uses its own part of this module

use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use wingsuit_core::config::Config;
use wingsuit_core::e2e::{self, Sample};
use wingsuit_core::eval::EvalEnv;
use wingsuit_core::relay::Relay;
use wingsuit_core::{paths, server};
use wingsuit_trace::span::Span;

pub const STICKIES: &str = "com.apple.Stickies";
/// How long one live task may run before the test gives up on it.
pub const TASK_LIMIT: Duration = Duration::from_secs(180);

// ---------------------------------------------------------------- preconditions

/// The checkout this test was built from.
pub fn repo_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.canonicalize().unwrap_or(root)
}

/// `shell/build/<name>`, which `make -C shell tools` (and `make e2e`) builds.
pub fn tool(name: &str) -> PathBuf {
    let path = repo_root().join("shell/build").join(name);
    assert!(
        path.is_file(),
        "{} is missing: run `make -C shell tools` (make e2e builds it)",
        path.display()
    );
    path
}

/// Fails unless Wingsuit.app's core answers on its socket: the focus, Esc Esc and overlay
/// tests run through the app, where the user sees the overlay and Esc Esc is heard.
pub async fn require_app() {
    let socket = paths::socket_path();
    assert!(
        server::core_running(&socket).await,
        "Wingsuit.app is not running (nothing answers on {}). Start it in the background with \
         `open -g shell/build/Wingsuit.app` after granting its permissions (docs/onboarding.md, \
         step 5), then run make e2e again.",
        socket.display()
    );
}

/// A relay into the running app, as `wingsuit do` uses.
pub async fn relay() -> Relay {
    Relay::connect(&paths::socket_path())
        .await
        .expect("Wingsuit.app is running but did not take the test as an agent client")
}

/// The user's settings (`~/Library/Application Support/Wingsuit/config.toml`).
pub fn user_config() -> Config {
    let path = paths::config_path();
    Config::load_or_default(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// `~/WingsuitTests`, created if missing.
pub fn tests_dir() -> PathBuf {
    let dir = paths::tests_dir();
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("creating {}: {e}", dir.display()));
    dir
}

/// What `evals/commands/state.sh` needs: `WS_EVALS`, `WS_FIXTURES`, `MAIL_TEST_ADDRESS`.
pub fn eval_env(mail_test_address: &str) -> EvalEnv {
    EvalEnv {
        evals_dir: repo_root().join("evals"),
        mail_test_address: mail_test_address.to_string(),
    }
}

// ---------------------------------------------------------------- processes

/// Runs `script` with `sh -c`, the eval variables exported. Ok(stdout) or Err(stdout + stderr).
pub fn sh(script: &str, env: &EvalEnv) -> Result<String, String> {
    let out = Command::new("sh")
        .arg("-c")
        .arg(script)
        .envs(env.vars())
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not start sh: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(format!(
            "{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Runs AppleScript `script` (its `on run argv` gets `args`). Ok(trimmed stdout) or Err(stderr).
pub fn osascript(script: &str, args: &[&str]) -> Result<String, String> {
    let mut child = Command::new("osascript")
        .arg("-")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start osascript: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .map_err(|e| format!("writing the script: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("osascript: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// `open -g -a <app> [path]`: launches or opens in the background, never activating it.
pub fn open_background(app: &str, path: Option<&Path>) -> Result<(), String> {
    let mut cmd = Command::new("open");
    cmd.args(["-g", "-a", app]);
    if let Some(p) = path {
        cmd.arg(p);
    }
    let status = cmd.status().map_err(|e| format!("open: {e}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("open -g -a {app} failed ({status})"))
}

// ---------------------------------------------------------------- cleanup

type Step = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// Undo steps, run newest first by [`Cleanup::run`] or on drop, so a failing assertion still
/// leaves nothing behind. A step that fails or panics is reported and the rest still run.
#[derive(Default)]
pub struct Cleanup {
    steps: Vec<(String, Step)>,
}

impl Cleanup {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, what: &str, step: impl FnOnce() -> Result<(), String> + Send + 'static) {
        self.steps.push((what.to_string(), Box::new(step)));
    }

    /// Runs every step now, newest first.
    pub fn run(&mut self) {
        while let Some((what, step)) = self.steps.pop() {
            match catch_unwind(AssertUnwindSafe(step)) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => eprintln!("cleanup: {what}: {e}"),
                Err(_) => eprintln!("cleanup: {what}: panicked"),
            }
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        self.run();
    }
}

// ---------------------------------------------------------------- the tools

/// A running `frontmost-sampler --interval-ms 10 --duration-ms N`.
pub struct Sampler {
    child: Option<Child>,
}

impl Sampler {
    pub fn start(duration_ms: u64) -> Sampler {
        let child = Command::new(tool("frontmost-sampler"))
            .args([
                "--interval-ms",
                "10",
                "--duration-ms",
                &duration_ms.to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("starting frontmost-sampler");
        Sampler { child: Some(child) }
    }

    /// Stops it and returns every change it printed.
    pub fn stop(mut self) -> Result<Vec<Sample>, String> {
        let mut child = self.child.take().ok_or("already stopped")?;
        let _ = child.kill();
        let out = child
            .wait_with_output()
            .map_err(|e| format!("frontmost-sampler: {e}"))?;
        e2e::parse_samples(&String::from_utf8_lossy(&out.stdout))
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// The frontmost app's bundle id now, as the sampler sees it.
pub fn frontmost_now() -> Option<String> {
    let out = Command::new(tool("frontmost-sampler"))
        .args(["--interval-ms", "10", "--duration-ms", "100"])
        .output()
        .ok()?;
    let samples = e2e::parse_samples(&String::from_utf8_lossy(&out.stdout)).ok()?;
    samples.last().map(|s| s.bundle_id.clone())
}

/// Waits up to `limit` for `bundle_id` to be frontmost.
pub fn wait_frontmost(bundle_id: &str, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if frontmost_now().as_deref() == Some(bundle_id) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// `key-poster type <text> --expect-frontmost <bundle_id>`: types as the user would, only while
/// that app is frontmost.
pub fn key_type(text: &str, bundle_id: &str) -> Result<(), String> {
    key_poster(&["type", text, "--expect-frontmost", bundle_id]).map(|_| ())
}

/// `key-poster esc-esc --gap-ms <gap> --expect-frontmost <bundle_id>`: the two Esc key-down
/// times, on the spans' clock.
pub fn esc_esc(gap_ms: u64, bundle_id: &str) -> Result<Vec<u64>, String> {
    let out = key_poster(&[
        "esc-esc",
        "--gap-ms",
        &gap_ms.to_string(),
        "--expect-frontmost",
        bundle_id,
    ])?;
    Ok(out
        .lines()
        .filter_map(|l| l.strip_suffix(" esc")?.parse().ok())
        .collect())
}

fn key_poster(args: &[&str]) -> Result<String, String> {
    let out = Command::new(tool("key-poster"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not start key-poster: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "key-poster exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

// ---------------------------------------------------------------- traces

/// The spans in the user's `traces.db` (Wingsuit.app's core writes there) that started in
/// `[from_ns, to_ns]`. Empty when there is no database yet.
pub fn spans_between(from_ns: u64, to_ns: u64) -> Vec<Span> {
    let db = paths::traces_db();
    if !db.is_file() {
        return Vec::new();
    }
    let read = || -> rusqlite::Result<Vec<Span>> {
        let conn =
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut stmt = conn.prepare(
            "SELECT run, name, start_ns, end_ns, utterance, agent, attrs FROM spans
             WHERE start_ns BETWEEN ?1 AND ?2 ORDER BY start_ns, rowid",
        )?;
        let clamp = |t: u64| i64::try_from(t).unwrap_or(i64::MAX);
        let rows = stmt.query_map([clamp(from_ns), clamp(to_ns)], |r| {
            Ok(Span {
                run: r.get(0)?,
                name: r.get(1)?,
                start_ns: r.get::<_, i64>(2)? as u64,
                end_ns: r.get::<_, i64>(3)? as u64,
                utterance: r.get::<_, Option<i64>>(4)?.map(|u| u as u64),
                agent: r.get(5)?,
                attrs: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
            })
        })?;
        rows.collect()
    };
    let spans = read().unwrap_or_else(|e| panic!("reading {}: {e}", db.display()));
    e2e::in_window(&spans, from_ns, to_ns)
}

/// Polls `traces.db` (the app's writer commits in the background) until the spans from
/// `from_ns` on satisfy `ready`, or `limit` passes. Returns the last spans read.
pub async fn wait_spans(
    from_ns: u64,
    limit: Duration,
    ready: impl Fn(&[Span]) -> bool,
) -> Vec<Span> {
    let deadline = Instant::now() + limit;
    loop {
        let spans = spans_between(from_ns, u64::MAX);
        if ready(&spans) || Instant::now() >= deadline {
            return spans;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

// ---------------------------------------------------------------- TextEdit

/// A plain-text file under `~/WingsuitTests/`, open in TextEdit in the background.
#[derive(Clone)]
pub struct TextDoc {
    pub path: PathBuf,
}

const TEXTEDIT_WAIT: &str = r#"
on run argv
  set want to item 1 of argv
  tell application "TextEdit"
    repeat 40 times
      repeat with d in documents
        try
          considering case
            if (path of d) is want then return "ok"
          end considering
        end try
      end repeat
      delay 0.25
    end repeat
  end tell
  error "TextEdit never opened " & want number 3
end run
"#;

const TEXTEDIT_TEXT: &str = r#"
on run argv
  set want to item 1 of argv
  tell application "TextEdit"
    repeat with d in documents
      try
        considering case
          if (path of d) is want then return text of d
        end considering
      end try
    end repeat
  end tell
  error "no TextEdit document is open on " & want number 3
end run
"#;

/// How many TextEdit documents are open that are not files under the given folder (untitled
/// ones count). "0" when TextEdit is not running.
const TEXTEDIT_OTHERS: &str = r#"
on run argv
  set root to item 1 of argv
  if application "TextEdit" is not running then return "0"
  tell application "TextEdit"
    set n to 0
    repeat with d in documents
      set p to missing value
      try
        set p to path of d
      end try
      if p is missing value then
        set n to n + 1
      else
        considering case
          if p does not start with root then set n to n + 1
        end considering
      end if
    end repeat
    return n as text
  end tell
end run
"#;

/// GUARDED: closes, without saving, only the documents whose path is exactly the test's.
const TEXTEDIT_CLOSE: &str = r#"
on run argv
  set want to item 1 of argv
  if application "TextEdit" is not running then return
  tell application "TextEdit"
    repeat with d in (documents as list)
      try
        set ours to false
        considering case
          if (path of d) is want then set ours to true
        end considering
        if ours then
          with timeout of 20 seconds
            close d saving no
          end timeout
        end if
      end try
    end repeat
  end tell
end run
"#;

/// Refuses to go on while TextEdit has a document of the user's open (anything but a file
/// under `~/WingsuitTests/`): an agent told to type "in TextEdit" could reach it.
pub fn textedit_clear() -> Result<(), String> {
    let root = format!("{}/", tests_dir().display());
    match osascript(TEXTEDIT_OTHERS, &[&root])?.as_str() {
        "0" => Ok(()),
        n => Err(format!(
            "TextEdit has {n} document(s) open that are not the tests' own: save and close them \
             first, so the agents can only reach the test's document"
        )),
    }
}

impl TextDoc {
    /// Writes an empty `~/WingsuitTests/<name>` and opens it in TextEdit in the background.
    /// Refuses while TextEdit has a document of the user's open ([`textedit_clear`]).
    pub fn create(name: &str) -> Result<TextDoc, String> {
        textedit_clear()?;
        let path = tests_dir().join(name);
        std::fs::write(&path, "").map_err(|e| format!("writing {}: {e}", path.display()))?;
        open_background("TextEdit", Some(&path))?;
        let doc = TextDoc { path };
        osascript(TEXTEDIT_WAIT, &[&doc.path_str()])?;
        Ok(doc)
    }

    fn path_str(&self) -> String {
        self.path.display().to_string()
    }

    /// The document's text as it is now, saved or not.
    pub fn text(&self) -> Result<String, String> {
        osascript(TEXTEDIT_TEXT, &[&self.path_str()])
    }

    /// Closes it without saving and removes the file.
    pub fn close(&self) -> Result<(), String> {
        let closed = osascript(TEXTEDIT_CLOSE, &[&self.path_str()]);
        let removed = std::fs::remove_file(&self.path)
            .or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            })
            .map_err(|e| format!("removing {}: {e}", self.path.display()));
        closed.map(|_| ()).and(removed)
    }
}

// ---------------------------------------------------------------- Notes

/// A note of the test's own in the evals' `Wingsuit Tests` Notes folder (Notes keeps no files,
/// so this is its stand-in for `~/WingsuitTests/`), recognised by its id.
#[derive(Clone)]
pub struct Note {
    pub id: String,
}

/// Makes the note in the one folder named `Wingsuit Tests` (state.sh made it) and shows it.
const NOTES_CREATE: &str = r#"
on run argv
  set title to item 1 of argv
  tell application "Notes"
    set fs to (every folder whose name is "Wingsuit Tests")
    if (count of fs) is not 1 then error "expected exactly one Notes folder named Wingsuit Tests" number 3
    set n to make new note at (item 1 of fs) with properties {name:title, body:"<div><h1>" & title & "</h1></div><div><br></div>"}
    set nid to id of n
    show n
    return nid
  end tell
end run
"#;

const NOTES_TEXT: &str = r#"
on run argv
  tell application "Notes" to return plaintext of note id (item 1 of argv)
end run
"#;

/// GUARDED: deletes the note only by its id, and only while it is still in `Wingsuit Tests`
/// with a name that starts `Wingsuit e2e`.
const NOTES_DELETE: &str = r#"
on run argv
  set nid to item 1 of argv
  if application "Notes" is not running then return
  tell application "Notes"
    if not (exists note id nid) then return
    set n to note id nid
    if (name of container of n) is not "Wingsuit Tests" then error "the test's note left Wingsuit Tests; not deleted" number 3
    considering case
      if (name of n) does not start with "Wingsuit e2e" then error "the test's note was renamed; not deleted" number 3
    end considering
    delete n
  end tell
end run
"#;

impl Note {
    /// Makes sure the evals' folder exists (`state.sh setup notes-folder`), then makes the note
    /// `title` (it must start with `Wingsuit e2e`) in it and shows it.
    pub fn create(env: &EvalEnv, title: &str) -> Result<Note, String> {
        assert!(
            title.starts_with("Wingsuit e2e"),
            "a test note's name starts with Wingsuit e2e"
        );
        open_background("Notes", None)?;
        sh("sh \"$WS_EVALS/commands/state.sh\" setup notes-folder", env)?;
        let id = osascript(NOTES_CREATE, &[title])?;
        Ok(Note { id })
    }

    /// The note's text.
    pub fn text(&self) -> Result<String, String> {
        osascript(NOTES_TEXT, &[&self.id])
    }

    /// Deletes it (to Notes' Recently Deleted).
    pub fn delete(&self) -> Result<(), String> {
        osascript(NOTES_DELETE, &[&self.id]).map(|_| ())
    }
}

// ---------------------------------------------------------------- Stickies

/// A Stickies note the test made and brought to the front on purpose: the app the user is
/// typing in while the agents work. Found again by the marker it starts with. Stickies has no
/// AppleScript of its own, so it is handled through System Events (Accessibility).
#[derive(Clone)]
pub struct Sticky {
    pub marker: String,
    was_running: bool,
}

const STICKIES_RUNNING: &str = r#"
tell application "System Events" to return (exists process "Stickies") as text
"#;

const STICKIES_NEW_NOTE: &str = r#"
tell application "System Events" to tell process "Stickies"
  click menu item "New Note" of menu "File" of menu bar 1
end tell
"#;

/// The text of the one Stickies note that starts with the marker.
const STICKIES_TEXT: &str = r#"
on run argv
  set marker to item 1 of argv
  tell application "System Events" to tell process "Stickies"
    repeat with w in windows
      set t to my noteText(w)
      considering case
        if t starts with marker then return t
      end considering
    end repeat
  end tell
  error "no Stickies note starts with the test's marker" number 3
end run

on noteText(w)
  tell application "System Events"
    try
      return value of text area 1 of scroll area 1 of w
    end try
    try
      repeat with e in (entire contents of w)
        if role of e is "AXTextArea" then return value of e
      end repeat
    end try
  end tell
  return ""
end noteText
"#;

/// GUARDED: empties and closes only the note that starts with the marker; quits Stickies only
/// when the test started it (Stickies saves every note itself, so quitting loses nothing).
const STICKIES_CLOSE: &str = r#"
on run argv
  set marker to item 1 of argv
  set quitAfter to ((item 2 of argv) is "quit")
  tell application "System Events"
    if not (exists process "Stickies") then return
    tell process "Stickies"
      repeat with w in windows
        set ours to false
        try
          considering case
            if (value of text area 1 of scroll area 1 of w) starts with marker then set ours to true
          end considering
        end try
        if ours then
          try
            set value of text area 1 of scroll area 1 of w to ""
          end try
          click (first button of w whose subrole is "AXCloseButton")
          delay 0.5
          try
            if exists sheet 1 of w then
              repeat with b in {"Delete", "Delete Note", "Don't Save", "Discard"}
                if exists button (contents of b) of sheet 1 of w then
                  click button (contents of b) of sheet 1 of w
                  exit repeat
                end if
              end repeat
            end if
          end try
          exit repeat
        end if
      end repeat
      if quitAfter then click menu item "Quit Stickies" of menu "Stickies" of menu bar 1
    end tell
  end tell
end run
"#;

impl Sticky {
    /// Brings Stickies to the front, makes a new note and types `marker` into it.
    pub fn open_front(marker: &str) -> Result<Sticky, String> {
        let was_running = osascript(STICKIES_RUNNING, &[])? == "true";
        // The one deliberate activation in the e2e tests: the user's own app, in front.
        let status = Command::new("open")
            .args(["-a", "Stickies"])
            .status()
            .map_err(|e| format!("open: {e}"))?;
        if !status.success() {
            return Err(format!("open -a Stickies failed ({status})"));
        }
        let sticky = Sticky {
            marker: marker.to_string(),
            was_running,
        };
        if !wait_frontmost(STICKIES, Duration::from_secs(10)) {
            return Err("Stickies never came to the front".into());
        }
        osascript(STICKIES_NEW_NOTE, &[])?;
        std::thread::sleep(Duration::from_millis(500));
        key_type(marker, STICKIES)?;
        Ok(sticky)
    }

    /// The note's whole text.
    pub fn text(&self) -> Result<String, String> {
        osascript(STICKIES_TEXT, &[&self.marker])
    }

    /// Empties and closes the note; quits Stickies if the test started it.
    pub fn close(&self) -> Result<(), String> {
        let quit = if self.was_running { "keep" } else { "quit" };
        osascript(STICKIES_CLOSE, &[&self.marker, quit]).map(|_| ())
    }
}
