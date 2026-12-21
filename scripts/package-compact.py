#!/usr/bin/env python3
"""Produce a signed-update payload that can reuse the installed runtime files."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile

from release_mac import CONTENTS, ONNX_TAIL, ONNX_TAIL_SIZE, REUSE, RUNTIME_FILES, check_compact, digest
from reuse_interim_onnx import LIBRARY, can_omit


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("full", type=Path)
    parser.add_argument("compact", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--notarize", action="store_true")
    mode.add_argument("--interim", action="store_true")
    mode.add_argument("--unsigned", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir=args.compact.parent) as temp:
        root = Path(temp)
        subprocess.run(["ditto", "-x", "-k", args.full, root], check=True)
        files = {}
        for name in RUNTIME_FILES:
            source = root / CONTENTS / name
            if name == LIBRARY:
                if not can_omit(source, interim=args.interim, notarize=args.notarize):
                    continue
                # Local builds can have the same code with a different signature.
                # Older updaters ignore this file and still require the original digest.
                with source.open("rb") as library:
                    library.seek(-ONNX_TAIL_SIZE, os.SEEK_END)
                    (root / ONNX_TAIL).write_bytes(library.read(ONNX_TAIL_SIZE))
            files[name] = digest(source)
            source.rename(root / source.name)
        (root / REUSE).write_text(json.dumps(files, sort_keys=True))
        subprocess.run(["ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", "--zlibCompressionLevel", "9",
                        root / "Wingsuit", args.compact], check=True)
        with zipfile.ZipFile(args.full) as full, zipfile.ZipFile(args.compact) as compact:
            check_compact(full, compact)

        # Exercise ditto's handling of empty directories, links and the stapled ticket.
        rebuilt = root / "rebuilt"
        subprocess.run(["ditto", "-x", "-k", args.compact, rebuilt], check=True)
        for name in files:
            target = rebuilt / CONTENTS / name
            shutil.copy(root / target.name, target)
        app = rebuilt / "Wingsuit/Wingsuit.app"
        subprocess.run(["codesign", "--verify", "--strict", "--deep", app], check=True)
        if args.notarize:
            subprocess.run(["xcrun", "stapler", "validate", app], check=True)


if __name__ == "__main__":
    main()
