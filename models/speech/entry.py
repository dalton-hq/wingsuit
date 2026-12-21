"""Process trusted JSON events locally, one line at a time. No microphone or desktop actions."""

import argparse
import base64
import json
import os
import select
import subprocess
import sys
from pathlib import Path

from assets import checkpoint_dir, verified
from guard import Encoded, RecoverLast
from network import Model
from phrasing import representation


def build_router(score, encoder=None):
    if encoder is None:
        return RecoverLast(score)
    from listener import Listener

    return Listener(score, encoder)


class KevSpeech:
    """One private offline MLX instance. Servers that already have Kev use Model.batch directly."""

    def __init__(self):
        import mlx.core as mx
        import torch
        from kev import checkpoint

        torch.set_num_threads(2)
        mx.set_memory_limit(3 * 1024**3)
        with checkpoint_dir() as path:
            self.tokenizer, self.model = checkpoint.load(
                path, "mps", checkpoint.LoadOptions(backend="mlx")
            )
        mx.set_cache_limit(128 * 1024**2)
        self.questions = json.loads(verified("questions.json"))
        self.classifier = Model()

    def __call__(self, text):
        import torch
        from kev import api

        request = api.SystemOneRequest(
            state=f'User said: "{text}"\nScreen:\n', questions=self.questions
        )
        rec, meta = api.to_record(api.prepare_request(request))
        if [q["id"] for q in meta] != ["for_me", "kind", "risk", "still_talking"]:
            raise ValueError("Unexpected Kev question order")
        encoded = self.model.encode(self.tokenizer, rec, strict=True)
        states = []

        def capture(_, args):
            if len(states) < 2:
                states.append(torch.cat([args[0][None], args[1]], 0).detach().clone())

        # Only the locally owned encoder is instrumented. Remove the hook on every exit.
        handle = self.model.head.register_forward_pre_hook(capture)
        try:
            a, b = self.model.forward(encoded)[:2]
        finally:
            handle.remove()
        if [len(i) for i in states] != [3, 6]:
            raise ValueError("Unexpected Kev option layout")
        x = torch.cat(states)[None].float()
        f = torch.stack((a[1] - a[0], b[1:].logsumexp(0) - b[0]))[None]
        speech = self.classifier.batch([text], x, f)[0]
        return Encoded(**vars(speech), vector=representation(x, "both")[0])


class Embed:
    """A local Swift helper. Timeouts and broken pipes disable review for this process."""

    def __init__(self, path):
        self.process = subprocess.Popen(
            [str(path.resolve(strict=True))],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )

    def __call__(self, text):
        import numpy as np

        proc = self.process
        if proc is None:
            return None
        try:
            proc.stdin.write(json.dumps(text, ensure_ascii=False).encode() + b"\n")
            proc.stdin.flush()
            if not select.select([proc.stdout], [], [], 2.0)[0]:
                raise TimeoutError("No sentence vector")
            data = proc.stdout.readline(4096)
            if data == b"?\n":
                return None
            if not data.endswith(b"\n"):
                raise ValueError("Missing sentence vector")
            v = np.frombuffer(base64.b64decode(data[:-1], validate=True), np.float32)
            if v.shape != (512,) or not np.isfinite(v).all():
                raise ValueError("Invalid sentence vector")
            return v / max(1e-6, np.linalg.norm(v))
        except (ValueError, OSError):
            self.close()
            return None

    def close(self):
        proc = self.process
        self.process = None
        if proc is None:
            return
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=1)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        try:
            proc.stdin.close()
        except BrokenPipeError:
            pass
        proc.stdout.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--natural", action="store_true", help="Enable experimental literal preview review"
    )
    parser.add_argument(
        "--embed",
        type=Path,
        default=Path(__file__).with_name("Embed"),
        help="Path to the local Apple sentence embedding helper",
    )
    args = parser.parse_args()
    # Set offline before importing Kev or its Hub client.
    os.environ.update(
        HF_HUB_OFFLINE="1",
        HF_HUB_DISABLE_TELEMETRY="1",
        TRANSFORMERS_OFFLINE="1",
        TOKENIZERS_PARALLELISM="false",
    )
    score = KevSpeech()
    helper = None
    if args.natural:
        try:
            helper = Embed(args.embed)
        except OSError:
            print("Sentence encoder unavailable. Using strict routing.", file=sys.stderr)
    try:
        host = build_router(score, helper)
        for line in sys.stdin:
            try:
                ev = json.loads(line)
            except (ValueError, RecursionError):
                ev = None
            print(json.dumps(host.event(ev)), flush=True)
    finally:
        if helper:
            helper.close()


if __name__ == "__main__":
    main()
