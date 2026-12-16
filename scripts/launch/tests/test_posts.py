"""The launch posts fit their platforms and say nothing they mustn't.

Posts are fenced blocks in docs/launch: ```post (one X post), ```alt (X alt text), ```title
(a Reddit title) and ```reddit (a Reddit body or comment).
"""

import re
import unittest
from pathlib import Path

DOCS = Path(__file__).resolve().parents[3] / "docs" / "launch"
X_POST = DOCS / "x-post.md"
REDDIT = DOCS / "reddit-post.md"
SHOOT = DOCS / "shoot-plan.md"

URL = re.compile(r"<repo-url>[^\s]*|https?://\S+")


def x_length(text: str) -> int:
    """X's weighted length: a link is 23, most Latin text and punctuation is 1, the rest 2."""
    text = URL.sub("x" * 23, text)
    n = 0
    for ch in text:
        c = ord(ch)
        light = (
            c <= 0x10FF
            or 0x2000 <= c <= 0x200D
            or 0x2010 <= c <= 0x201F
            or 0x2032 <= c <= 0x2037
        )
        n += 1 if light else 2
    return n


def blocks(path: Path, kind: str) -> list[str]:
    return re.findall(rf"^```{kind}\n(.*?)\n```$", path.read_text(), re.M | re.S)


class XLengthTest(unittest.TestCase):
    def test_links_count_as_23(self):
        self.assertEqual(x_length("<repo-url>"), 23)
        self.assertEqual(x_length("see https://example.com/a/b"), 4 + 23)

    def test_emoji_and_arrows_count_double(self):
        self.assertEqual(x_length("a→b"), 4)
        self.assertEqual(x_length("a · b – c"), 9)


class XPostTest(unittest.TestCase):
    def test_there_is_a_main_post_and_a_thread(self):
        self.assertGreaterEqual(len(blocks(X_POST, "post")), 4)

    def test_every_post_fits_in_280(self):
        for text in blocks(X_POST, "post"):
            with self.subTest(text=text[:40]):
                self.assertLessEqual(x_length(text), 280)

    def test_alt_text_fits_in_1000(self):
        alts = blocks(X_POST, "alt")
        self.assertTrue(alts)
        for text in alts:
            self.assertLessEqual(len(text), 1000)

    def test_the_main_post_links_the_repo(self):
        self.assertIn("<repo-url>", blocks(X_POST, "post")[0])


class RedditTest(unittest.TestCase):
    def test_titles_fit_in_300(self):
        titles = blocks(REDDIT, "title")
        self.assertGreaterEqual(len(titles), 3)
        for t in titles:
            self.assertLessEqual(len(t), 300)

    def test_drafts_exist_for_sideproject_and_rust(self):
        text = REDDIT.read_text()
        self.assertIn("r/SideProject", text)
        self.assertIn("r/rust", text)
        self.assertGreaterEqual(len(blocks(REDDIT, "reddit")), 4)

    def test_tells_the_user_to_rewrite_them(self):
        self.assertRegex(REDDIT.read_text(), r"(?i)in your own words")

    def test_every_draft_discloses_the_ai_assisted_build(self):
        for text in blocks(REDDIT, "reddit"):
            if text.startswith("Author here") or len(text) > 400:
                with self.subTest(text=text[:40]):
                    self.assertRegex(text, r"Claude")


class NothingTheyMustNotSayTest(unittest.TestCase):
    FILES = (X_POST, REDDIT, SHOOT)

    def test_no_paid_version_or_monetization(self):
        banned = re.compile(
            r"(?i)\b(paid|pricing|price[sd]?|tiers?|subscriptions?|moneti[sz]\w*|premium|pro plan)\b"
        )
        for path in self.FILES:
            for i, line in enumerate(path.read_text().splitlines(), 1):
                with self.subTest(file=path.name, line=i):
                    self.assertIsNone(banned.search(line), line)

    def test_no_real_email_addresses(self):
        email = re.compile(r"[\w.+-]+@[\w-]+\.[\w.]+")
        for path in self.FILES:
            for found in email.findall(path.read_text()):
                with self.subTest(file=path.name):
                    self.assertTrue(found.endswith("@example.com"), found)

    def test_placeholders_not_real_urls_for_the_repo(self):
        for path in (X_POST, REDDIT):
            text = path.read_text()
            self.assertIn("<repo-url>", text)
            self.assertNotIn("<REPO_URL>", text)
            self.assertNotRegex(text, r"github\.com/(?!<github-user>)[A-Za-z0-9-]+/wingsuit")

    def test_no_leftover_conditionals_from_the_old_plan(self):
        for path in (X_POST, REDDIT):
            self.assertNotIn("[IF L6]", path.read_text())
            for kind in ("post", "alt", "title", "reddit"):
                for text in blocks(path, kind):
                    self.assertNotRegex(text, r"(?i)filmed (this|it) (video )?myself")


if __name__ == "__main__":
    unittest.main()
