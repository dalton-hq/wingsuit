//! What Wingsuit puts in cua-driver's environment: telemetry off and the GitHub update check
//! off, for the embedded daemon, its proxies, the direct mode and the `stop` command. Local-only
//! mode promises nothing leaves the Mac, and the driver is a child process of the core.
//!
//! Hermetic: the "driver" is a shell script that only notes its environment.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use wingsuit_hands::cua::{CuaMcpDriver, DIRECT_ENV, EMBEDDED_ENV};

const OFF: [(&str, &str); 2] = [
    ("CUA_DRIVER_RS_TELEMETRY_ENABLED", "0"),
    ("CUA_DRIVER_RS_UPDATE_CHECK", "0"),
];

#[test]
fn every_environment_turns_telemetry_and_the_update_check_off() {
    for (name, env) in [("embedded", &EMBEDDED_ENV[..]), ("direct", &DIRECT_ENV[..])] {
        for pair in OFF {
            assert!(env.contains(&pair), "{name} lacks {pair:?}: {env:?}");
        }
    }
}

/// `serve` writes its environment, makes the socket file and waits; `stop` writes its own and
/// ends the waiting `serve`.
fn noting_driver(dir: &Path) -> PathBuf {
    let script = dir.join("cua-driver");
    let d = dir.display();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             case \"$1\" in\n\
             serve) env > '{d}/serve.env'; echo $$ > '{d}/pid'\n\
               while [ \"$1\" != --socket ]; do shift; done\n\
               : > \"$2\"; exec sleep 30 ;;\n\
             stop) env > '{d}/stop.env'; kill \"$(cat '{d}/pid')\" ;;\n\
             esac\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[tokio::test]
async fn the_daemon_and_the_stop_command_run_with_both_off() {
    let dir = tempfile::Builder::new()
        .prefix("wsce-")
        .tempdir_in("/tmp")
        .unwrap();
    let driver = CuaMcpDriver::start(noting_driver(dir.path()), dir.path().join("cua.sock"))
        .await
        .expect("the script makes the socket");
    driver.shutdown().await;

    for file in ["serve.env", "stop.env"] {
        let env = std::fs::read_to_string(dir.path().join(file)).expect(file);
        for (key, value) in OFF {
            let line = format!("{key}={value}");
            assert!(env.lines().any(|l| l == line), "{file} lacks {line}");
        }
    }
}
