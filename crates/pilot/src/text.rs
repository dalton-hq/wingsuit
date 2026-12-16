//! Text matching shared by the controller, teach mode and the agent manager, so a stop word,
//! a how-to question and an app named in the words are all read the same way.

/// Lower case, no punctuation at either end of a word, single spaces. Quote marks at a word's
/// edges go too, straight or curly; an apostrophe inside a word stays.
/// "  Stop! " → "stop"; "How do I reply?" → "how do i reply"; "in 'Numbers'" → "in numbers";
/// "don't" → "don't".
pub(crate) fn words(text: &str) -> String {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Filler a request may open with that hides neither the app nor the verb, longest first
/// (pinned). Only for matching the app and the verb: dictated text and the task loop's routing
/// (`drive::wants_loop`) keep every word.
pub(crate) const LEADING_FILLERS: [&str; 17] = [
    "hey wingsuit",
    "can you",
    "could you",
    "would you",
    "will you",
    "can u",
    "uhh",
    "uh",
    "umm",
    "um",
    "hey",
    "yo",
    "ok",
    "okay",
    "so",
    "please",
    "pls",
];
/// Filler a request may end with, longest first (pinned).
pub(crate) const TRAILING_FILLERS: [&str; 17] = [
    "when you get a chance",
    "if you can",
    "right now",
    "real quick",
    "for me",
    "will ya",
    "will you",
    "would ya",
    "quickly",
    "quick",
    "please",
    "pls",
    "thanks",
    "thx",
    "rn",
    "now",
    "asap",
];
/// Verbs that mean "open" with "up" after them: "pull up Notes" is "open Notes" (pinned).
pub(crate) const UP_VERBS: [&str; 6] = ["open", "pull", "bring", "fire", "start", "boot"];

/// The words said, with no filler hiding the app or the verb ([`LEADING_FILLERS`],
/// [`TRAILING_FILLERS`]), and "pull up X" (any of [`UP_VERBS`]) as "open X". The words kept are
/// as said (case and punctuation); a filler is matched on [`words`]. Never empties the words.
/// "uhh can you open up the calculator for me real quick" → "open the calculator".
pub(crate) fn unfilled(text: &str) -> String {
    let said: Vec<&str> = text.split_whitespace().collect();
    let bare: Vec<String> = said.iter().map(|w| words(w)).collect();
    let fits = |at: usize, phrase: &str| {
        let p: Vec<&str> = phrase.split(' ').collect();
        at + p.len() <= bare.len() && bare[at..at + p.len()].iter().zip(&p).all(|(w, p)| w == p)
    };
    let (mut from, mut to) = (0, said.len());
    // Leading: a word that is all punctuation goes too ("uh, …" leaves no empty word).
    loop {
        if from < to && bare[from].is_empty() {
            from += 1;
            continue;
        }
        match LEADING_FILLERS
            .iter()
            .map(|f| f.split(' ').count())
            .zip(LEADING_FILLERS)
            .find(|(n, f)| from + n < to && fits(from, f))
        {
            Some((n, _)) => from += n,
            None => break,
        }
    }
    loop {
        if to > from + 1 && bare[to - 1].is_empty() {
            to -= 1;
            continue;
        }
        match TRAILING_FILLERS
            .iter()
            .map(|f| f.split(' ').count())
            .zip(TRAILING_FILLERS)
            .find(|(n, f)| to >= from + n + 1 && fits(to - n, f))
        {
            Some((n, _)) => to -= n,
            None => break,
        }
    }
    let mut kept: Vec<String> = said[from..to].iter().map(|w| w.to_string()).collect();
    if kept.len() > 2 && bare[from + 1] == "up" && UP_VERBS.contains(&bare[from].as_str()) {
        kept.splice(0..2, ["open".to_string()]);
    }
    // What the trailing filler leaves: "spotify, will ya" ends "spotify" and not "spotify,".
    if let Some(last) = kept.last_mut() {
        let end = last.trim_end_matches([',', ';', '…', '-', '—']).len();
        if end > 0 {
            last.truncate(end);
        }
    }
    kept.join(" ")
}

#[cfg(test)]
mod tests {
    use super::{unfilled, words};

    /// QA 2026-12-16 (s03, s13 and friends): filler at either end, and "open up", never hide
    /// the app or the verb. One row per filler in the pinned lists.
    #[test]
    fn unfilled_drops_filler_at_either_end_as_a_table() {
        let rows = [
            (
                "open up the calculator for me real quick",
                "open the calculator",
            ),
            ("uhh open that pic in preview", "open that pic in preview"),
            ("uh open notes", "open notes"),
            ("um open notes", "open notes"),
            ("umm open notes", "open notes"),
            ("hey open notes", "open notes"),
            ("yo open notes", "open notes"),
            ("ok open notes", "open notes"),
            ("okay, open notes", "open notes"),
            ("so open notes", "open notes"),
            ("please open notes", "open notes"),
            ("pls open notes", "open notes"),
            ("can you open notes", "open notes"),
            ("could you open notes", "open notes"),
            ("would you open notes", "open notes"),
            ("will you open notes", "open notes"),
            ("can u open notes", "open notes"),
            ("hey wingsuit open notes", "open notes"),
            ("uhh hey can you open notes", "open notes"),
            ("open notes for me", "open notes"),
            ("open notes real quick", "open notes"),
            ("open notes quick", "open notes"),
            ("open notes quickly", "open notes"),
            ("open notes please", "open notes"),
            ("open notes pls", "open notes"),
            ("open notes thanks", "open notes"),
            ("open notes thx", "open notes"),
            ("open notes rn", "open notes"),
            ("open notes right now", "open notes"),
            ("open notes now", "open notes"),
            ("flip shuffle on spotify will ya", "flip shuffle on spotify"),
            ("open notes will you", "open notes"),
            ("open notes would ya", "open notes"),
            ("open notes asap", "open notes"),
            ("open notes if you can", "open notes"),
            ("open notes when you get a chance", "open notes"),
            ("open notes, for me, real quick.", "open notes"),
            ("pull up Notes", "open Notes"),
            ("bring up the calculator", "open the calculator"),
            ("fire up Spotify", "open Spotify"),
            ("start up Xcode", "open Xcode"),
            ("boot up Safari", "open Safari"),
            ("open up Safari", "open Safari"),
            // Never empties the words, and keeps a word that only looks like filler inside.
            ("please", "please"),
            ("thanks", "thanks"),
            ("so open it now", "open it"),
            ("click reply in Mail", "click reply in Mail"),
            ("scroll up", "scroll up"),
        ];
        for (said, want) in rows {
            assert_eq!(unfilled(said), want, "{said:?}");
        }
    }

    #[test]
    fn words_normalises_case_punctuation_and_spaces() {
        assert_eq!(words("  Stop! "), "stop");
        assert_eq!(words("How do I reply?"), "how do i reply");
        assert_eq!(words("Don't, please."), "don't please");
        assert_eq!(
            words("update totals in Numbers"),
            "update totals in numbers"
        );
        assert_eq!(words("— …"), "");
    }

    /// Quote marks at a word's edges go, straight or curly; an apostrophe inside a word stays.
    #[test]
    fn words_trims_quote_marks_and_keeps_inner_apostrophes() {
        assert_eq!(words("in 'Numbers'"), "in numbers");
        assert_eq!(words("in \"Numbers\""), "in numbers");
        assert_eq!(words("in ‘Numbers’"), "in numbers");
        assert_eq!(words("in “Numbers”"), "in numbers");
        assert_eq!(words("'B'"), "b");
        assert_eq!(words("don't"), "don't");
        assert_eq!(words("‘don’t’"), "don’t");
    }
}
