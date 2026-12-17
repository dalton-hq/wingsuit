"""Offline only. From the repo root run python3 -B -m unittest scripts.test_qa_panel."""

import contextlib
import io
import json
import os
import plistlib
import subprocess
import unittest
from dataclasses import replace
from pathlib import Path
from unittest.mock import Mock, patch

if __package__:
    from . import qa_panel as driver, qa_teammate as runner
else:
    import qa_panel as driver
    import qa_teammate as runner


REQUEST = "Compute a private sample"
DONE = "Agent A, done"
LIVE = "Agent A, working"


def buttons(*names):
    return tuple(driver.Button(name, True, i + 10) for i, name in enumerate(names))


def view(*body, draft="empty", header=driver.READY, extra=(), number=42):
    controls = ["Settings", "Talk", *extra]
    if body:
        controls.append("Hide steps")
    if draft == "own":
        controls.append(driver.SEND)
    return driver.Window(number, buttons(*controls), ("Wingsuit", header, *body), 1, draft)


def result(value, *more):
    return view(value, *more, DONE, "Agent A", "Step complete", "⌥ Space", "talk", "↩", "send",
                extra=("Copy result",))


def sent(w):
    return replace(w, draft="own", buttons=w.buttons + buttons(driver.SEND))


IDLE = view()
BUSY = view(LIVE, header="· 1 agent", extra=("Stop all", "Stop Agent A"))
READY = view(DONE)


class FakeAX:
    """Script snapshots. A stable last snapshot keeps returning until the deadline."""
    def __init__(self, *views):
        self.views = list(views)
        self.actions = []
        self.now = 0

    def monotonic(self):
        return self.now

    def sleep(self, duration):
        self.now += duration

    def read(self, request):
        view = self.views.pop(0) if len(self.views) > 1 else self.views[0]
        return view if isinstance(view, list) else [view]

    def press(self, w, button, request=""):
        self.actions.append((button.name, w.number, request))

    def write(self, w, expected, value):
        self.actions.append(("write", w.number, expected, value))

    def run(self, timeout=2):
        return driver.run_task(self, REQUEST, timeout, self)


class PanelTests(unittest.TestCase):
    def test_expired_failure_history_never_verifies_or_hides_a_new_failure(self):
        old = view("Agent A, failed", "Couldn’t finish this step")
        self.assertEqual(FakeAX(old, sent(old), old, BUSY, result("new")).run(), "new")
        for after in [(old,), (BUSY, old), (BUSY, READY, old)]:
            ax = FakeAX(old, sent(old), *after)
            with self.assertRaisesRegex(driver.Refused, "agent failed"):
                ax.run()
            self.assertEqual([a[0] for a in ax.actions], ["write", driver.SEND])

    def test_only_a_stale_traversal_can_be_repeated_after_send(self):
        for transient, ok in [(1, True), (3, False)]:
            ax = FakeAX(IDLE, sent(IDLE), BUSY, result("verified"))
            read = ax.read
            counter = iter([False, False, False] + [True] * transient)

            def during_animation(request):
                if next(counter, False):
                    raise driver.StaleView("Accessibility view changed")
                return read(request)

            ax.read = during_animation
            if ok:
                self.assertEqual(ax.run(), "verified")
            else:
                with self.assertRaises(driver.StaleView):
                    ax.run()
            self.assertEqual(ax.actions, [("write", 42, "", REQUEST), (driver.SEND, 42, REQUEST)])

    def test_local_countdown_can_only_be_observed_after_our_own_send(self):
        soft = view("Agent A, confirm", "· say stop to cancel",
                    header="· 1 agent", extra=("Stop",))
        ax = FakeAX(IDLE, sent(IDLE), BUSY, soft, soft, READY)
        self.assertEqual(ax.run(), "")
        self.assertEqual(ax.actions, [("write", 42, "", REQUEST), (driver.SEND, 42, REQUEST)])
        for state, error in [
                ((soft,), driver.Refused),
                ((IDLE, sent(IDLE), soft), TimeoutError),
                ((IDLE, sent(IDLE), replace(soft, buttons=soft.buttons + buttons("Approve"))), driver.Refused)]:
            ax = FakeAX(*state)
            with self.assertRaises(error):
                ax.run()
            self.assertFalse(any(a[0] in ("Approve", "Stop") for a in ax.actions))

    def test_launch_from_both_idle_controls_once(self):
        for name in driver.OPEN:
            with self.subTest(name=name):
                dock = driver.Window(91, buttons(name))
                ax = FakeAX(dock, dock, IDLE, sent(IDLE), BUSY, READY)
                self.assertEqual(ax.run(), "")
                self.assertEqual(ax.actions, [(name, 91, ""), ("write", 42, "", REQUEST),
                                              (driver.SEND, 42, REQUEST)])

    def test_never_open_or_write_on_ambiguity(self):
        dock = driver.Window(7, buttons(*driver.OPEN))
        cases = [
            [], dock, [IDLE, view(number=43)], replace(IDLE, buttons=buttons("Talk")),
            replace(IDLE, texts=("Another surface", driver.READY)), view(draft="other"),
            view(extra=("Show steps",)), view(extra=("Send request",)), BUSY,
            [IDLE, driver.Window(7, buttons("Stop"))],
            [IDLE, driver.Window(7, buttons("Resume Agent A"))],
            view("Agent A, confirm"), view(header="· waiting"), view(header="· reconnecting"),
            view(extra=("Approve",)), view(extra=("Allow access",)), view(extra=("Confirm",)),
        ]
        for frame in cases:
            with self.subTest(frame=frame):
                ax = FakeAX(frame)
                with self.assertRaises(driver.Refused):
                    ax.run()
                self.assertEqual(ax.actions, [])

    def test_changed_draft_job_or_window_prevents_press_and_cleanup(self):
        for changed in (view(draft="other"), sent(BUSY), sent(view(number=43)),
                        sent(view(extra=("Confirm",))), sent(result("unrelated"))):
            ax = FakeAX(IDLE, changed)
            with self.assertRaises(driver.Refused):
                ax.run()
            self.assertEqual(ax.actions, [("write", 42, "", REQUEST)])

    def test_only_own_unsubmitted_draft_can_be_removed(self):
        ax = FakeAX(IDLE, replace(IDLE, draft="own"))
        with self.assertRaisesRegex(driver.Refused, "Send request"):
            ax.run()
        self.assertEqual(ax.actions, [("write", 42, "", REQUEST), ("write", 42, REQUEST, "")])

    def test_missing_or_stale_terminal_evidence_never_succeeds(self):
        old = result("old result")
        for before, after in [(IDLE, IDLE), (IDLE, sent(IDLE)), (old, old), (READY, READY),
                              (READY, view(DONE, "another step")), (old, view(DONE))]:
            ax = FakeAX(before, sent(before), after)
            with self.assertRaises(TimeoutError):
                ax.run()
            self.assertEqual(len(ax.actions), 2)

    def test_fast_answer_only_from_the_message_and_detail(self):
        old = result("prior value")
        current = result("New receipt", "A second line", "YOU SAID", "private transcript")
        unrelated = driver.Window(37, buttons(driver.OPEN[1]), ("unrelated",))
        ax = FakeAX(old, sent(old), old, [current, unrelated])
        self.assertEqual(ax.run(), "New receipt\nA second line")
        self.assertEqual(len(ax.actions), 2)

    def test_receipt_reuse_requires_a_real_intervening_cycle(self):
        old = result("same answer")
        self.assertEqual(FakeAX(old, sent(old), BUSY, old).run(), "same answer")
        ambiguous = replace(BUSY, buttons=BUSY.buttons + buttons("Copy result"))
        with self.assertRaises(TimeoutError):
            FakeAX(old, sent(old), ambiguous, old).run()

    def test_requires_all_active_agents_and_stable_success(self):
        multiple = view(LIVE, "Agent B, working", header="· 2 agents")
        done = view(DONE, "Agent B, done")
        ax = FakeAX(READY, sent(READY), multiple, READY, READY, done)
        self.assertEqual(ax.run(), "")
        self.assertEqual(ax.views, [done])
        with self.assertRaises(TimeoutError):
            FakeAX(IDLE, sent(IDLE), multiple, READY).run()
        with self.assertRaisesRegex(driver.Refused, "failed"):
            FakeAX(IDLE, sent(IDLE), BUSY, READY, view("Agent A, failed")).run()

    def test_no_active_deadline_extension_and_no_stop_or_retry(self):
        ax = FakeAX(IDLE, sent(IDLE), BUSY)
        with self.assertRaises(TimeoutError):
            ax.run(0.35)
        self.assertEqual(ax.now, 0.35)
        self.assertEqual([a[0] for a in ax.actions], ["write", driver.SEND])

    def test_visible_failures_take_precedence_after_send(self):
        failures = [view("Agent A, " + state) for state in
                    ("failed", "cancelled", "waiting", "paused", "confirm", "unknown")]
        failures += [view(DONE, header="· " + state) for state in
                     ("needs attention", "waiting", "can't connect", "starting",
                      "core not running", "needs a reinstall", "reconnecting")]
        failures += [view("Stopped", DONE), view(DONE, extra=("Resume",)), result(REQUEST),
                     view(DONE, "Agent B, failed"), view(DONE, DONE), view(draft="other"),
                     view(DONE, extra=("Copy result",)), view(DONE, number=16)]
        for frame in failures:
            with self.subTest(frame=frame):
                ax = FakeAX(IDLE, sent(IDLE), BUSY, frame)
                with self.assertRaises(driver.Refused):
                    ax.run()
                self.assertEqual([a[0] for a in ax.actions], ["write", driver.SEND])

    def test_no_transcript_or_history_in_action_success(self):
        terminal = view("YOU SAID", REQUEST, DONE, "private step")
        self.assertEqual(FakeAX(IDLE, sent(IDLE), terminal).run(), "")

    def test_no_status_spoofing_or_missing_agent(self):
        for frame in (view("YOU SAID", DONE), view(DONE, header="· 2 agents")):
            with self.assertRaises(TimeoutError):
                FakeAX(IDLE, sent(IDLE), frame).run()
        with self.assertRaises(TimeoutError):
            FakeAX(IDLE, sent(IDLE), view(LIVE, header="· 2 agents"), READY).run()
        for label in ("Copy details", "Details copied"):
            with self.assertRaisesRegex(driver.Refused, "needs attention"):
                FakeAX(IDLE, sent(IDLE), view(DONE, extra=(label,))).run()

    def test_changed_native_window_or_draft_blocks_input(self):
        ax = driver.PanelAX.__new__(driver.PanelAX)
        ax.check = ax.owner = Mock()
        ax.attr = Mock(return_value=71)
        ax.flag = Mock(return_value=False)
        ax.draft = Mock(return_value="other")
        ax.number = Mock(return_value=81)
        ax.ax = Mock()
        with self.assertRaisesRegex(driver.Refused, "different window"):
            ax.write(IDLE, "", REQUEST)
        ax.number.return_value = IDLE.number
        with self.assertRaisesRegex(driver.Refused, "draft changed"):
            ax.press(sent(IDLE), sent(IDLE).buttons[-1], REQUEST)
        ax.ax.AXUIElementSetAttributeValue.assert_not_called()
        ax.ax.AXUIElementPerformAction.assert_not_called()

    def test_exact_process_or_refuse(self):
        def proc(pid, path, size):
            path.value = os.fsencode(driver.INSTALLED)
            return len(path.value)
        native = Mock()
        native.proc_pidpath.side_effect = proc
        with patch.object(driver.c, "CDLL", return_value=native), \
                patch.object(driver.subprocess, "check_output") as query:
            query.side_effect = [b"51\n", b"session", plistlib.dumps({"IOConsoleLocked": False})]
            self.assertEqual(driver.installed(), (51, b"session"))
            query.side_effect = [b"51\n52\n"]
            with self.assertRaises(driver.Refused):
                driver.installed()
            query.side_effect = [b"51\n", b"session", plistlib.dumps({"IOConsoleLocked": True})]
            with self.assertRaises(driver.Refused):
                driver.installed()
            native.proc_pidpath.side_effect = None
            native.proc_pidpath.return_value = 0
            query.side_effect = [b"51\n"]
            with self.assertRaises(driver.Refused):
                driver.installed()

    def test_process_replacement_and_disabled_fields(self):
        ax = driver.PanelAX.__new__(driver.PanelAX)
        ax.identity = (32, b"previous")
        with patch.object(driver, "installed", return_value=(32, b"replacement")):
            with self.assertRaisesRegex(driver.Refused, "process changed"):
                ax.check()
        ax.text = Mock(side_effect=["AXTextField", "AXSecureTextField",
                                   "AXTextField", "AXStandardTextField"])
        ax.flag = Mock(return_value=False)
        for _ in range(2):
            with self.assertRaises(driver.Refused):
                ax.draft(17, REQUEST)


class ProtocolTests(unittest.TestCase):
    def call(self, fake, env=None):
        out, err = io.StringIO(), io.StringIO()
        with patch.object(driver, "PanelAX", return_value=fake) as construct, \
                patch.dict(os.environ, env or {}, clear=True), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = driver.main(["do", "--json", "--timeout-s", "9", REQUEST])
        return code, out.getvalue(), err.getvalue(), construct

    def test_runner_receives_only_the_verified_answer(self):
        ax = FakeAX(IDLE, sent(IDLE), result("Receipt", "YOU SAID", REQUEST))
        code, out, err, _ = self.call(ax)
        lines, answer = runner.read_output(out, REQUEST)
        self.assertEqual((code, answer, err), (0, "Receipt", ""))
        self.assertEqual(lines[0]["outcome"], "answered")
        self.assertNotIn(REQUEST, out)

    def test_no_failure_text_or_private_exceptions_leak(self):
        for problem in (TimeoutError(), RuntimeError("private exception")):
            fake = Mock()
            fake.read.side_effect = problem
            code, out, err, _ = self.call(fake)
            self.assertNotEqual(code, 0)
            self.assertEqual(json.loads(out)["outcome"], "failed")
            self.assertEqual(runner.read_output(out, REQUEST)[1], "")
            self.assertNotIn("private", out + err)
            self.assertEqual("gave up after" in err, isinstance(problem, TimeoutError))

    def test_fake_mode_never_touches_ax(self):
        code, _, _, construct = self.call(None, {"QA_FAKE": "1"})
        self.assertNotEqual(code, 0)
        construct.assert_not_called()

    def test_invalid_cli_args_never_echo_input(self):
        err = io.StringIO()
        with contextlib.redirect_stderr(err), self.assertRaises(SystemExit):
            driver.main(["do", "--json", "--timeout-s", REQUEST])
        self.assertNotIn(REQUEST, err.getvalue())

    def test_executable_help_and_version_are_inert_outside_repo(self):
        file = Path(driver.__file__).resolve()
        for flag in ("--help", "--version"):
            output = subprocess.check_output([file, flag], text=True, cwd="/")
            self.assertIn("AX", output)
            if flag == "--help":
                self.assertIn('scripts/qa-teammate.sh --wingsuit "$PWD/scripts/qa_panel.py"', output)


if __name__ == "__main__":
    unittest.main()
