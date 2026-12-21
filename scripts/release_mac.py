#!/usr/bin/env python3
"""Draft a Mac release from package-mac.sh, then verify its uploads before publication."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import stat
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
INTERIM_PIN = ROOT / "shell/Resources/InterimSigner.sha1"
INTERIM_NOTICE = (
    "**Interim release.** Wingsuit uses a temporary self-signed certificate. Apple hasn’t notarized this build. "
    "macOS may block it on first open. Read [Apple’s guidance](https://support.apple.com/en-us/102445) "
    "before deciding whether to open it.\n\n"
    "macOS may ask for permissions when you switch from an older download to this build and again when you "
    "switch to the first Apple-notarized release. Use **Setup…** if needed."
)
APPLE_CLAIM = "Signed with Developer ID and notarized by Apple."
REPO = "dalton-hq/wingsuit"
URL = f"https://github.com/{REPO}"
CONTENTS = "Wingsuit/Wingsuit.app/Contents/"
REUSE = "Wingsuit/Reuse.json"
ONNX_LIBRARY = "Frameworks/libonnxruntime.dylib"
ONNX_TAIL = "Wingsuit/ONNX.tail"
ONNX_TAIL_SIZE = 128 * 1024
# Compact updates ship their own patched driver even when other files are reused.
RUNTIME_FILES = (
    ONNX_LIBRARY,
    "Frameworks/libmlx.dylib",
    "Frameworks/libmlxc.dylib",
    "Frameworks/libollama_xgrammar.dylib",
    "Helpers/ollama",
    "Helpers/llama-server",
    "Resources/mlx.metallib",
    "Resources/Speech/silero_vad.onnx",
    "Resources/Speech/smart-turn-v3.2-cpu.onnx",
)


def archive_names(version):
    base = f"Wingsuit-{version}-macOS-arm64"
    return base + ".zip", base + "-compact.zip"


def asset_names(version):
    full, compact = archive_names(version)
    return ("Wingsuit.dmg", "Wingsuit.dmg.sha256", full, full + ".sha256", full + ".sig",
            compact, compact + ".sha256", compact + ".sig")


def installer_link(version):
    return f"## [Download Wingsuit for Mac ↓]({URL}/releases/download/v{version}/Wingsuit.dmg)"


def notes(version, changes, *, interim=False):
    signing = INTERIM_NOTICE if interim else (
        f"{APPLE_CLAIM} When switching from an older download, macOS may ask for permissions once more. "
        "Use **Setup…** if needed."
    )
    return f"""{installer_link(version)}

**Apple silicon · macOS 26 or later**

{signing}

Open the disk image, drag **Wingsuit** onto **Applications**, then open it from there. Setup guides you through model downloads and [permissions]({URL}/blob/v{version}/docs/permissions.md).

**Already using Wingsuit?** Choose **Check for Updates…** in the Wingsuit menu, then **Update and Restart**. In 0.1.1 and 0.1.2 the menu item mentions GitHub. Version 0.1.0 needs one manual install.

Use **Wingsuit.dmg** for manual installation. Only the in-app updater can use the compact ZIP.

{changes}

**Actions run immediately**, including sends, purchases and deletes. Press **Esc twice** to stop pending work. This can’t undo completed actions.

[Installer checksum]({URL}/releases/download/v{version}/Wingsuit.dmg.sha256)
"""


def check_draft(draft, version, commit, hashes, *, interim=False):
    if (not draft["isDraft"] or draft["isPrerelease"] or draft["tagName"] != f"v{version}"
            or draft["targetCommitish"] != commit):
        raise ValueError("Expected a stable release draft for the current commit.")
    if not draft["body"].startswith(installer_link(version)):
        raise ValueError("The release must open with the Mac installer link.")
    body = draft["body"].replace("\r\n", "\n")
    if (INTERIM_NOTICE in body) != interim or (interim and APPLE_CLAIM in body):
        raise ValueError("The draft’s signing disclosure must match the release mode.")
    uploaded = {a["name"]: a.get("digest") for a in draft["assets"] if a["state"] == "uploaded"}
    for name in asset_names(version):
        if uploaded.get(name) != hashes[name]:
            raise ValueError(f"Missing or mismatched upload: {name}")


def stream_digest(file):
    sha = hashlib.sha256()
    for block in iter(lambda: file.read(1024 * 1024), b""):
        sha.update(block)
    return sha.hexdigest()


def digest(path):
    with path.open("rb") as file:
        return stream_digest(file)


def metadata(package, name):
    if name not in package.namelist():
        raise ValueError(f"Missing metadata: {name}")
    item = package.getinfo(name)
    if not stat.S_ISREG(item.external_attr >> 16) or item.file_size > 1024 * 1024:
        raise ValueError(f"Invalid or oversized metadata: {name}")
    return package.read(item)


def members(package):
    files = {}
    for item in package.infolist():
        if item.filename.startswith("__MACOSX/") or item.is_dir():
            continue
        if item.filename in files:
            raise ValueError(f"Duplicate ZIP member: {item.filename}")
        with package.open(item) as file:
            files[item.filename] = (item.external_attr >> 16, stream_digest(file))
    return files


def check_compact(full, compact):
    """Require identical payloads after restoring exactly the listed regular files."""
    reuse = json.loads(metadata(compact, REUSE))
    if not isinstance(reuse, dict) or not reuse or not reuse.keys() <= set(RUNTIME_FILES):
        raise ValueError("Invalid compact update manifest.")
    original, reduced = members(full), members(compact)
    del reduced[REUSE]
    for path, expected in reuse.items():
        mode, actual = original.pop(CONTENTS + path, (0, None))
        if not stat.S_ISREG(mode) or actual != expected:
            raise ValueError(f"Invalid runtime file or digest: {path}")
    if ONNX_TAIL in reduced:
        if ONNX_LIBRARY not in reuse or full.getinfo(CONTENTS + ONNX_LIBRARY).file_size <= ONNX_TAIL_SIZE:
            raise ValueError("Unexpected ONNX Runtime tail.")
        with full.open(CONTENTS + ONNX_LIBRARY) as library:
            library.seek(-ONNX_TAIL_SIZE, os.SEEK_END)
            if metadata(compact, ONNX_TAIL) != library.read(ONNX_TAIL_SIZE):
                raise ValueError("ONNX Runtime tail does not match the full ZIP.")
        del reduced[ONNX_TAIL]
    if original != reduced:
        raise ValueError("Compact update does not match the full ZIP.")


def developer_id_requirement():
    identity = os.environ.get("WINGSUIT_DEVELOPER_ID", "")
    match = re.fullmatch(r"Developer ID Application: .+ \(([A-Z0-9]{10})\)", identity)
    if not match:
        raise ValueError("Set WINGSUIT_DEVELOPER_ID to the full Developer ID Application name used for --notarize.")
    # Match the Apple Developer ID Application chain and team across certificate renewals.
    return ('anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists '
            'and certificate leaf[field.1.2.840.113635.100.6.1.13] exists '
            f'and certificate leaf[subject.OU] = "{match[1]}"')


def interim_requirement(marker):
    # Only the checkout selects the signer. The updater also needs this exact pin in the app.
    pin = INTERIM_PIN.read_bytes()
    if not re.fullmatch(rb"[0-9A-F]{40}\n", pin):
        raise ValueError("Invalid InterimSigner.sha1 in the release source.")
    if (marker.is_symlink() or not marker.is_file() or marker.stat().st_size != len(pin)
            or marker.read_bytes() != pin):
        raise ValueError("The app’s InterimSigner.sha1 must match the release source.")
    fingerprint = pin[:-1].decode("ascii").lower()
    return f'certificate leaf = H"{fingerprint}" and certificate leaf[subject.CN] = "Wingsuit Interim"'


def check_signing(archive, dmg, *, interim=False):
    """Require the requested publisher identity on both install paths before any upload."""
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(["/usr/bin/ditto", "-x", "-k", archive, tmp], check=True)
        app = Path(tmp) / "Wingsuit/Wingsuit.app"
        marker = app / "Contents/Resources/InterimSigner.sha1"
        if not interim and (marker.is_symlink() or marker.exists()):
            raise ValueError("A Developer ID release must omit InterimSigner.sha1.")
        requirement = interim_requirement(marker) if interim else developer_id_requirement()
        for path, identifier in [(app, "dev.wingsuit.app"), (dmg, "dev.wingsuit.app.dmg")]:
            subprocess.run(["/usr/bin/codesign", "--verify", "--strict", "--deep",
                            f'-R={requirement} and identifier "{identifier}"', path], check=True)
            if not interim:
                subprocess.run(["xcrun", "stapler", "validate", path], check=True)
        subprocess.run([ROOT / "scripts/package-dmg.sh", app, dmg, "--verify"], check=True)


def check_build(folder, version, *, interim=False):
    names = asset_names(version)
    hashes = {name: "sha256:" + digest(folder / name) for name in names}
    full_name, compact_name = archive_names(version)
    for name in ("Wingsuit.dmg", full_name, compact_name):
        expected = hashes[name].split(":")[1] + "  " + name
        if (folder / (name + ".sha256")).read_text().strip() != expected:
            raise ValueError(f"Invalid checksum for {name}")
    # Authenticate both archives with the app's pinned public key before inspecting either.
    with tempfile.TemporaryDirectory() as tmp:
        public = Path(tmp) / "public.der"
        signature = Path(tmp) / "signature"
        pin = (ROOT / "shell/Resources/UpdateKey.pub").read_bytes().strip()
        public.write_bytes(base64.b64decode(b"MCowBQYDK2VwAyEA" + pin, validate=True))
        for name in (full_name, compact_name):
            signature.write_bytes(base64.b64decode((folder / (name + ".sig")).read_bytes().strip(), validate=True))
            subprocess.run(["/opt/homebrew/opt/openssl@3/bin/openssl", "pkeyutl", "-verify", "-rawin",
                            "-pubin", "-keyform", "DER", "-inkey", public, "-in", folder / name,
                            "-sigfile", signature], check=True)
    with zipfile.ZipFile(folder / full_name) as full, zipfile.ZipFile(folder / compact_name) as compact:
        check_compact(full, compact)
        info = plistlib.loads(metadata(full, CONTENTS + "Info.plist"))
        if info["CFBundleShortVersionString"] != version:
            raise ValueError("The app version does not match the release.")
    check_signing(folder / full_name, folder / "Wingsuit.dmg", interim=interim)
    return hashes


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("action", choices=["draft", "publish"])
    parser.add_argument("--changes", help="Short summary of what changed, for the draft")
    parser.add_argument("--interim", action="store_true", help="Use the pinned self-signed interim release")
    args = parser.parse_args()
    version = plistlib.loads((ROOT / "shell/Resources/Info.plist").read_bytes())["CFBundleShortVersionString"]
    tag = f"v{version}"
    folder = ROOT / ("build/download/interim" if args.interim else "build/download") / tag
    gh = ["gh", "release"]
    repo = ["--repo", REPO]
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    refs = subprocess.check_output(["git", "ls-remote", URL + ".git", f"refs/tags/{tag}",
                                    f"refs/tags/{tag}^{{}}"], text=True).splitlines()
    if not refs or refs[-1].split()[0] != commit:
        parser.error(f"Push {tag} at this commit before creating the release.")
    latest = subprocess.check_output(["gh", "api", f"repos/{REPO}/releases/latest", "--jq", ".tag_name"],
                                     text=True).strip()
    def parts(value):
        if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", value):
            parser.error(f"Expected a stable version tag, got {value}")
        return tuple(map(int, value[1:].split(".")))
    if parts(tag) <= parts(latest):
        parser.error(f"{tag} must be newer than {latest}.")
    hashes = check_build(folder, version, interim=args.interim)
    if args.action == "draft":
        subprocess.run([*gh, "create", tag, *repo, "--draft", "--verify-tag", "--target", commit,
                        "--title", f"Wingsuit {tag}", "--notes-file", "-",
                        *(folder / name for name in hashes)],
                       input=notes(version, args.changes or "", interim=args.interim), text=True, check=True)
    fields = "tagName,isDraft,isPrerelease,targetCommitish,body,assets"
    draft = json.loads(subprocess.check_output([*gh, "view", tag, *repo, "--json", fields]))
    check_draft(draft, version, commit, hashes, interim=args.interim)
    print(f"Verified {tag} and all {len(hashes)} uploads.")
    if args.action == "publish":
        subprocess.run([*gh, "edit", tag, *repo, "--verify-tag", "--draft=false", "--latest"], check=True)


if __name__ == "__main__":
    main()
