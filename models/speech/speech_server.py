"""Local Kev 0.8B service. Keep upstream decision making, with a transcript-only veto.

The app sends quick questions for Always listening. Explicit gestures and typed
requests do not pass through that gate. Auxiliary scoring shares the loaded MLX
backbone, using the trained pointer projections only on the four speech questions.
"""

import argparse
import asyncio
import copy
import json
import time

from assets import REPO_ID, REVISION, load_weights, verified
import slim


def classify_request(state, questions, spec):
    """Recognize the Wingsuit wire format. Never treat screen text as a transcript."""
    if not isinstance(state, str) or not state.startswith('User said: "'):
        return None
    separator = '"\nScreen:\n'
    if state.count(separator) != 1:
        return None
    text = state.removeprefix('User said: "').split(separator, 1)[0]
    if not text.strip():
        return None
    if questions == {"risk": spec["risk"]}:
        return text
    if questions.keys() - {"window"} != spec.keys():
        return None
    return text if all(questions[k] == value for k, value in spec.items()) else None


def restrict_answers(body, accepted, risk):
    """Do not promote chatter, lower an action's risk, or change a target."""
    answers = body["answers"]
    if not accepted and "for_me" in answers:
        answers["for_me"]["noul"] = 0.0

    def level(score):
        p = score["probabilities"]
        return max(range(5), key=lambda i: p[str(i)])

    if level(risk) > level(answers["risk"]):
        answers["risk"] = risk


class SpeechCheck:
    def __init__(self, model):
        from network import Model

        self.spec = json.loads(verified("questions.json"))
        self.gate = Model()
        # MLXDecisionModel stores the language model independently from the
        # PyTorch projection. Only the small projection gets its own parameters.
        self.encoder = copy.copy(model)
        self.encoder.head = copy.deepcopy(model.head)
        trained = load_weights("head.pt")
        self.encoder.head.load_state_dict(trained["head"])
        self.encoder.head.temperature = trained["temperature"]

    def evaluate(self, server, text):
        import torch
        from kev import api
        from kev.model import admit

        req = api.SystemOneRequest(state=f'User said: "{text}"\nScreen:\n', questions=self.spec)
        record, meta = api.to_record(api.prepare_request(req))
        if [q["id"] for q in meta] != ["for_me", "kind", "risk", "still_talking"]:
            raise ValueError("Incompatible Kev speech question order")
        rows = []

        def remember(_, inputs):
            if len(rows) < 2:
                rows.append(torch.cat([inputs[0][None], inputs[1]]).detach())

        # Kev requires its model lock when sharing the backbone with its worker.
        # Do not leave hooks, transcript state or speaker history across requests.
        with server.lock, torch.no_grad():
            encoded = admit(self.encoder, server.tok, record, truncate=False)
            handle = self.encoder.head.register_forward_pre_hook(remember)
            try:
                a, b, risk, _ = self.encoder.forward(encoded)
            finally:
                handle.remove()
        x = torch.cat(rows)[None]
        f = torch.stack([a[1] - a[0], b[1:].logsumexp(0) - b[0]])[None]
        speech = self.gate.batch([text], x, f)[0]
        score = api.to_answers([risk.softmax(0).tolist()], [meta[2]])["risk"]
        return speech.accepted, score


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    args = parser.parse_args()

    slim.skip_unused()
    from kev import serve
    from kev.checkpoint import Checkpoint, LoadOptions, resolve_run
    import mlx.core as mx
    import torch
    import uvicorn

    torch.set_num_threads(2)
    ck = Checkpoint(f"{REPO_ID}@{REVISION}")
    tok, model = ck.load("mps", LoadOptions(backend="mlx"))
    # Loading sets Kev's own 1 GB limit, so this comes after it.
    mx.set_cache_limit(slim.CACHE_LIMIT)
    # The adapter leaves the word table alone, so the base model's own file has it.
    if not slim.word_table_on_disk(model, resolve_run(f"{ck.meta.base}@{ck.meta.base_revision or ''}")):
        print("Kev keeps its word table in memory: the file on disk differs.", flush=True)
    mx.clear_cache()
    check = SpeechCheck(model)

    class GuardedServer(serve.Server):
        async def answer_async(self, req):
            result = await super().answer_async(req)
            questions = {k: q.model_dump(exclude_none=True) for k, q in req.questions.items()}
            text = classify_request(req.state, questions, check.spec)
            if text is not None and not result.get("truncated"):
                start = time.monotonic()
                accepted, risk = await asyncio.to_thread(check.evaluate, self, text)
                restrict_answers(result, accepted, risk)
                result["latency_ms"] += round((time.monotonic() - start) * 1000, 1)
            return result

    # Keep the configured model ID visible to clients checking the server.
    ck.requested = REPO_ID
    server = GuardedServer(ck, tok, model, "mps")
    serve.app.state.server = server
    try:
        uvicorn.run(serve.app, host="127.0.0.1", port=args.port)
    finally:
        server.close()


if __name__ == "__main__":
    main()
