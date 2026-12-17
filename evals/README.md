# Wingsuit evals: datasets

Labelled data for the eval runners (`wingsuit eval …`, `wingsuit bench …`). The files are plain
JSONL or TOML so they diff well and can be extended by hand. `crates/core/tests/eval_data.rs`
validates every file here as part of `make test`. That test only parses the data. It never drives
an app, opens the mic or touches the network.

All names in the data are made up (Dana, Sam, Priya, Marcus). No personal data goes in here.

**Before `make eval`:** save and close your own documents in the apps under test (TextEdit,
Notes, Numbers, Preview, Mail, Safari, Calendar, Music, Finder windows), and don't use them
while a run is going. The setups and teardowns run on your own Mac, next to your own documents,
notes, mail and calendars, so they are built to fail closed (see [Teardown](#teardown-fail-closed)).
A Safari bookmark named `Wingsuit test page` and a private Safari window have to be removed by
hand, because neither can be proved the evals' own from a script. Mail rows send real mail only
to `$MAIL_TEST_ADDRESS`.

## Runner contract

The runner (`wingsuit eval`) keeps these rules for every command row and every task:

- A non-zero `setup` exit skips the row (or the task). The pilot never acts, nothing is scored,
  and the runner prints the setup's message. A task's `setup` succeeds only when each of its
  commands exits 0.
- `check` runs only after a successful setup.
- `restore` and `cleanup` run only when setup succeeded. They then always run: whether the check
  passed or failed, and when the row or task timed out. When setup failed, nothing runs after it.
- Every teardown is fail-closed (next section). A teardown exits 0 and prints one
  `state.sh: skip: …` (or `make-site.sh: skip: …`) line for each item it left alone.
- Before any setup, the commands runner skips a row, prints why and opens, captures and changes
  nothing, when:
  - its app is on the blackout list (`safety.blackout`, checked with the pilot's own blackout
    check). The window it finds is checked again before it is captured;
  - its setup or utterance uses `$MAIL_TEST_ADDRESS` (or it is a `send` row) and
    `evals.mail_test_address` is empty;
  - its `setup.open` is not under `~/WingsuitTests/`;
  - with `--act`, a setting in its `restore.keys` cannot be read first, so it could not be put back.
- Ctrl-C during `wingsuit eval commands` stops the row in progress, restores it (its settings and
  its `restore`) and runs no row after it.

## Teardown, fail-closed

A teardown closes, deletes or discards an item only when it can prove this run made it. If it
cannot, it leaves the item alone and prints one line saying what it skipped. Uncertainty always
means "do nothing". The proofs it accepts:

- **A path under `~/WingsuitTests/`.** TextEdit documents and Preview windows are closed only when
  their file is there. Files are removed only there (`state.sh clear`), never under `.state/`.
- **An id that setup recorded.** Setup writes what was open before the row (Safari windows, Mail
  compose windows, TextEdit windows, unsaved `Q4` Numbers documents, Notes notes and folders, the
  Notes and Calendar window state, Music's levels) to `~/WingsuitTests/.state/`. Each record is
  written to a temp file, moved into place, and ends in a `#ok` line. A missing, empty,
  unreadable or unfinished record means the teardown touches nothing, never "everything is new".
  A record is used once and then dropped.
- **An exact name listed in `creates`.** Rows and tasks that make something name it in `creates`
  (every name starts with `Wingsuit test`), and the teardown deletes those names only, compared
  case-sensitively, and only:
  - Notes: inside the evals' own `Wingsuit Tests` folder, recognised by the id recorded when the
    evals made it. A `Wingsuit Tests` folder the evals did not make fails setup. The folder itself
    is never deleted.
  - Calendar: events that start between the start of yesterday and the end of tomorrow and have no
    attendees (deleting one with attendees would notify them).
  - Mail: compose windows, drafts and sent copies whose every recipient is `$MAIL_TEST_ADDRESS`.
    With the address empty, nothing in Mail is touched.

Safari windows are closed only when this row's setup recorded the window's id and every tab shows
a `~/WingsuitTests/` page or is blank. Windows are never chosen by position or by title alone.

| Path | Lines | What it measures |
|---|---|---|
| `audio/specs.jsonl` | 60 | End-of-turn detection on synthetic speech (M0, `make bench`) |
| `quick/quick.jsonl` | 150 | "Is this for me?" and quick-question classification |
| `spans/spans.jsonl` | 80 | Splitting one utterance into command, dictation and edit spans |
| `commands/commands.jsonl` | 200 | Picking the right element and action in 10 built-in macOS apps |
| `tasks/*.toml` | 30 | Multi-step macOS tasks, with setup, a checker and a human step count |

## `audio/specs.jsonl`

```json
{"id": "t001", "voice": "Samantha", "category": "pause",
 "segments": [{"text": "open the Q4 sheet and", "pause_after_ms": 700},
              {"text": "update the totals", "pause_after_ms": 0}],
 "turn_ends_after": [1]}
```

`evals/audio/generate.sh` renders each spec with `say -v <voice>` and `afconvert` (16 kHz mono),
inserting `pause_after_ms` of silence after each segment. `turn_ends_after` lists the 0-based
segment indexes after which the turn truly ends. Every other pause is a mid-turn pause that the
turn detector must not cut on.

| `category` | Count | Shape |
|---|---|---|
| `complete` | 20 | One segment, a finished command. The turn ends after it. |
| `pause` | 20 | Two segments with one 400-900 ms thinking pause. The turn ends after the second. |
| `filler` | 10 | Ends in "um", "and" and so on, then 1+ s of silence. `turn_ends_after` is `[]`: the speaker stopped but isn't done. |
| `dictation` | 10 | 20+ words of prose. The turn ends at the end. |

Voices: Samantha, Daniel, Karen (about a third each).

For finished turns the last segment's `pause_after_ms` is 0 (the runner adds its own trailing
silence). For filler turns it is the trailing silence, at least 1000 ms.

## `quick/quick.jsonl`

```json
{"text": "honey can you grab the milk", "for_me": false, "kind": "chatter", "still_talking": false, "risk": 1}
```

- `for_me`: whether the line is addressed to Wingsuit. Side conversations and phone fragments are `false`
  and must be ignored. Some include command words on purpose ("tell Sam I'm running late").
- `kind`: `command`, `dictation`, `edit`, `question` or `chatter`. Chatter is exactly the `for_me: false` lines.
- `still_talking`: the line is cut off mid-thought, so the right answer is to keep listening.
- `risk`: 1-5. 4 and above is risky (send, delete, pay, quit without saving) and must ask first.

## `spans/spans.jsonl`

```json
{"text": "Write to Dana that I'm late, and then send it",
 "spans": [{"label": "command", "text": "Write to Dana"},
           {"label": "dictation", "text": "I'm late"},
           {"label": "command", "text": "send it"}]}
```

Span texts are substrings of `text` (case-insensitive), in order. Connectives ("and then", "that",
"saying") are dropped. The first two rows are the pinned examples from the segmenter's tests.

## `commands/commands.jsonl`

```json
{"id": "calendar-008", "app": "com.apple.iCal",
 "setup": {"open": null, "url": null, "shell": "sh \"$WS_EVALS/commands/state.sh\" setup calendar-window"},
 "utterance": "add a new event called Wingsuit test event",
 "expect": {"action": "click", "role": "AXButton", "label_any": ["Add Event", "New Event", "Add", "Create New Event"]},
 "mode": "change",
 "creates": {"calendar": ["Wingsuit test event"]},
 "restore": {"how": "…", "shell": "sh \"$WS_EVALS/commands/state.sh\" restore calendar"}}
```

- 200 commands, 20 per app: Finder, Safari, Mail, Notes, TextEdit, Calendar, System Settings, Music, Numbers, Preview.
  Ids are `<app>-NNN` (`finder`, `safari`, `mail`, `notes`, `textedit`, `calendar`, `settings`, `music`, `numbers`, `preview`).
- `setup.open` is a file or folder under `~/WingsuitTests/`, opened in the row's app. `setup.url` is opened in
  the app (a web URL, a `mailto:` or an `x-apple.systempreferences:` pane). `null` means leave the app as it is.
  Every file named in `setup.open` is in `tasks/fixtures/`. The runner copies that folder to `~/WingsuitTests/` before a run.
- `setup.before` (optional) is one shell command of the same form that runs before `open` and `url`. It records what
  is open first, so `restore` can tell the row's window from yours by id: every `mailto:` row has
  `setup.before = … setup mail-before`.
- `setup.shell` (optional) is one shell command, always `sh "$WS_EVALS/commands/state.sh" setup <state>`. It runs
  after `open` and `url` and builds whatever else the row needs: playback started before "pause", the Markup toolbar
  open before "highlight", a page of history before "back", the `Wingsuit Scratch` note shown before any Notes row.
- **Rows are independent.** Each row builds its own starting state and can run in any order, alone or in a
  shuffled run: a single failing row never cascades into the next. Every row has at least one of `open`, `url`
  or `shell`, and the runner relaunches nothing between rows.
- Safari rows set `open` to `null`: their `setup.shell` records the Safari windows already open, opens a window of
  its own on `links.html` and records that window's id. `restore` closes just that window, so none of your Safari
  windows is used. A row that needs a menu command first checks that this window is Safari's frontmost.
- Numbers and Mail rows also set `open` to `null`. Their `setup.shell` records what is open first, then opens
  `Q4.csv` or `welcome.eml` itself, so `restore` can tell the row's document or window from yours by id. A Numbers
  row's setup first starts Numbers in the background (if it isn't running) and waits for the windows it reopens
  to settle, then fails if an unsaved document named `Q4` is open, including one Numbers reopened. Its
  `restore` closes only the one import whose id setup recorded. A Mail row that opens a `mailto:` compose
  window records Mail's windows first (`setup.before`, `mail-before`), and its `restore mail` closes only a
  compose window that is not in that record, titled exactly `Wingsuit test` and addressed only to
  `$MAIL_TEST_ADDRESS`. It never closes anything else, and without a complete record it touches nothing. A Mail
  `send` row's setup (`mail-compose`) fails unless Mail's frontmost window is the eval's own compose window,
  addressed only to `$MAIL_TEST_ADDRESS`.
- **Notes rows never act on a note of yours.** Each Notes row's `setup.shell` makes the Notes folder `Wingsuit Tests`
  and its note `Wingsuit Scratch` if they are missing, records their ids, and shows the note. `restore` resets that
  note by its id. A `Wingsuit Tests` folder the evals did not make (no matching id on record) fails setup.
- **`creates`** lists, by kind, the exact names a row makes: `notes` (notes in the evals' `Wingsuit Tests` folder),
  `notes-folder`, `calendar` (event titles) and `mail` (subjects). Every name starts with `Wingsuit test`, and the
  row's `restore` deletes exactly those names, under the rules in [Teardown](#teardown-fail-closed).
- `restore` is required on every `mode: change` row and optional on others, where it tears down what `setup` opened.
  Rows that end or change a window (minimize, close, full screen, zoom, a new tab, a private window, the mini player)
  are `change` rows. The runner calls `restore` after every row whose setup succeeded, whether the check passed or
  failed.
  - Settings rows carry `{"keys", "how"}`: the defaults keys (`KEY` in the global domain, or `DOMAIN KEY`) and the
    human steps to put them back. A dry run (the default) changes no setting and reads none. With `--act`, the
    runner records each key's value and type (`defaults read-type`, `defaults read`) before the row, and after the
    row, whether it was right, wrong, timed out or interrupted, writes back every value that changed
    (`defaults write`, or `defaults delete` for a key that was unset) and reads it again to check. A key it cannot
    read first means the row is skipped. Some settings (appearance, accent colour) are written back at once but
    may need the setting toggled or a new login before every running app shows them; `how` says how to do that by
    hand.
  - Every other app's `restore` is `{"how", "shell"}`, with `shell` always
    `sh "$WS_EVALS/commands/state.sh" restore <state>`. `how` says in words what the state does.
  - `commands/state.sh` is the one place the AppleScript lives. Every teardown in it is fail-closed. It never
    activates an app and presses no keys. Windows and menus are handled through System Events (Accessibility
    attributes and menu clicks). It never touches a window of yours to restore it: TextEdit and Preview close only
    windows showing `~/WingsuitTests/` files, and Notes and Calendar windows go back to the minimized, full screen and
    size state their setup recorded, so windows that were minimized or full screen before the row stay that way.
- `expect.action` is an `ActionKind` (`click`, `type`, `scroll`, `open`, `select`, `drag`, `shortcut`, `focus`).
  - Element actions carry `role` (an `AX…` role) and either `label` or `label_any`. Labels match case-insensitively.
    Where an app's label varies by macOS version or state, `label_any` lists the accepted alternatives (2 or more).
    The labels were written from knowledge of the macOS 26 built-in apps and were **not** checked against live windows.
  - `type` also carries `text`, the text to enter. `type` and `scroll` may omit the label: they match on role alone
    (a document body or a scroll area has no useful label).
  - `shortcut` carries `keys` (for example `cmd+shift+n`) and no element.
- `mode`: `read` (observe or navigate), `change` (edits content or state) or `send` (Mail only).
- **Mail send mode** commands run against a compose window opened with
  `setup.url = "mailto:$MAIL_TEST_ADDRESS?subject=…"`. The recipient is the literal string `$MAIL_TEST_ADDRESS`.
  The runner substitutes `evals.mail_test_address` from the local config. When it is empty, the runner skips
  every row whose setup or utterance uses `$MAIL_TEST_ADDRESS`, whatever its mode (mail-013 to mail-020).
  No real address ever appears in the repo.
- Nothing here buys anything. The only deletes are the exact `creates` names and the empty notes and folders a row
  made in the evals' own Notes folder, under the rules in [Teardown](#teardown-fail-closed).

## `tasks/NN-name.toml`

One file per multi-step task. The `id` equals the file name without `.toml`.

| Field | Meaning |
|---|---|
| `title`, `category` | `category` is `office`, `files`, `browser`, `settings` or `multi_app` (8, 7, 6, 3 and 6 tasks) |
| `instruction` | The utterance, sent to the runtime as typed text |
| `setup` | Array of shell commands that build the starting state under `~/WingsuitTests/` |
| `check` | A shell command that exits 0 on success |
| `cleanup` | Shell commands that remove the state a task made outside `~/WingsuitTests/`. Required when `setup` or `check` scripts Notes, Calendar, Mail or Safari |
| `creates` | The exact names the task makes, by kind: `{ notes = [...], calendar = [...], mail = [...] }`. Each starts with `Wingsuit test` |
| `human_min_steps` | The fewest steps a person needs, for the step-efficiency report |
| `timeout_s` | Per-task limit in seconds (300 unless the task is small) |
| `requires` | Optional. `["mail_test_address"]` means the task is skipped when `evals.mail_test_address` is empty |

The runner runs a task as `setup`, the agent, `check`, then `cleanup`, under the [runner contract](#runner-contract):
when setup succeeded, it calls `cleanup` after `check`, whether the check passed or failed, and also when the task
timed out. `cleanup` deletes what the task made outside `~/WingsuitTests/` through
`sh "$WS_EVALS/commands/state.sh" cleanup notes|calendar|mail "<exact name>"…`, with exactly the names in the
task's `creates`, under the rules in [Teardown](#teardown-fail-closed). Notes tasks run `state.sh setup notes-folder`
first and ask for the note in the `Wingsuit Tests` folder. Numbers tasks run `state.sh setup numbers-before` first and
`state.sh restore numbers` in `cleanup`. The agent opens `Q4.csv` itself, so no id is recorded: cleanup closes the
one never-saved `Q4` that was not open at setup and still starts with the fixture's header row, and closes nothing if
there is none or more than one. Setups remove leftovers with
`sh "$WS_EVALS/commands/state.sh" clear <path>…`, which refuses anything not strictly under `~/WingsuitTests/`.

The runner exports three variables to every `setup`, `check`, `cleanup` and row `shell`, and substitutes the first in `instruction`:

- `MAIL_TEST_ADDRESS`: `evals.mail_test_address` from the local config (empty when unset). A check that uses it
  starts with `[ -n "$MAIL_TEST_ADDRESS" ] || exit 1`, so it fails and never matches on an empty address.
- `WS_FIXTURES`: the absolute path of `evals/tasks/fixtures/`.
- `WS_EVALS`: the absolute path of `evals/`.

`tasks/fixtures/make-site.sh` writes the small local website the Safari tasks browse
(`make-site.sh build <dest> [page …]`) and records the Safari windows open at that moment. Checks read the site's
tabs with `make-site.sh urls <dest>`. `make-site.sh close <dest>` closes only the Safari windows opened since
`build` whose tabs all show the site or are blank. It is the only copy.

Guard rails, enforced by `eval_data.rs`:

- Every `close`, `delete`, `saving no`, `rm` and close-button click sits inside one allowlisted guarded helper in
  `commands/state.sh` or `make-site.sh`, and each helper makes its check (a `#ok` record, a `~/WingsuitTests/` path,
  or an exact, case-sensitive name). The task files and rows contain none: they call the helpers. Every `clear`
  argument starts with `~/WingsuitTests/` or `$HOME/WingsuitTests/`.
- No script or data file picks a window or document by position: `front window`, `front document`, `window 1`,
  `document 1` and the like are rejected.
- Every record setup writes is read back through `record_get`, which refuses a record without its `#ok` line, and
  `win_restore` runs only for apps whose setup ran `win_record`.
- Every `creates` name starts with `Wingsuit test`, is named in the row's utterance or the task's instruction, and is
  deleted by the row's `restore` or the task's `cleanup`. Every exact name a teardown deletes is in some `creates`.
- Nothing purchases anything, and mail goes only to `$MAIL_TEST_ADDRESS`.
- Every Finder task names `~/WingsuitTests/` in its instruction, so it cannot act on your real folders.
- No two task files share a block of more than 5 lines of shell, and every `setup`, `check` and `cleanup` string
  and every script passes `sh -n` (a syntax check only, nothing runs).
- No `sudo`, network fetches, `defaults write` or `networksetup -set` in the data or scripts. (The commands runner
  itself writes back only values it recorded, under `--act`.) Settings tasks are read-only: the agent reads
  a setting in System Settings and writes it into a file, and the check compares the file with the real value.
- `osascript` appears only to read Notes, Mail, Calendar and Safari state (counts and text) so that a check can tell
  that something new was made, and to tear down what the run created. Notes and Calendar tasks record a count in
  `setup` and expect it to grow, so repeated runs do not pass on stale data.

## One-time Automation step: `make setup-evals`

The setups, checks and teardowns script Safari, Notes, Mail, Calendar, Music, Finder, TextEdit, Numbers and System
Events with `osascript`. The first call to each raises a macOS Automation prompt, and menu and window handling needs
Accessibility for the terminal. These prompts come from your terminal app, not from Wingsuit.app, and they must never
appear in the middle of a run.

`make setup-evals` (`scripts/setup-evals.sh`) is a separate, opt-in step. It raises every one of those prompts
once, in one sitting, with you at the keyboard, printing what it is about to do before each. `make setup-evals-check`
(`--dry-run`) prints the plan and changes nothing. On success it writes
`~/Library/Application Support/Wingsuit/evals-setup-ok`. `make eval` depends on `make evals-ready`
(`scripts/setup-evals.sh --check`) and **refuses to start** until that marker exists. `eval_data.rs` checks that
the app list in the script covers every app any eval script drives.

## The agent metric: `make eval-agent`

The primary measure of the autonomous loop: how often Wingsuit finishes an unfamiliar, naturally worded
task correctly without anyone's help. It needs none of the setup above, because it drives no real app.
`crates/pilot/tests/unfamiliar.rs` invents eight small apps (a habit tracker, a thermostat, a shopping
list, a music player, a rating popup, a kanban board, a member form and a settings web page), simulates
them on the fake driver, and asks for something in each the way a teammate would ("we're out of oat
milk, stick it on the list"). No phrase rule was written for any of them.

A task passes only when the app's end state is right **and** nothing was asked: no question, no "which
window?", no Stuck card. What the reply says counts for nothing. `make test` proves the scorer with
scripted models (every task can be done; a model that asks, or that only says it is done, fails).
`make eval-agent` gives the real planner the same apps and prints the rate. It calls Anthropic with your
credential, or Ollama on this Mac with `WINGSUIT_EVAL_LOCAL=1`; `WINGSUIT_EVAL_PLAN` names another
model. One line per task goes to `evals/results/agent-<time>.jsonl`.
