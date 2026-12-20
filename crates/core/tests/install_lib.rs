//! The parts of `install.sh` with a choice in them (`scripts/install-lib.sh`): the one question
//! about Kev, the CLI link in `~/.local/bin`, and the PATH note.
//!
//! Hermetic: `HOME` is a tempdir, and only `bash` and `/usr/bin/expect` (for a terminal) run.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The checkout, resolved as install.sh resolves it (`cd` then `pwd`).
fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn lib() -> PathBuf {
    repo().join("scripts/install-lib.sh")
}

/// Runs `script` with the library sourced, `HOME` at `home` and `stdin` piped in (so there is no
/// terminal). Returns the exit code and what it printed.
fn bash(home: &Path, script: &str, stdin: &str) -> (i32, String) {
    use std::io::Write;
    let mut child = Command::new("bash")
        .arg("-c")
        .arg(format!("set -euo pipefail; source \"$LIB\"; {script}"))
        .env("LIB", lib())
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("bash");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap_or(-1), text)
}

/// `ask_yes` on a real terminal, answered with `reply`. True for yes.
fn answered(reply: &str) -> bool {
    let script = r#"
set timeout 20
spawn bash -c {source "$LIB"; if ask_yes "Set up Kev?" "--no-kev skips it"; then echo SAID-YES; else echo SAID-NO; fi}
expect {
  -ex {[Y/n]} {}
  timeout { exit 2 }
}
send "$env(REPLY_TEXT)\r"
expect {
  SAID-YES { exit 0 }
  SAID-NO { exit 1 }
  timeout { exit 2 }
}
"#;
    let status = Command::new("/usr/bin/expect")
        .arg("-c")
        .arg(script)
        .env("LIB", lib())
        .env("REPLY_TEXT", reply)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .expect("expect");
    match status.code() {
        Some(0) => true,
        Some(1) => false,
        other => panic!("no answer to {reply:?}: {other:?}"),
    }
}

#[test]
fn on_a_terminal_enter_is_yes_and_n_is_no() {
    assert!(answered(""));
    assert!(answered("y"));
    assert!(!answered("n"));
    assert!(!answered("No"));
}

#[test]
fn with_no_terminal_the_answer_is_the_default_yes() {
    let home = tempfile::tempdir().unwrap();
    // What is piped in is not an answer: a script feeding `install.sh` gets the default.
    let (code, text) = bash(
        home.path(),
        "ask_yes 'Set up Kev?' '--no-kev skips it'",
        "n\n",
    );
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("Set up Kev?") && text.contains("--no-kev skips it"),
        "the log says what was assumed: {text}"
    );
}

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn link(&self) -> PathBuf {
        self.dir.path().join(".local/bin/wingsuit")
    }

    /// `link_cli` to the app's core, as step 5 runs it.
    fn link_cli(&self) -> (i32, String) {
        bash(
            self.dir.path(),
            &format!("link_cli '{APP_CORE}' '{}'", repo().display()),
            "",
        )
    }

    fn points_at(&self) -> String {
        std::fs::read_link(self.link())
            .expect("a link")
            .display()
            .to_string()
    }

    fn put_link(&self, target: &str) {
        std::fs::create_dir_all(self.link().parent().unwrap()).unwrap();
        symlink(target, self.link()).unwrap();
    }
}

const APP_CORE: &str = "/Applications/Wingsuit.app/Contents/MacOS/wingsuit-core";

#[test]
fn the_cli_is_linked_into_a_folder_that_is_made_for_it() {
    let home = Home::new();
    let (code, text) = home.link_cli();
    assert_eq!(code, 0, "{text}");
    assert_eq!(home.points_at(), APP_CORE);
    // A rerun changes nothing.
    let (code, text) = home.link_cli();
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("already"), "{text}");
    assert_eq!(home.points_at(), APP_CORE);
}

#[test]
fn a_link_into_wingsuit_or_this_checkout_is_replaced() {
    let built = repo().join("target/release/wingsuit");
    for old in [
        "/Users/x/Applications/Wingsuit.app/Contents/MacOS/wingsuit-core",
        built.to_str().unwrap(),
    ] {
        let home = Home::new();
        home.put_link(old);
        let (code, text) = home.link_cli();
        assert_eq!(code, 0, "{old}: {text}");
        assert_eq!(home.points_at(), APP_CORE, "{old}: {text}");
    }
}

#[test]
fn a_link_or_file_that_is_not_wingsuits_is_left_alone() {
    let escape = format!("{}/../elsewhere/wingsuit", repo().display());
    for foreign in ["/opt/homebrew/bin/wingsuit", "../lib/wingsuit.js", &escape] {
        let home = Home::new();
        home.put_link(foreign);
        let (code, text) = home.link_cli();
        assert_eq!(code, 1, "{foreign}: {text}");
        assert_eq!(home.points_at(), foreign, "{text}");
        assert!(
            text.contains("left alone") && text.contains(APP_CORE),
            "{text}"
        );
    }
    let home = Home::new();
    std::fs::create_dir_all(home.link().parent().unwrap()).unwrap();
    std::fs::write(home.link(), "someone's script").unwrap();
    let (code, text) = home.link_cli();
    assert_eq!(code, 1, "{text}");
    assert_eq!(
        std::fs::read_to_string(home.link()).unwrap(),
        "someone's script"
    );
    assert!(!std::fs::symlink_metadata(home.link()).unwrap().is_symlink());
}

#[test]
fn local_bin_is_found_on_path_with_or_without_a_slash() {
    let home = tempfile::tempdir().unwrap();
    for (path, on) in [
        ("/usr/bin:$HOME/.local/bin", true),
        ("$HOME/.local/bin/:/usr/bin", true),
        ("/usr/bin:$HOME/.local/binx:/x$HOME/.local/bin", false),
        ("/usr/bin", false),
    ] {
        let (code, text) = bash(home.path(), &format!("local_bin_on_path \"{path}\""), "");
        assert_eq!(code == 0, on, "{path}: {text}");
    }
    for (shell, profile) in [("/bin/zsh", ".zshrc"), ("/bin/bash", ".bash_profile")] {
        let (code, text) = bash(home.path(), &format!("SHELL={shell} path_note"), "");
        assert_eq!(code, 0, "{shell}: {text}");
        let line = format!("echo 'export PATH=\"$HOME/.local/bin:$PATH\"' >> ~/{profile}");
        assert!(
            text.contains(&line),
            "{shell} should suggest {line}: {text}"
        );
    }
}
