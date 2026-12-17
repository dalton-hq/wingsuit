# Wingsuit on a two-display Mac

## What the desktop runs establish

On build `3919ef20a1`, one uninterrupted installed-app run passed all ten original role requests, all nine harder requests and seven additional tasks. A separate Finder run on the same build passed the request to stage bilingual counter cards. These results used the normal CLI against the installed runtime. The checks examined saved files, source integrity, answers and visible app state as applicable. Setup and cleanup time are excluded. The [task descriptions](../../evals/teammate/README.md) explain what each checker can prove.

Across these two runs, 29 driver actions had an earlier overlay event with the same run, agent, request and action. A recorded event establishes ordering. It cannot show whether a person saw and understood the action.

Earlier attempts matter. One version reported success on the wrong checkpoint answer. Another failed the rental comparison while reporting success. The four additional requests entered through the Ask field all failed on their first attempts. Later builds passed them in pairs. The two pairs originally ran on different builds.

## Public websites require separate evidence

Opening a site, selecting a control and achieving the outcome are separate checks. A visible Ask-field request to open and start an online stopwatch on `c0d37273db` finished in 15.36 seconds. An independent observer saw the counter advance from zero to 8.696 seconds. An earlier build, `dfb87fe718`, achieved two consecutive rounds on an unrestricted word puzzle, but only credited one and stopped short of its five-round goal. Later public-site runs also failed, including when Safari exposed a different document under the same title.

Two test runs made a total of four guesses on a daily board outside the requested mode. These consumed attempts and receive no credit. A subsequent safeguard checks existing work before input, and a separate test observer can abort a wrong-mode attempt. Aborted runs count as unsuccessful. The [control-loop notes](2026-12-16-control-loop.md) describe the checks and the remaining limits.

## General browser follow-up on build `f3dc1e76a5`

The signed installed build matched both local binaries. All 11 doctor checks passed. The focused pilot run passed 275 tests with 3 ignored. The site-specific puzzle route and solver were removed.

The app opened example.org and verified a Learn more click on example.com in separate live checks. The installed app chose a site for an online stopwatch, tried alternate destinations, showed the cursor and clicked Start. The page changed, but the final check failed. Reading the heading on example.org initially failed page verification. After opening the page, a retry with the full URL returned “Example Domain”. The arithmetic request returned 1,134 for 81 × 14. No autonomous puzzle win was verified. These checks do not establish a competitive advantage.

## Earlier test scope

16 December 2026 · Apple M2 Pro · 16 GB · macOS 26.5 · signed development build `a52ccf6f04`

**All 28 selected live tasks passed.** The median was 1.41 s and p95 was 4.58 s. The run used the installed app, real macOS controls and test data. Both installed executables matched the signed build, and all 11 doctor checks passed. The Voxtral check reported an available Apple fallback. Voxtral itself was missing.

## What the user sees

- Each agent keeps its letter and color across its cursor, name tag, pill, activity card and review ring. Eight identities are available in Settings. The amber countdown still means review, and a visible Stop remains available.
- An interactive request to open something reveals the destination after the user finishes speaking. Background requests and external clients keep focus with the user. The pill and its open panel follow the pointer to another display.
- The pointer stays still between targets. macOS was also scaling the whole overlay as it appeared. Disabling that animation held the overlay at one size per display, 1800 × 1169 and 2560 × 1440 points, across the final run.

## Selected desktop results

| Request | Observed result | Elapsed |
|---|---|---:|
| Scroll a 400-line TextEdit document | One scroll, verified viewport change, zero planner calls | 0.52 s |
| Scroll TextEdit and open Calculator | Agent A scrolled while B opened Calculator. Both checks passed. | 2.15 s |
| Click Learn more on example.com | One click and a verified destination | 1.96 s |
| Add the totals in two invoices | Correct sum of $1,550.01 from two labeled amounts | 0.22 s |
| Compare the original and revised schedules | Haiku identified Tuesday and Thursday | 2.34 s |
| Save the combined total to a third document | Reviewed the amount, rechecked the sources and saved only the summary | 4.55 s |

The original scroll took 9.09 s and reported no change even though TextEdit moved. The final check measured both movement and the pilot's verification result. Repeated checks at the end of the document cannot trigger a second scroll.

The two-app trace measured from the acknowledgment showed B opening Calculator from 288 to 2,041 ms. A scrolled from 304 to 488 ms and verified the result at 498 ms. A separate test launched three CLI clients together. Each saved the expected text in a new, owner-only file. The three reviews ran in sequence. Cancelling an active review prevented the file from appearing. Cancelling a queued request left the active client's save intact.

All 29 driver actions had a preceding overlay event for the same agent and request. A window sampler observed the expanded pill or an overlay at all 29 action starts. The foreground app sampler, set to 10 ms, saw no changes during the run. Window geometry and socket writes cannot establish what a person actually saw. The sampler can miss brief changes and switches between windows of the same app.

## Model and privacy checks

The opted-in configuration uses `claude-haiku-5-5`, adaptive thinking and [low effort](https://platform.claude.com/docs/en/build-with-claude/effort) for all three Claude roles. It omits the premium [Fast mode](https://platform.claude.com/docs/en/build-with-claude/fast-mode) parameter. Fresh installations start local-only. Five additional direct synthetic requests returned five correct responses, with a median of 1,098 ms. The schedule comparison took 8.20 s in one local Qwen 3.5 4B run and 2.34 s in the final Haiku run, including local work. Those are individual observations.

An earlier dry run for a missing document sent unrelated foreground-window context to Claude. The pilot now asks for the requested source before reading unrelated window contents. With cloud processing enabled, the same dry run returned `waiting` and recorded only an acknowledgment. There were no content snapshots, model calls or actions recorded. A failed confirmation delivery, disconnected shell or late confirmation write also blocks a pending review.

The [model comparison](2026-12-16-speed-and-accuracy.md) covers other choices. [Freefall](https://github.com/kendrekaran/freefall) includes a provider benchmark with a fixed screen. [OpenDive](https://github.com/zicojiao/opendive) documents a separate executor and task log. [Skydive's published comparison](https://openai.com/index/meet-skydive/) uses a different baseline. No matching cross-product benchmark was run. These results establish no overall speed or accuracy advantage over those products.

## Speech replay

These are synthetic clips replayed at real time through Apple transcription and a local picker against a simulated desktop. They exclude a live microphone and room noise. The timing columns give p50 and p95 in milliseconds.

| Metric | Before | After | Target |
|---|---:|---:|---|
| First transcript, 60 clips | 757 / 801 | 768 / 811 | p50 under 300, missed |
| True turn end, 50 endings | 394.5 / 1,519 | 418.9 / 1,518 | p50 under 500, met |
| Early cut-ins, 60 clips | 16/60 | 2/60 | under 5%, met |
| Forced endings | 9/50 | 6/50 | Track |
| Stop all, 12 events | 0.8 / 4.7 | 1.6 / 5.4 | under 100 in this replay |
| Picker, 84 then 80 calls | 140.2 / 877.5 | 153.2 / 1,037.7 | Track |
| Simulated click, 20 examples | 326.6 / 1,058.9 | 337.4 / 1,182.6 | Includes the 180 ms glide |

The cut-in rate improved. First-word delay and long-tail decisions remain the largest measured gaps. See the [paired recognizer tests](wingsuit-voice-options.md) for provisional text versus stable words.

## Scope and reproduction

The 28 cases are a selected subset of 51. Ten were simple, ten were multi-step and eight were goals. The run used `wingsuit do`, so it exercised the app's background route. Interactive foreground reveal, takeover and display following also have automated tests. The run did not send real messages, pay, delete user data or submit a daily puzzle.

Five additional Safari variants passed on the same build. The first repeat of the Golden Gate case skipped when a full-screen Space hid the test desktop. Once the desktop was visible, Wingsuit saved the verified opening years of both the Golden Gate (1937) and Brooklyn (1883) bridges, opened two requested Wikipedia articles and completed “open example.com in Safari and click Learn more” in 2.30 s. The last task issued one open and one click and verified the destination. The variants explicitly named Safari to leave the default browser unchanged. The seven additional actions each had a preceding overlay event. No foreground app changes were sampled.

A separate live check during development found the correct $4,280.50 invoice in a bounded local Finder folder. The retired puzzle-specific solver results do not measure general computer use.

`make test` passed 1,949 Rust tests, 374 Swift tests including the tools, and 70 Python tests. The default Rust run ignored 19 opt-in tests. The exhaustive solver test ran separately. The span evaluator matched 80/80 cases. Formatting, Clippy, the dependency license check and signature verification passed.

Start with the offline checks. The retired solver is absent from the current build.

```sh
make test
make lint
make deny
wingsuit eval spans
```

For the live subset, read the [fixture and cleanup rules](../../evals/teammate/README.md) first. Use a regular desktop Space, close personal windows in the fixture apps and open Wingsuit. The suite creates and removes temporary test documents and opens public web pages. The schedule task uses the configured planner. The timer covers the CLI request, including confirmation time, and excludes fixture setup and cleanup.

```sh
wingsuit doctor
scripts/qa-teammate.sh --preflight
scripts/qa-teammate.sh --wingsuit "$HOME/.local/bin/wingsuit" \
  g01-offsite-groceries g07-action-items g08-version-file g10-add-expenses \
  g11-handoff-name g12-invoice-totals g13-schedule-change g14-save-totals \
  m02-add-butter m03-swap-day m04-bigger-font m09-rotate-banner \
  m10-learn-more m15-venue-cost m16-split-three m17-fix-typo \
  m18-second-copy m20-scroll-and-open s01-percent s02-times s03-open-calculator \
  s08-macos-version s09-light-or-dark s11-ram s14-open-example \
  s15-read-shopping s16-open-picture s17-scroll-document
wingsuit bench run --stt apple --decide --realtime
```
