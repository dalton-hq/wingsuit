//! `/v1/systemone` request and answer types. Wire facts: `docs/reference/systemone.md`.
//!
//! Requests serialize exactly as the servers expect. Responses are not deserialized directly:
//! [`parse_response`] reads the server's JSON and normalises the differences between Kev and
//! Verdict (§8 item 7), so callers never see `confidence`, `score` or the response `model`.

use crate::DecideError;
use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// One bundle of independent questions about one state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemOneRequest {
    pub state: String,
    /// Kev echoes it; Verdict ignores it. [`HttpDecider`](crate::HttpDecider) fills an empty one
    /// with its own model.
    pub model: String,
    pub questions: BTreeMap<String, Question>,
}

/// A question. Every type carries `instructions`, because Verdict requires them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Question {
    /// Yes or no. The answer is P(yes).
    #[serde(rename = "noul")]
    Noul {
        instructions: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        criteria: Option<NoulCriteria>,
    },
    /// Pick one option: `{name: description}`.
    #[serde(rename = "choice")]
    Choice {
        instructions: String,
        criteria: Criteria,
    },
    /// Pick a level, lowest first.
    #[serde(rename = "score")]
    Score {
        instructions: String,
        criteria: Vec<String>,
    },
}

impl Question {
    /// The wire `type`.
    pub fn kind(&self) -> &'static str {
        match self {
            Question::Noul { .. } => "noul",
            Question::Choice { .. } => "choice",
            Question::Score { .. } => "score",
        }
    }
}

/// The options of a `choice` question, `{name: description}`, **in the order they are sent**.
///
/// Kev reads options in the order it receives them (`systemone.md` §3), so the order is part of
/// the question. It serializes as a JSON object in insertion order and deserializes keeping the
/// input order. A repeated name keeps its first position and takes the last description.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Criteria(Vec<(String, String)>);

impl Criteria {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds an option, or replaces the description of one already present (keeping its place).
    pub fn push(&mut self, name: impl Into<String>, description: impl Into<String>) {
        let (name, description) = (name.into(), description.into());
        match self.0.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = description,
            None => self.0.push((name, description)),
        }
    }

    /// Option names, in order.
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.iter().map(|(k, _)| k)
    }

    /// `(name, description)` pairs, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.0.iter().map(|(k, v)| (k, v))
    }

    pub fn get(&self, name: &str) -> Option<&String> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl FromIterator<(String, String)> for Criteria {
    fn from_iter<I: IntoIterator<Item = (String, String)>>(iter: I) -> Self {
        let mut c = Criteria::new();
        for (k, v) in iter {
            c.push(k, v);
        }
        c
    }
}

impl From<Vec<(String, String)>> for Criteria {
    fn from(v: Vec<(String, String)>) -> Self {
        v.into_iter().collect()
    }
}

/// Sorted by name: only for callers that do not care about the order.
impl From<BTreeMap<String, String>> for Criteria {
    fn from(m: BTreeMap<String, String>) -> Self {
        m.into_iter().collect()
    }
}

impl Serialize for Criteria {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Criteria {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Criteria;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object of option names and descriptions")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Criteria, A::Error> {
                let mut c = Criteria::new();
                while let Some((k, v)) = m.next_entry::<String, String>()? {
                    c.push(k, v);
                }
                Ok(c)
            }
        }
        d.deserialize_map(V)
    }
}

/// Optional descriptions of what "yes" and "no" mean for a yes/no question.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoulCriteria {
    #[serde(rename = "true", default, skip_serializing_if = "Option::is_none")]
    pub yes: Option<String>,
    #[serde(rename = "false", default, skip_serializing_if = "Option::is_none")]
    pub no: Option<String>,
}

/// A normalised answer. Every number comes from the server's `probabilities` (or `noul`).
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// P(yes).
    Noul { yes: f32 },
    /// The most probable option, and a probability for every option in the question.
    Choice {
        best: String,
        probs: BTreeMap<String, f32>,
    },
    /// `best` is the 0-based index of the most probable level (not the server's expected
    /// level), and `probs` has one entry per level.
    Score { best: u32, probs: Vec<f32> },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SystemOneResponse {
    pub answers: BTreeMap<String, Answer>,
    /// Kev's `latency_ms` (model time, no queueing or HTTP). Verdict does not report it.
    pub server_ms: Option<f64>,
}

/// Reads a 2xx `/v1/systemone` body into [`SystemOneResponse`].
///
/// `req` is the request that produced it: every question must have an answer of the same type,
/// and every option or level must have a probability. Answers to questions not in `req` are
/// ignored, and so are `model`, `usage`, `confidence`, `score` and `legend`.
pub fn parse_response(
    raw: &Value,
    req: &SystemOneRequest,
) -> Result<SystemOneResponse, DecideError> {
    let answers = raw
        .get("answers")
        .and_then(Value::as_object)
        .ok_or_else(|| parse_err("the response has no `answers` object".into()))?;
    let mut out = BTreeMap::new();
    for (id, q) in &req.questions {
        let a = answers
            .get(id)
            .ok_or_else(|| parse_err(format!("no answer for question `{id}`")))?;
        out.insert(id.clone(), parse_answer(id, q, a)?);
    }
    Ok(SystemOneResponse {
        answers: out,
        server_ms: raw.get("latency_ms").and_then(Value::as_f64),
    })
}

fn parse_answer(id: &str, q: &Question, a: &Value) -> Result<Answer, DecideError> {
    let ty = a.get("type").and_then(Value::as_str).unwrap_or("");
    if ty != q.kind() {
        return Err(parse_err(format!(
            "question `{id}` is a {} question, but its answer has type `{ty}`",
            q.kind()
        )));
    }
    match q {
        Question::Noul { .. } => {
            let yes = a
                .get("noul")
                .and_then(Value::as_f64)
                .ok_or_else(|| parse_err(format!("yes/no answer `{id}` has no `noul` number")))?;
            Ok(Answer::Noul { yes: yes as f32 })
        }
        Question::Choice { criteria, .. } => {
            let raw = probabilities(id, a)?;
            let mut probs = BTreeMap::new();
            for name in criteria.keys() {
                probs.insert(name.clone(), probability(id, raw, name)?);
            }
            let max = probs.values().copied().fold(f32::NEG_INFINITY, f32::max);
            // Ties go to the server's own `choice`, which follows the option order it was sent.
            let server = a.get("choice").and_then(Value::as_str);
            let best = server
                .filter(|c| probs.get(*c) == Some(&max))
                .map(str::to_string)
                .or_else(|| {
                    probs
                        .iter()
                        .find(|(_, p)| **p == max)
                        .map(|(k, _)| k.clone())
                })
                .ok_or_else(|| parse_err(format!("choice `{id}` has no options")))?;
            Ok(Answer::Choice { best, probs })
        }
        Question::Score { criteria, .. } => {
            let raw = probabilities(id, a)?;
            let probs = (0..criteria.len())
                .map(|i| probability(id, raw, &i.to_string()))
                .collect::<Result<Vec<f32>, _>>()?;
            let best =
                argmax(&probs).ok_or_else(|| parse_err(format!("score `{id}` has no levels")))?;
            Ok(Answer::Score {
                best: best as u32,
                probs,
            })
        }
    }
}

fn probabilities<'a>(id: &str, a: &'a Value) -> Result<&'a Map<String, Value>, DecideError> {
    a.get("probabilities")
        .and_then(Value::as_object)
        .ok_or_else(|| parse_err(format!("answer `{id}` has no `probabilities` object")))
}

fn probability(id: &str, raw: &Map<String, Value>, key: &str) -> Result<f32, DecideError> {
    raw.get(key)
        .and_then(Value::as_f64)
        .map(|p| p as f32)
        .ok_or_else(|| parse_err(format!("answer `{id}` has no probability for `{key}`")))
}

/// Index of the first largest value.
fn argmax(probs: &[f32]) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, p) in probs.iter().enumerate() {
        if best.is_none_or(|b| *p > probs[b]) {
            best = Some(i);
        }
    }
    best
}

fn parse_err(msg: String) -> DecideError {
    DecideError::Parse(msg)
}
