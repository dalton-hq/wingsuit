//! "Open that X file" by rule: no model, no look at a window.
//!
//! [`parse`] reads the words. [`find`] checks only a named folder or a provider's
//! selected search roots. The web rule's `Opener` hands the result to its app.
//! Only names are checked on existing files. Creating a new text file is a separate
//! two-stage operation that verifies only the bytes of its own new file.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use tokio::time::timeout;
use wingsuit_eyes::blackout::Blackout;
use wingsuit_hands::Driver;
use wingsuit_proto::secret;

use crate::{step, web};

mod folder;
pub(crate) mod invoice;
pub use invoice::InvoiceFolder;
mod new_text;
mod open_reply;
mod search;
mod subset;
pub use folder::HomeFolder;
pub(crate) use folder::request as folder_request;
#[cfg(target_os = "macos")]
pub use new_text::image_export;
pub use new_text::{PreparedText, TextFailure};
pub(crate) use open_reply::PendingOpen;
pub use search::SearchRoot;
use search::Selection;
pub use subset::{PreparedSubset, SavedSubset};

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

/// An explicit file reference can be recognized even before a matching
/// path or window is available. "Open Mail" alone still names an app.
pub(crate) fn explicit(text: &str) -> Option<FileRequest> {
    parse(text).filter(identified)
}

fn identified(req: &FileRequest) -> bool {
    req.kind.is_some()
        || req.ext.is_some()
        || req.folder.is_some()
        || req.app.as_deref().and_then(known_app).is_some()
}

pub(crate) fn follow_up(text: &str) -> Option<FileRequest> {
    let text = crate::text::unfilled(text);
    let (head, tail) = crate::drive::joined_clauses(&text)?;
    if tail.trim().is_empty() {
        return None;
    }
    explicit(head)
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

/// Folder listings and optional, separately reviewed text file creation.
#[async_trait]
pub trait Files: Send + Sync {
    /// The user's home folder.
    fn home(&self) -> PathBuf;
    /// What is directly in `dir`; empty when it cannot be listed.
    async fn list(&self, dir: &Path) -> Vec<Entry>;

    /// Direct, non-recursive listings for a file request that omits the folder.
    /// A provider must opt in. Naming a folder never adds it to this scope.
    fn search_roots(&self) -> Vec<SearchRoot> {
        Vec::new()
    }

    /// A single reply names one literal direct child. It does not amend
    /// the provider's configured roots or permit abbreviated folder names.
    async fn reply_folder(&self, name: &str) -> Option<SearchRoot> {
        let home = self.home();
        if !home.is_absolute() || home.file_name().is_none() || !new_text::folder_allowed(name) {
            return None;
        }
        let mut found = self.list(&home).await.into_iter().filter(|entry| {
            entry.path.parent() == Some(home.as_path()) && entry.name().eq_ignore_ascii_case(name)
        });
        let entry = found.next()?;
        (entry.dir && found.next().is_none()).then(|| SearchRoot::listed(entry.path))
    }

    /// Claim a verified on-screen folder without reading any entries.
    /// A listing-only provider cannot grant filesystem access.
    async fn invoice_folder(&self, _path: &Path) -> Option<InvoiceFolder> {
        None
    }

    /// Resolve a single ordinary home directory without reading its contents.
    async fn home_folder(&self, name: &str) -> Option<HomeFolder> {
        HomeFolder::listed(self, name).await
    }

    /// Bind a proposed destination without creating anything. Existing file providers
    /// are read-only by default.
    async fn prepare_text(&self, _folder: &str, _name: &str) -> Result<PreparedText, TextFailure> {
        Err(TextFailure::Invalid)
    }

    /// Pin a named source and a new sibling without granting a listing-only
    /// provider authority to create or copy files.
    async fn prepare_subset(
        &self,
        _parent: &str,
        _source: &str,
        _destination: &str,
    ) -> Result<PreparedSubset, TextFailure> {
        Err(TextFailure::Invalid)
    }

    /// Bind the original saved image and an unused, same-folder destination.
    #[cfg(target_os = "macos")]
    async fn prepare_image(
        &self,
        _path: &Path,
        _name: &str,
        _folder: Option<&str>,
    ) -> Result<image_export::PreparedImage, &'static str> {
        Err(image_export::CHANGED)
    }

    /// Inspect exactly one named image. Listing access does not authorize
    /// reading an image, so only a provider with file binding opts in.
    #[cfg(target_os = "macos")]
    async fn inspect_image(&self, _folder: &str, _name: &str) -> Option<image_export::Inspection> {
        None
    }
}

/// Where a named folder may be, under home ("" is home itself).
const PARENTS: [&str; 4] = ["", "Desktop", "Documents", "Downloads"];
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

fn matches_name(name: &str, req: &FileRequest) -> bool {
    // No extension: it may be a program.
    let Some((stem, ext)) = name.rsplit_once('.') else {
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

/// Before working on a file require the whole spoken stem, not a substring.
/// "Edit plan" cannot select "backup-plan" or a newer version by date.
pub(crate) fn exact_name(name: &str, req: &FileRequest) -> bool {
    !name.starts_with('.')
        && !name.contains(['/', '\\'])
        && !crate::sources::confidential(name)
        && name.rsplit_once('.').is_some_and(|(stem, ext)| {
            SAID_EXTENSIONS.contains(&ext.to_lowercase().as_str())
                && squash(stem) == squash(&req.name.join(""))
        })
        && matches_name(name, req)
}

enum LookupError {
    NoScope,
    Missing,
    Ambiguous,
}

/// Prefer a complete name (with the same case and separator normalization as
/// spoken filenames). Only use a shortened name if the entire search scope
/// contains exactly one match. A later exact match can supersede any number
/// of abbreviated matches, so directory iteration order is immaterial.
struct FolderMatches<T> {
    key: String,
    allow_short: bool,
    exact: Result<T, LookupError>,
    short: Result<T, LookupError>,
}

impl<T> FolderMatches<T> {
    fn new(requested: &str) -> Self {
        Self {
            key: squash(requested),
            allow_short: new_text::folder_allowed(requested),
            exact: Err(LookupError::Missing),
            short: Err(LookupError::Missing),
        }
    }

    fn consider(&mut self, name: &str, value: impl FnOnce() -> T) {
        let full = squash(name);
        let slot = if full == self.key {
            &mut self.exact
        } else if self.allow_short
            && matches!(self.exact, Err(LookupError::Missing))
            && folder_suffix(name, &full, &self.key)
        {
            &mut self.short
        } else {
            return;
        };
        *slot = if matches!(slot, Err(LookupError::Missing)) {
            Ok(value())
        } else {
            Err(LookupError::Ambiguous)
        };
    }

    fn unique(self) -> Result<T, LookupError> {
        match self.exact {
            Err(LookupError::Missing) => self.short,
            found => found,
        }
    }
}

/// A spoken suffix must begin at a word boundary, including the end of
/// an acronym in CamelCase. A singular word can describe a plural folder.
/// Never strip an arbitrary prefix from a word or abbreviate a private name.
fn folder_suffix(name: &str, full: &str, key: &str) -> bool {
    let matches_suffix =
        |s: &str| s == key || (!key.ends_with('s') && s.strip_suffix('s') == Some(key));
    if key.is_empty()
        || !(full.ends_with(key) || full.strip_suffix('s').is_some_and(|s| s.ends_with(key)))
        || !new_text::folder_allowed(name)
    {
        return false;
    }
    let mut found = matches_suffix(full);
    let mut prev: Option<char> = None;
    let mut words = String::with_capacity(name.len());
    let mut chars = name.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if prev.is_some_and(|last| {
            matches!(last, ' ' | '-' | '_')
                || ch.is_uppercase()
                    && (last.is_lowercase()
                        || last.is_numeric()
                        || last.is_uppercase()
                            && chars.peek().is_some_and(|(_, c)| c.is_lowercase()))
        }) {
            if !matches!(prev, Some(' ' | '-' | '_')) {
                words.push(' ');
            }
            found |= matches_suffix(&squash(&name[i..]));
        }
        words.push(ch);
        prev = Some(ch);
    }
    found && new_text::component(&words)
}

/// A named directory is resolved before looking for any file inside it.
/// Search only the conventional parents, never every folder under home.
async fn named_folder(files: &dyn Files, folder: &str) -> Result<PathBuf, LookupError> {
    let home = files.home();
    if let Some((_, dir)) = HOME_FOLDERS.iter().find(|(w, _)| *w == folder) {
        return Ok(home.join(dir));
    }
    let mut candidates = FolderMatches::new(folder);
    for parent in PARENTS {
        let dir = home.join(parent);
        for entry in files.list(&dir).await {
            if !entry.hidden() && entry.path.parent() == Some(dir.as_path()) {
                candidates.consider(entry.name(), || entry.clone());
            }
        }
    }
    let chosen = candidates.unique()?;
    chosen
        .dir
        .then_some(chosen.path)
        .ok_or(LookupError::Missing)
}

pub(crate) const NEED_FOLDER: &str = "Which folder is the file in? Repeat the request with “from my Work folder” or another folder directly under Home.";
pub(crate) const FILE_CHANGED: &str =
    "The file or folder changed. Check the folder and repeat the request.";

/// Return one unambiguous file. A named folder bounds the entire search.
pub async fn find(files: &dyn Files, req: &FileRequest) -> Option<PathBuf> {
    locate(files, req, req.ext.is_some())
        .await
        .ok()
        .map(|s| s.path)
}

/// A follow-up can change the file. Require the whole stem and a unique
/// match in the named folder or the provider's selected search scope.
pub async fn find_unique(files: &dyn Files, req: &FileRequest) -> Option<PathBuf> {
    follow_up_target(files, req).await.ok().map(|s| s.path)
}

pub(crate) async fn follow_up_target(
    files: &dyn Files,
    req: &FileRequest,
) -> Result<Selection, &'static str> {
    locate(files, req, true).await.map_err(|err| match err {
        LookupError::NoScope => NEED_FOLDER,
        LookupError::Missing | LookupError::Ambiguous => {
            "Which file should I use? Open one copy or give me the full filename and folder."
        }
    })
}

async fn locate(
    files: &dyn Files,
    req: &FileRequest,
    exact: bool,
) -> Result<Selection, LookupError> {
    let roots = match &req.folder {
        Some(folder) => vec![SearchRoot::listed(named_folder(files, folder).await?)],
        None => files.search_roots(),
    };
    if roots.is_empty() {
        return Err(LookupError::NoScope);
    }
    let mut selected = None;
    for root in roots {
        if let Some(found) = root.select(files, req, exact).await?
            && selected.replace(found).is_some()
        {
            return Err(LookupError::Ambiguous);
        }
    }
    selected.ok_or(LookupError::Missing)
}

/// How long one folder gets to be listed.
const LIST_TIMEOUT: Duration = Duration::from_secs(2);
/// The folders under home that macOS guards: the first read of one makes it ask the user's
/// leave. They are never listed, nor anything in them, so the rule never makes it ask.
const GUARDED: [&str; 3] = ["Desktop", "Documents", "Downloads"];

/// The real thing: the user's own folders.
pub struct MacFiles {
    home: PathBuf,
    search: Option<SearchRoot>,
}

impl std::fmt::Debug for MacFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacFiles").finish_non_exhaustive()
    }
}

impl MacFiles {
    pub fn at(home: PathBuf) -> Self {
        Self { home, search: None }
    }

    /// Opt into one existing folder directly in Home, pinned for this session.
    /// A missing or unsuitable folder leaves unqualified searches disabled.
    pub async fn with_search_folder(mut self, name: String) -> Self {
        self.search = SearchRoot::local(self.home.clone(), name).await;
        self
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

    fn search_roots(&self) -> Vec<SearchRoot> {
        self.search.iter().cloned().collect()
    }

    async fn reply_folder(&self, name: &str) -> Option<SearchRoot> {
        SearchRoot::local(self.home(), name.to_owned()).await
    }

    async fn home_folder(&self, name: &str) -> Option<HomeFolder> {
        HomeFolder::local(self.home(), name).await
    }

    async fn invoice_folder(&self, path: &Path) -> Option<InvoiceFolder> {
        InvoiceFolder::pin(self.home(), path.to_owned()).await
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

    async fn prepare_text(&self, folder: &str, name: &str) -> Result<PreparedText, TextFailure> {
        new_text::prepare(self.home(), folder, name).await
    }

    async fn prepare_subset(
        &self,
        parent: &str,
        source: &str,
        destination: &str,
    ) -> Result<PreparedSubset, TextFailure> {
        subset::prepare(self.home(), parent, source, destination).await
    }

    #[cfg(target_os = "macos")]
    async fn prepare_image(
        &self,
        path: &Path,
        name: &str,
        folder: Option<&str>,
    ) -> Result<image_export::PreparedImage, &'static str> {
        image_export::PreparedImage::prepare(
            self.home(),
            path.to_owned(),
            name.to_owned(),
            folder.map(str::to_owned),
        )
        .await
    }

    #[cfg(target_os = "macos")]
    async fn inspect_image(&self, folder: &str, name: &str) -> Option<image_export::Inspection> {
        image_export::Inspection::read(self.home(), folder.to_owned(), name.to_owned()).await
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

/// A recognized file request owns the turn, even when it cannot be resolved.
pub(crate) enum FilePlan {
    Open {
        selection: Selection,
        name: String,
        app: Option<String>,
        folder: Option<folder::Target>,
    },
    FolderQuestion(PendingOpen),
    Waiting(&'static str),
    Blocked(&'static str),
}

/// Only unrelated words can fall through to the desktop picker. Resolve the
/// file before looking up its viewer, so a miss needs no window information.
pub(crate) async fn plan(
    text: &str,
    files: &dyn Files,
    driver: &dyn Driver,
    blackout: &Blackout,
) -> Option<FilePlan> {
    if let Some(request) = folder_request(text) {
        return Some(request.plan(files, blackout).await);
    }
    let req = parse(text)?;
    // "open Slack" is the app rule's, whatever files are called that.
    if !identified(&req)
        && req.app.is_none()
        && step::names_an_app(&driver.list_apps().await.ok()?, &req.said)
    {
        return None;
    }
    let selection = match locate(files, &req, req.ext.is_some()).await {
        Ok(selected) => selected,
        Err(LookupError::Missing | LookupError::NoScope) if !identified(&req) => return None,
        Err(LookupError::NoScope) => {
            return Some(match PendingOpen::capture(text, req) {
                Some(request) => FilePlan::FolderQuestion(request),
                None => FilePlan::Waiting(NEED_FOLDER),
            });
        }
        Err(LookupError::Missing) => {
            return Some(FilePlan::Waiting(
                "I couldn't find that file. Check the filename and folder.",
            ));
        }
        Err(LookupError::Ambiguous) => {
            return Some(FilePlan::Waiting(
                "I found more than one match. Which filename and folder should I use?",
            ));
        }
    };
    plan_selected(&req, selection, driver, blackout).await
}

async fn plan_selected(
    req: &FileRequest,
    selection: Selection,
    driver: &dyn Driver,
    blackout: &Blackout,
) -> Option<FilePlan> {
    let app = match &req.app {
        None => None,
        Some(said) => {
            let app = if let Some(app) = known_app(said) {
                app.to_string()
            } else {
                // Never substitute a similar-sounding app for a file viewer.
                let installed = driver.list_apps().await.unwrap_or_default();
                let mut apps = installed
                    .into_iter()
                    .filter(|a| a.eq_ignore_ascii_case(said));
                let (Some(app), None) = (apps.next(), apps.next()) else {
                    return Some(FilePlan::Waiting(
                        "Which installed app should open the file?",
                    ));
                };
                app
            };
            let expected = bundle_id(&app);
            let blocked = || {
                Some(FilePlan::Blocked(
                    "I can't open that file in a private app.",
                ))
            };
            if expected.is_some_and(|id| !blackout.allows(id)) {
                return blocked();
            }
            let Ok(windows) = driver.list_windows().await else {
                return Some(FilePlan::Waiting(
                    "I couldn't verify the app for that file.",
                ));
            };
            for win in windows
                .iter()
                .filter(|w| w.app_name.eq_ignore_ascii_case(&app))
            {
                if !blackout.allows(&win.bundle_id) {
                    return blocked();
                }
                if expected.is_some_and(|id| !id.eq_ignore_ascii_case(&win.bundle_id)) {
                    return Some(FilePlan::Waiting(
                        "I couldn't verify the app for that file.",
                    ));
                }
            }
            Some(app)
        }
    };
    let name = selection.path.file_name()?.to_str()?.to_string();
    Some(FilePlan::Open {
        selection,
        name,
        app,
        folder: None,
    })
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

/// An absolute path cannot be mistaken for an option, even for a file named `-n`.
pub(crate) fn open_args(
    path: &Path,
    app: Option<&str>,
    mode: web::OpenMode,
) -> Option<Vec<String>> {
    let path = path.to_str().filter(|_| path.is_absolute())?;
    let mut args = mode.args(app)?;
    args.push(path.to_owned());
    Some(args)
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

        fn search_roots(&self) -> Vec<SearchRoot> {
            ["Desktop", "Documents", "Downloads", "WingsuitTests"]
                .into_iter()
                .map(|name| SearchRoot::listed(self.home().join(name)))
                .collect()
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
    async fn a_short_folder_name_needs_a_whole_word_suffix() {
        for (directory, spoken) in [
            ("NorthReports", "reports"),
            ("QAReports", "report"),
            ("North-Weekly-Reports", "weekly reports"),
            ("North Reports", "reports"),
            ("North_Reports", "reports"),
        ] {
            let file = format!("{directory}/list.txt");
            let t = tree(&[&format!("{directory}/"), &file]);
            let request = format!("open list.txt from the {spoken} folder");
            assert_eq!(found(&t, &request).await, Some(file), "{directory}");
            assert!(t.home_folder(spoken).await.is_some(), "{directory}");
        }
        for (directory, spoken) in [
            ("Interviews", "views"),
            ("NorthReportsOld", "reports"),
            ("SecretReports", "reports"),
            ("PinReports", "reports"),
            ("North Library", "library"),
            (".OldReports", "reports"),
        ] {
            let t = tree(&[&format!("{directory}/")]);
            assert!(
                matches!(named_folder(&t, spoken).await, Err(LookupError::Missing)),
                "{directory}"
            );
            assert!(t.home_folder(spoken).await.is_none(), "{directory}");
        }
    }

    #[tokio::test]
    async fn resolve_the_directory_before_looking_for_the_file() {
        let request = "open sums.txt from the ledger folder";
        let ambiguous = tree(&["WestLedger/", "WestLedger/sums.txt", "EastLedger/"]);
        assert!(matches!(
            named_folder(&ambiguous, "ledger").await,
            Err(LookupError::Ambiguous)
        ));
        assert!(ambiguous.home_folder("ledger").await.is_none());
        assert_eq!(found(&ambiguous, request).await, None);

        for exact in ["Ledger", "Documents/Ledger"] {
            let file = format!("{exact}/sums.txt");
            let t = tree(&[
                "WestLedger/",
                "WestLedger/sums.txt",
                "EastLedger/",
                &format!("{exact}/"),
                &file,
            ]);
            assert_eq!(found(&t, request).await, Some(file));
        }
        for exact in ["Ledger/", "Ledger@", "Ledger"] {
            let t = tree(&[exact, "WestLedger/", "WestLedger/sums.txt"]);
            assert_eq!(found(&t, request).await, None, "{exact}");
        }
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
    async fn edit_targets_require_one_exact_match_in_the_requested_folder() {
        let t = tree(&[
            "Downloads/swatch.png",
            "WingsuitTests/swatch.png",
            "WingsuitTests/old-logo.png",
        ]);
        for (said, file) in [
            ("open the swatch pic", None),
            ("open a logo pic", None),
            ("open swatch.png from the missing folder", None),
            (
                "open swatch.png from the tests folder",
                Some("WingsuitTests/swatch.png"),
            ),
        ] {
            let req = parse(said).unwrap();
            assert_eq!(
                find_unique(&t, &req).await,
                file.map(|name| Path::new(HOME).join(name)),
                "{said}"
            );
        }
    }

    #[tokio::test]
    async fn a_more_recent_match_cannot_decide_which_document_was_meant() {
        let t = tree(&[
            "Downloads/acme-invoice-2.pdf",
            "Documents/acme invoice.pdf",
            "Desktop/acme_invoice_old.pdf",
        ]);
        assert_eq!(found(&t, "pull up the acme invoice pdf").await, None);
        assert_eq!(
            found(&t, "open acme-invoice.pdf").await.as_deref(),
            Some("Documents/acme invoice.pdf")
        );
        assert_eq!(found(&t, "open invoice.pdf").await, None);
    }

    #[tokio::test]
    async fn a_broad_match_does_not_choose_between_similar_files() {
        let t = tree(&["Desktop/notes.txt"]);
        assert_eq!(found(&t, "open my resume").await, None);
        let five: Vec<String> = (0..5).map(|i| format!("Desktop/shot {i}.png")).collect();
        let mut five: Vec<&str> = five.iter().map(String::as_str).collect();
        assert_eq!(found(&tree(&five), "open the shot pic").await, None);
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
        ] {
            assert_eq!(found(&t, said).await.as_deref(), Some(file), "{said:?}");
        }
        assert_eq!(found(&t, "open the budget file").await, None);
    }

    #[tokio::test]
    async fn a_named_folder_is_the_only_place_searched() {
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
        ] {
            assert_eq!(found(&t, said).await.as_deref(), Some(file), "{said:?}");
        }
        for said in [
            "open the swatch pic on the desktop",
            "open the swatch pic from the nowhere folder",
        ] {
            assert_eq!(found(&t, said).await, None, "{said}");
        }
        // A folder nobody named is not searched.
        assert_eq!(found(&t, "open the logo pic").await, None);
    }

    #[tokio::test]
    async fn duplicate_named_folders_or_exact_basenames_need_clarification() {
        let t = tree(&[
            "Desktop/Acme/",
            "Downloads/Acme/",
            "Desktop/Acme/cover.pdf",
            "Downloads/budget.xlsx",
            "Documents/budget.xlsx",
        ]);
        assert_eq!(found(&t, "open cover.pdf from the Acme folder").await, None);
        assert_eq!(found(&t, "open budget.xlsx").await, None);
        assert_eq!(
            found(&t, "open budget.xlsx from Downloads")
                .await
                .as_deref(),
            Some("Downloads/budget.xlsx")
        );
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
    fn a_file_is_opened_only_with_a_validated_path_and_app() {
        use web::OpenMode::{Background, Visible};
        let path = Path::new("/h/Desktop/-a.png");
        assert_eq!(
            open_args(path, None, Background).unwrap(),
            ["-g", "/h/Desktop/-a.png"]
        );
        assert_eq!(
            open_args(path, Some("Preview"), Background).unwrap(),
            ["-g", "-a", "Preview", "/h/Desktop/-a.png"]
        );
        // A path that is not absolute could read as an option: never passed on.
        assert_eq!(open_args(Path::new("-n.png"), None, Background), None);
        assert_eq!(open_args(Path::new("-n.png"), None, Visible), None);
        assert_eq!(open_args(path, Some("-n"), Visible), None);
        assert_eq!(
            open_args(path, Some("Preview"), Visible).unwrap(),
            ["-a", "Preview", "/h/Desktop/-a.png"]
        );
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
