#!/usr/bin/env python3
"""Run teammate QA through the installed macOS Wingsuit Ask panel.

From the repository root, with Wingsuit running, steps visible and the Mac unlocked:

  scripts/qa-teammate.sh --wingsuit "$PWD/scripts/qa_panel.py" --id TASK_ID

The runner's "do --json --timeout-s" interface is only an argument/output convention.
This driver uses Accessibility (AX) to fill Ask and press Send once. It checks visible
panel status and returns only a fresh, copyable result. It never calls the Wingsuit
CLI, reads traces, presses consent controls, uses the clipboard or changes the checks.
Grant your terminal Accessibility access before running. Use an idle QA session.
On failure or timeout inspect the panel before continuing. A submitted task may
still be running. This driver never stops, resumes, retries or answers a task.
"""

import argparse
import ctypes as c
import json
import os
import plistlib
import re
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path


INSTALLED = "/Applications/Wingsuit.app/Contents/MacOS/Wingsuit"
OPEN = ("Open Wingsuit", "Show activity and full message")
SEND = "Send request"
RECEIPT = ("Copy result", "Result copied")
AGENT = re.compile(r"Agent ([A-Z][A-Z0-9]*), (.+)")
READY = "· ready"
VIA = "ask-panel-ax"


class Refused(Exception):
    """Only fixed diagnostic strings are safe to show to the runner."""


class StaleView(Refused):
    """A transient AX handle was lost while the view was being replaced."""


def require(condition, reason):
    if not condition:
        raise Refused(reason)


@dataclass(frozen=True)
class Button:
    name: str
    enabled: bool
    handle: int


@dataclass(frozen=True)
class Window:
    number: int
    buttons: tuple
    texts: tuple = ()
    field: int = 0
    draft: str = ""  # empty, own or other. Never store a user's draft.

    @property
    def labels(self):
        return [b.name for b in self.buttons]


@dataclass(frozen=True)
class Status:
    busy: bool
    working: frozenset
    done: frozenset
    answer: str
    count: int
    history: frozenset


def panel(windows, number=None):
    """Find exactly one Ask panel and decline competing input or approvals."""
    for w in windows:
        require(not any(re.match(r"(?:Resume|Allow|Approve|Confirm|Accept|Deny|Cancel)\b", name)
                        for name in w.labels), "waiting for a person or confirmation")
        require(not any(name in ("Copy details", "Details copied") for name in w.labels),
                "needs attention")
    inputs = [w for w in windows if w.field]
    if not inputs and number is None:
        return None
    require(len(inputs) == 1, "missing or ambiguous Ask field")
    w = inputs[0]
    require(number is None or number == w.number, "panel window changed")
    require(w.labels.count("Talk") == w.labels.count("Settings") == 1
            and len(w.texts) >= 2 and w.texts[0] == "Wingsuit",
            "could not identify the Ask panel")
    require("Show steps" not in w.labels, "show steps in the panel before running QA")
    return w


def stopping(windows):
    return any(re.match(r"Stop\b", name) for w in windows for name in w.labels)


def status(w, windows, request, *, submitted=False):
    """Interpret PanelView's header, AgentInitial labels and CopyReceipt region only."""
    header = w.texts[1]
    body = w.texts[2:]
    require(header != "· needs attention", "needs attention")
    require(header != "· waiting", "waiting for a reply")
    count = re.fullmatch(r"· ([1-9]\d*) agents?", header)
    require(header in (READY, "· working") or count,
            "disconnected or unrecognized panel status")
    agents = {}
    # A leased local write can have a cancellable countdown. Merely observe
    # it after submitting this request. It is always busy, never a receipt.
    # An explicit approval button still causes panel() to refuse immediately.
    countdown = submitted and w.draft == "empty" and bool(count) and stopping(windows)
    # After its warning expires, SwiftUI keeps the previous failed card in
    # history under "ready". It is never proof of a new request's outcome.
    history = set()
    end = len(body)
    for i, text in enumerate(body):
        # A user's transcript can itself look like an agent status.
        if i and body[i - 1] == "YOU SAID":
            continue
        if text in ("YOU SAID", "⌥ Space"):
            end = min(end, i)
        if text.casefold().strip(" .") in ("cancelled", "canceled", "stopped"):
            raise Refused("task stopped or canceled")
        if text in ("Waiting for you", "Paused") or (
                text in ("Confirming", "· say stop to cancel") and not countdown):
            raise Refused("waiting for a person or confirmation")
        if text in ("Couldn’t finish", "Couldn't finish", "Failed"):
            raise Refused("task failed")
        match = AGENT.fullmatch(text)
        if match:
            end = min(end, i)
            name, state = match.groups()
            require(name not in agents and name not in history, "ambiguous agent status")
            if state == "failed" and not submitted and header == READY and not stopping(windows):
                history.add(name)
                continue
            require(state != "failed", "agent failed")
            require(state not in ("canceled", "cancelled", "stopped"), "agent canceled")
            if state == "confirm" and countdown:
                state = "working"
            require(state in ("working", "done"), "agent waiting, paused or needs confirmation")
            agents[name] = state
    working = frozenset(k for k, state in agents.items() if state == "working")
    done = frozenset(agents.keys() - working)
    busy = header != READY or bool(working) or stopping(windows)
    answer = ""
    copies = sum(label in RECEIPT for label in w.labels)
    if copies and not busy:
        # The optional agent heading precedes the message in a multi-agent readout.
        lines = body[:end]
        if len(agents) > 1 and lines and lines[0] in {f"Agent {k}" for k in agents}:
            lines = lines[1:]
        require(copies == 1 and 1 <= len(lines) <= 2 and all(t.strip() for t in lines),
                "could not isolate the visible result")
        answer = "\n".join(lines)
        require(request.strip() not in [t.strip() for t in (*lines, answer)],
                "visible result echoes the instruction")
    return Status(busy, working, done, answer, int(count[1]) if count else 0, frozenset(history))


def run_task(ax, request, deadline, clock=time):
    """Never infer success from the submitted field clearing or a stale ready header."""
    def check_time():
        if clock.monotonic() >= deadline:
            raise TimeoutError

    def read():
        # SwiftUI can retire the buttons and text in an in-flight AX traversal.
        # Discard the whole sample. Never retry a write, press or status check.
        for attempt in range(3):
            check_time()
            try:
                windows = ax.read(request)
            except StaleView:
                if attempt == 2:
                    raise
                wait()
                continue
            check_time()
            return windows

    def wait():
        left = deadline - clock.monotonic()
        if left <= 0:
            raise TimeoutError
        clock.sleep(min(0.08, left))

    windows = read()
    w = panel(windows)
    if w is None:
        launch = [(win, b) for win in windows for b in win.buttons if b.name in OPEN]
        require(not stopping(windows) and len(launch) == 1 and launch[0][1].enabled,
                "need one idle Wingsuit launcher or open Ask panel")
        ax.press(*launch[0])
        opened = clock.monotonic()
        while w is None:
            require(clock.monotonic() - opened < 3, "Ask panel did not open")
            wait()
            windows = read()
            w = panel(windows)

    number = w.number
    before = status(w, windows, request)
    require(not before.busy, "another job is active")
    require(w.draft == "empty" and SEND not in w.labels, "existing draft in Ask")
    ax.write(w, "", request)
    written = clock.monotonic()
    while True:
        wait()
        windows = read()
        w = panel(windows, number)
        require(w.draft == "own", "Ask did not retain the exact QA instruction")
        require(status(w, windows, request) == before, "activity changed before submission")
        sends = [b for b in w.buttons if b.name == SEND]
        if len(sends) == 1 and sends[0].enabled:
            ax.press(w, sends[0], request)
            break
        if len(sends) > 1 or clock.monotonic() - written >= 1.5:
            # Remove only our exact unsent draft from the same still-idle field.
            ax.write(w, request, "")
            raise Refused("Send request unavailable or ambiguous")

    active = set()
    count = 0
    consumed = False
    cleared = False
    previous = None
    pressed = clock.monotonic()
    while True:
        windows = read()
        w = panel(windows, number)
        if (before.history and not consumed and not active and clock.monotonic() - pressed < 0.6
                and w.draft in ("own", "empty") and w.texts[1] == READY
                and status(w, windows, request) == before):
            wait()
            continue
        now = status(w, windows, request, submitted=True)
        require(w.draft == "empty" or (not consumed and w.draft == "own"),
                "input changed after submission")
        consumed |= w.draft == "empty" and SEND not in w.labels
        active.update(now.working)
        count = max(count, now.count)
        cleared |= not any(name in RECEIPT for name in w.labels)
        # Very fast requests can finish between reads. A new card or changed
        # receipt is still evidence. Previously visible cards alone never are.
        new_answer = now.answer and now.answer != before.answer
        fresh = active or now.done - before.done or new_answer
        terminal = (consumed and fresh and not now.busy and now.done and len(now.done) >= count
                    and active <= now.done and (not now.answer or cleared or new_answer))
        if terminal:
            if now == previous:
                return now.answer
            previous = now
        else:
            previous = None
        wait()


def installed():
    """Pin the executable and its start time. An app name alone is insufficient."""
    def output(*args):
        return subprocess.check_output(args, timeout=2, stderr=subprocess.DEVNULL)

    try:
        ids = output("/usr/bin/pgrep", "-fx", re.escape(INSTALLED)).split()
        require(len(ids) == 1 and ids[0].isdigit(), "need one installed Wingsuit process")
        pid = int(ids[0])
        proc = c.CDLL("/usr/lib/libproc.dylib").proc_pidpath
        proc.argtypes = [c.c_int, c.c_void_p, c.c_uint32]
        path = c.create_string_buffer(4096)
        require(proc(pid, path, len(path)) > 0 and path.value == os.fsencode(INSTALLED),
                "could not verify installed executable")
        started = output("/bin/ps", "-p", str(pid), "-o", "lstart=").strip()
        require(started, "could not identify installed process")
        root = plistlib.loads(output("/usr/sbin/ioreg", "-n", "Root", "-d1", "-a"))
        sessions = [s for s in root.get("IOConsoleUsers", []) if s.get("kCGSSessionOnConsoleKey")]
        require(("IOConsoleLocked" in root or sessions) and not root.get("IOConsoleLocked")
                and not any(s.get("CGSSessionScreenIsLocked") for s in sessions),
                "Mac locked or console unavailable")
        return pid, started
    except (OSError, subprocess.SubprocessError, plistlib.InvalidFileException) as exc:
        raise Refused("could not verify the running installed app and unlocked Mac") from exc


class PanelAX:
    """AXScroll's native bindings, scoped to one installed process and one read at a time."""

    def __init__(self, deadline):
        require(sys.platform == "darwin", "macOS required")
        # qa_teammate.py launches this executable from HOME.
        sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
        from evals.teammate.helpers.desk import AXScroll, ax_trusted
        require(ax_trusted(), "terminal needs Accessibility access")
        self.identity = installed()
        self.deadline = deadline
        self.lib = AXScroll()
        self.ax, self.cf = self.lib.ax, self.lib.cf
        require(self.lib.window_id, "window identity unavailable")
        p = c.c_void_p
        self.ax.AXUIElementGetPid.argtypes = [p, c.POINTER(c.c_int32)]
        self.ax.AXUIElementSetAttributeValue.argtypes = [p, p, p]
        self.cf.CFArrayGetTypeID.restype = c.c_ulong
        self.cf.CFRelease.argtypes = [p]
        self.cf.CFRelease.restype = None
        self.app = self.ax.AXUIElementCreateApplication(self.identity[0])
        require(self.app and self.ax.AXUIElementSetMessagingTimeout(self.app, 0.5) == 0,
                "cannot reach installed app")
        self.refs = []

    def keep(self, value):
        require(value, "missing Accessibility value")
        self.refs.append(value)
        return value

    def string(self, value):
        return self.keep(self.lib.string(value))

    def owner(self, el):
        pid = c.c_int32()
        require(el and self.ax.AXUIElementGetPid(el, c.byref(pid)) == 0
                and pid.value == self.identity[0], "Accessibility owner changed")

    def attr(self, el, key):
        result = c.c_void_p()
        err = self.ax.AXUIElementCopyAttributeValue(el, self.string(key), c.byref(result))
        if err in (-25205, -25212):  # attribute unsupported / no value
            return None
        if err in (-25202, -25204):  # invalid element / cannot complete
            raise StaleView("Accessibility view changed")
        require(err == 0, "Accessibility read failed")
        return self.keep(result.value)

    def text(self, el, key):
        value = self.attr(el, key)
        if not value:
            return ""
        buf = c.create_string_buffer(65536)
        require(self.cf.CFGetTypeID(value) == self.cf.CFStringGetTypeID()
                and self.cf.CFStringGetCString(value, buf, len(buf), 0x08000100),
                "invalid or unreadable panel text")
        return buf.value.decode()

    def flag(self, el, key):
        value = self.attr(el, key)
        require(value and self.cf.CFGetTypeID(value) == self.cf.CFBooleanGetTypeID(),
                "cannot verify control state")
        return bool(self.cf.CFBooleanGetValue(value))

    def children(self, el, key="AXChildren"):
        array = self.attr(el, key)
        if not array:
            return
        require(self.cf.CFGetTypeID(array) == self.cf.CFArrayGetTypeID(), "invalid AX tree")
        for i in range(self.cf.CFArrayGetCount(array)):
            child = self.cf.CFArrayGetValueAtIndex(array, i)
            self.owner(child)
            yield child

    def number(self, el):
        number = c.c_uint32()
        require(self.lib.window_id(el, c.byref(number)) == 0 and number.value,
                "could not identify window")
        return number.value

    def label(self, el):
        return self.text(el, "AXDescription") or self.text(el, "AXTitle") or self.text(el, "AXHelp")

    def draft(self, el, request):
        require(self.text(el, "AXRole") == "AXTextField"
                and self.text(el, "AXSubrole") != "AXSecureTextField"
                and self.flag(el, "AXEnabled"), "disabled or unexpected Ask field")
        value = self.attr(el, "AXValue")
        require(value and self.cf.CFGetTypeID(value) == self.cf.CFStringGetTypeID(),
                "unreadable Ask field")
        for state, expected in (("empty", ""), ("own", request)):
            if self.cf.CFEqual(value, self.string(expected)):
                return state
        return "other"

    def window(self, win):
        number = self.number(win)
        buttons, static = [], []
        field = 0
        todo = list(reversed(list(self.children(win))))
        count = 0
        while todo:
            count += 1
            require(count <= 512, "unexpectedly large AX tree")
            el = todo.pop()
            role = self.text(el, "AXRole")
            require(role and role not in ("AXTextArea", "AXSecureTextField", "AXSheet", "AXDialog"),
                    "unexpected input or dialog")
            if role == "AXTextField":
                require(not field, "ambiguous Ask field")
                field = el
            elif role == "AXButton":
                name = self.label(el)
                enabled = name in (*OPEN, SEND) and self.flag(el, "AXEnabled")
                buttons.append(Button(name, enabled, el))
            elif role == "AXStaticText":
                static.append(el)
            else:
                todo.extend(reversed(list(self.children(el))))
        if field or any(b.name in OPEN for b in buttons):
            require(not self.flag(win, "AXMinimized"), "Wingsuit window is minimized")
        if not field:
            return Window(number, tuple(buttons))
        return Window(number, tuple(buttons), tuple(self.text(el, "AXValue") for el in static), field)

    def check(self):
        require(installed() == self.identity, "installed process changed")
        if time.monotonic() >= self.deadline:
            raise TimeoutError
        self.owner(self.app)
        require(not self.flag(self.app, "AXHidden"), "installed app is hidden")

    def read(self, request):
        # Keep copied arrays (and thus borrowed element handles) alive until the
        # next snapshot. Avoid accumulating every attribute during a long task.
        while self.refs:
            self.cf.CFRelease(self.refs.pop())
        self.check()
        windows = []
        for win in self.children(self.app, "AXWindows"):
            w = self.window(win)
            if w.field:
                w = Window(w.number, w.buttons, w.texts, w.field, self.draft(w.field, request))
            windows.append(w)
        return windows

    def in_window(self, el, number):
        self.owner(el)
        win = self.attr(el, "AXWindow")
        if win:
            self.owner(win)
            require(not self.flag(win, "AXMinimized"), "Wingsuit window is minimized")
        require(self.number(win or el) == number, "target moved to a different window")

    def verify(self, w, el, expected):
        self.check()
        self.in_window(el, w.number)
        if w.field:
            if el != w.field:
                self.in_window(w.field, w.number)
            require(self.draft(w.field, expected) == ("own" if expected else "empty"),
                    "Ask draft changed before input")
        if time.monotonic() >= self.deadline:
            raise TimeoutError

    def write(self, w, expected, value):
        self.verify(w, w.field, expected)
        require(self.ax.AXUIElementSetAttributeValue(
            w.field, self.string("AXValue"), self.string(value)) == 0, "Ask edit unverified")

    def press(self, w, button, request=""):
        el = button.handle
        self.verify(w, el, request)
        require((button.name == SEND if request else button.name in OPEN)
                and self.text(el, "AXRole") == "AXButton" and self.label(el) == button.name
                and self.flag(el, "AXEnabled"), "button changed before input")
        if time.monotonic() >= self.deadline:
            raise TimeoutError
        require(self.ax.AXUIElementPerformAction(el, self.string("AXPress")) == 0,
                "button press unverified, inspect the panel")


class Parser(argparse.ArgumentParser):
    def error(self, message):
        # argparse normally echoes invalid arguments, which could be private.
        self.exit(2, "wingsuit: invalid Ask panel driver arguments. See --help.\n")


def main(argv=None):
    parser = Parser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--version", action="version", version="Wingsuit QA Ask panel (AX) 1")
    parser.add_argument("command", choices=["do"])
    parser.add_argument("--json", action="store_true", required=True)
    parser.add_argument("--timeout-s", type=int, required=True)
    parser.add_argument("instruction")
    args = parser.parse_args(argv)
    code = 1
    try:
        require(not any(k in os.environ for k in ("QA_FAKE", "QA_FAKE_SOLVE")),
                "fake QA cannot use the live panel")
        require(args.timeout_s > 0 and args.instruction.strip() and "\0" not in args.instruction,
                "expected a nonempty instruction and positive timeout")
        deadline = time.monotonic() + args.timeout_s
        answer = run_task(PanelAX(deadline), args.instruction, deadline)
        result = {"via": VIA, "outcome": "answered" if answer else "done"}
        if answer:
            result["answer"] = answer
        print(json.dumps(result))
        return 0
    except Refused as exc:
        reason = str(exc)
    except TimeoutError:
        reason = f"gave up after {args.timeout_s}s without fresh visible completion"
        code = 124
    except Exception:
        reason = "could not verify the installed Ask panel"
    print(json.dumps({"via": VIA, "outcome": "failed", "reason": reason}))
    print(f"wingsuit: Ask panel {reason}", file=sys.stderr)
    return code


if __name__ == "__main__":
    sys.exit(main())
