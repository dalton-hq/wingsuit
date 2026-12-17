# Provider switch: decisions and open problems

This file lists what was decided while building the provider switch, what the final review left open, and how those problems were fixed. It was copied from the build's log, which git ignores (`.superpowers/sdd/2026-12-17-provider-switch/progress.md`).

- Spec: [2026-12-17-provider-switch-design.md](2026-12-17-provider-switch-design.md)
- Plan: [../plans/2026-12-17-provider-switch.md](../plans/2026-12-17-provider-switch.md)

Where the code landed: Tasks 1–5 are inside another session's snapshot commit `7ce02cf` ("chore: snapshot of the shared checkout's uncommitted work"), mixed with other work. The review's fixes are `21dfe38`, `8e9b274` and `bf74a5b`.

Each decision gives what was decided, why, and what it costs if it was wrong.

## Decisions

### Setup

- **Built in the main checkout on `build/wingsuit`, not in a separate worktree.** The change built on uncommitted work that no commit held yet: the planner rows in SettingsView, the router's `uses_cloud_for` and `DEFAULT_CLOUD_MODEL`. If wrong: these edits mix with other sessions' uncommitted edits in the same files. A copy of every touched file was kept to tell them apart.
- **No commits during the build.** The same files held other sessions' uncommitted work. If wrong: the user commits by hand later. What happened: another session's snapshot commit (`7ce02cf`) took Tasks 1–5 along with everything else, and the fix pass was committed on request.
- **`ClaudeState` is `signed_out` on the wire, not `none` as the spec first said.** `none` reads as Rust's `None`. If wrong: no cost, and the spec was updated.
- **The provider switch moves only when the core's snapshot says so, never on the click itself.** The spec says the switch shows the saved state. If wrong: the switch moves a few milliseconds after the click.

### Task 1: the models request and report

- **Two more places had to handle the new messages than the plan named.**
  - `kind()` in `crates/core/src/link.rs` logs `models.report`.
  - The shell's `ConnectionNotice.bar(after:)` treats `.modelsRequest` as quiet background traffic, like `doctor.request`. A test pins this.

  The page's own status line already reports a failed check, so a notice on the bar would say it twice. If wrong: a request dropped while the core is away shows nothing on the bar.

  Correction: this decision claimed the page "still says Checking → Failed". The review showed that it hung instead. Since the fix pass, it says "Not connected to the core."

### Task 3: the core answers

- **Task 3's test run skipped `the_ask_field_preserves_task_intent_over_the_shell_socket`.** That test was already failing before any change here, because of another session's uncommitted pilot work. If wrong: a real break in that test would hide behind the skip. The full `make test` at the end still ran it, and that session has since fixed it.

### Task 4: the page's model

- **A fourth job row, "Hard steps" (`models.llm_reason`), joins Writing, Plans and Deep think.** The key landed mid-build from another session, which owns it and asked for the row. Without the row, the page would break its own rule of one control per config key. This had three effects:
  - `ModelJob.local` is optional.
  - On this Mac, the row reads "Uses the Plans model".
  - Every Claude entry says "· Medium effort", because the role always runs at medium effort. Opus Fast keeps its premium note.

  If wrong: the page has a row for a role whose shape may still change. The other session agreed the text.
- **Picking "On this Mac" while already on this Mac closes an open consent prompt without answering it, and sends nothing.** If the prompt stayed open after the user picked this Mac, it would look as if the click was ignored. If wrong: no cost, because "Stay local" still answers the prompt.
- **On Claude with no report yet, the status line reads "Checking your Claude sign-in…" in plain text.** The spec gave no words for that case, only "plain while unknown". This reuses the prompt's checking words. If wrong: a copy change.

### Task 5: the page

- **The Provider row's subtitle reads "Runs writing, plans, deep think and hard steps".** The spec said "writing, plans and deep think", but Hard steps joined in Task 4 and follows the switch too. If wrong: a copy change.
- **The status line's "ok" dot is the theme's sky ink (`Theme.accentInk`), not green.** The theme has no green; amber and red mean warnings. `Accent.solid` washed out on light glass, while `accentInk` holds 3:1 contrast there. If wrong: a color change.
- **"Check again" is a link inside the status words.** Either the copy already ends with it ("…then Check again."), or it is added after words that don't say it (Ollama down, no models). The spec let the builder choose a link or a button, and a button after "…then Check again." would say it twice. If wrong: a link is less obvious than a button.
- **The window's visibility goes through `SettingsModel.opened(at:)` and `closed()`.** This lets the tests check "opening on Models asks the core, a closed window asks nothing" without putting a window on screen. If wrong: no cost.
- **A test that read `AppController.swift`'s source pinned how AppController routes `ui.consent` through `answerConsent`.** AppController can't be built in a test, and PillTests already reads that file the same way. If wrong: the test breaks when that closure is reformatted. That is what happened, as open problem 6, and the test has since been replaced.

### Final review and fix pass

The final review was done by a fresh Fable reviewer. It found no critical problems, 3 important ones and 8 minor ones. It also set aside 10 questions as not its call.

- **"Backing out during Checking doesn't stick" was raised from minor to important and fixed.** Picking On this Mac while "Use Claude" was on its way only closed the prompt. The consent then landed and the switch went to Claude, which is cloud use the user had just backed out of. If wrong: one extra fix in the pass.
- **The models check's sign-in lookup runs in a background task, beside the Ollama lookup, and hands its result back to the core loop.** The loop keeps the credential only if the cloud is still allowed and no credential is held. Nothing the page does can hold up a Stop now. The spec said "on the core loop" and was updated. If wrong: a credential found by a lookup that raced a flip to this Mac is dropped, and the next Check again finds it.
- **Only one `ant` runs at a time.** A static mutex in `CredentialChoice::lookup`'s Resolve arm enforces this, and the core's lookups and the client's token refresh share it. Without it, two runs could trip over each other: lookups can now overlap (the page's with `apply`'s or `consent`'s, or with an aborted request whose blocking `ant` keeps running), and so can two token refreshes. The mutex is untested, since that path runs the real `ant`. If wrong: a second lookup waits for the first, up to 10 s more before its report.
- **`apply()` and `consent()` still look the credential up on the core loop**, as before this branch. They run when the user makes a choice, not when a page is viewed, and consent's answer depends on the result, so moving them is a separate change. If wrong: as before this branch, a Stop during a flip to Claude or a consent can wait up to 10 s while `ant` refreshes a token.
- **The prompt has a fifth state, Away.** It says "Not connected to the core. Try again once it's back." in amber, with Stay local and Try again. It shows when Use Claude is pressed while the core is away, and when the connection drops during Checking (where it used to say Failed). Failed's words would have sent the user to `ant auth login` for nothing. Away reuses the bar's not-connected words. The spec table was updated. If wrong: a copy change.
- **The stall test's probe is a flip to On this Mac while the lookup waits.** Any other setting change with the cloud allowed and no credential runs `apply()`'s own lookup on the loop, so the test couldn't tell the two stalls apart. If wrong: no cost.

### Questions the review set aside, and the calls made

- **`ready` ("Using Claude") while a held bearer token may have expired: stands.** On a 401, the client refreshes an expired token through the same lookup, so a held credential keeps working. If the login has lapsed fully, the failing step says so on the bar. If wrong: "Using Claude" stays up while calls fail, until the user signs in again.
- **`ready` after consent is withdrawn: stands.** Withdrawing consent forces local-only on (config.rs:492). The switch then reads On this Mac, and the Claude status line, the only place that reads `ready`, isn't shown. The gate stops every cloud call. If wrong: no visible cost.
- **The Claude menus stay visible while everything runs on Ollama in the amber state: stands.** The amber line right above them says everything runs on this Mac, and the menus pick the model Claude will use once the sign-in works. If wrong: a user may read a menu as the model in use.
- **"Stay local" in the prompt marks the consent question answered, so the pill's card doesn't ask again: stands.** The spec copies the card's own button, which does the same. Asking on every connection would nag, and the switch still offers Claude. If wrong: after a mis-click, the pill doesn't ask again.
- **`consent(true)` turns local-only off without `set_key`'s per-key checks: stands.** This is unchanged from before this branch. `save()` still validates the whole config (config.rs:433), and turning local-only off only relaxes the address rules. If wrong: no cost found.
- **`is_loopback_url` trusts the name `localhost`: stands.** The config, the doctor, the deciders and `ollama_tags` all share this rule, and localhost is loopback on a stock Mac. Changing it would be a privacy change across the app, outside this plan. If wrong: on a Mac whose hosts file points localhost elsewhere, Ollama traffic goes there. That already applies to all Ollama traffic, not only the tags lookup.
- **An older core with a newer app, where no report ever comes: stands.** The core ships inside the app bundle, so only a hand-mixed build pairs them. If wrong: in such a build, the status line stays at "Checking…".
- **The effort labels for Opus and Fable on Writing and Plans: now open problem 8.**
- **Another session's change in `crates/core/tests/runtime.rs`: outside this plan.** Its owner changed only that test's setup, with my OK, and the test passes.
- **Keyboard access to the status line's "Check again" link: stands.** VoiceOver reaches links inside text, and so does Tab when macOS keyboard navigation is on. Leaving the page and coming back also checks again, and the prompt's own Check again is a button. If wrong: a keyboard-only user without keyboard navigation has to switch pages to check again.
- **The build's working folder was kept after the fixes were committed, though the process says to delete it.** Tasks 1–5 landed inside the 342-file snapshot commit `7ce02cf`, so git history can't separate this feature's changes from the rest. The folder's review package and `before/` copies can. If wrong: a git-ignored folder stays on disk.

### Fixing the open problems

- **Deep think's Sonnet, Opus and Fable entries now say "· High effort".** The fix for open problem 8 gave every Writing and Plans entry its effort, and the labels' own rule is that every entry names its effort. If wrong: a copy change.
- **An "Other…" field closes when its row stops showing it, not when the switch is clicked (open problem 1).** The review suggested clearing it on the click. But the switch moves only when the core's snapshot says so, and a flip can also come from the pill's consent card. If wrong: no cost found.
- **A report counts only for the settings it was asked with, in two parts (open problems 3 and 4).** Its Claude answer counts for the privacy settings (`privacy.local_only`, `privacy.cloud_consent`), and its Ollama answer counts for `models.ollama_url`. After one of those changes, the status line says Checking until a newer answer comes; after an address change, the rows' menus and hints do too. A flip to this Mac keeps Ollama's answer, because the address is the same. When the core comes back after being away, none of its earlier answers count. "Check again", and opening the page with unchanged settings, keep the last answer up while they ask, so the line doesn't flicker. The first version had one check for both parts; the second review showed that a flip to this Mac then said "Checking Ollama…" for no reason, and the menus kept an old address's answer. If wrong: right after a change, the line says Checking a moment longer.
- **Escape works only in the "Other…" field, and has no automated test.** Other text fields, such as the Ollama address, stay as they were, so Escape there does nothing. It's a SwiftUI key handler, and the hermetic harness can't press keys, so it's part of the hand check in open problem 7. If wrong: Escape does nothing, as before.
- **An "Other…" field also closes when its page changes or the window closes.** The second review found that a field left open on another page came back and took the keyboard. If wrong: no cost found.
- **An "Other…" field keeps the menu's arrows as its way back (found by hand after the fixes).** In the app, picking "Other…" left a field with no visible way out. Return and Escape need the field to have the keyboard, and clicking elsewhere on the page doesn't take it away. Now the arrows at the field's end list the job's models without "Other…". Picking one saves it, or saves nothing if it's the model the row had, and closes the field. A closed field also ignores its own text arriving late, so that text can't overwrite the pick. That means text typed but never sent is dropped when the switch flips, too. Tests: "provider: an Other… field's menu leads back: a listed model closes it, the same one saves nothing", "provider: the menu offers Other… until the field is open, then only the models", "provider: a closed Other… field saves nothing, so a late save can't undo a pick". If wrong: an id typed but never sent with Return is lost when the field closes.

## Problems the review left open

The final review graded these as minor and left them for later. All of them are now fixed. Each fix in the code has a test that failed before the fix, except Escape in 2, which the hand check in 7 covered.

1. **A stale "Other…" field survived a provider flip.** Flipping back showed a text field that grabbed the keyboard. *Fixed:* an "Other…" field stays open only while its row is on screen. Moving the switch, changing the page or closing the window closes it. Tests: "provider: an Other… field closes when the switch moves", "provider: an Other… field closes when its page or the window does".
2. **"Other…" had no Escape and didn't trim spaces.** Clearing the field and pressing Return saved an empty Ollama model id, and a trailing space was saved too. *Fixed:* the id is saved without the spaces around it, and a cleared field saves nothing, so the row keeps its model. Test: "provider: Other… saves the id without spaces, and an empty one not at all". Escape now closes the "Other…" field without saving. The hermetic tests can't press keys in a SwiftUI field, so Escape is part of the hand check in 7.
3. **No check on reconnect.** After a core restart with Settings open, the report was stale. A request dropped while the core was away left "Checking Ollama…" on screen. *Fixed:* the page asks again when the core comes back while the page is on screen, and until the new answer comes, the line says Checking instead of showing the old core's answer. Tests: "provider: the page asks again when the core comes back", "provider: after the core comes back, its old answer reads as Checking until the new one".
4. **An old report flashed a failure right after a flip to Claude.** The report from before consent said `found`, which read "Your Claude sign-in didn't work" until the new report landed. *Fixed:* a report's Claude answer counts only if it was asked for with the current privacy settings, and its Ollama answer only for the current Ollama address. Until then the line says Checking (see the decision above). Tests: "provider: right after a flip to Claude, the old report doesn't read as a failure", "provider: a flip keeps Ollama's answer, and a new Ollama address checks again everywhere".
5. **A missing period.** "…Run ollama pull qwen3.5:9b Check again" read as one command. *Fixed:* the line now reads "Ollama has no models yet. Run ollama pull qwen3.5:9b in Terminal, then Check again." A test checks that the link never follows a command's last word.
6. **The AppController source-text test broke on reformatting.** *Fixed:* `SettingsActions.effects(of:)` now decides where a Settings message goes. AppController runs its effects, and the tests call it directly. When the consent routing was broken on purpose, the new test failed.
7. **No test checks that the "Other…" field takes the keyboard when it appears.** *Fixed: checked by hand on 2026-12-17 in the installed build.* In Settings › Models and safety, open a job's model menu, pick "Other…" and type. The text should go into the field. Then press Escape. The menu should come back, still showing the model it had, and nothing should be saved. Also open "Other…" again and click the arrows at the field's end. Picking a model should bring the menu back with that model. All three worked.
8. **Writing and Plans labelled only Haiku and Sonnet "· Low effort", though every model there runs at low effort.** Compose and Plan send `Effort::Low` with every model (compose.rs:230, plan.rs:625; `docs/reference/anthropic-http.md` §8.2), so Opus and Fable read as thinking harder than they do. *Fixed:* every Claude entry now names its effort: low on Writing and Plans, low for Haiku and high for the rest on Deep think, and medium on Hard steps. Test: "provider: the Claude lists offer only Claude ids, labelled with each job's effort".
