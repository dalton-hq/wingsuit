//! Facts about this Mac ("which macos am i on", "how much ram", "dark mode or light?"),
//! read locally and answered at once: no model, no window, no network, no prompt.
//!
//! [`MacFacts`] is the source; [`SystemFacts`] reads this Mac with commands that never prompt
//! (`sw_vers`, `sysctl`, `scutil --get ComputerName`, `defaults read -g`, `pmset -g batt`,
//! `df`), cached for a minute. Tests use a fake.
//!
//! The computer's name is the user's: it goes into an answer or the loop's `<this_mac>` block,
//! never into a trace or a log.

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

    /// The facts as the task loop reads them: a short `<this_mac>` block, one fact a line.
    pub fn block(&self) -> String {
        let mut lines = Vec::new();
        if let Some(os) = self.os() {
            lines.push(format!("System: {os}"));
        }
        if let Some(name) = &self.computer_name {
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
        if lines.is_empty() {
            return String::new();
        }
        format!("<this_mac>\n{}\n</this_mac>\n", lines.join("\n"))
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

/// Words that make a request a command, not a question about this Mac.
const DOING: [&str; 26] = [
    "open", "type", "write", "save", "put", "stick", "set", "change", "switch", "turn", "make",
    "click", "press", "add", "send", "copy", "paste", "create", "delete", "remove", "enable",
    "disable", "close", "rename", "move", "free",
];
/// The longest question answered here, in words.
const MAX_WORDS: usize = 14;

/// The fact `text` asks for, when it is only a question about this Mac.
pub fn ask(text: &str) -> Option<Ask> {
    let said = crate::text::words(text).replace(['’', '‘'], "'");
    let w: Vec<&str> = said.split(' ').filter(|w| !w.is_empty()).collect();
    if w.is_empty() || w.len() > MAX_WORDS || w.iter().any(|x| DOING.contains(x)) {
        return None;
    }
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
    if (has("called") || has("name")) && any(&["mac", "computer", "machine", "laptop"]) {
        return Some(Ask::Name);
    }
    if has("model") && this_mac || phrase("which mac") || phrase("what mac") {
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
        ] {
            assert_eq!(ask(said), None, "{said}");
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
        assert_eq!(none.block(), "");
    }

    #[test]
    fn the_block_lists_each_fact_on_a_line() {
        let block = fake().block();
        assert!(block.starts_with("<this_mac>\n"), "{block}");
        assert!(block.contains("System: macOS Tahoe 26.5\n"), "{block}");
        assert!(block.contains("Computer name: Test Mac\n"), "{block}");
        assert!(block.contains("Memory: 16 GB\n"), "{block}");
        assert!(block.contains("Appearance: dark\n"), "{block}");
        assert!(block.contains("Battery: 85%, charging\n"), "{block}");
        assert!(block.ends_with("</this_mac>\n"), "{block}");
    }
}
