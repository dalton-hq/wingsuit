"""Refresh docs/demo/Wingsuit-examples.zip or check it with --check."""

import argparse
from io import BytesIO
from pathlib import Path
from zipfile import ZipFile, ZipInfo


ROOT = Path(__file__).resolve().parents[1]
DEMO = ROOT / "docs" / "demo"
ZIP = DEMO / "Wingsuit-examples.zip"
FILES = ("meetup.html", "Attendee update.rtf", "inbox.html", "Launch notes.rtf", "index.html")


def instructions() -> str:
    # Keep the prompts in one place. Omit the download links inside the ZIP.
    guide = (DEMO / "README.md").read_text(encoding="utf-8")
    paragraphs = []
    for text in guide.strip().split("\n\n"):
        if ZIP.name in text:
            continue
        text = text.removeprefix("# ").removeprefix("## ").removeprefix("> ")
        paragraphs.append(text.replace("**", "").replace("`", ""))
    return "\n\n".join(paragraphs) + "\n"


def package() -> bytes:
    files = {"Start here.txt": instructions().encode("utf-8")}
    files.update((name, (DEMO / name).read_bytes()) for name in FILES)
    files["License.txt"] = (ROOT / "LICENSE").read_bytes()
    output = BytesIO()
    with ZipFile(output, "w") as archive:
        for name, data in files.items():
            # Fixed metadata and uncompressed entries make this small ZIP reproducible.
            entry = ZipInfo("Wingsuit Examples/" + name, (2026, 12, 21, 0, 0, 0))
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            archive.writestr(entry, data)
    return output.getvalue()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail if the ZIP is missing or stale")
    expected = package()
    if parser.parse_args().check:
        if not ZIP.is_file() or ZIP.read_bytes() != expected:
            raise SystemExit("Refresh the sample ZIP with python3 scripts/package-examples.py")
    else:
        ZIP.write_bytes(expected)
