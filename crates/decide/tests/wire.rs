//! Wire types against the recorded `/v1/systemone` fixtures (`docs/reference/systemone.md`).

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wingsuit_decide::DecideError;
use wingsuit_decide::wire::{
    Answer, Criteria, NoulCriteria, Question, SystemOneRequest, SystemOneResponse, parse_response,
};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/systemone-fixtures")
}

fn load(path: &Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The fixtures record exactly what was sent, including object states, null option
/// descriptions and a missing `model`. Wingsuit always sends a string state and string
/// descriptions, so bring the recorded body into that shape before deserializing it.
fn request_from_fixture(body: &Value) -> SystemOneRequest {
    let mut body = body.clone();
    let obj = body.as_object_mut().expect("request body is an object");
    let state = match obj.get("state") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    obj.insert("state".into(), Value::String(state));
    obj.entry("model").or_insert(json!("kev-latest"));
    for q in obj["questions"].as_object_mut().unwrap().values_mut() {
        if let Some(Value::Object(criteria)) = q.get_mut("criteria") {
            for v in criteria.values_mut() {
                if v.is_null() {
                    *v = json!("");
                }
            }
        }
    }
    serde_json::from_value(body).expect("fixture request deserializes")
}

fn body_text(body: &Value) -> String {
    match body {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn argmax(probs: &[f32]) -> usize {
    let mut best = 0;
    for (i, p) in probs.iter().enumerate() {
        if *p > probs[best] {
            best = i;
        }
    }
    best
}

/// Structure checks that hold for every server (values depend on rounding, so no exact numbers).
fn check_answers(what: &str, req: &SystemOneRequest, resp: &SystemOneResponse) {
    assert_eq!(
        resp.answers.keys().collect::<Vec<_>>(),
        req.questions.keys().collect::<Vec<_>>(),
        "{what}: one answer per question"
    );
    for (id, q) in &req.questions {
        match (q, &resp.answers[id]) {
            (Question::Noul { .. }, Answer::Noul { yes }) => {
                assert!((0.0..=1.0).contains(yes), "{what}/{id}: yes = {yes}");
            }
            (Question::Choice { criteria, .. }, Answer::Choice { best, probs }) => {
                // The same options, in any order (the request keeps its own).
                let mut options = criteria.keys().collect::<Vec<_>>();
                options.sort_unstable();
                assert_eq!(
                    probs.keys().collect::<Vec<_>>(),
                    options,
                    "{what}/{id}: a probability per option"
                );
                let max = probs.values().cloned().fold(f32::MIN, f32::max);
                assert_eq!(
                    probs[best], max,
                    "{what}/{id}: best is the most probable option"
                );
            }
            (Question::Score { criteria, .. }, Answer::Score { best, probs }) => {
                assert_eq!(
                    probs.len(),
                    criteria.len(),
                    "{what}/{id}: a probability per level"
                );
                assert_eq!(
                    *best as usize,
                    argmax(probs),
                    "{what}/{id}: best is the argmax"
                );
            }
            (q, a) => panic!("{what}/{id}: answer {a:?} does not match question {q:?}"),
        }
    }
}

#[test]
fn request_serializes_like_reference() {
    // Kev README, "send it a ticket".
    let req = SystemOneRequest {
        state:
            "Shoes arrived two weeks late and in the wrong size. Also I see two charges on my card."
                .into(),
        model: "kev-latest".into(),
        questions: BTreeMap::from([
            (
                "department".to_string(),
                Question::Choice {
                    instructions: "Which team should handle this?".into(),
                    criteria: BTreeMap::from([
                        (
                            "returns".to_string(),
                            "Exchanges, refunds, wrong or damaged items".to_string(),
                        ),
                        (
                            "shipping".to_string(),
                            "Delivery status, delays, lost packages".to_string(),
                        ),
                        (
                            "billing".to_string(),
                            "Charges, invoices, payment problems".to_string(),
                        ),
                    ])
                    .into(),
                },
            ),
            (
                "escalate".to_string(),
                Question::Noul {
                    instructions: "Does this need urgent human attention?".into(),
                    criteria: None,
                },
            ),
            (
                "frustration".to_string(),
                Question::Score {
                    instructions: "How frustrated is the customer?".into(),
                    criteria: vec!["Calm".into(), "Frustrated".into(), "Very angry".into()],
                },
            ),
        ]),
    };
    let expected = json!({
      "state": "Shoes arrived two weeks late and in the wrong size. Also I see two charges on my card.",
      "model": "kev-latest",
      "questions": {
        "department":  {"type": "choice", "instructions": "Which team should handle this?",
                        "criteria": {"returns": "Exchanges, refunds, wrong or damaged items",
                                     "shipping": "Delivery status, delays, lost packages",
                                     "billing": "Charges, invoices, payment problems"}},
        "escalate":    {"type": "noul",  "instructions": "Does this need urgent human attention?"},
        "frustration": {"type": "score", "instructions": "How frustrated is the customer?",
                        "criteria": ["Calm", "Frustrated", "Very angry"]}
      }
    });
    assert_eq!(serde_json::to_value(&req).unwrap(), expected);
}

#[test]
fn noul_criteria_serialize_as_true_false_pair() {
    let both = Question::Noul {
        instructions: "Is the user talking to the computer assistant?".into(),
        criteria: Some(NoulCriteria {
            yes: Some("an instruction for the computer".into()),
            no: Some("talk to another person".into()),
        }),
    };
    // The same question the `ok-object-state-noul-criteria` fixture sent.
    let edge = load(&fixtures_dir().join("kev-0.8b/edge/ok-object-state-noul-criteria.json"));
    assert_eq!(
        serde_json::to_value(&both).unwrap(),
        edge["request"]["body"]["questions"]["for_me"]
    );

    let only_true = Question::Noul {
        instructions: "?".into(),
        criteria: Some(NoulCriteria {
            yes: Some("yes".into()),
            no: None,
        }),
    };
    assert_eq!(
        serde_json::to_value(&only_true).unwrap(),
        json!({"type": "noul", "instructions": "?", "criteria": {"true": "yes"}})
    );
}

#[test]
fn request_round_trips() {
    let raw = load(&fixtures_dir().join("kev-0.8b/bundle-5.request.json"));
    let req: SystemOneRequest = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(serde_json::to_value(&req).unwrap(), raw);
}

#[test]
fn parse_reference_fixtures() {
    let mut ok = 0;
    let mut err = 0;
    for server in ["kev-0.8b", "laya-verdict", "laya-serve-native"] {
        let dir = fixtures_dir().join(server);
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".response.json") && n != "models.response.json")
            .collect();
        names.sort();
        for name in names {
            let what = format!("{server}/{name}");
            let resp = load(&dir.join(&name));
            let req_path = dir.join(name.replace(".response.json", ".request.json"));
            let req = request_from_fixture(&load(&req_path));
            let status = resp["status"].as_u64().unwrap() as u16;
            if status == 200 {
                let parsed =
                    parse_response(&resp["body"], &req).unwrap_or_else(|e| panic!("{what}: {e}"));
                check_answers(&what, &req, &parsed);
                // Only Kev reports model time.
                assert_eq!(
                    parsed.server_ms.is_some(),
                    server == "kev-0.8b",
                    "{what}: latency_ms"
                );
                ok += 1;
            } else {
                // Verdict refuses a pick over more than 32 options.
                match DecideError::from_status(status, &body_text(&resp["body"])) {
                    DecideError::Status(400, msg) => {
                        assert!(
                            msg.contains("criteria must name 2..=32 options"),
                            "{what}: {msg}"
                        )
                    }
                    other => panic!("{what}: {other:?}"),
                }
                err += 1;
            }
        }

        let edge = dir.join("edge");
        if !edge.exists() {
            continue;
        }
        let mut names: Vec<_> = std::fs::read_dir(&edge)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        for name in names {
            let what = format!("{server}/edge/{name}");
            let case = load(&edge.join(&name));
            let status = case["response"]["status"].as_u64().unwrap() as u16;
            if status == 200 {
                let req = request_from_fixture(&case["request"]["body"]);
                let parsed = parse_response(&case["response"]["body"], &req)
                    .unwrap_or_else(|e| panic!("{what}: {e}"));
                check_answers(&what, &req, &parsed);
                ok += 1;
            } else {
                match DecideError::from_status(status, &body_text(&case["response"]["body"])) {
                    DecideError::Status(code, msg) => {
                        assert_eq!(code, status, "{what}");
                        assert!(!msg.is_empty(), "{what}: empty message");
                    }
                    other => panic!("{what}: {other:?}"),
                }
                err += 1;
            }
        }
    }
    // 200s: 8 Kev + 3 Verdict + 4 laya-serve scenarios, and 6 edge cases.
    // Errors: Verdict's 100-option pick, and 13 Kev + 9 Verdict edge cases.
    assert_eq!((ok, err), (21, 23));
}

#[test]
fn error_bodies_map_to_status_message() {
    let edge = |p: &str| {
        let case = load(&fixtures_dir().join(p));
        let status = case["response"]["status"].as_u64().unwrap() as u16;
        DecideError::from_status(status, &body_text(&case["response"]["body"]))
    };
    // Kev: `detail` as a string.
    assert_eq!(
        edge("kev-0.8b/edge/err-auth-missing.json"),
        DecideError::Status(
            401,
            "missing or invalid API key; send Authorization: Bearer <KEV_API_KEY>".into()
        )
    );
    assert_eq!(
        edge("kev-0.8b/edge/err-unknown-route.json"),
        DecideError::Status(404, "Not Found".into())
    );
    // Kev: `detail` as a list of pydantic errors; the `msg` fields are joined.
    assert_eq!(
        edge("kev-0.8b/edge/err-empty-questions.json"),
        DecideError::Status(
            422,
            "Dictionary should have at least 1 item after validation, not 0".into()
        )
    );
    match edge("kev-0.8b/edge/err-choice-no-criteria.json") {
        DecideError::Status(422, msg) => {
            assert!(
                msg.contains("Value error, criteria must have 1..255 options"),
                "{msg}"
            );
            assert!(msg.contains("Input should be 'noul'"), "{msg}");
        }
        other => panic!("{other:?}"),
    }
    // Verdict: `error.message`.
    assert_eq!(
        edge("laya-verdict/edge/err-unknown-type.json"),
        DecideError::Status(
            400,
            "question \"c\": unknown type \"rank\" (expected \"choice\", \"score\", or \"noul\")"
                .into()
        )
    );
    // Verdict answers a wrong method with an empty body: fall back to the reason phrase.
    assert_eq!(
        edge("laya-verdict/edge/err-wrong-method.json"),
        DecideError::Status(405, "Method Not Allowed".into())
    );
    // Neither shape: keep the text.
    assert_eq!(
        DecideError::from_status(500, "boom"),
        DecideError::Status(500, "boom".into())
    );
}

#[test]
fn score_best_is_argmax_not_expected_level() {
    // Kev's risk answer: expected level 2.2966, but level 4 has the highest probability.
    let dir = fixtures_dir().join("kev-0.8b");
    let req = request_from_fixture(&load(&dir.join("bundle-5.request.json")));
    let resp = load(&dir.join("bundle-5.response.json"));
    let parsed = parse_response(&resp["body"], &req).unwrap();
    match &parsed.answers["risk"] {
        Answer::Score { best, probs } => {
            assert_eq!(*best, 4);
            assert_eq!(probs, &vec![0.1196, 0.2228, 0.2113, 0.1338, 0.3124]);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(parsed.server_ms, Some(226.5));
}

#[test]
fn probabilities_never_confidence() {
    let req = SystemOneRequest {
        state: "s".into(),
        model: "m".into(),
        questions: BTreeMap::from([(
            "kind".to_string(),
            Question::Choice {
                instructions: "?".into(),
                criteria: BTreeMap::from([
                    ("a".to_string(), "A".to_string()),
                    ("b".to_string(), "B".to_string()),
                ])
                .into(),
            },
        )]),
    };
    // `choice` and `confidence` disagree with `probabilities`; only `probabilities` counts.
    let raw = json!({
        "model": "ignored",
        "answers": {"kind": {"type": "choice", "choice": "a", "confidence": 0.99,
                             "probabilities": {"a": 0.3, "b": 0.7}}}
    });
    let parsed = parse_response(&raw, &req).unwrap();
    assert_eq!(
        parsed.answers["kind"],
        Answer::Choice {
            best: "b".into(),
            probs: BTreeMap::from([("a".to_string(), 0.3), ("b".to_string(), 0.7)]),
        }
    );
    assert_eq!(parsed.server_ms, None);
}

#[test]
fn malformed_answers_are_parse_errors() {
    let req = SystemOneRequest {
        state: "s".into(),
        model: "m".into(),
        questions: BTreeMap::from([
            (
                "yes".to_string(),
                Question::Noul {
                    instructions: "?".into(),
                    criteria: None,
                },
            ),
            (
                "lvl".to_string(),
                Question::Score {
                    instructions: "?".into(),
                    criteria: vec!["low".into(), "high".into()],
                },
            ),
        ]),
    };
    let score = json!({"type": "score", "score": 0.5, "probabilities": {"0": 0.5, "1": 0.5}});
    let cases = [
        ("no answers", json!({"model": "m"})),
        ("missing answer", json!({"answers": {"lvl": score.clone()}})),
        (
            "wrong type",
            json!({"answers": {"yes": {"type": "choice", "choice": "a", "probabilities": {"a": 1.0}}, "lvl": score.clone()}}),
        ),
        (
            "missing level",
            json!({"answers": {"yes": {"type": "noul", "noul": 0.5},
                               "lvl": {"type": "score", "probabilities": {"0": 1.0}}}}),
        ),
        (
            "no noul value",
            json!({"answers": {"yes": {"type": "noul"}, "lvl": score.clone()}}),
        ),
    ];
    for (what, raw) in cases {
        match parse_response(&raw, &req) {
            Err(DecideError::Parse(_)) => {}
            other => panic!("{what}: {other:?}"),
        }
    }
}

#[test]
fn criteria_keep_insertion_order_both_ways() {
    let c: Criteria = ["3", "1", "20", "2"]
        .into_iter()
        .map(|k| (k.to_string(), format!("opt {k}")))
        .collect();
    assert_eq!(c.keys().collect::<Vec<_>>(), ["3", "1", "20", "2"]);
    let json = serde_json::to_string(&c).unwrap();
    assert_eq!(
        json,
        r#"{"3":"opt 3","1":"opt 1","20":"opt 20","2":"opt 2"}"#
    );
    let back: Criteria = serde_json::from_str(&json).unwrap();
    assert_eq!(back, c);
    assert_eq!(back.get("20").map(String::as_str), Some("opt 20"));

    // A repeated name keeps its first place.
    let mut d = Criteria::new();
    d.push("b", "1");
    d.push("a", "2");
    d.push("b", "3");
    assert_eq!(serde_json::to_string(&d).unwrap(), r#"{"b":"3","a":"2"}"#);
}

#[test]
fn choice_20_fixture_round_trips_in_sent_order() {
    // Straight from the text: going through a `Value` would sort the keys.
    let path = fixtures_dir().join("kev-0.8b/choice-20.request.json");
    let raw = std::fs::read_to_string(&path).unwrap();
    let req: SystemOneRequest = serde_json::from_str(&raw).unwrap();
    let (_, q) = req.questions.iter().next().unwrap();
    let Question::Choice { criteria, .. } = q else {
        panic!("choice question")
    };
    let want: Vec<String> = (1..=20).map(|n| n.to_string()).collect();
    assert_eq!(criteria.keys().cloned().collect::<Vec<_>>(), want);
    let sent = serde_json::to_string(q).unwrap();
    let pos: Vec<usize> = want
        .iter()
        .map(|k| sent.find(&format!("\"{k}\":")).unwrap())
        .collect();
    assert!(pos.windows(2).all(|w| w[0] < w[1]), "{sent}");
}

#[test]
fn a_tie_without_the_servers_choice_goes_to_the_option_sent_first() {
    // "2" is sent before "10", but sorts after it.
    let req = SystemOneRequest {
        state: "s".into(),
        model: "kev-latest".into(),
        questions: BTreeMap::from([(
            "pick".to_string(),
            Question::Choice {
                instructions: "Which one?".into(),
                criteria: Criteria::from(vec![
                    ("2".to_string(), "two".to_string()),
                    ("10".to_string(), "ten".to_string()),
                ]),
            },
        )]),
    };
    let raw = json!({"answers": {"pick": {
        "type": "choice",
        "probabilities": {"2": 0.5, "10": 0.5}
    }}});
    let parsed = parse_response(&raw, &req).unwrap();
    match &parsed.answers["pick"] {
        Answer::Choice { best, .. } => assert_eq!(best, "2"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn criteria_from_json_keep_first_place_for_a_repeated_name_and_allow_empty() {
    let c: Criteria = serde_json::from_str(r#"{"b":"1","a":"2","b":"3"}"#).unwrap();
    assert_eq!(c.keys().collect::<Vec<_>>(), ["b", "a"]);
    assert_eq!(c.get("b").map(String::as_str), Some("3"));
    assert_eq!(serde_json::to_string(&c).unwrap(), r#"{"b":"3","a":"2"}"#);

    let empty: Criteria = serde_json::from_str("{}").unwrap();
    assert!(empty.is_empty());
    assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");
}
