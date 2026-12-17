//! Small, advisory hints for the acoustic turn detector. They can shorten
//! the grace period on a sure look. They can never decide a turn themselves.

/// The only information from a transcript that the audio thread needs.
/// Never queue, store or trace the words themselves in the ears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpeningCue {
    /// Missing words, an unfinished phrase or an unrecognized language.
    Unknown,
    /// A recognizable short command with an object or direction.
    Command,
    /// An explicit interruption or reply.
    Control,
}

impl OpeningCue {
    /// Match only a short English imperative. A partial is provisional.
    /// A dangling preposition, conjunction or determiner needs more words.
    pub fn from_partial(text: &str) -> Self {
        if text.len() > 160 || !text.is_ascii() {
            return Self::Unknown;
        }
        let words = text
            .trim_matches(|c: char| !c.is_ascii_alphanumeric())
            .to_ascii_lowercase();
        if matches!(
            words.as_str(),
            "stop"
                | "wait"
                | "cancel"
                | "don't"
                | "no"
                | "yes"
                | "continue"
                | "resume"
                | "go ahead"
                | "keep going"
                | "go on"
        ) {
            return Self::Control;
        }
        let mut tokens = words.split_ascii_whitespace();
        let Some(first) = tokens.next() else {
            return Self::Unknown;
        };
        let Some(last) = tokens.next_back() else {
            return Self::Unknown;
        };
        let verb = matches!(
            first,
            "open"
                | "launch"
                | "show"
                | "play"
                | "pause"
                | "close"
                | "switch"
                | "zoom"
                | "new"
                | "scroll"
                | "go"
                | "undo"
                | "redo"
                | "click"
                | "press"
                | "select"
                | "turn"
                | "mark"
                | "save"
                | "hide"
        );
        let unfinished = matches!(
            last,
            "a" | "an"
                | "the"
                | "and"
                | "or"
                | "but"
                | "for"
                | "from"
                | "of"
                | "with"
                | "at"
                | "as"
                | "to"
                | "by"
                | "then"
                | "into"
                | "in"
                | "on"
                | "um"
                | "uh"
        );
        if verb && !unfinished {
            Self::Command
        } else {
            Self::Unknown
        }
    }
}
