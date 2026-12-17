//! Create one reviewed UTF-8 file in an explicitly named home subfolder.

use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags, Stat};
use rustix::io::Errno;
use tokio::task::spawn_blocking;

use super::{FolderMatches, GUARDED, LIST_TIMEOUT, LookupError, SECRET_WORDS, squash};
use TextFailure::*;

#[cfg(target_os = "macos")]
#[path = "image_export.rs"]
pub mod image_export;

/// These messages can be shown directly. Never pass on an OS path or file contents.
#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
pub enum TextFailure {
    #[error(
        "That folder needs extra macOS access. Choose another folder directly under Home, like Work."
    )]
    Protected,
    #[error("Stopped before saving the new file.")]
    Interrupted,
    #[error("That name is already in use. Choose another filename.")]
    Conflict,
    #[error("Choose one regular home folder and a plain .txt filename.")]
    Invalid,
    #[error("I couldn't find that folder under your home folder.")]
    Missing,
    #[error("I couldn't verify the destination. Check the folder before trying again.")]
    Unverified,
}

/// Pin both directories across the review. A new item with the same path cannot
/// reuse the inode of a directory while its open descriptor is retained.
pub(super) struct Bound {
    root: OwnedFd,
    pub(super) dir: OwnedFd,
    pub(super) folder: String,
}

/// One unused destination, bound to the same user-owned home and folder
/// through the review. Dropping it has no side effects.
pub struct PreparedText {
    home: PathBuf,
    requested: String,
    name: String,
    bound: Bound,
}

/// Retain the open file across the reveal preview, so a replacement can't
/// reuse its identity even if its name and bytes are identical.
pub(crate) struct SavedText {
    target: PreparedText,
    file: File,
    contents: String,
}

impl SavedText {
    pub(crate) async fn revalidate(self) -> Option<Self> {
        let check = spawn_blocking(move || {
            self.target.recheck().ok()?;
            let mut bytes = vec![0; self.contents.len()];
            self.file.read_exact_at(&mut bytes, 0).ok()?;
            (bytes == self.contents.as_bytes()
                && self
                    .target
                    .matches(&self.file, &self.target.name, bytes.len()))
            .then_some(self)
        });
        tokio::time::timeout(LIST_TIMEOUT, check).await.ok()?.ok()?
    }
}

impl std::fmt::Debug for PreparedText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedText").finish_non_exhaustive()
    }
}

pub(super) fn component(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.starts_with(char::is_alphanumeric)
        && s.ends_with(char::is_alphanumeric)
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        && !crate::sources::confidential(s)
        && !s
            .split(['-', '_', ' '])
            .any(|w| SECRET_WORDS.contains(&w.to_lowercase().as_str()))
}

pub(super) fn folder_allowed(s: &str) -> bool {
    const SPECIAL: &[&str] = &[
        "library",
        "system",
        "applications",
        "public",
        "shared",
        "icloud",
        "iclouddrive",
        "movies",
        "music",
        "pictures",
        "users",
        "trash",
    ];
    if !component(s) {
        return false;
    }
    let key = squash(s);
    !GUARDED.iter().any(|name| name.eq_ignore_ascii_case(&key)) && !SPECIAL.contains(&key.as_str())
}

pub(super) fn same(a: &Stat, b: &Stat) -> bool {
    a.st_dev == b.st_dev && a.st_ino == b.st_ino
}

#[cfg(target_os = "macos")]
pub(super) fn visible_folder(dir: &OwnedFd, info: &Stat) -> bool {
    // UF_HIDDEN, then Finder's kHasBundle and kIsInvisible, including folders
    // without an extension. No file in the folder is opened to check this.
    if info.st_flags & 0x8000 != 0 {
        return false;
    }
    let mut finder = [0u8; 32];
    match fs::fgetxattr(dir, "com.apple.FinderInfo", &mut finder[..]) {
        Ok(32) => u16::from_be_bytes([finder[8], finder[9]]) & 0x6000 == 0,
        Err(Errno::NOATTR) => true,
        _ => false,
    }
}

fn open_home(home: &Path) -> Result<OwnedFd, TextFailure> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let root = fs::open(home, flags, Mode::empty()).map_err(|_| Unverified)?;
    let root_info = fs::fstat(&root).map_err(|_| Unverified)?;
    if root_info.st_uid != rustix::process::geteuid().as_raw() || root_info.st_mode & 0o022 != 0 {
        return Err(Invalid);
    }
    Ok(root)
}

/// A configured folder is a literal directory name. Never resolve it as a
/// spoken abbreviation or enumerate the other entries in Home.
pub(super) fn bind_exact(home: &Path, name: &str) -> Result<Bound, TextFailure> {
    if !home.is_absolute() || home.file_name().is_none() || !folder_allowed(name) {
        return Err(Invalid);
    }
    open_child(open_home(home)?, name.to_owned())
}

pub(super) fn bind(home: &Path, requested: &str) -> Result<Bound, TextFailure> {
    let root = open_home(home)?;
    let mut candidates = FolderMatches::new(requested);
    for entry in fs::Dir::read_from(&root).map_err(|_| Unverified)? {
        let entry = entry.map_err(|_| Unverified)?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        candidates.consider(name, || name.to_owned());
    }
    let folder = candidates.unique().map_err(|e| match e {
        LookupError::Missing => Missing,
        LookupError::Ambiguous | LookupError::NoScope => Invalid,
    })?;
    open_child(root, folder)
}

fn open_child(root: OwnedFd, folder: String) -> Result<Bound, TextFailure> {
    if !folder_allowed(&folder) {
        return Err(Invalid);
    }
    let root_info = fs::fstat(&root).map_err(|_| Unverified)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = fs::openat(&root, &folder, flags, Mode::empty()).map_err(|_| Invalid)?;
    let info = fs::fstat(&dir).map_err(|_| Unverified)?;
    if info.st_uid != root_info.st_uid
        || info.st_dev != root_info.st_dev
        || info.st_mode & 0o022 != 0
    {
        return Err(Invalid);
    }
    #[cfg(target_os = "macos")]
    if !visible_folder(&dir, &info) {
        return Err(Invalid);
    }
    Ok(Bound { root, dir, folder })
}

impl Bound {
    pub(super) fn unchanged(&self, other: &Self) -> bool {
        self.folder == other.folder
            && [(&self.root, &other.root), (&self.dir, &other.dir)]
                .into_iter()
                .all(
                    |(a, b)| matches!((fs::fstat(a), fs::fstat(b)), (Ok(a), Ok(b)) if same(&a, &b)),
                )
    }
}

pub(super) fn available(dir: &OwnedFd, name: &str) -> Result<(), TextFailure> {
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => Ok(()),
        Ok(_) => Err(Conflict),
        Err(_) => Err(Unverified),
    }
}

pub(super) async fn prepare(
    home: PathBuf,
    folder: &str,
    name: &str,
) -> Result<PreparedText, TextFailure> {
    if GUARDED.iter().any(|dir| dir.eq_ignore_ascii_case(folder)) {
        return Err(Protected);
    }
    if !home.is_absolute()
        || home.file_name().is_none()
        || !folder_allowed(folder)
        || !name
            .rsplit_once('.')
            .is_some_and(|(stem, ext)| component(stem) && ext.eq_ignore_ascii_case("txt"))
    {
        return Err(Invalid);
    }
    let (requested, name) = (folder.to_owned(), name.to_owned());
    let check = spawn_blocking(move || {
        let bound = bind(&home, &requested)?;
        available(&bound.dir, &name)?;
        Ok(PreparedText {
            home,
            requested,
            name,
            bound,
        })
    });
    tokio::time::timeout(LIST_TIMEOUT, check)
        .await
        .map_err(|_| Unverified)?
        .map_err(|_| Unverified)?
}

impl PreparedText {
    pub fn display_name(&self) -> &str {
        &self.name
    }

    pub fn folder(&self) -> &str {
        &self.bound.folder
    }

    #[cfg(test)]
    async fn create(self, content: &str) -> Result<(), TextFailure> {
        self.create_guarded(content, || true).await.map(drop)
    }

    /// A queued blocking job can outlive the countdown. Poll the original
    /// review's authority on that worker, right up to atomic publication.
    /// After publication always finish read-back, even if the user stops.
    pub(crate) async fn create_guarded(
        self,
        content: &str,
        allowed: impl Fn() -> bool + Send + 'static,
    ) -> Result<SavedText, TextFailure> {
        if content.len() > 16 * 1024
            || content
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(Invalid);
        }
        let contents = content.to_owned();
        spawn_blocking(move || {
            let file = self.commit(contents.as_bytes(), allowed)?;
            Ok(SavedText {
                target: self,
                file,
                contents,
            })
        })
        .await
        .map_err(|_| Unverified)?
    }

    fn recheck(&self) -> Result<(), TextFailure> {
        let current = bind(&self.home, &self.requested).map_err(|_| Unverified)?;
        self.bound
            .unchanged(&current)
            .then_some(())
            .ok_or(Unverified)
    }

    fn identifies(&self, file: &File, name: &str) -> Option<Stat> {
        let actual = fs::fstat(file).ok()?;
        let named = fs::statat(&self.bound.dir, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        same(&actual, &named).then_some(actual)
    }

    fn matches(&self, file: &File, name: &str, len: usize) -> bool {
        self.identifies(file, name).is_some_and(|f| {
            f.st_mode & 0o7777 == 0o600
                && f.st_uid == rustix::process::geteuid().as_raw()
                && f.st_nlink == 1
                && f.st_size == len as i64
        })
    }

    fn commit(&self, content: &[u8], allowed: impl Fn() -> bool) -> Result<File, TextFailure> {
        if !allowed() {
            return Err(Interrupted);
        }
        self.recheck()?;
        let dir = &self.bound.dir;
        available(dir, &self.name)?;
        let tmp = format!(".wingsuit-{:016x}.tmp", RandomState::new().hash_one(()));
        let flags =
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW;
        let mode = Mode::RUSR | Mode::WUSR;
        if !allowed() {
            return Err(Interrupted);
        }
        let mut file = File::from(fs::openat(dir, &tmp, flags, mode).map_err(|_| Unverified)?);
        let result = (|| {
            file.write_all(content)
                .and_then(|_| file.sync_all())
                .map_err(|_| Unverified)?;
            self.recheck()?;
            let valid = |name: &str| self.matches(&file, name, content.len());
            if !valid(&tmp) {
                return Err(Unverified);
            }
            if !allowed() {
                return Err(Interrupted);
            }
            // The kernel arbitrates concurrent saves. No replacement fallback.
            fs::renameat_with(dir, &tmp, dir, &self.name, RenameFlags::NOREPLACE).map_err(|e| {
                if e == Errno::EXIST {
                    Conflict
                } else {
                    Unverified
                }
            })?;
            let mut readback = vec![0; content.len()];
            file.read_exact_at(&mut readback, 0)
                .map_err(|_| Unverified)?;
            self.recheck()?;
            if !valid(&self.name) || readback != content {
                return Err(Unverified);
            }
            Ok(())
        })();
        if result.is_err() && self.identifies(&file, &tmp).is_some() {
            let _ = fs::unlinkat(dir, &tmp, AtFlags::empty());
        }
        result.map(|()| file)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::super::{Files, MacFiles, TextFailure::*};

    fn home() -> (tempfile::TempDir, MacFiles) {
        let dir = tempfile::tempdir().unwrap();
        let files = MacFiles::at(dir.path().to_owned());
        (dir, files)
    }

    #[tokio::test]
    async fn a_short_destination_must_remain_unique_through_review() {
        let (root, files) = home();
        let north = root.path().join("NorthReports");
        let south = root.path().join("South-Reports");
        fs::create_dir(&north).unwrap();
        let pending = files.prepare_text("reports", "note.txt").await.unwrap();
        assert_eq!(pending.folder(), "NorthReports");
        fs::create_dir(&south).unwrap();
        assert_eq!(
            files.prepare_text("reports", "note.txt").await.unwrap_err(),
            Invalid
        );
        assert_eq!(pending.create("draft").await, Err(Unverified));
        assert!(files.home_folder("reports").await.is_none());

        let exact = root.path().join("Reports");
        fs::create_dir(&exact).unwrap();
        let pending = files.prepare_text("reports", "note.txt").await.unwrap();
        assert_eq!(pending.folder(), "Reports");
        pending.create("final").await.unwrap();
        assert_eq!(fs::read_to_string(exact.join("note.txt")).unwrap(), "final");
        for dir in [north, south] {
            assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        }
    }

    #[tokio::test]
    async fn an_exact_symlink_cannot_redirect_a_short_name() {
        let (root, files) = home();
        let folder = root.path().join("RegionalLogs");
        fs::create_dir(&folder).unwrap();
        symlink(&folder, root.path().join("Logs")).unwrap();
        assert_eq!(
            files.prepare_text("logs", "note.txt").await.unwrap_err(),
            Invalid
        );
        assert!(files.home_folder("logs").await.is_none());
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn stopping_during_staging_removes_the_temporary_file_and_never_publishes() {
        let (root, files) = home();
        let folder = root.path().join("Work");
        fs::create_dir(&folder).unwrap();
        let p = files.prepare_text("Work", "Draft.txt").await.unwrap();
        let watch = folder.clone();
        // Withdraw permission as soon as staging becomes visible in the directory.
        let result = p
            .create_guarded("draft", move || {
                fs::read_dir(&watch).unwrap().next().is_none()
            })
            .await;
        assert!(matches!(result, Err(Interrupted)));
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn review_is_read_only_then_one_private_file_is_published_verbatim() {
        let (root, files) = home();
        let work = root.path().join("Work Stuff");
        fs::create_dir(&work).unwrap();
        let p = files
            .prepare_text("work stuff", "Split 1.txt")
            .await
            .unwrap();
        assert_eq!(p.folder(), "Work Stuff");
        assert_eq!(p.display_name(), "Split 1.txt");
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
        let amount = "€12.35\n";
        p.create(amount).await.unwrap();
        let created = work.join("Split 1.txt");
        assert_eq!(fs::read_to_string(&created).unwrap(), amount);
        assert_eq!(
            fs::metadata(&created).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read_dir(&work).unwrap().count(), 1);
        assert_eq!(
            files
                .prepare_text("work stuff", "Split 1.txt")
                .await
                .unwrap_err(),
            Conflict
        );
    }

    #[tokio::test]
    async fn protected_standard_folders_explain_why_the_save_stopped() {
        let (_root, files) = home();
        for folder in ["Desktop", "documents", "Downloads"] {
            let message = files
                .prepare_text(folder, "report.txt")
                .await
                .unwrap_err()
                .to_string();
            assert!(
                message.contains("access") && message.contains("folder"),
                "{message}"
            );
        }
    }

    #[tokio::test]
    async fn no_fallback_for_missing_ambiguous_hidden_guarded_or_package_folders() {
        let (root, files) = home();
        let at = root.path();
        for folder in [
            "Desktop",
            "Documents",
            "Downloads",
            "Library",
            "Applications",
            "Public",
            ".private",
            "Notes.app",
            "Data.bundle",
            "System",
            "Secrets",
        ] {
            fs::create_dir(at.join(folder)).unwrap();
            assert_eq!(
                files.prepare_text(folder, "split.txt").await.unwrap_err(),
                if ["Desktop", "Documents", "Downloads"].contains(&folder) {
                    Protected
                } else {
                    Invalid
                },
                "{folder}"
            );
        }
        fs::create_dir(at.join("Other")).unwrap();
        fs::create_dir(at.join("Other/Work")).unwrap();
        assert_eq!(
            files.prepare_text("work", "split.txt").await.unwrap_err(),
            Missing
        );
        fs::create_dir(at.join("Work")).unwrap();
        for folder in [
            "",
            ".",
            "..",
            " work",
            "work/",
            "work\\",
            "Work\n",
            "~/Work",
            "Other/Work",
            "../Work",
        ] {
            assert_eq!(
                files.prepare_text(folder, "split.txt").await.unwrap_err(),
                Invalid,
                "{folder}"
            );
        }
        fs::create_dir(at.join("Wo-rk")).unwrap();
        assert_eq!(
            files.prepare_text("work", "split.txt").await.unwrap_err(),
            Invalid
        );
    }

    #[tokio::test]
    async fn tests_alias_is_checked_again_after_the_review() {
        let (root, files) = home();
        let tests = root.path().join("WingsuitTests");
        fs::create_dir(&tests).unwrap();
        let p = files.prepare_text("tests", "split.txt").await.unwrap();
        assert_eq!(p.folder(), "WingsuitTests");
        fs::create_dir(root.path().join("Tests")).unwrap();
        assert!(p.create("15").await.is_err());
        assert_eq!(fs::read_dir(&tests).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn directory_permissions_and_home_identity_are_part_of_the_review() {
        let (root, _) = home();
        let at = root.path().join("home");
        fs::create_dir_all(at.join("Work")).unwrap();
        let files = MacFiles::at(at.clone());
        let a = files.prepare_text("work", "split.txt").await.unwrap();
        let b = files.prepare_text("work", "split.txt").await.unwrap();
        assert!(!format!("{a:?}").contains("split"));
        fs::set_permissions(&at, fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(a.create("7").await, Err(Unverified));
        fs::set_permissions(&at, fs::Permissions::from_mode(0o700)).unwrap();
        let old = root.path().join("old");
        fs::rename(&at, &old).unwrap();
        fs::create_dir(&at).unwrap();
        fs::rename(old.join("Work"), at.join("Work")).unwrap();
        assert_eq!(b.create("8").await, Err(Unverified));
        assert_eq!(fs::read_dir(at.join("Work")).unwrap().count(), 0);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn finder_packages_and_hidden_directories_without_dots_are_refused() {
        let (root, files) = home();
        let work = root.path().join("Work");
        fs::create_dir(&work).unwrap();
        let dir = fs::File::open(work).unwrap();
        for flags in [0x20, 0x40] {
            let mut info = [0; 32];
            info[8] = flags;
            rustix::fs::fsetxattr(
                &dir,
                "com.apple.FinderInfo",
                &info,
                rustix::fs::XattrFlags::empty(),
            )
            .unwrap();
            assert_eq!(
                files.prepare_text("work", "split.txt").await.unwrap_err(),
                Invalid
            );
        }
    }

    #[tokio::test]
    async fn only_short_plain_text_and_unambiguous_names() {
        let (root, files) = home();
        let work = root.path().join("Work");
        fs::create_dir(&work).unwrap();
        for name in [
            "",
            ".txt",
            "tax",
            ".name.txt",
            "../a.txt",
            "x/y.txt",
            "a\\b.txt",
            "a:b.txt",
            "x.txt ",
            "x.pdf",
            "sh.command.txt",
            "api-keys.txt",
            "-n.txt",
            "x\0.txt",
            "a\u{202e}txt.txt",
        ] {
            assert_eq!(
                files.prepare_text("work", name).await.unwrap_err(),
                Invalid,
                "{name}"
            );
        }
        for text in ["x\0y", &"x".repeat(16_385), &"é".repeat(8193)] {
            let p = files.prepare_text("work", "number.txt").await.unwrap();
            assert_eq!(p.create(text).await, Err(Invalid));
        }
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
        let p = files.prepare_text("work", "number.txt").await.unwrap();
        p.create(&"é".repeat(8192)).await.unwrap();
        assert_eq!(fs::metadata(work.join("number.txt")).unwrap().len(), 16_384);
    }

    #[tokio::test]
    async fn symlinks_and_replaced_directories_cannot_redirect_a_write() {
        let (root, files) = home();
        let at = root.path();
        let work = at.join("Work");
        let other = at.join("Other");
        fs::create_dir(&other).unwrap();
        symlink(&other, &work).unwrap();
        assert!(files.prepare_text("work", "split.txt").await.is_err());
        fs::remove_file(&work).unwrap();
        fs::create_dir(&work).unwrap();
        let a = files.prepare_text("work", "split.txt").await.unwrap();
        let b = files.prepare_text("work", "split.txt").await.unwrap();
        fs::rename(&work, at.join("Old")).unwrap();
        symlink(&other, &work).unwrap();
        assert!(a.create("7").await.is_err());
        fs::remove_file(&work).unwrap();
        fs::create_dir(&work).unwrap();
        assert_eq!(b.create("8").await, Err(Unverified));
        for folder in [work, at.join("Old"), other] {
            assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
        }
    }

    #[tokio::test]
    async fn a_racing_creator_or_dangling_link_always_wins() {
        let (root, files) = home();
        let work = root.path().join("Work");
        fs::create_dir(&work).unwrap();
        let name = work.join("split.txt");
        let a = files.prepare_text("work", "split.txt").await.unwrap();
        let b = files.prepare_text("work", "split.txt").await.unwrap();
        let (a, b) = tokio::join!(a.create("12"), b.create("13"));
        let text = fs::read_to_string(&name).unwrap();
        assert!(matches!(
            (a, b, text.as_str()),
            (Ok(()), Err(Conflict), "12") | (Err(Conflict), Ok(()), "13")
        ));
        fs::remove_file(&name).unwrap();
        let p = files.prepare_text("work", "split.txt").await.unwrap();
        let target = root.path().join("elsewhere");
        symlink(&target, &name).unwrap();
        assert_eq!(p.create("9").await, Err(Conflict));
        assert!(!target.exists());
        assert!(name.is_symlink());
        assert_eq!(fs::read_dir(work).unwrap().count(), 1);
    }
}
