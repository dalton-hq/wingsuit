//! Only the user's request can name the parent and sibling folders.
//! Resolve the two named windows before examining any document or directory.
use crate::{sources, sysprompt, text};
use wingsuit_hands::driver::finder_window;
use wingsuit_proto::screen::WindowInfo;

const ASK: &str = "Which open text brief and source folder should I use? Name a new sibling folder and its parent under Home.";

pub(crate) struct Request {
    pub parent: String,
    pub destination: String,
    pub reveal: bool,
    source: String,
    brief: Brief,
}

enum Brief {
    Exact(String),
    Described {
        context: Vec<String>,
        description: Vec<String>,
    },
}

fn parts(s: &str) -> impl Iterator<Item = &str> {
    s.split(['-', '_', ' ']).filter(|part| !part.is_empty())
}

fn component(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.starts_with(char::is_alphanumeric)
        && s.ends_with(char::is_alphanumeric)
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        && !sources::confidential(s)
        && !parts(s).any(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "private" | "confidential" | "sensitive" | "keychain" | "ssh" | "recovery"
            )
        })
}

fn literal(s: &str) -> bool {
    const PLACEHOLDERS: &[&str] = &[
        "it", "that", "this", "them", "there", "the", "folder", "same", "other", "another", "new",
        "here", "to", "in", "and", "my", "called", "named",
    ];
    component(s) && !PLACEHOLDERS.contains(&s.to_ascii_lowercase().as_str())
}

// Preserve case, spaces and punctuation inside literal names. Never
// strip a leading dot, truncate an unclosed quote or normalize a path.
fn terms(mut text: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    while !text.is_empty() {
        let quote = match text.chars().next()? {
            '“' => Some('”'),
            '‘' => Some('’'),
            c @ ('"' | '\'') => Some(c),
            _ => None,
        };
        let (term, rest) = if let Some(close) = quote {
            let (term, rest) = text[text.chars().next()?.len_utf8()..].split_once(close)?;
            let rest = rest.trim_start_matches(['.', ',', '?', '!', ';']);
            if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                return None;
            }
            (term, rest)
        } else {
            let (term, rest) = text.split_at(text.find(char::is_whitespace).unwrap_or(text.len()));
            (term.trim_end_matches(['.', ',', '?', '!', ';']), rest)
        };
        if term.is_empty() || term.contains(['"', '“', '”', '‘', ',', ';', '?', '!']) {
            return None;
        }
        out.push(term);
        text = rest.trim_start();
    }
    Some(out)
}

fn unique(mut indices: impl Iterator<Item = usize>) -> Option<usize> {
    let first = indices.next()?;
    indices.next().is_none().then_some(first)
}

fn brief_noun(word: &str) -> bool {
    matches!(word, "note" | "brief" | "document" | "doc")
}

fn brief(words: &[&str], named: &[usize]) -> Option<Brief> {
    let documents: Vec<_> = words
        .iter()
        .enumerate()
        .filter(|(_, w)| w.contains('.'))
        .collect();
    const READ: &[&str] = &[
        "read",
        "check",
        "consult",
        "see",
        "use",
        "using",
        "follow",
        "per",
        "based",
        "according",
    ];
    let authority = |index: usize| {
        words[..index]
            .iter()
            .rev()
            .take(7)
            .any(|w| READ.contains(w))
    };
    if let [(index, filename)] = documents.as_slice() {
        if let ["in" | "using" | "with", app, ..] = &words[index + 1..]
            && !matches!(*app, "textedit" | "my")
        {
            return None;
        }
        return (component(filename.strip_suffix(".txt")?) && authority(*index))
            .then(|| Brief::Exact(filename.to_string()));
    }
    if !documents.is_empty() || !words.contains(&"textedit") {
        return None;
    }
    let end = unique(words.iter().enumerate().filter_map(|(i, w)| {
        // "Keep the note open" refers back to the one source. Two
        // independently described notes would require clarification.
        let keeping = matches!(&words[..i], [.., "keep" | "leave", "the"])
            && words.get(i + 1) == Some(&"open");
        (brief_noun(w) && !keeping).then_some(i)
    }))?;
    if !authority(end) {
        return None;
    }
    const SYNTAX: &[&str] = &[
        "the", "my", "in", "and", "or", "it", "for", "to", "a", "an", "on", "copy", "open",
        "textedit", "finder",
    ];
    let meaningful = |term: &str| !READ.contains(&term) && !SYNTAX.contains(&term);
    let description: Vec<_> = words[..end]
        .iter()
        .rev()
        .take_while(|w| meaningful(w))
        .flat_map(|w| parts(w))
        .map(str::to_owned)
        .collect();
    // Use the context introducing the note and its actual description.
    // A later copy instruction or folder name cannot authorize another file.
    let context = words[..end]
        .iter()
        .enumerate()
        .filter(|(i, w)| !named.contains(i) && meaningful(w))
        .flat_map(|(_, w)| parts(w))
        .map(str::to_owned)
        .collect();
    (!description.is_empty()).then_some(Brief::Described {
        context,
        description,
    })
}

impl Brief {
    fn matches(&self, title: &str) -> bool {
        let title = title.to_lowercase();
        let Some(stem) = title.strip_suffix(".txt").filter(|s| component(s)) else {
            return false;
        };
        match self {
            Self::Exact(name) => title == *name,
            Self::Described {
                context,
                description,
            } => {
                let actual: Vec<_> = parts(stem).collect();
                actual.iter().all(|s| context.iter().any(|term| term == s))
                    && description.iter().all(|s| actual.contains(&s.as_str()))
            }
        }
    }
}

fn selected(object: &[&str]) -> bool {
    const SELECTION: &[&str] = &[
        "only",
        "just",
        "selected",
        "required",
        "matching",
        "chosen",
        "specified",
        "listed",
        "marked",
        "approved",
        "right",
        "needed",
        "relevant",
        "requested",
        "indicated",
        "named",
        "appropriate",
        "eligible",
        "identified",
    ];
    let object = object.strip_prefix(&["the"]).unwrap_or(object);
    object.len() >= 2
        && object.iter().any(|w| SELECTION.contains(w))
        && !object.iter().any(|w| {
            matches!(
                *w,
                "all" | "every" | "everything" | "whole" | "entire" | "each" | "folder" | "folders"
            )
        })
}

fn forbidden(raw: &str) -> bool {
    const CONFLICT: &[&str] = &[
        "not",
        "never",
        "no",
        "dont",
        "unless",
        "if",
        "instead",
        "without",
        "except",
        "avoid",
        "skip",
        "ignore",
        "or",
        "neither",
        "stop",
        "cancel",
        "dictate",
        "explain",
        "how",
        "say",
        "quote",
        "move",
        "cut",
        "edit",
        "rename",
        "change",
        "modify",
        "overwrite",
        "trash",
        "erase",
        "upload",
        "download",
        "email",
        "message",
        "export",
        "run",
        "execute",
        "close",
        "launch",
        "attach",
        "compress",
        "private",
        "confidential",
        "sensitive",
    ];
    raw.len() > 1400
        || raw.contains(char::is_control)
        || raw.contains("..")
        || raw.contains(['/', '\\', '~', ':', '@', '$', '*', '|', '&', '`'])
        || sources::confidential(raw)
        || text::words(raw)
            .replace('’', "'")
            .split_whitespace()
            .any(|w| {
                (w != "create" && sources::requests_change(&[w]))
                    || w.ends_with("n't")
                    || CONFLICT.contains(&w)
            })
}

// Reject a second argument instead of accepting only the first word of a name.
fn ended(rest: &[&str]) -> bool {
    if let ["and" | "then", next @ ..] = rest {
        let next = next.strip_prefix(&["then"]).unwrap_or(next);
        return matches!(
            next,
            [
                "copy" | "keep" | "leave" | "show" | "open" | "reveal" | "make" | "create",
                ..
            ]
        );
    }
    matches!(
        rest,
        [] | [
            "copy" | "keep" | "leave" | "show" | "open" | "reveal" | "make" | "create",
            ..
        ] | ["please" | "thanks" | "for" | "with", ..]
            | [
                "in" | "inside"
                    | "under"
                    | "into"
                    | "to"
                    | "from"
                    | "beside"
                    | "alongside"
                    | "next",
                ..
            ]
    )
}

fn reveal(words: &[&str], destination: &str, source: &str) -> Option<bool> {
    let mut reveal = false;
    for (i, word) in words.iter().enumerate() {
        if !matches!(*word, "open" | "show" | "reveal") {
            continue;
        }
        let after = &words[i + 1..];
        let (object, rest) = match &words[..i] {
            [.., "keep" | "leave", "the", "note" | "brief" | "document"] if *word == "open" => {
                continue;
            }
            [.., "keep" | "leave", object] if *word == "open" => (*object, after),
            [.., "keep" | "leave", "the", "new", "folder"] if *word == "open" => {
                (destination, after)
            }
            [.., "the" | "my"]
                if *word == "open"
                    && (after.first().is_some_and(|w| {
                        *w == source || *w == "textedit" || w.ends_with(".txt")
                    }) || after.iter().take(4).any(|w| brief_noun(w))) =>
            {
                continue;
            }
            _ => {
                let after = after.strip_prefix(&["me"]).unwrap_or(after);
                match after {
                    ["the", "new", "folder", rest @ ..] => (destination, rest),
                    [object, rest @ ..] if ended(rest) || matches!(rest, ["so", ..]) => {
                        (*object, rest)
                    }
                    _ => return None,
                }
            }
        };
        if (object != destination && object != "it")
            || matches!(rest, ["in" | "using" | "with", app, ..] if *app != "finder")
        {
            return None;
        }
        reveal = true;
    }
    Some(reveal)
}

pub(crate) fn request(raw: &str) -> Option<Result<Request, &'static str>> {
    let normalized = text::words(raw);
    let words: Vec<_> = normalized.split_whitespace().collect();
    if !words.contains(&"copy")
        || !words.windows(2).any(|w| w == ["new", "folder"])
        || words.windows(2).any(|w| w == ["copy", "of"])
        || !(words.contains(&"textedit") || words.iter().any(|w| w.ends_with(".txt")))
    {
        return None;
    }
    Some(parse(raw).ok_or(ASK))
}

fn parse(raw: &str) -> Option<Request> {
    if forbidden(raw) {
        return None;
    }
    let terms = terms(raw.trim())?;
    let lower: Vec<_> = terms.iter().map(|w| w.to_lowercase()).collect();
    let words: Vec<_> = lower.iter().map(String::as_str).collect();
    let arg = |i: usize| terms.get(i).copied().filter(|s| literal(s));
    let parent = unique(words.windows(4).enumerate().filter_map(|(i, w)| {
        matches!(w, ["in" | "inside" | "under", "my", _, "folder"]).then_some(i + 2)
    }))?;
    let new = unique(words.windows(2).enumerate().filter_map(|(i, w)| {
        (w == ["new", "folder"] && !words[..i].ends_with(&["the"])).then_some(i)
    }))?;
    let destination = new
        + if matches!(words.get(new + 2), Some(&"named" | &"called" | &"titled")) {
            3
        } else {
            2
        };
    let name = arg(destination)?;
    if !ended(&words[destination + 1..]) {
        return None;
    }
    let copy = unique(
        words
            .iter()
            .enumerate()
            .filter_map(|(i, w)| (*w == "copy").then_some(i)),
    )?;
    let to = words[copy + 1..]
        .iter()
        .position(|w| matches!(*w, "into" | "to" | "there"))?
        + copy
        + 1;
    let object = &words[copy + 1..to];
    let object = &object[..object
        .iter()
        .position(|w| *w == "from")
        .unwrap_or(object.len())];
    if !selected(object) {
        return None;
    }
    let before = words[..new].strip_suffix(&["a"]).unwrap_or(&words[..new]);
    if words
        .iter()
        .enumerate()
        .any(|(i, w)| matches!(*w, "make" | "create") && i + 1 != before.len() || *w == "print")
    {
        return None;
    }
    let mut after = &words[to + 1..];
    if before.len() == to + 1 && new > copy {
        if words[to] == "there" {
            return None;
        }
    } else {
        if !matches!(before, [.., "make" | "create"] | [.., "set", "up"]) {
            return None;
        }
        if words[to] != "there" {
            let [to_name, rest @ ..] = after else {
                return None;
            };
            if *to_name != "it" && *to_name != words[destination] {
                return None;
            }
            after = rest;
        }
        // Never infer permission to rename the files or copy elsewhere.
        let remaining = match after {
            [
                "under" | "with",
                "their" | "the",
                "original" | "same",
                "names" | "filenames",
                rest @ ..,
            ] => rest,
            [
                "under" | "with",
                "original" | "same",
                "names" | "filenames",
                rest @ ..,
            ] => rest,
            [
                "under" | "with" | "in" | "inside" | "to" | "into" | "as",
                ..,
            ] => return None,
            _ => after,
        };
        if !ended(remaining) {
            return None;
        }
    }
    // The parent must modify the creation/copy instruction itself. A folder
    // mentioned only as the location of a brief grants no write permission.
    let operation = if before.len() == to + 1 {
        copy
    } else {
        before
            .len()
            .checked_sub(if before.ends_with(&["set", "up"]) {
                2
            } else {
                1
            })?
    };
    let mut placed = parent - 2 == destination + 1
        || words
            .get(parent + 2..operation)
            .is_some_and(|gap| gap.iter().all(|w| matches!(*w, "please" | "then" | "and")));
    let mut source = None;
    for (i, w) in words.iter().enumerate() {
        if !matches!(*w, "from" | "beside" | "alongside")
            && !(*w == "to" && words[..i].ends_with(&["next"]))
        {
            continue;
        }
        let mut index = i + 1;
        if matches!(words.get(index), Some(&"the" | &"my")) {
            index += 1;
        }
        if words.get(index) == Some(&"open") {
            index += 1;
        }
        if words.get(index)?.ends_with(".txt") {
            continue;
        }
        let value = arg(index)?;
        let tail = &words[index + 1..];
        let tail = tail.strip_prefix(&["folder"]).unwrap_or(tail);
        let end = words.len() - tail.len();
        if *w == "from" {
            if !(copy < i && i < to || end == copy || i == to + 2) {
                return None;
            }
        } else {
            // A sibling relationship must describe the destination, not
            // two windows the user subsequently wants to display together.
            let marker = if *w == "to" { i.checked_sub(1)? } else { i };
            if marker != destination + 1 && marker != parent + 2 && end != operation {
                return None;
            }
            placed |= end == parent - 2;
        }
        if !ended(tail)
            || source.is_some_and(|previous| words[previous] != words[index])
            || value.eq_ignore_ascii_case(name)
        {
            return None;
        }
        source = Some(index);
    }
    if !placed {
        return None;
    }
    let source = source?;
    Some(Request {
        parent: arg(parent)?.into(),
        destination: name.into(),
        source: arg(source)?.into(),
        brief: brief(&words, &[source, parent, destination])?,
        reveal: reveal(&words, words[destination], words[source])?,
    })
}

impl Request {
    pub fn resolve(&self, windows: &[WindowInfo]) -> Option<(WindowInfo, WindowInfo)> {
        let mut docs = windows
            .iter()
            .filter(|w| w.bundle_id == "com.apple.TextEdit" && self.brief.matches(&w.title));
        let mut folders = windows.iter().filter(|w| {
            w.bundle_id == "com.apple.finder" && w.title.eq_ignore_ascii_case(&self.source)
        });
        let (doc, folder) = (docs.next()?, folders.next()?);
        (docs.next().is_none()
            && folders.next().is_none()
            && doc.app_name == "TextEdit"
            && sysprompt::usable(doc)
            && doc.win.pid > 0
            && doc.win.window_id != 0
            && finder_window(folder)
            && doc.win != folder.win)
            .then(|| (doc.clone(), folder.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_proto::screen::{Rect, WindowRef};

    const COPY: &str = "Read routing.txt in TextEdit. In my Archive folder create a new folder named Sets alongside Drawings and copy the selected files into it.";
    const DESCRIBED: &str = "Could you prepare the harbor exhibits? Check the layout note in TextEdit for the current lineup. Under my Studio folder, make a new folder called North-Wall next to proofs and copy just the matching designs into it under their original names. Leave North-Wall open in Finder for review. Keep the note open and originals intact.";

    fn pair(doc: &str, dir: &str) -> [WindowInfo; 2] {
        let window = |pid: i32, app: &str, id: &str, title: &str| WindowInfo {
            win: WindowRef {
                pid,
                window_id: pid as u32,
            },
            app_name: app.into(),
            bundle_id: id.into(),
            title: title.into(),
            frame: Rect::default(),
            on_screen: true,
            focused: false,
        };
        [
            window(1, "TextEdit", "com.apple.TextEdit", doc),
            window(2, "Finder", "com.apple.finder", dir),
        ]
    }

    #[test]
    fn named_inputs_and_an_optional_reveal_preserve_literal_names() {
        for (raw, doc, parent, source, name, reveal) in [
            (COPY, "routing.txt", "Archive", "Drawings", "Sets", false),
            (
                "Using routing.txt in TextEdit, copy only the approved plans from Drawings into a new folder called Sets in my Archive folder. Show Sets in Finder.",
                "routing.txt",
                "Archive",
                "Drawings",
                "Sets",
                true,
            ),
            (
                "Read “Read Me.txt” and copy the listed posters from the “Early Drafts” folder to a new folder named “At Press” in my “Work Area” folder.",
                "Read Me.txt",
                "Work Area",
                "Early Drafts",
                "At Press",
                false,
            ),
            (
                DESCRIBED,
                "harbor-layout.txt",
                "Studio",
                "proofs",
                "North-Wall",
                true,
            ),
            (
                "Using routing.txt in TextEdit, copy the approved plans from the open Drawings folder to a new folder named “For Print” in my Archive folder and show me the new folder in Finder.",
                "routing.txt",
                "Archive",
                "Drawings",
                "For Print",
                true,
            ),
            (
                "Consult routing.txt in TextEdit, then create a new folder named Focus in my Studio folder. Copy only the selected exhibits from Drawings to Focus. Keep it open in Finder.",
                "routing.txt",
                "Studio",
                "Drawings",
                "Focus",
                true,
            ),
            (
                "For the timber order, use the open material brief in TextEdit. Make a new folder called Workshop in my Sketches folder beside Plans and copy the listed pieces there.",
                "timber_material.txt",
                "Sketches",
                "Plans",
                "Workshop",
                false,
            ),
        ] {
            let r = request(raw).unwrap_or_else(|| panic!("{raw}")).unwrap();
            assert_eq!(
                (r.parent.as_str(), r.destination.as_str(), r.reveal),
                (parent, name, reveal)
            );
            let [brief, folder] = pair(doc, source);
            let mut unrelated = pair("finances.txt", "Other");
            unrelated[0].focused = true;
            let windows = [
                folder.clone(),
                unrelated[0].clone(),
                brief.clone(),
                unrelated[1].clone(),
            ];
            assert_eq!(r.resolve(&windows), Some((brief, folder)), "{raw}");
        }
    }

    #[test]
    fn neither_window_can_be_guessed_from_a_partial_name_or_focus() {
        let r = request(DESCRIBED).unwrap().unwrap();
        let windows = pair("harbor-layout.txt", "proofs");
        for doc in [
            "harbor-private-layout.txt",
            "harbor-layout.rtf",
            "harbor-layout.txt — Edited",
            "harbor.txt",
            "exhibits.txt",
            "layout-draft.txt",
            "copy-layout.txt",
            "the-layout.txt",
        ] {
            assert!(r.resolve(&pair(doc, "proofs")).is_none(), "{doc}");
        }
        for i in 0..2 {
            let mut repeated = windows.to_vec();
            let mut another = windows[i].clone();
            another.win.window_id += 10;
            another.focused = true;
            repeated.push(another);
            assert!(r.resolve(&repeated).is_none());
            let mut hidden = windows.clone();
            hidden[i].on_screen = false;
            assert!(r.resolve(&hidden).is_none());
            let mut wrong = windows.clone();
            wrong[i].bundle_id = "vendor.viewer".into();
            assert!(r.resolve(&wrong).is_none());
        }
        let mut competing = windows.to_vec();
        competing.push(pair("layout.txt", "other")[0].clone());
        assert!(r.resolve(&competing).is_none());
        assert!(
            r.resolve(&pair("harbor-layout.txt", "proofs-old"))
                .is_none()
        );
        let exact = request(COPY).unwrap().unwrap();
        assert!(exact.resolve(&pair("routing-v2.txt", "Drawings")).is_none());
    }

    #[test]
    fn ambiguous_scope_or_additional_actions_cannot_authorize_copies() {
        for (before, after) in [
            ("routing.txt", "passwords.txt"),
            ("routing.txt", "other.txt and routing.txt"),
            ("routing.txt", "~/routing.txt"),
            ("routing.txt", "../routing.txt"),
            ("Archive", "Work/Archive"),
            ("Archive", "Private"),
            ("In my Archive folder", "In a folder"),
            ("In my Archive folder", ""),
            ("new folder", "existing folder"),
            ("new folder", "folder"),
            ("Sets", ".hidden"),
            ("Sets", "Drawings"),
            ("Sets", "Sets or Extras"),
            ("Sets", "Sets Two"),
            ("Sets", "Sets.app"),
            ("Sets", "../Sets"),
            ("alongside Drawings", ""),
            ("Drawings", "Drawings and Sketches"),
            ("selected", "all"),
            ("selected", ""),
            ("into it", "into Elsewhere"),
            ("copy", "do not copy"),
            ("copy", "don’t copy"),
            ("copy", "move"),
            ("Read", "Dictate Read"),
            ("Read", "Explain how to read"),
            ("in TextEdit", "in Pages"),
            ("in TextEdit", "in a browser"),
            ("Sets", "it"),
            ("Sets", "there"),
            ("Sets", "the other folder"),
            ("selected files", "only"),
            ("into it", "into it in a shared folder"),
            ("into it", "into it under different names"),
            ("into it", "into it as new names"),
            ("into it", "into it and into another folder"),
            ("into it", "into it with new names"),
            ("into it", "into it if approved"),
            ("Read", "Read budget.txt and read"),
            (
                "Read routing.txt",
                "Read the open routing brief and the revision note",
            ),
        ] {
            let altered = COPY.replace(before, after);
            assert!(!matches!(request(&altered), Some(Ok(_))), "{altered}");
        }
        for suffix in [
            "Send the files to the client.",
            "Delete the originals.",
            "Rename the copies.",
            "Open Safari.",
            "Show Other in Finder.",
            "Also copy the drafts.",
            "Upload the folder.",
            "Show Sets in Mail.",
            "Then create another file.",
            "Then make an archive.",
            "Open Finder and move the original.",
            "Show Sets in Finder and print the files.",
            "Leave Drawings open in Finder instead.",
        ] {
            assert!(
                matches!(request(&format!("{COPY} {suffix}")), Some(Err(_))),
                "{suffix}"
            );
        }
    }

    #[test]
    fn a_name_in_an_unrelated_clause_does_not_grant_copy_permission() {
        for raw in [
            "Read routing.txt from Drawings in TextEdit. In my Archive folder create a new folder named Sets and copy the selected files into it.",
            "Read routing.txt in my Archive folder using TextEdit. Create a new folder named Sets alongside Drawings and copy the selected files into it.",
            "Use routing.txt in TextEdit. In my Archive folder make a new folder called Sets alongside Drawings. Copy the approved files from Sketches into it.",
            "Use routing.txt in TextEdit. In my Archive folder make a new folder called Sets alongside Drawings. Copy the approved files into it and then zip the result.",
            "Use routing.txt in TextEdit. Copy the approved files from Drafts into a new folder named Picks in my Archive folder, then erase the source.",
            "Read routing.txt in TextEdit, then in my Archive folder make a new folder called Sample and copy the selected files into it. Show Sample alongside Drawings.",
        ] {
            assert!(matches!(request(raw), Some(Err(_))), "{raw}");
        }
    }

    #[test]
    fn unrelated_tasks_stay_on_their_own_routes() {
        for raw in [
            "Open my Work folder in Finder",
            "Read a.txt and tell me which drawings to copy.",
            "Save a copy of a.txt as b.txt in the Work folder.",
            "Create a new folder named Work.",
            "Copy the selected text in TextEdit.",
            "Copy the files from Drafts into the new folder Archive.",
            "Save a copy of a.txt as new.txt in my New Files folder.",
            "Make a copy of draft.txt in a new folder called Drafts.",
        ] {
            assert!(request(raw).is_none(), "{raw}");
        }
    }
}
