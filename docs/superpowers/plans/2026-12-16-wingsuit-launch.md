# Wingsuit Launch (M7) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make Wingsuit public-ready. Then, with the user present, have Wingsuit (directed by Claude over MCP) drive Screen Studio to film, edit and export its own 30-second launch video with licensed music, and draft the X post that says it did.

**Architecture:**
- Six owners, L1–L6. L1, L3, L4 and L5 build small, tested repo pieces now: the hygiene scanner, repo files, CI, demo data, the end card, the music generator and the post counter.
- Two more owners after L5: L5b (the Reddit posts) and L5c (the launch-day traction plan). Their drafts and research are done (`docs/launch/reddit-post.md`, `docs/launch/traction.md`). Each adds one hermetic doc check now. The rest happens after L6.
- L2 and L6 are live work at the gate. L2 rehearses Wingsuit driving Screen Studio. L6 shoots.
- Claude is the director: it sends every request through `wingsuit mcp` (`do_task`) or `wingsuit do`. Wingsuit is the only thing that touches Screen Studio and the demo apps. Any human step is logged and goes into the post's claim audit.

**Tech Stack:**
- Bash and Python 3 standard-library scripts under `scripts/launch/`, tested by `scripts/launch/test-launch.sh` (hermetic).
- GitHub Actions on `macos-26`.
- Screen Studio (the user's subscription), driven through cua-driver by Wingsuit.
- gitleaks and trufflehog, run at the gate.

**Spec:**
- `.superpowers/sdd/2026-12-15-wingsuit/launch-brief.md`, in the main checkout. It is not tracked; its boundaries are copied into Global Constraints below.
- The prep kit, which each task's inputs come from:
  - `docs/launch/screen-studio.md` (L2)
  - `docs/launch/storyboard.md` (L3)
  - `docs/launch/music.md` (L4)
  - `docs/launch/x-post.md` (L5)
  - `docs/launch/hooks.md` (L3: the lowkey.so hook research and the picked hook)
  - `docs/launch/reddit-post.md` (L5b)
  - `docs/launch/traction.md` (L5c)
  - `docs/launch/release-checklist.md` (L1)
- Wingsuit's own spec: `docs/superpowers/specs/2026-12-15-wingsuit-design.md`.

## Global Constraints

- **The gate.** Filming and posting happen only after all of these:
  - every task in `docs/superpowers/plans/2026-12-15-wingsuit.md` is complete, and the final whole-branch review is clean;
  - Task 40 (live e2e), Task 41 B (install), Task 42 (milestone reports) and Task 43 B (permissions) are done with the user present;
  - **everything is confirmed working**: every review is clean, `make e2e` passes and `make eval` passes (its M2 exit goals met), with the results committed;
  - the user has made the repo public.

  L6 and **every post** (X, Reddit, any optional channel) wait for all of this. Nothing is filmed or posted on a partly working build.

  Prep (L1, L3, L4, L5 code, and the L2 research) starts now.
- **The user's calls.** Making the repo public, publishing releases, uploading, posting to X and Reddit, replying in threads and sending modmail belong to the user. No agent runs `git push`, `gh repo edit --visibility`, `gh release create` without `--draft`, posts anywhere, or signs in to X, Reddit or Higgsfield.
- **Higgsfield only if needed.** A generated track (`music.md`) or non-product B-roll or cover frame (`storyboard.md` §8) is used only under the trigger in those sections, with the user's yes. Generated footage never stands in for a product shot.
- **Fake data only.** The shoot uses the `Demo` macOS account, a demo-only mailbox, fictional names (Dana Reyes, Sam Ortiz) and the fixtures in `docs/launch/demo-data/`. It never shows the user's real mail, files, contacts or names, and never shows the Mail test address (`evals.mail_test_address`).
- **No prompts during prep.** Prep never installs, launches or controls Screen Studio, never runs `osascript`, and never does anything that raises a TCC or keychain prompt. Research uses public sources only.
- **Licensed music.** Every music source must allow use in a promo video on X. Its license proof is saved in `docs/launch/music-license/` before the shoot.
- **Wingsuit's rules still hold.**
  - Zero stolen focus for Wingsuit agents. The director, not an agent, may bring the end card or TextEdit forward between shots; those moments are cut.
  - Risky actions stay behind the countdown. Shot 4 always stops; nothing is ever sent.
  - `make test` stays hermetic.
- **Video spec:**
  - 30.0 s ± 0.1 s, 1920×1080, H.264 with AAC, MP4, 60 fps (30 fps is allowed);
  - music on the 128 BPM grid (`storyboard.md` §2), with no fade-in and a fade-out from 28.5 s;
  - no speed-up inside a shot, and at most one 2× speed-up of dead waiting, disclosed in the alt text.
- **The post:** 280 characters or fewer, counted the way X counts (a link is 23 characters, emoji count 2), in Wingsuit's first-person voice. Every claim passes `x-post.md` §4.
- **Placeholders** stay literal in the repo until the user fills them in at the gate: `<REPO_URL>`, `@<HANDLE>`, `<OWNER>`, `<CONDUCT_CONTACT>`.
- **Commits:** `docs:`, `feat:`, `test:` and `chore:` prefixes, small, each ending with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- **Dependencies:** no new crates. The scripts use the Python 3 standard library only (`python3 -I`) and macOS built-ins (`afconvert`, `ffprobe` if installed, `mdls`).

## Review Focus

1. **Personal data on screen during a live take.** This means a notification banner, Mail's To-field autocomplete, a menu-bar app, the terminal prompt or a recent-files list. Expected: none of them, because the shoot runs in the `Demo` account with Do Not Disturb on. L6 step 2 checks every item before each take.
2. **Claim drift.** The post says Wingsuit cut or exported the video when a human or the CLI fallback did it. Expected: every human action is in `docs/launch/shoot-log.md`, and the claim audit removes the claim. L5 step 6 checks the drafts against the log.
3. **The countdown misfires.** A Send lands in shot 4 because `stop` arrived late. Expected: nothing is ever sent, and the only recipient that can exist is the second demo mailbox. L3's fixture test proves every address is a demo or `example.com` address. L6 step 5 checks that the Sent folder is empty after each take.
4. **Screen Studio's editor is opaque to Accessibility.** The timeline would have no roles, so Wingsuit could not cut. Expected: L2 measures it at rehearsal and records whether each edit step worked through AX, through the vision fallback, or by hand. The plan does not assume it works.
5. **The video drifts off the grid or the spec.** Examples: a 31.2 s export, music offset from the cuts, a 4K file. Expected: L6 step 9 checks duration, size, codecs and fps with `ffprobe`. L4's test pins the generated track to 30.000 s and to bar onsets at the 128 BPM bar lines.

---

## File Structure

| Path | Owner | Responsibility |
|---|---|---|
| `scripts/launch/test-launch.sh` | L1 (creates), all | The hermetic test runner for everything under `scripts/launch/` and `docs/launch/`. `make test-launch` runs it, and `make test` calls `make test-launch`. |
| `scripts/launch/hygiene.sh` | L1 | Scans the tree, and with `--history` the whole history, for personal-data and secret shapes. It redacts every value. |
| `scripts/launch/hygiene-allow.txt` | L1 | Allowlisted `path:pattern` pairs: documented false positives |
| `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, `THIRD_PARTY.md`, `.gitleaks.toml`, `.github/**` | L1 | Repo files and CI (`release-checklist.md` §4, §6) |
| `docs/launch/demo-data/{q4.csv, launch-notes.rtf, dana.eml, filler-1.eml, filler-2.eml}` | L3 | Fake demo data |
| `docs/launch/cards/end.html` | L3 | The static end card, with no network requests |
| `scripts/launch/demo-setup.sh` | L3 | Sets up the Demo account's files. `--dry-run` only prints. |
| `scripts/launch/make-music.py`, `scripts/launch/test_make_music.py` | L4 | The original music generator (option A) and its tests |
| `scripts/launch/count-post.py`, `scripts/launch/test_count_post.py` | L5 | The X-weighted character counter and its tests |
| `docs/launch/shoot-script.md` | L2 | The exact Wingsuit commands per step, filled in from the rehearsal |
| `docs/launch/shoot-log.md` | L6 | Takes, timecodes, human actions, claim-audit evidence (no personal data) |
| `docs/launch/hooks.md` | L3 | lowkey.so hook research; the picked hook (H1) |
| `docs/launch/reddit-post.md` | L5b | The subreddit choice and rules, the drafts, the first comment, the posting order |
| `docs/launch/traction.md` | L5c | The launch-day sequence, the reply rules, the ready replies, the counters |

---

### Task L1: Public-release readiness

Prep now, finish at the gate. The input is `docs/launch/release-checklist.md`.

**Files:**
- Create:
  - `scripts/launch/test-launch.sh`, `scripts/launch/hygiene.sh`, `scripts/launch/hygiene-allow.txt`
  - `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, `THIRD_PARTY.md`, `.gitleaks.toml`
  - `.github/ISSUE_TEMPLATE/{bug_report.yml, feature_request.yml, config.yml}`, `.github/pull_request_template.md`, `.github/dependabot.yml`
  - `.github/workflows/{ci.yml, secrets.yml, release.yml}`
- Modify:
  - `Makefile`: a `test-launch` target, and `test` also runs it
  - `README.md`: the `<!-- DEMO -->` slot under the first paragraph, and a "Download" section stub
  - `docs/onboarding.md` §8: drop the machine-specific fingerprint and the terminal-app `tccutil` line
  - `CLAUDE.md`: rename "Toolchain quirks on this Mac" to "Known toolchain quirks"

**Interfaces:**
- Produces:
  - **`scripts/launch/hygiene.sh [--history] [--allow FILE] [DIR]`**. `DIR` defaults to the repo root.
    - It exits 0 when clean and 1 on findings.
    - It prints one line per finding, `finding: <kind> <path>:<line>`, where kind is one of `email`, `home-path`, `phone`, `secret`. With `--history`, the path is `<short-sha>:<path>`.
    - It **never prints the matched value**.
    - What it treats as acceptable:
      - email: `example.com`, `example.org`, `noreply` and `anthropic.com` addresses;
      - home paths: `/Users/{you,me,USER,Demo,a b}`;
      - anything matching an allowlisted `path:regex` line.
  - **`scripts/launch/test-launch.sh`**: runs every `test_*` function in itself, plus `python3 -I -m unittest discover -s scripts/launch -p 'test_*.py'`. It prints `ok   <name>` per test and exits non-zero on the first failure, in the same style as `scripts/test-scripts.sh`.

- [ ] **Step 1: Write the failing tests** in `scripts/launch/test-launch.sh`. Each test builds a throwaway git repo in `mktemp -d`.
  - `test_hygiene_flags_personal_email`: a file with `jane.doe@gmail.test` gives exit 1, and the output has `finding: email notes.txt:1` but not `jane.doe`.
  - `test_hygiene_allows_example_addresses`: `you@example.com` gives exit 0.
  - `test_hygiene_flags_home_path`: `/Users/alice/x` gives `finding: home-path`; `/Users/you/x` gives exit 0.
  - `test_hygiene_flags_secret_shape`: `sk-ant-` followed by 32 alphanumerics gives `finding: secret`, and the value is not printed.
  - `test_hygiene_history_finds_removed_value`: commit an email, then delete it in a second commit. A plain run exits 0; `--history` exits 1 with `<sha>:notes.txt`.
  - `test_hygiene_allowlist`: an `--allow` line `notes.txt:gmail\.test` gives exit 0.
  - `test_repo_files_present`: the files listed under Create, apart from the scripts, exist, and each workflow has a `permissions:` key.
- [ ] **Step 2: Run** `bash scripts/launch/test-launch.sh`. Expect FAIL: `hygiene.sh` is missing.
- [ ] **Step 3: Implement `hygiene.sh`.** Use `git grep -nIE` for the tree and `git log --all -p --format='commit %h'` for history. Track the current commit and path while reading the diff, and match only `+` lines.
- [ ] **Step 4: Run** `bash scripts/launch/test-launch.sh`. Expect the hygiene tests to PASS and `test_repo_files_present` to FAIL.
- [ ] **Step 5: Write the repo files** with the contents in `release-checklist.md` §4 and §6.
  - `ci.yml`: the jobs lint, test, deny and shell on `macos-26`.
  - `release.yml`: runs on tag `v*`. It builds, signs with Developer ID from secrets, notarizes, staples, makes the DMG, and creates a **draft** release.
  - `secrets.yml`: gitleaks.
  - `.gitleaks.toml`: allowlists the fixture paths and the reference docs' placeholders.
- [ ] **Step 6: Run** `bash scripts/launch/test-launch.sh && make lint && make deny`. Expect PASS. If `actionlint` is installed, run `actionlint .github/workflows/*.yml` and expect no output. Don't install it without asking.
- [ ] **Step 7: Run** `scripts/launch/hygiene.sh --history`. Expect exactly the known findings from `release-checklist.md` §3. Allowlist the false positives with a comment that says why. Leave the commit email and the research byline for the user's decision.
- [ ] **Step 8: Commit:** `chore(launch): repo files, CI, hygiene scanner` and `docs: README demo slot, general onboarding §8`.
- [ ] **Step 9 (at the gate, user present):** the user decides on the author email and the byline (`release-checklist.md` §9, rows 1–2). Install gitleaks and trufflehog only after the user agrees to `brew install`. Run both scans as in `release-checklist.md` §2. Expect zero unexplained findings, with results saved in `~/WingsuitLaunch/scans/`.
- [ ] **Step 10 (user present):** in the `Demo` account, run `release-checklist.md` §5: a fresh clone, `./install.sh`, then `wingsuit doctor`. Expect all green.
- [ ] **Step 11 (user only):** `release-checklist.md` §9, rows 2–9. The agent's part ends with a summary of the checklist state.

**Checks:** `make test` (which now includes `test-launch`), `make lint`, `make deny`, and `scripts/launch/hygiene.sh --history` (known findings only).

---

### Task L2: Screen Studio driver

Research is done in `docs/launch/screen-studio.md`. The rehearsal happens at the gate.

**Files:**
- Create: `docs/launch/shoot-script.md`
- Modify: `docs/launch/screen-studio.md` (record each rehearsal answer in §6)
- Test: any Wingsuit bug found gets a hermetic regression test in the owning crate (the Task 40 step 3 rule)

**Interfaces:**
- Consumes:
  - `storyboard.md` §3 (shot requests) and §4 (cut rules);
  - `screen-studio.md` §4 (the steps and draft commands);
  - Task 39's MCP tool `do_task {text, wait, dry_run}`.
- Produces: `docs/launch/shoot-script.md`, a table of `step → exact text sent to do_task → expected outcome → route found at rehearsal (AX / vision / human) → fallback`. L6 sends these strings verbatim.

- [ ] **Step 1 (now): Draft `shoot-script.md`** from `screen-studio.md` §4 and `storyboard.md` §3. Mark every row `route: unknown`.
- [ ] **Step 2 (now): Commit:** `docs(launch): draft shoot script`.
- [ ] **Step 3 (at the gate, user present, Demo account): Rehearse.**
  - The user installs Screen Studio, signs in, and grants it Screen Recording (and Microphone if it asks).
  - The director opens it without bringing it forward: `open -g -a "Screen Studio"`.
  - For each row, first run `wingsuit do --dry-run --json "<text>"`. Record the size of the numbered list and the top pick. Then run it without `--dry-run`.
  - Answer `screen-studio.md` §6, questions 1–7, in that file.
- [ ] **Step 4: Settle the routes.** For each row, set the route to `AX`, `vision` or `human`, and set the fallback.
  - Expected: start and finish via `AX` or a deep link.
  - The editor rows (trim, cut, speed, zoom) may be `vision` or `human`. Write that down plainly, because it feeds `x-post.md` §4.
- [ ] **Step 5: Fix Wingsuit bugs** found in step 3 with TDD: write the failing hermetic test, fix, `make test`. Each fix is its own `fix(<crate>):` commit.
- [ ] **Step 6: Rehearse end to end once:** record about 20 s → finish → trim → add a test tone → export. Run `ffprobe` on the result: `codec_name=h264`, `width=1920`, `height=1080`. Expect PASS.
- [ ] **Step 7: Commit:** `docs(launch): shoot script routes from rehearsal`.

**User present for:** steps 3–6.

---

### Task L3: Storyboard assets and the demo setup

The storyboard is done (`docs/launch/storyboard.md`). Assets are built now; the Demo account is set up at the gate.

**Files:**
- Create:
  - `docs/launch/demo-data/q4.csv`: Region, Revenue, Costs; rows North, South, East, West, Total
  - `docs/launch/demo-data/launch-notes.rtf`
  - `docs/launch/demo-data/{dana.eml, filler-1.eml, filler-2.eml}`
  - `docs/launch/cards/end.html`
  - `scripts/launch/demo-setup.sh`
- Modify: `scripts/launch/test-launch.sh` (new tests)

**Interfaces:**
- Produces:
  - **`scripts/launch/demo-setup.sh [--dry-run]`.** It copies the fixtures into `$HOME/Documents` and `$HOME/Movies/WingsuitLaunch/` and prints the manual Demo-account checklist (`storyboard.md` §5).
    - It refuses to run unless `$USER` is `Demo` or `--dry-run` is given.
    - It never runs `osascript`. `Q4.numbers` is made by the director at the gate, by asking Wingsuit to import `q4.csv` in Numbers.
  - **`end.html`:** inline CSS and SVG only, with the literal `<REPO_URL>` placeholder. It has no `http` URL, no `<script>`, no `<link>` and no `@import`.

- [ ] **Step 1: Write the failing tests:**
  - `test_q4_totals_add_up`: the Total row equals the sum of the four region rows, for both columns.
  - `test_demo_data_is_fake`: `hygiene.sh docs/launch/demo-data docs/launch/cards` exits 0. Every address in the `.eml` files ends in `@example.com` or `@example.org`.
  - `test_end_card_is_offline`: `end.html` has no `http`, `<script`, `<link` or `@import`, and contains the text "I filmed this video myself." and `<REPO_URL>`.
  - `test_demo_setup_dry_run_changes_nothing`: with `HOME` set to an empty tempdir and `USER=someone`, `demo-setup.sh --dry-run` exits 0, prints each step, and leaves the tempdir empty. Without `--dry-run`, it exits 2 with "run this in the Demo account".
- [ ] **Step 2: Run** `bash scripts/launch/test-launch.sh`. Expect FAIL: the files are missing.
- [ ] **Step 3: Write the fixtures, `end.html` and `demo-setup.sh`.** The `.eml` files use demo addresses on `example.com`. At the gate they are imported into the demo mailbox by sending them from the second demo mailbox, with the real demo addresses typed in then and never committed.
- [ ] **Step 4: Run** `bash scripts/launch/test-launch.sh`. Expect PASS.
- [ ] **Step 5: Commit:** `feat(launch): demo data, end card, demo setup script`.
- [ ] **Step 6 (at the gate, user only):**
  - Create the `Demo` macOS account, log in, and set up the demo mailbox.
  - Run `scripts/launch/demo-setup.sh`, then work through its printed checklist: wallpaper, Dock, Do Not Disturb, menu bar, window layout.
  - Check that no fictional name matches anyone in the user's contacts.

---

### Task L4: Music

**Files:**
- Create:
  - `scripts/launch/make-music.py`
  - `scripts/launch/test_make_music.py`
  - `docs/launch/music-license/README.md`: the chosen option, the URL, the track ID, the download date, the license file name
- Modify: `docs/launch/music.md` (the choice)

**Interfaces:**
- Produces:
  - **`make-music.py --out PATH.wav [--bpm 128] [--bars 16] [--seed 7] [--rate 48000]`.** It writes 16-bit stereo PCM WAV.
  - **Functions:**
    - `bar_starts(bpm: float, bars: int) -> list[float]`
    - `render(bpm: float, bars: int, seed: int, rate: int) -> list[tuple[float, float]]`, with samples in [-1, 1]
    - `write_wav(path: str, frames, rate: int) -> None`
  - **The arrangement** follows `music.md` option A's table. That includes the kick drop in bar 13, the hit on bar 16 beat 1, and the fade from 28.5 s.

- [ ] **Step 1: Write the failing tests** in `test_make_music.py`:
  - `test_bar_starts_128`: `bar_starts(128, 16)[8] == 15.0`, and the last element is `28.125`.
  - `test_length_exact`: `len(render(128, 16, 7, 48000)) == 1_440_000`.
  - `test_peak_headroom`: the maximum absolute sample is ≤ `10 ** (-1 / 20)`.
  - `test_deterministic`: two renders with seed 7 are equal; seed 8 differs.
  - `test_onsets_on_bar_lines`: for bars 1–12 and 14–16, the RMS of the 30 ms after each bar start is greater than 2× the RMS of the 30 ms before it.
  - `test_kick_drop_bar_13`: the low-band energy (one-pole low-pass at 150 Hz) in bar 13 is less than 0.5× that of bar 12.
  - `test_fade_out`: the RMS of the last 100 ms is less than 0.05× the RMS of bar 15.
- [ ] **Step 2: Run** `python3 -I -m unittest discover -s scripts/launch -p 'test_make_music.py'`. Expect FAIL with `ModuleNotFoundError`.
- [ ] **Step 3: Implement `make-music.py`** with the standard library only: sine and saw oscillators, a noise hat, an exponential kick, simple ADSR envelopes, and a sidechain duck on the pad, keyed off the kick.
- [ ] **Step 4: Run the tests.** Expect PASS.
- [ ] **Step 5: Render and encode, locally only.** Run `python3 -I scripts/launch/make-music.py --out ~/Movies/WingsuitLaunch/music.wav`, then `afconvert -f mp4f -d aac ~/Movies/WingsuitLaunch/music.wav ~/Movies/WingsuitLaunch/music.mp4`. Neither file is committed.
- [ ] **Step 6: Commit:** `feat(launch): original 128 BPM music generator`.
- [ ] **Step 7 (at the gate, user present):** the user listens to A, and to B and C candidates picked with `music.md` §2–3, then chooses. For B or C, save the license page as a PDF and fill in `music-license/README.md`. For C, put the credit line into `x-post.md` and the README credits.
- [ ] **Step 8: Commit:** `docs(launch): music choice and license proof`.

---

### Task L5: The X post

The drafts are done (`docs/launch/x-post.md`). The final wording is settled at the gate.

**Files:**
- Create: `scripts/launch/count-post.py`, `scripts/launch/test_count_post.py`
- Modify: `docs/launch/x-post.md` (the final pick, the filled claim audit)

**Interfaces:**
- Produces:
  - **`count-post.py [FILE]`** reads `x-post.md`. For every fenced block in §1 and §3 it prints `<chars> <OK|TOO LONG> <first 30 chars>`, and it exits 1 if any block is over 280.
  - **`x_weight(text: str) -> int`**, X's weighted count:
    - each `http(s)://` URL and each `<REPO_URL>` counts 23;
    - `@<HANDLE>` counts 16;
    - code points in U+0000–U+10FF, U+2000–U+200D, U+2010–U+201F and U+2032–U+2037 count 1;
    - everything else counts 2, including each emoji and each CJK character.

- [ ] **Step 1: Write the failing tests:**
  - `test_url_counts_23`: `x_weight("a https://example.com/very/long/path") == 25`.
  - `test_placeholders`: `x_weight("<REPO_URL>") == 23`, and `x_weight("@<HANDLE>") == 16`.
  - `test_emoji_counts_2`: `x_weight("🚀") == 2`.
  - `test_cjk_counts_2`: `x_weight("翼") == 2`.
  - `test_all_drafts_fit`: running `count-post.py docs/launch/x-post.md` exits 0.
- [ ] **Step 2: Run** `python3 -I -m unittest discover -s scripts/launch -p 'test_count_post.py'`. Expect FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run.** Expect PASS. `test_all_drafts_fit` passes against the current drafts, which were measured at 236–270.
- [ ] **Step 5: Commit:** `feat(launch): X-weighted post counter`.
- [ ] **Step 6 (at the gate, after L6):**
  - Fill in the claim audit in `x-post.md` §4 from `docs/launch/shoot-log.md`. Edit or drop each claim that the log does not support.
  - Update the alt text to match the final cut.
  - Run `count-post.py`. Expect exit 0.
- [ ] **Step 7 (user only):** the user chooses a draft, fills in `<REPO_URL>` and `@<HANDLE>` in their own copy, uploads and posts.
- [ ] **Step 8: Commit:** `docs(launch): final post and claim audit`.

---

### Task L5b: The Reddit posts

The research and drafts are done (`docs/launch/reddit-post.md`). The final text is written by the user at the gate.

**Files:**
- Modify:
  - `scripts/launch/test-launch.sh`: one new test
  - `docs/launch/reddit-post.md`: the numbers, the [IF L6] lines, and the r/LocalLLaMA answer

**Interfaces:**
- Consumes:
  - `x-post.md` §4 (the claim audit) and `shoot-log.md` (L6), for the [IF L6] lines;
  - the Task 42 reports, for every `<N_…>` number;
  - `reports/Opendive and Freefall vs Wingsuit.md`, for the r/macapps comparison lines.
- Produces: the final per-subreddit text. It lives in the user's own copy; the repo keeps the drafts and placeholders.

- [ ] **Step 1: Write the failing test** `test_reddit_drafts_are_honest` in `test-launch.sh`. It checks the fenced blocks in `reddit-post.md` §3–4:
  - every body block, meaning every block that is not under a **Title** label, discloses authorship ("I built", "I'm the author", "I'm the developer" or "Author here");
  - every body block mentions "Claude Code";
  - no block, titles included, contains a hype word from a short list (`revolutionary`, `game-changer`, `insane`, `blazing`, `🚀`);
  - `<REPO_URL>` is still a literal placeholder, and `hygiene.sh docs/launch` exits 0.
- [ ] **Step 2: Run** `bash scripts/launch/test-launch.sh`. Expect FAIL until the test's helper (extract the fenced blocks from a section) exists. Then implement it with `awk`, as in L5's counter.
- [ ] **Step 3: Run.** Expect PASS against the current drafts.
- [ ] **Step 4: Commit:** `test(launch): Reddit drafts disclose authorship and the AI-assisted build`.
- [ ] **Step 5 (after the gate, the Reddit owner):**
  - Fill in the `<N_…>` numbers from the Task 42 reports, with their labels.
  - Resolve each [IF L6] line from the claim audit.
  - Recheck the rivals' READMEs for the r/macapps comparison.
  - Re-run the test.
- [ ] **Step 6 (user only):**
  - Re-read each subreddit's live rules page (`reddit-post.md` §1) and send the r/LocalLLaMA modmail.
  - Rewrite each draft in your own words, then post in the order of `reddit-post.md` §5, checking §6 before each post.
- [ ] **Step 7: Commit:** `docs(launch): Reddit numbers and claims filled from the reports`. The final posted text is not committed.

---

### Task L5c: The launch-day traction plan

The plan is done (`docs/launch/traction.md`). It runs on launch day.

**Files:**
- Modify:
  - `scripts/launch/test-launch.sh`: one new test
  - `docs/launch/traction.md`: the model licenses in §3, from `THIRD_PARTY.md`

**Interfaces:**
- Consumes:
  - the X post (L5) and the Reddit posts (L5b);
  - `THIRD_PARTY.md` (L1), for the license reply;
  - the Task 42 reports, for the speed reply.
- Produces: `~/WingsuitLaunch/traction.csv`, outside the repo. It holds the counters at T−1, +1 h, +6 h, +24 h, +72 h and +7 d.

- [ ] **Step 1: Write the failing test** `test_traction_commands_read_only`: every `gh` command in `traction.md` is `gh api` with no `-X`, `--method`, `-f`, `-F` or `--input`. That is, the counters are only ever read.
- [ ] **Step 2: Run.** Expect FAIL until the test exists and parses the table's code spans. Implement it.
- [ ] **Step 3: Run.** Expect PASS.
- [ ] **Step 4: Commit:** `test(launch): traction counters are read-only`.
- [ ] **Step 5 (after L1):** fill in the license reply (§3) from `THIRD_PARTY.md`, and confirm what `./install.sh` downloads for the "is it really local" reply. Commit: `docs(launch): traction replies filled from THIRD_PARTY`.
- [ ] **Step 6 (launch day, user):** run §1's sequence. The traction owner drafts replies and records the counters (read-only `gh api`). The user posts every reply in their own words.
- [ ] **Step 7 (T+7 d):** the traction owner summarises the counters per channel for the user. Nothing is committed: the CSV stays outside the repo.

---

## The gate before L6

**L6 and every post wait until everything is confirmed working:** all reviews are clean, and `make e2e` and `make eval` pass. Until every box below is checked, nothing is filmed and nothing is posted on X, Reddit or anywhere else.

Every box is checked by the controller and confirmed by the user before any take:

- [ ] Every task in `docs/superpowers/plans/2026-12-15-wingsuit.md` is done, and the final whole-branch review is clean.
- [ ] Every review is clean: the whole-branch review, and the reviews of each L task's code (L1, L3, L4, L5, L5b, L5c).
- [ ] `make e2e` passes, and `make eval` passes with the M2 exit goals met. Both results are committed.
- [ ] Task 40 (`make e2e`), Task 41 B (install), Task 42 (milestone reports) and Task 43 B (permissions) are done with the user present, and their results are committed.
- [ ] L1 steps 1–10 are done: the scans are clean, and the fresh-clone install in `Demo` is all green.
- [ ] **The user has made the repo public**, and `<REPO_URL>` is known.
- [ ] L2's rehearsal is done: `shoot-script.md` has a route for every row.
- [ ] L3: the `Demo` account is set up, and the checklist is complete.
- [ ] L4: the music is chosen, and its license proof is saved.
- [ ] Every request in shots 1–8 passes `wingsuit do --dry-run` with the right top pick, 3 times in a row.
- [ ] The user is at the Mac for the whole shoot.

### Owners after the gate (subagents)

Once the gate is passed, the controller dispatches one subagent per lane. Each drafts and checks. **None of them posts, signs in, or sends anything**; the user does all of that.

| Owner | Lane | Inputs | Hands to the user |
|---|---|---|---|
| **Video subagent** | L6 (the shoot, the edit, the export), the hook check (`hooks.md` §3), and the Higgsfield fallback only under its trigger | `storyboard.md`, `hooks.md`, `screen-studio.md`, `shoot-script.md`, `music.md` | The 30 s MP4, the README GIF, the B1 clip, `shoot-log.md` |
| **X subagent** | L5 steps 6–8 (the claim audit, the alt text, the final drafts) | `x-post.md`, `shoot-log.md` | The chosen post and thread, counted by `count-post.py` |
| **Reddit subagent** | L5b steps 5–7 | `reddit-post.md`, `shoot-log.md`, the Task 42 reports | Per-subreddit fact-checked outlines that the user rewrites; the posting order |
| **Traction subagent** | L5c steps 5–7 | `traction.md`, the posts' links once the user has posted | Draft replies on request; the counter log; the T+7 d summary |

The video subagent runs first. The X and Reddit subagents start when `shoot-log.md` is final. The traction subagent starts at T−1.

---

### Task L6: The shoot

At the gate, with the user present the whole time.

**Files:**
- Create: `docs/launch/shoot-log.md`
- Output, not committed: `~/Movies/WingsuitLaunch/wingsuit-launch-30s.mp4`, `~/Movies/WingsuitLaunch/wingsuit-demo.gif`, `~/Movies/WingsuitLaunch/b1-making-of.mov`

**Interfaces:**
- Consumes:
  - `shoot-script.md` (L2): the exact `do_task` strings;
  - `storyboard.md` §3–4 (L3);
  - the music file (L4);
  - the `key-poster` and `frontmost-sampler` tools (Task 40).
- Produces:
  - **`shoot-log.md`**, which records:
    - per take: the take number, the start time, the raw timecode of each shot, the outcome, and any human action (what, when, why);
    - the cut map;
    - whether a speed-up was used;
    - the frontmost-sampler result.

    The log contains no personal data.

- [ ] **Step 1: Preflight.** All gate boxes are checked. Log in to `Demo`. Run `wingsuit doctor`; expect all green. Open Screen Studio without bringing it forward (`open -g -a "Screen Studio"`).
- [ ] **Step 2: Privacy sweep (user and director).**
  - Do Not Disturb is on.
  - The menu bar holds only the allowed items.
  - The terminal prompt is clean.
  - Mail shows only the demo mailbox, and its To field suggests only demo addresses.
  - There are no desktop icons.
  - Expect every item to pass before each take.
- [ ] **Step 3: Rehearsal take.** Run shots 1–8 from `shoot-script.md` with the recording off. Time each shot. Run `frontmost-sampler` during shots 1–5; expect only Stickies.
- [ ] **Step 4: Takes.** Wingsuit starts the Screen Studio display recording (`shoot-script.md`, row "start"). The director sends shots 1–8 in order and opens `end.html` at the end. Wingsuit finishes the recording. Log each take. Do at most 5 takes; stop early when every shot in one take succeeds.
- [ ] **Step 5: After each take,** check the demo mailbox's Sent folder. Expect it to be empty. If anything was sent, stop the shoot and file a bug: that is a countdown failure.
- [ ] **Step 6: Edit through Wingsuit.** Apply the cut map from `storyboard.md` §4 with the `shoot-script.md` editor rows: trim the head and tail, cut between shots on bar lines, turn auto-zoom off, set the background, and add the music at `t0`. Log every step that was done by hand.
- [ ] **Step 7: Export through Wingsuit** with the preset `Wingsuit X 1080p60` (`screen-studio.md` §5) to `~/Movies/WingsuitLaunch/wingsuit-launch-30s.mp4`. Also export the 6–8 s GIF of shots 2–4 for the README.
- [ ] **Step 8: B1 making-of.** Record B1 (`storyboard.md` §6) with `screencapture -v`. The user approves the Screen Recording prompt for the terminal if it appears.
- [ ] **Step 9: Verify the file:**

  ```sh
  ffprobe -v error -show_entries format=duration:stream=codec_name,width,height,r_frame_rate -of compact ~/Movies/WingsuitLaunch/wingsuit-launch-30s.mp4
  ```

  Expect:
  - a duration between 29.9 and 30.1;
  - `h264` at 1920×1080 with `r_frame_rate` of 60/1 or 30/1;
  - `aac` audio.

  If `ffprobe` is missing, use `mdls -name kMDItemDurationSeconds -name kMDItemPixelWidth -name kMDItemPixelHeight` and ask before installing anything.
- [ ] **Step 10: Review with the user.** Watch the video twice, once with the sound off. Check:
  - the hook lands by 1.875 s (H1, `hooks.md`): the bar text and the ghost tag are readable on a phone-width preview (about 390 pt) with the sound off;
  - there is no personal data in any frame (step through at 0.5 s steps);
  - the music hits on the cuts.

  Re-take or re-cut if any check fails.
- [ ] **Step 11: Hand-off.** Give the user the file paths. Then run L5 steps 6–8.
- [ ] **Step 12: Commit** `shoot-log.md`: `docs(launch): shoot log`. The README GIF (`docs/media/wingsuit-demo.gif`, ≤ 10 MB) is committed with `docs: README demo GIF`. The user pushes.

**User present for:** steps 1–11. **User only:** uploading, posting, and pushing the README GIF.
