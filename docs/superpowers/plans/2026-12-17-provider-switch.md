# Provider switch Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One "On this Mac | Claude" switch and three model dropdowns at the top of Settings › Models and safety, showing what Wingsuit actually uses.

**Architecture:** A new `models.request` / `models.report` pair lets the app ask the core what Ollama has installed and whether a Claude credential is usable. The core answers from a loopback-only tags lookup shared with the doctor, and re-runs the credential lookup only after consent. The app keeps the latest report in `UIState`. Pure Swift helpers turn it into options, a status line and a consent-prompt state, and thin SwiftUI views draw them.

**Tech Stack:** Rust (serde, reqwest, tokio, wiremock for tests), Swift/SwiftUI built with `make -C shell …`.

**Spec:** `docs/superpowers/specs/2026-12-17-provider-switch-design.md`

## Global Constraints

- Wire: internally tagged with `"type"`, snake_case unit enums, every field always present. Rust (`crates/proto`) is the source of truth; `shell/Sources/Core/Proto.swift` mirrors it; both round-trip `proto/fixtures/`.
- `ClaudeState` on the wire is `"ready" | "found" | "signed_out"`. (The spec's `none` is spelled `signed_out` so it never reads as Rust's `None`. Update the spec's text to match in Task 1.)
- Ollama is contacted only at a loopback `models.ollama_url`, with no proxy, no redirects and a 3 s timeout (`doctor::HTTP_TIMEOUT`).
- Before consent nothing runs `ant`: only `CredentialChoice::present()` (offline).
- Copy, verbatim: "Provider and models", "Provider", "Runs writing, plans and deep think", "On this Mac", "Claude", "Writing", "Short text typed into fields", "Plans", "Splits requests, helps when unsure", "Deep think", "Reads the screen when stuck", "Speech and picker", "Ollama address", "Where local models run, on this Mac", "Other…", "Checking Ollama…", "Using Claude", "Checking your Claude sign-in…", "Sign in to Claude first: run ant auth login in Terminal.", "Your Claude sign-in didn't work. Run ant auth login in Terminal, then try again.", "Check again", "Try again", and `ConsentCopy.stayLocal` / `ConsentCopy.useClaude` / `ConsentCopy.question` / `ConsentCopy.details`. Never suggest `ANTHROPIC_API_KEY`.
- Hermetic tests only (`make test`, `make -C shell test`). Run `make lint` before calling the work done.
- No commits: this checkout holds other uncommitted work in the same files (`SettingsView.swift`, `runtime.rs`, `Proto.swift`, …). Leave committing to the user.

## Review Focus

1. A late report for an older request arriving after a newer one: the newer one must stay. (Task 4 test `a late report never replaces a newer one`.)
2. The core going away while the prompt says "Checking…": the prompt must not hang. It becomes Failed. (Task 4 test `a lost connection ends checking`.)
3. A saved bare Ollama name (`llama4`) while Ollama lists `llama4:latest`: it counts as installed, as the doctor's `ollama_has` does. (Task 4 test `a bare saved name matches its latest tag`.)
4. Ollama running with no models: the status says so in amber, not a green "0 models". (Task 4 test `status lines`.)
5. Long Hugging Face tags: the label is readable (last path segment), and the value stays the full tag. (Task 4 test `ollama options`.)

---

### Task 1: The two wire messages, on both sides

**Files:**
- Modify: `crates/proto/src/messages.rs` (ShellMsg, CoreMsg, new types)
- Create: `proto/fixtures/shell/models.request.json`, `proto/fixtures/core/models.report.json`
- Modify: `proto/fixtures/enums.json`, `crates/proto/tests/fixtures.rs`, `crates/proto/tests/enums.rs`
- Modify: `shell/Sources/Core/Proto.swift`, `shell/Tests/ProtoTests.swift`
- Modify: `crates/core/src/runtime.rs` (one placeholder arm so the match compiles; Task 3 fills it)
- Modify: `docs/architecture.md` (message lists), the spec (`none` → `signed_out`)

**Interfaces:**
- Produces (Rust, `wingsuit_proto::messages`):
  - `ShellMsg::ModelsRequest { id: u64 }` as `"models.request"`.
  - `CoreMsg::ModelsReport(ModelsReport)` as `"models.report"`.
  - `pub struct ModelsReport { pub id: u64, pub claude: ClaudeState, pub ollama_running: bool, pub ollama_models: Vec<OllamaModel> }`
  - `pub enum ClaudeState { Ready, Found, SignedOut }` (`snake_case`).
  - `pub struct OllamaModel { pub name: String, pub vision: bool }`
- Produces (Swift): `ShellMsg.modelsRequest(id: UInt64)`, `CoreMsg.modelsReport(ModelsReport)`, `struct ModelsReport: Codable, Equatable { var id: UInt64; var claude: ClaudeState; var ollamaRunning: Bool; var ollamaModels: [OllamaModel] }`, `enum ClaudeState: String, Codable, CaseIterable { case ready, found, signedOut = "signed_out" }`, `struct OllamaModel: Codable, Equatable { var name: String; var vision: Bool }`.

- [ ] **Step 1: Write the fixtures and failing Rust tests.** `models.request.json` is `{"type": "models.request", "id": 3}`. `models.report.json` is the spec's example with `"claude": "ready"`. `enums.json` gains `"ClaudeState": ["ready", "found", "signed_out"]`. In `fixtures.rs`: counts become shell 20, core 23, plus `models_messages_carry_the_request_id` asserting both fixtures decode to the exact values above. In `enums.rs`: `all_claude_states()` and the name in both lists.
- [ ] **Step 2: Run** `cargo test -p wingsuit-proto`. Expected: compile errors (types missing).
- [ ] **Step 3: Add the Rust types and variants.** Doc-comment each as the spec says. Add `ShellMsg::ModelsRequest { .. } => return,` in `Core::msg` (runtime.rs) so the workspace builds.
- [ ] **Step 4: Run** `cargo test -p wingsuit-proto && cargo build --workspace`. Expected: PASS.
- [ ] **Step 5: Write failing Swift tests** in `ProtoTests.swift`: `"ClaudeState": enumRoundtrip(ClaudeState.self)` in the enum test; a field test decoding `core/models.report.json` to `ModelsReport(id: 3, claude: .ready, ollamaRunning: true, ollamaModels: [...])` and `shell/models.request.json` to `.modelsRequest(id: 3)`.
- [ ] **Step 6: Run** `make -C shell test FILTER=fixture`. Expected: FAIL (unknown types).
- [ ] **Step 7: Add the Swift mirror** (`allTypeNames`, `typeName`, decode, encode; the report decodes from the same container as `bar.state` does). In `UIState.swift`'s `reduce`, add `.modelsReport` to the side-effects-only `break` list for now (Task 4 replaces it).
- [ ] **Step 8: Run** `make -C shell test FILTER=roundtrip` and `make -C shell test FILTER=fixture`. Expected: PASS.
- [ ] **Step 9: Docs.** Add both types to `docs/architecture.md`'s shell→core and core→shell lists. Replace `none` with `signed_out` in the spec.

### Task 2: Core: one Ollama tags lookup for the doctor and the report

**Files:**
- Create: `crates/core/src/ollama_tags.rs` (with its own `#[cfg(test)] mod tests`)
- Modify: `crates/core/src/lib.rs` (`pub mod ollama_tags;`), `crates/core/src/doctor.rs` (`ollama_check` uses it)

**Interfaces:**
- Consumes: `wingsuit_proto::messages::OllamaModel`, `config::is_loopback_url`, `doctor::HTTP_TIMEOUT`.
- Produces:
  - `pub enum TagsError { NotLoopback, NotUrl, Client(String), Status(u16), NotTags, NoAnswer }`
  - `pub async fn fetch(raw_url: &str) -> Result<serde_json::Value, TagsError>`
  - `pub fn installed(tags: &serde_json::Value) -> Vec<OllamaModel>`

- [ ] **Step 1: Write failing tests:**
  - `installed_lists_names_and_vision`: the reference capture's two models (`docs/reference/ollama-http.md` §tags) give `[OllamaModel { name: "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M", vision: true }, OllamaModel { name: "qwen3.5:9b", vision: false }]` when the second has `"capabilities": ["completion"]`.
  - `installed_without_capabilities_is_not_vision`: an entry with only `"name"` gives `vision: false`; `{}` and `{"models": 3}` give `[]`; an entry without `name` but with `model` uses `model`.
  - `fetch_refuses_a_remote_address`: `fetch("http://example.com:11434")` is `Err(TagsError::NotLoopback)`; `fetch("not a url")` is `Err(NotLoopback)` too (it is checked first, so nothing is parsed or contacted).
  - `fetch_reports_each_failure`: wiremock on loopback: 500 gives `Status(500)`; a `text/plain` body gives `NotTags`; a closed loopback port gives `NoAnswer`; a JSON tags body gives `Ok` with that value. The mock asserts the path is `/api/tags`.
- [ ] **Step 2: Run** `cargo test -p wingsuit-core ollama_tags`. Expected: FAIL (module missing).
- [ ] **Step 3: Implement** with the doctor's client rules (`no_proxy`, `redirect::Policy::none()`, `HTTP_TIMEOUT`, `base.join("api/tags")`). Then make `doctor::ollama_check` call `fetch` and map each `TagsError` to today's exact `Check::fail` texts.
- [ ] **Step 4: Run** `cargo test -p wingsuit-core ollama_tags doctor`. Expected: PASS, including the existing doctor tests.

### Task 3: Core: answer `models.request`

**Files:**
- Modify: `crates/core/src/runtime.rs`
- Test: `crates/core/tests/runtime.rs`

**Interfaces:**
- Consumes: Task 1's types, Task 2's `ollama_tags::{fetch, installed}`.
- Produces:
  - `CredentialChoice::Shared(Arc<std::sync::Mutex<HashMap<String, String>>>)`: like `Env`, but a test can change the variables while the core runs. Handled in `lookup`, `present` and `needs_ant`.
  - `Core::models(&mut self, id: u64)`, `Core::claude_state(&self) -> ClaudeState`, `Core::rebuild_llm(&mut self)` (the router half of `apply`, which now calls it), and a `models_task: Option<AbortOnDrop>` field (a newer request aborts the older task).

- [ ] **Step 1: Write failing runtime tests** (each with `env()`, `rig()`, a `FakeShell`, `T`):
  - `models_report_lists_installed_ollama_models`: wiremock `/api/tags` with two models, `cfg.models.ollama_url` at it; send `ModelsRequest { id: 7 }`; the report has `id: 7`, `ollama_running: true` and both models with their vision flags.
  - `models_report_with_ollama_down`: `ollama_url = "http://127.0.0.1:1"` gives `ollama_running: false` and no models.
  - `models_report_claude_state_follows_credentials`: `Env` empty gives `SignedOut`. `Counting` with a key gives `Found`, with the counter still 0. After `UiConsent { cloud: true }` and its snapshot, a new request gives `Ready`.
  - `check_again_after_consent_finds_a_new_sign_in`: config with `cloud_consent = true`, `local_only = false`, `Shared` with no variables. The first report says `SignedOut` and `rt.llm().uses_cloud()` is false. Then insert `ANTHROPIC_API_KEY`. The next report says `Ready`, and `rt.llm().uses_cloud()` is true.
- [ ] **Step 2: Run** `cargo test -p wingsuit-core --test runtime models_report check_again`. Expected: FAIL (no report arrives).
- [ ] **Step 3: Implement.** In `models`: if `cloud_allowed(&self.cfg) && self.cred.is_none()`, set `self.cred = self.credentials.resolve().await`, and call `rebuild_llm()` when it finds one. Read `claude_state()` on the loop (`Ready` if `cred.is_some()`, else `Found` if `credentials.present()`, else `SignedOut`). Spawn the tags lookup with a clone of `ollama_url` and the link, then send `CoreMsg::ModelsReport`. Replace the Task 1 placeholder arm with `ShellMsg::ModelsRequest { id } => return self.models(id).await`.
- [ ] **Step 4: Run** `cargo test -p wingsuit-core`. Expected: PASS, including `no_credential_lookup_before_consent` and `settings_look_credentials_up_only_once_the_cloud_is_allowed`.

### Task 4: Shell: provider logic (pure) and the report in state

**Files:**
- Create: `shell/Sources/UI/ProviderSettings.swift`
- Modify: `shell/Sources/UI/UIState.swift` (`var models: ModelsReport?`, reducer, disconnect), `shell/Sources/UI/SettingsView.swift` (`SettingsModel`)
- Create: `shell/Tests/ProviderTests.swift` (`func providerTests()`), Modify: `shell/Tests/main.swift` (register it)

**Interfaces:**
- Consumes: Task 1's Swift types; `SettingsControl`, `SettingsOption`, `settingsKey(for:)`, `ConsentCopy`.
- Produces:
  - `enum Provider: Equatable { case local, claude; static func current(_ values: [String: JSONValue]) -> Provider }`. `local` unless `privacy.local_only` is `false`.
  - `enum ModelJob: CaseIterable { case writing, plans, deepThink }` with `title`, `subtitle`, `cloud: SettingsControl` (`.llmCompose`, `.llmPlan`, `.llmDeep`), `local: SettingsControl` (`.localCompose`, `.localPlan`, `.localDeep`), `func control(_ p: Provider) -> SettingsControl`.
  - `enum ModelOptions { static let other = "Other…"; static let localDefaults: [String]; static func claude(_ job: ModelJob) -> [SettingsOption]; static func ollama(_ job: ModelJob, current: String, report: ModelsReport?) -> [SettingsOption]; static func installed(_ name: String, in report: ModelsReport?) -> Bool; static func pullHint(_ current: String, report: ModelsReport?) -> String?; static func label(_ tag: String) -> String }`. "Other…" is not in these lists; the view adds it as the menu's last item.
  - `struct StatusLine: Equatable { enum Tone { case ok, warn, plain }; var tone: Tone; var text: String; var checkAgain: Bool }` and `enum ProviderStatus { static func line(_ p: Provider, report: ModelsReport?, ollamaURL: String) -> StatusLine }`.
  - `enum ConsentPrompt: Equatable { case ask, signIn, checking, failed }` with `text: String` and `buttons: [PromptButton]`; `enum PromptButton { case stayLocal, useClaude, checkAgain, tryAgain }` with `title`.
  - `SettingsModel`: `@Published var report: ModelsReport?`, `@Published var prompt: ConsentPrompt?`, `@Published var editing: SettingsControl?`, `var visible = false`, and `func requestModels()`, `func show(_ s: SettingsSection)`, `func choose(_ p: Provider)`, `func press(_ b: PromptButton)`. `update(from:)` also takes `state.models` and `state.connected`.

- [ ] **Step 1: Write failing tests** in `ProviderTests.swift`:
  - `provider follows local only`: `[:]` and `local_only: true` give `.local`; `false` gives `.claude`.
  - `claude options`: every value starts with `claude-`; Writing and Plans label Haiku and Sonnet "· Low effort"; Deep think's Sonnet label is "Claude Sonnet 5.5"; `claude-opus-5-5:fast` is "Claude Opus 5.5 Fast · Premium API pricing".
  - `ollama options`: report with `qwen3.5:9b` (no vision) and the Holo tag (vision), current `qwen3.5:9b` gives values in report order. The Deep think list labels the Holo tag "Holo-3.1-9B-GGUF:Q4_K_M · vision", the Writing list shows plain "Holo-3.1-9B-GGUF:Q4_K_M", and every value is the full tag. Current `qwen3.5:4b`, not installed, comes first as "qwen3.5:4b · not installed". With `report: nil` you get the current value plus `localDefaults` without duplicates.
  - `a bare saved name matches its latest tag`: `installed("llama4", in: report with "llama4:latest")` is true; `pullHint("llama4", …)` is nil; `pullHint("qwen3.5:4b", …)` is "Run ollama pull qwen3.5:4b"; with the report saying not running, nil.
  - `status lines`: each case in the spec's status list, with exact text and tone. Ollama down at `http://127.0.0.1:11434` gives "Ollama isn't answering at 127.0.0.1:11434. Start it with ollama serve, or get it at ollama.com." (warn, checkAgain). Running with 0 models gives "Ollama has no models yet. Run ollama pull qwen3.5:9b" (warn, checkAgain). 1 model gives "Nothing leaves this Mac · Ollama has 1 model" (ok); 3 models give "… has 3 models". The Claude cases follow the spec: `found` and `signed_out` are warn with checkAgain.
  - `switch messages`: on Claude, `choose(.local)` sends exactly `settingsSet(privacy.local_only, true)`. On local with consent, `choose(.claude)` sends exactly `settingsSet(privacy.local_only, false)`. Neither changes `values` (the switch shows the saved state, so it moves only when the snapshot arrives). On local without consent it sends only a `modelsRequest` and opens `.ask` (`.signIn` when the last report says `signedOut`). Choosing the provider already shown sends nothing.
  - `prompt moves`: `press(.useClaude)` sends `uiConsent(cloud: true)` then `modelsRequest(id: n)` and shows `.checking`. A snapshot with `local_only: false` closes it. A report with id ≥ n and `local_only` still true gives `.failed`; an older id leaves `.checking`. `press(.tryAgain)` behaves like `.useClaude`. `press(.stayLocal)` sends `uiConsent(cloud: false)` and closes it. `press(.checkAgain)` sends only a `modelsRequest`, and a report with `found` turns `.signIn` into `.ask`.
  - `a lost connection ends checking`: `update(from:)` with `connected = false` turns `.checking` into `.failed`.
  - `requests go out only for a visible Models page`: `show(.models)` with `visible = true` sends one `modelsRequest`, and ids rise from 1. `show(.general)` sends nothing. A snapshot that changes `privacy.local_only`, `privacy.cloud_consent` or `models.ollama_url` sends one while visible on Models, and none while hidden.
  - `a late report never replaces a newer one` (reducer): `.modelsReport(id: 5)` then `(id: 4)` leaves id 5.
- [ ] **Step 2: Run** `make -C shell test FILTER=provider` (and `FILTER=late report`). Expected: compile failure.
- [ ] **Step 3: Implement** the helpers and the model methods. `label` is the text after the last `/`. `installed` matches `name == tag || name == tag + ":latest"` (bare tags only), as `doctor::ollama_has` does. The status host is the URL's `host:port`, or the raw string when it doesn't parse. Reducer: keep the report with the highest id. In `disconnected(_:)`, leave `models` alone.
- [ ] **Step 4: Run** `make -C shell test`. Expected: PASS for the new suite. Old settings tests that pin the planner layout still pass, since Task 5 changes the layout.

### Task 5: Shell: the page

**Files:**
- Modify: `shell/Sources/UI/SettingsView.swift` (kinds, groups, row/control views), `shell/Sources/UI/SettingsWindow.swift` (visibility, requests, samples), `shell/Sources/App/AppController.swift` (route `uiConsent` through `answerConsent`), `shell/Tests/SettingsTests.swift`, `README.md` (only if it names where Local only lives)

**Interfaces:**
- Consumes: everything from Task 4.
- Produces: `ControlKind.provider` (for `.localOnly`), `ControlKind.model(ModelJob, Provider)` (for the six model controls), `SettingsRow.visible(_ values: [String: JSONValue]) -> [SettingsControl]`, and views `ProviderControl`, `ModelPicker`, `StatusLineView` and `ConsentPromptView`.

- [ ] **Step 1: Update and write failing tests** in `SettingsTests.swift`:
  - `settings pages are the PDF's sidebar`: the Models and safety rows start `["Provider", "Writing", "Plans", "Deep think", "Speech to text", "End of turn", "Quick questions", "Picker endpoint", "Confirm before", …]` and the group headings are `["Provider and models", "Speech and picker", "Safety and privacy", "Advanced"]`.
  - `job rows show the active provider's control`: the Writing row's `controls == [.llmCompose, .localCompose]`; `visible` gives `[.localCompose]` while local and `[.llmCompose]` on Claude; other rows return all their controls.
  - `local only is the provider switch`: `SettingsControl.localOnly.kind == .provider`, and no General row has `.localOnly`. The General consent row is unchanged (the existing test stays).
  - Advanced has no Writing, Deep think, Local writing or Local deep think rows, and "Ollama address" has subtitle "Where local models run, on this Mac".
  - Replace "the cloud planner labels effort…" and "the LLM for plans offers only Anthropic ids" with checks of `ModelJob.plans.control(.claude).kind == .model(.plans, .claude)`. The effort labels are covered in Task 4.
  - `every control maps to a config key` keeps passing unchanged.
- [ ] **Step 2: Run** `make -C shell test FILTER=settings`. Expected: FAIL.
- [ ] **Step 3: Implement the layout and views.**
  - The provider row draws `Segmented` with "On this Mac" and "Claude", then `ConsentPromptView` when `model.prompt` is set, else `StatusLineView`. The line's dot is green (`Theme`'s ok color, or `Accent.solid` if there is none) or `Accent.amber`, and "Check again" is a small text button.
  - `ModelPicker` is a `Dropdown` of the options plus "Other…". "Other…" sets `model.editing`, which swaps in a `CommitField` (placeholder "claude-…" or "an Ollama model") that saves with `model.set` and clears `editing`. The row subtitle becomes the `pullHint` when there is one. The full tag shows on hover (`.help`).
  - `SettingsWindow.show(section:)` sets `visible = true` and calls `model.show(section ?? model.section)`; `close()` sets `visible = false`. Sidebar clicks call `model.show(_:)`.
  - In `AppController`, the settings model's `send` routes `.uiConsent(cloud)` through `answerConsent(cloud)`, as `ConsentWindow` does.
  - `SettingsSamples` gets a report (Ollama running, the two default models) and an extra view, `settings-models-claude`: `local_only: false`, consent on, `claude: .ready`.
- [ ] **Step 4: Run** `make -C shell test`, then `make -C shell snapshots`. Expected: PASS. Read `settings-models-dark.png`, `settings-models-light.png` and `settings-models-claude-*.png`: the switch, status line and dropdowns are aligned with the other rows, and nothing is clipped.
- [ ] **Step 5: Full verification.** `make test`, `make lint`, `make -C shell test`. Expected: all pass, or only failures that also fail in the baseline run, reported as such.
