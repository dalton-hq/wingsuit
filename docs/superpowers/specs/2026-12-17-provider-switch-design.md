# One provider switch for models (Settings › Models and safety)

Date: 2026-12-17. Status: built. The decisions made while building it, and the problems the final review left open, are in [2026-12-17-provider-switch-decisions.md](2026-12-17-provider-switch-decisions.md).

## Why

The user asked for model and provider choice to be easier in Settings. Today it is hard:

- The provider (Claude or Ollama on this Mac) is set on another page (General), with two checkboxes that work only in order: "Use Claude for hard steps?" first, or "Local only" stays locked.
- Only the planner has a Claude dropdown. The other five model ids are typed by hand, and four of them sit in Advanced between the confidence sliders.
- Nothing says which provider is running. Without a Claude sign-in, Wingsuit quietly runs on Ollama even when the user chose Claude.
- The core can already see the Claude sign-in (offline) and ask Ollama what is installed (the doctor does), but Settings shows neither.

## Goals

- One switch picks the provider for all three LLM jobs (Writing, Plans, Deep think).
- Each job picks its model from a list. No typing unless the user wants a model that isn't listed.
- The page says whether the chosen provider works right now, and what to do if it doesn't.
- Choosing Claude asks for consent right there, with the same words as the consent card.

## Non-goals

- A provider per job (approach B below). The router already supports it (`LlmRouter::uses_cloud_for`), so it can come later.
- Changing speech, end of turn, quick questions or the picker. They stay as they are, in their own group.
- Pulling Ollama models from Settings, or starting Ollama. Settings says what to run; the user runs it.
- New model presets, or new config keys.

## Anti-goals (a failure even if it works)

- Anything reaching the cloud without consent, or the network in local-only mode. The Ollama lookup is loopback only. Before consent the sign-in check is offline and never runs `ant`. After consent it runs only the lookup Wingsuit already runs on every settings change.
- A click that looks like it switched to Claude while Wingsuit still runs on Ollama, with nothing on the page saying so.
- Stealing focus. Settings stays a normal window the user opened; nothing else is raised.

## Constraints

- Every config key keeps exactly one control, and every control appears on a page once (`SettingsTests` "every control maps to a config key").
- The core owns `config.toml`. The app changes it only through `settings.set` and `ui.consent`. Core rules stay as they are: `local_only` can turn off only after consent; withdrawing consent turns `local_only` back on; cloud slots must be `claude-…` ids.
- Wire changes go in `crates/proto` and `shell/Sources/Core/Proto.swift` together, with shared fixtures in `proto/fixtures/` that both sides round-trip.
- Hermetic tests: the core test fakes Ollama with `wiremock` on loopback. No real Ollama, no network.
- TDD on both sides. Swift builds only through `make -C shell …`.

## Approaches

- **A. One provider switch (picked by the user).** One "On this Mac | Claude" switch at the top of Models and safety, three model dropdowns that list the chosen provider's models, and a status line. Needs one small request and report between the app and the core, so the lists can show what Ollama has installed and the status can show the Claude sign-in.
- **B. A provider per job.** Each job gets its own switch, so deep-think screenshots could stay on this Mac while plans use Claude. Needs new config keys, per-job consent rules and a migration, about twice the work. Deferred.
- **C. Rearrange only, no core change.** Same layout as A, but the Ollama lists can't show what is installed and the page can't tell the user they aren't signed in. Dropped: those two gaps are the main pain.

## Design

### Layout

The Models and safety page gets a new first group. The old "Models" group keeps its four rows under a new heading.

```
Provider and models
  Provider       Runs writing, plans and deep think   [ On this Mac | Claude ]
                                                        ● Nothing leaves this Mac · Ollama has 3 models
  Writing        Short text typed into fields         [ qwen3.5:9b                         ⌄ ]
  Plans          Splits requests, helps when unsure   [ qwen3.5:9b                         ⌄ ]
  Deep think     Reads the screen when stuck          [ Holo-3.1-9B-GGUF:Q4_K_M · vision   ⌄ ]

Speech and picker
  Speech to text · End of turn · Quick questions · Picker endpoint   (unchanged)

Safety and privacy   (unchanged)

Advanced
  Picker model · Quick questions model · Picker timeout · Act without asking ·
  Act on changes · Risky from score · Ollama address
```

- "Local planner" and "Cloud planner" leave the old Models group. "Writing", "Deep think", "Local writing" and "Local deep think" leave Advanced. "Ollama" in Advanced becomes "Ollama address" ("Where local models run, on this Mac").
- General › Privacy loses "Local only" (it is now the switch). It keeps "Use Claude for hard steps?", the place to withdraw consent.

### The switch

`privacy.local_only` becomes the switch: on is "On this Mac", off is "Claude". It replaces the General checkbox, so the key still has one control.

| The user picks | State | What happens |
|---|---|---|
| On this Mac | Claude now | `settings.set privacy.local_only = true`. Consent stays, so going back is one click. |
| Claude | consent given | `settings.set privacy.local_only = false`. |
| Claude | no consent | Nothing is sent yet. The inline consent prompt opens under the switch (below). |

- The switch shows the saved state only. It flips to Claude when the core's snapshot says `local_only = false`, never on the click alone.
- The app routes a `ui.consent` from Settings through `AppController.answerConsent`, so a pending consent card on the pill closes too.
- If the core refuses "On this Mac" because the picker, quick-questions or Ollama address isn't on this Mac (allowed while on Claude), the switch stays on Claude and the bar says which address, as the old checkbox did. No core rule changes. (Builder's call, from the review.)

### The inline consent prompt

A small state machine under the switch. It lives in the app only and opens when the user picks Claude without consent.

| Prompt | Shows | Buttons |
|---|---|---|
| Ask (report says `found` or `ready`) | The consent question and details (`ConsentCopy`) | "Stay local", "Use Claude" |
| Sign in (report says `signed_out`) | "Sign in to Claude first: run ant auth login in Terminal." | "Stay local", "Check again" |
| Checking (after "Use Claude") | "Checking your Claude sign-in…" | none |
| Failed (the answer to the post-consent report is not `ready`, and consent is still off) | "Your Claude sign-in didn't work. Run ant auth login in Terminal, then try again." | "Stay local", "Try again" |
| Away (the core was away when the button was pressed, or went away before it answered) | "Not connected to the core. Try again once it's back." | "Stay local", "Try again" |

- "Use Claude" and "Try again" send `ui.consent { cloud: true }`, then a `models.request`. The prompt shows Checking.
- Success is the snapshot with `local_only = false`. The switch flips and the prompt closes.
- Failure is the report that answers that `models.request` (matched by its `id`). The core refuses consent without credentials, as today, and puts "Sign in first: run ant auth login." on the bar too.
- "Check again" sends only a `models.request`. Before consent the core may not run `ant`, so it can only look again offline.
- "Stay local" sends `ui.consent { cloud: false }` and closes the prompt, as the consent card's button does.
- With the core away, no answer is coming: "Use Claude" and "Try again" go straight to Away, and a connection lost while Checking does too. Away stays until the user acts, or a snapshot shows Claude on (a consent that landed before the core went away). (Added in the final review: Checking used to hang, and Failed blamed the sign-in.)
- Picking On this Mac while Checking closes the prompt and sends `settings.set privacy.local_only = true`, so it lands after the consent already on its way and the switch ends on this Mac. (Added in the final review.)

### The status line

One line under the switch: a dot, then text. Green when the provider works, amber when it doesn't, plain while unknown.

- On this Mac, no report yet: "Checking Ollama…"
- On this Mac, Ollama answers: "Nothing leaves this Mac · Ollama has N models" (green)
- On this Mac, Ollama doesn't answer: "Ollama isn't answering at 127.0.0.1:11434. Start it with ollama serve, or get it at ollama.com." with "Check again" (amber)
- Claude, report `ready`: "Using Claude" (green)
- Claude, report `found` (a sign-in is on disk but the core couldn't use it: no `ant` program, or an expired login): "Your Claude sign-in didn't work, so everything runs on this Mac. Run ant auth login in Terminal, then Check again." with "Check again" (amber)
- Claude, report `signed_out`: "Not signed in, so everything runs on this Mac. Run ant auth login in Terminal, then Check again." with "Check again" (amber)
- On this Mac, Ollama answers with no models: "Ollama has no models yet. Run ollama pull qwen3.5:9b in Terminal, then Check again." with "Check again" (amber). A period right after the tag would read as part of it.

A report counts only for the settings it was asked with, in two parts. Its Claude answer counts for `privacy.local_only` and `privacy.cloud_consent`, and its Ollama answer counts for `models.ollama_url`. Right after one of those changes, the line says Checking until the report for the new settings comes. This keeps the report from before consent (a sign-in that was `found` but not used) from flashing as a failure. After an address change, the rows' menus and hints also wait for the new report. A flip to this Mac keeps Ollama's answer, because the address is the same. When the core comes back after being away, none of its earlier answers count. "Check again" with the same settings keeps the last answer up while it asks. (Added after the build.)

The copy never suggests `ANTHROPIC_API_KEY`: apps opened from Finder don't see shell variables (`docs/onboarding.md`).

A chosen Ollama model that isn't installed shows in its dropdown as "qwen3.5:4b · not installed", and the row's subtitle becomes "Run ollama pull qwen3.5:4b".

### The model dropdowns

Each job row shows one control: the Claude slot (`models.llm_*`) when the switch is on Claude, the Ollama slot (`models.local_*`) otherwise. Both stay in the row's `controls`, so every control is still placed once.

- **Claude:** the same five models for all four jobs: Claude Haiku 5.5, Claude Sonnet 5.5, Claude Opus 5.5, Claude Opus 5.5 Fast and Claude Fable 5.2. Each label ends with the effort its job runs that model at. Writing and Plans run every model at low effort ("· Low effort"). Deep think runs Haiku at low and the rest at high ("· High effort"). Hard steps run at medium. Opus Fast adds "· Premium API pricing" after the effort. Every value is a `claude-…` id. (Fixed after the build: Opus and Fable on Writing and Plans had no label, so they read as thinking harder than they do.)
- **Ollama:** the installed models from the report, in Ollama's order. In the Deep think list, models whose capabilities include vision get "· vision". If the saved model isn't installed, it stays first with "· not installed". With no report, or Ollama down, the list is the saved model plus the defaults (`qwen3.5:9b` and the Holo 3.1 tag).
- **Both:** a last item, "Other…", swaps the dropdown for a text field with the current id. Return or leaving the field saves it with `settings.set`, without the spaces around it, and the core validates it as today. A cleared field saves nothing: the row keeps its model. Escape closes the field without saving. The field keeps the dropdown's arrows, which list the models without "Other…": a pick there saves that model and closes the field, so there is always a visible way back. A closed field saves nothing, even if its text arrives late. Moving the switch, changing the page or closing the window also closes it. (These rules were added after the build.)

### New messages

Shell to core, `models.request`. `id` is the app's counter, echoed in the report:

```json
{"type": "models.request", "id": 3}
```

Core to shell, `models.report`:

```json
{"type": "models.report",
 "id": 3,
 "claude": "ready",
 "ollama_running": true,
 "ollama_models": [{"name": "qwen3.5:9b", "vision": true},
                   {"name": "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M", "vision": true}]}
```

`claude` says what the router can actually use, not a guess:

- `ready`: the core holds a credential from the full lookup (`cred.is_some()`), so Claude jobs go to Claude whenever the switch is on Claude.
- `found`: no usable credential, but one looks present offline (`credentials.present()`). Before consent that means "not checked yet" (nothing may run `ant` before consent). After consent it means the lookup failed: no `ant` program, or an expired login.
- `signed_out`: no credentials in sight.

The core handles a request in two parts:

1. **In a spawned task.** If the cloud is allowed (consent given, `local_only` off) and the core has no credential, the task runs the full lookup again, as a settings change does (`Runtime::apply`). `ant` can take 10 s refreshing a token, so the core loop never waits on it (changed in the final review: the first build ran it on the loop). Alongside, it runs `GET {models.ollama_url}/api/tags` with the doctor's client rules: loopback only (a non-loopback URL is never contacted and reports `ollama_running: false`), no proxy, no redirects, a 3 s timeout. `vision` is true when the model's `capabilities` list has `"vision"`. Older Ollama versions send no capabilities, so `vision` is false. The doctor's `ollama_check` and the report share one tags lookup and one parser. Before consent nothing runs `ant`; the check stays offline.
2. **Back on the core loop.** If the lookup found a credential, the cloud is still allowed and the core still holds none, the loop keeps it and rebuilds the LLM router through the same code as `apply`. This is how "Check again" recovers after `ant auth login`. A lookup that ends after the user picked On this Mac puts nothing to work. Then the loop reads `claude` as above and sends the report.

When the app asks: when Settings opens on Models and safety, when the user switches to that page, on "Check again", after a `ui.consent`, when the core comes back while the page is on screen (a restart, or a request lost while it was away; added after the build), and when a snapshot's `privacy.local_only`, `privacy.cloud_consent` or `models.ollama_url` differs from what the last request went out with. The last one covers flipping the switch to Claude (`apply` runs the lookup, and the new report shows whether it worked) and an address typed on the page, which is already in the page's values when the core echoes it (final review).

The app keeps the latest report (the highest `id`) in `UIState`, and `SettingsModel.update(from:)` copies it to the page. An older report that arrives late is dropped.

## Tests (written first)

Rust:
- `proto`: fixtures `shell/models.request.json` and `core/models.report.json` round-trip; fixture counts go up by one each; field-level asserts.
- `core`: the tags parser (names, vision from capabilities, none when missing); a runtime test where a fake shell sends `models.request` and gets `models.report` with the same `id` and a `wiremock` Ollama's models; Ollama refused gives `ollama_running: false`; a non-loopback address is not contacted; `claude` is `signed_out`, `found` or `ready` by `CredentialChoice`; before consent a request never runs the full lookup (`CredentialChoice::Counting` stays at 0); after consent with no credential, a request runs the lookup again and, once it succeeds, the router uses Claude and the report says `ready`.

Swift (`make -C shell test`):
- Proto: the two messages encode and decode, and `allTypeNames` covers them.
- Reducer: `models.report` lands in `UIState`.
- Settings: switch state from `local_only`; each row of the switch table sends exactly the listed message, or none; every prompt state and move (Ask, Sign in, Checking, Failed; success by snapshot, failure by the matching report, a late older report ignored); request ids rise and the latest report wins; a row shows the Claude or the Ollama control by the switch; Claude lists offer only `claude-…` ids, with Deep think's Sonnet label; Ollama lists with installed, missing and no-report cases, plus "Other…"; status text for each case above; the Models page's new row order; General › Privacy without "Local only"; every control still placed once.
- Snapshots: the samples carry a report, and a second Models sample shows the Claude side. Check both appearances by eye.

## Docs to update

- `docs/architecture.md`: the two new message types.
- `README.md`: the settings description, if it mentions where local-only lives.

## Left to the builder

- Exact SwiftUI structure and spacing of the inline prompt and status line, within the existing glass tokens (`Theme`, `Accent`, `PillButton`).
- Shortening long Hugging Face tags in labels (the full tag on hover).
- Whether "Check again" is a link or a small pill button.
- Where the tags lookup lives (a small module, or kept in `doctor.rs`).
