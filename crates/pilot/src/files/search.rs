//! A provider may opt in to a bounded search when no folder was spoken.
//! The local provider retains the selected directory across the runtime. A
//! directory recreated at the same path never inherits this selection.

use std::path::PathBuf;
use std::sync::Arc;

use rustix::fs::{self, AtFlags, FileType, Stat};
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use super::{FileRequest, Files, LIST_TIMEOUT, LookupError, exact_name, matches_name, new_text};

#[derive(Clone)]
pub struct SearchRoot {
    path: PathBuf,
    bound: Option<Arc<new_text::Bound>>,
}

impl SearchRoot {
    /// For providers that supply their own listings. This grants no local access.
    pub fn listed(path: PathBuf) -> Self {
        Self { path, bound: None }
    }

    pub(super) async fn local(home: PathBuf, name: String) -> Option<Self> {
        let pin = spawn_blocking(move || {
            let bound = new_text::bind_exact(&home, &name).ok()?;
            Some(Self {
                path: home.join(name),
                bound: Some(Arc::new(bound)),
            })
        });
        timeout(LIST_TIMEOUT, pin).await.ok()?.ok()?
    }

    pub(super) async fn select(
        &self,
        files: &dyn Files,
        req: &FileRequest,
        exact: bool,
    ) -> Result<Option<Selection>, LookupError> {
        if let Some(bound) = &self.bound {
            let local = Local {
                directory: self.path.clone(),
                bound: bound.clone(),
                request: req.clone(),
                exact,
            };
            let Some((path, _)) = local.resolve().await? else {
                return Ok(None);
            };
            return Ok(Some(Selection { path }));
        }
        let mut found = None;
        for entry in files.list(&self.path).await {
            if entry.file
                && entry.path.parent() == Some(self.path.as_path())
                && eligible(entry.name(), req, exact)
                && found.replace(Selection::listed(entry.path)).is_some()
            {
                return Err(LookupError::Ambiguous);
            }
        }
        Ok(found)
    }
}

fn eligible(name: &str, req: &FileRequest, exact: bool) -> bool {
    if exact {
        exact_name(name, req)
    } else {
        !name.starts_with('.') && matches_name(name, req) && !crate::sources::confidential(name)
    }
}

/// One file a search selected.
pub(crate) struct Selection {
    pub(crate) path: PathBuf,
}

impl Selection {
    pub(super) fn listed(path: PathBuf) -> Self {
        Self { path }
    }
}

#[derive(Clone)]
struct Local {
    directory: PathBuf,
    bound: Arc<new_text::Bound>,
    request: FileRequest,
    exact: bool,
}

impl Local {
    async fn resolve(&self) -> Result<Option<(PathBuf, Stat)>, LookupError> {
        let local = self.clone();
        let work = spawn_blocking(move || local.scan());
        timeout(LIST_TIMEOUT, work)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(Err(LookupError::NoScope))
    }

    fn current(&self) -> Option<new_text::Bound> {
        let fresh = new_text::bind_exact(self.directory.parent()?, &self.bound.folder).ok()?;
        self.bound.unchanged(&fresh).then_some(fresh)
    }

    fn scan(&self) -> Result<Option<(PathBuf, Stat)>, LookupError> {
        use LookupError::{Ambiguous, NoScope};
        // A fresh descriptor has an independent directory offset and must
        // match the session's pinned identity before a single name is read.
        let fresh = self.current().ok_or(NoScope)?;
        let mut found = None;
        let dir = &fresh.dir;
        for row in fs::Dir::read_from(dir).map_err(|_| NoScope)? {
            let row = row.map_err(|_| NoScope)?;
            let Ok(name) = row.file_name().to_str() else {
                continue;
            };
            if !eligible(name, &self.request, self.exact) {
                continue;
            }
            let info = fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| NoScope)?;
            if FileType::from_raw_mode(info.st_mode) != FileType::RegularFile {
                continue;
            }
            if info.st_uid != rustix::process::geteuid().as_raw()
                || info.st_mode & 0o022 != 0
                || info.st_nlink != 1
            {
                return Err(NoScope);
            }
            #[cfg(target_os = "macos")]
            if info.st_flags & (0x8000 | 0x40000000) != 0 {
                return Err(NoScope); // UF_HIDDEN or SF_DATALESS
            }
            if found.replace((self.directory.join(name), info)).is_some() {
                return Err(Ambiguous);
            }
        }
        self.current().map(|_| found).ok_or(NoScope)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    use super::super::{Files, LookupError, MacFiles, find, locate, parse};

    fn folder(home: &Path, name: &str) -> PathBuf {
        let dir = home.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("report.txt"), "draft").unwrap();
        dir
    }

    #[tokio::test]
    async fn search_is_opt_in_and_a_named_folder_overrides_it() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let design = folder(home, "Design");
        let sales = folder(home, "Sales");
        let files = MacFiles::at(home.to_owned());
        let request = parse("open report.txt").unwrap();
        assert!(matches!(
            locate(&files, &request, true).await,
            Err(LookupError::NoScope)
        ));
        let files = files.with_search_folder("Design".into()).await;
        assert_eq!(
            find(&files, &request).await,
            Some(design.join("report.txt"))
        );
        let named = parse("open report.txt from my Sales folder").unwrap();
        assert_eq!(find(&files, &named).await, Some(sales.join("report.txt")));
        let missing = parse("open report.txt from my Mistyped folder").unwrap();
        assert!(find(&files, &missing).await.is_none());
    }

    #[tokio::test]
    async fn a_configured_folder_must_be_a_safe_literal_direct_child() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let local = folder(home, "StudioRecords");
        folder(&local, "Archive");
        symlink(&local, home.join("Shortcut")).unwrap();
        for name in [
            "Documents",
            "Desktop",
            "Downloads",
            "Library",
            ".Hidden",
            "Staff",
        ] {
            folder(home, name);
        }
        fs::set_permissions(home.join("Staff"), fs::Permissions::from_mode(0o777)).unwrap();
        for name in [
            "",
            ".",
            "..",
            "Records",
            "Studio Records",
            "StudioRecords/Archive",
            "../StudioRecords",
            "/tmp",
            "Shortcut",
            ".Hidden",
            "Staff",
            "Documents",
            "Desktop",
            "Downloads",
            "Library",
        ] {
            let files = MacFiles::at(home.to_owned())
                .with_search_folder(name.into())
                .await;
            assert!(files.search_roots().is_empty(), "{name}");
        }
    }
}
