#!/usr/bin/env python3
"""Synthetic sidecar comparisons. Explicitly run with --live. No desktop or user data.

python3 scripts/bench_local_models.py --live --modes quick quick+action pick10 pick20
python3 scripts/bench_local_models.py --live --modes baseline local --model qwen3.5:9b
python3 scripts/bench_local_models.py --live --modes local vision --model qwen3.5:2b-q4_K_M
python3 scripts/bench_local_models.py --live --modes transfer --model qwen3.5:2b-q4_K_M --original-prompt
python3 -m unittest scripts.test_bench_local_models

One JSON object per variant. Each planner trial is a single decision on an independent
screen, never a full task. Transfer runs only when requested and evaluates the local
planner on a separate set of screens. Vision reads two bundled UI examples and scores exact
one-word answers. Other variants score speech kind, exact target plus action, or
the requested next move or answer. The pick variants use
the synthetic unranked Mail fixture. Models must be installed and already served.

No explicit prewarm, unloading, configuration changes, downloads or writes. The
first request can include a model load. Nearest-rank latency percentiles include
wrong answers but exclude errors. Errors count against accuracy. Two consecutive
errors end a variant early. Each output row records elapsed time including failures.
"""
import argparse
import base64
import http.client
import json
import math
import re
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

if __package__:
    from .compact_model_checks import CHECKS
else:
    from compact_model_checks import CHECKS

ROOT = Path(__file__).resolve().parents[1]
PROMPTS = ROOT / "crates/pilot/src/prompts"
MAIL = ROOT / "docs/reference/systemone-fixtures/kev-0.8b/choice-20-optlist.request.json"
KEV = "jaredpalmer/kev-0.8b"
COMPACT = "qwen3.5:2b-q4_K_M"
QUICK = [
    ("click the archive button", "command"),
    ("what time is it", "question"),
    ("open Notes for me", "command"),
    ("how many unread messages are there", "question"),
]
# Use the captured synthetic Mail fixture in its original order. The final two targets
# are outside the short list on purpose to expose truncation without a ranking step.
PICKS = [
    ("click archive", "3", "click"),
    ("reply to everyone", "7", "click"),
    ("click new message", "2", "click"),
    ("type alpha in the search field", "10", "type"),
    ("click the flag button", "9", "click"),
    ("click the message from Dana", "20", "click"),
    ("select the Drafts folder", "12", "select"),
]
PLANS = [
    ("Open Notes and create a new note", "open Notes → done",
     '<window>App: Notes — window "Notes"</window>\n<elements>\n1. button "New Folder"\n'
     '2. button "New Note"\n3. button "Delete"\n</elements>', {"do": "click", "n": 2}),
    ("Go to the invoice and tell me how much is due", "open Preview → done",
     '<window>App: Preview — window "Invoice"</window>\n<text>\nSubtotal $86.00\n'
     'Amount due $93.20\n</text>\n<elements>\n1. button "Print"\n</elements>', "93.20"),
    ("Write exactly blue sky in the body but leave it unsent", "(nothing yet)",
     '<window>App: Mail — window "Draft"</window>\n<elements>\n1. button "Send"\n'
     '2. text field "Subject"\n3. text area "Body"\n</elements>',
     {"do": "type", "n": 3, "text": "blue sky"}),
    ("Open the weekly report and find the next section below", "open Preview → done",
     '<window>App: Preview — window "Weekly report"</window>\n<text>Section 1 of 4</text>\n'
     '<elements>\n1. scroll area "Pages"\n2. button "Zoom In"\n</elements>',
     {"do": "scroll", "dir": "down"}),
    ("Open Notes and make a shopping list", "(nothing yet)",
     '<window>App: Mail — window "Inbox"</window>\n<elements>\n1. button "New Message"\n'
     '2. button "Reply"\n</elements>', {"do": "open", "app": "Notes"}),
]
VISION = [
    ("What is the label of the button on the right?", "pill-confirm-dark.png", "Stop"),
    ("Who is the recipient?", "pill-confirm-dark.png", "Dana"),
    ("Which app needs the screen?", "pill-allow-light.png", "Mail"),
    ("What is the label of the blue button?", "pill-allow-light.png", "Allow"),
]
LOCAL_MODES = {"local": PLANS, "transfer": CHECKS}
MODES = {"quick": QUICK, "quick+action": QUICK, "pick10": PICKS, "pick20": PICKS,
         "baseline": PLANS, **LOCAL_MODES, "vision": VISION}


def request(port, path, body, timeout):
    # HTTPConnection never follows a redirect or inherits a proxy.
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        conn.request("POST", path, json.dumps(body), {"Content-Type": "application/json"})
        response = conn.getresponse()
        if response.status != 200:
            raise ValueError("HTTP %s" % response.status)
        return json.loads(response.read(1_000_000))
    finally:
        conn.close()


def pick_body(task, size):
    actions = dict(click="Press or click it", type="Type text into it", scroll="Scroll it",
                   open="Open an app, file or window", select="Select or choose it",
                   drag="Drag it somewhere", shortcut="Use a keyboard shortcut")
    questions = {"action": dict(type="choice", instructions="What should be done with it?", criteria=actions)}
    if size:
        options = json.loads(MAIL.read_text())["questions"]["target"]["criteria"]
        questions["element"] = dict(type="choice", instructions="Which numbered on-screen element should be acted on?",
                                    criteria={str(n): options[str(n)] for n in range(1, size + 1)})
    return dict(state=f'User said: "{task}"\nScreen:\nApp: Mail — window "Inbox – 12 unread"',
                model=KEV, questions=questions)


def quick_body(task):
    body = pick_body(task, 0)
    body["questions"] = {
        "for_me": dict(type="noul", instructions="Is the user talking to the computer assistant (giving it a "
                       "command, dictating text, or asking it something), rather than to another person or to themselves?"),
        "kind": dict(type="choice", instructions="What kind of speech is this?",
                     criteria=dict(command="An instruction to operate the computer",
                                   dictation="Words the user wants typed exactly as said",
                                   edit="A correction to text just dictated, like 'make that a colon' or 'delete that'",
                                   question="A question for the assistant, such as how to do something",
                                   chatter="Talk not meant for the assistant")),
        "risk": dict(type="score", instructions="How bad would it be if this request were carried out by mistake?",
                     criteria=["Nothing changes", "Easily undone", "Changes something", "Hard to undo",
                               "Sends, deletes, pays or posts"]),
        "still_talking": dict(type="noul", instructions="Is the user's sentence unfinished, so more words are likely coming?"),
    }
    return body


def baseline_schema():
    """The original drive_schema in drive.rs, before the optional local format."""
    def nullable(kind):
        return {"anyOf": [kind, {"type": "null"}]}

    def obj(**props):
        return dict(type="object", properties=props, required=list(props), additionalProperties=False)

    string = {"type": "string"}
    opt = nullable(string)
    verbs = "click type key menu scroll open select wait look".split()
    action = obj(do=dict(type="string", enum=verbs), n=nullable({"type": "integer"}), text=opt, keys=opt,
                 path=nullable(dict(type="array", items=string)), app=opt,
                 dir=nullable(dict(type="string", enum=["up", "down"])))
    return obj(note=string, actions=dict(type="array", items=action), done={"type": "boolean"}, answer=opt, ask=opt)


def local_prompt(model, original_prompt):
    return "compact" if model == COMPACT and not original_prompt else "original"


def plan_body(mode, model, case, original_prompt=False):
    task, history, screen, _ = case
    local = mode in LOCAL_MODES
    prompt = (PROMPTS / ("drive-local.md" if local else "drive.md")).read_text()
    if local:
        if local_prompt(model, original_prompt) == "compact":
            prompt += "\n" + (PROMPTS / "drive-compact.md").read_text()
        schema = json.loads((PROMPTS / "drive-local.json").read_text())
        # Match drive.rs::without_spots for a turn with no screenshot.
        variants = schema["properties"]["actions"]["items"]["anyOf"]
        variants[:] = [kind for kind in variants if not {"at", "to_at"}.intersection(kind["properties"])]
    else:
        schema = baseline_schema()
    past = f"<history>\n{history}\n</history>\n"
    observation = screen + "\n"
    turn = 1 if history == "(nothing yet)" else 2
    text = f"<goal>{task}</goal>\n" + (observation + past if local else past + observation)
    text += (f"Turn {turn} of 15. If what you see shows the goal reached, or answers the question, finish now: "
             "done true, no actions. Otherwise the next actions, using only numbers and menus listed above.")
    options = dict(num_ctx=8192, num_predict=2048)
    if local:
        options["temperature"] = 0
    return dict(model=model, messages=[dict(role="system", content=prompt), dict(role="user", content=text)],
                options=options, stream=False, think=False, keep_alive="2m",
                format=json.loads(json.dumps(schema, sort_keys=True)))


def correct(plan, want):
    if plan.get("ask"):
        return False
    if isinstance(want, str):
        answer = plan.get("answer") or ""
        return (plan.get("done") is True and plan.get("actions") == []
                and re.findall(r"\d+(?:\.\d+)?", answer) == [want])
    actions = plan["actions"]
    if plan.get("done") is not False or len(actions) != 1:
        return False
    action = actions[0]
    if want["do"] == "scroll":
        if action.get("n") not in (1, None):
            return False
        # The compact prompt combines the verb and direction, as in drive.rs.
        if action["do"] in ("scroll_up", "scroll_down"):
            return action["do"] == "scroll_" + want["dir"]
    return all(action.get(key) == value for key, value in want.items())


def measure(mode, case, model, timeout, original_prompt=False):
    row = {"task": case[0], "correct": False}
    clock = getattr(time, "CLOCK_UPTIME_RAW", time.CLOCK_MONOTONIC)
    start = time.clock_gettime_ns(clock)
    try:
        if mode == "baseline" or mode in LOCAL_MODES:
            reply = request(11434, "/api/chat", plan_body(mode, model, case, original_prompt), timeout)
            for key in ("prompt_eval_count", "prompt_eval_cached_count", "eval_count", "load_duration"):
                if key in reply:
                    row[key] = reply[key]
            plan = json.loads(reply["message"]["content"].strip().rstrip(";"))
            row["correct"] = correct(plan, case[-1])
            row["answered"] = bool(plan.get("answer"))
            row["actions"] = [{key: act[key] for key in ("do", "n", "dir") if key in act}
                              for act in plan["actions"]]
        elif mode == "vision":
            question, filename, expected = case
            png = (ROOT / "docs/media" / filename).read_bytes()
            message = dict(role="user", content=question + " Answer with one word.",
                           images=[base64.b64encode(png).decode("ascii")])
            body = dict(model=model, messages=[message], stream=False, think=False,
                        options=dict(temperature=0, num_ctx=8192, num_predict=32))
            reply = request(11434, "/api/chat", body, timeout)
            row["correct"] = reply["message"]["content"].strip().casefold() == expected.casefold()
        elif mode.startswith("pick"):
            msg = pick_body(case[0], int(mode[4:]))
            row["target_offered"] = case[1] in msg["questions"]["element"]["criteria"]
            ans = request(8080, "/v1/systemone", msg, timeout)["answers"]
            row["element"], row["action"] = ans["element"]["choice"], ans["action"]["choice"]
            row["correct"] = (row["element"], row["action"]) == case[1:]
        else:
            with ThreadPoolExecutor(2) as pool:
                quick = pool.submit(request, 8080, "/v1/systemone", quick_body(case[0]), timeout)
                if mode == "quick+action":
                    request(8080, "/v1/systemone", pick_body(case[0], 0), timeout)
                row["kind"] = quick.result()["answers"]["kind"]["choice"]
                row["correct"] = row["kind"] == case[1]
    except (ValueError, TypeError, KeyError, IndexError, AttributeError, OSError, http.client.HTTPException) as exc:
        row.update(error=type(exc).__name__, correct=False)
    row["ms"] = round((time.clock_gettime_ns(clock) - start) / 1_000_000, 1)
    return row


def summary(rows):
    def percentile(sample, p):
        times = sorted(r["ms"] for r in sample if "error" not in r)
        return times[math.ceil(len(times) * p) - 1] if times else None

    return dict(trials=len(rows), accuracy=sum(r["correct"] for r in rows) / len(rows),
                errors=sum("error" in r for r in rows), first_ms=rows[0]["ms"],
                p50_ms=percentile(rows, .50), p95_ms=percentile(rows, .95),
                after_first_p50_ms=percentile(rows[1:], .50))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--live", required=True, action="store_true", help="Call the loopback-only model servers")
    parser.add_argument("--model", default="qwen3.5:9b",
                        choices=["qwen3.5:9b", "qwen3.5:4b", COMPACT])
    parser.add_argument("--modes", nargs="+", choices=MODES, default=[m for m in MODES if m != "transfer"])
    parser.add_argument("--original-prompt", action="store_true",
                        help="Skip extra 2B instructions for local and transfer comparisons")
    args = parser.parse_args(argv)
    for mode in args.modes:
        ollama = mode in ("baseline", "vision") or mode in LOCAL_MODES
        model = args.model if ollama else KEV
        rows = []
        for i, case in enumerate(MODES[mode]):
            timeout = (45 if i == 0 else 20) if ollama else 9
            rows.append(measure(mode, case, model, timeout, original_prompt=args.original_prompt))
            if len(rows) >= 2 and all("error" in r for r in rows[-2:]):
                break
        report = dict(mode=mode, model=model, scheduled=len(MODES[mode]), **summary(rows), rows=rows)
        if mode in LOCAL_MODES:
            report["prompt"] = local_prompt(model, args.original_prompt)
        print(json.dumps(report), flush=True)


if __name__ == "__main__":
    main()
