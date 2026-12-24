"""Hermetic checks for the installer and both update routes into each stable Mac release."""
import base64
import hashlib
import json
import os
from pathlib import Path
import plistlib
import stat
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from scripts import release_mac as release
from scripts import reuse_interim_onnx as onnx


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
            "body": release.notes(self.version, "Bug fixes."),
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
        self.assertIn("Developer ID", self.draft["body"])
        self.assertIn("permissions once more", self.draft["body"])
        self.verify()

    def test_interim_notes_disclose_both_permission_changes_and_must_survive_review(self):
        body = release.notes(self.version, "Bug fixes.", interim=True)
        self.assertIn("self-signed", body)
        self.assertIn("https://support.apple.com/en-us/102445", body)
        self.assertIn("permissions", body)
        self.assertIn("again when", body)
        self.assertNotIn("Signed with Developer ID", body)
        self.assertNotIn("notarized by Apple", body)
        release.check_draft({**self.draft, "body": body}, self.version, "abc", self.hashes, interim=True)
        for changed in [self.draft["body"], body.replace("self-signed", "signed"),
                        body + "\nSigned with Developer ID and notarized by Apple."]:
            with self.assertRaisesRegex(ValueError, "signing"):
                release.check_draft({**self.draft, "body": changed}, self.version, "abc", self.hashes,
                                    interim=True)
        with self.assertRaisesRegex(ValueError, "signing"):
            self.verify(body=body)

    @patch.object(release.subprocess, "run")
    @patch.object(release.subprocess, "check_output")
    @patch.object(release, "check_build")
    def test_interim_is_explicit_for_draft_and_publish(self, build, output, run):
        build.return_value = self.hashes
        with tempfile.TemporaryDirectory() as tmp, patch.object(release, "ROOT", Path(tmp)):
            info = Path(tmp) / "shell/Resources/Info.plist"
            info.parent.mkdir(parents=True)
            info.write_bytes(plistlib.dumps({"CFBundleShortVersionString": self.version}))
            draft = {**self.draft, "body": release.notes(self.version, "", interim=True)}
            for action in ["draft", "publish"]:
                output.side_effect = ["abc", "abc refs/tags/v1.4.2", "v1.4.1", json.dumps(draft)]
                with patch("sys.argv", ["release_mac.py", action, "--interim"]), patch("builtins.print"):
                    release.main()
                build.assert_called_with(Path(tmp) / "build/download/interim/v1.4.2", self.version, interim=True)
                if action == "draft":
                    self.assertEqual(run.call_args.kwargs["input"], draft["body"])
                else:
                    self.assertIn("edit", run.call_args.args[0])
            for flag in ["--unsigned", "--inter"]:
                with patch("sys.argv", ["release_mac.py", "publish", flag]), patch("sys.stderr"):
                    with self.assertRaises(SystemExit) as error:
                        release.main()
                    self.assertEqual(error.exception.code, 2)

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

    def test_packaging_never_silently_chooses_ad_hoc(self):
        with tempfile.TemporaryDirectory() as tmp:
            # Stop before the build even on a regression that accepts the missing flag.
            tool = Path(tmp) / "plutil"
            tool.write_text("#!/bin/sh\nexit 55\n")
            tool.chmod(0o755)
            result = subprocess.run([release.ROOT / "scripts/package-mac.sh"],
                                    env={"PATH": tmp + ":/usr/bin:/bin"}, text=True, capture_output=True)
            self.assertEqual(result.returncode, 2)
            self.assertIn("--notarize", result.stderr)
            self.assertIn("--unsigned", result.stderr)

    @patch.dict(os.environ, WINGSUIT_DEVELOPER_ID="Developer ID Application: Example (A123456789)")
    @patch.object(release.subprocess, "run")
    def test_release_checks_apple_signatures_even_when_start_here_claims_notarization(self, run):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            self.make_build(folder)
            # Both genuine ZIP signatures and the text file are insufficient for distribution.
            for tool, artifact in [("codesign", "Wingsuit.app"), ("codesign", "Wingsuit.dmg"),
                                   ("stapler", "Wingsuit.app"), ("stapler", "Wingsuit.dmg")]:
                def reject(args, check):
                    self.assertTrue(check)
                    if tool in [Path(a).name for a in args] and Path(args[-1]).name == artifact:
                        if tool == "codesign":
                            self.assertIn("A123456789", " ".join(map(str, args)))
                            self.assertIn("anchor apple generic", " ".join(map(str, args)))
                        raise subprocess.CalledProcessError(1, tool)
                run.side_effect = reject
                with self.subTest(tool=tool, artifact=artifact), self.assertRaises(subprocess.CalledProcessError):
                    release.check_build(folder, self.version)

    @patch.dict(os.environ, WINGSUIT_DEVELOPER_ID="Developer ID Application: Example (A123456789)")
    @patch.object(release.subprocess, "run")
    def test_release_compares_the_installer_and_updater_apps(self, run):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            self.make_build(folder)
            def reject_mixed_builds(args, check):
                if args[-1] == "--verify":
                    self.assertEqual(Path(args[1]).name, "Wingsuit.app")
                    self.assertEqual(args[2], folder / "Wingsuit.dmg")
                    self.assertTrue(check)
                    raise subprocess.CalledProcessError(1, "diff")
            run.side_effect = reject_mixed_builds
            with self.assertRaises(subprocess.CalledProcessError):
                release.check_build(folder, self.version)

    @patch.object(release.subprocess, "run")
    def test_interim_verifies_both_signatures_and_the_same_installer_contents(self, run):
        fingerprint = "A12CB" * 8
        marker = release.CONTENTS + "Resources/InterimSigner.sha1"
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            pin = folder / "InterimSigner.sha1"
            pin.write_bytes((fingerprint + "\n").encode())
            changes = {marker: pin.read_bytes()}
            self.make_build(folder, full_changes=changes, compact_changes=changes)
            def unpack(args, check):
                self.assertTrue(check)
                if args[0] == "/usr/bin/ditto":
                    with zipfile.ZipFile(args[-2]) as package:
                        package.extractall(args[-1])
            run.side_effect = unpack
            with patch.object(release, "INTERIM_PIN", pin):
                release.check_build(folder, self.version, interim=True)
            commands = [call.args[0] for call in run.call_args_list]
            self.assertEqual([Path(args[0]).name for args in commands],
                             ["openssl", "openssl", "ditto", "codesign", "codesign", "package-dmg.sh"])
            for args, name, identifier in [(commands[3], "Wingsuit.app", "dev.wingsuit.app"),
                                           (commands[4], "Wingsuit.dmg", "dev.wingsuit.app.dmg")]:
                self.assertEqual(args[-1].name, name)
                self.assertIn(f'certificate leaf = H"{fingerprint.lower()}"', args[-2])
                self.assertIn('certificate leaf[subject.CN] = "Wingsuit Interim"', args[-2])
                self.assertIn(f'identifier "{identifier}"', args[-2])
            self.assertEqual(commands[-1][-1], "--verify")
            with patch.dict(os.environ, WINGSUIT_DEVELOPER_ID="Developer ID Application: Example (A123456789)"):
                with self.assertRaisesRegex(ValueError, "InterimSigner"):
                    release.check_build(folder, self.version)

    @patch.object(release.subprocess, "run")
    def test_interim_requires_the_exact_pinned_certificate_in_the_signed_app(self, run):
        valid = b"ABC01" * 8 + b"\n"
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            pin = folder / "InterimSigner.sha1"
            for expected, included in [(valid, None), (valid, b"B" * 40 + b"\n"),
                                       (valid.lower(), valid.lower()), (valid + b"\n", valid + b"\n"),
                                       (valid[:-1], valid[:-1]), (b"Z" * 40 + b"\n", b"Z" * 40 + b"\n")]:
                pin.write_bytes(expected)
                def unpack(args, check):
                    if args[0] == "/usr/bin/ditto" and included:
                        marker = Path(args[-1]) / release.CONTENTS / "Resources/InterimSigner.sha1"
                        marker.parent.mkdir(parents=True)
                        marker.write_bytes(included)
                run.side_effect = unpack
                with self.subTest(expected=expected, included=included), patch.object(release, "INTERIM_PIN", pin):
                    with self.assertRaisesRegex(ValueError, "InterimSigner"):
                        release.check_signing(folder / self.archive, folder / "Wingsuit.dmg", interim=True)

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
    @patch.object(release, "check_signing")
    def test_checks_both_archives_and_their_own_signatures(self, check_signing, run):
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
            hashes = release.check_build(folder, self.version)
            check_signing.assert_called_once_with(folder / self.archive, folder / "Wingsuit.dmg", interim=False)
            self.assertEqual(tuple(hashes), self.names)
            self.assertCountEqual(verified, [self.archive, self.compact])
            run.side_effect = [None, subprocess.CalledProcessError(1, "openssl")]
            with self.assertRaises(subprocess.CalledProcessError):
                release.check_build(folder, self.version)
            self.assertEqual(check_signing.call_count, 1)

    @patch.object(release.subprocess, "run")
    def test_invalid_checksums_stop_publication(self, run):
        for name in ("Wingsuit.dmg", self.archive, self.compact):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp)
                self.make_build(folder)
                (folder / (name + ".sha256")).write_text("invalid")
                with self.assertRaisesRegex(ValueError, "checksum"):
                    release.check_build(folder, self.version)

    def test_only_an_omitted_onnx_library_can_supply_its_exact_signed_tail(self):
        path = release.CONTENTS + onnx.LIBRARY
        tail = bytes(range(256)) * 512
        library = b"executable" + tail
        reuse = {"Helpers/ollama": hashlib.sha256(b"runtime").hexdigest(),
                 onnx.LIBRARY: hashlib.sha256(library).hexdigest()}
        omitted = {path: None, release.REUSE: json.dumps(reuse)}
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)

            def check(changes, suffix):
                self.make_build(folder, full_changes={path: library},
                                compact_changes={**changes, "Wingsuit/ONNX.tail": suffix})
                with zipfile.ZipFile(folder / self.archive) as full, zipfile.ZipFile(folder / self.compact) as compact:
                    release.check_compact(full, compact)

            check(omitted, None)  # Older compact releases.
            check(omitted, tail)
            for invalid in [tail[:-1], tail + b"x", tail[::-1], (stat.S_IFLNK, tail)]:
                with self.assertRaises(ValueError):
                    check(omitted, invalid)
            with self.assertRaises(ValueError):
                check({path: library}, tail)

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


class SwiftToolsTests(unittest.TestCase):
    """scripts/swift-clt.sh on a stand-in tools folder. Nothing is compiled."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tools, self.work = Path(tmp.name, "tools"), Path(tmp.name, "work")
        self.api = self.tools / "usr/lib/swift/pm/ManifestAPI/PackageDescription.swiftmodule"
        for folder in (self.api, self.tools / "usr/include/swift", self.tools / "usr/bin", self.work):
            folder.mkdir(parents=True)
        self.interface("arm64-apple-macos.swiftinterface", "6.2.4")
        swiftc = self.tools / "usr/bin/swiftc"
        swiftc.write_text('#!/bin/bash\nprintf "%s\\n" "$@"\n')
        swiftc.chmod(0o755)

    def interface(self, name, version):
        self.api.joinpath(name).write_text(f"// swift-compiler-version: Apple Swift version {version}\n")

    def wrapper(self):
        script = Path(__file__).with_name("swift-clt.sh")
        return subprocess.run([script, self.work, self.tools], check=True, text=True,
                              capture_output=True).stdout.strip()

    def test_matching_tools_are_used_as_they_are(self):
        self.assertEqual(self.wrapper(), "")
        self.interface("arm64-apple-macos.private.swiftinterface", "6.2.4")
        self.assertEqual(self.wrapper(), "")

    def test_a_leftover_interface_is_passed_over_for_the_current_one(self):
        self.interface("arm64-apple-macos.private.swiftinterface", "5.10")
        args = subprocess.run([self.wrapper(), "a b.swift"], check=True, text=True,
                              capture_output=True).stdout.splitlines()
        self.assertEqual(args[0], "-I")
        clean = Path(args[1], "PackageDescription.swiftmodule")
        self.assertEqual([p.name for p in clean.iterdir()], ["arm64-apple-macos.swiftinterface"])
        self.assertIn("6.2.4", next(clean.iterdir()).read_text())
        self.assertEqual(args[-1], "a b.swift")

    def test_a_leftover_module_map_is_hidden(self):
        stale = self.tools / "usr/include/swift/module.modulemap"
        stale.write_text("module SwiftBridging {}")
        args = subprocess.run([self.wrapper()], check=True, text=True,
                              capture_output=True).stdout.splitlines()
        overlay = json.loads(Path(args[args.index("-vfsoverlay") + 1]).read_text())
        self.assertEqual(overlay["roots"][0]["name"], str(stale))
        self.assertEqual(Path(overlay["roots"][0]["external-contents"]).read_text(), "")
        self.assertEqual(stale.read_text(), "module SwiftBridging {}")


class InterimRuntimeTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.zip = root / "previous full.zip"
        self.current = root / onnx.LIBRARY
        self.current.parent.mkdir()
        self.current.write_bytes(b"runtime:new")
        self.current.chmod(0o755)
        self.marker = release.INTERIM_PIN.read_bytes()
        self.archive()
        env = patch.dict(os.environ, {"WINGSUIT_PREVIOUS_INTERIM_ZIP": str(self.zip)})
        env.start()
        self.addCleanup(env.stop)
        self.verified = []
        fake = patch.object(subprocess, "run", side_effect=self.codesign)
        self.run_tool = fake.start()
        self.addCleanup(fake.stop)

    def archive(self, kind=stat.S_IFREG, data=b"runtime:old"):
        with zipfile.ZipFile(self.zip, "w") as package:
            for path, content, mode in [(onnx.LIBRARY, data, kind),
                                        ("Resources/InterimSigner.sha1", self.marker, stat.S_IFREG)]:
                item = zipfile.ZipInfo(release.CONTENTS + path)
                item.external_attr = (mode | 0o755) << 16
                package.writestr(item, content)

    def codesign(self, args, *, check, **kwargs):
        self.assertTrue(check)
        self.assertEqual(args[0], "/usr/bin/codesign")
        library = Path(args[-1])
        if args[1] == "--remove-signature":
            self.assertNotEqual(library, self.current)
            library.write_bytes(library.read_bytes().split(b":")[0])
        else:
            self.assertIn("--verify", args)
            self.assertIn("--strict", args)
            self.assertIn('identifier "dev.wingsuit.app.libonnxruntime"', args[-2])
            self.assertIn('certificate leaf = H"' + self.marker.decode().strip().lower() + '"', args[-2])
            self.verified.append(library.read_bytes())
            if library.read_bytes().endswith(b":untrusted"):
                raise subprocess.CalledProcessError(1, args)

    def test_reuses_only_identical_code_and_checks_final_signed_digest(self):
        self.assertFalse(onnx.can_omit(self.current, interim=True, notarize=False))
        self.assertTrue(onnx.reuse(self.current))
        self.assertIn(b"runtime:old", self.verified)
        self.assertIn(b"runtime:new", self.verified)
        self.assertEqual(self.current.read_bytes(), b"runtime:old")
        self.assertEqual(self.current.stat().st_mode & 0o777, 0o755)
        self.assertTrue(onnx.can_omit(self.current, interim=True, notarize=False))
        self.current.write_bytes(b"Runtime:new")
        self.assertFalse(onnx.reuse(self.current))
        self.assertEqual(self.current.read_bytes(), b"Runtime:new")
        self.assertFalse(onnx.can_omit(self.current, interim=True, notarize=False))

    def test_refuses_untrusted_archive_without_changing_staged_file(self):
        self.archive(data=b"runtime:untrusted")
        with self.assertRaises(subprocess.CalledProcessError):
            onnx.reuse(self.current)
        self.archive(kind=stat.S_IFLNK)
        with self.assertRaises(ValueError):
            onnx.reuse(self.current)
        self.marker = b"X" * 40 + b"\n"
        self.archive()
        with self.assertRaisesRegex(ValueError, "InterimSigner"):
            onnx.reuse(self.current)
        self.assertEqual(self.current.read_bytes(), b"runtime:new")

    def test_opt_in_requires_absolute_path_and_only_applies_to_interim(self):
        os.environ["WINGSUIT_PREVIOUS_INTERIM_ZIP"] = "relative.zip"
        self.assertTrue(onnx.can_omit(self.current, interim=False, notarize=False))
        self.assertFalse(onnx.can_omit(self.current, interim=False, notarize=True))
        with self.assertRaisesRegex(ValueError, "absolute"):
            onnx.reuse(self.current)
        del os.environ["WINGSUIT_PREVIOUS_INTERIM_ZIP"]
        self.assertFalse(onnx.can_omit(self.current, interim=True, notarize=False))
        self.run_tool.assert_not_called()
