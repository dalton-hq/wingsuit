"""Hermetic tests for the teammate suite and its runner (scripts/qa-teammate.sh --self-test).

Nothing here touches the desktop, the mic or the network: HOME is a temp dir, the desktop is
the fake one inside evals/teammate/helpers/desk.py, `wingsuit` is scripts/qa-stub-wingsuit,
and the cua-driver protocol is exercised against a fake server replaying captured fixtures.
"""

import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUNNER = ROOT / "scripts" / "qa-teammate.sh"
STUB = ROOT / "scripts" / "qa-stub-wingsuit"
SUITE = ROOT / "evals" / "teammate"
DESK = SUITE / "helpers" / "desk.py"
FIXTURES = ROOT / "docs" / "reference" / "cua-driver-fixtures"

KINDS = {"simple", "multi", "goal"}
WORDINGS = {"plain", "casual", "indirect", "messy"}


def tasks():
    out = []
    for path in sorted(SUITE.glob("*.toml")):
        out.append((path, tomllib.loads(path.read_text())))
    return out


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
        instructions = [t["instruction"] for _, t in all_tasks]
        self.assertEqual(len(set(instructions)), len(instructions))

    def test_every_task_is_complete(self):
        for path, t in tasks():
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
        for path, t in tasks():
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
        for path, t in tasks():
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
        for path, t in tasks():
            with self.subTest(path.name):
                self.assertIsNone(forbidden.search(t["instruction"]), t["instruction"])


class FakeRuns(Sandbox):
    """The whole suite against the fake desktop and the stub."""

    def test_every_task_passes_when_the_work_is_done_and_leaves_nothing(self):
        r = self.run_suite()
        self.assertEqual(r.returncode, 0, r.stdout[-6000:] + r.stderr[-4000:])
        recs = self.records()
        self.assertEqual(len(recs), len(tasks()))
        bad = [(x["id"], x["status"], x.get("reason")) for x in recs if x["status"] != "pass"]
        self.assertEqual(bad, [])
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
        left = [k for k in tree(self.home / "WingsuitTests") if not k.startswith(".state")]
        self.assertEqual(left, [])

    def test_summary_reports_rates_and_times(self):
        r = self.run_suite("--kind", "goal")
        self.assertEqual(r.returncode, 0, r.stderr[-4000:])
        for needle in ("by kind", "by wording", "goal", "median", "p95", "100%"):
            self.assertIn(needle, r.stdout)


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


class Runner(Sandbox):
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

    def test_a_hang_is_killed_scored_as_a_fail_and_cleaned_up(self):
        # The check would pass: a task that never comes back is still a fail.
        d = self.synthetic("hang", timeout_s=1, check="true")
        env = base_env(self.home, QA_STUB="hang", QA_KILL_GRACE_S="1")
        r = self.run_suite("--tasks", str(d), env=env, timeout=30)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        (rec,) = self.records()
        self.assertTrue(rec["timed_out"])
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


class RealDeskOverFixtures(Sandbox):
    """The real desktop backend, speaking MCP to a fake cua-driver that replays captures."""

    def qa(self, *args, **extra):
        fake = self.tmp / "cua-driver"
        fake.write_text(FAKE_CUA.replace("/usr/bin/env python3", sys.executable))
        fake.chmod(0o755)
        env = base_env(
            self.home, QA_TASK="t", CUA_DRIVER=str(fake), FX=str(FIXTURES),
            CUA_LOG=str(self.tmp / "cua.log"), QA_SKIP_TRUST="1", **extra,
        )
        return subprocess.run(
            [sys.executable, str(DESK), *args], env=env, capture_output=True, text=True,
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
