"""Run in the optional Kev environment. No model download, GPU, microphone or app permissions."""

import hashlib
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import mlx.core as mx
import mlx.nn as nn
import numpy as np
import torch

import assets
import slim
from entry import build_router
from guard import Encoded
from network import Model, Speech
from turns import Focus

FOCUS = Focus("mail", "composer", True, "field1", "ok")
DRAFT = Speech(True, -4.0, -0.8, -3.0, 1.0, 4, 4.0, False, "See you next week")
REQUEST = Speech(True, 6.0, -4.0, -6.0, 5.0, 6, 15.0, True, "Open calendar")


class WordTable(unittest.TestCase):
    """The table on disk answers as the one in memory, and one that differs is not used."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = folder.name
        self.rows = mx.random.normal((40, 8)).astype(mx.bfloat16)
        mx.save_safetensors(f"{self.folder}/model.safetensors", {"x.embed_tokens.weight": self.rows})

    def model(self, rows):
        table = nn.Embedding(*rows.shape)
        table.weight = rows
        return SimpleNamespace(text=SimpleNamespace(embed_tokens=table))

    def test_same_rows_same_type_from_disk(self):
        model, ids = self.model(self.rows), mx.array([[3, 39, 0], [7, 7, 1]], dtype=mx.int32)
        before = model.text.embed_tokens(ids)
        self.assertTrue(slim.word_table_on_disk(model, self.folder))
        table = model.text.embed_tokens
        self.assertIsInstance(table, slim.DiskTable)
        self.assertEqual((table.weight.shape, table.weight.dtype), ((40, 8), mx.bfloat16))
        self.assertEqual(table(ids).dtype, mx.bfloat16)
        self.assertTrue(mx.array_equal(table(ids), before).item())

    def test_a_table_the_model_changed_stays_in_memory(self):
        model = self.model(self.rows + (mx.arange(40)[:, None] == 39).astype(mx.bfloat16))
        table = model.text.embed_tokens
        self.assertFalse(slim.word_table_on_disk(model, self.folder))
        self.assertIs(model.text.embed_tokens, table)


class Assets(unittest.TestCase):
    def test_check_assets(self):
        for name in assets.FILES:
            self.assertGreater(len(assets.verified(name)), 0)
        with self.assertRaises(KeyError):
            assets.verified("../outside")
        with patch.object(assets, "FILES", {"head.pt": "0" * 64}):
            with self.assertRaises(ValueError):
                assets.verified("head.pt")

    def test_overlay_is_pinned_ephemeral_and_local(self):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            digest = hashlib.sha256(b"stub").hexdigest()
            for file in assets.COMPANIONS:
                (folder / file).write_bytes(b"stub")
            (folder / "head.pt").write_bytes(b"unchanged")
            with (
                patch("huggingface_hub.snapshot_download", return_value=directory) as download,
                patch.object(assets, "COMPANIONS", dict.fromkeys(assets.COMPANIONS, digest)),
            ):
                with assets.checkpoint_dir() as path:
                    target = Path(path)
                    self.assertEqual(
                        set(p.name for p in target.iterdir()), {*assets.COMPANIONS, "head.pt"}
                    )
                    for name in assets.COMPANIONS:
                        self.assertTrue((target / name).is_symlink())
                    self.assertFalse((target / "head.pt").is_symlink())
                    self.assertEqual((target / "head.pt").read_bytes(), assets.verified("head.pt"))
                self.assertFalse(target.exists())
                self.assertEqual((folder / "head.pt").read_bytes(), b"unchanged")
                self.assertTrue(download.call_args.kwargs["local_files_only"])
                self.assertEqual(download.call_args.kwargs["revision"], assets.REVISION)
                (folder / "tokenizer.json").write_bytes(b"corrupt")
                with self.assertRaises(ValueError), assets.checkpoint_dir():
                    self.fail("overlay accepted modified tokenizer")

    def test_batch_does_not_require_a_second_backbone(self):
        model = Model()
        x, f = torch.zeros(2, 9, 1024), torch.zeros(2, 2)
        texts = [DRAFT.text, REQUEST.text]
        rows = model.batch(texts, x, f)
        self.assertEqual([r.text for r in rows], texts)
        self.assertTrue(all(isinstance(r, Speech) for r in rows))
        with self.assertRaises(ValueError):
            model.batch(texts, x[:1], f)
        f[0, 1] = float("nan")
        with self.assertRaises(ValueError):
            model.batch(texts, x, f)


class Events(unittest.TestCase):
    def setUp(self):
        self.score = Mock(
            side_effect=lambda text: Encoded(
                **vars(replace(DRAFT, text=text)), vector=torch.zeros(4096)
            )
        )
        self.host = build_router(self.score)
        self.host.net["bias"] = 1000.0

    def emit(self, op, ms, n=1, focus=FOCUS, **kw):
        return self.host.event(dict(id=n, op=op, allowed=True, ms=ms, focus=vars(focus), **kw))

    def speak(self, n=1, text=DRAFT.text, voice="consistent", mode="none", focus=FOCUS):
        t = n * 4000
        self.emit("down", t, n, focus)
        self.emit("start", t + 80, n, focus, mode=mode)
        self.emit("up", t + 700, n, focus)
        return self.emit("final", t + 880, n, focus, voice=voice, text=text)

    def test_strict_recovers_only_once(self):
        self.assertEqual(self.speak()["reason"], "side_conversation")
        self.assertNotIn(DRAFT.text, repr(self.host.ticket))
        self.assertEqual(
            self.emit("recover_draft", 5000, explicit=True),
            dict(id=1, route="draft", literal_start=0, reason="recovered_hold"),
        )
        self.assertEqual(self.emit("recover_draft", 5200, explicit=True)["route"], "ignore")
        self.score.assert_called_once()

    def test_veto_and_explicit_modes(self):
        self.assertEqual(self.speak(voice="different", mode="ask")["route"], "ignore")
        self.assertEqual(self.speak(2, mode="ask")["route"], "request")
        self.assertEqual(self.speak(3, mode="dictate")["route"], "draft")
        self.assertEqual(self.speak(4, voice="different", text="Type this, hello")["route"], "ignore")
        self.assertEqual(self.speak(5, focus=replace(FOCUS, field="secure"))["route"], "ignore")
        self.score.assert_not_called()

    def test_malformed_or_stale(self):
        for ev in (None, [], False, {}, {"op": "cancel"}):
            self.assertEqual(self.host.event(ev)["route"], "ignore")
        self.emit("start", 100, 2)
        self.assertEqual(self.emit("final", 30)["reason"], "unknown_turn")
        self.assertEqual(self.host.session.turn["id"], 2)
        self.emit("observe", 300, 2, replace(FOCUS, focus_id="changed"))
        self.assertEqual(self.emit("final", 380, 2, text="hello")["route"], "ignore")
        self.score.assert_not_called()

    def test_natural_cannot_change_commands_or_bypass_permissions(self):
        encoder = Mock(return_value=np.full(512, 1 / np.sqrt(512), dtype=np.float32))
        self.host = build_router(self.score, encoder)
        self.host.model["b"].fill(1000)
        self.speak(voice="unknown")
        self.speak(2, focus=replace(FOCUS, field="secure"))
        encoder.assert_not_called()
        self.assertEqual(self.speak(3, voice="different")["route"], "ignore")
        self.assertEqual(len(self.host.recent), 1)
        self.host.event({"op": "cancel"})
        self.assertFalse(self.host.recent)
        self.host.net["bias"] = -1000.0
        self.score.side_effect = lambda text: Encoded(**vars(REQUEST), vector=torch.zeros(4096))
        self.assertEqual(self.speak(4, text=REQUEST.text)["route"], "request")
        self.assertIsNone(self.host.hint)
        self.assertIsNone(self.host.x)

    def test_encoder_failure_retains_strict_policy(self):
        self.host = build_router(self.score, Mock(side_effect=OSError()))
        self.host.net["bias"] = 1000.0
        self.assertEqual(self.speak()["reason"], "side_conversation")
        self.assertFalse(self.host.recent)


if __name__ == "__main__":
    unittest.main()
