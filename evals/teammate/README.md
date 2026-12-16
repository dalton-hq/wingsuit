# The teammate suite

46 tasks said the way a teammate says them ("oh and butter, stick it at the bottom of that grocery
doc n save"), run through `wingsuit do` and scored by what really changed.

```sh
scripts/qa-teammate.sh --preflight          # read-only: can this terminal see the desktop?
scripts/qa-teammate.sh --dry-run            # what would run
scripts/qa-teammate.sh                      # the whole suite
scripts/qa-teammate.sh --kind goal          # or --wording messy, --tag spotify, or task ids
scripts/qa-teammate.sh --fake               # tests the runner: fake desktop, stub wingsuit
scripts/qa-teammate.sh --self-test          # the hermetic tests, also part of `make test`
```

Results go to `evals/teammate/results/<timestamp>.jsonl` (gitignored), one line per task as it
finishes: `status` (pass, fail, skip, error), `wall_s`, `last` (the answer, else the last step or
error), `outcomes`. The summary shows pass rate, median and p95 by kind and by wording. Skips are
left out of the rates. The exit status is 1 if anything failed or a setup broke.

## Before a real run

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
- The only menu items pressed are Spotify's Volume Up, Volume Down and Shuffle, and Safari's New
  Window. Nothing plays, sends, deletes or changes a system setting.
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
