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
        "[7/9] Optional model servers",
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
fn install_dry_run_without_options_still_lists_the_optional_step() {
    let home = tempfile::tempdir().expect("tempdir");
    let out = dry_run(home.path(), &[]);
    let all = text(&out);
    assert!(out.status.success(), "dry run failed:\n{all}");
    assert!(all.contains("[7/9] Optional model servers"), "{all}");
    assert!(all.contains("skipped"), "{all}");
    assert!(
        std::fs::read_dir(home.path()).unwrap().next().is_none(),
        "dry run left files in HOME"
    );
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
