# Wingsuit build entry points. See CLAUDE.md for how agents should use them.
SHELL := /bin/bash
CARGO ?= $(HOME)/.cargo/bin/cargo
export ORT_DYLIB_PATH ?= /opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib

.PHONY: all build test lint fmt deny shell shell-test app run-app

# Release core first, then the app, which bundles target/release/wingsuit.
all: build
	$(MAKE) app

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

# Swift shell. All Swift builds go through shell/Makefile (CLT-only toolchain quirks live there).
shell:
	$(MAKE) -C shell build

shell-test:
	$(MAKE) -C shell test

app:
	$(MAKE) -C shell app

# Launches in the background (open -g): no activation, no stolen focus.
run-app:
	$(MAKE) -C shell run-app
