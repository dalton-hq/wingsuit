//! Task 28: paths, config and RAM-aware defaults.
//!
//! Every test works in a tempdir; none reads or writes the real
//! `~/Library/Application Support/Wingsuit`.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use serde_json::{Value, json};
use wingsuit_core::config::{Config, ConfigError, KEYS, SttEngine};
use wingsuit_core::{paths, sysinfo};

const GIB: u64 = 1 << 30;

/// Every default except the RAM-dependent ones, verbatim from the brief.
fn expected_json(picker_model: &str, writer: &str, stt: &str) -> Value {
    let vision = if option_env!("WINGSUIT_PACKAGED") == Some("1") {
        writer
    } else {
        "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M"
    };
    json!({
        "general": {
            "listen_mode": "hold",
            "microphone_uid": "",
            "speak_confirms": false,
            "training_log": false,
        },
        "models": {
            "stt": stt,
            "end_of_turn": "smart_turn_v3",
            "picker_endpoint": "http://127.0.0.1:8080/v1/systemone",
            "picker_model": picker_model,
            "quick_endpoint": "http://127.0.0.1:8080/v1/systemone",
            "quick_model": picker_model,
            "decide_timeout_ms": 1500,
            "ollama_url": "http://127.0.0.1:11434",
            "claude_enabled": true,
            "llm_plan": "claude-haiku-5-5",
            "llm_deep": "claude-haiku-5-5",
            "llm_reason": "claude-opus-5-5",
            "llm_reason_sees": true,
            "llm_backup": "claude-haiku-5-5",
            "retry_selected_only": false,
            "local_plan": writer,
            "local_reason": "",
            "local_deep": vision,
        },
        "safety": {
            "countdown_ms": 3000,
            "confirm_send": true,
            "confirm_delete": true,
            "confirm_pay": true,
            "confirm_post": true,
            "capture_only_leased": true,
            "always_allow_mouse_keyboard": false,
            "blackout": [
                "com.1password.1password",
                "com.agilebits.onepassword7",
                "com.bitwarden.desktop",
                "com.apple.keychainaccess",
                "com.apple.Passwords",
            ],
            "sensitive_apps": [
                "com.apple.systempreferences",
                "com.apple.keychainaccess",
                "com.apple.Passwords",
                "com.apple.Terminal",
                "com.apple.ActivityMonitor",
            ],
        },
        "privacy": {
            "local_only": true,
            "cloud_consent": false,
            "cloud_consent_asked": false,
            "connected_provider_consent": false,
        },
        "bar": {
            "corner": "bottom_center",
            "orientation": "horizontal",
            "cursor_speed_ms": 180,
            "mark_ttl_ms": 4000,
        },
        "agents": {
            "max_agents": 4,
            "loop_limit": 3,
        },
        "evals": {
            "mail_test_address": "",
        },
        "instructions": {
            "custom": "",
        },
    })
}

/// Dotted paths of every leaf (non-object value) in `v`.
fn leaves(v: &Value, prefix: &str, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            for (k, child) in map {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                leaves(child, &path, out);
            }
        }
        _ => out.push(prefix.to_string()),
    }
}

#[test]
fn defaults_16gb_pick_kev_08b_and_apple() {
    let c = Config::defaults_for_ram(16 * GIB);
    assert_eq!(c.models.picker_model, "jaredpalmer/kev-0.8b");
    assert_eq!(c.models.quick_model, "jaredpalmer/kev-0.8b");
    assert_eq!(c.models.stt, SttEngine::Apple);
    assert_eq!(
        c.to_json(),
        expected_json("jaredpalmer/kev-0.8b", "qwen3.5:4b", "apple")
    );

    // One byte short of 32 GiB is still a small Mac.
    let under = Config::defaults_for_ram(32 * GIB - 1);
    assert_eq!(under.models.picker_model, "jaredpalmer/kev-0.8b");
    assert_eq!(under.models.stt, SttEngine::Apple);
    // A small Mac writes and plans with the 4B model: a 9B one does not fit beside the rest.
    assert_eq!(under.models.local_plan, "qwen3.5:4b");

    // Only the download chooses one model for both roles at first launch.
    let mut expected = Config::default();
    if option_env!("WINGSUIT_PACKAGED") == Some("1") {
        expected.models.local_deep = "qwen3.5:4b".into();
    }
    assert_eq!(expected, c);
}

#[test]
fn defaults_32gb_pick_kev_4b_and_keep_apple_speech() {
    // A 32 GB Mac reports exactly 32 GiB of `hw.memsize`.
    for ram in [32 * GIB, 64 * GIB, 128 * GIB] {
        let c = Config::defaults_for_ram(ram);
        assert_eq!(c.models.picker_model, "jaredpalmer/kev-4b");
        assert_eq!(c.models.quick_model, "jaredpalmer/kev-4b");
        // Voxtral is opt-in on every Mac: a 9 GB model that holds 1.5–2.5 GB of memory while
        // it is selected is never chosen for the user.
        assert_eq!(c.models.stt, SttEngine::Apple);
        assert_eq!(
            c.to_json(),
            expected_json("jaredpalmer/kev-4b", "qwen3.5:9b", "apple")
        );
    }
}

#[test]
fn installed_local_model_choices_survive_new_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let text = "[models]\nlocal_plan = 'writer:4b'\nlocal_deep = 'vision:7b'\n";
    std::fs::write(&path, text).unwrap();
    for ram in [16 * GIB, 32 * GIB] {
        let c = Config::load_or(&path, Config::defaults_for_ram(ram)).unwrap();
        assert_eq!(c.models.local_plan, "writer:4b");
        // An existing config without a Think entry keeps following Fast.
        assert!(c.models.local_reason.is_empty());
        assert_eq!(c.models.local_deep, "vision:7b");
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), text);
}

#[test]
fn an_explicit_voxtral_in_the_file_is_kept_as_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[models]\nstt = \"voxtral\"\n").unwrap();
    // On a small or a big Mac: the user's choice stands (and falls back to Apple's at run time
    // while Voxtral is missing).
    for defaults in [
        Config::defaults_for_ram(16 * GIB),
        Config::defaults_for_ram(64 * GIB),
    ] {
        let c = Config::load_or(&path, defaults).unwrap();
        assert_eq!(c.models.stt, SttEngine::Voxtral);
    }
}

#[test]
fn total_ram_is_plausible() {
    let ram = sysinfo::total_ram_bytes();
    assert!(ram >= 4 * GIB, "hw.memsize = {ram}");
    assert_eq!(ram % (1 << 20), 0, "hw.memsize is a whole number of MiB");
}

#[test]
fn missing_file_gives_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let c = Config::load_or_default(&path).unwrap();
    let mut defaults = Config::defaults_for_ram(sysinfo::total_ram_bytes());
    defaults
        .set_key("models.claude_enabled", json!(false))
        .unwrap();
    assert_eq!(c, defaults);
    assert!(c.models.llm_plan.is_empty() && c.models.llm_backup.is_empty());
    assert!(!path.exists(), "loading must not create the file");
}

#[test]
fn save_load_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    // The parent does not exist yet: save creates it.
    let path = dir.path().join("sub").join("config.toml");

    let mut c = Config::defaults_for_ram(16 * GIB);
    c.set_key("general.listen_mode", json!("tap")).unwrap();
    c.set_key("general.microphone_uid", json!("USB:headset:42"))
        .unwrap();
    c.set_key("safety.countdown_ms", json!(5000)).unwrap();
    c.set_key("safety.blackout", json!(["com.example.vault"]))
        .unwrap();
    c.set_key("safety.sensitive_apps", json!(["com.example.bank"]))
        .unwrap();
    c.set_key("bar.corner", json!("top_right")).unwrap();
    c.set_key("bar.orientation", json!("vertical")).unwrap();
    c.set_key("evals.mail_test_address", json!("someone@example.com"))
        .unwrap();
    c.set_key("instructions.custom", json!("Be brief.\nNo emoji."))
        .unwrap();
    c.save(&path).unwrap();

    let back = Config::load_or_default(&path).unwrap();
    assert_eq!(back, c);

    // Atomic write: only the config file is left behind, readable by the user alone.
    let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, vec!["config.toml".to_string()]);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    // It is plain TOML with one table per section.
    let text = std::fs::read_to_string(&path).unwrap();
    let table: toml::Table = toml::from_str(&text).unwrap();
    assert_eq!(table["privacy"]["local_only"].as_bool(), Some(true));
    assert_eq!(table["safety"]["countdown_ms"].as_integer(), Some(5000));

    // Saving again replaces the file in place.
    c.set_key("agents.max_agents", json!(2)).unwrap();
    c.save(&path).unwrap();
    assert_eq!(Config::load_or_default(&path).unwrap(), c);
}

#[test]
fn partial_file_keeps_ram_defaults_for_missing_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[evals]\nmail_test_address = \"someone@example.com\"\n\n[safety]\ncountdown_ms = 2000\n",
    )
    .unwrap();

    let c = Config::load_or(&path, Config::defaults_for_ram(64 * GIB)).unwrap();
    assert_eq!(c.evals.mail_test_address, "someone@example.com");
    assert_eq!(c.safety.countdown_ms, 2000);
    // Keys the file leaves out come from the RAM-aware defaults, and speech stays Apple's.
    assert_eq!(c.models.picker_model, "jaredpalmer/kev-4b");
    assert_eq!(c.models.stt, SttEngine::Apple);
    assert_eq!(
        c.safety.sensitive_apps,
        Config::default().safety.sensitive_apps
    );
}

/// A settings file written before these settings were removed still loads, with the rest of
/// what it says, and the next save leaves them out.
#[test]
fn a_file_with_settings_that_no_longer_exist_still_loads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[models]\nllm_pick_timeout_ms = 10000\nvision_timeout_ms = 20000\n\n[safety]\n\
         safe_threshold = 0.8\nstate_threshold = 0.7\nask_threshold = 0.45\nrisky_score = 4\n\
         countdown_ms = 2000\n",
    )
    .unwrap();
    let c = Config::load_or(&path, Config::defaults_for_ram(16 * GIB)).unwrap();
    assert_eq!(c.safety.countdown_ms, 2000);
    c.save(&path).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    for gone in ["threshold", "risky_score", "pick_timeout", "vision_timeout"] {
        assert!(!saved.contains(gone), "{gone} is still saved");
    }
}

#[test]
fn bad_files_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");

    std::fs::write(&path, "this is = = not toml").unwrap();
    assert!(matches!(
        Config::load_or_default(&path),
        Err(ConfigError::Parse(_))
    ));

    std::fs::write(&path, "[safety]\ncountdown_ms = 4000\n").unwrap();
    assert!(matches!(
        Config::load_or_default(&path),
        Err(ConfigError::Invalid { .. })
    ));

    std::fs::write(&path, "[privacy]\nlocal_only = false\n").unwrap();
    assert!(matches!(
        Config::load_or_default(&path),
        Err(ConfigError::Invalid { .. })
    ));
}

#[test]
fn set_key_updates_and_validates() {
    let mut c = Config::defaults_for_ram(16 * GIB);

    c.set_key("safety.countdown_ms", json!(2000)).unwrap();
    assert_eq!(c.safety.countdown_ms, 2000);
    c.set_key("models.stt", json!("voxtral")).unwrap();
    assert_eq!(c.models.stt, SttEngine::Voxtral);
    let good = c.clone();

    // Out of range.
    assert!(matches!(
        c.set_key("safety.countdown_ms", json!(4000)),
        Err(ConfigError::Invalid { .. })
    ));
    assert!(matches!(
        c.set_key("agents.max_agents", json!(0)),
        Err(ConfigError::Invalid { .. })
    ));
    assert!(matches!(
        c.set_key("general.listen_mode", json!("shout")),
        Err(ConfigError::Invalid { .. })
    ));
    assert!(matches!(
        c.set_key("models.stt", json!("whisper")),
        Err(ConfigError::Invalid { .. })
    ));
    assert!(matches!(
        c.set_key("bar.corner", json!("middle")),
        Err(ConfigError::Invalid { .. })
    ));
    assert!(matches!(
        c.set_key("bar.orientation", json!("diagonal")),
        Err(ConfigError::Invalid { .. })
    ));
    assert!(matches!(
        c.set_key("safety.countdown_ms", json!(3000.5)),
        Err(ConfigError::Invalid { .. })
    ));

    // Unknown keys, including whole sections.
    for key in ["safety.nope", "nope", "safety", "general.listen_mode.x", ""] {
        assert!(
            matches!(
                c.set_key(key, json!(1)),
                Err(ConfigError::UnknownKey(ref k)) if k == key
            ),
            "{key:?} must be unknown"
        );
    }

    // Wrong JSON types.
    assert!(matches!(
        c.set_key("general.speak_confirms", json!("yes")),
        Err(ConfigError::WrongType { .. })
    ));
    assert!(matches!(
        c.set_key("safety.countdown_ms", json!("3000")),
        Err(ConfigError::WrongType { .. })
    ));
    assert!(matches!(
        c.set_key("safety.blackout", json!("com.example.vault")),
        Err(ConfigError::WrongType { .. })
    ));
    assert!(matches!(
        c.set_key("instructions.custom", Value::Null),
        Err(ConfigError::WrongType { .. })
    ));

    // A rejected change leaves the config as it was.
    assert_eq!(c, good);
}

#[test]
fn keys_cover_every_leaf() {
    let expected_order = [
        "general.listen_mode",
        "general.microphone_uid",
        "general.speak_confirms",
        "general.training_log",
        "models.stt",
        "models.end_of_turn",
        "models.picker_endpoint",
        "models.picker_model",
        "models.quick_endpoint",
        "models.quick_model",
        "models.decide_timeout_ms",
        "models.ollama_url",
        "models.claude_enabled",
        "models.llm_plan",
        "models.llm_deep",
        "models.llm_reason",
        "models.llm_reason_sees",
        "models.llm_backup",
        "models.retry_selected_only",
        "models.local_plan",
        "models.local_reason",
        "models.local_deep",
        "safety.countdown_ms",
        "safety.confirm_send",
        "safety.confirm_delete",
        "safety.confirm_pay",
        "safety.confirm_post",
        "safety.capture_only_leased",
        "safety.always_allow_mouse_keyboard",
        "safety.blackout",
        "safety.sensitive_apps",
        "privacy.local_only",
        "privacy.cloud_consent",
        "privacy.cloud_consent_asked",
        "privacy.connected_provider_consent",
        "bar.corner",
        "bar.orientation",
        "bar.cursor_speed_ms",
        "bar.mark_ttl_ms",
        "agents.max_agents",
        "agents.loop_limit",
        "evals.mail_test_address",
        "instructions.custom",
    ];
    assert_eq!(KEYS, expected_order.as_slice(), "KEYS in table order");

    let c = Config::defaults_for_ram(16 * GIB);
    let mut got = Vec::new();
    leaves(&c.to_json(), "", &mut got);
    got.sort();
    let mut want: Vec<String> = KEYS.iter().map(|k| k.to_string()).collect();
    want.sort();
    assert_eq!(got, want, "to_json has exactly the KEYS leaves");

    for key in KEYS {
        let v = c
            .get_key(key)
            .unwrap_or_else(|| panic!("get_key({key}) is None"));
        let mut d = c.clone();
        d.set_key(key, v.clone())
            .unwrap_or_else(|e| panic!("set_key({key}, {v}) failed: {e}"));
        assert_eq!(d, c, "{key} round-trips");
        assert_eq!(d.get_key(key), Some(v));
    }

    assert_eq!(c.get_key("general"), None);
    assert_eq!(c.get_key("nope.listen_mode"), None);
    assert_eq!(c.get_key("general.nope"), None);
}

#[test]
fn local_only_cannot_turn_off_without_consent() {
    let mut c = Config::defaults_for_ram(16 * GIB);
    assert!(c.privacy.local_only);
    assert!(!c.privacy.cloud_consent);

    assert!(matches!(
        c.set_key("privacy.local_only", json!(false)),
        Err(ConfigError::Invalid { .. })
    ));
    assert!(c.privacy.local_only);

    c.set_key("privacy.cloud_consent", json!(true)).unwrap();
    c.set_key("privacy.local_only", json!(false)).unwrap();
    assert!(!c.privacy.local_only);

    // Withdrawing consent always succeeds and puts local-only mode back on.
    c.set_key("privacy.cloud_consent", json!(false)).unwrap();
    assert!(!c.privacy.cloud_consent);
    assert!(c.privacy.local_only);
}

#[test]
fn debug_hides_mail_test_address() {
    let mut c = Config::defaults_for_ram(16 * GIB);
    c.set_key("evals.mail_test_address", json!("someone@example.com"))
        .unwrap();
    let dbg = format!("{c:?}");
    assert!(!dbg.contains("someone@example.com"), "{dbg}");
    assert!(dbg.contains("mail_test_address"));
}

/// The only test in this binary that touches the environment.
#[test]
fn wingsuit_home_overrides_paths() {
    let saved_home = std::env::var_os("WINGSUIT_HOME");
    let saved_models = std::env::var_os("WINGSUIT_MODELS_DIR");
    let dir = tempfile::Builder::new()
        .prefix("ws-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = dir.path().to_path_buf();
    let models = home.join("models");

    // SAFETY: no other test in this binary reads or writes the environment.
    unsafe {
        std::env::set_var("WINGSUIT_HOME", &home);
        std::env::set_var("WINGSUIT_MODELS_DIR", &models);
    }
    assert_eq!(paths::home(), home);
    assert_eq!(paths::socket_path(), home.join("core.sock"));
    assert_eq!(paths::config_path(), home.join("config.toml"));
    assert_eq!(paths::traces_db(), home.join("traces.db"));
    assert_eq!(paths::skills_db(), home.join("skills.db"));
    assert_eq!(paths::skills_db_in(&home), home.join("skills.db"));
    assert_eq!(paths::logs_dir(), home.join("logs"));
    assert_eq!(paths::models_cache(), models);
    assert_eq!(paths::models_cache(), wingsuit_ears::models::model_dir());

    paths::ensure_dirs().unwrap();
    assert!(home.join("logs").is_dir());

    // Unset (or empty), the defaults apply.
    let user_home = PathBuf::from(std::env::var_os("HOME").unwrap());
    unsafe {
        std::env::set_var("WINGSUIT_HOME", "");
        std::env::remove_var("WINGSUIT_MODELS_DIR");
    }
    let default_home = user_home.join("Library/Application Support/Wingsuit");
    assert_eq!(paths::home(), default_home);
    assert_eq!(paths::socket_path(), default_home.join("core.sock"));
    assert_eq!(
        paths::models_cache(),
        user_home.join("Library/Caches/Wingsuit/models")
    );
    assert_eq!(paths::tests_dir(), user_home.join("WingsuitTests"));
    assert!(
        paths::socket_path().as_os_str().len() < 104,
        "the default socket path fits in sun_path"
    );

    unsafe {
        restore("WINGSUIT_HOME", saved_home.as_deref());
        restore("WINGSUIT_MODELS_DIR", saved_models.as_deref());
    }
}

/// # Safety
/// Same as `std::env::set_var`.
unsafe fn restore(key: &str, value: Option<&std::ffi::OsStr>) {
    unsafe {
        match value {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
}

// ---- Hardening: redacted parse errors, loopback-only endpoints, private home ----

#[test]
fn parse_error_does_not_leak_file_contents() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[evals]\nmail_test_address = \"someone@example.invalid\"\n\nthis is = = broken someone@example.invalid\n",
    )
    .unwrap();

    let err = Config::load_or_default(&path).expect_err("syntax error");
    assert!(matches!(err, ConfigError::Parse(_)), "{err:?}");
    for shown in [err.to_string(), format!("{err:?}")] {
        assert!(!shown.contains("someone@"), "leaked the address: {shown}");
        assert!(!shown.contains("example.invalid"), "leaked: {shown}");
        assert!(
            !shown.contains("broken"),
            "echoed the offending line: {shown}"
        );
        // The path and the position are still reported.
        assert!(shown.contains("config.toml"), "{shown}");
        assert!(shown.contains("4:"), "line 4 is reported: {shown}");
    }
}

#[test]
fn invalid_value_error_does_not_echo_the_value() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[models]\nstt = \"someone@example.invalid\"\n").unwrap();
    let err = Config::load_or_default(&path).expect_err("unknown engine");
    assert!(matches!(err, ConfigError::Invalid { .. }), "{err:?}");
    for shown in [err.to_string(), format!("{err:?}")] {
        assert!(!shown.contains("someone@"), "{shown}");
    }
}

const REMOTE: &str = "https://models.example.com/v1/systemone";

#[test]
fn local_only_rejects_non_loopback_endpoints_in_set_key() {
    for key in [
        "models.picker_endpoint",
        "models.quick_endpoint",
        "models.ollama_url",
    ] {
        let mut c = Config::default();
        assert!(c.privacy.local_only);
        let before = c.clone();
        assert!(
            matches!(
                c.set_key(key, json!(REMOTE)),
                Err(ConfigError::NotLoopback { .. })
            ),
            "{key}"
        );
        assert_eq!(c, before, "a rejected change leaves the config as it was");
        // Loopback hosts are fine, in any of the three spellings.
        for ok in [
            "http://127.0.0.1:8080/v1/systemone",
            "http://[::1]:8080/v1/systemone",
            "http://localhost:11434",
            "http://LocalHost",
        ] {
            c.set_key(key, json!(ok)).unwrap();
        }
    }
}

#[test]
fn local_only_rejects_lookalike_hosts() {
    let mut c = Config::default();
    for bad in [
        "http://127.0.0.1@evil.example.com/",
        "http://localhost.evil.example.com/",
        "http://127.0.0.1.evil.example.com:8080/",
        "http://evil.example.com/#127.0.0.1",
        "http://evil.example.com/?h=localhost",
        "127.0.0.1:8080",
        "",
        "http://",
        // `url` (the client's parser) reads the host of these as evil.example.com.
        "http://evil.example.com\\@localhost/",
        "http://evil.example.com\\@127.0.0.1:8080/",
        "http://evil.example.com\\@[::1]/",
        // `url` strips the tab, so this one connects to localhost with a username;
        // it is rejected anyway (control character, userinfo).
        "http://evil.example.com\t@localhost/",
        // Only http and https are allowed.
        "ftp://localhost/",
    ] {
        assert!(
            matches!(
                c.set_key("models.picker_endpoint", json!(bad)),
                Err(ConfigError::NotLoopback { .. })
            ),
            "{bad:?}"
        );
    }
}

#[test]
fn remote_endpoints_are_accepted_when_local_only_is_off_with_consent() {
    let mut c = Config::default();
    c.set_key("privacy.cloud_consent", json!(true)).unwrap();
    c.set_key("privacy.local_only", json!(false)).unwrap();
    c.set_key("models.picker_endpoint", json!(REMOTE)).unwrap();
    c.set_key("models.ollama_url", json!("http://gpu-box.lan:11434"))
        .unwrap();
    assert_eq!(c.models.picker_endpoint, REMOTE);
}

#[test]
fn turning_local_only_on_with_a_remote_endpoint_is_rejected() {
    let mut c = Config::default();
    c.set_key("privacy.cloud_consent", json!(true)).unwrap();
    c.set_key("privacy.local_only", json!(false)).unwrap();
    c.set_key("models.quick_endpoint", json!(REMOTE)).unwrap();
    let before = c.clone();

    let err = c.set_key("privacy.local_only", json!(true)).unwrap_err();
    assert!(matches!(err, ConfigError::NotLoopback { .. }), "{err:?}");
    assert_eq!(c, before);

    // Fix the endpoint first, then it goes through.
    c.set_key(
        "models.quick_endpoint",
        json!("http://127.0.0.1:8081/v1/systemone"),
    )
    .unwrap();
    c.set_key("privacy.local_only", json!(true)).unwrap();
}

#[test]
fn withdrawing_consent_always_works_and_resets_remote_endpoints() {
    // Withdrawing consent is a privacy action: it must never be refused. It turns
    // local-only back on and points every remote endpoint back at its loopback default.
    let defaults = Config::default();
    let mut c = Config::default();
    c.set_key("privacy.cloud_consent", json!(true)).unwrap();
    c.set_key("privacy.local_only", json!(false)).unwrap();
    c.set_key("models.quick_endpoint", json!(REMOTE)).unwrap();
    c.set_key("models.ollama_url", json!("http://gpu-box.lan:11434"))
        .unwrap();
    let local_picker = c.models.picker_endpoint.clone();

    c.set_key("privacy.cloud_consent", json!(false)).unwrap();

    assert!(c.privacy.local_only);
    assert!(!c.privacy.cloud_consent);
    assert_eq!(c.models.quick_endpoint, defaults.models.quick_endpoint);
    assert_eq!(c.models.ollama_url, defaults.models.ollama_url);
    // A loopback endpoint the user chose is kept.
    assert_eq!(c.models.picker_endpoint, local_picker);
}

#[test]
fn hand_edited_remote_endpoint_is_rejected_at_load_under_local_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");

    std::fs::write(&path, format!("[models]\nollama_url = \"{REMOTE}\"\n")).unwrap();
    let err = Config::load_or_default(&path).expect_err("remote endpoint under local-only");
    assert!(matches!(err, ConfigError::NotLoopback { .. }), "{err:?}");

    // With consent and local-only off, the same file loads.
    std::fs::write(
        &path,
        format!(
            "[models]\nollama_url = \"{REMOTE}\"\n[privacy]\nlocal_only = false\ncloud_consent = true\n"
        ),
    )
    .unwrap();
    let c = Config::load_or_default(&path).unwrap();
    assert_eq!(c.models.ollama_url, REMOTE);
}

#[test]
fn ensure_dirs_in_makes_home_and_logs_private() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("a/b/Wingsuit");
    paths::ensure_dirs_in(&home).unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&home), 0o700);
    assert_eq!(mode(&home.join("logs")), 0o700);

    // An existing, looser home (and logs dir) is tightened.
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(home.join("logs"), std::fs::Permissions::from_mode(0o755)).unwrap();
    paths::ensure_dirs_in(&home).unwrap();
    assert_eq!(mode(&home), 0o700);
    assert_eq!(mode(&home.join("logs")), 0o700);
}

#[test]
fn a_wrong_typed_value_names_its_key_but_not_its_value() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[general]\nlisten_mode = \"tap\"\n\n[bar]\ncursor_speed_ms = \"someone@example.invalid\"\n",
    )
    .unwrap();

    let err = Config::load_or_default(&path).expect_err("wrong type");
    match &err {
        ConfigError::Invalid { key, .. } => assert_eq!(key, "bar.cursor_speed_ms"),
        other => panic!("{other:?}"),
    }
    for shown in [err.to_string(), format!("{err:?}")] {
        assert!(!shown.contains("someone@"), "leaked the value: {shown}");
    }

    // A choice that is not allowed is named the same way.
    std::fs::write(&path, "[general]\nlisten_mode = \"always-ish\"\n").unwrap();
    match Config::load_or_default(&path).expect_err("bad choice") {
        ConfigError::Invalid { key, .. } => assert_eq!(key, "general.listen_mode"),
        other => panic!("{other:?}"),
    }
}

/// The old Settings dropdown could store a local Ollama model in a cloud slot
/// (`models.llm_plan = "qwen3.5:9b"`). Loading clears the role, so the core never
/// sends a local model name to Anthropic as a model id.
#[test]
fn a_local_model_in_a_cloud_slot_is_replaced_on_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[models]\nllm_plan = \"qwen3.5:9b\"\nllm_deep = \"claude-sonnet-5-5\"\n",
    )
    .unwrap();
    let cfg = Config::load_or(&path, Config::default()).unwrap();
    assert!(cfg.models.llm_plan.is_empty());
    assert_eq!(
        cfg.models.llm_deep, "claude-sonnet-5-5",
        "a Claude id is kept"
    );
}

/// Breaks if a config saved before the writing model was dropped stops loading, or keeps the
/// old keys: `llm_compose` and `local_compose` are ignored, the other models stay, and saving
/// writes neither.
#[test]
fn a_config_with_the_old_writing_model_still_loads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[models]\nllm_compose = \"claude-opus-5-5\"\nllm_plan = \"claude-sonnet-5-5\"\n\
         local_compose = \"llama3.1\"\nlocal_plan = \"qwen3.5:9b\"\n",
    )
    .unwrap();
    let mut cfg = Config::load_or(&path, Config::default()).unwrap();
    assert_eq!(cfg.models.llm_plan, "claude-sonnet-5-5");
    assert_eq!(cfg.models.local_plan, "qwen3.5:9b");
    let json = cfg.to_json();
    assert!(json["models"].get("llm_compose").is_none(), "{json}");
    assert!(json["models"].get("local_compose").is_none(), "{json}");
    assert!(
        cfg.set_key("models.llm_compose", serde_json::json!("claude-opus-5-5"))
            .is_err()
    );
    cfg.save(&path).unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("compose"), "{saved}");
}

#[test]
fn a_cloud_role_takes_only_a_claude_model() {
    let mut cfg = Config::default();
    match cfg.set_key("models.llm_deep", serde_json::json!("qwen3.5:9b")) {
        Err(ConfigError::Invalid { key, .. }) => assert_eq!(key, "models.llm_deep"),
        other => panic!("{other:?}"),
    }
    assert_eq!(cfg.models.llm_deep, Config::default().models.llm_deep);
    cfg.set_key("models.llm_deep", serde_json::json!("claude-opus-5-5"))
        .unwrap();
    assert_eq!(cfg.models.llm_deep, "claude-opus-5-5");
}

/// The task loop escalates a hard turn to `models.llm_reason`. It is a Claude model like the
/// other cloud roles, Opus by default, and a saved config without it still loads.
#[test]
fn the_reasoning_role_is_opus_by_default_and_takes_only_a_claude_model() {
    let mut cfg = Config::default();
    assert_eq!(cfg.models.llm_reason, "claude-opus-5-5");
    match cfg.set_key("models.llm_reason", serde_json::json!("qwen3.5:9b")) {
        Err(ConfigError::Invalid { key, .. }) => assert_eq!(key, "models.llm_reason"),
        other => panic!("{other:?}"),
    }
    cfg.set_key("models.llm_reason", serde_json::json!("claude-fable-5-2"))
        .unwrap();
    assert_eq!(cfg.models.llm_reason, "claude-fable-5-2");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[models]\nllm_plan = \"claude-sonnet-5-5\"\n").unwrap();
    let loaded = Config::load_or(&path, Config::default()).unwrap();
    assert_eq!(loaded.models.llm_reason, "claude-opus-5-5");
    std::fs::write(&path, "[models]\nllm_reason = \"qwen3.5:9b\"\n").unwrap();
    let loaded = Config::load_or(&path, Config::default()).unwrap();
    assert!(loaded.models.llm_reason.is_empty());
}

/// Disconnecting Claude keeps every selection owned by another account.
#[test]
fn disconnect_preserves_other_accounts_on_reload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut cfg = Config::default();
    let id = "openai#abc:gpt";
    cfg.set_key("models.llm_reason", json!(id)).unwrap();
    cfg.set_key("models.claude_enabled", json!(false)).unwrap();
    cfg.save(&path).unwrap();
    let saved = Config::load_or_default(&path).unwrap();
    assert_eq!(saved.models.llm_reason, id);
    assert!(saved.models.llm_plan.is_empty());
    assert!(saved.models.llm_deep.is_empty());
    assert!(saved.models.llm_backup.is_empty());
}

/// A cloud role may name another provider's model by its prefix (`openrouter:…`, `xai:…`).
/// An unknown prefix is still refused, and a saved one loads as it is.
#[test]
fn a_cloud_role_takes_another_providers_model() {
    let mut cfg = Config::default();
    cfg.set_key(
        "models.llm_reason",
        serde_json::json!("openrouter:google/gemini-3.5-flash"),
    )
    .unwrap();
    assert_eq!(cfg.models.llm_reason, "openrouter:google/gemini-3.5-flash");
    cfg.set_key(
        "models.llm_plan",
        serde_json::json!("cerebras:gpt-oss-120b@low"),
    )
    .unwrap();
    match cfg.set_key("models.llm_plan", serde_json::json!("nowhere:model")) {
        Err(ConfigError::Invalid { key, .. }) => assert_eq!(key, "models.llm_plan"),
        other => panic!("{other:?}"),
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[models]\nllm_reason = \"xai:grok-fast\"\n").unwrap();
    let loaded = Config::load_or(&path, Config::default()).unwrap();
    assert_eq!(loaded.models.llm_reason, "xai:grok-fast");
}

/// Settings saves whether the thinking model sees the screen; a text-only one hands pictures to
/// the seeing model. Older configs, and Claude, see.
#[test]
fn whether_the_thinking_model_sees_is_a_setting() {
    let mut cfg = Config::default();
    assert!(cfg.models.llm_reason_sees);
    assert!(KEYS.contains(&"models.llm_reason_sees"));
    cfg.set_key("models.llm_reason_sees", json!(false)).unwrap();
    assert!(!wingsuit_core::convert::llm_config(&cfg).reason_sees);
    let old: Config = toml::from_str("[models]\nllm_reason = \"claude-opus-5-5\"\n").unwrap();
    assert!(old.models.llm_reason_sees);
}

/// A backup model catches the turns the main ones can't start. None by default; when set it is a
/// cloud model like the others, and the router gets it.
#[test]
fn the_backup_model_is_a_cloud_setting() {
    let mut cfg = Config::default();
    assert_eq!(cfg.models.llm_backup, "claude-haiku-5-5");
    cfg.set_key(
        "models.llm_backup",
        json!("openrouter:google/gemini-3.5-flash"),
    )
    .unwrap();
    assert_eq!(
        wingsuit_core::convert::llm_config(&cfg).backup,
        Some(wingsuit_llm::router::ModelRef::cloud(
            "openrouter:google/gemini-3.5-flash"
        ))
    );
    match cfg.set_key("models.llm_backup", json!("qwen3.5:9b")) {
        Err(ConfigError::Invalid { key, .. }) => assert_eq!(key, "models.llm_backup"),
        other => panic!("{other:?}"),
    }
    cfg.set_key("models.llm_backup", json!("")).unwrap();
    assert_eq!(wingsuit_core::convert::llm_config(&cfg).backup, None);
}

#[test]
fn always_allow_mouse_keyboard_is_an_explicit_persisted_opt_in() {
    let key = "safety.always_allow_mouse_keyboard";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[safety]\nconfirm_send = true\n").unwrap();
    let mut cfg = Config::load_or_default(&path).unwrap();
    assert_eq!(cfg.get_key(key), Some(json!(false)));
    assert!(matches!(
        cfg.set_key(key, json!("yes")),
        Err(ConfigError::WrongType { .. })
    ));
    cfg.set_key(key, json!(true)).unwrap();
    cfg.save(&path).unwrap();
    let saved = Config::load_or_default(&path).unwrap();
    assert_eq!(saved.get_key(key), Some(json!(true)));
    assert!(!wingsuit_core::convert::pilot_config(&Config::default()).always_allow_mouse_keyboard);
    assert!(wingsuit_core::convert::pilot_config(&saved).always_allow_mouse_keyboard);
}

#[test]
fn manual_models_can_be_primaries_but_not_typed_backups() {
    let mut cfg = Config::default();
    for id in ["openrouter:google/gemini-4-neon", "openai:gpt-6-astra"] {
        assert!(cfg.set_key("models.llm_backup", json!(id)).is_err());
        cfg.set_key("models.llm_reason", json!(id)).unwrap();
    }
}
