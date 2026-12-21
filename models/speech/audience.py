"""Follow intent changes only within a stable destination and bounded turn history."""

import re
from dataclasses import dataclass

from policy import EDIT, IN_ROOM, META, OPERATE, REVISION, SOFTWARE, TOOL, decide
from turns import Decision, Focus, History, Session, ignore, literal_start

QUESTION = re.compile(
    r"^(?:did|does|do|can|could|would|should|where|who|what|how|when|was|were|will|is|are|have|has|shall)\b"
)
RESPONSE = re.compile(
    r"^(?:yes|no|yeah|yep|nah|nope|sure|right|correct|definitely|of course|you re right|"
    r"i (?:thought|think|guess|mean|said|told|did|didn|already|am asking|m asking)|we (?:did|said|were)|"
    r"let me (?:see|check|look)|you re|the (?:first|other|second|last) one|the (?:day|week|year|month) (?:after|before)|"
    r"a little|a bit|just (?:over|under|there|that|the)|it (?:is|was|s) (?:by|next|on|under|in|behind)|[0-9]+)\b"
)
EXCHANGE = re.compile(
    r"\b(?:you re right|i d rather|i told you|would you|right here|over there|there you go|"
    r"come (?:here|sit|look)|hand (?:it|that|me)|look at (?:me|that|this|the)|"
    r"you see (?:it|that|this)|hang on|let me check|i think so|for you|never mind|i can see you)\b"
)
FOLLOW = re.compile(
    r"^(?:actually |no |please )?(?:make (?:it|that|this)|move (?:it|that|this)|"
    r"put (?:it|that|this)|try (?:it|again|that)|add (?:it|that|this)|take (?:it|that) out|"
    r"stick (?:it|one|that)|do (?:it|that) again|shorter|undo|instead|and (?:what|how) about)\b"
)


@dataclass(frozen=True)
class Recent:
    focus: object
    onset: int
    nearby: bool
    question: bool
    route: str


def words(t):
    return " ".join(re.findall("[a-z0-9]+", t.casefold()))


def act(t):
    """Expire the words immediately. Remember just the expected type of response."""
    x = words(t)
    x = re.sub(r"^(?:(?:hey|wait|so|well|sorry|oh|ok|okay) )+", "", x)
    if re.match(r"^(?:where|which (?:side|way|one|door|room))\b", x):
        return "place"
    if re.match(r"^(?:when|what (?:day|time)|how (?:long|soon|many|much|far))\b", x):
        return "amount"
    if re.search(r"\bor\b", x) and ("?" in t or QUESTION.match(x)):
        return "choice"
    if (
        "?" in t
        or QUESTION.match(x)
        or re.match(r"^(?:you (?:want|got|need|sure|remember)|any (?:idea|chance)|isn t|don t)\b", x)
    ):
        return "question"
    return "comment"


# Physical exchange vs. a digital operation. No single ambiguous object determines intent.
ROOM = re.compile(
    r"\b(?:to your (?:left|right)|your (?:elbow|shoulder|knee|shoe|sleeve|lap|hands?|side)|"
    r"behind (?:me|you)|next to (?:me|you)|by (?:my|your) (?:side|feet|foot)|"
    r"right (?:here|there)|over (?:here|there)|that way|this way|in front of (?:me|you)|"
    r"i can (?:see|hear) you|let me (?:through|by|see that)|look (?:out|behind|down|up here)|"
    r"come (?:on in|over|here|sit|look|see)|sit (?:here|down|there)|"
    r"(?:pass|hand|toss|bring|grab|hold) (?:that |it |this )?(?:to |for )?(?:me|us)|"
    r"(?:hand|pass|hold|grab|lift|catch|take|carry|pull|push|watch|mind) (?:that|this|it|these|those)\b|"
    r"(?:shut|close|open|lock|unlock|get|answer) (?:that |the |this )?(?:door|gate)|"
    r"(?:watch|mind) (?:the|your)|here (?:look|hold|take|let|grab)|"
    r"excuse me|on your way|give me a (?:sec|second|minute)|hang on|hold (?:up|on))\b"
)
AGREEMENT = re.compile(
    r"^(?:yeah|yes|yep|yup|no|nah|nope|sure|right|exactly|absolutely|probably|maybe|of course|"
    r"not (?:yet|that|this|really|now|quite|today)|i (?:guess so|think so|don t know|did|didn t|haven t|have already)|"
    r"that s (?:it|right|fine|okay|the one)|you (?:are|re) right|got it|one (?:sec|second|minute)|"
    r"go ahead|hold on|wait (?:a|for)|sorry what|what did you say|say that again|pardon|uh huh|all right)\b"
)
LOCATION = re.compile(
    r"^(?:(?:it s|it is|he s|she s|they re|they are|that s|that one|it was|i left (?:it|them)|should be|the one) )?(?:up|down|over|right|left|under|behind|by|in|on|at|beside|next to|inside|outside|just|there|here|near|across|between|through|past|above|below)\b"
)
NUMBER = re.compile(
    r"^(?:(?:about|around|roughly|maybe|just|in|at) )?(?:one|two|three|four|five|six|seven|eight|nine|ten|half|quarter|a few|a couple|tomorrow|yesterday|today|last|next|[0-9]+)\b"
)
POINT = re.compile(
    r"^(?:no |yes |yeah |just )?(?:this|that|the (?:other|first|last|second|left|right|bigger|smaller|little|big|[a-z]+)) (?:one|ones|there|here)\b"
)
REORDER = re.compile(
    r"\b(?:put|move|stick|add|make|place) (?:that|this|it|one) (?:\w+ ){0,3}(?:first|second|last|top|end|bottom|start|front|beginning|above|below)\b"
)
DIGITAL = re.compile(
    r"\b(?:attach|forward|paste|undo|redo|select|format|delete|highlight|save|mute|unmute|scroll|summari[sz]e|translate|rewrite|search|look up|convert|calculate|replace|word count|remind|zoom|insert|clipboard|drafts?|calendar|timer|alarm|screen|inbox|recipient|cc|bcc|font|slide|paragraph|email|subject|sentence|spelling|typo|punctuation|header|footer|cursor|bullet|signature)\b"
)
FOLLOW_EDIT = re.compile(
    r"^(?:(?:actually|no|please|now|and|then) )*(?:(?:make|move|put|add|stick|change|keep|save|send|leave|copy|paste|remove|replace|read|delete|cut|swap|take|drop) (?:it|that|this|those|them|one)|try (?:again|that again)|undo|shorter|longer|more (?:formal|casual)|less (?:formal|casual))\b"
)
GROUP = re.compile(
    r"^(?:is|does|can|has|did|will|could|would) (?:anyone|anybody|everyone|everybody|somebody|someone)\b"
)


@dataclass(frozen=True)
class Exchange:
    focus: Focus
    start: int
    kind: str
    intervening: int = 0


class WatchedSession(Session):
    def __init__(self, host):
        super().__init__(decide=host.decide)
        self.host = host

    def observe(self, focus):
        super().observe(focus)
        for memory in (self.host.exchange, self.host.previous):
            if memory and focus != memory.focus:
                self.host.forget()
                break


class Audience:
    """One session per trusted host. Events carry a monotonic timestamp and fresh focus metadata."""

    LIMIT = 15000

    def __init__(self, score):
        self.score = score
        self.history = History()
        self.previous = self.exchange = None
        self.session = WatchedSession(self)

    def forget(self):
        self.previous = self.exchange = None

    def event(self, ev):
        before = self.session.turn
        try:
            res = self._event(ev)
        except (OSError, ValueError, KeyError, TypeError, RuntimeError, OverflowError):
            self.session.clear()
            res = dict(route="ignore", reason="invalid_or_unavailable")
        reason = res.get("reason")
        if reason == "unknown_turn":
            return res
        if reason in ("invalid_or_unavailable", "blocked_or_changed", "cancelled", "not_permitted"):
            self.history.clear()
        if reason in (
            "invalid_or_unavailable",
            "cancelled",
            "not_permitted",
            "blocked_or_changed",
            "private",
            "expired",
            "context_during_turn_or_private",
            "empty",
        ):
            self.forget()
            return res
        op = ev["op"]
        if (
            self.exchange
            and not self.session.turn
            and self.session.last_time - self.exchange.start > self.LIMIT
        ):
            self.exchange = None
        if op == "context" or (op == "start" and (before or self.session.turn["aborted"])):
            self.forget()
        if op == "final":
            if (
                not before
                or not before["focus"].body
                or before["mode"] in ("ask", "dictate")
                or reason in ("spoken_type_this", "unconfirmed_cue")
                or ev.get("voice") not in ("consistent", "different")
            ):
                self.forget()
            else:
                nearby = reason == "other_voice"
                question = nearby and (
                    "?" in ev["text"] or bool(QUESTION.match(ev["text"].strip().lower()))
                )
                self.previous = Recent(before["focus"], before["ts"], nearby, question, res["route"])
                if nearby:
                    self.exchange = Exchange(before["focus"], before["ts"], act(ev["text"]))
                elif self.exchange:
                    p = self.exchange
                    if p.intervening >= 2 or reason in (
                        "room_reply",
                        "reply_to_nearby_speech",
                        "physical_exchange",
                    ):
                        self.exchange = None
                    else:
                        self.exchange = Exchange(p.focus, p.start, p.kind, p.intervening + 1)
        return res

    def _event(self, ev):
        if not isinstance(ev, dict):
            raise ValueError("Invalid event")
        op = ev["op"]
        session = self.session
        if op == "cancel" or ev.get("allowed") is not True:
            session.clear()
            return dict(route="ignore", reason="cancelled" if op == "cancel" else "not_permitted")
        if op == "final" and (
            not session.turn or type(ev.get("id")) is not int or session.turn["id"] != ev["id"]
        ):
            return dict(route="ignore", reason="unknown_turn")
        now = ev["ms"]
        focus = Focus.read(ev["focus"])
        if op == "down":
            session.down(now, focus)
        elif op == "up":
            session.up(now, focus)
        elif op in ("observe", "context"):
            session.tick(now)
            session.observe(focus)
            if op == "context":
                if session.turn or focus.private:
                    session.clear()
                    self.history.clear()
                    return dict(route="ignore", reason="context_during_turn_or_private")
                self.history.observe(focus, now, ev["signal"])
        elif op == "start":
            session.start(ev["id"], now, focus, ev.get("mode", "none"))
            self.history.voice = "unknown"
            self.history.observe(focus, now)
        elif op == "final":
            return self._final(ev, now, focus)
        else:
            raise ValueError("Unknown operation")
        return dict(observed=True)

    def _final(self, ev, now, focus):
        key = ev["id"]
        failure = self.session.check(key, now, focus)
        text = ev.get("text", "")
        voice = ev.get("voice", "unknown")
        if (
            not isinstance(text, str)
            or len(text) > 8192
            or voice not in ("unknown", "consistent", "different")
        ):
            raise ValueError("Invalid transcript or voice signal")
        if failure or not text.strip() or voice == "different":
            self.session.clear()
            reason = failure or ("empty" if not text.strip() else "other_voice")
            return dict(id=key, route="ignore", reason=reason)
        self.history.voice = voice
        offset = literal_start(text)
        cued = None if offset is None else bool(text[offset:].strip())
        evidence = None
        if offset is None and self.session.turn["mode"] not in ("ask", "dictate"):
            evidence = self.score(text)
        result = self.session.finish(key, now, focus, evidence, cued=cued)
        response = dict(id=key, route=result.route, reason=result.reason)
        if result.route == "draft":
            response["literal_start"] = offset if result.reason == "spoken_type_this" else 0
        return response

    def _sequence(self, action, focus, s):
        choice = decide(action, focus, s, self.history)
        if not s or action != "hold" or not focus.body or self.history.voice != "consistent":
            return choice
        prev = self.previous
        if not prev or prev.focus != focus or not 0 < self.history.now - prev.onset <= 7600:
            return choice
        t = " ".join(re.findall("[a-z0-9]+", s.text.casefold()))
        topical = SOFTWARE.search(t) or META.search(t) or EDIT.search(t) or TOOL.search(t)
        if prev.nearby:
            # An acknowledgement after another voice may be an answer to them.
            responsive = RESPONSE.search(t) or EXCHANGE.search(t)
            if responsive and not topical and (prev.question or s.request < 0):
                return ignore("reply_to_nearby_speech")
        elif prev.route in ("draft", "request") and s.accepted and choice.route == "draft":
            if FOLLOW.match(t) and (s.category == 6 or REVISION.search(t) or s.request >= 0):
                return Decision("request", "short_followup")
        return choice

    def decide(self, action, focus, s):
        choice = self._sequence(action, focus, s)
        if not s or action != "hold" or not focus.body or self.history.voice != "consistent":
            return choice
        t = words(s.text)
        if not t or re.match(r"^(?:(?:hey|ok|okay) )?kev\b", t):
            return choice
        # Quoted or reported conversations are content.
        if re.search(
            r"\b(?:(?:he|she|they|i|you) (?:said|asked|wrote|replied)|quote|unquote|the sign says)\b", t
        ):
            if (
                choice.reason in ("reply_to_nearby_speech", "physical_conversation")
                and s.category in (4, 5)
                and s.request < 0
                and s.directed > 0
            ):
                return Decision("draft", "reported_speech")
            return choice
        p = self.exchange
        now = self.history.now
        nearby = bool(p and p.focus == focus and 0 < now - p.start <= self.LIMIT)
        immediate = nearby and not p.intervening and now - p.start <= 7600
        prev = self.previous
        writing = bool(
            prev
            and prev.focus == focus
            and not prev.nearby
            and prev.route in ("draft", "request")
            and 0 < now - prev.onset <= 8500
        )
        reorder = bool(REORDER.search(t))
        digital = bool(DIGITAL.search(t) or META.search(t) or REVISION.search(t) or reorder)
        physical = bool(ROOM.search(t) or IN_ROOM.search(t))
        device = bool(SOFTWARE.search(t) and (OPERATE.match(t) or s.request > 0))
        # A person can initiate the aside. Require direct physical interaction
        # even when their words look like a command to the software.
        if (
            physical
            and not digital
            and not device
            and not GROUP.match(t)
            and re.search(
                r"^(?:(?:hey|sorry|wait|oh|no|please|yeah|here) )?(?:hold (?:this|that|it)|(?:pass|hand|toss|bring|grab) (?:me|us)|come (?:here|sit|look)|watch (?:your|out)|mind (?:your|the)|(?:shut|close|open) the door|let me (?:by|through)|here (?:look|hold|take))\b",
                t,
            )
        ):
            return ignore("physical_exchange")
        if nearby and not digital and not device and not GROUP.match(t):
            if physical or re.search(
                r"\b(?:can|could|would|will) you$|\b(?:you re right|there you go|i told you|you want (?:one|some|me to)|do you need a hand)\b",
                t,
            ):
                return ignore("physical_exchange")
            if (
                EXCHANGE.search(t)
                and not (OPERATE.search(t) and (EDIT.search(t) or SOFTWARE.search(t)))
                and not re.match(r"^(?:would you|could you) ", t)
            ):
                return ignore("room_reply")
            question = p.kind != "comment"
            short = len(t.split()) <= 9
            if (
                question
                and short
                and (
                    LOCATION.match(t)
                    or POINT.match(t)
                    or p.kind in ("amount", "choice")
                    and NUMBER.match(t)
                )
            ):
                return ignore("room_reply")
            if immediate:
                if AGREEMENT.match(t) and not FOLLOW_EDIT.match(t) and not OPERATE.match(t):
                    return ignore("room_reply")
                if question and (
                    RESPONSE.match(t)
                    or short
                    and re.match(
                        r"^(?:it s|they re|that s|i (?:do|don t|will|can|can t|won t|was|put|left|have|ve|m|am)|we (?:can|have|are|re)|the one|just|probably|maybe|only|both|neither|either)\b",
                        t,
                    )
                ):
                    return ignore("room_reply")
            if (
                question
                and s.category == 3
                and s.social > 0
                or s.prior < -8
                and re.match(r"^(?:is that|are those|was that|is this|did you|was it|have you)\b", t)
                and "your" in t.split()
            ):
                return ignore("room_reply")
        # Avoid treating document instructions or a polite message as device requests.
        if (
            choice.route == "request"
            and not digital
            and not (EDIT.search(t) or TOOL.search(t) or SOFTWARE.search(t))
        ):
            if (
                focus.field == "document"
                and re.match(
                    r"^(?:check|move|put|start|turn|take|remove|open|close) (?:the|a|an|your)\b", t
                )
                or focus.app == "mail"
                and t.startswith("please ")
                and not FOLLOW_EDIT.match(t)
            ):
                return Decision("draft", "instruction_in_text")
        if (
            choice.route == "draft"
            and s.accepted
            and (writing or reorder)
            and FOLLOW_EDIT.match(t)
            and (not physical or reorder)
        ):
            return Decision("request", "edit_continuation")
        if (
            choice.route == "draft"
            and s.accepted
            and re.match(r"^(?:keep|save|send|forward) (?:it|that|this) (?:to|in|as)\b", t)
        ):
            return Decision("request", "composer_action")
        return choice
