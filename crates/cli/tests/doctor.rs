//! `wingsuit doctor` from a terminal reports Wingsuit.app's own permissions, read from the
//! running app's core, and never the terminal's.
//!
//! Hermetic: the real binary with `WINGSUIT_HOME` in a short tempdir, every model server at
//! 127.0.0.1:1 (nothing listens), `CUA_DRIVER_BINARY` at nothing, and a fake core on the
//! socket that answers the doctor request with canned checks. Nothing prompts, and the app is
//! never started.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;
use wingsuit_core::doctor::{APP_BUNDLE_ID, Check, permissions_check};
use wingsuit_proto::frame::{Frame, FrameDecoder};
use wingsuit_proto::messages::{
    AgentMsg, AgentUpdate, CoreMsg, DoctorCheckMsg, PROTOCOL_VERSION, decode_json, encode_msg,
};

fn home() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("wsdr-")
        .tempdir_in("/tmp")
        .unwrap()
}

/// A PATH with the built binary's folder on it, as for a user whose shell finds `wingsuit`.
fn path_with_wingsuit() -> String {
    let bin = Path::new(env!("CARGO_BIN_EXE_wingsuit"));
    format!("{}:/usr/bin:/bin", bin.parent().unwrap().display())
}

fn wingsuit(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wingsuit"))
        .args(args)
        .env("PATH", path_with_wingsuit())
        .env("WINGSUIT_HOME", home)
        .env("CUA_DRIVER_BINARY", "/nonexistent")
        .env_remove("ANTHROPIC_API_KEY")
        .output()
        .expect("run wingsuit")
}

/// Points every model server at 127.0.0.1:1, so the doctor contacts nothing.
fn unreachable_models(home: &Path) {
    for (key, value) in [
        ("models.picker_endpoint", "http://127.0.0.1:1/v1/systemone"),
        ("models.quick_endpoint", "http://127.0.0.1:1/v1/systemone"),
        ("models.ollama_url", "http://127.0.0.1:1"),
    ] {
        let o = wingsuit(home, &["config", "set", key, value]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
}

/// `wingsuit doctor`'s stdout.
fn doctor(home: &Path) -> String {
    let o = wingsuit(home, &["doctor"]);
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// The line for check `name`, and its fix line when it has one.
fn line<'a>(text: &'a str, name: &str) -> (&'a str, Option<&'a str>) {
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        if l.get(6..)
            .is_some_and(|rest| rest.starts_with(&format!("{name:<15}")))
        {
            let fix = lines.next().filter(|f| f.trim_start().starts_with("fix:"));
            return (l, fix);
        }
    }
    panic!("no `{name}` line in:\n{text}");
}

/// A core on `<home>/core.sock` that takes agents and answers each doctor request with
/// `checks`. Returns how many doctor requests it got.
fn fake_core(home: &Path, checks: Vec<DoctorCheckMsg>) -> Arc<AtomicUsize> {
    let listener = UnixListener::bind(home.join("core.sock")).unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let checks = checks.clone();
            let count = count.clone();
            std::thread::spawn(move || serve(stream, &checks, &count));
        }
    });
    asked
}

fn serve(mut stream: UnixStream, checks: &[DoctorCheckMsg], asked: &AtomicUsize) {
    let hello = CoreMsg::Hello {
        protocol: PROTOCOL_VERSION,
        core_version: "fake".into(),
    };
    if stream.write_all(&encode_msg(&hello)).is_err() {
        return;
    }
    let mut decoder = FrameDecoder::default();
    let mut buf = [0u8; 4096];
    loop {
        while let Ok(Some(Frame::Json(bytes))) = decoder.next_frame() {
            let answer = match decode_json::<AgentMsg>(&bytes) {
                Ok(AgentMsg::Hello { .. }) => AgentUpdate::Ready {
                    client: 1,
                    supports_show: false,
                },
                Ok(AgentMsg::DoctorRequest { request }) => {
                    asked.fetch_add(1, Ordering::SeqCst);
                    AgentUpdate::Doctor {
                        request,
                        checks: checks.to_vec(),
                    }
                }
                _ => continue,
            };
            if stream.write_all(&encode_msg(&answer)).is_err() {
                return;
            }
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => decoder.push(&buf[..n]),
        }
    }
}

/// The app's checks: its cua-driver answers, and its own grants are as given.
fn app_checks(ax: bool, sr: bool) -> Vec<DoctorCheckMsg> {
    let driver = Check::pass(
        "cua_driver",
        "0.76.3 at /Users/you/.local/bin/cua-driver; embedded daemon answers health_report (ok)",
    );
    let perms = permissions_check(&json!({
        "accessibility": ax,
        "screen_recording": sr,
        "source": {"attribution": "host", "responsible_bundle_id": APP_BUNDLE_ID},
    }));
    vec![(&driver).into(), (&perms).into()]
}

#[test]
fn with_the_app_running_the_doctor_shows_its_grants() {
    let home = home();
    unreachable_models(home.path());
    let asked = fake_core(home.path(), app_checks(true, true));

    let text = doctor(home.path());
    assert_eq!(asked.load(Ordering::SeqCst), 1, "{text}");
    let (perms, fix) = line(&text, "permissions");
    assert_eq!(
        perms,
        "ok    permissions    Accessibility granted, Screen Recording granted (Wingsuit.app, checked by the running app)"
    );
    assert!(fix.is_none(), "{text}");
    let (driver, _) = line(&text, "cua-driver");
    assert!(driver.starts_with("ok    "), "{text}");
    assert!(driver.ends_with("(checked by the running app)"), "{text}");
    assert!(!text.contains("com.apple.Terminal"), "{text}");
}

#[test]
fn a_grant_the_running_app_lacks_fails_the_doctor() {
    let home = home();
    unreachable_models(home.path());
    fake_core(home.path(), app_checks(false, true));

    let text = doctor(home.path());
    let (perms, fix) = line(&text, "permissions");
    assert_eq!(
        perms,
        "FAIL  permissions    Accessibility missing, Screen Recording granted (Wingsuit.app, checked by the running app)"
    );
    let fix = fix.expect("a fix under the failure");
    assert!(fix.contains("Setup…"), "{fix}");
    assert!(
        fix.contains("System Settings › Privacy & Security"),
        "{fix}"
    );

    let o = wingsuit(home.path(), &["doctor", "--json"]);
    assert!(!o.status.success());
    let report: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let perms = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "cua_permissions")
        .unwrap();
    assert_eq!(perms["ok"], false, "{report}");
}

#[test]
fn with_the_app_not_running_the_doctor_says_so() {
    let home = home();
    unreachable_models(home.path());

    let text = doctor(home.path());
    let (perms, fix) = line(&text, "permissions");
    assert_eq!(
        perms,
        "warn  permissions    Wingsuit.app isn't running, so its permissions can't be read."
    );
    assert_eq!(
        fix.map(str::trim),
        Some("fix: Open it, then run wingsuit doctor again.")
    );
    assert!(!text.contains("grants of"), "{text}");
    assert!(!text.contains("not checked: cua-driver"), "{text}");
}

/// The anthropic line says which `ant` it found, and finding it never runs it. The profile and
/// the program are fakes in a temporary home.
#[test]
fn the_anthropic_line_says_where_ant_is_without_running_it() {
    let home = home();
    unreachable_models(home.path());
    // The external login is optional on a fresh installation.
    let enabled = wingsuit(
        home.path(),
        &["config", "set", "models.claude_enabled", "true"],
    );
    assert!(enabled.status.success());
    let profile = home.path().join(".config/anthropic");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join("active_config"), "default").unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let ant = bin.join("ant");
    let ran = home.path().join("ant-ran");
    std::fs::write(&ant, format!("#!/bin/sh\n: > '{}'\n", ran.display())).unwrap();
    std::fs::set_permissions(&ant, std::fs::Permissions::from_mode(0o755)).unwrap();

    let o = Command::new(env!("CARGO_BIN_EXE_wingsuit"))
        .arg("doctor")
        .env("WINGSUIT_HOME", home.path())
        .env("HOME", home.path())
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("CUA_DRIVER_BINARY", "/nonexistent")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .output()
        .expect("run wingsuit");
    let text = String::from_utf8_lossy(&o.stdout);
    let (anthropic, fix) = line(&text, "anthropic");
    assert!(
        anthropic.ends_with(&format!("; ant at {}", ant.display())),
        "{text}"
    );
    assert!(anthropic.contains("credentials found"), "{text}");
    assert_eq!(fix, None, "{text}");
    assert!(!ran.exists(), "doctor ran ant");
}

/// A user without `wingsuit` on PATH can still paste every command a fix names.
#[test]
fn off_path_the_fix_lines_name_the_binary_in_full() {
    let home = home();
    unreachable_models(home.path());
    // The mode that needs the picker: the others have nothing to fix when it is not running.
    let set = wingsuit(
        home.path(),
        &["config", "set", "general.listen_mode", "always"],
    );
    assert!(set.status.success(), "{set:?}");
    let run = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_wingsuit"))
            .args(args)
            .env("WINGSUIT_HOME", home.path())
            // Keeps this Mac's own ~/.local/bin/wingsuit out of it.
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin")
            .env("CUA_DRIVER_BINARY", "/nonexistent")
            .env_remove("ANTHROPIC_API_KEY")
            .output()
            .expect("run wingsuit");
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let bin = env!("CARGO_BIN_EXE_wingsuit");

    let text = run(&["doctor"]);
    let status = run(&["models", "status"]);
    if option_env!("WINGSUIT_PACKAGED") == Some("1") {
        for report in [&text, &status] {
            assert!(
                line(report, "picker")
                    .1
                    .unwrap()
                    .contains("Kev is optional"),
                "{report}"
            );
            assert!(
                line(report, "quick")
                    .1
                    .unwrap()
                    .contains("Always listening"),
                "{report}"
            );
            assert!(
                line(report, "ollama")
                    .1
                    .unwrap()
                    .contains("Wingsuit Settings > Models"),
                "{report}"
            );
            for command in ["models up", "ollama serve", "ollama pull", "brew install"] {
                assert!(!report.contains(command), "{report}");
            }
        }
    } else {
        let (_, fix) = line(&text, "picker");
        assert_eq!(
            fix.map(str::trim),
            Some(format!("fix: Run {bin} models up to start Kev.").as_str()),
            "{text}"
        );
        assert!(status.contains(&format!("Run {bin} models up")), "{status}");
    }
    let (_, fix) = line(&text, "permissions");
    assert_eq!(
        fix.map(str::trim),
        Some(format!("fix: Open it, then run {bin} doctor again.").as_str()),
        "{text}"
    );
}
