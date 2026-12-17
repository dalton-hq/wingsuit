//! One formula runs identically over each row. The model cannot nominate
//! winners, supply output labels, omit a record or change individual scores.
use super::{Amount, Failure, Formula, Issue, Record, Records, Report, SCALE, Unit, Value, json};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::sources::reasoning) struct Plan {
    steps: Vec<String>,
    eligible: String,
    score: String,
    order: String,
    take: String,
    template: String,
}

pub(in crate::sources::reasoning) fn schema() -> Value {
    json!({
        "type":"object","additionalProperties":false,
        "properties":{
            "steps":{"type":"array","items":{"type":"string","pattern":r"^([a-z+*/%<>=!(), -]|[fcq][1-9][0-9]*)+$"}},
            "eligible":{"type":"string","pattern":r"^([a-z+*/%<>=!(), &|-]|[fcq][1-9][0-9]*)*$"},
            "score":{"type":"string","pattern":r"^[fc][1-9][0-9]*$"},
            "order":{"type":"string","enum":["lowest","highest"]},
            "take":{"type":"string","pattern":r"^(first|q[1-9][0-9]*)$"},
            "template":{"type":"string","pattern":r"^\{(name|title)\}( |, | \| )[$£€]?\{score\}%?$"}
        },
        "required":["steps","eligible","score","order","take","template"]
    })
}

struct Decision<'a> {
    record: &'a Record,
    score: Amount,
    passed: bool,
    evidence: Value,
}

impl Decision<'_> {
    fn render(&self, template: &str) -> Option<String> {
        let (label, rest) = if let Some(rest) = template.strip_prefix("{name}") {
            (&self.record.name, rest)
        } else {
            (&self.record.title, template.strip_prefix("{title}")?)
        };
        let (separator, tail) = rest.split_once("{score}")?;
        let symbol = separator
            .chars()
            .last()
            .filter(|s| matches!(s, '$' | '£' | '€'));
        let raw = symbol.map_or(separator, |s| separator.strip_suffix(s).unwrap());
        if !matches!(raw, " " | ", " | " | ")
            || !matches!(tail, "" | "%")
            || (tail == "%" && self.score.unit != Unit::Percent)
            || symbol.is_some_and(|s| self.score.unit != Unit::Currency(s))
        {
            return None;
        }
        Some(format!("{label}{separator}{}{tail}", self.score.display))
    }
}

impl Records {
    fn parser<'a>(&'a self, row: &'a Record, results: &'a [Amount], expr: &'a str) -> Formula<'a> {
        Formula {
            rest: expr,
            values: &row.values,
            results,
            x: None,
            questions: Some(&self.questions),
            issue: Issue::Syntax,
        }
    }

    fn calculate<'a>(&'a self, row: &'a Record, plan: &Plan) -> Result<Decision<'a>, Failure> {
        let mut results = vec![];
        for (i, expr) in plan.steps.iter().enumerate() {
            let mut parser = self.parser(row, &results, expr);
            let result = parser.expr(0, 0).ok_or(Failure(i + 1, parser.issue))?;
            if !parser.rest.trim().is_empty() || result.wrapped {
                return Err(Failure(i + 1, Issue::Syntax));
            }
            results.push(result);
        }
        let fail = || Failure(0, Issue::Ranking);
        let mut passed = plan.eligible.is_empty();
        let mut checks = vec![];
        if !passed {
            for alternatives in plan.eligible.split("||") {
                let mut holds = true;
                let mut tests = vec![];
                for clause in alternatives.split("&&") {
                    let mut parser = self.parser(row, &results, clause);
                    let test = parser.comparison(0).ok_or(Failure(0, parser.issue))?;
                    if test.rows == 0 || !parser.rest.trim().is_empty() {
                        return Err(fail());
                    }
                    tests.push(json!([test.left, test.op, test.right, test.matched]));
                    holds &= test.matched;
                }
                checks.push(json!(tests));
                passed |= holds;
            }
        }
        let score = self
            .parser(row, &results, "")
            .operand(&plan.score)
            .ok_or_else(fail)?
            .clone();
        if score.rows == 0 || score.wrapped {
            return Err(fail());
        }
        let steps = results
            .iter()
            .map(|s| json!([s.display, s.unit.label()]))
            .collect::<Vec<_>>();
        let evidence = json!({"name":row.name,"results":steps,"checks":checks,"passes":passed,"score":score.display,"unit":score.unit.label()});
        Ok(Decision {
            record: row,
            score,
            passed,
            evidence,
        })
    }

    pub(in crate::sources::reasoning) fn evaluate(&self, plan: &Plan) -> Result<Report, Failure> {
        if plan.steps.len() > 24
            || plan.steps.iter().map(String::len).sum::<usize>() + plan.eligible.len() > 2048
            || plan.eligible.matches("||").count() + plan.eligible.matches("&&").count() > 12
            || plan.template.len() > 80
        {
            return Err(Failure(0, Issue::Limit));
        }
        let fail = || Failure(0, Issue::Ranking);
        let take = if plan.take == "first" {
            1
        } else {
            let id = plan.take.strip_prefix('q').ok_or_else(fail)?;
            let count =
                super::super::resolve(&format!("v{id}"), &self.questions, &[]).ok_or_else(fail)?;
            if count.unit != Unit::Plain || count.scaled % SCALE != 0 {
                return Err(fail());
            }
            usize::try_from(count.scaled / SCALE).map_err(|_| fail())?
        };
        let mut rows = self
            .rows
            .iter()
            .map(|row| self.calculate(row, plan))
            .collect::<Result<Vec<_>, _>>()?;
        let first = rows.first().ok_or_else(fail)?;
        if rows.iter().any(|r| r.score.unit != first.score.unit) {
            return Err(fail());
        }
        let checks = rows.iter().map(|r| &r.evidence).collect::<Vec<_>>();
        let mut ledger = json!({"steps":plan.steps,"eligible":plan.eligible,"score":plan.score,
            "order":plan.order,"take":plan.take,"count":take,"template":plan.template,"records":checks});
        rows.retain(|r| r.passed);
        if !(1..=rows.len()).contains(&take) {
            return Err(fail());
        }
        rows.sort_by_key(|r| r.score.scaled);
        match plan.order.as_str() {
            "lowest" => {}
            "highest" => rows.reverse(),
            _ => return Err(fail()),
        }
        // No input-order tie break, including at the selection boundary.
        if rows
            .windows(2)
            .take(take)
            .any(|r| r[0].score.scaled == r[1].score.scaled)
        {
            return Err(fail());
        }
        ledger["passing_order"] = json!(rows.iter().map(|r| &r.record.name).collect::<Vec<_>>());
        let answer = rows
            .iter()
            .take(take)
            .map(|r| r.render(&plan.template))
            .collect::<Option<Vec<_>>>()
            .ok_or(Failure(0, Issue::Answer))?
            .join("\n");
        if answer.is_empty() || answer.chars().count() > 400 {
            return Err(Failure(0, Issue::Answer));
        }
        Ok(Report { answer, ledger })
    }
}
