# Wingsuit build entry points. See CLAUDE.md for how agents should use them.
SHELL := /bin/bash
CARGO ?= $(HOME)/.cargo/bin/cargo
export ORT_DYLIB_PATH ?= /opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib

.PHONY: all build test lint fmt deny setup setup-check test-scripts test-signing shell shell-test app run-app snapshots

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

# Hermetic tests for the setup and signing scripts (no keychain, no network).
test-scripts:
	scripts/test-scripts.sh

# Signs throwaway binaries with the real dev identity. Touches the dedicated
# keychain, so it is not part of `make test`.
test-signing:
	scripts/test-signing.sh

build:
	$(CARGO) build --workspace --release

# Fast, hermetic tests only. Never drives real apps.
test:
	$(CARGO) test --workspace
	$(MAKE) -C shell test

lint:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --workspace --all-targets -- -D warnings

fmt:
	$(CARGO) fmt --all

deny:
	$(CARGO) deny check licenses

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
