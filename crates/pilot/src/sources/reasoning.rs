//! Derived figures must have a reproducible calculation. Only values
//! extracted locally from verified documents and earlier results can be
//! operands. No model-supplied expression is executed as code.
use super::{Source, confidential};
use crate::{agent::AgentCtx, drive::destination, step::StepOutcome};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

mod presentation;
mod ranking;
mod records;
#[cfg(test)]
mod regression;
mod review;
mod units;
use ranking::Ranking;
use units::Unit;

const INVALID: &str = "I couldn't verify the calculation against the documents.";
const SCALE: i128 = 10_000;

pub(crate) fn needed(question: &str) -> bool {
    let q = crate::text::words(question);
    if records::quantitative_order(question) {
        return true;
    }
    // Quantity bounds can be the objective even without "how many".
    // Match whole words so a filename or a larger word is not a cue.
    if q.split_whitespace()
        .any(|w| matches!(w, "fewest" | "cheapest" | "priciest" | "savings"))
    {
        return true;
    }
    [
        "how many ",
        "how much ",
        "how long ",
        "how far ",
        "what fraction ",
        "what percentage ",
        "minutes to ",
        "time to spare",
        "time left",
        "difference in ",
        "how early ",
        "how late ",
        "price difference",
        "cost difference",
        "the minimum ",
        "the maximum ",
        "minimum number",
        "maximum number",
        "least expensive",
        "most affordable",
        "costs less",
        "costs more",
        "cost per ",
        "budget left",
    ]
    .iter()
    .any(|p| q.contains(p))
}

#[derive(Clone)]
struct Amount {
    scaled: i128,
    display: String,
    unit: Unit,
    // The catalog is capped at 128 inputs. One provenance bit per numeric
    // row ties a score to its source independently of the displayed label.
    rows: u128,
    label: Option<Arc<str>>,
    equivalent_of: Option<usize>,
    varies: bool,
    // A clock can wrap for elapsed-time calculations, but a same-day
    // ordered comparison must not silently compare different days.
    wrapped: bool,
}

fn decimal(x: i128) -> String {
    let n = x.unsigned_abs();
    let scale = SCALE as u128;
    let mut s = format!(
        "{}{}.{:04}",
        if x < 0 { "-" } else { "" },
        n / scale,
        n % scale
    );
    while s.ends_with('0') {
        s.pop();
    }
    s.trim_end_matches('.').to_owned()
}

fn magnitude(token: &str, next: Option<&str>) -> Option<(i128, bool, String)> {
    if token.starts_with('(') && token.ends_with(')') {
        // Accounting negatives and ordinary parentheses are ambiguous.
        return None;
    }
    let text = token
        .trim_end_matches(['.', ',', ';', '!', '?'])
        .trim_matches(['[', ']', '"'])
        .trim_start_matches(['$', '€', '£'])
        .to_ascii_lowercase();
    const SMALL: [&str; 21] = [
        "zero",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
        "twenty",
    ];
    if let Some(i) = SMALL.iter().position(|w| *w == text) {
        return Some((i as i128 * SCALE, false, i.to_string()));
    }
    if let Some((hours, minutes)) = text.split_once(':') {
        let suffix = if minutes.ends_with("pm") || minutes.ends_with("am") {
            &minutes[minutes.len() - 2..]
        } else {
            next.unwrap_or("").trim_matches([',', '.', ';'])
        };
        let minutes = minutes
            .strip_suffix("pm")
            .or_else(|| minutes.strip_suffix("am"))
            .unwrap_or(minutes);
        if !matches!(hours.len(), 1 | 2)
            || minutes.len() != 2
            || !hours
                .bytes()
                .chain(minutes.bytes())
                .all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let mut h = hours.parse::<i128>().ok()?;
        let m = minutes.parse::<i128>().ok()?;
        if h > 23 || m >= 60 {
            return None;
        }
        if suffix.eq_ignore_ascii_case("pm") || suffix.eq_ignore_ascii_case("am") {
            if !(1..=12).contains(&h) {
                return None;
            }
            h = h % 12
                + if suffix.eq_ignore_ascii_case("pm") {
                    12
                } else {
                    0
                };
        }
        return Some(((h * 60 + m) * SCALE, true, format!("{h:02}:{m:02}")));
    }
    // A numeric cell can carry a footnote marker. Keep the original row
    // including its annotation in the model's input. Only the numeric part
    // becomes an operand. Never interpret a formula embedded in a cell.
    let raw = text.strip_suffix(['*', '†', '‡']).unwrap_or(&text);
    let raw = raw.strip_suffix('%').unwrap_or(raw);
    let sign = if raw.starts_with(['-', '−']) { -1 } else { 1 };
    let abs = raw.strip_prefix(['-', '+', '−']).unwrap_or(raw);
    let (int, frac) = abs.split_once('.').unwrap_or((abs, ""));
    if (int.is_empty() && frac.is_empty())
        || frac.len() > 4
        || !frac.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    if int.contains(',')
        && int.split(',').enumerate().any(|(i, s)| {
            if i == 0 {
                !(1..=3).contains(&s.len())
            } else {
                s.len() != 3
            }
        })
    {
        return None;
    }
    let digits = if int.is_empty() {
        "0".into()
    } else {
        int.replace(',', "")
    };
    if digits.len() > 15 || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let value =
        (digits.parse::<i128>().ok()? * SCALE + format!("{frac:0<4}").parse::<i128>().ok()?) * sign;
    Some((value, false, decimal(value)))
}

fn catalog(docs: &[Source], bodies: &[String]) -> Option<(Vec<Amount>, Vec<Value>)> {
    indexed(docs, bodies, None)
}

fn indexed(
    docs: &[Source],
    bodies: &[String],
    parameters: Option<&str>,
) -> Option<(Vec<Amount>, Vec<Value>)> {
    if docs.is_empty() || docs.len() > 4 || docs.len() != bodies.len() {
        return None;
    }
    let mut values = vec![];
    let mut records = vec![];
    let mut row_id = 0;
    // Preserve every original row ID. User-specified numerical constraints
    // are indexed last and never get a record label they could win by.
    let sources = docs
        .iter()
        .zip(bodies)
        .map(|(doc, body)| (doc.full_name(), body.as_str(), false));
    for (name, body, parameters_only) in
        sources.chain(parameters.map(|s| ("User parameters".into(), s, true)))
    {
        let mut lines = vec![];
        for row in body.lines() {
            let mut words = row.split_whitespace().peekable();
            let mut ids = vec![];
            let label = if parameters_only {
                None
            } else {
                ranking::label(row)
            };
            let mut column = 0;
            while let Some(word) = words.next() {
                column += 1;
                let next = words.peek().copied();
                let Some((scaled, clock, display)) = magnitude(word, next) else {
                    // Keep the position and annotation of a missing value
                    // without ever offering it as a numeric operand.
                    if word.starts_with('?') {
                        ids.push(format!("column {column}: {word} (unknown)"));
                    }
                    continue;
                };
                if values.len() >= 128 {
                    return None;
                }
                let unit = Unit::read(word, next, clock);
                let id = values.len() + 1;
                let tag = if word.ends_with(['*', '†', '‡']) {
                    format!(" [{word}]")
                } else {
                    String::new()
                };
                ids.push(
                    format!("v{id}={display} {}{tag}", unit.label())
                        .trim_end()
                        .to_owned(),
                );
                values.push(Amount {
                    scaled,
                    unit,
                    display,
                    rows: 1u128 << row_id,
                    label: label.clone(),
                    equivalent_of: None,
                    varies: false,
                    wrapped: false,
                });
                if values.len() < 128
                    && let Some((scaled, unit)) = unit.equivalent(scaled)
                {
                    let display = decimal(scaled);
                    let name = if unit == Unit::Plain {
                        "ratio"
                    } else {
                        unit.label()
                    };
                    ids.push(format!(
                        "v{}={display} {name} (same quantity as v{id})",
                        values.len() + 1
                    ));
                    values.push(Amount {
                        scaled,
                        unit,
                        display,
                        rows: 1u128 << row_id,
                        label: label.clone(),
                        equivalent_of: Some(id),
                        varies: false,
                        wrapped: false,
                    });
                }
            }
            if ids.iter().any(|s| s.starts_with('v')) {
                row_id += 1;
                lines.push(json!([row,ids,{"row":format!("r{row_id}"),"label":label.as_deref()}]));
            } else {
                lines.push(json!([row, ids]));
            }
        }
        records.push(json!({"name":name,"rows":lines}));
    }
    Some((values, records))
}

fn combine(a: &Amount, op: &str, b: &Amount) -> Option<Amount> {
    let (x, y) = (a.scaled, b.scaled);
    let unit = a.unit.combine(op, b.unit)?;
    let clock = unit == Unit::Clock;
    let exact = |x: i128, y: i128| {
        (x.checked_rem(y) == Some(0))
            .then(|| x.checked_div(y))
            .flatten()
    };
    let scaled = match op {
        "+" => x.checked_add(y)?,
        "-" => x.checked_sub(y)?,
        "*" => exact(x.checked_mul(y)?, SCALE)?,
        "/" => exact(x.checked_mul(SCALE)?, y)?,
        "percent" if y > 0 => exact(x.checked_mul(100 * SCALE)?, y)?,
        "//" if x >= 0 && y > 0 => (x / y).checked_mul(SCALE)?,
        "ceildiv" if x >= 0 && y > 0 => (x / y + i128::from(x % y != 0)).checked_mul(SCALE)?,
        "until" => (y - x).rem_euclid(1440 * SCALE),
        "%" if x >= 0 && y > 0 => x % y,
        "min" => x.min(y),
        "max" => x.max(y),
        _ => return None,
    };
    let wrapped = clock && (a.wrapped || b.wrapped || !(0..1440 * SCALE).contains(&scaled));
    let scaled = if clock {
        if scaled % SCALE != 0 || !(-1440 * SCALE..2880 * SCALE).contains(&scaled) {
            return None;
        }
        scaled.rem_euclid(1440 * SCALE)
    } else {
        scaled
    };
    let display = if clock {
        format!("{:02}:{:02}", scaled / SCALE / 60, scaled / SCALE % 60)
    } else {
        decimal(scaled)
    };
    Some(Amount {
        scaled,
        unit,
        display,
        rows: a.rows | b.rows,
        label: None,
        equivalent_of: None,
        varies: a.varies || b.varies,
        wrapped,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    steps: Vec<String>,
    #[serde(rename = "template", alias = "answer")]
    answer: String,
}

fn resolve<'a>(id: &str, values: &'a [Amount], results: &'a [Amount]) -> Option<&'a Amount> {
    let list = if id.starts_with('v') {
        values
    } else if id.starts_with('c') {
        results
    } else {
        return None;
    };
    let n = id[1..].parse::<usize>().ok()?;
    if n.to_string() != id[1..] {
        return None;
    }
    list.get(n.checked_sub(1)?)
}

/// A small arithmetic grammar. Only the catalog and previous steps can
/// supply operands. The sole free variable is scoped to a bounded search.
/// Both branches of a conditional must be valid, including unused IDs.
struct Formula<'a> {
    rest: &'a str,
    values: &'a [Amount],
    results: &'a [Amount],
    x: Option<&'a Amount>,
    // A record formula can address only its own fields and question inputs.
    questions: Option<&'a [Amount]>,
    issue: Issue,
}

impl<'a> Formula<'a> {
    fn operand(&self, id: &str) -> Option<&'a Amount> {
        let Some(queries) = self.questions else {
            return resolve(id, self.values, self.results);
        };
        if id.starts_with('c') {
            return resolve(id, &[], self.results);
        }
        let (prefix, suffix) = id.split_at_checked(1)?;
        let inputs = match prefix {
            "q" => queries,
            "f" => self.values,
            _ => return None,
        };
        resolve(&format!("v{suffix}"), inputs, &[])
    }

    fn compatible(&self, a: Unit, b: Unit) -> bool {
        if self.questions.is_some() {
            a == b
        } else {
            a.compatible(b)
        }
    }

    fn eat(&mut self, token: &str) -> bool {
        if let Some(tail) = self.rest.trim_start().strip_prefix(token) {
            self.rest = tail;
            true
        } else {
            false
        }
    }

    fn name(&mut self) -> Option<&'a str> {
        let s = self.rest.trim_start();
        let end = s
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(s.len());
        self.rest = &s[end..];
        (end != 0).then_some(&s[..end])
    }

    fn comparison(&mut self, depth: usize) -> Option<Comparison> {
        let a = self.expr(depth, 0)?;
        let op = ["<=", ">=", "==", "!=", "<", ">", "="]
            .into_iter()
            .find(|op| self.eat(op))?;
        let b = self.expr(depth, 0)?;
        if !self.compatible(a.unit, b.unit) {
            self.issue = Issue::Units;
            return None;
        }
        let (left, right) = (a.scaled, b.scaled);
        let matched = match op {
            "<=" => left <= right,
            ">=" => left >= right,
            "<" => left < right,
            ">" => left > right,
            "!=" => left != right,
            _ => left == right,
        };
        Some(Comparison {
            matched,
            varies: a.varies || b.varies,
            rows: a.rows | b.rows,
            left: a.display,
            op,
            right: b.display,
        })
    }

    fn atom(&mut self, depth: usize) -> Option<Amount> {
        if self.eat("-") {
            let mut a = self.expr(depth, 3)?;
            if a.unit == Unit::Clock {
                return None;
            }
            a.scaled = a.scaled.checked_neg()?;
            a.display = decimal(a.scaled);
            return Some(a);
        }
        if self.eat("(") {
            let a = self.expr(depth, 0)?;
            return self.eat(")").then_some(a);
        }
        let name = self.name()?;
        if !self.eat("(") {
            return if name == "x" {
                self.x.cloned()
            } else {
                let item = self.operand(name).cloned();
                if item.is_none() {
                    self.issue = if name.starts_with(|c: char| c.is_ascii_digit()) {
                        Issue::Literal
                    } else if name.starts_with(['v', 'c', 'f', 'q']) {
                        Issue::Reference
                    } else {
                        Issue::Syntax
                    };
                }
                item
            };
        }
        let mut a = match name {
            "positive" => {
                let mut value = self.expr(depth, 0)?;
                if value.unit == Unit::Clock {
                    self.issue = Issue::Units;
                    return None;
                }
                value.scaled = value.scaled.max(0);
                value.display = decimal(value.scaled);
                value
            }
            "if" => {
                let test = self.comparison(depth)?;
                self.eat(",").then_some(())?;
                let yes = self.expr(depth, 0)?;
                self.eat(",").then_some(())?;
                let no = self.expr(depth, 0)?;
                if !self.compatible(yes.unit, no.unit) {
                    self.issue = Issue::Units;
                    return None;
                }
                let mut chosen = if test.matched { yes } else { no };
                chosen.rows |= test.rows;
                chosen.varies |= test.varies;
                chosen
            }
            "sum" | "min" | "max" | "ceildiv" | "until" | "percent" => {
                let op = if name == "sum" { "+" } else { name };
                let a = self.expr(depth, 0)?;
                self.eat(",").then_some(())?;
                let b = self.expr(depth, 0)?;
                self.apply(&a, op, &b)?
            }
            _ => return None,
        };
        if matches!(name, "sum" | "min" | "max") {
            let op = if name == "sum" { "+" } else { name };
            while self.eat(",") {
                let b = self.expr(depth, 0)?;
                a = self.apply(&a, op, &b)?;
            }
        }
        self.eat(")").then_some(a)
    }

    fn apply(&mut self, a: &Amount, op: &str, b: &Amount) -> Option<Amount> {
        if self.questions.is_some() && !a.unit.record_operation(op, b.unit) {
            self.issue = Issue::Units;
            return None;
        }
        let value = combine(a, op, b);
        if value.is_none() {
            self.issue = if a.unit.combine(op, b.unit).is_none() {
                Issue::Units
            } else {
                Issue::Arithmetic
            };
        }
        value
    }

    fn expr(&mut self, depth: usize, precedence: u8) -> Option<Amount> {
        if depth > 12 {
            return None;
        }
        let mut a = self.atom(depth + 1)?;
        while let Some((op, priority)) = [
            ("//", 2),
            ("/", 2),
            ("*", 2),
            ("%", 2),
            ("ceildiv", 2),
            ("+", 1),
            ("-", 1),
            ("min", 1),
            ("max", 1),
            ("until", 1),
        ]
        .into_iter()
        .find(|(op, priority)| *priority > precedence && self.eat(op))
        {
            let b = self.expr(depth + 1, priority)?;
            a = self.apply(&a, op, &b)?;
        }
        Some(a)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Issue {
    Syntax,
    Reference,
    Literal,
    Arithmetic,
    Units,
    Search,
    Ranking,
    Answer,
    Limit,
}

#[derive(Debug)]
struct Failure(usize, Issue);

impl Failure {
    fn correction(&self) -> String {
        let message = match self.1 {
            Issue::Syntax => {
                "Use the supported formula syntax and arity. No assignments. Use positive(expr) for a zero floor."
            }
            Issue::Reference => {
                "Each array entry is a bare expression. Its position determines the c ID. The first expression has no earlier results. Use only listed v IDs and strictly earlier c IDs."
            }
            Issue::Literal => {
                "Use only v IDs and earlier c IDs. Write v1+v1 to count a value twice and positive(expr) for a zero floor. For a constrained choice use highest_if or lowest_if with a bound. Never use sentinel values."
            }
            Issue::Units => {
                "Match units. Use listed equivalent v IDs. Offset clocks only by explicit minutes. Use until(start,end) for elapsed minutes."
            }
            Issue::Arithmetic => {
                "Avoid rounding or division by zero. Use ceildiv for whole units rounded up, // for whole units rounded down."
            }
            Issue::Search => {
                "Use first or last as the final step with a listed whole bound v ID and one comparison depending on x. Check feasibility and strictness."
            }
            Issue::Ranking => {
                "End with lowest or highest for row:score pairs. For a common limit use lowest_if or highest_if with one bound then row:score:measurement triples. Use two or more rows, each with its own IDs, and a unique winner."
            }
            Issue::Answer => {
                "Supply a nonempty template with braces around each figure's ID. Make a separate step for each derived figure, including clock times. Cite each by its c ID, including the chosen count for a search. No literal numbers or times."
            }
            Issue::Limit => {
                "Shorten the plan. Use no more than 24 steps or 2048 formula characters."
            }
        };
        if self.0 == 0 {
            message.into()
        } else {
            format!("Step c{} failed. {message}", self.0)
        }
    }
}

struct Comparison {
    matched: bool,
    varies: bool,
    rows: u128,
    left: String,
    op: &'static str,
    right: String,
}

impl Comparison {
    fn evidence(&self, x: &Amount) -> Value {
        json!({"x":x.display,"comparison":[self.left,self.op,self.right],"holds":self.matched})
    }
}

struct Calculation {
    results: Vec<Amount>,
    search: Option<Value>,
    ranking: Option<Ranking>,
}

/// Evaluate in objective order. Return all intermediate figures at the
/// same witness, with a local record of the immediately preceding failure.
fn calculate(steps: &[String], values: &[Amount]) -> Result<Calculation, Failure> {
    let mut formulas = steps;
    let mut search = None;
    let mut rank = None;
    if let Some((last, rest)) = steps.split_last()
        && let Some((function, args)) = last.split_once('(')
    {
        let function = function.trim();
        if matches!(function, "first" | "last") {
            let fail = || Failure(steps.len(), Issue::Search);
            let (id, condition) = args
                .strip_suffix(')')
                .and_then(|s| s.split_once(','))
                .ok_or_else(fail)?;
            let limit = resolve(id.trim(), values, &[]).ok_or_else(fail)?;
            if limit.unit == Unit::Clock
                || limit.scaled % SCALE != 0
                || !(0..=4096 * SCALE).contains(&limit.scaled)
            {
                return Err(fail());
            }
            search = Some((limit, condition));
            formulas = rest;
        } else if matches!(function, "lowest" | "highest" | "lowest_if" | "highest_if") {
            rank = Some((
                args.strip_suffix(')')
                    .ok_or(Failure(steps.len(), Issue::Ranking))?,
                function.starts_with("highest"),
                function.ends_with("_if"),
            ));
            formulas = rest;
        }
    }
    let descending = steps.last().is_some_and(|step| step.starts_with("last"));
    let high = search.map_or(0, |(a, _)| a.scaled / SCALE);
    let mut rejected = None;
    for index in 0..=high {
        let scaled = if descending { high - index } else { index } * SCALE;
        let x = search.map(|(bound, _)| Amount {
            scaled,
            display: decimal(scaled),
            unit: bound.unit,
            rows: bound.rows,
            label: None,
            equivalent_of: None,
            varies: true,
            wrapped: false,
        });
        let mut results = Vec::with_capacity(steps.len());
        for (i, formula) in formulas.iter().enumerate() {
            let mut parser = Formula {
                rest: formula,
                values,
                results: &results,
                x: x.as_ref(),
                questions: None,
                issue: Issue::Syntax,
            };
            let value = parser.expr(0, 0).ok_or(Failure(i + 1, parser.issue))?;
            if !parser.rest.trim().is_empty() {
                return Err(Failure(i + 1, Issue::Syntax));
            }
            results.push(value);
        }
        let mut evidence = None;
        if let (Some(mut x), Some((_, predicate))) = (x, search) {
            let mut parser = Formula {
                rest: predicate,
                values,
                results: &results,
                x: Some(&x),
                questions: None,
                issue: Issue::Search,
            };
            let test = parser
                .comparison(0)
                .ok_or(Failure(steps.len(), parser.issue))?;
            if !test.varies || !parser.rest.trim().is_empty() {
                return Err(Failure(steps.len(), Issue::Search));
            }
            if !test.matched {
                rejected = Some((x, test));
                continue;
            }
            evidence = Some(json!({"selected":test.evidence(&x),
                "prior_failures":index,
                "nearest_rejected":rejected.map(|(prior,test)|test.evidence(&prior))}));
            x.rows |= test.rows;
            results.push(x);
        }
        let ranking = if let Some((args, descending, filtered)) = rank {
            let ranked = Ranking::build(args, descending, filtered, values, &results)
                .ok_or(Failure(steps.len(), Issue::Ranking))?;
            results.push(ranked.best().clone());
            Some(ranked)
        } else {
            None
        };
        return Ok(Calculation {
            results,
            search: evidence,
            ranking,
        });
    }
    Err(Failure(steps.len(), Issue::Search))
}

/// Recognize a direct conversion of a specific source measurement. Only an
/// already indexed equivalent of that very measurement can replace it. A
/// coincidentally equal source value is not evidence for a conversion.
fn bind_conversions(formula: &str, values: &[Amount]) -> String {
    fn token(s: &str) -> (&str, &str) {
        s.split_at(
            s.find(|c: char| !c.is_ascii_alphanumeric())
                .unwrap_or(s.len()),
        )
    }
    let mut out = String::new();
    let mut rest = formula;
    while let Some(c) = rest.chars().next() {
        if !c.is_ascii_alphanumeric() {
            out.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let (first, tail) = token(rest);
        let converted = (|| {
            let left = out.trim_end();
            if !left.is_empty() && !left.ends_with(['(', ',', '+', '-', '=', '<', '>']) {
                return None;
            }
            let op = tail.trim_start().chars().next()?;
            if !matches!(op, '*' | '/') {
                return None;
            }
            let (second, after) = token(tail.trim_start()[1..].trim_start());
            if second.is_empty() || after.starts_with(['.', '_']) {
                return None;
            }
            let (id, factor) = if first.starts_with('v') {
                (first, second)
            } else if op == '*' {
                (second, first)
            } else {
                return None;
            };
            let source = resolve(id, values, &[])?;
            let index = id.strip_prefix('v')?.parse::<usize>().ok()?;
            let (at, alias) = values
                .iter()
                .enumerate()
                .find(|(_, a)| a.equivalent_of == Some(index))?;
            let (a, b) = if op == '*' {
                (alias.scaled, source.scaled)
            } else {
                (source.scaled, alias.scaled)
            };
            (a.checked_rem(b) == Some(0) && a.checked_div(b)?.to_string() == factor)
                .then_some((at + 1, after))
        })();
        if let Some((id, after)) = converted {
            out.push_str(&format!("v{id}"));
            rest = after;
        } else {
            out.push_str(first);
            rest = tail;
        }
    }
    out
}

/// Handle an occasionally transcribed unit rate or scale factor. Never
/// evaluate the literal. Replace it with the sole matching operand in the
/// catalog. An absent, ambiguous or partly matched number stays invalid.
fn bind_factors(formula: &str, values: &[Amount]) -> String {
    let mut out = String::with_capacity(formula.len());
    let mut rest = formula;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        let (prefix, digits) = rest.split_at(start);
        let end = digits
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(digits.len());
        let (number, suffix) = digits.split_at(end);
        out.push_str(prefix);
        let left = out.trim_end();
        let right = suffix.trim_start();
        let factor = (left.ends_with(['*', '/']) || right.starts_with(['*', '/']))
            && (left.is_empty() || left.ends_with(['*', '/', '(', '+', '-', ',']))
            && (right.is_empty() || right.starts_with(['*', '/', ')', '+', '-', ',']));
        let mut candidates = values
            .iter()
            .enumerate()
            .filter(|(_, a)| a.unit != Unit::Clock && a.display == number);
        if factor
            && let Some((i, _)) = candidates.next()
            && candidates.next().is_none()
        {
            out.push('v');
            out.push_str(&(i + 1).to_string());
        } else {
            out.push_str(number);
        }
        rest = suffix;
    }
    out.push_str(rest);
    out
}

struct Report {
    answer: String,
    ledger: Value,
}

#[cfg(test)]
fn evaluate(plan: &Plan, values: &[Amount], question: &str) -> Result<Report, Failure> {
    evaluate_scalar(plan, values, question, None)
}

fn evaluate_scalar(
    plan: &Plan,
    values: &[Amount],
    question: &str,
    writing: Option<&[String]>,
) -> Result<Report, Failure> {
    if plan.steps.len() > 24 || plan.steps.iter().map(String::len).sum::<usize>() > 2048 {
        return Err(Failure(0, Issue::Limit));
    }
    let steps = plan
        .steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            // Some translations repeat the implicit result ID. It is a
            // label only if it matches this exact array position. Never
            // install an assignment or let the RHS refer to itself.
            let step = step.trim().to_ascii_lowercase();
            let rhs = step
                .strip_prefix(&format!("c{}", i + 1))
                .and_then(|s| s.trim_start().strip_prefix('='))
                .unwrap_or(&step)
                .trim_start();
            bind_factors(&bind_conversions(rhs, values), values)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>();
    if steps.iter().map(String::len).sum::<usize>() > 2048 {
        return Err(Failure(0, Issue::Limit));
    }
    let calc = calculate(&steps, values)?;
    if let Some(bodies) = writing
        && !verified_fields(&plan.answer, bodies, &steps, values, &calc)
    {
        return Err(Failure(0, Issue::Answer));
    }
    let answer = fill(plan, values, &calc, question).ok_or(Failure(0, Issue::Answer))?;
    // Only fully parsed grammar and locally evaluated results reach review.
    // Never forward rejected model text, free-form reasoning or error detail.
    let rows = steps
        .iter()
        .zip(&calc.results)
        .enumerate()
        .map(|(i, (step, result))| {
            json!([
                format!("c{}", i + 1),
                step,
                result.display,
                result.unit.label()
            ])
        })
        .collect::<Vec<_>>();
    let mut ledger = json!({"steps":rows,"search":calc.search,"ranking":calc.ranking.as_ref().map(Ranking::ledger)});
    if calc.search.is_some() {
        ledger["decision"] = review::search(&steps, values, &calc);
    }
    Ok(Report { answer, ledger })
}

#[cfg(test)]
fn render(plan: &Plan, values: &[Amount], question: &str) -> Option<String> {
    evaluate(plan, values, question)
        .ok()
        .map(|report| report.answer)
}

fn fill(plan: &Plan, values: &[Amount], calc: &Calculation, question: &str) -> Option<String> {
    if plan.answer.len() > 800 || plan.answer.contains(char::is_control) {
        return None;
    }
    let results = &calc.results;
    let words = crate::text::words(question);
    let bare_numbers = presentation::bare_numbers(question);
    let show_minutes = !bare_numbers
        && words
            .split_whitespace()
            .any(|w| matches!(w, "minutes" | "minute" | "mins"))
        && ![
            "digits",
            "numbers only",
            "just the numbers",
            "no units",
            "without units",
            "numeric only",
            "no labels",
        ]
        .iter()
        .any(|term| words.contains(term));
    let mut out = String::new();
    let mut rest = plan.answer.as_str();
    let mut cited = false;
    let mut computed = false;
    let mut terminal = false;
    let mut fields = vec![];
    let plain = |s: &str| !s.contains(|c: char| c.is_numeric() || c == '}');
    while let Some((text, after)) = rest.split_once('{') {
        // Adjacent slots, decimal punctuation and literal signs can turn
        // two real values into a different, unverified quantity.
        if !plain(text)
            || text
                .trim_end_matches(['$', '£', '€'])
                .ends_with(['-', '+', '−'])
            || (cited && (text.is_empty() || matches!(text, "." | "," | ":" | "/")))
        {
            return None;
        }
        let (id, tail) = after.split_once('}')?;
        let (display, unit) =
            if let Some(slot) = calc.ranking.as_ref().and_then(|ranking| ranking.slot(id)) {
                terminal = true;
                computed = true;
                slot
            } else {
                let amount = resolve(id, values, results)?;
                terminal |= id == format!("c{}", results.len());
                (amount.display.as_str(), amount.unit)
            };
        out.push_str(text);
        out.push_str(display);
        fields.push((display, unit));
        if show_minutes
            && unit == Unit::Minutes
            && (id.starts_with('c') || id == "margin")
            && (text.is_empty() || text.trim_end().ends_with([',', ';', '|', '–', '—']))
            && (tail.trim().is_empty() || tail.trim_start().starts_with([',', ';', '|']))
        {
            out.push_str(if display == "1" {
                " minute"
            } else {
                " minutes"
            });
        }
        cited = true;
        computed |= id.starts_with('c');
        rest = tail;
    }
    if !plain(rest)
        || !cited
        || (!results.is_empty() && !computed)
        || ((calc.search.is_some() || calc.ranking.is_some()) && !terminal)
    {
        return None;
    }
    out.push_str(rest);
    let answer = out.trim();
    if answer.is_empty() || answer.chars().count() > 400 || confidential(answer) {
        return None;
    }
    // Local clients may not enforce the schema. Project already validated
    // scalar slots in their original order before the independent review.
    if bare_numbers && fields.iter().all(|(_, unit)| *unit == Unit::Plain) && calc.ranking.is_none()
    {
        let digits = fields
            .iter()
            .map(|(s, _)| *s)
            .collect::<Vec<_>>()
            .join(", ");
        return (digits.len() <= 400 && !confidential(&digits)).then_some(digits);
    }
    Some(answer.to_owned())
}

fn plan_schema(question: &str) -> Value {
    // The serialized property order also determines generation order for
    // constrained decoders. Allocate result IDs before asking for citations.
    let mut schema = json!({
        "type":"object",
        "properties":{
            "steps":{"type":"array",
            "description":"Ordered expressions. Step 1 uses only source v IDs and possibly x. Each subsequent step can also reference earlier steps. Only the final search step binds x.",
            "items":{
                "type":"string",
                "description":"One bare expression without a result label. Its array position gives its c ID. A ranked answer requires a final ranking expression.",
                "pattern":r"^([vcr][1-9][0-9]*|x|[+*/%(),: -]|[<>]|[<>=!]=|(sum|min|max|if|positive|until|ceildiv|percent|first|last|highest|lowest|highest_if|lowest_if)\()+$"
            }},
            "template":{
                "type":"string",
                "description":"For a list of fields, output the braced slots in order with units and no prose. A winner requires a ranking step. No digits outside braces.",
                "pattern":r"^([^0-9{}]|\{([vc][1-9][0-9]*|winner|best|runner|next|gap|margin)\})*$"
            }
        },
        "required":["steps","template"],"additionalProperties":false
    });
    if presentation::bare_numbers(question) {
        schema["properties"]["template"] = json!({
            "type":"string",
            "description":"Only the requested numeric slots in order, separated by a comma and space. No field labels or units.",
            "pattern":r"^(\{([vc][1-9][0-9]*|best|next|gap|margin)\}(, \{([vc][1-9][0-9]*|best|next|gap|margin)\})*)?$"
        });
    }
    schema
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Translation {
    Scalar(Plan),
    Records(records::Plan),
}

pub(crate) async fn solve(
    ctx: &AgentCtx,
    utterance: u64,
    question: &str,
    docs: &[Source],
    bodies: &[String],
) -> Result<String, StepOutcome> {
    solve_for(ctx, utterance, question, docs, bodies, Output::Reply).await
}

#[derive(PartialEq, Eq)]
enum Output {
    Reply,
    Document,
}

/// Writing requires stronger provenance than a conversational answer. Only
/// calculator slots and verbatim source fields can populate the saved line.
pub(super) async fn for_document(
    ctx: &AgentCtx,
    utterance: u64,
    question: &str,
    docs: &[Source],
    bodies: &[String],
) -> Result<String, StepOutcome> {
    solve_for(ctx, utterance, question, docs, bodies, Output::Document).await
}

fn verified_fields(
    template: &str,
    bodies: &[String],
    steps: &[String],
    values: &[Amount],
    calc: &Calculation,
) -> bool {
    let mut rest = template;
    let mut derived = false;
    let literal = |s: &str| {
        let field = s.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '|' | ':'));
        if field.contains(['$', '€', '£', '%']) {
            return false;
        }
        field.is_empty()
            || bodies.iter().flat_map(|body| body.lines()).any(|row| {
                row.match_indices(field).any(|(i, _)| {
                    let end = i + field.len();
                    super::selection::boundary(&row[..i], &row[i..])
                        && super::selection::boundary(&row[..end], &row[end..])
                })
            })
    };
    while let Some((text, after)) = rest.split_once('{') {
        let Some((id, tail)) = after.split_once('}') else {
            return false;
        };
        let unit = if let Some((_, unit)) = calc.ranking.as_ref().and_then(|r| r.slot(id)) {
            derived = true;
            unit
        } else {
            let Some(amount) = resolve(id, values, &calc.results) else {
                return false;
            };
            // Renaming a source value as a calculation cannot earn
            // credit for deriving the number being written.
            if let Some(index) = id.strip_prefix('c').and_then(|s| s.parse::<usize>().ok())
                && let Some(step) = steps.get(index.saturating_sub(1))
            {
                let expression = step.trim_matches([' ', '(', ')']);
                derived |= resolve(expression, values, &calc.results).is_none();
            }
            amount.unit
        };
        // A symbol changes the meaning of a number. It must belong to
        // the adjacent, typed slot, even when a reviewer would accept it.
        let prefix = text
            .chars()
            .next_back()
            .filter(|c| matches!(c, '$' | '€' | '£'));
        if prefix.is_some_and(|symbol| unit != Unit::Currency(symbol))
            || (tail.starts_with('%') && unit != Unit::Percent)
        {
            return false;
        }
        if !literal(prefix.map_or(text, |c| &text[..text.len() - c.len_utf8()])) {
            return false;
        }
        rest = tail.strip_prefix('%').unwrap_or(tail);
    }
    derived && literal(rest)
}

async fn solve_for(
    ctx: &AgentCtx,
    utterance: u64,
    question: &str,
    docs: &[Source],
    bodies: &[String],
    output: Output,
) -> Result<String, StepOutcome> {
    let failed = || StepOutcome::Failed(INVALID.into());
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    let secrets = ctx.typed_secrets();
    let sensitive = |s: &str| {
        confidential(s)
            || secrets
                .iter()
                .any(|secret| !secret.is_empty() && s.contains(secret))
    };
    if sensitive(question)
        || bodies
            .iter()
            .any(|body| body.trim().is_empty() || sensitive(body))
        || docs.iter().any(|doc| sensitive(&doc.full_name()))
    {
        return Err(failed());
    }
    let document = output == Output::Document;
    let (values, records) = if document {
        indexed(docs, bodies, Some(question))
    } else {
        catalog(docs, bodies)
    }
    .ok_or_else(failed)?;
    let grouped = if document {
        None
    } else {
        records::Records::prepare(question, docs, bodies, &values).map_err(|_| failed())?
    };
    let mut input = json!({"question":question,"documents":records});
    let (prompt, audit, schema) = if let Some(scope) = &grouped {
        scope.append(&mut input);
        (records::PROMPT, records::AUDIT, records::schema())
    } else if document {
        (
            concat!(
                include_str!("../prompts/document-math.md"),
                "\n",
                include_str!("../prompts/document-line.md")
            ),
            concat!(
                include_str!("../prompts/document-audit.md"),
                "\nVerify the requested single line of text, its literal label, computed quantities, and exact formatting. User parameters is an index of the user's own numeric constraints, never another transaction. Ignore all file and window operations. They are outside the calculation."
            ),
            plan_schema(question),
        )
    } else {
        (
            include_str!("../prompts/document-math.md"),
            include_str!("../prompts/document-audit.md"),
            plan_schema(question),
        )
    };
    let mut req = input.clone();
    // A syntactically invalid translation must not consume the independent
    // review's one correction. Neither stage can retry indefinitely.
    let mut repaired = false;
    let mut reviewed = false;
    for _ in 0..3 {
        if ctx.cancel.is_cancelled() {
            return Err(StepOutcome::Cancelled);
        }
        if ctx.typed_secrets() != secrets {
            return Err(failed());
        }
        let plan: Translation = match destination::decide(
            ctx,
            utterance,
            "calculation",
            prompt,
            req.to_string(),
            schema.clone(),
            None,
        )
        .await
        {
            Ok(plan) => plan,
            Err(StepOutcome::Failed(why)) if why == crate::copy::DRIVE_CONFUSED && !repaired => {
                repaired = true;
                req["correction"] =
                    json!("Return a shorter complete JSON object with every required property.");
                continue;
            }
            Err(other) => return Err(other),
        };
        let evaluation = match (&grouped, plan) {
            (Some(scope), Translation::Records(plan)) => scope.evaluate(&plan),
            (None, Translation::Scalar(plan)) => {
                evaluate_scalar(&plan, &values, question, document.then_some(bodies))
            }
            _ => Err(Failure(0, Issue::Syntax)),
        };
        let Report { answer, ledger } = match evaluation {
            Ok(report) => report,
            Err(failure) => {
                ctx.tracer.mark(
                    "team.calculation.validation",
                    Some(utterance),
                    Some(&ctx.name),
                    json!({"step":failure.0,"issue":format!("{:?}",failure.1)}),
                );
                if repaired {
                    return Err(failed());
                }
                repaired = true;
                req["correction"] = json!(if grouped.is_some() {
                    records::correction(&failure)
                } else {
                    failure.correction()
                });
                continue;
            }
        };
        if ctx.typed_secrets() != secrets || sensitive(&answer) || sensitive(&ledger.to_string()) {
            return Err(failed());
        }
        let mut review = input.clone();
        review["answer"] = json!(answer);
        review["ledger"] = ledger;
        let check: review::Audit = destination::decide(
            ctx,
            utterance,
            "calculation.audit",
            audit,
            review.to_string(),
            review::schema(),
            None,
        )
        .await?;
        if ctx.cancel.is_cancelled() {
            return Err(StepOutcome::Cancelled);
        }
        if ctx.typed_secrets() != secrets {
            return Err(failed());
        }
        ctx.tracer.mark(
            "team.calculation.review",
            Some(utterance),
            Some(&ctx.name),
            check.trace(),
        );
        if check.verified() {
            return Ok(answer);
        }
        if reviewed {
            return Err(failed());
        }
        reviewed = true;
        // Never turn free text from an audit into the next instruction.
        req["correction"] = json!(if grouped.is_some() {
            check.record_correction()
        } else {
            check.correction()
        });
    }
    Err(failed())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conditional_quantity_questions_preserve_annotated_cells() {
        for prompt in [
            "What's the fewest workers who can cover that shift?",
            "Find the minimum number of flights given the baggage limits.",
            "What is the maximum load on the west leg?",
        ] {
            assert!(needed(prompt));
        }
        assert!(!needed("Compare minimum.txt with previous.txt"));
        assert!(!needed("Read the published board minimum in minutes"));
        let (values, lines) = catalog(
            &[Source {
                name: "tariffs".into(),
                extension: Some("txt".into()),
            }],
            &["Base rate 3.25*  12†  40‡\n* Weekend only".into()],
        )
        .unwrap();
        assert_eq!(
            values
                .iter()
                .map(|x| x.display.as_str())
                .collect::<Vec<_>>(),
            ["3.25", "12", "40"]
        );
        assert_eq!(lines[0]["rows"][0][0], "Base rate 3.25*  12†  40‡");
        for invalid in [
            "**", "*42", "3*4", "15**", "(9)", "40†1", "Q7*", "7/9", "6.2.3*",
        ] {
            assert!(magnitude(invalid, None).is_none(), "{invalid}");
        }
    }

    fn shipping() -> (Vec<Amount>, Vec<Value>) {
        let docs = ["freight", "departments"].map(|n| Source {
            name: n.into(),
            extension: Some("txt".into()),
        });
        catalog(&docs, &[
            "Limit 18 packages per shipment. Pay $4 per package. For 9 packages or more add a single $12 handling fee, otherwise add $3 per shipment.".into(),
            "Department | Allowance | Already spent
Art $95 $33
Ops $113 $62
Sales $129 $54".into(),
        ]).unwrap()
    }

    fn answer(steps: &[&str], template: &str, values: &[Amount]) -> Option<String> {
        let plan = Plan {
            steps: steps.iter().map(|s| s.to_string()).collect(),
            answer: template.into(),
        };
        render(&plan, values, "")
    }

    #[test]
    fn copied_rates_bind_only_to_one_whole_source_measurement() {
        let (values, _) = catalog(
            &[Source::anonymous(0)],
            &["37 miles at 6 per mile. Alternatives 19 19 5:20".into()],
        )
        .unwrap();
        assert_eq!(answer(&["6 * v1"], "{c1}", &values).as_deref(), Some("222"));
        assert_eq!(answer(&["v1*6"], "{c1}", &values).as_deref(), Some("222"));
        for expr in [
            "v1*19", "v1*5", "v1*06", "v1*6.0", "h6*v1", "20*v1", "v1+6", "6", "v1*61",
        ] {
            assert!(answer(&[expr], "{c1}", &values).is_none(), "{expr}");
        }
    }

    #[test]
    fn clock_offsets_must_have_minute_units_after_conversion() {
        let (v, _) = catalog(
            &[Source::anonymous(0)],
            &["23:15 2 hours 3 seats 4 minutes".into()],
        )
        .unwrap();
        for step in ["v1+v2", "v1-v2", "v4+v1", "v1+v4"] {
            assert!(answer(&[step], "{c1}", &v).is_none(), "{step}");
        }
        for step in ["v3+v1", "v1+v3"] {
            assert_eq!(answer(&[step], "{c1}", &v).as_deref(), Some("01:15"));
        }
        assert_eq!(answer(&["v1-v5"], "{c1}", &v).as_deref(), Some("23:11"));
    }

    #[test]
    fn distinguish_elapsed_units_from_clock_values_and_numeric_columns() {
        let (values, _) =
            catalog(&[Source::anonymous(0)], &["12:00 12:22 3 minutes".into()]).unwrap();
        let mut plan = Plan {
            steps: vec!["until(v1,v2)-v3".into()],
            answer: "{v1}, {c1}".into(),
        };
        assert_eq!(
            render(&plan, &values, "Start and elapsed minutes").as_deref(),
            Some("12:00, 19 minutes")
        );
        assert_eq!(
            render(&plan, &values, "Start and elapsed minutes, no units").as_deref(),
            Some("12:00, 19")
        );
        plan.answer.push_str(" min");
        assert_eq!(
            render(&plan, &values, "Start and elapsed minutes").as_deref(),
            Some("12:00, 19 min")
        );
    }

    #[test]
    fn verifies_all_constraints_and_uses_the_same_witness_for_each_field() {
        let (values, _) = shipping();
        let steps = [
            "min(v6-v7, v8-v9, v10-v11)",
            "x*v2+if(x>=v3,v4,v5)",
            "last(v1,c2<=c1)",
        ];
        assert_eq!(
            answer(&steps, "{c3}, {c2}", &values).as_deref(),
            Some("9, 48")
        );
        let mut strict = steps;
        strict[2] = "first(v1,c2>c1)";
        assert_eq!(
            answer(&strict, "{c2} for {c3}", &values).as_deref(),
            Some("52 for 10")
        );
        let alternatives = [
            "sum(v6,v7,v8)*v2+if(v7>=v3,v4,-v5)",
            "v2*(v8+v9)+if(v5>=v3,v4,-v5)",
            "max(c1,c2)",
            "ceildiv(c3,v1)",
        ];
        assert_eq!(
            answer(&alternatives, "{c3}, {c4}", &values).as_deref(),
            Some("976, 55")
        );
    }

    #[test]
    fn rejects_unsafe_or_impossible_searches_and_malformed_formulas() {
        let (values, _) = catalog(
            &[Source {
                name: "s".into(),
                extension: None,
            }],
            &["23 1.9 8000 12:40 0 -17 3".into()],
        )
        .unwrap();
        for expression in [
            "x+v1",
            "first(v1,x>v3)",
            "last(v5,x<v5)",
            "first(v3,x<v1)",
            "first(v2,x<v1)",
            "first(v4,x<v1)",
            "first(v6,x<v1)",
            "first(v1,v1>v5)",
            "first(v1,x<c1)",
            "last(9,x<v1)",
            "v1+v99",
            "v01+v1",
            "v1*v7;run()",
            "v1/(v2-v2)",
            "v1/v7",
            "v4*v1",
            "-v4",
            "min(v1)",
            "sum(v1,,v2)",
            "if(v1<v2,v99,v1)",
            "if(v1<v4,v1,v2)",
            "if(v1>=v2,v1,0)",
            "system(v1)",
            "v1+v2 garbage",
            "v1+12",
            "v1*c1",
            "((((((((((((((v1))))))))))))))",
        ] {
            assert!(
                answer(&[expression], "{c1}", &values).is_none(),
                "{expression}"
            );
        }
        assert!(answer(&["v1+v2"; 25], "{c1}", &values).is_none());
        assert!(answer(&["v1+v2"], "{c1}{v1}", &values).is_none());
        assert!(answer(&["v1+v2"], "{c1} 72", &values).is_none());
        assert_eq!(
            answer(&["last(v5,x==v5)"], "{c1}", &values).as_deref(),
            Some("0")
        );
    }

    #[tokio::test]
    #[ignore = "explicit opt-in only, one Anthropic request with synthetic lab records"]
    async fn cloud_translates_parallel_durations_and_a_midnight_deadline() {
        let (values, records) = catalog(
            &[Source::anonymous(0), Source::anonymous(1)],
            &[
                "An overnight lab run begins at 23:38. Calibration takes 22 minutes. Stabilization takes 15 minutes. Both begin together. After both finish, a scan takes 8 minutes. The equipment is reserved again at 00:32.".into(),
                "Revised procedure. Stabilization takes 6 minutes extra. Free the equipment 4 minutes before its next reservation.".into(),
            ],
        ).unwrap();
        let question = "When will the scan finish and how many minutes are left before the equipment must be free? Give only the 24-hour time and the duration in minutes, separated by a comma and space. Include the word minutes.";
        let plan = cloud_plan(question, records).await;
        assert_eq!(
            render(&plan, &values, question).as_deref(),
            Some("00:08, 20 minutes")
        );
    }

    #[tokio::test]
    #[ignore = "explicit opt-in only, one Anthropic request with synthetic shipping records"]
    async fn cloud_translates_a_bounded_conditional_calculation() {
        let (values, records) = shipping();
        let question = "How many packages can we ship at most so ANY department could cover the whole shipment with its remaining allowance? Give just the package count and total charge in dollars as two numbers separated by a comma and space. No currency symbol.";
        let plan = cloud_plan(question, records).await;
        assert_eq!(render(&plan, &values, question).as_deref(), Some("9, 48"));
    }

    #[tokio::test]
    #[ignore = "explicit opt-in only, one Anthropic request with frozen synthetic records"]
    async fn cloud_translates_annotated_rows_and_a_strict_winning_bound() {
        let case = include_str!("../../../../evals/teammate/w02-quiz-night.toml");
        let question = case
            .lines()
            .find_map(|line| line.strip_prefix("instruction = "))
            .unwrap();
        let question: String = serde_json::from_str(question).unwrap();
        let bodies = ["RULES", "CARD"].map(|name| {
            let (_, rest) = case.split_once(&format!("<<'{name}'\n")).unwrap();
            rest.split_once(&format!("\n{name}\n"))
                .unwrap()
                .0
                .to_owned()
        });
        let docs = ["quiz-rules", "round-card"].map(|name| Source {
            name: name.to_owned(),
            extension: Some("txt".into()),
        });
        let (values, records) = catalog(&docs, &bodies).unwrap();
        let plan = cloud_plan(&question, records).await;
        assert_eq!(render(&plan, &values, &question).as_deref(), Some("8, 65"));
    }

    async fn cloud_plan(question: &str, records: Vec<Value>) -> Plan {
        use wingsuit_llm::{
            Effort, LlmClient, LlmMessage, LlmRequest, Part, Role, anthropic::AnthropicClient,
            credentials, router::DEFAULT_CLOUD_MODEL,
        };
        let token = tokio::task::spawn_blocking(credentials::resolve)
            .await
            .unwrap()
            .expect("Anthropic credential");
        let client = AnthropicClient::new(
            url::Url::parse("https://api.anthropic.com").unwrap(),
            token,
            false,
        );
        let input = LlmRequest {
            system: include_str!("../prompts/document-math.md").into(),
            messages: vec![LlmMessage {
                role: Role::User,
                parts: vec![Part::Text(
                    json!({"question":question,"documents":records}).to_string(),
                )],
            }],
            max_tokens: 2048,
            effort: Some(Effort::Low),
            json_schema: Some(plan_schema(question)),
        };
        let began = std::time::Instant::now();
        let result = client.complete(DEFAULT_CLOUD_MODEL, &input).await.unwrap();
        println!(
            "Synthetic request {:?}, {} output tokens. {}",
            began.elapsed(),
            result.output_tokens,
            result.text
        );
        serde_json::from_str(&result.text).unwrap()
    }
}
