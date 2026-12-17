//! Review evidence is reconstructed from the local calculation. A rejected
//! review can supply only a bounded category, never a free-text instruction.
use super::{Amount, Calculation, Deserialize, Value, json, resolve};

/// Show the exact substitutions at the chosen value, keeping the original
/// formulas alongside them. Never expand a model-proposed or unparsed step.
fn substitute(step: &str, values: &[Amount], earlier: &[Amount], x: &Amount) -> String {
    let mut out = String::new();
    let mut rest = step;
    while !rest.is_empty() {
        let n = rest.bytes().take_while(u8::is_ascii_alphanumeric).count();
        if n == 0 {
            let c = rest.chars().next().expect("nonempty");
            out.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let (name, tail) = rest.split_at(n);
        rest = tail;
        let value = if name == "x" {
            Some(x)
        } else {
            resolve(name, values, earlier)
        };
        match value {
            Some(v) if v.scaled < 0 => out.push_str(&format!("({})", v.display)),
            Some(v) => out.push_str(&v.display),
            None => out.push_str(name),
        }
    }
    out
}

/// The provenance of the final search comparison includes the bound and
/// only the chosen branches. A score computed but omitted from that
/// comparison cannot make a record appear to have participated.
pub(super) fn search(steps: &[String], values: &[Amount], calc: &Calculation) -> Value {
    let Some((x, earlier)) = calc.results.split_last() else {
        return Value::Null;
    };
    let mut resolved = vec![];
    for (i, expr) in steps.iter().take(earlier.len()).enumerate() {
        let applied = substitute(expr, values, &earlier[..i], x);
        resolved.push(json!([format!("c{}", i + 1), applied, earlier[i].display]));
    }
    let rows = |mask: u128| {
        (0..128)
            .filter(|i| mask & (1u128 << i) != 0)
            .map(|i| format!("r{}", i + 1))
            .collect::<Vec<_>>()
    };
    let catalog = values.iter().fold(0, |mask, v| mask | v.rows);
    json!({"at_x": x.display, "resolved":resolved,
        "decision_rows": rows(x.rows), "other_numeric_rows":rows(catalog & !x.rows)})
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Topic {
    #[default]
    None,
    Inputs,
    Coverage,
    Rule,
    Units,
    Objective,
    Fields,
    Other,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Audit {
    verdict: String,
    reason: String,
    #[serde(default)]
    topic: Topic,
}

pub(super) fn schema() -> Value {
    json!({"type":"object","properties":{
        "verdict":{"type":"string","enum":["verified","reject","format"]},
        "reason":{"type":"string","pattern":r"^[^ \t\n\r].*$","description":"Give a short concrete reason for every verdict, even verified."},
        "topic":{"type":"string","enum":["none","inputs","coverage","rule","units","objective","fields","other"]}
    },"required":["verdict","reason","topic"],"additionalProperties":false})
}

impl Audit {
    pub(super) fn verified(&self) -> bool {
        self.verdict == "verified" && self.topic == Topic::None && !self.reason.trim().is_empty()
    }

    pub(super) fn trace(&self) -> Value {
        let status = if self.verified() {
            "verified"
        } else if self.verdict == "format" {
            "format"
        } else {
            "reject"
        };
        json!({"status":status, "topic":format!("{:?}",self.topic)})
    }

    /// Record plans use the same formula across every source row, including
    /// discarded candidates. No review text becomes part of the next prompt.
    pub(super) fn record_correction(&self) -> &'static str {
        if self.verdict == "format" || self.topic == Topic::Fields {
            return "Keep the row formula. Recheck the requested count, title versus name, separator and symbols in the output.";
        }
        match self.topic {
            Topic::Inputs => {
                "Check each f ID against its source column and each q ID against the correct phrase, especially repeated quantities."
            }
            Topic::Coverage | Topic::Rule => {
                "Rebuild the common formula and eligibility expression. Include every adjustment and every permitted alternative."
            }
            Topic::Units => {
                "Recheck units, common scales and the order of arithmetic. Compare measurements in the same unit."
            }
            Topic::Objective => {
                "Check the requested score, order, eligibility and count against the final instructions."
            }
            _ => {
                "Rebuild the formula and selection from the original question. Verify all constraints and fields independently."
            }
        }
    }

    pub(super) fn correction(&self) -> &'static str {
        if self.verdict == "format" {
            return "The calculation checked out but the answer format failed. Return just the requested values in order. Omit explanations, labels and other items. Include required units.";
        }
        match self.topic {
            Topic::Inputs => {
                "Match each operand to its exact source cell. Check repeated values, markers, column order and later revisions."
            }
            Topic::Coverage => {
                "Rebuild each eligible record explicitly with separate expressions. Include them all in the final comparison. Apply documented exclusions only."
            }
            Topic::Rule => {
                "Express each adjustment with its correct sign, scope and threshold. Use if for each relevant condition, including known records."
            }
            Topic::Units => {
                "Check units and timing. Use the indexed converted values and distinguish simultaneous from sequential work."
            }
            Topic::Objective => {
                "Recheck the objective and bound, strict versus inclusive comparison, and every expression affected by the unknown."
            }
            Topic::Fields => {
                "Derive all requested fields at the same result and cite their correct IDs in the requested order."
            }
            Topic::None | Topic::Other => {
                "An independent check rejected the proposed answer. Recompute with all constraints. Check every alternative and include all requested values."
            }
        }
    }
}
