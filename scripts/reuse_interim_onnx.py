"""Reuse a previous interim release's signed ONNX Runtime when the code is unchanged."""
import filecmp
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import zipfile

if __package__:
    from . import release_mac as release
else:
    import release_mac as release


LIBRARY = "Frameworks/libonnxruntime.dylib"
MARKER = "Resources/InterimSigner.sha1"


def verify(library, requirement):
    subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "--all-architectures",
                    f'-R={requirement} and identifier "dev.wingsuit.app.libonnxruntime"', library],
                   check=True, timeout=30)


def previous(root):
    """Read only two regular files, never extract paths or permissions from the ZIP."""
    archive = Path(os.environ["WINGSUIT_PREVIOUS_INTERIM_ZIP"])
    if not archive.is_absolute():
        raise ValueError("WINGSUIT_PREVIOUS_INTERIM_ZIP must be an absolute path to a full ZIP.")
    library = root / "libonnxruntime.dylib"
    marker = root / "InterimSigner.sha1"
    with zipfile.ZipFile(archive) as package:
        names = package.namelist()
        if release.REUSE in names or any(names.count(release.CONTENTS + name) != 1 for name in (LIBRARY, MARKER)):
            raise ValueError("Expected one ONNX library and one publisher marker in a previous full ZIP.")
        marker.write_bytes(release.metadata(package, release.CONTENTS + MARKER))
        requirement = release.interim_requirement(marker)
        item = package.getinfo(release.CONTENTS + LIBRARY)
        if not stat.S_ISREG(item.external_attr >> 16) or not 0 < item.file_size <= 128 * 1024 * 1024:
            raise ValueError("Invalid ONNX Runtime library in the previous full ZIP.")
        with package.open(item) as source, library.open("xb") as out:
            shutil.copyfileobj(source, out)
    library.chmod(0o755)
    verify(library, requirement)
    return library, requirement


def reuse(current):
    """Run after the normal library signature and before sealing the outer app."""
    if current.name != "libonnxruntime.dylib" or not stat.S_ISREG(current.lstat().st_mode):
        raise ValueError("Expected a staged ONNX Runtime library.")
    with tempfile.TemporaryDirectory(dir=current.parent) as temp:
        root = Path(temp)
        prior, requirement = previous(root)
        verify(current, requirement)
        # Compare after signing both builds with the publisher. The linker's original
        # ad-hoc signature uses a different __LINKEDIT allocation even after removal.
        old, new = root / "old", root / "new"
        for source, copy in [(prior, old), (current, new)]:
            shutil.copyfile(source, copy)
            subprocess.run(["/usr/bin/codesign", "--remove-signature", copy], check=True, timeout=30)
        if not filecmp.cmp(old, new, shallow=False):
            return False
        prior.replace(current)
        return True


def can_omit(current, *, interim, notarize):
    if notarize:
        return False
    if not interim:
        return True
    if not os.environ.get("WINGSUIT_PREVIOUS_INTERIM_ZIP"):
        return False
    # Check the final full ZIP's signed bytes separately. A mismatch must ship the library.
    with tempfile.TemporaryDirectory() as temp:
        prior, _ = previous(Path(temp))
        return release.digest(current) == release.digest(prior)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("Usage: reuse_interim_onnx.py staged-libonnxruntime.dylib")
    if reuse(Path(sys.argv[1])):
        print("Reusing the previous interim signature for unchanged ONNX Runtime.")
    else:
        print("ONNX Runtime changed. Including the freshly signed library in the compact update.")
