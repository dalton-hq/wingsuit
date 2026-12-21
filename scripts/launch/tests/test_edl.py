"""Unit tests for scripts/launch/edl.py: the edit list, the beat grid, speed and captions.

Pure Python: no ffmpeg, no files beyond a temp dir.
"""

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import edl  # noqa: E402


def footage(name="s", bars=1, **kw):
    shot = {"name": name, "bars": bars, "src": "take.mov", "in": 0.0}
    shot.update(kw)
    return shot


def card(name="end", bars=1, **kw):
    shot = {"name": name, "bars": bars, "card": {"lines": [{"text": "Wingsuit", "style": "title"}]}}
    shot.update(kw)
    return shot


def plan(shots, **kw):
    data = {"bpm": 128, "bars": 16, "fps": 60, "music": "music.wav", "out": "out/launch", "shots": shots}
    data.update(kw)
    return edl.parse(data, Path("/edits"))


def sixteen_bars(*first):
    """`first` shots, then 1-bar footage shots up to 16 bars."""
    used = sum(s.get("bars", 0) + s.get("beats", 0) / 4 for s in first)
    rest = [footage(f"fill{i}") for i in range(int(16 - used))]
    return list(first) + rest


class GridTest(unittest.TestCase):
    def test_128_bpm_bars_are_1_875_s_and_16_bars_are_30_s(self):
        p = plan(sixteen_bars())
        self.assertAlmostEqual(p.beat, 0.46875)
        self.assertAlmostEqual(p.bar, 1.875)
        self.assertAlmostEqual(p.length, 30.0)
        self.assertEqual(p.frames, 1800)

    def test_shots_start_on_bar_lines_and_frames_are_contiguous(self):
        p = plan(sixteen_bars(footage("two", bars=2)))
        self.assertEqual([s.start for s in p.shots[:3]], [0.0, 3.75, 5.625])
        self.assertEqual(p.shots[0].frame_start, 0)
        for a, b in zip(p.shots, p.shots[1:]):
            self.assertEqual(a.frame_end, b.frame_start)
        self.assertEqual(p.shots[-1].frame_end, 1800)
        # A cut lands within half a frame of its bar line (1.875 s = 112.5 frames at 60 fps).
        for s in p.shots:
            self.assertLessEqual(abs(s.frame_start / 60 - s.start), 0.5 / 60 + 1e-9)

    def test_beats_allow_cuts_inside_a_bar(self):
        p = plan(sixteen_bars(footage("a", bars=0, beats=6), footage("b", bars=0, beats=2)))
        self.assertAlmostEqual(p.shots[1].start, 6 * 0.46875)
        self.assertAlmostEqual(p.shots[2].start, 3.75)

    def test_the_shots_must_fill_the_length_exactly(self):
        with self.assertRaisesRegex(edl.EditError, "15 bars.*16"):
            plan([footage(f"s{i}") for i in range(15)])

    def test_another_tempo_changes_the_grid(self):
        p = plan([footage(f"s{i}") for i in range(15)], bpm=120, bars=15)
        self.assertAlmostEqual(p.bar, 2.0)
        self.assertAlmostEqual(p.length, 30.0)


class FitTest(unittest.TestCase):
    def test_trim_plays_real_time_from_in(self):
        p = plan(sixteen_bars(footage("hook", **{"in": 3.2})))
        s = p.shots[0]
        self.assertEqual(s.fit, "trim")
        self.assertEqual(len(s.pieces), 1)
        self.assertAlmostEqual(s.pieces[0].src_start, 3.2)
        self.assertAlmostEqual(s.pieces[0].src_end, 3.2 + 1.875)
        self.assertAlmostEqual(s.pieces[0].speed, 1.0)
        self.assertFalse(s.sped_up)

    def test_trim_refuses_too_little_source(self):
        with self.assertRaisesRegex(edl.EditError, "hook.*1.000 s of source.*1.875"):
            plan(sixteen_bars(footage("hook", **{"in": 2.0, "out": 3.0})))

    def test_hold_freezes_the_last_frame_when_the_source_is_short(self):
        p = plan(sixteen_bars(footage("hold", fit="hold", **{"in": 2.0, "out": 3.0})))
        piece = p.shots[0].pieces[0]
        self.assertAlmostEqual(piece.src_end - piece.src_start, 1.0)
        self.assertAlmostEqual(piece.out_dur, 1.0)
        self.assertAlmostEqual(p.shots[0].hold, 0.875)

    def test_speed_plays_the_whole_range_at_one_constant_speed(self):
        p = plan(sixteen_bars(footage("wait", bars=2, fit="speed", **{"in": 10.0, "out": 17.5})))
        s = p.shots[0]
        self.assertEqual(len(s.pieces), 1)
        self.assertAlmostEqual(s.pieces[0].speed, 2.0)
        self.assertTrue(s.sped_up)

    def test_speed_over_the_limit_is_refused(self):
        with self.assertRaisesRegex(edl.EditError, "wait.*2.40x.*max_speed 2.0"):
            plan(sixteen_bars(footage("wait", fit="speed", **{"in": 0.0, "out": 4.5})))

    def test_the_limit_can_be_raised_in_the_edit_list(self):
        p = plan(sixteen_bars(footage("wait", fit="speed", **{"in": 0.0, "out": 4.5})), max_speed=3.0)
        self.assertAlmostEqual(p.shots[0].pieces[0].speed, 2.4)

    def test_ramp_starts_and_ends_near_real_time_and_uses_all_the_source(self):
        p = plan(sixteen_bars(footage("ramp", bars=2, fit="ramp", **{"in": 5.0, "out": 10.625})))
        s = p.shots[0]
        out_total = sum(x.out_dur for x in s.pieces)
        src_total = sum(x.src_end - x.src_start for x in s.pieces)
        self.assertAlmostEqual(out_total, 3.75, places=9)
        self.assertAlmostEqual(src_total, 5.625, places=9)
        self.assertAlmostEqual(s.pieces[0].src_start, 5.0)
        self.assertAlmostEqual(s.pieces[-1].src_end, 10.625)
        for a, b in zip(s.pieces, s.pieces[1:]):
            self.assertAlmostEqual(a.src_end, b.src_start)
        self.assertLess(s.pieces[0].speed, 1.1)
        self.assertLess(s.pieces[-1].speed, 1.1)
        peak = max(x.speed for x in s.pieces)
        self.assertAlmostEqual(peak, 2.0, delta=0.05)  # 1.5x on average -> a 2x peak
        self.assertTrue(s.sped_up)

    def test_ramp_peak_over_the_limit_is_refused(self):
        with self.assertRaisesRegex(edl.EditError, "ramp.*peak"):
            plan(sixteen_bars(footage("ramp", fit="ramp", **{"in": 0.0, "out": 3.5})))

    def test_ramp_needs_more_source_than_screen_time(self):
        with self.assertRaisesRegex(edl.EditError, "ramp.*more source"):
            plan(sixteen_bars(footage("ramp", fit="ramp", **{"in": 0.0, "out": 1.0})))

    def test_unknown_fit_is_refused(self):
        with self.assertRaisesRegex(edl.EditError, "fit"):
            plan(sixteen_bars(footage("x", fit="stretchy")))


class SourceTest(unittest.TestCase):
    def test_relative_sources_resolve_against_the_edit_list(self):
        p = plan(sixteen_bars(footage("a", src="raw/take-1.mov")))
        self.assertEqual(p.shots[0].src, Path("/edits/raw/take-1.mov"))
        self.assertEqual(p.music, Path("/edits/music.wav"))
        self.assertEqual(p.out, Path("/edits/out/launch"))

    def test_crop_must_be_four_numbers(self):
        with self.assertRaisesRegex(edl.EditError, "crop"):
            plan(sixteen_bars(footage("a", crop=[0, 0, 100])))

    def test_a_shot_is_footage_or_a_card(self):
        with self.assertRaisesRegex(edl.EditError, "both"):
            plan(sixteen_bars(dict(card(), src="x.mov", **{"in": 0})))
        with self.assertRaisesRegex(edl.EditError, "src or card"):
            plan(sixteen_bars({"name": "empty", "bars": 1}))

    def test_cards_need_lines(self):
        with self.assertRaisesRegex(edl.EditError, "lines"):
            plan(sixteen_bars({"name": "c", "bars": 1, "card": {"lines": []}}))

    def test_vars_fill_placeholders_in_cards_and_captions(self):
        c = card(card={"lines": [{"text": "{repo_url}", "style": "url"}]})
        f = footage("f", captions=[{"text": "see {repo_url}"}])
        p = plan(sixteen_bars(c, f), vars={"repo_url": "<repo-url>"})
        self.assertEqual(p.shots[0].card["lines"][0]["text"], "<repo-url>")
        self.assertEqual(p.captions[0].text, "see <repo-url>")
        p = plan(sixteen_bars(c, f), vars={"repo_url": "<repo-url>"}, overrides={"repo_url": "github.com/x/wingsuit"})
        self.assertEqual(p.captions[0].text, "see github.com/x/wingsuit")


class CaptionTest(unittest.TestCase):
    def test_caption_times_are_beats_from_the_shot_start(self):
        shots = sixteen_bars(
            footage("a", bars=2, captions=[{"text": "one", "at": 1}, {"text": "two", "at": 4, "until": 7}])
        )
        p = plan(shots)
        first, second = p.captions
        self.assertAlmostEqual(first.start, 0.46875)
        self.assertAlmostEqual(first.end, 1.875)  # runs to the next caption
        self.assertAlmostEqual(second.start, 1.875)
        self.assertAlmostEqual(second.end, 7 * 0.46875)

    def test_a_lone_caption_runs_to_the_end_of_its_shot(self):
        p = plan(sixteen_bars(footage("x"), footage("a", bars=2, captions=[{"text": "hi"}])))
        self.assertAlmostEqual(p.captions[0].start, 1.875)
        self.assertAlmostEqual(p.captions[0].end, 5.625)

    def test_captions_must_stay_inside_their_shot(self):
        with self.assertRaisesRegex(edl.EditError, "inside"):
            plan(sixteen_bars(footage("a", captions=[{"text": "x", "at": 2, "until": 5}])))

    def test_captions_must_not_overlap(self):
        with self.assertRaisesRegex(edl.EditError, "overlap"):
            plan(sixteen_bars(footage("a", bars=2, captions=[{"text": "x", "at": 0, "until": 5}, {"text": "y", "at": 4}])))

    def test_srt_lists_each_caption(self):
        p = plan(sixteen_bars(footage("a", bars=2, captions=[{"text": "reply to Dana", "label": "You typed"}])))
        self.assertEqual(
            edl.srt(p.captions),
            "1\n00:00:00,000 --> 00:00:03,750\nreply to Dana\n",
        )

    def test_srt_rounds_to_milliseconds(self):
        cap = edl.Caption(text="x", label=None, start=61.0004, end=3725.5, position="top")
        self.assertIn("00:01:01,000 --> 01:02:05,500", edl.srt([cap]))


class LoadTest(unittest.TestCase):
    def test_load_reads_json_next_to_its_sources(self):
        tmp = Path(tempfile.mkdtemp())
        (tmp / "edit.json").write_text(
            '{"bpm":128,"bars":16,"fps":30,"music":"m.wav","out":"o","shots":['
            + ",".join('{"name":"s%d","bars":1,"src":"t.mov","in":0}' % i for i in range(16))
            + "]}"
        )
        p = edl.load(tmp / "edit.json")
        self.assertEqual(p.fps, 30)
        self.assertEqual(p.frames, 900)
        self.assertEqual(p.shots[0].src, tmp / "t.mov")

    def test_load_names_the_file_on_bad_json(self):
        tmp = Path(tempfile.mkdtemp())
        (tmp / "bad.json").write_text("{")
        with self.assertRaisesRegex(edl.EditError, "bad.json"):
            edl.load(tmp / "bad.json")


class LaunchEditListTest(unittest.TestCase):
    """docs/launch/edit-list.json, the real cut: it must stay valid while it is edited."""

    def test_the_launch_edit_list_fills_16_bars_and_ends_on_the_card(self):
        path = Path(__file__).resolve().parents[3] / "docs" / "launch" / "edit-list.json"
        p = edl.load(path)
        self.assertAlmostEqual(p.length, 30.0)
        self.assertEqual(len(p.shots), 9)
        self.assertEqual(p.shots[-1].kind, "card")
        self.assertAlmostEqual(p.shots[-1].start, 28.125)  # the music's last hit
        self.assertEqual(p.music, path.parent / "media" / "music.wav")
        self.assertEqual("github.com/dalton-hq/wingsuit", p.shots[-1].card["lines"][-1]["text"])
        for c in p.captions:
            self.assertLessEqual(len(c.text), 80, c.text)  # readable at phone width


if __name__ == "__main__":
    unittest.main()
