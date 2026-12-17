# Cloud providers besides Claude (Settings › Models and safety)

Date: 2026-12-17. Status: built. Extends [2026-12-17-provider-switch-design.md](2026-12-17-provider-switch-design.md).

## Why

Opus at medium effort wrote about 6,000 tokens per hard Tango turn at about 110 tokens a second, so one turn took about 55 s. Faster hosts (Cerebras, Groq, Gemini Flash and others) run at several hundred to a few thousand tokens a second. The user asked for more providers, picked in Settings, with as many model options as possible.

## What was built

- **One OpenAI-compatible client** (`crates/llm/src/compat.rs`) serves 15 providers: OpenRouter, xAI, Gemini, OpenAI, Groq, Cerebras, Mistral, DeepSeek, Together, Fireworks, DeepInfra, SambaNova, Moonshot, Z.ai and Hyperbolic. A cloud slot names one by prefix: `llm_reason = "openrouter:google/gemini-3.5-flash"`. `@low`, `@medium` or `@high` at the end sets reasoning effort, sent only then. JSON answers use `response_format: json_schema` (strict). OpenRouter also gets `provider.require_parameters`, so it never routes to an endpoint that would drop the schema.
- **Keys** come from the provider's environment variable, else `<home>/keys.toml` (`openrouter = "…"`). The core writes that file and keeps it at 0600. A key typed in Settings goes to the core once (`keys.set`) and never comes back: the report says only `no_key`, `unchecked`, `ready` or `failed`. `Secret`'s `Debug` is redacted.
- **Privacy.** Every provider client sits behind the same consent gate as Claude's. Local-only mode blocks them before any I/O. A role whose provider has no key runs on this Mac. Model lists are fetched only after cloud consent, only from providers with a key.
- **Consent.** A provider key alone is enough: no Claude sign-in is needed. The copy names "Claude or the provider you pick". The prompt's button is "Use cloud".
- **Settings.** The switch reads "On this Mac | Cloud". Each job's menu lists Claude's five models, then a submenu per provider. A ready provider lists what it serves for the key, under its vendor when the id has one (`google/…`). Any other provider shows one line it can't pick: "Add a key under API keys", "Lists its models once the cloud is on" or "Its key didn't work". The status line names the providers in use ("Using Claude · OpenRouter"), or the first one that can't take its jobs and which jobs stay on this Mac. A new "API keys" group has one row per provider: where its key stands, a secure field, and Remove or "Get a key".

## Tests

- `crates/llm/tests/compat.rs`: request shape, streaming, errors, effort suffixes, model lists, local-only.
- `crates/llm/tests/router.rs`: routing by prefix, and the local fallback without a key or consent.
- `crates/core`: the keys file and its permissions, `keys.set` over the socket, and consent with only a key.
- `crates/proto`: fixtures `shell/keys.set.json` and the extended `core/models.report.json`.
- Shell: `Tests/CloudProviderTests.swift`, plus the snapshot `settings-models-providers`.

## Open

- Live model ids are whatever each provider lists. Nothing here vouches for a model's skill at driving a Mac. Measure before making one a default.
- Wingsuit only knows each provider's base URL as of December 2026. One that moves will show "That key didn't work".
