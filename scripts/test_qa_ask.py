"""Hermetic tests for scripts/qa_ask.py, the Ask-socket driver for the teammate suite.

Nothing here starts Wingsuit, opens an app or touches the network. The "core" is a small
Python stand-in that serves the shell socket and plays one scripted request.

  python3 -B -m unittest scripts.test_qa_ask
"""

import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

if __package__:
    from . import qa_ask as ask
else:
    import qa_ask as ask

DRIVER = Path(__file__).resolve().parent / "qa_ask.py"


def bar(kind, text="", feedback=None, countdown_ms=None, borrow_id=None):
    msg = {"type": "bar.state", "kind": kind, "text": text, "detail": None, "agents": [],
           "button": None, "countdown_ms": countdown_ms}
    if feedback:
        msg["feedback"] = feedback
    if borrow_id is not None:
        msg["borrow_id"] = borrow_id
    return msg


def card(state, agent="A", steps=()):
    return {"agent": agent, "app": "", "win": None, "title": "", "state": state,
            "steps": [{"text": s, "status": "done"} for s in steps], "question": None}


def panel(*cards):
    return {"type": "panel.update", "you_said": "", "agents": list(cards), "footer": ""}


class Frames(unittest.TestCase):
    """The shell socket's framing: [u32 BE length = 1 + payload][u8 kind][payload]."""

    def test_a_message_is_one_json_frame(self):
        data = ask.encode({"type": "user.task", "text": "hi", "t_ns": 5})
        length, kind = struct.unpack(">IB", data[:5])
        self.assertEqual(kind, 1)
        self.assertEqual(length, len(data) - 4)
        self.assertEqual(json.loads(data[5:]), {"type": "user.task", "text": "hi", "t_ns": 5})

    def test_frames_split_anywhere_still_decode_in_order(self):
        data = ask.encode({"type": "hello", "protocol": 1}) + ask.encode(bar("idle"))
        reader = ask.Frames()
        got = []
        for i in range(len(data)):
            got += reader.feed(data[i:i + 1])
        self.assertEqual([m["type"] for m in got], ["hello", "bar.state"])

    def test_audio_frames_are_skipped(self):
        audio = struct.pack(">IB", 5, 2) + b"\x00\x01\x02\x03"
        self.assertEqual(ask.Frames().feed(audio + ask.encode(bar("idle"))), [bar("idle")])

    def test_an_oversized_or_empty_frame_is_refused(self):
        with self.assertRaises(ValueError):
            ask.Frames().feed(struct.pack(">IB", ask.MAX_FRAME + 1, 1))
        with self.assertRaises(ValueError):
            ask.Frames().feed(struct.pack(">I", 0))


class Watching(unittest.TestCase):
    """What the person would see, and only that, says how the request went."""

    def watch(self, *timed, settle=1.0):
        w = ask.Watch(settle_s=settle)
        # Before the request: never evidence of how it went.
        w.feed(bar("idle"), 0.0)
        w.feed(panel(), 0.0)
        w.sent(0.0)
        for t, msg in timed:
            w.feed(msg, t)
        return w

    def test_nothing_shown_yet_is_no_verdict(self):
        self.assertIsNone(self.watch().verdict(100.0))

    def test_the_bar_before_the_request_is_never_evidence(self):
        w = ask.Watch(settle_s=1.0)
        w.feed(bar("waiting", "An earlier answer", "answer"), 0.0)
        w.feed(panel(card("done")), 0.0)
        w.sent(0.0)
        self.assertIsNone(w.verdict(10.0))

    def test_a_done_card_and_a_quiet_bar_is_done_once_settled(self):
        w = self.watch(
            (0.1, bar("acting", "Opening TextEdit")), (0.2, panel(card("working"))),
            (2.0, panel(card("done"))), (2.0, bar("idle")),
        )
        self.assertIsNone(w.verdict(2.5))
        self.assertEqual(w.verdict(3.1), ask.Verdict("done", ""))

    def test_more_work_before_the_settle_keeps_it_waiting(self):
        w = self.watch(
            (0.1, bar("acting")), (0.2, panel(card("working"))),
            (1.0, panel(card("done"))), (1.0, bar("idle")),
            (1.5, bar("thinking", "Thinking it over")),
        )
        self.assertIsNone(w.verdict(5.0))
        w.feed(panel(card("done"), card("working", "B")), 6.0)
        self.assertIsNone(w.verdict(9.0))
        w.feed(panel(card("done"), card("done", "B")), 9.0)
        w.feed(bar("idle"), 9.0)
        self.assertIsNone(w.verdict(9.5))
        self.assertEqual(w.verdict(10.1).outcome, "done")

    def test_an_answer_is_answered_with_its_words(self):
        w = self.watch(
            (0.1, bar("acting")), (0.2, panel(card("working"))),
            (1.0, bar("waiting", "It is 42", "answer")), (1.0, panel(card("done"))),
        )
        self.assertEqual(w.verdict(2.1), ask.Verdict("answered", "It is 42"))

    def test_a_question_is_asked_at_once(self):
        w = self.watch((0.1, bar("acting")), (0.5, bar("waiting", "Which document?", "question")))
        self.assertEqual(w.verdict(0.5), ask.Verdict("asked", "Which document?"))

    def test_a_pause_hands_the_request_to_the_person(self):
        w = self.watch((0.1, bar("acting")), (0.2, bar("paused", "Paused", borrow_id=3)))
        self.assertEqual(w.verdict(0.2).outcome, "asked")

    def test_a_consent_request_is_asked(self):
        w = self.watch((0.1, {"type": "consent.request", "text": "Use the cloud?"}))
        self.assertEqual(w.verdict(0.1), ask.Verdict("asked", "Use the cloud?"))

    def test_a_problem_is_a_failure(self):
        w = self.watch(
            (0.1, bar("acting")), (0.2, panel(card("working"))),
            (1.0, panel(card("failed"))), (1.0, bar("waiting", "TextEdit is not open", "problem")),
        )
        self.assertEqual(w.verdict(2.1), ask.Verdict("failed", "TextEdit is not open"))

    def test_a_failed_card_is_a_failure(self):
        w = self.watch((0.1, bar("acting")), (1.0, panel(card("failed"))), (1.0, bar("idle")))
        self.assertEqual(w.verdict(2.1).outcome, "failed")

    def test_a_done_card_under_a_problem_bar_is_unsure(self):
        w = self.watch(
            (0.1, bar("acting")), (1.0, panel(card("done"))),
            (1.0, bar("waiting", "I couldn't tell whether it saved", "problem")),
        )
        self.assertEqual(w.verdict(2.1), ask.Verdict("unsure", "I couldn't tell whether it saved"))

    def test_a_countdown_runs_on_its_own(self):
        w = self.watch(
            (0.1, bar("confirm", "Moving the file", countdown_ms=3000)), (0.2, panel(card("confirm"))),
        )
        self.assertIsNone(w.verdict(60.0))

    def test_a_quiet_end_with_no_card_claims_nothing(self):
        w = self.watch((0.1, bar("thinking")), (0.5, bar("idle")))
        self.assertIsNone(w.verdict(1.0))
        self.assertEqual(w.verdict(1.6), ask.Verdict("ended", ""))

    def test_a_waiting_bar_without_its_meaning_reads_the_cards(self):
        w = self.watch((0.1, bar("acting")), (1.0, panel(card("done"))), (1.0, bar("waiting", "3 files")))
        self.assertEqual(w.verdict(2.1), ask.Verdict("answered", "3 files"))
        w = self.watch((0.1, bar("acting")), (1.0, panel(card("waiting"))), (1.0, bar("waiting", "Which?")))
        self.assertEqual(w.verdict(2.1).outcome, "asked")

    def test_the_last_visible_steps_are_kept(self):
        w = self.watch(
            (0.1, panel(card("working", steps=["Opened TextEdit"]))),
            (0.5, panel(card("done", steps=["Opened TextEdit", "Ticked Run"]))),
            (0.6, panel()),
        )
        self.assertEqual(w.steps(), ["Opened TextEdit", "Ticked Run"])


class FindingTheCore(unittest.TestCase):
    def test_qa_ask_core_wins_then_release_then_debug(self):
        root = Path(tempfile.mkdtemp(prefix="qa-ask-root."))
        self.addCleanup(shutil.rmtree, root, ignore_errors=True)
        self.assertIsNone(ask.find_core({}, root))
        debug = root / "target" / "debug" / "wingsuit"
        release = root / "target" / "release" / "wingsuit"
        for path in (debug, release):
            path.parent.mkdir(parents=True)
            path.write_text("#!/bin/sh\n")
            path.chmod(0o755)
        self.assertEqual(ask.find_core({}, root), str(release))
        release.unlink()
        self.assertEqual(ask.find_core({}, root), str(debug))
        self.assertEqual(ask.find_core({"QA_ASK_CORE": str(release)}, root), None)
        self.assertEqual(ask.find_core({"QA_ASK_CORE": str(debug)}, root), str(debug))


class SettingsForTheCore(unittest.TestCase):
    """Each run's core gets your settings with Apple's transcriber: Voxtral loads a model of
    about 9 GB at start, and nothing here speaks to it."""

    def test_voxtral_gives_way_to_apples_transcriber_and_nothing_else_changes(self):
        mine = ('[general]\nmode = "tap"\n\n[models]  # mine\nstt = "voxtral"  # the big one\n'
                'quick_endpoint = "http://127.0.0.1:8080/v1/systemone"\n\n'
                '[privacy]\ncloud_consent = true\n')
        theirs = tomllib.loads(mine)
        theirs["models"]["stt"] = "apple"
        self.assertEqual(tomllib.loads(ask.settings_for_eval(mine)), theirs)

    def test_a_models_table_without_a_transcriber_gets_apples(self):
        mine = '[models]\nquick_model = "kev"\n\n[privacy]\ncloud_consent = true\n'
        self.assertEqual(tomllib.loads(ask.settings_for_eval(mine)), {
            "models": {"stt": "apple", "quick_model": "kev"},
            "privacy": {"cloud_consent": True},
        })

    def test_settings_without_a_models_table_get_one(self):
        mine = '[privacy]\ncloud_consent = true'
        self.assertEqual(tomllib.loads(ask.settings_for_eval(mine)), {
            "privacy": {"cloud_consent": True}, "models": {"stt": "apple"},
        })

    def test_no_settings_give_the_defaults_with_apples_transcriber(self):
        self.assertEqual(tomllib.loads(ask.settings_for_eval("")), {"models": {"stt": "apple"}})

    def test_settings_it_cannot_change_safely_are_refused_without_quoting_them(self):
        for mine in (
            'models.stt = "voxtral"\n',
            'models = { stt = "voxtral" }\n',
            '[models]\nstt = """\nvoxtral"""\n',
            '[models\nstt = "voxtral"\n',
        ):
            with self.subTest(mine=mine):
                with self.assertRaises(ask.Refused) as caught:
                    ask.settings_for_eval(mine)
                self.assertIn("models.stt", str(caught.exception))
                self.assertNotIn("voxtral", str(caught.exception))


# A stand-in core: serves `run --socket PATH` and plays one request, chosen by its words.
FAKE_CORE = r'''
import json, os, signal, socket, struct, sys, time

# One unbuffered write per line: the SIGTERM handler writes too, and a buffered file would
# refuse that reentrant call.
log = os.open(os.environ["FAKE_CORE_LOG"], os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)


def note(**kw):
    os.write(log, (json.dumps(kw) + "\n").encode())


home = os.environ.get("WINGSUIT_HOME", "")
config = os.path.join(home, "config.toml")
note(event="start", argv=sys.argv[1:], home=home,
     home_mode=oct(os.stat(home).st_mode & 0o777) if home else None,
     config=open(config).read() if os.path.exists(config) else None)


def leave(*_):
    note(event="terminated")
    sys.exit(0)


signal.signal(signal.SIGTERM, leave)
mode = os.environ.get("FAKE_CORE_MODE", "")
if mode == "refuse":
    print("Error: another core already serves the socket", file=sys.stderr)
    sys.exit(3)
path = sys.argv[sys.argv.index("--socket") + 1]
server = socket.socket(socket.AF_UNIX)
server.bind(path)
server.listen(1)
conn, _ = server.accept()


def send(msg):
    data = json.dumps(msg).encode()
    conn.sendall(struct.pack(">IB", len(data) + 1, 1) + data)


def bar(kind, text="", feedback=None):
    msg = {"type": "bar.state", "kind": kind, "text": text, "detail": None, "agents": [],
           "button": None, "countdown_ms": None}
    if feedback:
        msg["feedback"] = feedback
    return msg


def panel(state=None, steps=()):
    cards = [] if state is None else [{
        "agent": "A", "app": "", "win": None, "title": "", "state": state,
        "steps": [{"text": s, "status": "done"} for s in steps], "question": None}]
    return {"type": "panel.update", "you_said": "", "agents": cards, "footer": ""}


buf = b""


def recv():
    global buf
    while True:
        if len(buf) >= 5:
            n = struct.unpack(">I", buf[:4])[0]
            if len(buf) >= 4 + n:
                body, buf = buf[5:4 + n], buf[4 + n:]
                return json.loads(body)
        chunk = conn.recv(65536)
        if not chunk:
            return None
        buf += chunk


send({"type": "hello", "protocol": 1, "core_version": "0.0.0-fake"})
note(event="recv", msg=recv())
send({"type": "settings.snapshot", "settings": {}})
send(bar("idle"))
send(panel())
if mode == "not-ready":
    send(bar("waiting", "cua-driver is missing", "problem"))
os.makedirs(os.path.join(home, "logs"), exist_ok=True)
with open(os.path.join(home, "traces.db"), "w") as f:
    f.write("spans")
while True:
    msg = recv()
    if msg is None:
        note(event="hangup")
        break
    note(event="recv", msg=msg)
    if msg.get("type") != "user.task":
        continue
    said = msg["text"]
    if said == "crash":
        print("panicked at the fake core", file=sys.stderr)
        sys.exit(101)
    if said == "hang":
        continue
    send(bar("acting", "Working on it"))
    send(panel("working", ["Opened TextEdit"]))
    time.sleep(0.05)
    if said == "ask me":
        send(bar("waiting", "Which document?", "question"))
        continue
    if said == "fail":
        send(panel("failed", ["Opened TextEdit"]))
        send(bar("waiting", "TextEdit is not open", "problem"))
        continue
    send(panel("done", ["Opened TextEdit", "Ticked Run"]))
    if said == "what is it":
        send(bar("waiting", "It is 42", "answer"))
    else:
        send(bar("idle"))
while True:
    time.sleep(1)
'''


class Driving(unittest.TestCase):
    """The whole driver, against the stand-in core."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="qa-ask-test."))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.core = self.tmp / "fake-core"
        self.core.write_text(f"#!{sys.executable}\n" + FAKE_CORE)
        self.core.chmod(0o755)
        self.log = self.tmp / "core.jsonl"
        self.config = self.tmp / "config.toml"
        self.config.write_text("[privacy]\ncloud_consent = true\n")
        self.home = self.tmp / "home"
        self.home.mkdir()

    def drive(self, instruction, timeout_s=10, **extra):
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(("QA_", "WS_", "WINGSUIT_", "FAKE_CORE"))}
        env.update(
            HOME=str(self.home), QA_ASK_CORE=str(self.core), QA_ASK_CONFIG=str(self.config),
            QA_ASK_SETTLE_S="0.3", QA_ASK_WARMUP_S="0.1", FAKE_CORE_LOG=str(self.log),
        )
        env.update(extra)
        env = {k: v for k, v in env.items() if v is not None}
        proc = subprocess.run(
            [sys.executable, str(DRIVER), "do", "--json", "--timeout-s", str(timeout_s), instruction],
            env=env, capture_output=True, text=True, timeout=timeout_s + 30,
        )
        lines = [json.loads(x) for x in proc.stdout.splitlines() if x.strip()]
        self.assertEqual(len(lines), 1, proc.stdout + proc.stderr)
        self.assertEqual(lines[0]["via"], "ask-socket")
        return proc, lines[0]

    def events(self):
        if not self.log.exists():
            return []
        return [json.loads(x) for x in self.log.read_text().splitlines()]

    def received(self, kind):
        return [e["msg"] for e in self.events()
                if e["event"] == "recv" and e["msg"] and e["msg"]["type"] == kind]

    def started(self):
        return next(e for e in self.events() if e["event"] == "start")

    def test_a_done_request_is_typed_into_ask_and_reported_done(self):
        proc, out = self.drive("went for my run, tick it off")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(out["outcome"], "done")
        self.assertEqual(out["steps"], ["Opened TextEdit", "Ticked Run"])
        [hello] = self.received("hello")
        self.assertEqual(hello["protocol"], 1)
        [task] = self.received("user.task")
        self.assertEqual(task["text"], "went for my run, tick it off")
        self.assertIsInstance(task["t_ns"], int)
        self.assertGreater(task["t_ns"], 0)
        self.assertEqual(self.started()["argv"][:2], ["run", "--socket"])
        self.assertIn("terminated", [e["event"] for e in self.events()])

    def test_the_core_gets_a_private_home_with_your_settings_that_goes_away(self):
        self.drive("went for my run, tick it off")
        start = self.started()
        self.assertEqual(start["home_mode"], "0o700")
        self.assertEqual(tomllib.loads(start["config"]), {
            "privacy": {"cloud_consent": True}, "models": {"stt": "apple"},
        })
        self.assertFalse(Path(start["home"]).exists())

    def test_without_settings_the_core_runs_on_its_defaults_with_apples_transcriber(self):
        self.drive("went for my run, tick it off", QA_ASK_CONFIG=None)
        self.assertEqual(tomllib.loads(self.started()["config"]), {"models": {"stt": "apple"}})

    def test_settings_it_cannot_change_safely_stop_the_request_before_any_core_starts(self):
        self.config.write_text('models = { stt = "voxtral" }\n')
        proc, out = self.drive("went for my run, tick it off")
        self.assertEqual(proc.returncode, 1, proc.stderr)
        self.assertEqual(out["outcome"], "failed")
        self.assertIn("models.stt", out["reason"])
        self.assertEqual(self.events(), [])

    def test_an_answer_is_reported_with_its_words(self):
        proc, out = self.drive("what is it")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual((out["outcome"], out["answer"]), ("answered", "It is 42"))

    def test_a_question_is_not_done_and_the_request_is_stopped(self):
        proc, out = self.drive("ask me")
        self.assertEqual(proc.returncode, 1)
        self.assertEqual((out["outcome"], out["question"]), ("asked", "Which document?"))
        self.assertIn("wingsuit: asked: Which document?", proc.stderr)
        self.assertEqual(len(self.received("ui.stop")), 1)

    def test_a_problem_is_a_failure(self):
        proc, out = self.drive("fail")
        self.assertEqual(proc.returncode, 1)
        self.assertEqual((out["outcome"], out["reason"]), ("failed", "TextEdit is not open"))

    def test_out_of_time_stops_the_request_and_gives_up(self):
        # The budget covers the core's start too: leave room for a busy machine.
        proc, out = self.drive("hang", timeout_s=4)
        self.assertEqual(proc.returncode, 124)
        self.assertEqual(out["outcome"], "failed")
        self.assertIn("gave up after 4s", proc.stderr)
        self.assertEqual(len(self.received("ui.stop")), 1, (self.events(), proc.stdout, proc.stderr))
        self.assertIn("terminated", [e["event"] for e in self.events()])

    def test_a_core_that_dies_mid_request_is_a_failure_with_its_last_words(self):
        proc, out = self.drive("crash")
        self.assertEqual(proc.returncode, 1)
        self.assertIn("panicked at the fake core", out["reason"])

    def test_a_core_that_will_not_start_is_a_failure_with_its_last_words(self):
        proc, out = self.drive("went for my run", FAKE_CORE_MODE="refuse")
        self.assertEqual(proc.returncode, 1)
        self.assertIn("another core already serves the socket", out["reason"])

    def test_a_core_with_a_problem_before_the_request_never_gets_it(self):
        proc, out = self.drive("went for my run", FAKE_CORE_MODE="not-ready")
        self.assertEqual(proc.returncode, 1)
        self.assertIn("cua-driver is missing", out["reason"])
        self.assertEqual(self.received("user.task"), [])

    def test_fake_runs_never_reach_a_core(self):
        proc, out = self.drive("went for my run", QA_FAKE="1")
        self.assertEqual(proc.returncode, 1)
        self.assertEqual(out["outcome"], "failed")
        self.assertEqual(self.events(), [])

    def test_traces_are_kept_when_asked(self):
        keep = self.tmp / "kept"
        self.drive("went for my run, tick it off", QA_ASK_TRACES=str(keep), QA_TASK="a01")
        self.assertEqual((keep / "a01" / "traces.db").read_text(), "spans")


if __name__ == "__main__":
    unittest.main()
