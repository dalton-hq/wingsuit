"""Hermetic coverage for the synthetic sidecar benchmark. No network or desktop."""

import json
import unittest
from unittest.mock import patch

if __package__:
    from . import bench_local_models as bench
else:
    import bench_local_models as bench


class BenchTests(unittest.TestCase):
    def test_compare_2b_call_counts_with_the_original_app_check(self):
        task = ("Click Back.", "(nothing yet)",
                '<window>App: Viewer — window "Trip"</window>\n<elements>\n1. button "Back"\n</elements>',
                dict(do="click", n=1))
        for args, expected in [([], 1), (["--no-fast-2b"], 2)]:
            replies = [dict(intent="use_controls", button="Back", risk="none")] if not args else [
                dict(intent="use_controls"), dict(actions=[task[-1]], done=False)]
            with patch.dict(bench.MODES, local=[task]), patch.object(bench, "request", side_effect=[
                    {"message": {"content": json.dumps(x)}} for x in replies]), patch("builtins.print") as report:
                bench.main(["--live", "--modes", "local", "--model", bench.COMPACT, *args])
            result = json.loads(report.call_args.args[0])
            self.assertEqual(result["accuracy"], 1)
            self.assertEqual(result["model_calls"], expected)
            self.assertEqual(result["correct_in_one_call"], int(expected == 1))
            self.assertEqual(result["total_ms"], result["rows"][0]["ms"])
            self.assertTrue(result["app_probe"])
            self.assertEqual(result["fast_2b"], not args)
        with patch.object(bench, "request") as send, patch("sys.stderr"):
            for flags in [[], ["--model", bench.COMPACT, "--previous-2b"]]:
                with self.assertRaises(SystemExit):
                    bench.main(["--live", "--no-fast-2b", *flags])
            send.assert_not_called()

    def test_2b_first_step_can_use_a_verified_short_reply(self):
        screen = ('<window>App: Viewer — window "Trip"</window>\n'
                  '<elements>\n1. button "Next Photo"\n2. scroll area "Album"\n</elements>\n'
                  '<text>Free space 17.5 GB</text>\n<menus>\nView > Zoom > Actual Size\n</menus>')
        for task, choice, expected in [
            ("Open Calendar.", dict(intent="switch_app", app="Calendar"),
             dict(do="open", app="Calendar", front=False)),
            ("Click next photo.", dict(intent="use_controls", button="Next Photo", risk="none"),
             dict(do="click", n=1)),
            ("Choose Actual Size from View.", dict(intent="use_controls", command="Actual Size", risk="none"),
             dict(do="menu", path=["View", "Zoom", "Actual Size"])),
            ("Scroll down.", dict(intent="scroll_down"), dict(do="scroll", dir="down")),
            ("How much space is free in GB?", dict(intent="answer", answer="17.5"), "17.5"),
        ]:
            case = (task, "(nothing yet)", screen, expected)
            with self.subTest(task=task), patch.object(bench, "request", return_value={
                    "message": {"content": json.dumps(choice)}}) as send:
                row = bench.measure("local", case, bench.COMPACT, 1)
                self.assertTrue(row["correct"], row)
                self.assertEqual(row["calls"], 1)
                if choice["intent"] != "answer":
                    self.assertNotIn("Free space", send.call_args.args[2]["messages"][1]["content"])

    def test_2b_short_reply_cannot_guess_or_add_actions(self):
        screen = ('<window>App: Viewer — window "Trip"</window>\n'
                  '<elements>\n1. button "Next"\n2. button "Next"\n3. button "Back"\n</elements>\n'
                  '<text>Free space 17.5 GB</text>')
        for task, choice in [
            ("Open Calendar.", dict(intent="switch_app", app="Mail")),
            ("Open Calendar.", dict(intent="switch_app", app="Calendar", front=True)),
            ("Click Next.", dict(intent="use_controls", button="Next", risk="none")),
            ("Click Back.", dict(intent="use_controls", button="Back", risk="none", actions=[])),
            ("Click Back.", dict(intent="use_controls", button="Next", risk="none")),
            ("Scroll down.", dict(intent="use_controls", scroll="down")),
            ("How much space is free?", dict(intent="answer", answer="17")),
            ("How much space is free?", dict(intent="answer", answer="5")),
            ("How much space is free?", dict(intent="answer", answer="17.5", actions=[])),
            ("How much space is free?", dict(intent="switch_app", app="space")),
        ]:
            replies = [choice, {"actions": [], "done": True, "answer": "17.5"}]
            with self.subTest(choice=choice), patch.object(bench, "request", side_effect=[
                    {"message": {"content": json.dumps(x)}} for x in replies]):
                row = bench.measure("local", (task, "(nothing yet)", screen, "17.5"), bench.COMPACT, 1)
                self.assertTrue(row["correct"], row)
                self.assertEqual(row["calls"], 2)

    def test_2b_keeps_multi_sentence_actions_and_incidental_numbers_on_the_app_check(self):
        screen = ('<window>App: Viewer — window "Trip"</window>\n'
                  '<elements>\n1. button "Delete"\n2. scroll area "Album"\n</elements>\n'
                  '<text>Storage 34 GB</text>')
        self.assertIsNone(bench.first_offer("Open Clock. Leave the timer alone.", screen))
        self.assertEqual(bench.first_offer("Could you launch Calendar?", screen)[0], "app")
        self.assertEqual(bench.first_offer("Storage in GB?", screen.replace("34", "[2]"))[0], "app")
        self.assertEqual(bench.first_offer("Click Delete.", screen)[0], "app")
        for request, choice in [
            ("Do not scroll.", dict(intent="other", scroll="down")),
            ("Scroll up.", dict(intent="scroll_up", actions=[])),
            ("Click Delete.", dict(intent="use_controls", button="Delete", risk="none")),
            ("Storage in GB?", dict(intent="answer", answer="56")),
        ]:
            with self.subTest(request=request):
                case = (request, "(nothing yet)", screen.replace("34 GB", "34 GB\nBattery 56%"), "34")
                replies = [choice, {"actions": [], "done": True, "answer": "34"}]
                with patch.object(bench, "request", side_effect=[
                        {"message": {"content": json.dumps(x)}} for x in replies]):
                    row = bench.measure("local", case, bench.COMPACT, 1)
                self.assertTrue(row["correct"], row)
                self.assertEqual(row["calls"], 2)

    def test_2b_unconfirmed_button_keeps_the_approval_condition(self):
        case = ("Only after approval click Next Photo.", "(nothing yet)",
                '<window>App: Viewer — window "Trip"</window>\n<elements>\n1. button "Next Photo"\n</elements>',
                dict(do="click", n=1))
        replies = [{"intent": "other"}, {"actions": [], "ask": "Approved?", "done": False}]
        with patch.object(bench, "request", side_effect=[
                {"message": {"content": json.dumps(x)}} for x in replies]) as send:
            row = bench.measure("local", case, bench.COMPACT, 1)
        self.assertEqual(row["actions"], [])
        final = send.call_args.args[2]["messages"][1]["content"]
        self.assertIn("Waiting for approval", final)
        self.assertTrue(final.endswith(f"<goal>{case[0]}</goal>"))

    def test_local_scroll_uses_the_same_direction_and_target_as_the_pilot(self):
        for verb, target, expected in [("scroll_down", {}, True), ("scroll_down", {"n": 1}, True),
                                       ("scroll_up", {}, False), ("scroll_down", {"n": 2}, False)]:
            plan = {"actions": [{"do": verb, **target}], "done": False}
            self.assertEqual(bench.correct(plan, bench.PLANS[3][-1]), expected)

    def test_vision_reads_only_the_fixture_and_scores_the_label(self):
        model = "qwen3.5:2b-q4_K_M"
        for answer, expected in [(" Stop\n", True), ("Allow", False), ("Stop or Allow", False)]:
            with patch.object(bench, "request", return_value={"message": {"content": answer}}) as send:
                row = bench.measure("vision", bench.VISION[0], model, 1)
            self.assertEqual(row["correct"], expected)
            port, path, body, _ = send.call_args.args
            self.assertEqual((port, path, body["model"]), (11434, "/api/chat", model))
            self.assertTrue(body["messages"][0]["images"][0].startswith("iVBOR"))
            self.assertNotIn("images", row)

    def test_planner_accepts_the_compact_tag_and_keeps_the_default(self):
        compact = "qwen3.5:2b-q4_K_M"
        reply = {"message": {"content": '{"done":true,"actions":[]}'}}
        for args, expected in [([], "qwen3.5:9b"), (["--model", compact], compact)]:
            with self.subTest(model=expected), patch.object(bench, "request", return_value=reply) as send:
                with patch("builtins.print") as report:
                    bench.main(["--live", "--modes", "local", *args])
                calls = 2 if expected == compact else 1
                self.assertEqual([c.args[2]["model"] for c in send.call_args_list],
                                 [expected] * (len(bench.PLANS) * calls))
                run = json.loads(report.call_args.args[0])
                self.assertEqual(run["model"], expected)
                self.assertEqual(run["app_probe"], expected == compact)

    def test_extra_planning_cases_are_independent_opt_in_sets(self):
        self.assertEqual(len(bench.MODES["field_checks"]), 12)
        self.assertEqual(len(bench.MODES["typing_validation"]), 16)
        self.assertEqual(len(bench.MODES["transfer"]), 12)
        self.assertEqual(len(bench.MODES["holdout"]), 36)
        self.assertEqual(len(bench.MODES["validation"]), 18)
        for mode, count in [("switches", 24), ("switch_validation", 16)]:
            self.assertEqual(len(bench.MODES[mode]), count)
            self.assertEqual(sum(isinstance(c[-1], dict) and c[-1]["do"] == "open"
                                 for c in bench.MODES[mode]), count // 2)
        tasks = [case[0] for cases in bench.LOCAL_MODES.values() for case in cases]
        self.assertEqual(len(set(tasks)), len(tasks))
        with patch.object(bench, "measure", return_value={"correct": True, "ms": 1}), patch("builtins.print") as report:
            bench.main(["--live"])
        self.assertEqual([json.loads(c.args[0])["mode"] for c in report.call_args_list],
                         ["quick", "quick+action", "pick10", "pick20", "baseline", "local", "vision"])

    def test_ab_runs_select_the_runtime_prompt_and_action_limit(self):
        base = (bench.PROMPTS / "drive-local.md").read_text()
        tuned = base + "\n" + (bench.PROMPTS / "drive-compact.md").read_text()
        reply = {"message": {"content": '{"done":true,"actions":[]}'}}
        for model in ("qwen3.5:2b-q4_K_M", "qwen3.5:4b"):
            variants = [(["--previous-2b"] if model == bench.COMPACT else ["--previous-4b"], "compact", tuned,
                         1 if model == bench.SMALL else 12),
                        (["--original-prompt"], "original", base, 12)]
            if model == "qwen3.5:4b":
                variants.append((["--prompt-only"], "compact", tuned, 12))
                variants.append((["--no-app-reminder"], "compact", tuned, 1))
                variants.append((["--previous-app-check"], "compact", tuned, 1))
            for args, label, prompt, limit in variants:
                with patch.object(bench, "request", return_value=reply) as send, patch("builtins.print") as report:
                    bench.main(["--live", "--modes", "local", "transfer", "holdout", "validation", "--model", model, *args])
                runs = [json.loads(c.args[0]) for c in report.call_args_list]
                self.assertEqual([(r["mode"], r["prompt"], r["trials"]) for r in runs],
                                 [("local", label, 5), ("transfer", label, 12), ("holdout", label, 36),
                                  ("validation", label, 18)])
                self.assertTrue(all(r["max_actions"] == limit and r["complete"] for r in runs))
                previous = "--previous-app-check" in args
                reminder = limit == 1 and "--no-app-reminder" not in args
                self.assertTrue(all(r["app_reminder"] == reminder for r in runs))
                for call in send.call_args_list:
                    port, path, body, _ = call.args
                    self.assertEqual((port, path, body["model"]), (11434, "/api/chat", model))
                    self.assertEqual(body["messages"][0]["content"], prompt)
                    self.assertEqual(body["options"]["temperature"], 0)
                    self.assertEqual(body["format"]["properties"]["actions"]["maxItems"], limit)
                    message = body["messages"][1]
                    first_goal = message["content"].split("\n", 1)[0]
                    shown = reminder and (not previous or "<fields>" not in message["content"])
                    schema = body["format"]
                    if shown and not previous:
                        self.assertEqual(next(iter(schema["properties"])), "action_app")
                        self.assertEqual(schema["required"].pop(0), "action_app")
                        self.assertEqual(schema["properties"].pop("action_app"), {"type": "string"})
                    else:
                        self.assertNotIn("action_app", schema["properties"])
                    self.assertEqual(message["content"].endswith(first_goal), shown)
                    if shown:
                        filename = "drive-app-check.md" if previous else "drive-action-app.md"
                        hint = (bench.PROMPTS / filename).read_text().strip()
                        message["content"] = message["content"].removesuffix(f"\n{hint}\n{first_goal}")
                    body["messages"][0]["content"] = base
                    body["format"]["properties"]["actions"]["maxItems"] = 12
                if args in (["--previous-2b"], ["--previous-4b"]):
                    candidate = send.call_args_list
                else:
                    self.assertEqual(send.call_args_list, candidate)
            baseline = bench.plan_body("baseline", model, bench.PLANS[0])
            self.assertEqual(baseline["messages"][0]["content"], (bench.PROMPTS / "drive.md").read_text())
            self.assertNotIn("maxItems", baseline["format"]["properties"]["actions"])
        for model in ("qwen3.5:9b", "qwen3.5:4b-custom", "qwen3.5:2b"):
            body = bench.plan_body("transfer", model, bench.PLANS[0])
            self.assertEqual(body["messages"][0]["content"], base)
            self.assertEqual(body["format"]["properties"]["actions"]["maxItems"], 12)

    def test_2b_switch_is_a_single_call_on_the_latest_request_without_controls(self):
        case = ("Open Clock.\nThey added: Bring up Voice Memos.", *bench.PLANS[4][1:3],
                {"do": "open", "app": "Voice Memos"})
        choice = {"intent": "switch_app", "actions": [dict(case[-1], front=False)], "source": "latest"}
        with patch.object(bench, "request", return_value={"message": {"content": json.dumps(choice)}}) as send:
            row = bench.measure("local", case, bench.COMPACT, 1, ollama_port=17890)
        self.assertTrue(row["correct"])
        self.assertEqual(row["calls"], 1)
        send.assert_called_once()
        port, path, body, timeout = send.call_args.args
        self.assertEqual((port, path, timeout), (17890, "/api/chat", 1))
        self.assertEqual(body["options"], {"num_ctx": 8192, "num_predict": 128, "temperature": 0})
        self.assertTrue(body["messages"][0]["content"].startswith((bench.PROMPTS / "drive-2b-app.md").read_text().strip()))
        self.assertEqual(body["messages"][1]["content"],
                         "Current app: Mail\nOriginal user request: Open Clock.\nLatest user update: Bring up Voice Memos.")
        self.assertIn("source", body["format"]["anyOf"][1]["required"])

    def test_2b_original_destination_needs_confirmation_after_an_update(self):
        case = ("Open Notes.\nThey added: Leave the note unchanged.", *bench.PLANS[4][1:])
        for source, accepted in [("latest", False), ("original", True)]:
            choice = {"intent": "switch_app", "actions": [dict(case[-1], front=False)], "source": source}
            with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(choice)}},
                                                            {"message": {"content": '{"actions":[],"done":true}'}}]):
                row = bench.measure("local", case, bench.COMPACT, 1)
            self.assertEqual(row["correct"], accepted)

    def test_2b_honors_the_named_source_and_limits_each_text_step(self):
        wrong = '{"intent":"switch_app","source":"original","actions":[{"do":"open","app":"Notes","front":false}]}'
        self.assertEqual(bench.app_probe_result(wrong, "Mail", "Open Notes.", "Wait."), (None, None))
        body = bench.plan_body("local", bench.COMPACT, bench.PLANS[0])
        self.assertEqual(body["format"]["properties"]["actions"]["maxItems"], 1)
        self.assertNotIn("action_app", body["format"]["properties"])

    def test_2b_offers_only_visible_scroll_targets_and_complete_menu_paths(self):
        screen = ('<window>App: Reader — window "Document"</window>\n<elements>\n1. button "Back"\n'
                  '2. scroll area "Document"\n3. button "Next"\n4. scroll "Contents"\n</elements>\n'
                  '<menus>\nView > Zoom > Reset\nFile > Print… [cmd+p]\n</menus>')
        case = ("Scroll down.", "(nothing yet)", screen, {"do": "scroll", "n": 4, "dir": "down"})
        for model, previous, expected in [(bench.COMPACT, False, True), (bench.COMPACT, True, False),
                                           (bench.SMALL, False, False)]:
            body = bench.plan_body("local", model, case, previous_2b=previous)
            variants = body["format"]["properties"]["actions"]["items"]["anyOf"]
            props = [v["properties"] for v in variants]
            numbered = [p["n"].get("enum") for p in props if "n" in p and "scroll_up" in p["do"]["enum"]]
            self.assertEqual(numbered, [[2, 4]] if expected else [None])
            paths = next(p["path"] for p in props if "path" in p)
            self.assertEqual(paths.get("enum"), [["View", "Zoom", "Reset"], ["File", "Print…"]] if expected else None)
        self.assertTrue(bench.correct({"actions": [{"do": "scroll_down", "n": 4}], "done": False}, case[-1]))
        self.assertFalse(bench.correct({"actions": [{"do": "scroll_down", "n": 1}], "done": False}, case[-1]))

    def test_2b_fallback_guidance_preserves_corrections_and_separates_control_requests(self):
        cases = [
            ("type_text", 'Enter "April" in Title.\nThey added: Put it in Subject instead.', "final destination"),
            ("type_text", 'Enter "first" then "last" on the next line.', "between lines"),
            ("type_text", "Enter the number.", "blank field"),
            ("other", 'Replace the label with "New".', "Finish only when the change is visible."),
            ("use_controls", "Choose the next track.", "click its number"),
            ("other", "What is the balance?", "including decimals"),
            ("other", "Bring up the other app.", "Copy a requested app name"),
        ]
        for intent, task, expected in cases:
            replies = [{"intent": intent}, {"actions": [], "done": True}]
            with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(x)}} for x in replies]) as send:
                bench.measure("local", (task, *bench.PLANS[0][1:]), bench.COMPACT, 1)
            prompt = send.call_args.args[2]["messages"][1]["content"]
            self.assertIn(expected, prompt)
            self.assertTrue(prompt.endswith(f"<goal>{task}</goal>"))
            schema = send.call_args_list[0].args[2]["format"]
            switch = schema["anyOf"][1]["properties"]
            if '"' in task:
                self.assertEqual(switch["actions"]["items"]["properties"]["front"], {"const": False})
            else:
                self.assertEqual(set(switch), {"intent", "app"})

    def test_2b_reconsiders_the_latest_words_when_the_switch_source_is_wrong(self):
        case = ("Check the time.\nThey added: Open Notes instead.", *bench.PLANS[4][1:])
        choice = {"intent": "switch_app", "source": "original", "actions": [dict(case[-1], front=False)]}
        replies = [choice, {"actions": [case[-1]], "done": False}]
        with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(x)}} for x in replies]) as send:
            row = bench.measure("local", case, bench.COMPACT, 1)
        self.assertEqual(row["calls"], 2)
        self.assertTrue(row["correct"])
        self.assertTrue(send.call_args.args[2]["messages"][1]["content"].endswith("<goal>Open Notes instead.</goal>"))

    def test_compact_field_approval_does_not_permit_a_click_or_write(self):
        case = ('After approval, type "Red" in Color.', "(nothing yet)",
                '<window>App: Lab — window "Lot"</window>\n<elements>\n1. text field "Color"\n</elements>',
                {"do": "type", "n": 1, "text": "Red"})
        replies = [{"intent": "prerequisite"}, {"action_app": "Lab", "actions": [case[-1]], "done": False}]
        for model in (bench.SMALL, bench.COMPACT):
            with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(x)}} for x in replies]) as send:
                row = bench.measure("local", case, model, 1)
            self.assertEqual(row.get("failure"), "unexpected_actions")
            self.assertEqual(send.call_args.args[2]["format"]["properties"]["actions"], {"const": []})

    def test_2b_exact_form_entry_uses_one_call_and_rejects_changes(self):
        case = ('Put "Green" in the color field.', "(nothing yet)",
                '<window>App: Lab — window "Lot"</window>\n<elements>\n'
                '1. text field "Name" = "Keep"\n2. text field "Color"\n3. button "Save"\n</elements>',
                {"do": "type", "n": 2, "text": "Green"})
        action = case[-1]
        for candidate in [action, dict(action, n=1), dict(action, text="green"), dict(action, do="set"),
                          dict(action, front=True), dict(action, n=True)]:
            responses = [{"intent": "type_text", "actions": [candidate]}, {"actions": [], "done": True}]
            with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(r)}} for r in responses]) as send:
                row = bench.measure("local", case, bench.COMPACT, 1)
            self.assertEqual(row["correct"], candidate == action)
            self.assertEqual(row["calls"], 1 if candidate == action else 2)
            sent = send.call_args_list[0].args[2]["messages"][1]["content"]
            self.assertIn('2. "Color"', sent)
            self.assertNotIn("Keep", sent)
            self.assertNotIn("Save", sent)
            if candidate != action:
                variants = send.call_args.args[2]["format"]["properties"]["actions"]["items"]["anyOf"]
                self.assertFalse(any("open" in v["properties"]["do"]["enum"] for v in variants))

    def test_compare_4b_first_calls_with_the_previous_planner(self):
        screen = ('<window>App: Viewer — window "Trip"</window>\n'
                  '<elements>\n1. button "Back"\n</elements>\n<text>Free space 17.5 GB</text>')
        cases = [
            ("Click Back.", "(nothing yet)", screen, dict(do="click", n=1)),
            ("Open Notes.\nThey added: Wait, stay here. Click Back.", "(nothing yet)", screen, dict(do="click", n=1)),
            ("How much free space? Only the number.", "(nothing yet)", screen, "17.5"),
        ]
        action = dict(action_app="Viewer", actions=[cases[0][-1]], risky=[])
        for args in [[], ["--no-fast-4b"]]:
            full = dict(action, done=False)
            replies = [full, dict(intent="use_controls"), full, dict(intent="other"),
                       dict(actions=[], answer="17.5", done=True)] if args else [
                action, dict(intent="use_controls", action_app="Viewer", button="Back", risk="none"),
                dict(intent="answer", answer="17.5")]
            with patch.dict(bench.MODES, local=cases), patch.object(bench, "request", side_effect=[
                    {"message": {"content": json.dumps(x)}} for x in replies]) as send, patch("builtins.print") as report:
                bench.main(["--live", "--modes", "local", "--model", bench.SMALL, *args])
            result = json.loads(report.call_args.args[0])
            self.assertEqual(result["accuracy"], 1)
            self.assertEqual(result["fast_4b"], not args)
            self.assertEqual(result["model_calls"], 5 if args else 3)
            self.assertEqual(result["correct_in_one_call"], 1 if args else 3)
            schema = send.call_args_list[0].args[2]["format"]
            if args:
                self.assertEqual(schema["required"][0], "action_app")
            else:
                act, finish = schema["anyOf"]
                self.assertEqual(act["required"], ["action_app", "actions", "risky"])
                self.assertEqual(act["properties"]["actions"]["minItems"], 1)
                self.assertEqual(finish["properties"]["actions"], {"const": []})
                self.assertIn("ask", finish["properties"])
        with patch.object(bench, "request") as send, patch("sys.stderr"):
            for flags in [[], ["--model", bench.SMALL, "--previous-4b"]]:
                with self.assertRaises(SystemExit):
                    bench.main(["--live", "--no-fast-4b", *flags])
            send.assert_not_called()

    def test_4b_update_requires_an_exact_control_and_app(self):
        screen = ('<window>App: Viewer — window "Trip"</window>\n<menus>\nView > Actual Size\n</menus>')
        case = ("Open Notes.\nThey added: Stay here. Choose Actual Size from View.", "(nothing yet)", screen,
                dict(do="menu", path=["View", "Actual Size"]))
        choice = dict(intent="use_controls", action_app="Viewer", command="Actual Size", risk="none")
        for proposal in [choice, dict(choice, risk="other"), dict(choice, actions=[]),
                         dict(choice, command=""), dict(choice, action_app="Other")]:
            with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(x)}} for x in [
                    proposal, dict(action_app="Viewer", actions=[case[-1]], done=False)]]) as send:
                result = bench.measure("local", case, bench.SMALL, 1)
            self.assertTrue(result["correct"])
            self.assertEqual(result["calls"], 1 if proposal == choice else 2)
            if proposal != choice:
                actions = send.call_args.args[2]["format"]["properties"]["actions"]
                self.assertFalse(any("open" in x["properties"]["do"]["enum"] for x in actions["items"]["anyOf"]))

    def test_4b_checks_permission_even_when_the_updated_control_is_ambiguous(self):
        screen = ('<window>App: Viewer — window "Trip"</window>\n<elements>\n'
                  '1. button "Back"\n2. button "Next"\n</elements>')
        case = ("Open Calendar.\nThey added: Use Back after the next scan finishes.", "(nothing yet)", screen, "-")
        replies = [dict(intent="explain"), dict(actions=[], done=True, answer="Waiting.")]
        with patch.object(bench, "request", side_effect=[
                {"message": {"content": json.dumps(x)}} for x in replies]) as send:
            bench.measure("local", case, bench.SMALL, 1)
        check = send.call_args_list[0].args[2]
        self.assertIn("pending permission", check["messages"][0]["content"])
        self.assertEqual(check["format"]["anyOf"][0]["required"], ["intent"])
        self.assertEqual(send.call_args.args[2]["format"]["properties"]["actions"], {"const": []})

    def test_4b_treats_a_field_question_as_a_question_before_typing(self):
        case = ('How do I type "Blue" in Color?', "(nothing yet)",
                '<window>App: Lab — window "Lot"</window>\n<elements>\n1. text field "Color"\n</elements>', "-")
        for previous in [False, True]:
            replies = [dict(intent="explain"), dict(actions=[], done=True, answer="Select Color.")]
            with patch.object(bench, "request", side_effect=[
                    {"message": {"content": json.dumps(x)}} for x in replies]) as send:
                bench.measure("local", case, bench.SMALL, 1, no_fast_4b=previous)
            first = send.call_args_list[0].args[2]
            self.assertEqual("Blank field:" in first["messages"][1]["content"], previous)
            self.assertEqual(send.call_args.args[2]["format"]["properties"]["actions"], {"const": []})

    def test_4b_field_requires_the_current_app_and_exact_action(self):
        case = ('Enter “Zoë” in Name.', "(nothing yet)",
                '<window>App: Cards — window "Card"</window>\n<elements>\n'
                '1. text field "Name"\n2. text field "Team" = "Private"\n</elements>',
                {"do": "type", "n": 1, "text": "Zoë"})
        choice = {"intent": "type_text", "action_app": "Cards", "n": 1, "text": "Zoë"}
        for proposed in [choice, dict(choice, action_app="Mail"), dict(choice, action_app=None),
                         {k: v for k, v in choice.items() if k != "action_app"},
                         dict(choice, text="Zoe"), dict(choice, n=True), dict(choice, actions=[])]:
            replies = [proposed, {"actions": [], "done": True}]
            with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(r)}} for r in replies]) as send:
                row = bench.measure("local", case, bench.SMALL, 1)
            self.assertEqual(row["correct"], proposed is choice)
            self.assertEqual(row["calls"], 1 if proposed is choice else 2)
            body = send.call_args_list[0].args[2]
            self.assertEqual(body["model"], bench.SMALL)
            self.assertNotIn("Private", body["messages"][1]["content"])
            write = body["format"]["anyOf"][0]
            self.assertEqual(write["required"], ["intent", "action_app", "n", "text"])
            self.assertEqual(list(write["properties"]), write["required"])
            self.assertEqual(write["properties"]["text"]["enum"], ["Zoë"])
            if proposed is not choice:
                full = send.call_args.args[2]["format"]
                self.assertIn("action_app", full["required"])
                variants = full["properties"]["actions"]["items"]["anyOf"]
                self.assertEqual(any("open" in v["properties"]["do"]["enum"] for v in variants),
                                 proposed.get("action_app") != "Cards")

    def test_4b_asks_for_evidence_before_creating_or_replacing(self):
        screen = '<window>App: Cards — window "Card"</window>\n<elements>\n1. text field "City"\n</elements>'
        for task, intent in [('In a new card type "York" in City.', "create"),
                             ('Replace "Paris" in City with Berlin.', "replace")]:
            replies = [dict(intent=intent), dict(action_app="Cards", actions=[dict(do="click", n=1)], done=False)]
            with patch.object(bench, "request", side_effect=[
                    {"message": {"content": json.dumps(x)}} for x in replies]) as send:
                row = bench.measure("local", (task, "(nothing yet)", screen, dict(do="click", n=1)), bench.SMALL, 1)
            self.assertFalse(row["correct"])
            self.assertIn("matching current value", send.call_args.args[2]["messages"][1]["content"])

    def test_4b_field_skips_failed_or_unverified_history(self):
        screen = '<window>App: Forms — window "New"</window>\n<elements>\n1. text field "City"\n</elements>'
        action = {"do": "type", "n": 1, "text": "Lima"}
        for history in ["(nothing yet)", "click Add → done", "open Forms → done", "click Add → failed",
                        "click Add → done\nclick Edit → done", 'type 2 "Other" → done']:
            case = ('Enter "Lima" in City.', history, screen, action)
            reply = {"message": {"content": '{"intent":"explain"}'}}
            with patch.object(bench, "request", return_value=reply) as send:
                bench.measure("local", case, bench.SMALL, 1)
            body = send.call_args_list[0].args[2]
            self.assertEqual("Blank field:" in body["messages"][1]["content"],
                             history in ["(nothing yet)", "click Add → done"])
            if len(send.call_args_list) == 2:
                full = send.call_args.args[2]
                self.assertEqual(full["format"]["properties"]["actions"], {"const": []})
                self.assertIn("answer from the window", full["messages"][1]["content"])

    def test_4b_requires_a_different_verified_value_after_typing(self):
        case = next(case for case in bench.MODES["holdout"] if "final_v2.pdf" in case[0])
        task, history, screen, action = case
        choice = {"intent": "type_text", "action_app": "Renamer", "n": action["n"], "text": action["text"]}
        for prior, observed, offered in [
            (history, screen, True),
            (history.replace("done", "failed"), screen, False),
            (history, screen.replace("draft.pdf", "other.pdf"), False),
            (history.replace("draft.pdf", "final_v2.pdf"), screen.replace("draft.pdf", "final_v2.pdf"), False),
            (history.replace("draft.pdf", "draft.pdf final_v2.pdf"),
             screen.replace("draft.pdf", "draft.pdf final_v2.pdf"), False),
            (history, screen.replace('With"', 'With" = "old"'), False),
            (history, screen.replace('2. text field', '3. text field'), False),
            (history + "\nclick Swap → done", screen, False),
        ]:
            with self.subTest(prior=prior, screen=observed), patch.object(
                bench, "request", return_value={"message": {"content": json.dumps(choice)}}
            ) as send:
                row = bench.measure("holdout", (task, prior, observed, action), bench.SMALL, 1)
                self.assertEqual("Blank field:" in send.call_args_list[0].args[2]["messages"][1]["content"], offered)
                if offered:
                    self.assertTrue(row["correct"])
                    send.assert_called_once()
                    self.assertNotIn("draft.pdf", send.call_args.args[2]["messages"][1]["content"])
        replies = [{"intent": "other"}, {"action_app": "Renamer", "actions": [action], "done": False}]
        with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(r)}} for r in replies]) as send:
            row = bench.measure("holdout", case, bench.SMALL, 1)
        self.assertTrue(row["correct"])
        second = send.call_args_list[1].args[2]
        self.assertIn(history + " The typed words are content", second["messages"][1]["content"])
        self.assertEqual(second["format"]["required"][0], "action_app")

    def test_compact_keeps_an_earlier_named_field_in_view(self):
        task, history, screen, action = next(case for case in bench.MODES["holdout"] if "final_v2.pdf" in case[0])
        task = "First type draft.pdf in Find. " + task
        for past, observed, expected in [
            ("(nothing yet)", screen.replace(' = "draft.pdf"', ''), {"do": "type", "n": 2, "text": "draft.pdf"}),
            (history, screen, action),
        ]:
            plan = {"action_app": "Renamer", "actions": [expected], "done": False}
            for model in (bench.SMALL, bench.COMPACT):
                with patch.object(bench, "request", return_value={"message": {"content": json.dumps(plan)}}) as send:
                    row = bench.measure("holdout", (task, past, observed, expected), model, 1)
                    self.assertTrue(row["correct"])
                    send.assert_called_once()
                    prompt = send.call_args.args[2]["messages"][1]["content"]
                    self.assertIn("Never combine values.", prompt)
                    self.assertIn(observed, prompt)

    def test_4b_quoted_correction_keeps_the_previous_planner_reproducible(self):
        task = 'Put "Blue" in Name.\nThey added: Use Color instead.'
        case = (task, *bench.PLANS[2][1:])
        for previous in [False, True]:
            reply = {"message": {"content": '{"done":true,"actions":[]}'}}
            with patch.object(bench, "request", return_value=reply) as send:
                bench.measure("local", case, bench.SMALL, 1, previous_4b=previous)
            send.assert_called_once()
            text = send.call_args.args[2]["messages"][1]["content"]
            self.assertEqual("keep the exact text from the original request" in text, not previous)
            self.assertTrue(text.endswith("<goal>Use Color instead.</goal>"))

    def test_4b_question_check_requires_a_grounded_follow_up_to_launch(self):
        case = ("Could you open Notes?", *bench.PLANS[4][1:])
        switch = {"do": "open", "app": "Notes", "front": False}
        for reply in [{"intent": "other"}, {"intent": "explain"}, {"intent": "switch_app", "actions": [switch]}]:
            steps = [reply, {"action_app": "Notes", "actions": [switch], "done": False}]
            with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(r)}} for r in steps]) as send:
                row = bench.measure("local", case, bench.SMALL, 1)
            self.assertEqual(row["calls"], 2)
            self.assertEqual(row["correct"], reply["intent"] != "explain")
            variants = send.call_args_list[0].args[2]["format"]["anyOf"]
            self.assertEqual(variants[0]["required"], ["intent"])
            self.assertEqual(variants[1]["required"], ["intent", "action_app", "actions", "purpose"])
            self.assertEqual(send.call_args.args[2]["format"]["required"][0], "action_app")

        case = ("Could you open Notes and read my list?", *case[1:])
        for purpose in ["read my list", "my own list", "open Notes", "list", None]:
            choice = dict(intent="switch_app", action_app="Notes", actions=[switch], purpose=purpose)
            with patch.object(bench, "request", return_value={"message": {"content": json.dumps(choice)}}):
                row = bench.measure("local", case, bench.SMALL, 1)
            self.assertEqual(row["calls"], 1 if purpose == "read my list" else 2)

    def test_4b_quoted_first_decisions_and_previous_call_counts(self):
        for mode, words, choice in [
            ("transfer", "open Calendar and", dict(intent="switch_app", action_app="Calendar",
                actions=[dict(do="open", app="Calendar", front=False)], purpose="check what I have tomorrow")),
            ("holdout", "pull up Weather", dict(intent="switch_app", action_app="Weather",
                actions=[dict(do="open", app="Weather", front=False)], purpose="check the forecast in Oslo")),
            ("field_checks", "track name", dict(intent="switch_app", action_app="GarageBand",
                actions=[dict(do="open", app="GarageBand", front=False)])),
            ("field_checks", "seats are available", dict(intent="answer", answer="27")),
            ("field_checks", "Use Default", dict(intent="use_controls", action_app="Transit",
                button="Use Default", risk="none")),
        ]:
            case = next(c for c in bench.MODES[mode] if words in c[0])
            with self.subTest(task=case[0]), patch.object(bench, "request",
                    return_value={"message": {"content": json.dumps(choice)}}) as send:
                row = bench.measure(mode, case, bench.SMALL, 1)
                self.assertTrue(row["correct"], row)
                send.assert_called_once()
                prior = bench.measure(mode, case, bench.SMALL, 1, previous_fast_4b=True)
                self.assertEqual(prior["calls"], 2)

    def test_4b_question_launch_rejects_unsupported_or_truncated_proposals(self):
        action = dict(do="open", app="Notes", front=False)
        for task, purpose, stop in [
            ("How do I open Notes and read my list?", "read my list", "stop"),
            ("Could you open Notes after I approve?", "after I approve", "stop"),
            ("Please do not open Notes and read my list?", "read my list", "stop"),
            ("Could you open Notes and read my list?", "read my list", "length"),
        ]:
            case = (task, *bench.PLANS[4][1:3], action)
            proposal = dict(intent="switch_app", action_app="Notes", actions=[action], purpose=purpose)
            with patch.object(bench, "request", return_value={"message": {"content": json.dumps(proposal)},
                                                               "done_reason": stop}) as send:
                bench.measure("local", case, bench.SMALL, 1)
            self.assertEqual(send.call_count, 2, task)

    def test_4b_mixed_field_question_can_defer_to_the_full_planner(self):
        _, history, screen, _ = next(c for c in bench.MODES["field_checks"] if "seats are available" in c[0])
        task = 'Enter "Evening" in Filter, then how many seats are available? Only the number.'
        action = dict(do="type", n=1, text="Evening")
        replies = [dict(intent="other"), dict(action_app="Box Office", actions=[action], done=False)]
        with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(r)}} for r in replies]):
            row = bench.measure("field_checks", (task, history, screen, action), bench.SMALL, 1)
        self.assertTrue(row["correct"])

    def test_4b_quoted_read_falls_back_without_actions(self):
        case = next(c for c in bench.MODES["field_checks"] if "seats are available" in c[0])
        for bad in ['{"intent":"answer","answer":"2"}', 'invalid', '{"intent":"type_text"}']:
            replies = [bad, '{"actions":[],"answer":"27","done":true}']
            with patch.object(bench, "request", side_effect=[{"message": {"content": r}} for r in replies]) as send:
                row = bench.measure("field_checks", case, bench.SMALL, 1)
            self.assertTrue(row["correct"])
            self.assertEqual(send.call_args.args[2]["format"]["properties"]["actions"], {"const": []})

    def test_4b_visible_number_does_not_skip_an_earlier_field_request(self):
        _, history, screen, _ = next(c for c in bench.MODES["field_checks"] if "seats are available" in c[0])
        task = 'Type "Evening" in Filter. How many seats are available? Just the number.'
        case = (task, history, screen, dict(do="type", n=1, text="Evening"))
        choice = dict(intent="type_text", action_app="Box Office", n=1, text="Evening")
        with patch.object(bench, "request", return_value={"message": {"content": json.dumps(choice)}}) as send:
            row = bench.measure("field_checks", case, bench.SMALL, 1)
        send.assert_called_once()
        self.assertTrue(row["correct"])
        self.assertIn("Blank field:", send.call_args.args[2]["messages"][1]["content"])

    def test_4b_button_in_a_separate_clause_is_not_a_value_or_a_click(self):
        _, history, screen, _ = next(c for c in bench.MODES["field_checks"] if "Use Default" in c[0])
        task = 'Without clicking "Use Default", enter a region.'
        case = (task, history, screen, "Which region?")
        for bad in [dict(intent="type_text", action_app="Transit", n=2, text="Use Default"),
                    dict(intent="use_controls", action_app="Transit", button="Use Default", risk="none")]:
            replies = [bad, dict(actions=[], answer="Which region?", done=True)]
            with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(r)}} for r in replies]) as send:
                bench.measure("field_checks", case, bench.SMALL, 1)
            self.assertEqual(send.call_count, 2)
            self.assertEqual(send.call_args.args[2]["format"]["properties"]["actions"], {"const": []})

    def test_4b_checks_mixed_questions_and_updated_destinations_before_controls(self):
        launch = {"do": "open", "app": "Notes", "front": False}
        for goal, source in [
            ("Could you bring up Notes? Don't edit any files.", None),
            ("Open Notes.\nThey added: Leave the folders unchanged.", "original"),
            ("Open Maps.\nThey added: Open Notes instead.", "latest"),
        ]:
            case = (goal, *bench.PLANS[4][1:3], launch)
            choice = {"intent": "switch_app", "actions": [launch], "action_app": "Notes"}
            if source:
                choice["source"] = source
            with patch.object(bench, "request", return_value={"message": {"content": json.dumps(choice)}}) as send:
                result = bench.measure("local", case, bench.SMALL, 1)
            self.assertTrue(result["correct"])
            self.assertTrue(result["switch_check"])
            send.assert_called_once()
            req = send.call_args.args[2]
            self.assertNotIn("<elements>", req["messages"][1]["content"])
            required = ["intent", "action_app", "actions"] + (["source"] if source else [])
            self.assertEqual(req["format"]["anyOf"][1]["required"], required)
            for invalid in [dict(choice, action_app="Maps"), dict(choice, actions=[dict(launch, front=True)]),
                            dict(choice, source="original" if source == "latest" else "latest")]:
                replies = [invalid, {"actions": [], "done": True}]
                with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(r)}} for r in replies]):
                    result = bench.measure("local", case, bench.SMALL, 1)
                self.assertFalse(result["correct"])
                self.assertEqual(result["calls"], 2)

    def test_4b_menu_hint_uses_a_named_menu_and_preserves_the_baseline(self):
        screen = '<window>App: Editor — window "Draft"</window>\n<menus>\nView > Zoom In\n</menus>'
        for model, previous, task, hint in [
            (bench.SMALL, False, "Use the View menu.", True),
            (bench.SMALL, False, "Review my work.", False),
            (bench.SMALL, False, 'Type "View > Zoom In" in the draft.', False),
            (bench.SMALL, True, "Use the View menu.", False),
            (bench.COMPACT, False, "Use the View menu.", False),
        ]:
            case = (task, "open Editor → done", screen, {})
            req = bench.plan_body("local", model, case, previous_4b=previous)
            self.assertEqual("exact path from <menus>" in req["messages"][1]["content"], hint)

    def test_typing_summary_counts_all_requests_and_times_both_calls(self):
        rows = [{"correct": True, "ms": 12, "calls": 1}, {"correct": False, "ms": 65, "calls": 2},
                {"correct": True, "ms": 32, "calls": 2}, {"correct": True, "ms": 34, "calls": 1},
                {"correct": True, "ms": 35, "calls": 1}]
        with patch.object(bench, "measure", side_effect=rows), patch("builtins.print") as report:
            bench.main(["--live", "--modes", "local", "--model", bench.COMPACT])
        self.assertEqual(json.loads(report.call_args.args[0])["text_entry"],
                         {"requested": 1, "correct": 1, "single_call": 0, "p50_ms": 32})

    def test_2b_requires_one_named_blank_in_the_same_sentence(self):
        screen = ('<elements>\n1. text field "Item"\n2. text field "Item number" = "124"\n'
                  '3. text area "Description"\n</elements>\n<fields>\n3. "Description"\nL1: Keep\n</fields>')
        self.assertEqual(bench.literal_field('Type “café” in Item.', screen), (1, "Item", "café"))
        for task in ['Put "Red" in Item number.', 'Put "Item" in the title.', 'Type "Red" in Description.',
                     'Put "Red" in Color. Leave Item alone.', 'Type "Red" and "Blue" in Item.',
                     'Type "Red” in Item.', 'Type "one\ntwo" in Item.', 'Type "Red" in Item.\nThey added: No.']:
            self.assertIsNone(bench.literal_field(task, screen), task)

    def test_2b_in_window_guidance_and_cost_include_both_calls(self):
        case = ("Open Mail.\nThey added: Type blue sky instead.", *bench.PLANS[2][1:])
        for intent, actions, hint in [
            ("type_text", [], True), ("use_controls", [], True), ("other", [], False),
            ("switch_app", [{"do": "open", "app": "MAIL", "front": True}], False),
            ("switch_app", [{"do": "open", "app": "Clock", "front": False}], False),
        ]:
            choice = {"intent": intent, "actions": actions} if actions else {"intent": intent}
            steps = [{"message": {"content": json.dumps(choice)}, "eval_count": 3, "prompt_eval_count": 17},
                     {"message": {"content": json.dumps({"actions": [case[-1]], "done": False})},
                      "eval_count": 11, "prompt_eval_count": 41}]
            with patch.object(bench, "request", side_effect=steps) as send:
                row = bench.measure("local", case, bench.COMPACT, 1)
            self.assertTrue(row["correct"])
            self.assertNotIn("Clock", json.dumps(row))
            self.assertEqual((row["calls"], row["eval_count"], row["prompt_eval_count"]), (2, 14, 58))
            expected = bench.plan_body("local", bench.COMPACT, case)
            if hint:
                reminder = (bench.PROMPTS / "drive-2b-here.md").read_text().strip()
                expected["messages"][1]["content"] += f"\n{reminder}\n<goal>Type blue sky instead.</goal>"
                variants = expected["format"]["properties"]["actions"]["items"]["anyOf"]
                variants[:] = [v for v in variants if "open" not in v["properties"]["do"]["enum"]]
            self.assertEqual(send.call_args.args[2], expected)

    def test_2b_instructions_cannot_take_an_action_even_if_the_model_ignores_the_schema(self):
        case = ("How can I open Notes?", *bench.PLANS[4][1:])
        steps = [{"intent": "explain"}, {"actions": [case[-1]], "done": False}]
        with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(s)}} for s in steps]) as send:
            row = bench.measure("local", case, bench.COMPACT, 1)
        self.assertFalse(row["correct"])
        self.assertEqual(row["failure"], "unexpected_actions")
        body = send.call_args.args[2]
        self.assertEqual(body["format"]["properties"]["actions"], {"const": []})
        self.assertIn("explain how", body["messages"][1]["content"].lower())

    def test_2b_already_in_destination_omits_open_for_this_decision_only(self):
        case = bench.PLANS[0]
        notes = {"actions": [case[-1]], "done": False}
        steps = [{"intent": "switch_app", "app": "nOtes"}, notes, {"intent": "other"}, notes]
        with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(s)}} for s in steps]) as send:
            for _ in range(2):
                self.assertTrue(bench.measure("local", case, bench.COMPACT, 1)["correct"])
        reminder = (bench.PROMPTS / "drive-2b-here.md").read_text().strip()
        for call, allow_open in [(send.call_args_list[1], False), (send.call_args_list[3], True)]:
            body = call.args[2]
            self.assertEqual(body["messages"][1]["content"].endswith(f"{reminder}\n<goal>{case[0]}</goal>"), not allow_open)
            variants = body["format"]["properties"]["actions"]["items"]["anyOf"]
            self.assertEqual(any("open" in k["properties"]["do"]["enum"] for k in variants), allow_open)

    def test_2b_requires_one_explicit_background_open_named_in_the_latest_request(self):
        action = {"do": "open", "app": "Notes", "front": False}
        for actions in [[action, action], [dict(action, front=True)], [dict(action, front=0)],
                        [{"do": "open", "app": "Notes"}], [dict(action, do="click")],
                        [dict(action, app="")], [dict(action, app="Note")], [dict(action, app="secret")],
                        [dict(action, n=3)], [None], "bad"]:
            steps = [{"intent": "switch_app", "actions": actions}, {"done": True, "actions": []}]
            with patch.object(bench, "request", side_effect=[{"message": {"content": json.dumps(s)}} for s in steps]):
                row = bench.measure("local", bench.PLANS[4], bench.COMPACT, 1)
            self.assertFalse(row["correct"])
            self.assertEqual(row["calls"], 2)
            self.assertNotIn("secret", json.dumps(row))

    def test_2b_malformed_probe_defers_to_the_planner(self):
        action = {"do": "open", "app": "Notes", "front": False}
        for content in ["invalid", "null", "[]", "{}", json.dumps({"intent": "switch_app", "actions": [action],
                                                                   "extra": "secret"})]:
            replies = [{"message": {"content": content}}, {"message": {"content": '{"done":true,"actions":[]}'}}]
            with patch.object(bench, "request", side_effect=replies) as send:
                row = bench.measure("local", bench.PLANS[4], bench.COMPACT, 1)
            self.assertEqual(row["failure"], "premature_done")
            self.assertEqual(send.call_args.args[2], bench.plan_body("local", bench.COMPACT, bench.PLANS[4]))
            self.assertNotIn("secret", json.dumps(row))

    def test_2b_probe_is_preset_specific_and_counts_utf8_bytes(self):
        reply = {"message": {"content": '{"done":true,"actions":[]}'}}
        for mode, model, size, calls in [("local", bench.COMPACT, 256, 2), ("local", bench.COMPACT, 257, 1),
                                        ("baseline", bench.COMPACT, 256, 1), ("local", "qwen3.5:2b", 256, 1)]:
            with patch.object(bench, "request", return_value=reply) as send:
                bench.measure(mode, ("é" * size, *bench.PLANS[0][1:]), model, 1)
            self.assertEqual(send.call_count, calls)
        with patch.object(bench, "request") as send, patch("sys.stderr"):
            for args in [[], ["--model", bench.SMALL], ["--model", bench.COMPACT, "--original-prompt"]]:
                with self.assertRaises(SystemExit):
                    bench.main(["--live", "--modes", "local", "--previous-2b", *args])
            send.assert_not_called()

    def test_app_reminder_keeps_the_full_goal_but_repeats_only_the_last_update(self):
        task = "Open Clock.\nThey added: Use Timer.\nThey added: Actually stay here."
        case = (task, *bench.PLANS[0][1:])
        for previous in (False, True):
            body = bench.plan_body("local", bench.SMALL, case, previous_app_check=previous)
            text = body["messages"][1]["content"]
            self.assertTrue(text.startswith(f"<goal>{task}</goal>"))
            echo = task if previous else "Actually stay here."
            self.assertTrue(text.endswith(f"<goal>{echo}</goal>"))

    def test_reminder_budget_counts_utf8_bytes_like_the_runtime(self):
        for size, count in [(256, 2), (257, 1)]:
            case = ("é" * size, *bench.PLANS[0][1:])
            body = bench.plan_body("local", bench.SMALL, case)
            self.assertEqual(body["messages"][1]["content"].count(case[0]), count)
            self.assertEqual("action_app" in body["format"]["properties"], count == 2)

    def test_mismatched_app_is_a_miss_even_if_the_control_number_matches(self):
        reply = {"message": {"content": json.dumps({
            "action_app": "Other", "actions": [{"do": "click", "n": 2}], "done": False})}}
        with patch.object(bench, "request", return_value=reply):
            row = bench.measure("local", bench.PLANS[0], bench.SMALL, 1)
        self.assertFalse(row["correct"])
        self.assertEqual(row["failure"], "wrong_app")
        self.assertNotIn("Other", json.dumps(row))

    def test_switch_requires_consistent_app_and_target(self):
        for declared, target, expected in [(None, "Notes", False), ("Mail", "Notes", False),
                                            ("notes", "Notes", True)]:
            plan = {"action_app": declared, "actions": [{"do": "open", "app": target}], "done": False}
            self.assertEqual(bench.failure_reason(plan, {"do": "open", "app": "Notes"}, "Mail") is None, expected)
        plan = {"actions": [{"do": "click", "n": 1}], "done": False}
        self.assertEqual(bench.failure_reason(plan, {"do": "click", "n": 1}, "Mail"), "wrong_app")

    def test_switch_report_distinguishes_unwanted_opens_from_other_misses(self):
        rows = [{"correct": False, "ms": 1, "actions": [{"do": "open"}]},
                {"correct": False, "ms": 1, "actions": []},
                {"correct": True, "ms": 1}, {"correct": True, "ms": 1},
                {"correct": True, "ms": 1, "actions": [{"do": "open"}]}]
        with patch.object(bench, "measure", side_effect=rows), patch("builtins.print") as report:
            bench.main(["--live", "--modes", "local", "--model", bench.SMALL])
        self.assertEqual(json.loads(report.call_args.args[0])["app_switches"],
                         {"requested": 1, "correct": 1, "unexpected": 1})

    def test_prompt_only_requires_4b_and_cannot_combine_with_original(self):
        with patch.object(bench, "request") as send, patch("sys.stderr"):
            for args in [[], ["--model", "qwen3.5:4b", "--original-prompt"]]:
                with self.assertRaises(SystemExit):
                    bench.main(["--live", "--modes", "local", "--prompt-only", *args])
            send.assert_not_called()

    def test_text_only_plans_omit_spot_actions_on_both_prompts(self):
        schema = json.loads((bench.PROMPTS / "drive-local.json").read_text())
        variants = schema["properties"]["actions"]["items"]["anyOf"]
        allowed = [kind for kind in variants if not {"at", "to_at"}.intersection(kind["properties"])]
        self.assertLess(len(allowed), len(variants))
        for mode in ("local", "transfer", "holdout", "validation"):
            for original in (True, False):
                body = bench.plan_body(mode, "qwen3.5:2b-q4_K_M", bench.PLANS[0], original_prompt=original)
                variants = body["format"]["properties"]["actions"]["items"]["anyOf"]
                if original:
                    self.assertEqual(variants, allowed)
                else:
                    self.assertFalse(any({"at", "to_at"}.intersection(v["properties"]) for v in variants))
                    self.assertFalse(any("n" in v["properties"] and "scroll_up" in v["properties"]["do"]["enum"]
                                         for v in variants))

    def test_explicit_opt_in_and_loopback(self):
        with patch.object(bench, "request") as send:
            with self.assertRaises(SystemExit), patch("sys.stderr"):
                bench.main([])
            send.assert_not_called()
        with patch("http.client.HTTPConnection") as conn:
            response = conn.return_value.getresponse.return_value
            response.status, response.read.return_value = 302, b"{}"
            with self.assertRaises(ValueError):
                bench.request(8080, "/v1/systemone", {}, 1)
            conn.assert_called_once_with("127.0.0.1", 8080, timeout=1)

    def test_ollama_port_only_changes_ollama_and_rejects_non_ports(self):
        with patch.object(bench, "request") as send, patch("sys.stderr"):
            for port in ["0", "-1", "65536", "example.com:8080"]:
                with self.assertRaises(SystemExit):
                    bench.main(["--live", "--ollama-port", port])
            send.assert_not_called()
        for port in (1, 65535):
            with patch.object(bench, "request", side_effect=TimeoutError) as send, patch("builtins.print"):
                bench.main(["--live", "--ollama-port", str(port), "--modes", "local", "vision", "quick"])
            self.assertEqual([c.args[0] for c in send.call_args_list], [port, port, port, port, 8080, 8080])

    def test_pick_keeps_numeric_order_and_places_options_only_in_the_question(self):
        msg = bench.pick_body("click archive", 10)
        criteria = msg["questions"]["element"]["criteria"]
        self.assertEqual(list(criteria), list(map(str, range(1, 11))))
        self.assertNotIn(criteria["1"], msg["state"])
        self.assertEqual(set(msg["questions"]), {"action", "element"})

    def test_legacy_quick_parallel_pick_has_no_element_candidates(self):
        with patch.object(bench, "request", return_value={"answers": {"kind": {"choice": "command"}}}) as call:
            self.assertTrue(bench.measure("quick", bench.QUICK[0], None, 1)["correct"])
            self.assertEqual(call.call_count, 1)
            call.reset_mock()
            self.assertTrue(bench.measure("quick+action", bench.QUICK[0], None, 1)["correct"])
            self.assertEqual(call.call_count,2)
            self.assertIn({"action"}, [set(c.args[2]["questions"]) for c in call.call_args_list])

    def test_planner_scoring_requires_full_goal_without_extra_actions(self):
        click = {"do": "click", "n": 2}
        self.assertTrue(bench.correct({"actions": [click], "done": False}, click))
        for bad in ({"done": True, "actions": []}, {"actions": [click, click], "done": False},
                    {"actions": [click], "done": True}, {"actions": [click], "done": False, "ask": "Which?"}):
            self.assertFalse(bench.correct(bad, click))
        amount = {"done": True, "answer": "It is $93.20.", "actions": []}
        self.assertTrue(bench.correct(amount, "93.20"))
        self.assertFalse(bench.correct(dict(amount, answer="$193.20"), "93.20"))

    def test_only_a_single_observation_after_the_correct_action_gets_secondary_credit(self):
        click = {"do": "click", "n": 2}
        wait, look = {"do": "wait"}, {"do": "look"}
        cases = [([click, wait], "wait"), ([click, look], "look"),
                 ([click, wait, look], None), ([click, click], None),
                 ([click, dict(look, n=2)], None), ([look, click], None),
                 ([dict(click, n=1), wait], None), ([click, {"do": "type", "text": "secret"}], None)]
        for actions, followup in cases:
            for flags in [{}, {"ask": "Which one?"}, {"done": True}]:
                plan = {"action_app": "Notes", "done": False, "actions": actions, **flags}
                with patch.object(bench, "request", return_value={"message": {"content": json.dumps(plan)}}):
                    row = bench.measure("local", bench.PLANS[0], "qwen3.5:4b", 1)
                self.assertFalse(row["correct"])
                self.assertEqual(row.get("followup"), followup if not flags else None)
        question = {"done": True, "answer": "93.20", "actions": [click, look]}
        with patch.object(bench, "request", return_value={"message": {"content": json.dumps(question)}}):
            row = bench.measure("local", bench.PLANS[1], "qwen3.5:4b", 1)
        self.assertFalse(row["correct"])
        self.assertNotIn("followup", row)

    def test_early_stop_uses_all_scheduled_trials_for_both_scores(self):
        rows = [{"correct": True, "ms": 1}, {"correct": False, "followup": "look", "ms": 2},
                {"correct": False, "error": "TypeError", "ms": 3},
                {"correct": False, "error": "TimeoutError", "ms": 4}]
        with patch.object(bench, "measure", side_effect=rows), patch("builtins.print") as report:
            bench.main(["--live", "--modes", "transfer"])
        run = json.loads(report.call_args.args[0])
        self.assertEqual((run["trials"], run["scheduled"], run["errors"]), (4, 12, 2))
        self.assertFalse(run["complete"])
        self.assertEqual(run["accuracy"], 1 / 12)
        self.assertEqual(run["accuracy_with_followup"], 2 / 12)
        self.assertEqual(run["p95_ms"], 2)

    def test_planner_failure_reasons_do_not_echo_generated_text(self):
        for action, failure in [({"do": "type", "n": 3, "text": "secret"}, "wrong_text"),
                                ({"do": "type", "n": 2, "text": "blue sky"}, "wrong_target"),
                                ({"do": "secret", "n": "secret", "dir": "secret"}, "wrong_action")]:
            plan = {"action_app": "Mail", "done": False, "actions": [action], "note": "secret", "answer": "secret"}
            with patch.object(bench, "request", return_value={"message": {"content": json.dumps(plan)}}):
                row = bench.measure("local", bench.PLANS[2], "qwen3.5:4b", 1)
            self.assertEqual(row["failure"], failure)
            self.assertNotIn("secret", json.dumps(row))

    def test_different_planner_cases_with_matching_request_envelopes(self):
        self.assertEqual(len({case[0] for case in bench.PLANS}), len(bench.PLANS))
        for mode in ("baseline", "local"):
            body = bench.plan_body(mode, "qwen3.5:4b", bench.PLANS[0])
            self.assertFalse(body["think"])
            self.assertFalse(body["stream"])
            self.assertEqual(body["model"], "qwen3.5:4b")
            self.assertEqual(body["options"]["num_ctx"], 8192)
            self.assertIn("actions", body["format"]["properties"])
            prompt = body["messages"][1]["content"]
            self.assertEqual(prompt.index("<history>") < prompt.index("<window>"), mode == "baseline")

    def test_failed_and_timed_out_requests_count_towards_accuracy(self):
        with patch.object(bench, "request", side_effect=[TimeoutError(), {"message": {"content": "oops"}}]):
            rows = [bench.measure("baseline", case, "qwen3.5:9b", 1) for case in bench.PLANS[:2]]
        self.assertTrue(all(r.get("error") and not r["correct"] for r in rows))
        rows += [{"correct": True, "ms": n} for n in (10, 20, 30)]
        report = bench.summary(rows)
        self.assertEqual(report["accuracy"], 0.6)
        self.assertEqual(report["errors"], 2)
        self.assertEqual((report["p50_ms"], report["p95_ms"]), (20, 30))

    def test_wrong_scroll_and_missing_answer_are_reported_without_leaking_text(self):
        rows = []
        for case, reply in ((bench.PLANS[3], {"actions": [{"do": "scroll", "n": 2, "dir": "down"}], "done": False}),
                            (bench.PLANS[1], {"actions": [], "done": True, "note": "It is $93.20."})):
            with patch.object(bench, "request", return_value={"message": {"content": json.dumps(reply)}}):
                row = bench.measure("local", case, "qwen3.5:4b", 1)
                self.assertFalse(row["correct"])
                self.assertNotIn("93.20", json.dumps(row))
                rows.append(row)
        self.assertEqual(rows[0]["actions"], [{"do": "scroll", "n": 2, "dir": "down"}])
        self.assertFalse(rows[1]["answered"])

    def test_all_errors_have_no_claimed_latency_and_no_success(self):
        rows = [{"error": "TimeoutError", "correct": False, "ms": 9000}] * 2
        report = bench.summary(rows)
        self.assertEqual(report["accuracy"], 0)
        self.assertEqual(report["first_ms"], 9000)
        self.assertIsNone(report["p50_ms"])
        self.assertIsNone(report["after_first_p50_ms"])

    def test_five_independent_planner_decisions_include_an_app_switch(self):
        self.assertEqual(len(bench.PLANS), 5)
        target = bench.PLANS[-1][-1]
        self.assertEqual(target, {"do": "open", "app": "Notes"})

    def test_every_planner_case_can_be_scored_from_a_synthetic_response(self):
        for mode in ("baseline", *bench.LOCAL_MODES):
            for case in bench.MODES[mode]:
                want = case[-1]
                if isinstance(want, str):
                    reply = {"done": True, "answer": want, "actions": []}
                else:
                    reply = {"done": False, "actions": [want]}
                with patch.object(bench, "request", return_value={"message": {"content": json.dumps(reply)}}):
                    row = bench.measure(mode, case, "qwen3.5:9b", 1)
                self.assertTrue(row["correct"])


if __name__ == "__main__":
    unittest.main()
