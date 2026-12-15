# Wingsuit evals: datasets

Labelled data for the eval runners (`wingsuit eval …`, `wingsuit bench …`). The files are plain
JSONL or TOML so they diff well and can be extended by hand. `crates/core/tests/eval_data.rs`
validates every file here as part of `make test`. That test only parses the data. It never drives
an app, opens the mic or touches the network.

All names in the data are made up (Dana, Sam, Priya, Marcus). No personal data goes in here.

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
{"id": "mail-001", "app": "com.apple.mail",
 "setup": {"open": "~/WingsuitTests/draft.eml", "url": null},
 "utterance": "click reply",
 "expect": {"action": "click", "role": "AXButton", "label": "Reply"},
 "mode": "read"}
```

- 200 commands, 20 per app: Finder, Safari, Mail, Notes, TextEdit, Calendar, System Settings, Music, Numbers, Preview.
- `expect.label` is matched case-insensitively. Where an app's label varies by macOS version or state,
  `expect.label_any` lists the accepted alternatives instead.
- `mode`: `read` (observe or navigate only), `change` (edits app state) or `send` (Mail only).
- Send-mode Mail commands refer to the recipient as the literal string `"$MAIL_TEST_ADDRESS"`. The runner
  substitutes `evals.mail_test_address` from the user's local config. Real addresses never go in the repo,
  and the runner skips send-mode commands when the setting is empty.
- Every `change`-mode System Settings entry carries `"restore": {"keys": "...", "how": "..."}`, which the runner uses to put the setting back.
- Nothing here buys anything. Setup paths are under `~/WingsuitTests/`.

## `tasks/NN-name.toml`

One file per multi-step task: `id`, `title`, `category` (`office`, `files`, `browser`, `settings`,
`multi_app`), `setup` (shell commands that create files under `~/WingsuitTests/`), `instruction`
(the utterance), `check` (a shell command that exits 0 on success), `human_min_steps`, `timeout_s`
(default 300). Seed documents live in `tasks/fixtures/`.

Guard rails: setup and check commands only touch `~/WingsuitTests/`. They never purchase anything, never
delete outside that folder and never send mail except to `$MAIL_TEST_ADDRESS`. Settings tasks are read-only.
