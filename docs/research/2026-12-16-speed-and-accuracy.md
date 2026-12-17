# Wingsuit speed and accuracy plan

16 December 2026 · Apple M2 Pro · 16 GB · macOS 26.5

**Use deterministic actions for known commands, Kev for grounded choices and Qwen 3.5 4B for private planning and writing on this Mac.** If cloud processing is enabled, start with direct Claude Haiku 5.5 at low effort. Reserve premium Opus Fast for a measured need. The tests below cover too few examples to justify changing defaults for everyone.

## Where the time went

Before this change, local development traces contained 81 Qwen 3.5 9B planning turns, including seven stopped and three cancelled turns. Their median took 13.53 s and p95 took 22.46 s. Across the same runs, 328 accessibility snapshots had a 59 ms median and 134 driver actions had a 170 ms median. Of 40 picker warmups, 21 failed. These are different operations in a mix of real requests, retries and development runs. They cannot establish an end-to-end speedup.

[OpenAI's Skydive measurements](https://openai.com/index/meet-skydive/) compare perception-to-click time with an earlier pipeline using the same model. The reported 17× and 26× improvements give no absolute latency for this Mac. The useful ideas are to prepare safe first steps during speech, show progress immediately, and check the current screen again before acting. The [voice study](wingsuit-voice-options.md) covers speech recognition, turn detection and interruptions.

## Direct Claude measurements

25 API calls, one per model setting and synthetic case. Each used the standard planner instructions, structured JSON, low effort and a 550-token output limit. Timing covers a complete response, parsing and scoring. It includes initial connections and cache hits. The test never sent a real window, voice recording, user command or settings. The five cases were choosing New Note, answering an invoice question, entering an exact unsent draft, scrolling a report and opening Notes.

| Claude 5.5 setting | Median | Checks passed | Elapsed ms in case order |
|---|---:|---:|---|
| Haiku, adaptive | 1.074 s | 5/5 | 1850, 1338, 1074, 1019, 872 |
| Haiku, thinking off | 1.279 s | 5/5 | 2448, 966, 1113, 1279, 1803 |
| Sonnet, between tools | 1.731 s | 4/5 | 1731, 1638, 1472, 2797, 2299 |
| Opus, standard | 2.134 s | 5/5 | 3362, 2135, 1727, 2134, 1680 |
| Opus, Fast | 0.968 s | 4/5 | 968, 1530, 782, 1544, 772 |

Both misses were on the invoice check. It requires completion with no extra action or question and exactly one numeric amount. The stored scores cannot distinguish formatting from an incorrect amount. All settings returned HTTP 200. The two Opus presets allowed the API's default fallback. Runs were sequential with prompt caching, so small differences are inconclusive. Five answers measure individual decisions. Full tasks also need navigation, verification and recovery.

[Low effort](https://platform.claude.com/docs/en/build-with-claude/effort) reduces the model's reasoning budget. [Fast mode](https://platform.claude.com/docs/en/build-with-claude/fast-mode) can increase output throughput up to 2.5× on supported models at premium rates. Short replies leave little room to recover network or prompt time. The observed 106 ms median gap between Haiku and Opus Fast does not justify enabling premium mode automatically.

**OpenRouter** is worth testing when comparing providers or adding models. Use a separate key, require support for structured output and the requested parameters, and limit the route to acceptable providers. For short decisions, test `provider.sort = "latency"`. The `:nitro` shortcut prioritizes throughput. Require `zdr = true` and `require_parameters = true` for a privacy-sensitive trial and reject requests with no eligible endpoint. See [provider selection](https://openrouter.ai/docs/guides/routing/provider-selection). No OpenRouter requests were made. The client currently uses Anthropic directly.

## Local measurements and checks

- [Qwen 3.5 4B](https://ollama.com/library/qwen3.5:4b) with Ollama MLX and the compact prompt passed all five cases twice. The first run had a 1.355 s median. Its first decision took 13.03 s, including 8.94 s loading the model. The repeat had a 1.340 s median and a 2.47 s first response. The same five cases were reused. The local and cloud prompts and output formats differ.
- An earlier 9B run on this Mac passed four of five cases at 4.87 s median. The scroll schema and runtime differed, so this comparison cannot isolate model size.
- [Kev 0.8B](https://github.com/jaredpalmer/kev) took 114 ms median for four speech classifications versus 154 ms with the discarded action query. Both variants classified only two of four correctly, mistaking both questions for dictation. In another pass after the planner, the first classification took 7.30 s and the median was 133 ms. Rely on the pilot's question rules and local facts where available. A fast picker alone is insufficient.
- The real 4B planner also ran against fake windows in the Rust task loop. An initial pass appended groceries to an old note and still passed a weak test. The stronger test now requires a separate note. A rerun took two actions and three model turns, then verified the list. It also answered the invoice question and two Mac questions. Test timings during compilation are unsuitable for ranking models.

### Reproduce locally

Start Ollama and Kev first. The benchmark targets loopback, uses synthetic observations and requires explicit opt-in. The two ignored Rust tests use a real planner and fake windows. Neither command changes Wingsuit's saved configuration.

```sh
python3 -B scripts/bench_local_models.py --live --modes local quick quick+action --model qwen3.5:4b
WINGSUIT_EVAL_LOCAL_PLAN=qwen3.5:4b cargo test -p wingsuit-pilot --test drive live_local_ -- --ignored --nocapture --test-threads=1
```

## Rollout and next checks

1. **In this build** reduce discarded picker work, shorten the local planner prompt, cap repeated invalid actions, and keep dependent instructions after an early open. Show explicit interactive opens, retain the latest action briefly and keep Stop visible. Measure first words from actual speech onset, excluding empty partials.
2. **Next, expand coverage** to 200 commands across ten apps, with at least 100 opt-in voice turns. Include ambiguous recipients, existing documents, app switching, corrections, partially filled forms, stale tabs, scrolling and user takeover. Track verified final state, wrong targets, unwanted focus changes, stops and retries. Run cold starts separately from warmed requests and record p50 and p95. Acknowledge requests in under 300 ms at p50, aim for first partial below 300 ms and end-of-turn below 500 ms, and keep early cut-ins below 5%.
3. **Before changing defaults** compare the same cases in randomized order across multiple sessions. Target at least 90% correct targets, no unconfirmed risky actions and no background focus changes. Test one-time planner warming only if memory pressure, Kev responsiveness and actual task success stay healthy. Compare low-effort Haiku directly with any proposed intermediary on the same cases. Promote a route only when verified task success holds, the latency distribution improves and per-task cost is known.
