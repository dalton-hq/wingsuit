//! The source and the publication directory stay bound across the visual
//! preview. The system codec only sees copies inside a private workspace.
use super::*;
use rustix::fs::FileType;
use std::io::{Cursor, Read};
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_PIXELS: u64 = 16_000_000;
pub(crate) const CHANGED: &str =
    "I couldn't verify the saved image and folder. I stopped the export.";
const INVALID: &str = "Choose a saved PNG or JPEG and a different filename in the same folder.";
const CONFLICT: &str = "That export name is already in use. Choose a different name.";
const UNSUPPORTED: &str =
    "I couldn't verify a single, upright image of supported size. I didn't export it.";
const CODEC: &str = "I couldn't verify the converted image. I didn't save it.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Png,
    Jpeg,
}

impl Format {
    pub(crate) fn of(name: &str) -> Option<Self> {
        let (stem, ext) = name.rsplit_once('.')?;
        if !component(stem) {
            return None;
        }
        match ext.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpeg" | "jpg" => Some(Self::Jpeg),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }
}

pub struct PreparedImage {
    target: PreparedText,
    source: Source,
}

/// Only a verified conversion can authorize this particular publication.
pub(crate) struct Converted {
    image: PreparedImage,
    bytes: Vec<u8>,
}

struct Source {
    file: File,
    name: String,
    stat: Stat,
    bytes: Vec<u8>,
    format: Format,
}

fn regular(s: &Stat) -> bool {
    FileType::from_raw_mode(s.st_mode) == FileType::RegularFile
        && s.st_uid == rustix::process::geteuid().as_raw()
        && s.st_nlink == 1
        && s.st_mode & 0o022 == 0
        && (1..=MAX_BYTES as i64).contains(&s.st_size)
        // SF_DATALESS (a cloud placeholder) or UF_HIDDEN.
        && s.st_flags & 0x40008000 == 0
}

fn unchanged(a: &Stat, b: &Stat) -> bool {
    same(a, b)
        && regular(b)
        && a.st_size == b.st_size
        && a.st_ctime == b.st_ctime
        && a.st_ctime_nsec == b.st_ctime_nsec
}

impl Source {
    fn open(dir: &OwnedFd, name: String, format: Format) -> Result<Self, &'static str> {
        let stat =
            fs::statat(dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(|_| CHANGED)?;
        if !regular(&stat) {
            return Err(CHANGED);
        }
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file =
            File::from(fs::openat(dir, name.as_str(), flags, Mode::empty()).map_err(|_| CHANGED)?);
        if !unchanged(&stat, &fs::fstat(&file).map_err(|_| CHANGED)?) {
            return Err(CHANGED);
        }
        let mut finder = [0u8; 32];
        match fs::fgetxattr(&file, "com.apple.FinderInfo", &mut finder[..]) {
            // Alias, invisible and bundle flags all invalidate a plain image.
            Ok(32) if u16::from_be_bytes([finder[8], finder[9]]) & 0xe000 == 0 => {}
            Err(Errno::NOATTR) => {}
            _ => return Err(CHANGED),
        }
        let mut bytes = vec![0; stat.st_size as usize];
        file.read_exact_at(&mut bytes, 0).map_err(|_| CHANGED)?;
        let image = Self {
            file,
            name,
            stat,
            bytes,
            format,
        };
        image.check(dir).then_some(image).ok_or(CHANGED)
    }

    fn check(&self, dir: &OwnedFd) -> bool {
        fs::fstat(&self.file).is_ok_and(|s| unchanged(&self.stat, &s))
            && fs::statat(dir, self.name.as_str(), AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|s| unchanged(&self.stat, &s))
    }

    /// Decode a private copy of the pinned bytes. Opening a picture can
    /// preserve transparency, unlike exporting a PNG to JPEG.
    async fn probe(&mut self, exporting: bool) -> Result<Probe, &'static str> {
        let mut bytes = std::mem::take(&mut self.bytes);
        let scratch = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .map_err(|_| CODEC)?;
        let from = scratch
            .path()
            .join(format!("source.{}", self.format.name()));
        tokio::fs::write(&from, &bytes).await.map_err(|_| CODEC)?;
        let size = metadata(&from, self.format).await?;
        if self.format == Format::Png {
            bytes = check_png(bytes, size, exporting).await?;
        } else if !jpeg(&bytes) {
            return Err(UNSUPPORTED);
        } else if !exporting {
            let decoded = scratch.path().join("decoded.png");
            convert(&from, &decoded, Format::Png).await?;
            check_png(bounded_read(&decoded, MAX_BYTES * 2).await?, size, false).await?;
        }
        if !exporting {
            self.bytes = bytes;
        }
        Ok(Probe {
            scratch,
            from,
            size,
        })
    }
}

struct Probe {
    scratch: tempfile::TempDir,
    from: PathBuf,
    size: (u32, u32),
}

/// A read-only image selection keeps the image and both parent descriptors
/// across the preview. A replaced directory or file invalidates the result.
pub struct Inspection {
    home: PathBuf,
    requested: String,
    bound: Bound,
    source: Source,
    pub(crate) path: PathBuf,
    pub(crate) size: (u32, u32),
}

impl Inspection {
    pub(crate) async fn read(home: PathBuf, requested: String, name: String) -> Option<Self> {
        if !home.is_absolute() || home.file_name().is_none() || !folder_allowed(&requested) {
            return None;
        }
        let format = Format::of(&name)?;
        let task = spawn_blocking(move || {
            let bound = bind(&home, &requested).ok()?;
            let path = home.join(&bound.folder).join(&name);
            let source = Source::open(&bound.dir, name, format).ok()?;
            Some(Self {
                home,
                requested,
                bound,
                source,
                path,
                size: (0, 0),
            })
        });
        let mut image = tokio::time::timeout(LIST_TIMEOUT, task)
            .await
            .ok()?
            .ok()??;
        image.size = image.source.probe(false).await.ok()?.size;
        Some(image)
    }

    pub(crate) async fn revalidate(self) -> Option<Self> {
        let task = spawn_blocking(move || {
            let fresh = bind(&self.home, &self.requested).ok()?;
            (self.bound.unchanged(&fresh) && self.source.check(&fresh.dir)).then_some(self)
        });
        tokio::time::timeout(LIST_TIMEOUT, task).await.ok()?.ok()?
    }

    /// Preview may set last-used metadata, advancing ctime. Only after the
    /// open, prove the pathname still resolves to the pinned inode, repeat
    /// all file safety checks, and compare the actual bytes and mtime. A
    /// write or a replacement before the open still invalidates the review.
    pub(crate) async fn verify_opened(self) -> Option<Self> {
        let task = spawn_blocking(move || {
            let fresh = bind(&self.home, &self.requested).ok()?;
            if !self.bound.unchanged(&fresh) {
                return None;
            }
            let source = &self.source;
            let current = Source::open(&fresh.dir, source.name.clone(), source.format).ok()?;
            let before = &source.stat;
            let after = &current.stat;
            (same(before, after)
                && before.st_mtime == after.st_mtime
                && before.st_mtime_nsec == after.st_mtime_nsec
                && before.st_mode == after.st_mode
                && before.st_gid == after.st_gid
                && before.st_flags == after.st_flags
                && source.bytes == current.bytes
                && unchanged(after, &fs::fstat(&source.file).ok()?)
                && current.check(&fresh.dir))
            .then_some(self)
        });
        tokio::time::timeout(LIST_TIMEOUT, task).await.ok()?.ok()?
    }

    pub(crate) fn file_size(&self) -> usize {
        self.source.bytes.len()
    }
}

impl PreparedImage {
    pub(crate) async fn prepare(
        home: PathBuf,
        path: PathBuf,
        name: String,
        requested: Option<String>,
    ) -> Result<Self, &'static str> {
        let task = spawn_blocking(move || {
            let dir = path.parent().ok_or(INVALID)?;
            let original = path.file_name().and_then(|n| n.to_str()).ok_or(INVALID)?;
            let actual = dir.file_name().and_then(|n| n.to_str()).ok_or(INVALID)?;
            let requested = requested.unwrap_or_else(|| actual.to_owned());
            let format = Format::of(original).ok_or(INVALID)?;
            if !home.is_absolute()
                || home.file_name().is_none()
                || dir.parent() != Some(home.as_path())
                || !folder_allowed(actual)
                || !folder_allowed(&requested)
                || Format::of(&name).ok_or(INVALID)? == format
            {
                return Err(INVALID);
            }
            let bound = bind(&home, &requested).map_err(|_| CHANGED)?;
            if bound.folder != actual || home.join(&bound.folder).join(original) != path {
                return Err(CHANGED);
            }
            available(&bound.dir, &name).map_err(|_| CONFLICT)?;
            let source = Source::open(&bound.dir, original.into(), format)?;
            let target = PreparedText {
                home,
                requested,
                name,
                bound,
            };
            Ok(Self { target, source })
        });
        tokio::time::timeout(LIST_TIMEOUT, task)
            .await
            .map_err(|_| CHANGED)?
            .map_err(|_| CHANGED)?
    }

    pub(crate) fn label(&self) -> String {
        format!("{}/{}", self.target.folder(), self.target.display_name())
    }

    pub(crate) async fn convert(mut self) -> Result<Converted, &'static str> {
        let format = Format::of(&self.target.name).ok_or(INVALID)?;
        let Probe {
            scratch,
            from,
            size,
        } = self.source.probe(true).await?;
        let to = scratch.path().join(format!("result.{}", format.name()));
        convert(&from, &to, format).await?;
        if metadata(&to, format).await? != size {
            return Err(CODEC);
        }
        let mut encoded = bounded_read(&to, MAX_BYTES).await?;
        // Decode the produced file, not a thumbnail or its filename. PNG
        // has a native decoder here; round-trip JPEG to PNG for validation.
        if format == Format::Jpeg {
            if !jpeg(&encoded) {
                return Err(CODEC);
            }
            let check = scratch.path().join("decoded.png");
            convert(&to, &check, Format::Png).await?;
            check_png(bounded_read(&check, MAX_BYTES * 2).await?, size, false).await?;
        } else {
            encoded = check_png(encoded, size, false).await?;
        }
        Ok(Converted {
            image: self,
            bytes: encoded,
        })
    }
}

impl Converted {
    /// The same exclusive rename and read-back as new text files. Never
    /// retry publication, even if the final verification cannot complete.
    pub(crate) async fn publish(
        self,
        allowed: impl Fn() -> bool + Send + 'static,
    ) -> Result<(), &'static str> {
        spawn_blocking(move || {
            let Self {
                image: PreparedImage { target, source },
                bytes,
            } = self;
            let valid = || allowed() && source.check(&target.bound.dir);
            if !valid() {
                return Err(CHANGED);
            }
            let file = target.commit(&bytes, valid).map_err(|err| match err {
                Conflict => CONFLICT,
                _ => CHANGED,
            })?;
            if !source.check(&target.bound.dir) || !target.matches(&file, &target.name, bytes.len())
            {
                return Err(
                    "An export may exist, but the source or destination changed. Check both files.",
                );
            }
            Ok(())
        })
        .await
        .map_err(|_| CHANGED)?
    }
}

fn jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xff, 0xd8, 0xff]) && bytes.ends_with(&[0xff, 0xd9])
}

async fn check_png(
    bytes: Vec<u8>,
    size: (u32, u32),
    source: bool,
) -> Result<Vec<u8>, &'static str> {
    spawn_blocking(move || {
        decode(&bytes, size, source)?;
        Ok(bytes)
    })
    .await
    .map_err(|_| CODEC)?
}

fn decode(bytes: &[u8], size: (u32, u32), source: bool) -> Result<(), &'static str> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|_| UNSUPPORTED)?;
    let info = reader.info();
    if (info.width, info.height) != size || info.animation_control.is_some() {
        return Err(UNSUPPORTED);
    }
    let mut pixels = vec![0; reader.output_buffer_size().ok_or(CODEC)?];
    let frame = reader.next_frame(&mut pixels).map_err(|_| CODEC)?;
    if source
        && matches!(
            frame.color_type,
            png::ColorType::Rgba | png::ColorType::GrayscaleAlpha
        )
        && pixels[..frame.buffer_size()]
            .chunks_exact(frame.color_type.samples())
            .any(|p| p.last() != Some(&255))
    {
        return Err(
            "This PNG has transparent pixels. JPEG can't preserve them. I left the original alone.",
        );
    }
    Ok(())
}

async fn bounded_read(path: &Path, max: usize) -> Result<Vec<u8>, &'static str> {
    let path = path.to_owned();
    spawn_blocking(move || {
        let mut bytes = Vec::new();
        File::open(path)
            .map_err(|_| CODEC)?
            .take(max as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| CODEC)?;
        (1..=max)
            .contains(&bytes.len())
            .then_some(bytes)
            .ok_or(CODEC)
    })
    .await
    .map_err(|_| CODEC)?
}

fn codec() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("/usr/bin/sips");
    cmd.env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    cmd
}

async fn convert(from: &Path, to: &Path, format: Format) -> Result<(), &'static str> {
    let status = codec()
        .args(["-s", "format", format.name()])
        .arg(from)
        .arg("--out")
        .arg(to)
        .stdout(Stdio::null())
        .status()
        .await
        .map_err(|_| CODEC)?;
    status.success().then_some(()).ok_or(CODEC)
}

async fn metadata(path: &Path, format: Format) -> Result<(u32, u32), &'static str> {
    let result = codec()
        .args([
            "-g",
            "format",
            "-g",
            "pixelWidth",
            "-g",
            "pixelHeight",
            "-g",
            "orientation",
        ])
        .arg(path)
        .output()
        .await
        .map_err(|_| CODEC)?;
    let text = std::str::from_utf8(&result.stdout).map_err(|_| CODEC)?;
    let value = |key: &str| {
        text.lines()
            .find_map(|s| s.trim_start().strip_prefix(key))
            .map(str::trim)
    };
    let number = |s| {
        value(s)
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| (1..=16384).contains(v))
            .ok_or(UNSUPPORTED)
    };
    let size = (number("pixelWidth:")?, number("pixelHeight:")?);
    if !result.status.success()
        || value("format:") != Some(format.name())
        || !matches!(value("orientation:"), Some("1" | "<nil>"))
        || u64::from(size.0) * u64::from(size.1) > MAX_PIXELS
    {
        return Err(UNSUPPORTED);
    }
    Ok(size)
}
