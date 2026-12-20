"""Print the public benchmark index from tracked fixtures. Requires Python 3.11+."""
import json
import subprocess
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def cases():
    for suite, filename in (("audio", "specs"), ("quick", "quick"), ("commands", "commands")):
        path = Path("evals") / suite / (filename + ".jsonl")
        for line, raw in enumerate((ROOT / path).read_text(encoding="utf-8").splitlines(), 1):
            if not raw.strip():
                continue
            row = json.loads(raw)
            if suite == "audio":
                text = " ".join(segment["text"] for segment in row["segments"])
            else:
                text = row["text" if suite == "quick" else "utterance"]
            yield dict(suite=suite, id=row.get("id", f"quick-{line:03}"), text=text,
                       source=f"{path}#L{line}", tags=[])

    # Exclude untracked runs and local experiments. Never execute fixture commands.
    files = subprocess.check_output(
        ["git", "ls-files", "-z", "--", "evals/tasks", "evals/teammate"], cwd=ROOT
    ).decode().split("\0")
    for name in files:
        path = Path(name)
        if path.suffix != ".toml":
            continue
        row = tomllib.loads((ROOT / path).read_text(encoding="utf-8"))
        yield dict(suite=path.parts[1], id=row["id"], text=row["instruction"],
                   source=name, tags=row.get("tags", []))


if __name__ == "__main__":
    for case in cases():
        print(json.dumps(case, ensure_ascii=False))
