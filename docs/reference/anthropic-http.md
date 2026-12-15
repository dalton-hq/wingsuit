# Claude Messages API over raw HTTPS: Wingsuit reference

Written 2026-12-15 for the Rust core (`reqwest`, no SDK). Design context: `docs/superpowers/specs/2026-12-15-wingsuit-design.md` §7.7.

**Sources.** The bundled `claude-api` skill docs (v2.1.347: `curl/examples.md`, `shared/model-migration.md`, `shared/api-version-migration.md`, `shared/prompt-caching.md`, `shared/error-codes.md`, `shared/vision-coordinates.md`, `shared/anthropic-cli.md`, `shared/tool-use-concepts.md`, `shared/models.md`), plus these platform.claude.com pages, fetched 2026-12-15 for shapes the local docs leave out: `build-with-claude/streaming`, `api/errors`, `build-with-claude/refusals-and-fallback`, `build-with-claude/vision`, `build-with-claude/structured-outputs`, `api/messages/create`.

**Not verified live.** No API key was available, so nothing here was sent to the API. Points marked **[verify]** are inferences that the first live call should confirm. The Anthropic fixtures in `llm-fixtures/anthropic-synthetic/` are hand-written to these shapes and labelled as such (§9).

The Ollama side is in `ollama-http.md`.

---

## 1. Endpoint and headers

```
POST https://api.anthropic.com/v1/messages
```

| Header | Value | When |
|---|---|---|
| `content-type` | `application/json` | always |
| `anthropic-version` | `2026-10-21` | always (current version; every example in the docs uses it) |
| `x-api-key` | the API key | credential from `ANTHROPIC_API_KEY` |
| `authorization` | `Bearer <access token>` | credential from the `ant auth login` profile |
| `anthropic-beta` | `server-side-fallback-2026-07-01` | only on requests whose body has `fallbacks` (Opus 5.5 and Fable 5.2; never Haiku 5.5, see §4.3) |

### Credentials

- **Send exactly one credential header.** If both a key and a token reach the API, the key wins, so a stale key fails even when the token is good (`error-codes.md` § 401).
- **API key:** `x-api-key: $ANTHROPIC_API_KEY`. Every raw-HTTP example in the docs uses this. (On `2026-10-21` the SDKs send API keys as `Authorization: Bearer` too, so the API takes a key that way as well. Keep `x-api-key` for keys so a 401 says which credential failed.)
- **`ant` profile token:** `authorization: Bearer $(ant auth print-credentials --access-token)`. Notes from `anthropic-cli.md`:
  - Always pass `--access-token`. With no flags, the command prints the whole credentials JSON; put that in a header and you get an empty response or an HTTP/2 protocol error.
  - The token is short-lived and is not auto-refreshed when you hold it yourself. Running `print-credentials` refreshes it if needed, so re-run it before expiry (cache it with its own expiry, and re-run once on a 401).
  - `/v1/messages` and `/v1/messages/count_tokens` do **not** need the `oauth-2025-04-20` beta header.
  - Precedence, the same as `ant` and the SDKs: `ANTHROPIC_API_KEY`, then `ANTHROPIC_AUTH_TOKEN`, then the profile. A stale exported `ANTHROPIC_API_KEY` overrides the profile. If Wingsuit reads the env key first, it inherits this trap, so show which credential is in use in Settings.
  - Refresh tokens hard-expire some weeks after login. A 401 or `invalid_grant` on a profile that used to work means "sign in again" (`ant auth login`). Don't retry it.

### What `anthropic-version: 2026-10-21` changes (vs `2023-06-01`)

1. `temperature`, `top_p` and `top_k` are a **400 on every model**, even at their default values. Wingsuit must never send them, and its config should not offer a temperature for Claude roles.
2. A `document` block placed directly in an `assistant` message is a 400.
3. A `text` block with non-empty `citations` in a `user` message is a 400. This applies when one model's output is fed to another as input.
4. Admin API fields are removed (not used by Wingsuit).

### Beta values

| Value | Needed for | Wingsuit |
|---|---|---|
| `server-side-fallback-2026-07-01` | `fallbacks: "default"` (the `-2026-06-01` value accepts only the array form; any other `server-side-fallback-*` value is a 400) | on, for Opus 5.5 and Fable 5.2 |
| `thinking-display-updates-2026-08-18` | `thinking.display: "updates"` (progress notes between tool calls) | not needed (no tool loops on the API) |
| `mid-conversation-output-config-2026-07-01` | per-message effort (a `role: "system"` message with `output_config`) | not needed |
| `thinking-binding-controls-2026-08-01` | `thinking.block_binding.prefix_mismatch_behavior`, `input_transformations` | only if multi-turn replay is ever added (§7) |
| `fallback-credit-2026-07-01` | a `fallback_credit_token` for a hand-rolled retry | not needed with server-side fallback |

- Several values go in **one comma-separated header**, e.g. `anthropic-beta: a,b`. **[verify]** The local docs show only single values; comma-joining is how the SDKs send their `betas` list.
- An unknown value, or one not enabled for the org, is a 400: ``Unexpected value(s) `<value>` for the `anthropic-beta` header.``

### Response headers worth reading

- `request-id`: log it on every span. Error bodies repeat it as `request_id`.
- `retry-after` and `x-should-retry`: see §6.
- `anthropic-ratelimit-{requests,tokens,input-tokens,output-tokens}-{limit,remaining,reset}` (the reset value is RFC 3339).

### Transport notes for `reqwest`

- Use a connect timeout plus an **idle-read timeout per chunk** for streams, not a total timeout. Streams carry `ping` events, and Fable at `high` effort can think for a long time before its first text.
- The docs recommend TCP keep-alive for direct integrations. Stream any request that could run longer than about 10 minutes, or that has `max_tokens` above about 16K.
- The request body limit is 128 MB (413 `request_too_large`). The per-image limit is 10 MB base64.

---

## 2. Minimal non-streaming call

Request:

```json
{
  "model": "claude-haiku-5-5",
  "max_tokens": 1024,
  "messages": [
    {"role": "user", "content": "Reply in one short sentence: tell Alex I'm in for Friday."}
  ]
}
```

Response, with the full field set from `api/messages/create` (values are illustrative):

```json
{
  "id": "msg_013Zva2CMHLNnXjNJJKqJ2EF",
  "type": "message",
  "role": "assistant",
  "model": "claude-haiku-5-5",
  "content": [
    {"type": "thinking", "thinking": "", "signature": "EqQBCgIYAhIM..."},
    {"type": "text", "text": "Count me in for Friday!", "citations": null}
  ],
  "stop_reason": "end_turn",
  "stop_sequence": null,
  "stop_details": null,
  "container": null,
  "usage": {
    "input_tokens": 38,
    "output_tokens": 57,
    "cache_creation_input_tokens": 0,
    "cache_read_input_tokens": 0,
    "cache_creation": {"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": 0},
    "output_tokens_details": {"thinking_tokens": 46},
    "server_tool_use": null,
    "service_tier": "standard",
    "inference_geo": "global",
    "speed": "standard"
  }
}
```

Parsing rules (all from the docs):

- **Read content blocks by `type`, never by position.** All three Wingsuit models think by default, so `content[0]` is often an empty `thinking` block.
- Treat every `usage` field except `input_tokens` and `output_tokens` as optional. Ignore unknown fields and unknown block types: the versioning policy lets new ones appear.
- `stop_details` is `null` unless `stop_reason` is `"refusal"`.
- `stop_reason` values: `end_turn`, `max_tokens`, `stop_sequence`, `tool_use`, `pause_turn`, `refusal`, `model_context_window_exceeded`.
- The total prompt is `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`. `input_tokens` alone is only the uncached part.

---

## 3. Streaming (SSE)

Add `"stream": true`. The response is `text/event-stream`: each event is an `event: <name>` line, one or more `data: <json>` lines, and a blank line. The name always equals `data.type`, so **dispatch on `data.type`**.

### Event sequence

1. `message_start`: one, first.
2. For each content block: `content_block_start`, then zero or more `content_block_delta`, then `content_block_stop`. `index` is the block's position in the final `content` array. Some blocks arrive whole, with no deltas: `redacted_thinking`, server tool results, and `fallback`.
3. One or more `message_delta`, carrying `stop_reason`. Its `usage` counts are **cumulative**.
4. `message_stop`: last.

In addition, `ping` events can appear anywhere, and `error` can arrive after the HTTP 200 (and then no `message_stop` follows). **Unknown event types must be ignored.**

### Exact payloads

The docs' own examples, compact-printed:

```text
event: message_start
data: {"type":"message_start","message":{"id":"msg_1nZdL29xx5MUA1yADyHTEsnR8uuvGzszyY","type":"message","role":"assistant","content":[],"model":"claude-opus-5-5","stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":25,"output_tokens":1}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"I need to find the GCD of 1071 and 462..."}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"EqQBCgIYAhIM1gbcDa9GJwZA2b3hGgxBdjrkzLoky3dl1pkiMOYds..."}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: content_block_start
data: {"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}

event: ping
data: {"type":"ping"}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hello"}}

event: content_block_stop
data: {"type":"content_block_stop","index":1}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":15}}

event: message_stop
data: {"type":"message_stop"}

event: error
data: {"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}
```

Other delta types: `input_json_delta` (`{"type":"input_json_delta","partial_json":"{\"location\": \"San Fra"}`) for `tool_use` blocks. Wingsuit sends no tools to Claude, so it can ignore them.

### Rules the parser must follow

- **Thinking under the default `display: "omitted"`:** the block opens, gets one `thinking_delta` with `""`, then one `signature_delta`, and closes. Keep it, signature included, if the turn is ever replayed. With `display: "summarized"`, `thinking_delta` events carry text.
- **Only `text_delta` goes into a text field.** Never type `thinking_delta` text.
- **The `message_start` usage and the `message_delta` usage are both optional** (the docs' thinking example has neither).
- **Refusal:** `message_delta.delta.stop_reason == "refusal"`.
  - *Before output:* no content blocks at all, just `message_start`, `message_delta`, `message_stop`.
  - *Mid-stream:* text has already streamed and **must be discarded** (see the design note in §10).
  - **[verify]** The docs show `stop_details` on the Message object but don't show where it arrives in a stream. The fixtures assume `message_delta.delta.stop_details`, next to `stop_reason`. Branch on `stop_reason` only, which is safe either way.
- **Fallback:** a `content_block_start` / `content_block_stop` pair whose block `type` is `"fallback"`. There is no special event. See §4.3.
- **`error` event:** the stream ends without `message_stop`. SDKs don't retry this, so Wingsuit must (§6).
- **SSE framing:** accept `\n` and `\r\n` line ends, join multiple `data:` lines with `\n`, and skip comment lines that start with `:`. The synthetic fixtures start with one comment line to exercise this.

---

## 4. Request features

### 4.1 `thinking`

| Model | Omitted `thinking` | `{"type":"adaptive"}` | `{"type":"disabled"}` | `{"type":"enabled","budget_tokens":N}` | Default `display` |
|---|---|---|---|---|---|
| `claude-haiku-5-5` | adaptive | OK | OK at effort `low`/`medium`/`high`; **400 at `xhigh`/`max`** | **400** | `omitted` |
| `claude-opus-5-5` | adaptive | OK | **400 at every effort** | **400** | `omitted` |
| `claude-fable-5-2` | adaptive | OK | **400 at every effort** | **400** | `omitted` |

- `display` values: `"omitted"` (thinking text is empty and the signature is still returned), `"summarized"` (a readable summary), and `"updates"` (beta, progress notes only).
- Thinking is billed the same under every `display` value.
- **Thinking counts toward `max_tokens`.** A cap sized for the answer alone can end with `stop_reason: "max_tokens"` after a `thinking` block and before any text (fixture `sse-max-tokens-after-thinking.sse`).
- `{"type":"between_tools"}` is Sonnet 5.5 only. It is a 400 on all three Wingsuit models.
- Don't ask the model in the prompt to think less, and don't ask it to write its reasoning out. To get less thinking, lower the effort. Asking for written-out reasoning can trigger a `reasoning_extraction` refusal (§5).

### 4.2 `output_config.effort`

```json
{"output_config": {"effort": "low"}}
```

- Values: `low`, `medium`, `high`, `xhigh`, `max`.
- Defaults: Haiku 5.5 `medium`, Opus 5.5 `medium`, Fable 5.2 `high`. **Always set effort explicitly.**
- Effort is the main control for thinking, and so for latency and cost.
- Changing the top-level `effort` between requests restarts the prompt cache for those messages. Wingsuit's roles each keep one fixed effort, so this doesn't bite.
- `output_config` also holds `format` (§4.6). Both go in the same object.

### 4.3 `fallbacks: "default"` (server-side refusal fallback)

```http
anthropic-beta: server-side-fallback-2026-07-01
```
```json
{"model": "claude-fable-5-2", "fallbacks": "default", "max_tokens": 16000, "messages": [{"role": "user", "content": "..."}]}
```

- **Opus 5.5 and Fable 5.2 only.** On **Haiku 5.5 there is no server-side fallback**: `"default"` is accepted, but a declined request stays declined, and an explicit list is a 400. The docs say not to send `fallbacks` to Haiku at all, and a Haiku refusal carries no fallback credit either.
- It fires only on policy declines. Rate limits, overloads and server errors on the requested model come back as they are.
  - `reasoning_extraction` has no fallback.
  - If the fallback model is rate-limited or overloaded, the original refusal is returned, with `stop_details.recommended_model` as a hint to retry directly.
- Permitted targets:
  - Fable 5.2: `claude-opus-4-8` or `claude-opus-5`.
  - Opus 5.5: expected to be `claude-opus-5` or `claude-opus-4-8`. Read the exact list from `allowed_fallback_models` on `GET /v1/models` (it appears only when the fallback beta header is sent).

  An explicit list may name only permitted targets, e.g. `"fallbacks": [{"model": "claude-opus-5"}]`.
- Reading the response:
  - The top-level `model` names the model that produced it.
  - A `fallback` content block marks each switch: `{"type":"fallback","from":{"model":"claude-fable-5-2"},"to":{"model":"claude-opus-5"},"trigger":{"type":"refusal","category":"cyber"}}`.
  - `usage.iterations` holds `{"type":"message", ...}` for each declined attempt and `{"type":"fallback_message", ...}` for the serving one. That entry is the served-by signal. Top-level `usage` covers only the serving attempt.
- Streaming:
  - *Decline before output:* `message_start` already names the fallback model, the `fallback` block is index 0, and time to first byte includes the declined attempt.
  - *Decline mid-output:* the open block closes, a `fallback` block marks the boundary, and the fallback model continues. Nothing already streamed is invalidated.
  - Non-streaming responses drop the declined partial output.
- **Sticky routing:** for about an hour after a fallback, later requests with `fallbacks` for that conversation prefix go straight to the fallback model. Those turns carry no `fallback` block, so detect them through `usage.iterations`.
- The fallback model cannot read Fable 5.2's or Opus 5.5's thinking blocks. Those are dropped, unbilled.
- Not available on the Batches API, Bedrock, Vertex AI or Foundry.

### 4.4 Image block (base64 PNG)

```json
{
  "type": "image",
  "source": {"type": "base64", "media_type": "image/png", "data": "<BASE64_PNG_NO_DATA_URL_PREFIX>"},
  "transformations": {"oversized_image": "error"}
}
```

- Formats: `image/jpeg`, `image/png`, `image/gif` and `image/webp`.
- Limits: 10 MB base64 per image, 8000x8000 px, and 600 images per request. Above 20 images, a stricter per-image dimension limit applies (keep each image at 3000 px or less).
- `transformations.oversized_image: "error"` turns a silent downscale into a 400 that names the size that fits. Use it, so coordinates never shift without warning.
- **Coordinates come back as pixels of the image as processed.** All three models are on the high-resolution tier (Claude 4.7 and later): at most **2576 px on the long edge and 4784 visual tokens**, where tokens = `ceil(w/28) * ceil(h/28)`. Larger images are downscaled first, and the token limit usually decides the size. Figures from the doc's `resized_size` algorithm:

  | Sent (px) | Processed as | Visual tokens |
  |---|---|---|
  | 1600x1200 (an 800x600-pt Retina window) | unchanged | 2494 |
  | 1920x1080 | unchanged | 2691 |
  | 3024x1964 (full 14" MBP Retina screen) | 2380x1546 | 4760 |
  | 3456x2234 (full 16" MBP Retina screen) | 2383x1540 | 4730 |

  Resize the image yourself to the size `resized_size` returns, then send it. Ask for **absolute pixel coordinates** in the prompt (Claude does poorly with 0-1000 normalized ones), then map back: image px, then window px, then screen **points** (divide by the backing scale factor, which is 2 on Retina).
- **Holo uses a different convention** (normalized 0-1000, see `ollama-http.md`). Keep one tested converter per model family.

### 4.5 `cache_control`

```json
{
  "system": [
    {"type": "text", "text": "<stable Wingsuit instructions for this role>", "cache_control": {"type": "ephemeral"}}
  ]
}
```

- The cache matches a prefix in render order: `tools`, then `system`, then `messages`. One changed byte invalidates everything after it.
  - Keep the system prompt byte-stable: no timestamps, no app names, no per-user data.
  - Put the volatile parts (transcript, numbered element list, screenshot) after the last breakpoint.
- TTL: 5 minutes by default; `{"type":"ephemeral","ttl":"1h"}` sets 1 hour. A cache read refreshes the timer.
- At most 4 breakpoints. A top-level `"cache_control": {"type":"ephemeral"}` on the request places one automatically on the last cacheable block.
- **Minimum cacheable prefix: 512 tokens** on all three models. A shorter prefix silently doesn't cache: no error, just `cache_creation_input_tokens: 0`.
- Caches are per model and per workspace, so the three roles never share entries.
- Prices: Opus 5.5 and Fable 5.2 cache reads cost $0.20/MTok (0.05x and 0.025x of input). Haiku 5.5 reads cost 0.1x. Writes cost 1.25x (5-minute TTL) or 2x (1-hour).
- Verify with `usage.cache_read_input_tokens > 0` on the second identical-prefix request. Make that a standing test.

### 4.6 Structured output (JSON back)

```json
{
  "output_config": {
    "format": {
      "type": "json_schema",
      "schema": {
        "type": "object",
        "properties": {"x": {"type": "integer"}, "y": {"type": "integer"}},
        "required": ["x", "y"],
        "additionalProperties": false
      }
    }
  }
}
```

- No beta header is needed. The JSON comes back as a **string in the `text` block**. Concatenate the `text_delta` events and parse once, at `content_block_stop` or `message_stop`.
- **Check `stop_reason` before parsing.** On `refusal` the output may not match the schema; on `max_tokens` it may be cut off.
- Schema rules:
  - Every object needs `additionalProperties: false`.
  - Not supported: recursive schemas, `minimum`/`maximum`/`multipleOf`, `minLength`/`maxLength`, and complex array constraints.
  - Supported: `enum`, `const`, `anyOf`, `allOf`, `$ref`.
- The first request with a new schema pays a one-time grammar compile. The compiled grammar is cached 24 h from last use. Changing the schema also changes the prompt (and so the prompt cache).
- It can't be combined with assistant prefill (which these models reject anyway) or with citations.
- **Fable 5.2 in a CMEK organization has no structured outputs** (strict tools and `output_config.format`). There, prompt for the JSON and validate it in code.
- Forced `tool_choice` is a 400 on Opus 5.5 and Fable 5.2. So `output_config.format` is *the* way to get JSON on those two, not a tool.
- **Never put a `reasoning`/`thinking`/`rationale`/`trace` field in the schema.** Those fields are a documented trigger for `reasoning_extraction` refusals, which no fallback retries. A short `user_message` or `explanation` of the *answer* is fine.

---

## 5. Refusals

A refusal is **HTTP 200**:

```json
{
  "id": "msg_01XFUDYJgAACzvnptvVoYEL",
  "type": "message",
  "role": "assistant",
  "model": "claude-fable-5",
  "content": [],
  "stop_reason": "refusal",
  "stop_details": {
    "type": "refusal",
    "category": "cyber",
    "explanation": "This request was declined because it could enable cyber harm."
  },
  "usage": {"input_tokens": 412, "output_tokens": 0}
}
```

- **Branch on `stop_reason` only.** `stop_details` is informational.
  - `category` and `explanation` can both be `null`, and `null` is a normal, permanent value.
  - Display `explanation`, but don't parse it.
  - `recommended_model` appears only on requests with `fallbacks`.
- `category` values:

  | Category | Billed when the refusal comes before any output |
  |---|---|
  | `cyber` | no |
  | `cryptanalysis` | no (can arrive as `cyber` instead, so handle both) |
  | `bio` | yes |
  | `frontier_llm` | yes |
  | `reasoning_extraction` | yes |
  | `general_harms` | no |

- Every refusal counts against rate limits.
- A refusal can come before any output (`content` is empty) or mid-stream (partial output). **Discard partial output.**
- Handling order for Wingsuit:
  1. Check `stop_reason`.
  2. On `refusal`: for Opus and Fable, server-side fallback has already been tried, so a refusal here means the whole chain declined.
  3. For Haiku (no server-side fallback), retry the same request on Opus 5.5 with `fallbacks: "default"`, or route the role to local `qwen3.5:9b`.
  4. Never retry `reasoning_extraction`. Change the prompt instead.

---

## 6. Errors and retries

Error body (always JSON):

```json
{
  "type": "error",
  "error": {"type": "rate_limit_error", "message": "You have reached your API usage limits: ...", "details": {"error_code": "enforced_spend_limit_reached"}},
  "request_id": "req_018EeWyXxfu5pfWkrYcMdjWG"
}
```

`error.details` is optional. Branch on the HTTP status, `error.type` and `error.details.error_code`. Never branch on `message`.

| Status | `error.type` | Retry? |
|---|---|---|
| 400 | `invalid_request_error` | **No.** It's a bug or a model trap (§7). The 400 for a ZDR org on Fable 5.2 is permanent. |
| 401 | `authentication_error` | No. With an `ant` token: re-run `print-credentials` once, then say "sign in again". |
| 402 | `billing_error` | No |
| 403 | `permission_error` | No |
| 404 | `not_found_error` | No (bad model ID, or a model the org can't use) |
| 408 | (request timeout) | Yes |
| 409 | `conflict_error` | Yes (the SDKs retry it) |
| 413 | `request_too_large` | No. Shrink the request (images). |
| 429 | `rate_limit_error` | Yes, honoring `retry-after`. Exception: `error_code: "enforced_spend_limit_reached"` (the monthly cap) has no `retry-after` and keeps failing, so don't retry it. |
| 500 | `api_error` (or `timeout_error`) | Yes, unless `x-should-retry: false` |
| 504 | `timeout_error` | Yes. Stream long requests. |
| 529 | `overloaded_error` | Yes |
| network / connect / read timeout | n/a | Yes |

What the SDKs do, which Wingsuit should mirror:

1. If the response has `x-should-retry: true|false`, obey it.
2. Otherwise retry connection errors, timeouts, 408, 409, 429 and 500 and up.
3. Wait as long as `retry-after` says. Without it, use exponential backoff from 0.5 s to 8 s.
4. Make at most 2 retries (3 attempts).

For Wingsuit's interactive roles, a lower cap (1 retry for composed text) keeps the bar responsive.

**Mid-stream `error` event:** this is not an HTTP error, and SDKs don't retry it.

- Thinking and tool blocks can't be partly recovered. Retry the request from scratch.
- To continue partial *text*, use a user message. These models reject prefill:

  > `Your previous response was interrupted and ended with [previous_response]. Continue from where you left off.`

  For composed text it's usually simpler to retry from scratch and replace what was typed.

---

## 7. Per-model 400 traps

| Request feature | `claude-haiku-5-5` | `claude-opus-5-5` | `claude-fable-5-2` |
|---|---|---|---|
| `thinking: {"type":"disabled"}` | OK at effort ≤ `high`; **400** at `xhigh`/`max` | **400** (any effort) | **400** (any effort) |
| `thinking: {"type":"enabled","budget_tokens":N}` | **400** | **400** | **400** |
| `thinking: {"type":"between_tools"}` | **400** | **400** | **400** |
| `temperature` / `top_p` / `top_k` (any value, on `2026-10-21`) | **400** | **400** | **400** |
| forced `tool_choice` (`any` or `tool`) | OK (the response then has no thinking) | **400** | **400** |
| assistant prefill (last message is `assistant`) | **400** | **400** | **400** |
| `fallbacks: [ ... ]` list | **400** | OK (targets `claude-opus-5`, `claude-opus-4-8`) | OK (targets `claude-opus-4-8`, `claude-opus-5`) |
| `fallbacks: "default"` | accepted, but a **no-op** | OK (needs the beta header) | OK (needs the beta header) |
| `fallbacks` without the `server-side-fallback-2026-07-01` header | 400 [verify] | 400 [verify] | 400 [verify] |
| `computer_20251124` / `computer_20250124` tools | **400** | **400** | **400** |
| org on zero data retention (ZDR) | OK | OK | **400 on every request** (Covered Model: needs 30-day retention) |
| `output_config.format` / `strict: true` in a CMEK org | OK | OK | **not available** |
| replaying a thinking block after editing `system`/`tools`/earlier messages | may 400 | may 400 | **400, every account** |
| per-message effort without its beta header | 400 | 400 | 400 |
| `thinking: {"type":"disabled"}` + a per-message effort change | **400** | n/a | n/a |

Exact messages (from the docs):

- `"thinking.type.disabled" is not supported for this model. Use "thinking.type.adaptive" and "output_config.effort" to control thinking behavior.` (`"thinking.type.enabled"` for the budget form)
- `tool_choice: type "tool" and "any" are not supported for this model.`
- `This model does not support assistant message prefill. The conversation must end with a user message.`
- `In order to access this model, your organization or workspace must have data retention enabled.`
- ``messages.N.content.M: Invalid `signature` in `thinking` block. The block is bound to a different conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to "drop_block".``

**How Wingsuit avoids all of these by construction:**

- Never send `thinking` except `{"type":"adaptive","display":"summarized"}` (Fable, optionally).
- Never send sampling parameters, `tool_choice`, or a trailing assistant message.
- Send `fallbacks` and its header only for Opus and Fable.
- Make every Claude call a **fresh single-turn request**, with no replayed assistant turns, so the history-editing check can never fire.

---

## 8. Copy-pasteable requests for the three Wingsuit roles

Common headers (key):

```bash
curl https://api.anthropic.com/v1/messages \
  -H "content-type: application/json" \
  -H "anthropic-version: 2026-10-21" \
  -H "x-api-key: $ANTHROPIC_API_KEY" \
  -d @body.json
```

With an `ant` profile, replace the `x-api-key` line with `-H "authorization: Bearer $(ant auth print-credentials --access-token)"`. For Opus and Fable, add `-H "anthropic-beta: server-side-fallback-2026-07-01"`.

### 8.1 Composed text: `claude-haiku-5-5`, streamed into the field

No `fallbacks` and no beta header (Haiku has no server-side fallback). Thinking stays adaptive (by omission). Effort `low` keeps time to first token down. `max_tokens` leaves room for some thinking. The system prompt must be ≥ 512 tokens to cache.

```json
{
  "model": "claude-haiku-5-5",
  "max_tokens": 2048,
  "stream": true,
  "output_config": {"effort": "low"},
  "system": [
    {
      "type": "text",
      "text": "You write text that Wingsuit types into the focused field on the user's Mac. Output only the text to type: no preamble, no quotes, no markdown unless the field is a code editor. Match the language and register of the conversation shown. Keep it as short as the request allows. ...",
      "cache_control": {"type": "ephemeral"}
    }
  ],
  "messages": [
    {
      "role": "user",
      "content": "<context>App: Messages. Conversation with Alex. Last message from Alex: \"Are you coming Friday?\"</context>\n<request>reply that I'm in</request>"
    }
  ]
}
```

Stream handling:

1. Skip `thinking` blocks.
2. Send each `text_delta` to the typing pipeline.
3. On `message_delta.delta.stop_reason`:
   - `end_turn`: commit.
   - `refusal` or `max_tokens`: roll back what was typed (§10).
4. An empty reply (no text block at all) is documented for Haiku 5.5 at `xhigh` effort, and a reply can also end at `max_tokens` before any text. Treat both as failures.

Optional, measure in the M0 harness: `"thinking": {"type": "disabled"}` is accepted on Haiku at effort ≤ `high`. It may cut time to first token further, and it rules out per-message effort and `block_binding`, neither of which Wingsuit uses.

### 8.2 Plans and subtask split: `claude-opus-5-5`, low effort, JSON back

```json
{
  "model": "claude-opus-5-5",
  "max_tokens": 8000,
  "stream": true,
  "fallbacks": "default",
  "output_config": {
    "effort": "low",
    "format": {
      "type": "json_schema",
      "schema": {
        "type": "object",
        "properties": {
          "subtasks": {
            "type": "array",
            "items": {
              "type": "object",
              "properties": {
                "id": {"type": "string"},
                "app": {"type": "string"},
                "goal": {"type": "string"},
                "depends_on": {"type": "array", "items": {"type": "string"}}
              },
              "required": ["id", "app", "goal", "depends_on"],
              "additionalProperties": false
            }
          },
          "ask_user": {"anyOf": [{"type": "string"}, {"type": "null"}]}
        },
        "required": ["subtasks", "ask_user"],
        "additionalProperties": false
      }
    }
  },
  "system": [
    {
      "type": "text",
      "text": "You split a spoken Mac request into ordered subtasks that Wingsuit agents run in parallel where possible. Each subtask targets one app window. Use depends_on for ordering. If the request is ambiguous in a way that changes what gets sent or deleted, set ask_user to one short question and return no subtasks. ...",
      "cache_control": {"type": "ephemeral"}
    }
  ],
  "messages": [
    {
      "role": "user",
      "content": "<transcript>open Mail, find the invoice from Acme, then reply that it's paid</transcript>\n<open_windows>Mail — Inbox; Safari — acme.com</open_windows>"
    }
  ]
}
```

Header: `anthropic-beta: server-side-fallback-2026-07-01`. The same body works without `stream` (the plan is small). Fallback picks ("the pickers are unsure") use the same shape with a schema like `{"pick": integer, "confidence_note": string}`.

### 8.3 Deep think and recovery with a screenshot: `claude-fable-5-2`

```json
{
  "model": "claude-fable-5-2",
  "max_tokens": 16000,
  "stream": true,
  "fallbacks": "default",
  "thinking": {"type": "adaptive", "display": "summarized"},
  "output_config": {
    "effort": "high",
    "format": {
      "type": "json_schema",
      "schema": {
        "type": "object",
        "properties": {
          "action": {"type": "string", "enum": ["click", "type", "key", "scroll", "ask_user", "give_up"]},
          "x": {"anyOf": [{"type": "integer"}, {"type": "null"}]},
          "y": {"anyOf": [{"type": "integer"}, {"type": "null"}]},
          "text": {"anyOf": [{"type": "string"}, {"type": "null"}]},
          "user_message": {"type": "string"}
        },
        "required": ["action", "x", "y", "text", "user_message"],
        "additionalProperties": false
      }
    }
  },
  "system": [
    {
      "type": "text",
      "text": "You help a Mac automation agent that is stuck. You get one screenshot of the window it is working in, the user's goal, and the steps already tried. Choose the single next action. Coordinates are absolute pixels in the screenshot as given, origin top-left. user_message is one short sentence the user will see. ...",
      "cache_control": {"type": "ephemeral"}
    }
  ],
  "messages": [
    {
      "role": "user",
      "content": [
        {
          "type": "image",
          "source": {"type": "base64", "media_type": "image/png", "data": "<BASE64_PNG_1600x1200>"},
          "transformations": {"oversized_image": "error"}
        },
        {
          "type": "text",
          "text": "<goal>Save the document as Q4 report</goal>\n<tried>1. clicked Save (twice, no change)</tried>\n<image_size>1600x1200 px</image_size>"
        }
      ]
    }
  ]
}
```

Header: `anthropic-beta: server-side-fallback-2026-07-01`.

- `display: "summarized"` is optional. It gives a readable "why" for the Stuck card without the `reasoning_extraction` risk.
- Effort `high` is the model default. Try `medium` in M0, because Fable thinks before almost every reply at `high` and above.
- In a CMEK org, drop `output_config.format` and validate the JSON in code.
- In a ZDR org, every request is a 400, so route deep think to Opus 5.5 (§10).

---

## 9. Fixtures (`llm-fixtures/anthropic-synthetic/`)

**All synthetic.** No Anthropic response was captured. `MANIFEST.json` gives each file's provenance: `synthetic`, or `docs-verbatim` (copied from the docs pages). Every `.sse` file starts with an SSE comment line saying it is synthetic.

| File | Tests |
|---|---|
| `sse-docs-basic-verbatim.sse`, `sse-docs-thinking-verbatim.sse` | the docs' exact examples (spaced JSON, missing `usage`/`stop_details`) |
| `sse-haiku-composed-text.sse` | omitted thinking block first, `ping`, text at index 1, cache-read usage |
| `sse-haiku-composed-text-no-thinking-block.sse` | text at index 0 (thinking skipped) |
| `sse-opus-plan-structured-output.sse` | JSON split across deltas at arbitrary points |
| `sse-fable-deep-think-summarized.sse` | `thinking_delta` with text, `signature_delta`, JSON click point |
| `sse-refusal-before-output.sse` | no blocks; refusal with `stop_details` in `message_delta` [verify location] |
| `sse-refusal-mid-stream.sse` | partial text, then a refusal with null category: discard |
| `sse-fallback-before-output.sse` | `message_start` names the fallback model; `fallback` block at index 0; `usage.iterations` |
| `sse-fallback-mid-stream.sse` | `fallback` block between two text blocks |
| `sse-error-overloaded-mid-stream.sse` | `error` event after partial text; no `message_stop` |
| `sse-max-tokens-after-thinking.sse` | `max_tokens` with no text block |
| `sse-unknown-event-and-block.sse` | unknown event and block types are skipped |
| `msg-*.json` | non-streaming success, structured output, refusal (incl. `recommended_model`), fallback |
| `errors/*.json` | 400 traps (exact docs messages where known), 401, 404, 429 rate limit, 429 spend cap, 500, 529 |

---

## 10. Findings that change the design (§7.7 and neighbours)

1. **"Server-side refusal fallbacks are on" can't cover composed text.** Haiku 5.5 has no server-side fallback: `"default"` silently does nothing, a list is a 400, and there's no fallback credit. Send `fallbacks` only for Opus and Fable. For a Haiku refusal, fall back in the client (to Opus 5.5 with `fallbacks: "default"`, or to local `qwen3.5:9b`).
2. **"The refusal check runs before any content is read" is impossible for streamed composed text.** A mid-stream refusal arrives *after* text deltas, possibly already typed into the field. Either:
   - stream into the overlay preview and type into the field only after `message_stop` with `end_turn`; or
   - type live and roll back on `refusal`, `max_tokens` or `error`. Typed text is in the "undoable" class of §7.6.

   Only a pre-output refusal can be detected before any content.
3. **`reasoning_extraction` refusals:** plan and recovery schemas must not contain reasoning, thinking or rationale fields, and prompts must not ask the model to explain its thinking in the output. No fallback retries this category. To see why the model chose something, use `display: "summarized"`.
4. **Fable 5.2 needs 30-day data retention.** A ZDR org gets a 400 on *every* request. Probe once after sign-in (cheap request), and if it fails, route deep think to Opus 5.5 and say so in Settings. Separately, in a CMEK org Fable has no structured outputs.
5. **Keep every Claude call single-turn.** Fable 5.2 enforces the history-editing check for every account. A recovery loop that drops old screenshots from history (the usual token saver) or rewrites earlier turns would 400 the moment it replays a thinking block. A fresh request per deep-think step, with prior attempts summarized as text in `<tried>`, avoids the whole class.
6. **Prompt caching needs a stable system prompt of ≥ 512 tokens per role.** Short composer prompts won't cache at all. Caches are per model, so each role warms its own. Put the per-request context (transcript, element list, app name) in `messages`, never in `system`.
7. **No temperature anywhere** on `2026-10-21`. Remove any such knob from the settings schema for Claude roles.
8. **Thinking is on by default on all three models.** Time to first token includes thinking, `max_tokens` must leave room for it, and the parser must read blocks by type. Set effort explicitly: Haiku `low`, Opus `low` (its default is `medium`), Fable `high` or `medium` (its default is `high`). The M0 harness should sweep Haiku `low` against `thinking: disabled` + `low`.
9. **Vision coordinates:** Claude returns pixels of the processed image. Send images already sized within 2576 px and 4784 visual tokens (a full Retina screen is downscaled 1.27-1.45x), set `oversized_image: "error"`, then map image px to window px to screen points (÷2 on Retina). Holo returns normalized 0-1000 instead, so `eyes` needs two converters, each unit-tested.
10. **Forced `tool_choice` is a 400 on Opus 5.5 and Fable 5.2.** Plans and picks must use `output_config.format`, which the examples above already do.
