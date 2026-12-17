//! `scripts/install-local.sh`: one command that sets up everything a local-only Wingsuit needs
//! (Ollama, its models, Kev, the speech models).
//!
//! Hermetic: the script is copied into a temp checkout next to stub `kev.sh` and fetch scripts,
//! and runs with fake `brew`, `ollama`, `curl`, `docker` and `wingsuit` first on `PATH`, `HOME`
//! in a tempdir and the memory size faked. Nothing is downloaded, installed or started.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const DEEP: &str = "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M";

struct Rig {
    home: tempfile::TempDir,
    repo: tempfile::TempDir,
    bin: tempfile::TempDir,
    cli: Option<PathBuf>,
}

impl Rig {
    fn new() -> Self {
        let rig = Rig {
            home: tempfile::tempdir().unwrap(),
            repo: tempfile::tempdir().unwrap(),
            bin: tempfile::tempdir().unwrap(),
            cli: None,
        };
        let real = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install-local.sh");
        std::fs::create_dir_all(rig.repo.path().join("scripts")).unwrap();
        std::fs::create_dir_all(rig.repo.path().join("models")).unwrap();
        std::fs::copy(&real, rig.repo.path().join("scripts/install-local.sh"))
            .unwrap_or_else(|e| panic!("scripts/install-local.sh is missing: {e}"));
        // The scripts it calls are stubs that only record that they ran.
        for rel in [
            "models/kev.sh",
            "scripts/fetch-models.sh",
            "scripts/fetch-voxtral.sh",
        ] {
            let body = format!("echo \"{rel} $KEV_MODEL\" >> \"{}\"", rig.log().display());
            rig.exe_in(rig.repo.path(), rel, &body);
        }
        // `ollama list` prints what is in `have`; `pull` records and adds to it.
        rig.exe(
            "ollama",
            &format!(
                r#"echo "ollama $*" >> "{log}"
case "$1" in
  list) echo "NAME ID SIZE MODIFIED"; cat "{have}" 2>/dev/null || true ;;
  pull) echo "$2 abc 1GB now" >> "{have}" ;;
  serve) touch "{up}" ;;
esac"#,
                log = rig.log().display(),
                have = rig.state("have").display(),
                up = rig.state("up").display(),
            ),
        );
        // curl answers the Ollama probe once the server is "up", and Laya's once it is.
        rig.exe(
            "curl",
            &format!(
                r#"echo "curl $*" >> "{log}"
case "$*" in
  *11434*) [ -e "{up}" ] ;;
  *8081*) [ -e "{laya}" ] ;;
  *) exit 1 ;;
esac"#,
                log = rig.log().display(),
                up = rig.state("up").display(),
                laya = rig.state("laya").display(),
            ),
        );
        rig.exe("sleep", "true");
        rig.exe("uv", "true");
        rig.exe(
            "open",
            &format!("echo \"open $*\" >> \"{}\"", rig.log().display()),
        );
        rig
    }

    fn log(&self) -> PathBuf {
        self.bin.path().join("calls.log")
    }

    fn state(&self, name: &str) -> PathBuf {
        self.bin.path().join(format!("state-{name}"))
    }

    fn exe(&self, name: &str, body: &str) {
        self.exe_in(self.bin.path(), name, body);
    }

    fn exe_in(&self, dir: &Path, name: &str, body: &str) {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/bash\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A Homebrew that installs a working fake `ollama` and, on `services start`, brings the
    /// server up. The real fake is kept aside until `brew install ollama` "installs" it.
    fn with_brew(&self) {
        let log = self.log();
        let up = self.state("up");
        self.exe(
            "brew",
            &format!(
                r#"echo "brew $*" >> "{log}"
case "$1 $2" in
  "install ollama") mv "{bin}/ollama.stash" "{bin}/ollama" ;;
  "services start") touch "{up}" ;;
esac"#,
                log = log.display(),
                bin = self.bin.path().display(),
                up = up.display()
            ),
        );
    }

    /// Ollama is not installed until `brew install ollama` runs.
    fn ollama_not_installed(&self) {
        std::fs::rename(
            self.bin.path().join("ollama"),
            self.bin.path().join("ollama.stash"),
        )
        .unwrap();
    }

    fn server_running(&self) {
        std::fs::write(self.state("up"), "").unwrap();
    }

    fn have(&self, models: &[&str]) {
        let lines: String = models
            .iter()
            .map(|m| format!("{m} abc 1GB now\n"))
            .collect();
        std::fs::write(self.state("have"), lines).unwrap();
    }

    /// A `wingsuit` CLI on `PATH` whose `config get` answers from `settings` (and fails for any
    /// other key), and whose `config set` changes them.
    fn config(&self, settings: &[(&str, &str)]) {
        self.fake_cli(self.bin.path(), "wingsuit", settings);
    }

    fn fake_cli(&self, dir: &Path, name: &str, settings: &[(&str, &str)]) {
        let file = dir.join(format!("{name}.settings"));
        let lines: String = settings.iter().map(|(k, v)| format!("{k} {v}\n")).collect();
        std::fs::write(&file, lines).unwrap();
        self.exe_in(
            dir,
            name,
            &format!(
                r#"echo "{name} $*" >> "{log}"
case "$1 $2" in
  "config get") v="$(awk -v k="$3" '$1 == k {{ print $2 }}' "{file}")"; [ -n "$v" ] || exit 1; echo "$v" ;;
  "config set") grep -v "^$3 " "{file}" > "{file}.new"; echo "$3 $4" >> "{file}.new"; mv "{file}.new" "{file}" ;;
esac"#,
                log = self.log().display(),
                file = file.display(),
            ),
        );
    }

    fn run(&self, mem_gib: u32, args: &[&str]) -> Output {
        let mut cmd = Command::new("bash");
        cmd.arg(self.repo.path().join("scripts/install-local.sh"))
            .args(args)
            .env("HOME", self.home.path())
            // The fakes first, then only the system tools: no real brew, ollama or docker.
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.bin.path().display()),
            )
            .env("WINGSUIT_EXTRA_PATH", "")
            .env("WINGSUIT_MEM_GIB", mem_gib.to_string())
            .env_remove("WINGSUIT_CLI")
            .env_remove("WINGSUIT_HOME")
            .env_remove("WINGSUIT_MODELS_DIR")
            .env_remove("KEV_MODEL");
        if let Some(cli) = &self.cli {
            cmd.env("WINGSUIT_CLI", cli);
        }
        cmd.output().expect("run install-local.sh")
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.log()).unwrap_or_default()
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn a_bare_mac_gets_ollama_the_models_kev_and_the_speech_models() {
    let rig = Rig::new();
    rig.ollama_not_installed();
    rig.with_brew();
    let out = rig.run(16, &[]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    let at = |needle: &str| {
        calls
            .find(needle)
            .unwrap_or_else(|| panic!("`{needle}` never ran:\n{calls}\n{all}"))
    };
    // In order: install, start, pull, then the rest.
    assert!(at("brew install ollama") < at("brew services start ollama"));
    assert!(at("brew services start ollama") < at("ollama pull"));
    assert!(calls.contains("ollama pull qwen3.5:4b"), "{calls}");
    assert!(
        !calls.contains(&format!("ollama pull {DEEP}")),
        "a 16 GB Mac cannot load the 9B vision model, so it is not pulled:\n{calls}"
    );
    assert!(
        !calls.contains("ollama pull qwen3.5:9b"),
        "a 16 GB Mac gets the 4B writer:\n{calls}"
    );
    assert!(
        calls.contains("models/kev.sh jaredpalmer/kev-0.8b"),
        "{calls}"
    );
    assert!(calls.contains("scripts/fetch-models.sh"), "{calls}");
    assert!(
        !calls.contains("fetch-voxtral"),
        "Voxtral is opt-in (--voxtral):\n{calls}"
    );
    assert!(!calls.contains("docker"), "Docker is not needed:\n{calls}");
    assert!(all.contains("local install done"), "{all}");
}

#[test]
fn a_big_mac_gets_the_big_models_but_not_voxtral() {
    let rig = Rig::new();
    rig.server_running();
    let out = rig.run(48, &[]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    assert!(calls.contains("ollama pull qwen3.5:9b"), "{calls}");
    assert!(!calls.contains("qwen3.5:4b"), "{calls}");
    assert!(
        calls.contains("models/kev.sh jaredpalmer/kev-4b"),
        "{calls}"
    );
    assert!(
        !calls.contains("fetch-voxtral"),
        "Voxtral is opt-in on every Mac, however much memory it has:\n{calls}"
    );
}

#[test]
fn the_voxtral_flag_fetches_it_on_any_mac_and_says_how_to_switch() {
    let rig = Rig::new();
    rig.server_running();
    let out = rig.run(16, &["--no-kev", "--voxtral"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    assert!(calls.contains("scripts/fetch-voxtral.sh"), "{calls}");
    // Fetching it changes nothing by itself: the user switches when they want to.
    assert!(
        all.contains("wingsuit config set models.stt voxtral"),
        "{all}"
    );
    assert!(
        !calls.contains("config set models.stt"),
        "the speech setting is the user's to change:\n{calls}"
    );
}

#[test]
fn no_voxtral_keeps_the_9_gb_download_off_even_when_the_config_names_it() {
    let rig = Rig::new();
    rig.server_running();
    rig.config(&[("models.stt", "voxtral")]);
    let out = rig.run(48, &["--no-kev", "--no-voxtral"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    assert!(
        calls.contains("scripts/fetch-models.sh"),
        "the small speech models are always needed:\n{calls}"
    );
    assert!(!calls.contains("fetch-voxtral"), "{calls}");
}

#[test]
fn installed_ollama_that_is_not_running_is_started_not_reinstalled() {
    let rig = Rig::new();
    rig.with_brew();
    let out = rig.run(16, &["--no-kev"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    assert!(!calls.contains("brew install"), "{calls}");
    assert!(calls.contains("brew services start ollama"), "{calls}");
    assert!(calls.contains("ollama pull"), "{calls}");
}

#[test]
fn a_running_ollama_with_the_models_is_left_alone() {
    let rig = Rig::new();
    rig.server_running();
    rig.have(&["qwen3.5:4b", DEEP]);
    let out = rig.run(16, &["--no-kev"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    assert!(!calls.contains("ollama pull"), "{calls}");
    assert!(!calls.contains("brew"), "{calls}");
    assert!(!calls.contains("serve"), "{calls}");
    assert!(all.contains("already pulled"), "{all}");
}

#[test]
fn a_model_named_without_a_tag_matches_its_latest_pull() {
    let rig = Rig::new();
    rig.server_running();
    rig.config(&[
        ("models.local_compose", "llama3.1"),
        ("models.local_plan", "llama3.1"),
        ("models.local_deep", DEEP),
    ]);
    rig.have(&["llama3.1:latest", DEEP]);
    let out = rig.run(16, &["--no-kev"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!rig.calls().contains("ollama pull"), "{}", rig.calls());
}

#[test]
fn without_homebrew_it_says_where_to_get_ollama() {
    let rig = Rig::new();
    rig.ollama_not_installed();
    let out = rig.run(16, &["--no-kev"]);
    let all = text(&out);
    assert!(!out.status.success(), "{all}");
    assert!(all.contains("https://ollama.com/download"), "{all}");
    assert!(!rig.calls().contains("ollama pull"));
}

#[test]
fn laya_and_docker_only_when_asked() {
    let rig = Rig::new();
    rig.server_running();
    rig.have(&["qwen3.5:4b", DEEP]);
    rig.exe(
        "docker",
        &format!("echo \"docker $*\" >> \"{}\"", rig.log().display()),
    );
    let out = rig.run(16, &["--no-kev", "--with-laya"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    assert!(
        calls.contains("docker compose -f") && calls.contains("models/compose.yaml up -d laya"),
        "{calls}"
    );
    assert!(!calls.contains("docker-compose"), "{calls}");
}

#[test]
fn a_laya_that_answers_is_left_alone() {
    let rig = Rig::new();
    rig.server_running();
    std::fs::write(rig.state("laya"), "").unwrap();
    rig.exe(
        "docker",
        &format!("echo \"docker $*\" >> \"{}\"", rig.log().display()),
    );
    let out = rig.run(16, &["--no-kev", "--with-laya"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    assert!(!rig.calls().contains("docker compose"), "{}", rig.calls());
    assert!(all.contains("already answers"), "{all}");
}

#[test]
fn a_small_mac_points_the_writer_at_the_4b_model_once() {
    let rig = Rig::new();
    rig.server_running();
    rig.config(&[
        ("models.local_compose", "qwen3.5:9b"),
        ("models.local_plan", "qwen3.5:9b"),
        ("models.local_deep", DEEP),
        ("models.picker_model", "jaredpalmer/kev-0.8b"),
    ]);
    let out = rig.run(16, &["--no-kev"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    assert!(
        calls.contains("wingsuit config set models.local_compose qwen3.5:4b"),
        "{calls}"
    );
    assert!(
        calls.contains("wingsuit config set models.local_plan qwen3.5:4b"),
        "{calls}"
    );
    assert_eq!(
        calls.matches("ollama pull qwen3.5:4b").count(),
        1,
        "writing and plans share one pull:\n{calls}"
    );
    assert!(!calls.contains("ollama pull qwen3.5:9b"), "{calls}");
}

#[test]
fn the_models_in_config_are_the_ones_pulled_and_never_replaced() {
    let rig = Rig::new();
    rig.server_running();
    rig.config(&[
        ("models.local_compose", "gpt-oss:20b"),
        ("models.local_plan", "gpt-oss:20b"),
        ("models.local_deep", "llava:7b"),
        ("models.picker_model", "jaredpalmer/kev-0.8b"),
    ]);
    let out = rig.run(48, &[]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    assert_eq!(
        calls.matches("ollama pull gpt-oss:20b").count(),
        1,
        "{calls}"
    );
    assert!(calls.contains("ollama pull llava:7b"), "{calls}");
    assert!(!calls.contains("qwen3.5"), "{calls}");
    assert!(!calls.contains(DEEP), "{calls}");
    assert!(
        calls.contains("models/kev.sh jaredpalmer/kev-0.8b"),
        "the picker in config, not the RAM default:\n{calls}"
    );
    assert!(!calls.contains("config set"), "{calls}");
}

#[test]
fn the_cli_that_called_it_is_the_one_asked() {
    let mut rig = Rig::new();
    rig.server_running();
    // A different wingsuit on PATH that would pick other models.
    rig.config(&[("models.local_compose", "path-model:1b")]);
    let other = tempfile::tempdir().unwrap();
    rig.fake_cli(
        other.path(),
        "wingsuit-core",
        &[
            ("models.local_compose", "caller-model:1b"),
            ("models.local_plan", "caller-model:1b"),
            ("models.local_deep", "caller-model:1b"),
        ],
    );
    rig.cli = Some(other.path().join("wingsuit-core"));
    let out = rig.run(16, &["--no-kev"]);
    assert!(out.status.success(), "{}", text(&out));
    let calls = rig.calls();
    assert!(calls.contains("ollama pull caller-model:1b"), "{calls}");
    assert!(!calls.contains("path-model"), "{calls}");
}

#[test]
fn voxtral_fetched_for_a_mac_set_to_apple_speech_says_how_to_switch() {
    let rig = Rig::new();
    rig.server_running();
    rig.config(&[("models.stt", "apple")]);
    let out = rig.run(48, &["--no-kev", "--voxtral"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    assert!(calls.contains("scripts/fetch-voxtral.sh"), "{calls}");
    assert!(
        all.contains("wingsuit config set models.stt voxtral"),
        "{all}"
    );
    assert!(
        !calls.contains("config set models.stt"),
        "the speech setting is the user's to change:\n{calls}"
    );
}

#[test]
fn voxtral_named_in_config_is_fetched_without_the_flag() {
    let rig = Rig::new();
    rig.server_running();
    rig.config(&[("models.stt", "voxtral")]);
    let out = rig.run(16, &["--no-kev"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        rig.calls().contains("scripts/fetch-voxtral.sh"),
        "{}",
        rig.calls()
    );
}

#[test]
fn dry_run_says_everything_and_changes_nothing() {
    let rig = Rig::new();
    rig.ollama_not_installed();
    rig.with_brew();
    let out = rig.run(16, &["--dry-run", "--with-laya"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    for needle in [
        "brew install ollama",
        "ollama pull qwen3.5:4b",
        "models/kev.sh",
        "scripts/fetch-models.sh",
        "docker compose",
        "dry run: nothing was changed",
    ] {
        assert!(all.contains(needle), "`{needle}` missing:\n{all}");
    }
    assert!(!all.contains("docker-compose"), "{all}");
    assert_eq!(rig.calls(), "", "a dry run ran something");
    assert!(
        std::fs::read_dir(rig.home.path()).unwrap().next().is_none(),
        "a dry run wrote into HOME"
    );
}

#[test]
fn a_dry_run_reads_config_but_sets_nothing() {
    let rig = Rig::new();
    rig.server_running();
    rig.config(&[
        ("models.local_compose", "qwen3.5:9b"),
        ("models.local_plan", "qwen3.5:9b"),
        ("models.local_deep", DEEP),
    ]);
    let out = rig.run(16, &["--dry-run"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    assert!(
        all.contains("wingsuit config set models.local_compose qwen3.5:4b"),
        "{all}"
    );
    assert!(all.contains("ollama pull qwen3.5:4b"), "{all}");
    let calls = rig.calls();
    assert!(!calls.contains("config set"), "{calls}");
    assert!(!calls.contains("ollama pull"), "{calls}");
}

#[test]
fn unknown_options_are_refused() {
    let rig = Rig::new();
    let out = rig.run(16, &["--nope"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
}

#[test]
fn a_model_this_mac_cannot_load_is_not_pulled_unless_asked() {
    let rig = Rig::new();
    rig.server_running();
    rig.config(&[
        ("models.local_compose", "gpt-oss:20b"),
        ("models.local_plan", "gpt-oss:20b"),
        ("models.local_deep", DEEP),
    ]);
    let out = rig.run(16, &["--no-kev"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    assert!(!calls.contains("ollama pull"), "{calls}");
    assert!(all.contains("gpt-oss:20b needs about"), "{all}");
    assert!(
        all.contains("--any-size"),
        "says how to pull it anyway:\n{all}"
    );

    // Asked for: pulled anyway.
    let out = rig.run(16, &["--no-kev", "--any-size"]);
    assert!(out.status.success(), "{}", text(&out));
    let calls = rig.calls();
    assert!(calls.contains("ollama pull gpt-oss:20b"), "{calls}");
    assert!(calls.contains(&format!("ollama pull {DEEP}")), "{calls}");
}

#[test]
fn a_24_gb_mac_gets_the_vision_model() {
    let rig = Rig::new();
    rig.server_running();
    let out = rig.run(24, &["--no-kev"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        rig.calls().contains(&format!("ollama pull {DEEP}")),
        "{}",
        rig.calls()
    );
}

#[test]
fn an_8_gb_mac_skips_kev_unless_asked() {
    let rig = Rig::new();
    rig.server_running();
    let out = rig.run(8, &[]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    let calls = rig.calls();
    assert!(!calls.contains("models/kev.sh"), "{calls}");
    assert!(calls.contains("ollama pull qwen3.5:4b"), "{calls}");
    assert!(all.contains("--with-kev"), "says how to add Kev:\n{all}");

    let out = rig.run(8, &["--with-kev"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        rig.calls().contains("models/kev.sh jaredpalmer/kev-0.8b"),
        "{}",
        rig.calls()
    );
}
