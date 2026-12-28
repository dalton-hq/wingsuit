"""Load Kev in less memory, with exactly the same answers.

A third of Kev 0.8B is its word table: 248,320 rows, 485 MB, of which a request uses the hundred or
so of its own tokens. The table stays in the model's file, and macOS reads and drops its pages as
it needs to.
"""

import json
import sys
from pathlib import Path

TABLE = "embed_tokens.weight"
# MLX keeps freed buffers for reuse, and Kev lets it keep 1 GB. Keeping none is as fast here
# (40 questions with screen text: p50 385 ms against 423 ms).
CACHE_LIMIT = 0


def skip_unused(modules=sys.modules):
    """Lets transformers do without scikit-learn, which it treats as optional and Kev never uses.

    With it come scipy and pandas: 100 MB. Call this before anything imports transformers.
    """
    modules.setdefault("sklearn", None)


def find_table(folder):
    """(file, byte offset, shape) of the bf16 word table under `folder`, or None."""
    for path in sorted(Path(folder).glob("*.safetensors")):
        try:
            with open(path, "rb") as file:
                size = int.from_bytes(file.read(8), "little")
                head = json.loads(file.read(size))
        except (OSError, ValueError, MemoryError, OverflowError):
            return None
        for name, tensor in head.items():
            if name.endswith(TABLE):
                if tensor["dtype"] != "BF16" or len(tensor["shape"]) != 2:
                    return None
                return path, 8 + size + tensor["data_offsets"][0], tuple(tensor["shape"])
    return None


class DiskTable:
    """Stands in for the model's `nn.Embedding`: reads the rows it is asked for from the file."""

    class Weight:
        """What Kev reads off the table besides its rows."""

        def __init__(self, shape, dtype):
            self.shape, self.dtype = shape, dtype

    def __init__(self, path, offset, shape):
        import mlx.core as mx
        import numpy as np

        # NumPy has no bf16, so the rows travel as the 16-bit words they are.
        self.rows = np.memmap(path, np.uint16, "r", offset, shape)
        self.weight = self.Weight(shape, mx.bfloat16)

    def __call__(self, ids):
        import mlx.core as mx
        import numpy as np

        return mx.array(self.rows[np.asarray(ids)]).view(mx.bfloat16)


def word_table_on_disk(model, folder):
    """Swaps the model's word table for the one in `folder`. False: it stays in memory.

    Every row is compared first, so a table that Kev or its adapter changed is never swapped.
    """
    import mlx.core as mx

    found = find_table(folder)
    memory = model.text.embed_tokens.weight
    if found is None or found[2] != tuple(memory.shape) or memory.dtype != mx.bfloat16:
        return False
    disk = DiskTable(*found)
    for start in range(0, found[2][0], 16384):
        ids = range(start, min(start + 16384, found[2][0]))
        if not mx.array_equal(disk(list(ids)), memory[ids.start : ids.stop]).item():
            return False
    model.text.embed_tokens = disk
    return True
