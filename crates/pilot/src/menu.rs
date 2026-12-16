//! Menu-bar commands in a step: the `menu_name` rule and the risk floor for menu titles.
//!
//! When a step's words, normalized ([`normalize`]), name exactly one enabled menu command, it
//! is picked with no model call ("play" → Playback › Play, "skip this song" → Playback › Next).
//! Volume said like a teammate counts too ("knock it down a notch" → Playback › Volume Down).
//! Two items with the same title in different menus leave it to the models.

use wingsuit_proto::screen::MenuCommand;

/// The `decide.rule` name of a menu command picked by its title.
pub const MENU_RULE: &str = "menu_name";

/// Filler dropped from the words before they are matched, longest first (pinned).
const FILLER: [&[&str]; 18] = [
    &["go", "ahead", "and"],
    &["can", "you"],
    &["could", "you"],
    &["would", "you"],
    &["for", "me"],
    &["please"],
    &["just"],
    &["now"],
    &["the"],
    &["a"],
    &["an"],
    &["hey"],
    &["yo"],
    &["it"],
    &["this"],
    &["that"],
    &["wingsuit"],
    &["ok"],
];
/// Words that only say what is playing: "next song" is "next" (pinned).
const MEDIA_WORDS: [&str; 4] = ["song", "track", "songs", "tracks"];
/// What people say for a title (pinned): "skip" is Next.
const SYNONYMS: [(&str, &str); 1] = [("skip", "next")];

/// Lowercased words, punctuation stripped (an apostrophe stays inside a word), filler dropped.
pub fn normalize(text: &str) -> Vec<String> {
    let words: Vec<String> = text
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '\u{2019}'))
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
                .replace('\u{2019}', "'")
        })
        .filter(|w| !w.is_empty())
        .collect();
    let mut out = Vec::with_capacity(words.len());
    let mut i = 0;
    'next: while i < words.len() {
        for f in FILLER {
            if words.len() - i >= f.len()
                && words[i..i + f.len()].iter().zip(f).all(|(w, f)| w == f)
            {
                i += f.len();
                continue 'next;
            }
        }
        out.push(words[i].clone());
        i += 1;
    }
    out
}

/// The ways the words may name a title: as said, without song/track words, and with a synonym.
fn forms(said: &[String]) -> Vec<Vec<String>> {
    let mut forms = vec![said.to_vec()];
    let bare: Vec<String> = said
        .iter()
        .filter(|w| !MEDIA_WORDS.contains(&w.as_str()))
        .cloned()
        .collect();
    if !bare.is_empty() && bare != said {
        forms.push(bare);
    }
    for f in forms.clone() {
        let swapped: Vec<String> = f
            .iter()
            .map(|w| {
                SYNONYMS
                    .iter()
                    .find(|(from, _)| from == w)
                    .map_or_else(|| w.clone(), |(_, to)| (*to).to_string())
            })
            .collect();
        if swapped != f {
            forms.push(swapped);
        }
    }
    forms
}

/// The one enabled menu command the words name by its title, if exactly one does; else the one
/// volume item the words ask for ("knock it down a notch" → Volume Down).
pub fn menu_by_rule<'a>(cmds: &'a [MenuCommand], said: &str) -> Option<&'a MenuCommand> {
    by_title(cmds, said).or_else(|| wingsuit_eyes::menu::volume_item(cmds, said))
}

/// The one enabled menu command the words name by its title, if exactly one does.
fn by_title<'a>(cmds: &'a [MenuCommand], said: &str) -> Option<&'a MenuCommand> {
    let said = normalize(said);
    if said.is_empty() {
        return None;
    }
    let forms = forms(&said);
    let mut hits = cmds.iter().filter(|c| {
        c.enabled
            && c.path.last().is_some_and(|t| {
                let title = normalize_title(t);
                !title.is_empty() && forms.contains(&title)
            })
    });
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}

/// A title as words: lowercased, punctuation and ellipses stripped, nothing dropped.
fn normalize_title(title: &str) -> Vec<String> {
    title
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '\u{2019}'))
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
                .replace('\u{2019}', "'")
        })
        .filter(|w| !w.is_empty())
        .collect()
}

/// Menu words that end, close or lose something (pinned): a menu command with one is Risky and
/// counts down, as a button with a risky word does (`risk::RISKY_WORDS` covers the rest).
const MENU_RISKY: [&[&str]; 9] = [
    &["quit"],
    &["close"],
    &["restart"],
    &["shut", "down"],
    &["log", "out"],
    &["don't", "save"],
    &["revert"],
    &["reset"],
    &["empty", "trash"],
];

/// Whether a menu title (or a window button's name) ends, closes or loses something, beyond
/// what the shared rule floor catches.
pub fn menu_risky(title: &str) -> bool {
    let words = normalize_title(title);
    crate::risk::rule_floor(title, None)
        || MENU_RISKY.iter().any(|p| {
            words
                .windows(p.len())
                .any(|w| w.iter().zip(p.iter()).all(|(a, b)| a == b))
        })
}
