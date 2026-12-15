# Wingsuit build entry points. See CLAUDE.md for how agents should use them.
SHELL := /bin/bash
CARGO ?= $(HOME)/.cargo/bin/cargo
export ORT_DYLIB_PATH ?= /opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib

.PHONY: all build test lint fmt deny setup setup-check test-scripts test-signing

all: build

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

lint:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --workspace --all-targets -- -D warnings

fmt:
	$(CARGO) fmt --all

deny:
	$(CARGO) deny check licenses
