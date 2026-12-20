"""Hermetic checks for the installer and both update routes into each stable Mac release."""
import base64
import hashlib
import json
from pathlib import Path
import plistlib
import stat
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from scripts import release_mac as release


class MacReleaseTests(unittest.TestCase):
    def setUp(self):
        self.version = "1.4.2"
        self.archive = "Wingsuit-1.4.2-macOS-arm64.zip"
        self.compact = "Wingsuit-1.4.2-macOS-arm64-compact.zip"
        self.names = ("Wingsuit.dmg", "Wingsuit.dmg.sha256", self.archive,
                      self.archive + ".sha256", self.archive + ".sig", self.compact,
                      self.compact + ".sha256", self.compact + ".sig")
        self.hashes = {name: "sha256:" + str(i) * 64 for i, name in enumerate(self.names)}
        self.draft = {
            "tagName": "v1.4.2", "targetCommitish": "abc", "isDraft": True, "isPrerelease": False,
            "body": release.notes(self.version, "Bug fixes.", notarized=False),
            "assets": [{"name": name, "state": "uploaded", "digest": value}
                       for name, value in self.hashes.items()],
        }

    def verify(self, **changes):
        release.check_draft({**self.draft, **changes}, self.version, "abc", self.hashes)

    def test_installer_link_is_stable_and_zip_is_versioned(self):
        self.assertEqual(release.asset_names(self.version), self.names)
        self.assertEqual(release.asset_names("2.0.0")[0], "Wingsuit.dmg")
        self.assertIn("/download/v1.4.2/Wingsuit.dmg)", self.draft["body"].splitlines()[0])
        self.assertIn("Check for Updates…", self.draft["body"])
        self.assertIn("compact ZIP", self.draft["body"])
        self.assertIn("Bug fixes.", self.draft["body"])
        self.assertIn("ad-hoc", self.draft["body"])
        self.assertNotIn("ad-hoc", release.notes(self.version, "", notarized=True))
        self.verify()

    def test_missing_or_incomplete_assets_stop_publication(self):
        assets = self.draft["assets"]
        for i in range(len(assets)):
            with self.assertRaises(ValueError):
                self.verify(assets=assets[:i] + assets[i+1:])
        for change in ({"state": "new"}, {"digest": "sha256:wrong"}, {"name": "Other.dmg"}):
            with self.assertRaises(ValueError):
                self.verify(assets=[{**assets[0], **change}, *assets[1:]])

    def test_wrong_tag_target_release_type_or_link_stops_publication(self):
        for change in ({"tagName": "v1.4.1"}, {"targetCommitish": "def"}, {"isDraft": False},
                       {"isPrerelease": True}, {"body": "No installer link"}):
            with self.assertRaises(ValueError):
                self.verify(**change)

    def make_build(self, folder, *, full_changes=None, compact_changes=None):
        contents = "Wingsuit/Wingsuit.app/Contents/"
        shared = {
            "Wingsuit/Start here.txt": b"This build is signed with Developer ID and notarized by Apple.",
            contents + "Info.plist": plistlib.dumps({"CFBundleShortVersionString": self.version}),
            contents + "MacOS/Wingsuit": b"shell",
            contents + "Frameworks/libonnxruntime.dylib": b"re-signed library",
        }
        full = {**shared, contents + "Helpers/ollama": b"runtime", "__MACOSX/._file": b"fork"}
        manifest = {"Helpers/ollama": hashlib.sha256(b"runtime").hexdigest()}
        compact = {**shared, "Wingsuit/Reuse.json": json.dumps(manifest), "__MACOSX/._file": b"new fork"}
        (folder / "Wingsuit.dmg").write_bytes(b"installer")
        for name, files, changes in [(self.archive, full, full_changes), (self.compact, compact, compact_changes)]:
            with zipfile.ZipFile(folder / name, "w") as package:
                for path, data in {**files, **(changes or {})}.items():
                    if data is None:
                        continue
                    kind, data = data if isinstance(data, tuple) else (stat.S_IFREG, data)
                    item = zipfile.ZipInfo(path)
                    item.external_attr = (kind | 0o755) << 16
                    package.writestr(item, data)
            (folder / (name + ".sig")).write_bytes(base64.b64encode(name.encode()))
        for name in ("Wingsuit.dmg", self.archive, self.compact):
            digest = hashlib.sha256((folder / name).read_bytes()).hexdigest()
            (folder / (name + ".sha256")).write_text(f"{digest}  {name}\n")

    @patch.object(release.subprocess, "run")
    def test_checks_both_archives_and_their_own_signatures(self, run):
        verified = []

        def verify(args, check):
            self.assertTrue(check)
            name = args[args.index("-in") + 1].name
            self.assertEqual(args[args.index("-sigfile") + 1].read_bytes(), name.encode())
            verified.append(name)

        run.side_effect = verify
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            self.make_build(folder)
            hashes, notarized = release.check_build(folder, self.version)
            self.assertTrue(notarized)
            self.assertEqual(tuple(hashes), self.names)
            self.assertCountEqual(verified, [self.archive, self.compact])
            run.side_effect = [None, subprocess.CalledProcessError(1, "openssl")]
            with self.assertRaises(subprocess.CalledProcessError):
                release.check_build(folder, self.version)

    @patch.object(release.subprocess, "run")
    def test_invalid_checksums_stop_publication(self, run):
        for name in ("Wingsuit.dmg", self.archive, self.compact):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp)
                self.make_build(folder)
                (folder / (name + ".sha256")).write_text("invalid")
                with self.assertRaisesRegex(ValueError, "checksum"):
                    release.check_build(folder, self.version)

    @patch.object(release.subprocess, "run")
    def test_compact_must_reproduce_the_full_app(self, run):
        contents = "Wingsuit/Wingsuit.app/Contents/"
        manifest = "Wingsuit/Reuse.json"
        wrong_version = {contents + "Info.plist": plistlib.dumps({"CFBundleShortVersionString": "1.2.3"})}
        allowed = {"Helpers/ollama": hashlib.sha256(b"runtime").hexdigest()}
        disallowed = {**allowed, "MacOS/Wingsuit": hashlib.sha256(b"shell").hexdigest()}
        for full, compact in [
            ({}, {manifest: None}), ({}, {manifest: "{}"}), ({}, {manifest: json.dumps(allowed).ljust(1_048_577)}),
            ({}, {manifest: (stat.S_IFLNK, json.dumps(allowed))}),
            ({}, {manifest: json.dumps(disallowed), contents + "MacOS/Wingsuit": None}),
            ({}, {manifest: json.dumps({"Helpers/ollama": "0" * 64})}),
            ({}, {contents + "MacOS/Wingsuit": b"modified"}), ({}, {"extra": b"file"}),
            ({}, {contents + "MacOS/Wingsuit": None}), ({}, {contents + "Helpers/ollama": b"runtime"}),
            ({}, wrong_version), (wrong_version, wrong_version),
            ({contents + "Helpers/ollama": (stat.S_IFLNK, b"runtime")}, {}),
        ]:
            with self.subTest(full=list(full), compact=list(compact)), tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp)
                self.make_build(folder, full_changes=full, compact_changes=compact)
                with self.assertRaises(ValueError):
                    release.check_build(folder, self.version)
