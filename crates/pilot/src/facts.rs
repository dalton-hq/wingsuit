//! Facts about this Mac ("which macos am i on", "how much ram", "dark mode or light?"),
//! read locally and answered at once: no model, no window, no network, no prompt.
//!
//! [`MacFacts`] is the source; [`SystemFacts`] reads this Mac with commands that never prompt
//! (`sw_vers`, `sysctl`, `defaults read -g`, `pmset -g batt`, `df`), cached for a minute, the
//! battery and the appearance for 5 s. Tests use a fake.
//!
//! The computer's name is left out: it is most often the person's own name, and a model in the
//! cloud reads these.

use async_trait::async_trait;
use wingsuit_hands::web_apps::Browsers;

/// What is known about this Mac. Every field is optional: a fact that could not be read is
/// left out, never guessed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    /// "macOS".
    pub os_name: Option<String>,
    /// "26.5".
    pub os_version: Option<String>,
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
    /// The name of the app macOS opens web links in, "Dia": where the person is signed in to
    /// their sites.
    pub default_browser: Option<String>,
    /// The other browsers on this Mac, by name: the ones a request can name.
    pub other_browsers: Vec<String>,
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
        self.planner_block(false)
    }

    /// Let the small planner report Wingsuit's actual memory budget instead of guessing one.
    pub(crate) fn planner_block(&self, compact: bool) -> String {
        let mut lines = Vec::new();
        if let Some(os) = self.os() {
            lines.push(format!("System: {os}"));
        }
        if let Some(model) = &self.model {
            lines.push(format!("Model: {model}"));
        }
        if let Some(gb) = self.memory_gb() {
            let mut memory = format!("Memory: {gb} GB");
            if compact && let Some(bytes) = self.memory_bytes.filter(|b| *b > 0) {
                let (fits, too_big): (Vec<_>, Vec<_>) = ["2B", "4B", "9B"]
                    .into_iter()
                    .partition(|model| wingsuit_llm::ollama::model_fits(model, bytes));
                for (label, models) in [
                    ("Fits Wingsuit models:", fits),
                    ("Insufficient memory for", too_big),
                ] {
                    if !models.is_empty() {
                        let sizes = models.join(if models.len() == 2 { " and " } else { ", " });
                        memory.push_str(&format!(". {label} {sizes}"));
                    }
                }
                memory.push('.');
            }
            lines.push(memory);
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
                "Default browser: {browser} (for pages when the request names no browser; the person is signed in to their sites there)"
            ));
        }
        if !self.other_browsers.is_empty() {
            lines.push(format!(
                "Other browsers: {}",
                self.other_browsers.join(", ")
            ));
        }
        if lines.is_empty() {
            return String::new();
        }
        format!("<this_mac>\n{}\n</this_mac>\n", lines.join("\n"))
    }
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
    /// The browsers on this Mac, by name.
    browsers: std::sync::Arc<dyn Fn() -> Browsers + Send + Sync>,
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
            .with_browsers(wingsuit_hands::web_apps::browsers)
    }

    /// [`SystemFacts`] that reads through `commands`.
    pub fn with_commands(commands: std::sync::Arc<dyn Commands>) -> Self {
        Self {
            commands,
            browsers: std::sync::Arc::new(Browsers::default),
            slow: Kept::default(),
            live: Kept::default(),
        }
    }

    /// Use `read` to name the browsers on this Mac. Nothing unless a caller says so.
    pub fn with_browsers(mut self, read: impl Fn() -> Browsers + Send + Sync + 'static) -> Self {
        self.browsers = std::sync::Arc::new(read);
        self
    }

    /// One command's output. `None` when it failed, said nothing or took too long.
    async fn output(&self, cmd: &str, args: &[&str]) -> Option<String> {
        let reply = self.commands.run(cmd, args).await?;
        (reply.ok && !reply.out.is_empty()).then_some(reply.out)
    }

    async fn slow_facts(&self) -> Facts {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        let df_args = ["-k", home.as_str()];
        let read = self.browsers.clone();
        let browsers = tokio::task::spawn_blocking(move || read());
        let (name, version, hw, chip, mem, df, browsers) = tokio::join!(
            self.output("/usr/bin/sw_vers", &["-productName"]),
            self.output("/usr/bin/sw_vers", &["-productVersion"]),
            self.output("/usr/sbin/sysctl", &["-n", "hw.model"]),
            self.output("/usr/sbin/sysctl", &["-n", "machdep.cpu.brand_string"]),
            self.output("/usr/sbin/sysctl", &["-n", "hw.memsize"]),
            self.output("/bin/df", &df_args),
            browsers,
        );
        let browsers = browsers.unwrap_or_default();
        let model = match (hw, chip) {
            (Some(hw), Some(chip)) => Some(format!("{hw} ({chip})")),
            (hw, chip) => hw.or(chip),
        };
        Facts {
            os_name: name,
            os_version: version,
            model,
            memory_bytes: mem.and_then(|m| m.parse().ok()),
            free_bytes: df.as_deref().and_then(parse_df),
            default_browser: browsers.default,
            other_browsers: browsers.others,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_model_fit_uses_the_runtime_guard_only_with_known_memory() {
        let mut facts = fake();
        assert!(!facts.block().contains("Fits Wingsuit models"));
        assert!(
            facts
                .planner_block(true)
                .contains("Fits Wingsuit models: 2B and 4B. Insufficient memory for 9B.")
        );
        facts.memory_bytes = Some(32 << 30);
        let large = facts.planner_block(true);
        assert!(large.contains("Fits Wingsuit models: 2B, 4B, 9B."));
        assert!(!large.contains("Insufficient memory"));
        for unknown in [None, Some(0)] {
            facts.memory_bytes = unknown;
            assert_eq!(facts.block(), facts.planner_block(true));
        }
    }

    pub(crate) fn fake() -> Facts {
        Facts {
            os_name: Some("macOS".into()),
            os_version: Some("26.5".into()),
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
            other_browsers: Vec::new(),
        }
    }

    /// Reads this Mac for real (commands that never prompt).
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
            "os {:?} {:?}, model {:?}, memory {:?}, free {:?}, dark {:?}, now {:?} {:?} {:?}, battery {:?}; cold {cold:?}, warm {warm:?}",
            f.os_name,
            f.os_version,
            f.model,
            f.memory_bytes,
            f.free_bytes,
            f.dark,
            f.date,
            f.time,
            f.zone,
            f.battery
        );
        assert!(f.os_version.is_some() && f.memory_bytes.is_some() && f.dark.is_some());
        assert!(f.free_bytes.is_some() && f.time.is_some());
        assert_eq!(again.os_version, f.os_version);
    }

    /// This Mac's commands, scripted.
    #[derive(Default)]
    struct Scripted {
        style: std::sync::Mutex<Option<Reply>>,
        battery: std::sync::Mutex<String>,
        version: std::sync::Mutex<String>,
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
                "/usr/bin/sw_vers" if args == ["-productVersion"] => {
                    said(&self.version.lock().unwrap())
                }
                _ => None,
            }
        }
    }

    const NO_KEY: &str = "2026-12-16 04:52:00.000 defaults[1:2] \nThe domain/default pair of \
                          (kCFPreferencesAnyApplication, AppleInterfaceStyle) does not exist";

    /// The battery and the appearance change under the user's hand: kept for 5 s. The rest is
    /// kept for a minute.
    #[tokio::test(start_paused = true)]
    async fn the_battery_and_appearance_are_read_again_after_five_seconds() {
        use std::time::Duration;
        let commands = std::sync::Arc::new(Scripted::default());
        let batt = |state: &str| format!(" -InternalBattery-0 (id=1)\t50%; {state}; x");
        *commands.style.lock().unwrap() = failed(NO_KEY);
        *commands.battery.lock().unwrap() = batt("discharging");
        *commands.version.lock().unwrap() = "26.5".into();
        let facts = SystemFacts::with_commands(commands.clone());
        let charging = |f: &Facts| f.battery.map(|b| b.charging);
        let first = facts.read().await;
        assert_eq!((charging(&first), first.dark), (Some(false), Some(false)));
        // Plugged in, dark mode on, macOS updated.
        *commands.style.lock().unwrap() = said("Dark");
        *commands.battery.lock().unwrap() = batt("charging");
        *commands.version.lock().unwrap() = "26.6".into();
        tokio::time::advance(Duration::from_secs(4)).await;
        let soon = facts.read().await;
        assert_eq!((charging(&soon), soon.dark), (Some(false), Some(false)));
        tokio::time::advance(Duration::from_secs(2)).await;
        let later = facts.read().await;
        assert_eq!((charging(&later), later.dark), (Some(true), Some(true)));
        assert_eq!(later.os_version.as_deref(), Some("26.5"));
        tokio::time::advance(Duration::from_secs(60)).await;
        let much_later = facts.read().await;
        assert_eq!(much_later.os_version.as_deref(), Some("26.6"));
    }

    /// The person's own browser is where their sign-ins are, and a request can name another: live
    /// 2026-12-20, with only the default one listed, the quick model opened "in Safari" there
    /// 4 times in 6; with the others listed too, never in 18.
    #[tokio::test]
    async fn the_browsers_are_read_and_listed() {
        let commands = std::sync::Arc::new(Scripted::default());
        let f = SystemFacts::with_commands(commands.clone())
            .with_browsers(|| Browsers {
                default: Some("Kite".into()),
                others: vec!["Lark".into(), "Safari".into()],
            })
            .read()
            .await;
        assert_eq!(f.default_browser.as_deref(), Some("Kite"));
        let block = f.block();
        assert!(block.contains("Default browser: Kite "), "{block}");
        assert!(block.contains("Other browsers: Lark, Safari\n"), "{block}");
        // macOS not saying is no browser: none is assumed.
        let f = SystemFacts::with_commands(commands).read().await;
        assert_eq!(f.default_browser, None);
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
        let block = fake().block();
        assert!(block.starts_with("<this_mac>\n"), "{block}");
        assert!(block.contains("System: macOS Tahoe 26.5\n"), "{block}");
        assert!(block.contains("Memory: 16 GB\n"), "{block}");
        assert!(block.contains("Appearance: dark\n"), "{block}");
        assert!(block.contains("Battery: 85%, charging\n"), "{block}");
        assert!(block.ends_with("</this_mac>\n"), "{block}");
    }
}
