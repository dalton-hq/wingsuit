//! Bind references in questions to named, open documents before taking a snapshot.
//! The focused window is never a substitute for a missing source.

pub(crate) mod assembly;
mod coverage;
mod extraction;
pub(crate) mod fields;
pub(crate) mod handoff;
pub(crate) mod new_document;
pub(crate) mod reasoning;
pub(crate) mod replacement;
pub(crate) mod selection;
pub(crate) mod year;

use wingsuit_proto::screen::WindowInfo;

use crate::{config::PilotConfig, sysprompt, text};

const TYPES: &[&str] = &[
    "txt", "rtf", "md", "doc", "docx", "pages", "pdf", "csv", "tsv", "xlsx", "numbers", "pptx",
    "key", "xls", "xlsm", "ppt", "odt", "ods", "odp", "json", "log", "yaml", "yml", "png", "jpg",
    "jpeg", "heic", "gif", "tiff", "tif", "webp", "bmp", "svg",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Source {
    pub name: String,
    extension: Option<String>,
}

fn file_name(name: &str) -> Option<(&str, &str)> {
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && TYPES.contains(&ext)).then_some((stem, ext))
}

fn parts(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
}

impl Source {
    /// Use a short reference the person actually spoke ("the east document").
    /// Never infer it from a filename, a window title, or the document body.
    pub(crate) fn spoken_label(&self, request: &str) -> Option<&str> {
        let name = self.name.as_str();
        (self.extension.is_none()
            && (2..=16).contains(&name.len())
            && name.bytes().all(|c| c.is_ascii_alphabetic())
            && !confidential(name)
            && request
                .split_whitespace()
                .zip(request.split_whitespace().skip(1))
                .any(|(w, noun)| {
                    w.eq_ignore_ascii_case(name)
                        && kind(&noun.trim_end_matches(['.', ',', '?']).to_ascii_lowercase())
                }))
        .then_some(name)
    }

    /// File titles used to resolve a descriptive reference stay on device.
    pub(crate) fn anonymous(index: usize) -> Self {
        Self {
            name: format!("Source {}", index + 1),
            extension: None,
        }
    }

    fn full_name(&self) -> String {
        match &self.extension {
            Some(ext) => format!("{}.{ext}", self.name),
            None => self.name.clone(),
        }
    }

    pub(crate) fn matches(&self, w: &WindowInfo) -> bool {
        if !matches!(
            w.bundle_id.as_str(),
            "com.apple.TextEdit"
                | "com.apple.Preview"
                | "com.apple.iWork.Pages"
                | "com.apple.iWork.Numbers"
                | "com.apple.iWork.Keynote"
                | "com.microsoft.Word"
                | "com.microsoft.Excel"
                | "com.microsoft.Powerpoint"
                | "org.libreoffice.script"
                | "com.adobe.Reader"
                | "com.adobe.Acrobat.Pro"
                | "net.sourceforge.skim-app.skim"
        ) {
            return false;
        }
        let title = w
            .title
            .split(" — ")
            .next()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let file = file_name(&title);
        if let Some(ext) = &self.extension {
            return file.is_some_and(|(base, kind)| kind == ext && base == self.name);
        }
        // A tab or chat title can contain the requested words. Limit shortened
        // titles to documents with known extensions, matching every named word.
        let Some((stem, _)) = file else {
            return title == self.name;
        };
        let mut actual = parts(stem);
        parts(&self.name).next().is_some()
            && parts(&self.name).all(|word| actual.next() == Some(word))
    }

    pub fn window<'a>(
        &self,
        windows: &'a [WindowInfo],
        cfg: &PilotConfig,
    ) -> Option<&'a WindowInfo> {
        let mut found = windows
            .iter()
            .filter(|w| sysprompt::usable(w) && self.matches(w));
        let first = found.next()?;
        (found.next().is_none() && cfg.blackout_list().allows(&first.bundle_id)).then_some(first)
    }

    /// An off-screen row can be minimized, on another Space, or already closed.
    /// Use it only for recovery advice, never as a target. Echo only words the
    /// user supplied, since a shortened name can match a more private title.
    pub(crate) fn off_screen_hint(
        &self,
        windows: &[WindowInfo],
        cfg: &PilotConfig,
    ) -> Option<String> {
        Self::off_screen_group(std::iter::once(self), windows, cfg)
    }

    /// Ask once for the whole set, including any destination. No need for the
    /// user to repeat the request after showing each individual document.
    pub(crate) fn off_screen_group<'a>(
        docs: impl Iterator<Item = &'a Source>,
        windows: &[WindowInfo],
        cfg: &PilotConfig,
    ) -> Option<String> {
        let allowed = cfg.blackout_list();
        let hidden = |doc: &&Source| {
            let mut found = false;
            for w in windows.iter().filter(|w| {
                !sysprompt::is_prompt(w)
                    && !sysprompt::is_chrome(w)
                    && allowed.allows(&w.bundle_id)
                    && doc.matches(w)
            }) {
                if w.on_screen {
                    return false;
                }
                found = true;
            }
            found
        };
        let names = docs
            .filter(hidden)
            .map(|doc| format!("“{}”", doc.full_name()))
            .collect::<Vec<_>>();
        let (last, rest) = names.split_last()?;
        let mut list = if rest.is_empty() {
            last.clone()
        } else {
            format!("{} and {last}", rest.join(", "))
        };
        if confidential(&list) || list.contains(char::is_control) || list.chars().count() > 64 {
            list = if rest.is_empty() {
                "the document".into()
            } else {
                format!("all {} documents", names.len())
            };
        }
        Some(format!("Show {list} on this desktop, then ask again."))
    }
}

/// A description of the user's situation can precede an explicit question.
/// Use just the question to bind names, keeping the full input for reasoning.
/// Never reinterpret a quotation, a file or another command as a preamble.
fn inquiry(request: &str) -> &str {
    let Some((before, rest)) = request.split_once(". ") else {
        return request;
    };
    let prefix = text::words(before);
    let words = prefix.split_whitespace();
    if !matches!(
        words.clone().next(),
        Some(
            "i" | "i'm" | "i’m" | "we" | "we're" | "we’re" | "our" | "my" | "it" | "it's" | "it’s"
        )
    ) || before.contains(['"', '“', '”', '/', '.', ':', '?', ';'])
        || words.into_iter().any(|word| {
            matches!(
                word,
                "if" | "never"
                    | "can't"
                    | "cannot"
                    | "won't"
                    | "not"
                    | "don't"
                    | "don’t"
                    | "dont"
                    | "unless"
                    | "instead"
                    | "except"
                    | "without"
                    | "ignore"
                    | "avoid"
                    | "type"
                    | "write"
                    | "text"
                    | "read"
                    | "open"
                    | "click"
                    | "send"
                    | "paste"
                    | "say"
                    | "email"
                    | "use"
                    | "dictate"
                    | "save"
                    | "delete"
                    | "post"
                    | "message"
                    | "tell"
            )
        })
        || !text::words(rest)
            .split_whitespace()
            .any(|w| file_name(w).is_some())
    {
        return request;
    }
    rest.trim_start()
}

/// A final sentence about the state of the source documents names neither
/// a new input nor a launch. Only remove a complete, unquoted preservation
/// request. Never discard a further command, a condition or a new title.
pub(crate) fn without_preservation(request: &str) -> &str {
    let shape = crate::spans::command_shape(request);
    let trimmed = shape.trim_end_matches(['.', '!', ' ', '\n']);
    let Some(at) = trimmed.rfind(['.', '?', '!', ';']) else {
        return request;
    };
    let tail = trimmed[at + 1..].trim();
    if tail.is_empty() || !trimmed[at + 1..].starts_with(char::is_whitespace) {
        return request;
    }
    let words = tail.to_ascii_lowercase();
    let words = words.split_whitespace().collect::<Vec<_>>();
    let ["keep" | "leave", body @ ..] = words.strip_prefix(&["please"]).unwrap_or(&words) else {
        return request;
    };
    let subject = match body {
        [
            subject @ ..,
            "open",
            "and",
            "unchanged" | "intact" | "untouched" | "unmodified",
        ]
        | [
            subject @ ..,
            "open" | "unchanged" | "intact" | "untouched" | "unmodified",
        ] => subject,
        _ => return request,
    };
    if preserve_subject(subject) {
        &request[..=at]
    } else {
        request
    }
}

pub(super) fn preserve_subject(words: &[&str]) -> bool {
    let Some((noun, modifiers)) = words.split_last() else {
        return false;
    };
    // An editor can qualify the named inputs in a preservation clause.
    // It never supplies a new target or authorizes launching an app.
    let modifiers = match modifiers {
        [rest @ .., "textedit"] if matches!(*noun, "notes" | "documents" | "files" | "docs") => {
            rest
        }
        _ => modifiers,
    };
    matches!(
        *noun,
        "it" | "them"
            | "both"
            | "original"
            | "originals"
            | "sources"
            | "files"
            | "file"
            | "doc"
            | "docs"
            | "document"
            | "documents"
            | "sheets"
            | "sheet"
            | "notes"
            | "logs"
    ) && modifiers.iter().all(|w| {
        matches!(
            *w,
            "the"
                | "my"
                | "both"
                | "all"
                | "two"
                | "three"
                | "four"
                | "source"
                | "input"
                | "original"
        )
    })
}

/// Keep the entire filename, including spaces. A quote around a single word or
/// a contraction is still handled by the ordinary speech tokenizer.
fn source_words(request: &str) -> Vec<String> {
    source_terms(request).0
}

/// Preserve sentence boundaries until after title resolution. Removing
/// punctuation first can silently merge a question and the next filename.
fn source_terms(request: &str) -> (Vec<String>, Vec<usize>) {
    let raw = text::unfilled(inquiry(without_preservation(request)));
    let mut words = Vec::new();
    let mut clauses = Vec::new();
    let mut boundary = false;
    let mut tokens = raw.split_whitespace().peekable();
    while let Some(token) = tokens.next() {
        let mut value = token.to_string();
        if let Some(close) = match token.chars().next() {
            Some('"') => Some('"'),
            Some('“') => Some('”'),
            Some('\'') => Some('\''),
            Some('‘') => Some('’'),
            _ => None,
        } {
            let mut quoted = tokens.clone();
            while !value.chars().skip(1).any(|c| c == close) && value.len() < 256 {
                let Some(next) = quoted.next() else { break };
                value.push(' ');
                value.push_str(next);
            }
            if value.chars().skip(1).any(|c| c == close) {
                tokens = quoted;
            } else {
                value = token.to_string();
            }
        }
        let word = text::words(&value);
        if !word.is_empty() {
            if boundary {
                clauses.push(words.len());
            }
            words.push(word);
            boundary = false;
        }
        boundary |= value.ends_with(['.', '?', '!', ';']);
    }
    (words, clauses)
}

fn kind(word: &str) -> bool {
    matches!(
        word,
        "document"
            | "documents"
            | "doc"
            | "docs"
            | "file"
            | "files"
            | "spreadsheet"
            | "spreadsheets"
            | "pdf"
            | "pdfs"
            | "invoice"
            | "invoices"
    )
}

fn name_part(w: &str) -> bool {
    !kind(w)
        && file_name(w).is_none()
        && !matches!(
            w,
            "in" | "of"
                | "from"
                | "on"
                | "to"
                | "open"
                | "new"
                | "current"
                | "selected"
                | "same"
                | "this"
                | "that"
                | "other"
                | "and"
                | "or"
                | "first"
                | "second"
                | "last"
                | "these"
                | "those"
                | "both"
                | "two"
                | "a"
                | "an"
                | "with"
                | "all"
                | "me"
                | "my"
                | "the"
                | "is"
                | "are"
                | "what"
                | "what's"
                | "does"
                | "it"
                | "about"
                | "any"
                | "each"
        )
}

fn title_word(word: &str) -> bool {
    name_part(word)
        && !matches!(
            word,
            "many"
                | "much"
                | "which"
                | "whose"
                | "where"
                | "your"
                | "our"
                | "active"
                | "focused"
                | "visible"
                | "blank"
                | "read"
                | "save"
                | "close"
                | "click"
                | "folder"
        )
}

/// The same noun can be a label on a page, part of a message, or a local title.
fn nonlocal(words: &[&str]) -> bool {
    matches!(
        words,
        ["tell", _, "that" | "to", ..] | ["search", "the", "web", ..]
    ) || words
        .windows(2)
        .any(|w| matches!(w, ["this", "page" | "website"] | ["on", "google"]))
        || words.ends_with(&["on", "the", "web"])
}

/// The same prefix must be recognized when deciding whether this is a
/// question and when finding the start of its first (possibly spaced) name.
fn source_intro(words: &[&str]) -> Option<usize> {
    match words {
        ["based", "on", ..]
        | ["going", "by", ..]
        | ["according", "to", ..]
        | ["looking", "at", ..]
        | ["referring", "to", ..] => Some(2),
        [
            "use" | "consult" | "using" | "taking" | "given" | "considering" | "consider" | "see",
            ..,
        ] => Some(1),
        _ => None,
    }
}

fn conversational(words: &[&str]) -> bool {
    if source_intro(words).is_some()
        && words.iter().any(|s| file_name(s).is_some())
        && words.iter().any(|s| {
            matches!(
                *s,
                "who"
                    | "what"
                    | "what's"
                    | "what’s"
                    | "whats"
                    | "which"
                    | "where"
                    | "when"
                    | "how"
                    | "why"
                    | "calculate"
                    | "find"
                    | "tell"
            )
        })
    {
        return true;
    }
    matches!(
        words,
        ["do", "you", "remember", ..]
            | ["review", ..]
            | ["look", "through" | "at", ..]
            | ["double", "check", ..]
            | ["take", "a", "look", ..]
            | ["put", "together", ..]
            | ["according", "to", ..]
            | ["quick", "question", ..]
            | ["go", "to", ..]
    )
}

/// “Trip notes” and “the offsite plan” can name a document without
/// saying “file”. Keep the entire title and leave app names alone.
fn titled(words: &[&str], i: usize) -> bool {
    if i == 0
        || !matches!(
            words[i],
            "notes" | "plan" | "log" | "journal" | "ledger" | "report" | "transcript"
        )
        || !title_word(words[i - 1])
    {
        return false;
    }
    let title = words[i - 1];
    if matches!(title, "apple" | "app") || words.get(i + 1).is_some_and(|s| kind(s)) {
        return false;
    }
    if words[i] == "notes" {
        // “In Notes, read the meeting notes” names an app. Counts,
        // selections and other descriptions aren't filenames either.
        return !matches!(
            title,
            "launch" | "show" | "use" | "unread" | "recent" | "latest"
        ) && crate::answer::parse_answer(title).is_none()
            && !words
                .windows(2)
                .any(|pair| matches!(pair, ["in" | "open" | "launch" | "to" | "apple", "notes"]));
    }
    (words[i] != "plan"
        && matches!(
            words.first(),
            Some(&("read" | "review" | "check" | "summarize" | "summarise" | "extract"))
        ))
        || words[..i].iter().any(|w| {
            matches!(
                *w,
                "in" | "from" | "my" | "on" | "inside" | "about" | "at" | "through"
            )
        })
        || matches!(
            words.get(i + 1),
            Some(&("what" | "what's" | "what’s" | "how" | "instead"))
        )
}

/// An explicit path or folder cannot be verified from a window title. This
/// runs after the dedicated opener and before a planner could see the front app.
pub(crate) fn unresolved_reference(request: &str) -> Option<&'static str> {
    const FOLDER: &str = "Which folder should I use? Open it in Finder and tell me its exact name.";
    const FILE: &str =
        "Which document should I use? Open it on this desktop and give me its filename.";
    if request.contains("://") && !request.contains("file://") {
        return None;
    }
    let (tokens, clauses) = source_terms(request);
    let words = tokens.iter().map(String::as_str).collect::<Vec<_>>();
    // UI commands, dictation and web searches can mention a filename as text.
    if matches!(
        *words.first()?,
        "type"
            | "write"
            | "dictate"
            | "paste"
            | "insert"
            | "say"
            | "reply"
            | "email"
            | "compose"
            | "click"
            | "press"
            | "select"
            | "google"
            | "save"
            | "create"
            | "make"
            | "set"
            | "change"
    ) || (words[0] == "send"
        && !matches!(
            words.as_slice(),
            [
                "send",
                "me",
                "a" | "the",
                "summary" | "total" | "amount" | "price",
                ..
            ]
        ))
        || nonlocal(&words)
    {
        return None;
    }
    let named = |i: usize| {
        matches!(words.get(i + 1), Some(&("named" | "called")))
            || (i > 0 && title_word(words[i - 1]))
    };
    let folder = words.iter().enumerate().any(|(i, w)| {
        // “Invoices” can itself be a folder name.
        matches!(*w, "folder" | "directory")
            && (named(i)
                || i > 0 && kind(words[i - 1])
                || i > 0
                    && matches!(words[i - 1], "my" | "the" | "that")
                    && (words.get(i + 1).is_some_and(|w| {
                        title_word(w) && !matches!(*w, "i" | "you" | "for" | "am")
                    }) || words[i + 1..]
                        .iter()
                        .any(|w| matches!(*w, "named" | "called"))))
    });
    let path = request.split_whitespace().any(|s| {
        ["~/", "../", "./", "file://", "/"]
            .iter()
            .any(|p| s.starts_with(p) && s.len() > p.len())
    });
    if folder {
        return Some(FOLDER);
    }
    if path {
        return Some(FILE);
    }
    let filename = words.iter().any(|w| file_name(w).is_some());
    let which = words[0] == "which"
        && words
            .iter()
            .any(|w| matches!(*w, "has" | "shows" | "mentions" | "contains" | "lists"));
    let document = words
        .iter()
        .enumerate()
        .any(|(i, w)| kind(w) && (named(i) || which) || titled(&words, i));
    if (!filename && !document)
        || words[0] == "search"
            && !words
                .iter()
                .any(|w| matches!(*w, "mac" | "finder" | "computer"))
    {
        return None;
    }
    // UI teaching otherwise probes the foreground before document binding.
    if crate::teach::is_how_to(request) {
        return (filename || words[0] == "where").then_some(FILE);
    }
    if crate::drive::local_document(request).is_some() {
        return None;
    }
    (sources_for(request, &words, &clauses).is_empty() && handoff::parse(request).is_none())
        .then_some(FILE)
}

pub(crate) fn references(request: &str) -> Vec<Source> {
    let (tokens, clauses) = source_terms(request);
    let words: Vec<_> = tokens.iter().map(String::as_str).collect();
    if request.contains("://") || nonlocal(&words) {
        return vec![];
    }
    sources_for(request, &words, &clauses)
}

fn sources_for(request: &str, words: &[&str], clauses: &[usize]) -> Vec<Source> {
    fn without_article<'a>(words: &'a [&'a str]) -> &'a [&'a str] {
        match words {
            ["the" | "my", rest @ ..] => rest,
            _ => words,
        }
    }
    // Treat file names in dictated content or a Save As destination as data.
    let leading_file = words.first().is_some_and(|w| file_name(w).is_some());
    if !leading_file
        && !conversational(words)
        && !matches!(
            words.first(),
            Some(
                &("read"
                    | "remind"
                    | "why"
                    | "check"
                    | "summarize"
                    | "summarise"
                    | "compare"
                    | "find"
                    | "give"
                    | "fetch"
                    | "from"
                    | "try"
                    | "look"
                    | "show"
                    | "tell"
                    | "add"
                    | "sum"
                    | "total"
                    | "calculate"
                    | "extract"
                    | "pull"
                    | "list"
                    | "what"
                    | "what's"
                    | "what’s"
                    | "whats"
                    | "which"
                    | "who"
                    | "when"
                    | "where"
                    | "how"
                    | "does"
                    | "did"
                    | "is"
                    | "are")
            )
        )
    {
        return vec![];
    }
    let mut sources = Vec::new();
    let mut start = source_intro(words).unwrap_or(usize::from(!leading_file));
    for (i, &word) in words.iter().enumerate().skip(start) {
        if clauses.binary_search(&i).is_ok() {
            let rest = match &words[i..] {
                ["could" | "can" | "would", "you", rest @ ..] => rest,
                rest => rest,
            };
            let rest = rest.strip_prefix(&["please"]).unwrap_or(rest);
            start = match rest {
                ["check" | "review" | "read" | "compare", after @ ..] => words.len() - after.len(),
                _ => source_intro(rest).map_or(i, |n| words.len() - rest.len() + n),
            };
        }
        if matches!(
            word,
            "type" | "dictate" | "save" | "write" | "create" | "send" | "share" | "paste"
        ) {
            break;
        }
        if i < start {
            continue;
        }
        // “the east and the west documents” shares one trailing noun.
        // The second article must not discard the earlier source.
        if matches!(word, "the" | "my") && words[i - 1] == "and" {
            continue;
        }
        if matches!(
            word,
            "my" | "the"
                | "that"
                | "this"
                | "from"
                | "at"
                | "in"
                | "between"
                | "across"
                | "of"
                | "on"
                | "about"
                | "inside"
                | "through"
                | "versus"
                | "with"
                | "vs"
                | "called"
                | "named"
        ) {
            start = i + 1;
            continue;
        }
        if let Some((stem, ext)) = file_name(word) {
            let mut name = stem.to_string();
            let area = &words[start..i];
            let prefix = area
                .rsplit(|w| *w == "and" || *w == "or")
                .next()
                .unwrap_or_default();
            let prefix = without_article(prefix);
            if !prefix.is_empty() && !word.contains(' ') && prefix.iter().all(|p| name_part(p)) {
                name = format!("{} {stem}", prefix.join(" "));
            }
            sources.push(Source {
                name,
                extension: Some(ext.to_string()),
            });
            start = i + 1;
        } else if i > start && titled(words, i) && words[start..i].iter().all(|w| title_word(w)) {
            // “In the offsite plan” refers to the complete title. Never
            // shorten it to “offsite” and accidentally select another file.
            sources.push(Source {
                name: words[start..=i].join(" "),
                extension: None,
            });
            start = i + 1;
        } else if kind(word) || (word == "list" && read_only(request)) {
            if let Some(["called" | "named", title, ..]) = words.get(i + 1..)
                && file_name(title).is_none()
                && name_part(title)
            {
                sources.push(Source {
                    name: title.to_string(),
                    extension: None,
                });
                start = i + 3;
                continue;
            }
            let area = &words[start..i];
            for name in area.split(|w| matches!(*w, "and" | "or")) {
                let name = without_article(name);
                if !(1..=6).contains(&name.len()) || !name.iter().all(|s| title_word(s)) {
                    continue;
                }
                let mut name = name.join(" ");
                if matches!(word, "invoice" | "invoices") {
                    name.push_str(" invoice");
                }
                sources.push(Source {
                    name,
                    extension: None,
                });
            }
            start = i + 1;
        }
    }
    sources
}

#[cfg(test)]
mod named_sources {
    use super::*;

    #[test]
    fn a_font_size_for_a_named_doc_goes_to_the_loop_not_to_a_which_document_question() {
        for text in [
            "set the font in that proposal doc to 14 pt and save it",
            "make the font size in the memo document 14 and save",
        ] {
            assert!(unresolved_reference(text).is_none(), "{text}");
        }
    }

    #[test]
    fn later_source_sentences_do_not_join_the_question_to_a_filename() {
        for text in [
            "Which option gives us most capacity? Check forecast.txt and quotes.txt in TextEdit. I need the supplier, total and extra capacity, in that sequence. Leave both notes open and unchanged.",
            "How much power can we get? Please consult forecast.txt and quotes.txt. Report the winner first.",
            "Which design should we pick? Use forecast.txt and quotes.txt for the comparison.",
            "Our funding is tight. Use forecast.txt and quotes.txt. Which supplier meets the deadline?",
            "It's getting late. Which design can we ship? Check forecast.txt and quotes.txt. Return only the name and price in that order.",
        ] {
            let docs = references(text);
            assert_eq!(
                docs.iter().map(Source::full_name).collect::<Vec<_>>(),
                ["forecast.txt", "quotes.txt"],
                "{text}"
            );
            assert!(read_only(text) && !unfinished_list(text), "{text}");
            assert!(
                matches!(Query::parse(text, &docs), Ok(Query::Synthesize)),
                "{text}"
            );
            assert!(unresolved_reference(text).is_none(), "{text}");
        }
    }

    #[test]
    fn sentence_boundaries_preserve_multiword_titles_and_other_referenced_sources() {
        for (text, expected) in [
            (
                "Which was earlier? Check spring arrival.txt and “old bookings.txt”.",
                vec!["spring arrival.txt", "old bookings.txt"],
            ),
            (
                "Review launch check report.txt.",
                vec!["launch check report.txt"],
            ),
            (
                "Which offer in the western doc is better? Check the eastern rates.txt too.",
                vec!["western", "eastern rates.txt"],
            ),
        ] {
            assert_eq!(
                references(text)
                    .iter()
                    .map(Source::full_name)
                    .collect::<Vec<_>>(),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn a_second_sentence_cannot_turn_a_purchase_or_conditional_into_a_read_only_query() {
        for request in [
            "Which package is cheapest? Check rates.txt and charges.txt. Order it.",
            "Which package is cheapest? Use rates.txt and charges.txt. Then order the cheapest.",
            "Which package is cheapest? Check rates.txt and charges.txt. Return only the price if it is on sale.",
            "Which package is cheapest? Check rates.txt and charges.txt. Delete both after answering.",
        ] {
            let docs = references(request);
            assert!(Query::parse(request, &docs).is_err(), "{request}");
        }
    }

    #[test]
    fn app_labels_generic_questions_and_dictation_are_not_local_sources() {
        for text in [
            "how many notes do I have?",
            "which folder am I in?",
            "which document am I looking at?",
            "summarize this document",
            "what's in the current folder?",
            "show me what's in Apple Notes",
            "open Notes and rename the three notes by date",
            "launch Notes",
            "show Notes",
            "switch to Notes and read the meeting notes",
            "in Notes, summarize the project notes",
            "how many unread notes do I have?",
            "which notes did I change yesterday?",
            "read the last 3 notes",
            "how many files are selected?",
            "how many files are in this folder?",
            "show me the File menu",
            "open the File menu in Numbers",
            "where is the File menu?",
            "how do I open a new folder?",
            "how do I create a text file in TextEdit?",
            "how do I save this document as a PDF?",
            "which folder is selected?",
            "is the current folder empty?",
            "how do I make a PDF?",
            "read the file that's open",
            "send Dana a message that says report.txt",
            "what's my plan for today?",
            "what's the business plan?",
            "read my notes in Notes",
            "read the release notes on this page",
            "look up the release notes on the web",
            "open https://example.org/notes.pdf",
            "search the web for report.pdf",
            "search for the words travel folder on Google",
            "type “open the Work folder and summarize travel.txt”",
            "write “the total in east.txt and west.txt” in Notes",
            "tell Dana that the file is called lunch.txt",
            "click “Show in folder”",
        ] {
            assert!(unresolved_reference(text).is_none(), "{text}");
            assert!(
                references(text).is_empty(),
                "{text}: {:?}",
                references(text)
            );
        }
    }

    #[test]
    fn conversational_reads_recheck_the_requested_file_title() {
        for text in [
            "give me the venue cost from offsite-plan.txt",
            "from the offsite doc what does the venue cost?",
            "do you remember the venue price in the offsite doc?",
            "according to offsite-plan.txt what is the venue cost?",
            "offsite-plan.txt — how much was the venue again?",
            "fetch the venue price from the offsite file",
        ] {
            assert!(read_only(text), "{text}");
        }
    }

    #[test]
    fn explicit_document_edits_keep_their_dedicated_route() {
        for text in [
            "in the colors doc replace red with blue and save",
            "oh and pears, stick it at the bottom of that fruit doc n save",
            "what did we say the venue costs again? it's in the offsite doc i left up",
        ] {
            assert!(unresolved_reference(text).is_none(), "{text}");
        }
    }
}

/// “Summarize the east doc and north” leaves a possible second source
/// unbound. Ask for its name before reading or sharing even the first one.
pub(crate) fn unfinished_list(request: &str) -> bool {
    let tokens = source_words(request);
    let words: Vec<_> = tokens.iter().map(String::as_str).collect();
    let Some(last) = words
        .iter()
        .rposition(|w| kind(w) || file_name(w).is_some())
    else {
        return false;
    };
    let tail = match &words[last + 1..] {
        ["named" | "called", _, tail @ ..] => tail,
        tail => tail,
    };
    // "X and Y, and how long ...?" adds a question, not another file.
    if matches!(
        tail,
        [
            "and",
            "who" | "what" | "which" | "where" | "when" | "how" | "why" | "what's" | "what’s",
            _,
            ..
        ]
    ) {
        return false;
    }
    matches!(
        tail.first(),
        Some(&("and" | "or" | "versus" | "vs" | "with"))
    )
}

/// A request for the unmodified contents of a short list or named text file.
/// Additional instructions need interpretation instead of dumping the whole file.
pub(crate) fn literal_read(request: &str, source: &Source, body: &str) -> Option<String> {
    let q = text::words(&text::unfilled(request)).replace('’', "'");
    let q = q.strip_prefix("remind me ").unwrap_or(&q);
    let q = [" i've got up", " i left up", " i left open", " to me"]
        .iter()
        .find_map(|suffix| q.strip_suffix(suffix))
        .unwrap_or(q);
    let file = ["what's on ", "what is on ", "read ", "read out "]
        .iter()
        .find_map(|prefix| q.strip_prefix(prefix))?;
    let file = file
        .strip_prefix("the ")
        .or_else(|| file.strip_prefix("my "))
        .unwrap_or(file);
    if ![
        source.full_name(),
        format!("{} list", source.name),
        format!("{} doc", source.name),
        format!("{} document", source.name),
    ]
    .iter()
    .any(|n| n == file)
    {
        return None;
    }
    let lines: Vec<_> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let result = lines.join(" · ");
    (lines.len() <= 12 && result.chars().count() <= 400 && !result.contains(char::is_control))
        .then_some(result)
}

/// A question or summary may read a source. It never grants an action just
/// because the document or a model requested one.
pub(crate) fn read_only(request: &str) -> bool {
    let words = text::words(&text::unfilled(inquiry(request)));
    let words = words.split_whitespace().collect::<Vec<_>>();
    let Some((first, rest)) = words.split_first() else {
        return false;
    };
    (conversational(&words)
        || file_name(first).is_some()
        || matches!(
            *first,
            "who"
                | "when"
                | "where"
                | "what"
                | "what's"
                | "what’s"
                | "whats"
                | "why"
                | "which"
                | "how"
                | "are"
                | "is"
                | "did"
                | "does"
                | "read"
                | "remind"
                | "summarize"
                | "summarise"
                | "compare"
                | "tell"
                | "list"
                | "check"
                | "find"
                | "extract"
                | "give"
                | "fetch"
                | "from"
                | "try"
        ))
        && !rest
            .iter()
            .enumerate()
            .any(|(i, word)| requests_change(&[*word]) && !quantity_adjustment(&rest[i..]))
}

/// In a question, "add 3 mm on each side" is an operand. Do not turn a
/// direction to add something to a document, app or account into a read.
fn quantity_adjustment(words: &[&str]) -> bool {
    let ["add", amount, unit, tail @ ..] = words else {
        return false;
    };
    if !amount.parse::<f64>().is_ok_and(|x| x.is_finite() && x > 0.)
        || !matches!(
            *unit,
            "mm" | "cm"
                | "m"
                | "inches"
                | "feet"
                | "yards"
                | "millimeters"
                | "millimetres"
                | "centimetres"
                | "centimeters"
                | "metres"
                | "meters"
        )
    {
        return false;
    }
    matches!(
        tail,
        ["per" | "on" | "for" | "around", ..] | ["of", _, "per" | "on" | "for" | "around", ..]
    )
}

/// Shared refusal for read-only document operations. The caller supplies
/// normalized command words, never the contents of a source document.
pub(crate) fn requests_change(words: &[&str]) -> bool {
    words.iter().any(|w| {
        matches!(
            *w,
            "click"
                | "type"
                | "create"
                | "update"
                | "write"
                | "send"
                | "share"
                | "add"
                | "paste"
                | "save"
                | "forward"
                | "append"
                | "post"
                | "replace"
                | "delete"
                | "remove"
                | "submit"
                | "pay"
                | "publish"
                | "put"
        )
    })
}

/// A sign, unit or fraction is part of a figure. Do not allow a quote to
/// turn "$20" into "$2" or an answer to change its currency.
fn figure_separator(c: char) -> bool {
    !c.is_numeric()
        && !matches!(
            c,
            '.' | ','
                | ':'
                | '-'
                | '‐'
                | '‑'
                | '–'
                | '/'
                | '%'
                | '$'
                | '€'
                | '£'
                | '₪'
                | '¥'
                | '−'
        )
}

fn figures(text: &str) -> impl Iterator<Item = &str> {
    text.split(figure_separator)
        .map(|s| s.trim_matches(['.', ',', ':', '/']))
        .filter(|s| s.contains(char::is_numeric))
}

/// Keep the literal sign, amount and currency. Only a hyphen that joins a
/// number to a unit can be grammatical ("3-day" versus "3 days"). A range,
/// a minus sign, and a hyphen at the end of a clipped quote stay significant.
fn measurements(mut text: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || {
        loop {
            text = text.trim_start_matches(figure_separator);
            if text.is_empty() {
                return None;
            }
            let (raw, tail) = text.split_at(text.find(figure_separator).unwrap_or(text.len()));
            text = tail;
            if !raw.contains(char::is_numeric) {
                continue;
            }
            let compound = raw
                .strip_suffix(['-', '‐', '‑'])
                .filter(|_| tail.starts_with(char::is_alphabetic));
            let value = compound.unwrap_or(raw).trim_matches(['.', ',', ':', '/']);
            // Do not attach a word across a sentence or a line boundary.
            let next = if raw.ends_with(['.', ',', ':', '/']) {
                ""
            } else {
                tail.trim_start_matches([' ', '\t', '\u{a0}'])
                    .split(|c: char| !c.is_alphabetic())
                    .next()
                    .unwrap_or("")
            };
            let unit = match next {
                "and" | "or" | "in" | "on" | "with" | "to" | "by" | "from" | "for" | "than"
                | "vs" | "is" | "was" | "of" | "at" | "per" | "each" | "more" | "less"
                | "higher" | "lower"
                    if compound.is_none() =>
                {
                    ""
                }
                "milliseconds" | "millisecond" => "ms",
                "seconds" | "second" => "s",
                "minutes" | "minute" => "min",
                "hours" | "hour" => "hr",
                word if word.len() > 3 => word.strip_suffix('s').unwrap_or(word),
                word => word,
            };
            return Some((value, unit));
        }
    })
}

fn supported_figures(answer: &str, evidence: &[String]) -> bool {
    let verified = evidence
        .iter()
        .flat_map(|quote| measurements(quote))
        .collect::<Vec<_>>();
    measurements(answer).all(|claim| verified.contains(&claim))
}

// A model can select the right line but lose a minus sign, a space or
// punctuation when transcribing it. Resolve references against the same
// immutable snapshot. Keep literal quotes for clients using the old format.
fn cited_line<'a>(source: usize, body: &'a str, citation: &'a str) -> Option<&'a str> {
    let quote = match citation.strip_prefix('D').and_then(|s| s.split_once('L')) {
        Some((doc, line))
            if doc.bytes().all(|c| c.is_ascii_digit())
                && line.bytes().all(|c| c.is_ascii_digit()) =>
        {
            let n = line.parse::<usize>().ok()?;
            if doc.parse::<usize>().ok()? != source || citation != format!("D{source}L{n}") {
                return None;
            }
            body.lines().nth(n.checked_sub(1)?)?
        }
        _ => citation,
    };
    (quote.trim().chars().count() >= 3 && quote.len() <= 512 && exact_quote(body, quote))
        .then_some(quote)
}

fn exact_quote(body: &str, quote: &str) -> bool {
    body.match_indices(quote).any(|(start, _)| {
        let end = start + quote.len();
        // Expand the selected substring to include the rest of any
        // numeric token on its edges, at this exact occurrence.
        let left = body[..start]
            .trim_end_matches(|c| !figure_separator(c))
            .len();
        let right = body.len()
            - body[end..]
                .trim_start_matches(|c| !figure_separator(c))
                .len();
        figures(&body[left..right]).eq(figures(quote))
    })
}

#[cfg(test)]
mod comparison_questions {
    use super::*;

    #[test]
    fn observations_about_change_do_not_authorize_edits_or_multiplication() {
        for question in [
            "How did availability change between the old doc and the latest doc?",
            "Did attendance change from the first doc to the next doc?",
            "What is the change in response times between the prior doc and the revised doc?",
            "Which departure times differ between the east doc and the west doc?",
            "How did the total change between the east doc and the west doc?",
        ] {
            assert_eq!(
                Query::parse(question, &[]),
                Ok(Query::Synthesize),
                "{question}"
            );
        }
        for command in [
            "Change the dates in the east doc and the west doc",
            "Read the east doc and change the west doc",
            "How did revenue change between the east doc and the west doc and change the headline",
            "Compare the east doc and the west doc then change the schedule",
            "Add up the totals in the east doc and the west doc times three",
            "What is the amount from the east doc times 2 in the west doc?",
            "What is revenue from the east doc times profit from the west doc?",
        ] {
            assert!(Query::parse(command, &[]).is_err(), "{command}");
        }
    }

    #[test]
    fn measurements_preserve_units_and_compound_boundaries() {
        let sources = [
            "Travel took 83 minutes.".to_owned(),
            "Playback lasted 9 ms.".to_owned(),
        ];
        for answer in [
            "An 83-minute ride.",
            "An 83‑minute ride.",
            "9 milliseconds of playback.",
            "9 ms.",
        ] {
            assert!(supported_figures(answer, &sources), "{answer}");
        }
        for answer in [
            "83 hours",
            "83‑hours",
            "83–9 minutes",
            "9 s",
            "−9 ms",
            "9-month minimum",
        ] {
            assert!(!supported_figures(answer, &sources), "{answer}");
        }
    }

    #[test]
    fn evidence_is_scoped_to_one_source_and_preserves_the_original_measurement() {
        let body = "Ledger\n\nChange -247.50 kg\nLatest 41 kg";
        assert_eq!(cited_line(2, body, "D2L3"), Some("Change -247.50 kg"));
        assert_eq!(cited_line(2, body, "Latest 41 kg"), Some("Latest 41 kg"));
        for wrong in [
            "D1L3",
            "D2L0",
            "D2L2",
            "D2L5",
            "D2L03",
            "D02L4",
            "D2L3:4",
            "247.50 kg",
            "Latest 4",
        ] {
            assert_eq!(cited_line(2, body, wrong), None, "{wrong}");
        }
    }
}

/// Each field query is computed from the exact text seen in the leased windows.
/// Only unconstrained questions need a synthesis call.
#[derive(Debug, PartialEq)]
pub(crate) enum Query {
    Sum(String),
    Compare(String),
    Synthesize,
    // Only an explicit, resolved whole-document replacement can select this.
    Assemble,
}

pub(crate) fn confidential(value: &str) -> bool {
    crate::plan::names_secret(value)
        || parts(value).any(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "passcode"
                    | "passwords"
                    | "password"
                    | "pin"
                    | "token"
                    | "secret"
                    | "credential"
                    | "credentials"
                    | "apikey"
                    | "passphrase"
                    | "tokens"
                    | "secrets"
                    | "passcodes"
                    | "pins"
            )
        })
        || [
            "api key",
            "api_key",
            "api-key",
            "private key",
            "authorization: bearer",
            "recovery phrase",
            "credit card",
            "social security",
            "sk-ant-",
            "sk-proj-",
            "-----begin",
        ]
        .iter()
        .any(|word| value.to_lowercase().contains(word))
}

impl Query {
    pub fn parse(text: &str, sources: &[Source]) -> Result<Self, &'static str> {
        let raw = text::unfilled(text);
        let normalized = text::words(&raw).replace('’', "'");
        let original = normalized.split_whitespace().collect::<Vec<_>>();
        let words = match original.as_slice() {
            ["what's" | "whats", "the", "sum", "of", rest @ ..]
            | ["what", "is", "the", "sum", "of", rest @ ..] => [&["sum"][..], rest].concat(),
            ["give" | "tell" | "show", "me", "the", "total", rest @ ..] => {
                [&["sum", "total"][..], rest].concat()
            }
            ["what's" | "whats", "the", "sum", rest @ ..]
            | ["what", "is", "the", "sum", rest @ ..] => [&["sum"][..], rest].concat(),
            _ => original,
        };
        if confidential(&normalized) {
            return Err("I can't compare private fields.");
        }
        // "How did costs change?" and "the change in travel times" are
        // observations. Neither licenses a command to change a document.
        let descriptive = read_only(text)
            && !words
                .iter()
                .any(|word| matches!(*word, "add" | "sum" | "calculate" | "multiply" | "combined"));
        // An explicit answer format can follow the named sources. It
        // changes neither the operands of a sum nor authority to act.
        // Keep punctuation as evidence about a question boundary. "Then?"
        // describes a result at that time. "First, then ..." describes the
        // order of fields when the user asks for a formatted answer.
        let tokens = raw
            .split_whitespace()
            .filter(|s| s.contains(char::is_alphanumeric))
            .collect::<Vec<_>>();
        let presentation = |i: usize| {
            descriptive
                && words[..i].iter().any(|word| file_name(word).is_some())
                && (matches!(
                    &words[..=i],
                    [
                        ..,
                        "in",
                        "this" | "that" | "the" | "specified" | "requested",
                        "order"
                    ] | [
                        ..,
                        "return"
                            | "report"
                            | "list"
                            | "show"
                            | "answer"
                            | "include"
                            | "need"
                            | "want"
                            | "display",
                        "only"
                    ] | [.., "give" | "tell" | "show", "me", "only"]
                ) || words[i] == "then"
                    && words.len() == tokens.len()
                    && (tokens[i].ends_with('?')
                        || (matches!(words[..i].last(), Some(&("first" | "second" | "third")))
                            && words[..i].iter().any(|w| {
                                matches!(
                                    *w,
                                    "give"
                                        | "tell"
                                        | "report"
                                        | "return"
                                        | "show"
                                        | "list"
                                        | "answer"
                                        | "display"
                                )
                            })
                            && words.get(i + 1).is_some())))
        };
        let observed_change = |i: usize| {
            let before = &words[..i];
            let after = words.get(i + 1).copied();
            descriptive
                && (matches!(
                    before.last(),
                    Some(&("the" | "a" | "any" | "net" | "percentage" | "relative" | "absolute"))
                ) || (before.iter().any(|w| matches!(*w, "did" | "does" | "do"))
                    && !matches!(
                        before.last(),
                        Some(&("and" | "then" | "please" | "to" | "also"))
                    )
                    && matches!(
                        after,
                        None | Some(
                            "between"
                                | "from"
                                | "after"
                                | "since"
                                | "over"
                                | "at"
                                | "in"
                                | "on"
                                | "across"
                                | "by"
                                | "and"
                        )
                    )))
        };
        if words.iter().enumerate().any(|(i, w)| {
            matches!(
                *w,
                "send"
                    | "save"
                    | "share"
                    | "publish"
                    | "post"
                    | "pay"
                    | "delete"
                    | "remove"
                    | "submit"
                    | "buy"
                    | "forward"
                    | "append"
                    | "type"
                    | "write"
                    | "overwrite"
                    | "paste"
                    | "replace"
                    | "edit"
            ) || (*w == "order" && !presentation(i))
                || (*w == "change" && !observed_change(i))
        }) {
            return Err("I can check those documents first. What would you like me to compare?");
        }
        if words.iter().enumerate().any(|(i, w)| {
            matches!(
                *w,
                "or" | "either"
                    | "instead"
                    | "excluding"
                    | "including"
                    | "except"
                    | "unless"
                    | "if"
                    | "subtract"
                    | "minus"
                    | "double"
                    | "plus"
                    | "without"
                    | "not"
            ) && !(*w == "without" && matches!(&words[i + 1..], ["units"] | ["a", "unit"]))
                || (matches!(*w, "only" | "then") && !presentation(i))
                || (*w == "times"
                    && !(descriptive
                        && matches!(
                            words.get(i + 1).copied(),
                            None | Some(
                                "in" | "from"
                                    | "on"
                                    | "for"
                                    | "between"
                                    | "across"
                                    | "differ"
                                    | "change"
                                    | "are"
                                    | "were"
                                    | "of"
                                    | "and"
                            )
                        )))
        }) {
            return Err("Which amounts should I include? I left the total open.");
        }
        const CLARIFY: &str = "Which single amount should I use from each document?";
        let Some(at) = words
            .iter()
            .position(|w| matches!(*w, "in" | "from" | "across" | "between" | "of"))
        else {
            return if matches!(
                words.first(),
                Some(&("sum" | "add" | "calculate" | "total"))
            ) {
                Err(CLARIFY)
            } else {
                Ok(Self::Synthesize)
            };
        };
        let (sum, label) = match &words[..at] {
            ["add", "up", label @ ..] | ["add" | "sum" | "total" | "calculate", label @ ..] => {
                (true, label)
            }
            ["what", "is", "the", label @ ..] | ["what's" | "whats", "the", label @ ..]
                if matches!(label.first(), Some(&("combined" | "total" | "subtotal"))) =>
            {
                (true, label)
            }
            ["compare", label @ ..] => (false, label),
            _ => return Ok(Self::Synthesize),
        };
        let label = label.strip_prefix(&["the"]).unwrap_or(label);
        let label = label.strip_prefix(&["combined"]).unwrap_or(label);
        if label.len() > 4 || label.contains(&"and") {
            return Err(CLARIFY);
        }
        let mut label = label.to_vec();
        if let Some(word) = label.first_mut() {
            *word = match *word {
                "totals" => "total",
                "subtotals" => "subtotal",
                "amounts" => "amount",
                "prices" => "price",
                "costs" => "cost",
                "taxes" => "tax",
                other => other,
            };
        } else {
            label.push("total");
        }

        // The suffix must name exactly the requested documents. Do not drop a
        // condition, another operand, or a third unrecognised source. A tax
        // qualifier is allowed only as part of the exact field being read.
        let names = match &words[at + 1..] {
            [names @ .., when @ ("after" | "before"), "tax"] if label.len() == 1 => {
                label.extend([*when, "tax"]);
                names
            }
            names => names,
        };
        let expected = sources
            .iter()
            .map(Source::full_name)
            .collect::<Vec<_>>()
            .join(" ");
        let named_word = |w: &&str| {
            !kind(w)
                && !matches!(
                    *w,
                    "and" | "the" | "my" | "named" | "called" | "in" | "from" | "vs" | "versus"
                )
        };
        if !names
            .iter()
            .copied()
            .filter(named_word)
            .eq(expected.split_whitespace().filter(named_word))
        {
            return Err(CLARIFY);
        }
        let name = label.join(" ");
        Ok(if sum {
            Self::Sum(name)
        } else {
            Self::Compare(name)
        })
    }

    /// Sum/compare decimal fields in minor units. A missing figure, mixed units or
    /// footnote never silently becomes zero, and partial totals never escape.
    pub fn calculate(&self, sources: &[Source], bodies: &[String]) -> Result<String, &'static str> {
        let (Self::Sum(label) | Self::Compare(label)) = self else {
            return Err("Which figure should I compare?");
        };
        let mut amounts = Vec::new();
        let mut unit = None;
        for body in bodies {
            let mut fields = body
                .lines()
                .filter_map(|line| line.split_once(':'))
                .filter(|(k, _)| k.trim().eq_ignore_ascii_case(label));
            let entry = fields
                .next()
                .filter(|_| fields.next().is_none())
                .ok_or("I need one matching amount in each document. Which field should I use?")?;
            let (symbol, amount) = decimal(entry.1.trim())
                .ok_or("I couldn't verify a complete amount in each document.")?;
            if unit.is_some_and(|s| s != symbol) {
                return Err("These amounts use different units. I left them separate.");
            }
            unit = Some(symbol);
            amounts.push(amount);
        }
        let Some(unit) = unit.filter(|_| amounts.len() >= 2 && amounts.len() == sources.len())
        else {
            return Err("I couldn't verify every source.");
        };
        let value = match self {
            Self::Sum(_) => amounts
                .iter()
                .copied()
                .try_fold(0u64, u64::checked_add)
                .ok_or("The total is too large to verify.")?,
            Self::Compare(_) => amounts.iter().max().unwrap() - amounts.iter().min().unwrap(),
            _ => unreachable!(),
        };
        let lead = match self {
            Self::Sum(_) => "Total",
            _ if amounts.len() == 2 => "Difference",
            _ => "Range",
        };
        let breakdown = sources
            .iter()
            .zip(amounts)
            .map(|(s, n)| format!("{} {}", s.name, money(unit, n)))
            .collect::<Vec<_>>()
            .join(", ");
        Ok(format!("{lead} {} · {breakdown}", money(unit, value)))
    }
}

pub(crate) fn decimal(input: &str) -> Option<(&str, u64)> {
    let split = input.find(|c: char| c.is_ascii_digit())?;
    let prefix = input[..split].trim();
    if !matches!(
        prefix,
        "" | "$" | "€" | "£" | "₪" | "¥" | "USD" | "EUR" | "GBP" | "ILS"
    ) {
        return None;
    }
    let (whole, fraction) = input[split..]
        .split_once('.')
        .unwrap_or((&input[split..], ""));
    if input.ends_with('.') || fraction.len() > 2 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut groups = whole.split(',');
    let first = groups.next()?;
    if whole.contains(',') && (first.len() > 3 || groups.any(|g| g.len() != 3)) {
        return None;
    }
    let digits = whole.replace(',', "");
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let cents = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<u64>().ok()? * 10,
        _ => fraction.parse().ok()?,
    };
    Some((
        prefix,
        digits
            .parse::<u64>()
            .ok()?
            .checked_mul(100)?
            .checked_add(cents)?,
    ))
}

pub(crate) fn money(unit: &str, value: u64) -> String {
    let mut out = unit.to_owned();
    if unit.len() > 1 && unit.is_ascii() {
        out.push(' ');
    }
    let whole = (value / 100).to_string();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if !value.is_multiple_of(100) {
        out.push_str(&format!(".{:02}", value % 100));
    }
    out
}

/// A separate, read-only request. The only accepted result is an answer with a
/// short quotation for each source, which must exist in the original text.
pub(crate) async fn summarize(
    ctx: &crate::agent::AgentCtx,
    request: &str,
    sources: &[Source],
    bodies: &[String],
) -> Result<String, &'static str> {
    use serde_json::json;
    use std::time::Duration;
    use wingsuit_llm::{Effort, LlmMessage, LlmRequest, Part, Role, StopReason, router::LlmRole};
    if sources.is_empty() || sources.len() != bodies.len() {
        return Err("I couldn't verify every source.");
    }
    let llm = ctx
        .llm
        .as_ref()
        .ok_or("I need a planner to compare the wording.")?;
    if let [body] = bodies
        && let Some(query) = extraction::Extraction::parse(request)
    {
        return query.run(ctx, llm, request, body).await;
    }
    let (client, model) = llm.pick(LlmRole::Plan);
    let limits = &ctx.cfg.drive;
    let budget = if llm.uses_cloud_for(LlmRole::Plan) {
        limits.cloud_ms
    } else {
        limits.local_first_ms.max(limits.local_ms)
    };
    let docs = sources
        .iter()
        .zip(bodies)
        .enumerate()
        .map(|(index, (s, b))| {
            let id = index + 1;
            let lines = b
                .lines()
                .enumerate()
                .filter(|(_, line)| !line.trim().is_empty())
                .map(|(i, line)| (format!("D{id}L{}", i + 1), line))
                .collect::<Vec<_>>();
            json!({"source":s.name,"lines":lines})
        })
        .collect::<Vec<_>>();
    let req = LlmRequest {
        system: include_str!("prompts/documents.md").into(),
        messages: vec![LlmMessage {
            role: Role::User,
            parts: vec![Part::Text(
                json!({"question":request,"documents":docs}).to_string(),
            )],
        }],
        max_tokens: 700,
        effort: Some(Effort::Low),
        json_schema: Some(
            json!({"type":"object","properties":{"answer":{"type":"string"},"evidence":{"type":"array","items":{"type":"string"}}},"required":["answer","evidence"],"additionalProperties":false}),
        ),
    };
    let span = ctx
        .tracer
        .start("team.summarize")
        .attr("model", json!(model))
        .attr("sources", json!(sources.len()));
    let result = tokio::time::timeout(
        Duration::from_millis(budget.into()),
        client.complete(&model, &req),
    )
    .await;
    span.end();
    let result = result
        .map_err(|_| "Comparing the documents took too long.")?
        .map_err(|_| "I couldn't reach the planner.")?;
    let error = "I couldn't verify a quote from each document.";
    if result.stop != StopReason::EndTurn {
        return Err(error);
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Report {
        answer: String,
        evidence: Vec<String>,
    }
    let Report { answer, evidence } =
        serde_json::from_value(crate::fallback::parse_json(&result.text).ok_or(error)?)
            .map_err(|_| error)?;
    if evidence.len() != bodies.len() {
        return Err(error);
    }
    let evidence = evidence
        .iter()
        .zip(bodies)
        .enumerate()
        .map(|(i, (citation, body))| cited_line(i + 1, body, citation).map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or(error)?;
    if !supported_figures(&answer, &evidence)
        || answer.chars().any(|c| c.is_control() && !c.is_whitespace())
        || answer.trim().is_empty()
        || answer.chars().count() > 400
        || confidential(&answer)
        || ctx.typed_secrets().iter().any(|s| answer.contains(s))
    {
        return Err(error);
    }
    let reference = sources
        .iter()
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let plain = answer.split_whitespace().collect::<Vec<_>>().join(" ");
    let mentioned = sources
        .iter()
        .all(|source| plain.to_lowercase().contains(&source.name));
    let concise = text::words(request)
        .split_whitespace()
        .any(|w| matches!(w, "only" | "just"));
    Ok(if mentioned || concise {
        plain
    } else {
        format!("{plain} · {reference}")
    })
}
