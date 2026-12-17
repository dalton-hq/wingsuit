//! Project complete catalogs into a shared local dictionary. Only numeric
//! references and checked notes may cross the planner boundary.
use std::collections::{HashMap, HashSet};

use crate::sources::confidential;

// Deliberately not serializable. Names are for the local renderer alone.
pub(super) struct Index {
    pub keys: Vec<String>,
    pub fields: Vec<String>,
    pub documents: Vec<Vec<(usize, Vec<usize>)>>,
    pub notes: Vec<Vec<String>>,
}

#[derive(Default)]
struct Names<'a> {
    ids: HashMap<&'a str, usize>,
    names: Vec<String>,
}

impl<'a> Names<'a> {
    fn id(&mut self, name: &'a str) -> usize {
        *self.ids.entry(name).or_insert_with(|| {
            self.names.push(name.to_owned());
            self.names.len()
        })
    }
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn identifier(name: &str) -> bool {
    name.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && name
            .split(['.', '-'])
            .all(|part| part.chars().any(char::is_alphanumeric) && part.chars().all(word))
}

// A literal reference in the source could otherwise be mistaken for a
// generated reference. Check the original strings before replacing anything.
fn reserved(text: &str) -> bool {
    text.split(|c| !word(c)).any(|token| {
        token
            .strip_prefix(['K', 'F', 'k', 'f'])
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
    })
}

fn private_text(text: &str) -> bool {
    // A line break or repeated whitespace must not split a secret label.
    confidential(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

enum Input<'a> {
    Catalog(Vec<(usize, &'a str)>),
    Notes(Vec<&'a str>),
}

/// Detect the shape once per document. If any line looks like a record, a
/// malformed or mixed document must never fall back to transmitting prose.
fn classify<'a>(body: &'a str, keys: &mut Names<'a>) -> Option<Input<'a>> {
    let lines = body
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>();
    if lines.is_empty() || lines.iter().any(|line| line.contains('\r')) {
        return None;
    }
    let separator = if body.contains('\t') {
        '\t'
    } else if body.contains('=') {
        '='
    } else if lines.iter().all(|s| s.contains(':'))
        || lines.iter().any(|s| {
            s.split_once(':').is_some_and(|(k, v)| {
                !k.trim().contains(char::is_whitespace) && !v.trim().is_empty()
            })
        })
    {
        ':'
    } else {
        return Some(Input::Notes(lines));
    };
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for line in lines {
        let (key, value) = line.split_once(separator)?;
        let key = key.trim();
        let value = value.trim();
        if !identifier(key)
            || value.is_empty()
            || value.starts_with(separator)
            || (separator == '\t' && line.matches('\t').count() != 1)
        {
            return None;
        }
        let id = keys.id(key);
        if !seen.insert(id) {
            return None;
        }
        rows.push((id, value));
    }
    Some(Input::Catalog(rows))
}

/// Parse every brace, including repeated fields and those introduced in
/// prose. Only whole braced identifiers are valid. No template evaluation.
fn occurrences<'a>(line: &'a str, fields: &mut Names<'a>) -> Option<Vec<(usize, usize, usize)>> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(i) = line[at..].find(['{', '}']) {
        let start = at + i;
        let inner = line[start..].strip_prefix('{')?.split_once('}')?.0;
        if !identifier(inner) || line[..start].ends_with(['\\', '$']) {
            return None;
        }
        at = start + inner.len() + 2;
        found.push((start, at, fields.id(&line[start..at])));
    }
    Some(found)
}

/// Keep punctuation and spelling outside complete key names. Internal dots,
/// hyphens and underscores belong to identifiers, not word boundaries.
fn alias_keys(text: &str, keys: &Names<'_>, output: &mut String) -> Option<()> {
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if !word(c) {
            output.push(c);
            continue;
        }
        while let Some(&(i, c)) = chars.peek() {
            if word(c) || (matches!(c, '.' | '-') && text[i + 1..].starts_with(word)) {
                chars.next();
            } else {
                break;
            }
        }
        let end = chars.peek().map_or(text.len(), |(i, _)| *i);
        let name = &text[start..end];
        if let Some(id) = keys.ids.get(name) {
            // A key can also be a credential label. Masking the label of an
            // apparent assignment would leave its value in the note.
            if confidential(name) {
                let rest = text[end..].trim_start();
                let binding = rest.split_whitespace().next().unwrap_or_default();
                if rest.starts_with([':', '='])
                    || rest.starts_with(char::is_numeric)
                    || matches!(
                        binding.to_ascii_lowercase().as_str(),
                        "is" | "was" | "code" | "number"
                    )
                {
                    return None;
                }
            }
            output.push_str(&format!("K{id}"));
        } else {
            output.push_str(name);
        }
    }
    Some(())
}

fn note<'a>(line: &'a str, keys: &Names<'_>, fields: &mut Names<'a>) -> Option<String> {
    let mut output = String::new();
    let mut at = 0;
    for (start, end, id) in occurrences(line, fields)? {
        // Substitution cannot fuse adjacent fields or identifiers into a
        // different reference. Signs and normal punctuation stay intact.
        if line[..start].ends_with(word)
            || line[end..].starts_with(word)
            || line[end..].starts_with('{')
        {
            return None;
        }
        alias_keys(&line[at..start], keys, &mut output)?;
        output.push_str(&format!("F{id}"));
        at = end;
    }
    alias_keys(&line[at..], keys, &mut output)?;
    Some(output)
}

pub(super) fn build(bodies: &[String], secrets: &[String]) -> Option<Index> {
    let typed = |text: &str| secrets.iter().any(|s| !s.is_empty() && text.contains(s));
    let mut keys = Names::default();
    let mut inputs = Vec::new();
    for body in bodies {
        if typed(body)
            || reserved(body)
            || body.chars().any(|c| {
                (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                    || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return None;
        }
        inputs.push(classify(body, &mut keys)?);
    }
    if inputs
        .iter()
        .filter(|input| matches!(input, Input::Catalog(_)))
        .count()
        < 2
    {
        return None;
    }
    // All keys are known before projecting notes. Populate field IDs in
    // original document order, even when a note precedes the first catalog.
    let mut fields = Names::default();
    let mut documents = Vec::new();
    let mut notes = Vec::new();
    for input in inputs {
        let mut records = Vec::new();
        let mut projected = Vec::new();
        match input {
            Input::Catalog(rows) => {
                for (key, value) in rows {
                    // Check literal text before discarding it. A braced
                    // identifier is opaque metadata, never literal text.
                    let mut ids = Vec::new();
                    let mut literal = String::new();
                    let mut at = 0;
                    for (start, end, id) in occurrences(value, &mut fields)? {
                        literal.push_str(&value[at..start]);
                        literal.push(' ');
                        ids.push(id);
                        at = end;
                    }
                    literal.push_str(&value[at..]);
                    if private_text(&literal) {
                        return None;
                    }
                    records.push((key, ids));
                }
            }
            Input::Notes(lines) => {
                for line in lines {
                    projected.push(note(line, &keys, &mut fields)?);
                }
                let joined = projected.join("\n");
                if private_text(&joined) || typed(&joined) {
                    return None;
                }
            }
        }
        documents.push(records);
        notes.push(projected);
    }
    Some(Index {
        keys: keys.names,
        fields: fields.names,
        documents,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(bodies: &[&str]) -> Option<Index> {
        build(
            &bodies.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            &[],
        )
    }

    #[test]
    fn shared_ids_preserve_order_multiplicity_and_note_only_names() {
        let data = index(&[
            "For Mixer use +{batch_id} and -{token}.\nKeep the spelling of “Oven.Heat”.",
            "Oven.Heat = Bake {batch_id} for {mins} minutes.\r\nMixer = Fold {egg}{egg}.\r\nCool = On the rack.",
            "Mixer\tMélanger {egg}.\nCool\tRefroidir.\nOven.Heat\t{mins} pour {batch_id}.",
            "Cool: Done\nPlate: Bring to {table}\nOven.Heat: {mins}",
            "Cool, Mixer and Plate follow Oven.Heat. Change {table} to {seat}.",
        ]).unwrap();
        assert_eq!(data.keys, ["Oven.Heat", "Mixer", "Cool", "Plate"]);
        assert_eq!(
            data.fields,
            [
                "{batch_id}",
                "{token}",
                "{mins}",
                "{egg}",
                "{table}",
                "{seat}"
            ]
        );
        assert_eq!(
            data.documents,
            [
                vec![],
                vec![(1, vec![1, 3]), (2, vec![4, 4]), (3, vec![])],
                vec![(2, vec![4]), (3, vec![]), (1, vec![3, 1])],
                vec![(3, vec![]), (4, vec![5]), (1, vec![3])],
                vec![],
            ]
        );
        assert_eq!(
            data.notes[0],
            ["For K2 use +F1 and -F2.", "Keep the spelling of “K1”."]
        );
        assert!(data.notes[1..4].iter().all(Vec::is_empty));
        assert_eq!(data.notes[4], ["K3, K2 and K4 follow K1. Change F5 to F6."]);
    }

    #[test]
    fn note_replacement_respects_case_punctuation_and_whole_names() {
        let data=index(&[
            "East = private address {zip}\nEast-bound = {city}\nÉté = {Season}",
            "East = another {ZIP}\nEast-bound = {city}\nÉté = {Season}",
            "East! east CoEast East.bound East_side East-bound East-boundary.\nÉté uses {Season}, then {zip} and {ZIP}."
        ]).unwrap();
        assert_eq!(
            data.notes[2],
            [
                "K1! east CoEast East.bound East_side K2 East-boundary.",
                "K3 uses F3, then F1 and F4."
            ]
        );
        let projection = serde_json::json!([data.documents, data.notes]).to_string();
        assert!(!projection.contains("private address"));
        assert!(!projection.contains("another"));
    }

    #[test]
    fn opaque_identifiers_do_not_bypass_checks_on_literals_or_typed_secrets() {
        let bodies = [
            "PIN = Badge {token} at Elmwood".to_string(),
            "PIN = Reference {token}".to_string(),
            "For PIN print +{token}.".to_string(),
        ];
        let data = build(&bodies, &[]).unwrap();
        assert_eq!(data.notes[2], ["For K1 print +F1."]);
        let visible = serde_json::json!([data.documents, data.notes]).to_string();
        assert!(
            !visible.contains("PIN") && !visible.contains("token") && !visible.contains("Elmwood")
        );
        for secret in ["PIN", "{token}", "Elmwood", "For PIN", "Reference"] {
            assert!(build(&bodies, &[secret.into()]).is_none(), "{secret}");
        }
        for bad in [
            "Row = password is abc",
            "Row = private  key",
            "Row: API key goes here",
            "Row\tsecret {slot}",
            "Keep the password nearby",
            "Ask for credentials before {date}",
            "My PIN is 8437",
            "My PIN 8437",
            "Do not send the API\nkey",
        ] {
            assert!(index(&[&bodies[0], &bodies[1], bad]).is_none(), "{bad}");
        }
    }

    #[test]
    fn incomplete_catalogs_unknown_syntax_and_alias_collisions_fail_closed() {
        let first = "Left = {count}";
        let second = "Right = {total}";
        assert!(index(&[]).is_none());
        assert!(index(&[first, "Plain instructions"]).is_none());
        for bad in [
            "",
            " \n",
            "A =",
            "A: ",
            "= {v}",
            "A == x",
            "A = {v}\nA = {other}",
            "B = text\nordinary note",
            "A: text\nB = other",
            "A\tfirst\tsecond",
            "Bad key = {x}",
            "A..z = {x}",
            "A = {{v}}",
            "A = {v",
            "A = }",
            "A = {}",
            "A = {two words}",
            "A = {3x}",
            "A = {c..d}",
            "A = {a:b}",
            "A = \u{202e} hidden",
            "A = \u{0000}",
            "Use {count}}",
            "Use {count}{extra}",
            "Use Count{count}",
            "Use the value F3.",
            "K22: literal",
            "A = {K8}",
            "B = F29.",
            "Use +f003.",
            "A = \u{5c}{v}",
        ] {
            assert!(index(&[first, second, bad]).is_none(), "{bad:?}");
        }
    }
}
