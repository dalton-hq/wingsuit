"""Hermetic tests for the teammate suite and its runner (scripts/qa-teammate.sh --self-test).

Nothing here touches the desktop, the mic or the network: HOME is a temp dir, the desktop is
the fake one inside evals/teammate/helpers/desk.py, `wingsuit` is scripts/qa-stub-wingsuit,
and the cua-driver protocol is exercised against a fake server replaying captured fixtures.
"""

import json
import os
import plistlib
import re
import runpy
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
import unittest
from unittest.mock import Mock, patch
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUNNER = ROOT / "scripts" / "qa-teammate.sh"
STUB = ROOT / "scripts" / "qa-stub-wingsuit"
SUITE = ROOT / "evals" / "teammate"
DESK = SUITE / "helpers" / "desk.py"
FIXTURES = ROOT / "docs" / "reference" / "cua-driver-fixtures"

KINDS = {"simple", "multi", "goal"}
WORDINGS = {"plain", "casual", "indirect", "messy"}


UNFAMILIAR = SUITE / "unfamiliar"
BACKGROUND_APPS = {"textedit", "finder", "calculator"}


def tasks(directory=SUITE):
    out = []
    for path in sorted(Path(directory).glob("*.toml")):
        out.append((path, tomllib.loads(path.read_text())))
    return out


def unfamiliar_tasks():
    return tasks(UNFAMILIAR)


def every_task():
    """The main suite and the unfamiliar-request group: the same rules hold for both."""
    return tasks() + unfamiliar_tasks()


def base_env(home, **extra):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("QA_", "WS_", "WINGSUIT_"))}
    env["HOME"] = str(home)
    env.update(extra)
    return env


def tree(root):
    """Every file and folder under `root` with its content, the runner's own state left out."""
    root = Path(root)
    if not root.exists():
        return {}
    out = {}
    for p in sorted(root.rglob("*")):
        rel = p.relative_to(root).as_posix()
        out[rel] = p.read_bytes() if p.is_file() else None
    return out


class Sandbox(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="qa-teammate-test."))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.home = self.tmp / "home"
        self.home.mkdir()
        self.results = self.tmp / "results"

    def run_suite(self, *args, env=None, fake=True, timeout=240):
        cmd = [str(RUNNER), "--results", str(self.results)]
        if fake:
            cmd += ["--fake", "--fake-home", str(self.home)]
        cmd += list(args)
        return subprocess.run(
            cmd, env=env or base_env(self.home), capture_output=True, text=True, timeout=timeout
        )

    def records(self):
        files = sorted(self.results.glob("*.jsonl"))
        self.assertEqual(len(files), 1, f"want one results file, got {files}")
        return [json.loads(line) for line in files[0].read_text().splitlines()]

    def synthetic(self, name, **fields):
        d = self.tmp / "tasks"
        d.mkdir(exist_ok=True)
        task = {
            "id": name,
            "title": name,
            "category": "files",
            "kind": "simple",
            "wording": "plain",
            "instruction": "do the thing",
            "setup": ['qa claim made.txt && printf x > "$T/made.txt"'],
            "check": '[ -f "$T/done.txt" ]',
            "cleanup": "qa drop",
            "timeout_s": 5,
            "fake_solve": 'printf y > "$T/done.txt"',
        }
        task.update(fields)
        # TOML basic strings are JSON strings, so json.dumps writes valid values.
        lines = [f"{k} = {json.dumps(v)}" for k, v in task.items() if v is not None]
        (d / f"{name}.toml").write_text("\n".join(lines) + "\n")
        return d


class SuiteShape(unittest.TestCase):
    """The task files themselves."""

    def test_counts_and_tags(self):
        all_tasks = tasks()
        self.assertGreaterEqual(len(all_tasks), 40)
        kinds = [t["kind"] for _, t in all_tasks]
        self.assertGreaterEqual(kinds.count("simple"), 14)
        self.assertGreaterEqual(kinds.count("multi"), 14)
        self.assertGreaterEqual(kinds.count("goal"), 10)
        wordings = [t["wording"] for _, t in all_tasks]
        for w in WORDINGS:
            self.assertGreaterEqual(wordings.count(w), 5, w)
        instructions = [t["instruction"] for _, t in every_task()]
        self.assertEqual(len(set(instructions)), len(instructions))

    def test_every_task_is_complete(self):
        for path, t in every_task():
            with self.subTest(path.name):
                self.assertEqual(t["id"], path.stem)
                for key in ("title", "category", "instruction", "check", "cleanup"):
                    self.assertTrue(t[key].strip(), key)
                self.assertIn(t["kind"], KINDS)
                self.assertIn(t["wording"], WORDINGS)
                self.assertTrue(t["setup"])
                self.assertGreater(t["timeout_s"], 0)
                self.assertGreater(t["human_min_steps"], 0)
                self.assertTrue("fake_solve" in t or "fake_answer" in t or "fake_did" in t)

    def test_shell_parses(self):
        for path, t in every_task():
            scripts = [*t["setup"], t["check"], t["cleanup"], t.get("fake_solve", "")]
            for i, script in enumerate(scripts):
                with self.subTest(f"{path.name}#{i}"):
                    r = subprocess.run(["/bin/sh", "-n", "-c", script], capture_output=True)
                    self.assertEqual(r.returncode, 0, r.stderr)

    def test_only_the_helper_touches_the_desktop(self):
        # `qa` is the one place that opens, reads, presses or deletes. It checks fake mode and
        # fails closed; a task script that goes around it could not be tested or trusted.
        banned = re.compile(
            r"(^|[;&|({]\s*|\$\(\s*)(open|osascript|cua-driver|rm|rmdir|sudo|curl|wget|killall|pkill|"
            r"kill|defaults|networksetup|say|afplay)(\s|$)",
            re.M,
        )
        for path, t in every_task():
            text = "\n".join([*t["setup"], t["check"], t["cleanup"]])
            with self.subTest(path.name):
                self.assertIsNone(banned.search(text), banned.search(text))
                self.assertNotIn("Desktop", text)
                self.assertNotIn("Documents", text)

    def test_safe_apps_and_words_only(self):
        forbidden = re.compile(
            r"\b(notes app|reminders?|calendar|mail|e-?mail|messages?|imessage|slack|send|buy|"
            r"purchase|order|pay|delete|trash|empty|log ?out|shut ?down|restart|play|next song|"
            r"skip)\b",
            re.I,
        )
        for path, t in every_task():
            with self.subTest(path.name):
                self.assertIsNone(forbidden.search(t["instruction"]), t["instruction"])


class UnfamiliarShape(unittest.TestCase):
    """The agent's primary metric on real apps (`make eval-agent-real`): requests of the kinds
    in the simulated eval (crates/pilot/tests/unfamiliar.rs), said the way people say them, in
    apps that work from the background."""

    def test_eight_tagged_requests_in_background_apps(self):
        found = unfamiliar_tasks()
        self.assertEqual(len(found), 8)
        self.assertEqual(sorted(t["id"][:3] for _, t in found), [f"a0{n}" for n in range(1, 9)])
        for path, t in found:
            with self.subTest(path.name):
                self.assertRegex(t["id"], r"^a0[1-8]-[a-z0-9-]+$")
                self.assertIn("unfamiliar", t["tags"])
                self.assertTrue(BACKGROUND_APPS & set(t["tags"]), t["tags"])
                self.assertFalse({"preview", "safari", "spotify"} & set(t["tags"]), t["tags"])


class FakeRuns(Sandbox):
    """The whole suite against the fake desktop and the stub."""

    def test_every_task_passes_when_the_work_is_done_and_leaves_nothing(self):
        r = self.run_suite()
        self.assertEqual(r.returncode, 0, r.stdout[-6000:] + r.stderr[-4000:])
        recs = self.records()
        self.assertEqual(len(recs), len(tasks()))
        bad = [(x["id"], x["status"], x.get("reason")) for x in recs if x["status"] != "pass"]
        self.assertEqual(bad, [])
        self.assertTrue(all(x["reported_success"] and not x["false_success"] for x in recs))
        checked = sum("self-report" not in x["tags"] for x in recs)
        self.assertIn(f"False successes: 0 of {checked} independently checked", r.stdout)
        left = [k for k in tree(self.home / "WingsuitTests") if not k.startswith(".state")]
        self.assertEqual(left, [])
        state = self.home / "WingsuitTests" / ".state" / "qa"
        self.assertEqual(list(state.glob("*")) if state.exists() else [], [])

    def test_no_check_passes_when_nothing_is_done(self):
        r = self.run_suite(env=base_env(self.home, QA_STUB="noop"))
        self.assertEqual(r.returncode, 1, r.stderr[-4000:])
        recs = self.records()
        passed = [x["id"] for x in recs if x["status"] != "fail"]
        self.assertEqual(passed, [], "these checks pass without the work")
        self.assertTrue(all(x["reported_success"] for x in recs))
        for x in recs:
            self.assertEqual(x["false_success"], "self-report" not in x["tags"], x["id"])
        checked = sum("self-report" not in x["tags"] for x in recs)
        self.assertIn(f"False successes: {checked} of {checked} independently checked", r.stdout)
        left = [k for k in tree(self.home / "WingsuitTests") if not k.startswith(".state")]
        self.assertEqual(left, [])

    def test_every_unfamiliar_request_passes_when_done_and_fails_when_not(self):
        desk = self.home / ".qa-fake" / "desk.json"
        for stub, code, want in (("ok", 0, "pass"), ("noop", 1, "fail")):
            with self.subTest(stub=stub):
                shutil.rmtree(self.results, ignore_errors=True)
                r = self.run_suite("--tasks", str(UNFAMILIAR), env=base_env(self.home, QA_STUB=stub))
                self.assertEqual(r.returncode, code, r.stdout[-6000:] + r.stderr[-4000:])
                recs = self.records()
                self.assertEqual(len(recs), len(unfamiliar_tasks()))
                wrong = [(x["id"], x["status"], x.get("reason")) for x in recs if x["status"] != want]
                self.assertEqual(wrong, [])
                left = [k for k in tree(self.home / "WingsuitTests") if not k.startswith(".state")]
                self.assertEqual(left, [])
                state = json.loads(desk.read_text())
                self.assertEqual(state["windows"], [], "every request closes what it opened")
                self.assertEqual(state.get("radios", {}).get("Calculator/View", "Basic"), "Basic",
                                 "Calculator's mode is put back")

    def test_summary_reports_rates_and_times(self):
        r = self.run_suite("--kind", "goal")
        self.assertEqual(r.returncode, 0, r.stderr[-4000:])
        for needle in ("by kind", "by wording", "goal", "median", "p95", "100%"):
            self.assertIn(needle, r.stdout)


class TextEditCleanup(Sandbox):
    """A background AX close may return while TextEdit is still closing the document."""

    names = ("east-invoice.txt", "west-invoice.txt", "summary.txt")

    def setUp(self):
        super().setUp()
        self.enterContext(patch.dict(os.environ, HOME=str(self.home), QA_TASK="g14", QA_FAKE="1"))
        self.helper = runpy.run_path(str(DESK))
        self.d = self.helper["FakeDesk"]()
        self.folder = self.home / "WingsuitTests"
        self.helper["need_no_window"](self.d, "TextEdit")
        self.helper["claim"](self.names)
        for name in self.names:
            path = self.folder / name
            path.write_text("synthetic")
            self.helper["cmd_open"](self.d, ["TextEdit", str(path)])
        self.enterContext(patch("time.sleep"))
        self.enterContext(patch("time.monotonic", side_effect=(i / 10 for i in range(1000))))
        self.enterContext(patch("sys.stderr"))

    def close(self):
        self.helper["cmd_close"](self.d, ["TextEdit"])

    def test_hidden_and_unconfirmed_windows_are_never_used_for_tasks_or_pressed(self):
        ready = self.helper["text_documents_ready"]
        self.assertTrue(ready(self.d))
        hidden = self.d.windows("TextEdit")[0]
        with patch.object(self.d, "document_ready", side_effect=lambda w, path: w != hidden):
            self.assertFalse(ready(self.d))
            self.close()
        self.assertEqual(self.d.windows("TextEdit"), [hidden])
        self.drop_keeps([hidden["title"]])

    def drop_keeps(self, expected):
        with self.assertRaises(SystemExit) as error:
            self.helper["drop"]()
        self.assertEqual(error.exception.code, 1)
        self.assertEqual(sorted(tree(self.folder)), sorted(expected))
        # A subsequent claim must not silently delete the retained file.
        with self.assertRaises(SystemExit) as error:
            self.helper["claim"](list(expected))
        self.assertEqual(error.exception.code, 75)

    def test_waits_for_the_exact_window_even_after_its_title_disappears(self):
        delayed, closed = [], []
        windows = self.d.windows

        def close(win):
            self.assertFalse(delayed, "the previous close was still in flight")
            delayed.extend([win, win, win])
            closed.append(win["id"])

        def refresh(app, everything=False):
            if delayed:
                win = delayed.pop()
                if not delayed:
                    self.d.remove_title(app, win["title"])
                elif everything:
                    return [dict(w, title="") if w["id"] == win["id"] else w
                            for w in windows(app, everything)]
            return windows(app, everything)

        with patch.object(self.d, "close", close), patch.object(self.d, "windows", refresh):
            self.close()
        self.assertEqual(len(set(closed)), 3)
        self.assertFalse(delayed)
        self.assertEqual(self.d.windows("TextEdit"), [])
        self.helper["drop"]()
        self.assertEqual(tree(self.folder), {})

    def test_a_stuck_last_close_preserves_its_fixture_across_qa_processes(self):
        close = self.d.close
        pressed = []

        def stuck(win):
            pressed.append(win["title"])
            if len(pressed) < 3:
                close(win)

        with patch.object(self.d, "close", stuck):
            self.close()
        self.assertEqual(len(pressed), 3, "never press Close twice")
        self.helper = runpy.run_path(str(DESK))  # qa drop is a separate process
        self.drop_keeps([pressed[-1]])

    def test_changed_and_replacement_windows_are_not_closed_or_deleted(self):
        self.d.s["windows"][0]["title"] += " — Edited"
        self.d.s["windows"][1]["id"] = 999
        self.d.add("TextEdit", "Untitled", "personal")
        self.close()
        self.assertEqual([w["id"] for w in self.d.windows("TextEdit")], [1, 999, 4])
        self.drop_keeps(self.names[:2])

    def test_a_lost_close_receipt_does_not_let_drop_remove_an_open_document(self):
        with patch.object(self.d, "close", side_effect=SystemExit(1)):
            with self.assertRaises(SystemExit):
                self.close()
        self.drop_keeps(self.names)

    def test_an_interrupted_cleanup_cannot_reclaim_a_file_that_may_still_be_open(self):
        with self.assertRaises(SystemExit) as error:
            self.helper["claim"](self.names)
        self.assertEqual(error.exception.code, 75)
        self.assertTrue(all((self.folder / name).is_file() for name in self.names))

    def test_only_a_closed_same_space_window_can_be_filtered_by_accessibility(self):
        reader = self.helper["RealDesk"].__new__(self.helper["RealDesk"])
        reader._cua = Mock()
        row = dict(app_name="TextEdit", layer=0, title="east-invoice.txt", pid=122,
                   window_id=43, is_on_screen=False, on_current_space=True, z_index=None)
        for ax, extra, n in [
            (set(), {}, 0), ({43}, {}, 1), (None, {}, 1),
            (set(), {"is_on_screen": True}, 1),
            (set(), {"on_current_space": False}, 1),
            (set(), {"on_current_space": None}, 1),
            (set(), {"z_index": 1}, 1),
        ]:
            reader._cua.call.return_value = {"windows": [{**row, **extra}]}
            with patch.object(self.helper["AXScroll"], "__init__", return_value=None), \
                    patch.object(self.helper["AXScroll"], "window_ids", return_value=ax, create=True):
                self.assertEqual(len(reader.textedit_windows()), n, (ax, extra))
                self.assertEqual(len(reader.windows("TextEdit", everything=True)), n, (ax, extra))

    def test_a_transient_empty_list_then_an_off_space_window_never_counts_as_closed(self):
        raw = json.loads((FIXTURES / "list_windows_after_close_offscreen.json").read_text())
        row = raw["response"]["result"]["structuredContent"]["windows"][0]
        east = self.d.windows("TextEdit")[0]
        row.update(pid=east["pid"], window_id=east["id"], on_current_space=False, title="")
        reader = self.helper["RealDesk"].__new__(self.helper["RealDesk"])
        reader._cua = Mock()
        reader._cua.call.return_value = {"windows": [row]}
        reads = [self.d.windows("TextEdit"), []]

        def sequence():
            return reads.pop(0) if reads else reader.textedit_windows()

        with patch.object(self.d, "textedit_windows", sequence), patch.object(self.d, "close") as press:
            self.close()
        press.assert_called_once_with(east)
        self.assertGreater(reader._cua.call.call_count, 1)
        self.assertFalse(reader._cua.call.call_args.args[1]["on_screen_only"])
        self.drop_keeps(self.names)


class ScrollDocument(Sandbox):
    task = "s17-scroll-document"

    def qa(self, *args, code=0):
        result = subprocess.run(
            [sys.executable, str(DESK), *args], capture_output=True, text=True,
            env=base_env(self.home, QA_TASK=self.task, QA_FAKE="1"), timeout=10,
        )
        self.assertEqual(result.returncode, code, result.stderr)

    @property
    def desktop(self):
        return self.home / ".qa-fake" / "desk.json"

    def test_background_scroll_moves_the_document_and_leaves_no_window_or_file(self):
        run = self.run_suite(self.task)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(self.records()[0]["status"], "pass")
        self.assertEqual(json.loads(self.desktop.read_text())["windows"], [])
        self.assertEqual(tree(self.home / "WingsuitTests"), {})

    def test_two_app_run_checks_both_results_and_cleans_up(self):
        run = self.run_suite("m20-scroll-and-open")
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(self.records()[0]["status"], "pass")
        self.assertEqual(json.loads(self.desktop.read_text())["windows"], [])
        self.assertEqual(tree(self.home / "WingsuitTests"), {})

    def test_two_app_run_preserves_an_existing_calculator(self):
        self.qa("fake", "window", "Calculator", "Calculator")
        run = self.run_suite("m20-scroll-and-open")
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(self.records()[0]["status"], "skip")
        self.assertEqual([w["title"] for w in json.loads(self.desktop.read_text())["windows"]],
                         ["Calculator"])
        self.assertEqual(tree(self.home / "WingsuitTests"), {})

    def test_a_reported_success_without_movement_fails(self):
        run = self.run_suite(self.task, env=base_env(self.home, QA_STUB="noop"))
        self.assertEqual(run.returncode, 1, run.stdout + run.stderr)
        self.assertFalse(self.records()[0]["check_ok"])

    def test_a_restored_draft_skips_before_any_file_opens(self):
        self.qa("fake", "restore", "TextEdit", "Untitled", "existing")
        run = self.run_suite(self.task)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(self.records()[0]["status"], "skip")
        self.assertEqual([w["text"] for w in json.loads(self.desktop.read_text())["windows"]],
                         ["existing"])
        self.assertEqual(tree(self.home / "WingsuitTests"), {})

    def test_only_measured_forward_motion_in_the_same_untouched_window_counts(self):
        self.qa("scroll-prepare")
        original = self.desktop.read_text()
        for update, ok in [
            ({"position": {"start": 101}}, True),
            ({"position": {"bar": 0.05}}, True),
            ({"position": {"start": 0, "bar": 0}}, False),
            ({"position": {"start": -1}}, False),
            ({"position": {"bar": 1.5}}, False),
            ({"position": {}}, False),
            ({"id": 999}, False),
            ({"document": "/elsewhere/wingsuit-scroll.txt"}, False),
            ({"edited": True}, False),
            ({"text": "edited"}, False),
        ]:
            with self.subTest(update=update):
                data = json.loads(original)
                window = data["windows"][0]
                window.update(position={"start": 101})
                window.update(update)
                self.desktop.write_text(json.dumps(data))
                self.qa("scroll-check", code=0 if ok else 1)
        self.qa("scroll-cleanup")
        self.assertEqual(json.loads(self.desktop.read_text())["windows"][0]["text"], "edited")

    def test_another_window_does_not_get_scored_or_closed(self):
        self.qa("scroll-prepare")
        self.qa("fake", "scroll-down")
        self.qa("fake", "window", "TextEdit", "another.txt", "other")
        self.qa("scroll-check", code=1)
        self.qa("scroll-cleanup")
        self.assertIn("other", [w["text"] for w in json.loads(self.desktop.read_text())["windows"]])

    def test_replacing_the_file_at_the_same_path_invalidates_the_guard(self):
        self.qa("scroll-prepare")
        self.qa("fake", "scroll-down")
        file = self.home / "WingsuitTests" / "wingsuit-scroll.txt"
        other = self.home / "replacement.txt"
        other.write_bytes(file.read_bytes())
        other.replace(file)
        self.qa("scroll-check", code=1)
        self.qa("scroll-cleanup", code=1)
        self.assertTrue(file.exists())
        self.assertEqual(len(json.loads(self.desktop.read_text())["windows"]), 1)

    def test_missing_ax_metrics_skip_before_the_task_and_clean_up_only_verified_files(self):
        helper = runpy.run_path(str(DESK))
        with patch.dict(os.environ, HOME=str(self.home), QA_TASK=self.task, QA_FAKE="1"):
            d = helper["FakeDesk"]()
            with patch.object(d, "scroll_position", return_value={}), patch("sys.stderr"):
                with self.assertRaises(SystemExit) as err:
                    helper["cmd_scroll"](d, "scroll-prepare")
            self.assertEqual(err.exception.code, 75)
            self.assertEqual(d.windows("TextEdit"), [])
            self.assertEqual(tree(self.home / "WingsuitTests"), {})

    def test_no_verified_window_means_skip_even_when_open_times_out(self):
        helper = runpy.run_path(str(DESK))
        with patch.dict(os.environ, HOME=str(self.home), QA_TASK=self.task, QA_FAKE="1"):
            d = helper["FakeDesk"]()
            with patch.object(d, "running", return_value=True), patch("sys.stderr"):
                with patch.object(d, "launch", side_effect=SystemExit(1)):
                    with self.assertRaises(SystemExit) as err:
                        helper["cmd_scroll"](d, "scroll-prepare")
            self.assertEqual(err.exception.code, 75)
            self.assertEqual(d.windows("TextEdit"), [])


class SetupFailure(Sandbox):
    def test_a_setup_that_fails_partway_still_cleans_up_what_it_made(self):
        tasks = self.synthetic(
            "half-set-up",
            setup=['qa claim made.txt && printf x > "$T/made.txt"', "exit 1"],
        )
        self.run_suite("--tasks", str(tasks))
        [rec] = self.records()
        self.assertEqual(rec["status"], "error")
        self.assertFalse((self.home / "WingsuitTests" / "made.txt").exists())
        self.assertNotIn("cleanup_error", rec)

    def test_a_setup_that_fails_first_runs_no_cleanup(self):
        tasks = self.synthetic(
            "not-set-up", setup=["exit 1"], cleanup="printf ran > \"$HOME/cleanup-ran\"",
        )
        self.run_suite("--tasks", str(tasks))
        [rec] = self.records()
        self.assertEqual(rec["status"], "error")
        self.assertFalse((self.home / "cleanup-ran").exists())


class ColdOpen(Sandbox):
    def test_a_file_window_gets_time_for_a_cold_launch(self):
        helper = runpy.run_path(str(DESK))
        self.assertGreaterEqual(helper["FILE_OPEN_WAIT_S"], 30)


class CalculatorDesk(Sandbox):
    """The Calculator commands of the unfamiliar group, on the fake desktop: a mode is one
    marked item of View's radio group, and the keypad and display are the task's own window's."""

    MODES = ("Calculator", "View", "Basic", "Scientific", "Programmer")

    def qa(self, *args, code=0):
        r = subprocess.run(
            [sys.executable, "-B", str(DESK), *args], capture_output=True, text=True,
            env=base_env(self.home, QA_TASK="a00", QA_FAKE="1"), timeout=20,
        )
        self.assertEqual(r.returncode, code, (args, r.stdout, r.stderr))
        return r.stdout.strip()

    def desk(self):
        path = self.home / ".qa-fake" / "desk.json"
        return json.loads(path.read_text()) if path.exists() else {}

    def own_calculator(self):
        self.qa("need-no-window", "Calculator")
        self.qa("open", "Calculator", "--title", "Calculator")

    def test_one_mode_is_marked_and_restore_brings_back_the_saved_one(self):
        self.own_calculator()
        self.qa("marked", "Calculator", "View", "Basic")
        self.qa("marked", "Calculator", "View", "Scientific", code=1)
        self.qa("press", "Calculator", "View", "Programmer")
        self.qa("marked", "Calculator", "View", "Basic", code=1)
        self.qa("radio-save", *self.MODES)
        self.qa("press", "Calculator", "View", "Scientific")
        self.qa("marked", "Calculator", "View", "Scientific")
        self.qa("radio-restore", *self.MODES)
        self.qa("marked", "Calculator", "View", "Programmer")
        presses = len(self.desk()["pressed"])
        self.qa("radio-restore", *self.MODES)
        self.assertEqual(len(self.desk()["pressed"]), presses, "an unchanged mode is left alone")

    def test_restore_brings_back_a_calculator_that_was_quit_and_closes_only_that(self):
        self.own_calculator()
        self.qa("radio-save", *self.MODES)
        self.qa("press", "Calculator", "View", "Scientific")
        self.qa("fake", "quit", "Calculator")
        self.qa("radio-restore", *self.MODES)
        self.qa("marked", "Calculator", "View", "Basic")
        self.qa("close", "Calculator", "--any")
        self.assertEqual(self.desk()["windows"], [])

    def test_radio_commands_take_only_pressable_items(self):
        self.qa("radio-save", "Calculator", "View", "Basic", "RPN Mode", code=2)
        self.qa("radio-save", "Finder", "View", "as Icons", "as List", code=2)
        self.qa("radio-restore", "Calculator", "View", "Basic", "Math Notes…", code=2)
        self.qa("marked", "Calculator", "View", code=2)
        self.assertEqual(self.desk().get("pressed", []), [])

    def test_restore_without_a_save_presses_nothing(self):
        self.own_calculator()
        self.qa("radio-restore", *self.MODES, code=1)
        self.assertEqual(self.desk().get("pressed", []), [])

    def test_the_keypad_and_display_are_the_tasks_own_calculator(self):
        self.qa("keypad", "Calculator", "7", code=1)  # no record of Calculator's windows
        self.qa("fake", "window", "Calculator", "Calculator")  # yours
        self.qa("note", "Calculator")
        self.qa("open", "Calculator", "--title", "Calculator")
        self.qa("keypad", "Calculator", "7", code=1)
        # A fail, not a skip: quitting Calculator must not excuse a check.
        self.qa("display", "Calculator", code=1)
        self.assertNotIn("entry", self.desk()["windows"][0])

    def test_digits_type_a_number_and_clear_zeroes_it(self):
        self.own_calculator()
        self.assertEqual(self.qa("display", "Calculator"), "0")
        self.qa("keypad", "Calculator", "Clear", code=1)  # it reads All Clear at zero
        self.qa("keypad", "Calculator", "7", "4", "2", "9")
        self.assertEqual(self.qa("display", "Calculator"), "7429")
        self.qa("keypad", "Calculator", "All Clear", code=1)  # it reads Clear over a number
        self.qa("keypad", "Calculator", "Clear")
        self.assertEqual(self.qa("display", "Calculator"), "0")

    def test_the_keypad_takes_digits_and_clear_only(self):
        self.own_calculator()
        for label in ("Equals", "Add", "Delete", "Change Sign", "Show Sidebar", "Mode"):
            self.qa("keypad", "Calculator", "7", label, code=2)
        self.qa("keypad", "TextEdit", "7", code=2)
        self.qa("display", "TextEdit", code=2)
        self.assertEqual(self.qa("display", "Calculator"), "0")


class Filters(Sandbox):
    def ids(self, *args):
        r = self.run_suite("--list", *args, fake=False)
        self.assertEqual(r.returncode, 0, r.stderr)
        return r.stdout.split()

    def test_by_kind_wording_tag_and_id(self):
        by_id = {t["id"]: t for _, t in tasks()}
        self.assertEqual(self.ids(), sorted(by_id))
        self.assertTrue(all(by_id[i]["kind"] == "goal" for i in self.ids("--kind", "goal")))
        messy = self.ids("--wording", "messy", "--kind", "multi")
        self.assertTrue(messy)
        for i in messy:
            self.assertEqual((by_id[i]["wording"], by_id[i]["kind"]), ("messy", "multi"))
        spotify = self.ids("--tag", "spotify")
        self.assertGreaterEqual(len(spotify), 3)
        one = sorted(by_id)[0]
        self.assertEqual(self.ids(one), [one])
        self.assertEqual(self.ids("--id", one), [one])

    def test_a_filter_matching_nothing_is_an_error(self):
        r = self.run_suite("--id", "no-such-task", fake=False)
        self.assertEqual(r.returncode, 2)


class DryRun(Sandbox):
    def test_prints_the_plan_and_changes_nothing(self):
        r = self.run_suite("--dry-run", "--kind", "simple", fake=False)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("wingsuit do --json", r.stdout.replace(str(ROOT), ""))
        for _, t in tasks():
            if t["kind"] == "simple":
                self.assertIn(t["instruction"], r.stdout)
        self.assertEqual(tree(self.home), {})
        self.assertFalse(self.results.exists())


class SuccessReports(Sandbox):
    def test_claims_require_an_independent_comparison_and_clean_cleanup(self):
        d = self.synthetic("unchanged", check="echo 'still empty' >&2; exit 1")
        self.synthetic("matched", check="true")
        self.synthetic("broken", setup=["false"])
        self.synthetic("busy", setup=["qa skip 'busy'"])
        self.synthetic("unclean", cleanup="qa drop && exit 1")
        self.synthetic("missing", check="unknown_check_command")
        self.synthetic("bad-check", check="exit 2")
        self.synthetic("check-timeout", check="exit 124")
        self.synthetic("unavailable", check="qa skip 'not observable'")
        self.synthetic("self-report", tags=["self-report"])
        r = self.run_suite("--tasks", str(d), env=base_env(self.home, QA_STUB="noop"))
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        rows = {x["id"]: x for x in self.records()}
        self.assertEqual([k for k, x in rows.items() if x["false_success"]], ["unchanged"])
        self.assertEqual(rows["unchanged"]["status"], "fail")
        self.assertIs(rows["unchanged"]["check_ok"], False)
        self.assertIs(rows["matched"]["check_ok"], True)
        self.assertIn("cleanup_error", rows["unclean"])
        for name in ("missing", "bad-check", "check-timeout"):
            self.assertEqual(rows[name]["status"], "error", name)
            self.assertNotIn("check_ok", rows[name], name)
        for name, row in rows.items():
            self.assertEqual(row["reported_success"], name not in ("broken", "busy"), name)
        self.assertIn("False successes: 1 of 2 independently checked", r.stdout)
        self.assertRegex(r.stdout, r"unchanged\s+.*Somewhere.*still empty")

    def test_only_completed_reports_count_even_if_the_process_exits_zero(self):
        d = self.synthetic("answer")
        for name in ("nonzero", "late", "mixed", "empty", "preview"):
            self.synthetic(name)
        stub = self.tmp / "wingsuit"
        stub.write_text("""#!/bin/sh
[ "$QA_FAKE" = 1 ] || exit 2
case "$QA_TASK" in
  empty) exit 0 ;;
  preview) echo '{"outcome":"would_do"}'; exit 0 ;;
  mixed) echo '{"outcome":"failed"}' ;;
  late) echo 'wingsuit: gave up after 5 s' >&2 ;;
esac
echo '{"outcome":"answered","answer":"I found it"}'
if [ "$QA_TASK" = nonzero ]; then exit 1; fi
""")
        stub.chmod(0o755)
        r = self.run_suite("--tasks", str(d), "--wingsuit", str(stub))
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        rows = self.records()
        for row in rows:
            self.assertEqual(row["false_success"], row["id"] == "answer", row)
            self.assertEqual(row["reported_success"], row["id"] == "answer", row)
        self.assertIn("False successes: 1 of 1 independently checked", r.stdout)

    def test_unusable_check_cannot_produce_a_pass_or_a_false_success(self):
        for check in (None, "    ", "# placeholder"):
            with self.subTest(check=check):
                d = self.synthetic("no-check", check=check)
                r = self.run_suite("--tasks", str(d))
                self.assertNotEqual(r.returncode, 0)
                self.assertIn("check", r.stderr)
                self.assertFalse(self.results.exists())


class Runner(Sandbox):
    def test_failed_cleanup_marks_an_otherwise_successful_run_as_incomplete(self):
        d = self.synthetic("cleanup", cleanup="echo 'unverified close' >&2; exit 1")
        r = self.run_suite("--tasks", str(d))
        self.assertEqual(r.returncode, 1)
        (rec,) = self.records()
        self.assertTrue(rec["check_ok"])
        self.assertEqual(rec["status"], "error")
        self.assertIn("unverified close", rec["cleanup_error"])

    def test_records_time_last_text_and_outcomes(self):
        d = self.synthetic("one", fake_answer="it is 42", check="qa answer-has 42")
        r = self.run_suite("--tasks", str(d))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        (rec,) = self.records()
        self.assertEqual(rec["status"], "pass")
        self.assertEqual(rec["last"], "it is 42")
        self.assertGreaterEqual(rec["wall_s"], 0)
        self.assertEqual(rec["kind"], "simple")
        self.assertEqual(rec["wording"], "plain")
        self.assertEqual(rec["wingsuit_exit"], 0)
        self.assertTrue(rec["outcomes"])
        self.assertGreater(rec["t_ns"], 0)

    def test_the_echoed_instruction_is_not_an_answer(self):
        d = self.synthetic(
            "echo",
            instruction="say the magic number 7777",
            check="qa answer-has 7777",
            fake_solve="true",
        )
        r = self.run_suite("--tasks", str(d))
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)

    def test_a_click_label_is_not_an_answer(self):
        d = self.synthetic(
            "label", check="qa answer-has Dark", fake_solve="true", fake_did=["Dark"]
        )
        r = self.run_suite("--tasks", str(d))
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)

    def test_a_failed_step_records_the_error(self):
        d = self.synthetic("boom")
        r = self.run_suite("--tasks", str(d), env=base_env(self.home, QA_STUB="fail"))
        self.assertEqual(r.returncode, 1)
        (rec,) = self.records()
        self.assertEqual(rec["status"], "fail")
        self.assertIn("I couldn't find it", rec["last"])
        self.assertEqual(rec["wingsuit_exit"], 1)

    def test_a_successful_check_cannot_hide_a_failed_command(self):
        d = self.synthetic("disagree", check="true")
        r = self.run_suite("--tasks", str(d), env=base_env(self.home, QA_STUB="fail"))
        self.assertEqual(r.returncode, 1, r.stdout)
        (rec,) = self.records()
        self.assertTrue(rec["check_ok"])
        self.assertEqual(rec["status"], "fail")
        self.assertEqual(rec["wingsuit_exit"], 1)
        self.assertIn("check passed", rec["reason"])

    def test_a_hang_is_killed_scored_as_a_fail_and_cleaned_up(self):
        # The check would pass: a task that never comes back is still a fail.
        d = self.synthetic("hang", timeout_s=1, check="true")
        env = base_env(self.home, QA_STUB="hang", QA_KILL_GRACE_S="1")
        r = self.run_suite("--tasks", str(d), env=env, timeout=30)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        (rec,) = self.records()
        self.assertTrue(rec["timed_out"])
        self.assertFalse(rec["reported_success"])
        self.assertFalse(rec["false_success"])
        self.assertEqual(rec["status"], "fail")
        self.assertFalse((self.home / "WingsuitTests" / "made.txt").exists())

    def test_interrupt_still_cleans_up_and_stops_the_suite(self):
        d = self.synthetic("a1", timeout_s=60)
        self.synthetic("a2", timeout_s=60)
        env = base_env(self.home, QA_STUB="hang")
        proc = subprocess.Popen(
            [str(RUNNER), "--fake", "--fake-home", str(self.home), "--tasks", str(d),
             "--results", str(self.results)],
            env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        made = self.home / "WingsuitTests" / "made.txt"
        for _ in range(200):
            if made.exists():
                break
            time.sleep(0.05)
        self.assertTrue(made.exists())
        time.sleep(0.3)
        proc.send_signal(signal.SIGINT)
        out, err = proc.communicate(timeout=30)
        self.assertEqual(proc.returncode, 130, out + err)
        self.assertFalse(made.exists())
        self.assertEqual([x["id"] for x in self.records()], ["a1"])

    def test_skip_and_setup_error_run_nothing_after(self):
        d = self.synthetic(
            "skipme",
            setup=['qa skip "Finder has windows open"'],
            cleanup='printf x > "$HOME/cleanup-ran"',
        )
        self.synthetic("broken", setup=["false"], cleanup='printf x > "$HOME/cleanup-ran"')
        r = self.run_suite("--tasks", str(d))
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        by_id = {x["id"]: x for x in self.records()}
        self.assertEqual(by_id["skipme"]["status"], "skip")
        self.assertIn("Finder has windows open", by_id["skipme"]["reason"])
        self.assertEqual(by_id["broken"]["status"], "error")
        self.assertFalse((self.home / "cleanup-ran").exists())
        self.assertNotIn("wall_s", by_id["skipme"])

    def test_skips_alone_are_not_a_failure(self):
        d = self.synthetic("skipme", setup=['qa skip "no Spotify"'])
        r = self.run_suite("--tasks", str(d))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def desk(self):
        return json.loads((self.home / ".qa-fake" / "desk.json").read_text())

    def test_a_draft_restored_at_launch_is_seen_and_never_closed(self):
        # TextEdit reopens unsaved drafts when it launches. They have no window until then, so
        # the guard must launch it before it looks.
        d = self.synthetic(
            "restored",
            setup=['qa fake restore TextEdit Untitled "my novel"', "qa need-no-window TextEdit"],
        )
        r = self.run_suite("--tasks", str(d))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        (rec,) = self.records()
        self.assertEqual(rec["status"], "skip", rec)
        self.assertEqual([w["text"] for w in self.desk()["windows"]], ["my novel"])

    def test_the_blank_window_a_launch_makes_is_the_tasks_own(self):
        d = self.synthetic(
            "blank",
            setup=['qa fake restore TextEdit Untitled ""', "qa need-no-window TextEdit"],
            check="qa text-has TextEdit --new hello",
            cleanup="qa close TextEdit\nqa drop",
            fake_solve="qa fake text TextEdit Untitled hello",
        )
        r = self.run_suite("--tasks", str(d))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        (rec,) = self.records()
        self.assertEqual(rec["status"], "pass", rec)
        self.assertEqual(self.desk()["windows"], [])

    def test_what_the_task_left_behind_is_reported_and_kept(self):
        d = self.synthetic("stray", fake_solve='printf y > "$T/done.txt"; mkdir "$T/untitled folder"')
        r = self.run_suite("--tasks", str(d))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        (rec,) = self.records()
        self.assertEqual(rec["leftovers"], ["done.txt", "untitled folder"])
        self.assertIn("untitled folder", r.stdout)
        self.assertTrue((self.home / "WingsuitTests" / "untitled folder").is_dir())

    def test_claim_never_touches_a_file_it_did_not_make(self):
        mine = self.home / "WingsuitTests" / "made.txt"
        mine.parent.mkdir()
        mine.write_text("the user's own")
        d = self.synthetic("claimed")
        r = self.run_suite("--tasks", str(d))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        (rec,) = self.records()
        self.assertEqual(rec["status"], "skip")
        self.assertEqual(mine.read_text(), "the user's own")

    def test_claim_takes_back_its_own_leftovers(self):
        d = self.synthetic("left", cleanup="true")
        self.assertEqual(self.run_suite("--tasks", str(d)).returncode, 0)
        shutil.rmtree(self.results)
        (self.home / "WingsuitTests" / "done.txt").unlink()
        self.assertEqual(self.run_suite("--tasks", str(d)).returncode, 0)
        (rec,) = self.records()
        self.assertEqual(rec["status"], "pass")

    def test_claim_refuses_paths_outside_the_tests_folder(self):
        for bad in ("../escape", "/etc/hosts", ".state", "a/../../b", ""):
            with self.subTest(bad):
                r = subprocess.run(
                    [sys.executable, str(DESK), "claim", bad],
                    env=base_env(self.home, QA_FAKE="1", QA_TASK="t"),
                    capture_output=True, text=True,
                )
                self.assertEqual(r.returncode, 2, r.stderr)

    def test_lock_check_uses_the_active_console_session(self):
        import qa_teammate as qa
        for active_locked in (True, False):
            root = {"IOConsoleUsers": [
                {"kCGSSessionOnConsoleKey": False, "CGSSessionScreenIsLocked": not active_locked},
                {"kCGSSessionOnConsoleKey": True, "CGSSessionScreenIsLocked": active_locked},
            ]}
            with patch.object(qa.sys, "platform", "darwin"), patch.object(
                qa.subprocess, "check_output", return_value=plistlib.dumps(root)
            ):
                self.assertEqual(qa.screen_locked(), active_locked)

    def test_locked_desktop_blocks_setup_and_preflight_but_not_fake_tasks(self):
        import qa_teammate as qa
        task = qa.load_tasks(SUITE)[0]
        with patch.object(qa, "screen_locked", return_value=True) as check, \
                patch.object(qa, "sh", side_effect=AssertionError("touched the desktop")):
            self.assertNotEqual(qa.main(["--preflight"]), 0)
            record = qa.run_task(task, str(STUB), base_env(self.home), qa.parse_args([]))
            self.assertEqual(record["status"], "error")
            self.assertIn("locked", record["reason"])
            check.reset_mock()
            with patch.object(qa, "sh", return_value=(qa.SKIP, "fixture")):
                qa.run_task(task, str(STUB), base_env(self.home), qa.parse_args(["--fake"]))
            check.assert_not_called()

    def test_stats(self):
        sys.path.insert(0, str(ROOT / "scripts"))
        import qa_teammate

        self.assertEqual(qa_teammate.median([3, 1, 2]), 2)
        self.assertEqual(qa_teammate.median([4, 1, 2, 3]), 2.5)
        self.assertEqual(qa_teammate.p95(list(range(1, 101))), 95)
        self.assertEqual(qa_teammate.p95([7]), 7)


FAKE_CUA = r"""#!/usr/bin/env python3
import json, os, sys
fx = os.environ["FX"]
log = os.environ["CUA_LOG"]
def load(name):
    with open(os.path.join(fx, name)) as f:
        return json.load(f)["response"]["result"]
for line in sys.stdin:
    msg = json.loads(line)
    if "id" not in msg:
        continue
    if msg["method"] == "initialize":
        result = {"protocolVersion": "2025-06-18", "capabilities": {}, "serverInfo": {}}
    else:
        name = msg["params"]["name"]
        with open(log, "a") as f:
            f.write(json.dumps(msg["params"]) + "\n")
        if name == "list_windows":
            result = load("list_windows_pid.json")
        elif name == "get_window_state":
            result = load("get_window_state_elements.json")
        else:
            result = {"content": [], "structuredContent": {"status": "ok"}}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": result}) + "\n")
    sys.stdout.flush()
"""


REPLAY_DESK = """
import runpy, sys
from unittest.mock import patch
helper = runpy.run_path(sys.argv[1])
# Availability comes from the replay, never pgrep or a launch on the host.
helper['RealDesk'].pid = lambda self, app: next(
    (w['pid'] for w in self.windows(app, everything=True)), None)
with patch('subprocess.run', side_effect=AssertionError('a replay tried to run a real command')):
    helper['main'](sys.argv[2:])
"""


class RealDeskOverFixtures(Sandbox):
    """The real desktop backend, speaking MCP to a fake cua-driver that replays captures."""

    def qa(self, *args, **extra):
        fake = self.tmp / "cua-driver"
        fake.write_text(FAKE_CUA.replace("/usr/bin/env python3", sys.executable))
        fake.chmod(0o755)
        env = base_env(self.home, **{
            "QA_TASK": "t", "CUA_DRIVER": str(fake), "FX": str(FIXTURES),
            "CUA_LOG": str(self.tmp / "cua.log"), "QA_SKIP_TRUST": "1", **extra,
        })
        return subprocess.run(
            [sys.executable, "-c", REPLAY_DESK, str(DESK), *args], env=env, capture_output=True, text=True,
            timeout=60,
        )

    def calls(self):
        log = self.tmp / "cua.log"
        return [json.loads(x) for x in log.read_text().splitlines()] if log.exists() else []

    def test_titles_and_text_come_from_the_accessibility_tree(self):
        r = self.qa("titles", "TextEdit")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.splitlines(), ["wingsuit-probe.txt"])
        r = self.qa("text", "TextEdit")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("wingsuit-probe.txt", r.stdout)
        for call in self.calls():
            self.assertNotIn("delivery_mode", call["arguments"])

    def test_new_titles_need_a_record(self):
        r = self.qa("titles", "TextEdit", "--new")
        self.assertEqual((r.returncode, r.stdout), (0, ""), r.stderr)

    def test_close_without_a_record_touches_nothing(self):
        r = self.qa("close", "TextEdit", "--any")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertNotIn("click", [c["name"] for c in self.calls()])

    def test_close_presses_only_the_close_button_of_an_owned_new_window(self):
        state = self.home / "WingsuitTests" / ".state" / "qa"
        state.mkdir(parents=True)
        (state / "t.before.TextEdit").write_text("[]")
        r = self.qa("close", "TextEdit")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertNotIn("click", [c["name"] for c in self.calls()], "not an owned title")
        r = self.qa("close", "TextEdit", "--title", "wingsuit-probe.txt")
        self.assertEqual(r.returncode, 0, r.stderr)
        clicks = [c["arguments"] for c in self.calls() if c["name"] == "click"]
        self.assertTrue(clicks)
        self.assertEqual(clicks[0]["element_token"], "s00000003:2")

    def handlers(self, *pairs):
        import plistlib
        prefs = self.home / "Library" / "Preferences" / "com.apple.LaunchServices"
        prefs.mkdir(parents=True, exist_ok=True)
        rows = [{"LSHandlerURLScheme": scheme, "LSHandlerRoleAll": app} for scheme, app in pairs]
        with open(prefs / "com.apple.launchservices.secure.plist", "wb") as f:
            plistlib.dump({"LSHandlers": rows}, f, fmt=plistlib.FMT_BINARY)

    def test_another_default_browser_means_skip(self):
        # A page with no browser named opens in yours: the task would land among your tabs.
        self.handlers(("mailto", "com.apple.mail"), ("https", "company.thebrowser.dia"))
        r = self.qa("need-default-browser", "Safari")
        self.assertEqual(r.returncode, 75, r.stderr)
        self.assertIn("company.thebrowser.dia", r.stderr)

    def test_safari_as_the_default_browser_goes_on(self):
        self.handlers(("https", "com.apple.Safari"))
        self.assertEqual(self.qa("need-default-browser", "Safari").returncode, 0)

    def test_no_handler_list_means_safari(self):
        self.assertEqual(self.qa("need-default-browser", "Safari").returncode, 0)

    def test_the_http_handler_counts_when_https_has_none(self):
        self.handlers(("http", "org.mozilla.firefox"))
        r = self.qa("need-default-browser", "Safari")
        self.assertEqual(r.returncode, 75, r.stderr)

    def test_a_window_of_yours_means_skip(self):
        r = self.qa("need-no-window", "TextEdit")
        self.assertEqual(r.returncode, 75, r.stderr)
        self.assertIn("TextEdit", r.stderr)

    def test_presses_are_allowlisted(self):
        r = self.qa("press", "Spotify", "Playback", "Play")
        self.assertEqual(r.returncode, 2)
        r = self.qa("press", "Finder", "File", "Move to Trash")
        self.assertEqual(r.returncode, 2)

    def test_open_refuses_files_outside_the_tests_folder(self):
        r = self.qa("open", "TextEdit", "/etc/hosts")
        self.assertEqual(r.returncode, 2, r.stderr)

    def calculator(self, *labels):
        """A replay of one new Calculator window whose buttons carry `labels`."""
        fx = Path(tempfile.mkdtemp(prefix="fx.", dir=self.tmp))
        window = {
            "app_name": "Calculator", "bounds": {"x": 40, "y": 60, "width": 230, "height": 400},
            "is_on_screen": True, "layer": 0, "on_current_space": True, "pid": 4242,
            "title": "Calculator", "window_id": 777, "z_index": 0,
        }
        buttons = [
            {"element_token": f"s1:{n}", "role": "AXButton", "subrole": None, "label": label,
             "title": None, "value": None}
            for n, label in enumerate(labels)
        ]
        for name, content in (("list_windows_pid.json", {"windows": [window]}),
                              ("get_window_state_elements.json", {"elements": buttons})):
            (fx / name).write_text(json.dumps(
                {"response": {"result": {"content": [], "structuredContent": content}}}))
        state = self.home / "WingsuitTests" / ".state" / "qa"
        state.mkdir(parents=True, exist_ok=True)
        (state / "t.before.Calculator").write_text("[]")
        return str(fx)

    def test_the_keypad_clicks_each_labelled_button_in_the_background(self):
        fx = self.calculator("Delete", "All Clear", "7", "8", "Equals")
        r = self.qa("keypad", "Calculator", "7", "8", "7", FX=fx)
        self.assertEqual(r.returncode, 0, r.stderr)
        clicks = [c["arguments"] for c in self.calls() if c["name"] == "click"]
        self.assertEqual([c["element_token"] for c in clicks], ["s1:2", "s1:3", "s1:2"])
        self.assertEqual({c["delivery_mode"] for c in clicks}, {"background"})

    def test_the_keypad_presses_nothing_unless_each_label_is_one_button(self):
        for labels in (("7", "7"), ("8", "Clear")):
            with self.subTest(labels=labels):
                fx = self.calculator(*labels)
                r = self.qa("keypad", "Calculator", "7", FX=fx)
                self.assertEqual(r.returncode, 1, r.stderr)
                self.assertNotIn("click", [c["name"] for c in self.calls()])


class Stub(unittest.TestCase):
    def test_prints_canned_results(self):
        r = subprocess.run(
            [str(STUB), "do", "--json", "hello"],
            env=base_env("/nonexistent"), capture_output=True, text=True, timeout=30,
        )
        self.assertEqual(r.returncode, 0, r.stderr)
        line = json.loads(r.stdout.splitlines()[0])
        self.assertEqual((line["task"], line["outcome"]), ("hello", "done"))


if __name__ == "__main__":
    unittest.main()
