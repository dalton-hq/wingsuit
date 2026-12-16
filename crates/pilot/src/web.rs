//! Web requests by rule: "open example.com in safari", "look up octopus on wikipedia".
//!
//! Opening a web page needs no model and no look at a window. [`parse`] reads the words (pure);
//! [`Opener`] hands the address to the browser in the background.
//!
//! Local-only mode does not block this rule. An address or a Wikipedia lookup the user asks
//! for is their own browsing, in their own browser: Wingsuit itself sends nothing off this Mac.
//! Local only covers what Wingsuit sends; a page you ask it to open is your browser's request.

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use tokio::process::Command;
use tokio::time::timeout;
use wingsuit_proto::secret;

use crate::files;
use crate::spans::COMMAND_VERBS;

/// A browser the user can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Browser {
    Safari,
    Chrome,
    Firefox,
    Arc,
    Brave,
    Edge,
    Dia,
}

/// A request that only needs a page opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebRequest {
    /// The full `http(s)` address.
    pub url: String,
    /// The browser the words named; `None` is the user's default.
    pub browser: Option<Browser>,
}

/// The web request these words are, when they are nothing else: an address to open, or
/// something to look up on Wikipedia, with an optional browser. `None` for anything with more
/// to it (a follow-up, typing, a file name, an app) and for words that name a secret field.
/// It reads the words whatever the privacy mode: the page is the user's browsing, not
/// something Wingsuit sends (see the module).
pub fn parse(text: &str) -> Option<WebRequest> {
    if secret::names_secret(text) {
        return None;
    }
    let tokens: Vec<&str> = text.split_whitespace().map(bare).collect();
    let mut said = Said::new(tokens.into_iter().filter(|t| !t.is_empty()).collect());
    let browser = said.take_browser();
    // A browser or a tab: the words are about the web.
    let webby = browser.is_some() || text.to_lowercase().contains("new tab");
    let url = wikipedia(&said)
        .filter(|_| !asks_more_after_a_pause(text))
        .or_else(|| address(&said, webby))?;
    Some(WebRequest { url, browser })
}

/// A word without the quotes and punctuation around it.
fn bare(token: &str) -> &str {
    let t = token.trim_start_matches(['"', '\'', '(', '“', '‘']);
    let t = t.trim_end_matches(['.', ',', '!', '?', ';', ':', '"', '\'', '…', '”', '’']);
    // A closing bracket that opens inside the word belongs to it ("…/Set_(game)").
    if t.contains('(') {
        t
    } else {
        t.trim_end_matches(')')
    }
}

/// The words as said, and in lower case for matching.
struct Said<'a> {
    words: Vec<&'a str>,
    low: Vec<String>,
}

/// Words that lead a request and change nothing.
const LEAD_IN: [&[&str]; 19] = [
    &["hey"],
    &["ok"],
    &["okay"],
    &["so"],
    &["um"],
    &["uh"],
    &["alright"],
    &["yeah"],
    &["please"],
    &["just"],
    &["now"],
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
const TAIL: [&[&str]; 13] = [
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
    &["in", "a", "new", "tab"],
    &["in", "a", "new", "window"],
];
const BROWSER_NAMES: [(&[&str], Browser); 10] = [
    (&["dia"], Browser::Dia),
    (&["google", "chrome"], Browser::Chrome),
    (&["chrome"], Browser::Chrome),
    (&["safari"], Browser::Safari),
    (&["firefox"], Browser::Firefox),
    (&["arc"], Browser::Arc),
    (&["brave", "browser"], Browser::Brave),
    (&["brave"], Browser::Brave),
    (&["microsoft", "edge"], Browser::Edge),
    (&["edge"], Browser::Edge),
];

impl<'a> Said<'a> {
    fn new(words: Vec<&'a str>) -> Self {
        let low = words
            .iter()
            .map(|w| w.to_lowercase().replace('’', "'"))
            .collect();
        let mut said = Said { words, low };
        said.trim();
        said
    }

    fn len(&self) -> usize {
        self.words.len()
    }

    fn starts(&self, phrase: &[&str]) -> bool {
        self.len() >= phrase.len() && self.low.iter().zip(phrase).all(|(a, b)| a == b)
    }

    fn ends(&self, phrase: &[&str]) -> bool {
        self.len() >= phrase.len()
            && self.low[self.len() - phrase.len()..]
                .iter()
                .zip(phrase)
                .all(|(a, b)| a == b)
    }

    fn drop_front(&mut self, n: usize) {
        self.words.drain(..n);
        self.low.drain(..n);
    }

    fn drop_back(&mut self, n: usize) {
        self.words.truncate(self.len() - n);
        self.low.truncate(self.words.len());
    }

    /// Takes the first of `phrases` the words start with.
    fn eat(&mut self, phrases: &[&[&str]]) -> bool {
        match phrases.iter().find(|p| self.starts(p)) {
            Some(p) => {
                self.drop_front(p.len());
                true
            }
            None => false,
        }
    }

    /// Drops the lead-in and trailing words that change nothing.
    fn trim(&mut self) {
        while self.eat(&LEAD_IN) {}
        while let Some(p) = TAIL.iter().find(|p| self.ends(p)) {
            self.drop_back(p.len());
        }
    }

    /// The browser the words name ("… in safari", "in chrome, …", "open safari and …"), taken
    /// out of them.
    fn take_browser(&mut self) -> Option<Browser> {
        let found = self.browser_at_end().or_else(|| self.browser_at_start());
        self.trim();
        found
    }

    fn browser_at_end(&mut self) -> Option<Browser> {
        let noun = usize::from(self.ends(&["browser"]) && !self.ends(&["brave", "browser"]));
        for (name, browser) in BROWSER_NAMES {
            let after = name.len() + noun;
            if self.len() <= after {
                continue;
            }
            let at = self.len() - after;
            if !self.low[at..at + name.len()].iter().eq(name.iter()) {
                continue;
            }
            // "in the edge browser", never "living on the edge".
            let article = usize::from(
                noun == 1 && at > 0 && matches!(self.low[at - 1].as_str(), "the" | "my"),
            );
            let Some(prep) = at.checked_sub(article + 1) else {
                continue;
            };
            if matches!(self.low[prep].as_str(), "in" | "on" | "with" | "using") {
                let n = self.len() - prep;
                self.drop_back(n);
                return Some(browser);
            }
        }
        None
    }

    fn browser_at_start(&mut self) -> Option<Browser> {
        let lead = match self.low.first().map(String::as_str) {
            Some("in" | "on") => false,
            Some("open" | "launch") => true,
            _ => return None,
        };
        for (name, browser) in BROWSER_NAMES {
            let after = 1 + name.len();
            if self.len() <= after || !self.low[1..after].iter().eq(name.iter()) {
                continue;
            }
            // "open safari and go to …": only with the "and", else it is the app itself.
            if lead && !matches!(self.low[after].as_str(), "and" | "then") {
                return None;
            }
            self.drop_front(after);
            while self.eat(&[&["and"], &["then"]]) {}
            return Some(browser);
        }
        None
    }
}

impl Browser {
    /// What the user reads.
    pub fn name(self) -> &'static str {
        match self {
            Browser::Safari => "Safari",
            Browser::Chrome => "Chrome",
            Browser::Firefox => "Firefox",
            Browser::Arc => "Arc",
            Browser::Brave => "Brave",
            Browser::Edge => "Edge",
            Browser::Dia => "Dia",
        }
    }

    /// The application's name, for `open -a`.
    fn app(self) -> &'static str {
        match self {
            Browser::Chrome => "Google Chrome",
            Browser::Brave => "Brave Browser",
            Browser::Edge => "Microsoft Edge",
            _ => self.name(),
        }
    }

    fn from_bundle_id(id: &str) -> Option<Browser> {
        match id.to_ascii_lowercase().as_str() {
            "com.apple.safari" => Some(Browser::Safari),
            "com.google.chrome" => Some(Browser::Chrome),
            "org.mozilla.firefox" => Some(Browser::Firefox),
            "company.thebrowser.browser" => Some(Browser::Arc),
            "com.brave.browser" => Some(Browser::Brave),
            "com.microsoft.edgemac" => Some(Browser::Edge),
            "company.thebrowser.dia" => Some(Browser::Dia),
            _ => None,
        }
    }
}

impl WebRequest {
    /// The address's host, as the user would say it: no `www.`.
    pub fn host(&self) -> &str {
        let rest = self.url.split_once("://").map_or("", |(_, rest)| rest);
        let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        host.strip_prefix("www.").unwrap_or(host)
    }
}

// ---------------------------------------------------------------- opening

/// The rule's name in `decide.rule`.
pub const RULE: &str = "web";

/// Hands a page to a browser without bringing anything to the front.
#[async_trait]
pub trait Opener: Send + Sync {
    /// Opens `url` in `browser` (`None`: the default one), in the background.
    async fn open(&self, url: &str, browser: Option<Browser>) -> Result<(), String>;

    /// Opens the file at `path` in `app` (`None`: the file's own), in the background (`files`).
    async fn open_file(&self, _path: &Path, _app: Option<&str>) -> Result<(), String> {
        Err("this opener opens no files".into())
    }

    /// The user's default browser, when it is one of these.
    async fn default_browser(&self) -> Option<Browser> {
        None
    }
}

/// How long `open` (or the preference read) gets to return.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// The real thing: LaunchServices, through `/usr/bin/open -g`.
#[derive(Debug, Default)]
pub struct MacOpener;

#[async_trait]
impl Opener for MacOpener {
    async fn open(&self, url: &str, browser: Option<Browser>) -> Result<(), String> {
        run("/usr/bin/open", &open_args(url, browser))
            .await
            .map(drop)
    }

    async fn open_file(&self, path: &Path, app: Option<&str>) -> Result<(), String> {
        let args = files::open_args(path, app).ok_or("not a whole path")?;
        run("/usr/bin/open", &args).await.map(drop)
    }

    async fn default_browser(&self) -> Option<Browser> {
        let home = std::env::var("HOME").ok()?;
        let plist = format!(
            "{home}/Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist"
        );
        let args = ["-extract", "LSHandlers", "json", "-o", "-", &plist].map(String::from);
        let json = run("/usr/bin/plutil", &args).await.ok()?;
        default_from_handlers(&json)
    }
}

/// Runs one system tool with its arguments (no shell) and returns what it printed.
async fn run(tool: &str, args: &[String]) -> Result<String, String> {
    let child = Command::new(tool).args(args).kill_on_drop(true).output();
    let out = timeout(OPEN_TIMEOUT, child)
        .await
        .map_err(|_| "timed out".to_string())?
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// The arguments of `/usr/bin/open`: `-g` never brings the browser forward. No shell reads them.
fn open_args(url: &str, browser: Option<Browser>) -> Vec<String> {
    let app = browser.into_iter().flat_map(|b| ["-a", b.app()]);
    std::iter::once("-g")
        .chain(app)
        .chain(std::iter::once(url))
        .map(String::from)
        .collect()
}

/// The browser LaunchServices' handler list (as JSON) gives web pages to. With no entry for
/// `https` it is Safari; `None` for a browser not in [`Browser`], or a list that won't read.
fn default_from_handlers(json: &str) -> Option<Browser> {
    let handlers: Vec<serde_json::Value> = serde_json::from_str(json).ok()?;
    let https = handlers
        .iter()
        .find(|h| h["LSHandlerURLScheme"].as_str() == Some("https"));
    match https {
        Some(h) => Browser::from_bundle_id(h["LSHandlerRoleAll"].as_str()?),
        None => Some(Browser::Safari),
    }
}

// ---------------------------------------------------------------- wikipedia

const SEARCH: &str = "https://en.wikipedia.org/wiki/Special:Search?search=";
/// Verbs that ask to look something up or bring a page up.
const LOOK: [&[&str]; 13] = [
    &["look", "up"],
    &["search", "up"],
    &["search", "for"],
    &["search"],
    &["pull", "up"],
    &["bring", "up"],
    &["open", "up"],
    &["open"],
    &["show", "me"],
    &["go", "to"],
    &["find"],
    &["load"],
    &["check"],
];
/// What may stand between the verb and the topic: "the wikipedia page for …".
const PAGE_OF: [&str; 5] = ["page", "article", "entry", "info", "information"];
const OF: [&str; 3] = ["for", "on", "about"];
/// First words that make "… on wikipedia" (with no verb to look) something else: an action on
/// the page, or a question about it.
const NOT_A_TOPIC_LEAD: [&str; 53] = [
    "look",
    "find",
    "show",
    "pull",
    "bring",
    "check",
    "search",
    "click",
    "tap",
    "hit",
    "press",
    "type",
    "scroll",
    "select",
    "close",
    "copy",
    "paste",
    "read",
    "save",
    "write",
    "highlight",
    "summarize",
    "summarise",
    "tell",
    "what",
    "what's",
    "who",
    "how",
    "why",
    "when",
    "where",
    "is",
    "are",
    "does",
    "do",
    "can",
    "delete",
    "remove",
    "send",
    "post",
    "edit",
    "add",
    "drag",
    "download",
    "share",
    "print",
    "sign",
    "make",
    "create",
    "switch",
    "go",
    "undo",
    "stop",
];
/// Last words that name a thing on a page, not a topic.
const ON_THE_PAGE: [&str; 7] = ["link", "button", "tab", "box", "field", "menu", "section"];
/// Topics that need something seen or said before.
const POINTING: [&str; 9] = [
    "it",
    "that",
    "this",
    "them",
    "these",
    "those",
    "him",
    "her",
    "something",
];
/// The most words a topic has.
const TOPIC_WORDS: usize = 12;

/// Besides [`COMMAND_VERBS`], what may follow "and" when the request goes on: "… and tell me
/// how many legs it has".
const ASKS_MORE: [&str; 30] = [
    "tell",
    "summarize",
    "summarise",
    "read",
    "explain",
    "give",
    "let",
    "get",
    "grab",
    "see",
    "check",
    "figure",
    "report",
    "answer",
    "translate",
    "count",
    "compare",
    "say",
    "email",
    "message",
    "put",
    "jot",
    "highlight",
    "download",
    "bookmark",
    "what",
    "what's",
    "how",
    "why",
    "where",
];
/// Words between "and" and what it asks for.
const AND_FILLERS: [&str; 8] = [
    "also", "please", "just", "maybe", "can", "could", "would", "you",
];
/// Verbs that, straight after a pause, start a second request with no "and": "…, tell me".
const ASKS_AFTER_A_PAUSE: [&str; 6] = ["tell", "summarize", "summarise", "explain", "read", "copy"];

/// Whether a comma or the end of a sentence is followed by a request for more.
fn asks_more_after_a_pause(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.windows(2).any(|pair| {
        pair[0].ends_with([',', '.', ';', '!', '?'])
            && ASKS_AFTER_A_PAUSE.contains(&bare(pair[1]).to_lowercase().as_str())
    })
}

/// Whether the words after a topic's "and" ask for something more.
fn asks_more(after: &[String]) -> bool {
    after
        .iter()
        .find(|w| !AND_FILLERS.contains(&w.as_str()))
        .is_some_and(|w| COMMAND_VERBS.contains(&w.as_str()) || ASKS_MORE.contains(&w.as_str()))
}

/// The Wikipedia search address, when the words ask to look something up there.
fn wikipedia(said: &Said<'_>) -> Option<String> {
    let at = said.low.iter().position(|w| w == "wikipedia")?;
    if said.low.iter().filter(|w| *w == "wikipedia").count() > 1 {
        return None;
    }
    let n = said.len();
    let mut topic = Said {
        words: said.words.clone(),
        low: said.low.clone(),
    };
    let verb = topic.eat(&LOOK);
    // Where "wikipedia" now sits, after the verb.
    let at = at.checked_sub(n - topic.len())?;
    let bare_form =
        if at + 1 == topic.len() && at > 0 && matches!(topic.low[at - 1].as_str(), "on" | "in") {
            // "X on wikipedia"
            topic.drop_back(2);
            !verb
        } else {
            topic.eat(&[&["the"], &["a"], &["an"]]);
            if !topic.starts(&["wikipedia"]) {
                return None;
            }
            topic.drop_front(1);
            if topic
                .low
                .first()
                .is_some_and(|w| PAGE_OF.contains(&w.as_str()))
                && topic.low.get(1).is_some_and(|w| OF.contains(&w.as_str()))
            {
                topic.drop_front(2);
            } else if !topic.eat(&[&["for"]]) {
                // "wikipedia X"
                let first = topic.low.first()?;
                if matches!(
                    first.as_str(),
                    "is" | "are"
                        | "was"
                        | "says"
                        | "said"
                        | "has"
                        | "and"
                        | "page"
                        | "article"
                        | "tab"
                        | "window"
                        | "link"
                ) {
                    return None;
                }
            }
            false
        };
    if bare_form && NOT_A_TOPIC_LEAD.contains(&topic.low.first()?.as_str()) {
        return None;
    }
    // "look up the page for X on wikipedia"
    topic.eat(&[&["the"], &["a"], &["an"]]);
    if topic
        .low
        .first()
        .is_some_and(|w| PAGE_OF.contains(&w.as_str()))
        && topic.low.get(1).is_some_and(|w| OF.contains(&w.as_str()))
    {
        topic.drop_front(2);
    }
    topic.eat(&[&["about"]]);
    topic.eat(&[&["the"], &["a"], &["an"]]);
    let last = topic.low.last()?;
    let goes_on = topic
        .low
        .iter()
        .enumerate()
        .any(|(i, w)| w == "then" || (w == "and" && asks_more(&topic.low[i + 1..])));
    if topic.len() > TOPIC_WORDS
        || goes_on
        || ON_THE_PAGE.contains(&last.as_str())
        || (topic.len() == 1 && POINTING.contains(&last.as_str()))
    {
        return None;
    }
    Some(format!("{SEARCH}{}", encode(&topic.words.join(" "))))
}

/// Percent-encodes a query value; a space is `+`.
fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ---------------------------------------------------------------- addresses

/// Verbs that ask for an address.
const GO: [&[&str]; 16] = [
    &["go", "over", "to"],
    &["go", "to"],
    &["goto"],
    &["head", "over", "to"],
    &["head", "to"],
    &["navigate", "to"],
    &["browse", "to"],
    &["take", "me", "to"],
    &["pull", "up"],
    &["bring", "up"],
    &["load", "up"],
    &["open", "up"],
    &["open"],
    &["load"],
    &["visit"],
    &["show", "me"],
];
const SITE_WORDS: [&str; 6] = ["website", "site", "page", "webpage", "url", "homepage"];
/// Top-level domains read as a web address. Endings that are more often a file name (`md`,
/// `rs`, `py`, `zip`, `mov`, …) are left out.
const TLDS: [&str; 66] = [
    "com", "org", "net", "io", "ai", "app", "dev", "co", "edu", "gov", "mil", "info", "biz", "me",
    "tv", "xyz", "tech", "so", "gg", "sh", "ly", "uk", "us", "ca", "de", "fr", "es", "it", "nl",
    "se", "no", "fi", "dk", "ch", "at", "be", "pl", "pt", "ie", "il", "in", "jp", "cn", "kr", "au",
    "nz", "br", "mx", "ar", "ru", "za", "eu", "asia", "news", "blog", "shop", "store", "online",
    "site", "cloud", "page", "wiki", "design", "studio", "fyi", "to",
];
/// Endings that also name files ("wingsuit.app", "deploy.sh"): an address only with a scheme,
/// `www.` or a path.
const FILE_LIKE: [&str; 4] = ["app", "sh", "so", "pl"];
/// Endings that name files as often as sites ("logo.ai", "read.me"): an address with a scheme,
/// `www.` or a path, or when the words are about the web: a browser or a tab, "website", or
/// a verb that goes somewhere ([`GO_THERE`]).
const FILE_OR_SITE: [&str; 3] = ["ai", "info", "me"];
/// The verbs of [`GO`] that nobody says about a file.
const GO_THERE: [&[&str]; 9] = [
    &["go", "over", "to"],
    &["go", "to"],
    &["goto"],
    &["head", "over", "to"],
    &["head", "to"],
    &["navigate", "to"],
    &["browse", "to"],
    &["take", "me", "to"],
    &["visit"],
];

/// The address to open, when the words are one, alone or after a verb that asks for it.
/// `webby`: the words around it are already about the web.
fn address(said: &Said<'_>, webby: bool) -> Option<String> {
    let mut rest = Said {
        words: said.words.clone(),
        low: said.low.clone(),
    };
    let mut webby = webby || GO_THERE.iter().any(|p| rest.starts(p));
    rest.eat(&GO);
    rest.eat(&[&["the"]]);
    if rest
        .low
        .first()
        .is_some_and(|w| SITE_WORDS.contains(&w.as_str()))
    {
        rest.drop_front(1);
        rest.eat(&[&["at"]]);
        webby = true;
    }
    if rest.len() > 1
        && rest
            .low
            .last()
            .is_some_and(|w| SITE_WORDS.contains(&w.as_str()))
    {
        rest.drop_back(1);
        webby = true;
    }
    url_of(&spoken(&rest)?, webby)
}

/// One address: a single word, or one spelled out ("example dot com").
fn spoken(said: &Said<'_>) -> Option<String> {
    if said.len() == 1 {
        return Some(said.words[0].to_string());
    }
    let dotted = said.len() % 2 == 1 && said.low.iter().skip(1).step_by(2).all(|w| w == "dot");
    dotted.then(|| {
        said.words
            .iter()
            .step_by(2)
            .copied()
            .collect::<Vec<_>>()
            .join(".")
    })
}

fn url_of(word: &str, webby: bool) -> Option<String> {
    let lower = word.to_ascii_lowercase();
    let scheme = ["https://", "http://"]
        .into_iter()
        .find(|s| lower.starts_with(s));
    let rest = &word[scheme.map_or(0, str::len)..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    // A user or password in the address is a secret: not ours to pass on.
    if authority.contains('@') || (scheme.is_none() && tail.contains("://")) {
        return None;
    }
    let authority = authority.to_ascii_lowercase();
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, true),
        Some(_) => return None,
        None => (authority.as_str(), false),
    };
    let labels: Vec<&str> = host.split('.').collect();
    let well_formed = labels
        .iter()
        .all(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    if !well_formed {
        return None;
    }
    let numeric = labels.len() == 4 && labels.iter().all(|l| l.parse::<u8>().is_ok());
    let local = (host == "localhost" && (port || scheme.is_some())) || numeric;
    if !local {
        let tld = *labels.last()?;
        if labels.len() < 2 || (scheme.is_none() && !TLDS.contains(&tld)) {
            return None;
        }
        let file = FILE_LIKE.contains(&tld) || (!webby && FILE_OR_SITE.contains(&tld));
        if file && scheme.is_none() && labels[0] != "www" && tail.is_empty() {
            return None;
        }
    }
    let scheme = scheme.unwrap_or(if local { "http://" } else { "https://" });
    Some(format!("{scheme}{authority}{tail}"))
}

#[cfg(test)]
mod tests {
    use super::Browser::{Arc, Brave, Chrome, Dia, Edge, Firefox, Safari};
    use super::*;

    const WIKI: &str = "https://en.wikipedia.org/wiki/Special:Search?search=";

    #[test]
    fn web_requests_are_read() {
        let rows: &[(&str, &str, Option<Browser>)] = &[
            (
                "open example.com in safari",
                "https://example.com",
                Some(Safari),
            ),
            (
                "Open Example.com in Safari.",
                "https://example.com",
                Some(Safari),
            ),
            ("example.com", "https://example.com", None),
            (
                "https://news.ycombinator.com",
                "https://news.ycombinator.com",
                None,
            ),
            (
                "go to github.com/Foo/Bar",
                "https://github.com/Foo/Bar",
                None,
            ),
            (
                "open http://example.com/a?q=1&b=2#top",
                "http://example.com/a?q=1&b=2#top",
                None,
            ),
            ("pull up apple.com", "https://apple.com", None),
            ("load bbc.co.uk/news", "https://bbc.co.uk/news", None),
            (
                "visit www.rust-lang.org on firefox",
                "https://www.rust-lang.org",
                Some(Firefox),
            ),
            (
                "bring up claude.ai in chrome",
                "https://claude.ai",
                Some(Chrome),
            ),
            ("open x.com in google chrome", "https://x.com", Some(Chrome)),
            ("go to nytimes.com in arc", "https://nytimes.com", Some(Arc)),
            (
                "open nytimes.com in brave",
                "https://nytimes.com",
                Some(Brave),
            ),
            ("open nytimes.com in dia", "https://nytimes.com", Some(Dia)),
            (
                "open nytimes.com with microsoft edge",
                "https://nytimes.com",
                Some(Edge),
            ),
            (
                "can you open example dot com for me",
                "https://example.com",
                None,
            ),
            (
                "ok so go to the website example.com real quick",
                "https://example.com",
                None,
            ),
            (
                "open the github.com website in a new tab",
                "https://github.com",
                None,
            ),
            ("open localhost:3000", "http://localhost:3000", None),
            ("open wikipedia.org", "https://wikipedia.org", None),
            (
                "go to apple.com in the edge browser",
                "https://apple.com",
                Some(Edge),
            ),
            (
                "go to 127.0.0.1:8080/health",
                "http://127.0.0.1:8080/health",
                None,
            ),
            (
                "open safari and go to example.com",
                "https://example.com",
                Some(Safari),
            ),
            (
                "in chrome, open example.com",
                "https://example.com",
                Some(Chrome),
            ),
        ];
        for (said, url, browser) in rows {
            assert_eq!(
                parse(said),
                Some(WebRequest {
                    url: (*url).to_string(),
                    browser: *browser,
                }),
                "{said:?}"
            );
        }
    }

    #[test]
    fn wikipedia_requests_search_wikipedia() {
        let rows: &[(&str, &str, Option<Browser>)] = &[
            ("look up octopus on wikipedia", "octopus", None),
            ("look up octopus on wikipedia for me", "octopus", None),
            (
                "pull up the wikipedia page for the golden gate bridge",
                "golden+gate+bridge",
                None,
            ),
            (
                "open the wikipedia article on Ada Lovelace",
                "Ada+Lovelace",
                None,
            ),
            ("wikipedia octopus", "octopus", None),
            ("wikipedia living on the edge", "living+on+the+edge", None),
            ("octopus on wikipedia", "octopus", None),
            ("search wikipedia for tardigrades", "tardigrades", None),
            (
                "can you look up Zürich on wikipedia real quick",
                "Z%C3%BCrich",
                None,
            ),
            (
                "look up AT&T on wikipedia in safari",
                "AT%26T",
                Some(Safari),
            ),
            (
                "look up the page for romeo and juliet on wikipedia please",
                "romeo+and+juliet",
                None,
            ),
        ];
        for (said, query, browser) in rows {
            assert_eq!(
                parse(said),
                Some(WebRequest {
                    url: format!("{WIKI}{query}"),
                    browser: *browser,
                }),
                "{said:?}"
            );
        }
    }

    /// Review M4: ".ai", ".info" and ".me" name files too ("logo.ai"). Such a name is a page
    /// only when the words make clear it is one.
    #[test]
    fn an_ending_that_also_names_files_needs_a_sign_of_the_web() {
        for said in [
            "open logo.ai",
            "logo.ai",
            "open claude.ai",
            "claude.ai",
            "pull up logo.ai",
            "load logo.ai",
            "show me logo.ai",
            "open the logo.ai file",
            "open setup.info",
            "open read.me",
            "open about.me",
        ] {
            assert_eq!(parse(said), None, "{said:?}");
        }
        for (said, url, browser) in [
            ("go to claude.ai", "https://claude.ai", None),
            ("go to claude dot ai", "https://claude.ai", None),
            ("visit claude.ai", "https://claude.ai", None),
            ("take me to claude.ai", "https://claude.ai", None),
            ("open https://claude.ai", "https://claude.ai", None),
            ("open www.claude.ai", "https://www.claude.ai", None),
            ("open claude.ai/new", "https://claude.ai/new", None),
            (
                "open claude.ai in safari",
                "https://claude.ai",
                Some(Safari),
            ),
            (
                "open safari and open claude.ai",
                "https://claude.ai",
                Some(Safari),
            ),
            ("open the claude.ai website", "https://claude.ai", None),
            ("open claude.ai in a new tab", "https://claude.ai", None),
            ("go to nasa.info", "https://nasa.info", None),
            (
                "open nasa.info in chrome",
                "https://nasa.info",
                Some(Chrome),
            ),
            ("go to about.me", "https://about.me", None),
            ("open https://about.me", "https://about.me", None),
        ] {
            assert_eq!(
                parse(said),
                Some(WebRequest {
                    url: url.to_string(),
                    browser,
                }),
                "{said:?}"
            );
        }
    }

    /// Review M5: a lookup that goes on to ask for more is not only a page to open.
    #[test]
    fn a_lookup_with_a_follow_on_request_is_left_alone() {
        for said in [
            "look up wikipedia for octopus and tell me how many legs it has",
            "look up octopus on wikipedia and summarize it",
            "look up wikipedia for octopus and summarize it",
            "search wikipedia for octopus and summarise the intro",
            "wikipedia octopus and read me the first line",
            "look up wikipedia for octopus and explain how it swims",
            "look up wikipedia for octopus and copy the first paragraph",
            "look up wikipedia for octopus then tell me its size",
            "look up wikipedia for octopus and then read it out",
            "look up wikipedia for octopus and also tell me its size",
            "look up wikipedia for octopus and can you give me the gist",
            "look up wikipedia for octopus and see how long they live",
            "look up wikipedia for octopus and how many hearts does it have",
            "look up wikipedia for octopus, tell me how many legs it has",
            "look up wikipedia for octopus. Summarize it.",
        ] {
            assert_eq!(parse(said), None, "{said:?}");
        }
        for (said, query) in [
            ("look up wikipedia for war and peace", "war+and+peace"),
            (
                "look up wikipedia for pride and prejudice",
                "pride+and+prejudice",
            ),
            ("look up rock and roll on wikipedia", "rock+and+roll"),
            ("look up wikipedia for Paris, Texas", "Paris+Texas"),
        ] {
            assert_eq!(
                parse(said).map(|r| r.url),
                Some(format!("{WIKI}{query}")),
                "{said:?}"
            );
        }
    }

    #[test]
    fn the_host_is_what_the_user_said() {
        let host = |said| parse(said).map(|r| r.host().to_string());
        assert_eq!(host("open www.rust-lang.org"), Some("rust-lang.org".into()));
        assert_eq!(host("open github.com/a/b"), Some("github.com".into()));
        assert_eq!(host("open localhost:3000"), Some("localhost:3000".into()));
    }

    #[test]
    fn a_page_is_opened_in_the_background() {
        assert_eq!(
            open_args("https://example.com", None),
            ["-g", "https://example.com"]
        );
        assert_eq!(
            open_args("https://example.com", Some(Chrome)),
            ["-g", "-a", "Google Chrome", "https://example.com"]
        );
        assert_eq!(
            open_args("https://example.com", Some(Brave))[2],
            "Brave Browser"
        );
        assert_eq!(
            open_args("https://example.com", Some(Edge))[2],
            "Microsoft Edge"
        );
    }

    #[test]
    fn the_default_browser_is_read_from_the_handler_list() {
        let chrome = r#"[{"LSHandlerURLScheme":"mailto","LSHandlerRoleAll":"com.apple.mail"},
            {"LSHandlerURLScheme":"https","LSHandlerRoleAll":"com.google.chrome"}]"#;
        assert_eq!(default_from_handlers(chrome), Some(Chrome));
        let dia = r#"[{"LSHandlerURLScheme":"https","LSHandlerRoleAll":"company.thebrowser.dia"}]"#;
        assert_eq!(default_from_handlers(dia), Some(Dia));
        let none = r#"[{"LSHandlerContentType":"public.html","LSHandlerRoleAll":"x"}]"#;
        assert_eq!(default_from_handlers(none), Some(Safari));
        let other = r#"[{"LSHandlerURLScheme":"https","LSHandlerRoleAll":"com.example.other"}]"#;
        assert_eq!(default_from_handlers(other), None);
        assert_eq!(default_from_handlers("not json"), None);
    }

    #[test]
    fn everything_else_is_not_a_web_request() {
        let rows = [
            "open Safari",
            "open Notes",
            "open a new tab in safari",
            "go to wikipedia",
            "open wingsuit.app",
            "open notes.txt",
            "open report.pdf",
            "open the report.pdf file",
            "open deploy.sh",
            "open README.md",
            "open tests/notes.txt",
            "open ~/Downloads/page.html",
            "open index.html",
            "open file:///etc/hosts",
            "open javascript:alert(1)",
            "open https://bob:hunter2@example.com",
            "type example.com into the address bar",
            "write example.com",
            "email bob@example.com",
            "bob@example.com",
            "set my password to example.com",
            "open example.com and hit the learn more link",
            "open example.com and tell me what it says",
            "ok so on that example.com page, hit the learn more link thingy",
            "how do I open example.com",
            "don't open example.com",
            "close example.com",
            "send it",
            "open version 3.5",
            "look up when the golden gate bridge opened and drop the year into a new doc",
            "look up octopus",
            "look up octopus on wikipedia and copy the first paragraph",
            "pull up the wikipedia page for cats then email it to Dana",
            "look that up on wikipedia",
            "on that wikipedia page, click references",
            "open the link on wikipedia",
            "click the link on wikipedia",
            "scroll down on wikipedia",
            "what does it say on wikipedia",
            "wikipedia",
            "wikipedia is wrong about this",
            "",
        ];
        for said in rows {
            assert_eq!(parse(said), None, "{said:?}");
        }
    }
}
