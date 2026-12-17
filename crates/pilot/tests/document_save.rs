//! An opaque shortcut receipt needs independent evidence of persistence.
mod common;

use common::*;
use std::fs;
use std::sync::Arc;
use wingsuit_hands::{Effect, fake::FakeDriver};
use wingsuit_pilot::{config::PilotConfig, step::StepOutcome};
use wingsuit_proto::screen::{ActionKind, WindowSnapshot};

#[tokio::test]
async fn a_save_without_a_receipt_requires_the_exact_open_file_and_body() {
    // Keep HOME changes out of the concurrent Rust test process. This child
    // has no UI, no model, and access only to our private fixture for this test.
    const CHILD: &str = "WINGSUIT_TEST_SAVE_HOME";
    let Some(home) = std::env::var_os(CHILD) else {
        let home = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_save_without_a_receipt_requires_the_exact_open_file_and_body",
            ])
            .env(CHILD, home.path())
            .env("HOME", home.path())
            .output()
            .unwrap();
        assert!(
            output.status.success() && home.path().join("Trip plans/other.txt").is_file(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    };
    let home = std::path::PathBuf::from(home);
    assert!(home.starts_with(std::env::temp_dir()) && home == std::env::var_os("HOME").unwrap());
    let folder = home.join("Trip plans");
    fs::create_dir(&folder).unwrap();
    let expected = "Camera\nBoots\n";
    let path = folder.join("gear.txt");
    let other = folder.join("other.txt");
    fs::write(&other, expected).unwrap();
    let duplicate = home.join("Other plans").join("gear.txt");
    fs::create_dir(duplicate.parent().unwrap()).unwrap();
    fs::write(&duplicate, expected).unwrap();
    let protected = home.join("Documents").join("gear.txt");
    fs::create_dir(protected.parent().unwrap()).unwrap();
    fs::write(&protected, expected).unwrap();
    for mode in [
        "saved",
        "delayed",
        "publishing",
        "metadata busy",
        "final metadata busy",
        "unbound before save",
        "missing metadata",
        "different file after metadata refusal",
        "stale",
        "renamed",
        "linked",
        "hard link",
        "protected",
        "same name",
        "same name confirmed",
        "different body",
        "unconfirmed",
        "unknown",
    ] {
        let fake = Arc::new(FakeDriver::default());
        let mut field = el(1, "AXTextArea", "First Text View", r(50., 100.));
        field.value = Some("Camera\n".into());
        let doc = WindowSnapshot {
            info: info(MAIL, "TextEdit", "com.apple.TextEdit", "gear.txt", true),
            elements: vec![field],
            t_ns: 1,
        };
        fake.add_window(doc.clone());
        fake.set_apps(vec!["Notes".into()]);
        let url = |p| url::Url::from_file_path(p).unwrap().to_string();
        fake.set_document_url(
            MAIL,
            url(match mode {
                "renamed" => &other,
                "protected" => &protected,
                _ => &path,
            }),
        );
        let effect = match mode {
            "unconfirmed" => Effect::Unconfirmed,
            "unknown" => Effect::Unknown,
            "same name confirmed" => Effect::Confirmed,
            _ => Effect::Unverifiable,
        };
        if mode == "unbound before save" {
            fake.refuse_nth("document_url", 1);
        }
        fake.set_key_effect(MAIL, "cmd+s", effect);
        fake.set_latency_for("press_keys", ms(15));
        let p = pilot_harness(
            fake.clone(),
            false,
            picker(&[]),
            PilotConfig {
                cursor_speed_ms: 0,
                ..Default::default()
            },
            None,
        );
        if mode == "linked" {
            std::os::unix::fs::symlink(&other, &path).unwrap();
        } else if mode == "hard link" {
            fs::hard_link(&other, &path).unwrap();
        } else {
            fs::write(&path, "Camera\n").unwrap();
        }
        type_task(
            &p,
            "t",
            "Append Boots to the gear list and save it, then launch Notes",
            None,
        )
        .await;
        tokio::time::timeout(ms(3000), async {
            while pressed(&fake).is_empty() {
                tokio::time::sleep(ms(1)).await;
            }
        })
        .await
        .unwrap();
        // The shortcut has been dispatched, but its future is still
        // pending. Simulate a brief refusal of the first AXDocument read
        // or the interval in which a safe-save replacement is published.
        match mode {
            "metadata busy" => fake.refuse_nth("document_url", 1),
            "final metadata busy" => fake.refuse_nth("document_url", 3),
            "missing metadata" => {
                for n in 1..=8 {
                    fake.refuse_nth("document_url", n);
                }
            }
            "different file after metadata refusal" => {
                fake.refuse_nth("document_url", 1);
                fake.set_document_url(MAIL, url(&duplicate));
            }
            "publishing" => {
                fs::remove_file(&path).unwrap();
                tokio::time::sleep(ms(40)).await;
            }
            _ => {}
        }
        if mode == "delayed" {
            tokio::time::sleep(ms(65)).await;
        }
        if mode.starts_with("same name") {
            fake.set_document_url(MAIL, url(&duplicate));
        }
        if mode == "different body" {
            fake.add_window(doc);
        }
        if !matches!(mode, "stale" | "linked" | "hard link") {
            fs::write(&path, expected).unwrap();
        }
        idle(&p).await;
        let results = task_outcomes(&p, "t");
        let pass = matches!(
            mode,
            "saved" | "delayed" | "publishing" | "metadata busy" | "final metadata busy"
        );
        assert_eq!(pressed(&fake), ["cmd+s"], "{mode}");
        assert_eq!(set_values(&fake).len(), 1, "{mode}");
        assert_eq!(
            matches!(
                results.as_slice(),
                [
                    (
                        _,
                        StepOutcome::Done {
                            action: ActionKind::Shortcut,
                            ..
                        }
                    ),
                    (
                        _,
                        StepOutcome::Done {
                            action: ActionKind::Open,
                            ..
                        }
                    ),
                ]
            ),
            pass,
            "{mode}: {results:?}"
        );
        assert_eq!(
            fake.calls().iter().any(|c| c.method() == "open_app"),
            pass,
            "{mode}"
        );
        let trace = format!("{:?}", p.sink.spans());
        assert!(!trace.contains("file:///") && !trace.contains("Trip plans"));
        fs::remove_file(&path).unwrap();
    }
}
