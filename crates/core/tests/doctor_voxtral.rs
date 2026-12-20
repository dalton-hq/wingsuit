//! Task 44: `wingsuit doctor` checks Voxtral (binary and model) when `models.stt = "voxtral"`.
//!
//! Hermetic: cua-driver points at nothing, every model server at 127.0.0.1:1, credentials come
//! from an empty environment, and the models dir is a temp dir. Nothing is started or fetched.

use std::collections::HashMap;
use std::path::Path;

use wingsuit_core::config::{Config, SttEngine};
use wingsuit_core::doctor::{self, DoctorReport};
use wingsuit_core::runtime::CredentialChoice;

fn find<'a>(report: &'a DoctorReport, id: &str) -> Option<&'a doctor::Check> {
    report.checks.iter().find(|c| c.id == id)
}

/// The binary, and the model directory the fetch script makes first (empty).
fn install_binary(models: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let dir = models.join("voxtral");
    std::fs::create_dir_all(dir.join("model")).unwrap();
    std::fs::write(dir.join("voxtral"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(dir.join("voxtral"), std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn install(models: &Path) {
    install_binary(models);
    for f in ["consolidated.safetensors", "params.json", "tekken.json"] {
        std::fs::write(models.join("voxtral/model").join(f), "x").unwrap();
    }
}

#[test]
fn voxtral_check_names_what_is_missing() {
    let models = tempfile::tempdir().unwrap();

    let c = doctor::voxtral_check_in(models.path());
    assert_eq!((c.id.as_str(), c.name.as_str()), ("voxtral", "voxtral"));
    assert!(
        !c.required,
        "Apple's transcriber takes over: never blocks setup"
    );
    assert!(c.is_warning(), "{c:?}");
    assert!(c.detail.contains("voxtral.c"), "{c:?}");
    assert!(c.detail.contains("model"), "{c:?}");
    assert!(c.detail.contains("Apple"), "{c:?}");
    assert!(
        c.fix
            .as_deref()
            .is_some_and(|f| f.contains("fetch-voxtral.sh")),
        "{c:?}"
    );

    // The build worked and the download didn't: an empty model dir is not a model.
    install_binary(models.path());
    let c = doctor::voxtral_check_in(models.path());
    assert!(c.is_warning(), "{c:?}");
    assert!(!c.detail.contains("voxtral.c"), "{c:?}");
    assert!(c.detail.contains("consolidated.safetensors"), "{c:?}");

    install(models.path());
    let c = doctor::voxtral_check_in(models.path());
    assert!(c.ok && !c.is_warning(), "{c:?}");
    assert!(c.detail.contains("voxtral"), "{c:?}");
}

#[tokio::test]
async fn the_doctor_checks_voxtral_only_when_it_is_the_engine() {
    let home = tempfile::tempdir().unwrap();
    let models = tempfile::tempdir().unwrap();
    // SAFETY: the only test in this binary that touches the environment, and it sets these
    // before anything reads them.
    unsafe {
        std::env::set_var("CUA_DRIVER_BINARY", "/nonexistent");
        std::env::set_var("WINGSUIT_HOME", home.path());
        std::env::set_var("WINGSUIT_MODELS_DIR", models.path());
    }
    let mut cfg = Config::default();
    cfg.models.picker_endpoint = "http://127.0.0.1:1/v1/systemone".into();
    cfg.models.quick_endpoint = "http://127.0.0.1:1/v1/systemone".into();
    cfg.models.ollama_url = "http://127.0.0.1:1".into();
    let creds = CredentialChoice::Env(HashMap::new());

    let apple = doctor::run_with(&cfg, &creds, home.path()).await;
    assert!(find(&apple, "voxtral").is_none(), "Apple: no Voxtral line");

    cfg.models.stt = SttEngine::Voxtral;
    let report = doctor::run_with(&cfg, &creds, home.path()).await;
    let ids: Vec<&str> = report.checks.iter().map(|c| c.id.as_str()).collect();
    let speech = ids.iter().position(|i| *i == "ears_models").unwrap();
    assert_eq!(
        ids[speech + 1],
        "voxtral",
        "right after the speech models: {ids:?}"
    );
    // Nothing is installed in the temp models dir, so this is a warning here.
    let c = find(&report, "voxtral").unwrap();
    assert!(c.is_warning(), "{c:?}");
    assert!(report.render().contains("voxtral"));
}
