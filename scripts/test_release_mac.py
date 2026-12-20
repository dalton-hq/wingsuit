"""Hermetic checks for the two routes into each stable Mac release."""
import unittest

from scripts import release_mac as release


class MacReleaseTests(unittest.TestCase):
    def setUp(self):
        self.version = "1.4.2"
        self.archive = "Wingsuit-1.4.2-macOS-arm64.zip"
        self.names = ("Wingsuit.dmg", "Wingsuit.dmg.sha256", self.archive,
                      self.archive + ".sha256", self.archive + ".sig")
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
