//! Panel copy only. Neither request text nor a planner's share can supply display strings.

use std::str::SplitWhitespace;

use crate::drive::windows::request_words;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PanelGoal {
    action: &'static str,
    all: bool,
    subject: &'static str,
    result: &'static str,
}

impl PanelGoal {
    pub(crate) fn new(request: &str) -> Self {
        Self::change(request).unwrap_or_else(|| Self::fixed("Complete the requested task"))
    }

    /// A clarification with no separate action keeps the current goal.
    pub(crate) fn change(request: &str) -> Option<Self> {
        if crate::sources::confidential(request) {
            return Some(Self::fixed("Handle a private request"));
        }
        let words = request_words(request);
        let mut terms = words.split_whitespace();
        while let Some(term) = terms.next() {
            // Only fixed labels can reach the panel, even for dictation and external tasks.
            let (action, default) = match term {
                "what" | "what's" | "who" | "when" | "where" | "why" | "how" | "which" => {
                    return Some(Self::fixed("Answer a question"));
                }
                "click" | "double-click" | "right-click" | "tap" => {
                    return Some(Self::fixed("Click a control"));
                }
                "press" => return Some(Self::fixed("Press a key")),
                "type" | "enter" | "paste" | "dictate" => return Some(Self::fixed("Enter text")),
                "reply" | "respond" => return Some(Self::fixed("Reply to a message")),
                "scroll" => return Some(Self::fixed("Scroll through content")),
                "calculate" | "compute" => return Some(Self::fixed("Calculate a result")),
                "smaller" => return Some(Self::fixed("Reduce the size")),
                "larger" | "bigger" => return Some(Self::fixed("Increase the size")),
                "font" => return Some(Self::fixed("Adjust the font")),
                "open" | "launch" => ("Open", "an item"),
                "close" | "quit" => ("Close", "an item"),
                "find" | "look" | "search" | "locate" => ("Find", "information"),
                "read" => ("Read", "content"),
                "check" | "review" | "verify" => ("Check", "items"),
                "summarize" | "summarise" => ("Summarize", "content"),
                "compare" => ("Compare", "items"),
                "write" | "jot" => ("Write", "text"),
                "draft" | "compose" => ("Draft", "a message"),
                "create" => ("Create", "an item"),
                "edit" | "revise" => ("Edit", "content"),
                "update" | "change" | "set" => ("Update", "an item"),
                "adjust" | "resize" | "increase" | "decrease" => ("Adjust", "a setting"),
                "format" => ("Format", "text"),
                "select" | "choose" => ("Select", "items"),
                "mark" | "flag" => ("Mark", "items"),
                "organize" | "sort" => ("Organize", "items"),
                "move" | "drag" | "transfer" => ("Move", "items"),
                "copy" => ("Copy", "items"),
                "add" | "insert" => ("Add", "an item"),
                "remove" | "delete" => ("Remove", "items"),
                "rename" => ("Rename", "an item"),
                "save" => ("Save", "changes"),
                "export" => ("Export", "content"),
                "send" | "forward" => ("Send", "a message"),
                "schedule" => ("Schedule", "an event"),
                _ => continue,
            };
            let (subject, all) = subject(&mut terms).unwrap_or((default, false));
            let result = match (action, terms.next(), terms.next()) {
                ("Mark", Some("as"), Some("read")) => " as read",
                ("Mark", Some("as"), Some("unread")) => " as unread",
                ("Mark", Some("as"), Some("viewed")) => " as viewed",
                ("Mark", Some("as"), Some("done" | "complete")) => " as complete",
                _ => "",
            };
            return Some(Self {
                action,
                all,
                subject,
                result,
            });
        }
        None
    }

    fn fixed(action: &'static str) -> Self {
        Self {
            action,
            all: false,
            subject: "",
            result: "",
        }
    }

    pub(super) fn label(self) -> String {
        if self.subject.is_empty() {
            return self.action.into();
        }
        let scope = if self.all { "all " } else { "" };
        format!("{} {scope}{}{}", self.action, self.subject, self.result)
    }
}

/// Stop at the next clause or destination so a later step cannot rename this goal.
fn subject(terms: &mut SplitWhitespace<'_>) -> Option<(&'static str, bool)> {
    let mut all = false;
    for term in terms.take(5) {
        let (single, plural) = match term {
            "in" | "on" | "from" | "to" | "and" | "then" | "with" | "as" => break,
            "all" | "every" | "each" => {
                all = true;
                continue;
            }
            "the" => continue,
            "file" | "files" => ("a file", "files"),
            "folder" | "folders" => ("a folder", "folders"),
            "document" | "documents" => ("a document", "documents"),
            "note" | "notes" => ("a note", "notes"),
            "list" | "lists" => ("a list", "lists"),
            "message" | "email" | "messages" | "emails" => ("a message", "messages"),
            "page" | "pages" => ("a page", "pages"),
            "tab" | "tabs" => ("a tab", "tabs"),
            "window" | "windows" => ("a window", "windows"),
            "table" | "tables" => ("a table", "tables"),
            "row" | "rows" => ("a row", "rows"),
            "item" | "items" => ("an item", "items"),
            "event" | "meeting" | "events" | "meetings" => ("an event", "events"),
            "sheet" | "spreadsheet" | "sheets" | "spreadsheets" => {
                ("a spreadsheet", "spreadsheets")
            }
            "text" => return Some(("text", all)),
            "font" => return Some(("the font", false)),
            _ => {
                all = false;
                continue;
            }
        };
        let name = if all || term.ends_with('s') {
            plural
        } else {
            single
        };
        return Some((name, all));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goals_do_not_quote_requests_or_targets() {
        for (request, label) in [
            ("In Example, mark\nall the files as Ready", "Mark all files"),
            ("Mark messages as unread", "Mark messages as unread"),
            ("Select all files", "Select all files"),
            ("Mark every message as read", "Mark all messages as read"),
            ("Remove all duplicate rows", "Remove rows"),
            ("Type “open a file” in the draft", "Enter text"),
            ("Find 'secret value'", "Handle a private request"),
            ("What is the total for Pat?", "Answer a question"),
            ("Open https://example.org/secret123", "Open an item"),
            ("陌生的请求", "Complete the requested task"),
        ] {
            assert_eq!(PanelGoal::new(request).label(), label);
        }
    }
}
