use super::*;

fn setup(question: &str, bodies: &[&str]) -> Option<Records> {
    let docs = (0..bodies.len()).map(Source::anonymous).collect::<Vec<_>>();
    let bodies = bodies.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let (values, _) = super::super::catalog(&docs, &bodies)?;
    Records::prepare(question, &docs, &bodies, &values)
        .ok()
        .flatten()
}

fn evaluate(scope: &Records, input: Value) -> Result<Report, Failure> {
    scope.evaluate(&serde_json::from_value(input).unwrap())
}

const PLANTS: [&str; 2] = [
    "Plant | Sent | Lost\nWest Wing | 20 | 15\nLake | 31 | 14\nRed | 9 | 1\nForest | 15 | 13",
    "Plant | Lost | Sent\nForest | 0 | 2\nLake | 2 | 3\nWest Wing | 5 | 5\nRed | 1 | 1",
];
const ORDER: &str = "Rank by highest percentage. At least 25 units. Report top 2.";

fn rates() -> Value {
    json!({"steps":["f1-f4","f2-f3","c1+c2","percent(c1,c3)"],"eligible":"c3>=q1","score":"c4","order":"highest","take":"q2","template":"{title} {score}%"})
}

#[test]
fn joins_all_labels_exactly_and_ranks_only_eligible_records() {
    let scope = setup(ORDER, &PLANTS).unwrap();
    let mut data = json!({});
    scope.append(&mut data);
    assert_eq!(
        data["records"][0]["cells"][2],
        json!(["f3", "v13", "5", ""])
    );
    assert_eq!(
        data["records"][0]["cells"][3],
        json!(["f4", "v14", "5", ""])
    );
    let report = evaluate(&scope, rates()).unwrap();
    assert_eq!(report.answer, "Lake 70%\nWest Wing 60%");
    assert_eq!(
        report.ledger["passing_order"],
        json!(["Lake", "West Wing", "Forest"])
    );
    assert_eq!(report.ledger["records"][2]["score"], "100");
    assert_eq!(report.ledger["records"][2]["passes"], false);
    let mut plan = rates();
    plan["eligible"] = json!("c3>q1");
    assert_eq!(
        evaluate(&scope, plan).unwrap().answer,
        "Lake 70%\nForest 50%"
    );
}

#[test]
fn invalid_joins_or_ambiguous_top_k_are_rejected() {
    for change in [
        PLANTS[1].replace("Red", "Forest"),
        PLANTS[1].replace("Red", "Ruby"),
        PLANTS[1].replace("West Wing", "west wing"),
        PLANTS[1].replace("Lost", "Sent"),
        PLANTS[1].replace("Red | 1 | 1", "Red | ? | 1"),
        PLANTS[1].replace("Red | 1 | 1", "Red | 1 | 1 | 2"),
        PLANTS[1].replace("Red | 1 | 1", ""),
        PLANTS[1].replace("Red | 1 | 1", "Red | $1 | 1"),
    ] {
        assert!(setup(ORDER, &[PLANTS[0], &change]).is_none(), "{change}");
    }
    let tied = PLANTS[0].replace("Forest | 15 | 13", "Forest | 17 | 10");
    assert!(evaluate(&setup(ORDER, &[&tied, PLANTS[1]]).unwrap(), rates()).is_err());
    let rows = setup(ORDER, &PLANTS).unwrap();
    for (k, v) in [
        ("eligible", "q1>=q2"),
        ("eligible", "c3>=25"),
        ("eligible", "c3>=q1||"),
        ("score", "v1"),
        ("score", "q1"),
        ("score", "c5"),
        ("score", "f7"),
        ("take", "2"),
        ("take", "q1"),
        ("take", "q0"),
        ("take", "q02"),
        ("take", "f1"),
        ("order", "any"),
        ("template", "{name}\n{score}"),
        ("template", "altered {score}"),
        ("template", "{name} {score} units"),
        ("template", "{title} ${score}"),
        ("template", "{name} {score}%!"),
    ] {
        let mut plan = rates();
        plan[k] = json!(v);
        assert!(evaluate(&rows, plan).is_err(), "{k}={v}");
    }
    for step in [
        "f1-5", "v3-v4", "f01-f4", "f1-r2", "f1-f4;f2", "f1-f4+q9", "c1-f4",
    ] {
        let mut plan = rates();
        plan["steps"][0] = json!(step);
        assert!(evaluate(&rows, plan).is_err(), "{step}");
    }
}

const TRAYS: [&str; 3] = [
    "Rack Atlas\nAcross 28 mm\nDown 8 mm",
    "Rack Breeze\nDown 23 mm\nAcross 10 mm",
    "Rack Cobalt\nAcross 17 mm\nDown 12 mm",
];
const SLOT: &str = "Find the least unused area for 3 cards of 7 mm by 5 mm with 1 mm border.";

fn cards() -> Value {
    json!({"steps":["q2+q4+q4","q3+q4+q4","(f1//c1)*(f2//c2)","f1*f2-q1*c1*c2"],"eligible":"c3>=q1","score":"c4","order":"lowest","take":"first","template":"{name} {score}"})
}

#[test]
fn repeated_formulas_follow_field_names_and_typed_question_values() {
    assert!(super::super::needed(SLOT));
    let rows = setup(SLOT, &TRAYS).unwrap();
    let report = evaluate(&rows, cards()).unwrap();
    assert_eq!(report.answer, "Atlas 35");
    assert_eq!(report.ledger["records"][1]["results"][2], json!(["3", ""]));
    assert_eq!(
        report.ledger["records"][1]["results"][3],
        json!(["41", "mm²"])
    );
    assert_eq!(report.ledger["records"][2]["passes"], false);
    let mut plan = cards();
    plan["template"] = json!("{title}, {score}");
    plan["eligible"] = json!("f1>=q1*c1&&f2>=c2||f1>=c1&&f2>=q1*c2");
    let report = evaluate(&rows, plan).unwrap();
    assert_eq!(report.answer, "Rack Atlas, 35");
    assert_eq!(
        report.ledger["records"][0]["checks"][0][0],
        json!(["28", ">=", "27", true])
    );
    assert_eq!(
        report.ledger["records"][1]["checks"][1][1],
        json!(["23", ">=", "21", true])
    );
}

#[test]
fn incompatible_units_missing_or_repeated_fields_and_false_percentage_are_rejected() {
    for bad in [
        TRAYS[0].replace("28 mm", "28 cm"),
        TRAYS[0].replace("Across", "Distance"),
        TRAYS[0].replace("Across", "Down"),
        TRAYS[0].replace("Atlas", "Breeze"),
    ] {
        assert!(setup(SLOT, &[&bad, TRAYS[1], TRAYS[2]]).is_none(), "{bad}");
    }
    let rows = setup(SLOT, &TRAYS).unwrap();
    for (k, v) in [
        ("template", "{name} {score}%"),
        ("take", "q2"),
        ("eligible", "c3>=q2"),
        ("score", "c1"),
    ] {
        let mut plan = cards();
        plan[k] = json!(v);
        assert!(evaluate(&rows, plan).is_err());
    }
    for bad in ["q2+q1", "q2*q3-q2", "f1//q1+f2", "percent(f1,q1)"] {
        let mut plan = cards();
        plan["steps"][0] = json!(bad);
        assert!(evaluate(&rows, plan).is_err(), "{bad}");
    }
}
