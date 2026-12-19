# Contributing to Wingsuit

Thanks for helping. Wingsuit drives other people's apps on their own Mac, so a few rules matter more here than in most projects. Read them before your first PR.

## Set up

You need macOS 26 or later on Apple silicon, the Command Line Tools and Homebrew.

```sh
git clone https://github.com/dalton-hq/wingsuit
cd wingsuit
make setup        # one-time developer setup, no prompts, no admin password
make test         # the hermetic suite
```

`./install.sh` builds and installs the app if you want to run it. [docs/onboarding.md](docs/onboarding.md) explains the permissions and the signing identity.

The Rust toolchain is pinned in `rust-toolchain.toml`. ONNX Runtime comes from Homebrew (`brew install onnxruntime`) and is loaded at run time. The Makefile sets `ORT_DYLIB_PATH` for you. Export it yourself when you run `cargo test -p wingsuit-ears` outside `make`.

Build Swift only through `make -C shell …`. It works around a toolchain quirk on Macs with only the Command Line Tools (see [CLAUDE.md](CLAUDE.md)).

## The rules

1. **Tests first.** Write the failing test, watch it fail, then write the code. Every feature and every bug fix comes with a test.
2. **`make test` is hermetic.** It never drives a real app, opens the mic or calls the network. Use the fakes: `FakeDriver`, `FakeDecider`, `FakeLlm` and the fake shell peer. Tests that need the real desktop, a model server or the network are `#[ignore]` and run through `make e2e`, `make eval` or `cargo test -- --ignored`.
3. **Zero stolen focus.** Wingsuit never activates or raises an app, moves the user's cursor or retries in the foreground on its own. The user's real mouse and keyboard are used only after the user says yes.
4. **Privacy.** Apps on the "Never look at" list are never captured, read or sent anywhere. In local-only mode, nothing leaves loopback, and a test checks it.
5. **One clock.** Timestamps are `CLOCK_UPTIME_RAW` nanoseconds: `wingsuit_proto::clock::now_ns()` in Rust and `clock_gettime_nsec_np(CLOCK_UPTIME_RAW)` in Swift.
6. **Agent first.** Wingsuit is a general computer-use agent. Don't fix a failure with a phrase parser, a regular expression for one site or a special case for one app. Give the agent the information or the action it was missing.
7. **Permissive licenses only.** Add crates only through `[workspace.dependencies]` in the root `Cargo.toml`. `make deny` fails on GPL, LGPL and AGPL. Never use cua's AGPL perception extension.

## Before you open a PR

```sh
make test     # Rust workspace, Swift shell tests and script self-tests
make lint     # rustfmt and clippy with -D warnings
make deny     # license gate
```

- Keep PRs small, with one change each.
- Use conventional commit prefixes: `feat:`, `fix:`, `test:`, `docs:`, `chore:`.
- AI-assisted commits keep their `Co-Authored-By` lines.
- Update the docs a change touches: README, `docs/`, the settings copy.
- A change that adds a macOS permission prompt, or a network call in local-only mode, needs a reason in the PR description.

## Live tests

`make e2e` and `make eval` drive real apps (TextEdit, Notes, Safari, Mail and others). Run them only when you are at the Mac, with your own documents closed. They write only to `~/WingsuitTests/` and send mail only to the test address in your local config. Use made-up data in every fixture: no real names, addresses or accounts. Read [evals/README.md](evals/README.md) first.

## Reporting bugs

Use the bug report form. Include the output of `wingsuit doctor --json`, but remove paths and names first. For a security or privacy problem, don't open an issue: see [SECURITY.md](SECURITY.md).
