# Public release checklist (L1)

Date: 2026-12-16 · Owner: L1 · Status: prep. Nothing here has been run yet. The scans run at the gate, and the user makes the repo public.

Rules for this checklist:
- No agent pushes, makes the repo public, creates a release or posts. Those are the user's calls (§9).
- Every scan's output goes to `~/WingsuitLaunch/scans/`, outside the repo. The checklist records only pass or fail, and what was fixed. Never paste a found secret into a commit, a doc or a chat.

## 1. Choose what goes public

- [ ] **Branch.** Publish `main` only, after `build/wingsuit` is merged into it. The local `t3/*` worktree branches and `build/wingsuit` stay local. Push with `git push origin main` (and tags), never `--all` or `--mirror`.
- [ ] **History, keep or squash.** The default is to keep it: the history shows TDD and is part of the story. Squashing only makes sense if §2 or §3 finds something that a rewrite can't remove cleanly.
- [ ] **Untracked material stays out.** `.superpowers/` (the agent work logs), `config.local.toml`, `.env` and `evals/results/` are not tracked. Check with `git ls-files | grep -E '^\.superpowers/|config\.local|\.env$|evals/results'`. Expected: no output.

## 2. Secret scan of the full history

Run both tools on **every ref you will push**, after the merge into `main`:

```sh
# gitleaks: scans every commit by default. In v8.19+ the subcommand is `git`; older versions use `detect`.
gitleaks git --log-opts="--all" --redact --report-path ~/WingsuitLaunch/scans/gitleaks.json .
# trufflehog: clones the local repo to a temp dir first, then scans all history
trufflehog git file://. --results=verified,unknown --json > ~/WingsuitLaunch/scans/trufflehog.json
# The current tree, untracked files included (catches files about to be added):
gitleaks dir --redact .        # older versions: gitleaks detect --no-git
```

- [ ] Both report zero findings, or every finding is a documented false positive. Likely false positives: test fixtures with fake keys, the SHA-256 sums in `docs/reference/ears-models.md`, and the `sk-ant-…` placeholders in `docs/reference/anthropic-http.md`.
- [ ] A real secret in history means: **rotate it first**, then rewrite with `git filter-repo --replace-text`, then scan again.
- [ ] Also grep for this project's own secret shapes: `git log -p --all | grep -nE 'sk-ant-[A-Za-z0-9_-]{20,}|dev-keychain\.pass|BEGIN (RSA|EC|OPENSSH) PRIVATE KEY'`. Expected: only doc mentions of the file name.
- [ ] Add `.gitleaks.toml`, with an allowlist for the known false positives, and a CI job (§6) so it stays clean.

## 3. Personal data in the history, docs and fixtures

Known findings from the prep pass. They are listed by location only, not by their content.

| Where | What | Fix |
|---|---|---|
| **Commit author and committer** on every commit | A personal email address | The user decides: keep it, or rewrite to a GitHub `noreply` address with `git filter-repo --mailmap`. A rewrite changes every hash, so do it **before** the first push. Set `user.email` for future commits either way. |
| `docs/research/2026-12-15-wingsuit-research-and-build-plan.md:3` | A personal byline | Replace it with "The Wingsuit authors", or keep it if the user wants credit. |
| `docs/onboarding.md` §8 | This Mac's certificate SHA-1, and cleanup steps for one developer's terminal app | Make §8 general (no fingerprint, no app-specific `tccutil` line), or move it to a local note. |
| `CLAUDE.md` "Toolchain quirks on this Mac" | Machine-specific notes | Fine to publish, but rename the section to "Known toolchain quirks" |
| `docs/reference/*-fixtures/` | Recorded cua-driver, `/v1/systemone` and LLM responses | Already scrubbed (`docs/reference/cua-driver-mcp.md` §scrubbing: home paths become `/Users/USER`). Check again: no real window titles, app lists, mail subjects, contact names or hostnames. |
| `evals/` (`tasks/fixtures/*.eml`, `commands.jsonl`, `spans.jsonl`, `quick.jsonl`) | Labelled test data | Check that every name and address is fictional (use `example.com` addresses). |
| `proto/fixtures/`, test files | Paths such as `/Users/you`, `/Users/me` | Placeholders, fine |

Checks to run at the gate (each is expected to print nothing unexpected):

```sh
git log --all --format='%an <%ae>%n%cn <%ce>' | sort -u          # every identity that will be published
git grep -nIiE '/Users/[a-z]+' -- . ':!**/fixtures/**' | grep -vE '/Users/(you|me|USER|a b|Demo)\b'
git grep -nIiE '[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[a-z]{2,}' | grep -vE 'example\.(com|org)|noreply|anthropic\.com'
git grep -nIiE '\b(\+?[0-9][0-9 ()-]{8,}[0-9])\b' -- evals docs | head    # phone-number shapes
git log --all -p | grep -nIiE 'mail_test_address *= *"[^"]+@' | grep -v example.com
```

- [ ] Run the same greps on `git log --all -p` (the history), not only the current tree. A personal detail removed later still shows in old diffs.
- [ ] The Mail test address must never appear anywhere. It lives only in `~/Library/Application Support/Wingsuit/config.toml`.

## 4. Repo files

| File | Status | Content |
|---|---|---|
| `LICENSE` | ✅ exists (MIT, "The Wingsuit authors") | — |
| `README.md` | exists; add the demo slot | Under the first paragraph, add `<!-- DEMO -->`, then the video (an X embed link plus a GIF fallback `docs/media/wingsuit-demo.gif`, ≤ 10 MB, from `storyboard.md` B2 or shots 2–4). Add a "Download" section once §7 exists. Add a "Credits" line for the music if it is option C. |
| `CONTRIBUTING.md` | to write | The rules from `CLAUDE.md`, for people: TDD, hermetic `make test`, `make lint`, `make deny` (no GPL or AGPL), conventional commits, small PRs, one clock, zero stolen focus, the blackout list. How to run `make e2e` safely. AI-assisted commits keep their `Co-Authored-By` lines. |
| `SECURITY.md` | to write | Report privately through GitHub's "Report a vulnerability" (private vulnerability reporting, enabled by the user in §9). What is in scope: privacy-mode leaks, blackout bypass, focus stealing, unconfirmed risky actions, the socket and MCP surface. Supported version: the latest release. |
| `CODE_OF_CONDUCT.md` | to write | Contributor Covenant 2.1, with the contact `<CONDUCT_CONTACT>`, a placeholder the user fills in |
| `.github/ISSUE_TEMPLATE/bug_report.yml` | to write | macOS version, Mac model and RAM, the Wingsuit commit, `wingsuit doctor --json` output (with a warning to remove paths and names first), the model stack, steps, expected and actual results |
| `.github/ISSUE_TEMPLATE/feature_request.yml` | to write | The problem, the proposed behaviour, and how it keeps "zero stolen focus" and privacy |
| `.github/ISSUE_TEMPLATE/config.yml` | to write | `blank_issues_enabled: false`, and a link to SECURITY.md for vulnerabilities |
| `.github/pull_request_template.md` | to write | A checklist: tests first, `make test`, `make lint`, `make deny` pass, no new prompts, no non-loopback calls in local-only mode, docs updated |
| `.github/dependabot.yml` | to write | `cargo` weekly and `github-actions` weekly |
| `NOTICE` or `THIRD_PARTY.md` | to write | Bundled ONNX Runtime (MIT), Silero VAD (MIT), Smart Turn (BSD-2-Clause), Whisper features (MIT), and cua-driver (MIT, installed separately) |

## 5. Check the install from a fresh clone (with the user, in the Demo account)

- [ ] `git clone https://github.com/dalton-hq/wingsuit && cd wingsuit && ./install.sh --dry-run`, then `./install.sh`, then `wingsuit doctor`: all green.
- [ ] The Setup window: four grants, one relaunch, all green.
- [ ] The README's quick start works exactly as written.

## 6. CI plan (GitHub Actions on macOS runners)

Runner: `macos-26` (arm64, GA since February 2026; `macos-26-xlarge` if builds are slow). Workflows go in `.github/workflows/`.

| Workflow | Trigger | Jobs |
|---|---|---|
| `ci.yml` | push to `main`, pull requests | **lint:** `rustup show` (the pinned 1.100.1 from `rust-toolchain.toml`), `make lint`. **test:** `brew install onnxruntime`, `export ORT_DYLIB_PATH=$(brew --prefix onnxruntime)/lib/libonnxruntime.dylib`, `make test`. The ONNX model tests print a skip note unless `scripts/fetch-models.sh` runs; run it, with an `actions/cache` keyed on the SHA-256 list. **deny:** `cargo install cargo-deny --locked` (cached), `make deny`. **shell:** `make -C shell` (the runner's Xcode has no stale modulemap, so the VFS overlay is skipped). Ad-hoc signing, with no keychain step. |
| `secrets.yml` | push, PRs, weekly | `gitleaks/gitleaks-action` with `.gitleaks.toml` |
| `release.yml` | tag `v*`, manual | Build, sign with Developer ID, notarize, staple, make the DMG, attach it to a **draft** GitHub Release (§7). It needs the user's secrets (§9). |

- [ ] Never run `make e2e` or `make eval` in CI: they drive real apps.
- [ ] CI must not need Kev, Laya, Ollama or the network beyond fetching crates and models.
- [ ] Cache `~/.cargo/registry`, `target/` and the models.
- [ ] Each workflow sets `permissions: contents: read`, except `release.yml` (`contents: write`).

## 7. Release artifacts

### In-app updates for Apple silicon

1. Set the same increasing `X.Y.Z` in `CFBundleShortVersionString` in [Info.plist](../../shell/Resources/Info.plist) and the workspace [Cargo.toml](../../Cargo.toml). Update the Cargo lockfile. Keep the version and download links in the README in sync.
2. Run `scripts/test-sign-update.sh` and `make test`. The signing test uses disposable keys. Use `scripts/package-mac.sh --unsigned` to test packaging without the publisher key.
3. On a trusted release machine, run `scripts/package-mac.sh` from the reviewed release source. It checks the app, CLI and installer and signs the final ZIP with OpenSSL 3 (`brew install openssl@3`). It does not publish.
4. Attach **all three** files in `build/download` for that version to the same GitHub Release at `dalton-hq/wingsuit`. Keep the names `Wingsuit-X.Y.Z-macOS-arm64.zip`, `.zip.sha256` and `.zip.sig`. Use the tag `vX.Y.Z`, mark it as the latest stable release and publish only when the assets are ready. The updater skips drafts and prereleases and refuses unsigned updates.
5. On a test Mac with the previous updater-enabled version, check the menu, update and verify the version and CLI after relaunch. Check the four permissions in Setup. The original 0.1.0 download requires a manual upgrade.

**Key custody.** The app ships [UpdateKey.pub](../../shell/Resources/UpdateKey.pub). Keep the matching Ed25519 private key in a secure backup outside Git. The signer defaults to `~/Library/Application Support/Wingsuit Release/update-key.pem`. On another release machine, set `WINGSUIT_UPDATE_PRIVATE_KEY` to an absolute path outside the checkout, owned by the signing user with mode 600 or 400. Never put the private key in a release, repository, build log or app. Users need no keys or signing tools.

For a new distribution only, `scripts/sign-update.sh --init` creates a key pair and refuses to overwrite either file. Retain the existing key across releases. Losing it requires a manual bootstrap. This ZIP signature authenticates the update before extraction. Apple notarization is a separate step.

### Developer ID and notarization

Today's `./install.sh` builds from source and signs with a local self-signed "Wingsuit Dev" identity. That is fine for developers, but a download for everyone needs a Developer ID.

- [ ] **Signing:** `codesign --force --options runtime --timestamp --entitlements shell/Resources/Wingsuit.entitlements -s "Developer ID Application: <NAME> (<TEAMID>)"`. Sign the nested code first: `Contents/Frameworks/libonnxruntime.dylib`, the bundled `wingsuit` core binary, and then the app.
- [ ] **Library validation:** the app bundles `libonnxruntime.dylib` (`shell/Makefile`). Signed with the same Team ID, the entitlement `com.apple.security.cs.disable-library-validation` may no longer be needed. Try removing it for release builds: notarization accepts it, but it weakens hardening.
- [ ] **Notarize:** `xcrun notarytool submit Wingsuit.dmg --key <AuthKey.p8> --key-id <KEY_ID> --issuer <ISSUER_ID> --wait`, then `xcrun stapler staple Wingsuit.dmg`. Check with `spctl -a -vvv -t install Wingsuit.dmg` and `spctl -a -vvv Wingsuit.app`.
- [ ] **DMG:** `hdiutil create -volname Wingsuit -srcfolder Wingsuit.app -ov -format UDZO Wingsuit-<version>.dmg`, plus a `SHA256SUMS` file.
- [ ] **cua-driver is not bundled.** The app still needs `cua-driver` 0.76.3 from its own installer. Either the first-run Setup window offers the install command, or the release notes say to run it. Decide at the gate: bundling would need its license (MIT) in NOTICE and its own signing.
- [ ] **Grants carry over:** a Developer ID build has a different designated requirement from the "Wingsuit Dev" build, so macOS asks for the four grants once more after switching. Put that in the release notes.
- [ ] **Homebrew:** start with the user's own tap, `dalton-hq/homebrew-wingsuit`, with `Casks/wingsuit.rb` (`url` to the DMG on GitHub Releases, `sha256`, `depends_on macos: ">= :tahoe"`, `depends_on arch: :arm64`, `app "Wingsuit.app"`, a `zap` stanza for `~/Library/Application Support/Wingsuit` and `~/Library/Caches/Wingsuit`). Homebrew 5 audits casks for signing and notarization. The official `homebrew/cask` also needs notability, so submit there only later.
- [ ] Install with `brew install --cask dalton-hq/wingsuit/wingsuit`, and test it in the Demo account.

## 8. Final pre-public pass

- [ ] `make test`, `make lint` and `make deny` pass on `main`.
- [ ] `ci.yml` is green on a push made while the repo is still private.
- [ ] The repository settings are ready (§9).
- [ ] The README's demo slot has the GIF; the X link is added after posting.
- [ ] Docs links resolve (`lychee` or `markdown-link-check` on `*.md`, offline mode for relative links).

## 9. What only the user can do

| # | Action | When |
|---|---|---|
| 1 | Decide: keep the commit email, or rewrite it to `noreply` (§3) | before the first push |
| 2 | Create the GitHub repo (owner, name `wingsuit`), then push `main` | at the gate |
| 3 | Turn on private vulnerability reporting, Dependabot alerts and secret scanning with push protection; add branch protection on `main` (CI required) | after the push, while still private |
| 4 | Join the Apple Developer Program (US$99 a year) and create the "Developer ID Application" certificate | before §7 |
| 5 | Create an App Store Connect API key for `notarytool`, and add the repo secrets: `DEVELOPER_ID_P12` (base64), `DEVELOPER_ID_P12_PASSWORD`, `NOTARY_KEY_P8`, `NOTARY_KEY_ID`, `NOTARY_ISSUER_ID` | before `release.yml` runs |
| 6 | Create the Homebrew tap repo `dalton-hq/homebrew-wingsuit` | after the first release |
| 7 | Fill in `<CONDUCT_CONTACT>`, `<REPO_URL>`, `@<HANDLE>` and `<OWNER>` | at the gate |
| 8 | **Make the repository public** | the gate before L6 |
| 9 | Publish the draft GitHub Release | after notarization passes |
| 10 | Upload the video and post on X | after L6 |

## Sources

- gitleaks: https://github.com/gitleaks/gitleaks (history is scanned by default; `detect` and `protect` became `git` and `dir` in v8.19)
- trufflehog: https://github.com/trufflesecurity/trufflehog (`trufflehog git file://…`)
- GitHub macOS 26 runners GA: https://github.blog/changelog/2026-02-26-macos-26-is-now-generally-available-for-github-hosted-runners/
- Homebrew casks: https://docs.brew.sh/Acceptable-Casks, https://docs.brew.sh/Cask-Cookbook, https://docs.brew.sh/How-to-Create-and-Maintain-a-Tap; Homebrew 5 signing and notarization audit: https://workbrew.com/blog/homebrew-5-0-0
- Contributor Covenant: https://www.contributor-covenant.org/
