"""Optional contextual review of literal previews. Assistant routes cannot change."""

import re
from io import BytesIO

import numpy as np

from assets import verified
from audience import act, words
from guard import ExchangeGuard
from linguistic import context_features
from linkage import form, logits


def load_npz(name):
    with np.load(BytesIO(verified(name)), allow_pickle=False) as fp:
        return dict(fp)


def content(t):
    common = set(
        "what when which with from what then more just like where want need some than have could should would there that this your yours still know they their about these other those here really going them been will into because next after does please think".split()
    )
    return {
        w.rstrip("s") for w in words(t).split() if (len(w) > 3 and w not in common) or w.isnumeric()
    }


def context_vector(vec, bits, past, link):
    # Correlation with a previous speaker and continuation of a draft have different meanings.
    out = []
    for tag in ("different", "own_ignore", "own_draft", "own_task"):
        entries = [
            (float(vec @ v), float(logits(v, a, vec, bits, link))) for t, v, a, q in past if t == tag
        ]
        sim = max((x[0] for x in entries), default=0.0)
        reply = max((x[1] for x in entries), default=0.0)
        last = bool(past and past[-1][0] == tag)
        out.extend((bool(entries), last, 3 * sim, reply, reply * last, 3 * sim * last))
    contrast = out[15] - out[3]
    out.extend(
        [contrast, out[3] * bits[2], out[3] * bits[5], out[3] * bits[6], float(out[1]) * bits[11]]
    )
    return np.array(out, np.float32)


def editor_vector(vec, bits, text, hint, hv, near):
    if hv is None:
        return np.zeros(14, np.float32)
    cosine = float(vec @ hv)
    shared = content(text) & content(hint)
    link = bool(shared)
    match = max(0, cosine - 0.12)
    return np.array(
        [
            1,
            cosine * 5,
            match * 6,
            link * 2,
            len(shared) > 1,
            link * match * 6,
            max((len(w) for w in shared), default=0) / 4,
            match * near[1] * 4,
            link * near[1],
            link * bits[2],
            match * bits[2] * 5,
            max(0, 5 * match - near[2]),
            bool("?" in hint) and bits[2],
            match * bits[11] * 5,
        ],
        np.float32,
    )


def apply(old, x, model):
    if x is None or model is None or old["route"] == "request":
        return old
    hint = int(x[269] > 0)
    idx = hint if len(model["w"]) == 2 else 0
    score = x @ model["w"][idx] + model["b"][idx]
    if not np.isfinite(score).all():
        return old
    if old["route"] == "ignore" and score.min() >= model["recover"][hint]:
        return dict(id=old["id"], route="draft", literal_start=0, reason="contextual_draft")
    if old["route"] == "draft" and score[1] < model["suppress"][hint]:
        return dict(id=old["id"], route="ignore", reason="likely_conversation")
    return old


class Listener(ExchangeGuard):
    def __init__(self, score, encoder):
        super().__init__(score)
        self.link = load_npz("reply.npz")
        self.model = load_npz("listener.npz")
        self.encoder = encoder
        self.recent = []
        self.reset_event()

    def reset_event(self):
        self.hint = self.pending_vector = self.x = None

    def forget(self):
        super().forget()
        self.recent = []
        self.reset_event()

    def embed(self, t):
        if self.encoder is None:
            return None
        try:
            v = self.encoder(t)
            if v.shape == (512,) and np.isfinite(v).all() and 0.95 < np.linalg.norm(v) < 1.05:
                return v
        except (OSError, ValueError, KeyError, TypeError, RuntimeError, AttributeError):
            pass
        return None

    def review(self, focus, s, raw):
        vec = self.embed(s.text)
        if vec is None:
            return
        bits = form(s.text)
        self.pending_vector = (vec, bits, act(s.text) != "comment")
        if re.match(r"^(?:(?:ok|okay|hey) )?kev\b", words(s.text)):
            return
        past = [values for ts, *values in self.recent if 0 < self.history.now - ts <= 15000]
        cues = context_features(s, focus.app, vec, [(tag, v, q) for tag, v, a, q in past])
        relation = context_vector(vec, bits, past, self.link)
        hv = self.embed(self.hint) if self.hint else None
        editor = editor_vector(vec, bits, s.text, self.hint, hv, relation)
        self.x = np.concatenate(
            [cues, raw.numpy()[:-4096], bits, relation, editor, 6 * vec, raw.numpy()[-4096:]]
        ).astype("f")
        return

    def event(self, ev):
        self.reset_event()
        final = isinstance(ev, dict) and ev.get("op") == "final"
        hint = ev.get("editor_hint") if final else None
        if isinstance(hint, str) and 0 < len(hint) <= 500:
            self.hint = hint
        try:
            result = super().event(ev)
            now = self.session.last_time
            self.recent = [row for row in self.recent if 0 <= now - row[0] <= 15000]
            if not final or result.get("reason") == "unknown_turn":
                return result
            if not self.previous:
                self.recent = []
                return result
            if result.get("reason") == "other_voice" and self.exchange and self.previous.focus.body:
                v = self.embed(ev["text"])
                if v is not None:
                    self.pending_vector = (v, form(ev["text"]), act(ev["text"]) != "comment")
            if self.pending_vector is not None and 0 <= now - self.previous.onset <= 15000:
                tag = (
                    "different"
                    if self.previous.nearby
                    else "own_" + ("task" if result["route"] == "request" else result["route"])
                )
                # History uses only the strict decision, never labels or the new proposal.
                self.recent = [*self.recent[-2:], (self.previous.onset, tag, *self.pending_vector)]
            return apply(result, self.x, self.model)
        finally:
            self.reset_event()
