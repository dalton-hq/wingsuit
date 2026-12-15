# Ollama HTTP API: Wingsuit reference (private mode)

Written 2026-12-15. **Verified live** against Ollama **0.40.22** on this Mac. Every response shape below was captured. Captures are in `llm-fixtures/ollama-captured/` (index in §8).

**Test conditions.** Apple M2 Pro, 16 GB. During the runs the machine was under memory pressure: about 9% free memory, load average about 7, a long swap history, and many other apps open. The latency figures are therefore pessimistic, but realistic for a busy 16 GB Mac. The M0 harness should re-measure on a quiet machine.

Models used: `qwen3.5:9b` (family qwen35, 9.7B, Q4_K_M) and `hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M` (a third-party GGUF of Holo 3.1, family qwen35, 8.95B). Both report the capabilities `completion`, `vision`, `tools` and `thinking`.

---

## 1. Base URL: use `http://127.0.0.1:11434`

Ollama listens on **IPv4 loopback only** (`lsof`: `TCP 127.0.0.1:11434 (LISTEN)`). `http://[::1]:11434` is refused. `localhost` happened to resolve to 127.0.0.1 here, but writing `127.0.0.1` avoids a refused IPv6 attempt. It also makes the loopback allowlist in spec §7.8 a literal match.

---

## 2. `POST /api/chat`

### Request fields Wingsuit uses

| Field | Type | Notes |
|---|---|---|
| `model` | string | e.g. `qwen3.5:9b` |
| `messages` | array | `{"role": "system"|"user"|"assistant", "content": "...", "images": ["<base64>"]}`. `images` holds raw base64 with **no `data:` prefix**. |
| `stream` | bool | **The default is `true`.** Send `false` explicitly for one JSON object. |
| `think` | bool | **`qwen3.5:9b` defaults to thinking ON** (`/api/show` → `"thinking": {"values": [false, true], "default": true}`). Always send `"think": false` for Wingsuit roles. |
| `format` | `"json"` or a JSON Schema object | Constrains `message.content` to JSON (schema form verified). |
| `options` | object | `num_ctx`, `num_predict`, `temperature`, `top_p`, `top_k`, `seed`, `stop`, ... `qwen3.5:9b` ships `temperature 1`, `top_k 20`, `top_p 0.95`, `presence_penalty 1.5`. |
| `keep_alive` | duration string (`"5m"`) or seconds; `0` unloads now | Sets how long the model stays loaded *after this request*. |

### Non-streaming: request and captured response

```json
{"model":"qwen3.5:9b","messages":[{"role":"user","content":"Reply with one short sentence: say that I am in for Friday."}],"stream":false,"think":false,"keep_alive":"5m"}
```

Cold run (the model was not loaded), `chat-nonstream-qwen3.5-9b-nothink-cold.json`:

```json
{"model":"qwen3.5:9b","created_at":"2026-12-15T16:17:31.958396Z","message":{"role":"assistant","content":"You are confirmed to be in for this Friday."},"done":true,"done_reason":"stop","total_duration":9067237500,"load_duration":7991670541,"prompt_eval_count":26,"prompt_eval_cached_count":0,"prompt_eval_duration":628021000,"eval_count":11,"eval_duration":380374000}
```

- All `*_duration` values are **nanoseconds**.
- `prompt_eval_cached_count` is present in 0.40.22. Treat it as optional for older servers.
- `done_reason` values seen: `stop`, `length` (hit `num_predict`), `load`, `unload`.

### Streaming: NDJSON

The response header is `Content-Type: application/x-ndjson`, with one JSON object per line. Every line has `done:false` until the last, which has `done:true`, `done_reason` and the timing stats, and an empty `content`. Captured warm run, `chat-stream-qwen3.5-9b-nothink-warm.ndjson` (client-side arrival times in the left column, not part of the data):

```text
  903.9ms {"model":"qwen3.5:9b","created_at":"2026-12-15T16:17:41.523976Z","message":{"role":"assistant","content":"You"},"done":false}
  934.3ms {"model":"qwen3.5:9b","created_at":"2026-12-15T16:17:41.562621Z","message":{"role":"assistant","content":" are"},"done":false}
  ...
 1088.0ms {"model":"qwen3.5:9b","created_at":"2026-12-15T16:17:41.716339Z","message":{"role":"assistant","content":"."},"done":false}
 1132.3ms {"model":"qwen3.5:9b","created_at":"2026-12-15T16:17:41.760188Z","message":{"role":"assistant","content":""},"done":true,"done_reason":"stop","total_duration":1020908708,"load_duration":58613791,"prompt_eval_count":26,"prompt_eval_cached_count":22,"prompt_eval_duration":674348000,"eval_count":7,"eval_duration":239833000}
```

With `"think": true`, each line carries `message.thinking` and an empty `content` until the answer starts (`chat-stream-qwen3.5-9b-think-true-truncated.ndjson`):

```text
{"model":"qwen3.5:9b","created_at":"2026-12-15T16:18:00.553775Z","message":{"role":"assistant","content":"","thinking":"Thinking"},"done":false}
...
{"model":"qwen3.5:9b","created_at":"2026-12-15T16:18:12.534846Z","message":{"role":"assistant","content":"Yes"},"done":false}
{"model":"qwen3.5:9b","created_at":"2026-12-15T16:18:12.549636Z","message":{"role":"assistant","content":""},"done":true,"done_reason":"length","total_duration":12703300417,"load_duration":287464792,"prompt_eval_count":21,"prompt_eval_cached_count":0,"prompt_eval_duration":245107000,"eval_count":300,"eval_duration":11988334000}
```

That run asked "Is 17 prime? Answer yes or no." with `num_predict: 300`. It spent about 299 tokens (12.8 s) thinking and was cut off by `length` right after "Yes". **This is why `think: false` is mandatory** for composed text and plans.

### Errors

- Before streaming starts: a non-2xx status with `{"error": "..."}`. Captured, HTTP 404: `{"error":"model 'no-such-model:1b' not found"}`.
- After streaming has started: Ollama reports errors as an NDJSON line with an `error` key. **[verify]** This was not captured. The parser should treat any line with `error` as terminal.

### JSON output with `format`

```json
{"model":"qwen3.5:9b","stream":false,"think":false,
 "messages":[{"role":"user","content":"Split this request into ordered subtasks: open Mail, find the invoice from Acme, then reply that it is paid."}],
 "format":{"type":"object","properties":{"subtasks":{"type":"array","items":{"type":"object","properties":{"app":{"type":"string"},"goal":{"type":"string"}},"required":["app","goal"]}}},"required":["subtasks"]}}
```

The captured `message.content` was a JSON *string* matching the schema, pretty-printed:

```text
{\n  "subtasks": [\n    {\n      "app": "outlook",\n      "goal": "Open the Mail application"\n    }, ...
```

- It took 109 output tokens and 5.7 s. The whitespace roughly doubles decode time compared with compact JSON.
- The content is not right: "outlook" where the user said Mail. Expect a 9B planner to need the window list in the prompt and validation afterwards.

### Images (vision models)

```json
{"model":"hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M","stream":false,"think":false,"keep_alive":"5m",
 "messages":[{"role":"user","content":"Where should I click to open the Trash? Give the click point.","images":["<base64 PNG, no data: prefix>"]}],
 "options":{"num_predict":400}}
```

Prompt cost grows with the image: a 1600x1200 PNG gave `prompt_eval_count` 1928, and 800x600 gave 503.

---

## 3. Loading and unloading with `keep_alive`

| Action | Request | Captured response | Time |
|---|---|---|---|
| Unload now | `{"model":"qwen3.5:9b","messages":[],"keep_alive":0}` | `{"model":"qwen3.5:9b","created_at":"...","message":{"role":"assistant","content":""},"done":true,"done_reason":"unload"}` | 0.13 s |
| Preload | `{"model":"qwen3.5:9b","messages":[],"keep_alive":"5m","options":{"num_ctx":8192}}` | `{... "done":true,"done_reason":"load"}` | 8.7 s |
| Keep warm | any request with `"keep_alive":"5m"` | each request resets the expiry (`expires_at` in `/api/ps`) | n/a |

After the unload, `/api/ps` returned `{"models":[]}` within 1 s.

### `num_ctx` decides memory, and changing it reloads the model

- Both models serve a **64K context by default** (`/api/show` → `serving_context_length: 65536`). At that size they occupy **7.58 GB** (qwen) and **7.68 GB** (Holo), against files of 6.6 and 6.3 GB.
- With `"options":{"num_ctx":8192}`, qwen occupies **5.65 GB** (about 1.9 GB saved).
- **A request with a different `num_ctx` than the loaded instance forces a full reload.** Measured: 12.8 s to first byte, when the same request had taken 0.75 s just before. Pin one `num_ctx` per model in config and send it on every request, preloads included.

---

## 4. Model listing endpoints

`GET /api/tags` lists installed models. Captured, trimmed to the two Wingsuit models (`tags-trimmed.json`):

```json
{"models":[{"name":"hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M","model":"hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M","modified_at":"2026-12-15T17:04:22.473064374+02:00","size":6253340577,"digest":"36dc4258...","details":{"parent_model":"","format":"gguf","family":"qwen35","families":["qwen35"],"parameter_size":"8.95B","quantization_level":"Q4_K_M","context_length":262144,"embedding_length":4096,"runner":"ggml"},"capabilities":["tools","thinking","completion","vision"]}, {"name":"qwen3.5:9b", "...": "..."}]}
```

`GET /api/ps` lists loaded models (`ps-loaded.json`; `ps-empty.json` is `{"models":[]}`):

```json
{"models":[{"name":"qwen3.5:9b","model":"qwen3.5:9b","size":7583039486,"digest":"6488c96f...","details":{"parent_model":"","format":"gguf","family":"qwen35","families":["qwen35"],"parameter_size":"9.7B","quantization_level":"Q4_K_M"},"expires_at":"2026-12-15T18:22:31.971212+02:00","size_vram":7583039486,"context_length":65536,"runner":"llamacpp"}]}
```

Two more endpoints are useful:

- `POST /api/show {"model": "..."}` returns `capabilities`, `thinking` (`values` and `default`; absent for the Holo GGUF), `parameters`, `template`, `serving_context_length` and more. Use it at startup to check that a configured model has `vision` before routing screenshots to it.
- `GET /api/version` returns `{"version":"0.40.22"}`.

---

## 5. Measured latency

### `qwen3.5:9b`, `think:false`, one-sentence replies

| Case | Wall time |
|---|---|
| Cold (load + answer, non-streaming) | **9.09 s** (load 7.99 s, prompt 0.63 s, 11 tokens 0.38 s) |
| Preload alone | 8.7 s |
| Warm, non-streaming (64K ctx), three runs | **0.93 s, 1.08 s, 1.77 s** |
| Warm, non-streaming (8K ctx) | **0.75 s** |
| Warm, streaming, time to first content token | **0.89 s, 0.90 s**, with one outlier at 2.2 s under load |
| Decode speed | about 25-29 tok/s (38-40 ms/token) |
| `format` JSON plan, 109 output tokens | 5.7 s |
| `think:true`, trivial question | 12.8 s and still cut off (300 tokens) |
| Request with a changed `num_ctx` (forced reload) | 12.8 s |
| Unload | 0.13 s |

Prompt evaluation was slow, about 40-100 tok/s (for example 26 tokens took 0.63-0.74 s even with 22 of them cached). That is probably the memory pressure. Re-measure in M0.

### Holo-3.1-9B, one screenshot plus a short question, non-streaming

| Case | Wall time |
|---|---|
| Cold, 1600x1200 image | **30.45 s** (load 10.4 s, prompt eval 17.5 s for 1928 tokens, decode 0.6 s) |
| Warm, 800x600 image, three runs | **9.79 s, 8.09 s, 8.55 s** (prompt eval 4.9-6.3 s for ~503 tokens, decode about 0.7 s) |

---

## 6. Holo-3.1: "where do I click" output format

**Setup.** `screencapture -x -R0,0,800,600` produced a **1600x1200 px** PNG: the region is given in points, and this display is Retina at 2x. The test also used a copy downscaled to 800x600 px. The prompts were plain questions, with no system prompt and no format instructions. The screenshot showed private desktop content, so it is **not** in the repo. Only Holo's replies are saved.

| Target (ground truth in the 1600x1200 image) | Image sent | Holo's raw `content` | Read as 0-1000 normalized, mapped to 1600x1200 | Hit? |
|---|---|---|---|---|
| Finder sidebar "Trash" (word at x≈703-768, row y≈1018) | 1600x1200 | `{"point": [503, 848]}` | (805, 1018) | inside the row, ~37 px right of the word |
| same | 800x600 | `{"point_2d": [440, 852]}` | (704, 1022) | on the word |
| "Window" menu (≈628, 38) | 800x600 | `{"point_2d": [397, 33]};` | (635, 40) | yes |
| Sidebar "AirDrop" (icon ≈668, word ≈703-795, y≈954) | 800x600, with `format` | `{"point_2d": [433, 805]}` | (693, 966) | yes, between icon and word |

What this shows:

- **Coordinates are `[x, y]`, normalized 0-1000 on each axis, origin top-left, and independent of the input resolution.**
  - Evidence: the same target gives nearly the same numbers at 1600x1200 and at 800x600.
  - Read as absolute pixels, `y = 852` would fall outside a 600-px-tall image.
  - Conversion: `px_x = x / 1000 * image_width_px`, `px_y = y / 1000 * image_height_px`. Then map image px to window px to screen points (÷ backing scale factor).
- **The key name is not stable.** Unconstrained output used `"point"` once and `"point_2d"` otherwise, and once added a trailing `;` after the JSON.
- **Pin the shape with `format`.** This schema returned clean `{"point_2d": [433, 805]}` at no extra latency:

  ```json
  {"type":"object","properties":{"point_2d":{"type":"array","items":{"type":"integer"},"minItems":2,"maxItems":2}},"required":["point_2d"]}
  ```

  Keep a lenient fallback parser for unconstrained output too: the first `[int, int]` pair after `point`.
- With `think:false` the replies had no thinking text, and decoding took 14-17 tokens.
- Four probes on one screen is a smoke test, not an eval. The precision ("inside the row" versus "on the word") needs `evals/` coverage.

---

## 7. Findings that change the design (private mode, §7.2, §7.7, §10)

1. **Always send `"think": false` to `qwen3.5:9b`.** Its default is thinking ON, which turned a yes/no question into 300 tokens and 12.8 s.
2. **"Holo loads on demand and unloads after use" costs about 20-30 s per where-to-click on this Mac.** That's load (~10 s) plus image prefill (5-17 s). Even warm, an 800x600 image takes 8-10 s. Suggestions:
   - Crop to the target window and downscale (≤ 800 px long edge) before sending.
   - Keep Holo loaded with `keep_alive` for a few minutes while a session needs it, rather than unloading after each call.
   - Keep text and AX matching as the first resort, as the spec already does.
3. **qwen and Holo can't both stay resident on 16 GB at the default 64K context** (7.58 + 7.68 GB). Every switch between them costs a reload of about 8-10 s. Set `num_ctx` explicitly (8K saves ~1.9 GB per model) and schedule private-mode roles so they don't ping-pong between the two models.
4. **Pin `num_ctx` per model.** A differing value reloads the model (12.8 s measured).
5. **Use `http://127.0.0.1:11434`.** Ollama is IPv4-only here.
6. **Ollama `format` output is pretty-printed.** Ask for compact JSON in the prompt, or budget about 2x the decode time. Validate plans after parsing: the 9B model mislabeled Mail as "outlook".
7. **Two coordinate conventions in `eyes`.** Holo returns 0-1000 normalized; Claude returns absolute pixels of the processed image. Both then go through the Retina points mapping. Write one unit-tested converter per model family, fed with these fixtures.
8. **Private-mode composed text has a ~0.9 s time to first token warm (~9 s cold).** Keeping qwen preloaded while listening is what makes "streamed into the field" feel live.

---

## 8. Fixture index (`llm-fixtures/ollama-captured/`)

Real captures. `MANIFEST.json` in that folder lists the request body and timing for each file. Files are byte-exact server output, except `tags-trimmed.json`, which was filtered to two models and re-serialized.

| File | What |
|---|---|
| `chat-nonstream-qwen3.5-9b-nothink-cold.json` | non-streaming, cold load |
| `chat-stream-qwen3.5-9b-nothink-warm.ndjson` | streaming, `think:false` |
| `chat-stream-qwen3.5-9b-think-true-truncated.ndjson` | streaming with `thinking` deltas, `done_reason: "length"` |
| `chat-nonstream-qwen3.5-9b-format-schema.json` | `format` JSON schema |
| `chat-preload-load.json`, `chat-unload.json`, `chat-unload-holo.json` | `done_reason` `load` / `unload` |
| `error-404-model-not-found.json` | error body |
| `ps-loaded.json`, `ps-empty.json`, `tags-trimmed.json`, `version.json` | listing endpoints |
| `holo-trash-1600x1200-native.json` | `{"point": [503, 848]}` |
| `holo-trash-800x600-native.json` | `{"point_2d": [440, 852]}` |
| `holo-window-menu-800x600-native-trailing-semicolon.json` | `{"point_2d": [397, 33]};` |
| `holo-airdrop-800x600-format-schema.json` | `{"point_2d": [433, 805]}` with `format` |
