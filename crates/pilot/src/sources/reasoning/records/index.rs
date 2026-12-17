//! Build a complete one-to-one mapping from the original catalog. No fuzzy
//! joins or positional alignment across files. Only the same original
//! measurements can be used by the repeated formula.
use super::{Amount, Record, Records, Source, Unit, confidential, json, magnitude};

fn label(s: &str) -> Option<String> {
    let s = s.trim();
    (s.starts_with(char::is_alphabetic)
        && s.chars().count() <= 100
        && !s.contains(['{', '}'])
        && !s.contains(char::is_control)
        && !confidential(s))
    .then(|| s.to_owned())
}

fn unique<'a>(names: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = std::collections::HashSet::new();
    names.into_iter().all(|s| seen.insert(s.to_lowercase()))
}

fn cells(line: &str, separator: char) -> Vec<&str> {
    let line = if separator == '|' {
        let s = line.trim();
        let s = s.strip_prefix('|').unwrap_or(s);
        s.strip_suffix('|').unwrap_or(s)
    } else {
        line
    };
    line.split(separator).map(str::trim).collect()
}

struct Cursor<'a> {
    values: &'a [Amount],
    next: usize,
}

impl Cursor<'_> {
    fn take(&mut self, words: &[&str]) -> Option<(usize, Amount)> {
        let (&token, rest) = words.split_first()?;
        let next = rest.first().copied();
        let (scaled, clock, _) = magnitude(token, next)?;
        let unit = Unit::read(token, next, clock);
        if rest.len() > 1 || (next.is_some() && unit == Unit::Plain) {
            return None;
        }
        let v = self.values.get(self.next)?;
        if v.equivalent_of.is_some() || v.unit != unit || v.scaled != scaled {
            return None;
        }
        let id = self.next + 1;
        self.next = id
            + usize::from(
                self.values
                    .get(id)
                    .is_some_and(|a| a.equivalent_of == Some(id)),
            );
        Some((id, v.clone()))
    }
}

impl Records {
    fn tables(
        &mut self,
        docs: &[Source],
        bodies: &[String],
        cursor: &mut Cursor<'_>,
    ) -> Option<()> {
        let mut key = None;
        for (i, (doc, body)) in docs.iter().zip(bodies).enumerate() {
            let mut lines = body.lines().filter(|s| !s.trim().is_empty());
            let header = lines.next()?;
            let sep = if header.contains('|') { '|' } else { '\t' };
            let columns = cells(header, sep);
            if columns.len() < 2 || !unique(columns.iter().copied()) {
                return None;
            }
            let name = label(columns[0])?;
            if key.as_ref().is_some_and(|k| k != &name) {
                return None;
            }
            key = Some(name);
            for column in &columns[1..] {
                self.fields.push(json!({"field":format!("f{}", self.fields.len()+1), "column":label(column)?, "source":doc.full_name()}));
            }
            let mut seen = std::collections::HashSet::new();
            for line in lines {
                let columns_in_row = cells(line, sep);
                if columns_in_row.len() != columns.len() {
                    return None;
                }
                let title = label(columns_in_row[0])?;
                if !seen.insert(title.to_lowercase()) {
                    return None;
                }
                if i == 0 {
                    self.rows.push(Record::new(title.clone(), None));
                }
                let record = self.rows.iter_mut().find(|r| r.title == title)?;
                for cell in &columns_in_row[1..] {
                    record.push(cursor.take(&cell.split_whitespace().collect::<Vec<_>>())?);
                }
            }
            if seen.len() != self.rows.len() {
                return None;
            }
        }
        Some(())
    }

    fn titled(
        &mut self,
        docs: &[Source],
        bodies: &[String],
        cursor: &mut Cursor<'_>,
    ) -> Option<()> {
        let mut names = vec![];
        for (i, (doc, body)) in docs.iter().zip(bodies).enumerate() {
            let mut lines = body.lines().map(str::trim).filter(|s| !s.is_empty());
            let mut record = Record::new(label(lines.next()?)?, Some(doc.full_name()));
            let mut data = std::collections::HashMap::new();
            for line in lines {
                let tokens = line.split_whitespace().collect::<Vec<_>>();
                let pos = tokens.iter().position(|w| magnitude(w, None).is_some())?;
                let field = label(tokens[..pos].join(" ").trim_end_matches([':', '=']))?;
                let key = field.to_lowercase();
                if i == 0 {
                    self.fields
                        .push(json!({"field":format!("f{}",self.fields.len()+1),"column":field}));
                    names.push(key.clone());
                }
                if data.insert(key, cursor.take(&tokens[pos..])?).is_some() {
                    return None;
                }
            }
            for field in &names {
                record.push(data.remove(field)?);
            }
            if !data.is_empty() {
                return None;
            }
            self.rows.push(record);
        }
        // Both labels are verbatim source spans. A common type prefix can
        // be omitted only when it is present in every record's title.
        if let Some((prefix, _)) = self.rows.first()?.title.split_once(' ') {
            let prefix = format!("{prefix} ");
            if self.rows.iter().all(|r| r.title.starts_with(&prefix)) {
                for record in &mut self.rows {
                    record.name = label(record.title.strip_prefix(&prefix)?)?;
                }
            }
        }
        Some(())
    }
}

pub(super) fn build(
    question: &str,
    docs: &[Source],
    bodies: &[String],
    values: &[Amount],
) -> Option<Records> {
    let mut out = Records {
        fields: vec![],
        rows: vec![],
        questions: vec![],
        inputs: vec![],
    };
    let tokens = question.split_whitespace().collect::<Vec<_>>();
    for (i, word) in tokens.iter().enumerate() {
        let next = tokens.get(i + 1).copied();
        let Some((scaled, clock, display)) = magnitude(word, next) else {
            continue;
        };
        if out.questions.len() >= 32 {
            return None;
        }
        let unit = Unit::read(word, next, clock);
        out.inputs.push(json!([
            format!("q{}", out.questions.len() + 1),
            display,
            unit.label(),
            tokens[i..(i + 3).min(tokens.len())].join(" ")
        ]));
        out.questions.push(Amount {
            scaled,
            display,
            unit,
            rows: 0,
            label: None,
            equivalent_of: None,
            varies: false,
            wrapped: false,
        });
    }
    let mut cursor = Cursor { values, next: 0 };
    let header = bodies.first()?.lines().find(|s| !s.trim().is_empty())?;
    if header.contains(['|', '\t']) {
        out.tables(docs, bodies, &mut cursor)?
    } else {
        out.titled(docs, bodies, &mut cursor)?
    }
    let first = out.rows.first()?;
    if cursor.next != values.len()
        || !(2..=32).contains(&out.rows.len())
        || !(1..=16).contains(&out.fields.len())
        || !unique(out.rows.iter().map(|r| r.name.as_str()))
        || out.rows.iter().any(|r| {
            r.values.len() != out.fields.len()
                || r.values
                    .iter()
                    .zip(&first.values)
                    .any(|(a, b)| a.unit != b.unit)
        })
    {
        return None;
    }
    Some(out)
}
