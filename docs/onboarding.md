# Set up Wingsuit

## Downloaded the Mac app?

Drag **Wingsuit.app** to Applications and open it. In Setup, download the local model or choose a provider in Settings → Models. Grant [the four permissions](permissions.md), then relaunch when prompted. The download includes the desktop driver and speech tools. You can skip the Terminal steps below. See [first launch](../README.md#quick-start) for details.

For **Always** listening, use the Kev card in Setup or Settings → Voice. You can skip Kev if you hold or tap ⌥ Space or type your requests. Let any model downloads finish before relaunching.

If you switch from an older download to an interim release, macOS may ask you to approve access again. Interim updates and reinstalls use the same certificate, so those grants should carry over. Switching to the first Developer ID release may trigger one more round of approvals. Open **Setup…** from the Wingsuit menu to check access. See [If something asks again](#if-something-asks-again).

## Building from source

## At a glance

| # | Step | Where | What macOS shows you | Needed? |
|---|---|---|---|---|
| 1 | `make setup` | Terminal | nothing | yes |
| 2 | cua-driver installed | Terminal | nothing | yes |
| 3 | Claude sign-in | Terminal and browser | a browser sign-in page | optional |
| 4 | Mail test address | Terminal | nothing | only for `make e2e` and `make eval` |
| 5 | Grant Wingsuit.app four permissions | Wingsuit's Setup window | four system prompts, then one relaunch | yes |
| 6 | Cloud consent | Wingsuit | Wingsuit's own question, once | only if you want cloud models |
| 7 | Check | Terminal | nothing | yes |
| 8 | Old cleanup | Terminal | your login password, at most once | optional |

Terminal steps come first, so all the clicking happens together in step 5.

## 1. `make setup` (no prompts, no admin password)

```sh
make setup          # do it
make setup-check    # only report what it would do
```

Each step says what it is doing and skips work that is already done, so you can rerun it at any time. It never uses `sudo` and never opens a window.

1. **ONNX Runtime.** Runs `brew install onnxruntime` if it is missing. The speech end-of-turn models (Silero VAD, Smart Turn) run on it.
2. **The signing identity.** Runs `shell/scripts/make-dev-identity.sh`, which creates a self-signed "Wingsuit Dev" code-signing identity. It lives in its own keychain, `~/Library/Keychains/wingsuit-dev.keychain-db`. [Why rebuilds stop asking](#why-rebuilds-stop-asking) explains why this ends the repeated prompts.
3. **Speech models.** Runs `scripts/fetch-models.sh`, which downloads about 10 MB into `~/Library/Caches/Wingsuit/models` and checks the SHA-256 of each file.
4. **Test folder.** Creates `~/WingsuitTests/`. The live tests write their files there and nowhere else.
5. **Checklist.** Prints the permission checklist from step 5 below, with the current status of cua-driver, Claude and the mail address.

### Optional: all the local models in one command

`./install.sh --local` (or, once Wingsuit is built, `wingsuit models install`) runs `scripts/install-local.sh`. It installs and starts Ollama, pulls the language models named in your config, sets up Kev and fetches the speech models, and skips what is already there. It never uses `sudo`, never opens a window and needs no Docker (`--with-laya` is the one opt-in that does). `--dry-run` shows the plan, `--no-kev` and `--no-speech` skip a part, and `--voxtral` adds Voxtral, the 9 GB speech model. Wingsuit uses Apple's speech-to-text on every Mac until you choose Voxtral in Settings.

## 2. cua-driver (nothing to grant)

cua-driver is how Wingsuit's agents click and type in other apps without taking your cursor or focus. `make setup` reports whether it is installed. If it is missing, install the pinned version (this needs no admin password):

```sh
curl -fsSL https://cua.ai/driver/install.sh -o /tmp/cua-install.sh
CUA_DRIVER_RS_VERSION=0.76.3 CUA_DRIVER_RS_TELEMETRY_ENABLED=0 \
  /bin/bash /tmp/cua-install.sh --no-connect --no-modify-path --no-test
```

**You don't grant cua-driver anything.** Wingsuit starts it embedded (`cua-driver serve --embedded`) from inside Wingsuit.app. macOS then charges its Accessibility and Screen Recording use to Wingsuit.app, so the grants in step 5 cover it. You get one entry in System Settings and no second prompt (`docs/reference/cua-driver-mcp.md` §2).

Don't run `cua-driver permissions grant` or a plain `cua-driver mcp`. Both start the standalone CuaDriver.app, which asks for its own "Cua Driver" grants. Wingsuit never needs those.

## 3. Claude sign-in (optional)

A fresh install is private: every model runs on this Mac, and nothing leaves it. Claude only helps with hard steps, and only after you sign in **and** agree in step 6.

```sh
ant auth login        # opens a browser once
```

Use `ant auth login` rather than `ANTHROPIC_API_KEY`:
- Apps opened from Finder or with `open` don't see variables exported in your shell profile. So a key in `~/.zshrc` only reaches a core started from that shell, for example `make run`.
- A stale exported `ANTHROPIC_API_KEY` wins over a good `ant` login (`docs/reference/anthropic-http.md`, Credentials).

The login lasts some weeks. When it expires, Wingsuit says "Sign in again", and you run `ant auth login` once more.

## 4. Mail test address (only for `make e2e` and `make eval`)

The live Mail tests send real messages, so they need an address that you own:

```sh
wingsuit config set evals.mail_test_address you@example.com
```

Until the `wingsuit` CLI exists, add this to `~/Library/Application Support/Wingsuit/config.toml` instead:

```toml
[evals]
mail_test_address = "you@example.com"
```

That file is outside the repo, so the address is never committed. `config.local.toml` is gitignored too.

## 5. Grant Wingsuit.app four permissions (the only clicking)

Build and open the app (`make app && open shell/build/Wingsuit.app`). On first launch, its Setup window lists the four grants with an **Allow…** button each. Each button raises the system prompt or opens the right pane. Work down the list in this order: it puts both of the grants that need a relaunch at the end, so you relaunch once instead of twice.

| Order | Permission | Why Wingsuit needs it | How macOS asks | Pane |
|---|---|---|---|---|
| 1 | **Microphone** | to hear voice commands and use Always listening on this Mac | a dialog: click **Allow** | Privacy & Security › Microphone |
| 2 | **Accessibility** | to read controls, click buttons and type in other apps | a dialog, then turn on **Wingsuit** in Settings | Privacy & Security › Accessibility |
| 3 | **Input Monitoring** | to stop all agents when you press Esc twice and pause an agent when you take over | turn on **Wingsuit** in Settings; if macOS offers **Quit & Reopen**, choose **Later** | Privacy & Security › Input Monitoring |
| 4 | **Screen & System Audio Recording** | to read text in windows that Accessibility cannot read | turn on **Wingsuit** in Settings, then **Quit & Reopen** (or quit and reopen it from the menu) | Privacy & Security › Screen & System Audio Recording |

To open a pane yourself:

```sh
open "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
open "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
open "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
open "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
```

These anchors were checked against this Mac's System Settings (macOS 26.5).

**Not needed: Speech Recognition.** Apple's on-device transcriber works without it (`docs/reference/apple-shell-apis.md`, finding 2). Wingsuit never asks for it. If a pane lists Wingsuit there, you can leave it off.

**Not needed by Wingsuit.app: Full Disk Access, Automation for any app, or an admin password.** The only Automation prompts are for developers running `make eval`: see [Only for `make eval`](#only-for-make-eval).

Only the **Allow…** buttons in Setup and Settings → Privacy ask macOS for access. If you press ⌥ Space or the panel’s mic before granting access, the bar shows a microphone warning. Open it to check the permission in Privacy.

Relaunch once at the end, even if macOS didn't offer to, because the embedded cua-driver reads its grants only at start. The Setup window offers **Relaunch Wingsuit** when Input Monitoring or Screen Recording is still off after you asked, and when Accessibility turned on while the window was open. The new copy starts only after the old one has quit. If the old core is still shutting down, the new copy's core waits up to 3 seconds for it to finish, and the app uses whichever core answers. After the relaunch, every row in the Setup window is green, and the window doesn't open on its own again. It stays available as **Setup…** in the menu-bar menu.

## 6. Cloud consent (once, only if you want cloud models)

Cloud models need a provider: a Claude sign-in (`ant auth login`) or a key pasted under Settings › Models › Providers. Before anything leaves this Mac, Wingsuit asks:

> Use cloud models? Your requests and the text of the window an agent works in go to the provider you pick, and a picture of that window when an agent needs to see it. Apps on your Never look at list are never sent.

When Wingsuit finds your Claude sign-in, it asks in the Setup window's **Cloud models** row while that window is open, and otherwise in a card above the bar. If you close Setup without answering, the card comes back. With only a provider key, pick **Cloud** under Settings › Models › Runs on, and the question opens there.

- **Use cloud** turns on the cloud models.
- **Stay local** keeps everything on this Mac. Runs on is the one place to change it later: switching back to **On this Mac** withdraws your yes.

## 7. Check

```sh
wingsuit doctor
```

It checks cua-driver and its permissions as Wingsuit sees them, the model endpoints, the ONNX files and your Claude credentials, and gives a fix for each failure. The Setup window shows the same checks.

## 8. Optional cleanup (you run these yourself)

**An old signing identity in your login keychain.** If you built a very early Wingsuit, it may have left a "Wingsuit Local Dev" identity in your login keychain, with the private key "wingsuit-dev". Using it from `codesign` caused repeated "codesign wants to access key 'wingsuit-dev'" prompts. Nothing uses it any more. Find its SHA-1, then delete it:

```sh
security find-identity -v ~/Library/Keychains/login.keychain-db | grep "Wingsuit Local Dev"
security delete-identity -Z <SHA-1 from the line above> ~/Library/Keychains/login.keychain-db
```

macOS may ask for your login password once, because the identity is in your login keychain. That is the only reason. Wingsuit's own scripts never touch the login keychain.

**A grant your terminal got by accident.** A probe run from a terminal uses the terminal's grants, not Wingsuit.app's. If one gave your terminal app a permission it doesn't need (Speech Recognition, say), turn it off in Privacy & Security, or reset it with `tccutil reset <Service> <terminal bundle id>`.

## Why rebuilds stop asking

macOS uses the app’s **designated requirement** to recognize the app you granted access to. Run `codesign -d -r- /Applications/Wingsuit.app` to check your installed copy.

- An ad-hoc build shows `cdhash H"…"`. A new build changes that hash and can trigger fresh prompts.
- Interim downloads use a single “Wingsuit Interim” certificate. It is self-signed, so macOS may block first launch. You don’t need to install a certificate.
- Developer ID releases use Wingsuit’s bundle identifier and Apple team. Updates from the same team can keep access even after the certificate is renewed.
- After `make setup`, local builds use the same “Wingsuit Dev” certificate. The requirement reads `identifier "dev.wingsuit.app" and certificate leaf = H"…"`. Keep the dev keychain and use **Check for Updates…** to preserve that identity. Manually replacing a locally signed app with a public download switches identities.

Signing itself is prompt-free too:
- The identity's private key sits in a dedicated keychain, `~/Library/Keychains/wingsuit-dev.keychain-db`, not in your login keychain. It was imported with `codesign` on its access list, and `set-key-partition-list` lets Apple's tools use it without asking.
- The keychain has a random password, stored in `~/Library/Application Support/Wingsuit/dev-keychain.pass` (mode 0600). It holds nothing but this self-signed dev key, which no one else trusts, so storing the password in a file is acceptable. `shell/scripts/sign.sh` unlocks the keychain before each build, and auto-lock is off.
- The certificate is deliberately left untrusted. Trusting it would need a password prompt, and macOS's privacy grants don't depend on trust.

To see it on your Mac:

```sh
shell/scripts/make-dev-identity.sh --check     # prints the identity's SHA-1
codesign -d -r- shell/build/Wingsuit.app      # certificate leaf = H"<that SHA-1, lower case>"
make test-signing                             # signs two builds and shows the requirement is identical
```

## If something asks again

| What you see | What it means | What to do |
|---|---|---|
| "codesign wants to access key …" | Something signed with a login-keychain key, not Wingsuit's scripts | Click **Deny**. Run `make setup`, then build again. A build that hangs on a prompt stops by itself after 30 s and says so. |
| A Wingsuit permission prompt after a download or reinstall | The old build was ad-hoc signed or the signing identity changed | Open **Setup…** and approve missing access, then relaunch. If a switch is on but still fails after relaunch, remove just the stale Wingsuit entry in that pane and add the installed app again. |
| Permission prompts after each local rebuild | The build may have fallen back to ad-hoc signing | Check `codesign -d -r- shell/build/Wingsuit.app`. If it shows `cdhash H"…"`, run `make setup` and rebuild. Keep the same dev keychain. |
| A grant is on, but the feature still fails | macOS caches the answer per process | Quit and reopen Wingsuit. That also restarts the embedded cua-driver. |
| Behaviour differs when you run the core from a terminal | A core started from a terminal (`make run`, `cargo run -p wingsuit`) uses the terminal's grants, not Wingsuit.app's | Expected. Test permissions through the app. |
| A request for the "wingsuit-dev" keychain password | The dev keychain is locked after a restart until the next build unlocks it | Click **Cancel**. Nothing but the build needs it. To unlock it by hand: `security unlock-keychain -p "$(cat ~/Library/Application\ Support/Wingsuit/dev-keychain.pass)" ~/Library/Keychains/wingsuit-dev.keychain-db` |
| macOS asks you to re-confirm Screen Recording months later | macOS's own periodic check | Allow. It is not caused by rebuilding. |

Starting over:
- **Wingsuit's grants only:** `tccutil reset All dev.wingsuit.app`. No password is needed, and Wingsuit asks again on next launch.
- **A new signing identity:** `shell/scripts/make-dev-identity.sh --reset`. The certificate changes, so macOS asks for all four grants once more. Remove the old Accessibility and Input Monitoring entries first with `tccutil reset Accessibility dev.wingsuit.app` and `tccutil reset ListenEvent dev.wingsuit.app`, because a stale entry for the old certificate can look "on" and still not work.

## Where things live

| What | Path |
|---|---|
| Dev signing keychain | `~/Library/Keychains/wingsuit-dev.keychain-db` |
| Its password | `~/Library/Application Support/Wingsuit/dev-keychain.pass` (0600) |
| Config (with `evals.mail_test_address`) | `~/Library/Application Support/Wingsuit/config.toml` |
| Speech models | `~/Library/Caches/Wingsuit/models/` |
| Live-test files | `~/WingsuitTests/` |
| App entitlements | `shell/Resources/Wingsuit.entitlements`: microphone under the hardened runtime, and loading Homebrew's ONNX Runtime |

## Only for `make eval`

You can skip this unless you run the evals. `make eval` drives Safari, Notes, Mail, Calendar, Music, Finder, TextEdit and Numbers with `osascript` to set up and check each run. macOS asks permission the first time each is scripted. Those prompts come from your **terminal app**, not from Wingsuit.app, and Wingsuit never triggers them.

Raise them all once, in one sitting, instead of in the middle of a run:

```sh
make setup-evals-check   # prints the plan, changes nothing
make setup-evals         # asks for each permission; stay at the keyboard
```

It prints what it is about to do before each prompt. Allow your terminal for every app it lists, and turn your terminal on under Privacy & Security › Accessibility if it asks. On success it records `~/Library/Application Support/Wingsuit/evals-setup-ok`, and `make eval` refuses to start without that file.

## Rebuild the same app

Use `make dev` when you want to try code from another branch or test local edits. To use the installed version again without rebuilding, open `/Applications/Wingsuit.app` as usual.

Quit Wingsuit, switch to the branch you want to try, then run `make dev` from the repository root. This runs [the local build script](../scripts/dev.sh). **It replaces the app in Applications.** To switch back, repeat these steps on the original branch.

- The script checks that Wingsuit is closed and that the destination belongs to Wingsuit.
- It builds the app in a temporary folder and checks its signing identity before moving the installed copy.
- It keeps a backup during the move. If the move fails, it tries to restore that backup. If the move succeeds, it removes the backup and opens Wingsuit.

All branches use the same settings, traces and logs in `~/Library/Application Support/Wingsuit`. Keep the Wingsuit Dev keychain so macOS can recognize future builds. The first switch from an ad-hoc build may require permission again.
