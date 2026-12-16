//! The names of secret fields, shared by the planner (a value said for one), the candidate lines
//! (a field whose value is never shown) and the driver (a field treated as a password field).

/// Words before "pin" that make it the noun ("my PIN"), not the verb ("pin this tab").
const PIN_LEADS: [&str; 4] = ["the", "my", "your", "a"];
/// Words after "pin" that make it the noun ("PIN code").
const PIN_TAILS: [&str; 2] = ["code", "number"];
/// One-word secret nouns.
const NOUNS: [&str; 7] = [
    "password",
    "passcode",
    "passphrase",
    "cvv",
    "cvc",
    "otp",
    "ssn",
];
/// Words that, before "code", name a secret one: "security code", "2FA code".
const CODES: [&str; 4] = ["security", "verification", "one-time", "2fa"];

/// A word as the rules compare it: no punctuation at its ends, lower case.
pub fn word(w: &str) -> String {
    w.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// The end (exclusive) of a secret noun that starts at `words[i]` (words as [`word`] gives
/// them), if one does. The nouns: password, passcode, passphrase, PIN, security code,
/// verification code, one-time code ("one time code" too), OTP, 2FA code, CVV, CVC and SSN.
/// "pin" counts only as the noun: after "the", "my", "your" or "a", or before "code" or
/// "number".
pub fn secret_at(words: &[String], i: usize) -> Option<usize> {
    let at = |k: usize| words.get(k).map(String::as_str);
    let w = words[i].as_str();
    match w {
        _ if NOUNS.contains(&w) => Some(i + 1),
        _ if CODES.contains(&w) && at(i + 1) == Some("code") => Some(i + 2),
        "one" if at(i + 1) == Some("time") && at(i + 2) == Some("code") => Some(i + 3),
        "pin" if at(i + 1).is_some_and(|n| PIN_TAILS.contains(&n)) => Some(i + 2),
        "pin" if i > 0 && PIN_LEADS.contains(&words[i - 1].as_str()) => Some(i + 1),
        _ => None,
    }
}

/// Whether the words name a secret field ([`secret_at`]), as whole words in any case.
pub fn names_secret(text: &str) -> bool {
    let words: Vec<String> = text.split_whitespace().map(word).collect();
    (0..words.len()).any(|i| secret_at(&words, i).is_some())
}
