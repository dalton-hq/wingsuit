use super::*;

#[test]
fn coverage_citations_have_only_one_index_namespace() {
    let source = json!({"question":"Plan it", "question_quantities":[],
       "documents":[{"source":"Rates","rows":[{"row":9,"text":"Bus 17 ramp",
         "quantities":[{"id":2,"token":"17"}]}]}]});
    let normalized: Value = serde_json::from_str(&rows_only(&source.to_string()).unwrap()).unwrap();
    assert_eq!(
        normalized,
        json!({"question":"Plan it",
        "documents":[{"source":"Rates","rows":[{"row":9,"text":"Bus 17 ramp"}]}]})
    );
    assert!(rows_only(r#"{"documents":[{}]}"#).is_none());
}

#[test]
fn confirm_the_problem_including_superseded_rows_before_optimizing() {
    let mut diff = terms();
    diff.changes[0].evidence += 1;
    assert!(reconcile(terms(), diff, None).is_none());
    let mut diff = terms();
    diff.label_row += 1;
    assert_eq!(reconcile(terms(), diff, Some(terms())), Some(terms()));
    let mut veto = terms();
    veto.status = Status::ExtraConstraint;
    assert!(reconcile(veto, terms(), Some(terms())).is_none());
    let mut one = terms();
    one.alphabetical = true;
    let mut two = terms();
    two.required.pop();
    assert!(reconcile(one, two, Some(terms())).is_none());
}

fn terms() -> Contract {
    Contract {
        status: Status::Eligible,
        document: 1,
        id_column: 1,
        cost_column: 2,
        required: vec!["lift".into(), "tent".into(), "sound".into()],
        changes: vec![
            Change {
                evidence: 7,
                exclude: true,
            },
            Change {
                evidence: 8,
                exclude: false,
            },
        ],
        layout: Layout::Lines,
        alphabetical: false,
        total: Total::After,
        label: "Due".into(),
        label_row: 9,
    }
}

fn sources() -> [String; 2] {
    [
        "Supplier Cost Services\nWest 4 lift sound tent\nEast 3 tent sound lift\nHill 5 lift tent\nBay 2 sound".into(),
        "We need lift, sound and tent.\nEast withdrew.\nWest now charges 10.\nPrint Due then the price.".into()
    ]
}

#[test]
fn computes_from_updates_and_input_order_without_model_solutions() {
    let docs = sources();
    let mut request = terms();
    request.normalize();
    let data = request.bind("", &docs).unwrap();
    let Solution::Unique(best) = minimum(&data.items, request.required.len()) else {
        panic!()
    };
    assert_eq!(
        request.render(&data, best).as_deref(),
        Some("Hill\nBay\nDue 7")
    );
    request.alphabetical = true;
    request.layout = Layout::Commas;
    request.total = Total::Before;
    assert_eq!(
        request.render(&data, best).as_deref(),
        Some("Due 7\nBay, Hill")
    );
    request.changes.clear();
    assert!(request.bind("", &docs).is_none());
    let mut docs = docs;
    docs[1] = "We need lift, sound and tent.\nPrint Due then the price.".into();
    request.label_row = 7;
    let data = request.bind("", &docs).unwrap();
    let Solution::Unique(best) = minimum(&data.items, request.required.len()) else {
        panic!()
    };
    assert_eq!(best.cost, 3);
}

#[test]
fn refuses_unverifiable_or_overwide_constraints_instead_of_reducing_them() {
    let bad = |mut req: Contract| {
        req.normalize();
        assert!(req.bind("", &sources()).is_none())
    };
    let mut a = terms();
    a.required.push("lighting".into());
    bad(a);
    let mut a = terms();
    a.changes[1].evidence = 7;
    bad(a);
    let mut a = terms();
    a.changes[0].evidence = 3;
    bad(a);
    let mut a = terms();
    a.label = "Balance".into();
    bad(a);
    let mut a = terms();
    a.required.push("Tent".into());
    bad(a);
    let mut a = terms();
    a.status = Status::ExtraConstraint;
    bad(a);
    let mut a = terms();
    a.id_column = 2;
    bad(a);
    let mut a = terms();
    a.required.resize(LIMIT + 1, "x".into());
    bad(a);
    let mut docs = sources();
    docs[0].push_str("\nExtra TBD sound");
    assert!(terms().bind("", &docs).is_none());
}

#[test]
fn generic_minimum_matches_exhaustive_search_including_overlap_and_ties() {
    let mut seed = 31337u32;
    let mut next = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed >> 12
    };
    for _ in 0..300 {
        let width = 1 + (next() as usize % 5);
        let full = (1 << width) - 1;
        let count = 1 + (next() as usize % 9);
        let items: Vec<_> = (0..count)
            .map(|_| Item {
                id: "",
                cost: 1 + next() % 8,
                mask: next() as usize & full,
            })
            .collect();
        let mut valid = Vec::new();
        for subset in 1u64..(1 << count) {
            let mut total = 0;
            let mut union = 0;
            for (k, item) in items.iter().enumerate() {
                if subset & (1 << k) != 0 {
                    total += item.cost;
                    union |= item.mask;
                }
            }
            if union == full {
                valid.push((total, subset));
            }
        }
        valid.sort_unstable();
        let expected = match valid.first() {
            None => Solution::Infeasible,
            Some((first, _)) if valid.get(1).is_some_and(|p| p.0 == *first) => Solution::Tied,
            Some(&(cost, chosen)) => Solution::Unique(Best {
                cost,
                chosen,
                tied: false,
            }),
        };
        assert_eq!(minimum(&items, width), expected);
    }
}
