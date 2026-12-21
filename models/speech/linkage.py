"""Compact, causal answer matching on human dialogue.
The runtime receives 512-dimensional unit vectors and surface speech-act bits only.
"""

import re

import numpy as np


def form(text):
    t = " ".join(re.findall("[a-z0-9]+", text.lower()))
    toks = t.split()
    match = lambda p: bool(re.match(r"^(?:" + p + r")\b", t))
    anyof = lambda p: bool(re.search(r"\b(?:" + p + r")\b", t))
    return np.array(
        [
            "?" in text
            or match(
                "would|have|could|does|is|will|do|how|what|where|which|who|when|why|are|did|can|were|should|was"
            ),
            match("where|which|what|who|how|why|when"),
            match(
                "yes|yeah|yep|no|nope|right|ok|okay|sure|fine|definitely|well|exactly|absolutely|really|oh|mm|correct|that s|i think|i guess|i don|i do|it s|ah|maybe|probably|sort of|of course|just|let me"
            ),
            match("so|because|but|and|or|if|otherwise|the|as|rather|which|like|so that"),
            match(
                "take|put|look|give|tell|choose|make|bring|try|go|keep|please|let|check|see|send|open|turn"
            ),
            anyof("this|that|those|these|there|here|it|now|then|one|ones"),
            anyof("you|your|yours"),
            anyof("i|me|my|mine"),
            anyof("we|us|our"),
            anyof("who|which|what|when|why|how"),
            anyof("can|should|have to|could|would|may|might|need|will"),
            anyof("uh|um|err|mm|i mean|you know|like|actually|sort of|well"),
            len(toks) < 6,
            min(len(toks), 20) / 10.0,
            anyof("not|don|doesn|didn|no|can t|won t|isn|wasn"),
            anyof("just|only|already|too|same|still|again|also|up|down|over|out|back|off|on"),
        ],
        np.float32,
    )


def unit(x):
    return x / np.maximum(1e-6, np.linalg.norm(x, axis=-1, keepdims=True))


def pair_design(u, a, v, b, center):
    x = unit(u - center)
    y = unit(v - center)
    dot = (x * y).sum(-1)
    raw = (u * v).sum(-1)
    acts = (a[..., :, None] * b[..., None, :]).reshape((*a.shape[:-1], -1))
    return np.concatenate(
        [
            np.stack([dot * 6, raw * 5, dot**2 * 7, raw**2 * 6], -1),
            a * 0.55,
            b * 0.55,
            acts * 0.55,
            x * y * 8,
            (x * b[..., 2:3]) * 1.6,
            (y * a[..., 0:1]) * 1.6,
        ],
        -1,
    )


def logits(u, a, v, b, model):
    return pair_design(u, a, v, b, model["center"]) @ model["w"] + model["bias"]
