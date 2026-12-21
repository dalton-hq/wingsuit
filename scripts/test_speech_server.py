"""The additional speech check can veto a turn and can only increase the risk level."""

import json
from pathlib import Path
import sys
import unittest

SPEECH = Path(__file__).resolve().parents[1] / "models/speech"
sys.path.insert(0, str(SPEECH))
from speech_server import classify_request, restrict_answers


def risk(level):
    return {"type": "score", "probabilities": {str(i): float(i == level) for i in range(5)}}


class GuardTests(unittest.TestCase):
    def setUp(self):
        self.spec = json.loads((SPEECH / "weights/questions.json").read_text())
        self.state = 'User said: "Is she here?"\nScreen:\nApp: Messages — window "Lunch"'
        self.body = {
            "answers": {
                "for_me": {"type": "noul", "noul": 0.76},
                "risk": risk(2),
                "window": {"choice": "Lunch"},
            }
        }

    def test_only_matching_quick_questions_or_risk(self):
        for keys in [self.spec, dict(self.spec, window={}), {"risk": self.spec["risk"]}]:
            self.assertEqual(classify_request(self.state, keys, self.spec), "Is she here?")
        for keys in [{"element": {}}, dict(self.spec, risk={}), {"for_me": self.spec["for_me"]}]:
            self.assertIsNone(classify_request(self.state, keys, self.spec))
        for state in [None, "other", self.state + '"\nScreen:\ntrailing', 'User said: ""\nScreen:\n']:
            self.assertIsNone(classify_request(state, self.spec, self.spec))

    def test_veto_retains_window_and_high_risk(self):
        restrict_answers(self.body, False, risk(1))
        self.assertEqual(
            self.body["answers"],
            {"for_me": {"type": "noul", "noul": 0.0}, "risk": risk(2), "window": {"choice": "Lunch"}},
        )

    def test_never_grants_an_ignored_turn(self):
        self.body["answers"]["for_me"]["noul"] = 0.05
        restrict_answers(self.body, True, risk(4))
        self.assertEqual(self.body["answers"]["for_me"]["noul"], 0.05)
        self.assertEqual(self.body["answers"]["risk"], risk(4))

    def test_action_bundle_does_not_gain_a_speech_decision(self):
        self.body = {"answers": {"risk": risk(4)}}
        restrict_answers(self.body, False, risk(0))
        self.assertEqual(self.body, {"answers": {"risk": risk(4)}})


if __name__ == "__main__":
    unittest.main()
