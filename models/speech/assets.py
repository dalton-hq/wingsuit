"""Pinned, read-only Wingsuit weights and an ephemeral Kev adapter directory."""

from contextlib import contextmanager
from hashlib import sha256
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parent / "weights"
REPO_ID = "jaredpalmer/kev-0.8b"
REVISION = "bf75a6a8848ea6960ff2ed108d9ed44c2941174f"

# Bytes from the original Kev release. The tokenizer and LoRA stay in the user's cache.
COMPANIONS = {
    "adapter_config.json": "748acb2cda88454cb1ba69d745ba336f3fcb5486eac349e90960c8b8d8d3e854",
    "adapter_model.safetensors": "9b908623acb162118575f4e7a94524f9c139c335be4bfb74d6cfceca01e1885a",
    "tokenizer.json": "06b9509352d2af50381ab2247e083b80d32d5c0aba91c272ca9ff729b6a0e523",
    "tokenizer_config.json": "8671bed7c852ce9e661be94f179a7b4ffd091c2a65aea0363e5501c20318ee45",
}
FILES = {
    "head.pt": "d2cc55cd18858b81b96681db165798e94cd9ce0a8c2206db58d4c595057a9455",
    "questions.json": "6d16532cc622a53ca5c859073b0364ebd6702733efc57e66d59c9b672b01ae5a",
    "meeting-dialogue.pt": "403aa0c232bddb503dd6901f48d959673031752e3475b9dedbcac6a0f4a5e6e8",
    "context.pt": "b609c4956d25847b9717fd54ccedf8e62874440aad0089779613f7505a4d7012",
    "automatic.pt": "218ead97459699ea8c2477c2e196d917850c95aa50a4982040a2c747e2a35c1b",
    "veto.pt": "807491fb6004f86f615f4b27c3e3b673bc680facd0f279333ca8159e6e521dc3",
    "reply.npz": "a2943fd7101032b57ea16297ea2cb4424c1f0544fcadedbb0555320d518b1805",
    "listener.npz": "0cd1bf55cf5e028343fef6265f819cde4198d6a915b65fe9c27fd5f0729e9b1a",
}


def verified(name: str) -> bytes:
    """Only load the exact bytes in this release, before deserialization."""
    expected = FILES[name]
    data = (ROOT / name).read_bytes()
    if sha256(data).hexdigest() != expected:
        raise ValueError(f"Incompatible Wingsuit speech asset {name}")
    return data


def load_weights(name):
    import torch

    return torch.load(BytesIO(verified(name)), weights_only=True, map_location="cpu")


@contextmanager
def checkpoint_dir(offline: bool = True):
    """Overlay only the modified head. The application and cached checkpoint stay untouched."""
    from huggingface_hub import snapshot_download

    head = verified("head.pt")
    snapshot = Path(
        snapshot_download(
            repo_id=REPO_ID,
            revision=REVISION,
            local_files_only=offline,
            allow_patterns=list(COMPANIONS),
        )
    )
    with TemporaryDirectory(prefix="wingsuit-kev-") as path:
        target = Path(path)
        for name, expected in COMPANIONS.items():
            src = (snapshot / name).resolve(strict=True)
            if not src.is_file() or sha256(src.read_bytes()).hexdigest() != expected:
                raise ValueError(f"Incompatible Kev adapter file {name}")
            (target / name).symlink_to(src)
        (target / "head.pt").write_bytes(head)
        yield path
