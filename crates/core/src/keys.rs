//! API keys for the OpenAI-compatible providers (OpenRouter, xAI, Gemini, OpenAI, Groq,
//! Cerebras): the provider's environment variable, else `<home>/keys.toml`, one line each.
//! More named accounts of a provider sit under quoted `provider#uuid` ids, named in `[labels]`:
//!
//! ```toml
//! openrouter = "sk-or-…"
//! "openrouter#7f3c…" = "sk-or-…"
//!
//! [labels]
//! "openrouter#7f3c…" = "Work"
//! ```
//!
//! The file is kept to its owner (mode 0600). A key is never logged or shown.

use std::collections::HashMap;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use wingsuit_llm::compat::{PROVIDERS, account_provider};

/// The `keys.toml` table that maps an account id to its display name.
const LABELS: &str = "labels";

/// `<home>/keys.toml`.
pub fn keys_path(home: &Path) -> std::path::PathBuf {
    home.join("keys.toml")
}

/// Each account's key by its full id: a plain provider name takes its environment variable when
/// set, else its line in `file`. A file that is not TOML gives none; empty keys and unknown ids
/// are skipped.
pub fn provider_keys(
    env: impl Fn(&str) -> Option<String>,
    file: Option<&str>,
) -> HashMap<String, String> {
    accounts(env, file).0
}

/// Pair each key with the display name from the same file snapshot.
fn accounts(
    env: impl Fn(&str) -> Option<String>,
    file: Option<&str>,
) -> (HashMap<String, String>, HashMap<String, String>) {
    let table: toml::Table = file.and_then(|t| t.parse().ok()).unwrap_or_default();
    // Only a table can map account ids to names.
    let names = table.get(LABELS).and_then(toml::Value::as_table);
    // Account id -> trimmed key, from every file line that names a known account.
    let mut keys: HashMap<String, String> = table
        .iter()
        .filter(|(id, _)| account_provider(id).is_some())
        .filter_map(|(id, v)| Some((id.clone(), v.as_str()?.trim().to_string())))
        .collect();
    // Ignore labels without a matching saved key.
    let mut labels: HashMap<_, _> = keys
        .keys()
        .filter_map(|id| Some((id.clone(), names?.get(id)?.as_str()?.to_string())))
        .collect();
    // Apply overrides only to primary accounts.
    for p in &PROVIDERS {
        // An explicitly empty variable still masks a file key.
        if let Some(k) = env(p.key_env) {
            keys.insert(p.name.to_string(), k.trim().to_string());
            // The name belongs to the saved key, never to an environment override.
            labels.remove(p.name);
        }
    }
    keys.retain(|_, k| !k.is_empty());
    (keys, labels)
}

/// [`provider_keys`] from the real environment and `<home>/keys.toml`, which is first tightened
/// to 0600 if anyone else could read it.
pub fn load(home: &Path) -> HashMap<String, String> {
    load_accounts(home).0
}

/// Read both maps once so a refresh cannot mix keys and labels from different saves.
pub(crate) fn load_accounts(home: &Path) -> (HashMap<String, String>, HashMap<String, String>) {
    let path = keys_path(home);
    if let Ok(meta) = std::fs::metadata(&path)
        && meta.permissions().mode() & 0o077 != 0
    {
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    let file = std::fs::read_to_string(&path).ok();
    accounts(|k| std::env::var(k).ok(), file.as_deref())
}

/// Keeps `key` as `provider`'s line in `<home>/keys.toml`, or removes the line and its label when
/// `key` is `None` or blank. The other lines stay. The file is written whole, readable only by
/// its owner.
pub fn save(home: &Path, provider: &str, key: Option<&str>) -> std::io::Result<()> {
    let path = keys_path(home);
    let mut table = read_table(&path)?;
    match key.map(str::trim).filter(|k| !k.is_empty()) {
        // A real key replaces the line.
        Some(k) => {
            table.insert(provider.to_string(), toml::Value::String(k.to_string()));
        }
        // No key drops the account and its name together.
        None => {
            table.remove(provider);
            set_label(&mut table, provider, "");
        }
    }
    write_table(&path, &table)
}

/// Add or rename an account without requiring its current key.
pub fn edit(home: &Path, id: &str, label: &str, key: Option<&str>) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    // Only ids of a known provider may be written.
    if account_provider(id).is_none() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "unknown provider account",
        ));
    }
    let path = keys_path(home);
    let mut table = read_table(&path)?;
    // A given key must be real; renaming never touches the key.
    if let Some(k) = key {
        let k = k.trim();
        // A blank key would silently delete the account, so it is refused.
        if k.is_empty() {
            return Err(Error::new(ErrorKind::InvalidInput, "the key is empty"));
        }
        table.insert(id.to_string(), toml::Value::String(k.to_string()));
    }
    // A stale rename must never recreate a deleted account.
    if !table.contains_key(id) {
        return Err(Error::new(ErrorKind::NotFound, "account not found"));
    }
    set_label(&mut table, id, label);
    write_table(&path, &table)
}

/// Sets `id`'s trimmed name in `[labels]`, or removes it when blank; an empty table is dropped.
fn set_label(table: &mut toml::Table, id: &str, label: &str) {
    // labels: the `[labels]` table, created on the first name.
    let labels = table
        .entry(LABELS)
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    // The reader rejects malformed label tables before any edit.
    let Some(labels) = labels.as_table_mut() else {
        return;
    };
    let label = label.trim();
    // A blank name means the account has none.
    if label.is_empty() {
        labels.remove(id);
    } else {
        labels.insert(id.to_string(), toml::Value::String(label.to_string()));
    }
    // An empty `[labels]` is not kept in the file.
    if labels.is_empty() {
        table.remove(LABELS);
    }
}

/// The parsed `keys.toml`: empty when missing, an error when unreadable or broken so it is never
/// overwritten. The error never quotes the file, which holds keys.
fn read_table(path: &Path) -> std::io::Result<toml::Table> {
    use std::io::{Error, ErrorKind};
    match std::fs::read_to_string(path) {
        // A missing file is an empty one.
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(e) => Err(e),
        // The parse error is dropped: it can echo a key.
        Ok(text) => {
            let table: toml::Table = text
                .parse()
                .map_err(|_| Error::new(ErrorKind::InvalidData, "keys.toml is not valid TOML"))?;
            // Do not replace an unrelated value with an account table.
            if table.get(LABELS).is_some_and(|v| !v.is_table()) {
                return Err(Error::new(ErrorKind::InvalidData, "invalid account labels"));
            }
            Ok(table)
        }
    }
}

/// Writes `table` to `path` whole through a 0600 temp file and a rename.
fn write_table(path: &Path, table: &toml::Table) -> std::io::Result<()> {
    use std::io::Write;
    let text = toml::to_string(table).map_err(std::io::Error::other)?;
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
    std::fs::rename(&tmp, path)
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

    /// A second OpenRouter account id, shaped as `provider#uuid`.
    const WORK: &str = "openrouter#0b7e7c1e-5a8f-4c3a-9d2b-1f6e3a4c5d6e";

    #[test]
    fn named_accounts_are_read_by_full_id_and_the_environment_only_wins_the_plain_one() {
        let file = format!(
            "openrouter = \"sk-or-file\"\n\"{WORK}\" = \" sk-or-work \"\n\"nowhere#1\" = \"x\"\n\n[labels]\nopenrouter = \"Personal\"\n\"{WORK}\" = \"Work\"\n"
        );
        // Only the plain OpenRouter id has an environment variable.
        let env = |k: &str| (k == "OPENROUTER_API_KEY").then(|| "sk-env".to_string());
        let (keys, labels) = accounts(env, Some(&file));
        assert!(!labels.contains_key("openrouter"));
        assert_eq!(labels.get(WORK).map(String::as_str), Some("Work"));
        assert_eq!(keys.get("openrouter").map(String::as_str), Some("sk-env"));
        assert_eq!(keys.get(WORK).map(String::as_str), Some("sk-or-work"));
        assert_eq!(keys.len(), 2);
    }

    #[test]
    fn editing_adds_renames_and_saving_none_removes_the_name_too() {
        let dir = tempfile::tempdir().unwrap();
        // read: the keys on disk, with no environment.
        let read = || {
            provider_keys(
                |_| None,
                std::fs::read_to_string(keys_path(dir.path()))
                    .ok()
                    .as_deref(),
            )
        };
        save(dir.path(), "openrouter", Some("sk-or-1")).unwrap();
        edit(dir.path(), WORK, " Work ", Some("sk-or-2")).unwrap();
        assert_eq!(read().get(WORK).map(String::as_str), Some("sk-or-2"));
        assert_eq!(
            load_accounts(dir.path()).1.get(WORK).map(String::as_str),
            Some("Work")
        );
        edit(dir.path(), WORK, "Team", None).unwrap();
        assert_eq!(read().get(WORK).map(String::as_str), Some("sk-or-2"));
        assert_eq!(
            load_accounts(dir.path()).1.get(WORK).map(String::as_str),
            Some("Team")
        );
        save(dir.path(), WORK, None).unwrap();
        assert!(!read().contains_key(WORK));
        assert!(load_accounts(dir.path()).1.is_empty());
        assert_eq!(
            read().get("openrouter").map(String::as_str),
            Some("sk-or-1")
        );
        let text = std::fs::read_to_string(keys_path(dir.path())).unwrap();
        assert!(!text.contains("[labels]"));
    }

    #[test]
    fn editing_refuses_unknown_ids_and_blank_keys() {
        let dir = tempfile::tempdir().unwrap();
        assert!(edit(dir.path(), "nowhere#1", "X", Some("k")).is_err());
        assert!(edit(dir.path(), WORK, "Work", Some("  ")).is_err());
        assert!(!keys_path(dir.path()).exists());
    }

    #[test]
    fn a_broken_file_is_never_overwritten_and_errors_hide_its_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = keys_path(dir.path());
        // A secret inside a file that is not TOML.
        let broken = "openrouter = \"sk-or-secret";
        std::fs::write(&path, broken).unwrap();
        let err = save(dir.path(), "xai", Some("xai-1")).unwrap_err();
        assert!(!err.to_string().contains("sk-or-secret"));
        let err = edit(dir.path(), WORK, "Work", Some("sk-or-2")).unwrap_err();
        assert!(!err.to_string().contains("sk-or-secret"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        assert!(load_accounts(dir.path()).1.is_empty());
    }
}
