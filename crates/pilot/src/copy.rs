//! Every user-facing string the pilot shows or speaks. Pinned: change them here and nowhere else.

use wingsuit_proto::screen::ActionKind;

use crate::spans::COMMAND_VERBS;
use crate::web::Browser;

pub const CONFIRM_SUBTITLE: &str = "Say stop to cancel";
pub const STUCK_SUBTITLE: &str = "Point at it, or tell me where it is.";
pub const DICTATION_NOTE: &str = "Typed from your words, not rewritten";
pub const STOPPED: &str = "Stopped";
pub const NO_SHORTCUT: &str = "I don't know the shortcut for that.";
pub const WHICH_WINDOW: &str = "Which window?";
pub const NO_MATCH: &str = "I couldn't find that here. Which app or website should I use?";
/// A macOS prompt (a permission alert, a password sheet) is the user's to answer: never acted in.
pub const MACOS_PROMPT: &str = "That's a macOS prompt. It's yours to answer.";
/// The Mac is locked: nothing reaches any app until the person unlocks it.
pub const SCREEN_LOCKED: &str =
    "Your Mac's screen is locked, so nothing reaches your apps. Unlock it and ask again.";
/// The bar while vision looks at the window's pixels.
pub const LOOKING_AT_SCREEN: &str = "Looking at the screen\u{2026}";

/// macOS has not yet confirmed that Wingsuit may capture windows without its picker.
pub const SCREEN_CONSENT: &str =
    "macOS is asking whether Wingsuit may see your screen. Choose Allow in its alert.";
/// The bar while the Plan role picks from the list.
pub const THINKING_IT_OVER: &str = "Thinking it over\u{2026}";
/// A risky step with no shell attached to show its countdown (`wingsuit mcp` without the app).
pub const HEADLESS_RISKY: &str = "Open Wingsuit to confirm a send, delete, pay or post.";
pub const REVIEW_LOST: &str = "I lost the confirmation. Nothing went through. Please ask again.";
/// A question ("Which one?") with no shell to show it or take the answer: the user is needed.
pub const HEADLESS_ASK: &str = "Open Wingsuit to pick which one.";
/// An agent's task that is only a stop or resume word: those are the user's to say.
pub const SAY_IT_YOURSELF: &str = "Say that to Wingsuit yourself.";
pub const NOTHING_TO_UNDO: &str = "Nothing to undo.";
/// A password said inside a command in a way no rule could take out of its words: nothing of
/// it ran or went anywhere.
pub const SAY_SECRET_ALONE: &str = "Click the password field first, then say just the password.";
/// What the Stuck card calls a field the user's own words were for: never the words, which
/// may be a password.
pub const THAT_FIELD: &str = "that field";
/// Composing failed after some words went into a field whose value could not be read: nothing
/// can put it back, so it is not tried again.
pub const COMPOSE_PARTIAL: &str =
    "I couldn't finish writing that. Some text was left in the field.";
pub const CONSENT: &str = "Use cloud models for hard steps? Text and, for deep think, screenshots of the window an agent is working in will be sent to Claude or the provider you pick.";

pub(crate) fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// "send" → "Sending". Verbs that double a consonant are listed; otherwise a final single `e`
/// is dropped before `ing`.
pub fn gerund(verb: &str) -> String {
    let verb = verb.trim().to_lowercase();
    let irregular = match verb.as_str() {
        "send" => Some("Sending"),
        "delete" => Some("Deleting"),
        "pay" => Some("Paying"),
        "post" => Some("Posting"),
        "submit" => Some("Submitting"),
        "buy" => Some("Buying"),
        "open" => Some("Opening"),
        "update" => Some("Updating"),
        "transfer" => Some("Transferring"),
        _ => None,
    };
    if let Some(g) = irregular {
        return g.to_string();
    }
    let stem = if verb.ends_with('e') && !verb.ends_with("ee") {
        &verb[..verb.len() - 1]
    } else {
        verb.as_str()
    };
    capitalize(&format!("{stem}ing"))
}

/// "Sending to Dana in 3 s". Seconds round up.
pub fn confirm_title(verb: &str, object: Option<&str>, ms: u32) -> String {
    let secs = ms.div_ceil(1000);
    match object {
        Some(o) if !o.trim().is_empty() => format!("{} {} in {secs} s", gerund(verb), o.trim()),
        _ => format!("{} in {secs} s", gerund(verb)),
    }
}

/// "update the Q4 totals" → "Q4 totals": drops a leading command verb, then a leading
/// the/a/an/my.
pub fn object_phrase(text: &str) -> String {
    let mut words: Vec<&str> = text.split_whitespace().collect();
    let lower = |w: &str| w.to_lowercase();
    if words
        .first()
        .is_some_and(|w| COMMAND_VERBS.contains(&lower(w).as_str()))
    {
        words.remove(0);
    }
    if words
        .first()
        .is_some_and(|w| matches!(lower(w).as_str(), "the" | "a" | "an" | "my"))
    {
        words.remove(0);
    }
    words.join(" ")
}

/// The bar text while the pilot works out what you meant: "Finding Q4 totals".
pub fn thinking(text: &str) -> String {
    let object = object_phrase(text);
    if object.is_empty() {
        "Thinking".to_string()
    } else {
        format!("Finding {object}")
    }
}

pub fn step_text(action: ActionKind, label: &str) -> String {
    match action {
        ActionKind::Click => format!("Clicking {label}"),
        ActionKind::Type => format!("Typing in {label}"),
        ActionKind::Scroll => format!("Scrolling {label}"),
        ActionKind::Open => format!("Opening {label}"),
        ActionKind::Select => format!("Selecting {label}"),
        ActionKind::Drag => format!("Dragging {label}"),
        ActionKind::Shortcut => format!("Pressing {label}"),
        ActionKind::Focus => format!("Going to {label}"),
    }
}

/// The question on a badge card; "Which one?" when there is none.
pub fn which_one(question: Option<&str>) -> String {
    match question.map(str::trim) {
        Some(q) if !q.is_empty() => q.to_string(),
        _ => "Which one?".to_string(),
    }
}

pub(crate) fn target_question(n: usize, dictation: bool) -> String {
    match (n, dictation) {
        (1, true) => "Type here?".to_string(),
        (1, false) => "Is this the one?".to_string(),
        _ => which_one(None),
    }
}

pub fn badges_hint(n: usize) -> String {
    match n {
        1 => "Say 1 or click it".to_string(),
        2 => "Say 1 or 2, or click one".to_string(),
        _ => "Say a number, or click one".to_string(),
    }
}

/// The bar text while waiting on a numbered choice: "Which one? 1–4".
pub fn waiting_bar(question: &str, n: usize) -> String {
    match n {
        0 => question.to_string(),
        1 => format!("{question} 1"),
        2 => format!("{question} 1 or 2"),
        _ => format!("{question} 1–{n}"),
    }
}

/// A panel line while an agent waits for another agent: for its window, or for its turn with
/// the screen lent. "Waiting for A."
pub fn waiting_for(holder: &str) -> String {
    format!("Waiting for {holder}.")
}

/// A step that would wait on an agent that waits on it: "Blocked by agent B, so I stopped."
pub fn blocked_by(holder: &str) -> String {
    format!("Blocked by agent {holder}, so I stopped.")
}

/// "undo that" after several agents worked, with none of them named: "Undo which one, A or B?".
pub fn undo_which(agents: &[String]) -> String {
    let list = match agents {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    };
    format!("Undo which one, {list}?")
}

/// What an agent waiting for the user is doing, on the bar and its cursor.
pub const WAITING_FOR_YOU: &str = "waiting for you";
/// A paused agent in the agents' summary: "B paused".
pub const PAUSED: &str = "paused";

/// A ghost cursor's tag while its agent waits for the user.
pub fn cursor_waiting(agent: &str) -> String {
    format!("{agent} · {WAITING_FOR_YOU}")
}

/// A ghost cursor's tag once its agent is done.
pub fn cursor_done(agent: &str) -> String {
    format!("{agent} · done")
}

pub fn paused(agent: &str, app: &str) -> String {
    format!("Agent {agent} paused in {app}")
}

pub fn stuck_title(label: &str) -> String {
    format!("I tried twice and can't find {label}.")
}

/// The ghost cursor's line while a field is put back.
pub fn undoing(label: &str) -> String {
    format!("Undoing {label}")
}

/// A panel line for a step rollback could not put back.
pub fn couldnt_undo(label: &str) -> String {
    format!("Couldn't undo: {label}")
}

/// A risky or confirmed step whose check could not tell whether it landed. It is never tried
/// again on its own.
pub fn cant_tell(label: &str) -> String {
    format!("I can't tell if {label} went through. Check it before trying again.")
}

/// A panel line for what a dry-run undo would put back.
pub fn would_undo(label: &str) -> String {
    format!("Would undo: {label}")
}

/// Teach mode was asked about an app on the blackout list: it never looks.
pub fn cant_look(app: &str) -> String {
    format!("I can't look at {app}. It's on your Never look at list.")
}

/// A named app is running but has no window on screen: "I can't find a Numbers window."
pub fn no_window(app: &str) -> String {
    format!("I can't find a {app} window.")
}

/// A step about an app that is not running: "Numbers isn't open. Say "open Numbers" first."
pub fn not_open(app: &str) -> String {
    format!("{app} isn't open. Say \"open {app}\" first.")
}

/// A teach step's note when the Plan role gave none: "Click Export".
pub fn teach_click(label: &str) -> String {
    format!("Click {label}")
}

/// A teach step whose element did not show up after the user's last click.
pub fn look_for(label: &str) -> String {
    format!("Look for {label}")
}

/// Teach mode found nothing on screen to point at.
pub const NOTHING_TO_SHOW: &str = "I can't find anything here to show you.";

/// The highlight's caption when a lesson is over.
pub const TEACH_DONE: &str = "Done";

/// The window in front (or the one the agent reached) is a private browsing window.
pub const PRIVATE_WINDOW: &str = "That window is private, so I left it alone.";

pub fn blackout(app: &str) -> String {
    format!("I don't look at {app}. It's on your Never look at list.")
}

/// A voice edit whose key the app did not take.
pub fn keys_not_delivered(app: &str) -> String {
    format!("{app} didn't take a key, so I stopped the edit.")
}

/// A menu command that was gone or greyed out when it was pressed ("Playback › Play").
pub fn menu_gone(path: &str) -> String {
    format!("{path} isn't available right now.")
}

/// "open X" for an app that never started: "Spotify didn't open."
pub fn didnt_open(app: &str) -> String {
    format!("{app} didn't open.")
}

/// An app a step opened that shows no window to work in.
pub fn opened_no_window(app: &str) -> String {
    format!("{app} opened but has no window yet.")
}

pub fn missing(what: &str, fix: &str) -> String {
    format!("{what} isn't running. {fix}")
}

/// The picker is up but did not answer in time (a timeout, or a pick that failed while the
/// quick answers came back): "Kev is slow to answer right now. Try again."
pub fn picker_slow(name: &str) -> String {
    format!("{name} is slow to answer right now. Try again.")
}

/// The bar while a slow picker is still answering: past the decide timeout, inside the patience.
pub fn picker_still_working(name: &str) -> String {
    format!("{name} is slow right now. Still working on it.")
}

/// What follows the app's name in [`borrow`].
const BORROW_TAIL: &str = " needs the screen for a moment. Say yes or tap Allow.";

pub fn borrow(app: &str) -> String {
    format!("{app}{BORROW_TAIL}")
}

/// The page answers only the real mouse: "Safari only answers your real mouse and keyboard
/// here. May I use them? Say yes or tap Allow." Keys typed right after a click with the mouse go
/// in front under the same yes.
pub fn borrow_pointer(app: &str) -> String {
    format!(
        "{app} only answers your real mouse and keyboard here. May I use them? Say yes or tap Allow."
    )
}

/// The task loop's line while it waits for its turn with the user's mouse.
pub const DRIVE_POINTER: &str = "Clicking with your mouse";
/// The same, for keys typed in front after that click.
pub const DRIVE_KEYS: &str = "Typing with your keyboard";

/// A borrow with nobody to say yes (headless, or the shell left): "Open Wingsuit to let Mail use
/// the screen."
pub fn borrow_headless(app: &str) -> String {
    format!("Open Wingsuit to let {app} use the screen.")
}

/// The app refused the borrowed retry too: "Mail didn't take it, even in front."
pub fn still_refused(app: &str) -> String {
    format!("{app} didn't take it, even in front.")
}

/// `text` is a [`borrow`] ask.
pub fn is_borrow(text: &str) -> bool {
    text.ends_with(BORROW_TAIL)
}

/// Agent names run A, B, … Z, AA, AB, …
pub fn agent_name(index: usize) -> String {
    let mut n = index + 1;
    let mut letters = Vec::new();
    while n > 0 {
        n -= 1;
        letters.push(char::from(b'A' + (n % 26) as u8));
        n /= 26;
    }
    letters.iter().rev().collect()
}

/// What the pilot says aloud before a risky action: "Sending to Dana. Say stop to cancel."
pub fn spoken_confirm(verb: &str, object: Option<&str>) -> String {
    match object {
        Some(o) if !o.trim().is_empty() => {
            format!("{} {}. Say stop to cancel.", gerund(verb), o.trim())
        }
        _ => format!("{}. Say stop to cancel.", gerund(verb)),
    }
}

pub fn footer(speech: &str, picker: &str, llm: &str) -> String {
    format!("Speech: {speech}, on device · Picker: {picker} on /v1/systemone · LLM: {llm}")
}

/// A shortcut as the Mac menus show it: `cmd+t` → `⌘T`, `ctrl+cmd+f` → `⌃⌘F`. Modifiers
/// keep the order they were given in; the key is uppercased.
pub fn keys_label(keys: &str) -> String {
    let mut out = String::new();
    for part in keys.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_lowercase().as_str() {
            "cmd" | "command" | "⌘" => out.push('⌘'),
            "shift" | "⇧" => out.push('⇧'),
            "option" | "opt" | "alt" | "⌥" => out.push('⌥'),
            "ctrl" | "control" | "⌃" => out.push('⌃'),
            key => out.push_str(&key.to_uppercase()),
        }
    }
    if keys.ends_with("++") {
        out.push('+');
    }
    out
}

// ---------------------------------------------------------------- the task loop

/// A menu-bar command's path as one label: "Format > Font > Bigger".
pub fn menu_label(path: &[String]) -> String {
    path.iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" > ")
}

/// The bar while the task loop first looks at the screen.
pub const DRIVE_START: &str = "Looking at the screen";
/// The task loop used every turn or action it had.
pub const DRIVE_BUDGET: &str = "That took more steps than I allow, so I stopped.";
/// The task loop kept doing the same thing on the same screen.
pub const DRIVE_LOOPED: &str = "I kept doing the same thing, so I stopped.";
/// The planner repeatedly claimed completion after only opening an app.
pub const DRIVE_INCOMPLETE: &str = "I couldn't verify the rest of your request, so I stopped.";
/// The browser no longer proves the requested page is open.
pub const DRIVE_PAGE_CHANGED: &str = "I couldn't verify the requested page, so I stopped.";
/// A tab that showed no page after a step and stayed blank through its reloads.
pub const DRIVE_PAGE_LOST: &str =
    "The page went blank and reloading it didn't bring it back, so I stopped.";
/// What the agent is told after the loop closed a tab its own step opened on another site.
pub const DRIVE_TAB_CLOSED: &str = "The last step opened another site in a new tab. That tab was closed, and the requested page below is in front again. Stay on the requested site; to use another site, go to its address.";
/// What the agent is told after the loop reloaded a tab that lost its page.
pub const DRIVE_PAGE_RELOADED: &str = "After the last step the tab showed no page at all (as when a tab crashes), so it was reloaded. The page below is the reloaded one: check whether the last step took effect before going on.";
/// The task loop left a page that cannot do the request, without saying why.
pub const DRIVE_UNSUITABLE: &str = "This page can't do that, so I left it alone.";
/// History for the agent when the focused browser tab could not be verified and is hidden.
pub const DRIVE_TAB_HIDDEN: &str = "The focused browser tab's page could not be verified, so it is hidden and nothing in it can be used. If the request needs a web page, go to its address; if it is about another window, open that app. Otherwise ask.";
/// The model did not answer within the loop's deadline.
pub const DRIVE_SLOW: &str = "The model took too long, so I stopped.";
/// The task loop ran past its time for one goal.
pub const DRIVE_TOO_LONG: &str = "That was taking too long, so I stopped.";
/// The model's answer did not parse, twice.
pub const DRIVE_CONFUSED: &str = "I couldn't make sense of the model's answer, so I stopped.";
/// The model could not be reached or refused.
pub const DRIVE_NO_MODEL: &str = "I couldn't reach the model, so I stopped.";
/// The loop's model aimed at a password field: it never types one.
pub const DRIVE_NO_PASSWORDS: &str = "I don't type passwords.";
/// The menu command the words name is greyed out: a fact about the app, so nothing to retry.
pub fn greyed_out(item: &str, app: &str) -> String {
    let item = item.trim_end_matches(['…', '.']).trim_end();
    format!("{item} is greyed out in {app} right now.")
}

/// The app's menus cannot be pressed in the background.
pub const DRIVE_NO_MENUS: &str = "Its menus can't be used in the background.";
/// The loop's model tried to close a window, quit an app or undo when the user did not ask.
pub const DRIVE_NO_CLOSE: &str = "I only close, quit or undo things when you ask.";
/// The loop chose ⌘K (Connect to Server), ⌘⌫ or their menu items when the words did not ask.
pub const DRIVE_NOT_ASKED: &str = "I only connect to servers or delete things when you ask.";
/// The loop opened an app the words do not name without saying why.
pub const DRIVE_SAY_WHY: &str = "Say in your note why the goal needs that app, or don't open it.";
/// On this Mac alone, the agent opens only sites the request named.
pub const GO_NAMED_SITES: &str =
    "Working on this Mac only, I open just the sites the request names.";
/// `go` named an app that is not a browser it can open a page in.
pub const GO_UNKNOWN_BROWSER: &str = "go opens pages in Safari, Chrome, Firefox, Arc, Brave, Edge or Dia. For another app, open it and type the address into its address bar.";
/// The model named an element or menu that is not on screen.
pub const DRIVE_NOT_THERE: &str = "That isn't on screen any more.";
/// The goal is done and nothing more needs saying.
pub const DRIVE_DONE: &str = "Done";

/// A panel line for one of the loop's actions: "Click Save", "Type \"eggs, milk\"".
pub fn drive_line(verb: &str, what: &str) -> String {
    let what = what.trim();
    if what.is_empty() {
        capitalize(verb)
    } else {
        format!("{} {what}", capitalize(verb))
    }
}

/// What the loop typed, cut for a panel line.
pub fn quoted(text: &str) -> String {
    const MAX: usize = 40;
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() > MAX {
        let cut: String = one_line.chars().take(MAX - 1).collect();
        format!("\"{}…\"", cut.trim_end())
    } else {
        format!("\"{one_line}\"")
    }
}

/// An app the loop opened that is on the blackout list.
/// The loop tried to act in, or open, a sensitive app the words do not name.
pub fn drive_sensitive(app: &str) -> String {
    format!("I don't touch {app} unless you ask.")
}

pub fn drive_blackout(app: &str) -> String {
    format!("{app} is on your Never look at list, so I stopped there.")
}

/// The step's words for a page opened by rule: "example.com in Safari".
pub fn web_label(host: &str, browser: Option<Browser>) -> String {
    format!(
        "{host} in {}",
        browser.map_or("your browser", Browser::name)
    )
}

/// What was opened by the file rule.
pub fn file_label(name: &str, app: Option<&str>) -> String {
    format!("{name} in {}", app.unwrap_or("its app"))
}

/// `open` refused a file.
pub fn file_failed(name: &str) -> String {
    format!("Couldn't open {name}.")
}

/// `open` refused: most often the browser isn't installed.
pub fn web_failed(browser: Option<Browser>) -> String {
    match browser {
        Some(b) => format!("Couldn't open that page in {}.", b.name()),
        None => "Couldn't open that page.".to_string(),
    }
}
