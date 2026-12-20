//! Stage reviewed, original-name copies in a private sibling directory.
//! The planner sees only eligible filenames. Only selected contents are read.

use rustix::{
    fs::{self, AtFlags, FileType, Mode, OFlags, RenameFlags, Stat},
    io::Errno,
};
use std::{
    collections::HashSet,
    fs::File,
    hash::{BuildHasher, RandomState},
    io::Write,
    os::{fd::OwnedFd, unix::fs::FileExt},
    path::{Path, PathBuf},
};
use tokio::task::spawn_blocking;
use tokio_util::sync::CancellationToken;

use super::{
    GUARDED, LIST_TIMEOUT,
    TextFailure::{self, *},
    new_text::{Bound, available, bind_exact, component, folder_allowed, same},
};

const MAX_FILES: usize = 64;
const MAX_BYTES: i64 = 256 * 1024;
type Checked<T> = Result<T, TextFailure>;

/// Keep the source directory, its exact directory entry and all eligible
/// files open over planning and review, without retaining any file contents.
pub struct PreparedSubset {
    home: PathBuf,
    requested: String,
    parent: Bound,
    source_path: PathBuf,
    destination_path: PathBuf,
    dir: OwnedFd,
    names: Vec<String>,
    originals: Vec<Original>,
}

struct Original {
    file: File,
    stat: Stat,
}

/// Before publication this owns the private staging directory. Afterwards
/// its descriptors pin the reviewed directory and files through the reveal.
pub struct SavedSubset {
    prepared: PreparedSubset,
    dir: OwnedFd,
    name: String,
    copies: Vec<(usize, File)>,
    published: bool,
}

fn stat(dir: &OwnedFd, name: &str) -> Checked<Stat> {
    fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| Unverified)
}

fn directory(parent: &OwnedFd, name: &str) -> Checked<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = fs::openat(parent, name, flags, Mode::empty()).map_err(|_| Unverified)?;
    let info = fs::fstat(&dir).map_err(|_| Unverified)?;
    let parent_info = fs::fstat(parent).map_err(|_| Unverified)?;
    if info.st_uid != parent_info.st_uid
        || info.st_dev != parent_info.st_dev
        || info.st_mode & 0o022 != 0
        || !same(&info, &stat(parent, name)?)
    {
        return Err(Unverified);
    }
    #[cfg(target_os = "macos")]
    if !super::new_text::visible_folder(&dir, &info) {
        return Err(Invalid);
    }
    Ok(dir)
}

fn plain(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(stem, ext)| component(stem) && ext.eq_ignore_ascii_case("txt"))
}

// Do not recurse, traverse a hidden directory or expose non-text filenames.
// A partially readable list is not sufficient to select a reviewed subset.
fn listing(dir: &OwnedFd, source: bool) -> Checked<Vec<String>> {
    let mut names = Vec::new();
    let mut unique = HashSet::new();
    for (i, entry) in fs::Dir::read_from(dir).map_err(|_| Unverified)?.enumerate() {
        if i >= 1024 {
            return Err(Invalid);
        }
        let entry = entry.map_err(|_| Unverified)?;
        let name = entry.file_name().to_str().map_err(|_| Invalid)?;
        if matches!(name, "." | "..") || source && !plain(name) {
            continue;
        }
        if !plain(name) || names.len() >= MAX_FILES || !unique.insert(name.to_lowercase()) {
            return Err(Invalid);
        }
        names.push(name.to_owned());
    }
    names.sort();
    Ok(names)
}

fn regular(s: &Stat) -> bool {
    FileType::from_raw_mode(s.st_mode) == FileType::RegularFile
        && s.st_uid == rustix::process::geteuid().as_raw()
        && s.st_nlink == 1
        && s.st_mode & 0o7133 == 0
        && (0..=MAX_BYTES).contains(&s.st_size)
}

fn unchanged(a: &Stat, b: &Stat) -> bool {
    same(a, b)
        && regular(b)
        && a.st_size == b.st_size
        && a.st_ctime == b.st_ctime
        && a.st_ctime_nsec == b.st_ctime_nsec
        && a.st_mtime == b.st_mtime
        && a.st_mtime_nsec == b.st_mtime_nsec
}

fn bytes(file: &File, size: i64) -> Checked<Vec<u8>> {
    let mut buf = vec![0; size as usize];
    file.read_exact_at(&mut buf, 0).map_err(|_| Unverified)?;
    Ok(buf)
}

impl Original {
    fn pin(dir: &OwnedFd, name: &str) -> Checked<Self> {
        let info = stat(dir, name)?;
        if !regular(&info) || info.st_dev != fs::fstat(dir).map_err(|_| Unverified)?.st_dev {
            return Err(Invalid);
        }
        // Never materialize a cloud placeholder or copy a hidden Finder alias.
        #[cfg(target_os = "macos")]
        if info.st_flags & 0x40008000 != 0 {
            return Err(Invalid);
        }
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let file = File::from(fs::openat(dir, name, flags, Mode::empty()).map_err(|_| Unverified)?);
        #[cfg(target_os = "macos")]
        {
            let mut data = [0; 32];
            match fs::fgetxattr(&file, "com.apple.FinderInfo", &mut data[..]) {
                Ok(32) if u16::from_be_bytes([data[8], data[9]]) & 0xe000 == 0 => (),
                Err(Errno::NOATTR) => (),
                _ => return Err(Invalid),
            }
        }
        let original = Self { file, stat: info };
        original.check(dir, name)?;
        Ok(original)
    }
    fn check(&self, dir: &OwnedFd, name: &str) -> Checked<()> {
        let now = fs::fstat(&self.file).map_err(|_| Unverified)?;
        if !unchanged(&self.stat, &now) || !unchanged(&self.stat, &stat(dir, name)?) {
            return Err(Unverified);
        }
        Ok(())
    }
}

pub(super) async fn prepare(
    home: PathBuf,
    parent: &str,
    source: &str,
    destination: &str,
) -> Checked<PreparedSubset> {
    if GUARDED.iter().any(|n| n.eq_ignore_ascii_case(parent)) {
        return Err(Protected);
    }
    if !home.is_absolute()
        || home.file_name().is_none()
        || ![parent, source, destination]
            .iter()
            .all(|s| folder_allowed(s))
        || source.to_lowercase() == destination.to_lowercase()
    {
        return Err(Invalid);
    }
    let (requested, source, destination) =
        (parent.to_owned(), source.to_owned(), destination.to_owned());
    let task = spawn_blocking(move || {
        let parent = bind_exact(&home, &requested)?;
        available(&parent.dir, &destination)?;
        let dir = directory(&parent.dir, &source)?;
        let names = listing(&dir, true)?;
        if names.is_empty() {
            return Err(Missing);
        }
        let originals = names
            .iter()
            .map(|name| Original::pin(&dir, name))
            .collect::<Checked<_>>()?;
        let base = home.join(&parent.folder);
        let job = PreparedSubset {
            home,
            requested,
            parent,
            dir,
            names,
            originals,
            source_path: base.join(source),
            destination_path: base.join(destination),
        };
        job.recheck()?;
        Ok(job)
    });
    tokio::time::timeout(LIST_TIMEOUT, task)
        .await
        .map_err(|_| Unverified)?
        .map_err(|_| Unverified)?
}

impl PreparedSubset {
    pub fn source_path(&self) -> &Path {
        &self.source_path
    }
    pub fn destination_path(&self) -> &Path {
        &self.destination_path
    }
    pub fn inventory(&self) -> &[String] {
        &self.names
    }

    fn recheck(&self) -> Checked<()> {
        let parent = bind_exact(&self.home, &self.requested).map_err(|_| Unverified)?;
        if !self.parent.unchanged(&parent) {
            return Err(Unverified);
        }
        let name = self
            .source_path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(Invalid)?;
        let dir = directory(&parent.dir, name)?;
        if !same(
            &fs::fstat(&dir).map_err(|_| Unverified)?,
            &fs::fstat(&self.dir).map_err(|_| Unverified)?,
        ) || listing(&dir, true)? != self.names
        {
            return Err(Unverified);
        }
        for (file, name) in self.originals.iter().zip(&self.names) {
            file.check(&dir, name)?;
        }
        Ok(())
    }

    /// Select by exact original names only. A model cannot supply a path, a
    /// destination name, substitute file contents or a directory operation.
    pub async fn create_guarded(
        self,
        names: &[String],
        allowed: impl Fn() -> bool + Send + 'static,
    ) -> Checked<SavedSubset> {
        if names.is_empty() || names.len() > self.names.len() {
            return Err(Invalid);
        }
        let mut selected = names
            .iter()
            .map(|name| self.names.binary_search(name).map_err(|_| Invalid))
            .collect::<Checked<Vec<_>>>()?;
        selected.sort_unstable();
        if selected.windows(2).any(|w| w[0] == w[1]) {
            return Err(Invalid);
        }
        // A dropped task must also disarm a queued blocking worker.
        let cancel = CancellationToken::new();
        let _cancel_on_drop = cancel.clone().drop_guard();
        spawn_blocking(move || {
            let active = || {
                if !cancel.is_cancelled() && allowed() && !cancel.is_cancelled() {
                    Ok(())
                } else {
                    Err(Interrupted)
                }
            };
            active()?;
            self.recheck()?;
            let destination = self
                .destination_path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or(Invalid)?
                .to_string();
            available(&self.parent.dir, &destination)?;
            active()?;
            let mut stage = SavedSubset::stage(self)?;
            for i in selected {
                active()?;
                stage.copy(i)?;
            }
            active()?;
            let verified = stage.check()?;
            active()?;
            // The authority check can block. Re-bind both directories and
            // their checked files after it, without repeating the byte reads.
            stage.before_publish(&verified)?;
            if cancel.is_cancelled() {
                return Err(Interrupted);
            }
            // No replace fallback, even if a concurrent application publishes
            // an empty directory in the interval after the last check.
            let parent = &stage.prepared.parent.dir;
            fs::renameat_with(
                parent,
                &stage.name,
                parent,
                &destination,
                RenameFlags::NOREPLACE,
            )
            .map_err(|e| {
                if e == Errno::EXIST {
                    Conflict
                } else {
                    Unverified
                }
            })?;
            stage.published = true;
            stage.name = destination;
            stage.check()?;
            Ok(stage)
        })
        .await
        .map_err(|_| Unverified)?
    }
}

impl SavedSubset {
    pub fn destination_path(&self) -> &Path {
        self.prepared.destination_path()
    }

    pub async fn revalidate(self) -> Option<Self> {
        let check = spawn_blocking(move || {
            self.check().ok()?;
            Some(self)
        });
        tokio::time::timeout(LIST_TIMEOUT, check).await.ok()?.ok()?
    }

    fn stage(prepared: PreparedSubset) -> Checked<Self> {
        let parent = &prepared.parent.dir;
        let name = format!(".wingsuit-{:016x}.tmp", RandomState::new().hash_one(()));
        fs::mkdirat(parent, &name, Mode::RUSR | Mode::WUSR | Mode::XUSR).map_err(|_| Unverified)?;
        let initial = stat(parent, &name)?;
        let dir = match directory(parent, &name) {
            Ok(dir) => dir,
            Err(e) => {
                if stat(parent, &name).is_ok_and(|s| same(&initial, &s)) {
                    let _ = fs::unlinkat(parent, &name, AtFlags::REMOVEDIR);
                }
                return Err(e);
            }
        };
        if !same(&initial, &fs::fstat(&dir).map_err(|_| Unverified)?) {
            return Err(Unverified);
        }
        let stage = Self {
            prepared,
            dir,
            name,
            copies: vec![],
            published: false,
        };
        stage.check_directory()?;
        Ok(stage)
    }

    fn check_directory(&self) -> Checked<()> {
        let info = fs::fstat(&self.dir).map_err(|_| Unverified)?;
        if !same(&info, &stat(&self.prepared.parent.dir, &self.name)?)
            || info.st_mode & 0o7777 != 0o700
            || info.st_uid != rustix::process::geteuid().as_raw()
        {
            return Err(Unverified);
        }
        Ok(())
    }

    fn copy(&mut self, i: usize) -> Checked<()> {
        let name = &self.prepared.names[i];
        let original = &self.prepared.originals[i];
        original.check(&self.prepared.dir, name)?;
        let data = bytes(&original.file, original.stat.st_size)?;
        original.check(&self.prepared.dir, name)?;
        let text = std::str::from_utf8(&data).map_err(|_| Invalid)?;
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\t' | '\n'))
            || crate::sources::confidential(text)
        {
            return Err(Invalid);
        }
        self.check_directory()?;
        let flags =
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let file = File::from(
            fs::openat(&self.dir, name, flags, Mode::RUSR | Mode::WUSR).map_err(|_| Unverified)?,
        );
        self.copies.push((i, file));
        let file = &mut self.copies.last_mut().unwrap().1;
        file.write_all(&data)
            .and_then(|_| file.sync_all())
            .map_err(|_| Unverified)?;
        Ok(())
    }

    fn check(&self) -> Checked<Vec<Stat>> {
        self.prepared.recheck()?;
        self.check_directory()?;
        let names = listing(&self.dir, false)?;
        if names.len() != self.copies.len() {
            return Err(Unverified);
        }
        let mut verified = Vec::with_capacity(names.len());
        for (name, (i, copy)) in names.iter().zip(&self.copies) {
            let original = &self.prepared.originals[*i];
            let info = fs::fstat(copy).map_err(|_| Unverified)?;
            if name != &self.prepared.names[*i]
                || !regular(&info)
                || info.st_mode & 0o7777 != 0o600
                || !same(&info, &stat(&self.dir, name)?)
                || same(&original.stat, &info)
                || info.st_size != original.stat.st_size
                || bytes(copy, info.st_size)? != bytes(&original.file, info.st_size)?
                || !unchanged(&info, &stat(&self.dir, name)?)
            {
                return Err(Unverified);
            }
            original.check(&self.prepared.dir, name)?;
            verified.push(info);
        }
        self.check_directory()?;
        Ok(verified)
    }

    fn before_publish(&self, verified: &[Stat]) -> Checked<()> {
        self.prepared.recheck()?;
        let names = listing(&self.dir, false)?;
        if names.len() != self.copies.len() || names.len() != verified.len() {
            return Err(Unverified);
        }
        for ((name, (i, _)), checked) in names.iter().zip(&self.copies).zip(verified) {
            let current = stat(&self.dir, name)?;
            if name != &self.prepared.names[*i]
                || current.st_mode != checked.st_mode
                || !unchanged(checked, &current)
            {
                return Err(Unverified);
            }
        }
        self.check_directory()
    }
}

impl Drop for SavedSubset {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        // Never traverse a replacement directory or recursively delete user
        // data. Only unlink the exact files created by this operation.
        let parent = &self.prepared.parent.dir;
        let still_ours = || {
            matches!((fs::fstat(&self.dir),stat(parent,&self.name)),
            (Ok(actual),Ok(named)) if same(&actual,&named))
        };
        if !still_ours() {
            return;
        }
        for (i, file) in &self.copies {
            let name = &self.prepared.names[*i];
            if matches!((fs::fstat(file),stat(&self.dir,name)),(Ok(actual),Ok(named)) if same(&actual,&named))
            {
                let _ = fs::unlinkat(&self.dir, name, AtFlags::empty());
            }
        }
        if still_ours() {
            let _ = fs::unlinkat(parent, &self.name, AtFlags::REMOVEDIR);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{Files, MacFiles};
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    fn setup() -> (tempfile::TempDir, MacFiles, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let files = MacFiles::at(root.path().to_owned());
        let dir = root.path().join("Studio");
        let source = dir.join("Originals");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("Gold.txt"), "Jaune\r\n").unwrap();
        fs::write(source.join("Blue mix.TXT"), "Azul • blå\n").unwrap();
        fs::write(source.join("Green.txt"), "Verde\n").unwrap();
        (root, files, dir)
    }

    async fn ready(files: &MacFiles) -> PreparedSubset {
        files
            .prepare_subset("Studio", "Originals", "For print")
            .await
            .unwrap()
    }

    fn pick() -> Vec<String> {
        vec!["Blue mix.TXT".into(), "Gold.txt".into()]
    }

    fn entries(folder: &Path) -> Vec<String> {
        let mut ls = fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        ls.sort();
        ls
    }

    #[tokio::test]
    async fn private_exact_copies_are_published_together_and_reverified_before_reveal() {
        let (_root, files, dir) = setup();
        let source = dir.join("Originals");
        let to = dir.join("For print");
        for hidden in [
            ".DS_Store",
            ".hidden.txt",
            "passwords.txt",
            "artwork.png",
            "print.app.txt",
        ] {
            fs::write(source.join(hidden), "unrelated").unwrap();
        }
        let job = ready(&files).await;
        assert_eq!(job.source_path(), source);
        assert_eq!(job.destination_path(), to);
        assert_eq!(job.inventory(), ["Blue mix.TXT", "Gold.txt", "Green.txt"]);
        assert!(!to.exists());
        let saved = job.create_guarded(&pick(), || true).await.unwrap();
        assert_eq!(saved.destination_path(), to);
        assert_eq!(entries(&to), pick());
        assert_eq!(fs::metadata(&to).unwrap().mode() & 0o777, 0o700);
        for name in pick() {
            let a = source.join(&name);
            let b = to.join(&name);
            assert_eq!(fs::read(&a).unwrap(), fs::read(&b).unwrap());
            assert_ne!(
                fs::metadata(a).unwrap().ino(),
                fs::metadata(&b).unwrap().ino()
            );
            assert_eq!(fs::metadata(b).unwrap().mode() & 0o777, 0o600);
        }
        let saved = saved.revalidate().await.unwrap();
        fs::write(to.join("extra.txt"), "foreign").unwrap();
        assert!(saved.revalidate().await.is_none());
        assert_eq!(entries(&dir), ["For print", "Originals"]);
    }

    #[tokio::test]
    async fn explicit_siblings_only_and_no_overwrites_or_directory_aliases() {
        let (_root, files, dir) = setup();
        symlink("Originals", dir.join("Link")).unwrap();
        symlink("missing", dir.join("Broken")).unwrap();
        fs::create_dir(dir.join("Taken")).unwrap();
        for (parent, source, out) in [
            ("../Studio", "Originals", "Copy"),
            ("Studio", "../Originals", "Copy"),
            ("Studio", "Originals", "../Copy"),
            ("Studio", "Originals", "/tmp"),
            ("Studio", "Originals", "Originals"),
            ("Studio", "Originals", "Taken"),
            ("Studio", "Originals", "Broken"),
            ("Studio", "Originals", "Secrets"),
            ("Studio", "Originals", ".hidden"),
            ("Studio", "Originals", "Notes.app"),
            ("Studio", "Link", "Copy"),
            ("Downloads", "Originals", "Copy"),
        ] {
            assert!(
                files.prepare_subset(parent, source, out).await.is_err(),
                "{parent}/{source}/{out}"
            );
        }
        assert_eq!(entries(&dir), ["Broken", "Link", "Originals", "Taken"]);
    }

    #[tokio::test]
    async fn no_unknown_duplicate_renamed_or_empty_selection() {
        for names in [
            vec![],
            vec!["Gold.txt", "Gold.txt"],
            vec!["Originals/Gold.txt"],
            vec!["gold.txt"],
            vec!["unknown.txt"],
            vec!["Gold.txt", "../Gold.txt"],
            vec!["Gold.txt", "private.key"],
        ] {
            let (_root, files, dir) = setup();
            let names = names.into_iter().map(str::to_owned).collect::<Vec<_>>();
            assert!(
                ready(&files)
                    .await
                    .create_guarded(&names, || true)
                    .await
                    .is_err(),
                "{names:?}"
            );
            assert_eq!(entries(&dir), ["Originals"]);
        }
    }

    #[tokio::test]
    async fn links_unsafe_modes_and_non_text_payloads_cannot_be_copied() {
        for case in [
            "symlink",
            "hardlink",
            "binary",
            "private",
            "invalid utf8",
            "executable",
            "writable",
        ] {
            let (_root, files, dir) = setup();
            let file = dir.join("Originals/Gold.txt");
            match case {
                "symlink" => {
                    fs::remove_file(&file).unwrap();
                    symlink("Green.txt", &file).unwrap();
                }
                "hardlink" => fs::hard_link(&file, dir.join("Originals/Alias.txt")).unwrap(),
                "binary" => fs::write(&file, b"start\0end").unwrap(),
                "private" => fs::write(&file, "password: placeholder").unwrap(),
                "invalid utf8" => fs::write(&file, [0xff]).unwrap(),
                "executable" => {
                    fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap()
                }
                _ => fs::set_permissions(&file, fs::Permissions::from_mode(0o666)).unwrap(),
            }
            if let Ok(job) = files
                .prepare_subset("Studio", "Originals", "For print")
                .await
            {
                assert!(
                    job.create_guarded(&pick(), || true).await.is_err(),
                    "{case}"
                );
            }
            assert_eq!(entries(&dir), ["Originals"]);
        }
    }

    #[tokio::test]
    async fn replacements_and_inventory_changes_during_review_fail_closed() {
        for case in [
            "source",
            "parent",
            "symlink",
            "hardlink",
            "modified",
            "replacement",
            "added",
            "unselected",
        ] {
            let (_root, files, dir) = setup();
            let job = ready(&files).await;
            let source = dir.join("Originals");
            let gold = source.join("Gold.txt");
            match case {
                "source" => {
                    fs::rename(&source, dir.join("Old")).unwrap();
                    fs::create_dir(&source).unwrap();
                }
                "parent" => {
                    fs::rename(&dir, dir.with_file_name("Old")).unwrap();
                    fs::create_dir(&dir).unwrap();
                }
                "symlink" => {
                    fs::remove_file(&gold).unwrap();
                    symlink("Green.txt", &gold).unwrap();
                }
                "hardlink" => fs::hard_link(&gold, source.join("Other.txt")).unwrap(),
                "modified" => fs::write(&gold, "Blue!\r\n").unwrap(),
                "replacement" => {
                    let data = fs::read(&gold).unwrap();
                    fs::remove_file(&gold).unwrap();
                    fs::write(&gold, data).unwrap();
                }
                "added" => fs::write(source.join("New.txt"), "new").unwrap(),
                _ => fs::remove_file(source.join("Green.txt")).unwrap(),
            };
            assert!(
                job.create_guarded(&pick(), || true).await.is_err(),
                "{case}"
            );
            assert!(!dir.join("For print").exists());
            assert!(!dir.with_file_name("Old").join("For print").exists());
        }
    }

    #[tokio::test]
    async fn cancellation_mutation_and_destination_races_remove_only_owned_staging() {
        for case in ["cancel", "modify", "race", "symlink"] {
            let (_root, files, dir) = setup();
            let job = ready(&files).await;
            let watch = dir.clone();
            let mutator = move || {
                let staged = entries(&watch)
                    .into_iter()
                    .find(|s| s.starts_with(".wingsuit-"));
                let Some(staged) = staged else {
                    return true;
                };
                if entries(&watch.join(staged)).is_empty() {
                    return true;
                }
                let target = watch.join("For print");
                match case {
                    "cancel" => return false,
                    "modify" => fs::write(watch.join("Originals/Gold.txt"), "Changed").unwrap(),
                    "race" if !target.exists() => {
                        fs::create_dir(&target).unwrap();
                        fs::write(target.join("theirs"), "theirs").unwrap();
                    }
                    "symlink" if !target.exists() => symlink("Originals", &target).unwrap(),
                    _ => {}
                }
                true
            };
            let result = job.create_guarded(&pick(), mutator).await;
            assert!(result.is_err(), "{case}");
            if case == "cancel" {
                assert!(matches!(result, Err(Interrupted)));
            }
            let target = dir.join("For print");
            match case {
                "race" => assert_eq!(entries(&target), ["theirs"]),
                "symlink" => assert!(target.is_symlink()),
                _ => assert!(!target.exists(), "{case}"),
            }
            assert!(!entries(&dir).iter().any(|s| s.starts_with('.')));
        }
    }

    #[tokio::test]
    async fn dropping_a_job_during_the_final_authority_check_never_commits() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        let (_root, files, dir) = setup();
        let job = ready(&files).await;
        let watch = dir.clone();
        let waiting = Arc::new(tokio::sync::Notify::new());
        let blocked = waiting.clone();
        let entered = AtomicBool::new(false);
        let (resume, release) = mpsc::channel();
        let worker = tokio::spawn(async move {
            job.create_guarded(&pick(), move || {
                // Pause the last check, after read-back of a complete stage.
                let complete = entries(&watch)
                    .into_iter()
                    .any(|n| n.starts_with(".wingsuit-") && entries(&watch.join(n)) == pick());
                if complete && entered.swap(true, Ordering::SeqCst) {
                    blocked.notify_one();
                    release
                        .recv_timeout(std::time::Duration::from_secs(3))
                        .unwrap();
                }
                true
            })
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), waiting.notified())
            .await
            .unwrap();
        worker.abort();
        assert!(worker.await.is_err());
        resume.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while entries(&dir).iter().any(|n| n.starts_with('.')) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(entries(&dir), ["Originals"]);
    }

    #[tokio::test]
    async fn the_final_authority_check_cannot_publish_mutated_inputs_or_outputs() {
        use std::sync::atomic::{AtomicBool, Ordering};
        for case in [
            "source",
            "inventory",
            "parent",
            "copy",
            "hard link",
            "injected",
            "swap",
        ] {
            let (_root, files, dir) = setup();
            let watch = dir.clone();
            let entered = AtomicBool::new(false);
            let result = ready(&files)
                .await
                .create_guarded(&pick(), move || {
                    let Some(stage) = entries(&watch)
                        .into_iter()
                        .find(|name| name.starts_with(".wingsuit-"))
                        .map(|name| watch.join(name))
                    else {
                        return true;
                    };
                    // The second call with a full stage follows its read-back.
                    if entries(&stage) != pick() || !entered.swap(true, Ordering::SeqCst) {
                        return true;
                    }
                    let copy = stage.join("Gold.txt");
                    match case {
                        "source" => {
                            fs::write(watch.join("Originals/Gold.txt"), "Amber\r\n").unwrap()
                        }
                        "inventory" => fs::write(watch.join("Originals/Extra.txt"), "new").unwrap(),
                        "parent" => fs::rename(&watch, watch.with_file_name("Moved")).unwrap(),
                        "copy" => fs::write(copy, "Amber\r\n").unwrap(),
                        "hard link" => fs::hard_link(copy, watch.join("Other")).unwrap(),
                        "injected" => fs::write(stage.join("Unrelated"), "Unrelated").unwrap(),
                        _ => {
                            fs::remove_file(&copy).unwrap();
                            fs::write(copy, "Unrelated").unwrap();
                        }
                    }
                    true
                })
                .await;
            assert!(result.is_err(), "{case}");
            let parent = if case == "parent" {
                dir.with_file_name("Moved")
            } else {
                dir
            };
            assert!(!parent.join("For print").exists(), "{case}");
            let leftover = entries(&parent)
                .into_iter()
                .find(|n| n.starts_with(".wingsuit-"));
            if matches!(case, "injected" | "swap") {
                let name = if case == "injected" {
                    "Unrelated"
                } else {
                    "Gold.txt"
                };
                let path = parent.join(leftover.unwrap());
                assert_eq!(entries(&path), [name]);
                assert_eq!(fs::read_to_string(path.join(name)).unwrap(), "Unrelated");
            } else {
                assert!(leftover.is_none(), "{case}");
            }
        }
    }

    #[tokio::test]
    async fn a_staging_name_substitution_cannot_be_published_or_recursively_cleaned() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (_root, files, dir) = setup();
        let watch = dir.clone();
        let entered = AtomicBool::new(false);
        let result = ready(&files)
            .await
            .create_guarded(&pick(), move || {
                let stage = entries(&watch)
                    .into_iter()
                    .find(|name| name.starts_with(".wingsuit-"));
                if let Some(name) = stage
                    && entries(&watch.join(&name)) == pick()
                    && entered.swap(true, Ordering::SeqCst)
                {
                    fs::rename(watch.join(&name), watch.join("Moved")).unwrap();
                    fs::create_dir(watch.join(&name)).unwrap();
                    fs::write(watch.join(name).join("Foreign"), "Unrelated").unwrap();
                }
                true
            })
            .await;
        assert!(result.is_err());
        assert!(!dir.join("For print").exists());
        let replacement = entries(&dir)
            .into_iter()
            .find(|name| name.starts_with(".wingsuit-"))
            .unwrap();
        assert_eq!(
            fs::read_to_string(dir.join(replacement).join("Foreign")).unwrap(),
            "Unrelated"
        );
    }

    #[tokio::test]
    async fn post_publish_check_pins_both_original_and_copied_identities() {
        for source in [true, false] {
            let (_root, files, dir) = setup();
            let saved = ready(&files)
                .await
                .create_guarded(&pick(), || true)
                .await
                .unwrap();
            let file = dir
                .join(if source { "Originals" } else { "For print" })
                .join("Gold.txt");
            let data = fs::read(&file).unwrap();
            fs::remove_file(&file).unwrap();
            fs::write(&file, data).unwrap();
            assert!(saved.revalidate().await.is_none());
        }
    }
}
