//! Facts about this Mac ("which macos am i on", "how much ram", "dark mode or light?"),
//! read locally and answered at once: no model, no window, no network, no prompt.
//!
//! [`MacFacts`] is the source; [`SystemFacts`] reads this Mac with commands that never prompt
//! (`sw_vers`, `sysctl`, `scutil --get ComputerName`, `defaults read -g`, `pmset -g batt`,
//! `df`), cached for a minute, the battery and the appearance for 5 s. Tests use a fake.
//!
//! The computer's name is the user's: it goes into an answer, or into the loop's `<this_mac>`
//! block when the goal asks about the name, and never into a trace or a log.

use async_trait::async_trait;

/// What is known about this Mac. Every field is optional: a fact that could not be read is
/// left out, never guessed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    /// "macOS".
    pub os_name: Option<String>,
    /// "26.5".
    pub os_version: Option<String>,
    pub computer_name: Option<String>,
    /// "Mac15,6 (Apple M3 Pro)".
    pub model: Option<String>,
    pub memory_bytes: Option<u64>,
    /// Free space on the home volume.
    pub free_bytes: Option<u64>,
    /// The appearance: true for dark mode.
    pub dark: Option<bool>,
    /// "Wednesday, December 16, 2026".
    pub date: Option<String>,
    /// "4:52 AM".
    pub time: Option<String>,
    /// "IST".
    pub zone: Option<String>,
    /// `None` when this Mac has no battery.
    pub battery: Option<Battery>,
    /// The person's default web browser, "Dia": where they are signed in to their sites.
    pub default_browser: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

/// Where facts come from.
#[async_trait]
pub trait MacFacts: Send + Sync {
    /// The facts now. Never prompts, never reaches the network.
    async fn read(&self) -> Facts;
}

/// The release name of a macOS major version.
fn release_name(version: &str) -> Option<&'static str> {
    Some(match version.split('.').next()? {
        "26" => "Tahoe",
        "15" => "Sequoia",
        "14" => "Sonoma",
        "13" => "Ventura",
        "12" => "Monterey",
        "11" => "Big Sur",
        _ => return None,
    })
}

impl Facts {
    /// "macOS Tahoe 26.5".
    fn os(&self) -> Option<String> {
        let version = self.os_version.as_deref()?;
        let name = self.os_name.as_deref().unwrap_or("macOS");
        Some(match release_name(version) {
            Some(release) => format!("{name} {release} {version}"),
            None => format!("{name} {version}"),
        })
    }

    fn memory_gb(&self) -> Option<u64> {
        self.memory_bytes.map(|b| b / (1 << 30))
    }

    fn free_gb(&self) -> Option<String> {
        let gb = self.free_bytes? as f64 / 1e9;
        Some(if gb >= 10.0 {
            format!("{gb:.0} GB")
        } else {
            format!("{gb:.1} GB")
        })
    }

    /// The facts as the task loop reads them for `goal`: a short `<this_mac>` block, one fact
    /// a line. The computer's name (often the user's own) is in it only when the goal asks
    /// about the name.
    pub fn block(&self, goal: &str) -> String {
        let mut lines = Vec::new();
        if let Some(os) = self.os() {
            lines.push(format!("System: {os}"));
        }
        if let Some(name) = &self.computer_name
            && asks_name(goal)
        {
            lines.push(format!("Computer name: {name}"));
        }
        if let Some(model) = &self.model {
            lines.push(format!("Model: {model}"));
        }
        if let Some(gb) = self.memory_gb() {
            lines.push(format!("Memory: {gb} GB"));
        }
        if let Some(free) = self.free_gb() {
            lines.push(format!("Free space: {free}"));
        }
        if let Some(dark) = self.dark {
            lines.push(format!(
                "Appearance: {}",
                if dark { "dark" } else { "light" }
            ));
        }
        if let (Some(date), Some(time)) = (&self.date, &self.time) {
            let zone = self
                .zone
                .as_deref()
                .map(|z| format!(" {z}"))
                .unwrap_or_default();
            lines.push(format!("Now: {date}, {time}{zone}"));
        }
        if let Some(b) = self.battery {
            lines.push(format!(
                "Battery: {}%{}",
                b.percent,
                if b.charging { ", charging" } else { "" }
            ));
        }
        if let Some(browser) = &self.default_browser {
            lines.push(format!(
                "Default browser: {browser} (the person's own: they are signed in to their sites there)"
            ));
        }
        if lines.is_empty() {
            return String::new();
        }
        format!("<this_mac>\n{}\n</this_mac>\n", lines.join("\n"))
    }
}

/// Whether `goal`'s words are about this Mac's name: "computer name", "what's this mac
/// called", "the name of this computer", "hostname".
fn asks_name(goal: &str) -> bool {
    let said = crate::text::words(goal).replace(['’', '‘'], "'");
    let w: Vec<&str> = said.split(' ').collect();
    let at = |i: usize| w.get(i).copied().unwrap_or("");
    let mac = |x: &str| {
        matches!(
            x.strip_suffix("'s").unwrap_or(x),
            "mac" | "macbook" | "computer" | "machine" | "laptop"
        )
    };
    let called = |x: &str| matches!(x, "name" | "called" | "named");
    (0..w.len()).any(|i| {
        at(i) == "hostname"
            || (at(i) == "host" && at(i + 1) == "name")
            // "computer name", "this mac called".
            || (mac(at(i)) && called(at(i + 1)))
            // "what this computer is called".
            || (mac(at(i)) && at(i + 1) == "is" && called(at(i + 2)))
            // "the name of this computer".
            || (at(i) == "name"
                && at(i + 1) == "of"
                && matches!(at(i + 2), "this" | "the" | "my")
                && mac(at(i + 3)))
    })
}

// ---------------------------------------------------------------- this Mac

/// How long the slow facts (all but the clock, the battery and the appearance) are kept.
const CACHE: std::time::Duration = std::time::Duration::from_secs(60);
/// How long the battery and the appearance are kept: "is it charging", asked right after
/// plugging in, is about now.
const LIVE: std::time::Duration = std::time::Duration::from_secs(5);
/// The longest one command may take.
const COMMAND: std::time::Duration = std::time::Duration::from_secs(2);

/// What one command answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub ok: bool,
    /// Standard output, trimmed.
    pub out: String,
    /// Standard error, trimmed.
    pub err: String,
}

/// Runs the commands the facts are read with. Tests script it.
#[async_trait]
pub trait Commands: Send + Sync {
    /// `None` when `cmd` could not be run or took too long.
    async fn run(&self, cmd: &str, args: &[&str]) -> Option<Reply>;
}

/// The commands on this Mac.
struct Shell;

#[async_trait]
impl Commands for Shell {
    async fn run(&self, cmd: &str, args: &[&str]) -> Option<Reply> {
        let out = tokio::time::timeout(
            COMMAND,
            tokio::process::Command::new(cmd)
                .args(args)
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        Some(Reply {
            ok: out.status.success(),
            out: String::from_utf8_lossy(&out.stdout).trim().to_string(),
            err: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        })
    }
}

/// Facts read at a time, and kept for a while.
type Kept = tokio::sync::Mutex<Option<(tokio::time::Instant, Facts)>>;

/// This Mac's facts, read with commands that never prompt. The clock is read every time; the
/// battery and the appearance are kept for 5 s, the rest for a minute.
pub struct SystemFacts {
    commands: std::sync::Arc<dyn Commands>,
    slow: Kept,
    live: Kept,
}

impl Default for SystemFacts {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemFacts {
    pub fn new() -> Self {
        Self::with_commands(std::sync::Arc::new(Shell))
    }

    /// [`SystemFacts`] that reads through `commands`.
    pub fn with_commands(commands: std::sync::Arc<dyn Commands>) -> Self {
        Self {
            commands,
            slow: Kept::default(),
            live: Kept::default(),
        }
    }

    /// One command's output. `None` when it failed, said nothing or took too long.
    async fn output(&self, cmd: &str, args: &[&str]) -> Option<String> {
        let reply = self.commands.run(cmd, args).await?;
        (reply.ok && !reply.out.is_empty()).then_some(reply.out)
    }

    async fn slow_facts(&self) -> Facts {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        let df_args = ["-k", home.as_str()];
        let handlers = format!(
            "{home}/Library/Preferences/com.apple.LaunchServices/com.apple.launchservices.secure.plist"
        );
        let plutil_args = [
            "-extract",
            "LSHandlers",
            "json",
            "-o",
            "-",
            handlers.as_str(),
        ];
        let (name, version, computer, hw, chip, mem, df, browser) = tokio::join!(
            self.output("/usr/bin/sw_vers", &["-productName"]),
            self.output("/usr/bin/sw_vers", &["-productVersion"]),
            self.output("/usr/sbin/scutil", &["--get", "ComputerName"]),
            self.output("/usr/sbin/sysctl", &["-n", "hw.model"]),
            self.output("/usr/sbin/sysctl", &["-n", "machdep.cpu.brand_string"]),
            self.output("/usr/sbin/sysctl", &["-n", "hw.memsize"]),
            self.output("/bin/df", &df_args),
            self.output("/usr/bin/plutil", &plutil_args),
        );
        let model = match (hw, chip) {
            (Some(hw), Some(chip)) => Some(format!("{hw} ({chip})")),
            (hw, chip) => hw.or(chip),
        };
        Facts {
            os_name: name,
            os_version: version,
            computer_name: computer,
            model,
            memory_bytes: mem.and_then(|m| m.parse().ok()),
            free_bytes: df.as_deref().and_then(parse_df),
            default_browser: browser
                .as_deref()
                .and_then(crate::web::default_from_handlers)
                .map(|b| b.name().to_string()),
            ..Facts::default()
        }
    }

    /// The facts that change under the user's hand: only `dark` and `battery` are set.
    async fn live_facts(&self) -> Facts {
        let (style, batt) = tokio::join!(
            self.commands
                .run("/usr/bin/defaults", &["read", "-g", "AppleInterfaceStyle"]),
            self.output("/usr/bin/pmset", &["-g", "batt"]),
        );
        Facts {
            dark: appearance(style),
            battery: batt.as_deref().and_then(parse_battery),
            ..Facts::default()
        }
    }
}

/// `defaults read -g AppleInterfaceStyle`: "Dark" in dark mode, and no such key in light mode.
/// Anything else (a timeout, another failure) says nothing.
fn appearance(reply: Option<Reply>) -> Option<bool> {
    let reply = reply?;
    if reply.ok {
        return reply.out.eq_ignore_ascii_case("dark").then_some(true);
    }
    reply.err.contains("does not exist").then_some(false)
}

/// `pmset -g batt`: "… -InternalBattery-0 (id=…)\t85%; charging; …". `None` with no battery.
pub fn parse_battery(text: &str) -> Option<Battery> {
    let line = text.lines().find(|l| l.contains("InternalBattery"))?;
    let pct = line.split('\t').nth(1).unwrap_or(line);
    let percent = pct
        .split('%')
        .next()?
        .trim()
        .rsplit(' ')
        .next()?
        .parse()
        .ok()?;
    let state = pct.split(';').nth(1).map(str::trim).unwrap_or("");
    // "charged" is plugged in and full: not charging.
    let charging = state == "charging" || state == "finishing charge";
    Some(Battery { percent, charging })
}

/// `df -k <dir>`: the second line's fourth column, in KiB, as bytes.
pub fn parse_df(text: &str) -> Option<u64> {
    let line = text.lines().nth(1)?;
    let kib: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(kib * 1024)
}

/// `kept`, read again with `read` once older than `ttl`.
async fn fresh(kept: &Kept, ttl: std::time::Duration, read: impl Future<Output = Facts>) -> Facts {
    let mut kept = kept.lock().await;
    match kept.as_ref() {
        Some((at, f)) if at.elapsed() < ttl => f.clone(),
        _ => {
            let f = read.await;
            *kept = Some((tokio::time::Instant::now(), f.clone()));
            f
        }
    }
}

#[async_trait]
impl MacFacts for SystemFacts {
    async fn read(&self) -> Facts {
        let mut facts = fresh(&self.slow, CACHE, self.slow_facts()).await;
        let live = fresh(&self.live, LIVE, self.live_facts()).await;
        facts.dark = live.dark;
        facts.battery = live.battery;
        if let Some(now) = self
            .output("/bin/date", &["+%A, %B %-d, %Y|%-I:%M %p|%Z"])
            .await
        {
            let mut parts = now.split('|').map(str::to_string);
            facts.date = parts.next();
            facts.time = parts.next();
            facts.zone = parts.next();
        }
        facts
    }
}

// ---------------------------------------------------------------- questions

/// Which fact a question asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Os,
    Name,
    Model,
    Memory,
    Space,
    Appearance,
    Time,
    Date,
    Battery,
}

/// The words a question about this Mac may be made of, whatever it asks for: how it asks,
/// its lead-ins and fillers, and the words for this Mac. Any other word names something else.
const PLAIN: &[&str] = &[
    // Asking.
    "what",
    "what's",
    "whats",
    "which",
    "how",
    "how's",
    "hows",
    "is",
    "am",
    "are",
    "do",
    "does",
    "tell", // Lead-ins and fillers.
    "hey",
    "wingsuit",
    "yo",
    "ok",
    "okay",
    "so",
    "um",
    "umm",
    "uh",
    "uhh",
    "please",
    "pls",
    "thanks",
    "thx",
    "can",
    "could",
    "would",
    "will",
    "you",
    "u",
    "me",
    "for",
    "quick",
    "real",
    "right",
    "now",
    "rn",
    "asap",
    "just",
    "even",
    "anyway",
    "actually",
    "currently",
    "exactly",
    "again", // This Mac, and the small words around it.
    "mac",
    "mac's",
    "macbook",
    "computer",
    "computer's",
    "machine",
    "laptop",
    "laptop's",
    "thing",
    "this",
    "it",
    "the",
    "a",
    "my",
    "i",
    "on",
    "here",
    "in",
    "at",
    "of",
    "have",
    "has",
    "got",
    "running",
    "using",
];
/// The longest question answered here, in words.
const MAX_WORDS: usize = 14;

impl Ask {
    /// The words for this fact, allowed beside [`PLAIN`].
    fn words(self) -> &'static [&'static str] {
        match self {
            Ask::Os => &[
                "macos",
                "osx",
                "os",
                "x",
                "version",
                "system",
                "software",
                "operating",
            ],
            Ask::Name => &["called", "name"],
            Ask::Model => &["model"],
            Ask::Memory => &["ram", "memory", "much", "total", "installed"],
            Ask::Space => &[
                "space",
                "storage",
                "disk",
                "much",
                "left",
                "free",
                "available",
            ],
            Ask::Appearance => &[
                "dark",
                "light",
                "mode",
                "or",
                "appearance",
                "theme",
                "enabled",
            ],
            Ask::Time => &["time", "zone", "today"],
            Ask::Date => &["date", "day", "today", "today's", "todays"],
            Ask::Battery => &[
                "battery",
                "charging",
                "charged",
                "level",
                "percent",
                "percentage",
                "life",
                "much",
                "left",
            ],
        }
    }
}

/// The fact `text` asks for, when the whole of it is a question about this Mac: a word that
/// names something else (an app, another device, a place, a person, a thing on screen) or
/// makes it a command leaves it to the usual path.
pub fn ask(text: &str) -> Option<Ask> {
    let said = crate::text::words(text).replace(['’', '‘'], "'");
    let w: Vec<&str> = said.split(' ').filter(|w| !w.is_empty()).collect();
    if w.is_empty() || w.len() > MAX_WORDS {
        return None;
    }
    let asked = topic(&w, &said, text)?;
    if !w
        .iter()
        .all(|x| PLAIN.contains(x) || asked.words().contains(x))
    {
        return None;
    }
    // "the date on this" points at a thing on screen.
    let points = ["on this", "of this", "on it"]
        .iter()
        .any(|p| said.ends_with(p));
    if points && matches!(asked, Ask::Time | Ask::Date) {
        return None;
    }
    Some(asked)
}

/// The fact the words are about, by their key words.
fn topic(w: &[&str], said: &str, text: &str) -> Option<Ask> {
    let has = |x: &str| w.contains(&x);
    let any = |xs: &[&str]| xs.iter().any(|x| w.contains(x));
    let phrase = |p: &str| format!(" {said} ").contains(&format!(" {p} "));
    let asks = any(&[
        "what", "what's", "whats", "which", "how", "how's", "hows", "is", "am", "are", "do",
        "does", "tell", "rn",
    ]) || text.trim_end().ends_with('?');
    if !asks {
        return None;
    }
    let this_mac = any(&[
        "mac", "computer", "machine", "laptop", "thing", "this", "my", "i",
    ]);
    if phrase("dark mode") || phrase("light mode") || has("appearance") || phrase("dark or light") {
        return Some(Ask::Appearance);
    }
    if any(&["macos", "osx"]) || phrase("os x") || (has("os") && any(&["which", "what"])) {
        return Some(Ask::Os);
    }
    if has("version") && any(&["mac", "macos", "os", "system", "software"]) {
        return Some(Ask::Os);
    }
    if has("battery") {
        return Some(Ask::Battery);
    }
    if any(&["ram"]) || (has("memory") && (has("much") || this_mac)) {
        return Some(Ask::Memory);
    }
    if any(&["space", "storage", "disk"]) && any(&["left", "free", "much", "have", "got"]) {
        return Some(Ask::Space);
    }
    let mac = any(&[
        "mac",
        "mac's",
        "macbook",
        "computer",
        "computer's",
        "machine",
        "laptop",
        "laptop's",
    ]);
    if (has("called") || has("name")) && mac {
        return Some(Ask::Name);
    }
    if has("model") && (this_mac || mac) || phrase("which mac") || phrase("what mac") {
        return Some(Ask::Model);
    }
    if phrase("what time") || phrase("the time") || phrase("time is it") || phrase("time zone") {
        return Some(Ask::Time);
    }
    if has("date") || phrase("what day") || phrase("which day") || phrase("day is it") {
        return Some(Ask::Date);
    }
    None
}

/// The answer to `asked` from `facts`, in plain words. `None` when the fact is unknown.
pub fn answer(asked: Ask, facts: &Facts) -> Option<String> {
    Some(match asked {
        Ask::Os => format!("You're on {}.", facts.os()?),
        Ask::Name => format!("This Mac is called {}.", facts.computer_name.as_deref()?),
        Ask::Model => format!("This Mac is a {}.", facts.model.as_deref()?),
        Ask::Memory => format!("This Mac has {} GB of memory.", facts.memory_gb()?),
        Ask::Space => format!("You have {} free.", facts.free_gb()?),
        Ask::Appearance => {
            format!(
                "It's in {} mode.",
                if facts.dark? { "dark" } else { "light" }
            )
        }
        Ask::Time => {
            let zone = facts
                .zone
                .as_deref()
                .map(|z| format!(" {z}"))
                .unwrap_or_default();
            format!("It's {}{zone}.", facts.time.as_deref()?)
        }
        Ask::Date => format!("It's {}.", facts.date.as_deref()?),
        Ask::Battery => match facts.battery {
            Some(b) if b.charging => format!("The battery is at {}% and charging.", b.percent),
            Some(b) => format!("The battery is at {}%.", b.percent),
            None => "This Mac has no battery.".to_string(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn fake() -> Facts {
        Facts {
            os_name: Some("macOS".into()),
            os_version: Some("26.5".into()),
            computer_name: Some("Test Mac".into()),
            model: Some("Mac15,6 (Apple M3 Pro)".into()),
            memory_bytes: Some(16 * (1 << 30)),
            free_bytes: Some(212_400_000_000),
            dark: Some(true),
            date: Some("Wednesday, December 16, 2026".into()),
            time: Some("4:52 AM".into()),
            zone: Some("IST".into()),
            battery: Some(Battery {
                percent: 85,
                charging: true,
            }),
            default_browser: None,
        }
    }

    /// Pinned: the teammate suite's wordings and close variants.
    #[test]
    fn questions_about_this_mac_are_answered_from_its_facts() {
        let facts = fake();
        let table = [
            ("which macos am i even on", "You're on macOS Tahoe 26.5."),
            (
                "what version of macos is this",
                "You're on macOS Tahoe 26.5.",
            ),
            ("what os am I running?", "You're on macOS Tahoe 26.5."),
            (
                "what is this computer called?",
                "This Mac is called Test Mac.",
            ),
            ("what's this mac called", "This Mac is called Test Mac."),
            (
                "what's the name of this computer",
                "This Mac is called Test Mac.",
            ),
            (
                "how much ram has this thing got anyway",
                "This Mac has 16 GB of memory.",
            ),
            ("how much ram", "This Mac has 16 GB of memory."),
            (
                "how much memory does this mac have",
                "This Mac has 16 GB of memory.",
            ),
            (
                "is this thing in light mode or dark mode rn",
                "It's in dark mode.",
            ),
            ("am i in dark mode?", "It's in dark mode."),
            ("what time is it", "It's 4:52 AM IST."),
            ("what's the time", "It's 4:52 AM IST."),
            ("what's the date", "It's Wednesday, December 16, 2026."),
            ("what day is it today", "It's Wednesday, December 16, 2026."),
            ("how much space is left", "You have 212 GB free."),
            ("how much disk space do i have", "You have 212 GB free."),
            (
                "what's my battery at",
                "The battery is at 85% and charging.",
            ),
            ("how's the battery", "The battery is at 85% and charging."),
            ("what mac is this", "This Mac is a Mac15,6 (Apple M3 Pro)."),
            ("how much ram do i have", "This Mac has 16 GB of memory."),
            ("what's my computer called", "This Mac is called Test Mac."),
            ("how's my battery", "The battery is at 85% and charging."),
        ];
        for (said, want) in table {
            let asked = ask(said).unwrap_or_else(|| panic!("no fact for {said:?}"));
            assert_eq!(answer(asked, &facts).as_deref(), Some(want), "{said}");
        }
    }

    /// Commands and other questions go on as before.
    #[test]
    fn commands_and_other_questions_are_not_facts() {
        for said in [
            "switch to dark mode",
            "turn on dark mode",
            "open system settings",
            "make a doc with today's date",
            "type the time",
            "what's the total on the acme invoice",
            "free up some space",
            "set a timer for 5 minutes",
            "what did we say the venue costs again? it's in the offsite doc i left up",
            "save it as version.txt",
            "",
            // A question about something else: an object, a place, a person or an app.
            "what time is my meeting with Dana",
            "what's the time in Tokyo",
            "how much memory is Chrome using",
            "what's the date on this invoice",
            "how's the battery on my AirPods",
            "what time does the store close",
            "is spotify in dark mode",
            "is my phone in light mode",
            "what's the time difference",
            "what's the date of the offsite",
            "how much space is left in my dropbox",
            "what's the battery on the iphone at",
            "which version of the software is Figma on",
            "what's the model number on this receipt",
            "what's my name",
            "do i have a date with Sam",
            "what's the date on this",
        ] {
            assert_eq!(ask(said), None, "{said}");
        }
    }

    /// Fillers and close wordings around a question about this Mac keep it one.
    #[test]
    fn fillers_around_a_fact_question_keep_it_one() {
        let table = [
            ("hey, what time is it right now?", Ask::Time),
            ("can you tell me what time it is", Ask::Time),
            ("so what's today's date", Ask::Date),
            ("what time zone am i in", Ask::Time),
            ("um how much free space do i have on my mac", Ask::Space),
            ("how much battery do i have left", Ask::Battery),
            ("is dark mode on?", Ask::Appearance),
            ("what appearance am i using", Ask::Appearance),
            ("what's the name of my computer", Ask::Name),
            ("what model is this macbook", Ask::Model),
            ("how much memory is in this thing", Ask::Memory),
            ("which version of macos am i running", Ask::Os),
        ];
        for (said, want) in table {
            assert_eq!(ask(said), Some(want), "{said}");
        }
    }

    #[test]
    fn a_fact_not_known_is_never_guessed() {
        let none = Facts::default();
        assert_eq!(answer(Ask::Os, &none), None);
        assert_eq!(answer(Ask::Appearance, &none), None);
        assert_eq!(
            answer(Ask::Battery, &none).as_deref(),
            Some("This Mac has no battery.")
        );
        let light = Facts {
            dark: Some(false),
            ..Facts::default()
        };
        assert_eq!(
            answer(Ask::Appearance, &light).as_deref(),
            Some("It's in light mode.")
        );
        assert_eq!(none.block(""), "");
    }

    /// Reads this Mac for real (commands that never prompt). The computer name is only checked
    /// for, never printed.
    #[tokio::test]
    #[ignore = "reads this Mac: run by hand"]
    async fn system_facts_read_this_mac() {
        let facts = SystemFacts::new();
        let started = std::time::Instant::now();
        let f = facts.read().await;
        let cold = started.elapsed();
        let started = std::time::Instant::now();
        let again = facts.read().await;
        let warm = started.elapsed();
        println!(
            "os {:?} {:?}, model {:?}, memory {:?}, free {:?}, dark {:?}, now {:?} {:?} {:?}, battery {:?}, name read: {}; cold {cold:?}, warm {warm:?}",
            f.os_name,
            f.os_version,
            f.model,
            f.memory_bytes,
            f.free_bytes,
            f.dark,
            f.date,
            f.time,
            f.zone,
            f.battery,
            f.computer_name.is_some()
        );
        assert!(f.os_version.is_some() && f.memory_bytes.is_some() && f.dark.is_some());
        assert!(f.computer_name.is_some() && f.free_bytes.is_some() && f.time.is_some());
        assert_eq!(again.os_version, f.os_version);
    }

    /// This Mac's commands, scripted.
    #[derive(Default)]
    struct Scripted {
        style: std::sync::Mutex<Option<Reply>>,
        battery: std::sync::Mutex<String>,
        computer: std::sync::Mutex<String>,
    }

    fn said(out: &str) -> Option<Reply> {
        Some(Reply {
            ok: true,
            out: out.into(),
            err: String::new(),
        })
    }

    fn failed(err: &str) -> Option<Reply> {
        Some(Reply {
            ok: false,
            out: String::new(),
            err: err.into(),
        })
    }

    #[async_trait]
    impl Commands for Scripted {
        async fn run(&self, cmd: &str, args: &[&str]) -> Option<Reply> {
            match cmd {
                "/usr/bin/defaults" => self.style.lock().unwrap().clone(),
                "/usr/bin/pmset" => said(&self.battery.lock().unwrap()),
                "/usr/sbin/scutil" => said(&self.computer.lock().unwrap()),
                "/usr/bin/plutil" => said(
                    r#"[{"LSHandlerURLScheme":"https","LSHandlerRoleAll":"company.thebrowser.dia"}]"#,
                ),
                "/usr/bin/sw_vers" if args == ["-productVersion"] => said("26.5"),
                _ => None,
            }
        }
    }

    const NO_KEY: &str = "2026-12-16 04:52:00.000 defaults[1:2] \nThe domain/default pair of \
                          (kCFPreferencesAnyApplication, AppleInterfaceStyle) does not exist";

    /// Light mode is only the missing key: a command that timed out, or failed any other way,
    /// says nothing about the appearance.
    #[tokio::test]
    async fn the_appearance_is_never_guessed() {
        for (reply, dark) in [
            (said("Dark"), Some(true)),
            (failed(NO_KEY), Some(false)),
            (None, None),
            (failed("Could not connect to the preferences daemon"), None),
            (said("Purple"), None),
        ] {
            let commands = std::sync::Arc::new(Scripted::default());
            *commands.style.lock().unwrap() = reply.clone();
            let f = SystemFacts::with_commands(commands).read().await;
            assert_eq!(f.dark, dark, "{reply:?}");
            assert_eq!(answer(Ask::Appearance, &f).is_some(), dark.is_some());
        }
    }

    /// The battery and the appearance change under the user's hand: kept for 5 s. The rest is
    /// kept for a minute.
    #[tokio::test(start_paused = true)]
    async fn the_battery_and_appearance_are_read_again_after_five_seconds() {
        use std::time::Duration;
        let commands = std::sync::Arc::new(Scripted::default());
        let batt = |state: &str| format!(" -InternalBattery-0 (id=1)\t50%; {state}; x");
        *commands.style.lock().unwrap() = failed(NO_KEY);
        *commands.battery.lock().unwrap() = batt("discharging");
        *commands.computer.lock().unwrap() = "Test Mac".into();
        let facts = SystemFacts::with_commands(commands.clone());
        let charging = |f: &Facts| f.battery.map(|b| b.charging);
        let first = facts.read().await;
        assert_eq!((charging(&first), first.dark), (Some(false), Some(false)));
        // Plugged in, dark mode on, the Mac renamed.
        *commands.style.lock().unwrap() = said("Dark");
        *commands.battery.lock().unwrap() = batt("charging");
        *commands.computer.lock().unwrap() = "Other Mac".into();
        tokio::time::advance(Duration::from_secs(4)).await;
        let soon = facts.read().await;
        assert_eq!((charging(&soon), soon.dark), (Some(false), Some(false)));
        tokio::time::advance(Duration::from_secs(2)).await;
        let later = facts.read().await;
        assert_eq!((charging(&later), later.dark), (Some(true), Some(true)));
        assert_eq!(later.computer_name.as_deref(), Some("Test Mac"));
        tokio::time::advance(Duration::from_secs(60)).await;
        let much_later = facts.read().await;
        assert_eq!(much_later.computer_name.as_deref(), Some("Other Mac"));
    }

    /// The loop's model reads the computer's name only when the goal is about the name.
    #[test]
    fn the_block_holds_the_computer_name_only_when_the_goal_asks() {
        let facts = fake();
        for goal in [
            "write the computer name in a doc",
            "put this computer's name at the top",
            "what's this mac called, then email it to Sam",
            "find out what my computer is called and note it",
            "what is the name of this computer? save it",
            "copy the hostname into the form",
            "what's the host name here",
        ] {
            let block = facts.block(goal);
            assert!(
                block.contains("Computer name: Test Mac\n"),
                "{goal}: {block}"
            );
        }
        for goal in [
            "which macos am i on",
            "rename the three notes by date",
            "name the file on my computer report.txt",
            "call Dana from this mac",
            "",
        ] {
            let block = facts.block(goal);
            assert!(!block.contains("Test Mac"), "{goal}: {block}");
            assert!(block.contains("Memory: 16 GB\n"), "{goal}: {block}");
        }
    }

    /// The person's own browser is where their sign-ins are: the loop's model reads its name.
    #[tokio::test]
    async fn the_default_browser_is_read_and_listed() {
        let commands = std::sync::Arc::new(Scripted::default());
        let f = SystemFacts::with_commands(commands).read().await;
        assert_eq!(f.default_browser.as_deref(), Some("Dia"));
        let block = f.block("apply to the job");
        assert!(block.contains("Default browser: Dia"), "{block}");
    }

    #[test]
    fn pmset_and_df_are_read() {
        let batt = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=4653155)\t85%; charging; 0:42 remaining present: true";
        assert_eq!(
            parse_battery(batt),
            Some(Battery {
                percent: 85,
                charging: true
            })
        );
        let on_battery = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t7%; discharging; 0:20 remaining present: true";
        assert_eq!(
            parse_battery(on_battery),
            Some(Battery {
                percent: 7,
                charging: false
            })
        );
        let full = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged; 0:00 remaining present: true";
        assert_eq!(
            parse_battery(full),
            Some(Battery {
                percent: 100,
                charging: false
            })
        );
        assert_eq!(parse_battery("Now drawing from 'AC Power'"), None);
        let df = "Filesystem 1024-blocks Used Available Capacity iused ifree %iused Mounted on\n/dev/disk3s5 971350180 700000000 207421875 78% 1 2 0% /System/Volumes/Data";
        assert_eq!(parse_df(df), Some(207_421_875 * 1024));
        assert_eq!(parse_df("nonsense"), None);
    }

    #[test]
    fn the_block_lists_each_fact_on_a_line() {
        let block = fake().block("what's this mac called");
        assert!(block.starts_with("<this_mac>\n"), "{block}");
        assert!(block.contains("System: macOS Tahoe 26.5\n"), "{block}");
        assert!(block.contains("Computer name: Test Mac\n"), "{block}");
        assert!(block.contains("Memory: 16 GB\n"), "{block}");
        assert!(block.contains("Appearance: dark\n"), "{block}");
        assert!(block.contains("Battery: 85%, charging\n"), "{block}");
        assert!(block.ends_with("</this_mac>\n"), "{block}");
    }
}
