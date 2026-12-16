"""Tests for scripts/launch/demo-setup.sh: the shoot's fake demo files.

Hermetic: HOME points at a temp dir, so nothing is written to the real ~/WingsuitTests.
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "demo-setup.sh"


def run(home: Path, *args: str) -> subprocess.CompletedProcess:
    env = {**os.environ, "HOME": str(home)}
    return subprocess.run([str(SCRIPT), *args], env=env, capture_output=True, text=True)


class DemoSetupTest(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp(prefix="wingsuit-demo-home-"))
        self.dest = self.home / "WingsuitTests" / "launch"

    def test_writes_the_demo_files_under_wingsuit_tests(self):
        r = run(self.home)
        self.assertEqual(r.returncode, 0, r.stderr)
        for name in ("offsite.html", "dates.txt", "plan.txt", "old-draft-1.txt", "old-draft-2.txt", "Launch notes.rtf"):
            self.assertTrue((self.dest / name).is_file(), name)
        page = (self.dest / "offsite.html").read_text()
        self.assertIn("Option 1", page)
        self.assertIn("Option 2", page)
        self.assertIn(">Send</button>", page)  # the risky word, so the countdown shows
        self.assertIn("return false", page)  # the form goes nowhere, even if pressed
        self.assertNotIn("http", page)  # no network requests
        self.assertEqual((self.dest / "dates.txt").read_text(), "")
        self.assertTrue((self.dest / "Launch notes.rtf").read_text().startswith("{\\rtf1"))

    def test_only_fake_names_and_example_addresses(self):
        run(self.home)
        text = " ".join(p.read_text() for p in self.dest.iterdir() if p.is_file())
        for token in text.replace("<", " ").replace(">", " ").replace('"', " ").split():
            if "@" in token:
                self.assertTrue(token.rstrip(".,;").endswith("@example.com"), token)

    def test_rerun_resets_the_state(self):
        run(self.home)
        (self.dest / "dates.txt").write_text("March 12-14")
        (self.dest / "Archive").mkdir()
        (self.dest / "old-draft-1.txt").rename(self.dest / "Archive" / "old-draft-1.txt")
        r = run(self.home)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual((self.dest / "dates.txt").read_text(), "")
        self.assertFalse((self.dest / "Archive").exists())
        self.assertTrue((self.dest / "old-draft-1.txt").exists())

    def test_dry_run_writes_nothing(self):
        r = run(self.home, "--dry-run")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("would", r.stdout)
        self.assertFalse(self.dest.exists())

    def test_refuses_a_folder_outside_wingsuit_tests(self):
        for bad in (str(self.home / "Documents"), str(self.home / "WingsuitTests"), "/tmp/x", str(self.home / "WingsuitTests/../x")):
            r = run(self.home, bad)
            self.assertNotEqual(r.returncode, 0, bad)
        self.assertFalse((self.home / "Documents").exists())


if __name__ == "__main__":
    unittest.main()
