# The agent is the default

Status: approved direction (the user's brief of 2026-12-17), design calls marked *(call)*.
Branch: `agent-default`, a separate attempt next to the "Improve Wingsuit Computer Use
Capabilities" thread.

## Why

Wingsuit was tuned to run instructions fast before it could understand and finish a goal on its
own. The Wordle run shows it: "nyt wordle is open in safari, finish the game" was readable, yet
the phrase rules could not place "finish the game", so the Ask panel sent it to the restricted
fallback (`drive/scoped.rs`). That fallback may not type, press keys, use menus, navigate or look,
sees only controls whose label the user said, and its way out is a hardcoded question for a
button label. The user had to solve the interface for Wingsuit.

The four faults the brief names, and where they live:

| Fault | Where |
|---|---|
| Understanding: rules decide what the words mean before a model | `Turn::go` runs ~20 phrase detectors; unparsed typed text goes to `scoped_task` |
| Perception: filters remove what the task needs | scoped mode lists only named buttons, no text, no menus, no windows; page mode refuses `look` |
| Independence: the unfamiliar gets less authority | `scoped::Task::check` refuses typing, keys, menus, scrolling without a said direction |
| Recovery: the interface goes back to the user | `scoped::clarify` ("What's the exact label…"), `task_input::WHICH_APP`, `RESTATE`, a page click that can't be verified ends the goal |

## Principles (from the brief)

1. Understand the outcome, including implied steps. 2. Investigate the environment. 3. Choose a
strategy and act. 4. Observe and adapt. 5. Try another way after a failure. 6. Escalate to stronger
reasoning and richer visual context when needed. 7. Verify the outcome. 8. Ask only for what only
the user has: judgment, information or authorization.

Keep: privacy (blackout list, private windows, typed secrets, local-only mode), background
execution, ghost cursors, the risk floor and countdowns around consequential actions.

New primary metric: **how often Wingsuit completes an unfamiliar, naturally phrased task
correctly without human intervention.**

## Design

### Routing: rules accelerate, the agent decides

- **R1.** Words the phrase rules cannot fully account for (`spans::segment_request` reports them
  unresolved) go whole to the full planning loop when typed in the Ask panel. Speech keeps its
  dictation reading, and so does MCP `do` text, whose contract is "what the user would have said"
  *(call: spoken text that is not a command is still dictation into the focused field; that is a
  voice feature, not a misunderstanding)*.
- **R2.** The restricted fallback is deleted: `drive/scoped.rs`, `DriveHost::scoped_task`, the
  panel's control-label replies. An unfamiliar task gets the same loop, tools and safety floor as
  any other goal.
- **R3.** The loop starts where `start_window` says (the named app's window, a titled document,
  the focused window, the frontmost usable one). No "Which app should I use?" question: the loop
  sees the other windows and opens what the goal needs. A focused blackout app or private browser
  window with no app named still blocks, so "this" never silently means another window. A macOS
  prompt in front does not block: the loop starts in the frontmost window it may use and never
  reads the prompt (the existing teammate-suite behaviour).
- **R5.** The agent's own question replaces the router's. A panel reply continues the goal only
  when it was sent after the question went up, names no other place and no blackout app, and the
  asking window still shows the same document.
- **R4.** Rules keep the requests they fully understand (a bare launch, a calculation, a URL, a
  named file, undo, scroll, text spelled out to type, a short key shortcut). They are
  accelerators, not interpreters. *(call: the rule chain itself stays; rewriting every detector
  is out of scope for this pass.)*
- **R6.** A command the rules can read is still the agent's in the Ask panel. "click Glow" has
  to be matched to the screen, and one step may not finish it: "add Dana Reyes as a member, her
  email is …" read as one command clicked the Email field and reported done. With a planner, the
  panel gives every command to the agent unless the rules finish it alone (R4). *(call: with no
  planner configured the rules still run it; a planner that cannot be reached is reported as for
  any goal, "I couldn't reach the model", rather than run on the picker's guess. Speech and the
  legacy typed path keep the fast path.)*
- **R7.** A document guess is not a question. "Which document should I use? Open it on this
  desktop…" came from the words alone ("the march invoice", "the acme invoice"), before anything
  looked at the screen, where the invoice was a row or a card. In the Ask panel such words count
  as unresolved and the agent looks in front first. Speech keeps the question, since its
  unknown words would otherwise be dictation.

### The loop: see more, try more, ask less

- **L1. Private windows.** Every turn checks the window as it checks the blackout list: a
  private browsing window is never observed or acted on. (The old fallback had this check; the
  loop did not.)
- **L2. A question is held once.** The first question in a goal is not shown. The model hears
  that the question was not sent and that it may ask only for a fact, preference or permission
  only the person has; anything findable on screen or by trying is its job. Asking again sends it,
  and so does a question on the goal's last turn. Both drive prompts say the same up front, so
  the hold is a backstop rather than the usual path.
- **L3. An unverified page click is a fact, not a stop.** The loop records that the press showed
  no verified change and continues; the loop detector and the unchanged-click guard stop blind
  repeats.
- **L4. Look works on pages.** The screenshot is cropped to the page's document area, so other
  tabs and the browser's own chrome are never sent. The area is the one top-level document, cut
  to the window and to the scroll area that clips it. When anything of the browser's own still
  shows inside it (a scrolled page with no viewport to bound it), no screenshot is taken and the
  look says so; the shot is also refused when its shape no longer matches the window.
- **L5. Recovery view.** After a failed action, a press with no change, a held question or a
  rejected "done", the next observation lists up to 200 elements instead of the top 60, with up
  to 120 lines of other text and all the menu commands. The local model's 8K context takes 100
  elements and 60 lines. The turn after a success is back to the usual view.
- **L6. Escalation.** The same signals make the next turn think harder. In the cloud the Deep
  role plans it at the model's own high effort, with twice the usual turn time and, when this
  agent may capture, a picture of the window attached (on a page, cut to the page as in L4; no
  clear page area, no picture). On this Mac the local model gets the screen's words read by OCR
  instead, since it takes no images. Blackout and private windows are never captured, as
  everywhere. At most three turns per goal escalate *(call: bounds cost and latency)*.
  *Merged onto build/wingsuit:* the escalated turn is build/wingsuit's reasoning-model turn
  (the Reason role at medium effort, which then carries the rest of the goal); its held
  question (L2) is the first one the reasoning model gets before the person does, and only
  where no other model can take it does the same model hear the hold. The picture (cloud) or
  the screen's words (this Mac) go with the first three setback turns. The usual view there
  is already 100 elements, so L5's local recovery view is 150 elements and 120 lines.

- **L7. A done is checked against a command that did nothing.** When the batch before a "done"
  held a menu command that changed nothing visible, the loop sends the claim back once. The next
  turn is a setback (so it escalates, L6) and must compare the window with every part of the
  goal. A second "done" stands. A click that changed nothing was a setback already, with its own
  "check the result". *(call: menu commands only. Clicking into a field before typing, or an
  explicit double-click, changes nothing visible as a matter of course.)* Found by the live eval:
  the local model ran Card › Move to › Done before selecting the card, then said the card had
  moved while the board still showed it in Doing.

### Tools: deterministic paths inside the loop

- **T1.** `go` opens a web address in the user's browser in the background, through the web
  rule's own launch (opener, preview, window match, address check), and pins the loop to the
  verified page; nothing is raised. The address is one https address with no user, password or
  secret word in it, and never a value the person typed as a secret. The page's window is
  checked like any other (blackout, private browsing) before it is read. A page no longer holds
  the loop: `open` from a page reaches another app, and the pin goes with the window. *(call: on
  this Mac alone, `go` opens only a site the person's words name, or a page under it, so the
  agent cannot carry what it read on screen to a site of its own choosing.)*
- **T2.** Further tools (open a named file, the calculator) follow the same pattern. *(call:
  T1 first; the rest are listed as next steps if time runs out.)*

### Metric: the unfamiliar-task eval

`crates/pilot/tests/unfamiliar.rs`: eight invented apps simulated on the FakeDriver (a habit
tracker, a thermostat, a shopping list, a music player, a rating popup, a kanban board with
menus, a member form, a settings web page) and requests worded the way a teammate would say them.
No phrase rule was written for any of them. A task passes only when its end state is checked true
**and** nothing was asked of the user (a question, "which window?", a Stuck card or a request for
the screen all count as asking). Hermetic tests prove the scorer: every task can be done through
the loop's own actions, and a model that asks, or claims done without doing it, fails. The live
run (`#[ignore]`, `make eval-agent`) gives the real planner the same apps, prints the autonomous
completion rate and writes one line per task to `evals/results/`.

Building it found two routing faults before any model was involved; R6 and R7 fix them. The
kanban task drew "Which document should I use?", and the member form was read as one click.

## Non-goals

- The web activity planner (`drive/interactive.rs`) is already an agent for public pages; it is
  left as is.
- Model and provider settings (another thread owns that screen).
- Continuous video capture (Skydive's approach); `look` on demand plus escalation is the step
  here.
