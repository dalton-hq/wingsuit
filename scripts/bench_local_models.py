#!/usr/bin/env python3
"""Synthetic sidecar comparisons. Explicitly run with --live. No desktop or user data.

python3 scripts/bench_local_models.py --live --modes quick quick+action pick10 pick20
python3 scripts/bench_local_models.py --live --modes baseline local --model qwen3.5:9b
python3 scripts/bench_local_models.py --live --modes local vision --model qwen3.5:2b-q4_K_M
python3 scripts/bench_local_models.py --live --modes typing_validation --model qwen3.5:2b-q4_K_M
python3 scripts/bench_local_models.py --live --modes switches switch_validation --model qwen3.5:2b-q4_K_M --previous-2b
python3 scripts/bench_local_models.py --live --modes local transfer holdout validation switches --model qwen3.5:4b
python3 scripts/bench_local_models.py --live --modes local routing_checks --model qwen3.5:4b --no-fast-4b
python3 scripts/bench_local_models.py --live --modes typing_validation field_checks --model qwen3.5:4b --previous-4b
python3 scripts/bench_local_models.py --live --modes switches --model qwen3.5:4b --previous-app-check
python3 scripts/bench_local_models.py --live --modes holdout --model qwen3.5:4b --prompt-only
python3 scripts/bench_local_models.py --live --modes holdout --model qwen3.5:4b --original-prompt
python3 -m unittest scripts.test_bench_local_models

One JSON object per variant. Each planner trial is a single decision on an independent
screen, never a full task. Times and token counts include any initial decision
about the app, a blank field or a question and any second call on the screen.
The additional sets from transfer through routing_checks are opt-in. They evaluate
the local planner on separate screens. Strict scoring requires exactly one correct action
or an answer without actions. A secondary score also allows one wait or look after a
correct action. Vision reads two bundled UI examples and scores exact
one-word answers. Other variants score speech kind, exact target plus action, or
the requested next move or answer. The pick variants use
the synthetic unranked Mail fixture. Models must be installed and already served.

No explicit prewarm, unloading, configuration changes, downloads or writes. The
first request can include a model load. Nearest-rank latency percentiles include
wrong answers but exclude errors. Two consecutive errors end a variant early.
Both scores count errors and unattempted trials against accuracy. Each output row
records elapsed time including failures.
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
    from .planner_holdout import CHECKS as HOLDOUT
    from .planner_validation import CHECKS as VALIDATION
    from .planner_switches import CHECKS as SWITCHES
    from .planner_switches_validation import CHECKS as SWITCH_VALIDATION
    from .planner_typing_validation import CHECKS as TYPING_VALIDATION
    from .planner_field_checks import CHECKS as FIELD_CHECKS
    from .planner_routing_checks import CHECKS as ROUTING_CHECKS
else:
    from compact_model_checks import CHECKS
    from planner_holdout import CHECKS as HOLDOUT
    from planner_validation import CHECKS as VALIDATION
    from planner_switches import CHECKS as SWITCHES
    from planner_switches_validation import CHECKS as SWITCH_VALIDATION
    from planner_typing_validation import CHECKS as TYPING_VALIDATION
    from planner_field_checks import CHECKS as FIELD_CHECKS
    from planner_routing_checks import CHECKS as ROUTING_CHECKS

ROOT = Path(__file__).resolve().parents[1]
PROMPTS = ROOT / "crates/pilot/src/prompts"
MAIL = ROOT / "docs/reference/systemone-fixtures/kev-0.8b/choice-20-optlist.request.json"
KEV = "jaredpalmer/kev-0.8b"
COMPACT = "qwen3.5:2b-q4_K_M"
SMALL = "qwen3.5:4b"
OLLAMA_PORT = 11434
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
LOCAL_MODES = {"local": PLANS, "transfer": CHECKS, "holdout": HOLDOUT, "validation": VALIDATION,
               "switches": SWITCHES, "switch_validation": SWITCH_VALIDATION,
               "typing_validation": TYPING_VALIDATION, "field_checks": FIELD_CHECKS,
               "routing_checks": ROUTING_CHECKS}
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
    return "compact" if model in (COMPACT, SMALL) and not original_prompt else "original"


def local_schema(model, original_prompt, prompt_only, previous_2b=False):
    schema = json.loads((PROMPTS / "drive-local.json").read_text())
    # Match drive.rs::without_spots for a turn with no screenshot.
    actions = schema["properties"]["actions"]
    variants = actions["items"]["anyOf"]
    variants[:] = [kind for kind in variants if not {"at", "to_at"}.intersection(kind["properties"])]
    if model in (COMPACT, SMALL) and not (original_prompt or prompt_only or previous_2b):
        actions["maxItems"] = 1
    return schema


def ground_controls(schema, screen):
    """Mirror compact::ground_controls for a synthetic native window."""
    menus = screen.partition("<menus>")[2].partition("</menus>")[0]
    paths = [re.sub(r" \[[^\]]+\]$", "", line).split(" > ") for line in menus.splitlines() if " > " in line]
    elements = screen.partition("<elements>")[2].partition("</elements>")[0]
    areas = [int(n) for n in re.findall(r"^(\d+)\. (?:scroll(?: area)?|(?:text )?area|list|table|outline) ", elements, re.M)]
    variants = schema["properties"]["actions"]["items"]["anyOf"]
    for kind in variants:
        if paths and "path" in kind["properties"]:
            kind["properties"]["path"]["enum"] = paths
    directions = ["scroll_up", "scroll_down", "scroll_left", "scroll_right"]
    for index, kind in enumerate(variants):
        props = kind["properties"]
        if "n" in props and "scroll_up" in props["do"]["enum"]:
            props["do"]["enum"] = [v for v in props["do"]["enum"] if v not in directions]
            if areas:
                scroll = dict(kind, properties={"do": {"type": "string", "enum": directions},
                                                "n": {"type": "integer", "enum": areas}})
                variants.insert(index + 1, scroll)
            break


def plan_body(mode, model, case, original_prompt=False, prompt_only=False, no_app_reminder=False,
              previous_app_check=False, previous_4b=False, previous_2b=False):
    task, history, screen, _ = case
    local = mode in LOCAL_MODES
    prompt = (PROMPTS / ("drive-local.md" if local else "drive.md")).read_text()
    if local:
        if local_prompt(model, original_prompt) == "compact":
            prompt += "\n" + (PROMPTS / "drive-compact.md").read_text()
        schema = local_schema(model, original_prompt, prompt_only, previous_2b)
        if model == COMPACT and not (original_prompt or previous_2b):
            ground_controls(schema, screen)
    else:
        schema = baseline_schema()
    past = f"<history>\n{history}\n</history>\n"
    observation = screen + "\n"
    turn = 1 if history == "(nothing yet)" else 2
    text = f"<goal>{task}</goal>\n" + (observation + past if local else past + observation)
    text += (f"Turn {turn} of 15. If what you see shows the goal reached, or answers the question, finish now: "
             "done true, no actions. Otherwise the next actions, using only numbers and menus listed above.")
    if (local and model == SMALL and not (original_prompt or prompt_only or no_app_reminder)
            and len(task.encode()) <= 512 and (not previous_app_check or "<fields>" not in screen)):
        if not previous_app_check:
            schema["properties"]["action_app"] = {"type": "string"}
            schema["required"].insert(0, "action_app")
        filename = "drive-app-check.md" if previous_app_check else "drive-action-app.md"
        reminder = (PROMPTS / filename).read_text().strip()
        earlier, _, latest = task.rpartition("\nThey added: ")
        if previous_app_check:
            latest = task
        elif not previous_4b and ('"' in earlier or '“' in earlier):
            reminder += " " + (PROMPTS / "drive-4b-update.md").read_text().strip()
        elif not previous_4b and not earlier and named_menu(task, screen):
            reminder += " " + (PROMPTS / "drive-4b-menu.md").read_text().strip()
        text += f"\n{reminder}\n<goal>{latest}</goal>"
    options = dict(num_ctx=8192, num_predict=2048)
    if local:
        options["temperature"] = 0
    return dict(model=model, messages=[dict(role="system", content=prompt), dict(role="user", content=text)],
                options=options, stream=False, think=False, keep_alive="2m",
                format=json.loads(json.dumps(schema, sort_keys=True)))


def named_menu(task, screen):
    if re.search(r'["“”]', task):
        return False
    menus = screen.partition("<menus>")[2].partition("</menus>")[0]
    return any(re.search(r"(?<!\w)" + re.escape(line.partition(" > ")[0].lower()) + r"(?!\w)", task.lower())
               for line in menus.splitlines() if " > " in line)


def native_fields(screen):
    elements = screen.partition("<elements>")[2].partition("</elements>")[0]
    return re.findall(r'^(\d+)\. (?:(?:text )?(?:field|area)|search(?: field)?) "([^"]+)"([^\n]*)$', elements, re.M)


def literal_field(task, screen):
    """Synthetic fixtures use unvalued native fields for known blanks.
    A field with a separate <fields> value or an inline value is occupied.
    """
    quoted = re.fullmatch(r'([^"“”]*)(?:"([^"“”]+)"|“([^"“”]+)”)([^"“”]*)', task)
    if not quoted or "\nThey added: " in task:
        return None
    left, plain, curly, right = quoted.groups()
    value = plain or curly
    if len(value.encode()) > 96 or not value.strip() or not value.isprintable():
        return None
    left, right = re.split(r'[.!?;\n]', left)[-1], re.split(r'[.!?;\n]', right)[0]
    separate = screen.partition("<fields>")[2].partition("</fields>")[0]
    options = []
    for n, label, suffix in native_fields(screen):
        name = r"(?<!\w)" + re.escape(label.lower()) + r"(?!\w)"
        if any(re.search(name, part.lower()) for part in (left, right)):
            if "=" in suffix or re.search(rf'^{n}\. ', separate, re.M) or "(hidden)" in label:
                return None
            options.append((int(n), label, value))
    return options[0] if len(options) == 1 else None


def follows_other_entry(history, screen, field):
    """The fixtures keep field numbers stable. The driver re-finds the prior field by selector."""
    prior = re.fullmatch(r'type (\d+) "([^"\n]+)" → done', history)
    if not prior or not field:
        return False
    n, value = prior.groups()
    if int(n) == field[0] or not value.strip() or field[2] in value:
        return False
    return any(number == n and suffix in (f' = "{value}"', f' = "{value}" · focused')
               for number, _, suffix in native_fields(screen))


def mentions_other_field(task, screen, field):
    prefix = re.split(r'["“]', task, 1)[0].lower()
    return any(label != field[1] and re.search(r"(?<!\w)" + re.escape(label.lower()) + r"(?!\w)", prefix)
               for _, label, _ in native_fields(screen))


def switch_check(latest, earlier):
    """Separate a short update or a question with trailing instructions from tempting controls."""
    return not re.search(r'["“”]', earlier + latest) and (
        bool(earlier) or ("?" in latest and not latest.rstrip().endswith("?")))


def launch_choice(schema=None, model=SMALL):
    if schema is None:
        schema = json.loads((PROMPTS / "drive-2b-app.json").read_text())
    switch = next(v for v in schema["anyOf"] if v["properties"]["intent"]["enum"] == ["switch_app"])
    props = switch["properties"]
    if model == SMALL:
        switch["properties"] = dict(intent=props["intent"], action_app={"type": "string"}, actions=props["actions"])
        switch["required"].insert(1, "action_app")
    else:
        props["actions"]["items"]["properties"]["front"] = {"const": False}
    return switch


def app_probe_body(current, latest, earlier="", field=None, model=COMPACT, fast_4b=False, follow_up=False):
    # Preserve schema key order. Choose intent, then the app on 4B, then actions.
    if field:
        stem = "drive-4b-field" if model == SMALL else "drive-2b-field"
        if fast_4b:
            stem = "drive-4b-entry"
    elif model == SMALL and switch_check(latest, earlier):
        stem = "drive-4b-switch-update" if earlier else "drive-4b-switch"
    else:
        stem = "drive-4b-question" if model == SMALL else "drive-2b-app"
    system = (PROMPTS / (stem + ".md")).read_text().strip()
    if field:
        schema_file = "drive-2b-field.json"
    else:
        schema_file = "drive-4b-question.json" if stem == "drive-4b-question" else "drive-2b-app.json"
    schema = json.loads((PROMPTS / schema_file).read_text())
    text = f"Current app: {current}\nUser request: {latest}"
    if field:
        n, label, value = field
        write = schema["anyOf"][0]
        props = write["properties"]
        props["actions"]["items"]["properties"]["text"]["enum"] = [value]
        if fast_4b:
            fields = props["actions"]["items"]["properties"]
            write["properties"] = dict(intent=props["intent"], action_app={"type": "string"},
                                       n=fields["n"], text=fields["text"])
            write["required"] = list(write["properties"])
        elif model == SMALL:
            write["properties"] = dict(intent=props["intent"], action_app={"type": "string"}, actions=props["actions"])
            write["required"].insert(1, "action_app")
        text = f'Current app: {current}\nBlank field:\n{n}. "{label}"\nUser request: {latest}'
    elif follow_up:
        switch = launch_choice()
        switch["properties"]["purpose"] = {"type": "string"}
        switch["required"].append("purpose")
        schema = {"anyOf": [schema, switch]}
        system = (PROMPTS / "drive-4b-request.md").read_text().strip()
    elif stem != "drive-4b-question":
        switch = launch_choice(schema, model)
        if earlier:
            if model == SMALL:
                text = f"Original: {earlier}\nUpdate: {latest}"
            else:
                system += "\n\n" + (PROMPTS / "drive-2b-update.md").read_text().strip()
                text = f"Current app: {current}\nOriginal user request: {earlier}\nLatest user update: {latest}"
            switch["properties"]["source"] = {"type": "string", "enum": ["original", "latest"]}
            switch["required"].append("source")
    return dict(model=model, messages=[dict(role="system", content=system), dict(role="user", content=text)],
                options=dict(num_ctx=8192, num_predict=128, temperature=0), stream=False, think=False,
                keep_alive="2m", format=schema)


def relevant_line(task, line):
    question = task.partition("?")[0].lower()
    return any(re.search(r"(?<!\w)" + re.escape(word) + r"(?!\w)", question)
               for word in re.findall(r"[^\W_]{4,}", line.lower()))


def first_offer(task, screen, update=False):
    """Offer at most one native target, without putting other controls in the prompt."""
    if update and "?" in task:
        return None
    evidence = screen.partition("<text>")[2].partition("</text>")[0].strip()
    if ("?" in task and len(evidence.encode()) <= 1024
            and any(re.search("[0-9]", line) and relevant_line(task, line) for line in evidence.splitlines())
            and "(hidden)" not in evidence and not re.search(r"[\[\]]", evidence)):
        return "read", evidence, None
    if not update and re.search(r"[.!?\n]", task.rstrip(".!?")):
        return None

    def mentions(words, label):
        return bool(label) and re.search(r"(?<!\w)" + re.escape(label.lower()) + r"(?!\w)", words.lower())

    clause = task if update else re.split(r'[.,!?;:\n]', task, 1)[0]
    elements = screen.partition("<elements>")[2].partition("</elements>")[0]
    menus = screen.partition("<menus>")[2].partition("</menus>")[0]
    if named_menu(task, screen):
        choices = []
        for line in menus.splitlines():
            path = re.sub(r" \[[^\]]+\]$", "", line).split(" > ")
            name = path[-1].rstrip("…")
            if len(path) > 1 and mentions(task, path[0]) and mentions(task, name):
                choices.append(("command", name, dict(do="menu", path=path)))
    else:
        choices = [("button", label, dict(do="click", n=int(n)))
                   for n, label in re.findall(r'^(\d+)\. button "([^"]+)"', elements, re.M)
                   if mentions(task, label)]
    if (len(choices) == 1 and mentions(clause, choices[0][1]) and "(hidden)" not in choices[0][1]
            and "?" not in task):
        # Conservative fixture filter. The driver checks the actual shortcut
        # and rule floor as well as visibility, secure fields and redaction.
        label = re.sub(r"[\W_]+", " ", choices[0][1].lower())
        if re.search(r"\b(send|reply all|forward|delete|remove|trash|bin|erase|pay|buy|purchase|order|checkout|"
                     r"post|publish|tweet|submit|transfer|unsubscribe|sign out|log out|discard|overwrite|replace all|"
                     r"don t save|decline|quit|leave|block|restart|shut down|turn off|disable|revert|reset|close)\b",
                     label) or (choices[0][0] == "command" and " [" in menus):
            return "app", None, None
        return choices[0]
    if update and not choices and not named_menu(task, screen):
        return None
    if not choices and not named_menu(task, screen) and "?" not in task and len(
            re.findall(r'^\d+\. scroll(?: area)? ', elements, re.M)) == 1:
        return "scroll", None, None
    return "app", None, None


def control_schema(formats, kind, name, check_app=False):
    control = formats["control"]
    props = control["properties"]
    props["button"]["enum"].append(name)
    fields = {"intent": props["intent"]}
    if check_app:
        fields["action_app"] = {"type": "string"}
    fields.update({kind: props["button"], "risk": props["risk"]})
    control.update(properties=fields, required=list(fields))
    return control


def first_probe(body, current, task, offer, field=None):
    kind, name, _ = offer
    formats = json.loads((PROMPTS / "drive-2b-first.json").read_text())
    if body["model"] == SMALL and kind != "read":
        if field:
            button = control_schema(formats, kind, name, check_app=True)
            body["format"]["anyOf"].extend([button, launch_choice()])
            body["messages"][0]["content"] = (PROMPTS / "drive-4b-quoted.md").read_text().strip()
            n, label, _ = field
            body["messages"][1]["content"] = (f'Current app: {current}\nBlank field:\n{n}. "{label}"\n'
                                               f'Button: "{name}"\nUser request: {task}')
            return
        if kind in ("button", "command"):
            body["format"]["anyOf"][0] = control_schema(formats, kind, name, check_app=True)
        body["messages"][0]["content"] = (PROMPTS / "drive-4b-control.md").read_text().strip()
        body["messages"][1]["content"] = f"Current app: {current}\n" + body["messages"][1]["content"]
        return
    stem = "read" if kind == "read" else "first"
    instructions = ""
    if kind in ("button", "command"):
        instructions = (PROMPTS / "drive-2b-press.md").read_text().strip() + " "
    prompt = (PROMPTS / f"drive-2b-{stem}.md").read_text().strip()
    body["messages"][0]["content"] = prompt.replace("{{control}}", instructions)
    body["format"] = formats["app"]
    variants = body["format"]["anyOf"]
    if kind == "read":
        body["format"] = formats["read"]
        body["messages"][1]["content"] = f"Current app: {current}\n<text>\n{name}\n</text>\nUser request: {task}"
    elif kind in ("button", "command"):
        variants[0] = control_schema(formats, kind, name)
    elif kind == "scroll":
        body["format"] = {"anyOf": [formats["scroll"], variants[1]]}
        body["messages"][0]["content"] = (PROMPTS / "drive-2b-scroll.md").read_text().strip()


def first_result(content, offer, task, current=None):
    """Return a grounded plan or a classification for the usual fallback."""
    kind, name, action = offer
    try:
        choice = json.loads(content.strip().rstrip(";"))
    except (ValueError, AttributeError):
        return None, content
    if not isinstance(choice, dict):
        return None, content
    intent = choice.get("intent")
    if kind == "read":
        value = choice.get("answer")
        if (isinstance(value, str) and choice == dict(intent="answer", answer=value)
                and re.fullmatch(r"[0-9]+(?:\.[0-9]+)?", value)
                and any(token.rstrip(",.") == value for line in name.splitlines() if relevant_line(task, line)
                        for token in re.split(r"[^\w.,+−:/-]+", line))):
            return dict(actions=[], answer=value, done=True), None
        return None, json.dumps(dict(intent="explain" if choice == dict(intent="explain") else "other"))
    if current is not None and (intent != "use_controls" or kind == "app"):
        # Keep the complete 4B launch proposal for the normal source and app checks.
        return None, json.dumps(dict(intent=intent)) if intent == "use_controls" else content
    if choice.keys() == {"intent", "app"} and intent == "switch_app":
        action = dict(app=choice["app"], do="open", front=False)
        return None, json.dumps(dict(intent=intent, actions=[action]))
    if kind in ("button", "command") and intent == "use_controls":
        plan = dict(actions=[action], done=False)
        if current is not None:
            app = choice.pop("action_app", None)
            if not isinstance(app, str) or not app.strip() or app.strip().lower() != current.lower():
                return None, json.dumps(dict(intent=intent))
            plan["action_app"] = app
        if choice == {"intent": intent, kind: name, "risk": "none"}:
            return plan, None
        return None, json.dumps(dict(intent=intent))
    if kind == "scroll" and intent in ("scroll_up", "scroll_down") and choice.keys() == {"intent"}:
        return dict(actions=[dict(do=intent)], done=False), None
    return None, content if choice.keys() == {"intent"} else "{}"


def app_probe_result(content, current, latest, earlier="", field=None, model=COMPACT, fast_4b=False,
                     follow_up=False, quoted_button=False):
    """Return one verified open or write, or guidance for the full planner."""
    try:
        choice = json.loads(content.strip().rstrip(";"))
    except (ValueError, AttributeError):
        return None, None
    if not isinstance(choice, dict):
        return None, None
    if choice.keys() == {"intent"}:
        intent = choice["intent"]
        if quoted_button and intent == "use_controls":
            return None, intent
        if (model == COMPACT or fast_4b) and field and intent == "prerequisite":
            return None, "prerequisite"
        if fast_4b and field and intent in ("create", "replace"):
            return None, "existing"
        if model == SMALL and intent != "explain" and (field or not switch_check(latest, earlier)):
            return None, None
        return None, intent if intent in ("use_controls", "type_text", "explain") else None
    quoted_switch = quoted_button and choice.get("intent") == "switch_app"
    if quoted_switch:
        actions = choice.get("actions")
        if (not isinstance(actions, list) or not actions or not isinstance(actions[0], dict)
                or actions[0].get("app") != field[2]):
            return None, "use_controls"
    if field and not quoted_switch:
        n, _, value = field
        action = {"do": "type", "n": n, "text": value}
        expected = {"intent": "type_text", "actions": [action]}
        if model == SMALL:
            app = choice.get("action_app")
            if not isinstance(app, str) or not app.strip() or app.strip().lower() != current.lower():
                return None, None
            expected["action_app"] = app
            if fast_4b:
                if choice == dict(intent="type_text", action_app=app, n=n, text=value) and type(choice["n"]) is int:
                    return dict(expected, done=False), None
                return None, "type_text" if choice.get("intent") == "type_text" else None
        if choice == expected and type(choice["actions"][0]["n"]) is int:
            return dict(choice, done=False), None
        return None, "type_text" if choice.get("intent") == "type_text" else None
    if model == SMALL and not (switch_check(latest, earlier) or follow_up or quoted_button):
        return None, None
    updated_switch = bool(earlier) and choice.get("intent") == "switch_app"
    expected = {"intent", "actions", "source"} if updated_switch else {"intent", "actions"}
    if model == SMALL:
        expected.add("action_app")
    if follow_up:
        expected.add("purpose")
    if choice.keys() != expected or (updated_switch and choice["source"] not in ("original", "latest")):
        return None, None
    intent, actions = choice["intent"], choice["actions"]
    if intent != "switch_app" or not isinstance(actions, list) or len(actions) != 1:
        return None, None
    action = actions[0]
    if (not isinstance(action, dict) or action.keys() != {"do", "app", "front"}
            or action["do"] != "open" or action["front"] is not False or not isinstance(action["app"], str)):
        return None, None
    target = action["app"].strip().lower()
    name = r"(?<!\w)" + re.escape(target) + r"(?!\w)"
    source = earlier if choice.get("source") == "original" else latest
    if follow_up:
        purpose = choice["purpose"]
        source = latest.rstrip().removesuffix("?").rstrip()
        if not isinstance(purpose, str) or len(purpose.split()) < 2 or not source.endswith(purpose):
            return None, None
        source = source.removesuffix(purpose)
        if not re.fullmatch(r"(can|could|will|would) you (open|launch|start|bring up|pull up|switch to) "
                            + re.escape(target) + r" (and|to) ", source.lstrip().lower()):
            return None, None
    if not target or not re.search(name, source.lower()):
        return None, None
    if model == SMALL:
        app = choice["action_app"]
        if not isinstance(app, str) or app.strip().lower() != target:
            return None, None
    if target == current.lower():
        return None, "already_here"
    return dict(choice, done=False), None


def two_b_hint(content, task, screen, field, offer=None):
    """Extra guidance for a one-key classification. Never authorize an action here."""
    try:
        choice = json.loads(content.strip().rstrip(";"))
    except (ValueError, AttributeError):
        return None
    if not isinstance(choice, dict):
        return None
    if ("\nThey added: " in task and choice.get("intent") == "switch_app"
            and choice.get("source") in ("original", "latest")):
        return "revised"
    if choice.keys() != {"intent"}:
        return None
    intent = choice["intent"]
    if field and intent == "other":
        return None
    quotes = len(re.findall(r'["“”]', task))
    if "\nThey added: " in task:
        return "correction" if intent == "type_text" and quotes else None
    if intent == "use_controls":
        return None if named_menu(task, screen) else "controls"
    if intent in ("other", "type_text") and "?" in task:
        return None if quotes else "controls"
    if intent == "type_text" and (quotes > 2 or "\n" in task):
        return "lines"
    if intent == "type_text" or (intent == "other" and quotes):
        return "edit"
    if intent == "other" and offer and offer[0] in ("command", "button"):
        return "permission"
    return "action" if intent in ("other", "elsewhere") else None


def planner_content(row, port, body, timeout):
    row["calls"] = row.get("calls", 0) + 1
    reply = request(port, "/api/chat", body, timeout)
    for key in ("prompt_eval_count", "prompt_eval_cached_count", "eval_count", "load_duration"):
        if key in reply:
            row[key] = row.get(key, 0) + reply[key]
    return "" if reply.get("done_reason") == "length" else reply["message"]["content"]


def failure_reason(plan, want, current_app=None):
    """None for an exact hit. Report only the mismatch category on a miss."""
    if plan.get("ask"):
        return "asked"
    actions = plan["actions"]
    # Mirror the runtime guard. A conflict needs a second decision, so it
    # cannot count as a correct first decision even if the number matched.
    if current_app:
        app = (plan.get("action_app") or "").strip().lower()
        for action in actions:
            if action.get("do") in ("go", "file"):
                continue
            if action.get("do") == "open":
                target = (action.get("app") or "").strip().lower()
                if app and (target in (app, app + ".app") or target.startswith((app + " — ", app + " - "))):
                    continue
                return "wrong_app"
            if not app or app != current_app.lower():
                return "wrong_app"
    if isinstance(want, str):
        if actions != []:
            return "unexpected_actions"
        if plan.get("done") is not True:
            return "not_done"
        answer = plan.get("answer") or ""
        return None if re.findall(r"\d+(?:\.\d+)?", answer) == [want] else "wrong_answer"
    if plan.get("done") is not False:
        return "premature_done"
    if len(actions) != 1:
        return "extra_actions" if actions else "missing_action"
    action = actions[0]
    if want["do"] == "scroll":
        allowed = (want["n"],) if "n" in want else (1, None)
        if action.get("n") not in allowed:
            return "wrong_target"
        # The compact prompt combines the verb and direction, as in drive.rs.
        if action["do"] in ("scroll_up", "scroll_down", "scroll_left", "scroll_right"):
            return None if action["do"] == "scroll_" + want["dir"] else "wrong_direction"
    if action.get("do") != want["do"]:
        return "wrong_action"
    for key, value in want.items():
        if action.get(key) != value:
            return {"text": "wrong_text", "dir": "wrong_direction"}.get(key, "wrong_target")
    return None


def correct(plan, want):
    return failure_reason(plan, want) is None


def action_summary(action):
    # Do not copy arbitrary strings from the model, even for malformed actions.
    verbs = ("click", "double_click", "right_click", "mouse_click", "drag", "type", "set", "select",
             "caret_before", "caret_after", "key", "menu", "open", "go", "leave", "file", "wait",
             "look", "scroll", "scroll_up", "scroll_down", "scroll_left", "scroll_right")
    result = {}
    if action.get("do") in verbs:
        result["do"] = action["do"]
    if type(action.get("n")) is int:
        result["n"] = action["n"]
    if action.get("dir") in ("up", "down"):
        result["dir"] = action["dir"]
    return result


def step_or_answer(schema):
    """Mirror the 4B driver's first direct request, including grammar order."""
    props = schema["properties"]
    fields = dict(action_app=props["action_app"], actions=dict(props["actions"], minItems=1), risky=props["risky"])
    props["actions"] = {"const": []}
    step = dict(type="object", properties=fields, required=list(fields), additionalProperties=False)
    return {"anyOf": [step, schema]}


def measure(mode, case, model, timeout, original_prompt=False, ollama_port=OLLAMA_PORT,
            prompt_only=False, no_app_reminder=False, previous_app_check=False, previous_2b=False, previous_4b=False,
            no_fast_2b=False, no_fast_4b=False, previous_fast_4b=False):
    row = {"task": case[0], "correct": False}
    clock = getattr(time, "CLOCK_UPTIME_RAW", time.CLOCK_MONOTONIC)
    start = time.clock_gettime_ns(clock)
    try:
        if mode == "baseline" or mode in LOCAL_MODES:
            body = plan_body(mode, model, case, original_prompt, prompt_only, no_app_reminder,
                             previous_app_check, previous_4b, previous_2b)
            task, history, screen, want = case
            current = screen.partition("<window>App: ")[2].partition(" — ")[0]
            plan = guidance = hint = None
            eligible = mode in LOCAL_MODES and not original_prompt and len(task.encode()) <= 512
            probe_2b = eligible and model == COMPACT and not previous_2b
            check_app = "action_app" in body["format"]["properties"]
            probe_4b = eligible and model == SMALL and not previous_4b and not previous_app_check and check_app
            fast_4b = probe_4b and not no_fast_4b
            field = literal_field(task, screen) if probe_2b or probe_4b else None
            if fast_4b and task.rstrip().endswith("?"):
                field = None
            initial = history == "(nothing yet)" or re.fullmatch(r"click .+ → done", history)
            after_entry = follows_other_entry(history, screen, field)
            question = probe_4b and initial and task.rstrip().endswith("?") and "\nThey added: " not in task
            earlier, _, latest = task.rpartition("\nThey added: ")
            check_switch = (probe_4b and "\nThey added: " not in earlier and switch_check(latest, earlier)
                            and (bool(earlier) or history == "(nothing yet)"))
            if after_entry and probe_4b:
                typed = (PROMPTS / "drive-4b-typed.md").read_text().strip()
                body["messages"][1]["content"] = body["messages"][1]["content"].replace(
                    f"<history>\n{history}\n", f"<history>\n{history} {typed}\n", 1)
            if field and (probe_2b or initial or after_entry) and mentions_other_field(task, screen, field):
                body["messages"][1]["content"] += "\n" + (PROMPTS / "drive-4b-fields.md").read_text().strip()
                if probe_2b and after_entry:
                    body["messages"][1]["content"] += " " + (PROMPTS / "drive-2b-next-field.md").read_text().strip()
            elif probe_2b or check_switch or question or (field and (initial or after_entry)):
                earlier = earlier.rsplit("\nThey added: ", 1)[-1]
                direct = fast_4b and not previous_fast_4b
                follow_up = direct and question and history == "(nothing yet)" and not re.search(r'["“”]', task)
                probe = app_probe_body(current, latest, earlier, field, model, fast_4b, follow_up)
                offer = None
                if (probe_2b and not no_fast_2b and not field
                        and "\nThey added: " not in task and not re.search(r'["“”]', task)):
                    offer = first_offer(task, screen)
                elif direct and field:
                    target = first_offer(task, screen)
                    question_text = task.partition("?")[0]
                    if target and ((target[0] == "button" and target[1] == field[2])
                                   or (target[0] == "read" and history == "(nothing yet)"
                                       and question_text.lstrip().lower().startswith("without ")
                                       and not re.search(r"[.!;\n]", question_text)
                                       and len(re.findall(r'["“”]', question_text)) == 2)):
                        offer = target
                elif fast_4b and not field and not re.search(r'["“”]', task):
                    if earlier:
                        offer = first_offer(latest, screen, update=True)
                    elif history == "(nothing yet)":
                        target = first_offer(task, screen)
                        if target and target[0] == "read":
                            offer = target
                if offer:
                    first_probe(probe, current, task, offer, field)
                if check_switch:
                    row["switch_check"] = True
                content = planner_content(row, ollama_port, probe, timeout)
                quoted_button = bool(field and offer and offer[0] == "button")
                if quoted_button and not re.search(r"(?<!\w)" + re.escape(field[1]) + r"(?!\w)",
                                                   re.split(r'[.,!?;:\n]', task, 1)[0], re.I):
                    # A field in a later clause doesn't identify a value for the quoted button.
                    content = '{"intent":"explain"}'
                elif offer:
                    plan, content = first_result(content, offer, task, current if fast_4b else None)
                if plan is None and field and offer and offer[0] == "read":
                    guidance = "explain"
                elif plan is None:
                    plan, guidance = app_probe_result(content, current, latest, earlier, field, model, fast_4b,
                                                      follow_up, quoted_button)
                if guidance == "prerequisite":
                    hint, guidance = "prerequisite", "explain"
                elif guidance == "existing":
                    hint, guidance = "existing", None
                elif probe_2b and plan is None and guidance != "already_here":
                    hint = two_b_hint(content, task, screen, field, offer)
                if guidance == "explain" and not hint:
                    hint = "explain"
                if guidance and (not hint or hint in ("edit", "lines", "correction")):
                    reminder = (PROMPTS / "drive-2b-here.md").read_text().strip()
                    body["messages"][1]["content"] += f"\n{reminder}\n<goal>{latest}</goal>"
                if hint:
                    preset = "4b" if model == SMALL and hint != "prerequisite" else "2b"
                    reminder = (PROMPTS / f"drive-{preset}-{hint}.md").read_text().strip()
                    if hint == "edit" and not guidance:
                        reminder += " Finish only when the change is visible."
                    words = task if hint == "correction" else latest
                    body["messages"][1]["content"] += f"\n{reminder}\n<goal>{words}</goal>"
                if guidance == "explain":
                    body["format"]["properties"].update(actions={"const": []}, answer={"type": "string"},
                                                         ask={"type": "null"}, done={"const": True})
                elif guidance:
                    variants = body["format"]["properties"]["actions"]["items"]["anyOf"]
                    variants[:] = [kind for kind in variants if "open" not in kind["properties"]["do"]["enum"]]
            if plan is None:
                short = fast_4b and not row.get("calls")
                if short:
                    body["format"] = step_or_answer(body["format"])
                content = planner_content(row, ollama_port, body, timeout)
                plan = json.loads(content.strip().rstrip(";"))
                if (short and plan.keys() == {"action_app", "actions", "risky"}
                        and isinstance(plan["risky"], list) and len(plan["actions"]) == 1):
                    plan["done"] = False
            failure = failure_reason(plan, want, current if check_app else None)
            if guidance == "explain" and plan["actions"]:
                failure = "unexpected_actions"
            elif hint == "existing" and any(
                    field[0] in (act.get("n"), act.get("to")) or act.get("do") in ("type", "set", "key")
                    for act in plan["actions"]):
                failure = "wrong_target"
            elif guidance and any(act.get("do") == "open" for act in plan["actions"]):
                failure = "wrong_app"
            row["answered"] = bool(plan.get("answer"))
            actions = plan["actions"]
            row["actions"] = [action_summary(act) for act in actions]
            row["correct"] = failure is None
            if failure:
                row["failure"] = failure
            if (failure == "extra_actions" and len(actions) == 2
                    and actions[1] in ({"do": "wait"}, {"do": "look"})
                    and correct(dict(plan, actions=actions[:1]), want)):
                row["followup"] = actions[1]["do"]
        elif mode == "vision":
            question, filename, expected = case
            png = (ROOT / "docs/media" / filename).read_bytes()
            message = dict(role="user", content=question + " Answer with one word.",
                           images=[base64.b64encode(png).decode("ascii")])
            body = dict(model=model, messages=[message], stream=False, think=False,
                        options=dict(temperature=0, num_ctx=8192, num_predict=32))
            reply = request(ollama_port, "/api/chat", body, timeout)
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


def summary(rows, scheduled=None):
    def percentile(sample, p):
        times = sorted(r["ms"] for r in sample if "error" not in r)
        return times[math.ceil(len(times) * p) - 1] if times else None

    total = len(rows) if scheduled is None else scheduled
    return dict(trials=len(rows), complete=len(rows) == total, accuracy=sum(r["correct"] for r in rows) / total,
                errors=sum("error" in r for r in rows), first_ms=rows[0]["ms"],
                p50_ms=percentile(rows, .50), p95_ms=percentile(rows, .95),
                after_first_p50_ms=percentile(rows[1:], .50))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--live", required=True, action="store_true", help="Call the loopback-only model servers")
    parser.add_argument("--model", default="qwen3.5:9b",
                        choices=["qwen3.5:9b", SMALL, COMPACT])
    parser.add_argument("--modes", nargs="+", choices=MODES,
                        default=[m for m in MODES if m not in LOCAL_MODES or m == "local"])
    parser.add_argument("--ollama-port", type=int, default=OLLAMA_PORT,
                        help="Ollama port on 127.0.0.1 (default 11434)")
    variants = parser.add_mutually_exclusive_group()
    variants.add_argument("--original-prompt", action="store_true",
                          help="Restore the original instructions and action limit on all local planning sets")
    variants.add_argument("--prompt-only", action="store_true",
                          help="Use revised 4B instructions with the original action limit")
    variants.add_argument("--no-app-reminder", action="store_true",
                          help="Use the single-action 4B planner without its app reminder")
    variants.add_argument("--previous-app-check", action="store_true",
                          help="Use the previous 4B reminder without asking for the target app first")
    variants.add_argument("--previous-2b", action="store_true",
                          help="Use the previous 2B planner without its initial app decision")
    variants.add_argument("--no-fast-2b", action="store_true",
                          help="Keep the 2B app and field checks from c27e6d5a without the shorter first decisions")
    variants.add_argument("--previous-4b", action="store_true",
                          help="Use the app-first 4B planner without the blank-field shortcut")
    variants.add_argument("--no-fast-4b", action="store_true",
                          help="Keep the 4B planner from ca57d008 without the shorter first decisions")
    variants.add_argument("--previous-fast-4b", action="store_true",
                          help="Use the 4B checks from a07006e1 for questions and quoted text")
    args = parser.parse_args(argv)
    if not 1 <= args.ollama_port <= 65535:
        parser.error("--ollama-port must be between 1 and 65535")
    if (args.prompt_only or args.no_app_reminder or args.previous_app_check or args.previous_4b
            or args.no_fast_4b or args.previous_fast_4b) and args.model != SMALL:
        parser.error("The 4B controls require --model " + SMALL)
    if args.previous_2b and args.model != COMPACT:
        parser.error("--previous-2b requires --model " + COMPACT)
    if args.no_fast_2b and args.model != COMPACT:
        parser.error("--no-fast-2b requires --model " + COMPACT)
    for mode in args.modes:
        ollama = mode in ("baseline", "vision") or mode in LOCAL_MODES
        model = args.model if ollama else KEV
        rows = []
        for i, case in enumerate(MODES[mode]):
            timeout = (45 if i == 0 else 20) if ollama else 9
            rows.append(measure(mode, case, model, timeout, original_prompt=args.original_prompt,
                                ollama_port=args.ollama_port, prompt_only=args.prompt_only,
                                no_app_reminder=args.no_app_reminder, previous_app_check=args.previous_app_check,
                                previous_2b=args.previous_2b, previous_4b=args.previous_4b,
                                no_fast_2b=args.no_fast_2b, no_fast_4b=args.no_fast_4b,
                                previous_fast_4b=args.previous_fast_4b))
            if len(rows) >= 2 and all("error" in r for r in rows[-2:]):
                break
        scheduled = len(MODES[mode])
        report = dict(mode=mode, model=model, scheduled=scheduled, **summary(rows, scheduled), rows=rows)
        if mode == "baseline" or mode in LOCAL_MODES:
            report["accuracy_with_followup"] = sum(r["correct"] or "followup" in r for r in rows) / scheduled
            report["model_calls"] = sum(row.get("calls", 0) for row in rows)
            report["correct_in_one_call"] = sum(row["correct"] and row.get("calls") == 1 for row in rows)
            report["total_ms"] = round(sum(row["ms"] for row in rows), 1)
        if mode in LOCAL_MODES:
            report["prompt"] = local_prompt(model, args.original_prompt)
            schema = local_schema(model, args.original_prompt, args.prompt_only, args.previous_2b)
            report["max_actions"] = schema["properties"]["actions"]["maxItems"]
            report["app_reminder"] = model == SMALL and report["max_actions"] == 1 and not args.no_app_reminder
            report["app_first"] = report["app_reminder"] and not args.previous_app_check
            report["app_probe"] = model == COMPACT and not (args.original_prompt or args.previous_2b)
            report["fast_2b"] = report["app_probe"] and not args.no_fast_2b
            report["fast_4b"] = report["app_first"] and not args.previous_4b and not args.no_fast_4b
            report["direct_requests_4b"] = report["fast_4b"] and not args.previous_fast_4b
            report["switch_checks_4b"] = sum(bool(row.get("switch_check")) for row in rows)
            report["field_probe"] = report["app_probe"] or (report["app_first"] and not args.previous_4b)
            typing = [isinstance(case[-1], dict) and case[-1]["do"] == "type" for case in MODES[mode]]
            entries = [row for row, requested in zip(rows, typing) if requested]
            report["text_entry"] = {
                "requested": sum(typing),
                "correct": sum(row["correct"] for row in entries),
                "single_call": sum(row.get("calls") == 1 for row in entries),
                "p50_ms": summary(entries)["p50_ms"] if entries else None,
            }
            # Count a false switch even when it follows another action. A wrong
            # control in the right app is a miss, but not a false switch.
            switches = [isinstance(case[-1], dict) and case[-1]["do"] == "open" for case in MODES[mode]]
            report["app_switches"] = {
                "requested": sum(switches),
                "correct": sum(row["correct"] for row, switch in zip(rows, switches) if switch),
                "unexpected": sum(any(a.get("do") == "open" for a in row.get("actions", []))
                                  for row, switch in zip(rows, switches) if not switch),
            }
        print(json.dumps(report), flush=True)


if __name__ == "__main__":
    main()
