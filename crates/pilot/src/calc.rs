//! Arithmetic said like a teammate says it ("what's 18% of 245", "1299 x 3", "120 split three
//! ways"), answered at once: no model, no window.
//!
//! The whole request must be a calculation. One word that is not part of it ("type 3+4 in the
//! doc", "what's 240 split 3 ways? stick it in a doc") and this answers nothing: the request
//! goes on as before.

/// Words said before a calculation: "hey, what's …", "how much is …".
const LEADS: [&str; 18] = [
    "hey",
    "ok",
    "okay",
    "so",
    "um",
    "quick",
    "what's",
    "whats",
    "what",
    "is",
    "how",
    "much",
    "much's",
    "calculate",
    "compute",
    "work",
    "out",
    "does",
];
/// Words said after one: "… equal", "… rn".
const TAILS: [&str; 7] = [
    "equal", "equals", "rn", "please", "exactly", "again", "then",
];
/// Number words, zero to twenty.
const NUMBER_WORDS: [&str; 21] = [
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

/// The answer to `text` when it is only a calculation, in plain words with the expression:
/// "18% of 245 is 44.1".
pub fn answer(text: &str) -> Option<String> {
    let mut toks = tokens(text)?;
    strip_ends(&mut toks);
    special(&toks).or_else(|| general(&toks))
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Op(char),
    Open,
    Close,
    Pct,
    Word(String),
}

/// The words as tokens: numbers (thousands commas and number words read), operators, and
/// every other word as itself.
fn tokens(text: &str) -> Option<Vec<Tok>> {
    let text = text.trim().to_lowercase().replace(['’', '‘'], "'");
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let mut s = String::new();
            while i < chars.len() {
                let d = chars[i];
                let thousands = d == ','
                    && s.chars().all(|c| c.is_ascii_digit())
                    && chars
                        .get(i + 1..i + 4)
                        .is_some_and(|n| n.iter().all(char::is_ascii_digit))
                    && !chars.get(i + 4).is_some_and(char::is_ascii_digit);
                if d.is_ascii_digit() || (d == '.' && !s.contains('.')) {
                    s.push(d);
                } else if !thousands {
                    break;
                }
                i += 1;
            }
            // A sentence's full stop after a number: "… 62.40." reads as the end.
            let s = s.trim_end_matches('.');
            out.push(Tok::Num(s.parse().ok()?));
            continue;
        }
        if c.is_alphabetic() {
            let mut w = String::new();
            while i < chars.len() && (chars[i].is_alphabetic() || chars[i] == '\'') {
                w.push(chars[i]);
                i += 1;
            }
            out.extend(word(&w));
            continue;
        }
        i += 1;
        match c {
            '+' => out.push(Tok::Op('+')),
            '-' | '−' | '–' => out.push(Tok::Op('-')),
            '*' | '×' | '·' => out.push(Tok::Op('*')),
            '/' | '÷' => out.push(Tok::Op('/')),
            '^' => out.push(Tok::Op('^')),
            '(' => out.push(Tok::Open),
            ')' => out.push(Tok::Close),
            '%' => out.push(Tok::Pct),
            '²' => out.extend([Tok::Op('^'), Tok::Num(2.0)]),
            '³' => out.extend([Tok::Op('^'), Tok::Num(3.0)]),
            c if c.is_whitespace() || matches!(c, '?' | '!' | ',' | '.' | '=') => {}
            _ => return None,
        }
    }
    Some(phrases(out))
}

/// One word as tokens: an operator word, a number word, or the word itself.
fn word(w: &str) -> Vec<Tok> {
    if let Some(n) = NUMBER_WORDS.iter().position(|n| *n == w) {
        return vec![Tok::Num(n as f64)];
    }
    let op = match w {
        "plus" | "add" => '+',
        "minus" | "less" => '-',
        "times" | "x" => '*',
        "over" => '/',
        "percent" => return vec![Tok::Pct],
        "squared" => return vec![Tok::Op('^'), Tok::Num(2.0)],
        "cubed" => return vec![Tok::Op('^'), Tok::Num(3.0)],
        _ => return vec![Tok::Word(w.to_string())],
    };
    vec![Tok::Op(op)]
}

/// Operators said in several words: "multiplied by", "divided by", "to the power of".
fn phrases(toks: Vec<Tok>) -> Vec<Tok> {
    let is = |t: Option<&Tok>, w: &str| matches!(t, Some(Tok::Word(x)) if x == w);
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let t = toks.get(i);
        if (is(t, "multiplied") || is(t, "divided")) && is(toks.get(i + 1), "by") {
            out.push(Tok::Op(if is(t, "multiplied") { '*' } else { '/' }));
            i += 2;
        } else if is(t, "to")
            && is(toks.get(i + 1), "the")
            && is(toks.get(i + 2), "power")
            && is(toks.get(i + 3), "of")
        {
            out.push(Tok::Op('^'));
            i += 4;
        } else if is(t, "raised") && is(toks.get(i + 1), "to") {
            out.push(Tok::Op('^'));
            i += 2;
        } else {
            out.push(toks[i].clone());
            i += 1;
        }
    }
    out
}

/// Drops the lead-in ("hey, what's") and the tail ("… equal").
fn strip_ends(toks: &mut Vec<Tok>) {
    let lead = toks
        .iter()
        .take_while(|t| matches!(t, Tok::Word(w) if LEADS.contains(&w.as_str())))
        .count();
    toks.drain(..lead);
    while matches!(toks.last(), Some(Tok::Word(w)) if TAILS.contains(&w.as_str())) {
        toks.pop();
    }
}

/// Percent of, a tip, and a split: the forms said in words.
fn special(toks: &[Tok]) -> Option<String> {
    use Tok::{Num, Pct, Word};
    let w = |t: &Tok, any: &[&str]| matches!(t, Word(x) if any.contains(&x.as_str()));
    if toks.iter().any(|t| matches!(t, Num(v) if !showable(*v))) {
        return None;
    }
    let fmt = |v: f64| number(v, false);
    match toks {
        [Num(p), Pct, of, Num(m)] if w(of, &["of"]) => Some(format!(
            "{}% of {} is {}",
            fmt(*p),
            fmt(*m),
            result(p * m / 100.0)?
        )),
        [Num(p), Pct, tip, on, Num(m)] if w(tip, &["tip"]) && w(on, &["on", "for", "of"]) => {
            let tip = p * m / 100.0;
            Some(format!(
                "A {}% tip on {} is {}, so {} in all",
                fmt(*p),
                fmt(*m),
                result(tip)?,
                result(m + tip)?
            ))
        }
        [Num(m), split, Num(n), ways] | [split, Num(m), Num(n), ways]
            if w(split, &["split"]) && w(ways, &["ways", "way"]) =>
        {
            split_answer(*m, *n)
        }
        [split, Num(m), by, Num(n)] | [Num(m), split, by, Num(n)]
            if w(split, &["split"]) && w(by, &["between", "among", "by"]) =>
        {
            split_answer(*m, *n)
        }
        [split, Num(m), by, Num(n), people] | [Num(m), split, by, Num(n), people]
            if w(split, &["split"])
                && w(by, &["between", "among", "by"])
                && w(people, &["people", "ways", "of", "us", "friends"]) =>
        {
            split_answer(*m, *n)
        }
        _ => None,
    }
}

fn split_answer(m: f64, n: f64) -> Option<String> {
    if n < 1.0 || n.fract() != 0.0 {
        return None;
    }
    Some(format!(
        "{} split {} ways is {} each",
        number(m, false),
        number(n, false),
        result(m / n)?
    ))
}

/// A calculation with operators: at least one, and every token used.
fn general(toks: &[Tok]) -> Option<String> {
    if !toks.iter().any(|t| matches!(t, Tok::Op(_))) {
        return None;
    }
    let mut p = Parser { toks, at: 0 };
    let e = p.expr()?;
    if p.at != toks.len() {
        return None;
    }
    let shown = e.show();
    match e.eval()? {
        Value::Zero => Some(format!("{shown} has no answer")),
        Value::Num(v) => Some(format!("{shown} is {}", result(v)?)),
    }
}

#[derive(Debug)]
enum Expr {
    Num(f64),
    Paren(Box<Expr>),
    Neg(Box<Expr>),
    Bin(char, Box<Expr>, Box<Expr>),
}

enum Value {
    Num(f64),
    /// Divided by zero.
    Zero,
}

impl Expr {
    /// `None` when a number on the way cannot be shown exactly ([`showable`]).
    fn eval(&self) -> Option<Value> {
        let v = match self {
            Expr::Num(v) => *v,
            Expr::Paren(e) => return e.eval(),
            Expr::Neg(e) => match e.eval()? {
                Value::Num(v) => -v,
                z => return Some(z),
            },
            Expr::Bin(op, a, b) => {
                let (Value::Num(a), Value::Num(b)) = (a.eval()?, b.eval()?) else {
                    return Some(Value::Zero);
                };
                match op {
                    '+' => a + b,
                    '-' => a - b,
                    '*' => a * b,
                    '/' if b == 0.0 => return Some(Value::Zero),
                    '/' => a / b,
                    _ => a.powf(b),
                }
            }
        };
        showable(v).then_some(Value::Num(v))
    }

    fn show(&self) -> String {
        match self {
            Expr::Num(v) => number(*v, false),
            Expr::Paren(e) => format!("({})", e.show()),
            Expr::Neg(e) => format!("-{}", e.show()),
            Expr::Bin('^', a, b) => match **b {
                Expr::Num(2.0) => format!("{}²", a.show()),
                Expr::Num(3.0) => format!("{}³", a.show()),
                _ => format!("{}^{}", a.show(), b.show()),
            },
            Expr::Bin(op, a, b) => {
                let op = match op {
                    '+' => "+",
                    '-' => "−",
                    '*' => "×",
                    _ => "÷",
                };
                format!("{} {op} {}", a.show(), b.show())
            }
        }
    }
}

/// expr := term (('+'|'-') term)*; term := unary (('*'|'/') unary)*;
/// unary := '-' unary | power; power := primary ('^' unary)?; primary := number | '(' expr ')'.
/// So "-2^2" is -(2^2), and "2^-2" still reads.
struct Parser<'a> {
    toks: &'a [Tok],
    at: usize,
}

impl Parser<'_> {
    fn op(&mut self, any: &[char]) -> Option<char> {
        match self.toks.get(self.at) {
            Some(Tok::Op(c)) if any.contains(c) => {
                self.at += 1;
                Some(*c)
            }
            _ => None,
        }
    }

    fn expr(&mut self) -> Option<Expr> {
        let mut e = self.term()?;
        while let Some(op) = self.op(&['+', '-']) {
            e = Expr::Bin(op, Box::new(e), Box::new(self.term()?));
        }
        Some(e)
    }

    fn term(&mut self) -> Option<Expr> {
        let mut e = self.unary()?;
        while let Some(op) = self.op(&['*', '/']) {
            e = Expr::Bin(op, Box::new(e), Box::new(self.unary()?));
        }
        Some(e)
    }

    fn unary(&mut self) -> Option<Expr> {
        if self.op(&['-']).is_some() {
            return Some(Expr::Neg(Box::new(self.unary()?)));
        }
        self.power()
    }

    fn power(&mut self) -> Option<Expr> {
        let base = self.primary()?;
        if self.op(&['^']).is_some() {
            return Some(Expr::Bin('^', Box::new(base), Box::new(self.unary()?)));
        }
        Some(base)
    }

    fn primary(&mut self) -> Option<Expr> {
        match self.toks.get(self.at)? {
            Tok::Num(v) => {
                self.at += 1;
                Some(Expr::Num(*v))
            }
            Tok::Open => {
                self.at += 1;
                let e = self.expr()?;
                if self.toks.get(self.at) != Some(&Tok::Close) {
                    return None;
                }
                self.at += 1;
                Some(Expr::Paren(Box::new(e)))
            }
            _ => None,
        }
    }
}

/// The largest magnitude answered: every whole number up to it is exact in an f64.
const LARGEST: f64 = 1e15;
/// The smallest magnitude answered, but for zero: four decimals still show it.
const SMALLEST: f64 = 1e-4;

/// Whether `v` can be said without losing it: finite (scaled to four decimals too), not past
/// [`LARGEST`], and not rounded away to zero.
fn showable(v: f64) -> bool {
    v == 0.0 || (SMALLEST..=LARGEST).contains(&v.abs())
}

/// A result as said: at most 4 decimals, no float noise, thousands commas from 10,000.
fn result(v: f64) -> Option<String> {
    showable(v).then(|| number(v, true))
}

fn number(v: f64, commas: bool) -> String {
    let r = (v * 10_000.0).round() / 10_000.0;
    let r = if r == 0.0 { 0.0 } else { r };
    let s = format!("{r:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if !commas || r.abs() < 10_000.0 {
        return s.to_string();
    }
    let (int, frac) = s.split_once('.').map_or((s, None), |(i, f)| (i, Some(f)));
    let (sign, digits) = int.strip_prefix('-').map_or(("", int), |d| ("-", d));
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    match frac {
        Some(f) => format!("{sign}{grouped}.{f}"),
        None => format!("{sign}{grouped}"),
    }
}

#[cfg(test)]
mod tests {
    use super::answer;

    /// Pinned: the teammate suite's wordings and their close variants.
    #[test]
    fn calculations_answer_in_plain_words() {
        let table = [
            ("what's 18% of 245", "18% of 245 is 44.1"),
            ("whats 18 percent of 245?", "18% of 245 is 44.1"),
            ("what is 1299 times 3", "1299 × 3 is 3897"),
            ("1299 x 3", "1299 × 3 is 3897"),
            ("what's 1,299 times 3", "1299 × 3 is 3897"),
            ("245 * 0.18", "245 × 0.18 is 44.1"),
            ("what's 120 split three ways", "120 split 3 ways is 40 each"),
            ("120 split 3 ways", "120 split 3 ways is 40 each"),
            ("split 84.60 between 4", "84.6 split 4 ways is 21.15 each"),
            ("split 100 three ways", "100 split 3 ways is 33.3333 each"),
            (
                "15% tip on 62.40",
                "A 15% tip on 62.4 is 9.36, so 71.76 in all",
            ),
            ("what's 2^10", "2^10 is 1024"),
            ("what's 2 to the power of 10", "2^10 is 1024"),
            ("how much is 3 plus 4 times 2", "3 + 4 × 2 is 11"),
            ("what is (3 + 4) * 2", "(3 + 4) × 2 is 14"),
            ("what's 10 divided by 4", "10 ÷ 4 is 2.5"),
            ("100 minus 7", "100 − 7 is 93"),
            ("what's 0.1 + 0.2", "0.1 + 0.2 is 0.3"),
            ("what's twenty times three", "20 × 3 is 60"),
            ("calculate 12 squared", "12² is 144"),
            ("what is 7 / 3", "7 ÷ 3 is 2.3333"),
            ("what's 12500 times 4", "12500 × 4 is 50,000"),
            ("Hey, what's 1/0?", "1 ÷ 0 has no answer"),
        ];
        for (said, want) in table {
            assert_eq!(answer(said).as_deref(), Some(want), "{said}");
        }
    }

    /// A leading minus applies after the power, as it is usually read.
    #[test]
    fn a_power_binds_tighter_than_a_leading_minus() {
        let table = [
            ("-2^2", "-2² is -4"),
            ("minus 3 squared", "-3² is -9"),
            ("(-2)^2", "(-2)² is 4"),
            ("-2^3", "-2³ is -8"),
            ("2^-2", "2^-2 is 0.25"),
            ("10 - 3^2", "10 − 3² is 1"),
            ("-2 * 3", "-2 × 3 is -6"),
            ("--2^2", "--2² is 4"),
        ];
        for (said, want) in table {
            assert_eq!(answer(said).as_deref(), Some(want), "{said}");
        }
    }

    /// Numbers a float cannot show exactly, or that four decimals would round away, are not
    /// answered here.
    #[test]
    fn numbers_past_what_can_be_shown_exactly_are_left_alone() {
        for said in [
            "10^305",
            "what's 10^400",
            "1/30000",
            "0.00001 + 1",
            "12345678901234567 * 3",
            "99999999 * 999999999",
            "10^16 - 10^16",
            "0.00001% of 500",
            "what's 5% of 10000000000000000",
            "15% tip on 0.00002",
            "split 10000000000000000 2 ways",
        ] {
            assert_eq!(answer(said), None, "{said}");
        }
        let table = [
            ("18% of 245", "18% of 245 is 44.1"),
            ("1299 x 3", "1299 × 3 is 3897"),
            ("1/10000", "1 ÷ 10000 is 0.0001"),
            ("5 - 5", "5 − 5 is 0"),
            ("10^15", "10^15 is 1,000,000,000,000,000"),
            ("1/0", "1 ÷ 0 has no answer"),
        ];
        for (said, want) in table {
            assert_eq!(answer(said).as_deref(), Some(want), "{said}");
        }
    }

    /// Words that are not all a calculation are no calculation.
    #[test]
    fn anything_more_than_a_calculation_is_left_alone() {
        for said in [
            "type 3+4 in the doc",
            "whats 240 split 3 ways? stick the number in a new doc and save it as split.txt in tests",
            "open calculator",
            "what's the total on the acme invoice",
            "set the font to 14",
            "what's 3",
            "14",
            "what is the time",
            "click 3",
            "scroll down 3 times",
            "write 2 plus 2 equals 4",
            "",
            "what's 18% of",
            "split the screen 2 ways",
        ] {
            assert_eq!(answer(said), None, "{said}");
        }
    }
}
