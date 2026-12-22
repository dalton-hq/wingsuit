# Wingsuit shell: plain swiftc builds (no Xcode, no SwiftPM; both are unusable with the CLT on this Mac).
# Run from the repo root as `make -C shell <target>`, or through the root Makefile.
#
#   build    shell/build/Wingsuit           (every Sources/**/*.swift)
#   test     shell/build/shell-tests, run   (Sources minus App/main.swift, plus Tests/*.swift, -D TESTING)
#   app      shell/build/Wingsuit.app, signed through scripts/sign.sh or ad-hoc
#   run-app  launch the app in the background (no activation)
#   snapshots render every bar state, mark, panel, dock, toast and settings page, dark and light,
#            to build/snapshots/*.png
#   icon     build/AppIcon.icns, every size rendered from the glide mark's one vector source
#   clean
SHELL := /bin/bash
.SHELLFLAGS := -eu -o pipefail -c

SWIFTC    ?= swiftc
REPO_ROOT := $(abspath ..)
BUILD     := build
APP       := $(BUILD)/Wingsuit.app

# The Rust core and ONNX Runtime bundled into the app when they exist.
# The core is named wingsuit-core: MacOS/wingsuit would be the same file as MacOS/Wingsuit
# on a case-insensitive volume.
CORE      ?= $(REPO_ROOT)/target/release/wingsuit
CORE_NAME := wingsuit-core
ORT_DYLIB ?= /opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib
# The download carries its model helpers inside the signature.
EXTRA_RESOURCES ?=
EXTRA_CONTENTS ?=

# Signing goes through scripts/sign.sh only. It signs with the "Wingsuit Dev" identity in a
# dedicated keychain that never prompts (make setup), or ad-hoc when that identity is missing.
# It signs the bundle inside out: nested code gets `dev.wingsuit.app.<name>` identifiers, and
# the executables in Contents/MacOS (the app and wingsuit-core) get the entitlements.
# Never sign with a login-keychain identity here: it prompts.
SIGN         ?= $(REPO_ROOT)/shell/scripts/sign.sh
# Entitlements (AMFI rejects XML comments in this file, so the notes live here):
# - audio-input: under the hardened runtime the mic is silently denied without it.
# - disable-library-validation: the core dlopens Homebrew's libonnxruntime.dylib (ort
#   load-dynamic). A self-signed identity has no Team ID, so library validation refuses it.
# No App Sandbox: it blocks event taps and AX.
ENTITLEMENTS := Resources/Wingsuit.entitlements
APP_ID       := dev.wingsuit.app

SWIFT_FLAGS := -swift-version 5 -O -target arm64-apple-macos26.0 -module-name Wingsuit

# The CLT ships a stale usr/include/swift/module.modulemap that breaks `import Foundation`.
# Hide it with a VFS overlay only when it exists, so a fixed toolchain builds unchanged.
STALE_MODULEMAP := /Library/Developer/CommandLineTools/usr/include/swift/module.modulemap
ifneq ($(wildcard $(STALE_MODULEMAP)),)
OVERLAY      := $(BUILD)/overlay.yaml
OVERLAY_DEPS := $(OVERLAY)
SWIFT_FLAGS  += -vfsoverlay $(OVERLAY) -Xcc -ivfsoverlay -Xcc $(OVERLAY)
endif

APP_FLAGS := $(SWIFT_FLAGS)
ifeq ($(WINGSUIT_PACKAGED),1)
# Omit local symbols at link time, before the app is fingerprinted and signed.
APP_FLAGS := $(filter-out -O,$(SWIFT_FLAGS)) -Osize -whole-module-optimization -Xlinker -x
endif

# Type-check each test module once, without the release optimization passes.
TEST_FLAGS := $(filter-out -O,$(SWIFT_FLAGS)) -Onone -whole-module-optimization -D TESTING

APP_MAIN     := Sources/App/main.swift
# Sources/Tools/ holds the e2e tools (see the tools block below), never the app.
SOURCES      := $(shell find Sources -path Sources/Tools -prune -o -name '*.swift' -print | sort)
TEST_SOURCES := $(filter-out $(APP_MAIN),$(SOURCES)) $(sort $(wildcard Tests/*.swift))

.PHONY: build test app run-app snapshots icon clean

build: $(BUILD)/Wingsuit

# A separate, file-free helper for opt-in conversational routing. No model download.
.PHONY: speech-embed
speech-embed: $(BUILD)/speech-embed

$(BUILD)/speech-embed: ../models/speech/Embed.swift $(OVERLAY_DEPS) Makefile
	@mkdir -p $(BUILD)
	$(SWIFTC) $(APP_FLAGS) $< -o $@

# App/main.swift holds an @main type, so the app build is -parse-as-library.
# The test build is not: Tests/main.swift is top-level code.
$(BUILD)/Wingsuit: $(SOURCES) $(OVERLAY_DEPS) Makefile
	@mkdir -p $(BUILD)
	$(SWIFTC) $(APP_FLAGS) -parse-as-library $(SOURCES) -o $@

$(BUILD)/shell-tests: $(TEST_SOURCES) $(OVERLAY_DEPS) Makefile
	@mkdir -p $(BUILD)
	$(SWIFTC) $(TEST_FLAGS) $(TEST_SOURCES) -o $@

# FILTER=<substring> runs only matching tests.
test: $(BUILD)/shell-tests
	SHELL_TEST_FILTER='$(FILTER)' $(BUILD)/shell-tests "$(REPO_ROOT)"

$(OVERLAY):
	@mkdir -p $(BUILD)
	: > $(BUILD)/empty.modulemap
	printf '%s\n' \
	  '{ "version": 0, "case-sensitive": "false", "roots": [ { "type": "directory",' \
	  '  "name": "$(patsubst %/,%,$(dir $(STALE_MODULEMAP)))",' \
	  '  "contents": [ { "type": "file", "name": "module.modulemap", "external-contents": "$(abspath $(BUILD))/empty.modulemap" } ] } ] }' \
	  > $@

# Assemble from scratch every time, then sign (sign.sh goes inside out, no --deep).
app: $(BUILD)/Wingsuit $(BUILD)/AppIcon.icns Resources/Info.plist Resources/UpdateKey.pub $(ENTITLEMENTS)
	rm -rf $(APP)
	mkdir -p $(APP)/Contents/MacOS $(APP)/Contents/Frameworks $(APP)/Contents/Resources
	if [[ -n "$(EXTRA_CONTENTS)" ]]; then ditto "$(EXTRA_CONTENTS)" "$(APP)/Contents"; fi
	cp Resources/Info.plist $(APP)/Contents/Info.plist
	cp $(BUILD)/AppIcon.icns $(APP)/Contents/Resources/AppIcon.icns
	if [[ -n "$(EXTRA_RESOURCES)" ]]; then ditto "$(EXTRA_RESOURCES)" "$(APP)/Contents/Resources"; fi
	# Build the same patched driver for local installs and release bundles.
	"$(REPO_ROOT)/scripts/stage-cua-driver.sh" "$(abspath $(APP))/Contents"
	"$(REPO_ROOT)/scripts/stage-kev.sh" "$(abspath $(APP))/Contents"
	cp Resources/UpdateKey.pub $(APP)/Contents/Resources/
	mkdir -p $(APP)/Contents/Resources/UpdateSigning
	# Local installs reuse these on every update. Their core still needs the local
	# library entitlement even when the downloaded app was signed with Developer ID.
	cp scripts/sign.sh scripts/_signing-common.sh Resources/Wingsuit.entitlements Resources/CuaDriver.entitlements $(APP)/Contents/Resources/UpdateSigning/
	plutil -lint $(APP)/Contents/Info.plist
	cp $(BUILD)/Wingsuit $(APP)/Contents/MacOS/Wingsuit
	if [[ -f "$(CORE)" ]]; then \
	  cp "$(CORE)" $(APP)/Contents/MacOS/$(CORE_NAME); \
	else \
	  echo "note: $(CORE) not built; app has no bundled core (run make build at the root)"; \
	fi
	# Hash the binaries before signing. Paths, checkout state and signing time do not enter the fingerprint.
	cd $(APP)/Contents/MacOS; \
	  files=(Wingsuit ../Helpers/wingsuit-cua-driver); if [[ -f $(CORE_NAME) ]]; then files+=($(CORE_NAME)); fi; \
	  build_id="$$(shasum -a 256 "$${files[@]}" | awk '{print $$1}' | shasum -a 256 | cut -c1-10)"; \
	  plutil -insert WingsuitBuildID -string "$$build_id" ../Info.plist
	if [[ -f "$(ORT_DYLIB)" ]]; then \
	  cp -L "$(ORT_DYLIB)" $(APP)/Contents/Frameworks/libonnxruntime.dylib; \
	  chmod u+w $(APP)/Contents/Frameworks/libonnxruntime.dylib; \
	elif [[ ! -f "$(APP)/Contents/Frameworks/libonnxruntime.dylib" ]]; then \
	  echo "note: $(ORT_DYLIB) missing; app has no bundled ONNX Runtime"; \
	fi
	"$(SIGN)" $(APP) $(APP_ID) $(ENTITLEMENTS)
	codesign --verify --deep --strict $(APP)

# Background launch: no activation, no stolen focus. Quit with: osascript -e 'quit app "Wingsuit"'
run-app: app
	open -g $(APP)

# Offscreen render (ImageRenderer): no window is shown and nothing is activated.
snapshots: $(BUILD)/Wingsuit
	rm -rf $(BUILD)/snapshots
	$(BUILD)/Wingsuit --snapshot $(BUILD)/snapshots

# The app icon: the binary renders the iconset offscreen (no window, no activation), iconutil packs it.
icon: $(BUILD)/AppIcon.icns

$(BUILD)/AppIcon.icns: $(BUILD)/Wingsuit
	rm -rf $(BUILD)/AppIcon.iconset
	$(BUILD)/Wingsuit --app-icon $(BUILD)/AppIcon.iconset > /dev/null
	iconutil -c icns $(BUILD)/AppIcon.iconset -o $@

clean:
	rm -rf $(BUILD)

# --- e2e tools (Task 40) ------------------------------------------------------------------------
# Two command-line tools for `make e2e`, built apart from the app and never bundled into it:
#   tools        build/frontmost-sampler  prints "{t_ns} {bundle_id}" each time the frontmost app changes
#                build/key-poster         posts Esc Esc, or types text, into the app that must be frontmost
#   tools-test   build/tools-tests, run   their pure parts (Sources/Tools/ToolSupport.swift)
TOOLS_DIR    := Sources/Tools
TOOL_SUPPORT := $(TOOLS_DIR)/ToolSupport.swift
TOOL_FLAGS   := $(filter-out -module-name Wingsuit,$(SWIFT_FLAGS))
TOOL_TESTS   := $(sort $(wildcard Tests/Tools/*.swift))

.PHONY: tools tools-test
tools: $(BUILD)/frontmost-sampler $(BUILD)/key-poster

$(BUILD)/frontmost-sampler: $(TOOLS_DIR)/FrontmostSampler.swift $(TOOL_SUPPORT) $(OVERLAY_DEPS) Makefile
	@mkdir -p $(BUILD)
	$(SWIFTC) $(TOOL_FLAGS) -module-name FrontmostSampler -parse-as-library $(TOOLS_DIR)/FrontmostSampler.swift $(TOOL_SUPPORT) -o $@

$(BUILD)/key-poster: $(TOOLS_DIR)/KeyPoster.swift $(TOOL_SUPPORT) $(OVERLAY_DEPS) Makefile
	@mkdir -p $(BUILD)
	$(SWIFTC) $(TOOL_FLAGS) -module-name KeyPoster -parse-as-library $(TOOLS_DIR)/KeyPoster.swift $(TOOL_SUPPORT) -o $@

# Tests/Tools/main.swift is top-level code, so no -parse-as-library.
$(BUILD)/tools-tests: $(TOOL_SUPPORT) Tests/Harness.swift $(TOOL_TESTS) $(OVERLAY_DEPS) Makefile
	@mkdir -p $(BUILD)
	$(SWIFTC) $(filter-out -module-name Wingsuit,$(TEST_FLAGS)) -module-name ToolsTests $(TOOL_SUPPORT) Tests/Harness.swift $(TOOL_TESTS) -o $@

tools-test: $(BUILD)/tools-tests
	SHELL_TEST_FILTER='$(FILTER)' $(BUILD)/tools-tests "$(REPO_ROOT)"

# `make -C shell test` runs the tools' tests too.
test: tools-test
