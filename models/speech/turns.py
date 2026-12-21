"""Turn-scoped speech policy for the local Kev pilot. No operation submits text or executes a request."""

import re
from dataclasses import dataclass
from typing import Optional


@dataclass(frozen=True)
class Focus:
    app: str
    field: str
    editable: bool
    focus_id: Optional[str]
    status: str

    @classmethod
    def read(cls, obj):
        if not isinstance(obj, dict):
            raise ValueError("Missing focus metadata")
        app, field, status = (obj.get(k) for k in ("app", "field", "status"))
        if app not in (
            "messaging",
            "mail",
            "document",
            "meeting",
            "terminal",
            "browser",
            "unknown",
            "other",
        ):
            raise ValueError("Invalid app")
        if field not in ("composer", "document", "secure", "search", "other", "unknown"):
            raise ValueError("Invalid field")
        if status not in ("ok", "blocked", "invalid", "unavailable", "untrusted"):
            raise ValueError("Invalid status")
        token = obj.get("focus_id")
        if type(obj.get("editable")) is not bool or (
            token is not None
            and (not isinstance(token, str) or not 1 <= len(token) <= 128 or not token.strip())
        ):
            raise ValueError("Invalid focus")
        return cls(app, field, obj["editable"], token, status)

    @property
    def private(self):
        return self.field == "secure" or self.status in ("invalid", "blocked", "untrusted")

    @property
    def body(self):
        supported = (
            self.app in ("mail", "messaging", "meeting")
            and self.field == "composer"
            or self.app == "document"
            and self.field == "document"
        )
        return bool(self.status == "ok" and supported and self.editable and self.focus_id)


@dataclass(frozen=True)
class Decision:
    route: str
    reason: str


# Exact initial words only. A failed or ambiguous cue never becomes an action.
CUE = re.compile(r"^\s*type\s+this(?=$|[\s,:.!?–—])(?:\s*[,.:!?–—]+)?\s*", re.IGNORECASE)


def literal_start(text):
    match = CUE.match(text)
    return None if match is None else match.end()


def ignore(why):
    return Decision("ignore", why)


def explicit(action, focus):
    # Draft is a preview of literal words, never an agent command.
    if focus.private:
        return ignore("private")
    if action == "dictate":
        return Decision("draft", "explicit") if focus.body else ignore("no_destination")
    if action == "ask":
        return Decision("request", "explicit")
    return ignore("no_evidence")


class Session:
    """One pending physical press and one active utterance. All times are monotonic milliseconds."""

    MAX_TURN = 30000
    MAX_LEAD = 5000
    MAX_TAIL = 1600
    HOLD = 250

    def __init__(self, decide):
        self.decide = decide
        self.turn = None
        self.press = None
        self.last_time = -1
        self.last_id = -1
        self.press_lost = False

    def clear(self):
        self.turn = None
        self.press = None
        self.press_lost = False

    def tick(self, ts):
        if type(ts) is not int or ts < 0 or ts < self.last_time:
            self.clear()
            raise ValueError("Out-of-order event")
        self.last_time = ts

    def observe(self, focus):
        if self.press and self.press[1] != focus:
            self.press_lost = True
        if self.turn and self.turn["focus"] != focus:
            self.turn["aborted"] = True

    def down(self, ts, focus):
        self.tick(ts)
        self.observe(focus)
        if not self.turn and not self.press:
            self.press = (ts, focus)
            self.press_lost = focus.private

    def start(self, turn_id, ts, focus, mode="none", allowed=True):
        self.tick(ts)
        if (
            type(turn_id) is not int
            or turn_id <= self.last_id
            or mode not in ("none", "tap", "dictate", "ask")
        ):
            self.clear()
            raise ValueError("Invalid or replayed turn")
        self.last_id = turn_id
        self.observe(focus)
        press = self.press
        lost = self.press_lost
        self.clear()
        start = None
        if press and mode == "none" and ts - press[0] <= self.MAX_LEAD:
            start = press[0]
        self.turn = dict(
            id=turn_id,
            ts=ts,
            mode=mode,
            focus=focus,
            press=start,
            up=None,
            aborted=allowed is not True or focus.private or lost,
        )

    def up(self, ts, focus):
        self.tick(ts)
        self.observe(focus)
        self.press = None
        self.press_lost = False
        if self.turn and self.turn["press"] is not None and self.turn["up"] is None:
            self.turn["up"] = ts

    def check(self, turn_id, ts, focus, allowed=True):
        self.tick(ts)
        self.observe(focus)
        u = self.turn
        if not u or type(turn_id) is not int or u["id"] != turn_id:
            return "unknown_turn"
        if allowed is not True or u["aborted"] or focus.private:
            u["aborted"] = True
            return "blocked_or_changed"
        if ts - u["ts"] > self.MAX_TURN or (u["up"] is not None and ts - u["up"] > self.MAX_TAIL):
            return "expired"
        return None

    def finish(self, turn_id, ts, focus, evidence, nonempty=True, allowed=True, cued=None):
        failure = self.check(turn_id, ts, focus, allowed)
        if failure == "unknown_turn":
            return ignore(failure)
        u = self.turn
        self.clear()
        if failure:
            return ignore(failure)
        if not nonempty:
            return ignore("empty")
        action = u["mode"]
        if u["press"] is not None:
            end = u["up"] if u["up"] is not None else ts
            action = "hold" if end - u["press"] >= self.HOLD else "tap"
        if cued is not None and action not in ("dictate", "ask"):
            if action != "hold" or not focus.body or not cued:
                return ignore("unconfirmed_cue")
            return Decision("draft", "spoken_type_this")
        return self.decide(action, focus, evidence)


class History:
    """Only bounded timestamps for the current target. No transcript or app contents."""

    def __init__(self):
        self.clear()

    def clear(self):
        self.focus = None
        self.times = {}
        self.call = False
        self.now = 0
        self.voice = "unknown"

    def observe(self, focus, ms, signal=None):
        if focus != self.focus:
            self.times.clear()
            self.focus = focus
        self.now = ms
        if signal is None:
            return
        if signal == "focus_changed":
            self.times.clear()
        elif signal == "call_started":
            self.call = True
        elif signal == "call_ended":
            self.call = False
        elif signal in ("edited", "accepted_draft", "discarded_draft", "assistant_reply"):
            self.times.clear()
            if focus.body or signal == "assistant_reply":
                self.times[signal] = ms
        else:
            raise ValueError("Unrecognized host signal")

    def recent(self, event, limit):
        return event in self.times and 0 <= self.now - self.times[event] <= limit

    @property
    def discarded(self):
        return self.recent("discarded_draft", 7000)
