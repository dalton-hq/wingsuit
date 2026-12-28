//! Every user-facing string the pilot shows or speaks. Pinned: change them here and nowhere else.

use wingsuit_proto::screen::ActionKind;

use crate::web::Browser;

pub const CONFIRM_SUBTITLE: &str = "Say stop to cancel";
pub const STOPPED: &str = "Stopped";
/// How a request ends on the pill when the final check confirmed it.
pub const DONE: &str = "Done";
pub const NO_SHORTCUT: &str = "I don't know the shortcut for that.";
pub const WHICH_WINDOW: &str = "Which window?";
/// A macOS prompt (a permission alert, a password sheet) is the user's to answer: never acted in.
pub const MACOS_PROMPT: &str = "That's a macOS prompt. It's yours to answer.";
/// The Mac is locked: nothing reaches any app until the person unlocks it.
pub const SCREEN_LOCKED: &str =
    "Your Mac's screen is locked, so nothing reaches your apps. Unlock it and ask again.";

/// macOS has not yet confirmed that Wingsuit may capture windows without its picker.
pub const SCREEN_CONSENT: &str =
    "macOS is asking whether Wingsuit may see your screen. Choose Allow in its alert.";
/// A risky step with no shell attached (`wingsuit mcp` without the app).
pub const HEADLESS_RISKY: &str =
    "Open Wingsuit and ask again. This action runs without a countdown.";
pub const REVIEW_LOST: &str =
    "I couldn't verify the connection to Wingsuit. Nothing went through. Please ask again.";
/// An agent's task that is only a stop or resume word: those are the user's to say.
pub const SAY_IT_YOURSELF: &str = "Say that to Wingsuit yourself.";
/// The cloud consent question. With the cloud on, every step's request and window text go to the
/// provider, and a picture of the window when the Sees the screen model is used.
pub const CONSENT: &str = "Use cloud models? Wingsuit sends your request, window text and, when needed, a picture of the window to your provider. If a model fails, Wingsuit may send the same data through any connected account. Apps on your Never look at list are never sent.";
/// Always listening could not ask whether words were for Wingsuit (its local model server is
/// down): the words are dropped, and the other listen modes work without it.
pub const ALWAYS_DOWN: &str = "Always listening isn't working right now, so I let that go. Switch to Hold or Tap in Settings \u{203a} Voice.";
/// The same check answered too late: the words are dropped.
pub const ALWAYS_SLOW: &str = "Always listening took too long to catch that. Please say it again.";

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

/// The bar while the pilot works out what was asked.
pub const THINKING: &str = "Thinking";

pub fn step_text(action: ActionKind, label: &str) -> String {
    match action {
        ActionKind::Click => format!("Clicking {label}"),
        ActionKind::Type if label.is_empty() => "Typing".into(),
        ActionKind::Type => format!("Typing in {label}"),
        ActionKind::Scroll => format!("Scrolling {label}"),
        ActionKind::Open => format!("Opening {label}"),
        ActionKind::Select => format!("Selecting {label}"),
        ActionKind::Drag => format!("Dragging {label}"),
        ActionKind::Shortcut => format!("Pressing {label}"),
        ActionKind::Focus => format!("Going to {label}"),
    }
}

/// A panel line while an agent waits for another agent: for its window, or for its turn with
/// the screen lent. "Waiting for A."
pub fn waiting_for(holder: &str) -> String {
    format!("Waiting for {holder}.")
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

/// A risky step whose check could not tell whether it landed. It is never tried
/// again on its own.
pub fn cant_tell(label: &str) -> String {
    format!("I can't tell if {label} went through. Check it before trying again.")
}

/// The window in front (or the one the agent reached) is a private browsing window.
pub const PRIVATE_WINDOW: &str = "That window is private, so I left it alone.";

pub fn blackout(app: &str) -> String {
    format!("I don't look at {app}. It's on your Never look at list.")
}

/// For the model: the option it named was typed into a page's closed drop-down and picked nothing.
pub fn no_option(text: &str) -> String {
    format!(
        "no option starts with \"{text}\": typed into the closed drop-down, it picked nothing. The options stay hidden until it opens: set other words the page may use for it, or ask the person which they want"
    )
}

/// A menu command that was gone or greyed out when it was pressed ("Playback › Play").
pub fn menu_gone(path: &str) -> String {
    format!("{path} isn't available right now.")
}

/// "open X" for an app that never started: "Spotify didn't open."
pub fn didnt_open(app: &str) -> String {
    format!("{app} didn't open.")
}

/// Two agents each need the other's window, and this one has none left to work in.
pub fn agent_busy_in(app: &str) -> String {
    format!("Another agent is working in {app}, so I left it alone.")
}

/// For the model: another agent works in `app`'s window and waits for one this agent holds.
pub fn another_s_window(app: &str) -> String {
    format!(
        "another agent works in {app} now, and it waits for a window of yours. Leave {app} to it, and finish your own part"
    )
}

/// Beside a window on a desktop that isn't showing, in the window line and the windows list.
pub const ON_ANOTHER_DESKTOP: &str = "(on another desktop)";

/// A step on a page in a browser window on a desktop that isn't showing, whose result the
/// browser would not report.
pub const PAGE_ON_ANOTHER_DESKTOP: &str = "This page is on another desktop. No action was sent. Only verified background controls are reachable. Focus, scrolling and pixels cannot be verified here. A web form may need the window on the current desktop.";

/// The person's mouse was wanted in a window on a desktop that isn't showing.
pub const MOUSE_ON_ANOTHER_DESKTOP: &str = "The pointer cannot reach this window on another desktop. No click or drag was sent. Check the accessible controls for another way to continue.";

/// An app a step opened that shows no window to work in.
pub fn opened_no_window(app: &str) -> String {
    format!("{app} opened but has no window yet.")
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

pub(crate) fn return_unverified(read: bool) -> &'static str {
    if read {
        "I pressed Return, but the app showed no change. Check the result before trying again."
    } else {
        "I pressed Return, but I couldn't read the result. Check the app before trying again."
    }
}

pub const ALREADY_TYPED: &str =
    "The text is already in the field. I stopped before typing it twice.";
pub const FOCUS_REFUSED: &str = "I couldn't confirm keyboard focus in that field, so I didn't type. Click in the field and try again.";
pub const UNSAFE_LINE_BREAK: &str =
    "A line break could send the message before I could check it. I left the draft alone.";
pub const BACKGROUND_TYPING: &str =
    "The app blocked background keyboard input. Try again and tap Allow to lend your keyboard.";
pub const OFF_DESKTOP_INPUT: &str = "The window is on another desktop and the app refused background keyboard input. No keys were sent. Check the available controls and the draft before continuing.";
pub const FIELD_CHANGED: &str =
    "The field changed while I waited for the keyboard. I stopped before typing.";
pub const KEYBOARD_REFUSED: &str =
    "The app refused keyboard input even with access. Please check the field and try again.";

/// The task loop's line while it waits for its turn with the user's mouse.
pub const DRIVE_POINTER: &str = "Clicking with your mouse";
/// The same, for keys typed in front after that click.
pub const DRIVE_KEYS: &str = "Typing with your keyboard";
/// What the agent is told when input was held back, because the person used the window or paused the agent first.
pub const DRIVE_VIEW_MOVED: &str = "the person used the window or paused you before this could be sent, so nothing was sent. Look again and choose the target from the current view";

/// Legacy spoken countdown copy: "Sending to Dana. Say stop to cancel."
pub fn spoken_confirm(verb: &str, object: Option<&str>) -> String {
    match object {
        Some(o) if !o.trim().is_empty() => {
            format!("{} {}. Say stop to cancel.", gerund(verb), o.trim())
        }
        _ => format!("{}. Say stop to cancel.", gerund(verb)),
    }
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
/// What the agent is told when its own step took the tab to another site.
pub fn drive_tab_moved(place: &str) -> String {
    format!("The tab is now on {place}: the last steps led there. Work on it as on any page.")
}
/// The same, when the step opened a tab of its own in front.
pub fn drive_new_tab(place: &str) -> String {
    format!(
        "The last step opened a new tab in front of the page before: the tab is now on {place}. Work on it as on any page, or press cmd+w to close it and go back."
    )
}
/// What the agent is told when the person picked another tab: what is in it is theirs.
pub fn drive_tab_switched(address: &str) -> String {
    format!(
        "The person switched the browser to another tab, so it is hidden: what is in it is theirs. The page you were on is {address}: if the goal still needs it, go to that address again. If the goal is reached, finish."
    )
}
/// What the agent is told when its tab went blank and stayed blank through its reloads.
pub fn drive_page_lost(address: &str) -> String {
    format!(
        "The tab went blank, and reloading it did not bring the page back. Go to {address} again, or reach the goal another way."
    )
}
/// What the agent is told after the loop reloaded a tab that lost its page.
pub const DRIVE_PAGE_RELOADED: &str = "After the last step the tab showed no page at all (as when a tab crashes), so it was reloaded. The page below is the reloaded one: check whether the last step took effect before going on.";
/// The task loop left a page that cannot do the request, without saying why.
pub const DRIVE_UNSUITABLE: &str = "This page can't do that, so I left it alone.";
/// History for the agent when the focused browser tab could not be verified and is hidden.
pub const DRIVE_TAB_HIDDEN: &str = "The focused browser tab's page could not be verified, so it is hidden and nothing in it can be used. If the request needs a web page, go to its address; if it is about another window, open that app; a file needs neither. Otherwise ask.";
/// A step aimed at a tab that is hidden from the agent.
pub const DRIVE_HIDDEN_STEP: &str = "the tab is hidden, so nothing in it was used. Go to an address, open an app, use a file, or finish with what you have";
/// What the agent is told of a window the person is working in.
pub const DRIVE_THEIRS: &str = "the person is working in this window right now, so it isn't shown and nothing in it can be used yet. What the goal needs elsewhere goes on: open an app, go to an address, use a file. If it needs this very window, wait: it is shown once they pause";
/// A step aimed at that window.
pub const DRIVE_THEIRS_STEP: &str = "the person is working in that window right now, so nothing in it was used. Go on elsewhere, or wait for them to pause";
/// The model did not answer within the loop's deadline.
pub const DRIVE_SLOW: &str = "The model took too long, so I stopped.";
/// The task loop ran past its time for one goal.
pub const DRIVE_TOO_LONG: &str = "That was taking too long, so I stopped.";
/// Fallback when a more specific planning error is unavailable.
pub const DRIVE_CONFUSED: &str = "I couldn't make sense of the model's answer, so I stopped.";
/// What a request that held a private value shows as, in place of its words.
pub const PRIVATE_REQUEST: &str = "Private request";
/// Words that hold a password or a code: they go to no model.
pub const NO_SECRETS: &str = "I don't take passwords or codes. Type it into the field yourself.";
/// Words that name a private value, with the model in the cloud: they go to no model.
pub const PRIVATE_VALUES: &str = "Please ask without including private values.";
/// Words said while a password field has focus: taken for a password, they go to no model.
pub const SECURE_FOCUS: &str =
    "A password field has focus, so I didn't use those words. Type the password yourself.";
/// Told to the agent when the window in front is one it may not see: it starts in another.
pub const FRONT_OFF_LIMITS: &str = "(The window in front is private: you can't see or use it, and you started in the next window. If the request is about the window in front, finish at once with done true and an answer saying you can't use that window.)";
/// The loop's note when its model shared a request it may not share: one share, a later turn,
/// or no room for more agents.
pub const DRIVE_NO_SPLIT: &str =
    "agents → refused: this work stays with you. Do it yourself, starting now.";
/// The turn ended and its final transcript never came: a hypothesis is never acted on.
pub const SAY_AGAIN: &str = "I didn't catch the full request. Please say it again.";
/// No model is set up: nothing runs, since only the agent reads a request.
pub const NO_MODEL: &str = "No model is set up. Open Settings › Models.";
/// The model could not be reached or refused.
pub const DRIVE_NO_MODEL: &str = "I couldn't reach the model, so I stopped.";
/// The loop's model aimed at a password field: it never types one.
pub const DRIVE_NO_PASSWORDS: &str = "I don't type passwords.";

/// The app's menus cannot be pressed in the background.
pub const DRIVE_NO_MENUS: &str = "Its menus can't be used in the background.";
/// On this Mac alone, the agent opens only sites the request named.
pub const GO_NAMED_SITES: &str =
    "Working on this Mac only, I open just the sites the request names.";
/// The browser did not show the page a `go` asked for, in the agent's words.
pub const GO_NOT_SHOWN: &str = "the browser did not show that page in time, so nothing was used on it. Check the address, or reach the page another way";
/// A page on this Mac or its network that the person's words did not name.
pub const GO_NAMED_LOCAL: &str =
    "a page on this Mac or its network opens only when the request names its address";
/// `go` named an app that is not a browser it can open a page in: the apps on this Mac that open
/// web links, by name.
pub fn go_unknown_browser(browsers: &[&str]) -> String {
    let which = if browsers.is_empty() {
        String::new()
    } else {
        format!(" ({})", browsers.join(", "))
    };
    format!(
        "go opens pages only in an app on this Mac that opens web links{which}. For another app, open it and type the address into its address bar."
    )
}
/// The model named an element or menu that is not on screen.
pub const DRIVE_NOT_THERE: &str = "That isn't on screen any more.";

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
pub fn drive_blackout(app: &str) -> String {
    format!("{app} is on your Never look at list, so I stopped there.")
}

/// The step's words for a page opened by rule: "example.com in Safari".
pub fn web_label(host: &str, browser: Option<&Browser>) -> String {
    format!(
        "{host} in {}",
        browser.map_or("your browser", |b| b.name.as_str())
    )
}

/// `open` refused: most often the browser isn't installed.
pub fn web_failed(browser: Option<&Browser>) -> String {
    match browser {
        Some(b) => format!("Couldn't open that page in {}.", b.name),
        None => "Couldn't open that page.".to_string(),
    }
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

/// The panel's choices for a task a restart cut off.
pub const CONTINUE_TASK: &str = "Continue";
pub const DROP_TASK: &str = "Drop";
/// A task that can go on has no window to go on in.
pub const OPEN_A_WINDOW: &str = "Open a window for this task, then choose Continue again.";

/// Asks whether to go on with a task a restart cut off.
pub fn unfinished(goal: &str) -> String {
    format!(
        "Continue the unfinished task {}? Say continue, or choose in the panel.",
        quoted(goal)
    )
}

/// A send, a payment or a delete was on its way when Wingsuit stopped.
pub fn may_have_landed(step: &str) -> String {
    format!(
        "Should I do this step now: {step}? Wingsuit stopped while a step like it was running, so it may already be done. Please check first."
    )
}

/// A send, a payment or a delete was done before Wingsuit stopped.
pub fn done_before(step: &str) -> String {
    format!("Should I do this step again: {step}? It was done before Wingsuit stopped.")
}
