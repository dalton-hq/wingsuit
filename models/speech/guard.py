"""Strict final veto. Speech history uses the original decision before the learned veto."""

import math
import re
from dataclasses import dataclass

import torch
from torch.nn import functional as F

from assets import load_weights
from audience import (
    AGREEMENT,
    DIGITAL,
    EXCHANGE,
    FOLLOW_EDIT,
    GROUP,
    LOCATION,
    POINT,
    RESPONSE,
    ROOM,
    Audience,
    act,
    words,
)
from network import Speech
from policy import EDIT, IN_ROOM, META, OPERATE, REVISION, SOFTWARE, TOOL
from turns import Focus


@dataclass(frozen=True)
class Encoded(Speech):
    vector: torch.Tensor


def features(s, focus, decision, age, adjacent, kind, prev_route):
    t = words(s.text)

    def cue(regex):
        return bool(re.search(regex, t))

    def first(regex):
        return bool(
            re.match(
                r"^(?:(?:hey|wait|huh|oh|sorry|well|yeah|no|so|actually|great|okay|ok) )?(?:"
                + regex
                + r")\b",
                t,
            )
        )

    ask = act(s.text) != "comment"
    address = first(
        "can you|will you|did you|would you|could you|have you|are you|you|do you|were you|can i|could i|do i"
    )
    you = cue(r"\b(?:you|your|yours|yourself)\b")
    physical = cue(
        r"\b(?:borrow|over here|over there|careful|yours|mine|holding|behind|under|beside|elbow|hand|seat|chair|charger|coat|bottle|pass|too|keys|grab|kitchen|table|room|door|light|bag|pen|drawer|shoulder|lamp|chair|phone|hands|towards me|in there|that one|the one|down here|in here|on there|out there|where you|this time)\b"
    )
    group = bool(GROUP.match(t)) or first(
        "everyone|anyone|everybody|anybody|could we|can we|do we|should we|would we"
    )
    reply = bool(
        AGREEMENT.match(t) or RESPONSE.match(t) or POINT.match(t) or LOCATION.match(t)
    ) or first(
        "wait|oh|careful|here|just|i know|you re|i thought|it s|that s|this one|go ahead|use|only|a little|a bit|try|give|take|mine|let me|the other|no|yes"
    )
    writing = first(
        "hi|thanks|i m|dear|i ll|we re|please|we ll|thank|hello|if|when|then|remember|don t|can we|i ve|my|our|we|please|let s|could we|hope"
    )
    close = age <= 7600
    recent = age <= 15000
    answer = recent and kind != "comment"
    adj = adjacent and close
    negative = not s.accepted
    script = bool(EDIT.search(t) or SOFTWARE.search(t) or TOOL.search(t))
    digital = bool(DIGITAL.search(t) or META.search(t) or REVISION.search(t) or FOLLOW_EDIT.match(t))
    social = bool(EXCHANGE.search(t) or IN_ROOM.search(t) or ROOM.search(t))
    n = len(t.split())
    device = bool(OPERATE.match(t))
    return [
        max(-2.5, min(2.5, x))
        for x in [
            s.prior / 7,
            s.request / 4,
            s.social / 4,
            s.meeting / 4,
            s.directed / 4,
            negative,
            *(s.category == k for k in range(8)),
            (n - 8) / 4,
            n <= 5,
            n >= 12,
            *(focus.app == k for k in ["mail", "messaging", "meeting", "document"]),
            *(decision.route == k for k in ("draft", "request", "ignore")),
            ask,
            first("what|which|who|how|where|when|why"),
            address,
            you,
            physical,
            script,
            digital,
            device,
            writing,
            group,
            reply,
            social,
            first("i|we|it|the|they"),
            first("oh|hey|look|wait|sorry|great|no|yes|now|yeah|here|actually|well|sure"),
            cue(r"\b(?:tomorrow|later|tonight|week|morning|afternoon|next|today|yesterday)\b"),
            cue(r"\b(?:i|me|my|our|we|us)\b"),
            cue(r"\b(?:this|that|it|there|here|one|these|them)\b"),
            recent,
            close,
            adj,
            answer,
            adj and answer,
            prev_route == "request",
            prev_route == "draft",
            ask and negative,
            address and negative,
            you and negative,
            adj and negative,
            adj and reply,
            adj and ask,
            adj and you,
            adj and physical,
            answer and reply,
            adj and (reply or you),
            adj and not script and not digital,
            reply and n <= 7,
            focus.field == "document" and (ask or you),
            focus.app == "meeting" and group,
            negative and not script and not digital,
            physical and you,
            device and script,
            negative and n <= 7,
        ]
    ]


@dataclass(frozen=True)
class RecentAct:
    ts: int
    other: bool
    question: bool
    reply: bool
    negative: bool


class ExchangeGuard(Audience):
    """Apply the conversation filter only after trusted turn and destination checks."""

    def __init__(self, score):
        super().__init__(score)
        self.net = load_weights("veto.pt")
        cutoff = self.net["protect"]
        self.limit = math.log(cutoff / (1.0 - cutoff))
        self.acts = ()
        self.last_person = None
        self.pending = None
        self.veto = False

    def forget(self):
        super().forget()
        self.last_person = None
        self.acts = ()
        self.pending = None

    def event(self, ev):
        self.pending = None
        self.veto = False
        try:
            res = super().event(ev)
            now = self.session.last_time
            self.acts = tuple(p for p in self.acts if 0 <= now - p.ts <= self.LIMIT)
            if res.get("reason") == "other_voice" and self.exchange:
                self.last_person = self.exchange
                self.pending = RecentAct(
                    self.exchange.start, True, self.exchange.kind != "comment", False, True
                )
            if self.last_person and now - self.last_person.start > self.LIMIT:
                self.last_person = None
            if self.pending and self.previous and 0 <= now - self.pending.ts <= self.LIMIT:
                self.acts = (*self.acts[-2:], self.pending)
            if self.veto and res.get("route") in ("draft", "request"):
                return dict(id=res["id"], route="ignore", reason="side_conversation")
            return res
        finally:
            self.pending = None
            self.veto = False

    def decide(self, action, focus, s):
        d = super().decide(action, focus, s)
        if not s or action != "hold" or not focus.body or self.history.voice != "consistent":
            return d
        p = self.last_person
        age = self.history.now - p.start if p and p.focus == focus else 10**9
        prev = self.previous
        adjacent = bool(prev and prev.nearby and prev.focus == focus)
        observed = features(
            s,
            focus,
            d,
            age,
            adjacent,
            p.kind if p else "comment",
            prev.route
            if prev and prev.focus == focus and self.history.now - prev.onset <= 7600
            else None,
        )
        t = words(s.text)
        q = act(s.text) != "comment" or bool(
            re.match(r"^(?:any|anyone|anybody|you|want|shouldn t|how s|what s|where s)\b", t)
        )
        second = bool(re.search(r"\b(?:you|your|yours)\b", t))
        social = bool(
            re.search(
                r"\b(?:i thought|hear (?:it|her|him|you)|can see|i know|i meant|same one|that one|the one|borrow|pass|grab|i told|bring me|mine|yours|you put|you leave|behind|in there|under|over there|this one|want me|hand me|a second|a bit|hold on|your side|on there)\b",
                t,
            )
        )
        reply = bool(
            AGREEMENT.search(t)
            or re.match(
                r"^(?:all (?:good|right)|perfect|much|oh|ah|great|exactly|just|fine|better|right|here|there|well|careful|please just|okay|ok|thanks|good|got|that s|it s|either|neither|both|only|the (?:other|one)|i (?:can|will|thought|do|don|did|guess|would|was|haven)|you (?:can|could|will|ve|re)|a (?:bit|little)|that (?:one|would|was|works))\b",
                t,
            )
        )
        group = bool(
            re.search(
                r"\b(?:anyone|everyone|everybody|anybody|someone|somebody|team|group|any chance|we could|we can|we should|we would|we d|do we|can we|could we|thank you|let me know|i hope)\b",
                t,
            )
        )
        edit = bool(DIGITAL.search(t) or REVISION.search(t) or META.search(t) or EDIT.search(t))
        action_word = bool(
            re.match(
                r"^(?:give|do|put|move|check|try|let|leave|tell|go|keep|use|wait|look|take|hold|pass|come|grab|turn|open|close|bring|show|stand|sit|watch|mind|see)\b",
                t,
            )
        )
        now = self.history.now
        past = [p for p in self.acts if 0 < now - p.ts <= 15000]
        last = past[-1] if past and now - past[-1].ts <= 8000 else None
        turn = bool(last and last.other)
        answering = bool(turn and last.question)
        recent = any(a.other for a in past)
        alternating = bool(
            turn and len(past) > 1 and not past[-2].other and (past[-2].question or past[-2].reply)
        )
        exchange = bool(last and (last.other or (last.negative and (last.reply or last.question))))
        multiple = sum(a.other for a in past) > 1
        imperative = action_word and not edit
        n = len(t.split())
        self.pending = RecentAct(now, False, q, reply, not s.accepted)
        observed.extend(
            map(
                int,
                [
                    social,
                    reply,
                    group,
                    action_word,
                    imperative,
                    q,
                    alternating,
                    exchange,
                    multiple,
                    answering and reply,
                    turn and (social or imperative),
                    turn and reply,
                    turn and group,
                    turn and n >= 10,
                    turn and n < 8,
                    recent and social,
                    alternating and (reply or social),
                    exchange and not edit and (q or reply or social),
                    exchange and (s.category in (0, 1, 2, 3)),
                    exchange and imperative,
                    last is not None and last.question and reply,
                    answering and (n <= 7 or imperative),
                    multiple and not edit,
                    q and second and not edit and not group,
                    q and not group and not s.accepted and not edit,
                    (q or social) and focus.field == "document",
                    group and focus.field == "composer",
                    reply and n <= 7,
                    n >= 10 and not second,
                    second and s.category == 3,
                    focus.app == "mail" and q and n >= 8,
                    focus.app == "meeting" and (group or edit),
                    edit and not second,
                    action_word and focus.field == "document",
                ],
            )
        )

        net = self.net
        vector = F.normalize(s.vector - net["center"], dim=0)
        raw = torch.cat([torch.tensor(observed, dtype=vector.dtype), vector * net["scale"]])
        if d.route != "ignore" and not re.match(r"^(?:(?:ok|okay|hey) )?kev\b", t):
            score = float(raw @ net["w"]) + net["bias"]
            if not math.isfinite(score):
                raise ValueError("Invalid features")
            self.veto = score >= self.limit
        self.review(focus, s, raw)
        return d

    def review(self, focus, s, raw):
        """Hook for the optional literal-preview classifier. The strict route stays unchanged."""


@dataclass(frozen=True)
class Ticket:
    turn: int
    focus: Focus
    finished: int


class RecoverLast(ExchangeGuard):
    """Host retains the original text, if permitted. This holds only a turn ID and focus metadata."""

    WINDOW = 8000

    def __init__(self, score):
        super().__init__(score)
        self.ticket = None
        self.eligible = False

    def forget(self):
        self.ticket = None
        self.eligible = False
        super().forget()

    def decide(self, action, focus, s):
        outcome = super().decide(action, focus, s)
        self.eligible = bool(
            action == "hold" and s and focus.body and self.history.voice == "consistent"
        )
        return outcome

    def event(self, ev):
        self.eligible = False
        ticket = self.ticket
        self.ticket = None
        if isinstance(ev, dict) and ev.get("op") == "recover_draft":
            # The host generates this event only from an intentional local UI action.
            # Feed no request to the model. Reject app changes and turn replays.
            if ev.get("allowed") is not True:
                return super().event(dict(op="cancel"))
            if self.session.turn or self.session.press or not ticket:
                return dict(route="ignore", reason="no_recoverable_turn")
            try:
                now = ev["ms"]
                self.session.tick(now)
                focus = Focus.read(ev["focus"])
                self.session.observe(focus)
                if (
                    ev.get("explicit") is not True
                    or type(ev.get("id")) is not int
                    or ev["id"] != ticket.turn
                    or ticket.focus != focus
                    or not focus.body
                    or not 0 <= now - ticket.finished <= self.WINDOW
                ):
                    self.forget()
                    return dict(route="ignore", reason="recovery_unavailable")
            except (ValueError, KeyError, TypeError, OverflowError):
                self.forget()
                return dict(route="ignore", reason="invalid_recovery")
            self.forget()
            return dict(id=ticket.turn, route="draft", reason="recovered_hold", literal_start=0)
        result = super().event(ev)
        if (
            self.eligible
            and self.previous
            and result.get("route") == "ignore"
            and result.get("id") is not None
        ):
            self.ticket = Ticket(result["id"], self.previous.focus, self.session.last_time)
        elif ticket and isinstance(ev, dict) and ev.get("op") == "observe" and result.get("observed"):
            if (
                Focus.read(ev["focus"]) == ticket.focus
                and 0 <= self.session.last_time - ticket.finished <= self.WINDOW
            ):
                self.ticket = ticket
        self.eligible = False
        return result
