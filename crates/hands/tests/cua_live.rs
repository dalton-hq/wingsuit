//! Live cua-driver test against the real desktop. Ignored by `make test`;
//! run through `make e2e` or `cargo test -p wingsuit-hands -- --ignored`.
//! Needs cua-driver 0.76.3 and Accessibility + Screen Recording for the
//! process running the tests.

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use wingsuit_hands::cua::{CuaMcpDriver, find_binary};
use wingsuit_hands::driver::{Driver, ElementRef};
use wingsuit_proto::screen::{WindowInfo, WindowSnapshot};

const SESSION: &str = "wingsuit-live";
const TEXT: &str = "wingsuit live test";

/// The frontmost app's name, read without Apple Events (no Automation prompt).
fn frontmost() -> String {
    let out = Command::new("/bin/sh")
        .arg("-c")
        .arg("lsappinfo info -only name \"$(lsappinfo front)\"")
        .output()
        .expect("lsappinfo");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Deletes the scratch document however the test ends.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn text_area(snap: &WindowSnapshot) -> ElementRef {
    let e = snap
        .elements
        .iter()
        .find(|e| e.role == "AXTextArea")
        .unwrap_or_else(|| panic!("no AXTextArea in {:?}", snap.elements));
    ElementRef::from_element(snap.info.win, e)
}

async fn find_window(driver: &CuaMcpDriver, stem: &str) -> WindowInfo {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let windows = driver.list_windows().await.expect("list_windows");
        if let Some(w) = windows
            .into_iter()
            .find(|w| w.app_name == "TextEdit" && w.on_screen && w.title.starts_with(stem))
        {
            return w;
        }
        assert!(
            Instant::now() < deadline,
            "TextEdit window {stem} never appeared"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[tokio::test]
#[ignore = "drives the real desktop (TextEdit); run with make e2e"]
async fn live_textedit_background_type() {
    let binary = find_binary().expect("cua-driver is not installed");
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let dir = home.join("WingsuitTests");
    std::fs::create_dir_all(&dir).unwrap();
    let stem = format!("wingsuit-live-{}", std::process::id());
    let scratch = Scratch(dir.join(format!("{stem}.txt")));
    std::fs::write(&scratch.0, b"").unwrap();

    // Test-setup exception: `open -g` launches TextEdit and opens the file
    // without activating it, so TextEdit stays behind whatever the user has in
    // front. Everything after this goes through the driver and must not
    // change the frontmost app. (Plain `open -a` would activate TextEdit and
    // make that check unable to fail.)
    let status = Command::new("open")
        .arg("-g")
        .arg("-a")
        .arg("TextEdit")
        .arg(&scratch.0)
        .status()
        .unwrap();
    assert!(status.success());

    let driver = CuaMcpDriver::direct(binary);
    let window = find_window(&driver, &stem).await;
    let front_before = frontmost();
    assert_ne!(
        front_before, "TextEdit",
        "TextEdit is frontmost before the driver acted (it was already in front, or `open -g` activated it): \
         the focus check could not fail. Put another app in front and rerun."
    );

    let before = driver
        .snapshot(SESSION, window.win)
        .await
        .expect("snapshot");
    let target = text_area(&before);
    let typed = driver
        .type_text(SESSION, &target, TEXT)
        .await
        .expect("type_text");
    assert!(typed.ok, "{typed:?}");
    assert!(typed.background, "{typed:?}");

    let after = driver
        .snapshot(SESSION, window.win)
        .await
        .expect("snapshot");
    let value = after
        .elements
        .iter()
        .find(|e| e.role == "AXTextArea")
        .and_then(|e| e.value.clone())
        .unwrap_or_default();
    assert!(value.contains(TEXT), "text area value: {value:?}");
    assert_eq!(frontmost(), front_before, "the frontmost app changed");

    // Close without saving: ⌘W, then "Delete" / "Don't Save" if a sheet asks.
    driver
        .press_keys(SESSION, window.win, "cmd+w")
        .await
        .expect("cmd+w");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let Ok(snap) = driver.snapshot(SESSION, window.win).await else {
            break; // The window is gone.
        };
        let button = snap.elements.iter().find(|e| {
            e.role == "AXButton"
                && matches!(
                    e.label.as_str(),
                    "Delete" | "Don't Save" | "Don\u{2019}t Save"
                )
        });
        if let Some(b) = button {
            driver
                .click(SESSION, &ElementRef::from_element(snap.info.win, b))
                .await
                .expect("click Delete/Don't Save");
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(frontmost(), front_before, "the frontmost app changed");
    driver.end_session(SESSION).await.expect("end_session");
    driver.shutdown().await;
}
