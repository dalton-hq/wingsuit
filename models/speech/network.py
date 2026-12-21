"""Score the first two quick questions using Kev's existing hidden states."""

from dataclasses import dataclass

import torch
from torch.nn import functional as F

import phrasing
from assets import load_weights


@dataclass(frozen=True)
class Speech:
    accepted: bool
    request: float
    meeting: float
    social: float
    directed: float
    category: int
    prior: float
    in_call: bool
    text: str


class Model:
    """Small CPU classifiers. The caller owns the shared MLX encoder."""

    def __init__(self):
        self.base = load_weights("meeting-dialogue.pt")
        self.context = load_weights("context.pt")
        self.automatic = load_weights("automatic.pt")

    @torch.no_grad()
    def batch(self, texts, x, f):
        """x is [batch,9,1024] for the two queries and their options. f holds their two logit margins."""
        n = len(texts)
        if x.shape != (n, 9, 1024) or f.shape != (n, 2):
            raise ValueError("Expected the Kev 0.8B speech state layout")
        if not n:
            return []
        x, f = x.cpu().float(), f.cpu().float()
        if not torch.isfinite(x).all() or not torch.isfinite(f).all():
            raise ValueError("Invalid speech states")

        base = self.base
        prior, active, lex, gate = phrasing.features(base["base"]["base"], x, f, texts)
        initial = phrasing.adjust(base["base"], x, f, prior, active, lex, gate)
        # Feature order and scales are part of the saved classifiers. The 12 reserved features
        # were disabled when fitting the dialogue model.
        normalized = F.normalize(phrasing.representation(x, base["style"]) - base["center"])
        gate_feature = gate[:, None] * 0.025
        design = torch.cat(
            [normalized, lex * base["opts"][1], x.new_zeros(n, 12), gate_feature, f * 0.01], 1
        )
        y = design @ base["w"] + base["b"]
        y[:, 4] += base["msgboost"]
        y[:, 0] += base["roomboost"]
        score = (
            y[:, 4:].logsumexp(1)
            - y[:, :4].logsumexp(1)
            + torch.where(active, base["qw"], base["nw"]) * initial
            - torch.where(active, base["qc"], base["nc"])
        )

        def classify(head, automatic=False):
            style, lex_scale, aux_scale, *_ = head["opts"]
            v = F.normalize(phrasing.representation(x, style) - head["center"])
            aux = y * aux_scale
            tail = [aux, f * 0.009, gate_feature] if automatic else [f * 0.01, aux, gate_feature]
            return torch.cat([v, lex * lex_scale, *tail], 1) @ head["w"] + head["b"]

        context = self.context
        raw = classify(context)
        other = raw[:, 2] - raw[:, 1]
        editor = classify(context["held_editor"])
        task = editor[:, 2] - editor[:, 1]
        room = raw[:, 0] - raw[:, 1:].logsumexp(1)
        allowed = (
            (score >= 0)
            & (room < context["ambient_cut"])
            & (room < context["meeting_cut"])
            & (room < context["room_cut"])
            & (other >= context["task_cut"])
        )

        z = classify(self.automatic, automatic=True)
        directed = z[:, 1:3].logsumexp(1)
        # Compare room speech and social questions to the better of draft and command.
        request = 0.52 * (z[:, 2] - z[:, 1]) + 0.32 * task + 0.16 * other
        meeting = z[:, 0] - directed
        social = z[:, 3] - directed
        margin = directed - z[:, [0, 3]].logsumexp(1)
        values = [score, request, meeting, social, margin, y.argmax(1), allowed]
        return [
            Speech(prior >= 0, req, meet, people, conf, cat, prior, ok, text)
            for prior, req, meet, people, conf, cat, ok, text in zip(
                *(v.tolist() for v in values), texts, strict=True
            )
        ]
