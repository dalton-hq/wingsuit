#!/usr/bin/env python3
"""After cargo fetch --locked --target aarch64-apple-darwin, run
python3 scripts/release-notices.py > "Third-party notices.txt".
"""

import json
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGET = "aarch64-apple-darwin"
NOTICE = re.compile(
    r"(?:licen[cs]e|unlicense|copying|copyright|notice|third[_-]party)(?:[._-].*)?",
    re.IGNORECASE,
)


def cargo(*args):
    return subprocess.check_output(
        ["cargo", *args, "--color", "never", "--locked", "--offline"],
        cwd=ROOT, encoding="utf-8",
    )


def packages():
    # Metadata alone includes features activated by other workspace members and tests.
    # Use the selected binary's normal target edges for membership and metadata for paths.
    tree = cargo("tree", "-p", "wingsuit", "--target", TARGET,
                 "--edges", "normal,no-proc-macro", "--prefix", "none")
    wanted = {line.removesuffix(" (*)") for line in tree.splitlines()}
    metadata = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", TARGET))
    selected = {}
    for pkg in metadata["packages"]:
        label = f"{pkg['name']} v{pkg['version']}"
        path = Path(pkg["manifest_path"]).parent
        if pkg["id"] in metadata["workspace_members"]:
            wanted.discard(f"{label} ({path})")
        elif label in wanted:
            if pkg["source"] != "registry+https://github.com/rust-lang/crates.io-index" or label in selected:
                raise ValueError(f"Unexpected dependency source for {label}")
            selected[label] = (pkg, path)
    if not selected or wanted != selected.keys():
        raise ValueError("Could not match cargo tree to package metadata")
    return selected


def notices(path):
    for file in sorted(path.rglob("*")):
        if file.is_file() and NOTICE.fullmatch(file.name):
            yield file.relative_to(path).as_posix(), file.read_text(encoding="utf-8").strip()

    # libsqlite3-sys builds the bundled SQLite amalgamation. Its own MIT license
    # covers the Rust bindings. SQLite carries a separate notice in the C header.
    if path.name.startswith("libsqlite3-sys-"):
        header = path / "sqlite3/sqlite3.h"
        text = header.read_text(encoding="utf-8").split("****", 1)[0]
        if "disclaims copyright" not in text:
            raise ValueError("Check the bundled SQLite notice")
        yield "sqlite3/sqlite3.h", text.removeprefix("/*").strip()


def render():
    crates = packages()
    lines = [
        "Wingsuit — third-party notices",
        "",
        f"Rust dependencies of the Wingsuit core for Apple silicon ({TARGET}).",
        f"The index covers {len(crates)} packages. Each [number] refers to a text below.",
        "License alternatives are shown as supplied by the package authors.",
        "",
        "Package index",
        "=============",
    ]
    texts = {}
    for label, (pkg, path) in sorted(crates.items()):
        files = dict(notices(path))
        if not pkg["license"] or not any(name.lower().startswith("license") for name in files):
            raise ValueError(f"Missing license for {label}")
        lines.extend(["", f"{label} — {pkg['license']}"])
        authors = [re.sub(r"\S+@\S+", "", a.partition("<")[0]).strip() for a in pkg["authors"]]
        if any(authors):
            lines.append("Authors: " + ", ".join(filter(None, authors)))
        lines.append(f"https://crates.io/crates/{pkg['name']}/{pkg['version']}")
        for name, text in files.items():
            if not text:
                raise ValueError(f"Empty notice for {label}: {name}")
            number = texts.setdefault(text, len(texts) + 1)
            lines.append(f"  [{number}] {name}")

    lines.extend(["", "License texts and notices", "========================="])
    for text, number in texts.items():
        lines.extend(["", f"[{number}] " + "-" * 64, "", text])
    result = "\n".join(lines)
    if any(s in result for s in (str(ROOT), str(Path.home()), "/Users/", "/home/", "/private/tmp/")):
        raise ValueError("Local path in release notices")
    return result


if __name__ == "__main__":
    print(render())
