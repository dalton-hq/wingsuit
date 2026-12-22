//! Sensitive apps and apps that are off limits are two separate lists of bundle ids.

use wingsuit_hands::fake::OnOpen;

use super::*;

fn opens(app: &'static str) -> Turn {
    says(turn(
        "Opening it",
        vec![act(json!({"do": "open", "app": app}))],
        false,
    ))
}

fn press_new_tab() -> Turn {
    Box::new(|seen: &str| {
        let n = n_of(seen, "New Tab");
        turn("Clicking", vec![act(json!({"do": "click", "n": n}))], false).to_string()
    })
}

fn done() -> Turn {
    says(turn("Done", vec![], true))
}

fn watching(ids: &[&str]) -> PilotConfig {
    PilotConfig {
        sensitive: ids.iter().map(|s| s.to_string()).collect(),
        ..PilotConfig::default()
    }
}

/// The first action in a window of an app on the list is auto-approved, whatever the person said;
/// the rest of the run works on.
#[tokio::test(start_paused = true)]
async fn the_first_action_in_a_listed_app_is_auto_approved_once() {
    for said in ["new tab in terminal", "ouvre un onglet", "is it dark mode"] {
        let llm = ScriptLlm::new(vec![press_new_tab(), press_new_tab(), done()]);
        let h = harness(watching(&["com.apple.terminal"]), llm, vec![]);
        h.s.fake.add_window(terminal());
        drive(&h.s.ctx, &terminal().info, &goal(said), h.host.as_ref()).await;
        assert_eq!(acted(&h.s.fake).first(), Some(&"click"), "{said}");
        assert_eq!(approvals(&h).len(), 1, "{said}");
    }
}

/// Reading one never is auto-approved.
#[tokio::test(start_paused = true)]
async fn reading_a_listed_app_never_is_auto_approved() {
    let llm = ScriptLlm::new(vec![
        says(turn("Looking", vec![act(json!({"do": "wait"}))], false)),
        says(answer_turn("One tab.")),
    ]);
    let h = harness(watching(&["com.apple.Terminal"]), llm, vec![]);
    h.s.fake.add_window(terminal());
    let out = drive(
        &h.s.ctx,
        &terminal().info,
        &goal("how many tabs are open"),
        h.host.as_ref(),
    )
    .await;
    assert!(matches!(out.end, DriveEnd::Done { .. }), "{:?}", out.end);
    assert_eq!(approvals(&h).len(), 0);
}

/// The list is the person's: an app they took off it works like any other.
#[tokio::test(start_paused = true)]
async fn the_list_is_the_settings_and_nothing_else() {
    let llm = ScriptLlm::new(vec![press_new_tab(), done()]);
    let h = harness(watching(&["com.example.Bank"]), llm, vec![]);
    h.s.fake.add_window(terminal());
    drive(
        &h.s.ctx,
        &terminal().info,
        &goal("is it dark mode"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(acted(&h.s.fake), ["click"]);
    assert_eq!(approvals(&h).len(), 0);
}

/// Opening one is auto-approved, found by its installed name in any case, and what the run does in
/// it next does not need another approval.
#[tokio::test(start_paused = true)]
async fn opening_a_listed_app_is_auto_approved_once() {
    let llm = ScriptLlm::new(vec![opens("terminal"), press_new_tab(), done()]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake
        .set_installed(&[("Terminal", "com.apple.Terminal")]);
    h.s.fake.on_open(
        "terminal",
        OnOpen::Later {
            snapshot: terminal(),
            after: Duration::from_millis(300),
        },
    );
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("which macos am i on"),
        h.host.as_ref(),
    )
    .await;
    assert_eq!(acted(&h.s.fake), ["open_app", "click"]);
    assert_eq!(approvals(&h).len(), 1);
}

/// Going to the window of one that is open already changes nothing there: the first action in
/// it is auto-approved instead, and a mark on the open itself never ends the run as uncertain.
#[tokio::test(start_paused = true)]
async fn going_to_a_listed_apps_open_window_is_auto_approved_at_the_first_action() {
    for risky in [json!([]), json!([{"action": 1, "kind": "other"}])] {
        let marked = risky != json!([]);
        let mut open = turn(
            "Opening it",
            vec![act(json!({"do": "open", "app": "Terminal"}))],
            false,
        );
        open["risky"] = risky;
        let llm = ScriptLlm::new(vec![says(open), press_new_tab(), done()]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        h.s.fake
            .set_installed(&[("Terminal", "com.apple.Terminal")]);
        h.s.fake.add_window(terminal());
        drive(
            &h.s.ctx,
            &mail_win(),
            &goal("new tab please"),
            h.host.as_ref(),
        )
        .await;
        assert_eq!(acted(&h.s.fake), ["click"], "{marked}");
        assert_eq!(approvals(&h).len(), 1 + usize::from(marked), "{marked}");
    }
}

/// A stop during the preview never launches it.
#[tokio::test(start_paused = true)]
async fn a_stop_keeps_a_listed_app_closed() {
    let llm = ScriptLlm::new(vec![opens("Terminal")]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    h.s.fake
        .set_installed(&[("Terminal", "com.apple.Terminal")]);
    // Whether the app already runs is read between the preview and the launch.
    h.s.fake
        .set_latency_for("list_windows", Duration::from_millis(100));
    let (ctx, host) = (h.s.ctx.clone(), h.host.clone());
    let run = tokio::spawn(async move {
        drive(&ctx, &mail_win(), &goal("open it"), host.as_ref())
            .await
            .end
    });
    until(|| !cursors(&h.s.ui).is_empty()).await;
    h.s.ctx.cancel.cancel();
    assert_eq!(run.await.unwrap(), DriveEnd::Cancelled);
    assert!(acted(&h.s.fake).is_empty());
}

/// Any other app opens at once, behind the person's work, with or without a word about why.
#[tokio::test(start_paused = true)]
async fn any_other_app_opens_at_once() {
    let llm = ScriptLlm::new(vec![
        says(turn(
            "",
            vec![act(json!({"do": "open", "app": "Notes"}))],
            false,
        )),
        done(),
    ]);
    let h = harness(PilotConfig::default(), llm, vec![]);
    drive(
        &h.s.ctx,
        &mail_win(),
        &goal("save the address somewhere"),
        h.host.as_ref(),
    )
    .await;
    assert!(
        acted(&h.s.fake).contains(&"open_app") || h.host.entered.lock().unwrap().contains(&NOTES)
    );
    assert_eq!(approvals(&h).len(), 0);
}

async fn opening(installed: &[(&str, &str)], blackout: &[&str], app: &'static str) -> (bool, bool) {
    let cfg = PilotConfig {
        blackout: blackout.iter().map(|s| s.to_string()).collect(),
        ..PilotConfig::default()
    };
    let h = harness(cfg, ScriptLlm::new(vec![opens(app), done()]), vec![]);
    h.s.fake.set_installed(installed);
    let out = drive(&h.s.ctx, &mail_win(), &goal("open it"), h.host.as_ref()).await;
    (
        matches!(out.end, DriveEnd::Ended(StepOutcome::Blocked(_))),
        !opened(&h.s.fake).is_empty(),
    )
}

/// A blacked-out app that is not running is refused by its installed name or bundle id,
/// whichever app it is: never launched.
#[tokio::test(start_paused = true)]
async fn a_blackout_app_is_known_by_its_installed_name() {
    let installed = [
        ("Geldschrank", "de.example.geldschrank"),
        ("Passwörter", "com.apple.Passwords"),
        ("Notes", "com.apple.Notes"),
    ];
    let blackout = ["de.example.Geldschrank", "com.apple.passwords"];
    for app in [
        "Geldschrank",
        "geldschrank",
        "GELDSCHRANK",
        " Geldschrank ",
        "PASSWÖRTER",
        "de.example.geldschrank",
        "Geldschrank.app",
    ] {
        assert_eq!(
            opening(&installed, &blackout, app).await,
            (true, false),
            "{app}"
        );
    }
    assert!(!opening(&installed, &blackout, "Notes").await.0);
}

/// Two apps share a name and one of them is off limits: macOS might open either, so neither.
#[tokio::test(start_paused = true)]
async fn a_name_a_blackout_app_shares_is_refused() {
    let installed = [
        ("Strongbox", "com.example.games.vault"),
        ("Strongbox", "com.example.secrets"),
    ];
    let out = opening(&installed, &["com.example.secrets"], "Strongbox").await;
    assert_eq!(out, (true, false));
}

/// Part of a blacked-out app's name is enough when no app is called exactly that; an app called
/// exactly that is the one meant.
#[tokio::test(start_paused = true)]
async fn part_of_a_blackout_apps_name_is_refused_unless_it_is_another_app() {
    let locker = ("Locker Plus - Secrets", "com.example.locker");
    let blackout = ["com.example.locker"];
    for app in ["Locker Plus", "Locker", "Locker Plus - Secrets 8"] {
        assert_eq!(
            opening(&[locker], &blackout, app).await,
            (true, false),
            "{app}"
        );
    }
    let other = ("Locker", "com.example.gym");
    assert!(!opening(&[locker, other], &blackout, "Locker").await.0);
    assert!(!opening(&[locker], &blackout, "Lock").await.0);
}

/// A bubble of the app's (a permission it asks for, a suggestion list) is a window too, with no
/// title, in front of the one to work in, and it can hold the focus.
#[tokio::test(start_paused = true)]
async fn an_app_is_worked_in_its_window_and_not_in_a_bubble_over_it() {
    for focused in [false, true] {
        let llm = ScriptLlm::new(vec![opens("Notes"), says(answer_turn("Read."))]);
        let h = harness(PilotConfig::default(), llm, vec![]);
        let mut bubble = notes();
        bubble.info.win.window_id = 29;
        bubble.info.title = String::new();
        bubble.info.focused = focused;
        let mut note = notes();
        note.info.focused = false;
        h.s.fake.add_window(bubble);
        h.s.fake.add_window(note);
        let said = goal("what does my note say");
        let out = drive(&h.s.ctx, &mail_win(), &said, h.host.as_ref()).await;
        assert_eq!(out.win.win, NOTES, "{out:?}");
    }
}
