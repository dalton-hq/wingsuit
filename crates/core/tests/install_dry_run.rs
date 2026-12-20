//! Task 41: `install.sh --dry-run` names every step and changes nothing.
//!
//! The script runs with `HOME` set to an empty tempdir. A dry run may read (`sw_vers`,
//! `uname -m`, `command -v`), but it must not write, download or install anything, so the
//! tempdir has to be empty afterwards. Nothing here touches the network or the real home.

use std::path::PathBuf;
use std::process::{Command, Output};

fn install_sh() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../install.sh")
}

/// The rustup and cargo homes of the machine running the test. With `HOME` faked, the rustup
/// shim would otherwise create `.rustup` in the fake home when the script runs `cargo --version`.
fn toolchain_homes() -> (PathBuf, PathBuf) {
    let real_home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let pick = |var: &str, dir: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .unwrap_or_else(|| real_home.join(dir))
    };
    (pick("RUSTUP_HOME", ".rustup"), pick("CARGO_HOME", ".cargo"))
}

fn dry_run(home: &std::path::Path, extra: &[&str]) -> Output {
    let (rustup_home, cargo_home) = toolchain_homes();
    Command::new("bash")
        .arg(install_sh())
        .arg("--dry-run")
        .args(extra)
        // Exercise the install with Kev even on smaller CI runners.
        .env("WINGSUIT_MEM_GIB", "16")
        .env("HOME", home)
        .env("RUSTUP_HOME", rustup_home)
        .env("CARGO_HOME", cargo_home)
        // Keep the script off the real machine's state even if it reads these.
        .env_remove("WINGSUIT_HOME")
        .env_remove("WINGSUIT_MODELS_DIR")
        .env_remove("ORT_DYLIB_PATH")
        .output()
        .expect("run bash install.sh --dry-run")
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn install_dry_run_prints_every_step_and_changes_nothing() {
    let home = tempfile::tempdir().expect("tempdir");
    let out = dry_run(home.path(), &["--with-kev", "--with-laya", "--pull-models"]);
    let all = text(&out);
    assert!(out.status.success(), "dry run failed:\n{all}");

    // The nine steps of the brief, in order, each with its own header line.
    let steps = [
        "[1/9] macOS 26+ on Apple silicon",
        "[2/9] Rust toolchain",
        "[3/9] ONNX Runtime",
        "[4/9] Build and sign Wingsuit",
        "[5/9] Install Wingsuit.app",
        "[6/9] cua-driver 0.76.3",
        "[7/9] Model servers",
        "[8/9] Speech models",
        "[9/9] wingsuit doctor",
    ];
    let mut at = 0;
    for step in steps {
        let found = all[at..]
            .find(step)
            .unwrap_or_else(|| panic!("step `{step}` missing or out of order in:\n{all}"));
        at += found + step.len();
    }

    // Step 6 either skips (cua-driver 0.76.3 is already on this Mac) or describes the pinned
    // install exactly. Either way it never mentions granting permissions to cua-driver.
    let step6 = &all[all.find("[6/9]").unwrap()..all.find("[7/9]").unwrap()];
    if !step6.contains("already installed") {
        assert!(step6.contains("CUA_DRIVER_RS_VERSION=0.76.3"), "{all}");
        assert!(step6.contains("CUA_DRIVER_RS_TELEMETRY_ENABLED=0"), "{all}");
        assert!(
            step6.contains("--no-connect --no-modify-path --no-test"),
            "{all}"
        );
        assert!(step6.contains("https://cua.ai/driver/install.sh"), "{all}");
    }
    assert!(!all.contains("permissions grant"), "{all}");
    assert!(
        !all.contains("sudo "),
        "dry run must not suggest sudo:\n{all}"
    );
    assert!(!all.contains("docker-compose"), "{all}");
    assert!(all.contains("dry run: nothing was changed"), "{all}");

    // Nothing was written: no ~/Applications, no ~/.cargo, no ~/Library, no files at all.
    let left: Vec<_> = std::fs::read_dir(home.path())
        .expect("read tempdir")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert!(left.is_empty(), "dry run left files in HOME: {left:?}");
}

#[test]
fn a_plain_install_sets_up_the_picker_and_links_the_cli() {
    let home = tempfile::tempdir().expect("tempdir");
    let out = dry_run(home.path(), &[]);
    let all = text(&out);
    assert!(out.status.success(), "dry run failed:\n{all}");
    // The one question, with its size, asked before the long work; no terminal here, so yes.
    let question = &all[..all.find("[2/9]").unwrap()];
    assert!(
        question.contains("about 3 GB") || question.contains("about 11 GB"),
        "the size is shown:\n{all}"
    );
    assert!(
        question.contains("[Y/n]") && question.contains("--no-kev"),
        "{all}"
    );
    let step7 = &all[all.find("[7/9]").unwrap()..all.find("[8/9]").unwrap()];
    assert!(step7.contains("models/kev.sh"), "{all}");
    assert!(
        step7.contains("--with-laya") && step7.contains("skipped"),
        "Laya and the Ollama models stay optional:\n{all}"
    );
    // The CLI goes to ~/.local/bin, which is not on this PATH, so the line to add is printed.
    let step5 = &all[all.find("[5/9]").unwrap()..all.find("[6/9]").unwrap()];
    assert!(step5.contains(".local/bin/wingsuit"), "{all}");
    assert!(
        all.contains("export PATH=\"$HOME/.local/bin:$PATH\""),
        "{all}"
    );
    assert!(
        std::fs::read_dir(home.path()).unwrap().next().is_none(),
        "dry run left files in HOME"
    );
}

#[test]
fn local_sets_up_ollama_its_models_kev_and_the_speech_models_in_one_go() {
    let home = tempfile::tempdir().expect("tempdir");
    let out = dry_run(home.path(), &["--local"]);
    let all = text(&out);
    assert!(out.status.success(), "dry run failed:\n{all}");
    let step7 = &all[all.find("[7/9]").unwrap()..all.find("[8/9]").unwrap()];
    for needle in [
        "scripts/install-local.sh",
        "ollama pull",
        "models/kev.sh",
        "scripts/fetch-models.sh",
    ] {
        assert!(
            step7.contains(needle),
            "`{needle}` missing from step 7:\n{all}"
        );
    }
    assert!(
        !question_asked(&all),
        "--local is the answer, so it asks nothing:\n{all}"
    );
    assert!(!all.contains("docker-compose"), "{all}");
    assert!(
        std::fs::read_dir(home.path()).unwrap().next().is_none(),
        "dry run left files in HOME"
    );
}

fn question_asked(all: &str) -> bool {
    all[..all.find("[2/9]").unwrap()].contains("[Y/n]")
}

#[test]
fn install_rejects_an_unknown_option() {
    let home = tempfile::tempdir().expect("tempdir");
    let out = Command::new("bash")
        .arg(install_sh())
        .arg("--nope")
        .env("HOME", home.path())
        .output()
        .expect("run bash install.sh --nope");
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(std::fs::read_dir(home.path()).unwrap().next().is_none());
}

/// With the pinned toolchain missing, a dry run must not run `cargo`: through the rustup shim,
/// even `cargo --version` downloads and installs the pinned toolchain. Fake `rustup` and
/// `cargo` go in the installer’s first search directory, ahead of Homebrew on CI.
#[test]
fn dry_run_never_runs_the_cargo_shim_when_the_toolchain_is_missing() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().expect("tempdir");
    let bin = home.path().join(".cargo/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let marker = bin.join("cargo-ran");
    let write_exe = |name: &str, body: &str| {
        let p = bin.join(name);
        std::fs::write(&p, format!("#!/bin/bash\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    write_exe(
        "cargo",
        &format!("touch '{}'\necho cargo 9.9.9", marker.display()),
    );
    // Only a toolchain other than the pinned one is installed.
    write_exe(
        "rustup",
        "case \"$1 $2\" in\n  'toolchain list') echo 'stable-aarch64-apple-darwin (default)' ;;\n  *) echo rustup 1.28.0 ;;\nesac",
    );
    let (rustup_home, cargo_home) = toolchain_homes();
    let out = Command::new("bash")
        .arg(install_sh())
        .arg("--dry-run")
        .env("HOME", home.path())
        .env("RUSTUP_HOME", rustup_home)
        .env("CARGO_HOME", cargo_home)
        .env_remove("WINGSUIT_HOME")
        .env_remove("WINGSUIT_MODELS_DIR")
        .env_remove("ORT_DYLIB_PATH")
        .output()
        .expect("run bash install.sh --dry-run");
    let all = text(&out);
    let step2 = &all[all.find("[2/9]").unwrap()..all.find("[3/9]").unwrap()];
    assert!(
        step2.contains("rustup toolchain install"),
        "step 2 should say it would install the pinned toolchain:\n{step2}"
    );
    assert!(!marker.exists(), "the dry run ran cargo:\n{all}");
}

#[test]
fn no_kev_skips_the_picker_and_says_what_is_lost() {
    let home = tempfile::tempdir().expect("tempdir");
    let out = dry_run(home.path(), &["--no-kev"]);
    let all = text(&out);
    assert!(out.status.success(), "dry run failed:\n{all}");
    assert!(!all.contains("[Y/n]"), "no question:\n{all}");
    assert!(!all.contains("models/kev.sh"), "{all}");
    let step7 = &all[all.find("[7/9]").unwrap()..all.find("[8/9]").unwrap()];
    assert!(
        step7.contains("Always listening") && step7.contains("--with-kev"),
        "what is lost, and how to add it:\n{all}"
    );
}

#[test]
fn with_kev_does_not_ask() {
    let home = tempfile::tempdir().expect("tempdir");
    let all = text(&dry_run(home.path(), &["--with-kev"]));
    assert!(!all.contains("[Y/n]"), "{all}");
    assert!(all.contains("models/kev.sh"), "{all}");
}

#[test]
fn local_bin_already_on_path_gets_no_note() {
    let home = tempfile::tempdir().expect("tempdir");
    let (rustup_home, cargo_home) = toolchain_homes();
    let path = format!(
        "{}/.local/bin:{}",
        home.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = Command::new("bash")
        .arg(install_sh())
        .arg("--dry-run")
        .env("HOME", home.path())
        .env("PATH", path)
        .env("RUSTUP_HOME", rustup_home)
        .env("CARGO_HOME", cargo_home)
        .env_remove("WINGSUIT_HOME")
        .env_remove("WINGSUIT_MODELS_DIR")
        .env_remove("ORT_DYLIB_PATH")
        .output()
        .expect("run bash install.sh --dry-run");
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    assert!(!all.contains("export PATH="), "{all}");
}

/// The extracted ZIP has no checkout, toolchain file or build directory. Sign two
/// inert executables ad hoc so the dry run exercises the real macOS verifier.
#[test]
fn prebuilt_verifies_the_release_before_dependencies_and_never_builds() {
    use std::fs;

    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Wingsuit Release");
    let repo = install_sh().parent().unwrap().to_owned();
    fs::create_dir_all(root.join("scripts")).unwrap();
    for file in [
        "install.sh",
        "scripts/install-lib.sh",
        "scripts/install-local.sh",
    ] {
        fs::copy(repo.join(file), root.join(file)).unwrap();
    }
    let run = || {
        Command::new("/bin/bash")
            .arg(root.join("install.sh"))
            .args(["--prebuilt", "--local", "--dry-run"])
            .env("HOME", home.path())
            .env("WINGSUIT_MEM_GIB", "16")
            .env("ORT_DYLIB_PATH", root.join("missing.dylib"))
            .env_remove("WINGSUIT_CLI")
            .env_remove("WINGSUIT_MODELS_DIR")
            .output()
            .unwrap()
    };
    let missing = run();
    assert!(!missing.status.success());
    assert!(
        text(&missing).contains("Wingsuit.app"),
        "{}",
        text(&missing)
    );

    let app = root.join("Wingsuit.app");
    let bin = app.join("Contents/MacOS");
    fs::create_dir_all(&bin).unwrap();
    fs::copy(
        repo.join("shell/Resources/Info.plist"),
        app.join("Contents/Info.plist"),
    )
    .unwrap();
    for exe in ["Wingsuit", "wingsuit-core"] {
        fs::copy("/usr/bin/true", bin.join(exe)).unwrap();
    }
    for target in [bin.join("wingsuit-core"), app.clone()] {
        let sign = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(target)
            .output()
            .unwrap();
        assert!(sign.status.success(), "{}", text(&sign));
    }

    let out = run();
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    for expected in [
        "Wingsuit Release/Wingsuit.app",
        "brew install onnxruntime",
        ".local/bin/wingsuit",
        "cua-driver 0.76.3",
        "scripts/install-local.sh",
        "ollama pull",
        "models/kev.sh",
        "scripts/fetch-models.sh",
        "wingsuit doctor",
        "dry run: nothing was changed",
    ] {
        assert!(all.contains(expected), "missing {expected}: {all}");
    }
    for forbidden in [
        "rustup",
        "cargo",
        "swiftc",
        "make-dev-identity",
        "run: make",
        "shell/build",
    ] {
        assert!(!all.contains(forbidden), "found {forbidden}: {all}");
    }

    // A changed resource must stop the install before even planning a Homebrew install.
    fs::write(app.join("Contents/unsealed.txt"), "changed").unwrap();
    let damaged = run();
    assert!(!damaged.status.success(), "{}", text(&damaged));
    assert!(text(&damaged).contains("integrity"), "{}", text(&damaged));
    assert!(!text(&damaged).contains("brew install"));
    assert!(fs::read_dir(home.path()).unwrap().next().is_none());
}

#[test]
fn double_click_asks_first_and_passes_through_the_installers_failure() {
    use std::io::Write;
    use std::process::Stdio;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Wingsuit Release");
    std::fs::create_dir(&root).unwrap();
    let name = "Install Wingsuit.command";
    std::fs::copy(
        install_sh().parent().unwrap().join("scripts").join(name),
        root.join(name),
    )
    .unwrap();
    std::fs::write(root.join("install.sh"), "echo \"called: $*\"; exit 17\n").unwrap();
    let launch = |answer: &[u8]| {
        let mut child = Command::new(root.join(name))
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(answer).unwrap();
        child.wait_with_output().unwrap()
    };
    let cancelled = launch(b"\n");
    assert!(cancelled.status.success(), "{}", text(&cancelled));
    assert!(text(&cancelled).contains("GB"));
    assert!(!text(&cancelled).contains("called:"));
    let failed = launch(b"y\n");
    assert_eq!(failed.status.code(), Some(17), "{}", text(&failed));
    assert!(text(&failed).contains("called: --prebuilt --local"));
}
