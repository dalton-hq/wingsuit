//! What the agent's file tool reads: a folder directly under Home, or one folder inside that,
//! and the plain files in them. Every folder is opened by its exact name, never through a
//! link, and must be the person's own, writable by nobody else and not hidden.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;
use tokio::task::spawn_blocking;

use super::new_text::{TextFailure, bind_exact, component, folder_allowed, open_child};
use super::{GUARDED, LIST_TIMEOUT, NEVER};

/// Entries one listing shows.
pub const MAX_LISTED: usize = 200;
/// The longest file read, in bytes.
pub const MAX_READ: u64 = 64 * 1024;

pub const PROTECTED: &str =
    "that folder needs extra macOS access: use a folder directly under Home, like Work";
pub const NOT_HOME: &str = "name a folder directly under Home, like Work, or one folder in it, then a plain file name: never Desktop, Documents, Downloads, Library, a hidden name, an absolute path or ..";
pub const MISSING: &str =
    "there is no such file or folder there: list the folder for the exact names";
pub const NOT_PLAIN: &str =
    "that is not a plain file: a link, a folder, or a file with more than one name";
pub const TOO_BIG: &str = "that file is over 64 KB, too long to read";
pub const NOT_TEXT: &str = "that file is not plain text";
pub const UNVERIFIED: &str = "the folder could not be checked; try again";
pub const NO_ACCESS: &str = "this file tool cannot read files";

/// A path the agent named, relative to Home: one or two folders, then a file's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomePath {
    pub folders: Vec<String>,
    pub file: Option<String>,
}

impl HomePath {
    /// `name` split at `/`, its last part a file's name when `file`. Every part is a plain
    /// name (letters, digits, spaces, `-` and `_`, never `.`, `..` or empty), the first a
    /// folder the person may share: never a guarded or special one.
    pub fn parse(name: &str, file: bool) -> Result<Self, &'static str> {
        let name = name.trim();
        if name.starts_with(['/', '~']) || name.contains('\\') {
            return Err(NOT_HOME);
        }
        let mut folders: Vec<String> = name.split('/').map(str::to_owned).collect();
        let file = if file { folders.pop() } else { None };
        let first = folders.first().ok_or(NOT_HOME)?;
        if GUARDED.iter().any(|g| g.eq_ignore_ascii_case(first)) {
            return Err(PROTECTED);
        }
        if folders.len() > 2
            || !folder_allowed(first)
            || !folders.iter().all(|f| component(f))
            || file.as_deref().is_some_and(|f| !file_name(f))
        {
            return Err(NOT_HOME);
        }
        Ok(Self { folders, file })
    }

    /// The one folder directly under Home this path is in, when it is no deeper.
    pub fn top(&self) -> Option<&str> {
        match self.folders.as_slice() {
            [one] => Some(one),
            _ => None,
        }
    }
}

impl fmt::Display for HomePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.folders.join("/"))?;
        match &self.file {
            Some(file) => write!(f, "/{file}"),
            None => Ok(()),
        }
    }
}

/// A file's name: a plain stem and a short extension, never one that runs, opens a link or
/// holds a key, and never a name that says it holds a secret.
pub fn file_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ext)| {
        component(stem)
            && (1..=8).contains(&ext.len())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
            && !NEVER.contains(&ext.to_ascii_lowercase().as_str())
    }) && !crate::sources::confidential(name)
}

/// One thing a listing shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub folder: bool,
    pub bytes: u64,
}

/// A folder's plain files and folders, by name, and how many more there were.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Listed>,
    pub more: usize,
}

/// The folders of `path`, each opened by its exact name without following a link.
fn open(home: &std::path::Path, folders: &[String]) -> Result<OwnedFd, &'static str> {
    let failed = |e: TextFailure| match e {
        TextFailure::Missing => MISSING,
        TextFailure::Unverified => UNVERIFIED,
        _ => NOT_HOME,
    };
    let (first, rest) = folders.split_first().ok_or(NOT_HOME)?;
    let mut dir = bind_exact(home, first).map_err(failed)?.dir;
    for name in rest {
        dir = open_child(dir, name.clone()).map_err(failed)?.dir;
    }
    Ok(dir)
}

async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, &'static str> + Send + 'static,
) -> Result<T, &'static str> {
    tokio::time::timeout(LIST_TIMEOUT, spawn_blocking(job))
        .await
        .map_err(|_| UNVERIFIED)?
        .map_err(|_| UNVERIFIED)?
}

/// What is in the folder `path` names: its plain files and folders, never a hidden name, a
/// link, a file that runs or holds a key, or one whose name says it holds a secret.
pub(super) async fn list(home: PathBuf, path: HomePath) -> Result<Listing, &'static str> {
    blocking(move || {
        let dir = open(&home, &path.folders)?;
        let mut entries = Vec::new();
        for entry in fs::Dir::read_from(&dir).map_err(|_| UNVERIFIED)? {
            let entry = entry.map_err(|_| UNVERIFIED)?;
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if name.starts_with('.') || crate::sources::confidential(name) {
                continue;
            }
            let Ok(info) = fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };
            // UF_HIDDEN: hidden in Finder.
            #[cfg(target_os = "macos")]
            if info.st_flags & 0x8000 != 0 {
                continue;
            }
            match FileType::from_raw_mode(info.st_mode) {
                FileType::Directory if component(name) => entries.push(Listed {
                    name: name.to_owned(),
                    folder: true,
                    bytes: 0,
                }),
                FileType::RegularFile if file_name(name) => entries.push(Listed {
                    name: name.to_owned(),
                    folder: false,
                    bytes: u64::try_from(info.st_size).unwrap_or(0),
                }),
                _ => {}
            }
        }
        entries.sort_by_key(|e| e.name.to_lowercase());
        let more = entries.len().saturating_sub(MAX_LISTED);
        entries.truncate(MAX_LISTED);
        Ok(Listing { entries, more })
    })
    .await
}

/// The words of the file `path` names: a regular file with one name, at most [`MAX_READ`]
/// bytes of UTF-8 with no NUL.
pub(super) async fn read_text(home: PathBuf, path: HomePath) -> Result<String, &'static str> {
    let name = path.file.clone().ok_or(NOT_HOME)?;
    blocking(move || {
        let dir = open(&home, &path.folders)?;
        // Non-blocking: a pipe with this name never holds the tool up.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let fd = fs::openat(&dir, &name, flags, Mode::empty()).map_err(|e| match e {
            Errno::NOENT => MISSING,
            _ => NOT_PLAIN,
        })?;
        let info = fs::fstat(&fd).map_err(|_| UNVERIFIED)?;
        if FileType::from_raw_mode(info.st_mode) != FileType::RegularFile || info.st_nlink != 1 {
            return Err(NOT_PLAIN);
        }
        if u64::try_from(info.st_size).map_or(true, |size| size > MAX_READ) {
            return Err(TOO_BIG);
        }
        let mut bytes = Vec::new();
        File::from(fd)
            .take(MAX_READ + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| UNVERIFIED)?;
        if bytes.len() as u64 > MAX_READ {
            return Err(TOO_BIG);
        }
        let text = String::from_utf8(bytes).map_err(|_| NOT_TEXT)?;
        if text.contains('\0') {
            return Err(NOT_TEXT);
        }
        Ok(text)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_path_is_one_or_two_plain_folders_then_a_plain_file() {
        let ok = HomePath::parse("Work/Q4 invoices/plan-1.txt", true).unwrap();
        assert_eq!(ok.folders, ["Work", "Q4 invoices"]);
        assert_eq!(ok.file.as_deref(), Some("plan-1.txt"));
        assert_eq!(ok.to_string(), "Work/Q4 invoices/plan-1.txt");
        assert_eq!(HomePath::parse("Work", false).unwrap().top(), Some("Work"));
        for bad in [
            "", "/Work", "~/Work", "..", "Work/..", "Work//x", ".ssh", "Library", "Movies",
            "Work\\x", "a/b/c",
        ] {
            assert!(HomePath::parse(bad, false).is_err(), "{bad}");
        }
        for bad in [
            "plan.txt",
            "Work/plan",
            "Work/run.command",
            "Work/key.pem",
            "Work/.env",
            "Work/passwords.txt",
            "Work/a/b/plan.txt",
            "Documents/plan.txt",
        ] {
            assert!(HomePath::parse(bad, true).is_err(), "{bad}");
        }
        assert_eq!(HomePath::parse("Downloads", false), Err(PROTECTED));
    }
}
