//! API keys for the OpenAI-compatible providers (OpenRouter, xAI, Gemini, OpenAI, Groq,
//! Cerebras): the provider's environment variable, else `<home>/keys.toml`, one line each:
//!
//! ```toml
//! openrouter = "sk-or-…"
//! ```
//!
//! The file is kept to its owner (mode 0600). A key is never logged or shown.

use std::collections::HashMap;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use wingsuit_llm::compat::PROVIDERS;

/// `<home>/keys.toml`.
pub fn keys_path(home: &Path) -> std::path::PathBuf {
    home.join("keys.toml")
}

/// Each provider's key: its environment variable when set, else its line in `file`. A file that
/// is not TOML gives none; empty keys and unknown names are skipped.
pub fn provider_keys(
    env: impl Fn(&str) -> Option<String>,
    file: Option<&str>,
) -> HashMap<&'static str, String> {
    let table: toml::Table = file.and_then(|t| t.parse().ok()).unwrap_or_default();
    PROVIDERS
        .iter()
        .filter_map(|p| {
            let key = env(p.key_env)
                .or_else(|| table.get(p.name)?.as_str().map(str::to_string))
                .map(|k| k.trim().to_string())
                .filter(|k| !k.is_empty())?;
            Some((p.name, key))
        })
        .collect()
}

/// [`provider_keys`] from the real environment and `<home>/keys.toml`, which is first tightened
/// to 0600 if anyone else could read it.
pub fn load(home: &Path) -> HashMap<&'static str, String> {
    let path = keys_path(home);
    if let Ok(meta) = std::fs::metadata(&path)
        && meta.permissions().mode() & 0o077 != 0
    {
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    let file = std::fs::read_to_string(&path).ok();
    provider_keys(|k| std::env::var(k).ok(), file.as_deref())
}

/// Keeps `key` as `provider`'s line in `<home>/keys.toml`, or removes the line when `key` is
/// `None` or blank. The other lines stay. The file is written whole, readable only by its owner.
pub fn save(home: &Path, provider: &str, key: Option<&str>) -> std::io::Result<()> {
    use std::io::Write;
    let path = keys_path(home);
    let mut table: toml::Table = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or_default();
    match key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(k) => {
            table.insert(provider.to_string(), toml::Value::String(k.to_string()));
        }
        None => {
            table.remove(provider);
        }
    }
    let text = toml::to_string(&table).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("toml.tmp");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, &path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_wins_over_the_file_and_empty_keys_are_skipped() {
        let file =
            "openrouter = \"sk-or-file\"\nxai = \"xai-file\"\ngroq = \"  \"\nnowhere = \"x\"\n";
        let env = |k: &str| (k == "XAI_API_KEY").then(|| "xai-env".to_string());
        let keys = provider_keys(env, Some(file));
        assert_eq!(
            keys.get("openrouter").map(String::as_str),
            Some("sk-or-file")
        );
        assert_eq!(keys.get("xai").map(String::as_str), Some("xai-env"));
        assert!(!keys.contains_key("groq"));
        assert_eq!(keys.len(), 2);
    }

    #[test]
    fn a_broken_file_gives_no_keys() {
        assert!(provider_keys(|_| None, Some("openrouter = ")).is_empty());
        assert!(provider_keys(|_| None, None).is_empty());
    }

    #[test]
    fn loading_keeps_the_file_to_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = keys_path(dir.path());
        std::fs::write(&path, "cerebras = \"csk-1\"\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let keys = load(dir.path());
        assert_eq!(keys.get("cerebras").map(String::as_str), Some("csk-1"));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn saving_a_key_keeps_the_others_and_a_blank_one_removes_it() {
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), "openrouter", Some(" sk-or-1 ")).unwrap();
        save(dir.path(), "xai", Some("xai-1")).unwrap();
        save(dir.path(), "openrouter", Some("")).unwrap();
        let keys = provider_keys(
            |_| None,
            std::fs::read_to_string(keys_path(dir.path()))
                .ok()
                .as_deref(),
        );
        assert_eq!(keys.get("xai").map(String::as_str), Some("xai-1"));
        assert!(!keys.contains_key("openrouter"));
        let mode = std::fs::metadata(keys_path(dir.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
