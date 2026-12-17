//! Rearrange source labels and render repeating groups without asking a model
//! to count positions or generate output. The only capabilities here are local
//! changes to a bounded list and consuming its ends in a specified order.
use super::*;
use std::collections::VecDeque;

const PROMPT: &str = include_str!("../../prompts/assemble-sequence.md");
const LIMIT: usize = 256;

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Layout {
    valid: bool,
    base: Field,
    edits: Vec<Edit>,
    pad: Field,
    before: String,
    numbering: Numbering,
    start: usize,
    separator: Separator,
    lines: Vec<Line>,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Edit {
    row: usize,
    op: Operation,
    anchor: String,
    values: Vec<String>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Operation {
    MoveAfter,
    MoveBefore,
    InsertAfter,
    InsertBefore,
    Remove,
    Replace,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Numbering {
    None,
    Group,
    Line,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Line {
    tag: Field,
    picks: Vec<Pick>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Pick {
    First,
    Last,
}

fn schema() -> Value {
    let field = json!({"type":"object","properties":{"row":{"type":"integer"},"text":{"type":"string"}},
        "required":["row","text"],"additionalProperties":false});
    let edit = json!({"type":"object","properties":{
        "row":{"type":"integer"},
        "op":{"type":"string","enum":["move_after","move_before","insert_after","insert_before","remove","replace"]},
        "anchor":{"type":"string"},"values":{"type":"array","items":{"type":"string"}}
    },"required":["row","op","anchor","values"],"additionalProperties":false});
    let line = json!({"type":"object","properties":{"tag":field,
        "picks":{"type":"array","items":{"type":"string","enum":["first","last"]}}
    },"required":["tag","picks"],"additionalProperties":false});
    json!({"type":"object","properties":{
        "valid":{"type":"boolean"},"base":field,"edits":{"type":"array","items":edit},
        "pad":field,"before":{"type":"string"},
        "numbering":{"type":"string","enum":["none","group","line"]},"start":{"type":"integer"},
        "separator":{"type":"string","enum":["space","tab","comma","pipe"]},
        "lines":{"type":"array","items":line}
    },"required":["valid","base","edits","pad","before","numbering","start","separator","lines"],
    "additionalProperties":false})
}

fn label(s: &str) -> bool {
    s.len() <= 64
        && s.starts_with(char::is_alphanumeric)
        && s.ends_with(char::is_alphanumeric)
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn cited(catalog: &Catalog<'_>, row: usize, text: &str) -> bool {
    label(text)
        && row
            .checked_sub(1)
            .and_then(|n| catalog.rows.get(n))
            .is_some_and(|s| {
                s.match_indices(text).any(|(i, v)| {
                    let end = i + v.len();
                    selection::boundary(&s[..i], &s[i..])
                        && selection::boundary(&s[..end], &s[end..])
                })
            })
}

// A unique substring can still silently omit a run of records at either
// end. Accept a complete line, optionally with a delimited heading or quotes.
fn complete_base(catalog: &Catalog<'_>, base: &Field) -> Option<()> {
    let span = catalog.span(base)?;
    let row = catalog.rows[base.row - 1];
    let left = row[..span.start].trim_end();
    let right = row[span.end..].trim_start();
    ((left.is_empty() || left.ends_with([':', '=', '(', '[', '{', '"', '“', '‘']))
        && right.chars().all(|c| {
            c.is_whitespace() || matches!(c, '.' | ';' | ')' | ']' | '}' | '"' | '”' | '’')
        }))
    .then_some(())
}

// Numbers in codes, dates, group widths and examples are not starting
// numbers. Inspect the question and source declarations, not quantity IDs.
fn numbered_from(catalog: &Catalog<'_>, start: usize) -> bool {
    let input = serde_json::from_str::<Value>(&catalog.input).ok();
    let question = input.as_ref().and_then(|v| v.get("question")?.as_str());
    let mut found = false;
    for line in question.into_iter().chain(catalog.rows.iter().copied()) {
        let lower = line.to_ascii_lowercase();
        for clause in lower.split(['.', ';', '?', '!', '\n']) {
            let words = clause.split_whitespace().collect::<Vec<_>>();
            for (i, word) in words.iter().enumerate() {
                if !matches!(
                    *word,
                    "start"
                        | "starts"
                        | "starting"
                        | "begin"
                        | "begins"
                        | "beginning"
                        | "number"
                        | "numbered"
                        | "numbering"
                ) {
                    continue;
                }
                let tail = &words[i + 1..];
                let tail = tail.strip_prefix(&["numbering"]).unwrap_or(tail);
                let ["at" | "from" | "with", rest @ ..] = tail else {
                    continue;
                };
                let token = match rest {
                    [unit, number, ..] if unit.chars().all(char::is_alphabetic) => number,
                    [number, ..] => number,
                    _ => continue,
                };
                let token = token.trim_end_matches(',').trim_start_matches('#');
                if token.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+')) {
                    if token != start.to_string() {
                        return false;
                    }
                    found = true;
                }
            }
        }
    }
    found || start == 1
}

impl Edit {
    // Reject direct contradictions even when all the strings are present.
    // Later mentions can clarify an earlier pair, e.g. "with K first".
    fn consistent(&self, row: &str) -> bool {
        row.split(". ")
            .flat_map(|clause| clause.split([';', '!', '?']))
            .any(|clause| self.consistent_clause(clause))
    }

    fn consistent_clause(&self, clause: &str) -> bool {
        use Operation::*;
        let tokens = clause
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|word| !word.is_empty())
            .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
            .collect::<Vec<_>>();
        let Some(anchor) = tokens.iter().position(|t| *t == self.anchor) else {
            return false;
        };
        if !self
            .values
            .iter()
            .all(|value| tokens.contains(&value.as_str()))
            || tokens.iter().any(|word| {
                matches!(
                    word.to_ascii_lowercase().as_str(),
                    "not" | "never" | "don't" | "don’t" | "unless" | "if"
                )
            })
        {
            return false;
        }
        if self.op == Remove {
            return tokens[..anchor].iter().any(|w| {
                matches!(
                    w.to_ascii_lowercase().as_str(),
                    "remove"
                        | "drop"
                        | "delete"
                        | "omit"
                        | "cut"
                        | "strike"
                        | "discard"
                        | "exclude"
                        | "skip"
                )
            });
        }
        if matches!(self.op, MoveBefore | MoveAfter | InsertBefore | InsertAfter) {
            let opposite = if matches!(self.op, MoveBefore | InsertBefore) {
                "after"
            } else {
                "before"
            };
            if tokens
                .windows(2)
                .any(|pair| pair[0].eq_ignore_ascii_case(opposite) && pair[1] == self.anchor)
            {
                return false;
            }
        }
        if self.values.len() < 2 {
            return true;
        }
        let mut explicit = false;
        for triple in tokens.windows(3) {
            if !triple[0].eq_ignore_ascii_case("with")
                || !self.values.iter().any(|v| v == triple[1])
            {
                continue;
            }
            let expected = if triple[2].eq_ignore_ascii_case("first") {
                self.values.first()
            } else if triple[2].eq_ignore_ascii_case("last") {
                self.values.last()
            } else {
                continue;
            };
            if expected.is_none_or(|v| v != triple[1]) {
                return false;
            }
            explicit = true;
        }
        if explicit && self.values.len() == 2 {
            return true;
        }
        let mut previous = None;
        for value in &self.values {
            let Some(position) = tokens.iter().position(|t| *t == value) else {
                return false;
            };
            if previous.is_some_and(|p| p >= position) {
                return false;
            }
            previous = Some(position);
        }
        true
    }

    fn apply<'a>(&'a self, catalog: &Catalog<'_>, list: &mut Vec<&'a str>) -> Option<()> {
        use Operation::*;
        if !cited(catalog, self.row, &self.anchor)
            || self.values.len() > LIMIT
            || !self.consistent(catalog.rows[self.row - 1])
            || self.values.is_empty() != (self.op == Remove)
        {
            return None;
        }
        let moving = matches!(self.op, MoveBefore | MoveAfter);
        let mut seen = HashSet::new();
        for value in &self.values {
            if value == &self.anchor
                || !seen.insert(value.as_str())
                || !cited(catalog, self.row, value)
                || list.contains(&value.as_str()) != moving
            {
                return None;
            }
        }
        if moving {
            list.retain(|v| !seen.contains(v));
        }
        let index = list.iter().position(|v| *v == self.anchor)?;
        let at = index + usize::from(matches!(self.op, MoveAfter | InsertAfter));
        let end = at + usize::from(matches!(self.op, Remove | Replace));
        list.splice(at..end, self.values.iter().map(String::as_str));
        (list.len() <= LIMIT).then_some(())
    }
}

impl Layout {
    fn render(&self, catalog: &Catalog<'_>) -> Option<String> {
        if !self.valid
            || self.edits.len() > 64
            || self.lines.is_empty()
            || self.lines.len() > 32
            || self.start > 999_999
            || (self.numbering == Numbering::None && self.start != 0)
        {
            return None;
        }
        complete_base(catalog, &self.base)?;
        if self.numbering != Numbering::None && !numbered_from(catalog, self.start) {
            return None;
        }
        let mut list: Vec<_> = self.base.text.split_whitespace().collect();
        let mut keys = HashSet::new();
        if list.is_empty()
            || list.len() > LIMIT
            || !list.iter().all(|&v| label(v) && keys.insert(v))
        {
            return None;
        }
        for edit in &self.edits {
            if edit.row == self.base.row {
                return None;
            }
            edit.apply(catalog, &mut list)?;
        }
        let mut width = 0;
        for line in &self.lines {
            let tag = &line.tag;
            if line.picks.is_empty()
                || !(tag.row == 0 && tag.text.is_empty() || cited(catalog, tag.row, &tag.text))
            {
                return None;
            }
            width += line.picks.len();
            if width > 32 {
                return None;
            }
        }
        let count = (width - list.len() % width) % width;
        if list.is_empty() || list.len() + count > LIMIT {
            return None;
        }
        if self.pad.row == 0 {
            if !self.before.is_empty() || !self.pad.text.is_empty() || count != 0 {
                return None;
            }
        } else {
            if !cited(catalog, self.pad.row, &self.pad.text)
                || list.contains(&self.pad.text.as_str())
            {
                return None;
            }
            let at = if self.before.is_empty() {
                list.len()
            } else {
                if !cited(catalog, self.pad.row, &self.before) {
                    return None;
                }
                list.iter().position(|v| *v == self.before)?
            };
            list.splice(at..at, std::iter::repeat_n(self.pad.text.as_str(), count));
        }
        let sep = match self.separator {
            Separator::Space => " ",
            Separator::Tab => "\t",
            Separator::Comma => ", ",
            Separator::Pipe => " | ",
        };
        let mut pending = VecDeque::from(list);
        let mut result = Vec::new();
        for group in 0..pending.len() / width {
            for line in &self.lines {
                let mut prefix = match self.numbering {
                    Numbering::Group => (self.start + group).to_string(),
                    Numbering::Line => (self.start + result.len()).to_string(),
                    Numbering::None => String::new(),
                };
                prefix.push_str(&line.tag.text);
                let mut fields = Vec::new();
                if !prefix.is_empty() {
                    fields.push(prefix.as_str());
                }
                for pick in &line.picks {
                    fields.push(match pick {
                        Pick::First => pending.pop_front()?,
                        Pick::Last => pending.pop_back()?,
                    });
                }
                result.push(fields.join(sep));
            }
        }
        pending.is_empty().then(|| result.join("\n"))
    }
}

pub(super) async fn assemble(
    ctx: &AgentCtx,
    utterance: u64,
    catalog: &Catalog<'_>,
    secrets: &[String],
) -> Result<String, StepOutcome> {
    let read = |phase, instruction: &'static str| async move {
        destination::decide::<Layout>(
            ctx,
            utterance,
            phase,
            &format!("{instruction}\n{PROMPT}"),
            catalog.input.clone(),
            schema(),
            None,
        )
        .await
    };
    let (a, b) = tokio::try_join!(biased;
        read("assembly.sequence", "Determine the original list, revisions and requested grouping from the sources."),
        read("assembly.sequence.audit", "Independently reconstruct each edit and output rule. Check all row references and operand positions.")
    )?;
    let fail = || StepOutcome::Failed(INVALID.into());
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    if !a.valid || !b.valid || ctx.typed_secrets() != secrets {
        return Err(fail());
    }
    let layout = if a == b {
        a
    } else {
        let c = read("assembly.sequence.check","Verify the exact source of every data token. Resolve any ambiguity only from the user's question and the evidence.").await?;
        if c != a && c != b {
            return Err(fail());
        }
        c
    };
    if ctx.cancel.is_cancelled() {
        return Err(StepOutcome::Cancelled);
    }
    if ctx.typed_secrets() != secrets {
        return Err(fail());
    }
    layout
        .render(catalog)
        .filter(|text| !sensitive(text, secrets))
        .ok_or_else(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> Value {
        json!({
            "valid":true,"base":{"row":1,"text":"A-1 P Q R S T"},
            "edits":[
                {"row":2,"op":"move_before","anchor":"P","values":["S","R"]},
                {"row":3,"op":"remove","anchor":"Q","values":[]},
                {"row":4,"op":"replace","anchor":"A-1","values":["X","Y"]},
                {"row":5,"op":"insert_after","anchor":"P","values":["Z"]}
            ],
            "pad":{"row":6,"text":"idle"},"before":"T","numbering":"line","start":7,"separator":"comma",
            "lines":[{"tag":{"row":0,"text":""},"picks":["first","last","first"]}]
        })
    }

    fn render(v: Value) -> Option<String> {
        let c = Catalog {
            rows: vec![
                "Slots: A-1 P Q R S T",
                "Move S and R before P.",
                "Remove Q.",
                "Substitute X and Y for A-1.",
                "Add Z after P.",
                "Fill with idle before T.",
                "Teams (Alpha) and (Beta).",
                "Start at stage 7.",
            ],
            quantities: vec![],
            input: String::new(),
        };
        serde_json::from_value::<Layout>(v).ok()?.render(&c)
    }

    #[test]
    fn changes_apply_in_order_then_picks_consume_each_source_once() {
        assert_eq!(
            render(plan()).as_deref(),
            Some("7, X, T, Y\n8, S, idle, R\n9, P, idle, Z")
        );
        let mut v = plan();
        v["numbering"] = json!("group");
        v["lines"] = json!([
            {"tag":{"row":7,"text":"Beta"},"picks":["last"]},
            {"tag":{"row":7,"text":"Alpha"},"picks":["last","first"]}
        ]);
        assert_eq!(
            render(v).as_deref(),
            Some("7Beta, T\n7Alpha, idle, X\n8Beta, idle\n8Alpha, Z, Y\n9Beta, P\n9Alpha, R, S")
        );
    }

    #[test]
    fn fabricated_tokens_missing_sources_reuse_and_empty_patterns_never_render() {
        for (path, value) in [
            ("/base/text", json!("1 P Q R S T")),
            ("/edits/0/row", json!(3)),
            ("/edits/0/op", json!("move_after")),
            ("/edits/0/values", json!(["R", "S"])),
            ("/edits/1/row", json!(1)),
            ("/edits/2/values", json!(["Y", "X"])),
            ("/edits/3/op", json!("insert_before")),
            ("/start", json!(314159)),
            ("/start", json!(1)),
            ("/edits/0/values", json!(["S", "S"])),
            ("/edits/0/values", json!(["P"])),
            ("/edits/0/values", json!(["fake"])),
            ("/edits/0/op", json!("insert_before")),
            ("/edits/1/values", json!(["Q"])),
            ("/edits/2/values", json!([])),
            ("/edits/3/anchor", json!("Q")),
            ("/pad/text", json!("extra")),
            ("/before", json!("Z")),
            ("/lines", json!([])),
            ("/lines/0/picks", json!([])),
            ("/lines/0/tag", json!({"row":7,"text":"pha"})),
            ("/valid", json!(false)),
            ("/start", json!(usize::MAX)),
            ("/lines/0/picks", json!(vec!["first"; 33])),
        ] {
            let mut v = plan();
            *v.pointer_mut(path).unwrap() = value;
            assert!(render(v).is_none(), "{path}");
        }
    }

    #[test]
    fn complete_original_is_required_even_when_a_partial_run_fits() {
        let mut v = plan();
        v["edits"] = json!([]);
        v["pad"] = json!({"row":0,"text":""});
        v["before"] = json!("");
        assert!(render(v.clone()).is_some());
        for partial in ["A-1 P Q", "P Q R", "R S T"] {
            v["base"]["text"] = json!(partial);
            assert!(render(v.clone()).is_none(), "{partial}");
        }
    }

    #[test]
    fn stated_start_comes_from_a_numbering_declaration_only() {
        let mut c = Catalog {
            rows: vec!["A B C D", "Cycle 4 uses groups of 7."],
            quantities: vec![],
            input: String::new(),
        };
        assert!(numbered_from(&c, 1));
        assert!(!numbered_from(&c, 4));
        assert!(!numbered_from(&c, 7));
        c.input = json!({"question":"Make pairs. Start at batch 4."}).to_string();
        assert!(numbered_from(&c, 4));
        assert!(!numbered_from(&c, 1));
        c.rows.push("Start at stage 7.");
        assert!(!numbered_from(&c, 4));
        assert!(!numbered_from(&c, 7));
        c.input = json!({"question":"Begin numbering from 7."}).to_string();
        assert!(numbered_from(&c, 7));
        c.rows.push("Number from 07.");
        assert!(!numbered_from(&c, 7));
    }

    #[test]
    fn direction_and_relative_order_are_local_to_the_instruction() {
        let row = "Move C and B just after A, with C first. Drop J.";
        let mut edit = Edit {
            row: 1,
            op: Operation::MoveAfter,
            anchor: "A".into(),
            values: vec!["C".into(), "B".into()],
        };
        assert!(edit.consistent(row));
        edit.op = Operation::MoveBefore;
        assert!(!edit.consistent(row));
        edit.op = Operation::MoveAfter;
        edit.values.reverse();
        assert!(!edit.consistent(row));
        assert!(edit.consistent("Move C and B just after A, with B first."));
        edit.op = Operation::Remove;
        edit.values.clear();
        assert!(!edit.consistent(row));
        edit.anchor = "J".into();
        assert!(edit.consistent(row));
        assert!(!edit.consistent("Do not drop J."));
        assert!(!edit.consistent("Swap J for K. Remove R."));
    }

    #[test]
    fn unnumbered_layouts_must_fit_without_unauthorized_padding() {
        let mut v = plan();
        v["numbering"] = json!("none");
        v["start"] = json!(0);
        v["before"] = json!("");
        v["pad"] = json!({"row":0,"text":""});
        assert!(render(v.clone()).is_none());
        v["edits"] = json!([]);
        assert_eq!(render(v).as_deref(), Some("A-1, T, P\nQ, S, R"));
    }
}
