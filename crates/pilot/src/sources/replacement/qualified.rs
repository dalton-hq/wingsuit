//! A destination qualifier is a constraint on an already open file. Keep it
//! local. It cannot select a window, open a path or extend the source list.
use super::{document, tokens};
use std::{borrow::Cow, path::Path};

pub(super) struct Request<'a> {
    pub text: Cow<'a, str>,
    folder: Option<&'a str>,
}

impl Request<'_> {
    fn matches(&self, url: &str, home: &Path) -> bool {
        let Some(folder) = self.folder else {
            return true;
        };
        let Some(file) = crate::files::invoice::local_path(url) else {
            return false;
        };
        home.is_absolute()
            && home.file_name().is_some()
            && !url.ends_with('/')
            && file.parent() == Some(home.join(folder).as_path())
    }
}

pub(super) fn parse(text: &str) -> Option<Request<'_>> {
    if text.contains(['\\', '\0']) || text.contains("..") {
        return None;
    }
    if !text.contains(['~', '/']) {
        return Some(Request {
            text: Cow::Borrowed(text),
            folder: None,
        });
    }
    let (before, after) = text.split_once("~/")?;
    if before.contains(['~', '/']) || !before.ends_with(char::is_whitespace) {
        return None;
    }
    let end = after
        .find(|c: char| c.is_whitespace() || ",;!?".contains(c))
        .unwrap_or(after.len());
    let token = after[..end].strip_suffix('.').unwrap_or(&after[..end]);
    let tail = &after[token.len()..];
    if tail.contains(['~', '/']) {
        return None;
    }
    let lower = before.to_lowercase();
    let prefix = tokens(&lower)?;
    let (folder, request) = match prefix.as_slice() {
        [.., "save", "over", file, "in"] | [.., "replace" | "overwrite", file, "in"]
            if document(file).is_some() =>
        {
            let lead = before.trim_end();
            let lead = lead[..lead.rfind(char::is_whitespace)?].trim_end();
            (token, format!("{lead}{tail}"))
        }
        [.., "save", "over"] | [.., "replace" | "overwrite"] => {
            let (folder, file) = token.rsplit_once('/')?;
            document(&file.to_lowercase())?;
            (folder, format!("{before}{file}{tail}"))
        }
        _ => return None,
    };
    if !(1..=4).contains(&folder.split('/').count())
        || !folder.split('/').all(|s| {
            s.len() <= 128
                && s.starts_with(char::is_alphanumeric)
                && s.ends_with(char::is_alphanumeric)
                && s.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        })
    {
        return None;
    }
    Some(Request {
        text: Cow::Owned(request),
        folder: Some(folder),
    })
}

/// The binding already checks that the URL names the unique visible title.
/// Match every directory component exactly, including case, on this device.
pub(crate) fn model_request<'a>(text: &'a str, url: &str) -> Option<Cow<'a, str>> {
    let parsed = parse(text)?;
    if parsed.folder.is_some() && !parsed.matches(url, Path::new(&std::env::var_os("HOME")?)) {
        return None;
    }
    Some(parsed.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_parent_only_for_a_qualified_existing_destination() {
        let home = Path::new("/Users/tester");
        for request in [
            "Read First.txt. Save over Final.txt in ~/Inbox/Current.",
            "Read First.txt. Save over ~/Inbox/Current/Final.txt.",
        ] {
            let req = parse(request).unwrap();
            assert_eq!(req.text, "Read First.txt. Save over Final.txt.");
            assert!(req.matches("file:///Users/tester/Inbox/Current/Final.txt", home));
            for url in [
                "file:///Users/bystander/Inbox/Current/Final.txt",
                "file:///Users/tester/Inbox/Current2/Final.txt",
                "file:///Users/tester/Inbox/current/Final.txt",
                "file:///Users/tester/Inbox/Current/Sub/Final.txt",
                "file:///Users/tester/Inbox/Current/%2E%2E/Current/Final.txt",
                "file:///Users/tester/Inbox/Current/Final.txt?query",
                "file://host/Users/tester/Inbox/Current/Final.txt",
            ] {
                assert!(!req.matches(url, home), "{url}");
            }
        }
    }

    #[test]
    fn reject_extra_paths_and_never_apply_the_qualifier_to_an_input() {
        for request in [
            "Read ~/Inbox/First.txt. Save over Final.txt.",
            "Read First.txt in ~/Inbox. Save over Final.txt.",
            "Read First.txt. Save over Final.txt. Use ~/Inbox.",
            "Read First.txt. Save over Final.txt in ~/Inbox or ~/Elsewhere.",
            "Read First.txt. Save over ~/Inbox/Final.txt in ~/Elsewhere.",
            "Read First.txt. Save over Final.txt in ~/Inbox/../Elsewhere.",
            "Read First.txt. Save over Final.txt in ~/.hidden.",
            "Read First.txt. Save over Final.txt in ~/Inbox%2fNested.",
            "Read First.txt. Save over Final.txt in ~/Inbox//Nested.",
            "Read First.txt. Save over Final.txt in ~/Inbox.txt.",
            "Read First.txt. Save over /tmp/Final.txt.",
        ] {
            assert!(parse(request).is_none(), "{request}");
        }
    }
}
