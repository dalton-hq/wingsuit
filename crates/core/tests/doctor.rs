//! Task 32: `wingsuit doctor`.
//!
//! Hermetic: cua-driver points at a path that does not exist and every model server at
//! 127.0.0.1:1, where nothing listens, so no process is started and nothing leaves the Mac.
//! Credentials come from an empty environment, so `ant` is never run.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use wingsuit_core::config::{Config, ListenMode};
use wingsuit_core::doctor::{self, DoctorReport};
use wingsuit_core::runtime::CredentialChoice;

fn check<'a>(report: &'a DoctorReport, name: &str) -> &'a doctor::Check {
    report
        .checks
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no `{name}` check in {:#?}", report.checks))
}

#[tokio::test]
async fn doctor_reports_missing_sidecars() {
    let home = tempfile::tempdir().unwrap();
    // SAFETY: this is the only test in this binary, and it sets these before anything runs.
    unsafe {
        std::env::set_var("CUA_DRIVER_BINARY", "/nonexistent");
        std::env::set_var("WINGSUIT_HOME", home.path());
    }
    let mut cfg = Config::default();
    cfg.general.listen_mode = ListenMode::Always;
    cfg.models.picker_endpoint = "http://127.0.0.1:1/v1/systemone".into();
    cfg.models.quick_endpoint = "http://127.0.0.1:1/v1/systemone".into();
    cfg.models.ollama_url = "http://127.0.0.1:1".into();

    let lookups = Arc::new(AtomicUsize::new(0));
    let report = doctor::run_with(
        &cfg,
        &CredentialChoice::Counting(HashMap::new(), lookups.clone()),
        home.path(),
    )
    .await;
    // No cloud consent, so the doctor only looks for credentials offline (never `ant`).
    assert_eq!(lookups.load(Ordering::SeqCst), 0);

    let names: Vec<&str> = report.checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "cua-driver",
            "permissions",
            "picker",
            "picker model",
            "quick",
            "ollama",
            "onnx runtime",
            "speech models",
            "anthropic",
            "provider keys",
            "Wingsuit.app",
        ],
        "checks run in the pinned order"
    );

    let cua = check(&report, "cua-driver");
    assert!(!cua.ok, "{cua:?}");
    let packaged = option_env!("WINGSUIT_PACKAGED") == Some("1");
    let driver_hint = if packaged {
        "Wingsuit.app"
    } else {
        "install.sh"
    };
    assert!(
        cua.fix.as_deref().is_some_and(|f| f.contains(driver_hint)),
        "{cua:?}"
    );
    let perms = check(&report, "permissions");
    assert!(!perms.ok, "no driver, no permission check: {perms:?}");

    let picker = check(&report, "picker");
    assert_eq!(picker.ok, packaged, "{picker:?}");
    let picker_hint = if packaged {
        "Kev is optional"
    } else {
        "wingsuit models up"
    };
    assert!(
        picker
            .fix
            .as_deref()
            .is_some_and(|f| f.contains(picker_hint)),
        "{picker:?}"
    );

    // Only source installs expect Kev on its default port.
    let model = check(&report, "picker model");
    assert!(model.ok && model.fix.is_some() != packaged, "{model:?}");
    // The quick endpoint is optional: it warns only.
    let quick = check(&report, "quick");
    assert!(quick.ok && quick.fix.is_some(), "{quick:?}");
    // No credentials is fine too.
    let anthropic = check(&report, "anthropic");
    assert!(anthropic.ok, "{anthropic:?}");
    // No provider key in the home either: optional, a warning.
    let keys = check(&report, "provider keys");
    assert!(keys.ok && keys.fix.is_some(), "{keys:?}");

    // Hold and Tap never ask the picker, and it leaves memory then: nothing to fix.
    let mut hold = cfg.clone();
    hold.general.listen_mode = ListenMode::Hold;
    let asleep = doctor::picker_check(&hold).await;
    assert!(asleep.ok && asleep.fix.is_none(), "{asleep:?}");
    assert!(asleep.detail.contains("Always listening"), "{asleep:?}");
    let quick = doctor::quick_check(&hold, asleep.ok).await;
    assert!(quick.ok && quick.fix.is_none(), "{quick:?}");

    let ollama = check(&report, "ollama");
    assert!(!ollama.ok, "{ollama:?}");

    assert!(!report.ok());
    let text = report.render();
    assert!(text.contains("cua-driver"), "{text}");
    assert_eq!(text.contains("wingsuit models up"), !packaged, "{text}");
    let json = report.to_json();
    assert_eq!(json["ok"], false);
    assert_eq!(json["checks"][0]["name"], "cua-driver");
    assert_eq!(json["checks"][0]["id"], "cua_driver");

    // Task 43: every check carries its stable id, and only the optional ones are not required.
    let ids: Vec<(&str, bool)> = report
        .checks
        .iter()
        .map(|c| (c.id.as_str(), c.required))
        .collect();
    assert_eq!(
        ids,
        [
            ("cua_driver", true),
            ("cua_permissions", true),
            ("picker", !packaged),
            ("picker_model", false),
            ("quick", false),
            ("ollama", true),
            ("onnxruntime", true),
            ("ears_models", true),
            ("anthropic", false),
            ("cloud_keys", false),
            ("app_location", true),
        ]
    );
}

#[test]
fn report_ok_ignores_warnings_and_render_marks_them() {
    let report = DoctorReport {
        checks: vec![
            doctor::Check {
                id: "a".into(),
                name: "a".into(),
                ok: true,
                required: true,
                detail: "fine".into(),
                fix: None,
            },
            doctor::Check {
                id: "b".into(),
                name: "b".into(),
                ok: true,
                required: true,
                detail: "not set up".into(),
                fix: Some("optional: do b".into()),
            },
        ],
    };
    assert!(report.ok());
    let text = report.render();
    assert!(text.contains("ok    a"), "{text}");
    assert!(text.contains("warn  b"), "{text}");
    assert!(text.contains("optional: do b"), "{text}");

    let failed = DoctorReport {
        checks: vec![doctor::Check {
            id: "c".into(),
            name: "c".into(),
            ok: false,
            required: true,
            detail: "broken".into(),
            fix: Some("fix c".into()),
        }],
    };
    assert!(!failed.ok());
    assert!(failed.render().contains("FAIL  c"));
}

/// `check_permissions {}`'s structured result, from the recorded embedded-mode fixture.
fn permissions_fixture() -> serde_json::Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/reference/cua-driver-fixtures/check_permissions_embedded.json"
    );
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    v["response"]["result"]["structuredContent"].clone()
}

/// `wingsuit doctor` run from Terminal checks Terminal's grants, not Wingsuit.app's. Terminal
/// lacking them says nothing about the app: a warning that points at the app, never a FAIL.
#[test]
fn a_terminals_missing_grants_warn_and_point_at_the_app() {
    let mut v = permissions_fixture();
    v["source"]["responsible_bundle_id"] = "com.apple.Terminal".into();
    v["accessibility"] = false.into();
    v["screen_recording"] = false.into();
    let c = doctor::permissions_check(&v);
    assert!(c.ok && c.is_warning(), "{c:?}");
    assert!(c.detail.contains("com.apple.Terminal"), "{c:?}");
    assert!(
        c.fix.as_deref().is_some_and(|f| f.contains("Setup")),
        "it says where the app's own grants show: {c:?}"
    );
}

#[test]
fn permissions_need_host_attribution_and_both_grants() {
    // The fixture's grants belong to some other host app: they pass, with a warning.
    let v = permissions_fixture();
    let c = doctor::permissions_check(&v);
    assert!(c.ok && c.is_warning(), "{c:?}");
    assert!(c.detail.contains("com.example.host"), "{c:?}");

    let mut mine = v.clone();
    mine["source"]["responsible_bundle_id"] = "dev.wingsuit.app".into();
    let c = doctor::permissions_check(&mine);
    assert!(c.ok && !c.is_warning(), "{c:?}");

    let mut missing = mine.clone();
    missing["screen_recording"] = false.into();
    let c = doctor::permissions_check(&missing);
    assert!(!c.ok, "{c:?}");
    assert!(c.detail.contains("Screen Recording missing"), "{c:?}");

    let mut standalone = mine;
    standalone["source"]["attribution"] = "driver-daemon".into();
    let c = doctor::permissions_check(&standalone);
    assert!(
        !c.ok,
        "the standalone daemon's grants are not Wingsuit.app's: {c:?}"
    );
}

/// Read, never probed: only a `check_permissions` that already says direct capture is not
/// confirmed warns. Embedded drivers answer `not_checked`, which says nothing.
#[test]
fn an_unconfirmed_direct_capture_warns_on_the_permissions_line() {
    let mut mine = permissions_fixture();
    mine["source"]["responsible_bundle_id"] = "dev.wingsuit.app".into();
    let check = |key: &str, value: serde_json::Value| {
        let mut v = mine.clone();
        v[key] = value;
        doctor::permissions_check(&v)
    };
    for (key, value) in [
        ("screen_recording_capturable", serde_json::json!(false)),
        ("direct_capture_status", serde_json::json!("unavailable")),
        ("direct_capture_status", serde_json::json!("timed_out")),
        ("direct_capture_status", serde_json::json!("probe_failed")),
    ] {
        let c = check(key, value.clone());
        assert!(c.ok && c.is_warning(), "{key}={value}: {c:?}");
        assert!(c.detail.contains("window captures not confirmed"), "{c:?}");
        assert_eq!(
            c.fix.as_deref(),
            Some(
                "Allow Wingsuit in the macOS alert, or in System Settings › Privacy & Security \
                 › Screen & System Audio Recording"
            )
        );
    }
    for (key, value) in [
        ("screen_recording_capturable", serde_json::json!(null)),
        ("direct_capture_status", serde_json::json!("not_checked")),
        ("direct_capture_status", serde_json::json!("ready")),
    ] {
        let c = check(key, value.clone());
        assert!(c.ok && !c.is_warning(), "{key}={value}: {c:?}");
    }
    // A missing grant stays the failure it is.
    let mut v = mine.clone();
    v["screen_recording"] = false.into();
    v["direct_capture_status"] = "unavailable".into();
    assert!(!doctor::permissions_check(&v).ok);
}
