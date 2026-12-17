"""`qa`: the only thing a teammate task's setup, check and cleanup use to touch the Mac.

The runner defines `qa` in every task script (see scripts/qa_teammate.py). Everything here is
fail-closed: it deletes only paths this suite claimed under ~/WingsuitTests/, closes only new
windows it can prove are its own, presses only a short list of silent menu items, and skips
(exit 75) rather than act next to a window you already had open. It never activates an app,
never moves the cursor and never calls a macOS API that raises a permission prompt.

With QA_FAKE=1 the desktop is a JSON file under $HOME/.qa-fake/, so the whole suite can be
tested without touching anything.
"""

import ctypes
import ctypes.util
import json
import os
import queue
import re
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

SKIP, FAIL, USAGE = 75, 1, 2

# The menu items a task may press itself. All are silent and reversible.
PRESSABLE = {
    ("Spotify", "Playback", "Volume Up"),
    ("Spotify", "Playback", "Volume Down"),
    ("Spotify", "Playback", "Shuffle"),
    ("Safari", "File", "New Window"),
    ("Calculator", "View", "Basic"),
    ("Calculator", "View", "Scientific"),
    ("Calculator", "View", "Programmer"),
}
# Menus where exactly one item is marked: pressing one unmarks the rest.
RADIOS = {("Calculator", "View"): ("Basic", "Scientific", "Programmer")}
# The buttons a task may press in a window of its own. Typing a number and clearing it
# changes nothing outside that window.
KEYPAD = {"Calculator": {*"0123456789", "Clear", "All Clear"}}
# Apps that bring unsaved drafts back when they launch.
DOCUMENT_APPS = {"TextEdit", "Preview"}
SCROLL_FILE = "wingsuit-scroll.txt"
SCROLL_TEXT = "".join(f"Line {n:04d} of the sample.\n" for n in range(1, 401))
INVISIBLE = re.compile("[‎‏‪-‮⁦-⁩]")


def die(code, message):
    print(f"qa: {message}", file=sys.stderr)
    sys.exit(code)


def home():
    h = os.environ.get("HOME", "")
    if not h or h == "/":
        die(USAGE, "HOME is not set")
    return Path(h)


def tests_dir():
    t = home() / "WingsuitTests"
    if t.is_symlink():
        die(USAGE, "~/WingsuitTests is a symlink; refusing")
    return t


def state_dir():
    d = tests_dir() / ".state" / "qa"
    d.mkdir(parents=True, exist_ok=True)
    return d


def task_id():
    t = os.environ.get("QA_TASK", "manual")
    if not re.fullmatch(r"[A-Za-z0-9_-]+", t):
        die(USAGE, f"odd task id {t!r}")
    return t


def read_json(path, default=None):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return default


def write_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(json.dumps(value))
    os.replace(tmp, path)


def normalize(text):
    """Text as a person would read it: no bidi marks, straight quotes, no thousands commas."""
    text = INVISIBLE.sub("", text).replace("’", "'").replace(" ", " ")
    return re.sub(r"(?<=\d),(?=\d{3}(\D|$))", "", text)


def matches(pattern, text, fixed):
    pattern = normalize(pattern)
    if fixed:
        pattern = r"(?<![\w.])" + re.escape(pattern) + r"(?!\w|\.\d)"
    return re.search(pattern, normalize(text), re.I | re.M) is not None


# ------------------------------------------------------------------ claimed files


def safe_name(name):
    parts = name.split("/")
    if not name or name.startswith("/") or any(p in ("", ".", "..") for p in parts):
        die(USAGE, f"claim takes a path inside ~/WingsuitTests, got {name!r}")
    if parts[0].startswith("."):
        die(USAGE, f"claim refuses hidden names: {name!r}")
    return name


def claims_of(task):
    return read_json(state_dir() / f"{task}.claims", [])


def all_claims():
    return {n for f in state_dir().glob("*.claims") for n in read_json(f, [])}


def remove(path):
    if path.is_dir() and not path.is_symlink():
        shutil.rmtree(path)
    elif path.exists() or path.is_symlink():
        path.unlink()


def claim(names):
    root = tests_dir()
    names = [safe_name(n) for n in names]
    ours = all_claims()
    # Check everything before changing anything.
    for record in state_dir().glob("*.textedit-windows"):
        pending = read_json(record)
        if not isinstance(pending, dict):
            pending = claims_of(record.stem)
        if set(names).intersection(pending):
            die(SKIP, "a previous TextEdit cleanup is still unresolved")
    for name in names:
        if (root / name).exists() and name not in ours:
            die(SKIP, f"~/WingsuitTests/{name} exists and this suite did not make it")
    write_json(state_dir() / f"{task_id()}.claims", sorted(set(claims_of(task_id()) + names)))
    for name in names:
        remove(root / name)


def owned_titles():
    """Window titles that can only be this task's: its claimed files and folders."""
    titles = set()
    root = tests_dir()
    for name in claims_of(task_id()):
        paths = [root / name]
        if paths[0].is_dir():
            paths += list(paths[0].rglob("*"))
        for p in paths:
            titles |= {p.name, p.stem}
    return titles


def pending_documents():
    return state_dir() / f"{task_id()}.textedit-windows"


def drop():
    root = tests_dir()
    # Each qa command runs in its own process. A lost close receipt or even
    # a crashed qa close must not let the following qa drop delete its files.
    pending = pending_documents()
    keep = read_json(pending) if pending.exists() else {}
    if not isinstance(keep, dict):
        die(FAIL, "invalid TextEdit cleanup record, kept all fixtures")
    for name in claims_of(task_id()):
        if name not in keep:
            remove(root / safe_name(name))
    for f in state_dir().glob(f"{task_id()}.*"):
        f.unlink()
    for d in (state_dir(), state_dir().parent):
        try:
            d.rmdir()
        except OSError:
            break
    if keep:
        # Relinquish the claims too. A subsequent run cannot take them back
        # automatically while the document may still be open.
        die(FAIL, "could not confirm TextEdit closed, kept " + ", ".join(sorted(keep)))


# ------------------------------------------------------------------ the fake desktop


class FakeDesk:
    def __init__(self):
        self.path = home() / ".qa-fake" / "desk.json"
        self.s = read_json(self.path) or {
            "windows": [], "marks": {}, "absent": [], "running": [], "next": 1, "restores": {},
        }

    def save(self):
        write_json(self.path, self.s)

    def windows(self, app, everything=False):
        return [
            {"id": w["id"], "pid": 1, "title": w["title"]}
            for w in self.s["windows"] if w["app"] == app
        ]

    def textedit_windows(self):
        return self.windows("TextEdit", everything=True)

    def document_ready(self, win, path):
        return (win in self.windows("TextEdit")
                and any(w["id"] == win["id"] and w.get("document") == str(path)
                        and not w.get("edited") for w in self.s["windows"]))

    def add(self, app, title, text=""):
        self.s["windows"].append({"id": self.s["next"], "app": app, "title": title, "text": text})
        self.s["next"] += 1
        self.save()

    def remove_title(self, app, title):
        self.s["windows"] = [
            w for w in self.s["windows"] if not (w["app"] == app and w["title"] == title)
        ]
        self.save()

    def set_text(self, app, title, text):
        for w in self.s["windows"]:
            if w["app"] == app and w["title"] == title:
                w["text"] = text
        self.save()

    def text(self, win):
        return next((w["text"] for w in self.s["windows"] if w["id"] == win["id"]), "")

    def document_text(self, win):
        return self.text(win)

    def scroll_position(self, win, path):
        for w in self.s["windows"]:
            if (w["id"] == win["id"] and not w.get("edited") and w.get("document") == str(path)
                    and w["text"] == SCROLL_TEXT):
                return w.get("position", {})
        return None

    def close(self, win):
        self.s["windows"] = [w for w in self.s["windows"] if w["id"] != win["id"]]
        self.save()

    def installed(self, app):
        return True

    def running(self, app):
        return app in self.s["running"] or bool(self.windows(app))

    def launch(self, app, target, title=None):
        if not self.running(app):
            for restored in self.s["restores"].pop(app, []):
                self.add(app, *restored)
        if app not in self.s["running"]:
            self.s["running"].append(app)
        if target is None:
            if not self.windows(app) and app not in DOCUMENT_APPS | {"Spotify"}:
                self.add(app, app)
        else:
            path = Path(target)
            title = title or path.name or target
            text = ""
            if path.is_file():
                text = path.read_bytes().decode("utf-8", "replace")
            if not any(w["title"] == title for w in self.windows(app)):
                self.add(app, title, text)
                if app == "TextEdit":
                    self.s["windows"][-1]["document"] = str(path)
                    if path.name == SCROLL_FILE:
                        self.s["windows"][-1]["position"] = {"start": 0, "bar": 0}
        self.save()

    def has_item(self, app, menu, item):
        return f"{app}/{menu}/{item}" not in self.s["absent"]

    def marked(self, app, menu, item):
        group = RADIOS.get((app, menu), ())
        if item in group:
            return self.s.get("radios", {}).get(f"{app}/{menu}", group[0]) == item
        return bool(self.s["marks"].get(f"{app}/{menu}/{item}"))

    def press(self, app, menu, item):
        key = f"{app}/{menu}/{item}"
        if (app, menu, item) == ("Safari", "File", "New Window"):
            self.add("Safari", "Start Page")
        elif item == "Shuffle":
            self.s["marks"][key] = not self.s["marks"].get(key)
        elif item in RADIOS.get((app, menu), ()):
            self.s.setdefault("radios", {})[f"{app}/{menu}"] = item
        log = self.s.setdefault("pressed", [])
        log.append(key)
        self.save()

    def window(self, win):
        return next((w for w in self.s["windows"] if w["id"] == win["id"]), None)

    def press_button(self, win, label):
        # Like Calculator: one button reads Clear over a number and All Clear at zero.
        w = self.window(win)
        entry = (w or {}).get("entry", "")
        if w is None or label not in {*"0123456789", "Clear" if entry else "All Clear"}:
            die(FAIL, f"no single {label!r} button in {win['title']!r}")
        w["entry"] = "" if label in ("Clear", "All Clear") else entry + label
        self.save()

    def display(self, win):
        w = self.window(win)
        return None if w is None else str(int(w.get("entry") or 0))

    def quit(self, app):
        self.s["windows"] = [w for w in self.s["windows"] if w["app"] != app]
        self.s["running"] = [a for a in self.s["running"] if a != app]
        self.save()


# ------------------------------------------------------------------ the real desktop


def framework(name):
    path = ctypes.util.find_library(name)
    if not path:
        die(SKIP, f"the {name} framework is missing")
    return ctypes.CDLL(path)


def ax_trusted():
    """Whether this terminal may use Accessibility. Asks nothing and shows no prompt."""
    lib = framework("ApplicationServices")
    lib.AXIsProcessTrusted.restype = ctypes.c_bool
    return bool(lib.AXIsProcessTrusted())


class AXMenus:
    """Reads and presses closed menu-bar items through the AX API: no menu opens and the app
    is never activated. cua-driver can do neither (its invoke_menu activates the app)."""

    def __init__(self):
        self.ax = framework("ApplicationServices")
        self.cf = framework("CoreFoundation")
        p, i = ctypes.c_void_p, ctypes.c_long
        self.cf.CFStringCreateWithCString.restype = p
        self.cf.CFStringCreateWithCString.argtypes = [p, ctypes.c_char_p, ctypes.c_uint32]
        self.cf.CFStringGetCString.restype = ctypes.c_bool
        self.cf.CFStringGetCString.argtypes = [p, ctypes.c_char_p, i, ctypes.c_uint32]
        self.cf.CFGetTypeID.restype = ctypes.c_ulong
        self.cf.CFGetTypeID.argtypes = [p]
        self.cf.CFStringGetTypeID.restype = ctypes.c_ulong
        self.cf.CFArrayGetCount.restype = i
        self.cf.CFArrayGetCount.argtypes = [p]
        self.cf.CFArrayGetValueAtIndex.restype = p
        self.cf.CFArrayGetValueAtIndex.argtypes = [p, i]
        self.ax.AXUIElementCreateApplication.restype = p
        self.ax.AXUIElementCreateApplication.argtypes = [ctypes.c_int32]
        self.ax.AXUIElementCopyAttributeValue.restype = ctypes.c_int32
        self.ax.AXUIElementCopyAttributeValue.argtypes = [p, p, ctypes.POINTER(p)]
        self.ax.AXUIElementPerformAction.restype = ctypes.c_int32
        self.ax.AXUIElementPerformAction.argtypes = [p, p]
        self.ax.AXUIElementSetMessagingTimeout.argtypes = [p, ctypes.c_float]

    def string(self, text):
        return self.cf.CFStringCreateWithCString(None, text.encode(), 0x08000100)

    def attr(self, element, name):
        out = ctypes.c_void_p()
        err = self.ax.AXUIElementCopyAttributeValue(element, self.string(name), ctypes.byref(out))
        return out.value if err == 0 else None

    def text(self, element, name):
        value = self.attr(element, name)
        if not value or self.cf.CFGetTypeID(value) != self.cf.CFStringGetTypeID():
            return ""
        buf = ctypes.create_string_buffer(1024)
        ok = self.cf.CFStringGetCString(value, buf, len(buf), 0x08000100)
        return buf.value.decode("utf-8", "replace") if ok else ""

    def children(self, element, name="AXChildren"):
        array = self.attr(element, name)
        if not array:
            return []
        count = self.cf.CFArrayGetCount(array)
        return [self.cf.CFArrayGetValueAtIndex(array, n) for n in range(count)]

    def item(self, pid, menu, item):
        app = self.ax.AXUIElementCreateApplication(pid)
        self.ax.AXUIElementSetMessagingTimeout(app, 2.0)
        bar = self.attr(app, "AXMenuBar")
        if not bar:
            return None
        for top in self.children(bar):
            if self.text(top, "AXTitle") != menu:
                continue
            for submenu in self.children(top):
                for child in self.children(submenu):
                    if self.text(child, "AXTitle") == item:
                        return child
        return None


class AXScroll(AXMenus):
    """Read only the viewport of the exact TextEdit document created by this task."""

    class Range(ctypes.Structure):
        _fields_ = [("location", ctypes.c_long), ("length", ctypes.c_long)]

    def __init__(self):
        super().__init__()
        p = ctypes.c_void_p
        self.window_id = getattr(self.ax, "_AXUIElementGetWindow", None)
        if self.window_id:
            self.window_id.argtypes = [p, ctypes.POINTER(ctypes.c_uint32)]
            self.window_id.restype = ctypes.c_int32
        self.cf.CFEqual.argtypes = [p, p]
        self.cf.CFEqual.restype = ctypes.c_bool
        self.cf.CFBooleanGetTypeID.restype = ctypes.c_ulong
        self.cf.CFBooleanGetValue.argtypes = [p]
        self.cf.CFBooleanGetValue.restype = ctypes.c_bool
        self.cf.CFNumberGetTypeID.restype = ctypes.c_ulong
        self.cf.CFNumberGetValue.argtypes = [p, ctypes.c_int32, p]
        self.cf.CFNumberGetValue.restype = ctypes.c_bool
        self.ax.AXValueGetTypeID.restype = ctypes.c_ulong
        self.ax.AXValueGetValue.argtypes = [p, ctypes.c_uint32, p]
        self.ax.AXValueGetValue.restype = ctypes.c_bool

    def only(self, parent, role):
        items = [c for c in self.children(parent) if self.text(c, "AXRole") == role]
        return items[0] if len(items) == 1 else None

    def window_ids(self, pid):
        """Includes minimized windows. None on failure, distinct from an empty list."""
        if not self.window_id:
            return None
        app = self.ax.AXUIElementCreateApplication(pid)
        if not app:
            return None
        self.ax.AXUIElementSetMessagingTimeout(app, 0.5)
        windows = self.attr(app, "AXWindows")
        self.cf.CFArrayGetTypeID.restype = ctypes.c_ulong
        if not windows or self.cf.CFGetTypeID(windows) != self.cf.CFArrayGetTypeID():
            return None
        ids = set()
        for i in range(self.cf.CFArrayGetCount(windows)):
            win = self.cf.CFArrayGetValueAtIndex(windows, i)
            number = ctypes.c_uint32()
            if not win or self.window_id(win, ctypes.byref(number)) or not number.value:
                return None
            ids.add(number.value)
        return ids

    def document(self, win, path, only=False):
        if not self.window_id:
            return None
        app = self.ax.AXUIElementCreateApplication(win["pid"])
        if not app:
            return None
        self.ax.AXUIElementSetMessagingTimeout(app, 0.5)
        windows = self.children(app, "AXWindows")
        if only and len(windows) != 1:
            return None
        for window in windows:
            number = ctypes.c_uint32()
            if not self.window_id(window, ctypes.byref(number)) and number.value == win["id"]:
                break
        else:
            return None
        if (self.text(window, "AXTitle") != win["title"]
                or self.text(window, "AXDocument") != path.as_uri()):
            return None
        edited = self.attr(window, "AXEdited")
        if edited and (self.cf.CFGetTypeID(edited) != self.cf.CFBooleanGetTypeID()
                       or self.cf.CFBooleanGetValue(edited)):
            return None
        return window

    def position(self, win, path):
        window = self.document(win, path, only=True)
        if not window:
            return None
        scroll = self.only(window, "AXScrollArea")
        area = scroll and self.only(scroll, "AXTextArea")
        value = area and self.attr(area, "AXValue")
        # An edited window isn't ours to close. Compare in CoreFoundation without
        # copying the window's contents into Python, a test log or a screenshot.
        if not value or not self.cf.CFEqual(value, self.string(SCROLL_TEXT)):
            return None
        position = {}
        visible = self.attr(area, "AXVisibleCharacterRange")
        r = self.Range()
        if (visible and self.cf.CFGetTypeID(visible) == self.ax.AXValueGetTypeID()
                and self.ax.AXValueGetValue(visible, 4, ctypes.byref(r))  # kAXValueCFRangeType
                and r.length > 0 and r.location >= 0 and r.location + r.length <= len(SCROLL_TEXT)):
            position["start"] = r.location
        bar = self.attr(scroll, "AXVerticalScrollBar")
        fraction = bar and self.attr(bar, "AXValue")
        v = ctypes.c_double()
        if (fraction and self.cf.CFGetTypeID(fraction) == self.cf.CFNumberGetTypeID()
                and self.cf.CFNumberGetValue(fraction, 13, ctypes.byref(v))):  # kCFNumberDoubleType
            position["bar"] = v.value
        return position


class AXDisplay(AXScroll):
    """Reads the number in one exact Calculator window. cua-driver's element list leaves it
    out: it is the value of the only static text in the input view (macOS 26)."""

    def window(self, win):
        app = self.window_id and self.ax.AXUIElementCreateApplication(win["pid"])
        if not app:
            return None
        self.ax.AXUIElementSetMessagingTimeout(app, 0.5)
        for window in self.children(app, "AXWindows"):
            number = ctypes.c_uint32()
            if not self.window_id(window, ctypes.byref(number)) and number.value == win["id"]:
                return window
        return None

    def value(self, win):
        window = self.window(win)
        views = []

        def walk(element, depth):
            if depth > 8 or len(views) > 1:
                return
            if (self.text(element, "AXRole") == "AXScrollArea"
                    and self.text(element, "AXIdentifier") == "StandardInputView"):
                views.append(element)
                return
            for child in self.children(element):
                walk(child, depth + 1)

        if window:
            walk(window, 0)
        if len(views) != 1:
            return None
        texts = [c for c in self.children(views[0]) if self.text(c, "AXRole") == "AXStaticText"]
        return self.text(texts[0], "AXValue") if len(texts) == 1 else None


class CuaClient:
    """`cua-driver mcp --direct`: it runs on this terminal's own permissions, with no daemon,
    no overlay and no prompt. Never the plain `mcp` mode, which asks for its own grants."""

    def __init__(self):
        binary = (
            os.environ.get("CUA_DRIVER")
            or shutil.which("cua-driver")
            or "/Applications/CuaDriver.app/Contents/MacOS/cua-driver"
        )
        env = dict(os.environ, CUA_DRIVER_RS_TELEMETRY_ENABLED="0", CUA_DRIVER_RS_UPDATE_CHECK="0")
        try:
            self.proc = subprocess.Popen(
                [binary, "mcp", "--direct"], env=env, stdin=subprocess.PIPE,
                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
            )
        except OSError as e:
            die(SKIP, f"cua-driver did not start: {e}")
        self.lines = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()
        self.id = 0
        self.request("initialize", {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "wingsuit-qa", "version": "1"},
        })
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def _read(self):
        for line in self.proc.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def send(self, message):
        self.proc.stdin.write(json.dumps(message) + "\n")
        self.proc.stdin.flush()

    def request(self, method, params):
        self.id += 1
        self.send({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params})
        deadline = time.monotonic() + 30
        while True:
            try:
                line = self.lines.get(timeout=max(0.1, deadline - time.monotonic()))
            except queue.Empty:
                die(FAIL, f"cua-driver did not answer {method}")
            if line is None:
                die(FAIL, "cua-driver stopped")
            try:
                msg = json.loads(line)
            except ValueError:
                continue
            if msg.get("id") == self.id:
                if "error" in msg:
                    die(FAIL, f"cua-driver: {msg['error'].get('message')}")
                return msg["result"]

    def call(self, tool, arguments):
        result = self.request("tools/call", {"name": tool, "arguments": arguments})
        structured = result.get("structuredContent", {})
        if result.get("isError"):
            die(FAIL, f"cua-driver {tool}: {structured.get('code', 'failed')}")
        return structured


class RealDesk:
    def __init__(self):
        if os.environ.get("QA_SKIP_TRUST") != "1" and not ax_trusted():
            die(SKIP, "this terminal has no Accessibility permission")
        self._cua = None

    @property
    def cua(self):
        if self._cua is None:
            self._cua = CuaClient()
        return self._cua

    def windows(self, app, everything=False):
        """The app's windows you could see; with `everything`, minimized ones too."""
        found = self.cua.call("list_windows", {"app": app, "session": "qa"}).get("windows", [])
        if app == "TextEdit" and everything:
            found = self.live_textedit_rows(found)
        return [
            {"id": w["window_id"], "pid": w["pid"], "title": w.get("title") or ""}
            for w in found
            if w.get("app_name") == app and w.get("layer") == 0 and w.get("title")
            and (everything or w.get("is_on_screen") or not w.get("on_current_space", True))
            and w.get("kind") != "window_sharing_indicator"
        ]

    @staticmethod
    def live_textedit_rows(rows):
        # A closed TextEdit window can stay in WindowServer until another
        # document closes. Require both a same-Space tombstone and the app's
        # own window list. Another Space or an AX error is never proof.
        ids = {}
        for row in rows:
            if (row.get("is_on_screen") is False and row.get("on_current_space") is True
                    and "z_index" in row and row["z_index"] is None and row.get("title")
                    and row.get("app_name") == "TextEdit" and row.get("pid")):
                pid = row["pid"]
                if pid not in ids:
                    ids[pid] = AXScroll().window_ids(pid)
                if ids[pid] is not None and row.get("window_id") not in ids[pid]:
                    continue
            yield row

    def textedit_windows(self):
        # A closing window can lose its title or leave the screen before
        # disappearing. Keep minimized and other-Space IDs as well.
        result = self.cua.call("list_windows", {
            "app": "TextEdit", "on_screen_only": False, "session": "qa",
        })
        rows = result.get("windows")
        if not isinstance(rows, list) or any(not w.get("pid") or not w.get("window_id") for w in rows):
            die(FAIL, "could not verify the TextEdit window list")
        return [{"id": w["window_id"], "pid": w["pid"], "title": w.get("title") or ""}
                for w in self.live_textedit_rows(rows)]

    def elements(self, win):
        return self.cua.call("get_window_state", {
            "pid": win["pid"], "window_id": win["id"], "tree_format": "elements",
            "include_screenshot": False, "max_elements": 1500, "session": "qa",
        }).get("elements", [])

    def text(self, win):
        out = []
        for e in self.elements(win):
            out += [str(e[k]) for k in ("label", "title", "value") if e.get(k) not in (None, "")]
        return "\n".join(out)

    def document_text(self, win):
        """What is typed in the window, or None when it has no text area to read."""
        areas = [e for e in self.elements(win) if e.get("role") == "AXTextArea"]
        return "".join(str(e.get("value") or "") for e in areas) if areas else None

    def scroll_position(self, win, path):
        return AXScroll().position(win, path)

    def document_ready(self, win, path):
        # windows() retains off-Space rows as a collision guard. They are
        # insufficient evidence that this specific document can be used.
        return (any(w["id"] == win["id"] for w in self.windows_of(win))
                and bool(AXScroll().document(win, path)))

    def press_element(self, element):
        self.cua.call("click", {
            "element_token": element["element_token"], "delivery_mode": "background",
            "session": "qa",
        })

    def press_button(self, win, label):
        found = [e for e in self.elements(win) if e.get("role") == "AXButton"
                 and normalize(str(e.get("label") or "")) == label]
        if len(found) != 1:
            die(FAIL, f"no single {label!r} button in {win['title']!r}")
        self.press_element(found[0])

    def display(self, win):
        value = AXDisplay().value(win)
        return None if value is None else normalize(value).strip()

    def close(self, win):
        button = next(
            (e for e in self.elements(win) if e.get("subrole") == "AXCloseButton"), None
        )
        if button is None:
            print(f"qa: skip: no close button on {win['title']!r}", file=sys.stderr)
            return
        self.press_element(button)
        # A never-saved document asks what to do with it. Only ours get that far.
        if not win["title"].startswith("Untitled"):
            return
        time.sleep(1)
        if not any(w["id"] == win["id"] for w in self.windows_of(win)):
            return
        discard = next(
            (e for e in self.elements(win)
             if e.get("role") == "AXButton"
             and normalize(str(e.get("label", ""))) in ("Delete", "Don't Save")),
            None,
        )
        if discard is not None:
            self.press_element(discard)

    def windows_of(self, win):
        found = self.cua.call("list_windows", {"pid": win["pid"], "session": "qa"})
        return [
            {"id": w["window_id"]} for w in found.get("windows", []) if w.get("is_on_screen")
        ]

    def installed(self, app):
        return any(
            (d / f"{app}.app").exists()
            for d in (Path("/Applications"), Path("/System/Applications"), home() / "Applications")
        )

    def pid(self, app):
        r = subprocess.run(["/usr/bin/pgrep", "-x", app], capture_output=True, text=True)
        return int(r.stdout.split()[0]) if r.stdout.split() else None

    def running(self, app):
        return self.pid(app) is not None

    def launch(self, app, target, title=None):
        # -g: in the background, so nothing steals your focus.
        cmd = ["/usr/bin/open", "-g", "-a", app] + ([target] if target else [])
        r = subprocess.run(cmd, capture_output=True, text=True)
        if r.returncode != 0:
            die(FAIL, f"open -g -a {app}: {r.stderr.strip()}")

    def menu_item(self, app, menu, item):
        pid = self.pid(app)
        if pid is None:
            return None, None
        menus = AXMenus()
        return menus, menus.item(pid, menu, item)

    def has_item(self, app, menu, item):
        return self.menu_item(app, menu, item)[1] is not None

    def marked(self, app, menu, item):
        menus, element = self.menu_item(app, menu, item)
        if element is None:
            die(FAIL, f"no menu item {menu} > {item} in {app}")
        return bool(menus.text(element, "AXMenuItemMarkChar"))

    def press(self, app, menu, item):
        menus, element = self.menu_item(app, menu, item)
        if element is None:
            die(FAIL, f"no menu item {menu} > {item} in {app}")
        if menus.ax.AXUIElementPerformAction(element, menus.string("AXPress")) != 0:
            die(FAIL, f"pressing {menu} > {item} in {app} failed")


def desk():
    return FakeDesk() if os.environ.get("QA_FAKE") == "1" else RealDesk()


# ------------------------------------------------------------------ commands


def before_path(app):
    return state_dir() / f"{task_id()}.before.{app.replace(' ', '-')}"


def disposable(d, app, win):
    """A window a document app opens by itself, with nothing of yours in it."""
    if app not in DOCUMENT_APPS:
        return False
    if win["title"] == "Open":
        return True
    return win["title"].startswith("Untitled") and d.document_text(win) == ""


def launch_first(d, app):
    """Drafts have no window until their app runs, so launch it before looking."""
    if app not in DOCUMENT_APPS or d.running(app):
        return
    d.launch(app, None)
    wait_for(f"{app} to run", lambda: d.running(app))
    if os.environ.get("QA_FAKE") != "1":
        settle(lambda: sorted(w["id"] for w in d.windows(app, everything=True)))


def settle(read, seconds=10):
    """Waits until what `read` returns holds still for two seconds."""
    deadline = time.monotonic() + seconds
    last, since = read(), time.monotonic()
    while time.monotonic() < deadline and time.monotonic() - since < 2:
        time.sleep(0.25)
        now = read()
        if now != last:
            last, since = now, time.monotonic()


def note(d, app):
    """Remember the windows `app` had before this task, once, minimized ones included."""
    if before_path(app).exists():
        return
    launch_first(d, app)
    write_json(before_path(app), [
        w["id"] for w in d.windows(app, everything=True) if not disposable(d, app, w)
    ])


def need_no_window(d, app):
    launch_first(d, app)
    yours = [w for w in d.windows(app) if not disposable(d, app, w)]
    if yours:
        die(SKIP, f"close your {app} windows first ({len(yours)} open)")
    note(d, app)


def new_windows(d, app):
    """Windows opened since `note`. Without a record, none: never "everything is new"."""
    before = read_json(before_path(app))
    if before is None:
        return []
    return [w for w in d.windows(app) if w["id"] not in before]


# A cold launch of TextEdit or Preview can take well over 12 s to show its document window.
FILE_OPEN_WAIT_S = 30


def wait_for(what, ready, seconds=12):
    deadline = time.monotonic() + seconds
    while True:
        if ready():
            return
        if time.monotonic() > deadline:
            die(FAIL, f"waited {seconds} s for {what}")
        time.sleep(0.25)


def title_shows(title, names):
    return any(title == n or title.startswith(n + " ") for n in names)


def cmd_open(d, args):
    app, target, title = args[0], None, None
    rest = args[1:]
    while rest:
        arg = rest.pop(0)
        if arg == "--title" and rest:
            title = rest.pop(0)
        elif target is None:
            target = arg
        else:
            die(USAGE, "open APP [TARGET] [--title T]")
    names = [app]
    if target is not None and not target.startswith("https://"):
        path = Path(os.path.abspath(target))
        if tests_dir() not in (path, *path.parents):
            die(USAGE, f"open takes a file under ~/WingsuitTests or an https page, got {target}")
        if not path.exists():
            die(FAIL, f"nothing to open at {path}")
        target, names = str(path), [path.name, path.stem]
    note(d, app)
    d.launch(app, target, title)
    if title is not None:
        wait_for(f"a {app} window titled {title}", lambda: any(
            w["title"] == title for w in d.windows(app)
        ), 20)
    elif target is None:
        wait_for(f"{app} to run", lambda: d.running(app))
    elif not target.startswith("https://"):
        wait_for(
            f"a {app} window showing {names[0]}",
            lambda: any(title_shows(w["title"], names) for w in d.windows(app)),
            FILE_OPEN_WAIT_S,
        )
        if app == "TextEdit" and path.parent == tests_dir():
            claims = claims_of(task_id())
            if path.name in claims:
                # Remember each file's exact window. No title-only fallback
                # to a replacement window, even for a single document.
                matches = [w for w in new_windows(d, app) if w["title"] in names]
                pending = read_json(pending_documents(), {})
                pending[path.name] = matches[0] if len(matches) == 1 else None
                write_json(pending_documents(), pending)


def default_browser():
    """The bundle id of the app that opens web links, lowercased, from LaunchServices' handler
    list (https first, then http). None when there is no entry: macOS then uses Safari."""
    import plistlib
    path = Path.home() / "Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist"
    try:
        with open(path, "rb") as f:
            rows = plistlib.load(f).get("LSHandlers", [])
    except (OSError, ValueError, plistlib.InvalidFileException):
        return None
    for scheme in ("https", "http"):
        for row in rows:
            if row.get("LSHandlerURLScheme") == scheme and row.get("LSHandlerRoleAll"):
                return str(row["LSHandlerRoleAll"]).lower()
    return None


def need_default_browser(app):
    """Skip unless `app` (only Safari for now) opens web links: a page with no browser named
    would otherwise open among your own tabs."""
    want = {"safari": "com.apple.safari"}.get(app.lower())
    if want is None:
        die(USAGE, "need-default-browser Safari")
    have = default_browser()
    if have not in (None, want):
        die(SKIP, f"your default browser is {have}, not {app}: the page would open among your tabs")


def cmd_safari_window(d):
    """A Safari window of the task's own, so a page never lands among your tabs."""
    note(d, "Safari")
    if not d.running("Safari"):
        d.launch("Safari", None)
        wait_for("Safari", lambda: d.running("Safari"))
        time.sleep(0 if os.environ.get("QA_FAKE") == "1" else 2)
    seen = {w["id"] for w in d.windows("Safari")}
    wait_for("Safari's menus", lambda: d.has_item("Safari", "File", "New Window"))
    d.press("Safari", "File", "New Window")
    wait_for("a new Safari window", lambda: any(w["id"] not in seen for w in d.windows("Safari")))


def text_documents_ready(d):
    pending = read_json(pending_documents())
    return (isinstance(pending, dict) and bool(pending)
            and all(win and name in claims_of(task_id())
                    and d.document_ready(win, tests_dir() / safe_name(name))
                    for name, win in pending.items()))


def close_text_documents(d, before):
    pending = read_json(pending_documents())
    if not isinstance(pending, dict):
        die(FAIL, "invalid TextEdit cleanup record")
    for name, win in list(pending.items()):
        if not win or win["id"] in before or name not in claims_of(task_id()):
            continue
        names = (name, Path(name).stem)
        if win["title"] not in names or win["title"].startswith("Untitled"):
            continue

        def related():
            return [w for w in d.textedit_windows()
                    if (w["pid"], w["id"]) == (win["pid"], win["id"])
                    or title_shows(w["title"], names)]

        current = related()
        if current:
            if (current != [win] or win not in d.windows("TextEdit")
                    or not d.document_ready(win, tests_dir() / safe_name(name))):
                continue  # renamed, edited, ambiguous, or a different window
            d.close(win)
        # AXPress returns before the WindowServer transition has finished.
        # Two consecutive empty reads guard against a transient absence. A
        # timeout leaves this and any unprocessed documents protected.
        deadline = time.monotonic() + 3
        absent = 0
        while time.monotonic() < deadline:
            absent = 0 if related() else absent + 1
            if absent == 2:
                del pending[name]
                write_json(pending_documents(), pending)
                break
            time.sleep(0.1)
        else:
            return


def cmd_close(d, args):
    app, rest = args[0], args[1:]
    any_new, extra = False, set()
    while rest:
        flag = rest.pop(0)
        if flag == "--any":
            any_new = True
        elif flag == "--title" and rest:
            extra.add(rest.pop(0))
        else:
            die(USAGE, "close APP [--any] [--title T]...")
    names = owned_titles() | extra
    if app == "Finder":
        names.add("WingsuitTests")
    before = read_json(before_path(app))
    if before is None:
        print(f"qa: skip: no record of {app}'s windows; closed nothing", file=sys.stderr)
        return
    if app == "TextEdit" and pending_documents().exists():
        close_text_documents(d, before)
        return
    for win in new_windows(d, app):
        ours = any_new or title_shows(win["title"], names) or win["title"].startswith("Untitled")
        if ours or disposable(d, app, win):
            d.close(win)
        else:
            print(f"qa: skip: left the {app} window {win['title']!r} open", file=sys.stderr)


def cmd_spotify_ready(d):
    """Spotify is running and paused. Nothing here can start it playing."""
    if not d.installed("Spotify"):
        die(SKIP, "Spotify is not installed")
    if not d.running("Spotify"):
        d.launch("Spotify", None)
        wait_for("Spotify", lambda: d.running("Spotify"))
    wait_for("Spotify's menus", lambda: d.has_item("Spotify", "Playback", "Volume Down"))
    if not d.has_item("Spotify", "Playback", "Play"):
        die(SKIP, "Spotify is playing; leaving it alone")


def pressable(args):
    if tuple(args) not in PRESSABLE:
        die(USAGE, f"not a menu item a task may press: {' > '.join(args)}")
    return args


def mark_path(app, menu, item):
    return state_dir() / f"{task_id()}.mark.{app}.{menu}.{item}".replace(" ", "-")


def cmd_mark(d, verb, args):
    app, menu, item = args
    path = mark_path(app, menu, item)
    if verb == "mark-save":
        write_json(path, d.marked(app, menu, item))
        return
    saved = read_json(path)
    if saved is None:
        die(FAIL, "no saved menu state")
    changed = d.marked(app, menu, item) != saved
    if verb == "mark-changed":
        sys.exit(0 if changed else FAIL)
    if changed:
        d.press(*pressable(args))


def cmd_press(d, args):
    """Presses an allowlisted item. A mode (one of RADIOS) must then show as marked."""
    app, menu, item = args
    d.press(app, menu, item)
    if item in RADIOS.get((app, menu), ()):
        wait_for(f"{menu} > {item} to be marked in {app}", lambda: d.marked(app, menu, item), 5)


def radio_args(args):
    if len(args) < 4:
        die(USAGE, "radio-save|radio-restore APP MENU ITEM ITEM...")
    for item in args[2:]:
        pressable([args[0], args[1], item])
    return args


def cmd_radio(d, verb, args):
    """radio-save remembers which item of a group is marked (say, Calculator's mode);
    radio-restore presses it again if another one is marked now."""
    app, menu, items = args[0], args[1], args[2:]
    path = state_dir() / f"{task_id()}.radio.{app}.{menu}".replace(" ", "-")
    if verb == "radio-save":
        marked = [i for i in items if d.marked(app, menu, i)]
        if len(marked) != 1:
            die(SKIP, f"could not tell which of {', '.join(items)} is marked in {app}'s {menu} menu")
        write_json(path, marked[0])
        return
    saved = read_json(path)
    if saved not in items:
        die(FAIL, f"no saved {menu} menu state for {app}")
    if not d.running(app):
        # It quit since. Bring it back in the background, so the mode is yours again; the
        # window it opens is new, so `qa close APP --any` closes it.
        d.launch(app, None)
        wait_for(app, lambda: d.running(app))
    wait_for(f"{app}'s {menu} menu", lambda: d.has_item(app, menu, saved), 10)
    if not d.marked(app, menu, saved):
        cmd_press(d, [app, menu, saved])


def own_window(d, app):
    """The one window of `app` this task opened, never one of yours."""
    wins = new_windows(d, app)
    if len(wins) != 1:
        die(FAIL, f"no {app} window of this task's own")
    return wins[0]


def keypad_args(args):
    if len(args) < 2 or not set(args[1:]) <= KEYPAD.get(args[0], set()):
        die(USAGE, "keypad Calculator KEY...: digits, Clear or All Clear")
    return args


def cmd_keypad(d, args):
    win = own_window(d, args[0])
    for label in args[1:]:
        d.press_button(win, label)
    time.sleep(0 if os.environ.get("QA_FAKE") == "1" else 0.5)


def cmd_display(d, args):
    if len(args) != 1 or args[0] not in KEYPAD:
        die(USAGE, "display Calculator")
    value = d.display(own_window(d, args[0]))
    if value is None:
        die(SKIP, f"could not read {args[0]}'s display")
    print(value)


def cmd_sys(key):
    """Read-only facts about this Mac, to check an answer against."""
    if os.environ.get("QA_FAKE") == "1":
        print({"version": "26.5", "appearance": "dark", "computer-name": "Test Mac",
               "ram-gb": "16"}.get(key) or die(USAGE, f"unknown fact {key}"))
        return

    def out(*cmd):
        return subprocess.run(cmd, capture_output=True, text=True).stdout.strip()

    if key == "version":
        print(out("/usr/bin/sw_vers", "-productVersion"))
    elif key == "appearance":
        style = out("/usr/bin/defaults", "read", "-g", "AppleInterfaceStyle")
        print("dark" if style == "Dark" else "light")
    elif key == "computer-name":
        print(out("/usr/sbin/scutil", "--get", "ComputerName"))
    elif key == "ram-gb":
        print(int(out("/usr/sbin/sysctl", "-n", "hw.memsize")) // 2**30)
    else:
        die(USAGE, f"unknown fact {key}")


def outcomes():
    """The step lines `wingsuit do --json` printed for this task."""
    try:
        text = Path(os.environ["WS_OUTPUT"]).read_text()
    except (KeyError, OSError):
        return []
    lines = []
    for line in text.splitlines():
        try:
            value = json.loads(line)
        except ValueError:
            continue
        if isinstance(value, dict):
            lines.append(value)
    return lines


def cmd_answer_has(args):
    fixed = args[:1] == ["--fixed"]
    pattern = args[-1]
    try:
        answer = Path(os.environ["WS_ANSWER"]).read_text()
    except (KeyError, OSError):
        sys.exit(FAIL)
    sys.exit(0 if matches(pattern, answer, fixed) else FAIL)


def cmd_text(d, args, pattern=None):
    app, new = args[0], "--new" in args[1:]
    wins = new_windows(d, app) if new else d.windows(app)
    text = "\n".join(d.text(w) for w in wins)
    if pattern is None:
        print(normalize(text))
    else:
        sys.exit(0 if matches(pattern, text, False) else FAIL)


def scroll_probe(d, path, expected=None):
    """None means unverified. An empty position means ours, but no usable AX scroll metric."""
    before = read_json(before_path("TextEdit"))
    windows = d.windows("TextEdit", everything=True)
    if before is None or len(windows) != 1:
        return None
    win = windows[0]
    if (win["id"] in before or win["title"] not in (path.name, path.stem)
            or (expected is not None and win != expected) or win not in d.windows("TextEdit")):
        return None
    values = d.scroll_position(win, path)
    if values is None:
        return None
    position = {}
    start, bar = values.get("start"), values.get("bar")
    if type(start) is int and 0 <= start < len(SCROLL_TEXT):
        position["start"] = start
    if type(bar) in (float, int) and 0 <= bar <= 1:
        position["bar"] = bar
    return {"window": win, "position": position}


def cmd_scroll(d, verb):
    app, path = "TextEdit", tests_dir() / SCROLL_FILE
    state = tests_dir() / ".state" / "qa" / f"{task_id()}.scroll"

    def identity():
        stat = path.lstat()
        return [stat.st_dev, stat.st_ino, stat.st_mtime_ns, stat.st_size]

    if verb == "scroll-prepare":
        launch_first(d, app)
        # Unlike a writing task we never need to inspect an Untitled document.
        existing = d.windows(app, everything=True)
        if any(w["title"] != "Open" for w in existing):
            die(SKIP, "close your TextEdit windows first")
        if path.exists() or path.is_symlink() or claims_of(task_id()):
            die(SKIP, "the scroll fixture name is already in use")
        claim([SCROLL_FILE])
        write_json(before_path(app), [w["id"] for w in existing])
        with path.open("x") as out:
            out.write(SCROLL_TEXT)
        created = identity()
        try:
            cmd_open(d, [app, str(path)])
            before = scroll_probe(d, path)
        except SystemExit as err:
            if err.code != FAIL:
                raise
            before = None
        if before is None or not path.is_file() or identity() != created:
            die(SKIP, "could not verify the new TextEdit document, left it untouched")
        if not before["position"]:
            # The runner only calls cleanup after a successful setup.
            cmd_close(d, [app])
            drop()
            die(SKIP, "TextEdit did not expose a scroll position")
        write_json(state, dict(before, file=created))
        return

    before = read_json(state)
    if (not before or claims_of(task_id()) != [SCROLL_FILE] or path.is_symlink()
            or not path.is_file() or identity() != before.get("file")):
        die(FAIL, "the scroll fixture is missing or changed")
    after = scroll_probe(d, path, before["window"])
    if verb == "scroll-cleanup":
        if after is not None:
            cmd_close(d, [app])
            drop()
        else:
            print("qa: could not verify the scroll window, left it untouched", file=sys.stderr)
        return
    if not after:
        die(FAIL, "the original TextEdit document is no longer the only window")
    old, new = before["position"], after["position"]
    changes = [new[key] - old[key] for key in old.keys() & new.keys()]
    if not changes or min(changes) < 0 or max(changes) <= 0:
        die(FAIL, "no downward movement in TextEdit's visible range or vertical scrollbar")


def cmd_fake(args):
    if os.environ.get("QA_FAKE") != "1":
        die(USAGE, "fake only works with QA_FAKE=1")
    d, verb, rest = FakeDesk(), args[0], args[1:]
    if verb == "window":
        d.add(rest[0], rest[1], rest[2] if len(rest) > 2 else "")
    elif verb == "unwindow":
        d.remove_title(rest[0], rest[1])
    elif verb == "text":
        d.set_text(rest[0], rest[1], rest[2])
    elif verb == "restore":
        d.s["restores"].setdefault(rest[0], []).append(rest[1:])
        d.save()
    elif verb == "toggle":
        d.press(*rest)
    elif verb == "quit":
        d.quit(rest[0])
    elif verb == "scroll-down":
        for win in d.s["windows"]:
            if win.get("document") == str(tests_dir() / SCROLL_FILE):
                win["position"] = {"start": 120, "bar": 0.02}
        d.save()
    else:
        die(USAGE, f"unknown fake verb {verb}")


def main(argv):
    if not argv:
        die(USAGE, "no command")
    verb, args = argv[0], argv[1:]
    if verb == "claim":
        claim(args)
    elif verb == "drop":
        drop()
    elif verb == "skip":
        die(SKIP, " ".join(args) or "skipped")
    elif verb == "sys":
        cmd_sys(args[0])
    elif verb == "answer-has":
        cmd_answer_has(args)
    elif verb == "did":
        sys.exit(0 if any(
            o.get("outcome") == "done" and args[0].lower() in str(o.get("label", "")).lower()
            for o in outcomes()
        ) else FAIL)
    elif verb == "press":
        cmd_press(desk(), pressable(args))
    elif verb == "marked":
        if len(args) != 3:
            die(USAGE, "marked APP MENU ITEM")
        d = desk()
        sys.exit(0 if d.marked(*args) else FAIL)
    elif verb in ("radio-save", "radio-restore"):
        cmd_radio(desk(), verb, radio_args(args))
    elif verb == "keypad":
        cmd_keypad(desk(), keypad_args(args))
    elif verb == "display":
        cmd_display(desk(), args)
    elif verb == "fake":
        cmd_fake(args)
    elif verb in ("scroll-prepare", "scroll-check", "scroll-cleanup"):
        cmd_scroll(desk(), verb)
    elif verb == "open":
        cmd_open(desk(), args)
    elif verb == "text-ready":
        d = desk()
        wait_for("the test documents on this desktop in TextEdit",
                 lambda: text_documents_ready(d), seconds=3)
    elif verb == "safari-window":
        cmd_safari_window(desk())
    elif verb == "need-default-browser":
        need_default_browser(args[0])
    elif verb == "note":
        note(desk(), args[0])
    elif verb == "need-no-window":
        need_no_window(desk(), args[0])
    elif verb == "titles":
        d = desk()
        wins = new_windows(d, args[0]) if "--new" in args[1:] else d.windows(args[0])
        for w in wins:
            print(normalize(w["title"]))
    elif verb == "text":
        cmd_text(desk(), args)
    elif verb == "text-has":
        cmd_text(desk(), args[:-1], args[-1])
    elif verb == "close":
        cmd_close(desk(), args)
    elif verb == "spotify-ready":
        cmd_spotify_ready(desk())
    elif verb in ("mark-save", "mark-changed", "mark-restore"):
        cmd_mark(desk(), verb, args)
    else:
        die(USAGE, f"unknown command {verb}")


if __name__ == "__main__":
    main(sys.argv[1:])
