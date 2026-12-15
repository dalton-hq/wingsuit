# Wingsuit shell: plain swiftc builds (no Xcode, no SwiftPM; both are unusable with the CLT on this Mac).
# Run from the repo root as `make -C shell <target>`, or through the root Makefile.
#
#   build    shell/build/Wingsuit           (every Sources/**/*.swift)
#   test     shell/build/shell-tests, run   (Sources minus App/main.swift, plus Tests/*.swift, -D TESTING)
#   app      shell/build/Wingsuit.app, signed through scripts/sign.sh or ad-hoc
#   run-app  launch the app in the background (no activation)
#   clean
SHELL := /bin/bash
.SHELLFLAGS := -eu -o pipefail -c

SWIFTC    ?= swiftc
REPO_ROOT := $(abspath ..)
BUILD     := build
APP       := $(CURDIR)/$(BUILD)/Wingsuit.app

# The Rust core and ONNX Runtime bundled into the app when they exist.
# The core is named wingsuit-core: MacOS/wingsuit would be the same file as MacOS/Wingsuit
# on a case-insensitive volume.
CORE      ?= $(REPO_ROOT)/target/release/wingsuit
CORE_NAME := wingsuit-core
ORT_DYLIB ?= /opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib

# Signing. sign.sh (from onboarding) uses a dedicated keychain that never prompts, or ad-hoc.
# Without it, fall back to ad-hoc. Never sign with a login-keychain identity here: it prompts.
SIGN         ?= $(REPO_ROOT)/shell/scripts/sign.sh
# Entitlements: only audio-input (mic under the hardened runtime). No App Sandbox: it blocks event taps and AX.
# AMFI rejects XML comments in this file, so keep notes here.
ENTITLEMENTS := $(CURDIR)/Resources/Wingsuit.entitlements
APP_ID       := dev.wingsuit.app
CORE_ID      := dev.wingsuit.core
ORT_ID       := dev.wingsuit.onnxruntime

SWIFT_FLAGS := -swift-version 5 -O -target arm64-apple-macos26.0 -module-name Wingsuit

# The CLT ships a stale usr/include/swift/module.modulemap that breaks `import Foundation`.
# Hide it with a VFS overlay only when it exists, so a fixed toolchain builds unchanged.
STALE_MODULEMAP := /Library/Developer/CommandLineTools/usr/include/swift/module.modulemap
ifneq ($(wildcard $(STALE_MODULEMAP)),)
OVERLAY      := $(abspath $(BUILD))/overlay.yaml
OVERLAY_DEPS := $(OVERLAY)
SWIFT_FLAGS  += -vfsoverlay $(OVERLAY) -Xcc -ivfsoverlay -Xcc $(OVERLAY)
endif

APP_MAIN     := Sources/App/main.swift
SOURCES      := $(shell find Sources -name '*.swift' | sort)
TEST_SOURCES := $(filter-out $(APP_MAIN),$(SOURCES)) $(sort $(wildcard Tests/*.swift))

.PHONY: build test app run-app clean

build: $(BUILD)/Wingsuit

# App/main.swift holds an @main type, so the app build is -parse-as-library.
# The test build is not: Tests/main.swift is top-level code.
$(BUILD)/Wingsuit: $(SOURCES) $(OVERLAY_DEPS) Makefile
	@mkdir -p $(BUILD)
	$(SWIFTC) $(SWIFT_FLAGS) -parse-as-library $(SOURCES) -o $@

$(BUILD)/shell-tests: $(TEST_SOURCES) $(OVERLAY_DEPS) Makefile
	@mkdir -p $(BUILD)
	$(SWIFTC) $(SWIFT_FLAGS) -D TESTING $(TEST_SOURCES) -o $@

# FILTER=<substring> runs only matching tests.
test: $(BUILD)/shell-tests
	SHELL_TEST_FILTER='$(FILTER)' $(BUILD)/shell-tests $(REPO_ROOT)

$(OVERLAY):
	@mkdir -p $(BUILD)
	: > $(BUILD)/empty.modulemap
	printf '%s\n' \
	  '{ "version": 0, "case-sensitive": "false", "roots": [ { "type": "directory",' \
	  '  "name": "$(patsubst %/,%,$(dir $(STALE_MODULEMAP)))",' \
	  '  "contents": [ { "type": "file", "name": "module.modulemap", "external-contents": "$(abspath $(BUILD))/empty.modulemap" } ] } ] }' \
	  > $@

# sign <path> <identifier> [entitlements]
define sign
	if [[ -x "$(SIGN)" ]]; then \
	  "$(SIGN)" $(1) $(2) $(3); \
	else \
	  codesign --force --sign - --identifier $(2) --options runtime --timestamp=none \
	    $(if $(3),--entitlements $(3)) $(1); \
	fi;
endef

# Assemble from scratch every time, then sign inside-out (nested code first, no --deep).
app: $(BUILD)/Wingsuit Resources/Info.plist $(ENTITLEMENTS)
	rm -rf $(APP)
	mkdir -p $(APP)/Contents/MacOS $(APP)/Contents/Frameworks $(APP)/Contents/Resources
	cp Resources/Info.plist $(APP)/Contents/Info.plist
	plutil -lint $(APP)/Contents/Info.plist
	cp $(BUILD)/Wingsuit $(APP)/Contents/MacOS/Wingsuit
	if [[ -f "$(CORE)" ]]; then \
	  cp "$(CORE)" $(APP)/Contents/MacOS/$(CORE_NAME); \
	else \
	  echo "note: $(CORE) not built; app has no bundled core (run make build at the root)"; \
	fi
	if [[ -f "$(ORT_DYLIB)" ]]; then \
	  cp -L "$(ORT_DYLIB)" $(APP)/Contents/Frameworks/libonnxruntime.dylib; \
	  chmod u+w $(APP)/Contents/Frameworks/libonnxruntime.dylib; \
	else \
	  echo "note: $(ORT_DYLIB) missing; app has no bundled ONNX Runtime"; \
	fi
	if [[ -f $(APP)/Contents/Frameworks/libonnxruntime.dylib ]]; then \
	  $(call sign,$(APP)/Contents/Frameworks/libonnxruntime.dylib,$(ORT_ID)) \
	fi
	if [[ -f $(APP)/Contents/MacOS/$(CORE_NAME) ]]; then \
	  $(call sign,$(APP)/Contents/MacOS/$(CORE_NAME),$(CORE_ID)) \
	fi
	$(call sign,$(APP),$(APP_ID),$(ENTITLEMENTS))
	codesign --verify --deep --strict $(APP)

# Background launch: no activation, no stolen focus. Quit with: osascript -e 'quit app "Wingsuit"'
run-app: app
	open -g $(APP)

clean:
	rm -rf $(BUILD)
