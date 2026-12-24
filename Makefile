# Wingsuit build entry points. See CLAUDE.md for how agents should use them.
SHELL := /bin/bash
CARGO ?= cargo
export ORT_DYLIB_PATH ?= /opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib

.PHONY: all build test lint fmt deny prune setup setup-check setup-evals setup-evals-check evals-ready test-scripts test-signing test-launch launch-music launch-montage shell shell-test app run-app snapshots

# Release core first, then the app, which bundles target/release/wingsuit.
all: build
	$(MAKE) app

# One-time developer setup: ONNX Runtime, the "Wingsuit Dev" signing identity
# (dedicated keychain, no prompts), speech models, ~/WingsuitTests, and the
# permissions checklist. Safe to rerun. See docs/onboarding.md.
setup:
	scripts/setup.sh

# What `make setup` would do, changing nothing.
setup-check:
	scripts/setup.sh --dry-run

# Opt-in, one time, with you at the keyboard: raises every macOS Automation prompt that
# `make eval` needs (Safari, Notes, Mail, Calendar, Music, Finder, TextEdit, Numbers, System
# Events) so none appears mid-run. The prompts come from your terminal app, not Wingsuit.app.
# Records success in ~/Library/Application Support/Wingsuit/evals-setup-ok.
setup-evals:
	scripts/setup-evals.sh

# What `make setup-evals` would do, changing nothing.
setup-evals-check:
	scripts/setup-evals.sh --dry-run

# `make eval` depends on this: it fails until `make setup-evals` has recorded success.
evals-ready:
	scripts/setup-evals.sh --check

# Hermetic tests for the setup and signing scripts (no keychain, no network).
test-scripts:
	scripts/test-scripts.sh

# Hermetic tests for the launch kit (scripts/launch): the soundtrack and the video edit pipeline.
# Needs python3 with numpy and Pillow, and ffmpeg. Renders into temp dirs; plays nothing.
test-launch:
	python3 -m unittest discover -s scripts/launch/tests -v

# The launch soundtrack: docs/launch/media/music.wav and music.mp3 (same bytes every run).
launch-music:
	python3 scripts/launch/make-music.py --mp3

# The pill's real states, one per beat (docs/launch/media/pill-montage.mp4). Renders from
# shell/build/snapshots (make -C shell snapshots first), or SNAPSHOTS=DIR.
launch-montage:
	python3 scripts/launch/pill-montage.py $(if $(SNAPSHOTS),--snapshots $(SNAPSHOTS))

# Signs throwaway binaries with the real dev identity. Touches the dedicated
# keychain, so it is not part of `make test`.
test-signing:
	scripts/test-signing.sh

build:
	$(CARGO) build --workspace --release

# Hermetic only. CI can run the shell and script suites while Rust builds.
.PHONY: test-rust test-shell-and-scripts test-helpers test-teammate
test: test-rust test-shell-and-scripts

test-rust:
	$(CARGO) test --workspace

test-shell-and-scripts: shell-test test-helpers test-teammate

test-helpers:
	python3 scripts/package-examples.py --check
	python3 -B -m unittest scripts.test_bench_local_models scripts.test_release_mac scripts.test_slim scripts.test_speech_server
	models/test-kev.sh
	# The Ask-socket driver for the real-app agent eval: a stand-in core only.
	python3 -B -m unittest scripts.test_qa_ask

test-teammate:
	# The teammate suite's runner: fake desktop and stub wingsuit only.
	scripts/qa-teammate.sh --self-test

lint:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --workspace --all-targets -- -D warnings

fmt:
	$(CARGO) fmt --all

deny:
	$(CARGO) deny check licenses

# Delete the build folders (target/) of worktrees that are done with them: merged,
# clean, idle for an hour and not in use. `scripts/prune-builds.sh --dry-run` lists them.
prune:
	scripts/prune-builds.sh

# Swift shell. All Swift builds go through shell/Makefile (CLT-only toolchain quirks live there).
shell:
	$(MAKE) -C shell build

shell-test:
	$(MAKE) -C shell test

app:
	$(MAKE) -C shell app

# Renders every bar state, overlay mark, panel and settings page to shell/build/snapshots/*.png
# (offscreen; no window, no activation). Compare them with docs/design/wingsuit-overlay-designs.pdf.
snapshots:
	$(MAKE) -C shell snapshots

# Launches in the background (open -g): no activation, no stolen focus.
run-app:
	$(MAKE) -C shell run-app

# Build from source and install Wingsuit.app, cua-driver and the speech models. `./install.sh --dry-run`
# prints every step and changes nothing. Options: --no-kev, --with-kev, --with-laya, --pull-models.
.PHONY: install dashboard
install:
	./install.sh

# The static latency dashboard (docs/latency/index.html) from the last bench run.
dashboard:
	$(CARGO) run --release -p wingsuit -- bench report --last --html docs/latency/index.html

# The core, the doctor and the model servers (Task 32).
.PHONY: run doctor models-up
# Runs the core in the foreground, serving the shell socket. Ctrl-C stops it.
run:
	$(CARGO) run --release -p wingsuit -- run

# Read-only checks: cua-driver, permissions, model servers, ONNX files, credentials, the app.
doctor:
	$(CARGO) run --release -p wingsuit -- doctor

# Starts Kev (and Laya when models.quick_endpoint is on port 8081) and waits until they answer.
models-up:
	$(CARGO) run --release -p wingsuit -- models up

# The latency bench (M0). Renders the speech fixtures once (`say -o` plays nothing), plays them
# through the ears and types each text into the core against a fake driver, then writes
# build/latency.html. STT is Wingsuit.app's file transcriber when it is built, else none
# (`make bench BENCH_STT=none` forces none). --decide uses the configured picker and falls back
# to an instant fake when it is not answering; the bench never starts Kev.
.PHONY: bench
BENCH_STT ?= auto
bench:
	@if [ -z "$$(ls -A evals/audio/generated 2>/dev/null)" ]; then evals/audio/generate.sh; fi
	@stt="$(BENCH_STT)"; \
	if [ "$$stt" = auto ]; then \
	  if [ -x shell/build/Wingsuit.app/Contents/MacOS/Wingsuit ]; then stt=apple; else stt=none; fi; \
	fi; \
	echo "wingsuit bench run --stt $$stt --decide"; \
	$(CARGO) run --release -p wingsuit -- bench run --stt $$stt --decide
	$(CARGO) run --release -p wingsuit -- bench report --last --html build/latency.html

# The live evals: the quick questions against models.quick_endpoint. The agent's own evals are
# eval-agent and eval-agent-real below; `wingsuit eval tasks` runs the multi-step tasks in the real
# apps (save and close your own documents first, evals/README.md, and run `make setup-evals`
# once before). Results go to evals/results/ (gitignored).
.PHONY: eval
eval: evals-ready
	$(CARGO) run --release -p wingsuit -- eval quick

# The primary metric: how often the agent finishes an unfamiliar, naturally worded task without
# help. Eight invented apps no phrase rule was written for, simulated on the fake driver
# (crates/pilot/tests/unfamiliar.rs); a task passes only when its end state checks out and
# nothing was asked. Drives no real app, but calls a model: Anthropic with your credential, or
# Ollama on this Mac with WINGSUIT_EVAL_LOCAL=1. WINGSUIT_EVAL_PLAN names another planner model.
# Prints the rate; one line per task goes to evals/results/agent-<time>.jsonl (gitignored).
.PHONY: eval-agent
eval-agent:
	$(CARGO) test -p wingsuit-pilot --test unfamiliar -- --ignored --nocapture

# The same metric on real apps: eight naturally worded requests in TextEdit, Finder and
# Calculator (evals/teammate/unfamiliar/), each sent once down the Ask panel's path to a fresh
# core built from this tree (scripts/qa_ask.py) and scored by what really changed. Drives those
# apps from the background, so run it with you present and your own TextEdit, Finder and
# Calculator windows closed (a task skips rather than act next to one of yours). Calls a model
# with your credential. TASKS="a01-tick-off-run ..." runs some; QA_ASK_TRACES=DIR keeps each
# core's traces. Results go to evals/teammate/results/ (gitignored). Never part of `make test`.
.PHONY: eval-agent-real
TASKS ?=
eval-agent-real:
	$(CARGO) build --release -p wingsuit
	QA_ASK_CORE="$(CURDIR)/target/release/wingsuit" scripts/qa-teammate.sh \
	  --wingsuit "$(CURDIR)/scripts/qa_ask.py" --tasks evals/teammate/unfamiliar $(TASKS)

# Live end-to-end tests: focus, Esc Esc and action previews. The Mail and Numbers
# demo is disabled because Send no longer waits for a countdown.
# They drive TextEdit, Notes and Stickies on this Mac, so run them only with
# you present, Wingsuit.app running (open -g shell/build/Wingsuit.app) and the permissions in
# docs/onboarding.md granted. Each test makes its own items under ~/WingsuitTests/ and removes
# them. Builds the core, the app and the e2e tools first. Never part of `make test`.
.PHONY: e2e
e2e: all
	$(MAKE) -C shell tools
	$(CARGO) test -p wingsuit-core -- --ignored e2e_

# Rebuild and open the same local app when testing a different branch.
.PHONY: dev
dev:
	./scripts/dev.sh
