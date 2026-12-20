use wingsuit_pilot::copy::*;
use wingsuit_proto::screen::ActionKind;

#[test]
fn gerund_irregulars() {
    for (verb, want) in [
        ("send", "Sending"),
        ("delete", "Deleting"),
        ("pay", "Paying"),
        ("post", "Posting"),
        ("submit", "Submitting"),
        ("buy", "Buying"),
        ("open", "Opening"),
        ("update", "Updating"),
    ] {
        assert_eq!(gerund(verb), want, "{verb}");
    }
}

#[test]
fn gerund_default_rule() {
    assert_eq!(gerund("save"), "Saving");
    assert_eq!(gerund("move"), "Moving");
    assert_eq!(gerund("reply"), "Replying");
    assert_eq!(gerund("click"), "Clicking");
    assert_eq!(gerund("see"), "Seeing");
    assert_eq!(gerund("Send"), "Sending");
    assert_eq!(gerund("transfer"), "Transferring");
}

#[test]
fn confirm_titles() {
    assert_eq!(
        confirm_title("send", Some("to Dana"), 3000),
        "Sending to Dana in 3 s"
    );
    assert_eq!(
        confirm_title("delete", Some("old drafts"), 2500),
        "Deleting old drafts in 3 s"
    );
    assert_eq!(confirm_title("send", None, 3000), "Sending in 3 s");
    assert_eq!(
        confirm_title("send", Some("to Dana"), 2000),
        "Sending to Dana in 2 s"
    );
    assert_eq!(
        confirm_title("send", Some("to Dana"), 5000),
        "Sending to Dana in 5 s"
    );
    assert_eq!(
        confirm_title("send", Some("to Dana"), 100),
        "Sending to Dana in 1 s"
    );
    assert_eq!(CONFIRM_SUBTITLE, "Say stop to cancel");
}

#[test]
fn object_phrase_drops_verb_then_article() {
    assert_eq!(object_phrase("update the Q4 totals"), "Q4 totals");
    assert_eq!(object_phrase("open my notes"), "notes");
    assert_eq!(object_phrase("find a receipt"), "receipt");
    assert_eq!(object_phrase("Find an invoice"), "invoice");
    assert_eq!(object_phrase("Q4 totals"), "Q4 totals");
    assert_eq!(object_phrase("the Q4 totals"), "Q4 totals");
    assert_eq!(object_phrase("  open   Mail "), "Mail");
}

#[test]
fn thinking_text() {
    assert_eq!(thinking("update the Q4 totals"), "Finding Q4 totals");
    assert_eq!(thinking("open Mail"), "Finding Mail");
    assert_eq!(thinking("send"), "Thinking");
}

#[test]
fn step_texts() {
    assert_eq!(step_text(ActionKind::Click, "Reply"), "Clicking Reply");
    assert_eq!(step_text(ActionKind::Type, "Body"), "Typing in Body");
    assert_eq!(step_text(ActionKind::Scroll, "list"), "Scrolling list");
    assert_eq!(step_text(ActionKind::Open, "Mail"), "Opening Mail");
    assert_eq!(step_text(ActionKind::Select, "row 2"), "Selecting row 2");
    assert_eq!(step_text(ActionKind::Drag, "file"), "Dragging file");
    assert_eq!(step_text(ActionKind::Shortcut, "cmd+c"), "Pressing cmd+c");
    assert_eq!(step_text(ActionKind::Focus, "Subject"), "Going to Subject");
}

#[test]
fn waiting_bar_text() {
    assert_eq!(waiting_bar("Which column?", 2), "Which column? 1 or 2");
    assert_eq!(waiting_bar("Which one?", 4), "Which one? 1–4");
    assert_eq!(waiting_bar("Which one?", 3), "Which one? 1–3");
}

#[test]
fn status_lines() {
    assert_eq!(paused("A", "Mail"), "Agent A paused in Mail");
    assert_eq!(
        blackout("1Password"),
        "I don't look at 1Password. It's on your Never look at list."
    );
    assert_eq!(
        borrow("Mail"),
        "Mail needs the screen for a moment. Say yes or tap Allow."
    );
    assert_eq!(STOPPED, "Stopped");
}

#[test]
fn agent_names() {
    assert_eq!(agent_name(0), "A");
    assert_eq!(agent_name(1), "B");
    assert_eq!(agent_name(25), "Z");
    assert_eq!(agent_name(26), "AA");
    assert_eq!(agent_name(27), "AB");
    assert_eq!(agent_name(51), "AZ");
    assert_eq!(agent_name(52), "BA");
    assert_eq!(agent_name(701), "ZZ");
    assert_eq!(agent_name(702), "AAA");
}

#[test]
fn spoken_confirm_text() {
    assert_eq!(
        spoken_confirm("send", Some("to Dana")),
        "Sending to Dana. Say stop to cancel."
    );
    assert_eq!(spoken_confirm("send", None), "Sending. Say stop to cancel.");
}

/// With the cloud on, every step's request and window text go to the provider, and a picture of
/// the window when an agent needs to see it. The question says so, not "hard steps".
#[test]
fn consent_says_what_is_sent() {
    assert_eq!(
        CONSENT,
        "Use cloud models? Your requests and the text of the window an agent works in go to the provider you pick, and a picture of that window when an agent needs to see it. Apps on your Never look at list are never sent."
    );
}

/// Always listening's check for "is this for me?" is down or slow: the pill says what was lost
/// and where to fix it, never the server's name or a Terminal command.
#[test]
fn always_listening_problems_are_plain() {
    assert_eq!(
        ALWAYS_DOWN,
        "Always listening isn't working right now, so I let that go. Switch to Hold or Tap in Settings › Voice."
    );
    assert_eq!(
        ALWAYS_SLOW,
        "Always listening took too long to catch that. Please say it again."
    );
    for text in [ALWAYS_DOWN, ALWAYS_SLOW] {
        for jargon in ["Kev", "picker", "systemone", "wingsuit "] {
            assert!(!text.contains(jargon), "{text}");
        }
    }
}

#[test]
fn keys_label_uses_mac_symbols() {
    assert_eq!(keys_label("cmd+t"), "⌘T");
    assert_eq!(keys_label("command+shift+z"), "⌘⇧Z");
    assert_eq!(keys_label("ctrl+cmd+f"), "⌃⌘F");
    assert_eq!(keys_label("option+x"), "⌥X");
    assert_eq!(keys_label("alt+tab"), "⌥TAB");
    assert_eq!(keys_label("control+="), "⌃=");
    assert_eq!(keys_label("return"), "RETURN");
}

#[test]
fn fix_round_copy() {
    assert_eq!(
        opened_no_window("Notes"),
        "Notes opened but has no window yet."
    );
}

#[test]
fn many_agents_copy() {
    assert_eq!(waiting_for("A"), "Waiting for A.");
    assert_eq!(cursor_waiting("B"), "B · waiting for you");
    assert_eq!(cursor_done("A"), "A · done");
}
