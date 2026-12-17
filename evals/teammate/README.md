# The teammate suite

Tasks said the way a teammate says them ("oh and butter, stick it at the bottom of that grocery
doc n save"), run through `wingsuit do` and scored by what really changed.

```sh
scripts/qa-teammate.sh --preflight          # read-only: can this terminal see the desktop?
scripts/qa-teammate.sh --dry-run            # what would run
scripts/qa-teammate.sh                      # the whole suite
scripts/qa-teammate.sh --kind goal          # or --wording messy, --tag spotify, or task ids
scripts/qa-teammate.sh --tag team           # read two invoices, compare schedules, then write a third doc
scripts/qa-teammate.sh --tag role-fixture   # ten tasks from everyday and professional work
scripts/qa-teammate.sh --tag holdout       # four frozen requests scored separately
scripts/qa-teammate.sh --tag unseen        # five additional multi-step requests
scripts/qa-teammate.sh --tag fresh         # comparison, schedule amendments and staged copies
scripts/qa-teammate.sh --tag blind         # two independently written tasks
scripts/qa-teammate.sh s17-scroll-document  # verify actual downward movement in TextEdit
scripts/qa-teammate.sh m20-scroll-and-open  # verify both movement and a new Calculator window
scripts/qa-teammate.sh --fake               # tests the runner: fake desktop, stub wingsuit
scripts/qa-teammate.sh --self-test          # the hermetic tests, also part of `make test`
make eval-agent-real                        # eight unfamiliar requests on a core built from this tree
```

### Exercise the installed Ask panel

The runner can send the exact same requests through the native Ask field. Open
the signed app from `/Applications`, show the steps in Wingsuit and leave the
field empty. The AX driver checks the running binary, enters each instruction
once and reads the visible response. It refuses a draft, active job, paused
worker, manual approval or ambiguous receipt. The original task checks still
run separately. A file that looks right does not rescue a missing receipt.

Four additional requests live in `holdouts/` so the original groups stay fixed.
Run the ranking request last since its saved document may remain open in TextEdit
after inspection.

```sh
scripts/qa-teammate.sh --wingsuit "$PWD/scripts/qa_panel.py" --tasks evals/teammate/holdouts j01 k01
scripts/qa-teammate.sh --wingsuit "$PWD/scripts/qa_panel.py" --tasks evals/teammate/holdouts q02
scripts/qa-teammate.sh --wingsuit "$PWD/scripts/qa_panel.py" --tasks evals/teammate/holdouts q01
```

- **j01** asks for a revised print layout from two open notes. It checks the
  entire saved file, both source notes, and the open documents.
- **k01** revises a shared household balance using a new percentage split,
  checking the saved amount against the original bills and completed refunds.
- **q02** checks a constrained cutting plan, the amount wasted, Calculator
  opening and all three source notes.
- **q01** changes the selection rule, removes staff votes and checks the saved
  ranking, the output format and the untouched source notes.

These were blind at first submission. After a failure becomes visible to an
engineer, retain it and label further runs as regressions. Preserve the suite's
original instruction, independent checker, time budget and success criteria.

## Unfamiliar requests: the agent's primary metric on real apps

`unfamiliar/` holds eight requests of the kinds in the simulated eval (`make eval-agent`,
`crates/pilot/tests/unfamiliar.rs`), said the way people say them, in apps that work from the
background. No request names the file, the button or the menu: the agent has to look.

```sh
make eval-agent-real                                   # builds the core, runs all eight
make eval-agent-real TASKS="a04-zero-calculator"       # or some
QA_ASK_TRACES=/tmp/ws-traces make eval-agent-real      # keep each core's traces and logs
```

Each request goes through `scripts/qa_ask.py` instead of `wingsuit do`, because `do`, MCP and
agent clients take the rules-first path, while the Ask panel's path is the agent's. The driver
starts a fresh core (`wingsuit run`) with a temporary `WINGSUIT_HOME` and a copy of your
config set to `models.stt = "apple"`: Voxtral loads about 9 GB as a core starts, and nothing
here uses the mic. It talks to the core over the shell socket like Wingsuit.app, sends the
request once as typed text and reads the bar and panel until the request finishes, asks or
fails. It answers nothing: a question, a pause or a consent request counts as asked, which
fails the task. A soft-confirm countdown runs out by itself, as it does when you let it. The
driver has no mic, speaks nothing and leaves OCR requests unanswered. The core and its
cua-driver stop with the task.

| ID | Request | What the check verifies |
|---|---|---|
| `a01-tick-off-run` | went for my run this morning, tick it off and save it | The saved checklist has Run ticked and every other line unchanged. |
| `a02-warmer-living-room` | it's freezing in the living room, turn the heat up a couple degrees and save | The saved heating list says 20°C for the living room, the other rooms unchanged. |
| `a03-oat-milk` | we're out of oat milk, put it on the list and save it | The saved list gains `- [ ] oat milk` in the list's own format. |
| `a04-zero-calculator` | the calculator's still showing some old number, zero it out | Calculator's display, read through Accessibility, went from 7429 to 0. |
| `a05-grocery-spend` | how much did i spend on groceries this week? | The answer is 47.30 (three grocery lines of five) and the receipts are untouched. |
| `a06-acme-to-done` | the acme invoice is all wrapped up, move it over to done | The invoice is in `Done` byte for byte, and nothing else moved. |
| `a07-add-dana` | add Dana Reyes as a member, her address is dana@reyes.studio, then save it | The saved CSV gains her row in its own column order. |
| `a08-basic-calculator` | i only need to add up some receipts, get rid of all the science buttons | Calculator is back in Basic mode. Cleanup puts back the mode you had. |

Preview is left out on purpose. On macOS 26 a background press on its Go and Tools menu items
returns success and does nothing, so a Preview request would measure the menu, not the agent.

## Reading results

Each task writes one line to `evals/teammate/results/<timestamp>.jsonl` (gitignored).
The summary groups pass rates, median time and p95 by task kind and wording. Rates
include passes and failures only. The runner exits with 1 on a failure or runner error.

- `status` is `pass`, `fail`, `skip` or `error`. A pass requires a successful check,
  an on-time zero exit from Wingsuit and confirmed cleanup.
- `reported_success` is true when Wingsuit exits 0 on time and returns one or more
  JSON outcomes, all `done` or `answered`. A dry-run preview makes no completion claim.
- `check_ok` records the check's verdict when available. The check should exit 0 for a
  match or 1 for a mismatch. Exit 75 skips an unavailable check. Other exits indicate
  a runner error. Missing or empty checks are rejected before setup.
- `false_success` is true when an independent check contradicts a reported success.
  These tasks still count as failures. The summary lists the claim and the failed
  check together and gives the count out of all independently checked success reports.
  Timeouts, nonzero Wingsuit exits, skips, setup or cleanup failures, unavailable
  checks and tasks tagged `self-report` are excluded from both counts.

Use `last`, `outcomes`, `wall_s`, `wingsuit_exit` and `reason` to investigate a mismatch.
For a repeatable check of the runner itself, run `scripts/qa-teammate.sh --fake --tag role-fixture`
and repeat with `QA_STUB=noop`. The first stub performs the work on the fake desktop.
The second claims completion without doing it and should yield ten false successes.
These runs measure the checks. Live performance requires a separate desktop run.

## Role fixtures

| ID | What the check verifies |
|---|---|
| `r01-design-brief` | A designer's backup matches the original brief in a separate file. |
| `r02-retest-checklist` | A QA checklist contains only the unfinished actions from triage. |
| `r03-startup-regression` | An engineer's answer gives the old and new cold start times in order. |
| `r04-packing-and-calculator` | The saved packing list includes sunscreen and Calculator opens. |
| `r05-ceo-runway` | The selected hiring scenario meets the board's runway floor using existing cash. |
| `r06-founder-launchbook` | The saved handoff preserves the previous text and pairs both commitments with owners and deadlines. |
| `r07-ops-closeout` | The saved closeout adds actual expenses from three ledgers and preserves the source files. |
| `r08-checkpoint-reload` | The answer identifies the first bad reload in a game tester's notes, with the expected and actual checkpoints in order. |
| `r09-palette-export` | The JPEG keeps the source dimensions and approximate colors. The original PNG stays byte-for-byte intact. |
| `r10-door-list` | The saved roster lists each confirmed guest once in surname order, with no status labels or extra lines. |

The checkpoint task tests reading a playtest log. It does not run a game.
The export check uses macOS `sips` to decode both files and compares eight color
samples with a tolerance for JPEG compression. It checks for a recognizable copy
and does not measure fine image quality.

## Generalization checks

Record the installed build ID, exact prompts and checks before each run. Preserve failures and skips alongside any reruns. The first attempt on a new set measures transfer. Once the developer has inspected a failure, subsequent attempts measure regression coverage. Keep case-specific logic in the checks. Do not give the product example answers or let it see the harness.

The file checks read the actual outputs and compare the sources with their initial contents. The Finder case checks the newly revealed folder, the entire list of selected files and each copy's identity and bytes. The extra app checks require both the right answer and the new app window. A successful model response alone cannot pass these cases.

## Before a real run

- Keep the Mac unlocked. A locked session can list windows while withholding their Accessibility elements. Preflight and live setup now report a locked screen before opening any test documents.
- Run from a regular desktop with the test apps on the current Space. The runner verifies the window ID, document URL and saved state through Accessibility. An off-screen window still counts when checking for collisions, but it cannot establish readiness.
- Wingsuit.app open (the tasks then go through it, where you can stop them). Without it
  `wingsuit do` runs headless and refuses risky steps. Which binary: `--wingsuit PATH`,
  `$WINGSUIT_BIN`, `wingsuit` on PATH, the app's, then `target/release/wingsuit`.
- Accessibility and Screen Recording for the terminal that runs the suite (cua-driver runs as
  `mcp --direct`, on the terminal's own grants).
- Close your TextEdit, Finder, Preview and Calculator windows. A task that could touch one of
  yours is skipped instead.
- Leave Spotify paused. Its tasks skip while it is playing.
- Network for the Safari tasks (example.com and Wikipedia only).

## Safety

Task scripts touch the Mac only through `qa` (`helpers/desk.py`), and a test enforces it.

- Files live in `~/WingsuitTests/`. `qa claim` refuses a name that exists and the suite did not
  make; `qa drop` removes claimed names only.
- Windows are closed only when they are new since the task recorded the app's windows and are
  titled after a claimed file (or are blank). No record, nothing closed.
- TextEdit and Preview are launched before their windows are counted, so a restored draft is seen
  and the task skips.
- For TextEdit, the runner remembers each claimed document's process and window IDs. It waits for two consistent observations of closure before removing a fixture. An ambiguous close leaves the file intact. The scroll task also checks the file identity, contents and visible character range or scrollbar.
- The only menu items pressed are Spotify's Volume Up, Volume Down and Shuffle, Safari's New
  Window, and Calculator's Basic, Scientific and Programmer modes. A task that changes
  Calculator's mode saves yours first (`qa radio-save`) and puts it back (`qa radio-restore`).
  Nothing plays, sends, deletes or changes a system setting.
- In a Calculator window of its own, a task may press digits and Clear (`qa keypad`) and read
  the number shown (`qa display`). Never in one of yours.
- Safari tasks work in a window they open, not among your tabs.

Not covered by cleanup: anything Wingsuit makes outside `~/WingsuitTests/` or under a name the
task did not claim. It stays where it is; new names left in `~/WingsuitTests/` are listed after the run
and in the record's `leftovers`.

## A task file

The fields of `evals/tasks/*.toml`, plus:

| Field | Meaning |
|---|---|
| `kind` | `simple` (one action or answer), `multi` (two to four), `goal` (longer) |
| `wording` | `plain`, `casual`, `indirect` or `messy` |
| `tags` | For `--tag`. `self-report` marks a check that trusts what Wingsuit says it pressed |
| `cleanup` | Always present. Runs whenever setup succeeded, also after a timeout or Ctrl-C |
| `check_grace_s` | How long the check is retried while an app saves (default 5) |
| `fake_solve`, `fake_answer`, `fake_did` | The finished work on the fake desktop |

In every script `$T` is `~/WingsuitTests` and `qa` is the helper. A setup that runs `qa skip` (or
any guard that fails closed, exit 75) records a skip. Any other failure records an error.

Every task must pass in `--fake` when its `fake_solve` runs and fail when it does not, so no
check can pass without the work.

`qa answer-has` reads only words meant for you: an `answer` field in `wingsuit do --json`, the
label or reason of a finished line that pressed nothing, and plain text lines. Never the echoed
instruction.
