//! Carry one year from an explicitly requested public reference into a reviewed
//! text file. Page text cannot supply the subject, path, browser or next step.
use crate::web::{self, Browser};
use wingsuit_proto::screen::{WindowInfo, WindowSnapshot};

#[derive(Debug, Clone)]
pub(crate) struct Lookup {
    subject: String,
    field: &'static str,
    pub page: web::WebRequest,
}

impl Lookup {
    pub fn parse(request: &str) -> Option<Self> {
        let text = request.strip_prefix("look up when ")?;
        let (question, save) = text.rsplit_once(" and ")?;
        if !matches!(
            save,
            "drop the year"
                | "save the year"
                | "write the year"
                | "save just the year"
                | "put the year"
                | "write just the year"
        ) {
            return None;
        }
        let mut question = question;
        let browser = Browser::ALL.into_iter().find(|b| {
            let Some(q) = question.strip_suffix(&format!(" in {}", b.name().to_lowercase())) else {
                return false;
            };
            question = q;
            true
        });
        let explicit = question.strip_suffix(" on wikipedia");
        let question = explicit.unwrap_or(question);
        let (name, field) = [
            (" was founded", "founded"),
            (" was established", "established"),
            (" first opened", "opened"),
            (" opened", "opened"),
        ]
        .into_iter()
        .find_map(|(verb, field)| Some((question.strip_suffix(verb)?, field)))?;
        let subject = name.strip_prefix("the ").unwrap_or(name);
        let tokens: Vec<_> = subject.split_whitespace().collect();
        if !(1..=8).contains(&tokens.len())
            || subject.len() > 80
            || super::confidential(subject)
            || tokens.iter().any(|w| {
                !w.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
                    || !w.starts_with(char::is_alphabetic)
                    || matches!(
                        *w,
                        "and"
                            | "then"
                            | "my"
                            | "me"
                            | "our"
                            | "your"
                            | "account"
                            | "private"
                            | "confidential"
                            | "search"
                            | "click"
                            | "open"
                            | "post"
                            | "pay"
                            | "go"
                            | "upload"
                            | "type"
                            | "copy"
                            | "paste"
                            | "send"
                            | "email"
                            | "delete"
                            | "file"
                            | "folder"
                            | "document"
                            | "draft"
                            | "notes"
                            | "work"
                            | "history"
                            | "tab"
                    )
            })
        {
            return None;
        }
        // Without a named reference, keep implicit online searches to named
        // public landmarks. "When my document opened" is a different question.
        if explicit.is_none()
            && (tokens.len() < 2
                || !matches!(
                    *tokens.last()?,
                    "bridge"
                        | "tower"
                        | "museum"
                        | "monument"
                        | "gallery"
                        | "station"
                        | "airport"
                        | "stadium"
                        | "park"
                        | "library"
                        | "tunnel"
                        | "university"
                        | "theater"
                        | "theatre"
                        | "aquarium"
                        | "zoo"
                ))
        {
            return None;
        }
        let mut page = web::parse(&format!("look up {subject} on wikipedia"))?;
        if !page
            .url
            .starts_with("https://en.wikipedia.org/wiki/Special:Search?search=")
        {
            return None;
        }
        page.browser = browser;
        Some(Self {
            subject: subject.into(),
            field,
            page,
        })
    }

    pub fn title_matches(&self, win: &WindowInfo) -> bool {
        let title = win.title.to_ascii_lowercase();
        [" - wikipedia", " — wikipedia", " – wikipedia"]
            .iter()
            .any(|suffix| title.strip_suffix(suffix) == Some(self.subject.as_str()))
    }

    /// Search results, fragments, other origins and redirects to related
    /// articles are never evidence. A spoken topic has no capitalization.
    pub fn address<'a>(&self, snap: &'a WindowSnapshot, win: &WindowInfo) -> Option<&'a str> {
        if !self.title_matches(win) {
            return None;
        }
        let address = web::https_address(snap, win)?;
        let slug = address.strip_prefix("https://en.wikipedia.org/wiki/")?;
        slug.eq_ignore_ascii_case(&self.subject.replace(' ', "_"))
            .then_some(address)
    }

    /// An explicit field and its date in the same accessible table row.
    /// Ignore labels in nested frames, navigation, and arbitrary prose.
    pub fn year(&self, snap: &WindowSnapshot) -> Option<String> {
        let mut rows: Vec<Vec<&str>> = Vec::new();
        let mut in_row = false;
        for e in &snap.elements {
            if e.secure || e.path.split('/').filter(|p| *p == "AXWebArea").count() != 1 {
                in_row = false;
                continue;
            }
            if e.role == "AXRow" {
                rows.push(Vec::new());
                in_row = true;
                continue;
            }
            if !e.path.split('/').any(|p| p == "AXRow") {
                in_row = false;
                continue;
            }
            if in_row
                && matches!(e.role.as_str(), "AXStaticText" | "AXLink" | "AXCell")
                && let Some(cells) = rows.last_mut()
            {
                let s = e
                    .value
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&e.label)
                    .trim();
                if !s.is_empty() && cells.last() != Some(&s) {
                    cells.push(s);
                }
            }
        }
        let mut found = None;
        for cells in rows {
            let Some((label, rest)) = cells.split_first() else {
                continue;
            };
            let label = label.trim_end_matches(':').to_ascii_lowercase();
            if label != self.field && !(self.field == "opened" && label == "opening date") {
                continue;
            }
            let mut dates = rest
                .iter()
                .flat_map(|s| s.split(|c: char| !c.is_alphanumeric()))
                .filter(|s| {
                    s.len() == 4 && s.parse::<u32>().is_ok_and(|n| (1000..=2099).contains(&n))
                });
            let year = dates.next()?;
            if dates.any(|y| y != year) || found.is_some_and(|y| y != year) {
                return None;
            }
            found = Some(year);
        }
        found.map(str::to_owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_lookup_and_one_output_field() {
        for s in [
            "look up when the golden gate bridge opened and drop the year",
            "look up when the city museum was founded and save the year",
            "look up when example works was established on wikipedia in safari and put the year",
        ] {
            assert!(Lookup::parse(s).is_some(), "{s}");
        }
        for s in [
            "when the tower opened and save the year",
            "look up when my account was established on wikipedia and save the year",
            "look up when the team was founded and save the year",
            "look up when the park opened and drop the year",
            "look up when test.net opened on wikipedia and save the year",
            "look up when the northern museum opened and save the year and post it",
            "look up when my secret tower opened and save the year",
        ] {
            assert!(Lookup::parse(s).is_none(), "{s}");
        }
    }
}
