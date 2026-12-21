"""Tests for scripts/launch/shoot.py and takes.toml: the one-command shoot.

Hermetic: a stub `wingsuit` prints canned JSON lines, a fake key-poster posts nothing, a fake
recorder writes an ffmpeg test pattern, the clock is fake, HOME is a temp dir and `open` is never
run. Nothing is recorded, no app is driven, no network is used. The full run cuts a real 16:9 and
1:1 MP4 (about a minute); it skips without ffmpeg, numpy or Pillow.
"""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
LAUNCH = HERE.parent
REPO = LAUNCH.parent.parent
sys.path.insert(0, str(LAUNCH))

import shoot  # noqa: E402

FIX = HERE / "fixtures"
STUB = FIX / "stub-wingsuit"
FAKE_KP = FIX / "fake-key-poster"
BEAT = 60 / 128

FULL_REQUEST = "put offsite dates in dates.txt and archive both drafts in WingsuitTests/launch"
CANNED = {
    FULL_REQUEST: [
        {"task": "put the offsite dates in dates.txt", "outcome": "asked", "reason": "answered"},
        {"task": "archive my old drafts", "outcome": "done", "action": "click", "label": "New Folder", "n": 1, "changed": True},
        {"task": "move the old drafts", "outcome": "cancelled"},
    ],
    "1": [{"task": "1", "outcome": "done", "action": "type", "label": "dates.txt", "n": 1, "changed": True}],
    "stop": [{"task": "stop", "outcome": "stopped"}],
    "how do I make this a PDF?": [{"task": "how do I make this a PDF?", "outcome": "done", "action": "show", "label": "Export as PDF", "n": 1}],
    "just do it": [{"task": "just do it", "outcome": "done", "action": "click", "label": "Save", "n": 1, "changed": True}],
    "open Calculator": [{"task": "open Calculator", "outcome": "done", "action": "open", "label": "Calculator", "n": 1}],
    "write March 12 to 14, Lisbon in dates.txt": [{"task": "write", "outcome": "done", "action": "type", "label": "dates.txt", "n": 1}],
    "make an Archive folder in WingsuitTests launch and move both old drafts into it": [
        {"task": "make Archive", "outcome": "done", "action": "click", "label": "New Folder", "n": 1}
    ],
    "rename plan.txt to launch-plan.txt": [{"task": "rename", "outcome": "done", "action": "type", "label": "launch-plan.txt", "n": 1}],
    "show the ruler in TextEdit": [{"task": "ruler", "outcome": "done", "action": "menu", "label": "Show Ruler", "n": 1}],
    "what's the second step in launch-plan.txt?": [{"task": "question", "outcome": "done", "answer": "cut it to 30 seconds"}],
}


def printed_words(canned: dict) -> set[str]:
    words = set()
    for lines in canned.values():
        for ln in lines:
            for v in ln.values():
                words.update(str(v).lower().split())
    return words


class Fakes:
    """A temp HOME, a fake `run` that logs every command and never runs `open`, and canned lines."""

    def __init__(self, canned=CANNED):
        self.tmp = Path(tempfile.mkdtemp(prefix="wingsuit-shoot-"))
        self.home = self.tmp / "home"
        self.home.mkdir()
        self.lines = self.tmp / "lines.json"
        self.lines.write_text(json.dumps(canned))
        self.stub_log = self.tmp / "stub.log"
        self.kp_log = self.tmp / "kp.log"
        self.commands: list[list[str]] = []
        self.said: list[str] = []
        self.pgrep = 0
        self.alerts = ""
        self.alert_text = ""
        self.osascript = 0
        self.trusted = "true"
        self.environ = {"STUB_LINES": str(self.lines), "STUB_LOG": str(self.stub_log), "KP_LOG": str(self.kp_log)}

    def run(self, cmd, env=None):
        self.commands.append(list(cmd))
        name = Path(cmd[0]).name
        if name == "open":
            return 0, ""
        if name == "pgrep":
            return self.pgrep, ""
        if name == "osascript":
            if cmd[-1].strip().endswith("$.AXIsProcessTrusted()"):
                return 0, self.trusted
            if "AXIsProcessTrusted" in cmd[-1]:
                return 0, self.alert_text
            return self.osascript, self.alerts
        return shoot.sh(cmd, env={**os.environ, **self.environ, **(env or {})})

    def env(self, clock=None, **kw) -> shoot.Env:
        args = dict(
            repo=REPO,
            home=self.home,
            wingsuit=str(STUB),
            key_poster=str(FAKE_KP),
            raw_dir=self.tmp / "raw",
            clock=clock or shoot.FakeClock(),
            run=self.run,
            ask=lambda prompt: "",
            say=self.said.append,
            disk_free_gb=lambda p: 50.0,
            label=lambda: "T1",
        )
        args.update(kw)
        return shoot.Env(**args)


class TakesFileTest(unittest.TestCase):
    def test_both_sets_parse_and_match_their_edit_lists(self):
        takes = shoot.load_takes()
        self.assertEqual(set(takes.sets), {"full", "simple"})
        for name in takes.sets:
            shots = shoot.check_set(takes, name)
            self.assertTrue(shots, name)

    def test_the_full_set_uses_the_sample_folder(self):
        takes = shoot.load_takes()
        words = [s.say or s.you_type for tid in takes.sets["full"].takes for s in takes.takes[tid].steps if s.say or s.you_type]
        self.assertEqual(words, [FULL_REQUEST, "1", "stop", "how do I make this a PDF?", "just do it"])

    def test_stop_cues_only_rely_on_pending_work(self):
        takes = shoot.load_takes()
        for t in takes.takes.values():
            for step in t.steps:
                if step.you_type == "stop":
                    self.assertIn("pending", step.cue)
        self.assertIn("immediately", shoot.PRIVACY)

    def test_answers_and_stops_are_typed_in_the_pill_by_you(self):
        # wingsuit do sends a tagged task: it never answers an open ask, and its "stop" is refused
        # ("Say that to Wingsuit yourself."), so those are yours to type, on a cue.
        takes = shoot.load_takes()
        for tid in takes.sets["full"].takes:
            for st in takes.takes[tid].steps:
                if st.say:
                    self.assertNotIn(st.say.strip().lower(), ("1", "2", "stop", "just do it", "cancel"))
                if st.you_type:
                    self.assertTrue(st.cue, st)

    def test_takes_with_keys_or_teach_mode_name_the_app_in_front(self):
        takes = shoot.load_takes()
        self.assertEqual(takes.takes["full-1"].front, "com.apple.Stickies")
        self.assertEqual(takes.takes["full-2"].front, "com.apple.TextEdit")
        for t in takes.takes.values():
            for s in t.steps:
                if s.keys:
                    self.assertEqual(s.frontmost, t.front, t.id)

    def test_windows_open_in_the_background_except_teach_mode(self):
        takes = shoot.load_takes()
        fronts = [(t.id, w.app) for t in takes.takes.values() for w in t.windows if w.front]
        self.assertEqual(fronts, [("full-2", "TextEdit")])

    def test_the_simple_set_never_answers_or_stops(self):
        takes = shoot.load_takes()
        for tid in takes.sets["simple"].takes:
            for s in takes.takes[tid].steps:
                self.assertIsNone(s.cue, s)
                self.assertNotIn(s.say, ("1", "stop"))

    def _bad(self, toml: str, edit: dict | None = None) -> str:
        tmp = Path(tempfile.mkdtemp())
        (tmp / "edit.json").write_text(json.dumps(edit or {"shots": [{"bars": 15, "src": "x"}, {"bars": 1, "card": {}}]}))
        (tmp / "t.toml").write_text('[set.s]\nedit_list = "edit.json"\ntakes = ["a"]\n' + toml)
        with self.assertRaises(shoot.TakesError) as cm:
            t = shoot.load_takes(tmp / "t.toml", repo=tmp)
            shoot.check_set(t, "s")
        return str(cm.exception)

    def test_mistakes_are_named(self):
        self.assertIn("unknown keys", self._bad('[take.a]\nsrc = "t"\n[[take.a.step]]\nsya = "hi"\n'))
        self.assertIn("frontmost", self._bad('[take.a]\nsrc = "t"\n[[take.a.step]]\nkeys = ["esc-esc"]\nshot = 1\n'))
        self.assertIn("card", self._bad('[take.a]\nsrc = "t"\n[[take.a.step]]\nsay = "hi"\nshot = 2\n'))
        self.assertIn("a step must start it", self._bad('[take.a]\nsrc = "t"\n[[take.a.step]]\nsay = "hi"\n'))
        self.assertIn(
            "started twice",
            self._bad('[take.a]\nsrc = "t"\n[[take.a.step]]\nsay = "hi"\nshot = 1\n[[take.a.step]]\nsay = "yo"\nshot = 1\n'),
        )
        self.assertIn("no take called", self._bad(""))


class StageTest(unittest.TestCase):
    def test_take_3_starts_with_the_drafts_already_archived(self):
        f = Fakes()
        takes = shoot.load_takes()
        shoot.set_stage(takes.takes["full-3"], f.env())
        demo = f.home / "WingsuitTests" / "launch"
        self.assertTrue((demo / "Archive" / "old-draft-1.txt").is_file())
        self.assertTrue((demo / "Archive" / "old-draft-2.txt").is_file())
        self.assertFalse((demo / "mkdir").exists())

    def test_prepare_stays_inside_the_demo_folder(self):
        tmp = Path(tempfile.mkdtemp())
        (tmp / "edit.json").write_text(json.dumps({"shots": [{"bars": 15, "src": "x"}, {"bars": 1, "card": {}}]}))
        (tmp / "t.toml").write_text(
            '[set.s]\nedit_list = "edit.json"\ntakes = ["a"]\n[take.a]\nsrc = "t"\nprepare = [{ mkdir = "../out" }]\n'
            '[[take.a.step]]\nsay = "hi"\nshot = 1\n'
        )
        with self.assertRaises(shoot.TakesError):
            shoot.load_takes(tmp / "t.toml", repo=tmp)


class LineTextTest(unittest.TestCase):
    def test_only_the_lines_own_words(self):
        self.assertEqual(shoot.line_text({"outcome": "done", "action": "click", "label": "Send"}), "click Send")
        self.assertEqual(shoot.line_text({"outcome": "blocked", "reason": "I couldn't find it"}), "I couldn't find it")
        self.assertEqual(shoot.line_text({"outcome": "stopped"}), "Stopped")
        self.assertEqual(shoot.line_text({"outcome": "asked", "reason": "answered"}), "Asked")
        self.assertEqual(shoot.line_text({"outcome": "done", "answer": "Lisbon"}), "Lisbon")
        self.assertIsNone(shoot.line_text({"outcome": "done"}))


class PreflightTest(unittest.TestCase):
    def setUp(self):
        self.f = Fakes()
        (self.f.tmp / "repo" / "docs" / "launch" / "media").mkdir(parents=True)
        self.music = self.f.tmp / "repo" / "docs" / "launch" / "media" / "music.wav"
        self.music.write_bytes(b"RIFF")

    def checks(self, **kw):
        env = self.f.env(**kw)
        env.repo = self.f.tmp / "repo"
        with mock.patch.dict(os.environ, self.f.environ):
            return {c.name: c for c in shoot.preflight(env, "screencapture")}

    def test_all_ready(self):
        c = self.checks()
        for name in ("app", "doctor", "alert", "disk", "music", "recorder", "keys"):
            self.assertEqual(c[name].status, "ok", c[name].line)

    def test_the_app_not_running(self):
        self.f.pgrep = 1
        self.assertEqual(self.checks()["app"].status, "fix")

    def test_doctor_failing_says_why(self):
        with mock.patch.dict(os.environ, {"STUB_DOCTOR": "1"}):
            c = self.checks()["doctor"]
        self.assertEqual(c.status, "fix")
        self.assertIn("the driver isn't running", c.line)

    def test_a_system_alert_is_read_as_text(self):
        self.f.alerts = "UserNotificationCenter\t412\n"
        self.f.alert_text = "“Wingsuit” is requesting to bypass the system private window picker | Allow"
        c = self.checks()["alert"]
        self.assertEqual(c.status, "fix")
        self.assertIn("UserNotificationCenter", c.line)
        self.assertIn("bypass the system private window picker", c.line)
        ax = [cmd for cmd in self.f.commands if cmd[0] == "osascript" and "AXUIElementCreateApplication(" in cmd[-1]]
        self.assertEqual(len(ax), 1)
        self.assertIn("AXUIElementCreateApplication(412)", ax[0][-1])

    def test_the_alert_scripts_only_read(self):
        for script in (shoot.ALERT_JXA, shoot.ALERT_TEXT_JXA):
            for word in ("CGWindowListCreateImage", "SCStream", "AXUIElementPerformAction", "AXIsProcessTrustedWithOptions", "screencapture"):
                self.assertNotIn(word, script)

    def test_low_disk_and_missing_music(self):
        self.music.unlink()
        c = self.checks(disk_free_gb=None)
        self.assertEqual(c["music"].status, "fix")
        self.assertIn("make launch-music", c["music"].line)
        env = self.f.env(disk_free_gb=lambda p: 1.0)
        env.repo = self.f.tmp / "repo"
        with mock.patch.dict(os.environ, self.f.environ):
            low = {k.name: k for k in shoot.preflight(env)}["disk"]
        self.assertEqual(low.status, "fix")

    def test_no_accessibility_for_this_terminal_is_a_note(self):
        self.f.trusted = "false"
        c = self.checks()["keys"]
        self.assertEqual(c.status, "note")
        self.assertIn("Accessibility", c.line)

    def test_missing_key_poster_is_only_a_note(self):
        c = self.checks(key_poster=str(self.f.tmp / "nope"))
        self.assertEqual(c["keys"].status, "note")

    def test_preflight_never_starts_anything(self):
        self.checks()
        for cmd in self.f.commands:
            self.assertIn(Path(cmd[0]).name, ("pgrep", "stub-wingsuit", "osascript"))
            if Path(cmd[0]).name == "stub-wingsuit":
                self.assertEqual(cmd[1:], ["doctor"])


class RehearseTest(unittest.TestCase):
    def test_dry_runs_every_first_hand_request_and_flags_asks_and_fails(self):
        canned = dict(CANNED)
        canned.pop("how do I make this a PDF?")
        f = Fakes(canned)
        env = f.env()
        with mock.patch.dict(os.environ, f.environ):
            flags = shoot.rehearse(shoot.load_takes(), "full", env)
        calls = [json.loads(x) for x in f.stub_log.read_text().splitlines()]
        self.assertEqual(calls, [["do", "--dry-run", "--json", FULL_REQUEST], ["do", "--dry-run", "--json", "how do I make this a PDF?"]])
        self.assertFalse(any(FULL_REQUEST in fl for fl in flags), flags)  # the take plans that ask
        self.assertIn("asks, as the take plans", "\n".join(f.said))
        self.assertTrue(any("how do I make this a PDF?" in fl and "would fail" in fl for fl in flags), flags)
        self.assertTrue((f.home / "WingsuitTests" / "launch" / "offsite.html").is_file())
        opens = [c for c in f.commands if c[0] == "open"]
        self.assertIn(["open", "-g", "-a", "Safari", str(f.home / "WingsuitTests" / "launch" / "offsite.html")], opens)
        self.assertIn(["open", "-a", "TextEdit", str(f.home / "WingsuitTests" / "launch" / "Launch notes.rtf")], opens)
        self.assertFalse((f.tmp / "raw").exists(), "a rehearsal records nothing")

    def test_a_planned_ask_that_doesnt_happen_is_flagged(self):
        canned = dict(CANNED)
        canned[FULL_REQUEST] = [{"task": "x", "outcome": "done", "action": "click", "label": "Send", "n": 1}]
        f = Fakes(canned)
        with mock.patch.dict(os.environ, f.environ):
            flags = shoot.rehearse(shoot.load_takes(), "full", f.env())
        self.assertTrue(any("didn't ask" in fl for fl in flags), flags)

    def test_an_unplanned_ask_is_flagged(self):
        canned = dict(CANNED)
        canned["open Calculator"] = [{"task": "x", "outcome": "asked", "reason": "skipped"}]
        f = Fakes(canned)
        with mock.patch.dict(os.environ, f.environ):
            flags = shoot.rehearse(shoot.load_takes(), "simple", f.env())
        self.assertIn('simple-1: "open Calculator" would ask', flags)

    def test_a_clean_set_has_no_flags(self):
        f = Fakes()
        with mock.patch.dict(os.environ, f.environ):
            flags = shoot.rehearse(shoot.load_takes(), "simple", f.env())
        self.assertEqual(flags, [])
        self.assertIn("would_do  open Calculator", "\n".join(f.said))


class FakeRecorder(shoot.Recorder):
    """Writes an ffmpeg test pattern as long as the fake clock ran."""

    def __init__(self, clock):
        self.clock = clock
        self.started = []

    def start(self, path):
        self.path = path.with_suffix(".mov")
        self.t0 = self.clock.now()
        self.started.append(self.path.name)

    def stop(self):
        t = self.clock.now()
        dur = t - self.t0
        subprocess.run(
            ["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", f"testsrc2=s=1440x900:r=60:d={dur:.3f}",
             "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", str(self.path)],
            check=True,
        )
        return self.path, t


def needs_media(cls):
    have = shutil.which("ffmpeg") and shutil.which("ffprobe")
    return unittest.skipUnless(have, "ffmpeg is needed")(cls)


@needs_media
class FullFakeRunTest(unittest.TestCase):
    """The whole run with the full set: stub wingsuit, fake recorder, fake clock, a real cut."""

    @classmethod
    def setUpClass(cls):
        try:
            import numpy  # noqa: F401
            import PIL  # noqa: F401
        except ImportError as e:  # pragma: no cover
            raise unittest.SkipTest(f"{e.name} is needed")
        cls.f = Fakes()
        cls.work = cls.f.tmp / "launch"
        (cls.work / "media").mkdir(parents=True)
        subprocess.run([sys.executable, LAUNCH / "make-music.py", "--out", cls.work / "media" / "music.wav"], check=True, capture_output=True)
        shutil.copy(REPO / "docs" / "launch" / "edit-list.json", cls.work / "edit.json")
        cls.clock = shoot.FakeClock()
        clock = cls.clock

        def ask(prompt):  # you wait a few seconds for each cue, as you would on the day
            clock.sleep(4.0)
            return ""

        env = cls.f.env(clock=clock)
        env.ask = ask
        cls.recorder = FakeRecorder(clock)
        with mock.patch.dict(os.environ, cls.f.environ):
            cls.code = shoot.main(
                ["--set", "full", "--edit-list", str(cls.work / "edit.json"), "--log", str(cls.work / "shoot-log.md"),
                 "--preset", "ultrafast", "--repo-url", "github.com/dalton-hq/wingsuit"],
                env=env,
                recorder=cls.recorder,
            )
        cls.edit = json.loads((cls.work / "edit.json").read_text())
        cls.stamps = json.loads((cls.f.tmp / "raw" / "stamps-full.json").read_text())

    def test_it_finishes(self):
        self.assertEqual(self.code, 0, "\n".join(self.f.said))

    def test_one_recording_per_take_never_overwritten(self):
        self.assertEqual(self.recorder.started, ["take-1-T1.mov", "take-2-T1.mov", "take-3-T1.mov"])

    def test_only_one_take_again_keeps_the_others(self):
        f = Fakes()  # its own logs and stamps, so the class's run stays as it was
        (f.tmp / "raw").mkdir()
        shutil.copy(self.f.tmp / "raw" / "stamps-full.json", f.tmp / "raw" / "stamps-full.json")
        work = f.tmp / "only"
        work.mkdir()
        shutil.copy(REPO / "docs" / "launch" / "edit-list.json", work / "edit.json")
        clock = shoot.FakeClock(5000.0)
        env = f.env(clock=clock, label=lambda: "T2")
        rec = FakeRecorder(clock)
        with mock.patch.dict(os.environ, f.environ):
            code = shoot.main(
                ["--only", "full-2", "--edit-list", str(work / "edit.json"), "--log", str(work / "log.md"), "--no-cut"],
                env=env,
                recorder=rec,
            )
        self.assertEqual(code, 0, "\n".join(f.said))
        self.assertEqual(rec.started, ["take-2-T2.mov"])
        edit = json.loads((work / "edit.json").read_text())
        self.assertTrue(edit["shots"][0]["src"].endswith("take-1-T1.mov"))
        self.assertTrue(edit["shots"][5]["src"].endswith("take-2-T2.mov"))
        stamps = json.loads((f.tmp / "raw" / "stamps-full.json").read_text())
        self.assertEqual([t["take"] for t in stamps["takes"]], ["full-1", "full-2", "full-3"])

    def test_only_needs_an_earlier_run(self):
        f = Fakes()
        code = shoot.main(["--only", "full-2", "--no-cut"], env=f.env())
        self.assertEqual(code, 2)

    def test_requests_go_through_wingsuit_do_json_not_dry_run(self):
        calls = [json.loads(x) for x in self.f.stub_log.read_text().splitlines()]
        self.assertEqual([c[-1] for c in calls], [FULL_REQUEST, "how do I make this a PDF?"])
        for c in calls:
            self.assertEqual(c[:2], ["do", "--json"])

    def test_keys_go_to_stickies_only(self):
        posted = self.f.kp_log.read_text().splitlines()
        self.assertEqual(len(posted), 2)
        self.assertTrue(posted[0].startswith("type "))
        self.assertEqual(posted[1], "esc-esc --expect-frontmost com.apple.Stickies")
        for p in posted:
            self.assertTrue(p.endswith("--expect-frontmost com.apple.Stickies"))

    def test_stamps_are_relative_to_each_recordings_start(self):
        take1 = next(t for t in self.stamps["takes"] if t["take"] == "full-1")
        say = [e for e in take1["events"] if e["kind"] in ("say", "you")]
        # lead-in 1.5 s; the request at once; "1" after a 1 s wait and a 4 s cue
        self.assertAlmostEqual(say[0]["t"], 1.5, delta=0.02)
        self.assertAlmostEqual(say[1]["t"], 6.5, delta=0.02)
        self.assertAlmostEqual(say[2]["t"], 11.0, delta=0.02)
        self.assertEqual([e["kind"] for e in say], ["say", "you", "you"])
        lines = [e for e in take1["events"] if e["kind"] == "line" and e["step"] == 2]
        self.assertEqual([ln["line"]["outcome"] for ln in lines], ["asked", "done", "cancelled"])

    def test_the_edit_list_is_filled_on_the_beat_grid(self):
        takes = shoot.load_takes()
        events = {t["take"]: t["events"] for t in self.stamps["takes"]}
        files = {t["take"]: t["file"] for t in self.stamps["takes"]}
        for tid in takes.sets["full"].takes:
            for i, step in enumerate(takes.takes[tid].steps, 1):
                if step.shot is None:
                    continue
                stamp = next(e["t"] for e in events[tid] if e["step"] == i and e["kind"] in ("say", "keys", "cue", "you"))
                shot = self.edit["shots"][step.shot - 1]
                self.assertEqual(shot["src"], files[tid])
                length = next(t["duration"] for t in self.stamps["takes"] if t["take"] == tid)
                ends_with_take = abs(shot["in"] + shot["bars"] * 4 * BEAT - length) < 0.01
                if "fit" in shot or shot["in"] == 0.0 or ends_with_take:
                    continue  # clamped to the recording (the log says so)
                beats = (stamp - shot["in"] - takes.lead_s) / BEAT
                self.assertAlmostEqual(beats, step.beat, delta=0.01, msg=shot["name"])
        # a shot no step starts continues the shot before it
        s1, s2 = self.edit["shots"][0], self.edit["shots"][1]
        self.assertAlmostEqual(s2["in"], s1["in"] + 4 * BEAT, places=3)
        self.assertEqual(s2["src"], s1["src"])

    def test_no_caption_the_stub_didnt_print(self):
        printed = printed_words(CANNED)
        typed = {s.say or s.you_type for t in shoot.load_takes().takes.values() for s in t.steps if s.say or s.you_type}
        caps = [c for s in self.edit["shots"] for c in s.get("captions", [])]
        self.assertTrue(caps)
        for c in caps:
            if c["label"] == "Typed":
                self.assertIn(c["text"], typed)
            elif c["label"] == "Keys":
                self.assertEqual(c["text"], "Esc Esc")
            else:
                self.assertEqual(c["label"], "Wingsuit")
                for word in c["text"].lower().split():
                    self.assertIn(word, printed, c)
        texts = [c["text"] for c in caps]
        for planned in ("Which one?", "Stopped"):
            self.assertNotIn(planned, texts, "a planned caption the run never produced")
        self.assertIn(FULL_REQUEST, texts)
        self.assertIn("Cancelled", texts)  # the request's own line
        self.assertIn("stop", texts)  # you typed it in the pill, on its cue

    def test_the_card_is_untouched(self):
        self.assertIn("card", self.edit["shots"][-1])
        self.assertEqual(self.edit["shots"][-1]["card"]["lines"][2]["text"], "{repo_url}")

    def test_real_16x9_and_1x1_mp4s(self):
        media = self.work / "media"
        for name, (w, h) in (("wingsuit-launch-16x9.mp4", (1920, 1080)), ("wingsuit-launch-1x1.mp4", (1080, 1080))):
            path = media / name
            self.assertTrue(path.is_file(), name)
            info = json.loads(
                subprocess.run(["ffprobe", "-v", "error", "-show_streams", "-show_format", "-of", "json", str(path)],
                               check=True, capture_output=True, text=True).stdout
            )
            v = next(s for s in info["streams"] if s["codec_type"] == "video")
            self.assertEqual((v["width"], v["height"]), (w, h))
            self.assertEqual(v["codec_name"], "h264")
            self.assertAlmostEqual(float(info["format"]["duration"]), 30.0, delta=0.1)
        srt = (media / "wingsuit-launch.srt").read_text()
        self.assertIn(FULL_REQUEST, srt)

    def test_the_shoot_log(self):
        log = (self.work / "shoot-log.md").read_text()
        self.assertIn("# Shoot log", log)
        self.assertIn("## full-1", log)
        self.assertIn('you typed "1" in the pill', log)
        self.assertIn("An ask happened: yes", log)
        self.assertIn("## Review the recording", log)
        self.assertIn("## The cut", log)
        self.assertIn("pill-montage.mp4", log)
        self.assertIn("not a recording of this shoot", log)

    def test_after_each_enter_the_takes_app_is_back_in_front(self):
        fronts = [c[2] for c in self.f.commands if c[:2] == ["open", "-b"]]
        # take 1: after the start and its three cues; take 2: after the start and its two cues
        self.assertEqual(fronts, ["com.apple.Stickies"] * 4 + ["com.apple.TextEdit"] * 3)
        self.assertFalse(any(c[:2] == ["open", "-b"] and "Terminal" in c[2] for c in self.f.commands))

    def test_the_privacy_checklist_comes_first(self):
        self.assertTrue(self.f.said[0].startswith("Before we record"))

    def test_recorder_none_cuts_again_from_the_stamps(self):
        f = self.f
        work = f.tmp / "again"
        work.mkdir()
        shutil.copy(REPO / "docs" / "launch" / "edit-list.json", work / "edit.json")
        env = f.env()
        code = shoot.main(
            ["--recorder", "none", "--edit-list", str(work / "edit.json"), "--log", str(work / "log.md"), "--no-cut"], env=env
        )
        self.assertEqual(code, 0)
        again = json.loads((work / "edit.json").read_text())
        self.assertEqual([s.get("in") for s in again["shots"]], [s.get("in") for s in self.edit["shots"]])


@needs_media
class SimpleSetTest(unittest.TestCase):
    def test_simple_set_fills_its_own_edit_list(self):
        f = Fakes()
        work = f.tmp / "simple"
        work.mkdir()
        shutil.copy(REPO / "docs" / "launch" / "edit-list-simple.json", work / "edit.json")
        clock = shoot.FakeClock()
        env = f.env(clock=clock)
        with mock.patch.dict(os.environ, f.environ):
            code = shoot.main(
                ["--set", "simple", "--edit-list", str(work / "edit.json"), "--log", str(work / "log.md"), "--no-cut"],
                env=env,
                recorder=FakeRecorder(clock),
            )
        self.assertEqual(code, 0, "\n".join(f.said))
        edit = json.loads((work / "edit.json").read_text())
        caps = {c["text"] for s in edit["shots"] for c in s.get("captions", [])}
        self.assertIn("open Calculator", caps)
        self.assertIn("cut it to 30 seconds", caps)  # the answer, from Wingsuit's own line
        for s in edit["shots"][:-1]:
            self.assertTrue(s["src"].endswith("take-1-T1.mov"))


class ScreencaptureRecorderTest(unittest.TestCase):
    def test_records_until_ctrl_c_with_the_region(self):
        import time as _time

        tmp = Path(tempfile.mkdtemp())
        rec = shoot.ScreencaptureRecorder(shoot.Clock(), region="0,0,1440,900", binary=str(FIX / "fake-screencapture"))
        rec.start(tmp / "take-1-x.mov")
        for _ in range(100):
            if (tmp / "take-1-x.mov.ready").exists():
                break
            _time.sleep(0.1)
        _time.sleep(1.0)
        path, _ = rec.stop()
        self.assertEqual(path, tmp / "take-1-x.mov")
        got = json.loads(path.read_text())
        self.assertEqual(got["stopped_by"], "sigint")  # not an instant EOF on stdin
        self.assertGreater(got["ran_s"], 0.9)  # it kept recording until told to stop
        self.assertEqual(got["args"][:4], ["-v", "-x", "-k", "-R0,0,1440,900"])


class ScreenStudioTest(unittest.TestCase):
    def test_finds_the_display_recording_in_the_newest_project(self):
        import time as _time

        root = Path(tempfile.mkdtemp())
        old = root / "Old.screenstudio" / "recording"
        old.mkdir(parents=True)
        (old / "channel-1-display-0.mp4").write_bytes(b"old")
        since = _time.time()
        os.utime(old / "channel-1-display-0.mp4", (since - 60, since - 60))
        new = root / "Built-in Retina Display 2026-12-16.screenstudio" / "recording"
        new.mkdir(parents=True)
        (new / "channel-2-webcam-0.mp4").write_bytes(b"cam")
        (new / "channel-1-display-0.mp4").write_bytes(b"screen")
        os.utime(new / "channel-1-display-0.mp4", (since + 1, since + 1))
        os.utime(new / "channel-2-webcam-0.mp4", (since + 5, since + 5))  # written last, still not the screen
        found = shoot.newest_recording((str(root),), since - 1)
        self.assertEqual(found, new / "channel-1-display-0.mp4")
        self.assertIsNone(shoot.newest_recording((str(root / "nope"),), since - 1))


class KeysFallbackTest(unittest.TestCase):
    def test_when_key_poster_cant_post_you_press_and_the_moment_is_your_enter(self):
        f = Fakes()
        clock = shoot.FakeClock()
        asked = []

        def ask(prompt):
            asked.append(prompt)
            clock.sleep(2.0)
            return ""

        failing = f.tmp / "kp-fails"
        failing.write_text("#!/bin/sh\necho 'this process may not post keys' >&2\nexit 5\n")
        failing.chmod(0o755)
        env = f.env(clock=clock, key_poster=str(failing))
        env.ask = ask
        take = shoot.Take(id="k", src="take-k", steps=[shoot.Step(keys=["esc-esc"], frontmost="com.apple.Stickies", caption="Esc Esc")], lead_in_s=1.0, tail_s=1.0)
        rec = FakeRecorderNoMedia(clock)
        env.probe = lambda path: rec.duration
        res = shoot.run_take(take, env, rec)
        self.assertTrue(any("Esc Esc yourself" in p for p in asked), asked)
        keys = [e for e in res.events if e.kind == "keys"]
        self.assertEqual(len(keys), 1)
        self.assertAlmostEqual(keys[0].t, 3.0, places=3)  # 1 s lead-in, then your 2 s to press and Enter


class FakeRecorderNoMedia(shoot.Recorder):
    """Knows how long it ran without writing a file (the test's env.probe asks it)."""

    def __init__(self, clock):
        self.clock = clock
        self.duration = 0.0

    def start(self, path):
        self.t0, self.path = self.clock.now(), path

    def stop(self):
        t = self.clock.now()
        self.duration = t - self.t0
        return self.path, t


class CueSkipTest(unittest.TestCase):
    def test_s_at_a_cue_skips_the_step(self):
        f = Fakes()
        clock = shoot.FakeClock()
        env = f.env(clock=clock)
        env.ask = lambda prompt: "s" if "type 1" in prompt else ""
        rec = FakeRecorderNoMedia(clock)
        env.probe = lambda path: rec.duration
        take = shoot.Take(id="k", src="take-k", steps=[
            shoot.Step(say=FULL_REQUEST, shot=1),
            shoot.Step(cue="Press Enter, then type 1 in the pill.", you_type="1", shot=3),
        ])
        with mock.patch.dict(os.environ, f.environ):
            res = shoot.run_take(take, env, rec)
        self.assertEqual([e.kind for e in res.events if e.step == 2], [])
        self.assertTrue(any(e.kind == "say" for e in res.events))


class FillTest(unittest.TestCase):
    """fill_edit_list on hand-made stamps, no media."""

    def setUp(self):
        self.takes = shoot.load_takes()
        self.edit = json.loads((REPO / "docs" / "launch" / "edit-list.json").read_text())

    def result(self, tid, duration, events):
        return shoot.TakeResult(tid, Path(f"/raw/{tid}.mov"), duration, [shoot.Event(**e) for e in events])

    def results(self, d1=30.0):
        return {
            "full-1": self.result("full-1", d1, [
                {"kind": "say", "t": 2.0, "step": 2, "text": FULL_REQUEST},
                {"kind": "you", "t": 12.0, "step": 3, "text": "1"},
                {"kind": "you", "t": 18.0, "step": 4, "text": "stop"},
                {"kind": "keys", "t": 22.0, "step": 5, "text": "Esc Esc"},
                {"kind": "line", "t": 23.0, "step": 2, "line": {"task": "x", "outcome": "stopped"}},
            ]),
            "full-2": self.result("full-2", 20.0, [
                {"kind": "say", "t": 2.0, "step": 1, "text": "how do I make this a PDF?"},
                {"kind": "you", "t": 9.0, "step": 2, "text": "just do it"},
            ]),
            "full-3": self.result("full-3", 15.0, [{"kind": "cue", "t": 3.0, "step": 1}]),
        }

    def test_in_points(self):
        filled, warnings = shoot.fill_edit_list(self.edit, self.takes, "full", self.results())
        ins = [s.get("in") for s in filled["shots"]]
        self.assertEqual(ins[0], 1.75)
        self.assertEqual(ins[1], round(1.75 + 4 * BEAT, 3))
        self.assertEqual(ins[2], round(12.0 - 4 * BEAT - 0.25, 3))
        self.assertEqual(ins[4], round(22.0 - 4 * BEAT - 0.25, 3))
        self.assertEqual(warnings, [])
        shot5 = filled["shots"][4]["captions"]
        self.assertIn({"text": "Esc Esc", "label": "Keys", "at": 4}, shot5)
        self.assertIn({"text": "Stopped", "label": "Wingsuit", "at": 6}, shot5)

    def test_fit_end_shows_the_result_landing(self):
        takes = shoot.load_takes()
        edit = json.loads((REPO / "docs" / "launch" / "edit-list-simple.json").read_text())
        steps = takes.takes["simple-1"].steps
        events, t = [], 2.0
        for i, st in enumerate(steps, 1):
            if st.say:
                events += [{"kind": "say", "t": t, "step": i, "text": st.say}, {"kind": "done", "t": t + 12.0, "step": i, "exit": 0}]
                t += 13.0
        res = {"simple-1": self.result("simple-1", t + 2.0, events)}
        filled, warnings = shoot.fill_edit_list(edit, takes, "simple", res)
        self.assertEqual(warnings, [])
        shot2 = filled["shots"][1]  # 3 bars; the request took 12 s
        say2 = next(e for e in events if e["kind"] == "say" and e["text"] == steps[2].say)
        self.assertAlmostEqual(shot2["in"] + 12 * BEAT, say2["t"] + 12.0 + 0.5, places=2)
        self.assertEqual(shot2["captions"][0], {"text": steps[2].say, "label": "Typed", "at": 0})
        self.assertEqual(filled["shots"][0]["in"], 1.75)  # the hook is a trim from the moment it's typed

    def test_a_skipped_cue_lets_its_shot_continue_the_one_before(self):
        res = self.results()
        res["full-1"].events = [e for e in res["full-1"].events if e.step != 3]  # no badges came: you typed s
        filled, warnings = shoot.fill_edit_list(self.edit, self.takes, "full", res)
        s2, s3 = filled["shots"][1], filled["shots"][2]
        self.assertAlmostEqual(s3["in"], s2["in"] + 8 * BEAT, places=3)
        self.assertTrue(any("shot 3" in w and "skipped" in w for w in warnings), warnings)
        self.assertNotIn("1", [c["text"] for c in s3["captions"]])

    def test_a_short_take_holds_and_says_so(self):
        res = self.results()
        res["full-3"] = self.result("full-3", 2.0, [{"kind": "cue", "t": 1.0, "step": 1}])
        filled, warnings = shoot.fill_edit_list(self.edit, self.takes, "full", res)
        self.assertEqual(filled["shots"][7]["fit"], "hold")
        self.assertTrue(any("only 2.00 s" in w for w in warnings))

    def test_the_planned_captions_are_gone(self):
        self.edit["shots"][3]["captions"] = [{"label": "Wingsuit", "text": "Unrecorded action", "at": 0}]
        filled, _ = shoot.fill_edit_list(self.edit, self.takes, "full", self.results())
        texts = {c["text"] for s in filled["shots"] for c in s.get("captions", [])}
        self.assertNotIn("Which one?", texts)
        self.assertNotIn("Unrecorded action", texts)


class ShootShTest(unittest.TestCase):
    def test_help(self):
        r = subprocess.run([str(LAUNCH / "shoot.sh"), "--help"], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        for flag in ("--preflight", "--rehearse", "--recorder", "--set"):
            self.assertIn(flag, r.stdout)
        self.assertTrue(re.search(r"screencapture.*screen-studio.*none", r.stdout, re.S))


if __name__ == "__main__":
    unittest.main()
