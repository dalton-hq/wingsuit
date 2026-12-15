//! A reply to an open ask, read from what the user said or typed: a number in any of the ways
//! people say one ("2", "two", "number two", "the second one", "#2", "option 2"), or a skip
//! ("skip", "none", "cancel", "never mind"). Anything else is not an answer.

use crate::text::words;

/// What the words answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskReply {
    /// The numbered choice.
    Choice(u32),
    Skip,
}

/// Words that skip the ask (pinned).
const SKIP: [&str; 5] = ["skip", "none", "cancel", "never mind", "nevermind"];
/// Number words, from one.
const CARDINALS: [&str; 9] = [
    "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
];
/// Ordinal words, from first.
const ORDINALS: [&str; 9] = [
    "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
];

/// The answer `text` gives to an open ask, if it is one. Case and punctuation at word edges
/// do not matter.
pub fn parse_answer(text: &str) -> Option<AskReply> {
    let said = words(text);
    if SKIP.contains(&said.as_str()) {
        return Some(AskReply::Skip);
    }
    let mut toks: Vec<&str> = said.split(' ').filter(|t| !t.is_empty()).collect();
    // "the second (one)": after "the", only an ordinal ("the one" is no number).
    let the = toks.first() == Some(&"the");
    if the {
        toks.remove(0);
    }
    if toks.len() > 1 && toks.last() == Some(&"one") {
        toks.pop();
    }
    if !the && toks.len() == 2 && matches!(toks[0], "number" | "option" | "choice") {
        toks.remove(0);
    }
    let [tok] = toks.as_slice() else {
        return None;
    };
    let n = match ordinal(tok) {
        Some(n) => n,
        None if the => return None,
        None => cardinal(tok)?,
    };
    (n >= 1).then_some(AskReply::Choice(n))
}

/// "second", "2nd".
fn ordinal(tok: &str) -> Option<u32> {
    if let Some(i) = ORDINALS.iter().position(|w| *w == tok) {
        return Some(i as u32 + 1);
    }
    let digits = ["st", "nd", "rd", "th"]
        .iter()
        .find_map(|suffix| tok.strip_suffix(suffix))?;
    digits.parse().ok()
}

/// "two", "2".
fn cardinal(tok: &str) -> Option<u32> {
    if let Some(i) = CARDINALS.iter().position(|w| *w == tok) {
        return Some(i as u32 + 1);
    }
    if tok.chars().all(|c| c.is_ascii_digit()) {
        return tok.parse().ok();
    }
    None
}
