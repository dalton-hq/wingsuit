# Wingsuit benchmarks

How well can an agent use a Mac when someone asks for help in everyday language? Wingsuit includes **531 cases** covering speech, intent, interface actions and tasks with independently checked outcomes.

[Browse the case index](cases.jsonl) · [Download JSONL](cases.jsonl?raw=1) · [Read the evaluation guide](../evals/README.md)

## What's in the collection

| Suite | Cases | What a case tests |
| --- | ---: | --- |
| [Speech](../evals/audio/specs.jsonl) | 60 | Does a pause mean the speaker has finished? Each specification gives the words, pause lengths and true turn boundaries. |
| [Intent](../evals/quick/quick.jsonl) | 150 | Is someone addressing the assistant? Labels also cover intent, risk and unfinished speech. |
| [Commands](../evals/commands/commands.jsonl) | 200 | Which control and action match the request? These labels come from the retired picker evaluation. |
| [Mac tasks](../evals/tasks) | 30 | Can the agent complete a sequence of steps in an app? Each task includes setup and a check. |
| [Teammate requests](../evals/teammate/README.md) | 91 | Can the agent work out a casually worded goal and leave the right result? Includes 8 unfamiliar requests and 5 files in the holdouts directory. |

These counts describe test cases. The suites measure different abilities, so report scores separately. The [eight simulated apps](../crates/pilot/tests/unfamiliar.rs) are an additional way to test the agent loop and are outside the file counts above.

## Try a task

> we're out of oat milk, put it on the list and save it

The [shopping list task](../evals/teammate/unfamiliar/a03-oat-milk.toml) checks the saved list for the new item and verifies the existing entries. A completion message alone earns no credit.

To exercise the teammate runner on a fake desktop with a stub agent, run the following from the repository root.

```sh
scripts/qa-teammate.sh --self-test
```

To measure a real local planner against the simulated apps, use a running Ollama instance with the model installed and the [build prerequisites](../README.md#quick-start).

```sh
WINGSUIT_EVAL_LOCAL=1 WINGSUIT_EVAL_PLAN=qwen3.5:4b make eval-agent
```

For tests that operate real apps, read the [setup and cleanup instructions](../evals/README.md) first. Those tests can edit documents and send mail to a configured test address.

## Use the data

Each [JSONL](cases.jsonl) row contains the suite, case ID, request text, source path and any original task tags. Follow the source path for the labels, app state or checker. Speech segments are joined for browsing. Quick IDs refer to source line numbers. Pin a Git commit when comparing runs.

The index contains evaluation prompts. A planner fine-tune needs observations paired with verified actions. Keep evaluation requests and close paraphrases out of training, especially the holdout and blind groups. Use separate examples for training and reserve new unseen tasks for the final comparison.

To regenerate the index from a clean checkout with Python 3.11 or later, run the following from the repository root.

```sh
python3 benchmarks/catalog.py > benchmarks/cases.jsonl
```

## Share results

Report the commit, model tag and quantization, hardware, runner, settings and number of attempts. Separate simulated and real-app runs. Include passes, failures, skips, errors and false success reports. Review any examples for private content before sharing. See [how teammate outcomes are scored](../evals/teammate/README.md#reading-results) and [earlier speed and accuracy measurements](../docs/research/2026-12-16-speed-and-accuracy.md).
