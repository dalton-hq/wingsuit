# Wingsuit build entry points. See CLAUDE.md for how agents should use them.
SHELL := /bin/bash
CARGO ?= $(HOME)/.cargo/bin/cargo
export ORT_DYLIB_PATH ?= /opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib

.PHONY: all build test lint fmt deny

all: build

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
