"""Kev's word table is found in its file. No model, no packages beyond Python's own."""

import json
from pathlib import Path
import sys
import tempfile
import unittest

SPEECH = Path(__file__).resolve().parents[1] / "models/speech"
sys.path.insert(0, str(SPEECH))
import slim


def safetensors(path, tensors):
    """Writes {name: (dtype, shape, bytes)} in the format's own layout."""
    head, body = {}, b""
    for name, (dtype, shape, data) in tensors.items():
        head[name] = {"dtype": dtype, "shape": shape, "data_offsets": [len(body), len(body) + len(data)]}
        body += data
    raw = json.dumps(head).encode()
    path.write_bytes(len(raw).to_bytes(8, "little") + raw + body)


class FindTable(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def test_the_table_is_read_from_the_shard_that_holds_it(self):
        rows = bytes(range(12))
        safetensors(self.folder / "model-1.safetensors", {"a.weight": ("BF16", [1, 1], b"xx")})
        safetensors(
            self.folder / "model-2.safetensors",
            {"b.weight": ("BF16", [1, 2], b"yyyy"), "model.embed_tokens.weight": ("BF16", [3, 2], rows)},
        )
        path, offset, shape = slim.find_table(self.folder)
        self.assertEqual((path.name, shape), ("model-2.safetensors", (3, 2)))
        self.assertEqual(path.read_bytes()[offset : offset + 12], rows)

    def test_anything_unexpected_leaves_the_table_in_memory(self):
        self.assertIsNone(slim.find_table(self.folder), "no weights")
        safetensors(self.folder / "m.safetensors", {"model.embed_tokens.weight": ("F32", [1, 1], b"xxxx")})
        self.assertIsNone(slim.find_table(self.folder), "another number format")
        (self.folder / "m.safetensors").write_bytes(b"short")
        self.assertIsNone(slim.find_table(self.folder), "a damaged file")


class Unused(unittest.TestCase):
    def test_sklearn_counts_as_missing_unless_something_loaded_it(self):
        modules = {}
        slim.skip_unused(modules)
        self.assertEqual(modules, {"sklearn": None})
        loaded = {"sklearn": object()}
        slim.skip_unused(before := dict(loaded))
        self.assertEqual(before, loaded)


if __name__ == "__main__":
    unittest.main()
