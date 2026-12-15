# Wingsuit evals: datasets

Labelled data for the eval runners (`wingsuit eval …`, `wingsuit bench …`). The files are plain
JSONL or TOML so they diff well and can be extended by hand. `crates/core/tests/eval_data.rs`
validates every file here as part of `make test`. That test only parses the data. It never drives
an app, opens the mic or touches the network.

All names in the data are made up (Dana, Sam, Priya, Marcus). No personal data goes in here.

**Before `make eval`:** save and close your own documents in the apps under test (TextEdit,
Notes, Numbers, Preview, Mail, Safari, Calendar, Music, Finder windows), and don't use them
while a run is going. Setup, restore and cleanup touch only what the evals create: files under
`~/WingsuitTests/`, items named `Wingsuit test…`, the imported `Q4` spreadsheet that has no
file on disk, and untitled TextEdit documents that weren't open before the row. A Safari
bookmark named `Wingsuit test page` has to be removed by hand, because Safari has no bookmark
scripting. Mail rows send real mail only to `$MAIL_TEST_ADDRESS`.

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
{"id": "mail-009", "app": "com.apple.mail",
 "setup": {"open": "~/WingsuitTests/welcome.eml", "url": null},
 "utterance": "click reply",
 "expect": {"action": "click", "role": "AXButton", "label": "Reply"},
 "mode": "read"}
```

- 200 commands, 20 per app: Finder, Safari, Mail, Notes, TextEdit, Calendar, System Settings, Music, Numbers, Preview.
  Ids are `<app>-NNN` (`finder`, `safari`, `mail`, `notes`, `textedit`, `calendar`, `settings`, `music`, `numbers`, `preview`).
- `setup.open` is a file or folder under `~/WingsuitTests/`, opened in the row's app. `setup.url` is opened in
  the app (a web URL, a `mailto:` or an `x-apple.systempreferences:` pane). `null` means leave the app as it is.
  Every file named in `setup.open` is in `tasks/fixtures/`. The runner copies that folder to `~/WingsuitTests/` before a run.
- `setup.shell` (optional) is one shell command, always `sh "$WS_EVALS/commands/state.sh" setup <state>`. It runs
  after `open` and `url` and builds whatever else the row needs: playback started before "pause", the Markup toolbar
  open before "highlight", a page of history before "back", the `Wingsuit Scratch` note shown before any Notes row.
- **Rows are independent.** Each row builds its own starting state and can run in any order, alone or in a
  shuffled run: a single failing row never cascades into the next. Every row has at least one of `open`, `url`
  or `shell`, and the runner relaunches nothing between rows.
- Safari rows set `open` to `null`: their `setup.shell` opens a window of its own on `links.html`, and `restore`
  closes just that window, so none of your Safari windows is used.
- **Notes rows never act on a note of yours.** Each Notes row's `setup.shell` creates the note `Wingsuit Scratch` in
  the Notes folder `Wingsuit Tests` if it is missing, and shows it. `restore` resets it.
- **Everything Wingsuit creates is named `Wingsuit test …`** (notes, folders, calendar events, mail subjects, the
  Safari page title), so teardown can delete by that name and never touches anything else. The scratch note and
  its folder are the one exception, and they live under the folder `Wingsuit Tests`.
- `restore` is required on every `mode: change` row and optional on others, where it tears down what `setup` opened.
  Rows that end or change a window (minimize, close, full screen, zoom, a new tab, a private window, the mini player)
  are `change` rows. The runner calls `restore` after the row whether it passed or failed.
  - Settings rows carry `{"keys", "how"}`: the defaults keys to read with `defaults read` before the row and compare
    afterwards, and the human steps to put it back. The runner reports a difference and does not write settings.
  - Every other app's `restore` is `{"how", "shell"}`, with `shell` always
    `sh "$WS_EVALS/commands/state.sh" restore <state>`. `how` says in words what the state does.
  - `commands/state.sh` is the one place the AppleScript lives. It deletes only `Wingsuit test` items, never activates
    an app, presses no keys, and leaves windows that were minimized or full screen before the row as they were.
    Windows and menus are handled through System Events (Accessibility attributes and menu clicks).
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
  The runner substitutes `evals.mail_test_address` from the local config, and skips these rows when it is empty.
  No real address ever appears in the repo.
- Nothing here buys anything. The only deletes are of `Wingsuit test` items and the scratch state described above.

## `tasks/NN-name.toml`

One file per multi-step task. The `id` equals the file name without `.toml`.

| Field | Meaning |
|---|---|
| `title`, `category` | `category` is `office`, `files`, `browser`, `settings` or `multi_app` (8, 7, 6, 3 and 6 tasks) |
| `instruction` | The utterance, sent to the runtime as typed text |
| `setup` | Array of shell commands that build the starting state under `~/WingsuitTests/` |
| `check` | A shell command that exits 0 on success |
| `cleanup` | A shell command that removes the state a task made outside `~/WingsuitTests/`. Required when `setup` or `check` scripts Notes, Calendar, Mail or Safari |
| `human_min_steps` | The fewest steps a person needs, for the step-efficiency report |
| `timeout_s` | Per-task limit in seconds (300 unless the task is small) |
| `requires` | Optional. `["mail_test_address"]` means the task is skipped when `evals.mail_test_address` is empty |

The runner runs a task as `setup`, the agent, `check`, then `cleanup`. It calls `cleanup` after `check`,
whether the check passed or failed, and also when the task timed out. `cleanup` deletes only items named `Wingsuit test …`
(notes, calendar events, mail drafts and sent copies, Safari tabs of the local test site), by name and never
by position, so it cannot touch anything of yours. Tasks name what they create `Wingsuit test …` for that reason.

The runner exports three variables to every `setup`, `check`, `cleanup` and row `shell`, and substitutes the first in `instruction`:

- `MAIL_TEST_ADDRESS`: `evals.mail_test_address` from the local config (empty when unset). A check that uses it
  starts with `[ -n "$MAIL_TEST_ADDRESS" ] || exit 1`, so it fails and never matches on an empty address.
- `WS_FIXTURES`: the absolute path of `evals/tasks/fixtures/`.
- `WS_EVALS`: the absolute path of `evals/`.

`tasks/fixtures/make-site.sh` writes the small local website the Safari tasks browse
(`make-site.sh build <dest> [page …]`) and closes its Safari tabs (`make-site.sh close <dest>`). It is the only copy.

Guard rails, enforced by `eval_data.rs`:

- Setup, check and cleanup commands only touch `~/WingsuitTests/`: every `rm` argument starts with
  `~/WingsuitTests/` or `$HOME/WingsuitTests/`, and every AppleScript `delete` names a `Wingsuit` item. They never purchase
  anything, never delete anywhere else, and send mail only to `$MAIL_TEST_ADDRESS`.
- Every Finder task names `~/WingsuitTests/` in its instruction, so it cannot act on your real folders.
- No two task files share a block of more than 5 lines of shell, and every `setup`, `check` and `cleanup` string
  and every script passes `sh -n` (a syntax check only, nothing runs).
- No `sudo`, network fetches, `defaults write` or `networksetup -set`. Settings tasks are read-only: the agent reads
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
