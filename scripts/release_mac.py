#!/usr/bin/env python3
"""Draft a Mac release from package-mac.sh, then verify its uploads before publication."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import plistlib
import re
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
REPO = "dalton-hq/wingsuit"
URL = f"https://github.com/{REPO}"


def asset_names(version):
    archive = f"Wingsuit-{version}-macOS-arm64.zip"
    return ("Wingsuit.dmg", "Wingsuit.dmg.sha256", archive, archive + ".sha256", archive + ".sig")


def installer_link(version):
    return f"## [Download Wingsuit for Mac ↓]({URL}/releases/download/v{version}/Wingsuit.dmg)"


def notes(version, changes, notarized):
    signing = ("Signed with Developer ID and notarized by Apple." if notarized else
               "This app is ad-hoc signed and hasn’t been notarized by Apple. macOS may block it. "
               "Review [Apple’s guidance](https://support.apple.com/en-us/102445) before opening it.")
    return f"""{installer_link(version)}

**Apple silicon · macOS 26 or later**

Open the disk image, drag **Wingsuit** onto **Applications**, then open it from there. Setup guides you through model downloads and [permissions]({URL}/blob/v{version}/docs/permissions.md).

**Already using Wingsuit?** Choose **Check for Updates…** in the Wingsuit menu, then **Update and Restart**. In 0.1.1 and 0.1.2 the menu item mentions GitHub. Version 0.1.0 needs one manual install.

{changes}

**Actions run immediately**, including sends, purchases and deletes. Press **Esc twice** to stop pending work. This can’t undo completed actions.

{signing} [Installer checksum]({URL}/releases/download/v{version}/Wingsuit.dmg.sha256)
"""


def check_draft(draft, version, commit, hashes):
    if (not draft["isDraft"] or draft["isPrerelease"] or draft["tagName"] != f"v{version}"
            or draft["targetCommitish"] != commit):
        raise ValueError("Expected a stable release draft for the current commit.")
    if not draft["body"].startswith(installer_link(version)):
        raise ValueError("The release must open with the Mac installer link.")
    uploaded = {a["name"]: a.get("digest") for a in draft["assets"] if a["state"] == "uploaded"}
    for name in asset_names(version):
        if uploaded.get(name) != hashes[name]:
            raise ValueError(f"Missing or mismatched upload: {name}")


def digest(path):
    sha = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1024 * 1024), b""):
            sha.update(block)
    return sha.hexdigest()


def check_build(folder, version):
    names = asset_names(version)
    hashes = {name: "sha256:" + digest(folder / name) for name in names}
    for name in (names[0], names[2]):
        expected = hashes[name].split(":")[1] + "  " + name
        if (folder / (name + ".sha256")).read_text().strip() != expected:
            raise ValueError(f"Invalid checksum for {name}")
    archive = folder / names[2]
    # Verify the ZIP with the public key pinned in the app, without needing the private key.
    with tempfile.TemporaryDirectory() as tmp:
        public = Path(tmp) / "public.der"
        signature = Path(tmp) / "signature"
        pin = (ROOT / "shell/Resources/UpdateKey.pub").read_bytes().strip()
        public.write_bytes(base64.b64decode(b"MCowBQYDK2VwAyEA" + pin, validate=True))
        signature.write_bytes(base64.b64decode((folder / names[4]).read_bytes().strip(), validate=True))
        subprocess.run(["/opt/homebrew/opt/openssl@3/bin/openssl", "pkeyutl", "-verify", "-rawin",
                        "-pubin", "-keyform", "DER", "-inkey", public, "-in", archive,
                        "-sigfile", signature], check=True)
    with zipfile.ZipFile(archive) as package:
        info = plistlib.loads(package.read("Wingsuit/Wingsuit.app/Contents/Info.plist"))
        if info["CFBundleShortVersionString"] != version:
            raise ValueError("The app version does not match the release.")
        notarized = package.read("Wingsuit/Start here.txt").rstrip().endswith(
            b"This build is signed with Developer ID and notarized by Apple.")
    return hashes, notarized


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["draft", "publish"])
    parser.add_argument("--changes", help="Short summary of what changed, for the draft")
    args = parser.parse_args()
    version = plistlib.loads((ROOT / "shell/Resources/Info.plist").read_bytes())["CFBundleShortVersionString"]
    tag = f"v{version}"
    folder = ROOT / "build/download" / tag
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
    hashes, notarized = check_build(folder, version)
    if args.action == "draft":
        subprocess.run([*gh, "create", tag, *repo, "--draft", "--verify-tag", "--target", commit,
                        "--title", f"Wingsuit {tag}", "--notes-file", "-",
                        *(folder / name for name in hashes)],
                       input=notes(version, args.changes or "", notarized), text=True, check=True)
    fields = "tagName,isDraft,isPrerelease,targetCommitish,body,assets"
    draft = json.loads(subprocess.check_output([*gh, "view", tag, *repo, "--json", fields]))
    check_draft(draft, version, commit, hashes)
    print(f"Verified {tag} and all five uploads.")
    if args.action == "publish":
        subprocess.run([*gh, "edit", tag, *repo, "--verify-tag", "--draft=false", "--latest"], check=True)


if __name__ == "__main__":
    main()
