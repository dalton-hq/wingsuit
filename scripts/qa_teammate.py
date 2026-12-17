"""The teammate suite runner. Start it with scripts/qa-teammate.sh, which finds Python.

For each task: setup, then `wingsuit do --json "<instruction>"` under the task's timeout (through
Wingsuit.app when it is running, as `wingsuit do` does by itself), then the check and the cleanup.
Results go to evals/teammate/results/<timestamp>.jsonl, one line per task as it finishes.
"""

import argparse
import json
import math
import os
import plistlib
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SUITE = ROOT / "evals" / "teammate"
DESK = SUITE / "helpers" / "desk.py"
STUB = ROOT / "scripts" / "qa-stub-wingsuit"
SKIP = 75
KINDS = ["simple", "multi", "goal"]
WORDINGS = ["plain", "casual", "indirect", "messy"]
# The most a check or cleanup step may take.
STEP_TIMEOUT_S = 60
LOCKED = "The Mac is locked. Unlock it before running live desktop tasks."


def screen_locked():
    """A locked Mac can list windows but return empty Accessibility trees."""
    if sys.platform != "darwin":
        return False
    try:
        raw = subprocess.check_output(
            ["/usr/sbin/ioreg", "-n", "Root", "-d1", "-a"],
            stderr=subprocess.DEVNULL, timeout=2,
        )
        root = plistlib.loads(raw)
    except (OSError, subprocess.SubprocessError, plistlib.InvalidFileException):
        # Keep the normal per-app availability checks on other system versions.
        return False
    if not isinstance(root, dict):
        return False
    return bool(root.get("IOConsoleLocked")) or any(
        session.get("kCGSSessionOnConsoleKey") and session.get("CGSSessionScreenIsLocked")
        for session in root.get("IOConsoleUsers", [])
    )


def median(values):
    s = sorted(values)
    mid = len(s) // 2
    return s[mid] if len(s) % 2 else (s[mid - 1] + s[mid]) / 2


def p95(values):
    s = sorted(values)
    return s[math.ceil(0.95 * len(s)) - 1]


def now_ns():
    """The one clock: CLOCK_UPTIME_RAW, as wingsuit_proto::clock::now_ns() reads it."""
    return time.clock_gettime_ns(getattr(time, "CLOCK_UPTIME_RAW", time.CLOCK_MONOTONIC))


def load_tasks(directory):
    tasks = []
    for path in sorted(Path(directory).glob("*.toml")):
        task = tomllib.loads(path.read_text())
        missing = [k for k in ("id", "instruction", "setup", "check", "cleanup", "kind",
                               "wording", "timeout_s") if k not in task]
        if missing:
            raise SystemExit(f"{path.name}: missing {', '.join(missing)}")
        if not isinstance(task["check"], str) or not any(
            line.strip() and not line.lstrip().startswith("#") for line in task["check"].splitlines()
        ):
            raise SystemExit(f"{path.name}: missing check command")
        task.setdefault("tags", [])
        tasks.append(task)
    return tasks


def select(tasks, a):
    ids = set(a.ids + a.id)
    out = []
    for t in tasks:
        labels = {t["kind"], t["wording"], t.get("category", ""), *t["tags"]}
        if ids and t["id"] not in ids:
            continue
        if a.kind and t["kind"] not in a.kind:
            continue
        if a.wording and t["wording"] not in a.wording:
            continue
        if a.tag and not labels & set(a.tag):
            continue
        out.append(t)
    unknown = ids - {t["id"] for t in tasks}
    if unknown:
        print(f"qa-teammate: no such task: {', '.join(sorted(unknown))}", file=sys.stderr)
        raise SystemExit(2)
    return out


def parse_args(argv):
    p = argparse.ArgumentParser(prog="qa-teammate.sh", description=__doc__.split("\n\n")[1])
    p.add_argument("ids", nargs="*", help="task ids")
    p.add_argument("--id", action="append", default=[])
    p.add_argument("--kind", action="append", default=[], choices=KINDS)
    p.add_argument("--wording", action="append", default=[], choices=WORDINGS)
    p.add_argument("--tag", action="append", default=[])
    p.add_argument("--list", action="store_true")
    p.add_argument("--dry-run", action="store_true")
    p.add_argument("--fake", action="store_true")
    p.add_argument("--fake-home", help="with --fake: use this HOME instead of a temporary one")
    p.add_argument("--preflight", action="store_true")
    p.add_argument("--wingsuit", default=os.environ.get("WINGSUIT_BIN"))
    p.add_argument("--tasks", default=str(SUITE))
    p.add_argument("--results", default=str(SUITE / "results"))
    a = p.parse_args(argv)
    if a.fake_home and not a.fake:
        p.error("--fake-home needs --fake")
    return a


def find_wingsuit(explicit, fake):
    if explicit:
        return explicit
    if fake:
        return str(STUB)
    for candidate in (
        shutil.which("wingsuit"),
        "/Applications/Wingsuit.app/Contents/MacOS/wingsuit",
        str(ROOT / "target" / "release" / "wingsuit"),
    ):
        if candidate and os.access(candidate, os.X_OK):
            return candidate
    raise SystemExit("qa-teammate: no wingsuit binary; pass --wingsuit PATH or run `make build`")


def prelude():
    """What every task script starts with: $T is the tests folder, `qa` the one helper."""
    return (
        "set -u\n"
        'T="$HOME/WingsuitTests"\n'
        f"qa() {{ {shlex.quote(sys.executable)} {shlex.quote(str(DESK))} \"$@\"; }}\n"
    )


def sh(script, env, timeout=STEP_TIMEOUT_S):
    """Runs one task script. Its own session, so Ctrl-C reaches the runner and not a cleanup."""
    try:
        r = subprocess.run(
            ["/bin/sh", "-c", prelude() + script], env=env, capture_output=True, text=True,
            timeout=timeout, start_new_session=True, cwd=env["HOME"],
        )
    except subprocess.TimeoutExpired:
        # Exit 1 is an assertion mismatch. A stalled helper gave us no verdict.
        return 124, f"timed out after {timeout} s"
    lines = (r.stderr or r.stdout).strip().splitlines()
    return r.returncode, lines[-1] if lines else f"exit {r.returncode}"


def kill_group(proc):
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass


def run_wingsuit(binary, task, env, grace):
    """`wingsuit do`, killed with its children if it outlives its own timeout."""
    cmd = [binary, "do", "--json", "--timeout-s", str(task["timeout_s"]), task["instruction"]]
    started = time.monotonic()
    proc = subprocess.Popen(
        cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        start_new_session=True, cwd=env["HOME"],
    )
    timed_out = False
    try:
        out, err = proc.communicate(timeout=task["timeout_s"] + grace)
    except subprocess.TimeoutExpired:
        timed_out = True
        kill_group(proc)
        out, err = proc.communicate()
    except KeyboardInterrupt:
        # Hanging up cancels the task in the app.
        kill_group(proc)
        proc.communicate()
        raise
    wall = time.monotonic() - started
    timed_out = timed_out or "gave up after" in err
    return out, err, proc.returncode, wall, timed_out


def read_output(out, instruction):
    """The step lines, and the words meant for the user: `answer` fields, the labels and reasons
    of finished lines that pressed nothing, and plain text. Never the echoed instruction, or a
    check could be satisfied by the question itself."""
    lines, answer = [], []
    for raw in out.splitlines():
        try:
            line = json.loads(raw)
        except ValueError:
            line = None
        if not isinstance(line, dict):
            if raw.strip() and raw.strip() != instruction:
                answer.append(raw.strip())
            continue
        lines.append({k: v for k, v in line.items() if k != "task"})
        if isinstance(line.get("answer"), str):
            answer.append(line["answer"])
        if line.get("outcome") in ("done", "answered") and line.get("action") in (
            None, "answer", "say",
        ):
            answer += [str(line[k]) for k in ("label", "reason") if line.get(k)]
    return lines, "\n".join(answer)


def last_words(lines, answer, err):
    """The last thing the user would have read: the answer, else the last step or error."""
    if answer:
        return answer.splitlines()[-1]
    errors = [x for x in err.strip().splitlines() if x.startswith(("wingsuit:", "Error"))]
    if errors:
        return errors[-1]
    if lines:
        x = lines[-1]
        what = " ".join(str(x[k]) for k in ("action", "label") if x.get(k)) or x.get("reason", "")
        return f"{x.get('outcome', '?')}: {what}".rstrip(": ")
    tail = err.strip().splitlines()
    return tail[-1] if tail else ""


def top_level(env):
    """The names in ~/WingsuitTests, hidden ones left out."""
    folder = Path(env["HOME"]) / "WingsuitTests"
    return {p.name for p in folder.glob("[!.]*")} if folder.is_dir() else set()


def checked_claim(record):
    """Only compare a completion report with a conclusive, independent check."""
    return (
        record["reported_success"]
        and record.get("status") in ("pass", "fail")
        and record.get("check_ok") is not None
        and "cleanup_error" not in record
        and "self-report" not in record["tags"]
    )


def run_task(task, binary, env, a):
    record = {
        "id": task["id"], "kind": task["kind"], "wording": task["wording"],
        "tags": task["tags"], "instruction": task["instruction"], "t_ns": now_ns(),
        "reported_success": False, "false_success": False,
    }
    if not a.fake and screen_locked():
        return dict(record, status="error", reason=LOCKED)
    scratch = Path(tempfile.mkdtemp(prefix="qa-task."))
    env = dict(
        env,
        QA_TASK=task["id"],
        WS_OUTPUT=str(scratch / "output"),
        WS_ANSWER=str(scratch / "answer"),
    )
    set_up = False
    there_before = top_level(env)
    try:
        for command in task["setup"]:
            code, why = sh(command, env)
            if code != 0:
                record.update(status="skip" if code == SKIP else "error", reason=why)
                return record
            # Once a step has made something, the cleanup runs even if a later step fails.
            set_up = True
        pending = Path(env["HOME"]) / "WingsuitTests" / ".state" / "qa" / f"{task['id']}.textedit-windows"
        if pending.exists():
            code, why = sh("qa text-ready", env)
            if code:
                record.update(status="error", reason=why)
                return record
        run_env = dict(env)
        if a.fake:
            run_env["QA_FAKE_SOLVE"] = prelude() + task.get("fake_solve", "")
            run_env["QA_FAKE_ANSWER"] = task.get("fake_answer", "")
            run_env["QA_FAKE_DID"] = json.dumps(task.get("fake_did", []))
        grace = float(os.environ.get("QA_KILL_GRACE_S", "20"))
        out, err, code, wall, timed_out = run_wingsuit(binary, task, run_env, grace)
        lines, answer = read_output(out, task["instruction"])
        Path(env["WS_OUTPUT"]).write_text(out)
        Path(env["WS_ANSWER"]).write_text(answer)
        record.update(
            wall_s=round(wall, 2), wingsuit_exit=code, timed_out=timed_out, outcomes=lines,
            last=last_words(lines, answer, err),
            # A preview, a partial result or an empty stream makes no completion claim.
            reported_success=(
                code == 0 and not timed_out and bool(lines)
                and all(line.get("outcome") in ("done", "answered") for line in lines)
            ),
        )
        # An app may save or redraw a moment after `do` returns.
        deadline = time.monotonic() + (0 if a.fake else task.get("check_grace_s", 5))
        while True:
            check, why = sh(task["check"], env)
            if check != 1 or time.monotonic() >= deadline:
                break
            time.sleep(0.5)
        if check not in (0, 1):
            record.update(status="skip" if check == SKIP else "error", reason=f"check unavailable. {why}")
            return record
        record["check_ok"] = check == 0
        record["status"] = "pass" if check == 0 and code == 0 and not timed_out else "fail"
        if check != 0:
            record["reason"] = why
        elif code != 0 and not timed_out:
            record["reason"] = f"check passed but Wingsuit exited with {code}. {record['last']}"
        return record
    except KeyboardInterrupt:
        record.update(status="error", reason="interrupted")
        raise Interrupted(record)
    finally:
        if set_up:
            # A second Ctrl-C must not leave the cleanup half done.
            previous = signal.signal(signal.SIGINT, signal.SIG_IGN)
            code, why = sh(task["cleanup"], env)
            signal.signal(signal.SIGINT, previous)
            if code != 0:
                record["cleanup_error"] = why
                if record.get("status") in ("pass", "skip"):
                    record.update(status="error", reason=f"cleanup failed. {why}")
            # Saved under a name the task did not claim: not ours to prove, so it stays.
            stray = sorted(top_level(env) - there_before)
            if stray:
                record["leftovers"] = stray
        # Finalize only after cleanup, including when an exception interrupted the check.
        record["false_success"] = checked_claim(record) and record["check_ok"] is False
        shutil.rmtree(scratch, ignore_errors=True)


class Interrupted(Exception):
    def __init__(self, record):
        super().__init__("interrupted")
        self.record = record


def table(title, key, order, records):
    print(f"\n{title:<12}{'pass':>10}{'rate':>7}{'median':>9}{'p95':>8}")
    for name in [*order, "total"]:
        rows = [r for r in records if name == "total" or r[key] == name]
        if not rows:
            continue
        passed = sum(r["status"] == "pass" for r in rows)
        times = [r["wall_s"] for r in rows]
        print(f"{name:<12}{f'{passed}/{len(rows)}':>10}{passed / len(rows):>7.0%}"
              f"{median(times):>8.1f}s{p95(times):>7.1f}s")


def summary(records):
    scored = [r for r in records if r["status"] in ("pass", "fail")]
    if scored:
        table("by kind", "kind", KINDS, scored)
        table("by wording", "wording", WORDINGS, scored)
    reports = sum(r["reported_success"] for r in records)
    checked = sum(checked_claim(r) for r in records)
    contradicted = [r for r in records if r["false_success"]]
    print(f"\nReported successes: {reports}")
    print(f"False successes: {len(contradicted)} of {checked} independently checked success reports")
    for r in contradicted:
        print(f"  {r['id']:<28} reported {r['last']} | check failed: {r['reason']}")
    for status, title in (("fail", "other failures"), ("skip", "skipped"), ("error", "runner errors")):
        rows = [r for r in records if r["status"] == status and not r["false_success"]]
        if rows:
            print(f"\n{title} ({len(rows)})")
            for r in rows:
                why = r.get("last") if status == "fail" else r.get("reason")
                if r.get("timed_out"):
                    why = f"timed out. {why}"
                print(f"  {r['id']:<28} {why}")
    dirty = [r for r in records if r.get("cleanup_error")]
    for r in dirty:
        print(f"\ncleanup failed for {r['id']}: {r['cleanup_error']}")
    for r in records:
        if r.get("leftovers"):
            print(f"\nleft in ~/WingsuitTests by {r['id']}: {', '.join(r['leftovers'])}")


def dry_run(tasks):
    for t in tasks:
        print(f"== {t['id']}  [{t['kind']}, {t['wording']}, timeout {t['timeout_s']} s]")
        for command in t["setup"]:
            print(f"setup:   {command.strip()}")
        print(f'run:     wingsuit do --json --timeout-s {t["timeout_s"]} "{t["instruction"]}"')
        print(f"check:   {t['check'].strip()}")
        print(f"cleanup: {t['cleanup'].strip()}\n")
    print(f"{len(tasks)} tasks. Nothing was run.")


def preflight(a):
    if screen_locked():
        print(LOCKED, file=sys.stderr)
        return 1
    binary = find_wingsuit(a.wingsuit, False)
    print(f"wingsuit:       {binary}")
    subprocess.run([binary, "--version"])
    env = dict(os.environ, QA_TASK="preflight")
    r = subprocess.run(
        [sys.executable, str(DESK), "titles", "Finder"], env=env, capture_output=True, text=True,
        timeout=60,
    )
    ok = r.returncode == 0
    print(f"accessibility:  {'ok' if ok else r.stderr.strip()}")
    if ok:
        print(f"finder windows: {len(r.stdout.splitlines())}")
    return 0 if ok else 1


def main(argv):
    a = parse_args(argv)
    if a.preflight:
        return preflight(a)
    tasks = select(load_tasks(a.tasks), a)
    if not tasks:
        print("qa-teammate: no task matches", file=sys.stderr)
        return 2
    if a.list:
        print("\n".join(t["id"] for t in tasks))
        return 0
    if a.dry_run:
        dry_run(tasks)
        return 0
    binary = find_wingsuit(a.wingsuit, a.fake)

    env = {k: v for k, v in os.environ.items() if k not in ("QA_FAKE",)}
    env.update(
        WS_EVALS=str(ROOT / "evals"),
        WS_FIXTURES=str(ROOT / "evals" / "tasks" / "fixtures"),
        PYTHONDONTWRITEBYTECODE="1",
    )
    temp_home = None
    if a.fake:
        temp_home = None if a.fake_home else tempfile.mkdtemp(prefix="qa-fake-home.")
        env.update(HOME=a.fake_home or temp_home, QA_FAKE="1")

    results = Path(a.results)
    results.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    path = results / f"{stamp}.jsonl"
    records, interrupted = [], False
    # SIGTERM stops the run the same way Ctrl-C does, cleanup included.
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    signal.signal(signal.SIGINT, signal.default_int_handler)
    with path.open("w") as out:
        for n, task in enumerate(tasks, 1):
            print(f"[{n}/{len(tasks)}] {task['id']}: {task['instruction']}", flush=True)
            try:
                record = run_task(task, binary, env, a)
            except Interrupted as e:
                record, interrupted = e.record, True
            records.append(record)
            out.write(json.dumps(record) + "\n")
            out.flush()
            took = f" {record['wall_s']:.1f}s" if "wall_s" in record else ""
            why = record.get("reason") or record.get("last") or ""
            if record["false_success"]:
                why = f"false success, reported {record['last']} | check failed: {why}"
            print(f"    {record['status']}{took}  {why}", flush=True)
            if interrupted:
                break
    summary(records)
    print(f"\nresults: {path}")
    if temp_home:
        shutil.rmtree(temp_home, ignore_errors=True)
    if interrupted:
        return 130
    return 1 if any(r["status"] in ("fail", "error") for r in records) else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
