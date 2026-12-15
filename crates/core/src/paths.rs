//! Where Wingsuit keeps its files.
//!
//! Everything the core owns lives under [`home`]: `~/Library/Application Support/Wingsuit`,
//! or `$WINGSUIT_HOME` when set (tests point it at a tempdir).

use std::ffi::OsString;
use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// `$WINGSUIT_HOME` if set and non-empty, else `~/Library/Application Support/Wingsuit`.
pub fn home() -> PathBuf {
    if let Some(dir) = non_empty_var("WINGSUIT_HOME") {
        return PathBuf::from(dir);
    }
    user_home().join("Library/Application Support/Wingsuit")
}

/// The shell socket: `<home>/core.sock`.
pub fn socket_path() -> PathBuf {
    home().join("core.sock")
}

/// The settings file: `<home>/config.toml`.
pub fn config_path() -> PathBuf {
    home().join("config.toml")
}

/// The span database: `<home>/traces.db`.
pub fn traces_db() -> PathBuf {
    home().join("traces.db")
}

/// The skills database: `<home>/skills.db`.
pub fn skills_db() -> PathBuf {
    skills_db_in(&home())
}

/// [`skills_db`] for a given home.
pub fn skills_db_in(home: &Path) -> PathBuf {
    home.join("skills.db")
}

/// Sidecar and core logs: `<home>/logs`.
pub fn logs_dir() -> PathBuf {
    home().join("logs")
}

/// The ONNX models cache: `$WINGSUIT_MODELS_DIR` or `~/Library/Caches/Wingsuit/models`.
/// The same place `wingsuit_ears::models::model_dir()` and `scripts/fetch-models.sh` use.
pub fn models_cache() -> PathBuf {
    wingsuit_ears::models::model_dir()
}

/// Files the live suites create and check: `~/WingsuitTests`.
pub fn tests_dir() -> PathBuf {
    user_home().join("WingsuitTests")
}

/// Creates [`home`] and [`logs_dir`] if they are missing, both mode 0700.
pub fn ensure_dirs() -> io::Result<()> {
    ensure_dirs_in(&home())
}

/// [`ensure_dirs`] for a given home: creates it and its `logs` directory with mode 0700 (the
/// config, traces and socket live here, and nobody else needs to see them), and tightens
/// either one to 0700 if it already exists with looser permissions.
pub fn ensure_dirs_in(home: &Path) -> io::Result<()> {
    for dir in [home.to_path_buf(), home.join("logs")] {
        DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        // `create` leaves an existing directory alone, and the umask can mask the mode.
        fs::set_permissions(&dir, Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn non_empty_var(key: &str) -> Option<OsString> {
    std::env::var_os(key).filter(|v| !v.is_empty())
}

/// `$HOME`, as `wingsuit_ears::models::model_dir()` reads it.
fn user_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}
