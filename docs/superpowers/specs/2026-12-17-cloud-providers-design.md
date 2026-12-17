# Cloud providers besides Claude (Settings › Models and safety)

Date: 2026-12-17. Status: built. Extends [2026-12-17-provider-switch-design.md](2026-12-17-provider-switch-design.md).

## Why

Opus at medium effort wrote about 6,000 tokens per hard Tango turn at about 110 tokens a second, so one turn took about 55 s. Faster hosts (Cerebras, Groq, Gemini Flash and others) run at several hundred to a few thousand tokens a second. The user asked for more providers, picked in Settings, with as many model options as possible.

## What was built

- **One OpenAI-compatible client** (`crates/llm/src/compat.rs`) serves 15 providers: OpenRouter, xAI, Gemini, OpenAI, Groq, Cerebras, Mistral, DeepSeek, Together, Fireworks, DeepInfra, SambaNova, Moonshot, Z.ai and Hyperbolic. A cloud slot names one by prefix: `llm_reason = "openrouter:google/gemini-3.5-flash"`. `@low`, `@medium` or `@high` at the end sets reasoning effort, sent only then. JSON answers use `response_format: json_schema` (strict). OpenRouter also gets `provider.require_parameters`, so it never routes to an endpoint that would drop the schema.
- **Keys** come from the provider's environment variable, else `<home>/keys.toml` (`openrouter = "…"`). The core writes that file and keeps it at 0600. A key typed in Settings goes to the core once (`keys.set`) and never comes back: the report says only `no_key`, `unchecked`, `ready` or `failed`. `Secret`'s `Debug` is redacted.
- **Privacy.** Every provider client sits behind the same consent gate as Claude's. Local-only mode blocks them before any I/O. A role whose provider has no key runs on this Mac. Model lists are fetched only after cloud consent, only from providers with a key.
- **Consent.** A provider key alone is enough: no Claude sign-in is needed. The copy names "Claude or the provider you pick". The prompt's button is "Use cloud".
- **Settings › Models** (rebuilt the same day, after "it's dumb and unfriendly"):
  - Safety moved to its own page, so Models holds only what thinks.
  - The switch reads "Runs on: On this Mac | Cloud".
  - On the cloud side (rebuilt again on 2026-12-17, after "fast model, think model, image model … we need both"), three rows, so no one model has to be good at everything:
    - **Fast** (writing and plans: most steps), **Think** (hard steps: after a failure, or before asking you) and **Sees the screen** (deep think: reads a picture of the window).
    - Each row opens a list you can search. The list starts with that row's own top three suggestions from the models your providers list, then each provider's models. Sees the screen lists only models that see.
    - Under each row, "Suggested: …" picks the best one in a click. **Pick for me** sets all three.
    - Suggestions are ranked from the model's name (words count only where a word begins, so "gemini" isn't "mini") plus the host: a fast host (Groq, Cerebras, SambaNova) leads Fast, a model that sees gets a small lift for Think, and Flash beats Flash Lite for seeing. Claude is suggested only while signed in.
    - Each line says whose model it is and what it's for: "fastest Claude", "sees the screen", "text only", "very fast host". A full id typed in the search (`openrouter:vendor/model`) can be used as it is.
    - Picking Think also saves `models.llm_reason_sees`: whether that model can see. When it can't, the pilot sends the window picture to the Sees the screen model instead, so a text-only thinker never gets an image it can't read.
    - On this Mac, the Ollama rows per job stay as they were.
  - **Providers** lists Claude's sign-in and only the providers with a key, each with where it stands ("Connected · 312 models", "That key didn't work", "Key saved · used once Cloud is on" with a Turn on Cloud button), Replace key and Remove.
  - **Add a provider** opens a grid of the rest, each with a line on what it offers. Picking one opens a card with a secure field, Connect, and "Get a key ↗".
  - The status line under the switch names the providers in use, or the first one that can't take its jobs and which jobs stay on this Mac.

## Tests

- `crates/llm/tests/compat.rs`: request shape, streaming, errors, effort suffixes, model lists, local-only.
- `crates/llm/tests/router.rs`: routing by prefix, and the local fallback without a key or consent.
- `crates/core`: the keys file and its permissions, `keys.set` over the socket, and consent with only a key.
- `crates/proto`: fixtures `shell/keys.set.json` and the extended `core/models.report.json`.
- Shell: `Tests/CloudProviderTests.swift` and `Tests/ModelChoiceTests.swift`, plus the snapshots `settings-models-one`, `-providers`, `-add-provider`, `-connect`, `settings-model-browser` and `settings-model-search`.

## Open

- Live model ids are whatever each provider lists. Nothing here vouches for a model's skill at driving a Mac. Measure before making one a default.
- Wingsuit only knows each provider's base URL as of December 2026. One that moves will show "That key didn't work".
