//! "Open that X file" by rule: no model, no look at a window.
//!
//! [`parse`] reads the words (pure); [`find`] looks for the one file they name in a few of the
//! user's folders, through [`Files`]; the web rule's `Opener` hands it to its app in the
//! background. Names only: no file is ever read.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use tokio::time::timeout;
use wingsuit_eyes::blackout::Blackout;
use wingsuit_hands::Driver;
use wingsuit_proto::secret;

use crate::{step, web};

/// The rule's name in `decide.rule`.
pub const RULE: &str = "file";

/// What the kind word said, which narrows the extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Image,
    Pdf,
    Doc,
    Deck,
    Sheet,
    /// "file": any of them.
    File,
}

impl Kind {
    fn of(word: &str) -> Option<Kind> {
        match word {
            "pic" | "picture" | "photo" | "image" | "screenshot" => Some(Kind::Image),
            "pdf" => Some(Kind::Pdf),
            "doc" | "document" => Some(Kind::Doc),
            "deck" => Some(Kind::Deck),
            "sheet" | "spreadsheet" => Some(Kind::Sheet),
            "file" => Some(Kind::File),
            _ => None,
        }
    }

    /// The extensions of this kind; empty for any.
    fn extensions(self) -> &'static [&'static str] {
        match self {
            Kind::Image => &["png", "jpg", "jpeg", "heic", "gif", "tiff", "tif", "webp"],
            Kind::Pdf => &["pdf"],
            Kind::Doc => &["txt", "rtf", "md", "doc", "docx", "pages", "odt"],
            Kind::Deck => &["key", "ppt", "pptx", "odp"],
            Kind::Sheet => &["xlsx", "xls", "csv", "tsv", "numbers", "ods"],
            Kind::File => &[],
        }
    }
}

/// A request that only needs one named file opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRequest {
    /// The words the file's name must hold, in lower case.
    pub name: Vec<String>,
    pub kind: Option<Kind>,
    /// The extension, when it was said ("budget.xlsx").
    pub ext: Option<String>,
    /// The folder named, in lower case, without "folder".
    pub folder: Option<String>,
    /// The app named, as said: never passed on as it is.
    pub app: Option<String>,
    /// Everything said for the thing to open, kind word too: may be an app's name.
    pub said: String,
}

// ---------------------------------------------------------------- words

/// Sounds that mean nothing, wherever they are.
const HESITATIONS: [&str; 6] = ["uh", "uhh", "um", "umm", "er", "erm"];
/// Words that lead a request and change nothing.
const LEAD_IN: [&[&str]; 18] = [
    &["hey"],
    &["ok"],
    &["okay"],
    &["so"],
    &["alright"],
    &["yeah"],
    &["please"],
    &["just"],
    &["now"],
    &["actually"],
    &["wingsuit"],
    &["can", "you"],
    &["could", "you"],
    &["would", "you"],
    &["let's"],
    &["i", "want", "to"],
    &["i", "wanna"],
    &["i", "need", "to"],
];
/// Words that trail a request and change nothing.
const TAIL: [&[&str]; 11] = [
    &["please"],
    &["thanks"],
    &["thank", "you"],
    &["for", "me"],
    &["real", "quick"],
    &["really", "quick"],
    &["quickly"],
    &["right", "now"],
    &["for", "a", "sec"],
    &["for", "a", "second"],
    &["if", "you", "can"],
];
const VERBS: [&[&str]; 5] = [
    &["open", "up"],
    &["open"],
    &["pull", "up"],
    &["bring", "up"],
    &["show", "me"],
];
const ARTICLES: [&str; 8] = ["the", "my", "that", "this", "a", "an", "our", "some"];
/// Words that make it something other than one named file: a follow-on, a part of a window,
/// a new thing, a question.
const NOT_A_FILE: [&str; 19] = [
    "and",
    "then",
    "new",
    "another",
    "blank",
    "tab",
    "window",
    "menu",
    "settings",
    "preferences",
    "button",
    "folder",
    "app",
    "attachment",
    "how",
    "what",
    "why",
    "where",
    "when",
];
/// Words that name a password or a key file.
const SECRET_WORDS: [&str; 17] = [
    "password",
    "passwords",
    "passcode",
    "key",
    "keys",
    "keychain",
    "credential",
    "credentials",
    "secret",
    "secrets",
    "token",
    "tokens",
    "env",
    "pem",
    "rsa",
    "ssh",
    "recovery",
];
/// Words that point at something said or seen before, and name nothing.
const POINTING: [&str; 10] = [
    "it",
    "that",
    "this",
    "them",
    "these",
    "those",
    "one",
    "something",
    "last",
    "latest",
];
/// The extensions a said name may end in; anything else with a dot is not ours.
const SAID_EXTENSIONS: [&str; 33] = [
    "png", "jpg", "jpeg", "heic", "gif", "tiff", "tif", "webp", "bmp", "svg", "pdf", "txt", "rtf",
    "md", "doc", "docx", "pages", "odt", "key", "ppt", "pptx", "odp", "xlsx", "xls", "csv", "tsv",
    "numbers", "ods", "mov", "mp4", "mp3", "json", "html",
];
/// The folders a name alone stands for, as said and on disk.
const HOME_FOLDERS: [(&str, &str); 5] = [
    ("desktop", "Desktop"),
    ("documents", "Documents"),
    ("document", "Documents"),
    ("downloads", "Downloads"),
    ("download", "Downloads"),
];
/// The most words of a folder's or an app's name.
const PHRASE_WORDS: usize = 3;

/// A word without the quotes and punctuation around it, in lower case.
fn bare(token: &str) -> String {
    token
        .trim_start_matches(['"', '\'', '(', '“', '‘'])
        .trim_end_matches(['.', ',', '!', '?', ';', ':', '"', '\'', ')', '…', '”', '’'])
        .to_lowercase()
        .replace('’', "'")
}

fn starts(words: &[String], phrase: &[&str]) -> bool {
    words.len() >= phrase.len() && words.iter().zip(phrase).all(|(a, b)| a == b)
}

fn ends(words: &[String], phrase: &[&str]) -> bool {
    words.len() >= phrase.len() && starts(&words[words.len() - phrase.len()..], phrase)
}

/// The words as said, without the fillers at either end.
fn said_words(text: &str) -> Vec<String> {
    let mut words: Vec<String> = text
        .split_whitespace()
        .map(bare)
        .filter(|w| !w.is_empty() && !HESITATIONS.contains(&w.as_str()))
        .collect();
    while let Some(p) = LEAD_IN.iter().find(|p| starts(&words, p)) {
        words.drain(..p.len());
    }
    while let Some(p) = TAIL.iter().find(|p| ends(&words, p)) {
        words.truncate(words.len() - p.len());
    }
    words
}

/// Takes the folder and the app named at the end out of the words ("… from the tests folder
/// in preview", in either order).
fn take_places(words: &mut Vec<String>) -> (Option<String>, Option<String>) {
    let (mut folder, mut app) = (None, None);
    while let Some(at) = words.iter().rposition(|w| {
        matches!(
            w.as_str(),
            "from" | "in" | "on" | "inside" | "with" | "using"
        )
    }) {
        let prep = words[at].as_str();
        let mut rest = &words[at + 1..];
        if rest.first().is_some_and(|w| ARTICLES.contains(&w.as_str())) {
            rest = &rest[1..];
        }
        let is_folder_word = rest.last().is_some_and(|w| w == "folder");
        let named = if is_folder_word {
            &rest[..rest.len() - 1]
        } else {
            rest
        };
        if named.is_empty() || named.len() > PHRASE_WORDS {
            break;
        }
        let is_folder =
            is_folder_word || matches!(named, [one] if HOME_FOLDERS.iter().any(|(w, _)| w == one));
        if is_folder && !matches!(prep, "with" | "using") && folder.is_none() {
            folder = Some(named.join(" "));
        } else if !is_folder && matches!(prep, "in" | "with" | "using") && app.is_none() {
            app = Some(named.join(" "));
        } else {
            break;
        }
        words.truncate(at);
    }
    (folder, app)
}

/// The file request these words are, when they are nothing else: a verb that asks to open,
/// and the name of one file, with an optional kind, folder and app. `None` for an app's name
/// alone, an address, anything with more to it, and words that name a secret.
pub fn parse(text: &str) -> Option<FileRequest> {
    if secret::names_secret(text) || web::parse(text).is_some() {
        return None;
    }
    let mut words = said_words(text);
    let verb = VERBS.iter().find(|v| starts(&words, v))?;
    words.drain(..verb.len());
    // A path or an address said in full is not a file's name.
    if words.iter().any(|w| w.contains(['/', '~', ':'])) {
        return None;
    }
    let (folder, app) = take_places(&mut words);
    let articles = words
        .iter()
        .take_while(|w| ARTICLES.contains(&w.as_str()))
        .count();
    words.drain(..articles);
    let said = words.join(" ");
    let mut kind = words.last().and_then(|w| Kind::of(w));
    if kind.is_some() {
        words.pop();
    }
    // "the invoice pdf file": the word before says which kind of file.
    if kind == Some(Kind::File)
        && let Some(narrower) = words.last().and_then(|w| Kind::of(w))
    {
        kind = Some(narrower);
        words.pop();
    }

    let mut ext = None;
    let mut name = Vec::new();
    for word in &words {
        let mut stem = word.as_str();
        if let Some((before, after)) = word.rsplit_once('.')
            && !after.bytes().all(|b| b.is_ascii_digit())
        {
            if before.is_empty() || ext.is_some() || !SAID_EXTENSIONS.contains(&after) {
                return None;
            }
            ext = Some(after.to_string());
            stem = before;
        }
        name.extend(
            stem.split(['-', '_'])
                .filter(|p| !p.is_empty())
                .map(String::from),
        );
    }

    let any = |list: &[&str]| name.iter().any(|w| list.contains(&w.as_str()));
    if name.is_empty() || any(&NOT_A_FILE) || any(&SECRET_WORDS) {
        return None;
    }
    if name.iter().all(|w| POINTING.contains(&w.as_str())) {
        return None;
    }
    let alone = kind.is_none() && ext.is_none() && folder.is_none() && app.is_none();
    // "open my documents", "open Preview": a folder or an app, not a file.
    if alone && (HOME_FOLDERS.iter().any(|(w, _)| *w == said) || known_app(&said).is_some()) {
        return None;
    }
    Some(FileRequest {
        name,
        kind,
        ext,
        folder,
        app,
        said,
    })
}

// ---------------------------------------------------------------- finding

/// One thing in a folder. A symlink is neither a file nor a folder: it is never followed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub file: bool,
    pub dir: bool,
    pub modified: SystemTime,
}

impl Entry {
    fn name(&self) -> &str {
        self.path.file_name().and_then(|n| n.to_str()).unwrap_or("")
    }

    fn hidden(&self) -> bool {
        self.name().starts_with('.')
    }
}

/// The file system as the rule sees it: folder listings, nothing else.
#[async_trait]
pub trait Files: Send + Sync {
    /// The user's home folder.
    fn home(&self) -> PathBuf;
    /// What is directly in `dir`; empty when it cannot be listed.
    async fn list(&self, dir: &Path) -> Vec<Entry>;
}

/// The folders searched when none is named, under home. On the Mac the guarded ones list
/// as empty (see [`MacFiles`]).
const USUAL: [&str; 4] = ["Desktop", "Documents", "Downloads", "WingsuitTests"];
/// Where a named folder may be, under home ("" is home itself).
const PARENTS: [&str; 4] = ["", "Desktop", "Documents", "Downloads"];
/// The test folder's own name, which "the tests folder" means.
const TESTS: &str = "WingsuitTests";
/// More matches than this and the words did not name a file.
const MOST_MATCHES: usize = 5;
/// Files never opened by rule: opening runs them, or they hold secrets, or are half there.
const NEVER: [&str; 31] = [
    "command",
    "tool",
    "terminal",
    "sh",
    "app",
    "pkg",
    "mpkg",
    "dmg",
    "jar",
    "workflow",
    "scpt",
    "scptd",
    "applescript",
    "webloc",
    "inetloc",
    "fileloc",
    "url",
    "mobileconfig",
    "pem",
    "p12",
    "pfx",
    "env",
    "keystore",
    "keychain",
    "kdbx",
    "1pux",
    "agilekeychain",
    "opvault",
    "crdownload",
    "download",
    "part",
];

/// A name as it is matched: lower case, without `-`, `_` and spaces.
fn squash(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '-' | '_') && !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn matches(entry: &Entry, req: &FileRequest) -> bool {
    if !entry.file || entry.hidden() {
        return false;
    }
    // No extension: it may be a program.
    let Some((stem, ext)) = entry.name().rsplit_once('.') else {
        return false;
    };
    let ext = ext.to_lowercase();
    let narrowed = match (&req.ext, req.kind) {
        (Some(said), _) => ext == *said,
        (None, Some(kind)) => {
            kind.extensions().is_empty() || kind.extensions().contains(&ext.as_str())
        }
        (None, None) => true,
    };
    let stem = squash(stem);
    narrowed && !NEVER.contains(&ext.as_str()) && req.name.iter().all(|w| stem.contains(&squash(w)))
}

/// The folder the words name: a home folder, the test folder, or a folder of that name
/// directly under home, Desktop, Documents or Downloads.
async fn named_folder(files: &dyn Files, folder: &str) -> Option<PathBuf> {
    let home = files.home();
    if let Some((_, dir)) = HOME_FOLDERS.iter().find(|(w, _)| *w == folder) {
        return Some(home.join(dir));
    }
    let want = squash(folder);
    if matches!(want.as_str(), "tests" | "test") {
        let tests = home.join(TESTS);
        if files
            .list(&home)
            .await
            .iter()
            .any(|e| e.dir && e.path == tests)
        {
            return Some(tests);
        }
    }
    for parent in PARENTS {
        let found = files
            .list(&home.join(parent))
            .await
            .into_iter()
            .find(|e| e.dir && !e.hidden() && squash(e.name()) == want);
        if let Some(e) = found {
            return Some(e.path);
        }
    }
    None
}

async fn matching(files: &dyn Files, dir: &Path, req: &FileRequest) -> Vec<Entry> {
    let mut found = files.list(dir).await;
    found.retain(|e| matches(e, req));
    found
}

/// The newest of the matches, when the words name few enough.
fn newest(found: Vec<Entry>) -> Option<PathBuf> {
    if found.len() > MOST_MATCHES {
        return None;
    }
    found.into_iter().max_by_key(|e| e.modified).map(|e| e.path)
}

/// The file the request names: in the folder named, else in the usual ones. `None` when there
/// is none, or more than [`MOST_MATCHES`].
pub async fn find(files: &dyn Files, req: &FileRequest) -> Option<PathBuf> {
    if let Some(folder) = &req.folder
        && let Some(dir) = named_folder(files, folder).await
    {
        let found = matching(files, &dir, req).await;
        if !found.is_empty() {
            return newest(found);
        }
    }
    let mut found = Vec::new();
    for dir in USUAL {
        found.extend(matching(files, &files.home().join(dir), req).await);
    }
    newest(found)
}

/// How long one folder gets to be listed.
const LIST_TIMEOUT: Duration = Duration::from_secs(2);
/// The folders under home that macOS guards: the first read of one makes it ask the user's
/// leave. They are never listed, nor anything in them, so the rule never makes it ask.
const GUARDED: [&str; 3] = ["Desktop", "Documents", "Downloads"];

/// The real thing: the user's own folders.
#[derive(Debug)]
pub struct MacFiles {
    home: PathBuf,
}

impl MacFiles {
    pub fn at(home: PathBuf) -> Self {
        Self { home }
    }

    /// `$HOME`'s folders; `None` without one.
    pub fn new() -> Option<Self> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        home.is_absolute().then(|| Self::at(home))
    }

    /// `dir` is a guarded folder or in one (names match in any case, as on disk).
    fn guarded(&self, dir: &Path) -> bool {
        dir.strip_prefix(&self.home)
            .ok()
            .and_then(|rest| rest.components().next())
            .is_some_and(|first| {
                GUARDED
                    .iter()
                    .any(|g| first.as_os_str().eq_ignore_ascii_case(g))
            })
    }
}

#[async_trait]
impl Files for MacFiles {
    fn home(&self) -> PathBuf {
        self.home.clone()
    }

    async fn list(&self, dir: &Path) -> Vec<Entry> {
        if self.guarded(dir) {
            return Vec::new();
        }
        let dir = dir.to_path_buf();
        let listing = tokio::task::spawn_blocking(move || read(&dir));
        match timeout(LIST_TIMEOUT, listing).await {
            Ok(Ok(found)) => found,
            _ => Vec::new(),
        }
    }
}

fn read(dir: &Path) -> Vec<Entry> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            // Neither call follows a symlink.
            let kind = e.file_type().ok()?;
            Some(Entry {
                path: e.path(),
                file: kind.is_file(),
                dir: kind.is_dir(),
                modified: e
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH),
            })
        })
        .collect()
}

// ---------------------------------------------------------------- the rule

/// The file to open, and the app to open it in (`None`: its own).
pub(crate) struct FilePlan {
    pub path: PathBuf,
    pub name: String,
    pub app: Option<String>,
}

/// What the rule would open for these words; `None` when it is not the rule's: not a file
/// request, an installed app's name, an app that is unknown or on the blackout list, or a
/// name that no file (or too many) answers to.
pub(crate) async fn plan(
    text: &str,
    files: &dyn Files,
    driver: &dyn Driver,
    blackout: &Blackout,
) -> Option<FilePlan> {
    let req = parse(text)?;
    let alone = req.kind.is_none() && req.ext.is_none() && req.folder.is_none();
    let installed = if req.app.is_some() || alone {
        driver.list_apps().await.ok()?
    } else {
        Vec::new()
    };
    // "open Slack" is the app rule's, whatever files are called that.
    if alone && req.app.is_none() && step::names_an_app(&installed, &req.said) {
        return None;
    }
    let app = match &req.app {
        None => None,
        Some(said) => {
            let app = resolve_app(said, &installed)?;
            let windows = driver.list_windows().await.ok()?;
            let private = windows
                .iter()
                .filter(|w| w.app_name.eq_ignore_ascii_case(&app))
                .map(|w| w.bundle_id.as_str())
                .chain(bundle_id(&app))
                .any(|id| !blackout.allows(id));
            if private {
                return None;
            }
            Some(app)
        }
    };
    let path = find(files, &req).await?;
    let name = path.file_name()?.to_str()?.to_string();
    Some(FilePlan { path, name, app })
}

/// The app these words name: one on the fixed list, else one that is running or installed.
/// What is returned is a known name, never the words said.
fn resolve_app(said: &str, installed: &[String]) -> Option<String> {
    if let Some(app) = known_app(said) {
        return Some(app.to_string());
    }
    if !step::names_an_app(installed, said) {
        return None;
    }
    step::app_by_rule(installed, said)
}

// ---------------------------------------------------------------- apps and opening

/// The apps that open files, as said, their `open -a` names and bundle ids.
const FILE_APPS: [(&str, &str, &str); 9] = [
    ("preview", "Preview", "com.apple.Preview"),
    ("textedit", "TextEdit", "com.apple.TextEdit"),
    ("text edit", "TextEdit", "com.apple.TextEdit"),
    ("pages", "Pages", "com.apple.iWork.Pages"),
    ("numbers", "Numbers", "com.apple.iWork.Numbers"),
    ("keynote", "Keynote", "com.apple.iWork.Keynote"),
    (
        "quicktime player",
        "QuickTime Player",
        "com.apple.QuickTimePlayerX",
    ),
    (
        "quicktime",
        "QuickTime Player",
        "com.apple.QuickTimePlayerX",
    ),
    ("photos", "Photos", "com.apple.Photos"),
];
/// The default blackout list's apps by name, so one that is not running is still refused.
const PRIVATE_APPS: [(&str, &str); 6] = [
    ("1password", "com.1password.1password"),
    ("1password 7", "com.agilebits.onepassword7"),
    (
        "1password 7 - password manager",
        "com.agilebits.onepassword7",
    ),
    ("bitwarden", "com.bitwarden.desktop"),
    ("keychain access", "com.apple.keychainaccess"),
    ("passwords", "com.apple.Passwords"),
];

/// The app on the fixed list these words name.
pub fn known_app(said: &str) -> Option<&'static str> {
    FILE_APPS
        .iter()
        .find(|(words, ..)| *words == said)
        .map(|(_, app, _)| *app)
}

/// The bundle id of `app`, when the rule knows it by name.
pub fn bundle_id(app: &str) -> Option<&'static str> {
    let app = app.to_lowercase();
    FILE_APPS
        .iter()
        .map(|(_, name, id)| (*name, *id))
        .chain(PRIVATE_APPS)
        .find(|(name, _)| name.eq_ignore_ascii_case(&app))
        .map(|(_, id)| id)
}

/// The arguments of `/usr/bin/open` for a file: `-g` never brings the app forward. `open` has
/// no `--`, so only an absolute path is passed: it can never read as an option.
pub(crate) fn open_args(path: &Path, app: Option<&str>) -> Option<Vec<String>> {
    let path = path.to_str().filter(|_| path.is_absolute())?;
    let app = app.into_iter().flat_map(|a| ["-a", a]);
    Some(
        std::iter::once("-g")
            .chain(app)
            .chain(std::iter::once(path))
            .map(String::from)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    type Row = (
        &'static str,
        &'static [&'static str],
        Option<Kind>,
        Option<&'static str>,
        Option<&'static str>,
        Option<&'static str>,
    );

    #[test]
    fn file_requests_are_read() {
        // said, name, kind, extension, folder, app
        let rows: &[Row] = &[
            (
                "uhh open that blue-swatch pic from the tests folder in preview",
                &["blue", "swatch"],
                Some(Kind::Image),
                None,
                Some("tests"),
                Some("preview"),
            ),
            (
                "Uhh, open that blue-swatch pic from the tests folder in Preview.",
                &["blue", "swatch"],
                Some(Kind::Image),
                None,
                Some("tests"),
                Some("preview"),
            ),
            (
                "pull up the acme invoice pdf",
                &["acme", "invoice"],
                Some(Kind::Pdf),
                None,
                None,
                None,
            ),
            ("open my resume", &["resume"], None, None, None, None),
            (
                "open the acme invoice PDF file",
                &["acme", "invoice"],
                Some(Kind::Pdf),
                None,
                None,
                None,
            ),
            (
                "open budget.xlsx",
                &["budget"],
                None,
                Some("xlsx"),
                None,
                None,
            ),
            (
                "can you show me the roadmap deck in my downloads real quick",
                &["roadmap"],
                Some(Kind::Deck),
                None,
                Some("downloads"),
                None,
            ),
            (
                "bring up the q3 sheet on the desktop with numbers for me",
                &["q3"],
                Some(Kind::Sheet),
                None,
                Some("desktop"),
                Some("numbers"),
            ),
            (
                "open up the meeting notes doc in documents using textedit please",
                &["meeting", "notes"],
                Some(Kind::Doc),
                None,
                Some("documents"),
                Some("textedit"),
            ),
            (
                "open the blue_swatch file in preview from the client work folder",
                &["blue", "swatch"],
                Some(Kind::File),
                None,
                Some("client work"),
                Some("preview"),
            ),
        ];
        for (said, name, kind, ext, folder, app) in rows {
            let got = parse(said).unwrap_or_else(|| panic!("not read: {said:?}"));
            assert_eq!(got.name, *name, "{said:?}");
            assert_eq!(got.kind, *kind, "{said:?}");
            assert_eq!(got.ext.as_deref(), *ext, "{said:?}");
            assert_eq!(got.folder.as_deref(), *folder, "{said:?}");
            assert_eq!(got.app.as_deref(), *app, "{said:?}");
        }
    }

    #[test]
    fn everything_else_is_not_a_file_request() {
        let rows = [
            "open Preview",
            "open the preview app",
            "open TextEdit",
            "open quicktime player",
            "open my photos",
            "open example.com",
            "open example.com in safari",
            "look up octopus on wikipedia",
            "open the blue swatch and make it smaller",
            "open the blue swatch then crop it",
            "open my password file",
            "open the ssh key",
            "open the aws credentials file",
            "open the server.pem file",
            "open the .env file",
            "open a new doc",
            "open a new tab",
            "open the file menu",
            "open settings",
            "open the downloads folder",
            "open my documents",
            "open it",
            "open that one",
            "open the last one",
            "open the file",
            "show me the pdf",
            "show me how to export a pdf",
            "how do I open my resume",
            "don't open my resume",
            "close my resume",
            "type open my resume",
            "open ~/Downloads/page.html",
            "open tests/notes.txt",
            "open file:///etc/hosts",
            "open the attachment",
            "open",
            "",
        ];
        for said in rows {
            assert_eq!(parse(said), None, "{said:?}");
        }
    }

    // ------------------------------------------------------------ finding

    const HOME: &str = "/h";

    /// A file tree: paths under `/h` with their age; a trailing `/` is a folder, a trailing
    /// `@` a symlink.
    struct Tree(Vec<(String, u64)>);

    #[async_trait]
    impl Files for Tree {
        fn home(&self) -> PathBuf {
            HOME.into()
        }

        async fn list(&self, dir: &Path) -> Vec<Entry> {
            self.0
                .iter()
                .filter_map(|(spec, age)| {
                    let bare = spec.trim_end_matches(['/', '@']);
                    let path = Path::new(HOME).join(bare);
                    (path.parent() == Some(dir)).then(|| Entry {
                        path,
                        file: !spec.ends_with(['/', '@']),
                        dir: spec.ends_with('/'),
                        modified: SystemTime::UNIX_EPOCH + Duration::from_secs(10_000 - age),
                    })
                })
                .collect()
        }
    }

    fn tree(specs: &[&str]) -> Tree {
        let mut all: Vec<(String, u64)> =
            ["Desktop/", "Documents/", "Downloads/", "WingsuitTests/"]
                .iter()
                .map(|d| (d.to_string(), 0))
                .collect();
        all.extend(
            specs
                .iter()
                .enumerate()
                .map(|(i, s)| (s.to_string(), i as u64)),
        );
        Tree(all)
    }

    async fn found(t: &Tree, said: &str) -> Option<String> {
        let req = parse(said).unwrap_or_else(|| panic!("not read: {said:?}"));
        find(t, &req)
            .await
            .map(|p| p.strip_prefix(HOME).unwrap().display().to_string())
    }

    #[tokio::test]
    async fn one_match_is_found_whatever_the_separators() {
        let t = tree(&["WingsuitTests/blue-swatch.png", "WingsuitTests/red.png"]);
        for said in [
            "open the blue swatch",
            "open the Blue_Swatch pic",
            "open that blue-swatch pic from the tests folder in preview",
        ] {
            assert_eq!(
                found(&t, said).await.as_deref(),
                Some("WingsuitTests/blue-swatch.png"),
                "{said:?}"
            );
        }
    }

    #[tokio::test]
    async fn of_several_the_newest_wins() {
        // The earlier in the list, the newer.
        let t = tree(&[
            "Downloads/acme-invoice-2.pdf",
            "Documents/acme invoice.pdf",
            "Desktop/acme_invoice_old.pdf",
        ]);
        assert_eq!(
            found(&t, "pull up the acme invoice pdf").await.as_deref(),
            Some("Downloads/acme-invoice-2.pdf")
        );
    }

    #[tokio::test]
    async fn none_or_more_than_five_is_not_found() {
        let t = tree(&["Desktop/notes.txt"]);
        assert_eq!(found(&t, "open my resume").await, None);
        let five: Vec<String> = (0..5).map(|i| format!("Desktop/shot {i}.png")).collect();
        let mut five: Vec<&str> = five.iter().map(String::as_str).collect();
        assert_eq!(
            found(&tree(&five), "open the shot pic").await.as_deref(),
            Some("Desktop/shot 0.png")
        );
        five.push("Downloads/shot 5.png");
        assert_eq!(found(&tree(&five), "open the shot pic").await, None);
    }

    #[tokio::test]
    async fn hidden_files_folders_links_and_runnables_are_skipped() {
        let t = tree(&[
            "Desktop/.resume.pdf",
            "Desktop/resume.pages/",
            "Desktop/resume.app/",
            "Desktop/resume.pdf@",
            "Desktop/resume.command",
            "Desktop/resume.dmg",
            "Desktop/resume.webloc",
            "Desktop/resume.kdbx",
            "Desktop/resume",
            "Desktop/old/",
            "Desktop/old/resume.pdf",
        ]);
        assert_eq!(found(&t, "open my resume").await, None);
    }

    #[tokio::test]
    async fn a_kind_or_an_extension_narrows() {
        let t = tree(&[
            "Desktop/budget.pdf",
            "Desktop/budget.xlsx",
            "Desktop/budget.png",
            "Desktop/budget.md",
            "Desktop/budget.key",
        ]);
        for (said, file) in [
            ("open the budget pdf", "Desktop/budget.pdf"),
            ("open the budget spreadsheet", "Desktop/budget.xlsx"),
            ("open the budget picture", "Desktop/budget.png"),
            ("open the budget document", "Desktop/budget.md"),
            ("open the budget deck", "Desktop/budget.key"),
            ("open budget.png", "Desktop/budget.png"),
            ("open the budget file", "Desktop/budget.pdf"),
        ] {
            assert_eq!(found(&t, said).await.as_deref(), Some(file), "{said:?}");
        }
    }

    #[tokio::test]
    async fn a_named_folder_comes_first() {
        // The Downloads one is newer: the folder the user named still wins.
        let t = tree(&[
            "Downloads/swatch.png",
            "WingsuitTests/swatch.png",
            "Documents/Acme/",
            "Documents/Acme/swatch.png",
            "Documents/Acme/logo.png",
        ]);
        for (said, file) in [
            (
                "open the swatch pic from the test folder",
                "WingsuitTests/swatch.png",
            ),
            (
                "open the swatch pic from the acme folder",
                "Documents/Acme/swatch.png",
            ),
            (
                "open the logo in the acme folder",
                "Documents/Acme/logo.png",
            ),
            (
                "open the swatch pic in my downloads",
                "Downloads/swatch.png",
            ),
            // Not in the folder named: the usual folders.
            ("open the swatch pic on the desktop", "Downloads/swatch.png"),
            (
                "open the swatch pic from the nowhere folder",
                "Downloads/swatch.png",
            ),
        ] {
            assert_eq!(found(&t, said).await.as_deref(), Some(file), "{said:?}");
        }
        // A folder nobody named is not searched.
        assert_eq!(found(&t, "open the logo pic").await, None);
    }

    #[tokio::test]
    async fn the_real_folders_are_listed_without_following_links() {
        let root = std::env::temp_dir().join(format!("wingsuit-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("WingsuitTests/inner")).unwrap();
        std::fs::write(root.join("WingsuitTests/a.txt"), b"a").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", root.join("WingsuitTests/link.txt")).unwrap();
        let files = MacFiles::at(root.clone());
        let mut got: Vec<(String, bool, bool)> = files
            .list(&root.join("WingsuitTests"))
            .await
            .into_iter()
            .map(|e| {
                let name = e.path.file_name().unwrap().to_string_lossy().into_owned();
                (name, e.file, e.dir)
            })
            .collect();
        got.sort();
        let missing = files.list(&root.join("Nowhere")).await;
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            got,
            [
                ("a.txt".to_string(), true, false),
                ("inner".to_string(), false, true),
                ("link.txt".to_string(), false, false),
            ]
        );
        assert!(missing.is_empty());
    }

    /// macOS asks the user's leave the first time an app reads Desktop, Documents or
    /// Downloads. The rule never lists them, or anything in them, so it never makes it ask.
    #[tokio::test]
    async fn the_folders_macos_guards_are_never_listed() {
        let root = std::env::temp_dir().join(format!("wingsuit-guarded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in [
            "Desktop",
            "Documents/Taxes",
            "Downloads",
            "WingsuitTests",
            "Projects",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("a.txt"), b"a").unwrap();
        }
        let files = MacFiles::at(root.clone());
        let mut listed = Vec::new();
        for dir in [
            "Desktop",
            "Documents",
            "Documents/Taxes",
            "Downloads",
            "desktop",
            "WingsuitTests",
            "Projects",
        ] {
            listed.push((dir, files.list(&root.join(dir)).await.len()));
        }
        let home = files.list(&root).await.len();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            listed,
            [
                ("Desktop", 0),
                ("Documents", 0),
                ("Documents/Taxes", 0),
                ("Downloads", 0),
                ("desktop", 0),
                ("WingsuitTests", 1),
                ("Projects", 1),
            ]
        );
        // Home itself is listed: its names, not what is in its guarded folders.
        assert_eq!(home, 5);
    }

    // ------------------------------------------------------------ opening

    #[test]
    fn a_file_is_opened_in_the_background() {
        let path = Path::new("/h/Desktop/-a.png");
        assert_eq!(open_args(path, None).unwrap(), ["-g", "/h/Desktop/-a.png"]);
        assert_eq!(
            open_args(path, Some("Preview")).unwrap(),
            ["-g", "-a", "Preview", "/h/Desktop/-a.png"]
        );
        // A path that is not absolute could read as an option: never passed on.
        assert_eq!(open_args(Path::new("-n.png"), None), None);
    }

    #[test]
    fn apps_on_the_list_are_known_by_name() {
        for (said, app) in [
            ("preview", "Preview"),
            ("textedit", "TextEdit"),
            ("text edit", "TextEdit"),
            ("pages", "Pages"),
            ("numbers", "Numbers"),
            ("keynote", "Keynote"),
            ("quicktime", "QuickTime Player"),
            ("quicktime player", "QuickTime Player"),
            ("photos", "Photos"),
        ] {
            assert_eq!(known_app(said), Some(app), "{said:?}");
            assert!(bundle_id(app).is_some(), "{app:?}");
        }
        assert_eq!(known_app("--args"), None);
        assert_eq!(known_app("kitchen"), None);
        assert_eq!(bundle_id("1Password"), Some("com.1password.1password"));
        assert_eq!(
            bundle_id("Keychain Access"),
            Some("com.apple.keychainaccess")
        );
    }
}
