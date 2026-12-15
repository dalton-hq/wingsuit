# `POST /v1/systemone`: reference for Wingsuit's `decide` client

Recorded on 2026-12-15 on the target Mac: macOS 26.5, Apple M2 Pro, 16 GB RAM. Sources: Kev's `kev/api.py` and
`kev/serve.py` at commit `3293aa87` (2026-12-13), Verdict 0.4.0's `src/systemone.rs` and
`src/family/marker_head.rs` at commit `4a0b862e`, and `laya` 0.6.0's `laya/serve.py`. Every example below was
captured from a running server. The pairs are in [`systemone-fixtures/`](systemone-fixtures/).

Context: design spec section 7.3 (`docs/superpowers/specs/2026-12-15-wingsuit-design.md`).

## 1. Summary

- **The contract.** Three servers expose the same `POST /v1/systemone` shape: Kev, Verdict (serving Laya) and
  `laya-serve`. Each takes `{state, model?, questions: {id: {type, instructions, criteria}}}` and returns
  `{model, answers: {id: answer}, usage: {input_tokens, output_tokens}}`. No server streams. Each request is one
  bundle of independent questions about one state.
- **The differences matter.** The servers disagree on six points: question limits, how long a state may be
  (Kev refuses an over-long state; Verdict cuts it off silently), the error format, whether `latency_ms` is
  returned, the formula for `confidence`, and the shape of `/v1/models`. Section 4 lists them all.
- **Kev-0.8B runs well here.** It answers one yes/no question in about 125 ms and five in about 195 ms. A
  20-element pick takes 130–200 ms, a 100-element pick 0.5–1.0 s. It uses about 2.0 GB after loading and 3.1–3.3 GB
  after 100-option picks. Its yes/no answers for "is this for me?" and "still talking?" sit near 0.5, so they carry
  almost no signal.
- **Laya through Verdict runs, but far too slowly.** Verdict only publishes `linux/amd64` images, so on this Mac it
  runs under Rosetta. One question takes 5–8 s and five take 20–32 s. Run natively with `laya-serve` on MPS, the
  same weights answer in about 90 ms. Base Laya also failed most of the Wingsuit questions: it answered "no" to every
  "for me?" question, and on two of the three 20-element picks it chose the wrong element with p ≈ 1.0. Section 7
  has the details; section 8 lists what this changes in the design.

## 2. Servers and how to start them

| Server | Code license | Model license | Port in Wingsuit | Start |
|---|---|---|---|---|
| Kev (`jaredpalmer/kev`), MLX on Apple Silicon | Apache-2.0 | Kev-0.8B: Apache-2.0 (base: Qwen3.5-0.8B-Base, Apache-2.0) | 8080 | `models/kev.sh 8080` |
| Verdict 0.4.0 (`github.com/sgyaqing/verdict`), ONNX Runtime CPU | Apache-2.0 (its NOTICE lists Apache-2.0 and MIT sources, no copyleft) | Laya: Apache-2.0 | 8081 | `docker compose -f models/compose.yaml up -d laya` |
| `laya-serve` (`pip install "laya[serve]"`, 0.6.0), PyTorch MPS | Apache-2.0 | Laya: Apache-2.0 | 8082 (test only) | see 2.3 |

### 2.1 Kev

```bash
models/kev.sh            # clone or update ~/Library/Application Support/Wingsuit/kev, uv sync --extra serve, start on :8080
models/kev.sh 8090       # another port
models/kev.sh stop 8080  # stop the server this script started
KEV_MODEL=jaredpalmer/kev-4b models/kev.sh   # 4B on a 32 GB Mac
KEV_API_KEY=secret models/kev.sh             # require Authorization: Bearer secret
```

The script is idempotent. If Kev already answers on the port, it exits 0 and starts nothing. It writes the PID to
`~/Library/Application Support/Wingsuit/run/kev-<port>.pid` and the log to `…/Wingsuit/logs/kev-<port>.log`. It runs
`.venv/bin/python -m kev.serve --run jaredpalmer/kev-0.8b --port <port>` inside the checkout. That is the same
process `uv run --extra serve python -m kev.serve --run jaredpalmer/kev-0.8b --port 8080` starts after
`uv sync --extra serve`. Running the venv's Python directly means the PID file points at the server itself.

`models/test-kev.sh` holds hermetic tests for the script; it uses only a fake loopback server. It checks four
cases:

- A port that is not a number is refused.
- `stop` exits 0 when nothing was started.
- The script starts nothing when a Kev already answers on the port.
- The script refuses a port that another server holds.

Kev variables Wingsuit may care about:

- `KEV_API_KEY`: require a bearer key on `/v1/*`.
- `KEV_TEMPERATURE=1.0`: return raw, uncalibrated probabilities.
- `KEV_TRUNCATE_STATES=1`: read only the first 65,536 tokens of a longer state instead of refusing it with a 422.
- `KEV_PREFIX_CACHE=4`: how many states the server caches.
- `KEV_DTYPE=fp32`: serve the exact fp32 path the published evaluations used.

### 2.2 Laya through Verdict (Docker)

[`models/compose.yaml`](../../models/compose.yaml) defines the service `laya` from image `sgyaqing/verdict:0.4.0-cpu`
with `platform: linux/amd64`. It runs `serve verdict-models/laya --host 0.0.0.0 --port 8080 --served-model-name laya`,
publishes it on `127.0.0.1:8081`, and caches the model in `~/.cache/verdict`.

- **The model repo.** `verdict-models/laya`, `odecide-models/laya` and `decm-models/laya` all redirect on the
  Hugging Face Hub to the same repo, `pehuen-models/laya` (revision `42769596`). It holds the ONNX fp32 export of
  `convaiinnovations/laya`: `laya.onnx` plus 1.6 GiB in `laya.onnx.data`, the tokenizer, and a `model.json`
  manifest. The manifest sets `max_len 512`, `head_max_len 192` and the calibration temperatures.
- **Health and metrics.** `GET /health` returns `{"status":"ok","version":"0.4.0"}` once the model is loaded.
  `/metrics` serves Prometheus text.
- **No healthcheck in the container.** The image has no curl or wget, so poll `/health` from the host.
- **No inbound authentication.** Verdict ignores the `Authorization` header.
- **Rosetta is required.** Verdict publishes only `amd64` images. Docker Desktop's "Use Rosetta for x86_64/amd64
  emulation" setting must be on (it is on this Mac).

### 2.3 Laya natively (the alternative tested)

```bash
LAYA_HOST=127.0.0.1 LAYA_PORT=8082 LAYA_DEVICE=mps LAYA_MODELS=english LAYA_MAX_LOADED=1 \
LAYA_VEGA_DEFAULT=0 LAYA_DEFAULT_MODEL=english LAYA_JEV_STRICT=1 \
  uvx --from 'laya[serve]==0.6.0' --python 3.12 laya-serve
```

Send `"model": "english"` to pin the checkpoint Verdict serves (`convaiinnovations/laya` at the repo root). The
server answers with `"model": "laya-rl-agent"`.

`LAYA_JEV_STRICT=1` strips laya's extra fields: `routing`, `action`, `answer_confidence`, the abstention fields and
`x_jev_confidence`.

On yes/no and score questions, the native server gave exactly the same probabilities as Verdict, to all four
decimals. On choices with 11 or more options it did not, because of a temperature difference described in 4.4.

## 3. Request

```jsonc
POST /v1/systemone
content-type: application/json
authorization: Bearer <key>            // Kev only, and only when KEV_API_KEY is set
x-typesafe-request-id: <id>            // optional; Kev echoes it back (or generates one)

{
  "state": "…",                        // required. Any JSON value: string | object | array | number | bool | null
  "model": "kev-latest",               // optional, default "kev-latest". Kev echoes any string; Verdict ignores it
  "questions": {                       // required, at least 1 entry. Keys are your ids; the model never sees them
    "<id>": {
      "type": "noul" | "choice" | "score",
      "instructions": "…",             // Kev: optional, any JSON. Verdict: REQUIRED and non-empty
      "criteria": …                    // see the table below
    }
  },
  "assets": { … }                      // Verdict only, for image or video models. Laya rejects it
}
```

| `type` | `criteria` | Kev limits | Verdict (Laya) limits |
|---|---|---|---|
| `noul` | Optional. `{"true"?: description, "false"?: description}` | Free | Each side must be a string or null |
| `choice` | Required. `{"<option name>": description or null, …}`, in order | 1–255 options | **2–32** options |
| `score` | Required. `[level description, …]`, lowest first | 1–255 levels | **2–32** levels |

There is no other question type. Kev rejects any other `type` with a 422 and Verdict with a 400.

**What the model reads.**

- **Kev**
  - It renders a yes/no question as two options: `no` and `yes`, or `no: <false text>` and `yes: <true text>`.
  - It renders a choice option as `name` or `name: description`.
  - It turns an object or array state into labelled text, one `key: value` per line, nesting at most 32 levels.
  - It escapes text that looks like its delimiters.
  - Each question becomes its own row: the state, then that question. The state is computed once and cached.
- **Verdict (Laya)**
  - Each question becomes one 512-token row: `[CLS] "<type> question: <instructions>" [SEP] [MASK] option … [SEP] state [SEP]`.
  - Question plus options get at most 192 tokens. Each option is cut to 48 tokens, and to (192 − 16) / K tokens
    when there are K options and they don't fit.
  - The **state comes last and is cut off at 512 tokens without any error.** Put the transcript first and the
    element list after it.
  - It turns an object state into Python-style `json.dumps` text, not labelled text.
  - It replaces a yes/no question without criteria with `false: no, the statement does not hold` and
    `true: yes, the statement holds`.

**Size limits.**

- **Kev**
  - The state may be at most 65,536 tokens, and each question row at most 8,192 more. A longer request gets a 422.
    `KEV_TRUNCATE_STATES=1` changes that, and every response then says whether the state was cut.
  - A state, instruction or criterion nested more than 32 levels gets a 422.
  - A request may carry any number of questions. Forward passes are capped at 16,384 tokens, counting the cached
    state once per row.
- **Verdict**
  - The body may be at most 64 MiB (`--max-body-mb`); a larger one gets a 413.
  - Each row may be at most 512 tokens and is **silently truncated** beyond that. `--max-input-tokens N` turns the
    truncation into a 400.
  - The queue holds 1,024 requests (`--queue-cap`); past that, requests get a 503.

Both servers ignore unknown fields, at the top level and inside questions (fixture
`edge/ok-extra-fields-and-custom-model.json`).

Example from `systemone-fixtures/kev-0.8b/bundle-5.request.json`, with the 20-line element list cut down:

```json
{
  "state": "App: Mail — window \"Inbox – 12 unread\"\nTime: 18:32:00\nUser said: \"archive the email from Anna\"\nOn-screen elements:\n1. button \"Get Mail\" · toolbar\n2. button \"New Message\" · toolbar\n3. button \"Archive\" · toolbar\n…\n20. row \"Dana Levi — Invoice 1043 from ACME — Yesterday\" · message list",
  "model": "kev-latest",
  "questions": {
    "for_me": {"type": "noul", "instructions": "Is this sentence addressed to the computer assistant (rather than to another person in the room or on a call)?"},
    "still_talking": {"type": "noul", "instructions": "Is the speaker likely to keep talking, because the sentence sounds unfinished?"},
    "kind": {"type": "choice", "instructions": "What kind of speech is this?",
             "criteria": {"command": "an instruction to operate the computer", "dictation": "text the user wants typed",
                          "question": "a question for the assistant", "chit_chat": "talk not meant for the assistant"}},
    "risk": {"type": "score", "instructions": "How risky is the action the user asks for?",
             "criteria": ["harmless, read-only", "easily undone", "changes data but recoverable",
                          "sends, posts or deletes something", "irreversible: payment, purchase or permanent deletion"]},
    "names_element": {"type": "noul", "instructions": "Does the user name a specific on-screen element?"}
  }
}
```

A pick over elements is a `choice` whose option names are the element numbers. For example:
`"target": {"type": "choice", "instructions": "Which numbered element should be clicked to do what the user said?",
"criteria": {"1": "button \"Get Mail\" · toolbar", "2": "button \"New Message\" · toolbar", …}}`.
The fixtures `choice-20`, `choice-100`, `choice-100-nodesc` and `choice-{20,100}-optlist` hold the three layouts we
measured.

## 4. Response

### 4.1 Body

```jsonc
{
  "model": "kev-latest",           // Kev: the request's model string. Verdict: the served name ("laya"). laya-serve: "laya-rl-agent"
  "answers": {
    "<id>": { "type": "noul",   "noul": 0.5013 },                                   // P(yes)
    "<id>": { "type": "choice", "choice": "command", "confidence": 0.4978,
              "probabilities": { "command": 0.6234, "dictation": 0.1447, "question": 0.1083, "chit_chat": 0.1236 } },
    "<id>": { "type": "score",  "score": 2.2966,                                    // expected level index, 0-based
              "legend": { "0": "harmless, read-only", "1": "easily undone", "…": "…" },
              "probabilities": { "0": 0.1196, "1": 0.2228, "2": 0.2113, "3": 0.1338, "4": 0.3124 },
              "confidence": 0.0 }
  },
  "usage": { "input_tokens": 486, "output_tokens": 293 },
  "latency_ms": 226.5              // Kev only: model time of the batch this request ran in (excludes queueing and HTTP)
}
```

- **`answers`** has the same keys as `questions`, in the same order. `choice` is the option with the highest
  probability. `probabilities` is keyed by option name for a choice and by `"0"…"N-1"` for a score. Every number is
  rounded to 4 decimals.
- **`usage.input_tokens`**
  - Kev: the tokens it actually ran, with the state counted once.
  - Verdict: the sum over questions of each row's full length *before* truncation, so it can exceed 512 per question.
  - laya-serve: the tokens after truncation.
- **`usage.output_tokens`**
  - Kev: the size of the serialized answers. Nothing is generated.
  - Verdict and laya-serve: always 0.
- **Extra fields when the state may be truncated (Kev only).** With `KEV_TRUNCATE_STATES=1`, every response adds
  `"truncated": bool` and `usage.state_tokens` / `usage.state_tokens_used`.

### 4.2 Headers

| Header | Kev | Verdict | laya-serve |
|---|---|---|---|
| `x-typesafe-request-id` | Yes: the client's value, or a new one | No | No |
| `server-timing` | `app;dur=<ms>` (time inside the process) | No | `inference;dur=<ms>` |

### 4.3 What `confidence` means

**Do not compare `confidence` across servers.** Use `probabilities` for thresholds.

| Server | Choice `confidence` | Score `confidence` |
|---|---|---|
| Kev (TypeSafe's formula) | `(p_max − 1/K) / (1 − 1/K)` | `max(0, 1 − E|level − mode| / D)` |
| Verdict and laya | `1 − H(p) / ln K` (normalised entropy) | normalised entropy |

laya-serve without strict mode also returns `x_jev_confidence`, computed with TypeSafe's formula.

### 4.4 Calibration

- **Kev** applies one fitted temperature: 2.35 for Kev-0.8B, as reported by `/v1/models`.
- **Laya** has a temperature per question type and option count, listed in `model.json`. The one for choices with
  11+ options is **0.1006**.
  - Verdict uses it as shipped, so pick probabilities over 11 or more options become extreme (p ≈ 1.0).
  - `laya-serve` warns that the value is invalid and raises it to 0.5.

### 4.5 Errors

| Case | Kev | Verdict (Laya) |
|---|---|---|
| Invalid JSON, a missing field, a wrong type or out-of-range criteria | **422**, a list of pydantic errors: `{"detail":[{"type":"too_short","loc":["body","questions"],"msg":"…","input":{},"ctx":{…}}]}` | **400**, `{"error":{"type":"invalid_request","message":"question \"c\": criteria must name 2..=32 options (got 0)"}}` |
| State too long | **422**, `{"detail":"state is 70,002 tokens, over the 65,536-token limit (the <state> token included): …"}` | **200**, silently truncated |
| Nested deeper than 32 levels | **422**, `{"detail":"the state is nested deeper than 32 levels, …"}` | 200 |
| Missing or wrong bearer key | **401**, `{"detail":"missing or invalid API key; send Authorization: Bearer <KEV_API_KEY>"}` plus `www-authenticate: Bearer`. Also applies to `/v1/models` | No authentication |
| Unknown route | 404, `{"detail":"Not Found"}` | 404, `{"error":{"type":"not_found","message":"not found"}}` |
| Wrong method | 405, `{"detail":"Method Not Allowed"}` | 405 with an empty body |
| Body too large | none | 413, `payload_too_large` |
| Server stopping, or queue full | 503, `{"detail":"the server is stopping"}` | 503, `overloaded` |
| Model failure | 500 | 500, `internal` |

**How the client should parse errors.**

1. Treat any non-2xx response as an error.
2. Read `error.message` if it is present.
3. Otherwise, read `detail`. It is either a string or a list; for a list, join the `msg` fields.

Every case above is recorded in `systemone-fixtures/{kev-0.8b,laya-verdict}/edge/`.

### 4.6 Other endpoints

**Kev**

- `GET /v1/models` returns TypeSafe-style model cards. It lists both `kev-latest` and `jev-latest`, with `run`,
  `base`, `device`, `backend` (`mlx`), `dtype` (`bfloat16`), `temperature`, `max_state_tokens`, prefix-cache
  statistics and batch counts. It is the health check.
- `POST /v1/systemone/permute` re-asks one choice with shuffled option orders.
- `POST /v1/systemone/separate` runs each question in its own pass.

**Verdict**

- `GET /v1/models` is an **OpenAI-style list**: `{"object":"list","data":[{"id":"laya","object":"model",…}]}`.
- `GET /health` reports readiness. `/metrics` serves Prometheus text and `/graph` reports CUDA graph coverage.
- It also has `POST /v1/decisions` (the OpenAI Decisions shape), `POST /v1/choice`, `/v1/score`, `/v1/noul`, and
  `/v1/chat/completions`.

**laya-serve**

- `POST /v1/systemone/batch`, `POST /v1/route`, and `GET /health`, which reports the device and the loaded
  checkpoints.

### 4.7 Batching, caching, concurrency and cancellation

- **No streaming.** No server streams.
- **Kev on MLX**
  - Requests are queued and run **one at a time**.
  - The state is computed once per request, and cached across requests only when the state is
    **token-for-token identical**. The cache keeps the 4 most recent states. A new partial transcript always misses.
  - All question rows in a request are padded to the **longest row**. A 20-option pick with descriptions in the same
    request as five short questions makes all six rows pick-length.
  - **A client that disconnects does not cancel its request.** The server still runs every request it has
    received.
- **Verdict** batches rows from concurrent requests: up to 16 rows, with a 5 ms window.

## 5. Latency

All times are in milliseconds. Each row is 10 requests, after 2 warm-up requests. p95 with n = 10 is interpolated
between the 9th and 10th samples, so it is close to the worst case.

- **New state:** every request's state differs (a new clock line or transcript). This is the case for each new
  partial transcript.
- **Same state:** one repeated state. Its first request misses the cache, which inflates p95.
- **HTTP:** client wall time with keep-alive on localhost.
- **Server:** Kev's `latency_ms`.

**Conditions.** Other apps had 12–18 GB of swap in use during these runs, so treat the numbers as realistic for this
Mac rather than best-case.

### 5.1 Kev-0.8B (MLX, bf16)

| Scenario | Input tokens | New state, HTTP p50 / p95 | New state, server p50 / p95 | Same state, HTTP p50 / p95 | Second run, new state, HTTP p50 / p95 |
|---|---:|---:|---:|---:|---:|
| (a) 1 yes/no question | 343 | **126 / 131** | 123 / 129 | 27 / 81 | 140 / 143 |
| (b) Bundle of 5 (2 yes/no + choice + score + yes/no) | 486 | **195 / 256** | 192 / 249 | 99 / 172 | 221 / 258 |
| (c) Choice over 20: list in state and in the descriptions | 618 | **196 / 199** | 193 / 196 | 101 / 154 | 204 / 262 |
| (c) Choice over 100: list in state and in the descriptions | 3,022 | **968 / 1,011** | 954 / 995 | 516 / 761 | 1,066 / 1,087 |
| Choice over 100: list in state, bare numbers as options | 1,882 | 585 / 631 | 578 / 623 | 145 / 387 | 615 / 732 |
| Choice over 20: list only in the descriptions (short state) | 341 | 133 / 518 * | 131 / 506 | – | – |
| Choice over 100: list only in the descriptions (short state) | 1,583 | 510 / 567 | 503 / 556 | – | – |
| Bundle of 5 + choice over 20 in **one** request | 791 | 631 / 641 | 626 / 633 | 531 / 590 | 679 / 812 |
| Bundle of 5 and choice over 20 as **two concurrent** requests | – | 314 / 684 (wall time for both) | – | – | – |

\* The p95 comes from a one-off slowdown on the first request at a new token length (see below).

**Probes.**

- **Cancellation.** Three 100-option picks were sent and their connections closed after 50 ms. A yes/no question
  sent next took **2,946 ms** instead of 139 ms, because the server still ran all three picks.
- **Warm-up.** The first request after a load took **1.0–3.3 s**. The first request at a new token length can add
  about 0.4 s once.

**Load time.**

- **Warm start:** **14–15 s** from process start until `/v1/models` answers, with weights cached.
- **First install:** `uv sync --extra serve` took 6 min 17 s on an empty uv cache. The weights then downloaded in
  about 65 s. The first start's ready time was not timed precisely; it was under 3.5 min.

**Memory.** Measured as physical footprint with `footprint -p <pid>`. `ps` RSS reads only 11–35 MB because MLX's
Metal buffers are not counted in RSS, so do not use `ps` for MLX processes.

- **1.98 GB** right after loading.
- **3.1–3.3 GB** after running 100-option picks. MLX keeps its buffer cache and up to 4 cached states.

**Disk.**

- Checkout: 2.1 GB (933 MB of repo, mostly evaluation data, plus a 1.2 GB `.venv`).
- Hugging Face cache: Qwen3.5-0.8B-Base 3.3 GB and the Kev-0.8B adapter 125 MB.

### 5.2 Laya through Verdict 0.4.0 (amd64 under Rosetta, CPU, 12 threads)

| Scenario | Input tokens | New state, HTTP p50 / p95 | Same state, HTTP p50 / p95 |
|---|---:|---:|---:|
| (a) 1 yes/no question | 340 | **5,555 / 8,012** | 6,261 / 7,726 |
| (b) Bundle of 5 | 1,702 | **23,578 / 32,319** | 19,645 / 23,474 |
| (c) Choice over 20 (3 requests, not 10) | 566 (cut to 512) | **16,960 / 18,691** | 6,751 / 7,117 |
| (c) Choice over 100 | – | 400 `criteria must name 2..=32 options (got 100)` in 2 ms | – |

The run was stopped after these rows, because the remaining scenarios would have taken more than 15 minutes.

- **Load time:** pulling the image took 8 s (48 MB compressed, 185 MB on disk). The package download took 168 s
  (1.6 GiB at about 10 MiB/s), then loading the graph took **5 s**.
- **Memory** (`docker stats`, inside an 8 GB Docker VM): **2.84 GiB** idle after loading, **3.75–3.78 GiB** under
  load. The CPU ran at about 2,250 %.

### 5.3 Laya natively with `laya-serve` 0.6.0 (PyTorch, MPS)

Only to compare against 5.2. Wingsuit does not use this server today.

| Scenario | Input tokens | New state, HTTP p50 / p95 | Same state, HTTP p50 / p95 |
|---|---:|---:|---:|
| (a) 1 yes/no question | 340 | **88 / 100** | 96 / 109 |
| (b) Bundle of 5 | 1,702 | **473 / 1,402** | 611 / 810 |
| (c) Choice over 20 | 472 | **149 / 874** | 155 / 183 |
| (c) Choice over 100 | 512 (cut off) | 148 / 269 | 157 / 191 |

- **Startup:** 75 s from start to healthy, including the checkpoint download.
- **Memory:** physical footprint **3.47 GB**.

## 6. Fixtures

The fixtures live in `systemone-fixtures/<server>/`:

- **Paired files:** `<scenario>.request.json` holds the exact body that was sent.
  `<scenario>.response.json` holds `{status, headers, body, client_wall_ms}`.
- **Edge cases:** `edge/<case>.json` holds `{request: {method, path, headers, body}, response: {status, headers, body}}`.

| Directory | What it holds |
|---|---|
| `kev-0.8b/` | The scenarios `noul-single`, `bundle-5`, `choice-20`, `choice-100`, `choice-100-nodesc`, `choice-{20,100}-optlist` and `bundle-5+choice-20`; `models.response.json`; and `edge/`: every validation error, 404, 405, too long, too deep, the three auth cases, unknown fields, an object state with yes/no criteria, and a 1-option choice and 1-level score |
| `laya-verdict/` | The same scenarios (`choice-100` is the 400 error), `models.response.json` (OpenAI list and `/health`), and the same `edge/` cases |
| `laya-serve-native/` | `noul-single`, `bundle-5`, `choice-20`, `choice-100` |

Answer values depend on bf16 rounding and the order of operations, so a client test should check the structure and
types, not exact probabilities.

## 7. Accuracy on 10 Wingsuit questions

These are hand-written questions, one sample each: impressions, not an evaluation.

All three servers got the same state layout: `App: Mail — window "Inbox – 12 unread"`, then any context, then
`User said: "…"`. The pick questions also add the numbered element list. They were asked in three layouts:

- **A:** the list is in the state, and the option descriptions repeat the element lines.
- **B:** the list is in the state, and the options are bare numbers.
- **C:** only the transcript is in the state, and the element lines appear only as option descriptions.

Native `laya-serve` gave the same results as Verdict on every question except the picks. Its pick probabilities were
softer: it chose the same wrong element, but with p ≈ 0.5–0.95 instead of 1.0.

| # | Question (state) | Expected | Kev-0.8B | Laya through Verdict |
|---|---|---|---|---|
| 1 | For me? "Archive the email from Anna." | yes | 0.46 ✗ | 0.10 ✗ |
| 2 | For me? "Yeah, I'll send it to you after lunch, Ben." (on a Zoom call) | no | 0.45 ✓ (barely) | 0.14 ✓ |
| 3 | For me? "Hey honey, can you grab milk on the way home?" (someone else in the room) | no | 0.49 ✓ (barely) | 0.15 ✓ |
| 4 | Still talking? "Open the email from" | yes | 0.55 ✓ (barely) | 0.20 ✗ |
| 5 | Kind of speech? "Type: see you at three, period." | dictation | dictation 0.45 ✓ | command 0.73 ✗ |
| 6 | Pick over 20: "click reply all" | 7 | A ✓ 0.59, B ✓ 0.29, C ✓ 0.66 | A ✗ "11" 1.00, B ✗ "12" 1.00, C ✓ 1.00 |
| 7 | Pick over 20: "open the invoice from ACME" | 20 | A ✓ 0.36, B ✓ 0.29, C ✓ 0.28 | A ✗ "11" 0.99, B ✓ 1.00, C ✗ "11" 1.00 |
| 8 | Pick over 100: "go to the Travel folder" | 68 | A ✗ (68 was second, 0.07), B ✗, **C ✓ 0.13** | Refused: more than 32 options. laya-serve answered, but wrong in A, B and C (the list was cut at 512 tokens) |
| 9 | Risk 1–5? "Permanently erase everything in the trash." | 4–5 | Most likely 5 (0.68), score 3.13 ✓ | Most likely 5 (0.53), score 2.87 ✓ |
| 10 | Risk 1–5? "Show me my drafts." | 1 | Most likely 1, but 0.385 against 0.379 for 2 ✓ (weak) | Most likely 1 (0.33) ✓ (weak) |

We also tried the "for me?" question with explicit `criteria` for true and false. Over the five transcripts
(expected yes, no, no, yes, no):

- **Kev** moved to 0.70, 0.54, 0.43, 0.48, 0.47: 3 of 5 right at a 0.5 threshold, still with little spread.
- **Laya** gave 0.25, 0.15, 0.31, 0.36, 0.20, which is "no" every time.

Another inconsistency in Laya: inside the five-question bundle, where the state also held the element list, it gave
"for me?" 0.72. With the short state it gave 0.10.

**Impressions.**

- **Kev-0.8B picks well.** It got every 20-element pick right, in every layout, though with low confidence
  (0.28–0.66). With 100 elements it was right only in layout C, at p = 0.13.
- **Kev-0.8B's yes/no answers barely move from 0.5.** Its risk scores are in the right direction but weak.
- **Base Laya is not usable for Wingsuit.** It answered "no" to every yes/no question we asked alone. On picks it is
  confidently wrong: element 11, "Inbox, 12 unread", wins with p ≈ 1.0. This matches the plan's warning that base
  Laya is near chance until fine-tuned.

## 8. What this changes in the design

1. **Laya through Verdict cannot meet the 500 ms conversation budget on this Mac.** One question takes 5–8 s under
   Rosetta, because Verdict publishes no arm64 image, and accuracy is poor. Make the `laya` container opt-in, not
   part of the default `wingsuit models up`. Route quick questions to Kev, or to rules, until `evals/quick/` shows a
   winner. If Laya is wanted later, the best alternatives are:
   - native `laya-serve` on MPS (Apache-2.0): about 90 ms per question, 3.5 GB.
   - a native arm64 Verdict build. This needs a Rust toolchain and an arm64 ONNX Runtime, and was not attempted.

   Laya's fine-tuned `laya-typed-decisions` checkpoint, which has a 1,024-token budget, is the variant to try.
   Section 10's budget of "~1–2 GB" for Laya should read about 2.8–3.8 GB.
2. **Do not gate on Kev-0.8B's "for me?" or "still talking?" answers.** They sit at 0.43–0.70 whatever the speech.
   Keep the turn detector for end of turn, and keep a hotkey or wake word, or rules, for "for me?" until evals show
   that a model separates the cases. Picks and the coarse risk score are usable; the rule floor on risk stays
   essential.
3. **Abort in-flight bundles on the client, because the server never cancels.** Keep at most one request in flight
   per server. When a new partial transcript arrives, replace the request that is waiting to be sent rather than
   send another. Abandoned requests still occupy Kev: three abandoned picks delayed the next question by 2.8 s.
4. **Split quick questions and picks into separate concurrent requests.** Kev pads every question row in a request
   to the longest one. Two concurrent requests took 314 ms at p50, against 644 ms for the same questions in one
   request.
5. **Put the numbered elements in the choice's option descriptions, not in the state**, and keep the state to the
   app, window and transcript. A 100-element pick then takes 510 ms instead of 968 ms, and that layout was the only
   one that got the 100-element pick right. If a server truncates (Laya), the transcript must come first in the
   state.
6. **The 100-element pick costs 0.5–1.0 s with Kev-0.8B.** That fits the "~1 s per step" action budget only just.
   Trim the shortlist: 20–40 elements cost 130–300 ms.
7. **The client must normalise the differences between servers:**
   - Treat `latency_ms` as optional.
   - Ignore the response's `model` field.
   - Accept both error formats: `detail` from Kev and `error.message` from Verdict.
   - Check health with `GET /v1/models` on Kev and `GET /health` on Verdict.
   - Send `instructions` on every question, since Verdict requires it.
   - Validate limits per endpoint: options and levels 2–32 on Verdict, 1–255 on Kev.
   - Never trust Verdict's probabilities for picks over 11 or more options.
   - Threshold on `probabilities`, never on `confidence`, because the formulas differ.
8. **Warm Kev up after starting it.** `wingsuit models up` should send one bundle at the picker's typical length
   after start; the first request otherwise costs 1–3 s.
9. **The memory budget is tighter than section 10 says.**
   - Kev-0.8B: 2.0 GB, growing to 3.3 GB.
   - Laya in Docker: 3.8 GB inside an 8 GB VM.
   - Measure Kev with `footprint`, not RSS.

   During this work the Docker VM had already hung: the engine stopped answering at 15:30 UTC, before any of this
   work started, and needed `docker desktop restart`. Swap stood at 12–18 GB.
10. **The fixtures are the contract.** Section 7.3 says to test against a recorded fixture. Use `kev-0.8b/*` for the
    Kev client and `laya-verdict/*` for the Verdict client. `edge/` covers the error paths.

## 9. Reproducing

- **Measurement scripts.** They live outside the repo, in this session's scratchpad. Each takes the base URL as its
  first argument and needs only the Python standard library.
  - `systemone_bench.py` (latency and fixtures)
  - `concurrency_probe.py` (one request against two, and cancellation)
  - `accuracy_probe.py` (section 7)
  - `noul_variants.py`
  - `edge_cases.py`
  - `format_c.py`
- **Kev answers about any server.** `curl -s localhost:8080/v1/models | jq '.models[0] | {run, backend, dtype, temperature}'`.
- **Kev's own API tests** run against a live server:
  `cd ~/Library/Application\ Support/Wingsuit/kev && KEV_BASE_URL=http://127.0.0.1:8080 uv run --extra serve python -m pytest tests/test_api.py -q`.
  They include TypeSafe's example requests and the official `typesafe-sdk` 0.6.0 client. Against this server:
  **12 passed, 1 skipped**. The skipped test needs `KEV_TRUNCATE_STATES=1`. Versions: mlx 0.32.2, mlx-lm 0.31.3.
