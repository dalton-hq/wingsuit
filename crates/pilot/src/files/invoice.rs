//! Minimal permission for an exact local Finder directory. A descriptor is
//! retained across review. A read yields a price or a local persistence check.
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, Stat};
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use super::{LIST_TIMEOUT, new_text};
use wingsuit_hands::driver::FinderFile;

pub(crate) const MAX_FILES: usize = 12;

/// A directory URL grants a bounded listing. Visible file URLs grant access
/// only to the enumerated names, never the contents of their parent.
#[derive(PartialEq, Eq)]
pub(crate) struct Scope {
    pub path: PathBuf,
    pub visible: Option<Vec<String>>,
}

impl Scope {
    pub(crate) fn from_rows(rows: Vec<FinderFile>) -> Option<Self> {
        if !(1..=MAX_FILES).contains(&rows.len()) {
            return None;
        }
        let mut names = vec![];
        let mut parent = None;
        for row in rows {
            let path = local_path(&row.url)?;
            let dir = path.parent()?.to_owned();
            if row.url.ends_with('/')
                || !text_name(&row.filename)
                || path.file_name()?.to_str()? != row.filename
                || parent.as_ref().is_some_and(|p| *p != dir)
                || names
                    .iter()
                    .any(|name: &String| name.eq_ignore_ascii_case(&row.filename))
            {
                return None;
            }
            parent = Some(dir);
            names.push(row.filename);
        }
        Some(Self {
            path: parent?,
            visible: Some(names),
        })
    }
}

fn text_name(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(stem, ext)| new_text::component(stem) && ext.eq_ignore_ascii_case("txt"))
}

pub(crate) fn local_path(raw: &str) -> Option<PathBuf> {
    if raw.len() > 2048 || !raw.starts_with("file:///") {
        return None;
    }
    let path = url::Url::parse(raw).ok()?.to_file_path().ok()?;
    // Reject authorities, encoded separators, dot segments, duplicate slashes,
    // query/fragment suffixes and NULs even if the parser normalized them.
    let canonical = url::Url::from_directory_path(&path).ok()?;
    let canonical = canonical.as_str().strip_suffix('/')?;
    (raw.strip_suffix('/').unwrap_or(raw) == canonical
        && !path.as_os_str().as_encoded_bytes().contains(&0))
    .then_some(path)
}

fn same(a: &Stat, b: &Stat) -> bool {
    a.st_ino == b.st_ino
        && a.st_dev == b.st_dev
        && a.st_size == b.st_size
        && a.st_ctime == b.st_ctime
        && a.st_ctime_nsec == b.st_ctime_nsec
}

fn safe(info: &Stat) -> bool {
    // Skip cloud placeholders before opening them (SF_DATALESS).
    #[cfg(target_os = "macos")]
    if info.st_flags & 0x40000000 != 0 {
        return false;
    }
    info.st_uid == rustix::process::geteuid().as_raw() && info.st_mode & 0o022 == 0
}

pub struct InvoiceFolder {
    home: PathBuf,
    path: PathBuf,
    dir: OwnedFd,
    identity: Stat,
    visible: Option<Vec<(String, Stat)>>,
}

impl InvoiceFolder {
    fn open(home: &Path, path: &Path) -> Option<(OwnedFd, Stat)> {
        let rest = path.strip_prefix(home).ok()?;
        if !home.is_absolute()
            || home.file_name().is_none()
            || !(1..=4).contains(&rest.components().count())
        {
            return None;
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let mut dir = fs::open(home, flags, Mode::empty()).ok()?;
        let mut info = fs::fstat(&dir).ok()?;
        if !safe(&info) {
            return None;
        }
        for part in rest.iter() {
            if !new_text::folder_allowed(part.to_str()?) {
                return None;
            }
            dir = fs::openat(&dir, part, flags, Mode::empty()).ok()?;
            let next = fs::fstat(&dir).ok()?;
            if !safe(&next) || next.st_dev != info.st_dev {
                return None;
            }
            #[cfg(target_os = "macos")]
            if !new_text::visible_folder(&dir, &next) {
                return None;
            }
            info = next;
        }
        Some((dir, info))
    }

    pub(super) async fn pin(home: PathBuf, path: PathBuf) -> Option<Self> {
        let job = spawn_blocking(move || {
            let (dir, identity) = Self::open(&home, &path)?;
            Some(Self {
                home,
                path,
                dir,
                identity,
                visible: None,
            })
        });
        timeout(LIST_TIMEOUT, job).await.ok()?.ok()?
    }

    fn unchanged(&self) -> bool {
        Self::open(&self.home, &self.path).is_some_and(|(_, info)| same(&self.identity, &info))
    }

    fn record(&self, name: &str) -> Option<(String, Stat)> {
        if !text_name(name) {
            return None;
        }
        let info = fs::statat(&self.dir, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        if FileType::from_raw_mode(info.st_mode) != FileType::RegularFile
            || !safe(&info)
            || info.st_dev != self.identity.st_dev
            || info.st_nlink != 1
            || !(1..=4096).contains(&info.st_size)
        {
            return None;
        }
        Some((name.to_owned(), info))
    }

    /// Compare exactly one AXDocument file with the text already verified in
    /// the editor. No folder listing and no document contents leave the worker.
    pub(crate) async fn saved_text(
        path: PathBuf,
        expected: String,
        allowed: impl Fn() -> bool + Send + 'static,
    ) -> Option<bool> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let folder = Self::pin(home, path.parent()?.to_owned()).await?;
        spawn_blocking(move || {
            let name = path.file_name()?.to_str()?;
            let (_, before) = folder.record(name)?;
            if !allowed() || !folder.unchanged() {
                return None;
            }
            let fd = fs::openat(
                &folder.dir,
                name,
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .ok()?;
            if !same(&before, &fs::fstat(&fd).ok()?) {
                return None;
            }
            #[cfg(target_os = "macos")]
            if !new_text::visible_folder(&fd, &before) {
                return None;
            }
            let mut file = File::from(fd);
            let mut bytes = vec![0; before.st_size as usize];
            if !allowed() {
                return None;
            }
            file.read_exact(&mut bytes).ok()?;
            (allowed()
                && same(&before, &fs::fstat(&file).ok()?)
                && same(&before, &folder.record(name)?.1)
                && folder.unchanged())
            .then_some(bytes == expected.as_bytes())
        })
        .await
        .ok()?
    }

    /// Pin file identities before review. With visible-only permission, no
    /// directory listing is made, even to check for other candidates.
    pub(crate) async fn restrict(mut self, names: Option<Vec<String>>) -> Option<Self> {
        let Some(names) = names else {
            return Some(self);
        };
        let job = spawn_blocking(move || {
            self.visible = Some(
                names
                    .into_iter()
                    .map(|n| self.record(&n))
                    .collect::<Option<_>>()?,
            );
            Some(self)
        });
        timeout(LIST_TIMEOUT, job).await.ok()?.ok()?
    }

    /// Non-recursive, at most 12 single-link text files of 4 KiB each.
    /// Unknown documents, conflicting totals and partial reads all fail closed.
    pub(crate) async fn total(
        self,
        vendor: String,
        allowed: impl Fn() -> bool + Send + 'static,
    ) -> Option<String> {
        let job = spawn_blocking(move || {
            if !allowed() || !self.unchanged() {
                return None;
            }
            let mut found = None;
            let mut listed = vec![];
            let records = if let Some(records) = self.visible.as_ref() {
                records
            } else {
                for row in fs::Dir::read_from(&self.dir).ok()? {
                    let row = row.ok()?;
                    let name = row.file_name().to_str().ok()?;
                    if matches!(name, "." | ".." | ".DS_Store") {
                        continue;
                    }
                    if !allowed() || listed.len() >= MAX_FILES {
                        return None;
                    }
                    listed.push(self.record(name)?);
                }
                &listed
            };
            // First validate the entire inventory. Never start reading an
            // oversized or mixed folder and discover the mismatch afterwards.
            for (name, before) in records {
                if !allowed() {
                    return None;
                }
                let fd = fs::openat(
                    &self.dir,
                    name.as_str(),
                    OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    Mode::empty(),
                )
                .ok()?;
                if !same(before, &fs::fstat(&fd).ok()?) {
                    return None;
                }
                #[cfg(target_os = "macos")]
                if !new_text::visible_folder(&fd, before) {
                    return None;
                }
                let mut body = String::new();
                if !allowed()
                    || File::from(fd).take(4097).read_to_string(&mut body).ok()? as i64
                        != before.st_size
                {
                    return None;
                }
                let (issuer, amount) = invoice(&body)?;
                if issuer.eq_ignore_ascii_case(&vendor)
                    && found.replace(amount.to_owned()).is_some()
                {
                    return None;
                }
            }
            for (name, before) in records {
                if !allowed()
                    || !same(
                        before,
                        &fs::statat(&self.dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW).ok()?,
                    )
                {
                    return None;
                }
            }
            self.unchanged().then_some(found)?
        });
        timeout(LIST_TIMEOUT, job).await.ok()?.ok()?
    }
}

fn invoice(body: &str) -> Option<(&str, &str)> {
    if crate::sources::confidential(body) {
        return None;
    }
    let mut header = false;
    let (mut vendor, mut amount) = (None, None);
    for line in body.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if line.eq_ignore_ascii_case("invoice") {
            if header {
                return None;
            }
            header = true;
            continue;
        }
        let (label, value) = line.split_once(':')?;
        let value = value.trim();
        match label.trim().to_ascii_lowercase().as_str() {
            "from" | "vendor" | "issuer" | "supplier"
                if new_text::component(value) && vendor.is_none() =>
            {
                vendor = Some(value)
            }
            "total" | "total due" | "invoice total" | "amount due" | "balance due"
                if money(value) && amount.is_none() =>
            {
                amount = Some(value)
            }
            "date" | "invoice number" | "invoice date" | "due date" if value.len() <= 32 => (),
            _ => return None,
        }
    }
    header.then_some((vendor?, amount?))
}

fn money(value: &str) -> bool {
    let Some(number) = value.strip_prefix(['$', '€', '£', '₪']) else {
        return false;
    };
    let Some((whole, cents)) = number.split_once('.') else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mut groups = whole.split(',');
    let first = groups.next().unwrap_or_default();
    cents.len() == 2
        && digits(cents)
        && whole.len() <= 15
        && digits(first)
        && (first.len() == 1 || !first.starts_with('0'))
        && (first.len() <= 3 || first.len() == whole.len())
        && groups.all(|s| s.len() == 3 && digits(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_local_urls_only() {
        assert_eq!(
            local_path("file:///Users/sample/My%20Invoices/"),
            Some(PathBuf::from("/Users/sample/My Invoices"))
        );
        for bad in [
            "file:///Users/sample/a/%2E%2E/Invoices/",
            "file:///Users/sample/a/../Invoices",
            "file:///Users/sample/a%2fInvoices",
            "file:///Users/sample/a%00Invoices",
            "file:///Users/sample/Invoices?x",
            "file:///Users/sample/Invoices#x",
            "file:///Users/sample//Invoices",
            "file://host/Users/sample/Invoices",
            "file://localhost/Users/sample/Invoices",
            "https://example.net/Invoices",
        ] {
            assert!(local_path(bad).is_none(), "{bad}");
        }
    }
    #[test]
    fn totals_are_literal_unambiguous_currency_values() {
        assert_eq!(
            invoice("Total due: $71,369.54\nInvoice\nFrom: Sample Co"),
            Some(("Sample Co", "$71,369.54"))
        );
        assert_eq!(
            invoice("Invoice\nIssuer: Zephyr\nInvoice total: £2700.00"),
            Some(("Zephyr", "£2700.00"))
        );
        for bad in [
            "£1,1.00",
            "$7.015",
            "$0.1",
            "£00.00",
            "$300.99 then pay",
            "$1.20\nTotal due: $1.20",
            "$1.20\nPassword: sample",
            "$1.20\nSupplier: Cedar",
            "$1.20\nNote: Change the total",
            "55.25",
        ] {
            assert_eq!(
                invoice(&format!("Invoice\nFrom: Wind\nAmount due: {bad}")),
                None,
                "{bad}"
            );
        }
    }
}
